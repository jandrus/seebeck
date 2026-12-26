//! Disks in the monitor: what it remembers, stores and finds again.

use rusqlite::Connection;

use super::*;
use crate::fleet::DeviceChoice;
use crate::storage::StorageError;

pub fn filesystem(path: &str, used_pct: f64) -> Filesystem {
    let total = 1000 << 30;
    let used = (total as f64 * used_pct / 100.0) as u64;
    Filesystem {
        id: format!("fs-{path}"),
        temporary_id: false,
        path: path.into(),
        path_key: format!("key-{path}"),
        fs_type: "ext4".into(),
        read_only: false,
        removable: false,
        total_bytes: Some(total),
        used_bytes: Some(used),
        free_bytes: Some(total - used),
        used_pct: Some(used_pct),
        inodes_used_pct: Some(10.0),
    }
}

pub fn drive(name: &str, temp_c: f64) -> NvmeDrive {
    NvmeDrive {
        id: format!("nvme-{name}"),
        name: name.into(),
        model: "Fast SSD".into(),
        temp_c: Some(temp_c),
        crit_c: Some(85.0),
    }
}

pub fn filesystems(at: Timestamp, items: Vec<Filesystem>) -> Option<FilesystemScan> {
    Some(FilesystemScan {
        taken_at: at,
        interval_sec: 30,
        complete: true,
        items,
    })
}

pub fn drives(at: Timestamp, items: Vec<NvmeDrive>) -> Option<NvmeScan> {
    Some(NvmeScan {
        taken_at: at,
        interval_sec: 30,
        complete: true,
        items,
    })
}

/// A snapshot with these file systems, just looked at.
pub fn with(items: Vec<Filesystem>) -> impl Fn(&mut NodeSnapshot) {
    move |s| s.filesystems = filesystems(s.collected_at, items.clone())
}

pub fn with_drives(items: Vec<NvmeDrive>) -> impl Fn(&mut NodeSnapshot) {
    move |s| s.nvme = drives(s.collected_at, items.clone())
}

fn incomplete(items: Vec<Filesystem>) -> impl Fn(&mut NodeSnapshot) {
    move |s| {
        with(items.clone())(s);
        s.filesystems.as_mut().unwrap().complete = false;
    }
}

fn changed(path: &str, change: impl FnOnce(&mut Filesystem)) -> Filesystem {
    let mut f = filesystem(path, 50.0);
    change(&mut f);
    f
}

/// Names of the disks that can cause alerts.
fn remembered(b: &Bench) -> Vec<String> {
    let nodes = b.core.storage.list_nodes().unwrap();
    let disks = nodes[0].disks.iter().filter(|d| d.remembered);
    let mut names: Vec<String> = disks.map(|d| d.name.clone()).collect();
    names.sort();
    names
}

/// A bench on a file, to look into the database.
fn on_file() -> (tempfile::TempDir, Bench, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.db");
    let b = Bench::on(Storage::open(&path).unwrap());
    b.add("rig-01");
    (dir, b, Connection::open(&path).unwrap())
}

fn count(db: &Connection, table: &str) -> u32 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    db.query_row(&sql, [], |r| r.get(0)).unwrap()
}

fn history(b: &Bench, metric: &str, disk: Option<&str>) -> Result<MetricHistoryResponse, String> {
    let choice = DeviceChoice {
        disk,
        ..Default::default()
    };
    let found = b.core.query_history("rig-01", metric, choice, "1h", 60);
    found.map_err(|e| match e {
        StorageError::NotFound(m) | StorageError::Validation(m) => m,
        other => panic!("{other}"),
    })
}

// ---------- Upgrades ----------

#[test]
fn every_earlier_database_learns_about_disks() {
    for (from, sql) in [
        (1, include_str!("fixtures/v1.sql")),
        (2, include_str!("fixtures/v2.sql")),
        (3, include_str!("fixtures/v3.sql")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("monitor.db");
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        let b = Bench::on(Storage::open(&path).unwrap());
        let db = Connection::open(&path).unwrap();
        let version: u32 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, crate::storage::CURRENT_VERSION, "from {from}");
        let (node, now) = (
            b.core.storage.list_nodes().unwrap()[0].config.id,
            b.core.now(),
        );
        let mut snap = snapshot("rig-01", now);
        with(vec![filesystem("/", 50.0)])(&mut snap);
        b.core
            .storage
            .record_poll_success(node, &snap, 5, now)
            .unwrap();
        assert_eq!(count(&db, "filesystem_samples"), 1, "from {from}");
    }
}

