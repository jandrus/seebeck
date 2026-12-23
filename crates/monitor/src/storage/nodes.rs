use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, params};
use seebeck_protocol::{
    AlarmPolicy, AlarmPolicyOverride, GpuMetrics, HostAlarmOverride, NodeConfigEntry,
    NodeConfigUpsert, NodeSnapshot,
};
use serde::{Deserialize, Serialize};

use super::disks::{self, KnownDisk, NewScans};
use super::{
    Result, Storage, StorageError, db_time, is_unique_violation, load_policy, opt_dt, parse_dt,
};

/// A GPU this host has had. It counts as missing until the baseline is reset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineGpu {
    pub id: String,
    pub model: String,
    #[serde(default)]
    pub pci_bus_id: Option<String>,
}

impl NodeRuntime {
    /// Identity of one of this host's GPUs.
    pub fn gpu_id(&self, gpu: &GpuMetrics) -> String {
        gpu_id(gpu, &self.baseline_gpus)
    }

    /// When this host last sent a new reading, on this monitor's clock.
    pub fn last_reading_at(&self) -> Option<Timestamp> {
        self.advanced_at.or(self.last_seen_at)
    }

    pub fn poll_interval_sec(&self, default: u64) -> u64 {
        self.config.poll_interval_sec.unwrap_or(default)
    }
}

impl From<&GpuMetrics> for BaselineGpu {
    fn from(g: &GpuMetrics) -> Self {
        Self {
            id: g.stable_id(),
            model: g.model.clone(),
            pci_bus_id: g.pci_bus_id.clone(),
        }
    }
}

/// Identity of `gpu` on a host with this baseline. When a driver briefly fails to
/// give the UUID, the PCI address still finds the card it belongs to.
pub fn gpu_id(gpu: &GpuMetrics, baseline: &[BaselineGpu]) -> String {
    if gpu.uuid.is_none()
        && let Some(pci) = &gpu.pci_bus_id
        && let Some(known) = baseline.iter().find(|b| b.pci_bus_id.as_ref() == Some(pci))
    {
        return known.id.clone();
    }
    gpu.stable_id()
}

/// Adds the GPUs in `gpus` to the baseline.
fn extend_baseline(baseline: &mut Vec<BaselineGpu>, gpus: &[GpuMetrics]) {
    for gpu in gpus {
        let id = gpu_id(gpu, baseline);
        // The card was first seen without its UUID and now has one.
        if gpu.uuid.is_some() {
            // Nodes of version 0.1.0 made up an id from the address in that case.
            if let Some(pci) = &gpu.pci_bus_id {
                let provisional = [format!("pci:{pci}"), format!("amd-{pci}")];
                baseline.retain(|b| b.id == id || !provisional.contains(&b.id));
            }
        }
        match baseline.iter_mut().find(|b| b.id == id) {
            Some(known) => {
                known.model = gpu.model.clone();
                known.pci_bus_id = gpu.pci_bus_id.clone().or(known.pci_bus_id.take());
            }
            None => baseline.push(BaselineGpu {
                id,
                ..BaselineGpu::from(gpu)
            }),
        }
    }
}

/// What a successful poll has brought.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recorded {
    /// CPU, memory and GPU readings that were not seen before.
    pub new_sample: bool,
    pub new_scans: NewScans,
}

#[derive(Debug, Clone)]
pub struct NodeRuntime {
    pub config: NodeConfigEntry,
    pub baseline_gpus: Vec<BaselineGpu>,
    pub baseline_has_cpu_temp: bool,
    /// Every disk this host has had, as long as something refers to it.
    pub disks: Vec<KnownDisk>,
    /// When a poll last succeeded.
    pub last_seen_at: Option<Timestamp>,
    pub last_latency_ms: Option<u64>,
    pub consecutive_failures: u32,
    pub first_failure_at: Option<Timestamp>,
    pub last_error: Option<String>,
    pub latest_snapshot: Option<NodeSnapshot>,
    /// When the node's own timestamp last changed, on this monitor's clock.
    pub advanced_at: Option<Timestamp>,
    /// Node clock minus monitor clock at the last new sample.
    pub clock_skew_sec: Option<i64>,
}

const CONFIG_COLUMNS: &str =
    "id, name, url, enabled, tags_json, poll_interval_sec, created_at, updated_at";

impl Storage {
    pub fn create_node(&self, req: &NodeConfigUpsert, now: Timestamp) -> Result<NodeConfigEntry> {
        let node = ValidNode::try_from(req)?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO nodes (name, url, enabled, tags_json, poll_interval_sec, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![
                node.name,
                node.url,
                req.enabled,
                serde_json::to_string(&req.tags)?,
                req.poll_interval_sec,
                db_time(now),
            ],
        )
        .map_err(|e| node.name_conflict(e))?;
        config_by_id(&conn, conn.last_insert_rowid())
    }

