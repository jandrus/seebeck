//! When disks cause alerts, and when they do not.

use seebeck_protocol::{
    AlertConditionKind as Kind, AlertResolution::*, AlertSeverity, AlertSeverity::*,
    CreateSilenceRequest,
};

use super::disks::{drive, drives, filesystem, filesystems, with, with_drives};
use super::*;
use crate::fleet::ReadScope;

const GIB: f64 = (1u64 << 30) as f64;

/// A bench with one host, and limits that act at once.
fn quick() -> Bench {
    let b = Bench::with_telegram();
    b.policy(|p| {
        p.disk_used_pct.for_sec = 0;
        p.disk_inodes_pct.for_sec = 0;
        p.nvme_temp.for_sec = 0;
        p.sensor_error_for_sec = 0;
    });
    b.add("rig-01");
    b
}

/// A disk at /data of this size with so much free, both in GiB.
fn sized(size: f64, free: f64) -> Filesystem {
    let used = size - free;
    Filesystem {
        total_bytes: Some((size * GIB) as u64),
        used_bytes: Some((used * GIB) as u64),
        free_bytes: Some((free * GIB) as u64),
        used_pct: Some(100.0 * used / size),
        ..filesystem("/data", 0.0)
    }
}

fn data(used_pct: f64) -> Vec<Filesystem> {
    vec![filesystem("/data", used_pct)]
}

fn severities(b: &Bench) -> Vec<(Kind, AlertSeverity)> {
    let firing = b.firing();
    let mut all: Vec<_> = firing.iter().map(|a| (a.kind, a.severity)).collect();
    all.sort_by_key(|(kind, _)| kind.as_str());
    all
}

// ---------- Limits ----------

#[tokio::test]
async fn the_limits_fit_small_and_large_disks() {
    for (size, warn, crit) in [
        (500.0 / 1024.0, 50.0 / 1024.0, 25.0 / 1024.0),
        (100.0, 10.0, 5.0),
        (1024.0, 50.0, 20.0),
        (20.0 * 1024.0, 50.0, 20.0),
    ] {
        for (free, expected) in [
            (warn * 1.02, None),
            (warn * 0.98, Some(Warning)),
            (crit * 1.02, Some(Warning)),
            (crit * 0.98, Some(Critical)),
            (0.0, Some(Critical)),
        ] {
            let b = quick();
            b.run("rig-01", 10, with(vec![sized(size, free)])).await;
            let found = b.firing().first().map(|a| a.severity);
            assert_eq!(found, expected, "{free} GiB free of {size} GiB");
        }
    }
}

#[tokio::test]
async fn without_the_free_space_part_the_percentage_decides() {
    let b = quick();
    let large = || with(vec![sized(20.0 * 1024.0, 1800.0)]);
    assert_eq!(b.run("rig-01", 10, large()).await, []);
    b.policy(|p| (p.disk_free_warn_gib, p.disk_free_crit_gib) = (0, 0));
    let changes = b.run("rig-01", 10, large()).await;
    assert_eq!(changes, [Change::Fired(Kind::DiskSpace, Warning)]);
}

#[tokio::test]
async fn an_alert_can_end_at_any_limit() {
    let b = quick();
    b.policy(|p| {
        (p.disk_free_warn_gib, p.disk_free_crit_gib) = (0, 0);
        (p.disk_used_pct.warn, p.disk_used_pct.crit) = (98.0, 99.0);
        p.hysteresis_pct = 3.0;
    });
    // The margins shrink to one point below the warning and half a point below critical.
    for (used, expected) in [
        (99.0, Some(Critical)),
        (98.6, Some(Critical)),
        (98.4, Some(Warning)),
        (97.1, Some(Warning)),
        (96.9, None),
    ] {
        b.run("rig-01", 10, with(data(used))).await;
        let found = b.firing().first().map(|a| a.severity);
        assert_eq!(found, expected, "{used} %");
    }
    b.policy(|p| (p.disk_used_pct.warn, p.disk_used_pct.crit) = (2.0, 4.0));
    for (used, expected) in [(2.0, Some(Warning)), (1.1, Some(Warning)), (0.9, None)] {
        b.run("rig-01", 10, with(data(used))).await;
        let found = b.firing().first().map(|a| a.severity);
        assert_eq!(found, expected, "{used} %");
    }
    // A large disk has its limit just below 100 %, and still gets free again.
    b.policy(|p| {
        (p.disk_used_pct.warn, p.disk_used_pct.crit) = (90.0, 95.0);
        (p.disk_free_warn_gib, p.disk_free_crit_gib) = (50, 20);
    });
    let large = |free: f64| with(vec![sized(20.0 * 1024.0, free)]);
    b.run("rig-01", 10, large(49.0)).await;
    assert_eq!(b.run("rig-01", 10, large(70.0)).await, []);
    let changes = b.run("rig-01", 10, large(80.0)).await;
    assert_eq!(changes, [Change::Closed(Kind::DiskSpace, Recovered)]);
}