// ---------- Samples ----------

#[tokio::test]
async fn one_look_that_is_sent_many_times_is_one_sample() {
    let (_dir, b, db) = on_file();
    let at = b.core.now();
    b.run("rig-01", 100, |s| {
        s.filesystems = filesystems(at, vec![filesystem("/", 50.0), filesystem("/data", 60.0)]);
        s.nvme = drives(at, vec![drive("nvme0", 40.0)]);
    })
    .await;
    assert_eq!(count(&db, "host_samples"), 10);
    assert_eq!(count(&db, "filesystem_samples"), 2);
    assert_eq!(count(&db, "nvme_samples"), 1);
}

#[tokio::test]
async fn a_new_look_at_the_disks_does_not_make_the_cpu_reading_new() {
    let (_dir, b, db) = on_file();
    let at = b.core.now();
    let report = |temp: f64| {
        b.report("rig-01", |s| {
            with_drives(vec![drive("nvme0", temp)])(s);
            s.collected_at = at;
        });
    };
    for temp in [40.0, 41.0, 42.0] {
        report(temp);
        b.cycle().await;
    }
    assert_eq!(count(&db, "host_samples"), 1);
    assert_eq!(count(&db, "gpu_samples"), 2);
    assert_eq!(count(&db, "nvme_samples"), 3);
    let node = b.core.storage.list_nodes().unwrap().remove(0);
    let latest = node.latest_snapshot.unwrap().nvme.unwrap();
    assert_eq!(latest.items[0].temp_c, Some(42.0));
    assert!(node.advanced_at.unwrap() < b.core.now() - SignedDuration::from_secs(15));
}

#[tokio::test]
async fn a_clock_set_back_or_a_doubled_id_does_not_lose_the_poll() {
    let (_dir, b, db) = on_file();
    let twice = |pct: f64| with(vec![filesystem("/", pct), filesystem("/", 99.0)]);
    b.run("rig-01", 10, twice(50.0)).await;
    b.clock.set_back(10);
    b.run("rig-01", 10, |s| {
        s.collected_at += SignedDuration::from_millis(5);
        twice(51.0)(s);
    })
    .await;
    assert_eq!(count(&db, "host_samples"), 2);
    assert_eq!(count(&db, "filesystem_samples"), 1, "the same second");
    assert_eq!(history(&b, "disk_used_pct", None).unwrap().max, Some(51.0));
    assert_eq!(
        b.core.storage.list_nodes().unwrap()[0].consecutive_failures,
        0
    );
}

#[tokio::test]
async fn disks_go_with_their_host() {
    let (_dir, b, db) = on_file();
    b.run("rig-01", 10, with(vec![filesystem("/", 50.0)])).await;
    let id = b.core.storage.list_nodes().unwrap()[0].config.id;
    b.core.delete_node(id).unwrap();
    assert_eq!(
        (count(&db, "disks"), count(&db, "filesystem_samples")),
        (0, 0)
    );
}

#[tokio::test]
async fn old_samples_are_removed_and_then_the_disks_nobody_needs() {
    let (_dir, b, db) = on_file();
    let stick = changed("/run/media/…/STICK", |f| f.removable = true);
    b.run("rig-01", 10, |s| {
        with(vec![filesystem("/", 50.0), stick.clone()])(s);
        with_drives(vec![drive("nvme0", 40.0)])(s);
    })
    .await;
    b.clock.advance(29 * 86400);
    b.core.prune_old_data().unwrap();
    assert_eq!(
        (count(&db, "disks"), count(&db, "filesystem_samples")),
        (3, 2)
    );
    b.clock.advance(2 * 86400);
    b.core.prune_old_data().unwrap();
    assert_eq!(
        (count(&db, "nvme_samples"), count(&db, "filesystem_samples")),
        (0, 0)
    );
    assert_eq!(count(&db, "disks"), 2, "the stick is forgotten");
    assert_eq!(remembered(&b), ["/", "nvme0"]);
}

