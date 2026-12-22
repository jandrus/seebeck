use seebeck_protocol::{
    GpuMetrics, GpuPowerState, GpuVendor, SensorError, TempSensorReading, UnsupportedReading,
};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::collector::hwmon::read_chip_temp_sensors;
use crate::collector::pci_ids::PciIdDb;
use crate::collector::procfs::round1;
use crate::collector::{GpuSample, GpuSource};

#[derive(Debug, Clone)]
pub struct AmdDrmReader {
    sys_root: PathBuf,
    pci_db: PciIdDb,
}

impl Default for AmdDrmReader {
    fn default() -> Self {
        Self::new(PathBuf::from("/sys"), PciIdDb::load_system())
    }
}

impl GpuSource for AmdDrmReader {
    fn name(&self) -> &'static str {
        "amd_drm"
    }

    fn read_gpus(&self) -> GpuSample {
        let mut sample = GpuSample::default();
        sample.gpus = self.read_amd_gpus(&mut sample.errors, &mut sample.unsupported);
        sample
    }
}

impl AmdDrmReader {
    pub fn new(sys_root: PathBuf, pci_db: PciIdDb) -> Self {
        Self { sys_root, pci_db }
    }

    /// Reads AMD GPUs directly from mainline Linux kernel `amdgpu` DRM sysfs + hwmon.
    /// Zero ROCm or external library dependency required.
    fn read_amd_gpus(
        &self,
        errors: &mut Vec<SensorError>,
        unsupported: &mut Vec<UnsupportedReading>,
    ) -> Vec<GpuMetrics> {
        let drm_dir = self.sys_root.join("class/drm");
        let Ok(entries) = fs::read_dir(&drm_dir) else {
            return Vec::new();
        };

        let mut cards: Vec<(u32, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let suffix = name.strip_prefix("card")?;
                // Exclude connector entries like `card0-DP-1`
                if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let card_num = suffix.parse::<u32>().ok()?;
                Some((card_num, e.path()))
            })
            .collect();
        cards.sort_by_key(|(n, _)| *n);

        let mut gpus = Vec::new();

        for (card_num, card_path) in cards {
            let dev_dir = card_path.join("device");
            let vendor_hex = match read_trimmed(&dev_dir.join("vendor")) {
                Some(v) => v,
                None => continue,
            };
            if !vendor_hex.eq_ignore_ascii_case("0x1002") {
                continue;
            }
            let uevent = fs::read_to_string(dev_dir.join("uevent")).unwrap_or_default();
            let is_amdgpu = uevent.lines().any(|l| l == "DRIVER=amdgpu")
                || dev_dir.join("gpu_busy_percent").exists()
                || dev_dir.join("mem_info_vram_total").exists();
            if !is_amdgpu {
                continue;
            }

            let pci_bus_id = uevent
                .lines()
                .find_map(|l| l.strip_prefix("PCI_SLOT_NAME="))
                .map(str::to_string)
                .or_else(|| {
                    fs::canonicalize(&dev_dir)
                        .ok()
                        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                });

            let device_hex = read_trimmed(&dev_dir.join("device")).unwrap_or_default();
            let subvendor_hex = read_trimmed(&dev_dir.join("subsystem_vendor"));
            let subdevice_hex = read_trimmed(&dev_dir.join("subsystem_device"));
            let model = self
                .pci_db
                .lookup_name(
                    &vendor_hex,
                    &device_hex,
                    subvendor_hex.as_deref(),
                    subdevice_hex.as_deref(),
                )
                .unwrap_or_else(|| format!("AMD GPU ({device_hex})"));

            // Older cards have no such file. A file that cannot be read now, for example
            // while the driver resets the card, leaves the id open: the monitor then
            // finds the card by its address, and an invented id would be another card.
            let id_file = dev_dir.join("unique_id");
            let uuid = if id_file.exists() {
                read_trimmed(&id_file).filter(|s| !s.is_empty())
            } else {
                pci_bus_id.as_ref().map(|b| format!("amd-{b}"))
            };

            let power_state = match read_trimmed(&dev_dir.join("power/runtime_status")).as_deref() {
                Some("suspended") => GpuPowerState::Suspended,
                Some("active") => GpuPowerState::Active,
                _ => GpuPowerState::Unknown,
            };

            // Reading a runtime-suspended card's sensors can wake it, so polling
            // would stop it from ever sleeping. List it without readings.
            if power_state == GpuPowerState::Suspended {
                gpus.push(GpuMetrics {
                    index: card_num,
                    vendor: GpuVendor::Amd,
                    model,
                    uuid,
                    pci_bus_id,
                    power_state,
                    temp_c: None,
                    hotspot_temp_c: None,
                    memory_temp_c: None,
                    util_pct: None,
                    vram_used_bytes: None,
                    vram_total_bytes: None,
                    vram_pct: None,
                    power_watts: None,
                    fan_pct: None,
                });
                continue;
            }

            let card_id = format!("card{card_num}");
            let mut read_u64 = |path: &Path, reading: &str| match path.exists() {
                false => None,
                true => match classify(fs::read_to_string(path)) {
                    Reading::Value(v) => Some(v),
                    Reading::Unsupported => {
                        unsupported.push(not_supplied(reading, &card_id));
                        None
                    }
                    Reading::Failed(why) => {
                        errors.push(SensorError {
                            component: "amd_drm".into(),
                            code: "amd_drm_read_error".into(),
                            device: Some(card_id.clone()),
                            message: format!("Failed reading {}: {why}", path.display()),
                        });
                        None
                    }
                },
            };

            let util_pct = read_u64(&dev_dir.join("gpu_busy_percent"), "gpu.util_pct")
                .map(|v| (v as f64).clamp(0.0, 100.0));

            let vram_used_bytes =
                read_u64(&dev_dir.join("mem_info_vram_used"), "gpu.vram_used_bytes");
            let vram_total_bytes =
                read_u64(&dev_dir.join("mem_info_vram_total"), "gpu.vram_total_bytes");
            let vram_pct = match (vram_used_bytes, vram_total_bytes) {
                (Some(used), Some(total)) if total > 0 => {
                    Some(round1(((used as f64) / (total as f64)) * 100.0).clamp(0.0, 100.0))
                }
                _ => None,
            };

            let hw = read_amd_hwmon(&dev_dir.join("hwmon"), &card_id, errors, unsupported);

            gpus.push(GpuMetrics {
                index: card_num,
                vendor: GpuVendor::Amd,
                model,
                uuid,
                pci_bus_id,
                power_state,
                temp_c: hw.edge_temp_c,
                hotspot_temp_c: hw.hotspot_temp_c,
                memory_temp_c: hw.memory_temp_c,
                util_pct,
                vram_used_bytes,
                vram_total_bytes,
                vram_pct,
                power_watts: hw.power_watts,
                fan_pct: hw.fan_pct,
            });
        }

