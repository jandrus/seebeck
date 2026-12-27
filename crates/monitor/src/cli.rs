use clap::{Parser, Subcommand};
use seebeck_protocol::{
    AlertList, AuthStatus, CheckStatus, CliEnvelope, CreateUserRequest, DiskList, DoctorCheck,
    DoctorReport, FleetStatus, FleetSummary, GpuList, HostDetail, HostList, MetricHistoryResponse,
    MonitorSettingsView, UpdateUserRequest, UserRole, UserView, parse_name, print_text, say,
    wire_definitions,
};
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::auth::Actor;
use crate::client::{ClientError, MonitorClient, find_socket};
use crate::config::{DEFAULT_MONITOR_CONFIG_PATH, MonitorConfig};
use crate::core::MonitorCore;
use crate::mcp::{self, disks_text, host_text, label, number, summary_text};
use crate::privilege::become_state_owner;
use crate::serve::{self, build_core, open_beside_monitor};
use crate::setup::{self, prompt_new_password, read_secret};
use crate::storage::StorageError;

const BUNDLED_SKILL_MD: &str = include_str!("../../../skills/seebeck/SKILL.md");
const SETUP_CODE_MINUTES: i64 = 60;

#[derive(Parser, Debug)]
#[command(
    name = "seebeck",
    version,
    about = "Agent-first, zero-Docker Linux hardware fleet monitor, Web UI, Telegram and email alerts & MCP server"
)]
pub struct Cli {
    /// Path to bootstrap monitor.toml
    #[arg(short, long, global = true, default_value = DEFAULT_MONITOR_CONFIG_PATH, env = "SEEBECK_CONFIG")]
    config: PathBuf,

    /// SQLite database path, for serve, setup, setup-code and users
    #[arg(long, global = true, env = "SEEBECK_DB")]
    db: Option<PathBuf>,

    /// Local socket of the running monitor, for serve and all queries
    #[arg(long, global = true, env = "SEEBECK_SOCKET")]
    socket: Option<PathBuf>,

