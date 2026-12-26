use rusqlite::{Connection, Transaction, params};
use seebeck_protocol::{AlarmPolicy, NodeSnapshot};
use std::collections::HashMap;
use std::path::Path;
use tracing::{info, warn};

use super::limits::load_policy;
use super::nodes::BaselineGpu;
use super::{StorageError, differences};
use crate::rules;

pub const CURRENT_VERSION: u32 = 5;

/// Tables that did not change since version 1.
const UNCHANGED: &str = "
CREATE TABLE IF NOT EXISTS kv_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('admin', 'viewer')),
    can_view_dashboard INTEGER NOT NULL DEFAULT 1,
    can_manage_silences INTEGER NOT NULL DEFAULT 0,
    can_manage_alarms INTEGER NOT NULL DEFAULT 0,
    can_manage_telegram INTEGER NOT NULL DEFAULT 0,
    can_manage_nodes INTEGER NOT NULL DEFAULT 0,
    can_manage_users INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);
";

/// Everything that describes a host is keyed by node id, so a rename keeps it and
/// a delete removes it.
const V2_TABLES: &str = "
CREATE TABLE nodes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    url TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    tags_json TEXT NOT NULL DEFAULT '[]',
    poll_interval_sec INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    baseline_gpus_json TEXT NOT NULL DEFAULT '[]',
    baseline_has_cpu_temp INTEGER NOT NULL DEFAULT 0,
    last_seen_at TEXT,
    last_latency_ms INTEGER,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    first_failure_at TEXT,
    last_error TEXT,
    latest_snapshot_json TEXT,
    last_collected_at TEXT,
    advanced_at TEXT,
    clock_skew_sec INTEGER
);

CREATE TABLE node_overrides (
    node_id INTEGER PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
    override_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE host_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    cpu_pct REAL,
    cpu_temp_c REAL,
    mem_pct REAL,
    mem_used_bytes INTEGER,
    mem_total_bytes INTEGER,
    sensor_error_count INTEGER NOT NULL DEFAULT 0,
    latency_ms INTEGER
);
CREATE INDEX idx_host_samples_node_ts ON host_samples(node_id, ts);
CREATE INDEX idx_host_samples_ts ON host_samples(ts);

CREATE TABLE gpu_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    gpu_id TEXT NOT NULL,
    gpu_index INTEGER NOT NULL,
    vendor TEXT NOT NULL,
    model TEXT NOT NULL,
    ts INTEGER NOT NULL,
    temp_c REAL,
    hotspot_temp_c REAL,
    util_pct REAL,
    vram_pct REAL,
    vram_used_bytes INTEGER,
    vram_total_bytes INTEGER,
    power_watts REAL
);
CREATE INDEX idx_gpu_samples_gpu_ts ON gpu_samples(node_id, gpu_id, ts);
CREATE INDEX idx_gpu_samples_ts ON gpu_samples(ts);

CREATE TABLE alerts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL,
    device TEXT,
    device_id TEXT,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('firing', 'resolved')),
    metric TEXT NOT NULL,
    value REAL,
    threshold REAL,
    message TEXT NOT NULL,
    started_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    resolved_at TEXT,
    resolution TEXT,
    no_data INTEGER NOT NULL DEFAULT 0,
    silenced INTEGER NOT NULL DEFAULT 0,
    announced_severity TEXT,
    last_notified_at TEXT
);
-- One row per incident, and at most one open incident per condition.
CREATE UNIQUE INDEX idx_alerts_open ON alerts(fingerprint) WHERE state = 'firing';
CREATE INDEX idx_alerts_state_seen ON alerts(state, last_seen_at);
CREATE INDEX idx_alerts_node ON alerts(node_id);

CREATE TABLE silences (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER REFERENCES nodes(id) ON DELETE CASCADE,
    kind TEXT,
    reason TEXT NOT NULL,
    created_by TEXT NOT NULL,
    starts_at TEXT NOT NULL,
    ends_at TEXT NOT NULL
);
CREATE INDEX idx_silences_ends ON silences(ends_at);