#[tokio::test]
async fn full_inode_tables_and_hot_drives_are_noticed() {
    let b = quick();
    let mut full = filesystem("/data", 10.0);
    full.inodes_used_pct = Some(96.0);
    b.run("rig-01", 10, |s| {
        with(vec![full.clone()])(s);
        with_drives(vec![drive("nvme0", 71.0), drive("nvme1", 69.0)])(s);
    })
    .await;
    assert_eq!(
        severities(&b),
        [(Kind::DiskInodes, Critical), (Kind::NvmeTemp, Warning)]
    );
    let alerts = b.firing();
    let of = |kind| alerts.iter().find(|a| a.kind == kind).unwrap();
    assert_eq!(
        of(Kind::NvmeTemp).message,
        "NVMe nvme0 (Fast SSD) on rig-01 temperature is 71.0°C (threshold 70.0°C)"
    );
    assert_eq!(
        of(Kind::DiskInodes).message,
        "Inode use of disk /data on rig-01 is 96.0% (threshold 95.0%)"
    );
    // A file system without inodes, and a drive that says nothing, are fine.
    let b = quick();
    let none = Filesystem {
        inodes_used_pct: None,
        ..filesystem("/efi", 10.0)
    };
    let changes = b.run("rig-01", 60, |s| {
        with(vec![none.clone()])(s);
        with_drives(vec![drive("nvme0", 0.0).without_readings()])(s);
    });
    assert_eq!(changes.await, []);
}

// ---------- One reading counts once ----------

/// The time of the scan that a node has at `now`, with one every `every` seconds.
fn scan_time(now: Timestamp, every: i64) -> Timestamp {
    Timestamp::from_second(now.as_second() / every * every).unwrap()
}

#[tokio::test]
async fn one_hot_reading_that_is_sent_for_minutes_raises_nothing() {
    let b = quick();
    b.policy(|p| p.nvme_temp.for_sec = 120);
    let at = b.core.now();
    let hot = |s: &mut NodeSnapshot| s.nvme = drives(at, vec![drive("nvme0", 95.0)]);
    assert_eq!(b.run("rig-01", 300, hot).await, []);
}

#[tokio::test]
async fn a_drive_that_stays_hot_raises_an_alert_however_seldom_it_is_read() {
    let b = quick();
    b.policy(|p| {
        p.nvme_temp.for_sec = 120;
        // Everything else would be stale after half a minute.
        p.stale_after_sec = 5;
    });
    let hot = |s: &mut NodeSnapshot| {
        s.nvme = drives(scan_time(s.collected_at, 60), vec![drive("nvme0", 95.0)]);
        s.nvme.as_mut().unwrap().interval_sec = 60;
    };
    assert_eq!(b.run("rig-01", 110, hot).await, []);
    let changes = b.run("rig-01", 70, hot).await;
    assert_eq!(changes, [Change::Fired(Kind::NvmeTemp, Critical)]);
    // Between two scans the alert is not without data.
    for _ in 0..12 {
        b.run("rig-01", 10, hot).await;
        assert!(!b.firing()[0].no_data);
    }
}

#[tokio::test]
async fn a_new_look_at_the_disks_does_not_count_a_hot_cpu_twice() {
    let b = quick();
    b.policy(|p| p.cpu_temp.for_sec = 20);
    let at = b.core.now();
    let changes = b.run("rig-01", 60, |s| {
        with_drives(vec![drive("nvme0", 95.0)])(s);
        s.collected_at = at;
        s.cpu.temp_c = Some(99.0);
        s.gpus.clear();
    });
    assert_eq!(changes.await, [Change::Fired(Kind::NvmeTemp, Critical)]);
}

