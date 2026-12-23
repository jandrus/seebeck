//! Decides from `/sys` whether a block device is a disk inside or directly at this machine.
//! What cannot be shown to be local is not local.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::collector::mounts::DevNum;

/// How many layers (LUKS on LVM on RAID, for example) are followed.
const MAX_LAYERS: u32 = 16;

/// Controllers whose disks are local, although nothing else in their path says so: RAID
/// cards, and the disks that a hypervisor gives to a virtual machine.
const LOCAL_SCSI_DRIVERS: [&str; 10] = [
    "aacraid",
    "arcmsr",
    "hpsa",
    "hv_storvsc",
    "megaraid_sas",
    "mpi3mr",
    "mpt3sas",
    "smartpqi",
    "virtio_scsi",
    "vmw_pvscsi",
];

/// Transports of NVMe drives that are not reached over a network.
pub const LOCAL_NVME: [&str; 2] = ["pcie", "apple-nvme"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub removable: bool,
}

/// Why a device does not count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    LeftOut(String),
    /// It could not be found out now, so nothing may be concluded from it.
    Unclear(String),
}

fn left_out<T>(reason: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::LeftOut(reason.into()))
}

/// A path that does not exist means that the disk is gone.
fn refused(e: io::Error) -> Refusal {
    match e.kind() {
        io::ErrorKind::NotFound => Refusal::LeftOut("its disk is gone".into()),
        _ => Refusal::Unclear(format!("reading /sys failed: {e}")),
    }
}

pub struct BlockTree {
    sys: PathBuf,
    dev: PathBuf,
}

impl BlockTree {
    pub fn new(sys_root: &Path, dev_root: &Path) -> Self {
        // Real paths below are compared without this part.
        let sys = fs::canonicalize(sys_root).unwrap_or_else(|_| sys_root.into());
        Self {
            sys,
            dev: dev_root.into(),
        }
    }

    /// The kernel's name of a device, such as `nvme0n1p2` or `dm-0`.
    pub fn name(&self, dev: DevNum) -> Result<String, Refusal> {
        Ok(file_name(&self.device_dir(dev)?))
    }

    /// Whether every disk below this device is local.
    pub fn check(&self, dev: DevNum) -> Result<Local, Refusal> {
        self.check_layers(&self.device_dir(dev)?, 0)
    }

    /// The UUID of the Btrfs file system that `source` is a part of, if all its disks are
    /// local. Btrfs has no device of its own in the mount table.
    pub fn check_btrfs(&self, source: &Path) -> Result<(String, Local), Refusal> {
        let Some(name) = self.kernel_name(source)? else {
            return left_out("its disk cannot be found");
        };
        for entry in list(&self.sys.join("fs/btrfs"))? {
            let devices = entry.join("devices");
            if !devices.join(&name).exists() {
                continue;
            }
            let mut removable = false;
            for member in list(&devices)? {
                let dir = fs::canonicalize(member).map_err(refused)?;
                removable |= self.check_layers(&dir, 0)?.removable;
            }
            return Ok((file_name(&entry), Local { removable }));
        }
        left_out("its disks cannot be found")
    }

    /// `/dev/mapper/root` is `dm-0`. No file in `/dev` is opened, only links are read.
    fn kernel_name(&self, source: &Path) -> Result<Option<String>, Refusal> {
        let inside = source.strip_prefix("/dev").ok();
        let plain = |p: &&Path| p.components().all(|c| matches!(c, Component::Normal(_)));
        let Some(name) = inside.filter(plain).and_then(Path::to_str) else {
            return Ok(None);
        };
        let Some(mapped) = name.strip_prefix("mapper/") else {
            let link = link_name(&self.dev.join(name));
            return Ok(Some(link.unwrap_or_else(|| name.replace('/', "!"))));
        };
        for device in list(&self.sys.join("block"))? {
            if read(&device.join("dm/name")).as_deref() == Some(mapped) {
                return Ok(Some(file_name(&device)));
            }
        }
        Ok(None)
    }

    fn device_dir(&self, (major, minor): DevNum) -> Result<PathBuf, Refusal> {
        fs::canonicalize(self.sys.join(format!("dev/block/{major}:{minor}"))).map_err(refused)
    }

