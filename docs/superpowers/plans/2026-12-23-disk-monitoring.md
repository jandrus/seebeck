# Disk space and NVMe temperature: implementation plan

**Goal:** Seebeck shows how full the local file systems of every machine are and how warm its NVMe drives are, keeps a history of both, and sends alerts.

**Owner's rule:** local disks only. No SMB shares, NFS shares or other network drives.

**Not in this plan:** SMART health, SATA temperature, read and write speed.

**Approach:** the node gets two new sources, each on its own thread like the GPU drivers. The monitor remembers disks the way it remembers GPUs, and gives them samples, limits and alerts. No new package: `rustix` and `sha2` are already in `Cargo.lock`.

**State:** planned by two models, combined, checked against the code and kernel source, and reviewed once. Nothing is built. The last section lists what the review changed.

## Rules that hold in every step

- The node runs without root and without extra capabilities. It opens no block or NVMe device file, starts no other program, keeps no limits, and answers only `GET` and `HEAD`.
- A disk that cannot be shown to be local is left out. It is never "probably local".
- A path is looked up only in a way that the kernel can answer from memory. If that would need a disk or a network, the kernel must refuse.
- Missing data never ends an alert. Only a new reading, or a complete new list without that disk, does.
- One reading counts once, however often it is sent.
- Serial numbers and UUIDs never leave the node.
- Tests are written first. After every step all checks in `AGENTS.md` pass, with `web/src/protocol.gen.ts` regenerated when a type changed. Minimum Rust version stays 1.89.

---

## Design

### 1. Which file systems count

All four checks use text from the kernel (`/proc/self/mountinfo`, `/sys`) and link names in `/dev`. First make sure that `/proc`, `/sys` and `/dev` themselves are what they should be (`proc`, `sysfs`, `devtmpfs` or `tmpfs`) and that nothing is mounted over the parts that are used.

1. **Type.** Only `ext2`, `ext3`, `ext4`, `xfs`, `btrfs`, `f2fs`, `vfat`, `exfat`, `ntfs3`. Every other type is left out, also one nobody thought of. Also left out: mounts whose options name a second device (`logdev=`, `rtdev=`, `journal_dev=`, `journal_path=`).
2. **The device.** Start at `/sys/dev/block/<major>:<minor>`. Go from a partition to its disk, and through `slaves/` for LUKS, LVM and MD RAID (at most 16 levels). There must be at least one disk at the end, and **every** disk must be local:

   | `<disk>/device/subsystem` | Local when |
   |---|---|
   | `nvme` | the controller's `transport` is `pcie` or `apple-nvme` |
   | `nvme-subsystem` (multipath) | it has at least one controller (`nvme<N>` links), and all are local as above |
   | `scsi` | its real path under `/sys/devices` has no part named `session<N>` (iSCSI), `rport-…` (Fibre Channel) or `vhci_hcd…` (USB over the network), **and** it has one of: a part `ata<N>` (SATA), a part `usb<N>`, a part `end_device-…` (SAS), or a parent whose `driver` is on a fixed list of RAID cards and virtual controllers (`megaraid_sas`, `mpt3sas`, `mpi3mr`, `aacraid`, `hpsa`, `smartpqi`, `arcmsr`, `virtio_scsi`, `hv_storvsc`, `vmw_pvscsi`) |
   | `mmc`, `virtio`, `xen` | always |
   | anything else, or none | never. This leaves out NBD, Ceph RBD, DRBD, SRP, `tcm_loop`, loop images and zram |

   Check each driver name against the kernel source when writing the list. Nobody here has that hardware.

   **Btrfs** has no device number of its own in the mount table. Find the device number of the mount's source (`stat` on the name in `/dev`, which does not open the device), then the `/sys/fs/btrfs/<uuid>/devices/*/dev` that has it. Check every member. Comparing names is not enough: the source says `/dev/mapper/root`, the folder says `dm-0`.
3. **The way there.** Walk from `/` to the mount point, one folder at a time. At every folder, step into the mount that lies there now, and again if another lies on top. The walk must end at the mount being checked. Every mount passed must be kept in memory (`tmpfs`, `devtmpfs`, `ramfs`) or pass checks 1 and 2 itself. `/` may also be `zfs`, `bcachefs` or `overlay`, because the node itself runs from it.

   Following the parent numbers in the table is not enough. Tried here: a disk at `srv/data`, then a share mounted over `srv`. The disk stays in the table, the share is not among its parents, and opening the path lands on the share.
