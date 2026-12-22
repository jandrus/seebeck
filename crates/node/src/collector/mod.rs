pub mod amd_drm;
pub mod hwmon;
pub mod nvidia_nvml;
pub mod pci_ids;
pub mod procfs;

use chrono::Utc;
use seebeck_protocol::{
    CheckStatus, CpuMetrics, DoctorCheck, DoctorReport, GpuVendor, NodeSnapshot, SCHEMA_VERSION,
};
use std::sync::{Arc, Mutex};

use amd_drm::AmdDrmReader;
use hwmon::HwmonReader;
use nvidia_nvml::{NvidiaGpuSource, RealNvmlAdapter};
use procfs::{CpuJiffies, ProcfsReader, cpu_usage_delta};

/// Deep hardware telemetry module behind a small, deterministic interface.
/// Hides procfs, hwmon, mainline amdgpu DRM sysfs, and runtime-dlopen NVML behind one seam.
pub struct TelemetryCollector {
    procfs: ProcfsReader,
    hwmon: HwmonReader,
    amd_drm: AmdDrmReader,
    nvidia: Arc<dyn NvidiaGpuSource>,
    hostname_override: Option<String>,
    prev_jiffies: Mutex<Option<CpuJiffies>>,
}

impl TelemetryCollector {
    pub fn system(hostname_override: Option<String>) -> Self {
        Self {
            procfs: ProcfsReader::default(),
            hwmon: HwmonReader::default(),
            amd_drm: AmdDrmReader::default(),
            nvidia: Arc::new(RealNvmlAdapter::default()),
            hostname_override,
            prev_jiffies: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub fn with_sources(
        procfs: ProcfsReader,
        hwmon: HwmonReader,
        amd_drm: AmdDrmReader,
        nvidia: Arc<dyn NvidiaGpuSource>,
        hostname_override: Option<String>,
    ) -> Self {
        Self {
            procfs,
            hwmon,
            amd_drm,
            nvidia,
            hostname_override,
            prev_jiffies: Mutex::new(None),
        }
    }

    pub fn collect(&self) -> NodeSnapshot {
        let mut errors = Vec::new();
        let hostname = self
            .hostname_override
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.procfs.read_hostname());

        let cpu_id = self.procfs.read_cpu_identity();
        let curr_jiffies = self.procfs.read_cpu_jiffies(&mut errors);
        let usage_pct = {
            let mut prev_guard = self.prev_jiffies.lock().unwrap_or_else(|e| e.into_inner());
            let delta = match (*prev_guard, curr_jiffies) {
                (Some(prev), Some(curr)) => cpu_usage_delta(prev, curr),
                _ => None,
            };
            if let Some(curr) = curr_jiffies {
                *prev_guard = Some(curr);
            }
            delta
        };

        let temps = self.hwmon.read_cpu_temps(&mut errors);
        let memory = self.procfs.read_memory(&mut errors);

        let mut gpus = Vec::new();
        gpus.extend(self.nvidia.read_nvidia_gpus(&mut errors));
        gpus.extend(self.amd_drm.read_amd_gpus(&mut errors));

        // Re-index combined GPUs sequentially (0..N) across mixed NVIDIA + AMD hosts
        for (i, gpu) in gpus.iter_mut().enumerate() {
            gpu.index = i as u32;
        }

        NodeSnapshot {
            schema_version: SCHEMA_VERSION,
            node_version: env!("CARGO_PKG_VERSION").to_string(),
            hostname,
            os_pretty: self.procfs.read_os_pretty(),
            kernel: self.procfs.read_kernel(),
            uptime_sec: self.procfs.read_uptime_sec(),
            collected_at: Utc::now(),
            cpu: CpuMetrics {
                model: cpu_id.model,
                vendor: cpu_id.vendor,
                logical_cores: cpu_id.logical_cores,
                physical_cores: cpu_id.physical_cores,
                usage_pct,
                temp_c: temps.primary_temp_c,
                temp_source: temps.source,
                sensors: temps.sensors,
            },
            memory,
            gpus,
            sensor_errors: errors,
        }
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