-- Notifications waiting for delivery, written in the same transaction as the alert change.
CREATE TABLE notifications (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alert_id INTEGER NOT NULL REFERENCES alerts(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    event_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    sent_at TEXT,
    dropped_at TEXT
);
CREATE INDEX idx_notifications_open ON notifications(id)
    WHERE sent_at IS NULL AND dropped_at IS NULL;
CREATE INDEX idx_notifications_alert ON notifications(alert_id);
";

/// Version 3 has more than one way to notify, and remembers for each what it announced.
const V3_CHANGES: &str = "
CREATE TABLE announcements (
    alert_id INTEGER NOT NULL REFERENCES alerts(id) ON DELETE CASCADE,
    channel TEXT NOT NULL,
    severity TEXT NOT NULL,
    notified_at TEXT NOT NULL,
    PRIMARY KEY (alert_id, channel)
) WITHOUT ROWID;
INSERT INTO announcements (alert_id, channel, severity, notified_at)
SELECT id, 'telegram', announced_severity, last_notified_at FROM alerts
WHERE announced_severity IS NOT NULL AND last_notified_at IS NOT NULL;
ALTER TABLE alerts DROP COLUMN announced_severity;
ALTER TABLE alerts DROP COLUMN last_notified_at;
ALTER TABLE notifications ADD COLUMN channel TEXT NOT NULL DEFAULT 'telegram';
";

/// Version 4 knows disks. A sample needs little space, because it refers to its disk by
/// number.
const V4_CHANGES: &str = "
-- Every disk a host has had. Keeps the name for the history after a disk is gone.
CREATE TABLE disks (
    id INTEGER PRIMARY KEY,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('filesystem', 'nvme')),
    disk_id TEXT NOT NULL,
    name TEXT NOT NULL,
    detail TEXT NOT NULL,
    path_key TEXT,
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
";

/// Every machine has limits of its own, and so can its devices.
const V5_CHANGES: &str = "
-- Empty is not a policy, so a machine that is stored without its limits shows as a problem.
ALTER TABLE nodes ADD COLUMN alarms_json TEXT NOT NULL DEFAULT '';
-- Rules in which a device differs from its machine. They stay when the device is gone, and
-- count again when it comes back.
CREATE TABLE device_alarms (
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    rules_json TEXT NOT NULL,
    PRIMARY KEY (node_id, device_id)
) WITHOUT ROWID;
";

pub fn version(conn: &Connection) -> rusqlite::Result<u32> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

/// Brings the database to [`CURRENT_VERSION`]. An older file on disk is copied to
/// `<name>.v4-backup` first, with the number of its version.
pub fn migrate(conn: &mut Connection, path: Option<&Path>) -> Result<(), StorageError> {
    let version = version(conn)?;
    match version {
        CURRENT_VERSION => return Ok(()),
        0..CURRENT_VERSION => {}
        newer => {
            return Err(StorageError::Validation(format!(
                "this database has schema version {newer}, but this version of seebeck only \
                 knows version {CURRENT_VERSION}. Install a newer seebeck"
            )));
        }
    }

    if version > 0
        && let Some(path) = path
    {
        let file = super::with_suffix(path, &format!(".v{version}-backup"));
        match back_up(conn, path, &file) {
            Ok(()) => info!("the database as it was is in {}", file.display()),
            // A monitor that does not start sends no alerts at all.
            Err(e) => warn!("the database is upgraded without a copy of the old one: {e}"),
        }
    }

    // Rebuilding tables needs foreign keys off, which only works outside a transaction.
    conn.execute_batch("PRAGMA foreign_keys = OFF")?;
    let tx = conn.transaction()?;
    tx.execute_batch(UNCHANGED)?;
    // Each step runs only on a database that is older than it.
    match version {
        0 => tx.execute_batch(V2_TABLES)?,
        1 => upgrade_v1(&tx)?,
        _ => {}
    }
    if version < 3 {
        tx.execute_batch(V3_CHANGES)?;
    }
    if version < 4 {
        tx.execute_batch(V4_CHANGES)?;
    }
    if version < 5 {
        tx.execute_batch(V5_CHANGES)?;
        upgrade_v4_limits(&tx)?;
    }
    let broken: i64 = tx.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
        r.get(0)
    })?;
    if broken > 0 {
        return Err(StorageError::Validation(format!(
            "database upgrade left {broken} broken references and was not applied"
        )));
    }
    tx.pragma_update(None, "user_version", CURRENT_VERSION)?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys = ON")?;
    Ok(())
}

/// Copies the database to `file`, which is complete or not changed at all.
fn back_up(conn: &Connection, path: &Path, file: &Path) -> Result<(), StorageError> {
    // The upgrade needs room as well.
    let size = std::fs::metadata(path)?.len();
    let disk = nix::sys::statvfs::statvfs(path).map_err(std::io::Error::from)?;
    let free = disk.blocks_available() as u64 * disk.fragment_size() as u64;
    if free < size.saturating_mul(2) {
        return Err(StorageError::Validation(format!(
            "it needs {}, and only {} is free",
            rules::size(size),
            rules::size(free)
        )));
    }
    // Under another name until it is complete, so that a copy which was interrupted is
    // never taken for a good one.
    let part = super::with_suffix(file, ".part");
    let copied = super::create_private(&part).and_then(|()| {
        conn.execute("VACUUM INTO ?1", params![part.to_string_lossy()])?;
        std::fs::File::open(&part)?.sync_all()?;
        Ok(std::fs::rename(&part, file)?)
    });
    if copied.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    copied
}

