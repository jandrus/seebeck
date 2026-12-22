use seebeck_protocol::{SensorError, TempSensorReading, UnsupportedReading};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::collector::amd_drm::is_not_supplied;
use crate::collector::procfs::round1;

/// Trusted Linux kernel CPU hwmon drivers (avoids bogus motherboard WMI/SuperIO sensors).
const TRUSTED_CPU_DRIVERS: &[&str] = &[
    "coretemp",    // Intel x86_64
    "k10temp",     // AMD mainline Ryzen / Threadripper / EPYC
    "zenpower",    // AMD out-of-tree Zen driver
    "zenpower3",   // AMD Zen 3/4/5 community driver
    "cpu_thermal", // ARM / Raspberry Pi / SBC
    "soc_thermal",
    "x86_pkg_temp",
];

#[derive(Debug, Clone)]
pub struct CpuTempResult {
    pub primary_temp_c: Option<f64>,
    pub source: Option<String>,
    pub sensors: Vec<TempSensorReading>,
    pub errors: Vec<SensorError>,
    pub unsupported: Vec<UnsupportedReading>,
}

#[derive(Debug, Clone)]
pub struct HwmonReader {
    sys_root: PathBuf,
}

impl Default for HwmonReader {
    fn default() -> Self {
        Self::new(PathBuf::from("/sys"))
    }
}

impl HwmonReader {
    pub fn new(sys_root: PathBuf) -> Self {
        Self { sys_root }
    }

    pub fn read_cpu_temps(&self) -> CpuTempResult {
        let hwmon_dir = self.sys_root.join("class/hwmon");
        let mut sensors = Vec::new();
        let mut errors = Vec::new();
        let mut unsupported = Vec::new();

        if let Ok(entries) = fs::read_dir(&hwmon_dir) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();

            for chip_dir in dirs {
                let chip_name = match read_trimmed(&chip_dir.join("name")) {
                    Some(n) => n,
                    None => continue,
                };
                if !TRUSTED_CPU_DRIVERS.contains(&chip_name.as_str()) {
                    continue;
                }
                let missing =
                    read_chip_temp_sensors(&chip_dir, &chip_name, &mut sensors, &mut errors);
                unsupported.extend(missing.into_iter().map(|label| UnsupportedReading {
                    reading: format!("cpu.temp.{label}"),
                    device: Some(chip_name.clone()),
                    reason: "The driver has no such reading for this CPU".into(),
                }));
            }
        }

        // Fallback to /sys/class/thermal/thermal_zone* if no trusted hwmon chip exists (e.g., VMs/SBCs)
        if sensors.is_empty() {
            self.read_thermal_zone_fallback(&mut sensors, &mut errors);
        }

        // Most virtual machines have no CPU sensor. That is not a fault, and the
        // monitor's baseline catches a sensor that was there before.
        if sensors.is_empty() && errors.is_empty() {
            unsupported.push(UnsupportedReading {
                reading: "cpu.temp_c".into(),
                device: None,
                reason: "No CPU temperature sensor (coretemp, k10temp, zenpower or cpu_thermal) \
                         is present"
                    .into(),
            });
        }

        let (primary_temp_c, source) = pick_primary_cpu_temp(&sensors);
        CpuTempResult {
            primary_temp_c,
            source,
            sensors,
            errors,
            unsupported,
        }
    }

    fn read_thermal_zone_fallback(
        &self,
        sensors: &mut Vec<TempSensorReading>,
        errors: &mut Vec<SensorError>,
    ) {
        let thermal_dir = self.sys_root.join("class/thermal");
        let Ok(entries) = fs::read_dir(&thermal_dir) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("thermal_zone"))
            })
            .collect();
        dirs.sort();

        for zone_dir in dirs {
            let Some(ztype) = read_trimmed(&zone_dir.join("type")) else {
                continue;
            };
            let lower = ztype.to_ascii_lowercase();
            if !(lower.contains("x86_pkg_temp")
                || lower.contains("cpu")
                || lower.contains("k10temp")
                || lower.contains("coretemp"))
            {
                continue;
            }
            let temp_path = zone_dir.join("temp");
            match parse_millidegrees(&temp_path) {
                Ok(c) => {
                    if is_plausible_temp(c) {
                        sensors.push(TempSensorReading {
                            chip: "thermal_zone".into(),
                            label: ztype,
                            temp_c: round1(c),
                            high_c: None,
                            crit_c: None,
                        });
                    } else {
                        errors.push(SensorError {
                            component: "hwmon".into(),
                            code: "implausible_temperature".into(),
                            device: Some(temp_path.display().to_string()),
                            message: format!("Implausible CPU thermal zone reading: {c:.1}°C"),
                        });
                    }
                }
                Err(e) => errors.push(SensorError {
                    component: "hwmon".into(),
                    code: "hwmon_read_error".into(),
                    device: Some(temp_path.display().to_string()),
                    message: e.to_string(),
                }),
            }
        }
    }
}