// ---------- Missing data ----------

#[tokio::test]
async fn lists_that_are_missing_or_stuck_neither_raise_nor_end_anything() {
    let b = quick();
    let full = |s: &mut NodeSnapshot| {
        with(vec![filesystem("/data", 99.0), filesystem("/", 50.0)])(s);
        with_drives(vec![drive("nvme0", 90.0), drive("nvme1", 40.0)])(s);
    };
    b.run("rig-01", 10, full).await;
    let open = [(Kind::DiskSpace, Critical), (Kind::NvmeTemp, Critical)];
    assert_eq!(severities(&b), open);

    let stuck = |s: &mut NodeSnapshot| {
        full(s);
        let (f, n) = (s.filesystems.as_mut().unwrap(), s.nvme.as_mut().unwrap());
        (f.complete, n.complete) = (false, false);
        f.items = f
            .items
            .drain(..)
            .map(Filesystem::without_readings)
            .collect();
        n.items = n.items.drain(..).map(NvmeDrive::without_readings).collect();
    };
    let nothing_listed = |s: &mut NodeSnapshot| {
        s.filesystems = filesystems(s.collected_at, vec![]);
        s.nvme = drives(s.collected_at, vec![]);
        s.filesystems.as_mut().unwrap().complete = false;
        s.nvme.as_mut().unwrap().complete = false;
    };
    assert_eq!(b.run("rig-01", 300, stuck).await, []);
    assert_eq!(b.run("rig-01", 300, nothing_listed).await, []);
    // An older node, or one that has just started.
    assert_eq!(b.run("rig-01", 300, |_| {}).await, []);
    assert_eq!(severities(&b), open);
    assert!(b.firing().iter().all(|a| a.no_data));

    let changes = b.run("rig-01", 10, |s| {
        with(vec![filesystem("/data", 50.0), filesystem("/", 50.0)])(s);
        with_drives(vec![drive("nvme0", 40.0), drive("nvme1", 40.0)])(s);
    });
    assert_eq!(changes.await.len(), 2);
    assert_eq!(severities(&b), []);
}

#[tokio::test]
async fn a_disk_that_cannot_be_read_does_not_silence_the_others() {
    let b = quick();
    let run = async |used: f64| {
        let list = |s: &mut NodeSnapshot| {
            with(data(used))(s);
            s.filesystems.as_mut().unwrap().complete = false;
        };
        b.run("rig-01", 10, list).await
    };
    b.run(
        "rig-01",
        10,
        with(vec![filesystem("/", 50.0), data(50.0).remove(0)]),
    )
    .await;
    for _ in 0..30 {
        assert_eq!(run(50.0).await, [], "/ is not listed, but may be there");
    }
    assert_eq!(run(99.0).await, [Change::Fired(Kind::DiskSpace, Critical)]);
    assert_eq!(
        run(50.0).await,
        [Change::Closed(Kind::DiskSpace, Recovered)]
    );
    assert_eq!(run(99.0).await, [Change::Fired(Kind::DiskSpace, Critical)]);
}

// ---------- Disks that are gone ----------

/// What the button on the web page says, and where it is.
const BUTTON: &str = "choose Accept hardware for this host under Settings → Hosts";

#[tokio::test]
async fn a_drive_that_disappears_is_missing_hardware() {
    let b = quick();
    let both = || with_drives(vec![drive("nvme0", 40.0), drive("nvme1", 40.0)]);
    let one = || with_drives(vec![drive("nvme0", 40.0)]);
    b.run("rig-01", 10, both()).await;
    assert_eq!(b.run("rig-01", 60, one()).await, []);
    assert_eq!(
        b.run("rig-01", 10, one()).await,
        [Change::Fired(Kind::HardwareDropped, Critical)]
    );
    let alert = &b.firing()[0];
    assert_eq!(alert.device.as_deref(), Some("nvme1 (Fast SSD)"));
    assert!(
        alert
            .message
            .starts_with("NVMe nvme1 (Fast SSD) is missing from rig-01.")
    );
    assert!(alert.message.contains(BUTTON), "{}", alert.message);
    assert_eq!(
        b.run("rig-01", 10, both()).await,
        [Change::Closed(Kind::HardwareDropped, Recovered)]
    );
    // It is there, and only cannot say how warm it is.
    let silent = || {
        with_drives(vec![
            drive("nvme0", 40.0),
            drive("nvme1", 40.0).without_readings(),
        ])
    };
    assert_eq!(b.run("rig-01", 120, silent()).await, []);
}

