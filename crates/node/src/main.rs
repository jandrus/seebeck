// `say!` prints without a panic when the reader has gone away.
#![warn(clippy::print_stdout)]

mod collector;
mod config;
mod http;
mod sampler;
mod setup;

use clap::{Parser, Subcommand};
use sd_notify::NotifyState;
use seebeck_protocol::{CliEnvelope, NodeSnapshot, say, tool_schema};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tracing::{info, warn};

use collector::TelemetryCollector;
use config::{DEFAULT_CONFIG_PATH, NodeConfig};
use http::{NodeHttpState, build_router};
use sampler::Sampler;

#[derive(Parser, Debug)]
#[command(
    name = "seebeck-node",
    version,
    about = "Stateless, strictly read-only HTTP GET Linux hardware telemetry daemon"
)]
struct Cli {
    /// Emit machine-readable JSON on stdout (diagnostics go to stderr)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the strictly read-only HTTP GET/HEAD node daemon
    Serve {
        #[arg(short, long, default_value = DEFAULT_CONFIG_PATH, env = "SEEBECK_NODE_CONFIG")]
        config: PathBuf,
        #[arg(long, env = "SEEBECK_NODE_BIND")]
        bind: Option<String>,
        #[arg(long, env = "SEEBECK_NODE_INTERVAL")]
        interval: Option<u64>,
    },
    /// Configure /etc/seebeck/node.toml interactively or headlessly (--non-interactive)
    Setup {
        #[arg(short, long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
        #[arg(long)]
        bind: Option<String>,
        #[arg(long)]
        interval: Option<u64>,
        #[arg(long)]
        hostname: Option<String>,
        /// Address or network that may read this node. Repeat it or separate with commas.
        #[arg(long, value_delimiter = ',')]
        allow_from: Vec<String>,
        #[arg(long)]
        non_interactive: bool,
    },
    /// Take a one-shot hardware telemetry snapshot and print it
    Snapshot {
        #[arg(long)]
        hostname: Option<String>,
    },
    /// Verify local CPU hwmon, AMD DRM sysfs, and NVIDIA NVML readiness
    Doctor,
    /// Print Draft 2020-12 JSON Schema for NodeSnapshot
    Schema,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "seebeck_node=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let exit_code = match run(cli).await {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            code
        }
    };
    std::process::exit(exit_code);
}

async fn run(cli: Cli) -> Result<i32, (i32, String)> {
    match cli.command {
        Command::Serve {
            config,
            bind,
            interval,
        } => {
            let mut cfg = NodeConfig::load_or_default(&config).map_err(|e| (1, e.to_string()))?;
            if let Some(b) = bind {
                cfg.bind = b;
            }
            if let Some(i) = interval {
                cfg.poll_interval_sec = i;
            }
            cfg.validate().map_err(|e| (2, e.to_string()))?;

            let allow_from = cfg.allowed_sources().map_err(|e| (2, e.to_string()))?;
            if allow_from.is_empty() {
                warn!(
                    "allow_from is empty: anyone who can reach {} can read this node",
                    cfg.bind
                );
            }

            let collector = Arc::new(TelemetryCollector::system(cfg.hostname_override.clone()));
            let sampler = Sampler::start(collector, Duration::from_secs(cfg.poll_interval_sec));
            let app = build_router(NodeHttpState {
                sampler: Arc::clone(&sampler),
                allow_from: Arc::new(allow_from),
            });
            let listener = TcpListener::bind(&cfg.bind)
                .await
                .map_err(|e| (1, format!("failed to bind {}: {e}", cfg.bind)))?;
            info!(bind = %cfg.bind, interval_sec = cfg.poll_interval_sec, "seebeck-node listening (HTTP GET/HEAD only)");
            tokio::spawn(report_to_systemd(sampler));

            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown_signal())
            .await
            .map_err(|e| (1, format!("server error: {e}")))?;
            Ok(0)
        }
        Command::Setup {
            config,
            bind,
            interval,
            hostname,
            allow_from,
            non_interactive,
        } => {
            let cfg = setup::run_setup(setup::SetupOptions {
                config_path: config,
                bind,
                poll_interval_sec: interval,
                hostname_override: hostname,
                non_interactive: non_interactive || cli.json,
                allow_from,
            })
            .map_err(|e| (1, e))?;
            if cli.json {
                say!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(cfg)).unwrap()
                );
            }
            Ok(0)
        }
        Command::Snapshot { hostname } => {
            let collector = TelemetryCollector::system(hostname);
            let _ = collector.read_host();
            tokio::time::sleep(Duration::from_millis(150)).await;
            let snap = collector.collect();
            if cli.json {
                say!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(snap)).unwrap()
                );
            } else {
                print_snapshot_human(&snap);
            }
            Ok(0)
        }
        Command::Doctor => {
            let collector = TelemetryCollector::system(None);
            let report = collector.doctor();
            let ok = report.ok;
            if cli.json {
                say!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(report)).unwrap()
                );
            } else {
                say!("seebeck-node doctor (v{}):", report.version);
                for check in &report.checks {
                    say!("  [{:?}] {:22} {}", check.status, check.name, check.detail);
                }
            }
            Ok(if ok { 0 } else { 1 })
        }
        Command::Schema => {
            let schema = tool_schema::<NodeSnapshot>();
            say!("{}", serde_json::to_string_pretty(&schema).unwrap());
            Ok(0)
        }
    }
}

