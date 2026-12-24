use rusqlite::Connection;
use seebeck_protocol::{AlertConditionKind, AlertResolution, AlertState, CreateSilenceRequest};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::*;
use crate::fleet::{DeviceChoice, ReadScope};
use crate::storage::history::SeriesOf;
use crate::storage::{StorageError, db_time, parse_dt};

const V1: &str = include_str!("fixtures/v1.sql");

/// A database as version 0.1.0 left it.
fn v1_database() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.db");
    Connection::open(&path).unwrap().execute_batch(V1).unwrap();
    (dir, path)
}

fn mode(path: &std::path::Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_v1_database_is_upgraded_and_backed_up() {
    let (dir, path) = v1_database();
    let storage = Storage::open(&path).unwrap();
    let nodes = storage.list_nodes().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0].config.tags, ["lab"]);
    let known: Vec<&str> = nodes[0]
        .baseline_gpus
        .iter()
        .map(|g| g.id.as_str())
        .collect();
    assert_eq!(known, ["GPU-aaaa", "GPU-bbbb"]);
    let telegram = storage.get_telegram_runtime().unwrap();
    assert_eq!(telegram.bot_token, "123:TOKEN");
    assert_eq!(telegram.chat_id, "-100123");
    assert_eq!(storage.user_count().unwrap(), 1);

    let backup = dir.path().join("monitor.db.v1-backup");
    let old = Connection::open(&backup).unwrap();
    let version: u32 = old
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 1);
    assert_eq!((mode(&path), mode(&backup)), (0o600, 0o600));

    drop(storage);
    assert_eq!(Storage::open(&path).unwrap().list_nodes().unwrap().len(), 2);
}

#[test]
fn an_upgraded_database_is_private_with_all_its_files() {
    let (dir, path) = v1_database();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o640)).unwrap();
    let _open = Storage::open(&path).unwrap();
    for file in std::fs::read_dir(dir.path()).unwrap() {
        let file = file.unwrap().path();
        assert_eq!(mode(&file), 0o600, "{}", file.display());
    }
    assert!(dir.path().join("monitor.db-wal").exists());
}

#[test]
fn a_backup_that_was_interrupted_is_made_again() {
    let (dir, path) = v1_database();
    // SQLite may leave half a file when it is stopped while writing one.
    let part = dir.path().join("monitor.db.v1-backup.part");
    std::fs::write(&part, "half a database").unwrap();
    Storage::open(&path).unwrap();
    assert!(!part.exists());
    let nodes: u32 = Connection::open(dir.path().join("monitor.db.v1-backup"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(nodes, 2);
}

#[test]
fn a_version_3_database_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.db");
    let v3 = include_str!("fixtures/v3.sql");
    Connection::open(&path).unwrap().execute_batch(v3).unwrap();
    let storage = Storage::open(&path).unwrap();
    let count = |table: &str| -> u32 {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        Connection::open(&path)
            .unwrap()
            .query_row(&sql, [], |r| r.get(0))
            .unwrap()
    };
    for (table, rows) in [
        ("nodes", 1),
        ("node_overrides", 1),
        ("host_samples", 1),
        ("gpu_samples", 1),
        ("alerts", 2),
        ("silences", 1),
        ("announcements", 3),
        ("notifications", 3),
    ] {
        assert_eq!(count(table), rows, "{table}");
    }
    assert_eq!(storage.list_nodes().unwrap()[0].config.name, "rig-01");
}

/// The same, after `change`.
fn changed_v1_database(change: &str) -> (tempfile::TempDir, PathBuf) {
    let (dir, path) = v1_database();
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(change).unwrap();
    (dir, path)
}

#[tokio::test]
async fn v1_alerts_about_missing_hardware_end_when_it_is_back() {
    let at = "2026-12-20T10:00:00+00:00";
    let alert = |id: u32, key: &str, message: &str| {
        format!(
            "INSERT INTO alerts VALUES ({id},'rig-01::{key}','rig-01',NULL,'hardware_dropped',
             'critical','firing','m',1,2,'{message}','{at}','{at}',NULL,NULL,0);"
        )
    };
    let (_dir, path) = changed_v1_database(&format!(
        "DELETE FROM silences; DELETE FROM alerts; {} {}",
        alert(10, "hardware_drop:gpu_count", "1 of 2 GPUs"),
        alert(11, "hardware_drop:cpu_temp", "no sensor")
    ));
    let b = Bench::on(Storage::open(&path).unwrap());
    let mut healthy = snapshot("rig-01", b.core.now());
    healthy.cpu.temp_c = Some(41.0);
    healthy.gpus[0].uuid = Some("GPU-aaaa".into());
    healthy.gpus[1].uuid = Some("GPU-bbbb".into());
    let url = "http://10.0.1.11:9110".to_string();
    b.nodes.answers.lock().unwrap().insert(url, Ok(healthy));
    b.poll().await;
    assert_eq!(b.firing(), []);
}

