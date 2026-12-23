//! How full the file systems on local disks are. A path is only looked up if everything on
//! the way to it is local, and even then only if the kernel can answer from memory.

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, fstatvfs, openat2};
use rustix::io::Errno;
use seebeck_protocol::{Filesystem, SensorError};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use crate::collector::block::{BlockTree, Refusal, file_name};
use crate::collector::disks::{DiskSample, DiskSource, Progress, short_hash};
use crate::collector::mounts::{DevNum, Mount, MountTable, shows_all};

const NAME: &str = "filesystems";

const WATCHED: [&str; 10] = [
    "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "vfat", "exfat", "ntfs", "ntfs3",
];

/// Counts only the file entries that exist right now, and makes more when it needs them.
const WITHOUT_INODE_LIMIT: &str = "ntfs";

/// Kept in memory by the kernel, so passing through them never waits.
const IN_MEMORY: [&str; 4] = ["tmpfs", "devtmpfs", "ramfs", "rootfs"];

/// What `/` may be as well, because this program runs from it.
const ALSO_ROOT: [&str; 3] = ["zfs", "bcachefs", "overlay"];

/// Options that put a part of the file system on another device.
const SECOND_DEVICE: [&str; 4] = ["logdev", "rtdev", "journal_dev", "journal_path"];

/// Types that nobody misses in the output of `doctor`.
const NOT_DISKS: [&str; 34] = [
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "erofs",
    "fuse.gvfsd-fuse",
    "fuse.lxcfs",
    "fuse.portal",
    "fuse.snapfuse",
    "fusectl",
    "hugetlbfs",
    "iso9660",
    "mqueue",
    "nfsd",
    "nsfs",
    "overlay",
    "proc",
    "pstore",
    "ramfs",
    "resctrl",
    "rootfs",
    "rpc_pipefs",
    "securityfs",
    "selinuxfs",
    "squashfs",
    "sysfs",
    "tmpfs",
    "tracefs",
    "udf",
];

/// Folders the checks rely on, and what they have to be.
const KERNEL_FOLDERS: [(&str, &[&str]); 8] = [
    ("/proc/self", &["proc"]),
    ("/proc/fs/f2fs", &["proc"]),
    ("/sys/block", &["sysfs"]),
    ("/sys/dev/block", &["sysfs"]),
    ("/sys/devices", &["sysfs"]),
    ("/sys/fs/btrfs", &["sysfs"]),
    ("/dev/disk/by-uuid", &["devtmpfs", "tmpfs"]),
    ("/dev/mapper", &["devtmpfs", "tmpfs"]),
];

/// The only way to a mounted path.
pub trait PathProbe: Send + Sync {
    /// Opens a folder if the kernel can do that from memory. Otherwise it is an error.
    fn open(&self, path: &Path) -> io::Result<Box<dyn OpenFolder>>;
}

pub trait OpenFolder {
    /// The number of its mount in the mount table.
    fn mount_id(&self) -> io::Result<u32>;
    fn counts(&self) -> io::Result<Counts>;
}

/// The kernel's raw counts for one file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub block_size: u64,
    pub blocks: u64,
    pub free: u64,
    /// What programs without root can use of `free`.
    pub available: u64,
    pub files: u64,
    pub files_free: u64,
}

struct Kernel;

struct Folder(OwnedFd);

impl PathProbe for Kernel {
    fn open(&self, path: &Path) -> io::Result<Box<dyn OpenFolder>> {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        // `CACHED` refuses with EAGAIN instead of asking a disk or a server.
        let resolve =
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS | ResolveFlags::CACHED;
        let fd = openat2(CWD, path, flags, Mode::empty(), resolve)?;
        Ok(Box::new(Folder(fd)))
    }
}