fn print_snapshot_human(snap: &NodeSnapshot) {
    say!(
        "Host: {} ({} / {})",
        snap.hostname,
        snap.os_pretty,
        snap.kernel
    );
    say!(
        "CPU:  {} | usage={} | temp={}",
        snap.cpu.model,
        snap.cpu
            .usage_pct
            .map(|v| format!("{v:.1}%"))
            .unwrap_or_else(|| "n/a".into()),
        snap.cpu
            .temp_c
            .map(|v| format!("{v:.1}°C"))
            .unwrap_or_else(|| "n/a".into()),
    );
    say!(
        "RAM:  {:.1}% ({:.1} / {:.1} GiB)",
        snap.memory.usage_pct,
        snap.memory.used_bytes as f64 / 1_073_741_824.0,
        snap.memory.total_bytes as f64 / 1_073_741_824.0
    );
    if snap.gpus.is_empty() {
        say!("GPUs: none");
    } else {
        for g in &snap.gpus {
            say!(
                "GPU {}: {:?} {} | temp={} | util={} | vram={} | power={}",
                g.index,
                g.vendor,
                g.model,
                g.temp_c
                    .map(|v| format!("{v:.1}°C"))
                    .unwrap_or_else(|| "n/a".into()),
                g.util_pct
                    .map(|v| format!("{v:.1}%"))
                    .unwrap_or_else(|| "n/a".into()),
                g.vram_pct
                    .map(|v| format!("{v:.1}%"))
                    .unwrap_or_else(|| "n/a".into()),
                g.power_watts
                    .map(|v| format!("{v:.1}W"))
                    .unwrap_or_else(|| "n/a".into()),
            );
        }
    }
    for f in snap.filesystems.iter().flat_map(|s| &s.items) {
        let used = match (f.used_pct, f.free_bytes, f.total_bytes) {
            (Some(pct), Some(free), Some(total)) => format!(
                "{pct:.1}% used, {:.1} of {:.1} GiB free",
                gib(free),
                gib(total)
            ),
            _ => "n/a".into(),
        };
        say!("Disk {}: {used}", f.path);
    }
    for d in snap.nvme.iter().flat_map(|s| &s.items) {
        let temp = d.temp_c.map(|t| format!("{t:.1}°C"));
        let temp = temp.unwrap_or_else(|| "n/a".into());
        say!("NVMe {}: {} | temp={temp}", d.name, d.model);
    }
    if !snap.sensor_errors.is_empty() {
        say!("Sensor Errors ({}):", snap.sensor_errors.len());
        for err in &snap.sensor_errors {
            say!("  - [{}] {}: {}", err.component, err.code, err.message);
        }
    }
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}

/// Completes on Ctrl-C or on SIGTERM, which systemd sends to stop a service.
async fn shutdown_signal() {
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

/// Tells systemd the node is ready after the first reading, and alive for as long as
/// CPU and memory sampling works. A stuck GPU driver is reported to the monitor
/// instead, as a restart cannot fix it.
async fn report_to_systemd(sampler: Arc<Sampler>) {
    while !sampler.has_started() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = sd_notify::notify(&[NotifyState::Ready]);
    let Some(limit) = sd_notify::watchdog_enabled() else {
        return;
    };
    let mut ticker = tokio::time::interval(limit / 3);
    loop {
        ticker.tick().await;
        if sampler.health(Instant::now()).status != "stalled" {
            let _ = sd_notify::notify(&[NotifyState::Watchdog]);
        }
    }
}

#[cfg(test)]
mod tests;
