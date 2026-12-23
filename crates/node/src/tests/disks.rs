//! Local disks, on made-up machines: a /proc, /sys, /dev and /etc in a temporary folder.

use super::{CountingHost, host_sample, wait_for, write_fixture};
use crate::collector::TelemetryCollector;
use crate::collector::disks::{DiskSample, DiskSource, Disks, Progress};
use crate::collector::filesystems::{Counts, FilesystemReader, OpenFolder, PathProbe};
use crate::collector::mounts::MountTable;
use crate::collector::nvme::NvmeReader;
use crate::http::{NodeHttpState, build_router};
use crate::sampler::Sampler;
use axum::http::Method;
use jiff::Timestamp;
use seebeck_protocol::{Filesystem, NvmeDrive};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tower::ServiceExt;

const GIB: u64 = 1 << 30;

type Hook = Box<dyn Fn(&Path) + Send>;

/// Stands in for the kernel. Records every path that is looked up.
#[derive(Default)]
struct Kernel {
    opened: Mutex<Vec<PathBuf>>,
    /// Error numbers for paths that cannot be opened.
    refuses: Mutex<HashMap<PathBuf, i32>>,
    counts: Mutex<HashMap<PathBuf, Counts>>,
    broken: Mutex<Vec<PathBuf>>,
    before_open: Mutex<Option<Hook>>,
}

struct FakeProbe {
    kernel: Arc<Kernel>,
    table: PathBuf,
}

struct FakeFolder {
    id: u32,
    counts: io::Result<Counts>,
}

impl OpenFolder for FakeFolder {
    fn mount_id(&self) -> io::Result<u32> {
        Ok(self.id)
    }
    fn counts(&self) -> io::Result<Counts> {
        match &self.counts {
            Ok(c) => Ok(*c),
            Err(e) => Err(io::Error::from_raw_os_error(e.raw_os_error().unwrap())),
        }
    }
}

const ENOENT: i32 = 2;
const EIO: i32 = 5;
const EAGAIN: i32 = 11;
const EACCES: i32 = 13;
const ENOTDIR: i32 = 20;
const EINVAL: i32 = 22;
const ENOSYS: i32 = 38;

/// 100 GiB, of which 40 are used, 5 are reserved for root and 55 can be used.
const SOME: Counts = Counts {
    block_size: 4096,
    blocks: 100 * GIB / 4096,
    free: 60 * GIB / 4096,
    available: 55 * GIB / 4096,
    files: 1000,
    files_free: 750,
};

impl PathProbe for FakeProbe {
    fn open(&self, path: &Path) -> io::Result<Box<dyn OpenFolder>> {
        self.kernel.opened.lock().unwrap().push(path.into());
        if let Some(hook) = &*self.kernel.before_open.lock().unwrap() {
            hook(path);
        }
        if let Some(code) = self.kernel.refuses.lock().unwrap().get(path) {
            return Err(io::Error::from_raw_os_error(*code));
        }
        let table = MountTable::parse(&fs::read(&self.table)?)?;
        let counts = self.kernel.counts.lock().unwrap().get(path).copied();
        let broken = self.kernel.broken.lock().unwrap().iter().any(|b| b == path);
        Ok(Box::new(FakeFolder {
            id: table.walk(path).last().unwrap().id,
            counts: if broken {
                Err(io::Error::from_raw_os_error(EIO))
            } else {
                Ok(counts.unwrap_or(SOME))
            },
        }))
    }
}

struct Machine {
    dir: TempDir,
    kernel: Arc<Kernel>,
}

impl Machine {
    /// Has /proc, /sys and /dev, and its `/` on the second partition of an NVMe drive.
    fn new() -> Self {
        let m = Self {
            dir: TempDir::new().unwrap(),
            kernel: Arc::default(),
        };
        write_fixture(m.dir.path(), "etc/machine-id", "0123456789abcdef\n");
        write_fixture(m.dir.path(), "proc/self/mountinfo", "");
        for dir in ["dev/disk/by-uuid", "sys/block", "sys/dev/block"] {
            fs::create_dir_all(m.path(dir)).unwrap();
        }
        m.nvme("nvme0", "pcie");
        m.disk("nvme0n1", "259:0", "pci0000:00/0000:00:01.0/nvme/nvme0");
        m.part("nvme0n1", "nvme0n1p1", "259:1");
        m.part("nvme0n1", "nvme0n1p2", "259:2");
        m.uuid("11111111-2222-3333-4444-555555555555", "nvme0n1p2");
        m.uuid("AAAA-BBBB", "nvme0n1p1");
        m.mounts("20 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw");
        m.mounts("21 20 0:20 / /proc rw - proc proc rw");
        m.mounts("22 20 0:21 / /sys rw - sysfs sysfs rw");
        m.mounts("23 20 0:5 / /dev rw - devtmpfs devtmpfs rw");
        m
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn table(&self) -> PathBuf {
        self.path("proc/self/mountinfo")
    }

    /// Adds a line to the mount table.
    fn mounts(&self, line: &str) {
        let old = fs::read_to_string(self.table()).unwrap();
        fs::write(self.table(), format!("{old}{line}\n")).unwrap();
    }

    fn link(&self, target: &str, link: &str) {
        let link = self.path(link);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(self.path(target), link).unwrap();
    }

    fn nvme(&self, controller: &str, transport: &str) {
        let dir = format!("sys/devices/pci0000:00/0000:00:01.0/nvme/{controller}");
        write_fixture(self.dir.path(), &format!("{dir}/transport"), transport);
        self.link("sys/class/nvme", &format!("{dir}/subsystem"));
    }

    fn device_link(&self, device: &str, subsystem: &str) {
        self.link(
            &format!("sys/bus/{subsystem}"),
            &format!("sys/devices/{device}/subsystem"),
        );
    }

    /// A disk whose controller or port is the folder `device`.
    fn disk(&self, name: &str, dev: &str, device: &str) {
        let dir = format!("sys/devices/{device}/block/{name}");
        write_fixture(self.dir.path(), &format!("{dir}/removable"), "0\n");
        self.link(&format!("sys/devices/{device}"), &format!("{dir}/device"));
        self.link(&dir, &format!("sys/block/{name}"));
        self.link(&dir, &format!("sys/dev/block/{dev}"));
    }

    fn scsi(&self, name: &str, dev: &str, device: &str) {
        self.device_link(device, "scsi");
        self.disk(name, dev, device);
    }

    fn part(&self, disk: &str, name: &str, dev: &str) {
        write_fixture(
            self.dir.path(),
            &format!("sys/block/{disk}/{name}/partition"),
            "1\n",
        );
        self.link(
            &format!("sys/block/{disk}/{name}"),
            &format!("sys/dev/block/{dev}"),
        );
    }

    /// LUKS, LVM or RAID on top of other devices.
    fn stacked(&self, name: &str, dev: &str, below: &[&str]) {
        let dir = format!("sys/devices/virtual/block/{name}");
        write_fixture(self.dir.path(), &format!("{dir}/removable"), "0\n");
        write_fixture(
            self.dir.path(),
            &format!("{dir}/dm/name"),
            &format!("mapped-{name}\n"),
        );
        for (disk, part) in below.iter().map(|b| b.split_once('/').unwrap_or((b, ""))) {
            let short = if part.is_empty() { disk } else { part };
            self.link(
                &format!("sys/block/{disk}/{part}"),
                &format!("{dir}/slaves/{short}"),
            );
        }
        self.link(&dir, &format!("sys/block/{name}"));
        self.link(&dir, &format!("sys/dev/block/{dev}"));
    }

    fn btrfs(&self, uuid: &str, members: &[&str]) {
        for member in members {
            let (disk, part) = member.split_once('/').unwrap_or((member, ""));
            let short = if part.is_empty() { disk } else { part };
            self.link(
                &format!("sys/block/{disk}/{part}"),
                &format!("sys/fs/btrfs/{uuid}/devices/{short}"),
            );
        }
    }

    fn uuid(&self, uuid: &str, name: &str) {
        symlink(
            format!("../../{name}"),
            self.path(&format!("dev/disk/by-uuid/{uuid}")),
        )
        .unwrap();
    }

    fn refuse(&self, path: &str, code: i32) {
        self.kernel
            .refuses
            .lock()
            .unwrap()
            .insert(path.into(), code);
    }

    fn read(&self) -> DiskSample<Filesystem> {
        let probe = FakeProbe {
            kernel: Arc::clone(&self.kernel),
            table: self.table(),
        };
        FilesystemReader::new(self.dir.path(), Box::new(probe)).read(&Progress::default())
    }

    fn opened(&self) -> Vec<String> {
        let opened = self.kernel.opened.lock().unwrap();
        opened.iter().map(|p| p.display().to_string()).collect()
    }
}

fn paths(sample: &DiskSample<Filesystem>) -> Vec<&str> {
    let items = sample.items.as_ref().expect("supported");
    items.iter().map(|f| f.path.as_str()).collect()
}

fn at<'a>(sample: &'a DiskSample<Filesystem>, path: &str) -> &'a Filesystem {
    let items = sample.items.as_ref().expect("supported");
    items
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} is not in {:?}", paths(sample)))
}

