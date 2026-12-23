//! How warm the NVMe drives in this machine are. Reads only what is shown: every
//! temperature costs the drive a command.

use seebeck_protocol::{NvmeDrive, SensorError, UnsupportedReading};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::collector::amd_drm::is_not_supplied;
use crate::collector::block::{LOCAL_NVME, Refusal, file_name, is_numbered, list, read};
use crate::collector::disks::{DiskSample, DiskSource, Progress, short_hash};
use crate::collector::hwmon::{is_plausible_temp, parse_millidegrees};

const NAME: &str = "nvme";

pub struct NvmeReader {
    sys: PathBuf,
}

impl Default for NvmeReader {
    fn default() -> Self {
        Self::new(Path::new("/sys"))
    }
}

/// One drive: a subsystem with at least one controller.
struct Drive {
    controllers: Vec<PathBuf>,
    address: String,
}

impl DiskSource<NvmeDrive> for NvmeReader {
    fn name(&self) -> &'static str {
        NAME
    }

    fn read(&self, progress: &Progress) -> DiskSample<NvmeDrive> {
        progress.reading("the list of drives");
        if !self.sys.join("class").is_dir() {
            return DiskSample::unsupported(NAME, "/sys is not there");
        }
        let mut sample = DiskSample::of(Vec::new());
        let subsystems = found(
            list(&self.sys.join("class/nvme-subsystem")),
            &mut sample.complete,
        );
        let mut drives: Vec<Drive> = subsystems
            .iter()
            .filter_map(|dir| find_drive(dir, &mut sample))
            .collect();
        drives.sort_by(|a, b| a.address.cmp(&b.address));

        let mut seen: HashMap<String, u32> = HashMap::new();
        let mut items = Vec::new();
        for drive in &drives {
            let mut id = drive.id();
            let same = seen.entry(id.clone()).or_default();
            *same += 1;
            if *same > 1 {
                // Whichever of them is pulled out, one id is missing from the next list.
                id = format!("{id}-{same}");
            }
            items.push(drive.read(id, progress, &mut sample));
        }
        items.sort_by_key(|d| number(&d.name));
        sample.items = Some(items);
        sample
    }
}

impl NvmeReader {
    pub fn new(sys_root: &Path) -> Self {
        Self {
            sys: sys_root.into(),
        }
    }
}

/// What a folder holds. No folder means nothing, any other failure that nobody knows.
fn found(entries: Result<Vec<PathBuf>, Refusal>, complete: &mut bool) -> Vec<PathBuf> {
    entries.unwrap_or_else(|refusal| {
        *complete &= matches!(refusal, Refusal::LeftOut(_));
        Vec::new()
    })
}

fn find_drive(subsystem: &Path, sample: &mut DiskSample<NvmeDrive>) -> Option<Drive> {
    let mut controllers = found(list(subsystem), &mut sample.complete);
    // The link to a controller outlives it for as long as its file system is mounted.
    controllers.retain(|c| is_numbered(&file_name(c), "nvme") && !is_gone(c));
    controllers.sort_by_key(|c| number(&file_name(c)));
    for controller in &controllers {
        let Some(transport) = read(&controller.join("transport")) else {
            sample.complete = false;
            return None;
        };
        if !LOCAL_NVME.contains(&transport.as_str()) {
            sample.note(file_name(controller), format!("reached over {transport}"));
            return None;
        }
    }
    let address = read(&controllers.first()?.join("address")).unwrap_or_default();
    Some(Drive {
        controllers,
        address,
    })
}

fn is_gone(controller: &Path) -> bool {
    fs::metadata(controller).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

impl Drive {
    fn text(&self, file: &str) -> String {
        read(&self.controllers[0].join(file)).unwrap_or_default()
    }

    fn id(&self) -> String {
        let serial = self.text("serial");
        let id = if serial.is_empty() {
            short_hash("nvme at", &[self.address.as_bytes()])
        } else {
            short_hash("nvme", &[self.text("model").as_bytes(), serial.as_bytes()])
        };
        format!("nvme-{id}")
    }

    fn read(&self, id: String, now: &Progress, sample: &mut DiskSample<NvmeDrive>) -> NvmeDrive {
        let model = self.text("model");
        let mut drive = NvmeDrive {
            id,
            name: file_name(&self.controllers[0]),
            model: model.replace(|c: char| c.is_control(), "?"),
            temp_c: None,
            crit_c: None,
        };
        for controller in &self.controllers {
            let name = file_name(controller);
            now.reading(&name);
            let Some(sensor) = sensor_of(controller) else {
                sample.unsupported.push(no_temperature(&name));
                continue;
            };
            match temperature(&sensor) {
                Ok(temp) => {
                    drive.temp_c = Some(drive.temp_c.map_or(temp, |t| t.max(temp)));
                    let crit = parse_millidegrees(&sensor.join("temp1_crit")).ok();
                    drive.crit_c = drive.crit_c.or(crit.filter(|c| is_plausible_temp(*c)));
                }
                Err(e) if is_not_supplied(&e) => sample.unsupported.push(no_temperature(&name)),
                Err(e) => sample.errors.push(SensorError {
                    component: NAME.into(),
                    code: "nvme_temp_error".into(),
                    device: Some(name.clone()),
                    message: format!("Failed reading the temperature of {name}: {e}"),
                }),
            }
        }
        drive
    }
}

/// The folder with the drive's temperatures. Older kernels put it one or two levels deeper.
fn sensor_of(controller: &Path) -> Option<PathBuf> {
    let places = ["", "hwmon", "device/hwmon"].map(|p| controller.join(p));
    let mut folders = places
        .iter()
        .flat_map(|place| list(place).unwrap_or_default());
    folders.find(|dir| {
        is_numbered(&file_name(dir), "hwmon") && read(&dir.join("name")).as_deref() == Some("nvme")
    })
}

/// The first channel is always the drive's composite temperature.
fn temperature(sensor: &Path) -> io::Result<f64> {
    let temp = parse_millidegrees(&sensor.join("temp1_input"))?;
    if is_plausible_temp(temp) {
        return Ok(temp);
    }
    let what = format!("{temp:.1}°C is not plausible");
    Err(io::Error::new(io::ErrorKind::InvalidData, what))
}

fn no_temperature(name: &str) -> UnsupportedReading {
    UnsupportedReading {
        reading: "nvme.temp_c".into(),
        device: Some(name.into()),
        reason: "The kernel offers no temperature for this drive".into(),
    }
}

/// `nvme10` comes after `nvme2`.
fn number(name: &str) -> u32 {
    let digits = name.trim_start_matches(|c: char| !c.is_ascii_digit());
    digits.parse().unwrap_or(u32::MAX)
}
