use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const DAY_SEC: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ThresholdPair {
    pub enabled: bool,
    pub warn: f64,
    pub crit: f64,
    /// How long a level must hold before it fires. Warning and critical are timed separately.
    pub for_sec: u64,
}

impl ThresholdPair {
    const fn on(warn: f64, crit: f64, for_sec: u64) -> Self {
        Self {
            enabled: true,
            warn,
            crit,
            for_sec,
        }
    }

    const fn off(self) -> Self {
        Self {
            enabled: false,
            ..self
        }
    }
}

/// Alarm rules. Every field is required here, because a PUT replaces the whole
/// policy. Use [`AlarmPolicy::from_stored`] for policies written by other versions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AlarmPolicy {
    pub cpu_temp: ThresholdPair,
    pub gpu_temp: ThresholdPair,
    pub gpu_hotspot_temp: ThresholdPair,
    pub cpu_usage_pct: ThresholdPair,
    pub cpu_usage_idle: IdleRule,
    pub memory_usage_pct: ThresholdPair,
    pub gpu_usage_high_pct: ThresholdPair,
    pub gpu_usage_idle_enabled: bool,
    pub gpu_usage_idle_below_pct: f64,
    pub gpu_usage_idle_for_sec: u64,
    pub gpu_vram_pct: ThresholdPair,
    /// Reached only when no more than `disk_free_warn_gib` or `disk_free_crit_gib` is free
    /// as well, because a few percent of a large disk are still a lot.
    pub disk_used_pct: ThresholdPair,
    /// 0 for both sizes leaves the decision to the percentage alone.
    pub disk_free_warn_gib: u64,
    pub disk_free_crit_gib: u64,
    pub disk_inodes_pct: ThresholdPair,
    pub disk_not_mounted_enabled: bool,
    pub nvme_temp: ThresholdPair,
    pub offline_enabled: bool,
    pub offline_after_failures: u32,
    pub offline_after_sec: u64,
    pub sensor_error_enabled: bool,
    pub sensor_error_for_sec: u64,
    pub hardware_drop_enabled: bool,
    pub stale_telemetry_enabled: bool,
    pub stale_after_sec: u64,
    pub high_latency_ms: u64,
    pub clock_skew_enabled: bool,
    pub clock_skew_max_sec: u64,
    pub hysteresis_c: f64,
    pub hysteresis_pct: f64,
    /// 0 turns reminders off.
    pub renotify_interval_min: u32,
}

impl Default for AlarmPolicy {
    fn default() -> Self {
        Self {
            cpu_temp: ThresholdPair::on(80.0, 90.0, 120),
            gpu_temp: ThresholdPair::on(80.0, 85.0, 120),
            gpu_hotspot_temp: ThresholdPair::on(95.0, 105.0, 120),
            cpu_usage_pct: ThresholdPair::on(90.0, 98.0, 300),
            cpu_usage_idle: IdleRule {
                enabled: false,
                below_pct: 5.0,
                for_sec: 1800,
            },
            memory_usage_pct: ThresholdPair::on(85.0, 95.0, 120),
            gpu_usage_high_pct: ThresholdPair::on(95.0, 99.0, 600).off(),
            gpu_usage_idle_enabled: false,
            gpu_usage_idle_below_pct: 5.0,
            gpu_usage_idle_for_sec: 1800,
            gpu_vram_pct: ThresholdPair::on(90.0, 98.0, 120),
            disk_used_pct: ThresholdPair::on(90.0, 95.0, 60),
            disk_free_warn_gib: 50,
            disk_free_crit_gib: 20,
            disk_inodes_pct: ThresholdPair::on(90.0, 95.0, 60),
            disk_not_mounted_enabled: true,
            nvme_temp: ThresholdPair::on(70.0, 80.0, 120),
            offline_enabled: true,
            offline_after_failures: 3,
            offline_after_sec: 60,
            sensor_error_enabled: true,
            sensor_error_for_sec: 60,
            hardware_drop_enabled: true,
            stale_telemetry_enabled: true,
            stale_after_sec: 90,
            high_latency_ms: 2500,
            clock_skew_enabled: true,
            clock_skew_max_sec: 300,
            hysteresis_c: 2.0,
            hysteresis_pct: 3.0,
            renotify_interval_min: 60,
        }
    }
}