#[tokio::test]
async fn a_disk_that_is_no_longer_mounted_is_reported() {
    let b = quick();
    let root = || filesystem("/", 50.0);
    let both = || with(vec![root(), filesystem("/data", 50.0)]);
    b.run("rig-01", 10, both()).await;
    assert_eq!(b.run("rig-01", 120, with(vec![root()])).await, []);
    assert_eq!(
        b.run("rig-01", 10, with(vec![root()])).await,
        [Change::Fired(Kind::DiskNotMounted, Warning)]
    );
    let message = &b.firing()[0].message;
    assert!(
        message.starts_with("Disk /data on rig-01 is not mounted."),
        "{message}"
    );
    assert!(message.contains(BUTTON), "{message}");
    assert_eq!(
        b.run("rig-01", 10, both()).await,
        [Change::Closed(Kind::DiskNotMounted, Recovered)]
    );

    // It can be switched off.
    b.run("rig-01", 130, with(vec![root()])).await;
    b.policy(|p| p.disk_not_mounted_enabled = false);
    assert_eq!(
        b.run("rig-01", 10, with(vec![root()])).await,
        [Change::Closed(Kind::DiskNotMounted, RuleDisabled)]
    );
}

#[tokio::test]
async fn an_unmounted_disk_keeps_its_other_alert_until_it_is_accepted() {
    let b = quick();
    let id = b.core.storage.list_nodes().unwrap()[0].config.id;
    let root = || with(vec![filesystem("/", 50.0)]);
    b.run(
        "rig-01",
        10,
        with(vec![filesystem("/", 50.0), data(99.0).remove(0)]),
    )
    .await;
    b.run("rig-01", 150, root()).await;
    let open = [(Kind::DiskNotMounted, Warning), (Kind::DiskSpace, Critical)];
    assert_eq!(severities(&b), open);
    b.deliver().await;

    b.core.reset_node_baseline(id).unwrap();
    // At the next chance, even while the host does not answer.
    b.fail("rig-01");
    let changes = b.cycle().await;
    assert_eq!(changes.len(), 2);
    assert!(changes.contains(&Change::Closed(Kind::DiskSpace, DeviceRemoved)));
    assert!(changes.contains(&Change::Closed(Kind::DiskNotMounted, DeviceRemoved)));
    assert_eq!(b.deliver().await, Vec::<String>::new(), "without a message");
}

#[tokio::test]
async fn a_reformatted_disk_ends_the_alerts_of_the_old_one() {
    let b = quick();
    b.run("rig-01", 10, with(data(99.0))).await;
    let new = Filesystem {
        id: "fs-new".into(),
        ..filesystem("/data", 10.0)
    };
    assert_eq!(
        b.run("rig-01", 10, with(vec![new.clone()])).await,
        [Change::Closed(Kind::DiskSpace, DeviceRemoved)]
    );
    assert_eq!(b.run("rig-01", 200, with(vec![new])).await, []);
}

#[tokio::test]
async fn nothing_is_said_about_a_disk_with_something_unknown_in_its_place() {
    let b = quick();
    b.run("rig-01", 10, with(data(50.0))).await;
    let other = |change: fn(&mut Filesystem)| {
        let mut f = Filesystem {
            id: "fs-other".into(),
            ..filesystem("/data", 99.0)
        };
        change(&mut f);
        with(vec![f])
    };
    assert_eq!(
        b.run("rig-01", 200, other(|f| f.removable = true)).await,
        []
    );
    assert_eq!(
        b.run("rig-01", 200, other(|f| f.temporary_id = true)).await,
        []
    );
    // And an alert that is open already does not end by it.
    b.run("rig-01", 130, with(vec![])).await;
    assert_eq!(severities(&b), [(Kind::DiskNotMounted, Warning)]);
    assert_eq!(
        b.run("rig-01", 200, other(|f| f.read_only = true)).await,
        []
    );
    assert_eq!(severities(&b), [(Kind::DiskNotMounted, Warning)]);
}

