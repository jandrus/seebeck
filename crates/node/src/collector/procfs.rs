use seebeck_protocol::{CpuVendor, MemoryMetrics, SensorError};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuJiffies {
    pub total: u64,
    pub idle: u64,
}

#[derive(Debug, Clone)]
pub struct CpuIdentity {
    pub model: String,
    pub vendor: CpuVendor,
    pub logical_cores: u32,
    pub physical_cores: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ProcfsReader {
    proc_root: PathBuf,
    etc_os_release: PathBuf,
}

impl Default for ProcfsReader {
    fn default() -> Self {
        Self::new(PathBuf::from("/proc"), PathBuf::from("/etc/os-release"))
    }
}

impl ProcfsReader {
    pub fn new(proc_root: PathBuf, etc_os_release: PathBuf) -> Self {
        Self {
            proc_root,
            etc_os_release,
        }
    }

    pub fn read_hostname(&self) -> String {
        read_trimmed(&self.proc_root.join("sys/kernel/hostname"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown-linux".to_string())
    }

    pub fn read_kernel(&self) -> String {
        read_trimmed(&self.proc_root.join("sys/kernel/osrelease"))
            .unwrap_or_else(|| "unknown".to_string())
    }

    pub fn read_os_pretty(&self) -> String {
        if let Ok(raw) = fs::read_to_string(&self.etc_os_release) {
            for line in raw.lines() {
                if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
                    return val.trim_matches('"').trim_matches('\'').to_string();
                }
            }
        }
        "Linux".to_string()
    }

    pub fn read_uptime_sec(&self) -> u64 {
        read_trimmed(&self.proc_root.join("uptime"))
            .and_then(|s| s.split_whitespace().next().map(str::to_string))
            .and_then(|s| s.parse::<f64>().ok())
            .map(|v| v.max(0.0) as u64)
            .unwrap_or(0)
    }

    pub fn read_cpu_identity(&self) -> CpuIdentity {
        let raw = fs::read_to_string(self.proc_root.join("cpuinfo")).unwrap_or_default();
        let mut model: Option<String> = None;
        let mut vendor_id: Option<String> = None;
        let mut logical_cores: u32 = 0;
        let mut physical_pairs: HashSet<(String, String)> = HashSet::new();
        let mut current_phys: Option<String> = None;
        let mut current_core: Option<String> = None;

        for line in raw.lines() {
            if line.trim().is_empty() {
                if let (Some(p), Some(c)) = (current_phys.take(), current_core.take()) {
                    physical_pairs.insert((p, c));
                }
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                match key {
                    "processor" => logical_cores += 1,
                    "model name" | "Model" if model.is_none() && !val.is_empty() => {
                        model = Some(val.to_string());
                    }
                    "vendor_id" if vendor_id.is_none() && !val.is_empty() => {
                        vendor_id = Some(val.to_string());
                    }
                    "physical id" => current_phys = Some(val.to_string()),
                    "core id" => current_core = Some(val.to_string()),
                    _ => {}
                }
            }
        }
        if let (Some(p), Some(c)) = (current_phys, current_core) {
            physical_pairs.insert((p, c));
        }

        let vendor = match vendor_id.as_deref() {
            Some("GenuineIntel") => CpuVendor::Intel,
            Some("AuthenticAMD") => CpuVendor::Amd,
            _ => {
                let m = model.as_deref().unwrap_or("").to_ascii_lowercase();
                if m.contains("intel") {
                    CpuVendor::Intel
                } else if m.contains("amd") || m.contains("ryzen") || m.contains("epyc") {
                    CpuVendor::Amd
                } else if m.contains("arm") || m.contains("cortex") || m.contains("neoverse") {
                    CpuVendor::Arm
                } else {
                    CpuVendor::Unknown
                }
            }
        };

        CpuIdentity {
            model: model.unwrap_or_else(|| "Unknown Linux CPU".to_string()),
            vendor,
            logical_cores: logical_cores.max(1),
            physical_cores: (!physical_pairs.is_empty()).then_some(physical_pairs.len() as u32),
        }
    }

    pub fn read_cpu_jiffies(&self, errors: &mut Vec<SensorError>) -> Option<CpuJiffies> {
        let path = self.proc_root.join("stat");
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                errors.push(SensorError {
                    component: "procfs".into(),
                    code: "proc_stat_read_error".into(),
                    device: Some(path.display().to_string()),
                    message: e.to_string(),
                });
                return None;
            }
        };

        let cpu_line = raw.lines().find(|l| l.starts_with("cpu "))?;
        // user nice system idle iowait irq softirq steal. The kernel already counts
        // the two guest fields that follow inside user and nice.
        let vals: Vec<u64> = cpu_line
            .split_whitespace()
            .skip(1)
            .take(8)
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        if vals.len() < 4 {
            return None;
        }
        let idle = vals[3].saturating_add(*vals.get(4).unwrap_or(&0)); // idle + iowait
        let total: u64 = vals.iter().copied().sum();
        Some(CpuJiffies { total, idle })
    }

    pub fn read_memory(&self, errors: &mut Vec<SensorError>) -> MemoryMetrics {
        let path = self.proc_root.join("meminfo");
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                errors.push(SensorError {
                    component: "procfs".into(),
                    code: "proc_meminfo_read_error".into(),
                    device: Some(path.display().to_string()),
                    message: e.to_string(),
                });
                return MemoryMetrics {
                    total_bytes: 0,
                    used_bytes: 0,
                    available_bytes: 0,
                    usage_pct: 0.0,
                };
            }
        };

        let mut total_kb: u64 = 0;
        let mut avail_kb: Option<u64> = None;
        let mut free_kb: u64 = 0;
        let mut buffers_kb: u64 = 0;
        let mut cached_kb: u64 = 0;

        for line in raw.lines() {
            if let Some((k, rest)) = line.split_once(':') {
                let kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                match k.trim() {
                    "MemTotal" => total_kb = kb,
                    "MemAvailable" => avail_kb = Some(kb),
                    "MemFree" => free_kb = kb,
                    "Buffers" => buffers_kb = kb,
                    "Cached" => cached_kb = kb,
                    _ => {}
                }
            }
        }

        let avail = avail_kb.unwrap_or_else(|| free_kb + buffers_kb + cached_kb);
        let total_bytes = total_kb.saturating_mul(1024);
        let available_bytes = avail.saturating_mul(1024).min(total_bytes);
        let used_bytes = total_bytes.saturating_sub(available_bytes);
        let usage_pct = if total_bytes > 0 {
            round1((used_bytes as f64 / total_bytes as f64) * 100.0)
        } else {
            0.0
        };

        MemoryMetrics {
            total_bytes,
            used_bytes,
            available_bytes,
            usage_pct,
        }
    }
}

pub fn cpu_usage_delta(prev: CpuJiffies, curr: CpuJiffies) -> Option<f64> {
    let dt = curr.total.saturating_sub(prev.total);
    if dt == 0 {
        return None;
    }
    let di = curr.idle.saturating_sub(prev.idle).min(dt);
    let busy = dt.saturating_sub(di);
    Some(round1(((busy as f64) / (dt as f64)) * 100.0).clamp(0.0, 100.0))
}

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}
