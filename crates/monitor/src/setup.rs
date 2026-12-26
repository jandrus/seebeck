use reqwest::Url;
use seebeck_protocol::{AccessSettings, NodeConfigUpsert, TelegramSettingsUpdate};
use std::io::{self, IsTerminal, Read, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};

use crate::auth::MIN_PASSWORD_CHARS;
use crate::config::MonitorConfig;
use crate::core::MonitorCore;
use crate::privilege::become_state_owner;
use crate::serve::{build_core, open_beside_monitor};
use crate::storage::StorageError;

pub struct MonitorSetupOptions {
    pub config_path: PathBuf,
    pub bind: Option<String>,
    pub db_path: Option<PathBuf>,
    pub poll_interval_sec: Option<u64>,
    pub admin_user: Option<String>,
    pub admin_password: Option<String>,
    pub nodes: Vec<String>,
    pub telegram_token: Option<String>,
    pub telegram_chat_id: Option<String>,
    pub dashboard_url: Option<String>,
    pub allow_anonymous_view: Option<bool>,
    pub non_interactive: bool,
}

pub async fn run_setup(opts: MonitorSetupOptions) -> Result<MonitorConfig, String> {
    let mut cfg = MonitorConfig::load_or_default(&opts.config_path)
        .map_err(|e| format!("{e}\nFix or remove that file, then run setup again."))?;
    let interactive = !opts.non_interactive && io::stdin().is_terminal();

    if interactive {
        println!("=== Seebeck Central Monitor Setup ===");
        println!(
            "(You can also edit nodes, alert limits, Telegram, email, and users anytime in the Web UI.)\n"
        );
    }

    if let Some(b) = opts.bind {
        cfg.bind = b;
    } else if interactive {
        cfg.bind = prompt("Web UI & API listen address (host:port)", &cfg.bind)?;
    }
    if let Some(db) = opts.db_path {
        cfg.db_path = db;
    }
    if let Some(interval) = opts.poll_interval_sec {
        cfg.poll_interval_sec = interval;
    } else if interactive {
        let raw = prompt(
            "Node poll interval (seconds)",
            &cfg.poll_interval_sec.to_string(),
        )?;
        cfg.poll_interval_sec = raw
            .parse()
            .map_err(|_| format!("invalid poll interval: {raw}"))?;
    }
    cfg.save(&opts.config_path).map_err(|e| e.to_string())?;

    // The rest works on the database, which belongs to the service account.
    become_state_owner(&cfg.db_path)?;
    let core = build_core(&cfg, open_beside_monitor(&cfg.db_path)?);

    create_admin(&core, opts.admin_user, opts.admin_password, interactive).await?;

    let anonymous = match opts.allow_anonymous_view {
        Some(allow) => Some(allow),
        None if interactive => {
            let current = core.storage.get_access_settings().map_err(text)?;
            Some(confirm(
                "Allow anonymous read-only dashboard viewing on LAN?",
                current.allow_anonymous_view,
            )?)
        }
        None => None,
    };
    if let Some(allow_anonymous_view) = anonymous {
        core.update_access_settings(&AccessSettings {
            allow_anonymous_view,
        })
        .map_err(text)?;
    }

    for spec in &opts.nodes {
        add_node(&core, spec, interactive).await?;
    }
    if interactive && opts.nodes.is_empty() {
        println!(
            "\nAdd monitored nodes (format: `rig-01=http://10.0.1.11:9110` or blank to finish):"
        );
        loop {
            let spec = prompt("Node", "")?;
            if spec.is_empty() {
                break;
            }
            if let Err(e) = add_node(&core, &spec, true).await {
                println!("  ! {e}");
            }
        }
    }

    let telegram = TelegramInput {
        token: opts.telegram_token,
        chat_id: opts.telegram_chat_id,
        dashboard_url: opts.dashboard_url,
    };
    configure_telegram(&core, telegram, &cfg.bind, interactive).await?;

    if interactive {
        println!("\nSaved monitor config to {}", opts.config_path.display());
        println!("SQLite database initialized at {}", cfg.db_path.display());
        if Path::new("/run/systemd/system").exists() {
            println!("Enable and start the service:");
            println!("  sudo systemctl enable --now seebeck-monitor.service");
        }
    }
    Ok(cfg)
}

