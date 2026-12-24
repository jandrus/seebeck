use seebeck_protocol::{AlertConditionKind, FleetStatus, HostStatus, NodeSnapshot};

use super::*;
use crate::fleet::{DeviceChoice, ReadScope, parse_window};
use crate::storage::StorageError;

fn status(b: &Bench) -> FleetStatus {
    b.core.fleet_summary(ReadScope::LOCAL).unwrap().fleet_status
}

fn host(b: &Bench, name: &str) -> HostStatus {
    b.core
        .inspect_host(name, ReadScope::LOCAL)
        .unwrap()
        .rollup
        .status
}

async fn healthy() -> Bench {
    let b = Bench::new();
    b.add("rig-01");
    b.run("rig-01", 10, |_| {}).await;
    b
}

// SB-04
#[tokio::test]
async fn the_fleet_is_unknown_without_hosts_or_before_the_first_poll() {
    let b = Bench::new();
    b.cycle().await;
    assert_eq!(status(&b), FleetStatus::Unknown);
    b.add("rig-01");
    let b2 = Bench::new();
    b2.add("rig-01");
    assert_eq!(status(&b2), FleetStatus::Unknown);
    assert_eq!(host(&b2, "rig-01"), HostStatus::Pending);
}

// SB-04
#[tokio::test]
async fn a_fleet_that_never_answered_is_not_healthy() {
    let b = Bench::new();
    b.add("rig-01");
    b.fail("rig-01");
    b.cycle().await;
    assert_eq!(host(&b, "rig-01"), HostStatus::Pending);
    assert_eq!(status(&b), FleetStatus::Unknown);
    // One host that answers is enough to say something about the fleet.
    b.add("rig-02");
    b.run("rig-02", 10, |_| {}).await;
    assert_eq!(status(&b), FleetStatus::Healthy);
}

// SB-04
#[tokio::test]
async fn stopped_polling_makes_the_fleet_unknown_and_health_fail() {
    let b = healthy().await;
    assert_eq!(status(&b), FleetStatus::Healthy);
    assert_eq!(b.core.health().status, "ok");
    b.clock.advance(120);
    assert_eq!(status(&b), FleetStatus::Unknown);
    assert_eq!(host(&b, "rig-01"), HostStatus::Stale);
    let health = b.core.health();
    assert_eq!(health.status, "failing");
    assert_eq!(health.problems[0].code, "polling_stopped");
    assert!(!b.core.poll_loop_alive());
}

// SB-06 and Codex finding (c)
#[tokio::test]
async fn a_cycle_whose_results_are_not_stored_has_not_completed() {
    let b = healthy().await;
    let before = b.core.last_poll_completed_at();
    b.core
        .storage
        .execute("CREATE TRIGGER full BEFORE INSERT ON host_samples BEGIN SELECT RAISE(ABORT, 'disk full'); END");
    b.clock.advance(10);
    b.report("rig-01", |_| {});
    assert!(b.core.run_poll_cycle().await.is_err());
    assert_eq!(b.core.last_poll_completed_at(), before);
    let summary = b.core.fleet_summary(ReadScope::LOCAL).unwrap();
    assert_eq!(summary.fleet_status, FleetStatus::Degraded);
    assert!(summary.problems[0].message.contains("disk full"));
    assert_eq!(
        summary.hosts[0].data_age_sec,
        Some(10),
        "the whole poll was undone, not only the sample"
    );
    assert!(b.core.poll_loop_alive(), "a restart would not help");
}

// SB-10
#[tokio::test]
async fn an_unreadable_policy_field_keeps_alarms_running_and_is_reported() {
    let b = healthy().await;
    b.policy(|p| {
        p.cpu_temp.warn = 60.0;
        p.cpu_temp.for_sec = 0;
    });
    b.core.storage.execute(
        r#"UPDATE kv_settings SET value = json_set(value, '$.gpu_temp', 'broken') WHERE key = 'alarms'"#,
    );
    assert_eq!(
        b.run("rig-01", 10, |s| s.cpu.temp_c = Some(65.0)).await,
        [Change::Fired(
            AlertConditionKind::CpuTemp,
            AlertSeverity::Warning
        )]
    );
    let problems = b.core.problems().unwrap();
    assert_eq!(problems[0].code, "policy_unreadable");
}