impl OpenFolder for Folder {
    fn mount_id(&self) -> io::Result<u32> {
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", self.0.as_raw_fd()))?;
        let id = info.lines().find_map(|l| l.strip_prefix("mnt_id:"));
        id.and_then(|id| id.trim().parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no mount number"))
    }

    fn counts(&self) -> io::Result<Counts> {
        let s = fstatvfs(&self.0)?;
        Ok(Counts {
            block_size: s.f_frsize,
            blocks: s.f_blocks,
            free: s.f_bfree,
            available: s.f_bavail,
            files: s.f_files,
            files_free: s.f_ffree,
        })
    }
}

pub struct FilesystemReader {
    root: PathBuf,
    probe: Box<dyn PathProbe>,
}

impl Default for FilesystemReader {
    fn default() -> Self {
        Self::new(Path::new("/"), Box::new(Kernel))
    }
}

/// What is known about the device of a file system.
#[derive(Clone)]
struct Device {
    uuid: Option<String>,
    removable: bool,
}

struct Candidate<'a> {
    mount: &'a Mount,
    device: Device,
    /// The path as others may see it.
    path: String,
}

enum Looked {
    Open(Box<dyn OpenFolder>),
    /// Exists, but its sizes cannot be read, for a reason that is no fault.
    Closed(&'static str),
    Failed(io::Error),
    LeftOut(&'static str),
    /// The mount table has changed in the meantime.
    Changed,
    /// The kernel offers no safe way to any path, for this reason.
    NoWay(&'static str),
}

impl DiskSource<Filesystem> for FilesystemReader {
    fn name(&self) -> &'static str {
        NAME
    }

    fn read(&self, progress: &Progress) -> DiskSample<Filesystem> {
        progress.reading("the mount table");
        let table = match self.table() {
            Ok(table) => table,
            Err(e) => return DiskSample::failed(table_error(&e)),
        };
        if let Some((folder, _)) = KERNEL_FOLDERS.iter().find(|(folder, types)| {
            let end = table.walk(Path::new(folder)).last().map(|m| &m.fs_type);
            !end.is_some_and(|t| types.contains(&t.as_str()))
        }) {
            return DiskSample::unsupported(NAME, format!("{folder} is not the kernel's own"));
        }

        let mut sample = DiskSample::of(Vec::new());
        let look = Look::new(&self.root, &table);
        let candidates = look.candidates(&mut sample);
        // Everything is opened before the table is read again. An open folder keeps the
        // kernel from giving the number of its mount to another one.
        let looked: Vec<Looked> = candidates
            .iter()
            .map(|c| {
                progress.reading(&c.path);
                self.open(&c.mount.point)
            })
            .collect();
        let no_way = looked.iter().find_map(|l| match l {
            Looked::NoWay(reason) => Some(*reason),
            _ => None,
        });
        if let Some(reason) = no_way {
            return DiskSample::unsupported(NAME, reason);
        }
        progress.reading("the mount table");
        let table_now = match self.table() {
            Ok(table) => table,
            Err(e) => return DiskSample::failed(table_error(&e)),
        };

        let machine = fs::read(self.root.join("etc/machine-id")).unwrap_or_default();
        for (candidate, looked) in candidates.into_iter().zip(looked) {
            progress.reading(&candidate.path);
            let looked = still_there(looked, candidate.mount, &table_now);
            add(&mut sample, &machine, candidate, looked);
        }
        sample
    }
}

impl FilesystemReader {
    /// `root` holds the folders `proc`, `sys`, `dev` and `etc`.
    pub fn new(root: &Path, probe: Box<dyn PathProbe>) -> Self {
        Self {
            root: root.into(),
            probe,
        }
    }

    fn table(&self) -> io::Result<MountTable> {
        MountTable::parse(&fs::read(self.root.join("proc/self/mountinfo"))?)
    }

    fn open(&self, path: &Path) -> Looked {
        let mut tries = 0;
        loop {
            tries += 1;
            let error = match self.probe.open(path) {
                Ok(folder) => return Looked::Open(folder),
                Err(e) => e,
            };
            return match Errno::from_io_error(&error) {
                Some(Errno::AGAIN) if tries < 3 => continue,
                // With `CACHED` the kernel says the same when permission is missing.
                Some(Errno::AGAIN) => Looked::Closed(
                    "the node may not enter a folder above it, or the kernel does not have that folder in memory",
                ),
                Some(Errno::ACCESS | Errno::PERM) => {
                    Looked::Closed("the node has no permission for the folder it is in")
                }
                Some(Errno::NOTDIR) => Looked::LeftOut("only a single file of it is mounted"),
                Some(Errno::NOENT | Errno::LOOP) => Looked::Changed,
                Some(Errno::INVAL) => Looked::NoWay("This needs Linux 5.12 or newer"),
                Some(Errno::NOSYS) => Looked::NoWay(
                    "The system call openat2 is not available. This needs Linux 5.12 or newer, and no sandbox that blocks the call, as RestrictSUIDSGID=true does in a systemd service",
                ),
                _ => Looked::Failed(error),
            };
        }
    }
}

/// Whether what was opened is the mount that was checked.
fn still_there(looked: Looked, checked: &Mount, now: &MountTable) -> Looked {
    let Looked::Open(folder) = looked else {
        return looked;
    };
    match folder.mount_id() {
        Ok(id) if id == checked.id && now.by_id(id).is_some_and(|m| m.is(checked)) => {
            Looked::Open(folder)
        }
        Ok(_) => Looked::Changed,
        Err(e) => Looked::Failed(e),
    }
}

fn add(sample: &mut DiskSample<Filesystem>, machine: &[u8], from: Candidate, looked: Looked) {
    let Candidate {
        mount,
        device,
        path,
    } = from;
    let mut failed = |message: String| {
        sample.errors.push(SensorError {
            component: NAME.into(),
            code: "filesystem_read_error".into(),
            device: Some(path.clone()),
            message,
        });
    };
    let mut sizes = None;
    match looked {
        Looked::Open(folder) => match folder.counts() {
            Ok(counts) => {
                sizes = Sizes::of(&counts);
                if sizes.is_none() {
                    failed(format!("{path} reports a size that makes no sense"));
                }
            }
            Err(e) => failed(format!("Failed reading the size of {path}: {e}")),
        },
        Looked::Failed(e) => failed(format!("Failed opening {path}: {e}")),
        Looked::Closed(reason) => sample.note(&path, reason),
        Looked::LeftOut(reason) => return sample.note(&path, reason),
        Looked::Changed | Looked::NoWay(_) => {
            sample.complete = false;
            return sample.note(&path, "it changed while it was read");
        }
    }

    let path_key = short_hash("path", &[machine, mount.point.as_os_str().as_bytes()]);
    let id = match &device.uuid {
        Some(uuid) => short_hash("filesystem", &[uuid.as_bytes()]),
        None => short_hash("filesystem at", &[path_key.as_bytes()]),
    };
    let is_root = mount.point == Path::new("/");
    let sizes = sizes.unwrap_or_default();
    let items = sample.items.get_or_insert_default();
    items.push(Filesystem {
        id: format!("fs-{id}"),
        temporary_id: device.uuid.is_none(),
        path,
        path_key,
        fs_type: mount.fs_type.clone(),
        read_only: ["ro", "emergency_ro", "shutdown"]
            .iter()
            .any(|o| mount.has_option(o)),
        removable: !is_root && (device.removable || is_media(&mount.point)),
        total_bytes: sizes.total,
        used_bytes: sizes.used,
        free_bytes: sizes.free,
        used_pct: sizes.used_pct,
        inodes_used_pct: sizes
            .inodes_used_pct
            .filter(|_| mount.fs_type != WITHOUT_INODE_LIMIT),
    });
}

/// One look at the mount table and at the devices behind it.
struct Look<'a> {
    root: &'a Path,
    table: &'a MountTable,
    blocks: BlockTree,
    /// UUIDs by the kernel's name of the device.
    uuids: HashMap<String, String>,
    devices: RefCell<HashMap<DevNum, Result<Device, Refusal>>>,
}

impl<'a> Look<'a> {
    fn new(root: &'a Path, table: &'a MountTable) -> Self {
        let links = fs::read_dir(root.join("dev/disk/by-uuid"));
        let uuids = links.into_iter().flatten().flatten().filter_map(|link| {
            let device = file_name(&fs::read_link(link.path()).ok()?);
            Some((device, link.file_name().into_string().ok()?))
        });
        Self {
            root,
            table,
            blocks: BlockTree::new(&root.join("sys"), &root.join("dev")),
            uuids: uuids.collect(),
            devices: RefCell::default(),
        }
    }

