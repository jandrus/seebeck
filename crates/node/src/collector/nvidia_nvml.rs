use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use seebeck_protocol::{GpuMetrics, GpuPowerState, GpuVendor, SensorError};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::collector::procfs::round1;

/// Seam for NVIDIA NVML telemetry so tests can inject deterministic fake NVIDIA GPUs
/// without requiring libnvidia-ml.so.1 or physical NVIDIA hardware.
pub trait NvidiaGpuSource: Send + Sync {
    fn read_nvidia_gpus(&self, errors: &mut Vec<SensorError>) -> Vec<GpuMetrics>;
}

/// Real NVIDIA NVML adapter using `nvml-wrapper` runtime `dlopen("libnvidia-ml.so.1")`.
/// Degrades cleanly on AMD-only or CPU-only machines while raising a structured `SensorError`
/// if an NVIDIA GPU is detected on the PCI bus but NVML fails to initialize.
pub struct RealNvmlAdapter {
    sys_root: PathBuf,
    nvml: Mutex<Option<Nvml>>,
}

impl Default for RealNvmlAdapter {
    fn default() -> Self {
        Self::new(PathBuf::from("/sys"))
    }
}

impl RealNvmlAdapter {
    pub fn new(sys_root: PathBuf) -> Self {
        Self {
            sys_root,
            nvml: Mutex::new(None),
        }
    }

    fn has_nvidia_pci_gpu(&self) -> bool {
        if Path::new("/dev/nvidiactl").exists() {
            return true;
        }
        let pci_dir = self.sys_root.join("bus/pci/devices");
        let Ok(entries) = fs::read_dir(pci_dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let vendor = fs::read_to_string(p.join("vendor")).unwrap_or_default();
            if !vendor.trim().eq_ignore_ascii_case("0x10de") {
                continue;
            }
            // PCI Display controller class = 0x03xxxx (VGA 0x0300, 3D 0x0302)
            let class = fs::read_to_string(p.join("class")).unwrap_or_default();
            if class.trim().to_ascii_lowercase().starts_with("0x03") {
                return true;
            }
        }
        false
    }
}

impl NvidiaGpuSource for RealNvmlAdapter {
    fn read_nvidia_gpus(&self, errors: &mut Vec<SensorError>) -> Vec<GpuMetrics> {
        let mut guard = self.nvml.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            match Nvml::init() {
                Ok(instance) => *guard = Some(instance),
                Err(e) => {
                    if self.has_nvidia_pci_gpu() {
                        errors.push(SensorError {
                            component: "nvml".into(),
                            code: "nvml_init_failed".into(),
                            device: Some("nvidia".into()),
                            message: format!(
                                "NVIDIA GPU detected on PCI bus, but NVML initialization failed: {e}"
                            ),
                        });
                    }
                    return Vec::new();
                }
            }
        }

        let Some(nvml) = guard.as_ref() else {
            return Vec::new();
        };

        let count = match nvml.device_count() {
            Ok(c) => c,
            Err(e) => {
                errors.push(SensorError {
                    component: "nvml".into(),
                    code: "nvml_device_count_error".into(),
                    device: Some("nvidia".into()),
                    message: format!("Failed querying NVIDIA device count: {e}"),
                });
                // Drop cached handle so next tick retries cleanly after driver reload.
                *guard = None;
                return Vec::new();
            }
        };

        let mut gpus = Vec::with_capacity(count as usize);

        for idx in 0..count {
            let device = match nvml.device_by_index(idx) {
                Ok(d) => d,
                Err(e) => {
                    errors.push(SensorError {
                        component: "nvml".into(),
                        code: "nvml_device_error".into(),
                        device: Some(format!("nvidia:{idx}")),
                        message: format!("Failed opening NVIDIA GPU {idx}: {e}"),
                    });
                    continue;
                }
            };

            let model = device
                .name()
                .unwrap_or_else(|_| format!("NVIDIA GPU {idx}"));
            let uuid = device.uuid().ok();
            let pci_bus_id = device.pci_info().ok().map(|p| p.bus_id);

            let temp_c = match device.temperature(TemperatureSensor::Gpu) {
                Ok(t) => Some(f64::from(t)),
                Err(e) => {
                    errors.push(SensorError {
                        component: "nvml".into(),
                        code: "nvml_temp_error".into(),
                        device: Some(format!("nvidia:{idx}")),
                        message: format!("Failed reading GPU temperature for {model}: {e}"),
                    });
                    None
                }
            };

            // IMPORTANT: `utilization_rates().memory` is memory-controller activity %,
            // NOT VRAM capacity occupancy %. Always use `memory_info()` for VRAM %.
            let util_pct = device.utilization_rates().ok().map(|u| f64::from(u.gpu));

            let (vram_used_bytes, vram_total_bytes, vram_pct) = match device.memory_info() {
                Ok(mem) => {
                    let pct = if mem.total > 0 {
                        Some(
                            round1(((mem.used as f64) / (mem.total as f64)) * 100.0)
                                .clamp(0.0, 100.0),
                        )
                    } else {
                        None
                    };
                    (Some(mem.used), Some(mem.total), pct)
                }
                Err(e) => {
                    errors.push(SensorError {
                        component: "nvml".into(),
                        code: "nvml_memory_error".into(),
                        device: Some(format!("nvidia:{idx}")),
                        message: format!("Failed reading VRAM usage for {model}: {e}"),
                    });
                    (None, None, None)
                }
            };

            let power_watts = device
                .power_usage()
                .ok()
                .map(|mw| round1(f64::from(mw) / 1000.0));

            let fan_pct = device.fan_speed(0).ok().map(f64::from);

            gpus.push(GpuMetrics {
                index: idx,
                vendor: GpuVendor::Nvidia,
                model,
                uuid,
                pci_bus_id,
                power_state: GpuPowerState::Active,
                temp_c,
                hotspot_temp_c: None,
                memory_temp_c: None,
                util_pct,
                vram_used_bytes,
                vram_total_bytes,
                vram_pct,
                power_watts,
                fan_pct,
            });
        }

        gpus
    }
}