        gpus
    }
}

#[derive(Default)]
struct AmdHwmonReadings {
    edge_temp_c: Option<f64>,
    hotspot_temp_c: Option<f64>,
    memory_temp_c: Option<f64>,
    power_watts: Option<f64>,
    fan_pct: Option<f64>,
}

fn read_amd_hwmon(
    hwmon_parent: &Path,
    card_id: &str,
    errors: &mut Vec<SensorError>,
    unsupported: &mut Vec<UnsupportedReading>,
) -> AmdHwmonReadings {
    let Ok(entries) = fs::read_dir(hwmon_parent) else {
        return AmdHwmonReadings::default();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    let Some(hwmon_dir) = dirs.into_iter().next() else {
        return AmdHwmonReadings::default();
    };

    let mut temp_sensors: Vec<TempSensorReading> = Vec::new();
    let missing = read_chip_temp_sensors(&hwmon_dir, "amdgpu", &mut temp_sensors, errors);
    unsupported.extend(
        missing
            .iter()
            .map(|label| not_supplied(&format!("gpu.temp.{label}"), card_id)),
    );

    let mut edge: Option<f64> = None;
    let mut junction: Option<f64> = None;
    let mut mem: Option<f64> = None;

    for s in &temp_sensors {
        let lbl = s.label.to_ascii_lowercase();
        if lbl == "edge" || lbl == "temp1" {
            edge = Some(s.temp_c);
        } else if lbl == "junction" || lbl == "hotspot" {
            junction = Some(s.temp_c);
        } else if lbl == "mem" || lbl == "memory" {
            mem = Some(s.temp_c);
        }
    }
    if edge.is_none() {
        edge = junction.or_else(|| temp_sensors.first().map(|s| s.temp_c));
    }

    let power_watts = read_u64_opt(&hwmon_dir.join("power1_average"))
        .or_else(|| read_u64_opt(&hwmon_dir.join("power1_input")))
        .map(|uw| round1(uw as f64 / 1_000_000.0));

    let fan_pct = match (
        read_u64_opt(&hwmon_dir.join("pwm1")),
        read_u64_opt(&hwmon_dir.join("pwm1_max")).or(Some(255)),
    ) {
        (Some(pwm), Some(max)) if max > 0 => {
            Some(round1(((pwm as f64) / (max as f64)) * 100.0).clamp(0.0, 100.0))
        }
        _ => None,
    };

    AmdHwmonReadings {
        edge_temp_c: edge,
        hotspot_temp_c: junction,
        memory_temp_c: mem,
        power_watts,
        fan_pct,
    }
}

fn read_u64_opt(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// Some kernel files exist on every card, and answer like this on the ones without
/// that sensor.
pub fn is_not_supplied(e: &io::Error) -> bool {
    const EINVAL: i32 = 22;
    const EOPNOTSUPP: i32 = 95;
    matches!(e.raw_os_error(), Some(EINVAL | EOPNOTSUPP))
}

fn not_supplied(reading: &str, card_id: &str) -> UnsupportedReading {
    UnsupportedReading {
        reading: reading.into(),
        device: Some(card_id.into()),
        reason: "The amdgpu driver has no such reading for this card".into(),
    }
}

/// What one sysfs file said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    Value(u64),
    Unsupported,
    Failed(String),
}

pub fn classify(raw: io::Result<String>) -> Reading {
    match raw {
        Ok(text) => match text.trim().parse() {
            Ok(v) => Reading::Value(v),
            Err(e) => Reading::Failed(format!("'{}': {e}", text.trim())),
        },
        Err(e) if is_not_supplied(&e) => Reading::Unsupported,
        Err(e) => Reading::Failed(e.to_string()),
    }
}