/// Why `path` was left out.
fn reason<'a>(sample: &'a DiskSample<Filesystem>, path: &str) -> &'a str {
    let mut notes = sample.notes.iter();
    let note = notes.find(|n| n.name == path);
    &note
        .unwrap_or_else(|| panic!("{path} is not in {:?}", sample.notes))
        .reason
}

/// Only `/` is listed, nothing else was looked up, and nothing is unclear.
#[track_caller]
fn assert_left_out(m: &Machine, path: &str, why: &str) {
    let sample = m.read();
    assert_eq!(paths(&sample), ["/"]);
    assert_eq!(m.opened(), ["/"], "nothing else may be looked up");
    assert!(sample.complete, "{:?}", sample.notes);
    let given = reason(&sample, path);
    assert!(given.contains(why), "{path}: {given}");
}

// ---------- The mount table ----------

#[test]
fn the_mount_table_is_read_with_all_its_oddities() {
    let table = MountTable::parse(
        b"36 35 98:0 /sub /mnt/with\\040space\\134x rw,noatime shared:1 master:2 - ext3 /dev/root ro,errors=continue\n\
          37 36 0:40 / /mnt/\xff rw - tmpfs none rw\n",
    )
    .unwrap();
    let [first, second] = table.mounts() else {
        panic!("{table:?}");
    };
    assert_eq!((first.id, first.parent, first.dev), (36, 35, (98, 0)));
    assert_eq!(first.point, Path::new("/mnt/with space\\x"));
    assert_eq!(
        (first.fs_type.as_str(), first.root.to_str()),
        ("ext3", Some("/sub"))
    );
    assert!(first.has_option("ro"), "the options of the file system");
    assert_eq!(second.fs_type, "tmpfs");

    for broken in [
        "36 35 98:0 / /mnt rw",
        "x 35 98:0 / /mnt rw - ext4 a rw",
        "nonsense",
    ] {
        assert!(MountTable::parse(broken.as_bytes()).is_err(), "{broken}");
    }
}

#[test]
fn a_walk_follows_what_lies_on_the_way_now() {
    let walk = |table: &str, path: &str| -> Vec<u32> {
        let table = MountTable::parse(table.as_bytes()).unwrap();
        table.walk(Path::new(path)).iter().map(|m| m.id).collect()
    };
    let plain = "1 0 8:1 / / rw - ext4 a rw\n2 1 8:2 / /srv/data rw - ext4 b rw\n";
    assert_eq!(walk(plain, "/srv/data"), [1, 2]);
    assert_eq!(walk(plain, "/srv"), [1]);
    assert_eq!(walk(plain, "/srv/data/deeper"), [1, 2]);

    // A share over the folder above. The disk stays in the table and looks normal.
    let covered = format!("{plain}3 1 0:9 / /srv rw - nfs4 h:/x rw\n");
    assert_eq!(walk(&covered, "/srv/data"), [1, 3]);

    // One on top of another, at the same place.
    let twice = format!("{plain}3 2 8:3 / /srv/data rw - ext4 c rw\n");
    assert_eq!(walk(&twice, "/srv/data"), [1, 2, 3]);

    // The kernel starts at the root folder of the process, whatever was mounted over it.
    let over_root = "1 0 8:1 / / rw - ext4 a rw\n3 1 0:9 / / rw - tmpfs t rw\n\
                     2 1 8:2 / /data rw - ext4 b rw\n";
    assert_eq!(walk(over_root, "/data"), [1, 2]);
}

// ---------- What counts ----------

#[test]
fn an_ordinary_machine_lists_its_partitions() {
    let m = Machine::new();
    m.mounts("30 20 259:1 / /boot/efi rw - vfat /dev/nvme0n1p1 rw,fmask=0077");
    let none = Counts {
        files: 0,
        files_free: 0,
        ..SOME
    };
    m.kernel
        .counts
        .lock()
        .unwrap()
        .insert("/boot/efi".into(), none);
    let sample = m.read();
    assert_eq!(paths(&sample), ["/", "/boot/efi"]);
    assert!(sample.complete);
    assert_eq!((sample.errors.len(), sample.unsupported.len()), (0, 0));

    let root = at(&sample, "/");
    assert_eq!(root.fs_type, "ext4");
    assert_eq!(
        (root.temporary_id, root.read_only, root.removable),
        (false, false, false)
    );
    assert_eq!(root.total_bytes, Some(100 * GIB));
    assert_eq!(root.used_bytes, Some(40 * GIB));
    assert_eq!(
        root.free_bytes,
        Some(55 * GIB),
        "without what is kept for root"
    );
    assert_eq!(root.used_pct, Some(100.0 * 40.0 / 95.0));
    assert_eq!(root.inodes_used_pct, Some(25.0));
    let efi = at(&sample, "/boot/efi");
    assert_eq!(efi.inodes_used_pct, None, "vfat has none");
    assert_ne!(efi.id, root.id);
}

#[test]
fn file_systems_of_other_types_are_left_out() {
    for (fs_type, source) in [
        ("nfs", "server:/export"),
        ("nfs4", "server:/export"),
        ("cifs", "//server/share"),
        ("smb3", "//server/share"),
        ("fuse.sshfs", "user@server:"),
        ("fuse.rclone", "remote:"),
        ("fuse.mergerfs", "a:b"),
        ("fuseblk", "/dev/nvme0n1p1"),
        ("autofs", "systemd-1"),
        ("ceph", "mon:/"),
        ("9p", "host"),
        ("virtiofs", "host"),
        ("zfs", "tank/data"),
        ("bcachefs", "/dev/nvme0n1p1"),
        ("something-new", "/dev/nvme0n1p1"),
    ] {
        let m = Machine::new();
        m.mounts(&format!("30 20 0:50 / /data rw - {fs_type} {source} rw"));
        assert_left_out(&m, "/data", fs_type);
    }
}

/// The newer of the two NTFS drivers counts only the file entries that exist right now.
/// Their number grows with every new file, so it says nothing about running out.
#[test]
fn the_inode_count_of_ntfs_is_no_limit() {
    let m = Machine::new();
    m.mounts("30 20 259:1 / /windows rw - ntfs /dev/nvme0n1p1 rw");
    let sample = m.read();
    let windows = at(&sample, "/windows");
    assert!(windows.used_pct.is_some());
    assert_eq!(windows.inodes_used_pct, None);
    assert!(at(&sample, "/").inodes_used_pct.is_some());
}

#[test]
fn file_systems_that_live_in_memory_are_not_even_mentioned() {
    let m = Machine::new();
    m.mounts("30 20 0:50 / /run rw - tmpfs tmpfs rw");
    m.mounts("31 20 7:1 / /snap/core/1 ro - squashfs /dev/loop1 ro");
    let sample = m.read();
    assert_eq!(paths(&sample), ["/"]);
    assert!(sample.notes.is_empty(), "{:?}", sample.notes);
}

#[test]
fn a_file_system_with_a_second_device_is_left_out() {
    for option in [
        "logdev=/dev/sdz1",
        "rtdev=/dev/sdz1",
        "journal_dev=0x811",
        "journal_path=/dev/sdz1",
    ] {
        let m = Machine::new();
        m.mounts(&format!(
            "30 20 259:1 / /data rw - xfs /dev/nvme0n1p1 rw,{option}"
        ));
        assert_left_out(&m, "/data", "second device");
    }
    // In the options of the mount it means nothing.
    let m = Machine::new();
    m.mounts("30 20 259:1 / /data rw,logdev=x - xfs /dev/nvme0n1p1 rw,logdev=none");
    assert_eq!(paths(&m.read()), ["/", "/data"]);
}