    pub fn update_node(
        &self,
        id: i64,
        req: &NodeConfigUpsert,
        now: Timestamp,
    ) -> Result<NodeConfigEntry> {
        let node = ValidNode::try_from(req)?;
        self.transaction(|tx| {
            let previous_url: Option<String> = tx
                .query_row("SELECT url FROM nodes WHERE id = ?1", params![id], |r| {
                    r.get(0)
                })
                .optional()?;
            let Some(previous_url) = previous_url else {
                return Err(StorageError::NotFound(format!("node id {id}")));
            };
            tx.execute(
                "UPDATE nodes SET name = ?1, url = ?2, enabled = ?3, tags_json = ?4,
                                  poll_interval_sec = ?5, updated_at = ?6
                 WHERE id = ?7",
                params![
                    node.name,
                    node.url,
                    req.enabled,
                    serde_json::to_string(&req.tags)?,
                    req.poll_interval_sec,
                    db_time(now),
                    id
                ],
            )
            .map_err(|e| node.name_conflict(e))?;
            // Failures of the old address, or from before the host was turned off, say
            // nothing about the new one.
            if previous_url != node.url || !req.enabled {
                tx.execute(
                    "UPDATE nodes SET consecutive_failures = 0, first_failure_at = NULL,
                                      last_error = NULL
                     WHERE id = ?1",
                    params![id],
                )?;
            }
            config_by_id(tx, id)
        })
    }

    pub fn delete_node(&self, id: i64) -> Result<()> {
        match self
            .conn()
            .execute("DELETE FROM nodes WHERE id = ?1", params![id])?
        {
            0 => Err(StorageError::NotFound(format!("node id {id}"))),
            _ => Ok(()),
        }
    }