/// Returns the labels of sensors that the driver lists but does not supply.
pub fn read_chip_temp_sensors(
    chip_dir: &Path,
    chip_name: &str,
    out: &mut Vec<TempSensorReading>,
    errors: &mut Vec<SensorError>,
) -> Vec<String> {
    let mut not_supplied = Vec::new();
    let Ok(entries) = fs::read_dir(chip_dir) else {
        return not_supplied;
    };
    let mut input_files: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let idx_str = name.strip_prefix("temp")?.strip_suffix("_input")?;
            let idx = idx_str.parse::<u32>().ok()?;
            Some((idx, e.path()))
        })
        .collect();
    input_files.sort_by_key(|(idx, _)| *idx);

    for (idx, path) in input_files {
        let label = read_trimmed(&chip_dir.join(format!("temp{idx}_label")))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("temp{idx}"));
        let high_c = parse_millidegrees(&chip_dir.join(format!("temp{idx}_max")))
            .ok()
            .filter(|c| is_plausible_temp(*c))
            .map(round1);
        let crit_c = parse_millidegrees(&chip_dir.join(format!("temp{idx}_crit")))
            .ok()
            .filter(|c| is_plausible_temp(*c))
            .map(round1);

        match parse_millidegrees(&path) {
            Ok(c) => {
                if is_plausible_temp(c) {
                    out.push(TempSensorReading {
                        chip: chip_name.to_string(),
                        label,
                        temp_c: round1(c),
                        high_c,
                        crit_c,
                    });
                } else {
                    errors.push(SensorError {
                        component: "hwmon".into(),
                        code: "implausible_temperature".into(),
                        device: Some(path.display().to_string()),
                        message: format!(
                            "Implausible temperature reading on {chip_name}/{label}: {c:.1}°C"
                        ),
                    });
                }
            }
            Err(e) if is_not_supplied(&e) => not_supplied.push(label),
            Err(e) => {
                errors.push(SensorError {
                    component: "hwmon".into(),
                    code: "hwmon_read_error".into(),
                    device: Some(path.display().to_string()),
                    message: format!("Failed reading {chip_name}/{label}: {e}"),
                });
            }
        }
    }
    not_supplied
}

fn pick_primary_cpu_temp(sensors: &[TempSensorReading]) -> (Option<f64>, Option<String>) {
    if sensors.is_empty() {
        return (None, None);
    }
    // Priority order: Tdie (real AMD die temp) -> Package id (Intel) -> Tctl (AMD) -> max sensor
    let preferred_labels: &[&[&str]] = &[
        &["tdie"],
        &["package id 0", "package id"],
        &["tctl"],
        &["tccd1", "x86_pkg_temp", "cpu"],
    ];

    for group in preferred_labels {
        let mut matched: Vec<&TempSensorReading> = sensors
            .iter()
            .filter(|s| {
                let lower = s.label.to_ascii_lowercase();
                group.iter().any(|p| lower.starts_with(p))
            })
            .collect();
        if !matched.is_empty() {
            matched.sort_by(|a, b| b.temp_c.total_cmp(&a.temp_c));
            let best = matched[0];
            return (
                Some(best.temp_c),
                Some(format!("{}/{}", best.chip, best.label)),
            );
        }
    }

    let best = sensors
        .iter()
        .max_by(|a, b| a.temp_c.total_cmp(&b.temp_c))
        .expect("sensors checked non-empty");
    (
        Some(best.temp_c),
        Some(format!("{}/{}", best.chip, best.label)),
    )
}

pub fn parse_millidegrees(path: &Path) -> io::Result<f64> {
    let raw = fs::read_to_string(path)?;
    let milli = raw.trim().parse::<i64>().map_err(|e| {
        let what = format!("parse error '{}': {e}", raw.trim());
        io::Error::new(io::ErrorKind::InvalidData, what)
    })?;
    Ok(milli as f64 / 1000.0)
}

pub fn is_plausible_temp(temp_c: f64) -> bool {
    temp_c.is_finite() && (-40.0..=150.0).contains(&temp_c)
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}