/// A policy read back from storage, with the fields that could not be understood.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredPolicy {
    pub policy: AlarmPolicy,
    pub unreadable: Vec<String>,
}

impl AlarmPolicy {
    /// Reads a policy written by this or another version.
    ///
    /// A field the stored version did not have takes its default. A field that is
    /// present but unreadable keeps its value from `last_valid` and is reported, so
    /// one bad value cannot quietly undo the operator's other limits.
    pub fn from_stored(raw: &str, last_valid: &AlarmPolicy) -> StoredPolicy {
        let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(raw) else {
            return StoredPolicy {
                policy: last_valid.clone(),
                unreadable: vec!["(entire policy)".into()],
            };
        };
        let defaults = as_object(&AlarmPolicy::default());
        let mut current = as_object(last_valid);
        let mut unreadable = Vec::new();

        for (key, default) in &defaults {
            let candidate = match (stored.get(key), default) {
                (None, _) => default.clone(),
                (Some(Value::Object(fields)), Value::Object(default_fields)) => {
                    let mut merged = default_fields.clone();
                    for name in default_fields.keys() {
                        if let Some(v) = fields.get(name) {
                            merged.insert(name.clone(), v.clone());
                        }
                    }
                    Value::Object(merged)
                }
                (Some(v), _) => v.clone(),
            };
            let previous = current.insert(key.clone(), candidate);
            if serde_json::from_value::<AlarmPolicy>(Value::Object(current.clone())).is_err() {
                if let Some(previous) = previous {
                    current.insert(key.clone(), previous);
                }
                unreadable.push(key.clone());
            }
        }

        StoredPolicy {
            policy: serde_json::from_value(Value::Object(current))
                .expect("every field was checked as it was inserted"),
            unreadable,
        }
    }

    /// Checks ranges and that each warning level is below its critical level.
    pub fn validate(&self) -> Result<(), String> {
        let mut problems = Vec::new();
        let pairs = [
            ("cpu_temp", &self.cpu_temp, TEMP_RANGE),
            ("gpu_temp", &self.gpu_temp, TEMP_RANGE),
            ("gpu_hotspot_temp", &self.gpu_hotspot_temp, TEMP_RANGE),
            ("cpu_usage_pct", &self.cpu_usage_pct, PCT_RANGE),
            ("memory_usage_pct", &self.memory_usage_pct, PCT_RANGE),
            ("gpu_usage_high_pct", &self.gpu_usage_high_pct, PCT_RANGE),
            ("gpu_vram_pct", &self.gpu_vram_pct, PCT_RANGE),
            ("disk_used_pct", &self.disk_used_pct, DISK_PCT_RANGE),
            ("disk_inodes_pct", &self.disk_inodes_pct, DISK_PCT_RANGE),
            ("nvme_temp", &self.nvme_temp, TEMP_RANGE),
        ];
        for (name, pair, range) in pairs {
            check(&mut problems, &format!("{name}.warn"), pair.warn, range);
            check(&mut problems, &format!("{name}.crit"), pair.crit, range);
            if pair.warn >= pair.crit {
                problems.push(format!(
                    "{name}.warn ({}) must be below {name}.crit ({})",
                    pair.warn, pair.crit
                ));
            }
            check(
                &mut problems,
                &format!("{name}.for_sec"),
                pair.for_sec,
                (0, DAY_SEC),
            );
        }
        let p = &mut problems;
        let cpu = &self.cpu_usage_idle;
        check(p, "cpu_usage_idle.below_pct", cpu.below_pct, PCT_RANGE);
        check(p, "cpu_usage_idle.for_sec", cpu.for_sec, IDLE_SEC_RANGE);
        check(
            p,
            "gpu_usage_idle_below_pct",
            self.gpu_usage_idle_below_pct,
            PCT_RANGE,
        );
        check(
            p,
            "gpu_usage_idle_for_sec",
            self.gpu_usage_idle_for_sec,
            IDLE_SEC_RANGE,
        );
        check(
            p,
            "offline_after_failures",
            self.offline_after_failures,
            (1, 1000),
        );
        let (warn, crit) = (self.disk_free_warn_gib, self.disk_free_crit_gib);
        check(p, "disk_free_warn_gib", warn, (0, MAX_GIB));
        if (warn, crit) != (0, 0) && !(0 < crit && crit < warn) {
            p.push(format!(
                "disk_free_crit_gib ({crit}) must be above 0 and below disk_free_warn_gib \
                 ({warn}), or both must be 0"
            ));
        }
        check(p, "offline_after_sec", self.offline_after_sec, (5, DAY_SEC));
        check(
            p,
            "sensor_error_for_sec",
            self.sensor_error_for_sec,
            (0, DAY_SEC),
        );
        check(p, "stale_after_sec", self.stale_after_sec, (5, DAY_SEC));
        check(p, "high_latency_ms", self.high_latency_ms, (1, 60_000));
        check(
            p,
            "clock_skew_max_sec",
            self.clock_skew_max_sec,
            (1, DAY_SEC),
        );
        check(p, "hysteresis_c", self.hysteresis_c, (0.0, 20.0));
        check(p, "hysteresis_pct", self.hysteresis_pct, (0.0, 50.0));
        check(
            p,
            "renotify_interval_min",
            self.renotify_interval_min,
            (0, 10_080),
        );
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }
}