    pub fn list_nodes(&self) -> Result<Vec<NodeRuntime>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {CONFIG_COLUMNS}, baseline_gpus_json, baseline_has_cpu_temp, last_seen_at,
                    last_latency_ms, consecutive_failures, first_failure_at, last_error,
                    latest_snapshot_json, advanced_at, clock_skew_sec
             FROM nodes ORDER BY name"
        ))?;
        let rows = stmt.query_map([], map_runtime)?;
        let mut nodes = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut disks = disks::list(&conn, None)?;
        for node in &mut nodes {
            node.disks = disks.remove(&node.config.id).unwrap_or_default();
        }
        Ok(nodes)
    }

    /// Records a successful poll in one transaction, and returns what was new in it.
    /// Seeing the same readings again changes nothing but the poll time.
    pub fn record_poll_success(
        &self,
        node_id: i64,
        snap: &NodeSnapshot,
        latency_ms: u64,
        now: Timestamp,
    ) -> Result<Recorded> {
        let snap = &disks::without_doubles(snap.clone());
        self.transaction(|tx| {
            let collected_at = db_time(snap.collected_at);
            let node: Option<(Option<String>, String, Option<String>)> = tx
                .query_row(
                    "SELECT last_collected_at, baseline_gpus_json, latest_snapshot_json
                     FROM nodes WHERE id = ?1",
                    params![node_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            // Deleted while it was being polled.
            let Some((previous, baseline_json, stored)) = node else {
                return Ok(Recorded::default());
            };
            let recorded = Recorded {
                new_sample: previous.as_deref() != Some(collected_at.as_str()),
                new_scans: NewScans::since(stored.as_deref(), snap),
            };
            tx.execute(
                "UPDATE nodes SET last_seen_at = ?1, last_latency_ms = ?2,
                                  consecutive_failures = 0, first_failure_at = NULL,
                                  last_error = NULL
                 WHERE id = ?3",
                params![db_time(now), latency_ms as i64, node_id],
            )?;
            // Disks have their own time, so a new look at them says nothing about the rest.
            disks::record(tx, node_id, snap, recorded.new_scans, now)?;
            if !recorded.new_sample {
                if recorded.new_scans.any() {
                    tx.execute(
                        "UPDATE nodes SET latest_snapshot_json = ?1 WHERE id = ?2",
                        params![serde_json::to_string(snap)?, node_id],
                    )?;
                }
                return Ok(recorded);
            }

            let mut baseline: Vec<BaselineGpu> =
                serde_json::from_str(&baseline_json).unwrap_or_default();
            extend_baseline(&mut baseline, &snap.gpus);
            tx.execute(
                "UPDATE nodes SET
                    baseline_gpus_json = ?1,
                    baseline_has_cpu_temp = MAX(baseline_has_cpu_temp, ?2),
                    latest_snapshot_json = ?3,
                    last_collected_at = ?4,
                    advanced_at = ?5,
                    clock_skew_sec = ?6
                 WHERE id = ?7",
                params![
                    serde_json::to_string(&baseline)?,
                    snap.cpu.temp_c.is_some(),
                    serde_json::to_string(snap)?,
                    collected_at,
                    db_time(now),
                    (snap.collected_at - now).as_secs(),
                    node_id
                ],
            )?;
            insert_samples(tx, node_id, snap, &baseline, latency_ms, now)?;
            Ok(recorded)
        })
    }

    pub fn record_poll_failure(&self, node_id: i64, err_msg: &str, now: Timestamp) -> Result<()> {
        self.conn().execute(
            "UPDATE nodes SET
                consecutive_failures = consecutive_failures + 1,
                first_failure_at = COALESCE(first_failure_at, ?1),
                last_error = ?2
             WHERE id = ?3",
            params![db_time(now), err_msg, node_id],
        )?;
        Ok(())
    }

    /// Accepts the hardware the host has now as its full set.
    pub fn reset_node_baseline(&self, node_id: i64) -> Result<()> {
        self.transaction(|tx| {
            let snapshot: Option<Option<String>> = tx
                .query_row(
                    "SELECT latest_snapshot_json FROM nodes WHERE id = ?1",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(snapshot) = snapshot else {
                return Err(StorageError::NotFound(format!("node id {node_id}")));
            };
            let snapshot: Option<NodeSnapshot> =
                snapshot.and_then(|j| serde_json::from_str(&j).ok());
            let mut baseline = Vec::new();
            let mut has_cpu_temp = false;
            if let Some(s) = &snapshot {
                extend_baseline(&mut baseline, &s.gpus);
                has_cpu_temp = s.cpu.temp_c.is_some();
                disks::accept(tx, node_id, s)?;
            }
            tx.execute(
                "UPDATE nodes SET baseline_gpus_json = ?1, baseline_has_cpu_temp = ?2
                 WHERE id = ?3",
                params![serde_json::to_string(&baseline)?, has_cpu_temp, node_id],
            )?;
            Ok(())
        })
    }

    // ---------- Per-host alarm overrides ----------

    pub fn list_node_overrides(&self) -> Result<Vec<NodeOverride>> {
        list_overrides(&self.conn())
    }

    pub fn list_host_overrides(&self, fleet: &AlarmPolicy) -> Result<Vec<HostAlarmOverride>> {
        Ok(self
            .list_node_overrides()?
            .into_iter()
            .map(|o| HostAlarmOverride {
                effective: fleet.with_override(&o.overrides),
                host: o.host,
                overrides: o.overrides,
            })
            .collect())
    }

    pub fn set_host_override(
        &self,
        host: &str,
        overrides: &AlarmPolicyOverride,
        now: Timestamp,
    ) -> Result<()> {
        self.transaction(|tx| {
            let node_id = node_id_by_name(tx, host)?;
            load_policy(tx, &AlarmPolicy::default())?
                .policy
                .with_override(overrides)
                .validate()
                .map_err(StorageError::Validation)?;
            if overrides.is_empty() {
                tx.execute(
                    "DELETE FROM node_overrides WHERE node_id = ?1",
                    params![node_id],
                )?;
                return Ok(());
            }
            tx.execute(
                "INSERT INTO node_overrides (node_id, override_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(node_id) DO UPDATE SET override_json = excluded.override_json,
                                                    updated_at = excluded.updated_at",
                params![node_id, serde_json::to_string(overrides)?, db_time(now)],
            )?;
            Ok(())
        })
    }

    pub fn delete_host_override(&self, host: &str) -> Result<()> {
        self.transaction(|tx| {
            let node_id = node_id_by_name(tx, host)?;
            tx.execute(
                "DELETE FROM node_overrides WHERE node_id = ?1",
                params![node_id],
            )?;
            Ok(())
        })
    }
}

pub struct NodeOverride {
    pub node_id: i64,
    pub host: String,
    pub overrides: AlarmPolicyOverride,
    /// Set when the stored override could not be read, and the fleet policy applies.
    pub unreadable: Option<String>,
}

pub fn list_overrides(conn: &Connection) -> Result<Vec<NodeOverride>> {
    let mut stmt = conn.prepare(
        "SELECT o.node_id, n.name, o.override_json
         FROM node_overrides o JOIN nodes n ON n.id = o.node_id ORDER BY n.name",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let (overrides, unreadable) = match serde_json::from_str(&r.get::<_, String>(2)?) {
            Ok(o) => (o, None),
            Err(e) => (AlarmPolicyOverride::default(), Some(e.to_string())),
        };
        out.push(NodeOverride {
            node_id: r.get(0)?,
            host: r.get(1)?,
            overrides,
            unreadable,
        });
    }
    Ok(out)
}

pub fn node_id_by_name(conn: &Connection, name: &str) -> Result<i64> {
    conn.query_row("SELECT id FROM nodes WHERE name = ?1", params![name], |r| {
        r.get(0)
    })
    .optional()?
    .ok_or_else(|| StorageError::NotFound(format!("host '{name}'")))
}

struct ValidNode {
    name: String,
    url: String,
}

impl TryFrom<&NodeConfigUpsert> for ValidNode {
    type Error = StorageError;

    fn try_from(req: &NodeConfigUpsert) -> Result<Self> {
        let invalid = |m: &str| Err(StorageError::Validation(m.into()));
        let name = req.name.trim();
        // The name is used in URLs such as /api/v1/hosts/{host}.
        if name.is_empty() || name.len() > 128 || name.contains(['/', '?', '#', '\\']) {
            return invalid("node name must be 1 to 128 characters without / ? # or \\");
        }
        let url = req.url.trim().trim_end_matches('/');
        match reqwest::Url::parse(url) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.has_host() => {}
            _ => return invalid("node url must look like http://10.0.1.11:9110"),
        }
        if req
            .poll_interval_sec
            .is_some_and(|s| !(1..=3600).contains(&s))
        {
            return invalid("poll_interval_sec must be between 1 and 3600");
        }
        Ok(Self {
            name: name.into(),
            url: url.into(),
        })
    }
}

