//! The monitor daemon.

use axum::Router;
use sd_notify::NotifyState;
use std::fs::{File, Permissions, TryLockError};
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use tracing::{error, info, warn};

use crate::client::{SYSTEM_SOCKET, user_socket};
use crate::commands::Heard;
use crate::config::MonitorConfig;
use crate::core::{CoreOptions, MonitorCore, SystemClock};
use crate::delivery::{BACKOFF_MAX, backoff};
use crate::email::SmtpMailer;
use crate::http::{MonitorHttpState, build_local_router, build_router};
use crate::poller::HttpNodeFetcher;
use crate::privilege::{become_state_owner, current_user, may_write};
use crate::storage::alerts::Channel;
use crate::storage::{Retention, Storage, StorageError};
use crate::telegram::TelegramNotifier;

const PRUNE_EVERY: Duration = Duration::from_secs(3600);
/// Time between two requests for messages, should Telegram ever answer them at once.
const LISTEN_AGAIN: Duration = Duration::from_secs(1);
const SETUP_CODE_HOURS: i64 = 24;
/// How long open requests may take to finish after a stop signal.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

pub fn open_storage(db_path: &Path) -> Result<Storage, String> {
    Storage::open(db_path).map_err(|e| {
        let shown = db_path.display();
        match is_access_problem(&e) {
            true => format!(
                "{shown} cannot be written by {}: {e}\nIf an earlier `sudo seebeck setup` left \
                 it owned by root, repair it with: sudo chown -R seebeck:seebeck {}",
                current_user(),
                db_path.parent().unwrap_or(Path::new(".")).display()
            ),
            false => format!("could not open {shown}: {e}"),
        }
    })
}

/// Opens the database for a command that runs beside the monitor. An upgrade would change the
/// tables under a monitor of the version before, and its alerts would stop.
pub fn open_beside_monitor(db_path: &Path) -> Result<Storage, String> {
    let _lock = match Storage::needs_upgrade(db_path) {
        true => Some(lock_database(db_path).map_err(|e| {
            format!(
                "{e}, and that is an older version. Restart it first, which also upgrades the \
                 database: sudo systemctl restart seebeck-monitor"
            )
        })?),
        false => None,
    };
    open_storage(db_path)
}

