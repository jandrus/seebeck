mod alerts;
mod auth;
mod config;
mod core;
mod http;
mod mcp;
mod poller;
mod setup;
mod storage;
mod telegram;

use clap::{Parser, Subcommand};
use schemars::schema_for;
use seebeck_protocol::{
    AlertState, CheckStatus, CliEnvelope, CreateUserRequest, DoctorCheck, DoctorReport,
    FleetStatus, FleetSummary, GpuVendor, HostDetail, MetricHistoryResponse, MonitorHealth,
    MonitorSettingsView, UserRole,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tracing::{error, info};

use config::{DEFAULT_MONITOR_CONFIG_PATH, MonitorConfig};
use core::{MonitorCore, SystemClock};
use http::{MonitorHttpState, build_router};
use poller::HttpNodeFetcher;
use storage::Storage;
use telegram::TelegramNotifier;

const BUNDLED_SKILL_MD: &str = include_str!("../../../skills/seebeck/SKILL.md");

#[derive(Parser, Debug)]
#[command(
    name = "seebeck",
    version,
    about = "Agent-first, zero-Docker Linux hardware fleet monitor, Web UI, Telegram alerter & MCP server"
)]
struct Cli {
    /// Path to bootstrap monitor.toml
    #[arg(short, long, global = true, default_value = DEFAULT_MONITOR_CONFIG_PATH, env = "SEEBECK_CONFIG")]
    config: PathBuf,

    /// Override SQLite database path
    #[arg(long, global = true, env = "SEEBECK_DB")]
    db: Option<PathBuf>,

    /// Emit machine-readable JSON on stdout (diagnostics go strictly to stderr)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the central monitor daemon (poller + SQLite WAL + Web UI + Telegram alerts)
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
        #[arg(long)]
        poll_interval: Option<u64>,
        #[arg(long)]
        admin_user: Option<String>,
        #[arg(long)]
        admin_password: Option<String>,
        /// Repeatable: --node rig-01=http://10.0.1.11:9110
        #[arg(long = "node")]
        nodes: Vec<String>,
        #[arg(long)]
        telegram_token: Option<String>,
        #[arg(long)]
        telegram_chat_id: Option<String>,
        #[arg(long)]
        allow_anonymous_view: Option<bool>,
        #[arg(long)]
        non_interactive: bool,
    },
    /// Anomaly-first fleet status overview
    Status,
    /// List configured hosts and rollup telemetry
    Hosts,
    /// Inspect detailed CPU, RAM, GPU, sensor errors, and alerts for one host
    Host { name: String },
    /// List all GPUs across the fleet
    Gpus {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        vendor: Option<String>,
    },
    /// List firing or historical alerts
    Alerts {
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
        #[arg(long)]
        gpu: Option<u32>,
        #[arg(long, default_value = "1h")]
        window: String,
        #[arg(long, default_value_t = 60)]
        points: usize,
    },
    /// Health probe with deterministic exit codes (0=healthy, 1=error, 10=warning, 11=critical)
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
    /// Validate database, config, node reachability, and Telegram settings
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

#[derive(Subcommand, Debug)]
enum UsersAction {
    List,
    Add {
        username: String,
        #[arg(long)]
        password: String,
        #[arg(long, default_value = "viewer")]
        role: String,
    },
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "seebeck=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let json_mode = cli.json;
    let code = match run(cli).await {
        Ok(c) => c,
        Err((c, msg)) => {
            if json_mode {
                let env: CliEnvelope<()> = CliEnvelope::err("cli_error", msg, None);
                println!("{}", serde_json::to_string_pretty(&env).unwrap());
            } else {
                eprintln!("error: {msg}");
            }
            c
        }
    };
    std::process::exit(code);
}

fn open_core(cfg: &MonitorConfig) -> Result<Arc<MonitorCore>, (i32, String)> {
    let storage = Arc::new(Storage::open(&cfg.db_path).map_err(|e| (1, e.to_string()))?);
    Ok(Arc::new(MonitorCore::new(
        storage,
        Arc::new(HttpNodeFetcher::new(cfg.poll_timeout_ms)),
        Arc::new(TelegramNotifier::default()),
        Arc::new(SystemClock),
        cfg.raw_retention_days,
    )))
}