    fn check_layers(&self, dir: &Path, layer: u32) -> Result<Local, Refusal> {
        if layer > MAX_LAYERS {
            return left_out("its disks are stacked too deep");
        }
        let disk = if dir.join("partition").exists() {
            dir.parent().unwrap_or(dir)
        } else {
            dir
        };
        let below = match list(&disk.join("slaves")) {
            Err(Refusal::LeftOut(_)) => Vec::new(),
            other => other?,
        };
        if below.is_empty() {
            return self.check_disk(disk);
        }
        let mut removable = false;
        for part in below {
            let part = fs::canonicalize(part).map_err(refused)?;
            removable |= self.check_layers(&part, layer + 1)?.removable;
        }
        Ok(Local { removable })
    }

    fn check_disk(&self, disk: &Path) -> Result<Local, Refusal> {
        let name = file_name(disk);
        let device = match fs::canonicalize(disk.join("device")) {
            Ok(device) => device,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return left_out(format!("{name} is not a disk"));
            }
            Err(e) => return Err(refused(e)),
        };
        let parts = self.parts(&device);
        if parts.iter().any(|p| p.starts_with("vhci_hcd")) {
            return left_out(format!("{name} is a USB device from another machine"));
        }
        let subsystem = link_name(&device.join("subsystem")).unwrap_or_default();
        match subsystem.as_str() {
            "nvme" => check_nvme(&device)?,
            "nvme-subsystem" => {
                let mut controllers = list(&device)?;
                controllers.retain(|c| is_numbered(&file_name(c), "nvme"));
                if controllers.is_empty() {
                    return left_out(format!("{name} has no controller"));
                }
                controllers.iter().try_for_each(|c| check_nvme(c))?;
            }
            "scsi" => self.check_scsi(&name, &device, &parts)?,
            "mmc" | "virtio" | "xen" => {}
            _ => return left_out(format!("{name} is not known to be a local disk")),
        }
        Ok(Local {
            removable: read(&disk.join("removable")).as_deref() == Some("1"),
        })
    }

    fn check_scsi(&self, name: &str, device: &Path, parts: &[String]) -> Result<(), Refusal> {
        let remote = |p: &String| is_numbered(p, "session") || p.starts_with("rport-");
        if parts.iter().any(remote) {
            return left_out(format!("{name} is reached over a network"));
        }
        let direct = |p: &String| {
            is_numbered(p, "ata") || is_numbered(p, "usb") || p.starts_with("end_device-")
        };
        if parts.iter().any(direct) {
            return Ok(());
        }
        let host = device
            .ancestors()
            .find(|d| is_numbered(&file_name(d), "host"));
        let driver = host
            .and_then(Path::parent)
            .and_then(|d| link_name(&d.join("driver")));
        match driver {
            Some(d) if LOCAL_SCSI_DRIVERS.contains(&d.as_str()) => Ok(()),
            _ => left_out(format!("{name} is not known to be a local disk")),
        }
    }

    /// The parts of a real path below `/sys`.
    fn parts(&self, path: &Path) -> Vec<String> {
        let inside = path.strip_prefix(&self.sys).unwrap_or(path);
        let parts = inside.components();
        parts
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect()
    }
}

fn check_nvme(controller: &Path) -> Result<(), Refusal> {
    let transport = read(&controller.join("transport")).unwrap_or_default();
    if LOCAL_NVME.contains(&transport.as_str()) {
        return Ok(());
    }
    left_out(format!(
        "{} is reached over {}",
        file_name(controller),
        if transport.is_empty() {
            "an unknown way"
        } else {
            &transport
        }
    ))
}

/// `prefix` and then only digits, like `ata1`.
pub fn is_numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The entries of a folder, sorted.
pub fn list(dir: &Path) -> Result<Vec<PathBuf>, Refusal> {
    let entries = fs::read_dir(dir).map_err(refused)?;
    let paths = entries.map(|e| e.map(|e| e.path()));
    let mut paths = paths.collect::<io::Result<Vec<_>>>().map_err(refused)?;
    paths.sort();
    Ok(paths)
}

pub fn read(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(text.trim().to_string())
}

pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn link_name(link: &Path) -> Option<String> {
    Some(file_name(&fs::read_link(link).ok()?))
}
