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

    /// This policy with one host's differences applied.
    pub fn with_override(&self, ov: &AlarmPolicyOverride) -> AlarmPolicy {
        let mut merged = as_object(self);
        for (key, value) in as_object(ov) {
            match (merged.get_mut(&key), value) {
                (Some(Value::Object(base)), Value::Object(changes)) => base.extend(changes),
                (_, value) => {
                    merged.insert(key, value);
                }
            }
        }
        serde_json::from_value(Value::Object(merged))
            .expect("an override has the same field types as the policy")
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
            (0, 7 * DAY_SEC),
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

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThresholdOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warn: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crit: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub for_sec: Option<u64>,
}

macro_rules! policy_override {
    ($($field:ident: $ty:ty),* $(,)?) => {
        /// One host's differences from the fleet-wide policy. Anything omitted follows it.
        #[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
        #[serde(default, deny_unknown_fields)]
        pub struct AlarmPolicyOverride {
            $(#[serde(skip_serializing_if = "Option::is_none")]
            pub $field: Option<$ty>,)*
        }
    };
}

policy_override! {
    cpu_temp: ThresholdOverride,
    gpu_temp: ThresholdOverride,
    gpu_hotspot_temp: ThresholdOverride,
    cpu_usage_pct: ThresholdOverride,
    memory_usage_pct: ThresholdOverride,
    gpu_usage_high_pct: ThresholdOverride,
    gpu_usage_idle_enabled: bool,
    gpu_usage_idle_below_pct: f64,
    gpu_usage_idle_for_sec: u64,
    gpu_vram_pct: ThresholdOverride,
    disk_used_pct: ThresholdOverride,
    disk_free_warn_gib: u64,
    disk_free_crit_gib: u64,
    disk_inodes_pct: ThresholdOverride,
    disk_not_mounted_enabled: bool,
    nvme_temp: ThresholdOverride,
    offline_enabled: bool,
    offline_after_failures: u32,
    offline_after_sec: u64,
    sensor_error_enabled: bool,
    sensor_error_for_sec: u64,
    hardware_drop_enabled: bool,
    stale_telemetry_enabled: bool,
    stale_after_sec: u64,
    high_latency_ms: u64,
    clock_skew_enabled: bool,
    clock_skew_max_sec: u64,
    hysteresis_c: f64,
    hysteresis_pct: f64,
    renotify_interval_min: u32,
}

impl AlarmPolicyOverride {
    /// The changes that turn `fleet` into `host`.
    pub fn difference(fleet: &AlarmPolicy, host: &AlarmPolicy) -> Self {
        let base = as_object(fleet);
        let mut changes = Map::new();
        for (key, value) in as_object(host) {
            match (base.get(&key), value) {
                (Some(old), new) if *old == new => {}
                (Some(Value::Object(old)), Value::Object(new)) => {
                    let changed: Map<String, Value> = new
                        .into_iter()
                        .filter(|(k, v)| old.get(k) != Some(v))
                        .collect();
                    changes.insert(key, Value::Object(changed));
                }
                (_, new) => {
                    changes.insert(key, new);
                }
            }
        }
        serde_json::from_value(Value::Object(changes))
            .expect("an override has the same field types as the policy")
    }

    pub fn is_empty(&self) -> bool {
        as_object(self).is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostAlarmOverride {
    pub host: String,
    pub overrides: AlarmPolicyOverride,
    /// The fleet-wide policy with these differences applied.
    pub effective: AlarmPolicy,
}