fn upgrade_v1(tx: &Transaction<'_>) -> Result<(), StorageError> {
    const RENAMED: [&str; 5] = ["nodes", "host_samples", "gpu_samples", "alerts", "silences"];
    for index in [
        "idx_host_samples_host_ts",
        "idx_gpu_samples_host_ts",
        "idx_alerts_state",
        "idx_silences_ends",
    ] {
        tx.execute_batch(&format!("DROP INDEX IF EXISTS {index}"))?;
    }
    for table in RENAMED {
        tx.execute_batch(&format!("ALTER TABLE {table} RENAME TO v1_{table}"))?;
    }
    tx.execute_batch(V2_TABLES)?;

    // Rows of hosts that no longer exist are left behind on purpose.
    tx.execute_batch(
        "INSERT INTO nodes (id, name, url, enabled, tags_json, poll_interval_sec, created_at,
                            updated_at, baseline_has_cpu_temp, last_seen_at, last_latency_ms,
                            consecutive_failures, first_failure_at, last_error, latest_snapshot_json)
         SELECT id, name, url, enabled, tags_json, poll_interval_sec, created_at,
                updated_at, baseline_has_cpu_temp, last_seen_at, last_latency_ms,
                consecutive_failures, first_failure_at, last_error, latest_snapshot_json
         FROM v1_nodes;

         INSERT INTO host_samples (node_id, ts, cpu_pct, cpu_temp_c, mem_pct, mem_used_bytes,
                                   mem_total_bytes, sensor_error_count, latency_ms)
         SELECT n.id, s.ts, s.cpu_pct, s.cpu_temp_c, s.mem_pct, s.mem_used_bytes,
                s.mem_total_bytes, s.sensor_error_count, s.latency_ms
         FROM v1_host_samples s JOIN nodes n ON n.name = s.host;

         INSERT INTO gpu_samples (node_id, gpu_id, gpu_index, vendor, model, ts, temp_c,
                                  hotspot_temp_c, util_pct, vram_pct, vram_used_bytes,
                                  vram_total_bytes, power_watts)
         SELECT n.id, 'index:' || s.gpu_index, s.gpu_index, s.vendor, s.model, s.ts, s.temp_c,
                s.hotspot_temp_c, s.util_pct, s.vram_pct, s.vram_used_bytes,
                s.vram_total_bytes, s.power_watts
         FROM v1_gpu_samples s JOIN nodes n ON n.name = s.host;

         INSERT INTO silences (id, node_id, kind, reason, created_by, starts_at, ends_at)
         SELECT s.id, n.id, s.kind, s.reason, s.created_by, s.starts_at, s.ends_at
         FROM v1_silences s LEFT JOIN nodes n ON n.name = s.host
         WHERE s.host IS NULL OR n.id IS NOT NULL;

         INSERT INTO alerts (id, node_id, fingerprint, device, kind, severity, state, metric,
                             value, threshold, message, started_at, last_seen_at, resolved_at,
                             resolution, silenced, announced_severity, last_notified_at)
         SELECT a.id, n.id, n.id || ':' || substr(a.fingerprint, length(a.host) + 3), a.device,
                a.kind, a.severity, a.state, a.metric, a.value, a.threshold, a.message,
                a.started_at, a.last_seen_at, a.resolved_at,
                CASE a.state WHEN 'resolved' THEN 'recovered' END, a.silenced,
                CASE WHEN a.last_notified_at IS NOT NULL THEN a.severity END, a.last_notified_at
         FROM v1_alerts a JOIN nodes n ON n.name = a.host;

         -- Version 1 put the address of the node in these, which not everyone may see.
         UPDATE nodes SET last_error = NULL;
         UPDATE alerts SET message = 'Host ' ||
                (SELECT name FROM nodes WHERE id = alerts.node_id) || ' is offline'
         WHERE kind = 'host_offline';

         -- GPUs are now watched one by one. A card that is really missing gets its own alert.
         UPDATE alerts SET state = 'resolved', resolved_at = last_seen_at,
                           resolution = 'rule_disabled'
         WHERE state = 'firing' AND fingerprint = node_id || ':hardware_drop:gpu_count';
         UPDATE alerts SET fingerprint = node_id || ':cpu_temp:missing'
         WHERE fingerprint = node_id || ':hardware_drop:cpu_temp';",
    )?;

    let mut gpu_ids: Vec<(i64, HashMap<u32, String>)> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, latest_snapshot_json, baseline_gpu_uuids_json, baseline_gpu_count
             FROM v1_nodes",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let snapshot: Option<NodeSnapshot> = r
                .get::<_, Option<String>>(1)?
                .and_then(|j| serde_json::from_str(&j).ok());
            let known: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
            let gpus = snapshot.map(|s| s.gpus).unwrap_or_default();

            let mut baseline: Vec<BaselineGpu> = gpus.iter().map(BaselineGpu::from).collect();
            // Version 1 kept the id of every card it ever saw, also of replaced ones, and
            // compared only their number. If the number is right, nothing is missing.
            let expected = r.get::<_, Option<usize>>(3)?.unwrap_or(0);
            let known = if gpus.len() < expected {
                known
            } else {
                Vec::new()
            };
            for id in known {
                if !baseline.iter().any(|b| b.id == id) {
                    baseline.push(BaselineGpu {
                        id,
                        model: "GPU".into(),
                        pci_bus_id: None,
                    });
                }
            }
            tx.execute(
                "UPDATE nodes SET baseline_gpus_json = ?1 WHERE id = ?2",
                params![serde_json::to_string(&baseline)?, id],
            )?;
            gpu_ids.push((id, gpus.iter().map(|g| (g.index, g.stable_id())).collect()));
        }
    }

    // Version 1 knew GPUs only by position. Attach that history to the card that was
    // last seen there.
    for (node_id, by_index) in &gpu_ids {
        for (index, gpu_id) in by_index {
            tx.execute(
                "UPDATE gpu_samples SET gpu_id = ?1 WHERE node_id = ?2 AND gpu_index = ?3",
                params![gpu_id, node_id, index],
            )?;
            let old = format!("{node_id}:gpu:{index}:");
            let new = format!("{node_id}:gpu:{gpu_id}:");
            tx.execute(
                "UPDATE alerts SET fingerprint = ?1 || substr(fingerprint, length(?2) + 1),
                                   device_id = ?3
                 WHERE node_id = ?4 AND substr(fingerprint, 1, length(?2)) = ?2",
                params![new, old, gpu_id, node_id],
            )?;
        }
    }

    if let Some(meta) = super::get_kv(tx, "telegram_meta")?
        && let Ok(mut meta) = serde_json::from_str::<serde_json::Value>(&meta)
        && meta["dashboard_url"]
            .as_str()
            .is_some_and(|u| u.contains("://0.0.0.0") || u.contains("://[::]"))
    {
        // Setup used to save the listen address, which no browser can open.
        meta["dashboard_url"] = "".into();
        super::set_kv(tx, "telegram_meta", &meta.to_string())?;
    }

    upgrade_v1_overrides(tx)?;
    for table in RENAMED {
        tx.execute_batch(&format!("DROP TABLE v1_{table}"))?;
    }
    tx.execute_batch("DROP TABLE host_overrides")?;
    Ok(())
}