#[test]
fn a_gpu_replaced_under_v1_is_not_missing_after_the_upgrade() {
    let known = |change: &str| {
        let (_dir, path) = changed_v1_database(change);
        let nodes = Storage::open(&path).unwrap().list_nodes().unwrap();
        nodes[0].baseline_gpus.len()
    };
    // Version 1 kept the ids of every card it ever saw, and compared only the number.
    let ids = r#"UPDATE nodes SET baseline_gpu_uuids_json =
                 '["GPU-old","GPU-aaaa","GPU-bbbb"]' WHERE id = 1;"#;
    assert_eq!(known(ids), 2);
    let missing = format!("{ids} UPDATE nodes SET baseline_gpu_count = 3 WHERE id = 1;");
    assert_eq!(known(&missing), 3);
}

#[test]
fn an_upgrade_removes_addresses_that_should_not_be_shown() {
    let at = "2026-12-20T10:00:00+00:00";
    let (_dir, path) = changed_v1_database(&format!(
        "UPDATE nodes SET last_error = 'error for url (http://10.0.1.11:9110/api)';
         INSERT INTO alerts VALUES (10,'rig-01::host_offline','rig-01',NULL,'host_offline',
            'critical','resolved','m',0,1,'offline: error for url (http://10.0.1.11:9110/api)',
            '{at}','{at}','{at}',NULL,0);
         UPDATE kv_settings SET value =
            json_set(value, '$.dashboard_url', 'http://0.0.0.0:8080') WHERE key = 'telegram_meta';"
    ));
    let storage = Storage::open(&path).unwrap();
    let past = storage.list_alerts(None, None, 100).unwrap();
    let offline = past.iter().find(|a| a.id == 10).unwrap();
    assert_eq!(offline.message, "Host rig-01 is offline");
    assert_eq!(storage.list_nodes().unwrap()[0].last_error, None);
    // A link nobody can open. Setup fills in a better one.
    assert_eq!(storage.get_telegram_runtime().unwrap().dashboard_url, "");
}

#[test]
fn history_can_be_read_while_the_database_is_busy() {
    let (_dir, path) = v1_database();
    let storage = std::sync::Arc::new(Storage::open(&path).unwrap());
    let (busy, wait_busy) = std::sync::mpsc::channel();
    let (done, wait_done) = std::sync::mpsc::channel::<()>();
    let writer = {
        let storage = storage.clone();
        std::thread::spawn(move || {
            storage
                .transaction(|_| {
                    busy.send(()).unwrap();
                    let _ = wait_done.recv_timeout(std::time::Duration::from_secs(5));
                    Ok(())
                })
                .unwrap();
        })
    };
    wait_busy.recv().unwrap();
    let started = std::time::Instant::now();
    let series = storage
        .query_series(SeriesOf::Host(1), "cpu_temp_c", 0, 60)
        .unwrap();
    assert_eq!(series.samples, 2);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    drop(done);
    writer.join().unwrap();
}

#[test]
fn a_series_summarises_every_sample_and_leaves_out_empty_buckets() {
    let (_dir, path) = v1_database();
    let storage = Storage::open(&path).unwrap();
    storage.execute("DELETE FROM host_samples");
    // 100 readings a second apart, a long silence with one reading without a value, one more.
    storage.execute(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 99)
         INSERT INTO host_samples (node_id, ts, cpu_temp_c) SELECT 1, 1000 + i, (i * 37) % 100 FROM n",
    );
    storage.execute("INSERT INTO host_samples (node_id, ts, cpu_temp_c) VALUES (1, 5000, NULL), (1, 9000, 200.5)");
    let s = storage
        .query_series(SeriesOf::Host(1), "cpu_temp_c", 1000, 50)
        .unwrap();
    assert_eq!((s.samples, s.min, s.max), (101, Some(0.0), Some(200.5)));
    assert_eq!((s.avg, s.p95), (Some(51.0), Some(95.0)));
    let points: Vec<_> = s
        .points
        .iter()
        .map(|p| (p.ts.as_second(), p.value, p.min, p.max))
        .collect();
    assert_eq!(
        points,
        [
            (1024, 48.5, 0.0, 99.0),
            (1074, 50.5, 1.0, 98.0),
            (9000, 200.5, 200.5, 200.5)
        ]
    );
    let none = storage
        .query_series(SeriesOf::Host(1), "cpu_temp_c", 9001, 50)
        .unwrap();
    assert_eq!(
        (none.samples, none.min, none.avg, none.p95),
        (0, None, None, None)
    );
}