#[test]
fn f2fs_counts_only_if_it_is_known_to_be_on_one_disk() {
    let mount = "30 20 259:1 / /data rw - f2fs /dev/nvme0n1p1 rw";
    let m = Machine::new();
    m.mounts(mount);
    assert_left_out(&m, "/data", "how many disks");

    let map = "proc/fs/f2fs/nvme0n1p1/disk_map";
    write_fixture(
        m.dir.path(),
        map,
        "Address Layout   :  4096B Block address\n",
    );
    assert_eq!(paths(&m.read()), ["/", "/data"]);

    let m = Machine::new();
    m.mounts(mount);
    let several = "Address Layout\n\nDisk Map for multi devices:\nDisk: 0 (0% used)\n";
    write_fixture(m.dir.path(), map, several);
    assert_left_out(&m, "/data", "several disks");
}

#[test]
fn local_disks_of_every_kind_are_listed() {
    type Setup = fn(&Machine);
    let cases: [(&str, Setup); 11] = [
        ("SATA", |m| {
            m.scsi(
                "sda",
                "8:0",
                "pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0",
            )
        }),
        ("USB", |m| {
            m.scsi(
                "sda",
                "8:0",
                "pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host6/target6:0:0/6:0:0:0",
            )
        }),
        ("SAS", |m| {
            m.scsi(
                "sda",
                "8:0",
                "pci0000:00/0000:01:00.0/host1/port-1:0/end_device-1:0/target1:0:0/1:0:0:0",
            );
        }),
        ("RAID card", |m| {
            m.scsi(
                "sda",
                "8:0",
                "pci0000:00/0000:02:00.0/host2/target2:2:0/2:2:0:0",
            );
            m.link(
                "sys/bus/pci/drivers/megaraid_sas",
                "sys/devices/pci0000:00/0000:02:00.0/driver",
            );
        }),
        ("virtual SCSI", |m| {
            m.scsi(
                "sda",
                "8:0",
                "pci0000:00/0000:00:05.0/virtio2/host3/target3:0:0/3:0:0:0",
            );
            m.link(
                "sys/bus/virtio/drivers/virtio_scsi",
                "sys/devices/pci0000:00/0000:00:05.0/virtio2/driver",
            );
        }),
        ("virtio", |m| {
            m.device_link("pci0000:00/0000:00:06.0/virtio3", "virtio");
            m.disk("vda", "8:0", "pci0000:00/0000:00:06.0/virtio3");
        }),
        ("memory card", |m| {
            m.device_link("platform/mmc0/mmc0:0001", "mmc");
            m.disk("mmcblk0", "8:0", "platform/mmc0/mmc0:0001");
        }),
        ("Apple", |m| {
            m.nvme("nvme1", "apple-nvme");
            m.disk("nvme1n1", "8:0", "pci0000:00/0000:00:01.0/nvme/nvme1");
        }),
        ("multipath", |m| {
            m.device_link("virtual/nvme-subsystem/nvme-subsys0", "nvme-subsystem");
            m.disk("nvme5n1", "8:0", "virtual/nvme-subsystem/nvme-subsys0");
            m.link(
                "sys/devices/pci0000:00/0000:00:01.0/nvme/nvme0",
                "sys/devices/virtual/nvme-subsystem/nvme-subsys0/nvme0",
            );
        }),
        ("LVM on LUKS on RAID", |m| {
            m.stacked("md0", "9:0", &["nvme0n1/nvme0n1p1"]);
            m.part("md0", "md0p1", "259:9");
            m.stacked("dm-0", "253:0", &["md0/md0p1"]);
            m.stacked("dm-1", "8:0", &["dm-0"]);
        }),
        ("RAID over two", |m| {
            m.scsi(
                "sdb",
                "8:16",
                "pci0000:00/0000:00:17.0/ata2/host1/target1:0:0/1:0:0:0",
            );
            m.stacked("md0", "8:0", &["sdb", "nvme0n1"]);
        }),
    ];
    for (name, setup) in cases {
        let m = Machine::new();
        setup(&m);
        m.mounts("30 20 8:0 / /data rw - ext4 /dev/x rw");
        let sample = m.read();
        assert_eq!(paths(&sample), ["/", "/data"], "{name}: {:?}", sample.notes);
        assert!(!at(&sample, "/data").removable, "{name}");
    }
}

#[test]
fn disks_that_are_not_shown_to_be_local_are_left_out() {
    const ISCSI: &str = "platform/host7/session1/target7:0:0/7:0:0:0";
    type Setup = fn(&Machine);
    let cases: [(&str, &str, Setup); 14] = [
        ("iSCSI", "over a network", |m| m.scsi("sda", "8:0", ISCSI)),
        ("Fibre Channel", "over a network", |m| {
            m.scsi(
                "sda",
                "8:0",
                "pci0000:00/0000:03:00.0/host8/rport-8:0-1/target8:0:0/8:0:0:0",
            );
        }),
        ("USB from another machine", "from another machine", |m| {
            m.scsi(
                "sda",
                "8:0",
                "platform/vhci_hcd.0/usb5/5-1/5-1:1.0/host9/target9:0:0/9:0:0:0",
            );
        }),
        (
            "a card reader from another machine",
            "from another machine",
            |m| {
                m.device_link(
                    "platform/vhci_hcd.0/usb5/5-1/mmc_host/mmc1/mmc1:0001",
                    "mmc",
                );
                m.disk(
                    "mmcblk1",
                    "8:0",
                    "platform/vhci_hcd.0/usb5/5-1/mmc_host/mmc1/mmc1:0001",
                );
            },
        ),
        ("a test target that can be anything", "not known", |m| {
            m.scsi(
                "sda",
                "8:0",
                "tcm_loop_0/tcm_loop_adapter_0/host5/target5:0:1/5:0:1:0",
            );
        }),
        ("an unknown card", "not known", |m| {
            m.scsi(
                "sda",
                "8:0",
                "pci0000:00/0000:04:00.0/host4/target4:0:0/4:0:0:0",
            );
            m.link(
                "sys/bus/pci/drivers/brand_new",
                "sys/devices/pci0000:00/0000:04:00.0/driver",
            );
        }),
        ("Ceph RBD", "not known", |m| {
            m.device_link("rbd/0", "rbd");
            m.disk("rbd0", "8:0", "rbd/0");
        }),
        ("NBD, loop, DRBD or zram", "not a disk", |m| {
            m.stacked("nbd0", "8:0", &[]);
        }),
        ("NVMe over TCP", "over tcp", |m| {
            m.nvme("nvme3", "tcp");
            m.disk("nvme3n1", "8:0", "pci0000:00/0000:00:01.0/nvme/nvme3");
        }),
        ("NVMe over something new", "over warp", |m| {
            m.nvme("nvme3", "warp");
            m.disk("nvme3n1", "8:0", "pci0000:00/0000:00:01.0/nvme/nvme3");
        }),
        ("multipath with one controller far away", "over rdma", |m| {
            m.nvme("nvme3", "rdma");
            let subsystem = "virtual/nvme-subsystem/nvme-subsys0";
            m.device_link(subsystem, "nvme-subsystem");
            m.disk("nvme5n1", "8:0", subsystem);
            for c in ["nvme0", "nvme3"] {
                m.link(
                    &format!("sys/devices/pci0000:00/0000:00:01.0/nvme/{c}"),
                    &format!("sys/devices/{subsystem}/{c}"),
                );
            }
        }),
        ("multipath without a controller", "no controller", |m| {
            m.device_link("virtual/nvme-subsystem/nvme-subsys0", "nvme-subsystem");
            m.disk("nvme5n1", "8:0", "virtual/nvme-subsystem/nvme-subsys0");
        }),
        ("LVM over a local and a far disk", "over a network", |m| {
            m.scsi("sdb", "8:16", ISCSI);
            m.stacked("dm-0", "8:0", &["nvme0n1/nvme0n1p1", "sdb"]);
        }),
        ("a disk that was pulled out", "gone", |_| {}),
    ];
    for (name, why, setup) in cases {
        eprintln!("{name}");
        let m = Machine::new();
        setup(&m);
        m.mounts("30 20 8:0 / /data rw - ext4 /dev/x rw");
        assert_left_out(&m, "/data", why);
    }
}