fn is_access_problem(e: &StorageError) -> bool {
    use rusqlite::ErrorCode::{CannotOpen, PermissionDenied, ReadOnly};
    match e {
        StorageError::Sqlite(e) => matches!(
            e.sqlite_error_code(),
            Some(ReadOnly | CannotOpen | PermissionDenied)
        ),
        StorageError::Io(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
        _ => false,
    }
}

pub fn build_core(cfg: &MonitorConfig, storage: Storage) -> MonitorCore {
    MonitorCore::new(
        Arc::new(storage),
        Arc::new(HttpNodeFetcher::new(cfg.poll_timeout_ms)),
        Arc::new(TelegramNotifier::default()),
        Arc::new(SmtpMailer::default()),
        Arc::new(SystemClock),
        CoreOptions {
            poll_interval_sec: cfg.poll_interval_sec,
            retention: Retention {
                sample_days: cfg.raw_retention_days,
                alert_days: cfg.alert_retention_days,
            },
        },
    )
}

/// Runs until a stop signal. Any part of the daemon ending on its own is an error, so
/// that systemd restarts it instead of leaving a web UI with old data.
pub async fn run(cfg: &MonitorConfig) -> Result<(), String> {
    let listener = TcpListener::bind(&cfg.bind)
        .await
        .map_err(|e| format!("failed to bind {}: {e}", cfg.bind))?;
    become_state_owner(&cfg.db_path)?;
    let _lock = lock_database(&cfg.db_path)?;
    let core = Arc::new(build_core(cfg, open_storage(&cfg.db_path)?));
    offer_setup_code(&core)?;

    let (stop, stopped) = watch::channel(false);
    let web = build_router(
        MonitorHttpState::new(Arc::clone(&core)),
        cfg.enable_streamable_mcp,
    );
    let web = axum::serve(
        listener,
        web.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(until_stopped(stopped.clone()));
    let mut web = tokio::spawn(web.into_future());
    let (local_path, mut local) = serve_local(cfg, build_local_router(Arc::clone(&core)), stopped)
        .await?
        .unzip();

    let mut polling = tokio::spawn(poll_forever(Arc::clone(&core)));
    let mut telegram = tokio::spawn(deliver_forever(Arc::clone(&core), Channel::Telegram));
    let mut email = tokio::spawn(deliver_forever(Arc::clone(&core), Channel::Email));
    let mut commands = tokio::spawn(answer_forever(Arc::clone(&core)));
    tokio::spawn(feed_watchdog(Arc::clone(&core)));
    info!(
        bind = %cfg.bind,
        db = %cfg.db_path.display(),
        poll_interval_sec = cfg.poll_interval_sec,
        "seebeck monitor listening"
    );
    let _ = sd_notify::notify(&[NotifyState::Ready]);

    let local_ended = async {
        match &mut local {
            Some(task) => {
                let _ = task.await;
            }
            None => std::future::pending().await,
        }
    };
    let failed = tokio::select! {
        () = stop_signal() => None,
        _ = &mut polling => Some("the poll loop"),
        _ = &mut telegram => Some("the Telegram loop"),
        _ = &mut email => Some("the email loop"),
        _ = &mut commands => Some("the Telegram command loop"),
        _ = &mut web => Some("the web server"),
        () = local_ended => Some("the local socket"),
    };
    if let Some(path) = local_path {
        let _ = std::fs::remove_file(path);
    }
    if let Some(what) = failed {
        return Err(format!("{what} ended unexpectedly"));
    }
    let _ = sd_notify::notify(&[NotifyState::Stopping]);
    polling.abort();
    telegram.abort();
    email.abort();
    commands.abort();
    let _ = stop.send(true);
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, web).await;
    Ok(())
}

/// Two monitors on one database would both send every notification.
pub fn lock_database(db_path: &Path) -> Result<File, String> {
    let mut path = db_path.as_os_str().to_owned();
    path.push(".lock");
    let path = PathBuf::from(path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| {
            format!(
                "{} cannot be written by {}: {e}",
                path.display(),
                current_user()
            )
        })?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(format!(
            "another seebeck monitor is already using {}",
            db_path.display()
        )),
        Err(TryLockError::Error(e)) => Err(format!("could not lock {}: {e}", path.display())),
    }
}

/// While there is no administrator, the log holds the code that lets a browser create one.
fn offer_setup_code(core: &MonitorCore) -> Result<(), String> {
    if core.storage.user_count().map_err(|e| e.to_string())? > 0 {
        return Ok(());
    }
    let code = core
        .storage
        .issue_setup_code(
            core.now(),
            jiff::SignedDuration::from_hours(SETUP_CODE_HOURS),
        )
        .map_err(|e| e.to_string())?;
    warn!(
        "no administrator yet. Open the web UI and enter the setup code {code} (valid for \
         {SETUP_CODE_HOURS}h). `sudo seebeck setup-code` prints a new one"
    );
    Ok(())
}

type LocalServer = (PathBuf, tokio::task::JoinHandle<std::io::Result<()>>);

/// Starts the local socket. Without one the monitor still works, but the CLI cannot
/// reach it, so only a socket path chosen in the configuration must work.
async fn serve_local(
    cfg: &MonitorConfig,
    router: Router,
    stopped: watch::Receiver<bool>,
) -> Result<Option<LocalServer>, String> {
    let path = cfg.socket_path.clone().or_else(default_socket);
    let result = match &path {
        Some(path) => bind_local(path).await,
        None => Err(format!(
            "neither {SYSTEM_SOCKET} nor $XDG_RUNTIME_DIR can be used"
        )),
    };
    match (result, path) {
        (Ok(listener), Some(path)) => {
            info!(socket = %path.display(), "local read-only socket ready");
            let server =
                axum::serve(listener, router).with_graceful_shutdown(until_stopped(stopped));
            Ok(Some((path, tokio::spawn(server.into_future()))))
        }
        (Err(e), _) if cfg.socket_path.is_some() => Err(e),
        (Err(e), _) => {
            warn!("no local socket, so the seebeck command cannot query this monitor: {e}");
            Ok(None)
        }
        (Ok(_), None) => unreachable!("a listener has a path"),
    }
}

