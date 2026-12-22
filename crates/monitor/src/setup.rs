use seebeck_protocol::{
    AccessSettings, BootstrapAdminRequest, NodeConfigUpsert, TelegramSettingsUpdate,
};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::MonitorConfig;
use crate::core::{MonitorCore, SystemClock};
use crate::poller::HttpNodeFetcher;
use crate::storage::Storage;
use crate::telegram::TelegramNotifier;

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
    pub allow_anonymous_view: Option<bool>,
    pub non_interactive: bool,
}

pub async fn run_setup(opts: MonitorSetupOptions) -> Result<MonitorConfig, String> {
    let mut cfg = MonitorConfig::load_or_default(&opts.config_path).unwrap_or_default();
    let interactive = !opts.non_interactive && io::stdin().is_terminal();

    if interactive {
        println!("=== Seebeck Central Monitor Setup ===");
        println!(
            "(You can also edit nodes, alarm thresholds, Telegram, and users anytime in the Web UI.)\n"
        );
    }

    if let Some(b) = opts.bind {
        cfg.bind = b;
    } else if interactive {
        cfg.bind = prompt_default("Web UI & API listen address (host:port)", &cfg.bind)?;
    }

    if let Some(db) = opts.db_path {
        cfg.db_path = db;
    } else if interactive {
        let raw = prompt_default("SQLite database path", &cfg.db_path.display().to_string())?;
        cfg.db_path = PathBuf::from(raw);
    }

    if let Some(interval) = opts.poll_interval_sec {
        cfg.poll_interval_sec = interval;
    } else if interactive {
        let raw = prompt_default(
            "Node poll interval (seconds)",
            &cfg.poll_interval_sec.to_string(),
        )?;
        cfg.poll_interval_sec = raw
            .parse::<u64>()
            .map_err(|_| format!("invalid poll interval: {raw}"))?;
    }

    cfg.save(&opts.config_path).map_err(|e| e.to_string())?;

    let storage = Arc::new(Storage::open(&cfg.db_path).map_err(|e| e.to_string())?);
    let core = Arc::new(MonitorCore::new(
        storage,
        Arc::new(HttpNodeFetcher::new(cfg.poll_timeout_ms)),
        Arc::new(TelegramNotifier::default()),
        Arc::new(SystemClock),
        cfg.raw_retention_days,
    ));

    // 1. Initial Admin Account
    if core.storage.user_count().map_err(|e| e.to_string())? == 0 {
        let username = if let Some(u) = opts.admin_user {
            u
        } else if interactive {
            prompt_default("Initial admin username", "admin")?
        } else {
            String::new()
        };

        let password = if let Some(p) = opts.admin_password {
            p
        } else if interactive && !username.is_empty() {
            prompt_default("Initial admin password (min 4 chars)", "")?
        } else {
            String::new()
        };

        if !username.is_empty() && !password.is_empty() {
            core.bootstrap_initial_admin(&BootstrapAdminRequest { username, password })
                .map_err(|e| e.to_string())?;
            if interactive {
                println!("  ✓ Created initial admin user.");
            }
        } else if interactive {
            println!(
                "  (Skipped admin creation — Web UI will prompt to create the initial admin on first visit.)"
            );
        }
    }

    // 2. Anonymous LAN View toggle
    if let Some(anon) = opts.allow_anonymous_view {
        core.update_access_settings(&AccessSettings {
            allow_anonymous_view: anon,
        })
        .map_err(|e| e.to_string())?;
    } else if interactive {
        let ans = prompt_default(
            "Allow anonymous read-only dashboard viewing on LAN? (y/n)",
            "y",
        )?;
        let anon = !ans.eq_ignore_ascii_case("n") && !ans.eq_ignore_ascii_case("no");
        core.update_access_settings(&AccessSettings {
            allow_anonymous_view: anon,
        })
        .map_err(|e| e.to_string())?;
    }

    // 3. Initial Nodes (format: `name=http://ip:9110` or `http://ip:9110`)
    for entry in &opts.nodes {
        add_node_spec(&core, entry, interactive).await?;
    }
    if interactive && opts.nodes.is_empty() {
        println!(
            "\nAdd monitored nodes (format: `rig-01=http://10.0.1.11:9110` or blank to finish):"
        );
        loop {
            let line = prompt_default("Node", "")?;
            if line.trim().is_empty() {
                break;
            }
            if let Err(e) = add_node_spec(&core, &line, true).await {
                println!("  ! {e}");
            }
        }
    }

    // 4. Optional Telegram Configuration
    let mut tg_token = opts.telegram_token;
    let mut tg_chat = opts.telegram_chat_id;
    if interactive && tg_token.is_none() && tg_chat.is_none() {
        let setup_tg = prompt_default("\nConfigure Telegram alerting now? (y/n)", "n")?;
        if setup_tg.eq_ignore_ascii_case("y") || setup_tg.eq_ignore_ascii_case("yes") {
            let tok = prompt_default("Telegram Bot API Token (from @BotFather)", "")?;
            let chat = prompt_default("Telegram Chat ID (e.g. -1001234567890)", "")?;
            if !tok.is_empty() {
                tg_token = Some(tok);
            }
            if !chat.is_empty() {
                tg_chat = Some(chat);
            }
        }
    }
    if tg_token.is_some() || tg_chat.is_some() {
        core.update_telegram(&TelegramSettingsUpdate {
            enabled: true,
            bot_token: tg_token,
            clear_bot_token: false,
            chat_id: tg_chat.unwrap_or_default(),
            send_resolved: true,
            dashboard_url: format!("http://{}", cfg.bind),
        })
        .map_err(|e| e.to_string())?;
        if interactive {
            let send_test = prompt_default("Send a Telegram test message now? (y/n)", "y")?;
            if send_test.eq_ignore_ascii_case("y") || send_test.eq_ignore_ascii_case("yes") {
                match core.test_telegram().await {
                    Ok(m) => println!("  ✓ {m}"),
                    Err(e) => println!("  ! Telegram test failed: {e}"),
                }
            }
        }
    }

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

async fn add_node_spec(core: &MonitorCore, spec: &str, verbose: bool) -> Result<(), String> {
    let (name, url) = match spec.split_once('=') {
        Some((n, u)) => (n.trim().to_string(), u.trim().to_string()),
        None => {
            let url = spec.trim().to_string();
            let inferred = url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .split(':')
                .next()
                .unwrap_or("node")
                .to_string();
            (inferred, url)
        }
    };
    let entry = core
        .upsert_node(
            None,
            &NodeConfigUpsert {
                name: name.clone(),
                url: url.clone(),
                enabled: true,
                tags: vec![],
                poll_interval_sec: None,
            },
        )
        .map_err(|e| e.to_string())?;

    if verbose {
        match core.probe_node_url(&entry.url).await {
            Ok((snap, ms)) => println!(
                "  ✓ Added {} ({}) — reachable in {}ms ({}, {} GPU(s))",
                entry.name,
                entry.url,
                ms,
                snap.cpu.model,
                snap.gpus.len()
            ),
            Err(e) => println!(
                "  ~ Added {} ({}) — note: probe failed ({e}); will retry when serving",
                entry.name, entry.url
            ),
        }
    }
    Ok(())
}

fn prompt_default(label: &str, default: &str) -> Result<String, String> {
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
    let trimmed = line.trim();
    if trimmed.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}