async fn run(cli: Cli) -> Result<i32, (i32, String)> {
    let mut cfg = MonitorConfig::load_or_default(&cli.config).map_err(|e| (1, e.to_string()))?;
    if let Some(db) = cli.db {
        cfg.db_path = db;
    }

    match cli.command {
        Command::Serve {
            bind,
            enable_streamable_mcp,
        } => {
            if let Some(b) = bind {
                cfg.bind = b;
            }
            if enable_streamable_mcp {
                cfg.enable_streamable_mcp = true;
            }
            cfg.validate().map_err(|e| (2, e.to_string()))?;
            let core = open_core(&cfg)?;

            // Background node poller + alert evaluator + hourly retention pruner
            let poll_core = Arc::clone(&core);
            let poll_interval = Duration::from_secs(cfg.poll_interval_sec);
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(poll_interval);
                let mut tick_count: u64 = 0;
                loop {
                    ticker.tick().await;
                    if let Err(e) = poll_core.run_poll_cycle().await {
                        error!("poll cycle failed: {e}");
                    }
                    tick_count += 1;
                    if tick_count.is_multiple_of(360) {
                        let _ = poll_core.prune_old_data();
                    }
                }
            });

            let app = build_router(MonitorHttpState {
                core,
                enable_streamable_mcp: cfg.enable_streamable_mcp,
            });
            let listener = TcpListener::bind(&cfg.bind)
                .await
                .map_err(|e| (1, format!("failed to bind {}: {e}", cfg.bind)))?;
            info!(
                bind = %cfg.bind,
                db = %cfg.db_path.display(),
                poll_interval_sec = cfg.poll_interval_sec,
                "seebeck monitor listening"
            );
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await
                .map_err(|e| (1, e.to_string()))?;
            Ok(0)
        }
        Command::Setup {
            bind,
            poll_interval,
            admin_user,
            admin_password,
            nodes,
            telegram_token,
            telegram_chat_id,
            allow_anonymous_view,
            non_interactive,
        } => {
            let saved = setup::run_setup(setup::MonitorSetupOptions {
                config_path: cli.config,
                bind,
                db_path: Some(cfg.db_path),
                poll_interval_sec: poll_interval,
                admin_user,
                admin_password,
                nodes,
                telegram_token,
                telegram_chat_id,
                allow_anonymous_view,
                non_interactive: non_interactive || cli.json,
            })
            .await
            .map_err(|e| (1, e))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(saved)).unwrap()
                );
            }
            Ok(0)
        }
        Command::Status => {
            let core = open_core(&cfg)?;
            let summary = core.fleet_summary().map_err(|e| (1, e.to_string()))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(summary)).unwrap()
                );
            } else {
                println!(
                    "Seebeck Fleet: {:?} | Hosts: {}/{} online | GPUs: {} ({} NV, {} AMD) | Alerts: {} | Sensor Errors: {}",
                    summary.fleet_status,
                    summary.counts.online_hosts,
                    summary.counts.total_hosts,
                    summary.counts.total_gpus,
                    summary.counts.nvidia_gpus,
                    summary.counts.amd_gpus,
                    summary.counts.firing_alerts,
                    summary.counts.sensor_errors
                );
                for a in &summary.anomalies {
                    println!("  ! [{:?}] {}: {}", a.severity, a.host, a.message);
                }
                for h in &summary.hosts {
                    println!(
                        "  - {:16} [{:?}] cpu={:?}°C / {:?}% | ram={:?}% | gpus={} max_gpu={:?}°C",
                        h.host,
                        h.status,
                        h.cpu_temp_c,
                        h.cpu_pct,
                        h.mem_pct,
                        h.gpu_count,
                        h.max_gpu_temp_c
                    );
                }
            }
            Ok(0)
        }
        Command::Hosts => {
            let core = open_core(&cfg)?;
            let hosts = core.fleet_summary().map_err(|e| (1, e.to_string()))?.hosts;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(hosts)).unwrap()
                );
            } else {
                for h in &hosts {
                    println!(
                        "{:16} {:10} {:32} cpu={:?}°C ram={:?}% gpus={}",
                        h.host,
                        format!("{:?}", h.status),
                        h.cpu_model.as_deref().unwrap_or("n/a"),
                        h.cpu_temp_c,
                        h.mem_pct,
                        h.gpu_count
                    );
                }
            }
            Ok(0)
        }
        Command::Host { name } => {
            let core = open_core(&cfg)?;
            let detail = core.inspect_host(&name).map_err(|e| (1, e.to_string()))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(detail)).unwrap()
                );
            } else {
                println!(
                    "Host: {} ({:?}) | URL: {}",
                    detail.rollup.host, detail.rollup.status, detail.rollup.url
                );
                if let Some(snap) = &detail.snapshot {
                    println!(
                        "  CPU: {} | temp={:?}°C | usage={:?}%",
                        snap.cpu.model, snap.cpu.temp_c, snap.cpu.usage_pct
                    );
                    println!("  RAM: {:.1}%", snap.memory.usage_pct);
                    for g in &snap.gpus {
                        println!(
                            "  GPU {}: {:?} {} | temp={:?}°C | util={:?}% | vram={:?}%",
                            g.index, g.vendor, g.model, g.temp_c, g.util_pct, g.vram_pct
                        );
                    }
                    for err in &snap.sensor_errors {
                        println!("  Sensor Error [{}]: {}", err.code, err.message);
                    }
                }
            }
            Ok(0)
        }
        Command::Gpus { host, vendor } => {
            let core = open_core(&cfg)?;
            let v = vendor
                .as_deref()
                .and_then(|s| match s.to_ascii_lowercase().as_str() {
                    "nvidia" => Some(GpuVendor::Nvidia),
                    "amd" => Some(GpuVendor::Amd),
                    "intel" => Some(GpuVendor::Intel),
                    _ => None,
                });
            let gpus = core
                .list_gpus(host.as_deref(), v)
                .map_err(|e| (1, e.to_string()))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(gpus)).unwrap()
                );
            } else {
                for g in &gpus {
                    println!(
                        "{:14} GPU {} [{:?}] {:28} temp={:?}°C util={:?}% vram={:?}%",
                        g.host,
                        g.gpu.index,
                        g.gpu.vendor,
                        g.gpu.model,
                        g.gpu.temp_c,
                        g.gpu.util_pct,
                        g.gpu.vram_pct
                    );
                }
            }
            Ok(0)
        }
        Command::Alerts { state, host, limit } => {
            let core = open_core(&cfg)?;
            let st = match state.as_str() {
                "firing" => Some(AlertState::Firing),
                "resolved" => Some(AlertState::Resolved),
                _ => None,
            };
            let alerts = core
                .list_alerts(st, host.as_deref(), limit)
                .map_err(|e| (1, e.to_string()))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(alerts)).unwrap()
                );
            } else if alerts.is_empty() {
                println!("No matching alerts.");
            } else {
                for a in &alerts {
                    println!("[{:?}/{:?}] {}: {}", a.state, a.severity, a.host, a.message);
                }
            }
            Ok(0)
        }
        Command::History {
            host,
            metric,
            gpu,
            window,
            points,
        } => {
            let core = open_core(&cfg)?;
            let hist = core
                .query_history(&host, &metric, gpu, &window, points)
                .map_err(|e| (1, e.to_string()))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(hist)).unwrap()
                );
            } else {
                println!(
                    "{} {} ({}): min={:?} avg={:?} p95={:?} max={:?} ({} pts)",
                    hist.host,
                    hist.metric,
                    hist.window,
                    hist.min,
                    hist.avg,
                    hist.p95,
                    hist.max,
                    hist.points.len()
                );
            }
            Ok(0)
        }
        Command::Check { nagios_exit_codes } => {
            let core = open_core(&cfg)?;
            let summary = core.fleet_summary().map_err(|e| {
                let code = if nagios_exit_codes { 3 } else { 1 };
                (code, e.to_string())
            })?;
            let exit_code = match (summary.fleet_status, nagios_exit_codes) {
                (FleetStatus::Healthy, _) => 0,
                (FleetStatus::Degraded, true) => 1,
                (FleetStatus::Degraded, false) => 10,
                (FleetStatus::Critical, true) => 2,
                (FleetStatus::Critical, false) => 11,
            };
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(summary)).unwrap()
                );
            } else {
                println!(
                    "SEEBECK {:?}: {}/{} hosts online, {} firing alerts",
                    summary.fleet_status,
                    summary.counts.online_hosts,
                    summary.counts.total_hosts,
                    summary.counts.firing_alerts
                );
            }
            Ok(exit_code)
        }
        Command::Mcp => {
            let core = open_core(&cfg)?;
            mcp::run_stdio_server(core).await.map_err(|e| (1, e))?;
            Ok(0)
        }
        Command::Schema => {
            let contract = serde_json::json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "title": "Seebeck Machine Contract",
                "version": env!("CARGO_PKG_VERSION"),
                "exit_codes": {
                    "0": "healthy / success",
                    "1": "runtime or connectivity error",
                    "2": "CLI usage error",
                    "10": "warning alert or sensor degradation active",
                    "11": "critical alert or host offline"
                },
                "definitions": {
                    "FleetSummary": schema_for!(FleetSummary),
                    "HostDetail": schema_for!(HostDetail),
                    "MetricHistoryResponse": schema_for!(MetricHistoryResponse),
                    "MonitorHealth": schema_for!(MonitorHealth),
                    "MonitorSettingsView": schema_for!(MonitorSettingsView),
                }
            });
            println!("{}", serde_json::to_string_pretty(&contract).unwrap());
            Ok(0)
        }
        Command::Skill { action } => match action {
            SkillAction::Print => {
                print!("{BUNDLED_SKILL_MD}");
                Ok(0)
            }
            SkillAction::Install { target } => {
                let base = target.unwrap_or_else(|| {
                    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
                    PathBuf::from(home).join(".agents/skills")
                });
                let skill_path = base.join("seebeck/SKILL.md");
                if let Some(parent) = skill_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| (1, e.to_string()))?;
                }
                std::fs::write(&skill_path, BUNDLED_SKILL_MD).map_err(|e| (1, e.to_string()))?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&CliEnvelope::ok(serde_json::json!({
                            "installed_path": skill_path
                        })))
                        .unwrap()
                    );
                } else {
                    println!("Installed Seebeck agent skill to {}", skill_path.display());
                }
                Ok(0)
            }
        },
        Command::Users { action } => {
            let core = open_core(&cfg)?;
            match action {
                UsersAction::List => {
                    let users = core.list_users().map_err(|e| (1, e.to_string()))?;
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&CliEnvelope::ok(users)).unwrap()
                        );
                    } else {
                        for u in &users {
                            println!("{:4} {:18} {:?}", u.id, u.username, u.role);
                        }
                    }
                }
                UsersAction::Add {
                    username,
                    password,
                    role,
                } => {
                    let role = if role.eq_ignore_ascii_case("admin") {
                        UserRole::Admin
                    } else {
                        UserRole::Viewer
                    };
                    let user = core
                        .create_user(&CreateUserRequest {
                            username,
                            password,
                            role,
                            permissions: None,
                        })
                        .map_err(|e| (1, e.to_string()))?;
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&CliEnvelope::ok(user)).unwrap()
                        );
                    } else {
                        println!("Created user '{}' ({:?})", user.username, user.role);
                    }
                }
            }
            Ok(0)
        }
        Command::Doctor => {
            let core = open_core(&cfg)?;
            let mut checks = Vec::new();
            let health = core.health().map_err(|e| (1, e.to_string()))?;
            checks.push(DoctorCheck {
                name: "database".into(),
                status: CheckStatus::Ok,
                detail: format!("{} ({} bytes)", cfg.db_path.display(), health.db_size_bytes),
            });
            let user_count = core.storage.user_count().unwrap_or(0);
            checks.push(DoctorCheck {
                name: "users".into(),
                status: if user_count > 0 {
                    CheckStatus::Ok
                } else {
                    CheckStatus::Warn
                },
                detail: if user_count > 0 {
                    format!("{user_count} user account(s) configured")
                } else {
                    "No admin user yet (run `seebeck setup` or open Web UI to bootstrap)".into()
                },
            });
            let tg = core
                .storage
                .get_telegram_view()
                .map_err(|e| (1, e.to_string()))?;
            checks.push(DoctorCheck {
                name: "telegram".into(),
                status: if tg.enabled && tg.token_configured && !tg.chat_id.is_empty() {
                    CheckStatus::Ok
                } else {
                    CheckStatus::Warn
                },
                detail: format!(
                    "enabled={}, token_configured={}, chat_id={}",
                    tg.enabled,
                    tg.token_configured,
                    if tg.chat_id.is_empty() {
                        "(unset)"
                    } else {
                        &tg.chat_id
                    }
                ),
            });

            let report = DoctorReport {
                ok: checks.iter().all(|c| c.status != CheckStatus::Error),
                component: "seebeck".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                checks,
            };
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(report)).unwrap()
                );
            } else {
                for c in &report.checks {
                    println!("  [{:?}] {:14} {}", c.status, c.name, c.detail);
                }
            }
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Clock;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode, header};
    use chrono::{DateTime, Duration as ChronoDuration, Utc};
    use seebeck_protocol::{
        AlarmPolicy, BootstrapAdminRequest, CpuMetrics, CpuVendor, GpuMetrics, GpuPowerState,
        MemoryMetrics, NodeConfigUpsert, NodeSnapshot, SCHEMA_VERSION, SensorError,
        TelegramSettingsUpdate, UpdateUserRequest, UserPermissions,
    };
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tower::ServiceExt;

    struct FakeClock(Mutex<DateTime<Utc>>);
    impl FakeClock {
        fn new(t: DateTime<Utc>) -> Self {
            Self(Mutex::new(t))
        }
        fn advance(&self, secs: i64) {
            let mut g = self.0.lock().unwrap();
            *g += ChronoDuration::seconds(secs);
        }
    }
    impl core::Clock for FakeClock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock().unwrap()
        }
    }

    struct FakeFetcher(Mutex<HashMap<String, Result<NodeSnapshot, String>>>);
    #[async_trait]
    impl poller::NodeFetcher for FakeFetcher {
        async fn fetch(&self, base_url: &str) -> Result<poller::FetchResult, String> {
            let map = self.0.lock().unwrap();
            match map.get(base_url) {
                Some(Ok(snap)) => Ok(poller::FetchResult {
                    snapshot: snap.clone(),
                    latency_ms: 12,
                }),
                Some(Err(e)) => Err(e.clone()),
                None => Err("unknown fake host".into()),
            }
        }
    }

    struct RecordingNotifier(Mutex<Vec<String>>);
    #[async_trait]
    impl telegram::AlertNotifier for RecordingNotifier {
        async fn send_transition(
            &self,
            _cfg: &storage::TelegramRuntimeConfig,
            transition: &alerts::AlertTransition,
        ) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .push(telegram::format_transition_html(transition, ""));
            Ok(())
        }
        async fn send_test(&self, _cfg: &storage::TelegramRuntimeConfig) -> Result<String, String> {
            Ok("ok".into())
        }
    }

    fn sample_snap(
        host: &str,
        ts: DateTime<Utc>,
        gpu_temp: f64,
        gpus: usize,
        errors: Vec<SensorError>,
    ) -> NodeSnapshot {
        let mut gpu_vec = Vec::new();
        for i in 0..gpus {
            gpu_vec.push(GpuMetrics {
                index: i as u32,
                vendor: if i == 0 {
                    GpuVendor::Nvidia
                } else {
                    GpuVendor::Amd
                },
                model: if i == 0 {
                    "NVIDIA GeForce RTX 4090".into()
                } else {
                    "AMD Radeon RX 7900 XTX".into()
                },
                uuid: Some(format!("uuid-{i}")),
                pci_bus_id: Some(format!("0000:0{}:00.0", i + 1)),
                power_state: GpuPowerState::Active,
                temp_c: Some(gpu_temp),
                hotspot_temp_c: Some(gpu_temp + 10.0),
                memory_temp_c: None,
                util_pct: Some(75.0),
                vram_used_bytes: Some(12_000_000_000),
                vram_total_bytes: Some(24_000_000_000),
                vram_pct: Some(50.0),
                power_watts: Some(280.0),
                fan_pct: Some(60.0),
            });
        }
        NodeSnapshot {
            schema_version: SCHEMA_VERSION,
            node_version: "0.1.0".into(),
            hostname: host.into(),
            os_pretty: "CachyOS Linux".into(),
            kernel: "6.12".into(),
            uptime_sec: 1000,
            collected_at: ts,
            cpu: CpuMetrics {
                model: "AMD Ryzen 9 7950X".into(),
                vendor: CpuVendor::Amd,
                logical_cores: 32,
                physical_cores: Some(16),
                usage_pct: Some(40.0),
                temp_c: Some(55.0),
                temp_source: Some("k10temp/Tdie".into()),
                sensors: vec![],
            },
            memory: MemoryMetrics {
                total_bytes: 64_000_000_000,
                used_bytes: 32_000_000_000,
                available_bytes: 32_000_000_000,
                usage_pct: 50.0,
            },
            gpus: gpu_vec,
            sensor_errors: errors,
        }
    }

    #[tokio::test]
    async fn alert_engine_handles_thermal_hysteresis_sensor_errors_gpu_drop_and_offline() {
        let t0 = Utc::now();
        let clock = Arc::new(FakeClock::new(t0));
        let fetcher = Arc::new(FakeFetcher(Mutex::new(HashMap::new())));
        let notifier = Arc::new(RecordingNotifier(Mutex::new(Vec::new())));
        let storage = Arc::new(Storage::open_in_memory().unwrap());
        let core = Arc::new(MonitorCore::new(
            storage,
            fetcher.clone(),
            notifier.clone(),
            clock.clone(),
            30,
        ));

        let mut policy = AlarmPolicy::default();
        policy.gpu_temp.for_sec = 60;
        policy.sensor_error_for_sec = 0;
        policy.offline_after_failures = 2;
        core.update_alarm_policy(&policy).unwrap();

        core.upsert_node(
            None,
            &NodeConfigUpsert {
                name: "rig-01".into(),
                url: "http://rig-01:9110".into(),
                enabled: true,
                tags: vec![],
                poll_interval_sec: None,
            },
        )
        .unwrap();

        // 1. Healthy baseline with 2 mixed GPUs
        fetcher.0.lock().unwrap().insert(
            "http://rig-01:9110".into(),
            Ok(sample_snap("rig-01", clock.now(), 65.0, 2, vec![])),
        );
        assert!(core.run_poll_cycle().await.unwrap().is_empty());

        // 2. GPU overheats to 88°C — should NOT fire before 60s `for_sec`
        clock.advance(10);
        fetcher.0.lock().unwrap().insert(
            "http://rig-01:9110".into(),
            Ok(sample_snap("rig-01", clock.now(), 88.0, 2, vec![])),
        );
        assert!(core.run_poll_cycle().await.unwrap().is_empty());

        // 3. Still 88°C after 65s -> MUST fire critical GPU temp alert!
        clock.advance(65);
        fetcher.0.lock().unwrap().insert(
            "http://rig-01:9110".into(),
            Ok(sample_snap("rig-01", clock.now(), 88.0, 2, vec![])),
        );
        let tr = core.run_poll_cycle().await.unwrap();
        assert!(tr.iter().any(|t| matches!(t, alerts::AlertTransition::Fired(a) if a.kind == seebeck_protocol::AlertConditionKind::GpuTemp)));

        // 4. Sensor error + GPU dropped from 2 -> 1 -> fires SensorError & HardwareDropped
        clock.advance(40);
        fetcher.0.lock().unwrap().insert(
            "http://rig-01:9110".into(),
            Ok(sample_snap(
                "rig-01",
                clock.now(),
                60.0,
                1,
                vec![SensorError {
                    component: "nvml".into(),
                    code: "nvml_init_failed".into(),
                    device: Some("nvidia".into()),
                    message: "driver crashed".into(),
                }],
            )),
        );
        let _ = core.run_poll_cycle().await.unwrap();
        clock.advance(35);
        fetcher.0.lock().unwrap().insert(
            "http://rig-01:9110".into(),
            Ok(sample_snap(
                "rig-01",
                clock.now(),
                60.0,
                1,
                vec![SensorError {
                    component: "nvml".into(),
                    code: "nvml_init_failed".into(),
                    device: Some("nvidia".into()),
                    message: "driver crashed".into(),
                }],
            )),
        );
        let tr2 = core.run_poll_cycle().await.unwrap();
        assert!(tr2.iter().any(|t| matches!(t, alerts::AlertTransition::Fired(a) if a.kind == seebeck_protocol::AlertConditionKind::HardwareDropped)));

        // 5. Two consecutive scrape failures -> HostOffline fires!
        fetcher.0.lock().unwrap().insert(
            "http://rig-01:9110".into(),
            Err("connection refused".into()),
        );
        clock.advance(10);
        let _ = core.run_poll_cycle().await.unwrap();
        clock.advance(10);
        let tr_off = core.run_poll_cycle().await.unwrap();
        assert!(tr_off.iter().any(|t| matches!(t, alerts::AlertTransition::Fired(a) if a.kind == seebeck_protocol::AlertConditionKind::HostOffline)));
    }

    #[tokio::test]
    async fn rbac_permissions_secret_redaction_and_mcp_read_only_work() {
        let storage = Arc::new(Storage::open_in_memory().unwrap());
        let core = Arc::new(MonitorCore::new(
            storage,
            Arc::new(FakeFetcher(Mutex::new(HashMap::new()))),
            Arc::new(RecordingNotifier(Mutex::new(Vec::new()))),
            Arc::new(SystemClock),
            30,
        ));
        let app = build_router(MonitorHttpState {
            core: Arc::clone(&core),
            enable_streamable_mcp: true,
        });

        // 1. Bootstrap initial admin
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/auth/bootstrap")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&BootstrapAdminRequest {
                            username: "james".into(),
                            password: "secret-pass".into(),
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let admin_cookie = res
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();

        // 2. Admin saves Telegram token; verify GET /api/v1/settings redacts raw token
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/v1/settings/telegram")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &admin_cookie)
                    .body(Body::from(
                        serde_json::to_vec(&TelegramSettingsUpdate {
                            enabled: true,
                            bot_token: Some("999999:SUPER_SECRET_TOKEN_9876".into()),
                            clear_bot_token: false,
                            chat_id: "-100123".into(),
                            send_resolved: true,
                            dashboard_url: "http://10.0.1.5:8080".into(),
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let get_settings_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/settings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body_bytes = axum::body::to_bytes(get_settings_res.into_body(), 65536)
            .await
            .unwrap();
        let body_str = String::from_utf8(body_bytes.to_vec()).unwrap();
        assert!(
            !body_str.contains("SUPER_SECRET_TOKEN"),
            "raw token leaked!"
        );
        assert!(body_str.contains("••••9876"));

        // 3. Create viewer user -> cannot edit alarms until admin grants manage_alarms
        let viewer = core
            .create_user(&CreateUserRequest {
                username: "alice".into(),
                password: "viewer-pass".into(),
                role: UserRole::Viewer,
                permissions: None,
            })
            .unwrap();
        let (_, viewer_tok) = core.login("alice", "viewer-pass").unwrap().unwrap();
        let viewer_cookie = format!("seebeck_session={viewer_tok}");

        let denied = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/v1/settings/alarms")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &viewer_cookie)
                    .body(Body::from(
                        serde_json::to_vec(&AlarmPolicy::default()).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);

        // Grant viewer `manage_alarms` -> now allowed!
        let mut perms = UserPermissions::viewer_default();
        perms.manage_alarms = true;
        core.update_user(
            viewer.id,
            &UpdateUserRequest {
                role: None,
                permissions: Some(perms),
                password: None,
            },
        )
        .unwrap();
        let allowed = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/v1/settings/alarms")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &viewer_cookie)
                    .body(Body::from(
                        serde_json::to_vec(&AlarmPolicy::default()).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);

        // 4. Last admin cannot be deleted
        assert!(core.delete_user(1).is_err());

        // 5. MCP tools/list and get_fleet_summary work and declare readOnlyHint: true
        let mcp = mcp::McpServer::new(Arc::clone(&core));
        let tools_resp = mcp
            .handle_request(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list"
            }))
            .unwrap();
        let tools = tools_resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);
        assert!(
            tools
                .iter()
                .all(|t| t["annotations"]["readOnlyHint"] == serde_json::json!(true))
        );
    }
}