fn default_socket() -> Option<PathBuf> {
    let system = PathBuf::from(SYSTEM_SOCKET);
    if system.parent().is_some_and(may_write) {
        return Some(system);
    }
    user_socket()
}

async fn bind_local(path: &Path) -> Result<UnixListener, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent()
        && !dir.exists()
    {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(failed)?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.file_type().is_socket() {
            return Err(format!("{} exists and is not a socket", path.display()));
        }
        if UnixStream::connect(path).await.is_ok() {
            return Err(format!(
                "another seebeck monitor already listens on {}",
                path.display()
            ));
        }
        std::fs::remove_file(path).map_err(failed)?;
    }
    let listener = UnixListener::bind(path).map_err(failed)?;
    // Members of the socket's group may read the fleet. Nobody can change anything here.
    std::fs::set_permissions(path, Permissions::from_mode(0o660)).map_err(failed)?;
    Ok(listener)
}

async fn poll_forever(core: Arc<MonitorCore>) {
    let mut pruned: Option<Instant> = None;
    loop {
        if let Err(e) = core.run_poll_cycle().await {
            error!("poll cycle failed: {e}");
        }
        if pruned.is_none_or(|t| t.elapsed() >= PRUNE_EVERY) {
            pruned = Some(Instant::now());
            match core.prune_old_data() {
                Ok(n) if n > 0 => info!("removed {n} expired rows"),
                Ok(_) => {}
                Err(e) => warn!("could not remove expired data: {e}"),
            }
        }
        tokio::select! {
            () = tokio::time::sleep(core.next_poll_in()) => {}
            () = core.poll_soon.notified() => {}
        }
    }
}

async fn deliver_forever(core: Arc<MonitorCore>, channel: Channel) {
    loop {
        if let Err(e) = core.deliver_notifications(channel).await {
            warn!("{} not delivered, will retry: {e}", channel.label());
        }
        core.delivery_due(channel).await;
    }
}

/// Answers people who write to the Telegram bot. This runs apart from the delivery, so
/// that a fault here never holds up an alert.
async fn answer_forever(core: Arc<MonitorCore>) {
    let changed = || core.hearing.changed.notified();
    let mut failures = 0;
    let mut told = String::new();
    loop {
        let wait = tokio::select! {
            result = core.answer_commands() => match result {
                Ok(heard) => {
                    failures = 0;
                    told.clear();
                    match heard {
                        // The next request also tells Telegram that they arrived.
                        Heard::Messages => Duration::ZERO,
                        Heard::Nothing => LISTEN_AGAIN,
                        Heard::Off => BACKOFF_MAX,
                    }
                }
                Err(e) => {
                    let wait = backoff(failures, &e);
                    failures += 1;
                    if e.message != told {
                        warn!("Telegram commands not answered, will retry: {}", e.message);
                        told = e.message;
                    }
                    wait
                }
            },
            () = changed() => Duration::ZERO,
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = changed() => failures = 0,
        }
    }
}

/// Tells systemd the monitor is alive for as long as the poll loop turns. Failing polls
/// or a full disk do not count, because a restart would not help.
async fn feed_watchdog(core: Arc<MonitorCore>) {
    let Some(limit) = sd_notify::watchdog_enabled() else {
        return;
    };
    let mut ticker = tokio::time::interval(limit / 3);
    loop {
        ticker.tick().await;
        if core.poll_loop_alive() {
            let _ = sd_notify::notify(&[NotifyState::Watchdog]);
        }
    }
}

async fn until_stopped(mut stopped: watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stop| *stop).await;
}

/// Completes on Ctrl-C or on SIGTERM, which systemd sends to stop a service.
async fn stop_signal() {
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
