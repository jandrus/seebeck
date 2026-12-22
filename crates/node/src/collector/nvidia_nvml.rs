use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::error::NvmlError;
use seebeck_protocol::{GpuMetrics, GpuPowerState, GpuVendor, SensorError, UnsupportedReading};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::collector::procfs::round1;
use crate::collector::{GpuSample, GpuSource};

/// Reads NVIDIA GPUs through NVML, loading `libnvidia-ml.so.1` at run time.
/// Machines without NVIDIA hardware need neither the library nor the driver.
pub struct NvmlReader {
    sys_root: PathBuf,
    dev_root: PathBuf,
    nvml: Mutex<Option<Nvml>>,
}

impl Default for NvmlReader {
    fn default() -> Self {
        Self {
            sys_root: PathBuf::from("/sys"),
            dev_root: PathBuf::from("/dev"),
            nvml: Mutex::new(None),
        }
    }
}

/// Kernel drivers that take an NVIDIA GPU away from NVML on purpose.
const OTHER_DRIVERS: &[&str] = &[
    "vfio-pci",
    "nouveau",
    "nova_core",
    "pci-stub",
    "xen-pciback",
];

/// What it means that NVML would not start on this machine.
///
/// A GPU handed to a virtual machine or run by nouveau is not a fault. A GPU that
/// belongs to the NVIDIA driver, or that no driver claimed, is.
pub fn missing_nvml(sys_root: &Path, dev_root: &Path, error: &str) -> GpuSample {
    let mut sample = GpuSample::default();
    let mut expected = false;

    for dev in nvidia_display_devices(sys_root) {
        let driver = fs::read_link(dev.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        match driver {
            Some(d) if OTHER_DRIVERS.contains(&d.as_str()) => {
                sample.unsupported.push(UnsupportedReading {
                    reading: "gpu".into(),
                    device: dev.file_name().map(|n| n.to_string_lossy().into_owned()),
                    reason: format!("This NVIDIA GPU is used by the {d} driver, not NVIDIA's"),
                });
            }
            _ => expected = true,
        }
    }
    // Containers may see the control device without the PCI bus.
    if sample.unsupported.is_empty() && dev_root.join("nvidiactl").exists() {
        expected = true;
    }
    if expected {
        sample.errors.push(SensorError {
            component: "nvml".into(),
            code: "nvml_init_failed".into(),
            device: Some("nvidia".into()),
            message: format!(
                "NVIDIA GPU detected on PCI bus, but NVML initialization failed: {error}"
            ),
        });
    }
    sample
}

fn nvidia_display_devices(sys_root: &Path) -> Vec<PathBuf> {
    let read = |p: PathBuf| fs::read_to_string(p).unwrap_or_default();
    let Ok(entries) = fs::read_dir(sys_root.join("bus/pci/devices")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        // Vendor NVIDIA, class 0x03xxxx: a display controller (VGA or 3D).
        .filter(|p| read(p.join("vendor")).trim().eq_ignore_ascii_case("0x10de"))
        .filter(|p| read(p.join("class")).trim().starts_with("0x03"))
        .collect()
}

impl GpuSource for NvmlReader {
    fn name(&self) -> &'static str {
        "nvml"
    }

    fn read_gpus(&self) -> GpuSample {
        let mut guard = self.nvml.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            match Nvml::init() {
                Ok(instance) => *guard = Some(instance),
                Err(e) => return missing_nvml(&self.sys_root, &self.dev_root, &e.to_string()),
            }
        }
        let Some(nvml) = guard.as_ref() else {
            return GpuSample::default();
        };
        match read_devices(nvml) {
            Ok(sample) => sample,
            Err(e) => {
                // Drop the handle so the next read starts cleanly after a driver reload.
                *guard = None;
                GpuSample {
                    errors: vec![sensor_error(
                        "nvml_device_count_error",
                        "nvidia".into(),
                        format!("Failed querying NVIDIA device count: {e}"),
                    )],
                    ..Default::default()
                }
            }
        }
    }
}

fn sensor_error(code: &str, device: String, message: String) -> SensorError {
    SensorError {
        component: "nvml".into(),
        code: code.into(),
        device: Some(device),
        message,
    }
}

/// Keeps the value, or records why it is missing: a card that cannot supply a
/// reading is a capability, anything else is a failed read.
fn reading<T>(
    result: Result<T, NvmlError>,
    sample: &mut GpuSample,
    device: &str,
    model: &str,
    (code, name): (&str, &str),
) -> Option<T> {
    match result {
        Ok(v) => Some(v),
        Err(NvmlError::NotSupported) => {
            sample.unsupported.push(UnsupportedReading {
                reading: name.into(),
                device: Some(device.into()),
                reason: format!("{model} does not supply this reading"),
            });
            None
        }
        Err(e) => {
            sample.errors.push(sensor_error(
                code,
                device.into(),
                format!("Failed reading {name} for {model}: {e}"),
            ));
            None
        }
    }
}

fn read_devices(nvml: &Nvml) -> Result<GpuSample, NvmlError> {
    let mut sample = GpuSample::default();
    for idx in 0..nvml.device_count()? {
        let label = format!("nvidia:{idx}");
        let device = match nvml.device_by_index(idx) {
            Ok(d) => d,
            Err(e) => {
                sample.errors.push(sensor_error(
                    "nvml_device_error",
                    label,
                    format!("Failed opening NVIDIA GPU {idx}: {e}"),
                ));
                continue;
            }
        };
        let model = device
            .name()
            .unwrap_or_else(|_| format!("NVIDIA GPU {idx}"));
        let s = &mut sample;

        let temp_c = reading(
            device.temperature(TemperatureSensor::Gpu),
            s,
            &label,
            &model,
            ("nvml_temp_error", "gpu.temp_c"),
        )
        .map(f64::from);

        // `utilization_rates().memory` is memory-controller activity, not VRAM
        // occupancy. VRAM use comes from `memory_info()`.
        let util_pct = reading(
            device.utilization_rates(),
            s,
            &label,
            &model,
            ("nvml_utilization_error", "gpu.util_pct"),
        )
        .map(|u| f64::from(u.gpu));

        let memory = reading(
            device.memory_info(),
            s,
            &label,
            &model,
            ("nvml_memory_error", "gpu.vram_pct"),
        );

        let gpu = GpuMetrics {
            index: idx,
            vendor: GpuVendor::Nvidia,
            uuid: device.uuid().ok(),
            pci_bus_id: device.pci_info().ok().map(|p| p.bus_id),
            model,
            power_state: GpuPowerState::Active,
            temp_c,
            hotspot_temp_c: None,
            memory_temp_c: None,
            util_pct,
            vram_used_bytes: memory.as_ref().map(|m| m.used),
            vram_total_bytes: memory.as_ref().map(|m| m.total),
            vram_pct: memory
                .filter(|m| m.total > 0)
                .map(|m| round1(m.used as f64 / m.total as f64 * 100.0).clamp(0.0, 100.0)),
            power_watts: device
                .power_usage()
                .ok()
                .map(|mw| round1(f64::from(mw) / 1000.0)),
            fan_pct: device.fan_speed(0).ok().map(f64::from),
        };
        sample.gpus.push(gpu);
    }
    Ok(sample)
}