const TEMP_RANGE: (f64, f64) = (0.0, 150.0);
const PCT_RANGE: (f64, f64) = (0.0, 100.0);
/// Leaves room on both sides, so that an alert can always begin and end.
const DISK_PCT_RANGE: (f64, f64) = (1.0, 99.0);
const IDLE_SEC_RANGE: (u64, u64) = (0, 7 * DAY_SEC);
/// One PiB.
const MAX_GIB: u64 = 1 << 20;

fn check<T: PartialOrd + std::fmt::Display>(
    problems: &mut Vec<String>,
    name: &str,
    value: T,
    (min, max): (T, T),
) {
    if !(value >= min && value <= max) {
        problems.push(format!("{name} ({value}) must be between {min} and {max}"));
    }
}

fn as_object<T: Serialize>(value: &T) -> Map<String, Value> {
    match serde_json::to_value(value) {
        Ok(Value::Object(map)) => map,
        _ => unreachable!("policy types serialize to objects"),
    }
}

/// A CPU or GPU that should be busy and is not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IdleRule {
    pub enabled: bool,
    pub below_pct: f64,
    pub for_sec: u64,
}

/// How full a file system may get. See [`AlarmPolicy::disk_used_pct`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiskSpaceRule {
    pub used_pct: ThresholdPair,
    pub free_warn_gib: u64,
    pub free_crit_gib: u64,
}

/// What kind of part of a machine can have rules of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Gpu,
    Filesystem,
    Nvme,
}

/// The rules in which one device differs from its machine. Each replaces a whole rule, so
/// it makes sense by itself. A rule that is absent follows the machine.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceRules {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_temp: Option<ThresholdPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_hotspot_temp: Option<ThresholdPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_usage_high_pct: Option<ThresholdPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_usage_idle: Option<IdleRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_vram_pct: Option<ThresholdPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_space: Option<DiskSpaceRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_inodes_pct: Option<ThresholdPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_not_mounted_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nvme_temp: Option<ThresholdPair>,
}