#[test]
fn a_v1_override_keeps_only_what_differs() {
    let (_dir, path) = v1_database();
    let storage = Storage::open(&path).unwrap();
    let fleet = storage.get_alarm_policy(&AlarmPolicy::default()).unwrap();
    assert_eq!(fleet.unreadable, Vec::<String>::new());
    assert_eq!(fleet.policy.cpu_temp.warn, 60.0);
    let overrides = storage.list_host_overrides(&fleet.policy).unwrap();
    assert_eq!(overrides.len(), 1, "the one of a deleted host is gone");
    assert_eq!(overrides[0].effective.cpu_temp.warn, 55.0);
    let stored = serde_json::to_value(&overrides[0].overrides).unwrap();
    assert_eq!(stored, serde_json::json!({ "cpu_temp": { "warn": 55.0 } }));
}

#[test]
fn v1_gpu_history_is_attached_to_the_card_at_that_position() {
    let (_dir, path) = v1_database();
    let storage = Storage::open(&path).unwrap();
    let max = |id| {
        let series = storage.query_series(SeriesOf::Gpu(1, id), "gpu_temp_c", 0, 60);
        series.unwrap().max
    };
    assert_eq!(max("GPU-aaaa"), Some(60.0));
    assert_eq!(max("GPU-bbbb"), Some(70.0));
    assert_eq!(max("index:5"), Some(80.0));
    let host = storage
        .query_series(SeriesOf::Host(1), "cpu_temp_c", 0, 60)
        .unwrap();
    assert_eq!(host.samples, 2);
}

#[tokio::test]
async fn v1_alerts_continue_as_the_same_incidents() {
    let (_dir, path) = v1_database();
    let b = Bench::on(Storage::open(&path).unwrap());
    assert_eq!(b.firing().len(), 2, "the one of a deleted host is gone");
    let past = b
        .core
        .list_alerts(Some(AlertState::Resolved), None, 10)
        .unwrap();
    assert_eq!(past[0].resolution, Some(AlertResolution::Recovered));
    assert_eq!(b.core.list_silences().unwrap().len(), 2);
    b.core.storage.execute("DELETE FROM silences");

    b.policy(|p| {
        p.cpu_temp.for_sec = 0;
        p.gpu_temp.for_sec = 0;
        p.gpu_temp.warn = 70.0;
    });
    let hot = |s: &mut NodeSnapshot| {
        s.cpu.temp_c = Some(85.0);
        s.gpus[0].uuid = Some("GPU-aaaa".into());
        s.gpus[1].uuid = Some("GPU-bbbb".into());
        s.gpus[1].temp_c = Some(80.0);
    };
    b.nodes.answers.lock().unwrap().insert(
        "http://10.0.1.11:9110".into(),
        Ok({
            let mut s = snapshot("rig-01", b.core.now());
            hot(&mut s);
            s
        }),
    );
    let changes = b.poll().await;
    assert!(
        !changes.iter().any(|c| matches!(c, Change::Fired(_, _))),
        "{changes:?}"
    );
    assert_eq!(b.firing().iter().filter(|a| a.id <= 2).count(), 2);
}

#[test]
fn a_database_from_a_newer_version_is_refused_and_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE future (x); PRAGMA user_version = 99;")
        .unwrap();
    let e = Storage::open(&path).err().unwrap().to_string();
    assert!(e.contains("newer seebeck"), "{e}");
    let tables: u32 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tables, 1);
}

// SB-06
#[test]
fn a_database_that_cannot_be_written_is_an_error_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    drop(Storage::open(&path).unwrap());
    assert_eq!(mode(&path), 0o600);
    if nix::unistd::geteuid().is_root() {
        return;
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    let e = crate::serve::open_storage(&path).err().unwrap();
    assert!(e.contains("cannot be written by"), "{e}");
    assert!(e.contains("chown"), "{e}");
}