async fn create_admin(
    core: &MonitorCore,
    username: Option<String>,
    password: Option<String>,
    interactive: bool,
) -> Result<(), String> {
    if core.storage.user_count().map_err(text)? > 0 {
        if password.is_some() {
            eprintln!(
                "note: there is an account already, so the admin password you gave was not \
                 used. Passwords are changed in the web UI or with `seebeck users`."
            );
        }
        return Ok(());
    }
    let username = match username {
        Some(u) => u,
        None if interactive => prompt("Initial admin username", "admin")?,
        None if password.is_some() => "admin".into(),
        None => String::new(),
    };
    let password = match password {
        Some(p) => p,
        None if interactive && !username.is_empty() => {
            prompt_new_password("Initial admin password (leave blank to skip)")?.unwrap_or_default()
        }
        None if !username.is_empty() => {
            return Err(
                "--admin-user needs a password: set SEEBECK_ADMIN_PASSWORD or use \
                 --admin-password-file"
                    .into(),
            );
        }
        None => String::new(),
    };
    if password.is_empty() {
        eprintln!(
            "No administrator was created. Run `sudo seebeck setup-code` for a code that lets \
             the web UI create one."
        );
        return Ok(());
    }
    core.create_first_admin(&username, &password)
        .await
        .map_err(text)?;
    if interactive {
        println!("  ✓ Created the admin user {username}.");
    }
    Ok(())
}

pub struct TelegramInput {
    pub token: Option<String>,
    pub chat_id: Option<String>,
    pub dashboard_url: Option<String>,
}

/// Saves what was given and keeps everything else as it is.
pub fn merge_telegram(
    core: &MonitorCore,
    input: TelegramInput,
    bind: &str,
) -> Result<(), StorageError> {
    let current = core.storage.get_telegram_view()?;
    let turn_on = input.token.is_some() || input.chat_id.is_some();
    let dashboard_url = input
        .dashboard_url
        .or(Some(current.dashboard_url).filter(|u| !u.is_empty()))
        .or_else(|| guess_dashboard_url(bind))
        .unwrap_or_default();
    core.update_telegram(&TelegramSettingsUpdate {
        enabled: turn_on || current.enabled,
        bot_token: input.token,
        clear_bot_token: false,
        chat_id: input.chat_id.unwrap_or(current.chat_id),
        send_resolved: current.send_resolved,
        dashboard_url,
    })?;
    Ok(())
}

async fn configure_telegram(
    core: &MonitorCore,
    mut input: TelegramInput,
    bind: &str,
    interactive: bool,
) -> Result<(), String> {
    let given = input.token.is_some() || input.chat_id.is_some();
    if interactive && !given && confirm("\nConfigure Telegram alerting now?", false)? {
        let token = prompt_hidden("Telegram Bot API Token (from @BotFather, hidden)")?;
        input.token = Some(token).filter(|t| !t.is_empty());
        let current = core.storage.get_telegram_view().map_err(text)?;
        let chat = prompt("Telegram Chat ID (e.g. -1001234567890)", &current.chat_id)?;
        input.chat_id = Some(chat).filter(|c| !c.is_empty());
    }
    let changes_messages = input.token.is_some() || input.chat_id.is_some();
    if !changes_messages && input.dashboard_url.is_none() {
        return Ok(());
    }
    merge_telegram(core, input, bind).map_err(text)?;
    if interactive && changes_messages && confirm("Send a Telegram test message now?", true)? {
        match core.test_telegram().await {
            Ok(m) => println!("  ✓ {m}"),
            Err(e) => println!("  ! Telegram test failed: {e}"),
        }
    }
    Ok(())
}

/// Address for links in messages. A wildcard bind address is not one a browser can
/// open, so this machine's own address is used instead.
pub fn guess_dashboard_url(bind: &str) -> Option<String> {
    let Ok(addr) = bind.parse::<SocketAddr>() else {
        return Some(format!("http://{bind}"));
    };
    let ip = match addr.ip() {
        ip if ip.is_unspecified() => lan_address()?,
        ip => ip,
    };
    Some(format!("http://{}", SocketAddr::new(ip, addr.port())))
}

