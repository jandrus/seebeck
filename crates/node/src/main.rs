mod collector;
mod config;
mod http;
mod setup;

use clap::{Parser, Subcommand};
use schemars::schema_for;
use seebeck_protocol::{CliEnvelope, NodeSnapshot};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tracing::{error, info};

use collector::TelemetryCollector;
use config::{DEFAULT_CONFIG_PATH, NodeConfig};
use http::{NodeHttpState, build_router};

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
        #[arg(long)]
        allow_from: Option<String>,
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

            let collector = Arc::new(TelemetryCollector::system(cfg.hostname_override.clone()));
            let initial = collector.collect();
            let hostname = initial.hostname.clone();
            let latest = Arc::new(RwLock::new(Some(initial)));

            let bg_collector = Arc::clone(&collector);
            let bg_latest = Arc::clone(&latest);
            let interval_dur = Duration::from_secs(cfg.poll_interval_sec);
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(interval_dur);
                loop {
                    ticker.tick().await;
                    let c = Arc::clone(&bg_collector);
                    match tokio::task::spawn_blocking(move || c.collect()).await {
                        Ok(snap) => {
                            let mut guard = bg_latest.write().unwrap_or_else(|e| e.into_inner());
                            *guard = Some(snap);
                        }
                        Err(e) => error!("telemetry collection task failed: {e}"),
                    }
                }
            });

            let app = build_router(NodeHttpState {
                latest,
                started_at: Instant::now(),
                hostname,
            });
            let listener = TcpListener::bind(&cfg.bind)
                .await
                .map_err(|e| (1, format!("failed to bind {}: {e}", cfg.bind)))?;
            info!(bind = %cfg.bind, interval_sec = cfg.poll_interval_sec, "seebeck-node listening (HTTP GET/HEAD only)");

            axum::serve(listener, app)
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
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(cfg)).unwrap()
                );
            }
            Ok(0)
        }
        Command::Snapshot { hostname } => {
            let collector = TelemetryCollector::system(hostname);
            let _ = collector.collect();
            tokio::time::sleep(Duration::from_millis(150)).await;
            let snap = collector.collect();
            if cli.json {
                println!(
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
                println!(
                    "{}",
                    serde_json::to_string_pretty(&CliEnvelope::ok(report)).unwrap()
                );
            } else {
                println!("seebeck-node doctor (v{}):", report.version);
                for check in &report.checks {
                    println!("  [{:?}] {:22} {}", check.status, check.name, check.detail);
                }
            }
            Ok(if ok { 0 } else { 1 })
        }
        Command::Schema => {
            let schema = schema_for!(NodeSnapshot);
            println!("{}", serde_json::to_string_pretty(&schema).unwrap());
            Ok(0)
        }
    }
}