impl DeviceRules {
    /// Reads rules written by this or another version, and names those that could not be
    /// understood. The device follows its machine there.
    pub fn from_stored(raw: &str) -> (Self, Vec<String>) {
        let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(raw) else {
            return (Self::default(), vec!["(all rules)".into()]);
        };
        let mut readable = Map::new();
        let mut unreadable = Vec::new();
        for (key, value) in stored {
            let one = Map::from_iter([(key.clone(), value.clone())]);
            match serde_json::from_value::<Self>(Value::Object(one)) {
                Ok(_) => {
                    readable.insert(key, value);
                }
                Err(_) => unreadable.push(key),
            }
        }
        let rules = serde_json::from_value(Value::Object(readable));
        (rules.expect("every rule was checked by itself"), unreadable)
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The policy of the machine with these rules in place of its own.
    pub fn applied_to(&self, machine: &AlarmPolicy) -> AlarmPolicy {
        fn replace<T: Clone>(rule: &mut T, own: &Option<T>) {
            if let Some(own) = own {
                *rule = own.clone();
            }
        }
        let mut p = machine.clone();
        replace(&mut p.gpu_temp, &self.gpu_temp);
        replace(&mut p.gpu_hotspot_temp, &self.gpu_hotspot_temp);
        replace(&mut p.gpu_usage_high_pct, &self.gpu_usage_high_pct);
        replace(&mut p.gpu_vram_pct, &self.gpu_vram_pct);
        replace(&mut p.disk_inodes_pct, &self.disk_inodes_pct);
        replace(
            &mut p.disk_not_mounted_enabled,
            &self.disk_not_mounted_enabled,
        );
        replace(&mut p.nvme_temp, &self.nvme_temp);
        if let Some(idle) = &self.gpu_usage_idle {
            p.gpu_usage_idle_enabled = idle.enabled;
            p.gpu_usage_idle_below_pct = idle.below_pct;
            p.gpu_usage_idle_for_sec = idle.for_sec;
        }
        if let Some(space) = &self.disk_space {
            p.disk_used_pct = space.used_pct.clone();
            p.disk_free_warn_gib = space.free_warn_gib;
            p.disk_free_crit_gib = space.free_crit_gib;
        }
        p
    }

    /// Checks the rules like those of a machine, and that they are about this kind of device.
    pub fn validate(&self, kind: DeviceKind) -> Result<(), String> {
        for rule in as_object(self).keys() {
            let about = match rule.split('_').next() {
                Some("gpu") => DeviceKind::Gpu,
                Some("disk") => DeviceKind::Filesystem,
                _ => DeviceKind::Nvme,
            };
            if about != kind {
                return Err(format!("{rule} is not a rule for this kind of device"));
            }
        }
        // The defaults are valid, so whatever is wrong comes from these rules.
        self.applied_to(&AlarmPolicy::default()).validate()
    }
}

/// The limits that a new machine starts with. Changing them changes no other machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AlarmDefaults {
    /// Changes with the limits. Send back the one you read: if somebody else has changed
    /// them since, nothing is stored and the answer is 409.
    pub revision: String,
    pub policy: AlarmPolicy,
}

/// The alert limits of one machine and of its devices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostAlarms {
    pub node_id: i64,
    pub host: String,
    /// See [`HostAlarmsUpdate::revision`].
    pub revision: String,
    pub policy: AlarmPolicy,
    /// Every device that can have rules of its own, also one that is missing now.
    pub devices: Vec<DeviceAlarms>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceAlarms {
    /// As `gpu_id` or `disk` elsewhere.
    pub id: String,
    pub kind: DeviceKind,
    /// As alerts name it, such as `GPU 0 (NVIDIA RTX A5000)` or `/data`.
    pub name: String,
    pub own: DeviceRules,
}

/// New limits for one machine. They replace all it had.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostAlarmsUpdate {
    /// Changes with the limits. Send back the one you read: if somebody else has changed
    /// them since, nothing is stored and the answer is 409.
    pub revision: String,
    pub policy: AlarmPolicy,
    /// Devices with rules of their own. One that is not listed follows the machine.
    #[serde(default)]
    pub devices: Vec<DeviceUpdate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceUpdate {
    pub id: String,
    pub own: DeviceRules,
}
