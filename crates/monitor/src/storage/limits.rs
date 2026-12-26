//! Alert limits: the defaults for new machines, and those of every machine and device.

use rusqlite::{Connection, Transaction, params};
use seebeck_protocol::{AlarmDefaults, AlarmPolicy, DeviceKind, HostAlarmsUpdate, StoredPolicy};
use std::collections::{HashMap, HashSet};

use super::nodes::{self, NodeRuntime};
use super::{Result, Storage, StorageError, get_kv, set_kv};
use crate::auth::hash_secret;

/// What the database holds for one machine, as it is written there.
#[derive(Debug, Clone, Default)]
pub struct StoredLimits {
    pub policy: String,
    /// Rules by device id, also of devices that the machine no longer has.
    pub devices: HashMap<String, String>,
}

/// A part of a machine that can have rules of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleDevice {
    pub id: String,
    pub kind: DeviceKind,
    pub name: String,
}

impl NodeRuntime {
    /// The GPUs and disks that this machine has, or misses.
    pub fn rule_devices(&self) -> Vec<RuleDevice> {
        let snap = self.latest_snapshot.as_ref();
        let present: HashMap<String, _> = snap
            .iter()
            .flat_map(|s| &s.gpus)
            .map(|g| (self.gpu_id(g), g))
            .collect();
        let known = self.baseline_gpus.iter().filter(|b| has_identity(&b.id));
        let mut gpus: Vec<_> = known
            .map(|b| match present.get(&b.id) {
                Some(g) => (g.index, &b.id, format!("GPU {} ({})", g.index, g.model)),
                None => (u32::MAX, &b.id, b.model.clone()),
            })
            .collect();
        gpus.sort();
        let gpus = gpus.into_iter().map(|(_, id, name)| RuleDevice {
            id: id.clone(),
            kind: DeviceKind::Gpu,
            name,
        });
        let disks = self.disks.iter().filter(|d| d.remembered);
        let mut disks: Vec<_> = disks
            .map(|d| RuleDevice {
                id: d.id.clone(),
                kind: d.kind.into(),
                name: d.label(),
            })
            .collect();
        disks.sort_by(|a, b| (a.kind as u8, &a.name).cmp(&(b.kind as u8, &b.name)));
        gpus.chain(disks).collect()
    }
}

/// Without a UUID and an address, only the position tells a GPU from the others.
fn has_identity(gpu_id: &str) -> bool {
    !gpu_id.starts_with("index:")
}

impl StoredLimits {
    /// Changes with everything that can be seen and changed: the limits of the machine and
    /// the rules of the devices it has.
    pub fn revision(&self, devices: &[RuleDevice]) -> String {
        let mut own: Vec<_> = devices
            .iter()
            .filter_map(|d| self.devices.get_key_value(&d.id))
            .collect();
        own.sort();
        revision(&format!("{}{own:?}", self.policy))
    }
}

fn revision(stored: &str) -> String {
    hash_secret(stored)[..16].into()
}

fn check_revision(seen: &str, now: &str, whose: &str) -> Result<()> {
    if seen == now {
        return Ok(());
    }
    Err(StorageError::Conflict(format!(
        "{whose} were changed in the meantime. Read them again before you change them"
    )))
}

impl Storage {
    /// The defaults for new machines. `last_valid` supplies any field that cannot be read.
    pub fn alarm_defaults(&self, last_valid: &AlarmPolicy) -> Result<(AlarmDefaults, Vec<String>)> {
        defaults(&self.conn(), last_valid)
    }

    pub fn set_alarm_defaults(&self, new: &AlarmDefaults) -> Result<()> {
        new.policy.validate().map_err(StorageError::Validation)?;
        self.transaction(|tx| {
            let now = defaults(tx, &AlarmPolicy::default())?.0;
            check_revision(&new.revision, &now.revision, "The default limits")?;
            set_kv(tx, "alarms", &serde_json::to_string(&new.policy)?)
        })
    }

    /// What is stored for every machine, by its id.
    pub fn stored_limits(&self) -> Result<HashMap<i64, StoredLimits>> {
        load(&self.conn(), None)
    }

