mod disks;

use super::*;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use collector::amd_drm::AmdDrmReader;
use collector::hwmon::HwmonReader;
use collector::pci_ids::PciIdDb;
use collector::procfs::ProcfsReader;
use collector::{DiskScans, GpuSample, GpuSource, HostSample, HostSource, LinuxHost};
use config::{ConfigError, NodeConfig};
use disks::no_disks;
use sampler::Sampler;
use seebeck_protocol::{
    CpuMetrics, CpuVendor, GpuMetrics, GpuPowerState, GpuVendor, MemoryMetrics, NodeHealth,
    NodeSnapshot,
};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use tempfile::TempDir;
use tower::ServiceExt;

struct FakeGpus(GpuSample);

impl GpuSource for FakeGpus {
    fn name(&self) -> &'static str {
        "nvml"
    }
    fn read_gpus(&self) -> GpuSample {
        self.0.clone()
    }
}

fn nvidia_gpu(uuid: &str, temp: f64) -> GpuMetrics {
    GpuMetrics {
        index: 0,
        vendor: GpuVendor::Nvidia,
        model: "NVIDIA GeForce RTX 4090".into(),
        uuid: Some(uuid.into()),
        pci_bus_id: Some("0000:01:00.0".into()),
        power_state: GpuPowerState::Active,
        temp_c: Some(temp),
        hotspot_temp_c: None,
        memory_temp_c: None,
        util_pct: Some(88.0),
        vram_used_bytes: Some(20_000_000_000),
        vram_total_bytes: Some(24_000_000_000),
        vram_pct: Some(83.3),
        power_watts: Some(340.0),
        fan_pct: Some(55.0),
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

    let collector = TelemetryCollector::new(
        Arc::new(LinuxHost::new(
            ProcfsReader::new(proc.clone(), os_rel),
            HwmonReader::new(sys.clone()),
        )),
        vec![
            Arc::new(FakeGpus(GpuSample {
                gpus: vec![nvidia_gpu("GPU-1234", 67.0)],
                ..Default::default()
            })),
            Arc::new(AmdDrmReader::new(sys, PciIdDb::default())),
        ],
        no_disks(),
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

// ---------- CPU, hwmon and GPU readers ----------

#[test]
fn guest_time_is_not_counted_twice() {
    let dir = TempDir::new().unwrap();
    let procfs = ProcfsReader::new(dir.path().into(), dir.path().join("os"));
    let read = |line: &str| {
        write_fixture(dir.path(), "stat", line);
        procfs.read_cpu_jiffies(&mut Vec::new()).unwrap()
    };
    // Linux already includes guest time in `user`: 50 of 100 ticks were busy.
    let before = read("cpu  0 0 0 0 0 0 0 0 0 0\n");
    let after = read("cpu  50 0 0 50 0 0 0 0 50 0\n");
    assert_eq!(
        collector::procfs::cpu_usage_delta(before, after),
        Some(50.0)
    );
}

#[test]
fn a_machine_without_a_cpu_sensor_reports_a_capability_not_an_error() {
    let dir = TempDir::new().unwrap();
    let temps = HwmonReader::new(dir.path().into()).read_cpu_temps();
    assert_eq!(temps.primary_temp_c, None);
    assert_eq!(temps.errors, vec![]);
    assert_eq!(temps.unsupported.len(), 1);
    assert_eq!(temps.unsupported[0].reading, "cpu.temp_c");
}

#[test]
fn a_cpu_sensor_that_fails_to_read_is_an_error() {
    let dir = TempDir::new().unwrap();
    write_fixture(dir.path(), "class/hwmon/hwmon0/name", "k10temp\n");
    write_fixture(dir.path(), "class/hwmon/hwmon0/temp1_input", "garbage\n");
    let temps = HwmonReader::new(dir.path().into()).read_cpu_temps();
    assert_eq!(temps.errors.len(), 1);
    assert_eq!(temps.unsupported, vec![]);
}

fn amd_card(root: &Path, runtime_status: &str) {
    let dev = "class/drm/card0/device";
    write_fixture(root, &format!("{dev}/vendor"), "0x1002\n");
    write_fixture(root, &format!("{dev}/device"), "0x744c\n");
    write_fixture(
        root,
        &format!("{dev}/uevent"),
        "DRIVER=amdgpu\nPCI_SLOT_NAME=0000:03:00.0\n",
    );
    write_fixture(root, &format!("{dev}/power/runtime_status"), runtime_status);
    write_fixture(root, &format!("{dev}/gpu_busy_percent"), "72\n");
    write_fixture(root, &format!("{dev}/mem_info_vram_total"), "1000\n");
    write_fixture(root, &format!("{dev}/hwmon/hwmon2/temp1_input"), "64000\n");
}

#[test]
fn a_suspended_amd_gpu_is_listed_but_not_read() {
    let dir = TempDir::new().unwrap();
    amd_card(dir.path(), "suspended\n");
    let sample = AmdDrmReader::new(dir.path().into(), PciIdDb::default()).read_gpus();
    assert_eq!(sample.gpus.len(), 1);
    let gpu = &sample.gpus[0];
    assert_eq!(gpu.power_state, GpuPowerState::Suspended);
    assert_eq!(gpu.clone(), gpu.clone().without_readings());
    assert_eq!(sample.errors, vec![]);

    amd_card(dir.path(), "active\n");
    let sample = AmdDrmReader::new(dir.path().into(), PciIdDb::default()).read_gpus();
    assert_eq!(sample.gpus[0].util_pct, Some(72.0));
    assert_eq!(sample.gpus[0].temp_c, Some(64.0));
}

#[test]
fn an_amd_gpu_whose_id_cannot_be_read_gets_no_invented_one() {
    let dir = TempDir::new().unwrap();
    amd_card(dir.path(), "active\n");
    let uuid = || {
        AmdDrmReader::new(dir.path().into(), PciIdDb::default())
            .read_gpus()
            .gpus[0]
            .uuid
            .clone()
    };
    // Older cards have no such file, so the address is the best there is.
    assert_eq!(uuid().as_deref(), Some("amd-0000:03:00.0"));
    let id = "class/drm/card0/device/unique_id";
    write_fixture(dir.path(), id, "9f8e7d6c5b4a3210\n");
    assert_eq!(uuid().as_deref(), Some("9f8e7d6c5b4a3210"));
    // The driver refuses for a moment, for example while it resets the card.
    write_fixture(dir.path(), id, "\n");
    assert_eq!(uuid(), None);
}

#[test]
fn an_amd_reading_the_chip_lacks_is_not_a_fault() {
    use collector::amd_drm::{Reading, classify};
    let failed_with = |errno| classify(Err(std::io::Error::from_raw_os_error(errno)));
    assert_eq!(classify(Ok("42\n".into())), Reading::Value(42));
    // EOPNOTSUPP and EINVAL: the driver has no such reading for this card.
    assert_eq!(failed_with(95), Reading::Unsupported);
    assert_eq!(failed_with(22), Reading::Unsupported);
    // EPERM comes during a reset, EIO from a broken card.
    assert!(matches!(failed_with(1), Reading::Failed(_)));
    assert!(matches!(failed_with(5), Reading::Failed(_)));
    assert!(matches!(classify(Ok("n/a".into())), Reading::Failed(_)));
}

fn nvidia_pci_device(root: &Path, address: &str, driver: Option<&str>) {
    let dev = format!("bus/pci/devices/{address}");
    write_fixture(root, &format!("{dev}/vendor"), "0x10de\n");
    write_fixture(root, &format!("{dev}/class"), "0x030000\n");
    if let Some(driver) = driver {
        let target = root.join("bus/pci/drivers").join(driver);
        fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(target, root.join(dev).join("driver")).unwrap();
    }
}

#[test]
fn an_nvidia_gpu_handed_to_another_driver_is_not_a_fault() {
    use collector::nvidia_nvml::missing_nvml;
    let no_dev = PathBuf::from("/nonexistent");

    let passed_through = TempDir::new().unwrap();
    nvidia_pci_device(passed_through.path(), "0000:01:00.0", Some("vfio-pci"));
    let sample = missing_nvml(passed_through.path(), &no_dev, "library not found");
    assert_eq!(sample.errors, vec![]);
    assert_eq!(sample.unsupported.len(), 1);
    assert!(sample.unsupported[0].reason.contains("vfio-pci"));

    for driver in [Some("nvidia"), None] {
        let broken = TempDir::new().unwrap();
        nvidia_pci_device(broken.path(), "0000:01:00.0", driver);
        let sample = missing_nvml(broken.path(), &no_dev, "driver mismatch");
        assert_eq!(sample.errors.len(), 1, "driver {driver:?}");
        assert_eq!(sample.errors[0].code, "nvml_init_failed");
    }

    let none = TempDir::new().unwrap();
    let sample = missing_nvml(none.path(), &no_dev, "library not found");
    assert_eq!((sample.errors.len(), sample.unsupported.len()), (0, 0));
}

// ---------- Sampler ----------

fn host_sample(temp: f64) -> HostSample {
    HostSample {
        hostname: "rig-01".into(),
        os_pretty: "Test Linux".into(),
        kernel: "6.12".into(),
        uptime_sec: 1,
        cpu: CpuMetrics {
            model: "Test CPU".into(),
            vendor: CpuVendor::Amd,
            logical_cores: 8,
            physical_cores: None,
            usage_pct: Some(10.0),
            temp_c: Some(temp),
            temp_source: None,
            sensors: vec![],
        },
        memory: MemoryMetrics {
            total_bytes: 100,
            used_bytes: 50,
            available_bytes: 50,
            usage_pct: 50.0,
        },
        errors: vec![],
        unsupported: vec![],
    }
}

struct CountingHost(AtomicUsize);
impl HostSource for CountingHost {
    fn read_host(&self) -> HostSample {
        self.0.fetch_add(1, Ordering::SeqCst);
        host_sample(50.0)
    }
}

/// Answers once, then blocks like a driver call that never returns.
struct HangingGpus {
    calls: Arc<AtomicUsize>,
    release: std::sync::Mutex<mpsc::Receiver<()>>,
}
impl GpuSource for HangingGpus {
    fn name(&self) -> &'static str {
        "nvml"
    }
    fn read_gpus(&self) -> GpuSample {
        if self.calls.fetch_add(1, Ordering::SeqCst) > 0 {
            let _ = self.release.lock().unwrap().recv();
        }
        GpuSample {
            gpus: vec![nvidia_gpu("GPU-1", 70.0)],
            ..Default::default()
        }
    }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_hung_gpu_driver_blocks_only_itself_and_is_reported() {
    let host = Arc::new(CountingHost(AtomicUsize::new(0)));
    let gpu_calls = Arc::new(AtomicUsize::new(0));
    let (release, blocked) = mpsc::channel();
    let collector = Arc::new(TelemetryCollector::new(
        host.clone(),
        vec![Arc::new(HangingGpus {
            calls: gpu_calls.clone(),
            release: std::sync::Mutex::new(blocked),
        })],
        no_disks(),
        None,
    ));
    let sampler = Sampler::start(collector, Duration::from_millis(10));
    wait_for("first snapshot", || {
        sampler.snapshot(Instant::now()).is_some()
    });
    wait_for("gpu read to hang", || gpu_calls.load(Ordering::SeqCst) == 2);

    // CPU readings continue, and only one read is stuck.
    let seen = host.0.load(Ordering::SeqCst);
    wait_for("more cpu reads", || {
        host.0.load(Ordering::SeqCst) > seen + 3
    });
    assert_eq!(
        gpu_calls.load(Ordering::SeqCst),
        2,
        "stuck reads must not pile up"
    );

    // The GPU's last reading has expired, the CPU's has not.
    let later = Instant::now() + sampler.stall_after() - Duration::from_millis(5);
    std::thread::sleep(Duration::from_millis(30));
    let snap = sampler.snapshot(later.max(Instant::now()));
    let snap = snap.expect("the host is still reporting");
    assert_eq!(snap.gpus.len(), 1, "the GPU is still installed");
    assert_eq!(
        snap.gpus[0].temp_c, None,
        "its old reading must not be repeated"
    );
    assert_eq!(snap.sensor_errors.len(), 1);
    assert_eq!(snap.sensor_errors[0].code, "collector_stalled");
    assert_eq!(snap.sensor_errors[0].component, "nvml");
    drop(release);
}

struct HangingHost(std::sync::Mutex<mpsc::Receiver<()>>);
impl HostSource for HangingHost {
    fn read_host(&self) -> HostSample {
        let _ = self.0.lock().unwrap().recv();
        host_sample(50.0)
    }
}

#[test]
fn a_host_read_that_never_returns_is_noticed_without_a_first_sample() {
    let (release, blocked) = mpsc::channel();
    let host = Arc::new(HangingHost(std::sync::Mutex::new(blocked)));
    let collector = Arc::new(TelemetryCollector::new(host, vec![], no_disks(), None));
    let sampler = Sampler::start(collector, Duration::from_secs(5));
    let now = Instant::now();
    assert_eq!(sampler.health(now).status, "starting");
    let late = now + sampler.stall_after() + Duration::from_secs(1);
    let health = sampler.health(late);
    assert_eq!((health.status.as_str(), health.ready), ("stalled", false));
    drop(release);
}

#[test]
fn when_every_source_stops_the_timestamp_stops_and_health_fails() {
    let sampler = Sampler::idle(
        host_sample(97.0),
        vec![],
        DiskScans::default(),
        Duration::from_secs(5),
    );
    let start = Instant::now();
    let fresh = sampler.snapshot(start).unwrap();
    assert_eq!(fresh.cpu.temp_c, Some(97.0));
    assert_eq!(sampler.health(start).status, "ok");

    let much_later = start + Duration::from_secs(600);
    let stale = sampler.snapshot(much_later).unwrap();
    assert_eq!(stale.collected_at, fresh.collected_at);
    assert_eq!(stale.cpu.temp_c, None);
    assert_eq!(stale.memory.total_bytes, 0);
    let health = sampler.health(much_later);
    assert_eq!((health.status.as_str(), health.ready), ("stalled", false));
    assert!(health.snapshot_age_sec.unwrap() >= 600);
}

// ---------- HTTP ----------

fn test_router(allow_from: &[&str]) -> axum::Router {
    let sampler = Sampler::idle(
        host_sample(50.0),
        vec![(
            "nvml",
            GpuSample {
                gpus: vec![nvidia_gpu("GPU-1", 70.0)],
                ..Default::default()
            },
        )],
        DiskScans::default(),
        Duration::from_secs(5),
    );
    build_router(NodeHttpState {
        sampler,
        allow_from: Arc::new(allow_from.iter().map(|s| s.parse().unwrap()).collect()),
    })
}

fn request(method: Method, path: &str, peer: &str) -> Request<Body> {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap();
    let peer: SocketAddr = peer.parse().unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    req
}

#[tokio::test]
async fn node_http_enforces_strict_get_head_only() {
    let app = test_router(&[]);
    for path in [
        "/api/v1/telemetry",
        "/api/v1/summary",
        "/health",
        "/metrics",
        "/llms.txt",
        "/openapi.json",
    ] {
        for method in [Method::GET, Method::HEAD] {
            let res = app
                .clone()
                .oneshot(request(method.clone(), path, "127.0.0.1:1"))
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "{method} {path} failed");
        }
    }
    // Every other method is 405, for any path and any caller.
    let restricted = test_router(&["10.0.1.5"]);
    for app in [app, restricted] {
        for method in [
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::OPTIONS,
        ] {
            for path in ["/api/v1/telemetry", "/health", "/nonexistent"] {
                let res = app
                    .clone()
                    .oneshot(request(method.clone(), path, "10.9.9.9:1"))
                    .await
                    .unwrap();
                assert_eq!(
                    res.status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "{method} {path}"
                );
                assert_eq!(res.headers()["allow"], "GET, HEAD");
            }
        }
    }
}

#[tokio::test]
async fn allow_from_limits_who_can_read() {
    let app = test_router(&[
        "10.0.1.5",
        "192.168.7.0/24",
        "fd00::/8",
        // IPv4 written as IPv6, as some tools show it.
        "::ffff:10.9.0.1",
        "::ffff:10.8.0.0/112",
    ]);
    for (peer, expected) in [
        ("10.0.1.5:4000", StatusCode::OK),
        ("10.0.1.6:4000", StatusCode::FORBIDDEN),
        ("192.168.7.99:4000", StatusCode::OK),
        ("[::ffff:10.0.1.5]:4000", StatusCode::OK),
        ("[::ffff:10.0.1.6]:4000", StatusCode::FORBIDDEN),
        ("[fd00::1]:4000", StatusCode::OK),
        ("10.9.0.1:4000", StatusCode::OK),
        ("10.8.0.1:4000", StatusCode::OK),
        ("10.7.0.1:4000", StatusCode::FORBIDDEN),
        // Local diagnostics always work.
        ("127.0.0.1:4000", StatusCode::OK),
        ("[::1]:4000", StatusCode::OK),
    ] {
        for path in ["/api/v1/telemetry", "/metrics", "/health"] {
            let res = app
                .clone()
                .oneshot(request(Method::GET, path, peer))
                .await
                .unwrap();
            assert_eq!(res.status(), expected, "{peer} {path}");
        }
    }
    // An unknown caller is refused when a list is set, not let through.
    let mut anonymous = request(Method::GET, "/metrics", "127.0.0.1:1");
    anonymous.extensions_mut().clear();
    let res = app.oneshot(anonymous).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

async fn json(app: axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
    let res = app
        .oneshot(request(Method::GET, path, "127.0.0.1:1"))
        .await
        .unwrap();
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn telemetry_and_health_describe_the_same_sample() {
    let (_, body) = json(test_router(&[]), "/api/v1/telemetry").await;
    let snap: NodeSnapshot = serde_json::from_value(body).unwrap();
    assert_eq!(snap.sample_interval_sec, Some(5));
    let (status, body) = json(test_router(&[]), "/health").await;
    let health: NodeHealth = serde_json::from_value(body).unwrap();
    assert_eq!((status, health.ready), (StatusCode::OK, true));
}

#[tokio::test]
async fn the_openapi_document_has_no_broken_references() {
    let (_, doc) = json(test_router(&[]), "/openapi.json").await;
    fn walk<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a str>) {
        match v {
            serde_json::Value::Object(m) => {
                out.extend(m.get("$ref").and_then(|r| r.as_str()));
                m.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut refs = Vec::new();
    walk(&doc, &mut refs);
    assert!(!refs.is_empty());
    for r in refs {
        assert!(doc.pointer(r.trim_start_matches('#')).is_some(), "{r}");
    }
}

// ---------- Configuration and setup ----------

fn setup_options(path: &Path) -> setup::SetupOptions {
    setup::SetupOptions {
        config_path: path.into(),
        bind: None,
        poll_interval_sec: None,
        hostname_override: None,
        non_interactive: true,
        allow_from: vec![],
    }
}

#[test]
fn setup_refuses_to_replace_a_config_it_cannot_read() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("node.toml");
    fs::write(&path, "bind = 0.0.0.0:9110\n").unwrap();
    assert!(setup::run_setup(setup_options(&path)).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "bind = 0.0.0.0:9110\n");
}

#[test]
fn setup_leaves_a_config_alone_that_already_says_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("node.toml");
    let written = "# my notes\nallow_from = [\"10.0.1.5\"]\n";
    fs::write(&path, written).unwrap();
    setup::run_setup(setup_options(&path)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), written);
}

#[test]
fn a_config_managed_by_the_system_says_where_to_change_it() {
    let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
    let read_only = std::io::Error::from(std::io::ErrorKind::ReadOnlyFilesystem);
    let path = Path::new("/etc/seebeck/node.toml");
    assert!(!ConfigError::write(path, full).to_string().contains("NixOS"));
    let text = ConfigError::write(path, read_only).to_string();
    assert!(text.contains("/etc/seebeck/node.toml"), "{text}");
    assert!(text.contains("services.seebeck-node.settings"), "{text}");
}

#[test]
fn setup_saves_allow_from_and_keeps_it_on_a_later_run() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("node.toml");
    let mut opts = setup_options(&path);
    opts.allow_from = vec!["10.0.1.5".into(), "192.168.7.0/24".into()];
    setup::run_setup(opts).unwrap();
    let mut opts = setup_options(&path);
    opts.poll_interval_sec = Some(7);
    setup::run_setup(opts).unwrap();
    let cfg = NodeConfig::load_or_default(&path).unwrap();
    assert_eq!(cfg.poll_interval_sec, 7);
    assert_eq!(cfg.allow_from, vec!["10.0.1.5", "192.168.7.0/24"]);
}

#[test]
fn allow_from_can_be_cleared_with_any() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("node.toml");
    for (given, saved) in [("10.0.1.5", vec!["10.0.1.5"]), ("any", vec![])] {
        let mut opts = setup_options(&path);
        opts.allow_from = vec![given.into()];
        assert_eq!(setup::run_setup(opts).unwrap().allow_from, saved);
    }
}

#[test]
fn a_config_that_cannot_be_reached_is_not_treated_as_absent() {
    let dir = TempDir::new().unwrap();
    assert!(NodeConfig::load_or_default(&dir.path().join("none.toml")).is_ok());
    // Like a directory without access, but this also fails for root.
    fs::write(dir.path().join("file"), "").unwrap();
    assert!(NodeConfig::load_or_default(&dir.path().join("file/node.toml")).is_err());
}

#[test]
fn a_config_mistake_is_an_error() {
    let parse = |body: &str| {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("node.toml");
        fs::write(&path, body).unwrap();
        NodeConfig::load_or_default(&path)
    };
    // A typo here would otherwise leave the node open to everyone.
    assert!(parse("allow_form = [\"10.0.1.5\"]\n").is_err());
    assert!(parse("allow_from = [\"10.0.1.999\"]\n").is_err());
    assert!(parse("bind = \"9110\"\n").is_err());
    assert!(parse("bind = \"0.0.0.0:9110\"\npoll_interval_sec = 5\n").is_ok());
}