/// Version 1 stored a full copy of the policy for each host. Keep only what differs.
fn upgrade_v1_overrides(tx: &Transaction<'_>) -> Result<(), StorageError> {
    let fleet = load_policy(tx, &AlarmPolicy::default())?.policy;
    let mut stmt = tx.prepare(
        "SELECT n.id, o.policy_json, o.updated_at
         FROM host_overrides o JOIN nodes n ON n.name = o.host",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let host = AlarmPolicy::from_stored(&r.get::<_, String>(1)?, &fleet).policy;
        if let Some(changes) = differences::difference(&fleet, &host) {
            tx.execute(
                "INSERT INTO node_overrides (node_id, override_json, updated_at)
                 VALUES (?1, ?2, ?3)",
                params![r.get::<_, i64>(0)?, changes, r.get::<_, String>(2)?],
            )?;
        }
    }
    Ok(())
}

/// Up to version 4 there was one policy for all machines, and what a machine did differently.
/// Each machine now gets its own copy of the limits that it had until this moment.
fn upgrade_v4_limits(tx: &Transaction<'_>) -> Result<(), StorageError> {
    let all = load_policy(tx, &AlarmPolicy::default())?.policy;
    let mut stmt = tx.prepare(
        "SELECT n.id, n.name, o.override_json
         FROM nodes n LEFT JOIN node_overrides o ON o.node_id = n.id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let (id, host): (i64, String) = (r.get(0)?, r.get(1)?);
        let changes: Option<String> = r.get(2)?;
        let policy = match changes.map(|c| differences::apply(&all, &c)) {
            None => all.clone(),
            Some(Ok(policy)) => policy,
            Some(Err(_)) => {
                warn!(
                    "the own alert limits of {host} cannot be read. As before, it uses the \
                     limits that all machines had"
                );
                all.clone()
            }
        };
        tx.execute(
            "UPDATE nodes SET alarms_json = ?1 WHERE id = ?2",
            params![serde_json::to_string(&policy)?, id],
        )?;
    }
    drop(rows);
    drop(stmt);
    tx.execute_batch("DROP TABLE node_overrides")?;
    Ok(())
}
