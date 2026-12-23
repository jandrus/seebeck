pub mod amd_drm;
pub mod hwmon;
pub mod nvidia_nvml;
pub mod pci_ids;
pub mod procfs;

use jiff::Timestamp;
use seebeck_protocol::{
    CheckStatus, CpuMetrics, DoctorCheck, DoctorReport, GpuMetrics, GpuVendor, MemoryMetrics,
    NodeSnapshot, SCHEMA_VERSION, SensorError, UnsupportedReading,
};
use std::sync::{Arc, Mutex};

use amd_drm::AmdDrmReader;
use hwmon::HwmonReader;
use nvidia_nvml::NvmlReader;
use procfs::{CpuJiffies, ProcfsReader, cpu_usage_delta};

/// Everything read from the machine itself: identity, CPU and memory.
#[derive(Debug, Clone)]
pub struct HostSample {
    pub hostname: String,
    pub os_pretty: String,
    pub kernel: String,
    pub uptime_sec: u64,
    pub cpu: CpuMetrics,
    pub memory: MemoryMetrics,
    pub errors: Vec<SensorError>,
    pub unsupported: Vec<UnsupportedReading>,
}

/// Everything read from one GPU driver.
#[derive(Debug, Clone, Default)]
pub struct GpuSample {
    pub gpus: Vec<GpuMetrics>,
    pub errors: Vec<SensorError>,
    pub unsupported: Vec<UnsupportedReading>,
}

/// Operating-system seam for CPU, memory and identity.
pub trait HostSource: Send + Sync {
    fn read_host(&self) -> HostSample;
}

/// Seam for one GPU driver. Each source is read on its own thread, so a call that
/// never returns blocks only that source.
pub trait GpuSource: Send + Sync {
    /// Component name used in sensor errors.
    fn name(&self) -> &'static str;
    fn read_gpus(&self) -> GpuSample;
}

/// Reads this machine's hardware. OS-specific access sits behind the two source traits.
pub struct TelemetryCollector {
    host: Arc<dyn HostSource>,
    gpus: Vec<Arc<dyn GpuSource>>,
    hostname_override: Option<String>,
}

impl TelemetryCollector {
    /// The sources for the operating system this was built for.
    pub fn system(hostname_override: Option<String>) -> Self {
        Self::new(
            Arc::new(LinuxHost::default()),
            vec![
                Arc::new(NvmlReader::default()),
                Arc::new(AmdDrmReader::default()),
            ],
            hostname_override,
        )
    }

    pub fn new(
        host: Arc<dyn HostSource>,
        gpus: Vec<Arc<dyn GpuSource>>,
        hostname_override: Option<String>,
    ) -> Self {
        Self {
            host,
            gpus,
            hostname_override: hostname_override.filter(|s| !s.trim().is_empty()),
        }
    }

    pub fn read_host(&self) -> HostSample {
        let mut sample = self.host.read_host();
        if let Some(name) = &self.hostname_override {
            sample.hostname = name.clone();
        }
        sample
    }

    pub fn gpu_sources(&self) -> &[Arc<dyn GpuSource>] {
        &self.gpus
    }

    /// Reads every source once, in turn.
    pub fn collect(&self) -> NodeSnapshot {
        let gpus = self.gpus.iter().map(|g| g.read_gpus()).collect();
        assemble(self.read_host(), gpus, Timestamp::now(), None)
    }

