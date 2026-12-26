use seebeck_protocol::{
    AlarmPolicy, DeviceKind, DeviceRules, DiskSpaceRule, IdleRule, ThresholdPair,
};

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
    // Nobody gets an alert from a rule they have never seen.
    assert!(!p.cpu_usage_idle.enabled);
    assert_eq!(p.cpu_usage_idle.below_pct, 5.0);
    assert_eq!(p.cpu_usage_idle.for_sec, 1800);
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
    let cases: [(&str, Edit); 14] = [
        ("warn above crit", |p| p.cpu_temp.warn = 95.0),
        ("warn equals crit", |p| p.cpu_temp.warn = p.cpu_temp.crit),
        ("temperature out of range", |p| p.gpu_temp.crit = 1000.0),
        ("percentage above 100", |p| p.memory_usage_pct.crit = 150.0),
        ("negative percentage", |p| p.gpu_usage_idle_below_pct = -5.0),
        ("idle above 100", |p| p.cpu_usage_idle.below_pct = 101.0),
        ("idle for more than a week", |p| {
            p.cpu_usage_idle.for_sec = 604_801
        }),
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

/// A rule that differs from every default.
fn own(warn: f64, crit: f64) -> ThresholdPair {
    ThresholdPair {
        enabled: true,
        warn,
        crit,
        for_sec: 7,
    }
}

#[test]
fn a_rule_of_a_device_replaces_the_whole_rule_of_its_machine() {
    let mut machine = AlarmPolicy::default();
    machine.gpu_temp.enabled = false;
    let rules = DeviceRules {
        gpu_temp: Some(own(70.0, 85.0)),
        ..Default::default()
    };
    // A later change of the machine reaches only the other rules.
    machine.gpu_temp.warn = 84.0;
    machine.gpu_vram_pct.warn = 50.0;
    let gpu = rules.applied_to(&machine);
    assert_eq!(gpu.gpu_temp, own(70.0, 85.0));
    assert_eq!(gpu.gpu_vram_pct.warn, 50.0);
    assert_eq!(DeviceRules::default().applied_to(&machine), machine);
    assert!(DeviceRules::default().is_empty() && !rules.is_empty());
}

#[test]
fn every_rule_of_a_device_reaches_its_policy() {
    let machine = AlarmPolicy::default();
    let mut expected = machine.clone();
    expected.gpu_temp = own(1.0, 2.0);
    expected.gpu_hotspot_temp = own(3.0, 4.0);
    expected.gpu_usage_high_pct = own(5.0, 6.0);
    expected.gpu_vram_pct = own(7.0, 8.0);
    expected.gpu_usage_idle_enabled = true;
    expected.gpu_usage_idle_below_pct = 9.0;
    expected.gpu_usage_idle_for_sec = 10;
    expected.disk_used_pct = own(11.0, 12.0);
    expected.disk_free_warn_gib = 14;
    expected.disk_free_crit_gib = 13;
    expected.disk_inodes_pct = own(15.0, 16.0);
    expected.disk_not_mounted_enabled = false;
    expected.nvme_temp = own(17.0, 18.0);
    let rules = DeviceRules {
        gpu_temp: Some(own(1.0, 2.0)),
        gpu_hotspot_temp: Some(own(3.0, 4.0)),
        gpu_usage_high_pct: Some(own(5.0, 6.0)),
        gpu_vram_pct: Some(own(7.0, 8.0)),
        gpu_usage_idle: Some(IdleRule {
            enabled: true,
            below_pct: 9.0,
            for_sec: 10,
        }),
        disk_space: Some(DiskSpaceRule {
            used_pct: own(11.0, 12.0),
            free_warn_gib: 14,
            free_crit_gib: 13,
        }),
        disk_inodes_pct: Some(own(15.0, 16.0)),
        disk_not_mounted_enabled: Some(false),
        nvme_temp: Some(own(17.0, 18.0)),
    };
    assert_eq!(rules.applied_to(&machine), expected);

    // What is stored reads back the same, and an absent rule is not written at all.
    let stored = serde_json::to_string(&rules).unwrap();
    assert_eq!(DeviceRules::from_stored(&stored), (rules, vec![]));
    assert_eq!(
        serde_json::to_string(&DeviceRules::default()).unwrap(),
        "{}"
    );
}

#[test]
fn rules_of_a_device_must_make_sense_and_fit_it() {
    let gpu = DeviceRules {
        gpu_temp: Some(own(70.0, 85.0)),
        ..Default::default()
    };
    assert_eq!(gpu.validate(DeviceKind::Gpu), Ok(()));
    for kind in [DeviceKind::Filesystem, DeviceKind::Nvme] {
        let why = gpu.validate(kind).unwrap_err();
        assert!(why.contains("gpu_temp"), "{why}");
    }
    let nothing = DeviceRules::default();
    assert_eq!(nothing.validate(DeviceKind::Nvme), Ok(()));

    let wrong = DeviceRules {
        gpu_temp: Some(own(90.0, 85.0)),
        ..Default::default()
    };
    let why = wrong.validate(DeviceKind::Gpu).unwrap_err();
    assert!(why.contains("gpu_temp.warn (90)"), "{why}");
    let wrong = DeviceRules {
        disk_space: Some(DiskSpaceRule {
            used_pct: own(80.0, 90.0),
            free_warn_gib: 10,
            free_crit_gib: 20,
        }),
        ..Default::default()
    };
    assert!(wrong.validate(DeviceKind::Filesystem).is_err());
}

#[test]
fn an_unreadable_rule_of_a_device_does_not_take_the_others_with_it() {
    let stored = r#"{"gpu_temp": {"enabled": true, "warn": "hot", "crit": 85, "for_sec": 7},
                     "gpu_vram_pct": {"enabled": true, "warn": 50, "crit": 60, "for_sec": 7},
                     "from_a_later_version": 1}"#;
    let (rules, unreadable) = DeviceRules::from_stored(stored);
    assert_eq!(rules.gpu_temp, None);
    assert_eq!(rules.gpu_vram_pct, Some(own(50.0, 60.0)));
    assert_eq!(unreadable, ["from_a_later_version", "gpu_temp"]);
    let (rules, unreadable) = DeviceRules::from_stored("{not json");
    assert!(rules.is_empty());
    assert_eq!(unreadable, ["(all rules)"]);
}

#[test]
fn a_misspelled_rule_is_an_error() {
    assert!(serde_json::from_str::<DeviceRules>(r#"{"gpu_tmp": null}"#).is_err());
}