impl ValidNode {
    fn name_conflict(&self, e: rusqlite::Error) -> StorageError {
        if is_unique_violation(&e) {
            StorageError::Conflict(format!("a node named '{}' already exists", self.name))
        } else {
            e.into()
        }
    }
}

fn insert_samples(
    conn: &Connection,
    node_id: i64,
    snap: &NodeSnapshot,
    baseline: &[BaselineGpu],
    latency_ms: u64,
    now: Timestamp,
) -> Result<()> {
    let ts = now.as_second();
    // Zero total memory is how a node reports that the read failed.
    let memory = (snap.memory.total_bytes > 0).then_some(&snap.memory);
    conn.execute(
        "INSERT INTO host_samples (node_id, ts, cpu_pct, cpu_temp_c, mem_pct, mem_used_bytes,
                                   mem_total_bytes, sensor_error_count, latency_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            node_id,
            ts,
            snap.cpu.usage_pct,
            snap.cpu.temp_c,
            memory.map(|m| m.usage_pct),
            memory.map(|m| m.used_bytes as i64),
            memory.map(|m| m.total_bytes as i64),
            snap.sensor_errors.len() as i64,
            latency_ms as i64,
        ],
    )?;
    let mut stmt = conn.prepare_cached(
        "INSERT INTO gpu_samples (node_id, gpu_id, gpu_index, vendor, model, ts, temp_c,
                                  hotspot_temp_c, util_pct, vram_pct, vram_used_bytes,
                                  vram_total_bytes, power_watts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?;
    for g in &snap.gpus {
        stmt.execute(params![
            node_id,
            gpu_id(g, baseline),
            g.index,
            super::name_of(g.vendor),
            g.model,
            ts,
            g.temp_c,
            g.hotspot_temp_c,
            g.util_pct,
            g.vram_pct,
            g.vram_used_bytes.map(|v| v as i64),
            g.vram_total_bytes.map(|v| v as i64),
            g.power_watts,
        ])?;
    }
    Ok(())
}

fn config_by_id(conn: &Connection, id: i64) -> Result<NodeConfigEntry> {
    Ok(conn.query_row(
        &format!("SELECT {CONFIG_COLUMNS} FROM nodes WHERE id = ?1"),
        params![id],
        map_config,
    )?)
}

fn map_config(r: &Row<'_>) -> rusqlite::Result<NodeConfigEntry> {
    Ok(NodeConfigEntry {
        id: r.get(0)?,
        name: r.get(1)?,
        url: r.get(2)?,
        enabled: r.get(3)?,
        tags: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
        poll_interval_sec: r.get(5)?,
        created_at: parse_dt(&r.get::<_, String>(6)?),
        updated_at: parse_dt(&r.get::<_, String>(7)?),
    })
}

fn map_runtime(r: &Row<'_>) -> rusqlite::Result<NodeRuntime> {
    Ok(NodeRuntime {
        config: map_config(r)?,
        baseline_gpus: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        baseline_has_cpu_temp: r.get(9)?,
        disks: Vec::new(),
        last_seen_at: opt_dt(r.get(10)?),
        last_latency_ms: r.get::<_, Option<i64>>(11)?.map(|v| v.max(0) as u64),
        consecutive_failures: r.get(12)?,
        first_failure_at: opt_dt(r.get(13)?),
        last_error: r.get(14)?,
        latest_snapshot: r
            .get::<_, Option<String>>(15)?
            .and_then(|j| serde_json::from_str(&j).ok()),
        advanced_at: opt_dt(r.get(16)?),
        clock_skew_sec: r.get(17)?,
    })
}