    /// Emit machine-readable JSON on stdout (diagnostics go strictly to stderr)
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the central monitor daemon (poller + SQLite WAL + Web UI + Telegram and email alerts)
    Serve {
        #[arg(long, env = "SEEBECK_BIND")]
        bind: Option<String>,
        #[arg(long)]
        enable_streamable_mcp: bool,
    },
    /// Interactive or headless initial setup wizard
    Setup {
        #[arg(long)]
        bind: Option<String>,
        /// Seconds between polls of each node
        #[arg(long, alias = "interval")]
        poll_interval: Option<u64>,
        #[arg(long)]
        admin_user: Option<String>,
        /// Visible to other users of this machine in the process list. Prefer the
        /// environment variable or --admin-password-file
        #[arg(long, env = "SEEBECK_ADMIN_PASSWORD", hide_env_values = true)]
        admin_password: Option<String>,
        /// File with the admin password (- for stdin)
        #[arg(long, conflicts_with = "admin_password")]
        admin_password_file: Option<PathBuf>,
        /// Repeatable: --node rig-01=http://10.0.1.11:9110
        #[arg(long = "node")]
        nodes: Vec<String>,
        /// Visible to other users of this machine in the process list. Prefer the
        /// environment variable or --telegram-token-file
        #[arg(long, env = "SEEBECK_TELEGRAM_TOKEN", hide_env_values = true)]
        telegram_token: Option<String>,
        /// File with the Telegram bot token (- for stdin)
        #[arg(long, conflicts_with = "telegram_token")]
        telegram_token_file: Option<PathBuf>,
        /// Group IDs are negative: --telegram-chat-id -1001234567890
        #[arg(long, allow_hyphen_values = true)]
        telegram_chat_id: Option<String>,
        /// Address of the web UI for links in Telegram messages and emails
        #[arg(long)]
        dashboard_url: Option<String>,
        #[arg(long)]
        allow_anonymous_view: Option<bool>,
        #[arg(long)]
        non_interactive: bool,
    },
    /// Print a code that lets the web UI create the first administrator
    SetupCode,
    /// Anomaly-first fleet status overview
    Status,
    /// List configured hosts and rollup telemetry
    Hosts,
    /// Inspect detailed CPU, RAM, GPU, disks, sensor errors, and alerts for one host
    Host { name: String },
    /// List all GPUs across the fleet
    Gpus {
        #[arg(long)]
        host: Option<String>,
        /// nvidia, amd or intel
        #[arg(long)]
        vendor: Option<String>,
    },
    /// List the local file systems and NVMe drives of every host
    Disks {
        #[arg(long)]
        host: Option<String>,
    },
    /// List firing or historical alerts
    Alerts {
        /// firing, resolved or all
        #[arg(long, default_value = "firing")]
        state: String,
        #[arg(long)]
        host: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Query downsampled metric history for a host
    History {
        host: String,
        #[arg(long)]
        metric: String,
        /// Position of the GPU, for gpu_* metrics on a host with several
        #[arg(long)]
        gpu: Option<u32>,
        /// Path, drive name or id, for disk_* and nvme_* metrics on a host with several
        #[arg(long)]
        disk: Option<String>,
        #[arg(long, default_value = "1h")]
        window: String,
        #[arg(long, default_value_t = 60)]
        points: usize,
    },
    /// Health probe with deterministic exit codes (0=healthy, 1=error or unknown, 10=warning, 11=critical)
    Check {
        /// Use Nagios exit codes instead (0=OK, 1=WARNING, 2=CRITICAL, 3=UNKNOWN)
        #[arg(long)]
        nagios_exit_codes: bool,
    },
    /// Run the strictly read-only MCP server over stdio (JSON-RPC 2.0)
    Mcp,
    /// Print Draft 2020-12 JSON Schema contract for all Seebeck outputs
    Schema,
    /// Manage the bundled Agent Skill (SKILL.md)
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// Manage user accounts from the local CLI
    Users {
        #[command(subcommand)]
        action: UsersAction,
    },
    /// Check the configuration, the running monitor, its nodes and notifications
    Doctor,
}

#[derive(Subcommand, Debug)]
enum SkillAction {
    /// Install ~/.agents/skills/seebeck/SKILL.md (or custom --target directory)
    Install {
        #[arg(long)]
        target: Option<PathBuf>,
    },
    /// Print bundled SKILL.md to stdout
    Print,
}

#[derive(clap::Args, Debug)]
struct PasswordArgs {
    /// Visible to other users of this machine in the process list. Prefer the
    /// environment variable, --password-file or the prompt
    #[arg(long, env = "SEEBECK_USER_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// File with the password (- for stdin)
    #[arg(long, conflicts_with = "password")]
    password_file: Option<PathBuf>,
}

impl PasswordArgs {
    fn read(self) -> Result<String, String> {
        match read_secret(self.password, self.password_file.as_deref())? {
            Some(p) => Ok(p),
            None => prompt_new_password("New password")?.ok_or_else(|| "no password given".into()),
        }
    }
}

#[derive(Subcommand, Debug)]
enum UsersAction {
    List,
    Add {
        username: String,
        #[command(flatten)]
        password: PasswordArgs,
        /// admin or viewer
        #[arg(long, default_value = "viewer")]
        role: String,
    },
    /// Set a new password and end the user's sessions
    ResetPassword {
        username: String,
        #[command(flatten)]
        password: PasswordArgs,
    },
}

/// A failure with its exit code and its stable code for `--json`.
pub struct CliFailure {
    pub exit: i32,
    pub code: String,
    pub message: String,
}

impl CliFailure {
    fn usage(message: impl ToString) -> Self {
        Self {
            exit: 2,
            code: "usage".into(),
            message: message.to_string(),
        }
    }
}

impl From<String> for CliFailure {
    fn from(message: String) -> Self {
        Self {
            exit: 1,
            code: "cli_error".into(),
            message,
        }
    }
}

impl From<StorageError> for CliFailure {
    fn from(e: StorageError) -> Self {
        e.to_string().into()
    }
}

impl From<ClientError> for CliFailure {
    fn from(e: ClientError) -> Self {
        Self {
            exit: 1,
            code: e.code().into(),
            message: e.to_string(),
        }
    }
}

type CliResult = Result<i32, CliFailure>;

/// Prints `data` as a JSON envelope or as text.
fn show<T: Serialize>(json: bool, data: T, text: impl FnOnce(&T) -> String) {
    if json {
        print_json(&CliEnvelope::ok(data));
        return;
    }
    let text = text(&data);
    if !text.is_empty() {
        say!("{text}");
    }
}

pub fn print_json(value: &impl Serialize) {
    say!(
        "{}",
        serde_json::to_string_pretty(value).expect("wire types serialize")
    );
}

pub async fn run(cli: Cli) -> CliResult {
    let json = cli.json;
    let client = |cfg: &MonitorConfig| {
        let socket = cli.socket.clone().or(cfg.socket_path.clone());
        MonitorClient::new(socket.unwrap_or_else(find_socket))
    };
    let load = || {
        let mut cfg = MonitorConfig::load_or_default(&cli.config).map_err(|e| e.to_string())?;
        if let Some(db) = &cli.db {
            cfg.db_path = db.clone();
        }
        if let Some(socket) = &cli.socket {
            cfg.socket_path = Some(socket.clone());
        }
        Ok::<_, String>(cfg)
    };

    match cli.command {
        Command::Serve {
            bind,
            enable_streamable_mcp,
        } => {
            let mut cfg = load()?;
            if let Some(b) = bind {
                cfg.bind = b;
            }
            cfg.enable_streamable_mcp |= enable_streamable_mcp;
            cfg.validate().map_err(CliFailure::usage)?;
            serve::run(&cfg).await?;
            Ok(0)
        }
        Command::Setup {
            bind,
            poll_interval,
            admin_user,
            admin_password,
            admin_password_file,
            nodes,
            telegram_token,
            telegram_token_file,
            telegram_chat_id,
            dashboard_url,
            allow_anonymous_view,
            non_interactive,
        } => {
            let saved = setup::run_setup(setup::MonitorSetupOptions {
                config_path: cli.config,
                bind,
                db_path: cli.db,
                poll_interval_sec: poll_interval,
                admin_user,
                admin_password: read_secret(admin_password, admin_password_file.as_deref())?,
                nodes,
                telegram_token: read_secret(telegram_token, telegram_token_file.as_deref())?,
                telegram_chat_id,
                dashboard_url,
                allow_anonymous_view,
                non_interactive: non_interactive || json,
            })
            .await?;
            show(json, saved, |_| String::new());
            Ok(0)
        }
        Command::SetupCode => {
            let core = open_existing(&load()?)?;
            let code = core.storage.issue_setup_code(
                core.now(),
                jiff::SignedDuration::from_mins(SETUP_CODE_MINUTES),
            )?;
            show(json, serde_json::json!({ "setup_code": code }), |_| {
                format!(
                    "Setup code: {code}\nEnter it in the web UI within {SETUP_CODE_MINUTES} \
                     minutes to create the first administrator."
                )
            });
            Ok(0)
        }
        Command::Status => {
            let summary: FleetSummary = client(&load()?).get(&["summary"], &[]).await?;
            show(json, summary, summary_text);
            Ok(0)
        }
        Command::Hosts => {
            let list: HostList = client(&load()?).get(&["hosts"], &[]).await?;
            show(json, list.hosts, |hosts| {
                rows(hosts, |h| {
                    format!(
                        "{:16} {:9} {:32} cpu={} ram={} gpus={} disk={}",
                        h.host,
                        label(h.status),
                        h.cpu_model.as_deref().unwrap_or("n/a"),
                        number(h.cpu_temp_c, "°C"),
                        number(h.mem_pct, "%"),
                        h.gpu_count,
                        number(h.max_disk_used_pct, "%")
                    )
                })
            });
            Ok(0)
        }
        Command::Host { name } => {
            let detail: HostDetail = client(&load()?).get(&["hosts", &name], &[]).await?;
            show(json, detail, host_text);
            Ok(0)
        }
        Command::Gpus { host, vendor } => {
            let query = [("host", host), ("vendor", vendor)];
            let list: GpuList = client(&load()?).get(&["gpus"], &query).await?;
            show(json, list.gpus, |gpus| {
                rows(gpus, |g| {
                    format!(
                        "{:14} [{}] GPU {} {:28} temp={} util={} vram={}",
                        g.host,
                        label(g.host_status),
                        g.gpu.index,
                        g.gpu.model,
                        number(g.gpu.temp_c, "°C"),
                        number(g.gpu.util_pct, "%"),
                        number(g.gpu.vram_pct, "%")
                    )
                })
            });
            Ok(0)
        }
        Command::Disks { host } => {
            let query = [("host", host)];
            let list: DiskList = client(&load()?).get(&["disks"], &query).await?;
            show(json, list.hosts, |hosts| disks_text(hosts));
            Ok(0)
        }
        Command::Alerts { state, host, limit } => {
            let query = [
                ("state", Some(state)),
                ("host", host),
                ("limit", Some(limit.to_string())),
            ];
            let list: AlertList = client(&load()?).get(&["alerts"], &query).await?;
            show(json, list.alerts, |alerts| match alerts.is_empty() {
                true => "No matching alerts.".into(),
                false => rows(alerts, |a| {
                    let note = if a.no_data { " (no fresh data)" } else { "" };
                    format!(
                        "[{}/{}] {}: {}{note}",
                        label(a.state),
                        label(a.severity),
                        a.host,
                        a.message
                    )
                }),
            });
            Ok(0)
        }
        Command::History {
            host,
            metric,
            gpu,
            disk,
            window,
            points,
        } => {
            let query = [
                ("metric", Some(metric)),
                ("gpu_index", gpu.map(|g| g.to_string())),
                ("disk", disk),
                ("window", Some(window)),
                ("points", Some(points.to_string())),
            ];
            let history: MetricHistoryResponse = client(&load()?)
                .get(&["hosts", &host, "history"], &query)
                .await?;
            show(json, history, |h| {
                format!(
                    "{} {} ({}): min={} avg={} p95={} max={} ({} samples)",
                    h.host,
                    h.metric,
                    h.window,
                    number(h.min, ""),
                    number(h.avg, ""),
                    number(h.p95, ""),
                    number(h.max, ""),
                    h.samples
                )
            });
            Ok(0)
        }
        Command::Check { nagios_exit_codes } => {
            let unknown = if nagios_exit_codes { 3 } else { 1 };
            let answer = match load() {
                Ok(cfg) => client(&cfg)
                    .get::<FleetSummary>(&["summary"], &[])
                    .await
                    .map_err(CliFailure::from),
                Err(e) => Err(e.into()),
            };
            match answer {
                Ok(summary) => {
                    let exit = check_exit_code(summary.fleet_status, nagios_exit_codes);
                    show(json, summary, check_text);
                    Ok(exit)
                }
                Err(e) if json => Err(CliFailure { exit: unknown, ..e }),
                // Nagios shows only what is on stdout.
                Err(e) => {
                    say!("SEEBECK UNKNOWN: {}", e.message);
                    Ok(unknown)
                }
            }
        }
        Command::Mcp => {
            // The monitor may start later, so a missing one is reported per call.
            mcp::run_stdio_server(&client(&load()?)).await?;
            Ok(0)
        }
        Command::Schema => {
            print_json(&contract());
            Ok(0)
        }
        Command::Skill { action } => match action {
            SkillAction::Print => {
                print_text(format_args!("{BUNDLED_SKILL_MD}"));
                Ok(0)
            }
            SkillAction::Install { target } => {
                let path = install_skill(target)?;
                show(json, serde_json::json!({ "installed_path": path }), |_| {
                    format!("Installed Seebeck agent skill to {}", path.display())
                });
                Ok(0)
            }
        },
        Command::Users { action } => {
            let cfg = load()?;
            match action {
                UsersAction::List => {
                    let users = open_existing(&cfg)?.storage.list_users()?;
                    show(json, users, |users| {
                        rows(users, |u| {
                            format!("{:4} {:18} {}", u.id, u.username, u.role.as_str())
                        })
                    });
                }
                UsersAction::Add {
                    username,
                    password,
                    role,
                } => {
                    let role: UserRole = parse_name(&role).map_err(CliFailure::usage)?;
                    let password = password.read()?;
                    let user = open_existing(&cfg)?
                        .create_user(
                            Actor::Local,
                            &CreateUserRequest {
                                username,
                                password,
                                role,
                                permissions: None,
                            },
                        )
                        .await?;
                    show(json, user, |u: &UserView| {
                        format!("Created user '{}' ({})", u.username, u.role.as_str())
                    });
                }
                UsersAction::ResetPassword { username, password } => {
                    let password = password.read()?;
                    let core = open_existing(&cfg)?;
                    let user = core
                        .storage
                        .list_users()?
                        .into_iter()
                        .find(|u| u.username == username)
                        .ok_or_else(|| format!("there is no user '{username}'"))?;
                    let change = UpdateUserRequest {
                        role: None,
                        permissions: None,
                        password: Some(password),
                    };
                    let user = core
                        .update_user(Actor::Local, user.id, &change, None)
                        .await?;
                    show(json, user, |u: &UserView| {
                        format!("Changed the password of '{}'", u.username)
                    });
                }
            }
            Ok(0)
        }
        Command::Doctor => {
            let mut checks = Vec::new();
            match load() {
                Ok(cfg) => {
                    checks.push(check_config(&cli.config));
                    checks.extend(check_monitor(&client(&cfg)).await);
                }
                Err(e) => checks.push(doctor_check("config", CheckStatus::Error, e)),
            }
            let report = DoctorReport {
                ok: checks.iter().all(|c| c.status != CheckStatus::Error),
                component: "seebeck".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                checks,
            };
            let exit = i32::from(!report.ok);
            show(json, report, |r| {
                rows(&r.checks, |c| {
                    format!("  [{:5}] {:10} {}", label(c.status), c.name, c.detail)
                })
            });
            Ok(exit)
        }
    }
}

/// Opens the database for a local administration command, without creating one.
fn open_existing(cfg: &MonitorConfig) -> Result<MonitorCore, String> {
    become_state_owner(&cfg.db_path)?;
    match cfg.db_path.try_exists() {
        Ok(true) => Ok(build_core(cfg, open_beside_monitor(&cfg.db_path)?)),
        Ok(false) => Err(format!(
            "there is no database at {}. Run `sudo seebeck setup` first",
            cfg.db_path.display()
        )),
        Err(e) => Err(format!(
            "{}: {e}. Run this command with sudo",
            cfg.db_path.display()
        )),
    }
}

fn rows<T>(items: &[T], row: impl Fn(&T) -> String) -> String {
    items.iter().map(row).collect::<Vec<_>>().join("\n")
}

pub fn check_exit_code(status: FleetStatus, nagios: bool) -> i32 {
    match (status, nagios) {
        (FleetStatus::Healthy, _) => 0,
        (FleetStatus::Degraded, true) => 1,
        (FleetStatus::Degraded, false) => 10,
        (FleetStatus::Critical, true) => 2,
        (FleetStatus::Critical, false) => 11,
        (FleetStatus::Unknown, true) => 3,
        (FleetStatus::Unknown, false) => 1,
    }
}

fn check_text(s: &FleetSummary) -> String {
    let mut line = format!(
        "SEEBECK {}: {}/{} hosts online, {} firing alerts",
        label(s.fleet_status).to_uppercase(),
        s.counts.online_hosts,
        s.counts.total_hosts,
        s.counts.firing_alerts
    );
    if s.counts.total_hosts == 0 {
        line.push_str(". No host is monitored");
    }
    for p in &s.problems {
        line.push_str(&format!(". {}", p.message));
    }
    line
}

fn contract() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Seebeck Machine Contract",
        "version": env!("CARGO_PKG_VERSION"),
        "exit_codes": {
            "0": "healthy / success",
            "1": "runtime or connectivity error, or fleet state unknown",
            "2": "CLI usage error",
            "10": "warning alert or a problem with the monitor itself",
            "11": "critical alert or host offline"
        },
        "$defs": wire_definitions("/$defs")
    })
}