fn print_snapshot_human(snap: &NodeSnapshot) {
    println!(
        "Host: {} ({} / {})",
        snap.hostname, snap.os_pretty, snap.kernel
    );
    println!(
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
    println!(
        "RAM:  {:.1}% ({:.1} / {:.1} GiB)",
        snap.memory.usage_pct,
        snap.memory.used_bytes as f64 / 1_073_741_824.0,
        snap.memory.total_bytes as f64 / 1_073_741_824.0
    );
    if snap.gpus.is_empty() {
        println!("GPUs: none");
    } else {
        for g in &snap.gpus {
            println!(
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
    if !snap.sensor_errors.is_empty() {
        println!("Sensor Errors ({}):", snap.sensor_errors.len());
        for err in &snap.sensor_errors {
            println!("  - [{}] {}: {}", err.component, err.code, err.message);
        }
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use collector::amd_drm::AmdDrmReader;
    use collector::hwmon::HwmonReader;
    use collector::nvidia_nvml::NvidiaGpuSource;
    use collector::pci_ids::PciIdDb;
    use collector::procfs::ProcfsReader;
    use seebeck_protocol::{GpuMetrics, GpuPowerState, GpuVendor, SensorError};
    use std::fs;
    use tempfile::TempDir;
    use tower::ServiceExt;

    struct FakeNvidia {
        gpus: Vec<GpuMetrics>,
        err: Option<SensorError>,
    }

    impl NvidiaGpuSource for FakeNvidia {
        fn read_nvidia_gpus(&self, errors: &mut Vec<SensorError>) -> Vec<GpuMetrics> {
            if let Some(e) = &self.err {
                errors.push(e.clone());
            }
            self.gpus.clone()
        }
    }

    fn write_fixture(root: &std::path::Path, rel: &str, content: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    #[test]
    fn collects_mixed_nvidia_and_amd_with_intel_and_amd_hwmon_fixtures() {
        let dir = TempDir::new().unwrap();
        let proc = dir.path().join("proc");
        let sys = dir.path().join("sys");
        let os_rel = dir.path().join("os-release");

        write_fixture(&proc, "sys/kernel/hostname", "rig-mixed\n");
        write_fixture(&proc, "sys/kernel/osrelease", "6.12.0-test\n");
        write_fixture(&proc, "uptime", "12345.67 9999.00\n");
        fs::write(&os_rel, "PRETTY_NAME=\"Test Linux 2026\"\n").unwrap();
        write_fixture(
            &proc,
            "cpuinfo",
            "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 9 7950X 16-Core Processor\nphysical id\t: 0\ncore id\t: 0\n\nprocessor\t: 1\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 9 7950X 16-Core Processor\nphysical id\t: 0\ncore id\t: 1\n",
        );
        write_fixture(&proc, "stat", "cpu  100 0 50 850 0 0 0 0 0 0\n");
        write_fixture(
            &proc,
            "meminfo",
            "MemTotal:       65536000 kB\nMemAvailable:   16384000 kB\n",
        );

        // AMD CPU k10temp hwmon + untrusted motherboard sensor (must be ignored)
        write_fixture(&sys, "class/hwmon/hwmon0/name", "asus_wmi_sensors\n");
        write_fixture(&sys, "class/hwmon/hwmon0/temp1_input", "127000\n");
        write_fixture(&sys, "class/hwmon/hwmon1/name", "k10temp\n");
        write_fixture(&sys, "class/hwmon/hwmon1/temp1_label", "Tctl\n");
        write_fixture(&sys, "class/hwmon/hwmon1/temp1_input", "68000\n");
        write_fixture(&sys, "class/hwmon/hwmon1/temp2_label", "Tdie\n");
        write_fixture(&sys, "class/hwmon/hwmon1/temp2_input", "62500\n");

        // AMD GPU DRM sysfs
        write_fixture(&sys, "class/drm/card0/device/vendor", "0x1002\n");
        write_fixture(&sys, "class/drm/card0/device/device", "0x744c\n");
        write_fixture(
            &sys,
            "class/drm/card0/device/uevent",
            "DRIVER=amdgpu\nPCI_SLOT_NAME=0000:03:00.0\n",
        );
        write_fixture(
            &sys,
            "class/drm/card0/device/power/runtime_status",
            "active\n",
        );
        write_fixture(&sys, "class/drm/card0/device/gpu_busy_percent", "72\n");
        write_fixture(
            &sys,
            "class/drm/card0/device/mem_info_vram_used",
            "12884901888\n",
        );
        write_fixture(
            &sys,
            "class/drm/card0/device/mem_info_vram_total",
            "25769803776\n",
        );
        write_fixture(
            &sys,
            "class/drm/card0/device/hwmon/hwmon2/temp1_label",
            "edge\n",
        );
        write_fixture(
            &sys,
            "class/drm/card0/device/hwmon/hwmon2/temp1_input",
            "64000\n",
        );
        write_fixture(
            &sys,
            "class/drm/card0/device/hwmon/hwmon2/temp2_label",
            "junction\n",
        );
        write_fixture(
            &sys,
            "class/drm/card0/device/hwmon/hwmon2/temp2_input",
            "79000\n",
        );
        write_fixture(
            &sys,
            "class/drm/card0/device/hwmon/hwmon2/power1_average",
            "285500000\n",
        );

        let fake_nv = Arc::new(FakeNvidia {
            gpus: vec![GpuMetrics {
                index: 0,
                vendor: GpuVendor::Nvidia,
                model: "NVIDIA GeForce RTX 4090".into(),
                uuid: Some("GPU-1234".into()),
                pci_bus_id: Some("0000:01:00.0".into()),
                power_state: GpuPowerState::Active,
                temp_c: Some(67.0),
                hotspot_temp_c: None,
                memory_temp_c: None,
                util_pct: Some(88.0),
                vram_used_bytes: Some(20_000_000_000),
                vram_total_bytes: Some(24_000_000_000),
                vram_pct: Some(83.3),
                power_watts: Some(340.0),
                fan_pct: Some(55.0),
            }],
            err: None,
        });

        let collector = TelemetryCollector::with_sources(
            ProcfsReader::new(proc.clone(), os_rel),
            HwmonReader::new(sys.clone()),
            AmdDrmReader::new(sys, PciIdDb::default()),
            fake_nv,
            None,
        );

        let first = collector.collect();
        assert_eq!(first.hostname, "rig-mixed");
        assert_eq!(first.cpu.temp_c, Some(62.5)); // Prefers Tdie over Tctl and ignores asus_wmi_sensors
        assert_eq!(first.memory.usage_pct, 75.0);
        assert_eq!(first.gpus.len(), 2);
        assert_eq!(first.gpus[0].vendor, GpuVendor::Nvidia);
        assert_eq!(first.gpus[0].index, 0);
        assert_eq!(first.gpus[1].vendor, GpuVendor::Amd);
        assert_eq!(first.gpus[1].index, 1);
        assert_eq!(first.gpus[1].temp_c, Some(64.0));
        assert_eq!(first.gpus[1].hotspot_temp_c, Some(79.0));
        assert_eq!(first.gpus[1].vram_pct, Some(50.0));
        assert_eq!(first.gpus[1].power_watts, Some(285.5));
        assert!(first.sensor_errors.is_empty());

        // Second tick verifies CPU % delta calculation (50 busy out of 100 delta = 50%)
        write_fixture(&proc, "stat", "cpu  130 0 70 900 0 0 0 0 0 0\n");
        let second = collector.collect();
        assert_eq!(second.cpu.usage_pct, Some(50.0));
    }

    #[tokio::test]
    async fn node_http_enforces_strict_get_head_only() {
        let dir = TempDir::new().unwrap();
        let collector = TelemetryCollector::with_sources(
            ProcfsReader::new(dir.path().join("proc"), dir.path().join("os")),
            HwmonReader::new(dir.path().join("sys")),
            AmdDrmReader::new(dir.path().join("sys"), PciIdDb::default()),
            Arc::new(FakeNvidia {
                gpus: vec![],
                err: None,
            }),
            Some("test-node".into()),
        );
        let snap = collector.collect();
        let app = build_router(NodeHttpState {
            latest: Arc::new(RwLock::new(Some(snap))),
            started_at: Instant::now(),
            hostname: "test-node".into(),
        });

        for path in [
            "/api/v1/telemetry",
            "/api/v1/summary",
            "/health",
            "/metrics",
            "/llms.txt",
            "/openapi.json",
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "GET {path} failed");
        }

        // Every mutating method MUST return 405 Method Not Allowed with Allow: GET, HEAD
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            for path in ["/api/v1/telemetry", "/health", "/nonexistent"] {
                let res = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(method.clone())
                            .uri(path)
                            .body(Body::from("{\"evil\":true}"))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    res.status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "{method} {path} should be 405"
                );
                assert_eq!(
                    res.headers().get(axum::http::header::ALLOW).unwrap(),
                    "GET, HEAD"
                );
            }
        }
    }
}