// SB-10
#[tokio::test]
async fn an_unreadable_override_does_not_stop_the_fleet() {
    let b = healthy().await;
    b.core.storage.execute(
        "INSERT INTO node_overrides (node_id, override_json, updated_at) VALUES (1, '{\"nope\":1}', '')",
    );
    b.run("rig-01", 10, |_| {}).await;
    assert_eq!(b.core.problems().unwrap()[0].code, "override_unreadable");
    assert_eq!(status(&b), FleetStatus::Degraded);
}

// SB-18
#[tokio::test]
async fn a_disabled_host_does_not_affect_the_fleet() {
    let b = healthy().await;
    let id = b.add("dead");
    b.fail("dead");
    for _ in 0..3 {
        b.report("rig-01", |_| {});
        b.cycle().await;
    }
    assert_eq!(status(&b), FleetStatus::Critical);
    assert_eq!(host(&b, "dead"), HostStatus::Offline);

    let mut config = node("dead");
    config.enabled = false;
    b.core.update_node(id, &config).unwrap();
    assert_eq!(
        status(&b),
        FleetStatus::Healthy,
        "without waiting for a poll"
    );
    let counts = b.core.fleet_summary(ReadScope::LOCAL).unwrap().counts;
    assert_eq!((counts.total_hosts, counts.disabled_hosts), (1, 1));
    let polled = b.nodes.polled.lock().unwrap().len();
    b.cycle().await;
    assert_eq!(b.nodes.polled.lock().unwrap().len(), polled + 1);
}

#[tokio::test]
async fn a_silenced_alert_does_not_affect_the_status() {
    let b = healthy().await;
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.run("rig-01", 10, |s| s.cpu.temp_c = Some(99.0)).await;
    assert_eq!(status(&b), FleetStatus::Critical);
    let req = CreateSilenceRequest {
        host: None,
        kind: Some(AlertConditionKind::CpuTemp),
        reason: "known".into(),
        duration_minutes: 5,
    };
    b.core.create_silence(&req, "james").unwrap();
    let s = b.core.fleet_summary(ReadScope::LOCAL).unwrap();
    assert_eq!(s.fleet_status, FleetStatus::Healthy);
    assert_eq!((s.counts.firing_alerts, s.counts.silenced_alerts), (0, 1));
    assert!(s.anomalies[0].silenced, "it is still listed");
}

// Codex finding (b)
#[tokio::test]
async fn a_critical_alert_is_never_cut_off_by_many_warnings() {
    let b = Bench::new();
    b.policy(|p| p.sensor_error_for_sec = 0);
    b.add("a-noisy");
    b.add("z-dead");
    b.fail("z-dead");
    let noisy = |s: &mut NodeSnapshot| {
        s.sensor_errors = (0..300).map(|i| sensor_error(&format!("e{i}"))).collect();
    };
    b.run("a-noisy", 30, noisy).await;
    let s = b.core.fleet_summary(ReadScope::LOCAL).unwrap();
    assert_eq!(s.counts.firing_alerts, 301);
    assert_eq!(s.fleet_status, FleetStatus::Critical);
    assert_eq!(s.anomalies[0].host, "z-dead");
    let brief = b.core.fleet_overview(ReadScope::LOCAL, false).unwrap();
    assert_eq!(brief.anomalies[0].host, "z-dead");
    assert_eq!(brief.anomalies.len() + brief.anomalies_omitted, 301);
}

#[tokio::test]
async fn each_node_is_polled_at_its_own_interval() {
    let b = Bench::new();
    b.add("default");
    let mut slow = node("slow");
    slow.poll_interval_sec = Some(30);
    b.core.create_node(&slow).unwrap();
    for _ in 0..6 {
        b.report("default", |_| {});
        b.report("slow", |_| {});
        b.poll().await;
        assert_eq!(b.core.next_poll_in(), StdDuration::from_secs(10));
        b.clock.advance(10);
    }
    let polled = b.nodes.polled.lock().unwrap();
    assert_eq!(polled.iter().filter(|u| **u == url("default")).count(), 6);
    assert_eq!(polled.iter().filter(|u| **u == url("slow")).count(), 2);
    drop(polled);
    assert_eq!(host(&b, "slow"), HostStatus::Online);
}

#[tokio::test]
async fn the_page_can_ask_how_long_history_is_kept() {
    let b = healthy().await;
    assert_eq!(b.core.health().history_days, 30);
}