4. **One entry per file system.** Mounts with the same `major:minor` are one file system (bind mounts, Btrfs subvolumes, the service's private `/tmp`). Keep `/` if it is one of them, then the one that shows the root of the file system, then the shortest path.

The result of each check is *local*, *left out*, or *could not be found out*. The last one makes the list incomplete (section 5).

| Case | Result |
|---|---|
| NFS, SMB, sshfs, rclone, mergerfs, every other FUSE, autofs and all below it | left out |
| ext4 or XFS on iSCSI, NBD, Ceph RBD or NVMe over a network; LVM, RAID or Btrfs with one such member | left out |
| LUKS, LVM, MD RAID, Btrfs on local disks | included |
| virtual disks inside a virtual machine | included. The machine cannot see what is behind them |
| `/boot`, EFI partition | included, unless mounted on demand through autofs |
| Snap and other loop images, overlay, tmpfs, swap, CD | left out |
| **ZFS, bcachefs, NTFS through `ntfs-3g`** | **left out for now.** A pool's disks cannot be found without root |

`seebeck-node doctor` lists what was left out and why.

**Removable** means: the disk's `removable` file says `1`, or the mount is `/run/media/<user>/<name>` or `/media/<user>/<name>`. `/` is never removable.

### 2. Reading without hanging

- Open with `rustix::fs::openat2`, flags `PATH | DIRECTORY | CLOEXEC`, and `ResolveFlags::NO_SYMLINKS | NO_MAGICLINKS | CACHED`. `CACHED` tells the kernel to answer from memory or refuse with `EAGAIN`. Tried here: `/` and `/boot/efi` open at once, and a new name on a live NFS share is refused in 0.01 ms, without asking the server.
- Then compare `mnt_id` in `/proc/self/fdinfo/<fd>` with the mount that was checked. If it differs, close it. Only then call `fstatvfs`, on that descriptor.
- `EAGAIN`: try three times, then report "could not be found out" for this round. Never open the path in another way.
- `CACHED` needs Linux 5.12 (2021). On older kernels the node reports file systems as not supported.
- File systems and NVMe each get one thread in `Sampler`. A call that never returns blocks that thread only. CPU, memory, GPU, the web answers and the systemd watchdog go on. The path or drive being read is noted before each call, so that the existing `collector_stalled` error can name it.
- Both sources read every 30 seconds, or at the node's own interval if that is longer. The time after which readings count as stalled follows the interval of the source.
- The node does not wait for the disks when it starts. Until the first reading they are simply not in the answer.
- `seebeck-node snapshot` and `doctor` read the disks once, on a thread, and give up after 5 seconds. Today both commands read everything twice.

**NVMe.** Every read of `temp1_input` sends a command to the drive ([`drivers/nvme/host/hwmon.c`](https://github.com/torvalds/linux/blob/master/drivers/nvme/host/hwmon.c)). So `read_chip_temp_sensors`, which reads every channel and its limits, must not be used. Read `temp1_input`, and `temp1_crit`, which the kernel has in memory. Do not read `temp1_max`: that sends another command, and the value can be changed by hand.

### 3. Identity and privacy

- **File system:** `fs-` and the first 16 hex digits of SHA-256 over a fixed prefix and the UUID. The UUID comes from the link names in `/dev/disk/by-uuid`, for Btrfs from `/sys/fs/btrfs`. Without a UUID, for example in the seconds before udev has made the link, or when a copy of the disk has the same one: a hash over the path, marked `temporary_id`.
- **NVMe drive:** one for each folder in `/sys/class/nvme-subsystem`, so that a drive with two controllers is one drive. `nvme-` and 16 hex digits over model and serial. Without a serial, or if two are the same: with the PCI address as well. With several controllers the highest temperature counts.
- The mount path is shown everywhere, because an alert about "file system a92d04" helps nobody. Before it leaves the node, user names and UUIDs are cut out: `/run/media/…/STICK`, `/home/…/data`. Control characters and broken text become `?`. The same function cleans error messages.
- `docs/INSTALLATION.md` says that a node shows mount paths to everyone who can reach it.

### 4. Numbers

- Blocks times `f_frsize`. `used = blocks − bfree`, `usable = used + bavail`, `used_pct = 100 × used / usable`, not rounded. `usable == 0` or impossible counts give no reading. This is what `df` shows, except that `df` rounds up.
- Inodes in the same way. `f_files == 0` (vfat, Btrfs) means there is no such reading, and that is not an error.
- **Limits that fit small and large disks:** at the percentage, *but only when no more than so many GiB are free*.

  | Limit | Warning | Critical | Must last |
  |---|---|---|---|
  | Disk space | 90 %, and at most 50 GiB free | 95 %, and at most 20 GiB free | 60 s |
  | Inodes | 90 % | 95 % | 60 s |
  | NVMe temperature | 70 °C | 80 °C | 120 s |

  | Usable size | Warning at | Critical at |
  |---|---|---|
  | 500 MiB | 50 MiB free | 25 MiB free |
  | 100 GiB | 10 GiB free | 5 GiB free |
  | 1 TiB | 50 GiB free | 20 GiB free |
  | 20 TiB | 50 GiB free | 20 GiB free |

- The free-space part becomes a percentage for each file system, so the alert engine sees an ordinary limit:

```rust
/// The percentage at which this file system reaches a limit.
fn effective_pct(pct: f64, free_gib: u64, usable_bytes: u64) -> f64 {
    if free_gib == 0 {
        return pct; // The free-space part is switched off.
    }
    let gate = 100.0 * (1.0 - free_gib as f64 * GIB / usable_bytes as f64);
    pct.max(gate)
}

/// How far below `level` the value must fall. Always leaves room above 0 and below 100.
fn pct_margin(hysteresis: f64, level: f64) -> f64 {
    hysteresis.min(level / 2.0).min((100.0 - level) / 2.0)
}
```

- `Check::Level` gets `warn_margin` and `crit_margin` instead of one `margin`. All existing rules pass the same value twice.
- `validate`: disk percentages from 1 to 99, sizes from 0 to 1,048,576 GiB, critical below warning, or both 0.
- NVMe uses the `Composite` sensor. The drive's own critical temperature is shown next to it but does not decide, because some drives do not have it.

### 5. What the monitor remembers, and when a disk is gone

Only **remembered** disks can cause alerts.

- **Added:** a listed NVMe drive, or a listed file system that is not removable, not read-only and has no `temporary_id`. Also when the list is incomplete.
- **Forgotten:** by **Accept hardware**; when it is listed as removable; or when another file system that can be remembered is mounted at the same path (reformatted or replaced).
- **Accept hardware** remembers what a complete list shows now, and forgets the rest. For a list that is missing or incomplete it changes nothing.
- A remembered file system that becomes read-only stays remembered and is checked as before. ext4 does this by itself after errors, and that is no reason to go quiet.
- **Gone** means: not in a complete new list. A drive that is gone for 60 seconds raises the existing **Missing hardware**, critical. A file system raises the new **Disk not mounted**, a warning after 120 seconds, with its own switch, unless something else is mounted at its path. Being listed ends the waiting time, also in an incomplete list.
- **Complete** is `false` when a check could not be finished, when the source is stalled, or when `/proc` or `/sys` could not be read.

**One reading counts once.** Each scan carries the time it was taken. The monitor compares it with the scan in the stored snapshot. If it is the same one, there are no findings for that source, no samples, and no change of what is remembered. Otherwise a temperature read once could be sent for two minutes and pass for two minutes of heat. The longest allowed gap between readings, and the age at which an alert is marked as without data, use the interval of the source, because 30 seconds can be more than the limit for the rest of the host.

### 6. The service

`ProtectHome=true` hides `/home`, so a separate `/home` partition cannot be read. Change it to:

```ini
# Only /home becomes visible, and only for reading: it is often a disk of its own.
ProtectHome=read-only
InaccessiblePaths=-/root -/run/user
```

Tried here as a service of an ordinary user: `/home` is visible, `/root` and `/run/user` are hidden. Not yet tried with the real service and a separate `/home`.

Cost: if somebody takes over the node, they could read those files in home folders that every user of the machine may read. **This is the owner's decision.** If the answer is no, the unit stays as it is. The walk in section 1 then ends at systemd's empty folder (`/systemd/inaccessible/dir`), and `doctor` reports the disk as "hidden from the service".

### 7. Contract

`crates/protocol/src/telemetry.rs`. Every `Option` has `#[serde(default, skip_serializing_if = "Option::is_none")]`.

```rust
/// One look at the local file systems.
pub struct FilesystemScan {
    /// When it was read. The same scan can be in several snapshots.
    pub taken_at: Timestamp,
    pub interval_sec: u64,
    /// Whether this is every file system. If not, one that is not listed may still exist.
    pub complete: bool,
    pub items: Vec<Filesystem>,
}

pub struct Filesystem {
    pub id: String,
    /// Made from the path, because no lasting identity was found.
    pub temporary_id: bool,
    pub path: String,
    pub fs_type: String,
    pub read_only: bool,
    pub removable: bool,
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    /// What programs without root can still write.
    pub free_bytes: Option<u64>,
    /// Of `used_bytes + free_bytes`, not rounded.
    pub used_pct: Option<f64>,
    pub inodes_used_pct: Option<f64>,
}

pub struct NvmeScan {
    pub taken_at: Timestamp,
    pub interval_sec: u64,
    pub complete: bool,
    pub items: Vec<NvmeDrive>,
}

pub struct NvmeDrive {
    pub id: String,
    /// The kernel's name, such as "nvme0". It can change at the next start.
    pub name: String,
    pub model: String,
    pub temp_c: Option<f64>,
    /// The critical temperature the drive reports.
    pub crit_c: Option<f64>,
}

// NodeSnapshot
pub filesystems: Option<FilesystemScan>,
pub nvme: Option<NvmeScan>,
```

- Absent means "nothing known": an older node, no reading yet, or not supported. It never means "no disks".
- `collected_at` also takes the disk scans into account, as it does for GPUs, so that a new scan always comes in a new snapshot.
- `AlertConditionKind`: `disk_space`, `disk_inodes`, `disk_not_mounted`, `nvme_temp`. A missing drive is the existing `hardware_dropped`.
- `AlarmPolicy`: `disk_used_pct`, `disk_inodes_pct`, `nvme_temp` (pairs), `disk_free_warn_gib`, `disk_free_crit_gib`, `disk_not_mounted_enabled`. The same, all optional, in `AlarmPolicyOverride`.
- `summary.rs`: `DiskList { hosts: Vec<HostDisks> }` with `HostDisks { host, status, filesystems, nvme }`; `max_disk_used_pct` (without removable disks) and `max_nvme_temp_c` in `NodeSummary`, `HostRollup` and `HostBrief`; `disk_id` and `disk` (its name) in `MetricHistoryResponse`.
- History metrics: `disk_used_pct`, `disk_inodes_pct`, `nvme_temp_c`, with one selector `disk` that takes an id, a path or a drive name. It may be left out when the machine has only one. If a name fits two disks, the answer lists their ids.
- `SCHEMA_VERSION` becomes 3.

| | Result |
|---|---|
| Old monitor, new node | ignores the new fields |
| New monitor, old node | no disk data, no alerts, "not reported by this node" |
| Node set back to an older version | open disk alerts stay open without data, nothing counts as missing |
| Stored limits | new fields get their defaults through `from_stored` |
| Stored limits of one host | new fields are optional and follow the limits for all hosts |
| Page still open from before the upgrade | saving works. It fetches the present limits and changes only what was edited |
| Script that sends a complete old set of limits | refused, as today |
| Old `seebeck` command, new monitor | can fail at an unknown alert kind. Both come in one package, so the documentation says: update both |

### 8. Storage

- Today `migrate` runs `V3_CHANGES` for every older version, also for version 3 itself once there is a version 4. That fails with "table announcements already exists". The steps must be made separate first.
- Version 4:

```sql
-- Every disk a host has had. Keeps the name for the history after a disk is gone.
CREATE TABLE disks (
    id INTEGER PRIMARY KEY,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,          -- 'filesystem' or 'nvme'
    disk_id TEXT NOT NULL,
    name TEXT NOT NULL,          -- path or drive name, as last seen
    detail TEXT NOT NULL,        -- file system type or model
    remembered INTEGER NOT NULL,
    UNIQUE (node_id, disk_id)
);
CREATE TABLE filesystem_samples (
    disk INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    used_pct REAL NOT NULL,
    inodes_used_pct REAL,
    PRIMARY KEY (disk, ts)
) WITHOUT ROWID;
CREATE INDEX idx_filesystem_samples_ts ON filesystem_samples(ts);
CREATE TABLE nvme_samples (
    disk INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    temp_c REAL NOT NULL,
    PRIMARY KEY (disk, ts)
) WITHOUT ROWID;
CREATE INDEX idx_nvme_samples_ts ON nvme_samples(ts);
```

- One row for each new reading. Measured with a test database, 30 days at one reading every 30 seconds: 3.7 MiB for each file system, 2.9 MiB for each drive.
- `INSERT OR REPLACE`, so that a clock set back or a node that sends the same id twice cannot undo the whole poll, including CPU and GPU.
- The daily clean-up also deletes disks that are not remembered and have no samples left.

### 9. Where it shows

- **Web page:** a sixth card "Fullest disk", which also fills the empty place on phones. Two tables below the GPUs: *Disks* (host, path, used, free, inodes) and *NVMe drives* (host, drive, temperature, the drive's own critical temperature). The most important value comes right after the name, so that it is visible on a phone without scrolling sideways. Three new charts. New limits in Settings.
- **Colours:** disk space takes its colour from an open alert only, and its chart has no limit lines. The page compares other readings with the plain percentage, and that would paint a 20 TiB disk with 800 GiB free red.
- **Alert text:** `Disk /data on rig-01 has 41.2 GiB free of 930.5 GiB and is 95.6% full (threshold 94.6% full)`, `NVMe nvme0 (Samsung SSD 980 PRO) on rig-01 temperature is 74.0°C (threshold 70.0°C)`.
- **Command line:** `seebeck disks [--host H]`, `seebeck history H --metric disk_used_pct --disk /data`. `status`, `hosts`, `host` and both `doctor` commands are extended.
- **HTTP:** `GET /api/v1/disks?host=`, and `disk=` for the history. The same rights as `/api/v1/gpus`.
- **MCP:** no new tools. `get_fleet_summary`, `inspect_host` (section `disks`), `query_metric_history` (`disk`), `compare_hosts` and `search_sensors` (`min_disk_used_pct`, `min_nvme_temp_c`) learn disks.
- **Node `/metrics`:** `seebeck_filesystem_{size,used,free}_bytes`, `seebeck_filesystem_used_percent`, `seebeck_filesystem_inodes_used_percent` with `host`, `fs_id`, `path`, `fs_type`; `seebeck_nvme_temperature_celsius` with `host`, `nvme_id`, `name`. A missing reading is left out, never 0.

---

## Steps

Sizes are rough and include tests. All steps go on the local branch `disks`.

### Step 1: Make the database upgrade ready for a fourth version (about 150 lines)

- `crates/monitor/src/storage/schema.rs`: `migrate` runs each step only when the database is older than it. `CURRENT_VERSION` stays 3.
- New `crates/monitor/src/tests/fixtures/v3.sql`, made from the present schema, with a host, an override, an open alert that was announced, and a waiting notification.
- **Tests first:** versions 1 and 2 still arrive at 3; a version 3 file is opened without change.

### Step 2: The new readings in the protocol (about 250 lines)

- `telemetry.rs`: the types of section 7 and `without_readings()` for both items. `lib.rs`: version 3. `filesystems: None, nvme: None` in the two places that build a `NodeSnapshot` (`crates/node/src/collector/mod.rs`, `crates/monitor/src/tests/mod.rs`).
- **Tests first:** the snapshots of 0.1.0 and today read as `None`; an empty complete list and an absent one stay different after writing and reading; a reader frozen at today's fields accepts a new snapshot.

### Step 3: Local file systems on the node (about 850 lines)

- `crates/node/Cargo.toml`: `rustix` (feature `fs`) and `sha2`. Run `scripts/third-party-notices.py`.
- New files in `crates/node/src/collector/`: `mounts.rs` (the table, checks 1, 3 and 4, with `\040` and the like and paths that are not UTF-8), `block.rs` (check 2, on a given `/sys` root), `filesystems.rs` (puts them together, identity, cleaned path, numbers).
- `trait FilesystemSource: Send + Sync { fn read(&self) -> FilesystemSample; }`. Every lookup outside `/proc` and `/sys` goes through `trait PathProbe`, so that tests can record and forbid each one.
- Connected at once: `TelemetryCollector` calls it, and `snapshot` and `doctor` show the result (with the 5 second limit).
- **Tests first, on made-up `/proc` and `/sys` trees:** every line of both tables in section 1. For each case left out, `PathProbe` records no call. A share mounted over a folder above a local disk. A parent on iSCSI. LVM over one local and one iSCSI disk. `tcm_loop`. Multipath with no controller. Btrfs on LUKS, with two members, and with a source that is no longer a member. SAS stays in. `/` as `subvol=/@` next to the whole Btrfs mounted elsewhere. The two mount tables recorded from a hardened service, with all names and addresses replaced. A changed `mnt_id`, `EAGAIN`, an old kernel. Reserved blocks, no inodes, impossible counts. No UUID and no user name in the output.

### Step 4: NVMe temperature on the node (about 300 lines)

- New `crates/node/src/collector/nvme.rs`, connected in the same way.
- **Tests first, with the values of the owner's drive:** 35.85 and 84.85 °C; impossible limits (65261.85) become `None`; `tcp`, `rdma`, `fc` and `loop` are left out; the id stays the same when `nvme0` and `nvme1` swap; two controllers are one drive; two drives with one serial are two; `temp1_max` and the other channels are never read; no serial in the output.

### Step 5: Sampling, node output and the service (about 450 lines)

- `sampler.rs`: a slot, an interval and a "now reading" note for each source. `http.rs`: `/metrics`, `/llms.txt`. `packaging/systemd/seebeck-node.service` as decided.
- **Tests first:** a file system read that never returns leaves CPU, GPU, NVMe and `/health` working, the known disks stay listed without values, `complete` is false and `taken_at` does not change; the same for NVMe; a hang at the very first read does not delay the start; a 30 second source is not called stalled after 15 seconds; the error names the path.
- **Then for real, before going on** (`scripts/test-disks-vm.sh`, needs QEMU): Btrfs, LVM, LUKS, RAID, folders with ACLs, a separate `/home` with the real service file, an emulated NVMe drive that is pulled out, an NFS server that dies while the node runs, and an NFS share mounted over a folder above a local disk.
- On this machine, without root: compare raw counts with `stat -f` for `/` and `/boot/efi`, and run the node under `strace -f` to show that no call names one of the three NFS mounts.

### Step 6: Storage and history on the monitor (about 500 lines)

- `schema.rs`: version 4. New `storage/disks.rs`: what is remembered (section 5), samples, clean-up. `storage/nodes.rs`: which scans are new; **Accept hardware**. `storage/history.rs`: `is_gpu_metric` becomes `metric_scope(metric) -> Result<MetricScope>` with `Host`, `Gpu`, `Filesystem`, `Nvme`, together with its two users in `fleet.rs`, where `GpuChoice` becomes `DeviceChoice`.
- **Tests first:** 1 to 4, 2 to 4 and 3 to 4 keep all data, and version 5 is refused; the same scan in ten snapshots gives one row; every line of section 5; a clock set back and a doubled id do not lose the poll; the history of a removed disk is found by id and by name.

### Step 7: Limits and alerts (about 700 lines)

- `protocol/policy.rs`, `protocol/alerts.rs`; `rules.rs`: `PollOutcome::NewSample` tells which disk scans are new, `check_filesystem`, `check_nvme`, `check_inventory`, and a longest gap for each finding; `web/src/format.ts` and `web/src/policy.ts` for names and limits.
- `alerts.rs`, `without_finding`: today every `device_id` that is not a remembered GPU counts as removed on purpose, so a disk alert would end by itself. Decide by the start of the key: `gpu:`, `fs:`, `nvme:`. A disk alert ends as removed only when a complete new scan is there and the disk is no longer remembered. Errors of a disk source end only when a new scan of that source is there.
- **Tests first:** both tables in section 4, with start and end; margins at limits of 2 % and 99 %; free-space part off; one hot reading sent for two minutes raises nothing; a hot drive with 5 second polling does raise an alert; stalled, incomplete and absent lists end nothing and raise nothing; missing drive, unmounted disk, return, replacement at the same path, **Accept hardware**; read-only with an open alert; removable disks never alert; restart of the monitor in between; an older stored policy keeps its own values; Telegram and email texts, reminders, silences, and a very long path.

### Step 8: Command line, HTTP and MCP (about 500 lines)

- `protocol/summary.rs`, `schema.rs`; monitor `fleet.rs`, `http.rs` (with `/llms.txt`), `openapi.rs`, `cli.rs`, `mcp.rs`; `skills/seebeck/SKILL.md`.
- **Tests first:** every answer matches its published schema; `disk=` finds by id, path and name, and says which disks exist when it does not; all tools stay read-only; a serial number and a UUID planted in the test data appear nowhere.

### Step 9: Web page (about 500 lines)

- `api.ts`, `state.ts`, `app.ts`, `format.ts` (MiB, GiB, TiB), `views/dashboard.ts`, `views/settings.ts`, `views/agents.ts`, `styles.css`. The question before **Accept hardware** names the disks it will forget, and says when a list is incomplete.
- **Tests first:** sizes, chart keys by id, limits there and back, no colour for a large disk without an alert. Then look at the page at 360, 390, 768 and 1440 pixels.

### Step 10: Whole system, then the documentation (about 350 lines)

- On this machine: let limits fire by lowering them, restart node and monitor and see that identities and open alerts stay, compare the history with the readings.
- `README.md` (it says today that Seebeck does not watch disks), `docs/ALERTS.md`, `docs/AUTOMATION.md`, `docs/INSTALLATION.md`, the wiki page and `INTEROP.md` (both outside this repository). New pictures, with disks in the demo fleet.
- "What has been tested" names what was tried on a real machine, in a virtual machine, or not at all: several real drives, USB sticks, RAID cards, ARM64, iSCSI, Fibre Channel, NVMe over a network.

Total: about 4,500 lines in about 45 files.

---

## What could still go wrong

| Risk | Answer |
|---|---|
| A disk fills faster than the warning can come. At 200 MiB/s, 50 GiB last about four minutes, and a warning takes up to about 100 seconds. At 1 GiB/s it comes too late | Say so in the documentation |
| A full disk stops the monitor itself from saving its alert | `docs/INSTALLATION.md` already recommends a check from outside |
| A network disk that looks local, for example behind a RAID card or inside a virtual machine | Cannot be seen from inside. Say so in the documentation |
| A second device that only the file system itself knows about: an ext4 journal or an F2FS part on another disk | Cannot be seen without root. The disk that is measured is still local |
| `CACHED` refuses a folder whose access list is not in memory yet | The file system is missing from that round and the list is incomplete. Test with ACLs in step 5 |
| Reading the temperature keeps a laptop's drive from its deepest sleep | One command in 30 seconds. Not measured |
| An NFS `/home` whose server is dead can block systemd itself when the service starts | True today as well. Test in step 5 |

## Decisions for the owner

1. **May the node look at `/home`?** Recommended: yes, read-only (section 6).
2. **Warn when a disk is no longer mounted?** Recommended: yes, as a warning that can be switched off for each machine. It tells when a data disk fails to mount, but it also fires for a backup disk that is mounted only at night.
3. **Leave out ZFS, bcachefs and `ntfs-3g` at first?** Recommended: yes, and say so in the README.
4. **Install QEMU for the tests in step 5?** Recommended: yes. Otherwise Btrfs, LVM, LUKS, RAID, the dead NFS server and the changed service are tested only with made-up files.

## What the review changed

Two models reviewed the first version. Both said it can be followed after these corrections.

**Accepted:** the walk through the mount table and the kernel's own refusal (both found the hole, and it was reproduced here); a time for each scan, so that one reading counts once; a positive list for SCSI instead of a list of exceptions; multipath without controllers; Btrfs by device number; temporary ids; one drive for several controllers; `/` first among Btrfs subvolumes; read-only disks; margins and ranges of the limits; 60 instead of 300 seconds; no waiting at the start; the names of removed disks; colours on the web page; wrong claims about open pages and stored limits; order of the steps, so that each one compiles; tests in a virtual machine before the monitor part.

**Rejected, with reasons:**
- *Apple's NVMe drives report `apple`.* The kernel source says `.name = "apple-nvme"`, and `transport` prints that name.
- *Allow ZFS and bcachefs folders anywhere on the way.* Only for `/`. Elsewhere it cannot be shown that they are local.
- *Changed limits should reset the waiting time and the margin.* Every existing limit works as described here. If that changes, it should change for all of them.
- *Warn about unmounted disks only if asked for.* Left to the owner, decision 2.
- *Leave out F2FS and ext4 because they may have a second device.* That would leave out most Linux machines for a very rare case. Listed under what could go wrong.