// SB-22
#[tokio::test]
async fn renaming_a_node_keeps_everything_and_deleting_removes_it() {
    let b = Bench::new();
    let id = b.add("rig-01");
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.run("rig-01", 20, |s| s.cpu.temp_c = Some(99.0)).await;
    let ov: AlarmPolicyOverride =
        serde_json::from_value(serde_json::json!({ "cpu_temp": { "warn": 70.0 } })).unwrap();
    b.core.update_host_alarm_override("rig-01", &ov).unwrap();
    let silence = CreateSilenceRequest {
        host: Some("rig-01".into()),
        kind: None,
        reason: String::new(),
        duration_minutes: 60,
    };
    b.core.create_silence(&silence, "james").unwrap();

    let mut renamed = node("rig-01");
    renamed.name = "lab-01".into();
    b.core.update_node(id, &renamed).unwrap();
    let detail = b.core.inspect_host("lab-01", ReadScope::LOCAL).unwrap();
    assert_eq!(detail.effective_policy.unwrap().cpu_temp.warn, 70.0);
    assert_eq!(detail.active_alerts[0].host, "lab-01");
    assert!(detail.active_alerts[0].silenced);
    let history = b
        .core
        .query_history("lab-01", "cpu_temp_c", DeviceChoice::default(), "1h", 60);
    assert_eq!(history.unwrap().samples, 2);

    b.core.delete_node(id).unwrap();
    // A new machine with the old name starts clean.
    b.add("lab-01");
    let detail = b.core.inspect_host("lab-01", ReadScope::LOCAL).unwrap();
    assert_eq!(detail.active_alerts, []);
    assert_ne!(detail.effective_policy.unwrap().cpu_temp.warn, 70.0);
    assert_eq!(b.core.list_silences().unwrap(), []);
}

#[test]
fn a_name_can_be_used_once() {
    let b = Bench::new();
    b.add("rig-01");
    let second = b.add("rig-02");
    assert!(matches!(
        b.core.create_node(&node("rig-01")),
        Err(StorageError::Conflict(_))
    ));
    assert!(matches!(
        b.core.update_node(second, &node("rig-01")),
        Err(StorageError::Conflict(_))
    ));
}

// SB-32
#[test]
fn invalid_settings_are_refused() {
    let b = Bench::new();
    b.add("rig-01");
    let mut policy = AlarmPolicy::default();
    policy.cpu_temp.warn = 100.0;
    policy.cpu_temp.crit = 90.0;
    assert!(b.core.update_alarm_policy(&policy).is_err());

    let ov: AlarmPolicyOverride =
        serde_json::from_value(serde_json::json!({ "cpu_temp": { "crit": 90.0 } })).unwrap();
    b.core.update_host_alarm_override("rig-01", &ov).unwrap();
    // Fine for the fleet, but it would put this host's warning above its critical level.
    let mut policy = AlarmPolicy::default();
    policy.cpu_temp.warn = 92.0;
    policy.cpu_temp.crit = 95.0;
    let e = b.core.update_alarm_policy(&policy).unwrap_err().to_string();
    assert!(e.contains("rig-01"), "{e}");

    for bad in ["", "a/b", "x?y"] {
        assert!(b.core.create_node(&node(bad)).is_err(), "{bad}");
    }
    let mut bad_url = node("x");
    bad_url.url = "10.0.1.11:9110".into();
    assert!(b.core.create_node(&bad_url).is_err());
    let typo = CreateSilenceRequest {
        host: Some("rig-1".into()),
        kind: Some(AlertConditionKind::CpuTemp),
        reason: String::new(),
        duration_minutes: 60,
    };
    assert!(b.core.create_silence(&typo, "james").is_err());
}

#[test]
fn telegram_cannot_be_enabled_without_its_settings() {
    let b = Bench::new();
    let mut update = TelegramSettingsUpdate {
        enabled: true,
        bot_token: Some(TOKEN.into()),
        clear_bot_token: false,
        chat_id: String::new(),
        send_resolved: true,
        dashboard_url: String::new(),
    };
    assert!(b.core.update_telegram(&update).is_err());
    update.chat_id = "-1".into();
    update.dashboard_url = "javascript:alert(1)".into();
    assert!(b.core.update_telegram(&update).is_err());
    update.dashboard_url = String::new();
    b.core.update_telegram(&update).unwrap();
    // A save without a token keeps the stored one.
    update.bot_token = None;
    b.core.update_telegram(&update).unwrap();
    assert_eq!(
        b.core.storage.get_telegram_runtime().unwrap().bot_token,
        TOKEN
    );
}