    /// The file systems to read, each at its best place.
    fn candidates(&self, sample: &mut DiskSample<Filesystem>) -> Vec<Candidate<'a>> {
        let mut by_device: BTreeMap<DevNum, Vec<&Mount>> = BTreeMap::new();
        for mount in self.table.mounts() {
            if WATCHED.contains(&mount.fs_type.as_str()) {
                by_device.entry(mount.dev).or_default().push(mount);
            } else if !NOT_DISKS.contains(&mount.fs_type.as_str()) && !is_kernels(&mount.point) {
                let path = self.clean(&mount.point);
                sample.note(path, not_watched(&mount.fs_type));
            }
        }

        let mut candidates = Vec::new();
        for mut mounts in by_device.into_values() {
            mounts.sort_by_key(|m| {
                let is_root = m.point == Path::new("/");
                let length = m.point.as_os_str().len();
                (!is_root, !shows_all(m), length, m.point.clone())
            });
            let mut refused = None;
            let found = mounts.iter().find_map(|mount| match self.check(mount) {
                Ok(device) => Some((*mount, device)),
                Err(refusal) => {
                    refused.get_or_insert((*mount, refusal));
                    None
                }
            });
            match (found, refused) {
                (Some((mount, device)), _) => candidates.push(Candidate {
                    mount,
                    device,
                    path: self.clean(&mount.point),
                }),
                (None, Some((mount, refusal))) => {
                    let (reason, clear) = match refusal {
                        Refusal::LeftOut(reason) => (reason, true),
                        Refusal::Unclear(reason) => (reason, false),
                    };
                    sample.complete &= clear;
                    sample.note(self.clean(&mount.point), reason);
                }
                (None, None) => {}
            }
        }
        candidates.sort_by(|a, b| a.mount.point.cmp(&b.mount.point));
        candidates
    }

