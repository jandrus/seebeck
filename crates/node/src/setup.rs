use std::io::{self, IsTerminal, Write};
use std::path::Path;

use crate::collector::TelemetryCollector;
use crate::config::NodeConfig;

pub struct SetupOptions {
    pub config_path: std::path::PathBuf,
    pub bind: Option<String>,
    pub poll_interval_sec: Option<u64>,
    pub hostname_override: Option<String>,
    pub non_interactive: bool,
    pub allow_from: Option<String>,
}

pub fn run_setup(opts: SetupOptions) -> Result<NodeConfig, String> {
    let mut cfg = NodeConfig::load_or_default(&opts.config_path).unwrap_or_default();

    let collector = TelemetryCollector::system(None);
    let report = collector.doctor();

    if !opts.non_interactive {
        println!("=== Seebeck Node Setup (Stateless Read-Only Agent) ===");
        println!("Detected hardware:");
        for check in &report.checks {
            println!(
                "  - {:18} [{:?}] {}",
                check.name, check.status, check.detail
            );
        }
        println!();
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

    cfg.save(&opts.config_path).map_err(|e| e.to_string())?;

    if !opts.non_interactive {
        println!("\nSaved configuration to {}", opts.config_path.display());
        let port = cfg.bind.rsplit(':').next().unwrap_or("9110");
        if let Some(src) = &opts.allow_from {
            println!("Recommended firewall rule (restrict HTTP GET access to monitor IP):");
            println!("  sudo ufw allow from {src} to any port {port} proto tcp");
        } else {
            println!("Recommended firewall rule (restrict HTTP GET access to your monitor IP):");
            println!("  sudo ufw allow from <MONITOR_IP> to any port {port} proto tcp");
        }
        if Path::new("/run/systemd/system").exists() {
            println!("Enable and start the service:");
            println!("  sudo systemctl enable --now seebeck-node.service");
        }
    }

    Ok(cfg)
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
