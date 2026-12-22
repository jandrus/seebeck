use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

const DEFAULT_PCI_IDS_PATHS: &[&str] = &[
    "/usr/share/hwdata/pci.ids",
    "/usr/share/misc/pci.ids",
    "/usr/share/pci.ids",
];

#[derive(Debug, Default, Clone)]
pub struct PciIdDb {
    devices: HashMap<(String, String), String>,
    subsystems: HashMap<(String, String, String, String), String>,
}

impl PciIdDb {
    pub fn load_system() -> Self {
        for path in DEFAULT_PCI_IDS_PATHS {
            if let Ok(db) = Self::load_from_path(Path::new(path)) {
                return db;
            }
        }
        Self::default()
    }

    pub fn load_from_path(path: &Path) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut db = Self::default();

        let mut current_vendor: Option<String> = None;
        let mut current_device: Option<String> = None;
        // Only index GPU vendors (AMD 1002, NVIDIA 10de, Intel 8086) to stay tiny & fast.
        let mut interested_vendor = false;

        for line in reader.lines() {
            let line = line?;
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("\t\t") {
                if !interested_vendor {
                    continue;
                }
                if let (Some(v), Some(d)) = (&current_vendor, &current_device) {
                    let mut parts = rest.splitn(3, char::is_whitespace);
                    if let (Some(sv), Some(sd), Some(name)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        let clean = name.trim();
                        if !clean.is_empty() {
                            db.subsystems.insert(
                                (
                                    v.clone(),
                                    d.clone(),
                                    sv.to_ascii_lowercase(),
                                    sd.to_ascii_lowercase(),
                                ),
                                clean.to_string(),
                            );
                        }
                    }
                }
            } else if let Some(rest) = line.strip_prefix('\t') {
                if !interested_vendor {
                    continue;
                }
                if let Some(v) = &current_vendor
                    && rest.len() > 6
                {
                    let dev_id = rest[..4].to_ascii_lowercase();
                    let name = rest[4..].trim();
                    if !name.is_empty() {
                        db.devices
                            .insert((v.clone(), dev_id.clone()), name.to_string());
                        current_device = Some(dev_id);
                    }
                }
            } else if line.len() >= 4 && line.chars().take(4).all(|c| c.is_ascii_hexdigit()) {
                let vendor = line[..4].to_ascii_lowercase();
                interested_vendor = matches!(vendor.as_str(), "1002" | "10de" | "8086");
                current_vendor = Some(vendor);
                current_device = None;
            } else {
                // Reached device classes section (`C 00 ...`)
                break;
            }
        }

        Ok(db)
    }

    pub fn lookup_name(
        &self,
        vendor_hex: &str,
        device_hex: &str,
        subvendor_hex: Option<&str>,
        subdevice_hex: Option<&str>,
    ) -> Option<String> {
        let v = strip_0x(vendor_hex);
        let d = strip_0x(device_hex);
        if let (Some(sv), Some(sd)) = (subvendor_hex, subdevice_hex) {
            let key = (v.clone(), d.clone(), strip_0x(sv), strip_0x(sd));
            if let Some(name) = self.subsystems.get(&key) {
                return Some(clean_pci_gpu_name(name));
            }
        }
        self.devices.get(&(v, d)).map(|n| clean_pci_gpu_name(n))
    }
}

fn strip_0x(s: &str) -> String {
    s.trim()
        .strip_prefix("0x")
        .or_else(|| s.trim().strip_prefix("0X"))
        .unwrap_or(s.trim())
        .to_ascii_lowercase()
}

/// Extract marketing name from pci.ids bracket notation like
/// `Navi 31 [Radeon RX 7900 XT/7900 XTX/7900 GRE/7900M]` -> `AMD Radeon RX 7900 XT/7900 XTX/7900 GRE/7900M`
fn clean_pci_gpu_name(raw: &str) -> String {
    if let (Some(start), Some(end)) = (raw.find('['), raw.rfind(']'))
        && end > start + 1
    {
        let inner = raw[start + 1..end].trim();
        if !inner.is_empty() {
            return if inner.starts_with("AMD") || inner.starts_with("NVIDIA") {
                inner.to_string()
            } else if inner.contains("Radeon") || inner.contains("Instinct") {
                format!("AMD {inner}")
            } else {
                inner.to_string()
            };
        }
    }
    raw.trim().to_string()
}