/// The address this machine uses to reach others. Connecting a UDP socket only picks a
/// route and sends nothing. The target is a documentation address.
fn lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// Adds `name=url` or `url`. A node with that name gets the new address.
async fn add_node(core: &MonitorCore, spec: &str, verbose: bool) -> Result<(), String> {
    let (name, url) = match spec.split_once('=') {
        Some((name, url)) if !name.contains("://") => (name.trim().to_string(), url.trim()),
        _ => {
            let url = spec.trim();
            let host = Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string));
            let host = host.ok_or_else(|| {
                format!("'{spec}' is not a node; use rig-01=http://10.0.1.11:9110")
            })?;
            (host, url)
        }
    };
    let existing = core
        .storage
        .list_nodes()
        .map_err(text)?
        .into_iter()
        .map(|n| n.config)
        .find(|n| n.name == name);
    let entry = match existing {
        Some(node) => core.update_node(
            node.id,
            &NodeConfigUpsert {
                name,
                url: url.into(),
                enabled: node.enabled,
                tags: node.tags,
                poll_interval_sec: node.poll_interval_sec,
            },
        ),
        None => core.create_node(&NodeConfigUpsert {
            name,
            url: url.into(),
            enabled: true,
            tags: vec![],
            poll_interval_sec: None,
        }),
    }
    .map_err(text)?;

    if verbose {
        match core.probe_node_url(&entry.url).await {
            Ok((snap, ms)) => println!(
                "  ✓ Saved {} ({}), reachable in {ms}ms ({}, {} GPU(s))",
                entry.name,
                entry.url,
                snap.cpu.model,
                snap.gpus.len()
            ),
            Err(e) => println!(
                "  ~ Saved {} ({}), but it cannot be read yet: {e}",
                entry.name, entry.url
            ),
        }
    }
    Ok(())
}

fn text(e: StorageError) -> String {
    e.to_string()
}

// ---------- Prompts and secrets ----------

fn prompt(label: &str, default: &str) -> Result<String, String> {
    if default.is_empty() {
        print!("{label}: ");
    } else {
        print!("{label} [{default}]: ");
    }
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    match line.trim() {
        "" => Ok(default.to_string()),
        answer => Ok(answer.to_string()),
    }
}

fn confirm(label: &str, default: bool) -> Result<bool, String> {
    let answer = prompt(&format!("{label} (y/n)"), if default { "y" } else { "n" })?;
    Ok(answer.to_ascii_lowercase().starts_with('y'))
}

fn prompt_hidden(label: &str) -> Result<String, String> {
    rpassword::prompt_password(format!("{label}: "))
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())
}

/// Asks for a new password twice without showing it. A blank answer means none.
pub fn prompt_new_password(label: &str) -> Result<Option<String>, String> {
    loop {
        let password = prompt_hidden(label)?;
        if password.is_empty() {
            return Ok(None);
        }
        if password.chars().count() < MIN_PASSWORD_CHARS {
            println!("  ! Use at least {MIN_PASSWORD_CHARS} characters.");
        } else if prompt_hidden("Repeat the password")? != password {
            println!("  ! The passwords differ.");
        } else {
            return Ok(Some(password));
        }
    }
}

/// Takes a secret from its option or environment variable, or from a file (`-` is
/// stdin), which keeps it out of the process list.
pub fn read_secret(value: Option<String>, file: Option<&Path>) -> Result<Option<String>, String> {
    let Some(path) = file else {
        return Ok(value.filter(|v| !v.is_empty()));
    };
    let mut raw = String::new();
    let read = if path == Path::new("-") {
        io::stdin().read_to_string(&mut raw)
    } else {
        std::fs::File::open(path).and_then(|mut f| f.read_to_string(&mut raw))
    };
    read.map_err(|e| format!("could not read {}: {e}", path.display()))?;
    match raw.trim_end_matches(['\r', '\n']) {
        "" => Err(format!("{} is empty", path.display())),
        secret => Ok(Some(secret.to_string())),
    }
}