#[tokio::test]
async fn only_disks_that_should_stay_cause_alerts() {
    let b = quick();
    let cases: [fn(&mut Filesystem); 3] = [
        |f| f.removable = true,
        |f| f.read_only = true,
        |f| f.temporary_id = true,
    ];
    for change in cases {
        let mut f = filesystem("/data", 99.0);
        change(&mut f);
        assert_eq!(b.run("rig-01", 30, with(vec![f])).await, []);
        assert_eq!(b.run("rig-01", 200, with(vec![])).await, []);
    }
    // ext4 makes itself read-only after errors. That is no reason to go quiet.
    b.run("rig-01", 10, with(data(99.0))).await;
    let mut read_only = filesystem("/data", 99.0);
    read_only.read_only = true;
    assert_eq!(
        b.run("rig-01", 200, with(vec![read_only.clone()])).await,
        []
    );
    assert!(!b.firing()[0].no_data);
    read_only.used_pct = Some(50.0);
    assert_eq!(
        b.run("rig-01", 10, with(vec![read_only])).await,
        [Change::Closed(Kind::DiskSpace, Recovered)]
    );
}

#[tokio::test]
async fn disk_alerts_survive_a_restart_of_the_monitor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let gone = |s: &mut NodeSnapshot| {
        with(vec![filesystem("/", 99.0)])(s);
        with_drives(vec![])(s);
    };
    let b = Bench::on(Storage::open(&path).unwrap());
    b.add("rig-01");
    b.run("rig-01", 10, |s| {
        with(vec![filesystem("/", 99.0), filesystem("/data", 50.0)])(s);
        with_drives(vec![drive("nvme0", 40.0)])(s);
    })
    .await;
    b.run("rig-01", 200, gone).await;
    let ids = |b: &Bench| b.firing().iter().map(|a| a.id).collect::<Vec<_>>();
    let before = ids(&b);
    assert_eq!(before.len(), 3);

    let again = Bench::on(Storage::open(&path).unwrap());
    again.clock.advance(300);
    assert_eq!(again.run("rig-01", 10, |_| {}).await, []);
    assert_eq!(again.run("rig-01", 200, gone).await, []);
    assert_eq!(ids(&again), before);
}

// ---------- Errors ----------

fn disk_error(component: &str, code: &str, device: Option<&str>) -> SensorError {
    SensorError {
        component: component.into(),
        code: code.into(),
        device: device.map(Into::into),
        message: "Input/output error".into(),
    }
}

#[tokio::test]
async fn errors_of_a_disk_follow_the_scan_that_found_them() {
    let b = quick();
    b.policy(|p| p.sensor_error_for_sec = 60);
    let start = b.core.now();
    let failing = |at: Timestamp| {
        move |s: &mut NodeSnapshot| {
            s.filesystems = filesystems(at, vec![filesystem("/", 50.0)]);
            s.sensor_errors = vec![
                disk_error("filesystems", "filesystem_read_error", Some("/a")),
                disk_error("filesystems", "filesystem_read_error", Some("/b")),
            ];
        }
    };
    assert_eq!(b.run("rig-01", 200, failing(start)).await, [], "seen once");
    let lasting = |s: &mut NodeSnapshot| failing(scan_time(s.collected_at, 30))(s);
    let changes = b.run("rig-01", 120, lasting).await;
    assert_eq!(changes, vec![Change::Fired(Kind::SensorError, Warning); 2]);

    // Neither an older node nor a look at the drives says that it is over.
    assert_eq!(b.run("rig-01", 30, |_| {}).await, []);
    assert_eq!(b.run("rig-01", 30, with_drives(vec![])).await, []);
    let changes = b.run("rig-01", 10, with(vec![filesystem("/", 50.0)])).await;
    assert_eq!(
        changes,
        vec![Change::Closed(Kind::SensorError, Recovered); 2]
    );
}

#[tokio::test]
async fn single_disk_errors_do_not_add_up() {
    let b = quick();
    b.policy(|p| p.sensor_error_for_sec = 60);
    let ok = || with(vec![filesystem("/", 50.0)]);
    let failing = |s: &mut NodeSnapshot| {
        ok()(s);
        s.sensor_errors = vec![disk_error("filesystems", "filesystem_read_error", None)];
    };
    for _ in 0..6 {
        assert_eq!(b.run("rig-01", 30, failing).await, []);
        assert_eq!(b.run("rig-01", 10, ok()).await, []);
    }
}