    /// Whether the mount and everything on the way to it is local.
    fn check(&self, mount: &Mount) -> Result<Device, Refusal> {
        let mut passed = self.table.walk(&mount.point);
        let end = passed.pop();
        if end.is_none_or(|end| end.id != mount.id) {
            let hidden = end.is_some_and(|e| e.root.as_bytes().starts_with(b"/systemd/inac"));
            return Err(Refusal::LeftOut(if hidden {
                "it is hidden from the service".into()
            } else {
                "it is covered by another mount".into()
            }));
        }
        for above in passed {
            let fs_type = above.fs_type.as_str();
            let is_root = above.point == Path::new("/");
            if IN_MEMORY.contains(&fs_type) || (is_root && ALSO_ROOT.contains(&fs_type)) {
                continue;
            }
            let below = |r: &str| format!("it lies below {}: {r}", self.clean(&above.point));
            self.device(above).map_err(|refusal| match refusal {
                Refusal::LeftOut(r) => Refusal::LeftOut(below(&r)),
                Refusal::Unclear(r) => Refusal::Unclear(below(&r)),
            })?;
        }
        self.device(mount)
    }

    fn device(&self, mount: &Mount) -> Result<Device, Refusal> {
        if !WATCHED.contains(&mount.fs_type.as_str()) {
            return Err(Refusal::LeftOut(not_watched(&mount.fs_type)));
        }
        if SECOND_DEVICE.iter().any(|o| mount.names_device(o)) {
            return Err(Refusal::LeftOut("it uses a second device".into()));
        }
        if let Some(known) = self.devices.borrow().get(&mount.dev) {
            return known.clone();
        }
        let device = self.find_device(mount);
        self.devices.borrow_mut().insert(mount.dev, device.clone());
        device
    }