// SB-19
#[tokio::test]
async fn a_short_spike_shows_in_the_history() {
    let b = healthy().await;
    b.run("rig-01", 600, |_| {}).await;
    b.run("rig-01", 10, |s| s.cpu.temp_c = Some(97.0)).await;
    b.run("rig-01", 600, |_| {}).await;
    let h = b
        .core
        .query_history("rig-01", "cpu_temp_c", DeviceChoice::default(), "1h", 10)
        .unwrap();
    assert_eq!(h.max, Some(97.0));
    assert_eq!(h.p95, Some(55.0));
    assert_eq!(h.samples, 122);
    assert!(h.points.len() <= 10);
    let peak = h.points.iter().map(|p| p.max).reduce(f64::max);
    assert_eq!(peak, Some(97.0));
}

// SB-19
#[tokio::test]
async fn a_gap_in_the_data_is_a_gap_in_the_history() {
    let b = healthy().await;
    b.clock.advance(1800);
    b.run("rig-01", 10, |_| {}).await;
    let h = b
        .core
        .query_history("rig-01", "cpu_temp_c", DeviceChoice::default(), "1h", 60)
        .unwrap();
    assert_eq!(h.bucket_sec, 60);
    assert_eq!(h.points.len(), 2);
}

// SB-21, SB-33
#[tokio::test]
async fn gpu_history_follows_the_card_and_unknown_names_are_errors() {
    let b = healthy().await;
    b.run("rig-01", 30, |s| s.gpus[1].temp_c = Some(77.0)).await;
    // Card 1 moves to position 0 when card 0 disappears.
    b.run("rig-01", 30, |s| {
        s.gpus.remove(0);
        s.gpus[0].index = 0;
        s.gpus[0].temp_c = Some(78.0);
    })
    .await;
    let query = |host: &str, metric: &str, index: Option<u32>| {
        let gpu = DeviceChoice {
            gpu_index: index,
            ..Default::default()
        };
        b.core.query_history(host, metric, gpu, "1h", 60)
    };
    let h = query("rig-01", "gpu_temp_c", Some(0)).unwrap();
    assert_eq!(h.gpu_id.as_deref(), Some("GPU-1"));
    assert_eq!((h.samples, h.max), (7, Some(78.0)));
    // With one card left there is nothing to choose.
    assert_eq!(query("rig-01", "gpu_temp_c", None).unwrap().samples, 7);

    let error = |r: Result<MetricHistoryResponse, StorageError>| r.unwrap_err();
    assert!(matches!(
        error(query("nobody", "cpu_pct", None)),
        StorageError::NotFound(_)
    ));
    assert!(matches!(
        error(query("rig-01", "gpu_temp_c", Some(9))),
        StorageError::NotFound(_)
    ));
    assert!(matches!(
        error(query("rig-01", "cpu_tmp", None)),
        StorageError::Validation(_)
    ));
}

// SB-33
#[tokio::test]
async fn rankings_leave_out_hosts_that_are_not_reporting() {
    let b = healthy().await;
    b.add("dead");
    b.report("dead", |s| s.cpu.temp_c = Some(90.0));
    b.cycle().await;
    b.fail("dead");
    b.run("rig-01", 30, |_| {}).await;

    let ranking = b.core.compare_hosts("cpu_temp_c", 10).unwrap();
    assert_eq!(ranking.entries.len(), 1);
    assert_eq!(ranking.entries[0].host, "rig-01");
    assert_eq!(ranking.hosts_not_reporting, ["dead"]);

    let found = b.core.search_sensors(None, Some(50.0), None, None).unwrap();
    assert!(found.matches.iter().all(|m| m.host == "rig-01"));
    assert_eq!(found.matches.len(), 3);
    assert_eq!(found.hosts_not_reporting, ["dead"]);
    assert!(
        b.core
            .search_sensors(Some("foo"), None, None, None)
            .is_err()
    );
}

#[test]
fn windows_are_parsed_strictly() {
    assert_eq!(parse_window("90m").unwrap().as_mins(), 90);
    assert_eq!(parse_window(" 7D ").unwrap().as_hours(), 7 * 24);
    for bad in [
        "",
        "h",
        "0h",
        "-5m",
        "91d",
        "5",
        "5µ",
        "99999999999999999999h",
    ] {
        assert!(parse_window(bad).is_err(), "{bad}");
    }
}