#[test]
fn a_disk_that_cannot_be_judged_makes_the_list_incomplete() {
    let m = Machine::new();
    m.stacked("dm-0", "8:0", &[]);
    write_fixture(m.dir.path(), "sys/block/dm-0/slaves", "not a folder");
    m.mounts("30 20 8:0 / /data rw - ext4 /dev/x rw");
    let sample = m.read();
    assert_eq!((paths(&sample), sample.complete), (vec!["/"], false));
    assert_eq!(m.opened(), ["/"]);
}

#[test]
fn devices_stacked_without_end_are_left_out() {
    let m = Machine::new();
    m.stacked("dm-0", "8:0", &["dm-0"]);
    m.mounts("30 20 8:0 / /data rw - ext4 /dev/x rw");
    assert_left_out(&m, "/data", "too deep");
}

const BTRFS: &str = "99999999-8888-7777-6666-555555555555";

#[test]
fn btrfs_is_found_by_the_disk_in_the_mount_table() {
    let m = Machine::new();
    m.scsi(
        "sda",
        "8:0",
        "pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0",
    );
    m.stacked("dm-0", "253:0", &["nvme0n1/nvme0n1p1"]);
    m.btrfs(BTRFS, &["dm-0", "sda"]);
    m.mounts("30 20 0:45 / /data rw - btrfs /dev/mapper/mapped-dm-0 rw,subvolid=5,subvol=/");
    let by_name = m.read();
    assert_eq!(paths(&by_name), ["/", "/data"], "{:?}", by_name.notes);
    assert!(!at(&by_name, "/data").temporary_id);

    // The kernel may name any member, and by any of its links.
    for source in ["/dev/sda", "/dev/disk/by-id/a-link"] {
        let m = Machine::new();
        m.scsi(
            "sda",
            "8:0",
            "pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0",
        );
        m.btrfs(BTRFS, &["sda"]);
        fs::create_dir_all(m.path("dev/disk/by-id")).unwrap();
        symlink("../../sda", m.path("dev/disk/by-id/a-link")).unwrap();
        m.mounts(&format!("30 20 0:45 / /data rw - btrfs {source} rw"));
        let sample = m.read();
        assert_eq!(at(&sample, "/data").id, at(&by_name, "/data").id);
    }
}

#[test]
fn btrfs_with_a_member_far_away_or_unknown_is_left_out() {
    let m = Machine::new();
    m.scsi("sda", "8:0", "platform/host7/session1/target7:0:0/7:0:0:0");
    m.btrfs(BTRFS, &["nvme0n1/nvme0n1p1", "sda"]);
    m.mounts("30 20 0:45 / /data rw - btrfs /dev/nvme0n1p1 rw");
    assert_left_out(&m, "/data", "over a network");

    for source in ["/dev/sdz", "/dev/mapper/other", "/dev/../data/x", "none"] {
        let m = Machine::new();
        m.btrfs(BTRFS, &["nvme0n1/nvme0n1p1"]);
        m.mounts(&format!("30 20 0:45 / /data rw - btrfs {source} rw"));
        assert_left_out(&m, "/data", "cannot be found");
    }
}

// ---------- The way there ----------

#[test]
fn a_disk_below_a_share_is_never_looked_up() {
    let m = Machine::new();
    m.mounts("30 20 0:50 / /srv rw - nfs4 server:/srv rw");
    m.mounts("31 30 259:1 / /srv/data rw - ext4 /dev/nvme0n1p1 rw");
    assert_left_out(&m, "/srv/data", "nfs4");

    // Mounted later over the folder above. The table shows no link between the two.
    let m = Machine::new();
    m.mounts("30 20 259:1 / /srv/data rw - ext4 /dev/nvme0n1p1 rw");
    m.mounts("31 20 0:50 / /srv rw - nfs4 server:/srv rw");
    assert_left_out(&m, "/srv/data", "covered");

    let m = Machine::new();
    m.scsi("sda", "8:0", "platform/host7/session1/target7:0:0/7:0:0:0");
    m.mounts("30 20 8:0 / /srv rw - ext4 /dev/sda rw");
    m.mounts("31 30 259:1 / /srv/data rw - ext4 /dev/nvme0n1p1 rw");
    assert_left_out(&m, "/srv/data", "over a network");
}

#[test]
fn the_way_may_lead_through_memory_and_any_root_file_system() {
    let m = Machine::new();
    m.mounts("30 20 0:50 / /run rw - tmpfs tmpfs rw");
    m.mounts("31 30 259:1 / /run/data rw - ext4 /dev/nvme0n1p1 rw");
    assert_eq!(paths(&m.read()), ["/", "/run/data"]);

    for fs_type in ["zfs", "bcachefs", "overlay"] {
        let m = Machine::new();
        let table = fs::read_to_string(m.table()).unwrap();
        let root = format!("20 1 0:30 / / rw - {fs_type} root rw");
        let rest = table.split_once('\n').unwrap().1;
        fs::write(m.table(), format!("{root}\n{rest}")).unwrap();
        m.mounts("30 20 259:1 / /data rw - ext4 /dev/nvme0n1p1 rw");
        assert_eq!(paths(&m.read()), ["/data"], "{fs_type}");
        assert_eq!(m.opened(), ["/data"]);
    }

    let m = Machine::new();
    m.mounts("30 20 0:50 / /tank rw - zfs tank rw");
    m.mounts("31 30 259:1 / /tank/data rw - ext4 /dev/nvme0n1p1 rw");
    assert_left_out(&m, "/tank/data", "zfs");
}

#[test]
fn one_file_system_is_listed_once_at_its_best_place() {
    let m = Machine::new();
    m.mounts("30 20 259:2 /var/www /www rw - ext4 /dev/nvme0n1p2 rw");
    m.mounts("31 20 259:1 /a /a rw - ext4 /dev/nvme0n1p1 rw");
    m.mounts("32 20 259:1 / /mnt/long/path rw - ext4 /dev/nvme0n1p1 rw");
    m.mounts("33 20 259:1 / /mnt/disk rw - ext4 /dev/nvme0n1p1 rw");
    let sample = m.read();
    assert_eq!(paths(&sample), ["/", "/mnt/disk"]);
    assert!(sample.notes.is_empty(), "{:?}", sample.notes);

    // The usual Btrfs layout: `/` is a subvolume, and all of it is mounted elsewhere.
    let m = Machine::new();
    m.btrfs(BTRFS, &["nvme0n1/nvme0n1p2"]);
    let table = fs::read_to_string(m.table()).unwrap();
    let rest = table.split_once('\n').unwrap().1;
    fs::write(
        m.table(),
        format!("20 1 0:45 /@ / rw - btrfs /dev/nvme0n1p2 rw\n{rest}"),
    )
    .unwrap();
    m.mounts("30 20 0:45 / /mnt/all rw - btrfs /dev/nvme0n1p2 rw");
    m.mounts("31 20 0:45 /@home /home rw - btrfs /dev/nvme0n1p2 rw");
    assert_eq!(paths(&m.read()), ["/"]);
}

#[test]
fn a_covered_place_does_not_hide_an_open_one() {
    let m = Machine::new();
    m.mounts("30 20 259:1 / /srv/data rw - ext4 /dev/nvme0n1p1 rw");
    m.mounts("31 20 259:1 / /mnt/also/data rw - ext4 /dev/nvme0n1p1 rw");
    m.mounts("32 20 0:50 / /srv rw - nfs4 server:/srv rw");
    assert_eq!(paths(&m.read()), ["/", "/mnt/also/data"]);
    assert_eq!(m.opened(), ["/", "/mnt/also/data"]);
}

#[test]
fn the_tables_of_a_hardened_service_are_understood() {
    let hidden = include_str!("fixtures/mountinfo_home_hidden.txt");
    let visible = include_str!("fixtures/mountinfo_home_visible.txt");
    for (table, home_is_hidden) in [(hidden, true), (visible, false)] {
        let m = Machine::new();
        // A home partition of its own, below what systemd puts on top.
        let (id, parent) = table.split_once(' ').map(|(id, _)| (900, id)).unwrap();
        let home = format!("{id} {parent} 8:0 / /home ro - xfs /dev/sda rw\n");
        m.scsi(
            "sda",
            "8:0",
            "pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0",
        );
        let table = table.replace(
            &format!(" {parent} 0:60 /systemd/inaccessible/dir /home "),
            " 900 0:60 /systemd/inaccessible/dir /home ",
        );
        fs::write(m.table(), format!("{table}{home}")).unwrap();
        let sample = m.read();
        let expected = if home_is_hidden {
            assert!(reason(&sample, "/home").contains("hidden from the service"));
            vec!["/", "/boot/efi"]
        } else {
            vec!["/", "/boot/efi", "/home"]
        };
        assert_eq!(paths(&sample), expected);
        assert_eq!(m.opened(), expected);
        assert!(sample.complete);
        // The service may only read. The file systems themselves can be written.
        let items = sample.items.as_ref().unwrap();
        assert!(items.iter().all(|f| !f.read_only), "{items:?}");
    }
}

