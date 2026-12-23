use seebeck_protocol::{AlarmPolicy, AlarmPolicyOverride, ThresholdOverride};

const V0_1_0_POLICY: &str = include_str!("fixtures/alarm_policy_v0.1.0.json");

#[test]
fn a_policy_stored_by_v0_1_0_loads_without_losing_custom_limits() {
    let loaded = AlarmPolicy::from_stored(V0_1_0_POLICY, &AlarmPolicy::default());
    assert_eq!(loaded.unreadable, Vec::<String>::new());
    assert_eq!(loaded.policy.cpu_temp.warn, 60.0);
    assert_eq!(loaded.policy.offline_after_failures, 5);
    // Added after v0.1.0, so it takes the default.
    assert_eq!(
        loaded.policy.clock_skew_max_sec,
        AlarmPolicy::default().clock_skew_max_sec
    );
    let p = loaded.policy;
    assert_eq!((p.disk_used_pct.warn, p.disk_used_pct.crit), (90.0, 95.0));
    assert_eq!((p.disk_free_warn_gib, p.disk_free_crit_gib), (50, 20));
    assert_eq!((p.nvme_temp.warn, p.nvme_temp.crit), (70.0, 80.0));
    assert!(p.disk_not_mounted_enabled);
}

#[test]
fn free_space_limits_are_both_off_or_in_order() {
    let valid = |warn, crit| {
        let mut p = AlarmPolicy::default();
        (p.disk_free_warn_gib, p.disk_free_crit_gib) = (warn, crit);
        p.validate().is_ok()
    };
    assert!(valid(50, 20) && valid(0, 0) && valid(1_048_576, 1));
    for (warn, crit) in [(20, 50), (20, 20), (50, 0), (0, 20), (1_048_577, 1)] {
        assert!(!valid(warn, crit), "{warn} and {crit}");
    }
}

#[test]
fn an_unreadable_field_keeps_the_last_valid_value_and_is_reported() {
    let mut last_valid = AlarmPolicy::default();
    last_valid.cpu_temp.warn = 60.0;
    let mut stored: serde_json::Value = serde_json::from_str(V0_1_0_POLICY).unwrap();
    stored["cpu_temp"]["warn"] = "sixty".into();
    stored["memory_usage_pct"]["warn"] = 70.0.into();

    let loaded = AlarmPolicy::from_stored(&stored.to_string(), &last_valid);
    assert_eq!(loaded.unreadable, vec!["cpu_temp".to_string()]);
    assert_eq!(loaded.policy.cpu_temp.warn, 60.0, "last valid value kept");
    assert_eq!(
        loaded.policy.memory_usage_pct.warn, 70.0,
        "others still apply"
    );
}

#[test]
fn a_policy_that_is_not_json_is_reported_as_a_whole() {
    let loaded = AlarmPolicy::from_stored("{not json", &AlarmPolicy::default());
    assert_eq!(loaded.policy, AlarmPolicy::default());
    assert_eq!(loaded.unreadable, vec!["(entire policy)".to_string()]);
}

#[test]
fn a_partial_policy_is_rejected_by_the_api_type() {
    // PUT replaces the policy, so silently defaulting omitted fields would reset them.
    assert!(
        serde_json::from_str::<AlarmPolicy>(
            r#"{"cpu_temp":{"enabled":true,"warn":70,"crit":80,"for_sec":1}}"#
        )
        .is_err()
    );
}

#[test]
fn nonsensical_policies_are_rejected() {
    type Edit = fn(&mut AlarmPolicy);
    let cases: [(&str, Edit); 12] = [
        ("warn above crit", |p| p.cpu_temp.warn = 95.0),
        ("warn equals crit", |p| p.cpu_temp.warn = p.cpu_temp.crit),
        ("temperature out of range", |p| p.gpu_temp.crit = 1000.0),
        ("percentage above 100", |p| p.memory_usage_pct.crit = 150.0),
        ("negative percentage", |p| p.gpu_usage_idle_below_pct = -5.0),
        ("huge hysteresis", |p| p.hysteresis_c = 500.0),
        ("zero failures means offline", |p| {
            p.offline_after_failures = 0
        }),
        ("zero stale limit", |p| p.stale_after_sec = 0),
        ("timer longer than a day", |p| p.cpu_temp.for_sec = 90_000),
        ("disk limit nothing can stay below", |p| {
            p.disk_used_pct.warn = 0.5
        }),
        ("disk limit that is reached too late", |p| {
            p.disk_used_pct.crit = 99.5
        }),
        ("inode limit above 99", |p| p.disk_inodes_pct.crit = 100.0),
    ];
    for (name, edit) in cases {
        let mut p = AlarmPolicy::default();
        edit(&mut p);
        assert!(p.validate().is_err(), "{name} was accepted");
    }
    assert_eq!(AlarmPolicy::default().validate(), Ok(()));
}

#[test]
fn an_override_changes_only_what_it_names() {
    let mut fleet = AlarmPolicy::default();
    let ov = AlarmPolicyOverride {
        cpu_temp: Some(ThresholdOverride {
            warn: Some(60.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    // A later fleet-wide change still reaches the host.
    fleet.cpu_temp.crit = 88.0;
    fleet.renotify_interval_min = 15;

    let effective = fleet.with_override(&ov);
    assert_eq!(effective.cpu_temp.warn, 60.0);
    assert_eq!(effective.cpu_temp.crit, 88.0);
    assert_eq!(effective.renotify_interval_min, 15);
}

#[test]
fn a_full_policy_converts_to_its_differences_and_back() {
    let fleet = AlarmPolicy::default();
    let mut host = fleet.clone();
    host.cpu_temp.warn = 60.0;
    host.offline_enabled = false;

    let ov = AlarmPolicyOverride::difference(&fleet, &host);
    assert_eq!(
        serde_json::to_value(&ov).unwrap(),
        serde_json::json!({ "cpu_temp": { "warn": 60.0 }, "offline_enabled": false })
    );
    assert_eq!(fleet.with_override(&ov), host);
    assert!(AlarmPolicyOverride::difference(&fleet, &fleet).is_empty());
}

#[test]
fn a_misspelled_override_field_is_an_error() {
    assert!(serde_json::from_str::<AlarmPolicyOverride>(r#"{"cpu_tmp":{"warn":60}}"#).is_err());
}

#[test]
fn every_policy_field_can_be_overridden() {
    let keys = |v: serde_json::Value| {
        let mut k: Vec<String> = v["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(schemars::schema_for!(AlarmPolicy).to_value()),
        keys(schemars::schema_for!(AlarmPolicyOverride).to_value())
    );
}