fn install_skill(target: Option<PathBuf>) -> Result<PathBuf, String> {
    let base = target.unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        PathBuf::from(home).join(".agents/skills")
    });
    let dir = base.join("seebeck");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join("SKILL.md");
    std::fs::write(&path, BUNDLED_SKILL_MD).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

// ---------- Doctor ----------

fn doctor_check(name: &str, status: CheckStatus, detail: impl Into<String>) -> DoctorCheck {
    DoctorCheck {
        name: name.into(),
        status,
        detail: detail.into(),
    }
}

fn check_config(path: &Path) -> DoctorCheck {
    match path.exists() {
        true => doctor_check("config", CheckStatus::Ok, path.display().to_string()),
        false => doctor_check(
            "config",
            CheckStatus::Warn,
            format!("{} does not exist, using defaults", path.display()),
        ),
    }
}

pub fn notification_checks(settings: &MonitorSettingsView) -> Vec<DoctorCheck> {
    let mut checks = Vec::new();
    if let Some(t) = settings.telegram.as_ref().filter(|t| t.enabled) {
        let detail = format!("on, chat {}", t.chat_id);
        checks.push(doctor_check("telegram", CheckStatus::Ok, detail));
    }
    if let Some(e) = settings.email.as_ref().filter(|e| e.enabled) {
        let detail = format!("on, through {} to {}", e.host, e.to.join(", "));
        checks.push(doctor_check("email", CheckStatus::Ok, detail));
    }
    if checks.is_empty() {
        checks.push(doctor_check(
            "notifications",
            CheckStatus::Warn,
            "Telegram and email are off, so alerts are only shown in the web UI",
        ));
    }
    checks
}