#[test]
fn a_file_system_that_can_only_be_read_says_so() {
    for (options, read_only) in [
        ("rw", false),
        ("ro", true),
        ("rw,errors=remount-ro", false),
        ("rw,emergency_ro", true),
        ("rw,shutdown", true),
    ] {
        let m = Machine::new();
        m.mounts(&format!(
            "30 20 259:1 / /data ro - ext4 /dev/nvme0n1p1 {options}"
        ));
        assert_eq!(at(&m.read(), "/data").read_only, read_only, "{options}");
    }
}

#[test]
fn a_machine_whose_kernel_folders_are_not_real_is_not_supported() {
    for (from, to) in [
        ("/sys rw - sysfs", "/sys rw - tmpfs"),
        ("/proc rw - proc", "/proc rw - fuse.lxcfs"),
        ("/dev rw - devtmpfs", "/dev rw - nfs4"),
    ] {
        let m = Machine::new();
        let table = fs::read_to_string(m.table()).unwrap();
        fs::write(m.table(), table.replace(from, to)).unwrap();
        let sample = m.read();
        assert_eq!(sample.items, None, "{to}");
        assert_eq!(sample.unsupported.len(), 1);
        assert_eq!(m.opened(), Vec::<String>::new());
    }
    let m = Machine::new();
    m.mounts("30 22 0:50 / /sys/dev/block rw - tmpfs tmpfs rw");
    assert_eq!(m.read().items, None);
}

// ---------- Reading ----------

#[test]
fn a_mount_that_changes_while_it_is_read_makes_the_list_incomplete() {
    let m = Machine::new();
    m.mounts("30 20 259:1 / /data rw - ext4 /dev/nvme0n1p1 rw");
    let (table, before) = (m.table(), fs::read_to_string(m.table()).unwrap());
    // Unmounted, and the number is given to a share at the same place.
    let share = "30 20 0:50 / /data rw - nfs4 server:/x rw";
    let after = before.replace("30 20 259:1 / /data rw - ext4 /dev/nvme0n1p1 rw", share);
    *m.kernel.before_open.lock().unwrap() = Some(Box::new(move |path| {
        if path == Path::new("/data") {
            fs::write(&table, &after).unwrap();
        }
    }));
    let sample = m.read();
    assert_eq!(paths(&sample), ["/"]);
    assert!(!sample.complete);
    assert!(sample.errors.is_empty(), "this is no fault");

    let m = Machine::new();
    m.mounts("30 20 259:1 / /data rw - ext4 /dev/nvme0n1p1 rw");
    m.refuse("/data", ENOENT);
    let sample = m.read();
    assert_eq!((paths(&sample), sample.complete), (vec!["/"], false));
}

#[test]
fn a_disk_that_may_not_be_read_is_listed_without_readings() {
    for (code, tries, why) in [(EACCES, 1, "permission"), (EAGAIN, 3, "may not enter")] {
        let m = Machine::new();
        m.mounts("30 20 259:1 / /data rw - ext4 /dev/nvme0n1p1 rw");
        m.refuse("/data", code);
        let sample = m.read();
        let data = at(&sample, "/data");
        assert_eq!((data.used_pct, data.total_bytes), (None, None));
        assert!(!data.temporary_id);
        assert!(at(&sample, "/").used_pct.is_some());
        assert!(sample.complete && sample.errors.is_empty());
        assert!(reason(&sample, "/data").contains(why));
        let opened = m.opened();
        assert_eq!(opened.iter().filter(|p| *p == "/data").count(), tries);
    }
}

#[test]
fn a_single_file_that_is_mounted_is_left_out() {
    let m = Machine::new();
    m.mounts("30 20 259:1 /hosts /etc/hosts rw - ext4 /dev/nvme0n1p1 rw");
    m.refuse("/etc/hosts", ENOTDIR);
    let sample = m.read();
    assert_eq!((paths(&sample), sample.complete), (vec!["/"], true));
}

#[test]
fn a_disk_that_fails_to_answer_is_an_error() {
    let m = Machine::new();
    m.mounts("30 20 259:1 / /home/alice/data rw - ext4 /dev/nvme0n1p1 rw");
    m.kernel
        .broken
        .lock()
        .unwrap()
        .push("/home/alice/data".into());
    let sample = m.read();
    assert_eq!(at(&sample, "/home/…/data").used_pct, None);
    let [error] = &sample.errors[..] else {
        panic!("{:?}", sample.errors);
    };
    assert_eq!(error.component, "filesystems");
    assert_eq!(error.device.as_deref(), Some("/home/…/data"));
    assert!(!error.message.contains("alice"), "{}", error.message);
}

#[test]
fn an_old_kernel_is_not_asked_in_another_way() {
    let m = Machine::new();
    m.refuse("/", EINVAL);
    let sample = m.read();
    assert_eq!(sample.items, None);
    assert!(sample.unsupported[0].reason.contains("5.12"));
    assert!(sample.errors.is_empty());
}

#[test]
fn a_sandbox_that_blocks_the_call_is_not_taken_for_an_old_kernel() {
    let m = Machine::new();
    m.refuse("/", ENOSYS);
    let sample = m.read();
    assert_eq!(sample.items, None);
    let reason = &sample.unsupported[0].reason;
    assert!(reason.contains("RestrictSUIDSGID"), "{reason}");
}

/// systemd implements this setting by blocking `openat2` altogether, which is the only
/// way to a mounted path. A node under it never reports a file system.
#[test]
fn the_service_does_not_block_the_way_to_the_disks() {
    let unit = include_str!("../../../../packaging/systemd/seebeck-node.service");
    let on = |l: &&str| l.starts_with("RestrictSUIDSGID=") || l.starts_with("SystemCallFilter=");
    assert_eq!(unit.lines().find(on), None);
}

#[test]
fn a_mount_table_that_cannot_be_read_proves_nothing() {
    let m = Machine::new();
    fs::write(m.table(), "nonsense\n").unwrap();
    let sample = m.read();
    assert_eq!((sample.items, sample.complete), (Some(vec![]), false));
    assert_eq!(sample.errors.len(), 1);
}

#[test]
fn sizes_that_make_no_sense_give_no_reading() {
    for counts in [
        Counts {
            blocks: 0,
            free: 0,
            available: 0,
            ..SOME
        },
        Counts {
            free: SOME.blocks + 1,
            ..SOME
        },
        Counts {
            available: u64::MAX,
            ..SOME
        },
        Counts {
            blocks: u64::MAX,
            ..SOME
        },
    ] {
        let m = Machine::new();
        m.kernel.counts.lock().unwrap().insert("/".into(), counts);
        let sample = m.read();
        assert_eq!(at(&sample, "/").used_pct, None, "{counts:?}");
        assert_eq!(at(&sample, "/").total_bytes, None, "{counts:?}");
        assert_eq!(sample.errors.len(), 1);
    }
    let full = Counts {
        free: 5,
        available: 0,
        files_free: 0,
        ..SOME
    };
    let m = Machine::new();
    m.kernel.counts.lock().unwrap().insert("/".into(), full);
    let sample = m.read();
    assert_eq!(at(&sample, "/").used_pct, Some(100.0));
    assert_eq!(at(&sample, "/").inodes_used_pct, Some(100.0));
}

// ---------- Identity and privacy ----------

#[test]
fn a_file_system_keeps_its_identity_wherever_it_is_mounted() {
    let mounted = |path: &str| {
        let m = Machine::new();
        m.mounts(&format!("30 20 259:1 / {path} rw - vfat /dev/nvme0n1p1 rw"));
        let sample = m.read();
        at(&sample, path).clone()
    };
    let (a, b) = (mounted("/a"), mounted("/b"));
    assert_eq!(a.id, b.id);
    assert_ne!(a.path_key, b.path_key);
    assert!(a.id.starts_with("fs-") && a.id.len() == 19, "{}", a.id);
}