    /// Replaces the limits of a machine and the rules of all its devices. Rules of devices
    /// that it does not have now are kept, in case they come back.
    pub fn set_host_alarms(&self, node_id: i64, new: &HostAlarmsUpdate) -> Result<()> {
        new.policy.validate().map_err(StorageError::Validation)?;
        self.transaction(|tx| {
            let (Some(node), Some(stored)) = (
                nodes::load(tx, Some(node_id))?.pop(),
                load(tx, Some(node_id))?.remove(&node_id),
            ) else {
                return Err(StorageError::NotFound(format!("node id {node_id}")));
            };
            let host = &node.config.name;
            let devices = node.rule_devices();
            let now = stored.revision(&devices);
            check_revision(&new.revision, &now, &format!("The limits of {host}"))?;

            let mut listed = HashSet::new();
            for update in &new.devices {
                let device = find(&devices, &update.id, host)?;
                let invalid =
                    |e: String| StorageError::Validation(format!("{} on {host}: {e}", device.name));
                if !listed.insert(&update.id) {
                    return Err(invalid("it is listed more than once".into()));
                }
                update.own.validate(device.kind).map_err(invalid)?;
            }

            tx.execute(
                "UPDATE nodes SET alarms_json = ?1 WHERE id = ?2",
                params![serde_json::to_string(&new.policy)?, node_id],
            )?;
            for device in &devices {
                tx.execute(
                    "DELETE FROM device_alarms WHERE node_id = ?1 AND device_id = ?2",
                    params![node_id, device.id],
                )?;
            }
            for update in new.devices.iter().filter(|u| !u.own.is_empty()) {
                tx.execute(
                    "INSERT INTO device_alarms (node_id, device_id, rules_json)
                     VALUES (?1, ?2, ?3)",
                    params![node_id, update.id, serde_json::to_string(&update.own)?],
                )?;
            }
            Ok(())
        })
    }
}

fn find<'a>(devices: &'a [RuleDevice], id: &str, host: &str) -> Result<&'a RuleDevice> {
    if !has_identity(id) {
        return Err(StorageError::Validation(format!(
            "The GPU '{id}' on {host} has no UUID and no PCI address, so it cannot have limits \
             of its own"
        )));
    }
    let found = devices.iter().find(|d| d.id == id);
    found.ok_or_else(|| StorageError::NotFound(format!("device '{id}' on host '{host}'")))
}

/// Moves the rules of a device that is now known by another id. Rules that are already
/// stored under that id are newer, and stay.
pub fn move_rules(tx: &Transaction<'_>, node_id: i64, from: &str, to: &str) -> Result<()> {
    tx.execute(
        "UPDATE OR IGNORE device_alarms SET device_id = ?3 WHERE node_id = ?1 AND device_id = ?2",
        params![node_id, from, to],
    )?;
    Ok(())
}

fn load(conn: &Connection, node_id: Option<i64>) -> Result<HashMap<i64, StoredLimits>> {
    let mut out = HashMap::new();
    let mut stmt =
        conn.prepare_cached("SELECT id, alarms_json FROM nodes WHERE ?1 IS NULL OR id = ?1")?;
    let mut rows = stmt.query([node_id])?;
    while let Some(r) = rows.next()? {
        let limits = StoredLimits {
            policy: r.get(1)?,
            devices: HashMap::new(),
        };
        out.insert(r.get(0)?, limits);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT node_id, device_id, rules_json FROM device_alarms
         WHERE ?1 IS NULL OR node_id = ?1",
    )?;
    let mut rows = stmt.query([node_id])?;
    while let Some(r) = rows.next()? {
        if let Some(limits) = out.get_mut(&r.get(0)?) {
            limits.devices.insert(r.get(1)?, r.get(2)?);
        }
    }
    Ok(out)
}

fn defaults(conn: &Connection, last_valid: &AlarmPolicy) -> Result<(AlarmDefaults, Vec<String>)> {
    let StoredPolicy { policy, unreadable } = load_policy(conn, last_valid)?;
    let stored = get_kv(conn, "alarms")?.unwrap_or_default();
    let revision = revision(&stored);
    Ok((AlarmDefaults { revision, policy }, unreadable))
}

/// The policy for all machines up to version 4 of the schema, and the defaults since then.
pub fn load_policy(conn: &Connection, last_valid: &AlarmPolicy) -> Result<StoredPolicy> {
    Ok(match get_kv(conn, "alarms")? {
        Some(raw) => AlarmPolicy::from_stored(&raw, last_valid),
        None => StoredPolicy {
            policy: AlarmPolicy::default(),
            unreadable: Vec::new(),
        },
    })
}
