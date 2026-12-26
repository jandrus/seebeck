//! Alert limits of each machine and device: the upgrade to them, where they come from, and
//! what they do.

use axum::http::{Method, StatusCode};
use rusqlite::Connection;
use seebeck_protocol::{
    AlertConditionKind as Kind, AlertResolution::*, AlertSeverity::*, DeviceKind, DeviceRules,
    DeviceUpdate, DiskSpaceRule, IdleRule,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use super::access::signed_in;
use super::disk_alerts::sized;
use super::disks::{drive, filesystem, with, with_drives};
use super::*;
use crate::fleet::ReadScope;
use crate::storage::StorageError;

const V4: &str = include_str!("fixtures/v4.sql");
/// What the monitor that wrote the database above used for each machine.
const V4_LIMITS: &str = include_str!("fixtures/v4-limits.json");

fn database(sql: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.db");
    Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    (dir, path)
}

fn text(db: &Connection, sql: &str) -> Vec<String> {
    let mut query = db.prepare(sql).unwrap();
    let rows = query.query_map([], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn version(path: &Path) -> i64 {
    let db = Connection::open(path).unwrap();
    db.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

fn pair(warn: f64, crit: f64) -> ThresholdPair {
    ThresholdPair {
        enabled: true,
        warn,
        crit,
        for_sec: 0,
    }
}

fn gpu_temp(warn: f64, crit: f64) -> DeviceRules {
    DeviceRules {
        gpu_temp: Some(pair(warn, crit)),
        ..Default::default()
    }
}

/// Gives one device these rules, and leaves those of the others as they are.
fn own(b: &Bench, host: &str, id: &str, own: DeviceRules) -> Result<HostAlarms, StorageError> {
    b.limit(host, |u| {
        u.devices.retain(|d| d.id != id);
        u.devices.push(DeviceUpdate { id: id.into(), own });
    })
}

fn device(b: &Bench, host: &str, id: &str) -> Option<DeviceAlarms> {
    let mut devices = b.limits(host).devices.into_iter();
    devices.find(|d| d.id == id)
}

// ---------- The upgrade ----------

#[tokio::test]
async fn an_upgrade_leaves_every_limit_as_it_was() {
    let (_dir, path) = database(V4);
    let b = Bench::on(Storage::open(&path).unwrap());
    let mut before: HashMap<String, Value> = serde_json::from_str(V4_LIMITS).unwrap();
    for policy in before.values_mut() {
        // This rule came later. It must not report anything before somebody turns it on.
        let off = json!({ "enabled": false, "below_pct": 5.0, "for_sec": 1800 });
        assert_eq!(policy["cpu_usage_idle"], Value::Null);
        policy["cpu_usage_idle"] = off;
    }
    let before: HashMap<String, AlarmPolicy> = serde_json::from_value(json!(before)).unwrap();
    assert_eq!(before.len(), 6);
    for (host, policy) in &before {
        assert_eq!(&b.limits(host).policy, policy, "{host}");
    }
    assert_eq!(before["atlas"].gpu_temp.warn, 70.0);
    assert!(!before["nimbus"].offline_enabled);
    assert_eq!(b.core.alarm_defaults().unwrap().policy, before["birch"]);
    assert_eq!(b.core.problems().unwrap(), []);
    drop(b);
    assert_eq!(version(&path), 5);
}

#[tokio::test]
async fn an_upgrade_keeps_alerts_and_sends_nothing_by_itself() {
    let (_dir, path) = database(V4);
    let db = Connection::open(&path).unwrap();
    let everything = |db: &Connection| {
        [
            "alerts",
            "announcements",
            "notifications",
            "silences",
            "users",
            "disks",
        ]
        .map(|table| {
            let names = text(
                db,
                &format!("SELECT name FROM pragma_table_info('{table}')"),
            );
            let row = format!("SELECT json_array({}) FROM {table}", names.join(", "));
            text(db, &row)
        })
    };
    let before = everything(&db);
    let storage = Storage::open(&path).unwrap();
    assert_eq!(everything(&db), before);
    assert_eq!(before[0].len(), 3);

    // The alerts go on, and only the one nobody has heard of is sent.
    let b = Bench::on(storage);
    b.poll().await;
    let sent = b.deliver().await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("birch"), "{sent:?}");
}

#[test]
fn every_earlier_database_gets_limits_for_each_machine() {
    for (from, sql, host, cpu) in [
        (1, include_str!("fixtures/v1.sql"), "rig-01", (55.0, 150.0)),
        (2, include_str!("fixtures/v2.sql"), "rig-01", (80.0, 90.0)),
        (3, include_str!("fixtures/v3.sql"), "rig-01", (80.0, 97.0)),
        (4, V4, "ember", (77.0, 90.0)),
    ] {
        let (dir, path) = database(sql);
        let b = Bench::on(Storage::open(&path).unwrap());
        let found = b.limits(host).policy.cpu_temp;
        assert_eq!((found.warn, found.crit), cpu, "from {from}");
        let backup = dir.path().join(format!("monitor.db.v{from}-backup"));
        assert_eq!(version(&backup), from);
        let private = std::os::unix::fs::PermissionsExt::mode;
        let mode = private(&std::fs::metadata(&backup).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn a_backup_is_made_anew_for_every_upgrade() {
    let (dir, path) = database(V4);
    let backup = dir.path().join("monitor.db.v4-backup");
    std::fs::write(&backup, "from an earlier attempt").unwrap();
    drop(Storage::open(&path).unwrap());
    let db = Connection::open(&backup).unwrap();
    assert_eq!(text(&db, "SELECT name FROM nodes").len(), 6);
    assert_eq!(
        text(&db, "SELECT override_json FROM node_overrides").len(),
        4
    );
}

#[test]
fn an_upgrade_that_cannot_make_a_backup_goes_on() {
    let (dir, path) = database(V4);
    // Nothing can be written here, as on a disk that is full.
    let part = dir.path().join("monitor.db.v4-backup.part");
    std::fs::create_dir(&part).unwrap();
    let b = Bench::on(Storage::open(&path).unwrap());
    assert_eq!(b.limits("atlas").policy.gpu_temp.warn, 70.0);
    assert!(!dir.path().join("monitor.db.v4-backup").exists());
}

#[test]
fn an_administration_command_does_not_upgrade_under_a_running_monitor() {
    let (_dir, path) = database(V4);
    let monitor = crate::serve::lock_database(&path).unwrap();
    let refused = crate::serve::open_beside_monitor(&path).err().unwrap();
    assert!(
        refused.contains("systemctl restart seebeck-monitor"),
        "{refused}"
    );
    assert_eq!(version(&path), 4, "nothing was changed");
    drop(monitor);
    crate::serve::open_beside_monitor(&path).unwrap();
    assert_eq!(version(&path), 5);
    // Without an upgrade the monitor may keep running.
    let _monitor = crate::serve::lock_database(&path).unwrap();
    crate::serve::open_beside_monitor(&path).unwrap();
}

// ---------- Where limits come from ----------

#[test]
fn a_new_machine_gets_a_copy_of_the_defaults() {
    let b = Bench::new();
    b.add("old");
    let mut defaults = b.core.alarm_defaults().unwrap();
    defaults.policy.cpu_temp.warn = 66.0;
    let saved = b.core.update_alarm_defaults(&defaults).unwrap();
    assert_eq!(saved.policy, defaults.policy);
    assert_ne!(saved.revision, defaults.revision);
    assert_eq!(saved, b.core.alarm_defaults().unwrap());

    b.add("new");
    let warn = |host| b.limits(host).policy.cpu_temp.warn;
    assert_eq!(warn("new"), 66.0);
    assert_eq!(warn("old"), AlarmPolicy::default().cpu_temp.warn);
}

#[tokio::test]
async fn limits_stay_with_their_machine_and_go_with_it() {
    let b = Bench::new();
    let id = b.add("rig-01");
    b.run("rig-01", 10, |_| {}).await;
    b.limit("rig-01", |u| u.policy.cpu_temp.warn = 61.0)
        .unwrap();
    own(&b, "rig-01", "GPU-0", gpu_temp(50.0, 60.0)).unwrap();
    let mut moved = node("rig-01");
    (moved.name, moved.enabled) = ("lab-01".into(), false);
    b.core.update_node(id, &moved).unwrap();
    assert_eq!(b.limits("lab-01").policy.cpu_temp.warn, 61.0);
    assert!(!device(&b, "lab-01", "GPU-0").unwrap().own.is_empty());

    b.core.delete_node(id).unwrap();
    b.add("lab-01");
    b.run("rig-01", 10, |_| {}).await;
    assert_eq!(
        b.limits("lab-01").policy,
        b.core.alarm_defaults().unwrap().policy
    );
    assert_eq!(b.core.storage.count("device_alarms"), 0);
}

#[test]
fn a_late_save_does_not_overwrite_a_newer_one() {
    let b = Bench::new();
    let id = b.add("rig-01");
    let seen = b.limits("rig-01");
    b.limit("rig-01", |u| u.policy.cpu_temp.warn = 61.0)
        .unwrap();
    let late = HostAlarmsUpdate {
        revision: seen.revision,
        policy: seen.policy,
        devices: vec![],
    };
    let e = b.core.update_host_alarms(id, &late).unwrap_err();
    assert!(matches!(e, StorageError::Conflict(_)), "{e}");
    assert_eq!(b.limits("rig-01").policy.cpu_temp.warn, 61.0);

    let old = b.core.alarm_defaults().unwrap();
    let mut new = old.clone();
    new.policy.cpu_temp.warn = 62.0;
    b.core.update_alarm_defaults(&new).unwrap();
    let e = b.core.update_alarm_defaults(&old).unwrap_err();
    assert!(matches!(e, StorageError::Conflict(_)), "{e}");
}

#[test]
fn a_rule_from_a_later_version_starts_with_its_built_in_limit() {
    let b = Bench::new();
    b.policy(|p| p.nvme_temp.warn = 44.0);
    b.add("rig-01");
    b.core
        .storage
        .execute("UPDATE nodes SET alarms_json = json_remove(alarms_json, '$.nvme_temp')");
    let built_in = AlarmPolicy::default().nvme_temp;
    assert_eq!(b.limits("rig-01").policy.nvme_temp, built_in);
    assert_eq!(b.core.problems().unwrap(), []);
}

// ---------- Limits that cannot be read ----------

#[tokio::test]
async fn an_unreadable_limit_affects_only_itself_and_names_its_machine() {
    let b = Bench::new();
    for host in ["rig-01", "rig-02"] {
        b.add(host);
        b.limit(host, |u| {
            u.policy.cpu_temp = pair(60.0, 90.0);
            u.policy.gpu_temp.warn = 71.0;
        })
        .unwrap();
        b.run(host, 10, |_| {}).await;
    }
    b.core.storage.execute(
        r#"UPDATE nodes SET alarms_json = json_set(alarms_json, '$.gpu_temp.warn', 'SECRET')
           WHERE name = 'rig-01'"#,
    );
    let policy = b.limits("rig-01").policy;
    assert_eq!((policy.cpu_temp.warn, policy.gpu_temp.warn), (60.0, 71.0));
    let problems = b.core.problems().unwrap();
    let [problem] = &problems[..] else {
        panic!("{problems:?}")
    };
    assert_eq!(problem.code, "limits_unreadable");
    let message = &problem.message;
    assert!(
        message.contains("rig-01") && message.contains("gpu_temp"),
        "{message}"
    );
    assert!(!message.contains("SECRET"), "{message}");

    // Saving puts it right.
    b.limit("rig-01", |u| u.policy.gpu_temp.warn = 72.0)
        .unwrap();
    assert_eq!(b.core.problems().unwrap(), []);
}

#[test]
fn a_machine_that_was_stored_without_limits_shows_up() {
    let b = Bench::new();
    b.core.storage.execute(
        "INSERT INTO nodes (name, url, created_at, updated_at) VALUES ('x', 'http://x', '', '')",
    );
    assert_eq!(b.limits("x").policy, AlarmPolicy::default());
    assert_eq!(b.core.problems().unwrap()[0].code, "limits_unreadable");
}

#[tokio::test]
async fn unreadable_rules_of_a_device_stop_nothing() {
    let b = quick().await;
    own(&b, "rig-01", "GPU-0", gpu_temp(50.0, 60.0)).unwrap();
    b.core
        .storage
        .execute("UPDATE device_alarms SET rules_json = '{SECRET'");
    let hot = |s: &mut NodeSnapshot| s.gpus[0].temp_c = Some(85.0);
    assert_eq!(
        b.run("rig-01", 10, hot).await,
        [Change::Fired(Kind::GpuTemp, Warning)]
    );
    let problems = b.core.problems().unwrap();
    assert_eq!(problems.len(), 1);
    let message = &problems[0].message;
    assert!(
        message.contains("rig-01") && message.contains("GPU 0"),
        "{message}"
    );
    assert!(!message.contains("SECRET"), "{message}");
}

// ---------- One device apart from its machine ----------

/// A bench with one machine that has two GPUs, 80/90 °C and no waiting.
async fn quick() -> Bench {
    let b = Bench::with_telegram();
    b.policy(|p| {
        p.gpu_temp = pair(80.0, 90.0);
        p.hysteresis_c = 3.0;
        p.disk_used_pct.for_sec = 0;
        p.nvme_temp.for_sec = 0;
        p.offline_after_failures = 1;
    });
    b.add("rig-01");
    b.run("rig-01", 10, |_| {}).await;
    b
}

fn both(temp: f64) -> impl Fn(&mut NodeSnapshot) {
    move |s| {
        for g in &mut s.gpus {
            (g.model, g.temp_c) = ("RTX A5000".into(), Some(temp));
        }
    }
}

#[tokio::test]
async fn one_of_two_equal_cards_can_have_its_own_limit() {
    let b = quick().await;
    own(&b, "rig-01", "GPU-1", gpu_temp(70.0, 75.0)).unwrap();
    assert_eq!(
        b.run("rig-01", 10, both(72.0)).await,
        [Change::Fired(Kind::GpuTemp, Warning)]
    );
    let alert = &b.firing()[0];
    assert_eq!(alert.device_id.as_deref(), Some("GPU-1"));
    assert_eq!(alert.threshold, Some(70.0));
    assert!(b.deliver().await[0].contains("70"));
    // The machine changes, and only the card that follows it notices.
    b.limit("rig-01", |u| u.policy.gpu_temp = pair(71.0, 90.0))
        .unwrap();
    b.run("rig-01", 10, both(72.0)).await;
    assert_eq!(b.firing().len(), 2);
}

#[tokio::test]
async fn a_rule_can_be_off_for_one_card() {
    let b = quick().await;
    b.run("rig-01", 10, both(85.0)).await;
    assert_eq!(b.firing().len(), 2);
    b.deliver().await;
    let mut off = gpu_temp(80.0, 90.0);
    off.gpu_temp.as_mut().unwrap().enabled = false;
    own(&b, "rig-01", "GPU-0", off).unwrap();
    // Also while the machine does not answer.
    b.fail("rig-01");
    let changes = b.cycle().await;
    assert!(
        changes.contains(&Change::Closed(Kind::GpuTemp, RuleDisabled)),
        "{changes:?}"
    );
    let hot: Vec<_> = b
        .firing()
        .into_iter()
        .filter(|a| a.kind == Kind::GpuTemp)
        .collect();
    assert_eq!(hot.len(), 1);
    assert_eq!(hot[0].device_id.as_deref(), Some("GPU-1"));
    let sent = b.deliver().await;
    assert!(sent.iter().all(|m| !m.contains("GPU")), "{sent:?}");
}

#[tokio::test]
async fn every_kind_of_rule_can_belong_to_a_device() {
    let b = quick().await;
    let full = |s: &mut NodeSnapshot| {
        for g in &mut s.gpus {
            (g.util_pct, g.vram_pct, g.hotspot_temp_c) = (Some(50.0), Some(50.0), Some(50.0));
        }
        with(vec![filesystem("/a", 60.0), filesystem("/b", 60.0)])(s);
        with_drives(vec![drive("nvme0", 50.0), drive("nvme1", 50.0)])(s);
    };
    b.run("rig-01", 10, full).await;
    assert_eq!(b.firing(), []);
    let low = || Some(pair(10.0, 99.0));
    own(
        &b,
        "rig-01",
        "GPU-1",
        DeviceRules {
            gpu_hotspot_temp: low(),
            gpu_usage_high_pct: low(),
            gpu_vram_pct: low(),
            gpu_usage_idle: Some(IdleRule {
                enabled: true,
                below_pct: 55.0,
                for_sec: 0,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    own(
        &b,
        "rig-01",
        "fs-/a",
        DeviceRules {
            disk_space: Some(DiskSpaceRule {
                used_pct: pair(10.0, 99.0),
                free_warn_gib: 900,
                free_crit_gib: 1,
            }),
            disk_inodes_pct: Some(pair(5.0, 99.0)),
            ..Default::default()
        },
    )
    .unwrap();
    own(
        &b,
        "rig-01",
        "nvme-nvme1",
        DeviceRules {
            nvme_temp: low(),
            ..Default::default()
        },
    )
    .unwrap();
    b.run("rig-01", 10, full).await;
    let mut found: Vec<_> = b
        .firing()
        .iter()
        .map(|a| (a.kind.as_str(), a.device_id.clone().unwrap()))
        .collect();
    found.sort();
    let expected = [
        ("disk_inodes", "fs-/a"),
        ("disk_space", "fs-/a"),
        ("gpu_hotspot_temp", "GPU-1"),
        ("gpu_usage_high", "GPU-1"),
        ("gpu_usage_idle", "GPU-1"),
        ("gpu_vram_usage", "GPU-1"),
        ("nvme_temp", "nvme-nvme1"),
    ];
    assert_eq!(found, expected.map(|(kind, id)| (kind, id.to_string())));
}

#[tokio::test]
async fn a_disk_that_may_be_unmounted_can_say_so() {
    let b = quick().await;
    let mounted = with(vec![filesystem("/a", 10.0), filesystem("/b", 10.0)]);
    b.run("rig-01", 10, mounted).await;
    let quiet = DeviceRules {
        disk_not_mounted_enabled: Some(false),
        ..Default::default()
    };
    own(&b, "rig-01", "fs-/a", quiet).unwrap();
    b.run("rig-01", 200, with(vec![])).await;
    let ids: Vec<_> = b
        .firing()
        .into_iter()
        .map(|a| a.device_id.unwrap())
        .collect();
    assert_eq!(ids, ["fs-/b"]);
}

// ---------- When a limit changes ----------

#[tokio::test]
async fn raising_a_limit_ends_the_alert_that_it_no_longer_covers() {
    let b = quick().await;
    let warn = async |limit: f64, temp: f64| {
        b.limit("rig-01", |u| u.policy.gpu_temp.warn = limit)
            .unwrap();
        b.run("rig-01", 10, |s| s.gpus[0].temp_c = Some(temp)).await
    };
    b.run("rig-01", 10, |s| s.gpus[0].temp_c = Some(84.0)).await;
    assert_eq!(
        warn(85.0, 84.0).await,
        [Change::Closed(Kind::GpuTemp, Recovered)]
    );
    // The margin holds an alert at an unchanged limit, but not at a slightly higher one.
    assert_eq!(
        warn(80.0, 81.0).await,
        [Change::Fired(Kind::GpuTemp, Warning)]
    );
    assert_eq!(warn(80.0, 79.0).await, []);
    assert_eq!(
        warn(80.5, 79.0).await,
        [Change::Closed(Kind::GpuTemp, Recovered)]
    );
}

#[tokio::test]
async fn raising_both_limits_ends_a_critical_alert() {
    let b = quick().await;
    b.run("rig-01", 10, |s| s.gpus[0].temp_c = Some(92.0)).await;
    assert_eq!(b.firing()[0].severity, Critical);
    b.limit("rig-01", |u| u.policy.gpu_temp = pair(93.0, 97.0))
        .unwrap();
    b.run("rig-01", 10, |s| s.gpus[0].temp_c = Some(92.0)).await;
    assert_eq!(b.firing(), []);
}

/// The web page says beforehand what a change does to an alert. `web/test/limits.test.ts`
/// goes through the same cases, so that it never promises anything else.
#[tokio::test]
async fn the_engine_decides_as_the_web_page_expects() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("fixtures/levels.json")).unwrap();
    assert!(cases.len() > 10);
    for case in cases {
        let b = quick().await;
        let rule = case["rule"].as_str().unwrap();
        for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
            let limits = |name: &str| step["limits"][name].as_f64();
            let number = |name: &str| step[name].as_f64().unwrap_or_default();
            b.limit("rig-01", |u| {
                let p = &mut u.policy;
                p.hysteresis_c = 2.0;
                let enabled = step["limits"]["enabled"] != false;
                let level = |rule: &mut ThresholdPair| {
                    let (warn, crit) = (limits("warn").unwrap(), limits("crit").unwrap());
                    *rule = ThresholdPair {
                        enabled,
                        ..pair(warn, crit)
                    };
                };
                match rule {
                    "cpu_temp" => level(&mut p.cpu_temp),
                    "gpu_temp" => level(&mut p.gpu_temp),
                    "cpu_usage_pct" => level(&mut p.cpu_usage_pct),
                    "disk_inodes_pct" => level(&mut p.disk_inodes_pct),
                    "disk_space" => {
                        level(&mut p.disk_used_pct);
                        p.disk_free_warn_gib = limits("free_warn").unwrap() as u64;
                        p.disk_free_crit_gib = limits("free_crit").unwrap() as u64;
                    }
                    "gpu_usage_idle" => {
                        p.gpu_usage_idle_enabled = enabled;
                        p.gpu_usage_idle_below_pct = limits("below").unwrap();
                        p.gpu_usage_idle_for_sec = 0;
                    }
                    "cpu_usage_idle" => {
                        p.cpu_usage_idle = IdleRule {
                            enabled,
                            below_pct: limits("below").unwrap(),
                            for_sec: 0,
                        };
                    }
                    other => panic!("{other} is not known here"),
                }
            })
            .unwrap();
            let value = number("value");
            b.run("rig-01", 10, |s| {
                match rule {
                    "cpu_temp" => s.cpu.temp_c = Some(value),
                    "gpu_temp" => s.gpus[0].temp_c = Some(value),
                    "cpu_usage_pct" | "cpu_usage_idle" => s.cpu.usage_pct = Some(value),
                    "gpu_usage_idle" => s.gpus[0].util_pct = Some(value),
                    "disk_inodes_pct" => with(vec![Filesystem {
                        inodes_used_pct: Some(value),
                        ..filesystem("/data", 10.0)
                    }])(s),
                    _ => with(vec![sized(number("size_gib"), number("free_gib"))])(s),
                };
            })
            .await;
            let firing = b.firing();
            let levels: Vec<_> = firing.iter().map(|a| json!(a.severity)).collect();
            let expected = step["level"].is_string().then(|| step["level"].clone());
            assert_eq!(
                levels,
                Vec::from_iter(expected),
                "{}, step {i}",
                case["what"]
            );
        }
    }
}

#[tokio::test]
async fn an_idle_cpu_is_reported_once_it_did_nothing_for_long_enough() {
    let b = quick().await;
    let idle = |s: &mut NodeSnapshot| s.cpu.usage_pct = Some(1.0);
    let busy = |s: &mut NodeSnapshot| s.cpu.usage_pct = Some(30.0);
    assert_eq!(b.run("rig-01", 3600, idle).await, [], "off at first");

    b.limit("rig-01", |u| {
        u.policy.cpu_usage_idle.enabled = true;
        u.policy.cpu_usage_idle.for_sec = 60;
    })
    .unwrap();
    assert_eq!(b.run("rig-01", 50, idle).await, []);
    // A short job starts the time again.
    assert_eq!(b.run("rig-01", 10, busy).await, []);
    assert_eq!(b.run("rig-01", 60, idle).await, []);
    assert_eq!(
        b.run("rig-01", 10, idle).await,
        [Change::Fired(Kind::CpuUsageIdle, Warning)]
    );
    assert!(b.firing()[0].message.starts_with("CPU on rig-01 is idle"));

    let unknown = |s: &mut NodeSnapshot| s.cpu.usage_pct = None;
    assert_eq!(b.run("rig-01", 60, unknown).await, [], "no reading");
    assert_eq!(b.firing().len(), 1);
    assert_eq!(
        b.run("rig-01", 10, busy).await,
        [Change::Closed(Kind::CpuUsageIdle, Recovered)]
    );
}

#[tokio::test]
async fn a_rule_that_was_off_starts_to_wait_from_zero() {
    let b = quick().await;
    let enabled = |on: bool| {
        b.limit("rig-01", |u| {
            u.policy.gpu_temp.for_sec = 30;
            u.policy.gpu_temp.enabled = on;
        })
        .unwrap();
    };
    enabled(true);
    let hot = |s: &mut NodeSnapshot| s.gpus[0].temp_c = Some(85.0);
    assert_eq!(b.run("rig-01", 30, hot).await, []);
    enabled(false);
    assert_eq!(b.run("rig-01", 10, hot).await, []);
    enabled(true);
    assert_eq!(b.run("rig-01", 30, hot).await, []);
    assert_eq!(
        b.run("rig-01", 10, hot).await,
        [Change::Fired(Kind::GpuTemp, Warning)]
    );
}

#[tokio::test]
async fn an_alert_at_a_very_low_limit_can_end() {
    let b = quick().await;
    b.limit("rig-01", |u| {
        u.policy.hysteresis_pct = 5.0;
        u.policy.gpu_vram_pct = pair(2.0, 90.0);
    })
    .unwrap();
    let vram = |pct: f64| {
        move |s: &mut NodeSnapshot| {
            (s.gpus[0].vram_pct, s.gpus[1].vram_pct) = (Some(pct), Some(0.0));
        }
    };
    for (pct, alerts) in [(2.5, 1), (1.1, 1), (0.5, 0)] {
        b.run("rig-01", 10, vram(pct)).await;
        assert_eq!(b.firing().len(), alerts, "{pct} %");
    }
}

// ---------- Which device it is ----------

#[tokio::test]
async fn a_machine_lists_the_devices_that_can_have_rules() {
    let b = quick().await;
    b.run("rig-01", 10, |s| {
        s.gpus[1].uuid = None;
        s.gpus[1].pci_bus_id = None;
        let stick = Filesystem {
            removable: true,
            ..filesystem("/stick", 10.0)
        };
        with(vec![filesystem("/b", 10.0), filesystem("/a", 10.0), stick])(s);
        with_drives(vec![drive("nvme0", 40.0)])(s);
    })
    .await;
    // One disk and one card are missing now.
    b.run("rig-01", 10, |s| {
        s.gpus.truncate(1);
        with(vec![filesystem("/a", 10.0)])(s);
    })
    .await;
    let devices = b.limits("rig-01").devices;
    let listed: Vec<_> = devices.iter().map(|d| (d.kind, &*d.id, &*d.name)).collect();
    assert_eq!(
        listed,
        [
            (DeviceKind::Gpu, "GPU-0", "GPU 0 (Card 0)"),
            (DeviceKind::Gpu, "GPU-1", "Card 1"),
            (DeviceKind::Filesystem, "fs-/a", "/a"),
            (DeviceKind::Filesystem, "fs-/b", "/b"),
            (DeviceKind::Nvme, "nvme-nvme0", "nvme0 (Fast SSD)"),
        ]
    );
}

#[tokio::test]
async fn rules_stay_with_a_card_that_moves() {
    let b = quick().await;
    own(&b, "rig-01", "GPU-1", gpu_temp(50.0, 60.0)).unwrap();
    b.run("rig-01", 10, |s| {
        s.gpus.reverse();
        (s.gpus[0].index, s.gpus[1].index) = (0, 1);
        s.gpus[0].temp_c = Some(55.0);
    })
    .await;
    assert_eq!(b.firing()[0].device.as_deref(), Some("GPU 0 (Card 1)"));
}

#[tokio::test]
async fn rules_follow_a_card_that_gets_its_real_id_late() {
    let b = Bench::new();
    b.add("rig-01");
    let nameless = |s: &mut NodeSnapshot| s.gpus[0].uuid = None;
    b.run("rig-01", 10, nameless).await;
    let id = "pci:0000:01:00.0";
    own(&b, "rig-01", id, gpu_temp(50.0, 60.0)).unwrap();
    b.run("rig-01", 10, |_| {}).await;
    assert_eq!(device(&b, "rig-01", id), None);
    let found = device(&b, "rig-01", "GPU-0").unwrap();
    assert_eq!(found.own, gpu_temp(50.0, 60.0));
}

#[tokio::test]
async fn a_card_keeps_its_rules_when_its_real_id_already_has_some() {
    let b = quick().await;
    own(&b, "rig-01", "GPU-0", gpu_temp(50.0, 60.0)).unwrap();
    b.core.storage.execute(
        r#"INSERT INTO device_alarms VALUES (1, 'pci:0000:01:00.0', '{}');
           UPDATE nodes SET baseline_gpus_json = json_insert(baseline_gpus_json, '$[#]',
               json('{"id": "pci:0000:01:00.0", "model": "x"}'))"#,
    );
    b.run("rig-01", 10, |_| {}).await;
    assert_eq!(
        device(&b, "rig-01", "GPU-0").unwrap().own,
        gpu_temp(50.0, 60.0)
    );
}

#[tokio::test]
async fn accepting_hardware_loses_no_rules() {
    let b = quick().await;
    let id = b.core.storage.list_nodes().unwrap()[0].config.id;
    let disks = || with(vec![filesystem("/a", 10.0)]);
    b.run("rig-01", 10, disks()).await;
    own(&b, "rig-01", "GPU-0", gpu_temp(50.0, 60.0)).unwrap();
    own(&b, "rig-01", "GPU-1", gpu_temp(51.0, 61.0)).unwrap();
    let quiet = DeviceRules {
        disk_not_mounted_enabled: Some(false),
        ..Default::default()
    };
    own(&b, "rig-01", "fs-/a", quiet.clone()).unwrap();

    // One card is out, and the other one could not give its id at that moment.
    b.run("rig-01", 10, |s| {
        s.gpus.truncate(1);
        s.gpus[0].uuid = None;
        with(vec![])(s);
    })
    .await;
    b.core.reset_node_baseline(id).unwrap();
    assert_eq!(
        device(&b, "rig-01", "GPU-0").unwrap().own,
        gpu_temp(50.0, 60.0)
    );
    assert_eq!(device(&b, "rig-01", "GPU-1"), None);
    assert_eq!(device(&b, "rig-01", "fs-/a"), None);
    // Changing the machine meanwhile does not touch the rules that are not shown.
    b.limit("rig-01", |u| u.policy.cpu_temp.warn = 61.0)
        .unwrap();

    b.run("rig-01", 10, disks()).await;
    assert_eq!(
        device(&b, "rig-01", "GPU-1").unwrap().own,
        gpu_temp(51.0, 61.0)
    );
    assert_eq!(device(&b, "rig-01", "fs-/a").unwrap().own, quiet);
}

#[tokio::test]
async fn rules_that_fit_no_device_are_refused() {
    let b = quick().await;
    b.run("rig-01", 10, |s| {
        s.gpus[1].uuid = None;
        s.gpus[1].pci_bus_id = None;
    })
    .await;
    let before = b.limits("rig-01");
    let e = own(&b, "rig-01", "GPU-9", gpu_temp(50.0, 60.0)).unwrap_err();
    assert!(
        matches!(&e, StorageError::NotFound(m) if m.contains("GPU-9")),
        "{e}"
    );
    let e = own(&b, "rig-01", "index:1", gpu_temp(50.0, 60.0)).unwrap_err();
    assert!(
        matches!(&e, StorageError::Validation(m) if m.contains("UUID")),
        "{e}"
    );
    let e = own(&b, "rig-01", "GPU-0", gpu_temp(60.0, 50.0)).unwrap_err();
    assert!(
        matches!(&e, StorageError::Validation(m) if m.contains("GPU 0")),
        "{e}"
    );
    let drive_rule = DeviceRules {
        nvme_temp: Some(pair(50.0, 60.0)),
        ..Default::default()
    };
    let e = own(&b, "rig-01", "GPU-0", drive_rule).unwrap_err();
    assert!(matches!(e, StorageError::Validation(_)), "{e}");
    let e = b
        .limit("rig-01", |u| {
            u.devices = vec![
                DeviceUpdate {
                    id: "GPU-0".into(),
                    own: gpu_temp(50.0, 60.0),
                },
                DeviceUpdate {
                    id: "GPU-0".into(),
                    own: gpu_temp(51.0, 60.0),
                },
            ];
        })
        .unwrap_err();
    assert!(matches!(e, StorageError::Validation(_)), "{e}");
    assert_eq!(b.limits("rig-01"), before);
}

// ---------- The API ----------

#[tokio::test]
async fn limits_are_read_and_changed_over_the_api() {
    let b = quick().await;
    let web = signed_in(&b, "v", UserRole::Viewer, &["manage_alarms"]).await;
    let settings = web.get("/api/v1/settings").await.json();
    let limits = &settings["host_alarms"][0];
    assert_eq!(limits["host"], "rig-01");
    assert_eq!(
        web.get("/api/v1/hosts/rig-01").await.json()["alarms"],
        *limits
    );
    assert_eq!(
        web.get("/api/v1/gpus").await.json()["gpus"][1]["gpu_id"],
        "GPU-1"
    );

    let path = "/api/v1/nodes/1/alarms";
    let update = |revision: &Value| {
        json!({ "revision": revision, "policy": limits["policy"],
                "devices": [{ "id": "GPU-1", "own": gpu_temp(50.0, 60.0) }] })
    };
    let saved = web.put(path, update(&limits["revision"])).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    let saved = saved.json();
    assert_eq!(saved["devices"][1]["own"]["gpu_temp"]["warn"], 50.0);
    assert_eq!(saved["devices"][0]["own"], json!({}));
    let late = web.put(path, update(&limits["revision"])).await;
    assert_eq!(late.status, StatusCode::CONFLICT);
    let nobody = web
        .put("/api/v1/nodes/9/alarms", update(&saved["revision"]))
        .await;
    assert_eq!(nobody.status, StatusCode::NOT_FOUND);
    let mut wrong = update(&saved["revision"]);
    wrong["policy"]["cpu_temp"]["warn"] = 200.0.into();
    assert_eq!(web.put(path, wrong).await.status, StatusCode::BAD_REQUEST);

    let mut defaults = settings["alarms"].clone();
    defaults["policy"]["cpu_temp"]["warn"] = 66.0.into();
    let answer = web.put("/api/v1/settings/alarms", defaults.clone()).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text);
    let late = web.put("/api/v1/settings/alarms", defaults).await;
    assert_eq!(late.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn limits_can_be_managed_without_seeing_the_dashboard() {
    let b = quick().await;
    let web = signed_in(&b, "v", UserRole::Viewer, &["manage_alarms"]).await;
    b.core
        .storage
        .execute("UPDATE users SET can_view_dashboard = 0");
    assert_eq!(
        web.get("/api/v1/hosts/rig-01").await.status,
        StatusCode::FORBIDDEN
    );
    let settings = web.get("/api/v1/settings").await;
    let shown = &settings.json()["host_alarms"][0];
    assert_eq!(shown["devices"][0]["name"], "GPU 0 (Card 0)");
    let update = json!({ "revision": shown["revision"], "policy": shown["policy"], "devices": [] });
    let answer = web
        .send(Method::PUT, "/api/v1/nodes/1/alarms", Some(update), &[])
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text);
}

#[tokio::test]
async fn limits_are_shown_only_to_those_who_may_change_them() {
    let b = quick().await;
    let hidden = b.core.inspect_host("rig-01", ReadScope::of(None)).unwrap();
    assert_eq!(hidden.alarms, None);
    let shown = b.core.inspect_host("rig-01", ReadScope::LOCAL).unwrap();
    assert_eq!(shown.alarms, Some(b.limits("rig-01")));
}