#[test]
fn a_file_system_without_a_uuid_has_a_temporary_identity() {
    let m = Machine::new();
    m.mounts("30 20 259:1 / /data rw - vfat /dev/nvme0n1p1 rw");
    let lasting = at(&m.read(), "/data").clone();
    fs::remove_file(m.path("dev/disk/by-uuid/AAAA-BBBB")).unwrap();
    let temporary = at(&m.read(), "/data").clone();
    assert!(temporary.temporary_id && !lasting.temporary_id);
    assert_ne!(temporary.id, lasting.id);
    assert_eq!(temporary.path_key, lasting.path_key);
}

#[test]
fn removable_disks_are_known_by_the_disk_or_by_the_place() {
    let removable = |path: &str, flag: &str| {
        let m = Machine::new();
        m.scsi(
            "sda",
            "8:0",
            "pci0000:00/0000:00:14.0/usb2/2-1/host6/target6:0:0/6:0:0:0",
        );
        fs::write(m.path("sys/block/sda/removable"), flag).unwrap();
        m.stacked("dm-0", "253:0", &["sda"]);
        m.mounts(&format!("30 20 253:0 / {path} rw - ext4 /dev/dm-0 rw"));
        m.read().items.unwrap()[1].removable
    };
    assert!(removable("/data", "1\n"), "a stick below LUKS");
    assert!(!removable("/data", "0\n"));
    assert!(removable("/run/media/alice/STICK", "0\n"));
    assert!(removable("/media/alice/STICK", "0\n"));
    assert!(!removable("/media/data", "0\n"));

    let m = Machine::new();
    fs::write(m.path("sys/block/nvme0n1/removable"), "1\n").unwrap();
    assert!(!at(&m.read(), "/").removable, "`/` never is");
}

#[test]
fn names_of_people_and_uuids_stay_on_the_machine() {
    for (mounted, shown) in [
        ("/run/media/alice/STICK", "/run/media/…/STICK"),
        ("/run/media/alice/AAAA-BBBB", "/run/media/…/…"),
        ("/media/alice/STICK", "/media/…/STICK"),
        ("/media/data", "/media/data"),
        ("/home/alice", "/home/…"),
        ("/home/alice/data", "/home/…/data"),
        ("/var/home/alice", "/var/home/…"),
        ("/home", "/home"),
        ("/mnt/0a1b2c3d-1111-2222-3333-0123456789ab", "/mnt/…"),
        (
            "/mnt/disk-0A1B2C3D-1111-2222-3333-0123456789ab-x",
            "/mnt/disk-…-x",
        ),
        ("/mnt/a\\012b", "/mnt/a?b"),
    ] {
        let m = Machine::new();
        m.mounts(&format!(
            "30 20 259:1 / {mounted} rw - vfat /dev/nvme0n1p1 rw"
        ));
        let sample = m.read();
        assert_eq!(paths(&sample), ["/", shown]);
        let sent = serde_json::to_string(&sample.items).unwrap();
        for secret in ["alice", "AAAA-BBBB", "11111111-2222", "0123456789ab"] {
            assert!(!sent.contains(secret), "{sent}");
        }
    }
}

#[test]
fn two_paths_that_look_the_same_can_be_told_apart() {
    let m = Machine::new();
    m.scsi(
        "sda",
        "8:0",
        "pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0",
    );
    m.mounts("30 20 259:1 / /home/alice/data rw - ext4 /dev/nvme0n1p1 rw");
    m.mounts("31 20 8:0 / /home/bob/data rw - ext4 /dev/sda rw");
    let items = m.read().items.unwrap();
    assert_eq!(items[1].path, items[2].path);
    assert_ne!(items[1].path_key, items[2].path_key);
}

// ---------- NVMe drives ----------

/// A made-up /sys with NVMe drives.
struct Drives(TempDir);

impl Drives {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("class")).unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) {
        write_fixture(self.0.path(), rel, content);
    }

    /// Adds `nvme<n>` as a controller of subsystem `sub`, with the values of a real drive.
    fn add(&self, n: u32, sub: u32, serial: &str) -> String {
        let dir = format!("devices/pci/nvme{n}");
        self.write(&format!("{dir}/transport"), "pcie\n");
        self.write(&format!("{dir}/address"), &format!("0000:0{n}:00.0\n"));
        self.write(
            &format!("{dir}/model"),
            "Samsung SSD 980 PRO 1TB                 \n",
        );
        self.write(&format!("{dir}/serial"), &format!("{serial:20}\n"));
        self.write(&format!("{dir}/hwmon3/name"), "nvme\n");
        self.write(&format!("{dir}/hwmon3/temp1_label"), "Composite\n");
        self.write(&format!("{dir}/hwmon3/temp1_input"), "35850\n");
        self.write(&format!("{dir}/hwmon3/temp1_crit"), "84850\n");
        let subsystem = self
            .0
            .path()
            .join(format!("class/nvme-subsystem/nvme-subsys{sub}"));
        fs::create_dir_all(&subsystem).unwrap();
        symlink(self.0.path().join(&dir), subsystem.join(format!("nvme{n}"))).unwrap();
        dir
    }

    fn read(&self) -> DiskSample<NvmeDrive> {
        NvmeReader::new(self.0.path()).read(&Progress::default())
    }

    fn items(&self) -> Vec<NvmeDrive> {
        self.read().items.expect("supported")
    }
}

#[test]
fn an_nvme_drive_is_read_with_its_own_limit() {
    let d = Drives::new();
    d.add(0, 0, "S5GXNX0T000000A");
    let sample = d.read();
    assert!(sample.complete && sample.errors.is_empty());
    let [drive] = &sample.items.unwrap()[..] else {
        panic!("one drive");
    };
    assert_eq!(
        (drive.name.as_str(), drive.model.as_str()),
        ("nvme0", "Samsung SSD 980 PRO 1TB")
    );
    assert_eq!((drive.temp_c, drive.crit_c), (Some(35.85), Some(84.85)));
    assert!(
        drive.id.starts_with("nvme-") && drive.id.len() == 21,
        "{}",
        drive.id
    );
    let sent = serde_json::to_string(drive).unwrap();
    assert!(
        !sent.contains("S5GX"),
        "the serial number stays here: {sent}"
    );
}

#[test]
fn a_machine_without_nvme_has_an_empty_complete_list() {
    let sample = Drives::new().read();
    assert_eq!((sample.items, sample.complete), (Some(vec![]), true));
    let sample = NvmeReader::new(Path::new("/nonexistent")).read(&Progress::default());
    assert_eq!((sample.items, sample.unsupported.len()), (None, 1));
}

#[test]
fn an_impossible_limit_of_the_drive_is_no_limit() {
    let d = Drives::new();
    let dir = d.add(0, 0, "A");
    d.write(&format!("{dir}/hwmon3/temp1_crit"), "65261850\n");
    assert_eq!(d.items()[0].crit_c, None);
    fs::remove_file(d.0.path().join(format!("{dir}/hwmon3/temp1_crit"))).unwrap();
    let sample = d.read();
    assert!(sample.errors.is_empty(), "not every drive has one");
    assert_eq!(sample.items.unwrap()[0].temp_c, Some(35.85));
}

#[test]
fn drives_far_away_are_left_out() {
    for transport in ["tcp", "rdma", "fc", "loop", "warp"] {
        let d = Drives::new();
        let dir = d.add(0, 0, "A");
        d.add(1, 1, "B");
        d.write(&format!("{dir}/transport"), transport);
        let sample = d.read();
        assert!(sample.complete);
        assert!(sample.notes[0].reason.contains(transport));
        let names: Vec<_> = sample.items.unwrap().into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["nvme1"]);
    }
}

#[test]
fn an_nvme_drive_keeps_its_identity_when_the_kernel_renumbers() {
    let (before, after) = (Drives::new(), Drives::new());
    before.add(0, 0, "A");
    before.add(1, 1, "B");
    after.add(0, 0, "B");
    after.add(1, 1, "A");
    let (before, after) = (before.items(), after.items());
    assert_eq!(before[0].id, after[1].id);
    assert_eq!(before[1].id, after[0].id);
    assert_ne!(before[0].id, before[1].id);
}

#[test]
fn a_drive_with_two_controllers_is_one_drive_with_the_higher_temperature() {
    for hot in [10, 2] {
        let d = Drives::new();
        for n in [10, 2] {
            let dir = d.add(n, 0, "A");
            let temp = if n == hot { "61850" } else { "35850" };
            d.write(&format!("{dir}/hwmon3/temp1_input"), temp);
        }
        let items = d.items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "nvme2");
        assert_eq!(items[0].temp_c, Some(61.85), "nvme{hot} is hot");
    }
}