    fn find_device(&self, mount: &Mount) -> Result<Device, Refusal> {
        if mount.fs_type == "btrfs" {
            let (uuid, local) = self.blocks.check_btrfs(&mount.source)?;
            return Ok(Device {
                uuid: Some(uuid),
                removable: local.removable,
            });
        }
        let local = self.blocks.check(mount.dev)?;
        let name = self.blocks.name(mount.dev)?;
        if mount.fs_type == "f2fs" {
            let map = self.root.join(format!("proc/fs/f2fs/{name}/disk_map"));
            match fs::read_to_string(map) {
                Ok(map) if !map.contains("Disk Map for multi devices") => {}
                Ok(_) => return Err(Refusal::LeftOut("it is on several disks".into())),
                Err(_) => {
                    let reason = "the kernel does not say on how many disks it is";
                    return Err(Refusal::LeftOut(reason.into()));
                }
            }
        }
        Ok(Device {
            uuid: self.uuids.get(&name).cloned(),
            removable: local.removable,
        })
    }

    /// The path without names of people, UUIDs and characters that cannot be shown.
    fn clean(&self, path: &Path) -> String {
        let parts: Vec<String> = path
            .components()
            .skip(1)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let person = person_in(&parts);
        let shown = parts.iter().enumerate().map(|(i, part)| {
            let is_uuid = self.uuids.values().any(|u| u.eq_ignore_ascii_case(part));
            if Some(i) == person || is_uuid {
                "…".into()
            } else {
                without_uuids(part)
            }
        });
        format!("/{}", shown.collect::<Vec<_>>().join("/"))
    }
}

/// Which part of a path is the name of a person.
fn person_in(parts: &[String]) -> Option<usize> {
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    match parts[..] {
        ["home", _, ..] | ["media", _, _, ..] => Some(1),
        ["var", "home", _, ..] | ["run", "media", _, _, ..] => Some(2),
        _ => None,
    }
}

/// `/media/<user>/<name>` and `/run/media/<user>/<name>`, where desktops put USB sticks.
fn is_media(path: &Path) -> bool {
    let depth = path
        .components()
        .filter(|c| *c != Component::RootDir)
        .count();
    (path.starts_with("/media") && depth == 3) || (path.starts_with("/run/media") && depth == 4)
}

fn without_uuids(text: &str) -> String {
    const DIGITS: usize = 36;
    let is_uuid = |bytes: &[u8]| {
        bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
    };
    let mut text = text.to_string();
    while let Some(start) = text.as_bytes().windows(DIGITS).position(is_uuid) {
        text.replace_range(start..start + DIGITS, "…");
    }
    let bad = |c: char| c.is_control() || c == char::REPLACEMENT_CHARACTER;
    text.replace(bad, "?")
}

fn is_kernels(path: &Path) -> bool {
    ["/proc", "/sys", "/dev"]
        .iter()
        .any(|p| path.starts_with(p))
}

fn not_watched(fs_type: &str) -> String {
    format!("file systems of type {fs_type} are not watched")
}

fn table_error(e: &io::Error) -> SensorError {
    SensorError {
        component: NAME.into(),
        code: "mount_table_error".into(),
        device: None,
        message: format!("Failed reading the mount table: {e}"),
    }
}

#[derive(Default)]
struct Sizes {
    total: Option<u64>,
    used: Option<u64>,
    free: Option<u64>,
    used_pct: Option<f64>,
    inodes_used_pct: Option<f64>,
}

impl Sizes {
    /// `None` if the counts cannot be true.
    fn of(c: &Counts) -> Option<Self> {
        let used = c.blocks.checked_sub(c.free)?;
        if c.available > c.blocks {
            return None;
        }
        // Reserved blocks count neither as used nor as free, as in `df`.
        let usable = used + c.available;
        if usable == 0 {
            return None;
        }
        let bytes = |blocks: u64| blocks.checked_mul(c.block_size);
        let inodes_used = c.files.checked_sub(c.files_free).filter(|_| c.files > 0);
        Some(Self {
            total: Some(bytes(c.blocks)?),
            used: Some(bytes(used)?),
            free: Some(bytes(c.available)?),
            used_pct: Some(100.0 * used as f64 / usable as f64),
            inodes_used_pct: inodes_used.map(|n| 100.0 * n as f64 / c.files as f64),
        })
    }
}