// SB-33
#[tokio::test]
async fn old_data_is_removed_by_age() {
    let b = Bench::new();
    b.add("rig-01");
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.run("rig-01", 10, |s| s.cpu.temp_c = Some(99.0)).await;
    b.run("rig-01", 10, |_| {}).await;
    let count = |b: &Bench| {
        let h = b
            .core
            .storage
            .query_series(SeriesOf::Host(1), "cpu_temp_c", 0, 60)
            .unwrap();
        (h.samples, b.core.list_alerts(None, None, 10).unwrap().len())
    };
    b.clock.advance(29 * 86_400);
    b.core.prune_old_data().unwrap();
    assert_eq!(count(&b), (2, 1));
    b.clock.advance(2 * 86_400);
    b.core.prune_old_data().unwrap();
    assert_eq!(count(&b), (0, 1));
    b.clock.advance(335 * 86_400);
    b.core.prune_old_data().unwrap();
    assert_eq!(count(&b), (0, 0));
}

#[test]
fn the_built_in_sqlite_has_the_fix_for_cve_2026_119375() {
    let version = rusqlite::version();
    assert!(rusqlite::version_number() >= 3_054_000, "{version}");
}

#[test]
fn stored_times_keep_the_form_that_sql_compares() {
    // As written by every version so far, in the order in which they happened.
    let texts = [
        "2026-12-23T04:59:59.999999999+00:00",
        "2026-12-23T05:00:00+00:00",
        "2026-12-23T05:00:00.000000001+00:00",
        "2026-12-23T05:00:00.120+00:00",
        "2026-12-23T05:00:00.123456+00:00",
        "2026-12-23T05:00:00.500+00:00",
        "2026-12-23T05:00:01+00:00",
    ];
    assert_eq!(texts.map(|t| db_time(parse_dt(t))), texts);
    assert!(texts.is_sorted());
    assert_eq!(db_time(parse_dt("not a time")), "1970-01-01T00:00:00+00:00");
}

#[tokio::test]
async fn every_time_in_the_database_has_that_form() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.db");
    let b = Bench::on(Storage::open(&path).unwrap());
    b.enable_telegram(true);
    b.policy(|p| p.cpu_temp.for_sec = 0);
    let user = b
        .core
        .storage
        .create_first_admin("root", "hash", None, b.core.now());
    let user = user.unwrap().id;
    b.core
        .storage
        .create_session(user, "hash", b.core.now())
        .unwrap();
    let silence = CreateSilenceRequest {
        host: None,
        kind: Some(AlertConditionKind::HostOffline),
        reason: "moving".into(),
        duration_minutes: 60,
    };
    b.core.create_silence(&silence, "root").unwrap();
    b.add("rig-01");
    b.add("rig-02");
    let limits = serde_json::from_str(r#"{"memory_usage_pct": {"warn": 70.0}}"#).unwrap();
    b.core
        .update_host_alarm_override("rig-01", &limits)
        .unwrap();
    b.report("rig-01", |_| {});
    b.fail("rig-02");
    b.run("rig-01", 10, |s| s.cpu.temp_c = Some(99.0)).await;
    b.deliver().await;
    b.run("rig-01", 10, |s| {
        s.collected_at = parse_dt("2026-12-22T10:00:20.120Z");
    })
    .await;

    let db = Connection::open(&path).unwrap();
    let texts = |sql: &str| -> Vec<String> {
        let mut query = db.prepare(sql).unwrap();
        let rows = query.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let columns = texts(
        r"SELECT m.name || '.' || c.name FROM sqlite_master m, pragma_table_info(m.name) c
         WHERE m.type = 'table' AND c.name LIKE '%\_at' ESCAPE '\' ORDER BY 1",
    );
    let mut empty = Vec::new();
    for column in &columns {
        let (table, name) = column.split_once('.').unwrap();
        let sql = format!("SELECT {name} FROM {table} WHERE {name} IS NOT NULL");
        let stored = texts(&sql);
        if stored.is_empty() {
            empty.push(column.as_str());
        }
        for text in stored {
            assert_eq!(db_time(parse_dt(&text)), text, "{column}");
        }
    }
    assert_eq!(empty, ["notifications.dropped_at"], "not covered here");
    assert_eq!(
        texts("SELECT last_collected_at FROM nodes WHERE name = 'rig-01'"),
        ["2026-12-22T10:00:20.120+00:00"]
    );
}
