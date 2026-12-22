use rusqlite::Connection;
use seebeck_protocol::{AlertConditionKind, AlertResolution, AlertState, CreateSilenceRequest};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::*;
use crate::fleet::{GpuChoice, ReadScope};
use crate::storage::StorageError;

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
        let series = storage.query_series(1, "gpu_temp_c", Some(id), 0, 60);
        series.unwrap().max
    };
    assert_eq!(max("GPU-aaaa"), Some(60.0));
    assert_eq!(max("GPU-bbbb"), Some(70.0));
    assert_eq!(max("index:5"), Some(80.0));
    let host = storage.query_series(1, "cpu_temp_c", None, 0, 60).unwrap();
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
    conn.execute_batch("CREATE TABLE future (x); PRAGMA user_version = 3;")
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
        .query_history("lab-01", "cpu_temp_c", GpuChoice::default(), "1h", 60);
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
            .query_series(1, "cpu_temp_c", None, 0, 60)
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