#[test]
fn of_two_drives_with_one_serial_exactly_one_is_missing_when_one_is_pulled() {
    let ids = |present: &[u32]| {
        let d = Drives::new();
        present.iter().for_each(|n| drop(d.add(*n, *n, "SAME")));
        d.items().into_iter().map(|d| d.id).collect::<Vec<_>>()
    };
    let both = ids(&[0, 1]);
    assert_ne!(both[0], both[1]);
    for left in [ids(&[0]), ids(&[1])] {
        assert_eq!(left.len(), 1);
        assert_eq!(both.iter().filter(|id| !left.contains(id)).count(), 1);
    }
    // Without a serial number the place decides.
    let place = |n| {
        let d = Drives::new();
        d.add(n, n, "");
        d.items()[0].id.clone()
    };
    assert_ne!(place(0), place(1));
}

#[test]
fn a_drive_without_a_temperature_is_listed() {
    let d = Drives::new();
    let dir = d.add(0, 0, "A");
    fs::remove_dir_all(d.0.path().join(format!("{dir}/hwmon3"))).unwrap();
    let sample = d.read();
    assert!(sample.errors.is_empty() && sample.complete);
    assert_eq!(sample.unsupported.len(), 1);
    assert_eq!(sample.items.unwrap()[0].temp_c, None);
}

#[test]
fn a_temperature_that_cannot_be_read_or_believed_is_an_error() {
    for bad in ["", "garbage", "-273150", "999000"] {
        let d = Drives::new();
        let dir = d.add(0, 0, "S5GXNX0T000000A");
        d.write(&format!("{dir}/hwmon3/temp1_input"), bad);
        let sample = d.read();
        assert_eq!(sample.items.unwrap()[0].temp_c, None, "{bad}");
        assert_eq!(sample.errors[0].component, "nvme");
        assert_eq!(sample.errors[0].device.as_deref(), Some("nvme0"));
    }
}

#[test]
fn a_drive_that_is_just_being_removed_makes_the_list_incomplete() {
    let d = Drives::new();
    let dir = d.add(0, 0, "A");
    fs::remove_file(d.0.path().join(format!("{dir}/transport"))).unwrap();
    let sample = d.read();
    assert_eq!((sample.items, sample.complete), (Some(vec![]), false));
}

/// As seen on Linux 7.3: while its file system is still mounted, the subsystem stays, with
/// a link to a controller that is not there any more.
#[test]
fn a_drive_pulled_out_while_it_is_mounted_is_gone() {
    let d = Drives::new();
    d.add(0, 0, "A");
    let pulled = d.add(1, 1, "B");
    fs::rename(d.0.path().join(pulled), d.0.path().join("pulled")).unwrap();
    let sample = d.read();
    let names = sample.items.unwrap().into_iter().map(|i| i.name);
    assert_eq!(names.collect::<Vec<_>>(), ["nvme0"]);
    assert!(sample.complete, "otherwise nobody hears that it is missing");
}

/// Each of these costs the drive a command, and none of them is shown.
#[test]
fn nothing_is_asked_of_a_drive_that_is_not_needed() {
    let d = Drives::new();
    let dir = d.add(0, 0, "A");
    for file in [
        "temp1_max",
        "temp1_min",
        "temp1_alarm",
        "temp2_input",
        "temp3_input",
    ] {
        // Reading it would block for ever.
        let path = d.0.path().join(format!("{dir}/hwmon3/{file}"));
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &path,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .unwrap();
    }
    let (send, answer) = mpsc::channel();
    std::thread::spawn(move || send.send(d.items()));
    let items = answer
        .recv_timeout(Duration::from_secs(5))
        .expect("no extra reads");
    assert_eq!(items[0].temp_c, Some(35.85));
}

// ---------- One look, for the command line ----------

/// Answers with its list `answers` times, and then never again.
pub struct FakeDisks<T> {
    pub name: &'static str,
    pub items: Vec<T>,
    pub answers: usize,
    pub reads: AtomicUsize,
    /// Returns when the test is over.
    pub blocked: Mutex<mpsc::Receiver<()>>,
}

