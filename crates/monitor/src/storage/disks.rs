//! File systems and NVMe drives that hosts have had, and their samples.

use jiff::Timestamp;
use rusqlite::{Connection, Transaction, params};
use seebeck_protocol::{DeviceKind, Filesystem, NodeSnapshot, NvmeDrive};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

use super::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskKind {
    Filesystem,
    Nvme,
}

impl DiskKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Filesystem => "filesystem",
            Self::Nvme => "nvme",
        }
    }
}

impl From<DiskKind> for DeviceKind {
    fn from(kind: DiskKind) -> Self {
        match kind {
            DiskKind::Filesystem => Self::Filesystem,
            DiskKind::Nvme => Self::Nvme,
        }
    }
}

/// A disk that a host has had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDisk {
    pub row: i64,
    pub kind: DiskKind,
    pub id: String,
    /// Path or drive name, as last seen.
    pub name: String,
    /// Type of the file system or model of the drive.
    pub detail: String,
    /// Tells two paths apart that look the same.
    pub path_key: Option<String>,
    /// Only a remembered disk can cause alerts, and is missed when it is gone.
    pub remembered: bool,
}

impl KnownDisk {
    /// How people know it, such as `/data` or `nvme0 (Samsung SSD 990 PRO)`.
    pub fn label(&self) -> String {
        match self.kind {
            DiskKind::Filesystem => self.name.clone(),
            DiskKind::Nvme => format!("{} ({})", self.name, self.detail),
        }
    }
}

/// Which looks at the disks a poll has brought for the first time. The same one can be
/// in many snapshots, and must count once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NewScans {
    pub filesystems: bool,
    pub nvme: bool,
}

impl NewScans {
    pub fn any(self) -> bool {
        self.filesystems || self.nvme
    }

    pub fn of(self, kind: DiskKind) -> bool {
        match kind {
            DiskKind::Filesystem => self.filesystems,
            DiskKind::Nvme => self.nvme,
        }
    }

    /// Compares with the snapshot that is stored.
    pub fn since(stored: Option<&str>, snap: &NodeSnapshot) -> Self {
        #[derive(Deserialize)]
        struct Scan {
            taken_at: Timestamp,
        }
        #[derive(Deserialize, Default)]
        struct Stored {
            filesystems: Option<Scan>,
            nvme: Option<Scan>,
        }
        let stored: Stored = stored
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default();
        let is_new = |now: Option<Timestamp>, before: Option<Scan>| {
            now.is_some_and(|now| before.is_none_or(|b| b.taken_at != now))
        };
        Self {
            filesystems: is_new(
                snap.filesystems.as_ref().map(|s| s.taken_at),
                stored.filesystems,
            ),
            nvme: is_new(snap.nvme.as_ref().map(|s| s.taken_at), stored.nvme),
        }
    }
}

/// Whether a file system should be missed when it is gone.
pub fn is_lasting(f: &Filesystem) -> bool {
    f.used_pct.is_some() && !f.removable && !f.read_only && !f.temporary_id
}

/// Keeps only the first disk of each id, so that everything after this can rely on it.
pub fn without_doubles(mut snap: NodeSnapshot) -> NodeSnapshot {
    let mut seen = HashSet::new();
    if let Some(scan) = &mut snap.filesystems {
        scan.items.retain(|f| seen.insert(f.id.clone()));
    }
    if let Some(scan) = &mut snap.nvme {
        scan.items.retain(|d| seen.insert(d.id.clone()));
    }
    snap
}

/// Stores what the new looks have shown.
pub fn record(
    tx: &Transaction<'_>,
    node_id: i64,
    snap: &NodeSnapshot,
    new: NewScans,
    now: Timestamp,
) -> Result<()> {
    let ts = now.as_second();
    if let Some(scan) = snap.filesystems.as_ref().filter(|_| new.filesystems) {
        for f in &scan.items {
            let Some(used_pct) = f.used_pct else { continue };
            let disk = remember_filesystem(tx, node_id, f)?;
            tx.prepare_cached(
                "INSERT OR REPLACE INTO filesystem_samples (disk, ts, used_pct, inodes_used_pct)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![disk, ts, used_pct, f.inodes_used_pct])?;
        }
        forget_replaced(tx, node_id, &scan.items)?;
    }
    if let Some(scan) = snap.nvme.as_ref().filter(|_| new.nvme) {
        for d in &scan.items {
            let disk = remember_drive(tx, node_id, d)?;
            if let Some(temp) = d.temp_c {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO nvme_samples (disk, ts, temp_c) VALUES (?1, ?2, ?3)",
                )?
                .execute(params![disk, ts, temp])?;
            }
        }
    }
    Ok(())
}