async fn check_monitor(client: &MonitorClient) -> Vec<DoctorCheck> {
    match read_monitor(client).await {
        Ok(checks) => checks,
        Err(e) => vec![doctor_check("monitor", CheckStatus::Error, e.to_string())],
    }
}

async fn read_monitor(client: &MonitorClient) -> Result<Vec<DoctorCheck>, ClientError> {
    let health = client.health().await?;
    let summary: FleetSummary = client.get(&["summary"], &[]).await?;
    let auth: AuthStatus = client.get(&["auth", "status"], &[]).await?;
    let settings: MonitorSettingsView = client.get(&["settings"], &[]).await?;

    let mut checks = vec![doctor_check(
        "monitor",
        match health.status.as_str() {
            "ok" => CheckStatus::Ok,
            "degraded" => CheckStatus::Warn,
            _ => CheckStatus::Error,
        },
        format!("{}, version {}", health.status, health.version),
    )];
    checks.extend(
        health
            .problems
            .iter()
            .map(|p| doctor_check("problem", CheckStatus::Warn, &p.message)),
    );
    checks.push(doctor_check(
        "database",
        CheckStatus::Ok,
        format!("{} bytes", health.db_size_bytes),
    ));

    let silent: Vec<&str> = summary
        .hosts
        .iter()
        .filter(|h| h.enabled && !h.status.is_reporting())
        .map(|h| h.host.as_str())
        .collect();
    checks.push(match (summary.counts.total_hosts, silent.is_empty()) {
        (0, _) => doctor_check("nodes", CheckStatus::Warn, "no host is monitored"),
        (n, true) => doctor_check("nodes", CheckStatus::Ok, format!("all {n} reporting")),
        (n, false) => doctor_check(
            "nodes",
            CheckStatus::Error,
            format!(
                "{} of {n} not reporting: {}",
                silent.len(),
                silent.join(", ")
            ),
        ),
    });
    checks.push(match auth.has_users {
        true => doctor_check("users", CheckStatus::Ok, "an account exists"),
        false => doctor_check(
            "users",
            CheckStatus::Warn,
            "no administrator yet; run `sudo seebeck setup-code` and open the web UI",
        ),
    });
    checks.extend(notification_checks(&settings));
    Ok(checks)
}
