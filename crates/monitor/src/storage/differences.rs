//! How versions 1 to 4 of the schema kept the limits of a machine: as differences from one
//! policy for all, such as `{"cpu_temp": {"warn": 60.0}}`. Only the upgrade needs this.

use seebeck_protocol::AlarmPolicy;
use serde_json::{Map, Value};

/// The changes that turn `all` into `host`, or nothing if there are none.
pub fn difference(all: &AlarmPolicy, host: &AlarmPolicy) -> Option<String> {
    let base = fields(all);
    let mut changes = Map::new();
    for (key, value) in fields(host) {
        match (&base[&key], value) {
            (old, new) if *old == new => {}
            (Value::Object(old), Value::Object(mut new)) => {
                new.retain(|k, v| old.get(k) != Some(v));
                changes.insert(key, Value::Object(new));
            }
            (_, new) => {
                changes.insert(key, new);
            }
        }
    }
    (!changes.is_empty()).then(|| Value::Object(changes).to_string())
}

/// `all` with these differences. An error for anything that is no field of the policy.
pub fn apply(all: &AlarmPolicy, stored: &str) -> serde_json::Result<AlarmPolicy> {
    let mut merged = fields(all);
    for (key, value) in serde_json::from_str::<Map<String, Value>>(stored)? {
        match (merged.get_mut(&key), value) {
            (Some(Value::Object(base)), Value::Object(changes)) => base.extend(changes),
            (_, value) => {
                merged.insert(key, value);
            }
        }
    }
    serde_json::from_value(Value::Object(merged))
}

fn fields(policy: &AlarmPolicy) -> Map<String, Value> {
    match serde_json::to_value(policy) {
        Ok(Value::Object(fields)) => fields,
        _ => unreachable!("a policy is an object"),
    }
}