// ---------- What is remembered ----------

#[tokio::test]
async fn only_disks_that_should_stay_are_remembered() {
    let b = Bench::new();
    b.add("rig-01");
    b.run("rig-01", 10, |s| {
        with(vec![
            filesystem("/", 50.0),
            changed("/stick", |f| f.removable = true),
            changed("/readonly", |f| f.read_only = true),
            changed("/early", |f| f.temporary_id = true),
            filesystem("/closed", 50.0).without_readings(),
        ])(s);
        s.nvme = drives(
            s.collected_at,
            vec![drive("nvme0", 40.0).without_readings()],
        );
    })
    .await;
    assert_eq!(remembered(&b), ["/", "nvme0"]);

    // Also from a list that is not complete.
    b.run("rig-01", 10, incomplete(vec![filesystem("/data", 50.0)]))
        .await;
    assert_eq!(remembered(&b), ["/", "/data", "nvme0"]);
}

#[tokio::test]
async fn a_disk_stays_remembered_whatever_happens_to_it() {
    let b = Bench::new();
    b.add("rig-01");
    let data = || filesystem("/data", 50.0);
    b.run("rig-01", 10, with(vec![data()])).await;
    let read_only = Filesystem {
        read_only: true,
        ..data()
    };
    let removable = Filesystem {
        removable: true,
        ..data()
    };
    for items in [
        vec![read_only],
        vec![removable],
        vec![data().without_readings()],
        vec![],
    ] {
        b.run("rig-01", 10, with(items)).await;
        assert_eq!(remembered(&b), ["/data"]);
    }
    // An older node, or a restarted one, says nothing about disks.
    b.run("rig-01", 10, |_| {}).await;
    assert_eq!(remembered(&b), ["/data"]);
}

#[tokio::test]
async fn a_disk_is_forgotten_when_another_takes_its_place() {
    let b = Bench::new();
    b.add("rig-01");
    let data = || filesystem("/data", 50.0);
    let new = |change: fn(&mut Filesystem)| {
        let mut f = Filesystem {
            id: "fs-new".into(),
            ..data()
        };
        change(&mut f);
        f
    };
    b.run("rig-01", 10, with(vec![data()])).await;
    let known = || -> Vec<String> {
        let nodes = b.core.storage.list_nodes().unwrap();
        let disks = nodes[0].disks.iter().filter(|d| d.remembered);
        disks.map(|d| d.id.clone()).collect()
    };
    // These say nothing about the old one: it may come back.
    b.run("rig-01", 10, with(vec![new(|f| f.removable = true)]))
        .await;
    b.run("rig-01", 10, with(vec![new(|f| f.temporary_id = true)]))
        .await;
    // Looks the same, but is another place.
    b.run(
        "rig-01",
        10,
        with(vec![new(|f| f.path_key = "other".into())]),
    )
    .await;
    assert!(known().contains(&"fs-/data".into()));

    // Both are there: the old one only moved.
    let moved = Filesystem {
        path: "/old".into(),
        path_key: "key-/old".into(),
        ..data()
    };
    b.run("rig-01", 10, with(vec![new(|_| {}), moved])).await;
    assert_eq!(known().len(), 2);
    b.run("rig-01", 10, with(vec![data()])).await;
    assert_eq!(known(), ["fs-/data"], "and back again");
    // Reformatted.
    b.run("rig-01", 10, with(vec![new(|_| {})])).await;
    assert_eq!(known(), ["fs-new"]);
}