impl<T> FakeDisks<T> {
    fn new(name: &'static str, items: Vec<T>, answers: usize) -> (Arc<Self>, mpsc::Sender<()>) {
        let (release, blocked) = mpsc::channel();
        let source = Self {
            name,
            items,
            answers,
            reads: AtomicUsize::new(0),
            blocked: Mutex::new(blocked),
        };
        (Arc::new(source), release)
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl<T: Clone + Send + Sync> DiskSource<T> for FakeDisks<T> {
    fn name(&self) -> &'static str {
        self.name
    }
    fn read(&self, progress: &Progress) -> DiskSample<T> {
        progress.reading("/slow");
        if self.reads.fetch_add(1, Ordering::SeqCst) >= self.answers {
            let _ = self.blocked.lock().unwrap().recv();
        }
        DiskSample::of(self.items.clone())
    }
}

fn filesystem(path: &str) -> Filesystem {
    Filesystem {
        id: format!("fs-{path}"),
        temporary_id: false,
        path: path.into(),
        path_key: path.into(),
        fs_type: "ext4".into(),
        read_only: false,
        removable: false,
        total_bytes: Some(1000),
        used_bytes: Some(600),
        free_bytes: Some(200),
        used_pct: Some(75.0),
        inodes_used_pct: None,
    }
}

fn drive(name: &str) -> NvmeDrive {
    NvmeDrive {
        id: format!("nvme-{name}"),
        name: name.into(),
        model: "Test \"Drive\"".into(),
        temp_c: Some(41.5),
        crit_c: Some(84.85),
    }
}

/// A machine without any disk.
pub fn no_disks() -> Disks {
    Disks {
        filesystems: FakeDisks::new("filesystems", vec![], usize::MAX).0,
        nvme: FakeDisks::new("nvme", vec![], usize::MAX).0,
    }
}

#[test]
fn one_look_at_the_disks_gives_up_in_time() {
    let (filesystems, release) = FakeDisks::new("filesystems", vec![], 0);
    let hanging = Disks {
        filesystems,
        ..no_disks()
    };
    let start = Instant::now();
    let scans = hanging.look_once(Duration::from_millis(50));
    assert!(start.elapsed() < Duration::from_secs(2));
    let scan = scans.filesystems.unwrap();
    assert_eq!((scan.sample.items, scan.sample.complete), (None, false));
    assert_eq!(scan.sample.errors[0].code, "collector_stalled");
    assert!(scan.sample.errors[0].message.contains("/slow"));
    let drives = scans.nvme.unwrap().sample;
    assert_eq!((drives.items, drives.complete), (Some(vec![]), true));
    drop(release);

    let scans = no_disks().look_once(Duration::from_secs(5));
    assert_eq!(scans.filesystems.unwrap().sample.items, Some(vec![]));
}

// ---------- Sampling ----------

const TICK: Duration = Duration::from_millis(10);

fn sampler_with(disks: Disks) -> (Arc<Sampler>, Arc<CountingHost>) {
    let host = Arc::new(CountingHost(AtomicUsize::new(0)));
    let collector = TelemetryCollector::new(host.clone(), vec![], disks, None);
    let sampler = Sampler::start_with(Arc::new(collector), TICK, TICK);
    (sampler, host)
}

/// A moment at which the last answer of the hanging source is too old, and the readings
/// of everything else are not.
fn when_stalled(sampler: &Sampler) -> Instant {
    let later = Instant::now() + sampler.stall_after() - TICK / 2;
    std::thread::sleep(TICK * 3);
    later
}

#[test]
fn a_file_system_that_never_answers_blocks_only_itself() {
    let (filesystems, release) = FakeDisks::new("filesystems", vec![filesystem("/data")], 1);
    let nvme = FakeDisks::new("nvme", vec![drive("nvme0")], usize::MAX).0;
    let (sampler, host) = sampler_with(Disks {
        filesystems: filesystems.clone(),
        nvme,
    });
    wait_for("the second read to hang", || filesystems.reads() == 2);
    let before = sampler.snapshot(Instant::now()).unwrap();
    assert_eq!(
        before.filesystems.as_ref().unwrap().items,
        [filesystem("/data")]
    );

    let seen = host.0.load(Ordering::SeqCst);
    wait_for("more cpu reads", || {
        host.0.load(Ordering::SeqCst) > seen + 3
    });
    assert_eq!(filesystems.reads(), 2, "stuck reads must not pile up");

    let later = when_stalled(&sampler);
    let snap = sampler.snapshot(later).unwrap();
    let scan = snap.filesystems.as_ref().unwrap();
    assert_eq!(scan.items, [filesystem("/data").without_readings()]);
    assert!(!scan.complete, "nothing may be concluded from it");
    assert_eq!(scan.taken_at, before.filesystems.unwrap().taken_at);
    assert_eq!(snap.nvme.unwrap().items, [drive("nvme0")]);
    assert_eq!(snap.cpu.temp_c, Some(50.0));
    let [error] = &snap.sensor_errors[..] else {
        panic!("{:?}", snap.sensor_errors);
    };
    assert_eq!(
        (error.component.as_str(), error.code.as_str()),
        ("filesystems", "collector_stalled")
    );
    assert!(error.message.contains("/slow"), "{}", error.message);
    // Ready, and systemd is still told that the node is alive.
    let health = sampler.health(later);
    assert_eq!((health.status.as_str(), health.ready), ("degraded", true));
    drop(release);
}

#[test]
fn an_nvme_drive_that_never_answers_blocks_only_itself() {
    let (nvme, release) = FakeDisks::new("nvme", vec![drive("nvme0")], 1);
    let filesystems = FakeDisks::new("filesystems", vec![filesystem("/")], usize::MAX).0;
    let (sampler, _) = sampler_with(Disks {
        filesystems,
        nvme: nvme.clone(),
    });
    wait_for("the second read to hang", || nvme.reads() == 2);
    let snap = sampler.snapshot(when_stalled(&sampler)).unwrap();
    let scan = snap.nvme.unwrap();
    assert_eq!(scan.items, [drive("nvme0").without_readings()]);
    assert!(!scan.complete);
    assert_eq!(snap.filesystems.unwrap().items, [filesystem("/")]);
    assert_eq!(snap.sensor_errors[0].component, "nvme");
    drop(release);
}

#[test]
fn a_disk_that_hangs_at_once_does_not_delay_the_start() {
    let (filesystems, release) = FakeDisks::new("filesystems", vec![], 0);
    let (sampler, _) = sampler_with(Disks {
        filesystems,
        ..no_disks()
    });
    wait_for("the first snapshot", || {
        sampler.snapshot(Instant::now()).is_some()
    });
    let snap = sampler.snapshot(Instant::now()).unwrap();
    assert_eq!(snap.filesystems, None, "nothing is known yet");
    assert!(snap.sensor_errors.is_empty());

    let snap = sampler.snapshot(when_stalled(&sampler) + TICK).unwrap();
    assert_eq!(snap.filesystems, None);
    assert_eq!(snap.sensor_errors[0].component, "filesystems");
    drop(release);
}

/// In a look that took long the first readings are old, so the beginning counts.
#[test]
fn a_look_is_as_old_as_its_beginning() {
    let (filesystems, release) = FakeDisks::new("filesystems", vec![filesystem("/")], 0);
    let (sampler, _) = sampler_with(Disks {
        filesystems: filesystems.clone(),
        ..no_disks()
    });
    wait_for("the read to begin", || filesystems.reads() == 1);
    let during = Timestamp::now();
    drop(release);
    let mut scan = None;
    wait_for("the read to end", || {
        let snap = sampler.snapshot(Instant::now());
        scan = snap.and_then(|s| s.filesystems);
        scan.is_some()
    });
    assert!(scan.unwrap().taken_at <= during);
}

fn idle_with_disks(interval: Duration) -> (Arc<Sampler>, Instant) {
    let disks = Disks {
        filesystems: FakeDisks::new(
            "filesystems",
            vec![filesystem("/a\"b"), filesystem("/new").without_readings()],
            1,
        )
        .0,
        nvme: FakeDisks::new("nvme", vec![drive("nvme0")], 1).0,
    };
    let scans = disks.look_once(Duration::from_secs(5));
    let sampler = Sampler::idle(host_sample(50.0), vec![], scans, interval);
    (sampler, Instant::now())
}

#[test]
fn disks_are_read_less_often_and_are_not_called_stalled_for_that() {
    let (sampler, start) = idle_with_disks(Duration::from_secs(5));
    let errors = |after: u64| -> Vec<String> {
        let snap = sampler
            .snapshot(start + Duration::from_secs(after))
            .unwrap();
        let errors = snap.sensor_errors.into_iter();
        errors.map(|e| e.component).collect()
    };
    assert_eq!(errors(10), Vec::<String>::new());
    // The CPU is read every 5 seconds, the disks every 30.
    assert_eq!(errors(85), ["host"]);
    assert_eq!(errors(95), ["host", "filesystems", "nvme"]);
    let snap = sampler.snapshot(start).unwrap();
    assert_eq!(
        (snap.sample_interval_sec, snap.nvme.unwrap().interval_sec),
        (Some(5), 30)
    );

    // A node that reads everything rarely reads the disks as rarely.
    let (sampler, start) = idle_with_disks(Duration::from_secs(120));
    let snap = sampler.snapshot(start + Duration::from_secs(300)).unwrap();
    assert_eq!(snap.sensor_errors.len(), 0);
    assert_eq!(snap.filesystems.unwrap().interval_sec, 120);
}

#[test]
fn a_new_look_at_the_disks_does_not_make_other_readings_new() {
    let (sampler, start) = idle_with_disks(Duration::from_secs(5));
    let before = sampler.snapshot(start).unwrap();
    std::thread::sleep(TICK);
    let disks = no_disks().look_once(Duration::from_secs(5));
    sampler.put_disks(disks);
    let after = sampler.snapshot(Instant::now()).unwrap();
    assert_ne!(after.nvme.unwrap().taken_at, before.nvme.unwrap().taken_at);
    assert_eq!(after.collected_at, before.collected_at);
}

#[tokio::test]
async fn the_node_shows_its_disks_everywhere() {
    let (sampler, _) = idle_with_disks(Duration::from_secs(5));
    let app = build_router(NodeHttpState {
        sampler,
        allow_from: Arc::default(),
    });
    let text = |path: &'static str| {
        let app = app.clone();
        async move {
            let request = super::request(Method::GET, path, "10.0.0.1:5000");
            let response = app.oneshot(request).await.unwrap();
            let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
            String::from_utf8(body.unwrap().to_vec()).unwrap()
        }
    };
    let metrics = text("/metrics").await;
    let labels = r#"host="rig-01",fs_id="fs-/a\"b",path="/a\"b",fs_type="ext4""#;
    for line in [
        format!("seebeck_filesystem_size_bytes{{{labels}}} 1000"),
        format!("seebeck_filesystem_used_bytes{{{labels}}} 600"),
        format!("seebeck_filesystem_free_bytes{{{labels}}} 200"),
        format!("seebeck_filesystem_used_percent{{{labels}}} 75"),
        r#"seebeck_nvme_temperature_celsius{host="rig-01",nvme_id="nvme-nvme0",name="nvme0"} 41.5"#
            .into(),
    ] {
        assert!(
            metrics.lines().any(|l| l == line),
            "{line} is not in\n{metrics}"
        );
    }
    assert!(!metrics.contains("/new"), "no reading is not zero");
    assert!(!metrics.contains("inodes_used_percent{"));

    let summary: serde_json::Value = serde_json::from_str(&text("/api/v1/summary").await).unwrap();
    assert_eq!(summary["max_disk_used_pct"], 75.0);
    assert_eq!(summary["max_nvme_temp_c"], 41.5);
    assert!(text("/llms.txt").await.contains("NVMe"));
}

// ---------- This machine ----------

/// Runs against the real kernel. Asks nothing that the node itself would not ask.
#[test]
fn the_root_file_system_of_this_machine_is_read_without_harm() {
    let sample = FilesystemReader::default().read(&Progress::default());
    let Some(items) = sample.items else {
        assert_eq!(sample.unsupported.len(), 1);
        return;
    };
    for f in items {
        assert!(f.path.starts_with('/'), "{f:?}");
        if let (Some(total), Some(used), Some(free)) = (f.total_bytes, f.used_bytes, f.free_bytes) {
            assert!(used <= total && free <= total, "{f:?}");
            assert!((0.0..=100.0).contains(&f.used_pct.unwrap()), "{f:?}");
        }
    }
}