/// A file system at the place of one that is gone has replaced it, for example after
/// formatting.
fn forget_replaced(tx: &Transaction<'_>, node_id: i64, present: &[Filesystem]) -> Result<()> {
    let lasting = present.iter().filter(|f| is_lasting(f));
    let taken: HashSet<&str> = lasting.map(|f| f.path_key.as_str()).collect();
    let is_present = |id: &str| present.iter().any(|f| f.id == id);
    for disk in list(tx, Some(node_id))?
        .remove(&node_id)
        .unwrap_or_default()
    {
        let replaced = disk.path_key.as_deref().is_some_and(|k| taken.contains(k));
        if disk.remembered && replaced && !is_present(&disk.id) {
            forget(tx, disk.row)?;
        }
    }
    Ok(())
}

fn forget(tx: &Transaction<'_>, row: i64) -> Result<()> {
    tx.execute("UPDATE disks SET remembered = 0 WHERE id = ?1", [row])?;
    Ok(())
}

/// Accepts what the host has now as all it should have. A list that is not complete does
/// not show what is gone, so it changes nothing.
pub fn accept(tx: &Transaction<'_>, node_id: i64, snap: &NodeSnapshot) -> Result<()> {
    let known = list(tx, Some(node_id))?
        .remove(&node_id)
        .unwrap_or_default();
    let forget_others = |kind: DiskKind, present: Vec<&str>| -> Result<()> {
        for disk in known.iter().filter(|d| d.kind == kind) {
            if !present.contains(&disk.id.as_str()) {
                forget(tx, disk.row)?;
            }
        }
        Ok(())
    };
    if let Some(scan) = snap.filesystems.as_ref().filter(|s| s.complete) {
        let present = scan.items.iter().map(|f| f.id.as_str());
        forget_others(DiskKind::Filesystem, present.collect())?;
    }
    if let Some(scan) = snap.nvme.as_ref().filter(|s| s.complete) {
        let present = scan.items.iter().map(|d| d.id.as_str());
        forget_others(DiskKind::Nvme, present.collect())?;
    }
    Ok(())
}

fn remember_filesystem(tx: &Transaction<'_>, node_id: i64, f: &Filesystem) -> Result<i64> {
    let kind = DiskKind::Filesystem;
    let (name, lasting) = (&f.path, is_lasting(f));
    upsert(
        tx,
        node_id,
        kind,
        [&f.id, name, &f.fs_type],
        Some(&f.path_key),
        lasting,
    )
}

fn remember_drive(tx: &Transaction<'_>, node_id: i64, d: &NvmeDrive) -> Result<i64> {
    let texts = [d.id.as_str(), &d.name, &d.model];
    upsert(tx, node_id, DiskKind::Nvme, texts, None, true)
}

/// Adds or updates a disk and returns its row. What was remembered stays remembered.
fn upsert(
    tx: &Transaction<'_>,
    node_id: i64,
    kind: DiskKind,
    [id, name, detail]: [&str; 3],
    path_key: Option<&str>,
    lasting: bool,
) -> Result<i64> {
    // Never REPLACE: that would delete the row, and all its samples with it.
    let mut stmt = tx.prepare_cached(
        "INSERT INTO disks (node_id, kind, disk_id, name, detail, path_key, remembered)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (node_id, disk_id) DO UPDATE SET
            name = excluded.name, detail = excluded.detail, path_key = excluded.path_key,
            remembered = MAX(remembered, excluded.remembered)
         RETURNING id",
    )?;
    let args = params![node_id, kind.as_str(), id, name, detail, path_key, lasting];
    Ok(stmt.query_row(args, |r| r.get(0))?)
}

/// The disks of one host, or of all, by node.
pub fn list(conn: &Connection, node_id: Option<i64>) -> Result<HashMap<i64, Vec<KnownDisk>>> {
    let mut stmt = conn.prepare_cached(
        "SELECT node_id, id, kind, disk_id, name, detail, path_key, remembered FROM disks
         WHERE ?1 IS NULL OR node_id = ?1 ORDER BY id",
    )?;
    let mut rows = stmt.query([node_id])?;
    let mut out: HashMap<i64, Vec<KnownDisk>> = HashMap::new();
    while let Some(r) = rows.next()? {
        out.entry(r.get(0)?).or_default().push(KnownDisk {
            row: r.get(1)?,
            kind: match r.get::<_, String>(2)?.as_str() {
                "nvme" => DiskKind::Nvme,
                _ => DiskKind::Filesystem,
            },
            id: r.get(3)?,
            name: r.get(4)?,
            detail: r.get(5)?,
            path_key: r.get(6)?,
            remembered: r.get(7)?,
        });
    }
    Ok(out)
}

/// Deletes samples from before `ts`, and disks that nothing refers to any more.
pub fn prune(tx: &Transaction<'_>, ts: i64) -> Result<usize> {
    let mut n = tx.execute("DELETE FROM filesystem_samples WHERE ts < ?1", [ts])?;
    n += tx.execute("DELETE FROM nvme_samples WHERE ts < ?1", [ts])?;
    n += tx.execute(
        "DELETE FROM disks WHERE remembered = 0
            AND NOT EXISTS (SELECT 1 FROM filesystem_samples s WHERE s.disk = disks.id)
            AND NOT EXISTS (SELECT 1 FROM nvme_samples s WHERE s.disk = disks.id)",
        [],
    )?;
    Ok(n)
}