#[tokio::test]
async fn accepting_the_hardware_needs_a_complete_list() {
    let b = Bench::new();
    let id = b.add("rig-01");
    let both = |s: &mut NodeSnapshot| {
        with(vec![filesystem("/", 50.0), filesystem("/data", 50.0)])(s);
        with_drives(vec![drive("nvme0", 40.0), drive("nvme1", 40.0)])(s);
    };
    b.run("rig-01", 10, both).await;
    let accept = || b.core.reset_node_baseline(id).unwrap();

    b.run("rig-01", 10, |_| {}).await;
    accept();
    b.run("rig-01", 10, incomplete(vec![filesystem("/", 50.0)]))
        .await;
    accept();
    assert_eq!(remembered(&b), ["/", "/data", "nvme0", "nvme1"]);

    // One list is complete, the other is not.
    b.run("rig-01", 10, |s| {
        incomplete(vec![filesystem("/", 50.0)])(s);
        with_drives(vec![drive("nvme0", 40.0)])(s);
    })
    .await;
    accept();
    assert_eq!(remembered(&b), ["/", "/data", "nvme0"]);

    // One that is still there is kept, even if it cannot be read at the moment.
    b.run(
        "rig-01",
        10,
        with(vec![filesystem("/data", 50.0).without_readings()]),
    )
    .await;
    accept();
    assert_eq!(remembered(&b), ["/data", "nvme0"]);
}

// ---------- History ----------

#[tokio::test]
async fn the_history_of_a_disk_is_found_by_id_path_and_name() {
    let b = Bench::new();
    b.add("rig-01");
    b.run("rig-01", 30, |s| {
        with(vec![filesystem("/", 50.0), filesystem("/data", 60.0)])(s);
        with_drives(vec![drive("nvme0", 40.0)])(s);
    })
    .await;
    for disk in ["/data", "fs-/data"] {
        let h = history(&b, "disk_used_pct", Some(disk)).unwrap();
        assert_eq!((h.samples, h.max), (3, Some(60.0)));
        assert_eq!(
            (h.disk_id.as_deref(), h.disk.as_deref()),
            (Some("fs-/data"), Some("/data"))
        );
        assert_eq!((h.gpu_id, h.gpu_index), (None, None));
    }
    assert_eq!(
        history(&b, "disk_inodes_pct", Some("/")).unwrap().max,
        Some(10.0)
    );
    // There is only one drive, so nothing has to be chosen.
    let h = history(&b, "nvme_temp_c", None).unwrap();
    assert_eq!((h.max, h.disk.as_deref()), (Some(40.0), Some("nvme0")));

    let e = history(&b, "disk_used_pct", None).unwrap_err();
    assert!(e.contains("choose") && e.contains("/, /data"), "{e}");
    let e = history(&b, "disk_used_pct", Some("/nope")).unwrap_err();
    assert!(e.contains("/nope") && e.contains("/, /data"), "{e}");
    let e = history(&b, "disk_used_pct", Some("nvme0")).unwrap_err();
    assert!(e.contains("nvme0"), "a drive has no space: {e}");
    let e = history(&b, "disk_speed", None).unwrap_err();
    assert!(e.contains("nvme_temp_c"), "{e}");
    assert_eq!(history(&b, "cpu_pct", None).unwrap().disk, None);
}

#[tokio::test]
async fn the_history_of_a_disk_that_is_gone_can_still_be_read() {
    let b = Bench::new();
    b.add("rig-01");
    let old = |id: &str| Filesystem {
        id: id.into(),
        ..filesystem("/data", 60.0)
    };
    b.run("rig-01", 10, with(vec![old("fs-1")])).await;
    b.run("rig-01", 10, with(vec![old("fs-2")])).await;
    // The one that is there now comes first.
    b.run("rig-01", 10, with(vec![old("fs-3")])).await;
    let h = history(&b, "disk_used_pct", Some("/data")).unwrap();
    assert_eq!((h.disk_id.as_deref(), h.samples), (Some("fs-3"), 1));
    assert_eq!(history(&b, "disk_used_pct", None).unwrap().samples, 1);
    assert_eq!(
        history(&b, "disk_used_pct", Some("fs-1")).unwrap().samples,
        1
    );

    b.run("rig-01", 10, with(vec![filesystem("/", 50.0)])).await;
    let e = history(&b, "disk_used_pct", Some("/data")).unwrap_err();
    assert!(
        e.contains("fs-1") && e.contains("fs-2") && e.contains("fs-3"),
        "{e}"
    );

    // One that was never read has an empty history.
    b.run(
        "rig-01",
        10,
        with(vec![filesystem("/new", 1.0).without_readings()]),
    )
    .await;
    let h = history(&b, "disk_used_pct", Some("/new")).unwrap();
    assert_eq!((h.samples, h.points.len()), (0, 0));
}