#[tokio::test]
async fn a_disk_that_does_not_answer_is_noticed_without_a_new_scan() {
    let b = quick();
    let at = b.core.now();
    let ok = |s: &mut NodeSnapshot| s.filesystems = filesystems(at, vec![filesystem("/", 50.0)]);
    let stalled = |s: &mut NodeSnapshot| {
        ok(s);
        s.sensor_errors = vec![disk_error("filesystems", "collector_stalled", None)];
    };
    b.run("rig-01", 10, ok).await;
    let changes = b.run("rig-01", 10, stalled).await;
    assert_eq!(changes, [Change::Fired(Kind::SensorError, Warning)]);
    let changes = b.run("rig-01", 10, ok).await;
    assert_eq!(changes, [Change::Closed(Kind::SensorError, Recovered)]);
}

// ---------- Messages ----------

#[tokio::test]
async fn messages_say_how_much_is_left_even_with_a_very_long_path() {
    let b = quick();
    b.enable_email(true);
    b.run("rig-01", 10, with(vec![sized(930.5, 41.2)])).await;
    let message = "Disk /data on rig-01 has 41.2 GiB free of 930.5 GiB and is 95.6% full \
                   (threshold 94.6% full)";
    assert_eq!(b.firing()[0].message, message);
    let sent = b.deliver().await.remove(0).replace('\u{a0}', " ");
    assert!(sent.contains("41.2 GiB free of 930.5 GiB"), "{sent}");
    // From the alert to the history of its disk.
    let summary = b.core.fleet_summary(ReadScope::LOCAL).unwrap();
    assert_eq!(summary.anomalies[0].device_id.as_deref(), Some("fs-/data"));

    let long = format!("/srv/{}/<b>end", "very-long-name/".repeat(300));
    let small = Filesystem {
        id: "fs-long".into(),
        path: long.clone(),
        path_key: "long".into(),
        ..sized(0.5, 0.01)
    };
    b.deliver_email().await;
    // Emails are a minute apart.
    b.run("rig-01", 60, with(vec![small, sized(930.5, 41.2)]))
        .await;
    let sent = b.deliver().await.remove(0).replace('\u{a0}', " ");
    let mail = b.deliver_email().await.remove(0).body;
    for text in [&sent, &mail] {
        assert!(text.contains("10.2 MiB free of 512.0 MiB"), "{text}");
        assert!(text.contains("/srv/very-long-name/"), "{text}");
        assert!(text.len() < 1000, "{}", text.len());
    }
    assert!(sent.contains("&lt;b&gt;end") && mail.contains("<b>end"));

    // A large disk is told in TiB.
    let b = quick();
    b.run("rig-01", 10, with(vec![sized(20.0 * 1024.0, 10.0)]))
        .await;
    let message = &b.firing()[0].message;
    assert!(
        message.contains("has 10.0 GiB free of 20.0 TiB"),
        "{message}"
    );
}

#[tokio::test]
async fn disk_alerts_can_be_silenced_and_are_repeated() {
    let b = quick();
    let silence = CreateSilenceRequest {
        host: Some("rig-01".into()),
        kind: Some(Kind::DiskSpace),
        reason: "cleaning up".into(),
        duration_minutes: 5,
    };
    b.core.create_silence(&silence, "james").unwrap();
    let full = || with(data(99.0));
    b.run("rig-01", 200, full()).await;
    assert_eq!(b.deliver().await, Vec::<String>::new());
    b.run("rig-01", 200, full()).await;
    assert!(b.deliver().await[0].contains("Critical · rig-01"));
    b.run("rig-01", 3610, full()).await;
    assert!(b.deliver().await[0].contains("Still critical · rig-01"));
}

#[tokio::test]
async fn one_host_can_have_its_own_disk_limits() {
    let b = quick();
    b.add("rig-02");
    let own = r#"{"disk_used_pct": {"warn": 50.0}, "disk_free_warn_gib": 900}"#;
    let own = serde_json::from_str(own).unwrap();
    b.core.update_host_alarm_override("rig-02", &own).unwrap();
    for host in ["rig-01", "rig-02"] {
        b.report(host, with(data(60.0)));
    }
    assert_eq!(b.cycle().await, [Change::Fired(Kind::DiskSpace, Warning)]);
    assert_eq!(b.firing()[0].host, "rig-02");
}