    pub fn doctor(&self) -> DoctorReport {
        // Warm CPU jiffies sample once so doctor can verify cpu_usage_pct too
        let _ = self.collect();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let snap = self.collect();

        let mut checks = Vec::new();
        checks.push(DoctorCheck {
            name: "cpu_identity".into(),
            status: CheckStatus::Ok,
            detail: format!(
                "{} ({:?}, {} logical cores)",
                snap.cpu.model, snap.cpu.vendor, snap.cpu.logical_cores
            ),
        });
        checks.push(DoctorCheck {
            name: "cpu_temperature".into(),
            status: if snap.cpu.temp_c.is_some() {
                CheckStatus::Ok
            } else {
                CheckStatus::Warn
            },
            detail: match (snap.cpu.temp_c, &snap.cpu.temp_source) {
                (Some(t), Some(src)) => format!("{t:.1}°C via {src}"),
                _ => "No trusted CPU temperature sensor detected".into(),
            },
        });
        checks.push(DoctorCheck {
            name: "memory".into(),
            status: if snap.memory.total_bytes > 0 {
                CheckStatus::Ok
            } else {
                CheckStatus::Error
            },
            detail: format!(
                "{:.1}% used ({:.1} / {:.1} GiB)",
                snap.memory.usage_pct,
                snap.memory.used_bytes as f64 / 1_073_741_824.0,
                snap.memory.total_bytes as f64 / 1_073_741_824.0
            ),
        });

        let nv_count = snap
            .gpus
            .iter()
            .filter(|g| g.vendor == GpuVendor::Nvidia)
            .count();
        let amd_count = snap
            .gpus
            .iter()
            .filter(|g| g.vendor == GpuVendor::Amd)
            .count();
        checks.push(DoctorCheck {
            name: "gpus".into(),
            status: CheckStatus::Ok,
            detail: if snap.gpus.is_empty() {
                "0 GPUs detected (CPU-only host)".into()
            } else {
                let list: Vec<String> = snap
                    .gpus
                    .iter()
                    .map(|g| {
                        format!(
                            "GPU {}: {} ({:?}, temp={:?}°C)",
                            g.index, g.model, g.vendor, g.temp_c
                        )
                    })
                    .collect();
                format!(
                    "{} GPU(s) ({} NVIDIA, {} AMD): {}",
                    snap.gpus.len(),
                    nv_count,
                    amd_count,
                    list.join("; ")
                )
            },
        });

        for u in &snap.unsupported {
            checks.push(DoctorCheck {
                name: format!("unsupported:{}", u.reading),
                status: CheckStatus::Ok,
                detail: match &u.device {
                    Some(d) => format!("{d}: {}", u.reason),
                    None => u.reason.clone(),
                },
            });
        }

        if snap.sensor_errors.is_empty() {
            checks.push(DoctorCheck {
                name: "sensor_errors".into(),
                status: CheckStatus::Ok,
                detail: "0 sensor errors".into(),
            });
        } else {
            for err in &snap.sensor_errors {
                checks.push(DoctorCheck {
                    name: format!("sensor_error:{}", err.code),
                    status: CheckStatus::Warn,
                    detail: err.message.clone(),
                });
            }
        }

        let ok = checks.iter().all(|c| c.status != CheckStatus::Error);
        DoctorReport {
            ok,
            component: "seebeck-node".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            checks,
        }
    }
}

/// Combines the sources' samples into one snapshot.
pub fn assemble(
    host: HostSample,
    gpu_samples: Vec<GpuSample>,
    collected_at: Timestamp,
    sample_interval_sec: Option<u64>,
) -> NodeSnapshot {
    let mut gpus = Vec::new();
    let mut sensor_errors = host.errors;
    let mut unsupported = host.unsupported;
    for sample in gpu_samples {
        gpus.extend(sample.gpus);
        sensor_errors.extend(sample.errors);
        unsupported.extend(sample.unsupported);
    }
    // Display position across drivers. `GpuMetrics::stable_id` is the identity.
    for (i, gpu) in gpus.iter_mut().enumerate() {
        gpu.index = i as u32;
    }
    NodeSnapshot {
        schema_version: SCHEMA_VERSION,
        node_version: env!("CARGO_PKG_VERSION").to_string(),
        hostname: host.hostname,
        os_pretty: host.os_pretty,
        kernel: host.kernel,
        uptime_sec: host.uptime_sec,
        collected_at,
        sample_interval_sec,
        cpu: host.cpu,
        memory: host.memory,
        gpus,
        filesystems: None,
        nvme: None,
        sensor_errors,
        unsupported,
    }
}

/// Linux CPU, memory and identity from procfs and hwmon.
#[derive(Default)]
pub struct LinuxHost {
    procfs: ProcfsReader,
    hwmon: HwmonReader,
    prev_jiffies: Mutex<Option<CpuJiffies>>,
}

impl LinuxHost {
    #[cfg(test)]
    pub fn new(procfs: ProcfsReader, hwmon: HwmonReader) -> Self {
        Self {
            procfs,
            hwmon,
            prev_jiffies: Mutex::new(None),
        }
    }

    fn cpu_usage(&self, errors: &mut Vec<SensorError>) -> Option<f64> {
        let current = self.procfs.read_cpu_jiffies(errors)?;
        let mut previous = self.prev_jiffies.lock().unwrap_or_else(|e| e.into_inner());
        previous
            .replace(current)
            .and_then(|p| cpu_usage_delta(p, current))
    }
}

impl HostSource for LinuxHost {
    fn read_host(&self) -> HostSample {
        let mut errors = Vec::new();
        let identity = self.procfs.read_cpu_identity();
        let usage_pct = self.cpu_usage(&mut errors);
        let memory = self.procfs.read_memory(&mut errors);
        let temps = self.hwmon.read_cpu_temps();
        errors.extend(temps.errors);

        HostSample {
            hostname: self.procfs.read_hostname(),
            os_pretty: self.procfs.read_os_pretty(),
            kernel: self.procfs.read_kernel(),
            uptime_sec: self.procfs.read_uptime_sec(),
            cpu: CpuMetrics {
                model: identity.model,
                vendor: identity.vendor,
                logical_cores: identity.logical_cores,
                physical_cores: identity.physical_cores,
                usage_pct,
                temp_c: temps.primary_temp_c,
                temp_source: temps.source,
                sensors: temps.sensors,
            },
            memory,
            errors,
            unsupported: temps.unsupported,
        }
    }
}
