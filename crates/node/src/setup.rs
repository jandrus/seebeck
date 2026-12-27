use std::io::{self, IsTerminal, Write};
use std::path::Path;

use seebeck_protocol::say;

use crate::collector::TelemetryCollector;
use crate::config::NodeConfig;

pub struct SetupOptions {
    pub config_path: std::path::PathBuf,
    pub bind: Option<String>,
    pub poll_interval_sec: Option<u64>,
    pub hostname_override: Option<String>,
    pub non_interactive: bool,
    /// Replaces the saved list when not empty. The word `any` clears it.
    pub allow_from: Vec<String>,
}

pub fn run_setup(opts: SetupOptions) -> Result<NodeConfig, String> {
    let mut cfg = NodeConfig::load_or_default(&opts.config_path)
        .map_err(|e| format!("{e}\nFix or remove that file, then run setup again."))?;

    let collector = TelemetryCollector::system(None);
    let report = collector.doctor();

    if !opts.non_interactive {
        say!("=== Seebeck Node Setup (Stateless Read-Only Agent) ===");
        say!("Detected hardware:");
        for check in &report.checks {
            say!(
                "  - {:18} [{:?}] {}",
                check.name,
                check.status,
                check.detail
            );
        }
        say!("");
    }

    if let Some(b) = opts.bind {
        cfg.bind = b;
    } else if !opts.non_interactive && io::stdin().is_terminal() {
        cfg.bind = prompt_default("Listen address (host:port)", &cfg.bind)?;
    }

    if let Some(interval) = opts.poll_interval_sec {
        cfg.poll_interval_sec = interval;
    } else if !opts.non_interactive && io::stdin().is_terminal() {
        let raw = prompt_default(
            "Hardware sampling interval (seconds)",
            &cfg.poll_interval_sec.to_string(),
        )?;
        cfg.poll_interval_sec = raw
            .parse::<u64>()
            .map_err(|_| format!("Invalid poll interval: {raw}"))?;
    }

    if let Some(h) = opts.hostname_override {
        cfg.hostname_override = (!h.trim().is_empty()).then_some(h);
    } else if !opts.non_interactive && io::stdin().is_terminal() {
        let current = cfg.hostname_override.as_deref().unwrap_or("");
        let ans = prompt_default(
            "Optional hostname override (leave blank for system hostname)",
            current,
        )?;
        cfg.hostname_override = (!ans.trim().is_empty()).then_some(ans);
    }

    if !opts.allow_from.is_empty() {
        cfg.allow_from = without_any(opts.allow_from);
    } else if !opts.non_interactive && io::stdin().is_terminal() {
        let current = cfg.allow_from.join(", ");
        let ans = prompt_default(
            "Monitor address allowed to read this node (comma-separated IPs or networks, or any)",
            if current.is_empty() { "any" } else { &current },
        )?;
        cfg.allow_from = without_any(split_list(&ans));
    }

    cfg.save(&opts.config_path).map_err(|e| e.to_string())?;

    if cfg.allow_from.is_empty() {
        eprintln!(
            "warning: anyone who can reach {} can read this node. Limit it with --allow-from <MONITOR_IP>.",
            cfg.bind
        );
    }

    if !opts.non_interactive {
        say!("\nSaved configuration to {}", opts.config_path.display());
        if Path::new("/run/systemd/system").exists() {
            say!("Enable and start the service:");
            say!("  sudo systemctl enable --now seebeck-node.service");
        }
    }

    Ok(cfg)
}

/// `any` on its own means no limit. Next to an address it stays, and is refused.
fn without_any(list: Vec<String>) -> Vec<String> {
    match list.as_slice() {
        [only] if only == "any" => Vec::new(),
        _ => list,
    }
}

/// Splits `a, b c` into its entries.
pub fn split_list(raw: &str) -> Vec<String> {
    raw.split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn prompt_default(label: &str, default: &str) -> Result<String, String> {
    let mut out = io::stdout();
    if default.is_empty() {
        write!(out, "{label}: ")
    } else {
        write!(out, "{label} [{default}]: ")
    }
    .and_then(|()| out.flush())
    .map_err(|e| e.to_string())?;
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
