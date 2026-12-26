//! The alert limits in effect: every machine has its own, and a GPU or disk can differ
//! from its machine.

use seebeck_protocol::{
    AlarmDefaults, AlarmPolicy, DeviceAlarms, DeviceRules, HostAlarms, HostAlarmsUpdate,
    MonitorProblem,
};
use std::collections::HashMap;
use std::sync::Mutex;

use crate::core::{MonitorCore, problem};
use crate::storage::StorageError;
use crate::storage::limits::{RuleDevice, StoredLimits};
use crate::storage::nodes::NodeRuntime;

/// The limits of a machine, and of those devices that differ from it.
#[derive(Debug, Clone)]
pub struct HostLimits {
    machine: AlarmPolicy,
    /// The complete limits of each device that has rules of its own.
    devices: HashMap<String, AlarmPolicy>,
    view: HostAlarms,
}

impl HostLimits {
    fn new(view: HostAlarms) -> Self {
        let own = view.devices.iter().filter(|d| !d.own.is_empty());
        Self {
            machine: view.policy.clone(),
            devices: own
                .map(|d| (d.id.clone(), d.own.applied_to(&view.policy)))
                .collect(),
            view,
        }
    }

    pub fn machine(&self) -> &AlarmPolicy {
        &self.machine
    }

    /// The limits for a device, or those of the machine for anything else.
    pub fn of(&self, device_id: Option<&str>) -> &AlarmPolicy {
        device_id
            .and_then(|id| self.devices.get(id))
            .unwrap_or(&self.machine)
    }

    /// The same for the API.
    pub fn into_view(self) -> HostAlarms {
        self.view
    }
}

/// Stands in for whatever cannot be read from the database.
#[derive(Default)]
pub struct LastValid {
    defaults: Mutex<AlarmPolicy>,
    machines: Mutex<HashMap<i64, AlarmPolicy>>,
}

impl MonitorCore {
    /// The limits that a new machine starts with.
    pub fn alarm_defaults(&self) -> Result<AlarmDefaults, StorageError> {
        Ok(self.read_defaults()?.0)
    }

    fn read_defaults(&self) -> Result<(AlarmDefaults, Option<MonitorProblem>), StorageError> {
        let last_valid = &self.last_valid.defaults;
        let mut last_valid = last_valid.lock().unwrap_or_else(|e| e.into_inner());
        let (defaults, unreadable) = self.storage.alarm_defaults(&last_valid)?;
        if unreadable.is_empty() {
            *last_valid = defaults.policy.clone();
            return Ok((defaults, None));
        }
        let message = format!(
            "Some default alert limits cannot be read, so new machines get the last known or \
             built-in ones: {}. Save the defaults again to fix this",
            unreadable.join(", ")
        );
        Ok((defaults, Some(problem("defaults_unreadable", message))))
    }

    /// The limits of every machine by its id, and what of them could not be read.
    pub(crate) fn limits(
        &self,
        nodes: &[NodeRuntime],
    ) -> Result<(HashMap<i64, HostLimits>, Vec<MonitorProblem>), StorageError> {
        let mut problems: Vec<_> = self.read_defaults()?.1.into_iter().collect();
        let mut stored = self.storage.stored_limits()?;
        let last_valid = &self.last_valid.machines;
        let mut last_valid = last_valid.lock().unwrap_or_else(|e| e.into_inner());
        last_valid.retain(|id, _| stored.contains_key(id));
        let mut limits = HashMap::new();
        for node in nodes {
            let (id, host) = (node.config.id, &node.config.name);
            // Deleted since the list was read.
            let Some(stored) = stored.remove(&id) else {
                continue;
            };
            let previous = last_valid.entry(id).or_default();
            let read = AlarmPolicy::from_stored(&stored.policy, previous);
            if read.unreadable.is_empty() {
                *previous = read.policy.clone();
            } else {
                problems.push(problem(
                    "limits_unreadable",
                    format!(
                        "Some alert limits of {host} cannot be read, so their last known or \
                         built-in values apply: {}. Save its limits again to fix this",
                        read.unreadable.join(", ")
                    ),
                ));
            }
            let known = node.rule_devices();
            let revision = stored.revision(&known);
            let mut devices = Vec::new();
            for device in known {
                let (own, unreadable) = own_rules(&stored, &device);
                if !unreadable.is_empty() {
                    problems.push(problem(
                        "limits_unreadable",
                        format!(
                            "Some alert limits of {} on {host} cannot be read, so it follows \
                             its machine there: {}. Save its limits again to fix this",
                            device.name,
                            unreadable.join(", ")
                        ),
                    ));
                }
                devices.push(DeviceAlarms {
                    id: device.id,
                    kind: device.kind,
                    name: device.name,
                    own,
                });
            }
            let view = HostAlarms {
                node_id: id,
                host: host.clone(),
                revision,
                policy: read.policy,
                devices,
            };
            limits.insert(id, HostLimits::new(view));
        }
        Ok((limits, problems))
    }

    /// The limits of every machine, by name.
    pub fn host_alarms(&self) -> Result<Vec<HostAlarms>, StorageError> {
        let nodes = self.storage.list_nodes()?;
        let mut limits = self.limits(&nodes)?.0;
        let ordered = nodes.iter().filter_map(|n| limits.remove(&n.config.id));
        Ok(ordered.map(HostLimits::into_view).collect())
    }

    pub fn update_alarm_defaults(
        &self,
        new: &AlarmDefaults,
    ) -> Result<AlarmDefaults, StorageError> {
        self.storage.set_alarm_defaults(new)?;
        self.alarm_defaults()
    }

    pub fn update_host_alarms(
        &self,
        node_id: i64,
        new: &HostAlarmsUpdate,
    ) -> Result<HostAlarms, StorageError> {
        self.storage.set_host_alarms(node_id, new)?;
        self.poll_soon.notify_one();
        let mut all = self.host_alarms()?.into_iter();
        all.find(|h| h.node_id == node_id)
            .ok_or_else(|| StorageError::NotFound(format!("node id {node_id}")))
    }
}

fn own_rules(stored: &StoredLimits, device: &RuleDevice) -> (DeviceRules, Vec<String>) {
    match stored.devices.get(&device.id) {
        Some(raw) => DeviceRules::from_stored(raw),
        None => Default::default(),
    }
}
