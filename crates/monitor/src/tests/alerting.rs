use seebeck_protocol::{
    AlarmPolicyOverride, AlertConditionKind as Kind, AlertResolution::*, AlertSeverity::*,
    AlertState, CreateSilenceRequest, GpuPowerState, NodeSnapshot, ThresholdOverride,
};

use super::*;
use crate::fleet::ReadScope;

/// A bench with one host, CPU limits 80/95 and a short `for_sec`.
async fn bench() -> Bench {
    let b = Bench::with_telegram();
    b.policy(|p| {
        p.cpu_temp.warn = 80.0;
        p.cpu_temp.crit = 95.0;
        p.cpu_temp.for_sec = 20;
        p.hysteresis_c = 5.0;
        p.sensor_error_for_sec = 0;
        p.offline_after_failures = 3;
    });
    b.add("rig-01");
    b.run("rig-01", 20, |_| {}).await;
    b
}

fn cpu(temp: f64) -> impl Fn(&mut NodeSnapshot) {
    move |s| s.cpu.temp_c = Some(temp)
}

fn silence(b: &Bench, minutes: u32) {
    let req = CreateSilenceRequest {
        host: Some("rig-01".into()),
        kind: None,
        reason: "moving".into(),
        duration_minutes: minutes,
    };
    b.core.create_silence(&req, "james").unwrap();
}

#[tokio::test]
async fn a_condition_must_hold_for_the_configured_time() {
    let b = bench().await;
    assert_eq!(b.run("rig-01", 20, cpu(85.0)).await, []);
    assert_eq!(
        b.run("rig-01", 10, cpu(85.0)).await,
        [Change::Fired(Kind::CpuTemp, Warning)]
    );
}

#[tokio::test]
async fn a_short_dip_restarts_the_timer() {
    let b = bench().await;
    b.run("rig-01", 20, cpu(85.0)).await;
    b.run("rig-01", 10, cpu(60.0)).await;
    assert_eq!(b.run("rig-01", 20, cpu(85.0)).await, []);
}

// SB-01
#[tokio::test]
async fn a_warning_that_becomes_critical_notifies_again() {
    let b = bench().await;
    b.run("rig-01", 30, cpu(85.0)).await;
    assert_eq!(b.deliver().await.len(), 1);

    assert_eq!(
        b.run("rig-01", 20, cpu(99.0)).await,
        [],
        "critical has its own timer"
    );
    assert_eq!(
        b.run("rig-01", 10, cpu(99.0)).await,
        [Change::Escalated(Kind::CpuTemp)]
    );
    let sent = b.deliver().await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("NOW CRITICAL"), "{}", sent[0]);
    assert_eq!(b.firing().len(), 1, "it is the same incident");
}

// SB-02
#[tokio::test]
async fn going_offline_does_not_resolve_an_overheating_alert() {
    let b = bench().await;
    b.run("rig-01", 30, cpu(99.0)).await;
    b.deliver().await;

    b.fail("rig-01");
    let mut changes = Vec::new();
    for _ in 0..6 {
        changes.extend(b.cycle().await);
    }
    assert_eq!(changes, [Change::Fired(Kind::HostOffline, Critical)]);
    let cpu_alert = b.firing().into_iter().find(|a| a.kind == Kind::CpuTemp);
    assert!(cpu_alert.unwrap().no_data);
    let sent = b.deliver().await.concat();
    assert!(!sent.contains("RESOLVED"), "{sent}");

    let changes = b.run("rig-01", 10, cpu(60.0)).await;
    assert!(changes.contains(&Change::Closed(Kind::CpuTemp, Recovered)));
    assert!(changes.contains(&Change::Closed(Kind::HostOffline, Recovered)));
}

// SB-02
#[tokio::test]
async fn a_reading_that_disappears_does_not_resolve_its_alert() {
    let b = bench().await;
    b.run("rig-01", 30, cpu(99.0)).await;
    let changes = b.run("rig-01", 120, |s| s.cpu.temp_c = None).await;
    assert_eq!(
        changes,
        [Change::Fired(Kind::HardwareDropped, Warning)],
        "the sensor is reported as missing and the CPU alert stays"
    );
    assert!(
        b.firing()
            .iter()
            .any(|a| a.kind == Kind::CpuTemp && a.no_data)
    );
}

// Codex finding (a)
#[tokio::test]
async fn one_hot_reading_seen_again_and_again_is_not_a_sustained_alarm() {
    let b = bench().await;
    b.run("rig-01", 10, cpu(99.0)).await;
    for _ in 0..4 {
        let changes = b.cycle().await;
        assert!(!changes.contains(&Change::Fired(Kind::CpuTemp, Critical)));
        assert!(!changes.contains(&Change::Fired(Kind::CpuTemp, Warning)));
    }
}

// Codex finding (a)
#[tokio::test]
async fn a_hot_reading_before_an_outage_does_not_count_towards_one_after_it() {
    let b = bench().await;
    b.policy(|p| p.offline_after_failures = 50);
    b.run("rig-01", 10, cpu(99.0)).await;
    b.fail("rig-01");
    for _ in 0..12 {
        b.cycle().await;
    }
    let changes = b.run("rig-01", 10, cpu(99.0)).await;
    assert!(
        !changes
            .iter()
            .any(|c| matches!(c, Change::Fired(Kind::CpuTemp, _)))
    );
}

// SB-24
#[tokio::test]
async fn hysteresis_holds_a_level_but_never_raises_one() {
    let b = bench().await;
    // 92 is within the margin below critical (95 - 5), which must not matter yet.
    assert_eq!(
        b.run("rig-01", 60, cpu(92.0)).await,
        [Change::Fired(Kind::CpuTemp, Warning)]
    );
    // Within the margin below warning the alert stays, further below it ends.
    assert_eq!(b.run("rig-01", 10, cpu(77.0)).await, []);
    assert_eq!(
        b.run("rig-01", 10, cpu(74.0)).await,
        [Change::Closed(Kind::CpuTemp, Recovered)]
    );
    // And 77 does not start a new one.
    assert_eq!(b.run("rig-01", 60, cpu(77.0)).await, []);
}

// SB-25
#[tokio::test]
async fn each_incident_keeps_its_own_history() {
    let b = bench().await;
    for _ in 0..2 {
        b.run("rig-01", 30, cpu(85.0)).await;
        b.run("rig-01", 10, cpu(50.0)).await;
    }
    let past = b
        .core
        .list_alerts(Some(AlertState::Resolved), None, 10)
        .unwrap();
    assert_eq!(past.len(), 2);
    assert_ne!(past[0].started_at, past[1].started_at);
    assert_eq!(past[0].resolution, Some(Recovered));
}

// SB-26
#[tokio::test]
async fn an_alert_that_outlives_its_silence_is_announced() {
    let b = bench().await;
    silence(&b, 1);
    b.run("rig-01", 50, cpu(99.0)).await;
    assert_eq!(b.deliver().await, Vec::<String>::new());
    assert!(b.firing()[0].silenced);

    b.run("rig-01", 20, cpu(99.0)).await;
    let sent = b.deliver().await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("CRITICAL"));
}

#[tokio::test]
async fn an_incident_that_was_never_announced_ends_quietly() {
    let b = bench().await;
    silence(&b, 1);
    b.run("rig-01", 50, cpu(99.0)).await;
    // The silence has just ended, so it is no longer what keeps this quiet.
    assert_eq!(
        b.run("rig-01", 10, cpu(50.0)).await,
        [Change::Closed(Kind::CpuTemp, Recovered)]
    );
    assert_eq!(b.core.list_silences().unwrap(), []);
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

#[tokio::test]
async fn turning_telegram_on_announces_what_is_already_wrong() {
    let b = bench().await;
    b.enable_telegram(false);
    b.run("rig-01", 30, cpu(99.0)).await;
    assert_eq!(b.deliver().await.len(), 0);
    b.enable_telegram(true);
    b.run("rig-01", 10, cpu(99.0)).await;
    assert_eq!(b.deliver().await.len(), 1);
}

#[tokio::test]
async fn reminders_follow_the_interval() {
    let b = bench().await;
    b.policy(|p| p.renotify_interval_min = 5);
    b.run("rig-01", 30, cpu(85.0)).await;
    assert_eq!(b.deliver().await.len(), 1);
    b.run("rig-01", 290, cpu(85.0)).await;
    assert_eq!(b.deliver().await.len(), 0);
    b.run("rig-01", 10, cpu(85.0)).await;
    assert!(b.deliver().await.concat().contains("STILL WARNING"));
}

// SB-18
#[tokio::test]
async fn disabling_a_dead_host_closes_its_alerts_quietly() {
    let b = bench().await;
    b.fail("rig-01");
    for _ in 0..3 {
        b.cycle().await;
    }
    b.deliver().await;
    let id = b.core.storage.list_nodes().unwrap()[0].config.id;
    let mut config = node("rig-01");
    config.enabled = false;
    b.core.update_node(id, &config).unwrap();
    assert_eq!(
        b.cycle().await,
        [Change::Closed(Kind::HostOffline, HostDisabled)]
    );
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

#[tokio::test]
async fn turning_a_rule_off_closes_its_alerts_quietly() {
    let b = bench().await;
    b.run("rig-01", 30, cpu(99.0)).await;
    b.deliver().await;
    b.policy(|p| p.cpu_temp.enabled = false);
    assert_eq!(
        b.run("rig-01", 10, cpu(99.0)).await,
        [Change::Closed(Kind::CpuTemp, RuleDisabled)]
    );
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

// SB-20
#[tokio::test]
async fn a_node_with_a_wrong_clock_is_not_stale() {
    let b = bench().await;
    let slow = |s: &mut NodeSnapshot| s.collected_at -= SignedDuration::from_hours(1);
    assert_eq!(
        b.run("rig-01", 70, slow).await,
        [Change::Fired(Kind::ClockSkew, Warning)]
    );
    assert_eq!(
        b.run("rig-01", 10, |_| {}).await,
        [Change::Closed(Kind::ClockSkew, Recovered)]
    );
}

// SB-20
#[tokio::test]
async fn a_node_that_repeats_its_last_sample_is_stale() {
    let b = bench().await;
    let mut changes = Vec::new();
    for _ in 0..12 {
        changes.extend(b.cycle().await);
    }
    assert_eq!(changes, [Change::Fired(Kind::StaleTelemetry, Warning)]);
}

// SB-21
#[tokio::test]
async fn losing_one_gpu_reports_that_card_and_leaves_the_others_alone() {
    let b = bench().await;
    b.policy(|p| {
        p.gpu_temp.warn = 80.0;
        p.gpu_temp.for_sec = 0;
    });
    let hot_second = |s: &mut NodeSnapshot| s.gpus[1].temp_c = Some(85.0);
    b.run("rig-01", 10, hot_second).await;

    // The first card falls off the bus, so the second is now at position 0.
    let changes = b
        .run("rig-01", 40, |s| {
            hot_second(s);
            s.gpus.remove(0);
            s.gpus[0].index = 0;
        })
        .await;
    assert_eq!(changes, [Change::Fired(Kind::HardwareDropped, Critical)]);
    let firing = b.firing();
    let missing = firing.iter().find(|a| a.kind == Kind::HardwareDropped);
    let message = &missing.unwrap().message;
    assert!(message.contains("choose Accept hardware"), "{message}");
    assert!(missing.unwrap().message.contains("Card 0"));
    let hot = firing.iter().filter(|a| a.kind == Kind::GpuTemp).count();
    assert_eq!(hot, 1);
}

// SB-21
#[tokio::test]
async fn swapping_a_gpu_is_noticed_and_can_be_accepted() {
    let b = bench().await;
    let swapped = |s: &mut NodeSnapshot| {
        s.gpus[0].uuid = Some("GPU-new".into());
        s.gpus[0].pci_bus_id = Some("0000:09:00.0".into());
    };
    assert_eq!(
        b.run("rig-01", 40, swapped).await,
        [Change::Fired(Kind::HardwareDropped, Critical)]
    );
    b.deliver().await;
    let id = b.core.storage.list_nodes().unwrap()[0].config.id;
    b.core.reset_node_baseline(id).unwrap();
    assert_eq!(
        b.run("rig-01", 10, swapped).await,
        [Change::Closed(Kind::HardwareDropped, DeviceRemoved)]
    );
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

#[tokio::test]
async fn a_gpu_whose_uuid_is_briefly_unreadable_is_the_same_gpu() {
    let b = bench().await;
    let changes = b.run("rig-01", 60, |s| s.gpus[0].uuid = None).await;
    assert_eq!(changes, []);
    let node = &b.core.storage.list_nodes().unwrap()[0];
    assert_eq!(node.baseline_gpus.len(), 2);
}

#[tokio::test]
async fn a_gpu_first_seen_without_a_uuid_is_not_counted_twice() {
    let b = Bench::new();
    b.add("rig-01");
    b.run("rig-01", 10, |s| s.gpus[0].uuid = None).await;
    assert_eq!(b.run("rig-01", 60, |_| {}).await, []);
    let node = &b.core.storage.list_nodes().unwrap()[0];
    assert_eq!(node.baseline_gpus.len(), 2);
}

#[tokio::test]
async fn an_id_invented_by_an_old_node_does_not_leave_a_missing_gpu() {
    let b = bench().await;
    let id = |s: &NodeSnapshot| format!("amd-{}", s.gpus[0].pci_bus_id.as_ref().unwrap());
    b.run("rig-01", 10, |s| s.gpus[0].uuid = Some(id(s))).await;
    b.run("rig-01", 60, |_| {}).await;
    let node = &b.core.storage.list_nodes().unwrap()[0];
    assert_eq!(node.baseline_gpus.len(), 2);
    assert_eq!(b.firing(), []);
}

#[tokio::test]
async fn a_suspended_gpu_is_not_hot() {
    let b = bench().await;
    b.policy(|p| p.gpu_temp.for_sec = 0);
    let hot = |s: &mut NodeSnapshot| s.gpus[1].temp_c = Some(99.0);
    b.run("rig-01", 10, hot).await;
    let changes = b
        .run("rig-01", 10, |s| {
            let g = s.gpus.remove(1).without_readings();
            s.gpus.push(g);
            s.gpus[1].power_state = GpuPowerState::Suspended;
        })
        .await;
    assert_eq!(changes, [Change::Closed(Kind::GpuTemp, Recovered)]);
}

#[tokio::test]
async fn sensor_errors_fire_and_end_with_the_error() {
    let b = bench().await;
    let failing = |s: &mut NodeSnapshot| s.sensor_errors = vec![sensor_error("nvml_init_failed")];
    assert_eq!(
        b.run("rig-01", 10, failing).await,
        [Change::Fired(Kind::SensorError, Critical)]
    );
    assert_eq!(
        b.run("rig-01", 10, |_| {}).await,
        [Change::Closed(Kind::SensorError, Recovered)]
    );
}

// SB-30, for nodes that have not been upgraded yet
#[tokio::test]
async fn a_machine_without_a_cpu_sensor_does_not_alert() {
    let b = Bench::new();
    b.add("vm");
    let changes = b
        .run("vm", 120, |s| {
            s.cpu.temp_c = None;
            s.sensor_errors = vec![sensor_error("missing_cpu_temp_sensor")];
        })
        .await;
    assert_eq!(changes, []);
}

#[tokio::test]
async fn a_failed_memory_read_is_not_zero_use() {
    let b = bench().await;
    b.policy(|p| p.memory_usage_pct.for_sec = 0);
    b.run("rig-01", 10, |s| s.memory.usage_pct = 99.0).await;
    let failed = |s: &mut NodeSnapshot| {
        s.memory.total_bytes = 0;
        s.memory.usage_pct = 0.0;
    };
    assert_eq!(b.run("rig-01", 10, failed).await, []);
    assert_eq!(b.firing().len(), 1);
}

#[tokio::test]
async fn an_override_changes_only_what_it_names() {
    let b = bench().await;
    let ov = AlarmPolicyOverride {
        cpu_temp: Some(ThresholdOverride {
            warn: Some(70.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    b.core.update_host_alarm_override("rig-01", &ov).unwrap();
    // A later change for the whole fleet still reaches this host.
    b.policy(|p| p.cpu_temp.for_sec = 0);
    assert_eq!(
        b.run("rig-01", 10, cpu(72.0)).await,
        [Change::Fired(Kind::CpuTemp, Warning)]
    );
}

#[tokio::test]
async fn setting_the_clock_back_does_not_freeze_the_timers() {
    let b = bench().await;
    b.run("rig-01", 10, cpu(99.0)).await;
    b.clock.set_back(3600);
    assert!(
        b.run("rig-01", 30, cpu(99.0))
            .await
            .contains(&Change::Fired(Kind::CpuTemp, Critical))
    );
}

#[tokio::test]
async fn alerts_survive_a_restart_of_the_monitor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let b = Bench::on(Storage::open(&path).unwrap());
    b.enable_telegram(true);
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.add("rig-01");
    b.run("rig-01", 10, cpu(99.0)).await;
    b.deliver().await;
    let before = b.firing();

    let again = Bench::on(Storage::open(&path).unwrap());
    again.clock.advance(20);
    assert_eq!(again.run("rig-01", 10, cpu(99.0)).await, []);
    assert_eq!(again.deliver().await, Vec::<String>::new());
    assert_eq!(again.firing()[0].id, before[0].id);
}

#[tokio::test]
async fn an_error_listed_twice_is_one_alert_and_does_not_stop_the_fleet() {
    let b = Bench::new();
    b.add("rig-01");
    b.add("rig-02");
    b.policy(|p| p.cpu_temp.for_sec = 0);
    for _ in 0..12 {
        b.clock.advance(10);
        b.report("rig-01", |s| {
            for file in ["gpu_busy_percent", "mem_info_vram_used"] {
                let mut e = sensor_error("amd_drm_read_error");
                e.message = format!("Failed reading {file}");
                s.sensor_errors.push(e);
            }
        });
        b.report("rig-02", |s| s.cpu.temp_c = Some(105.0));
        b.poll().await;
    }
    let firing = b.firing();
    let kinds: Vec<_> = firing.iter().map(|a| (a.host.as_str(), a.kind)).collect();
    assert!(kinds.contains(&("rig-02", Kind::CpuTemp)), "{kinds:?}");
    let errors: Vec<_> = firing
        .iter()
        .filter(|a| a.kind == Kind::SensorError)
        .collect();
    assert_eq!(errors.len(), 1);
    let message = &errors[0].message;
    assert!(
        message.contains("gpu_busy_percent") && message.contains("vram_used"),
        "{message}"
    );
}

#[tokio::test]
async fn two_gpus_that_claim_one_id_do_not_stop_the_fleet() {
    let b = Bench::new();
    b.add("rig-01");
    b.policy(|p| p.gpu_temp.for_sec = 0);
    let changes = b
        .run("rig-01", 60, |s| {
            for g in &mut s.gpus {
                g.uuid = Some("GPU-same".into());
                g.temp_c = Some(99.0);
            }
        })
        .await;
    assert_eq!(changes, [Change::Fired(Kind::GpuTemp, Critical)]);
}

#[tokio::test]
async fn trouble_with_one_host_leaves_the_others_monitored() {
    let b = Bench::new();
    let broken = b.add("rig-01");
    b.add("rig-02");
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.core.storage.execute(&format!(
        "CREATE TRIGGER broken BEFORE INSERT ON alerts WHEN NEW.node_id = {broken}
         BEGIN SELECT RAISE(ABORT, 'broken on purpose'); END"
    ));
    b.clock.advance(10);
    for host in ["rig-01", "rig-02"] {
        b.report(host, |s| s.cpu.temp_c = Some(105.0));
    }
    let error = b.core.run_poll_cycle().await.unwrap_err().to_string();
    assert!(error.contains("broken on purpose"), "{error}");
    let hosts: Vec<_> = b.firing().into_iter().map(|a| a.host).collect();
    assert_eq!(hosts, ["rig-02"]);
}

#[tokio::test]
async fn accepting_the_loss_of_the_cpu_sensor_closes_its_alerts() {
    let b = bench().await;
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.run("rig-01", 10, cpu(99.0)).await;
    let gone = |s: &mut NodeSnapshot| s.cpu.temp_c = None;
    b.run("rig-01", 60, gone).await;
    let mut kinds: Vec<_> = b.firing().iter().map(|a| a.kind.as_str()).collect();
    kinds.sort();
    assert_eq!(kinds, ["cpu_temp", "hardware_dropped"]);

    let id = b.core.storage.list_nodes().unwrap()[0].config.id;
    b.core.reset_node_baseline(id).unwrap();
    b.run("rig-01", 10, gone).await;
    assert_eq!(b.firing(), []);
}

#[tokio::test]
async fn single_sensor_errors_do_not_add_up_to_a_lasting_one() {
    let b = bench().await;
    b.policy(|p| p.sensor_error_for_sec = 60);
    let mut changes = Vec::new();
    for _ in 0..30 {
        changes.extend(
            b.run("rig-01", 10, |s| {
                s.sensor_errors = vec![sensor_error("hwmon_read_error")]
            })
            .await,
        );
        changes.extend(b.run("rig-01", 10, |_| {}).await);
    }
    assert_eq!(changes, []);
}

#[tokio::test]
async fn a_slowly_polled_host_is_offline_in_the_status_and_the_alerts_alike() {
    let b = Bench::new();
    let id = b.add("rig-01");
    let mut slow = node("rig-01");
    slow.poll_interval_sec = Some(300);
    b.core.update_node(id, &slow).unwrap();
    b.run("rig-01", 300, |_| {}).await;
    b.fail("rig-01");
    let mut offline_seen = false;
    for _ in 0..90 {
        b.cycle().await;
        let host = b.core.fleet_summary(ReadScope::LOCAL).unwrap();
        let status = host.hosts[0].status;
        let alert = b.firing().into_iter().find(|a| a.kind == Kind::HostOffline);
        assert_eq!(status == HostStatus::Offline, alert.is_some());
        if let Some(alert) = alert {
            offline_seen = true;
            assert!(!alert.no_data, "failed polls are the evidence");
        }
    }
    assert!(offline_seen);
}

#[tokio::test]
async fn one_missed_poll_of_a_slowly_polled_host_is_not_an_outage() {
    let b = Bench::new();
    let id = b.add("rig-01");
    let mut slow = node("rig-01");
    slow.poll_interval_sec = Some(300);
    b.core.update_node(id, &slow).unwrap();
    b.run("rig-01", 300, |_| {}).await;

    b.fail("rig-01");
    let mut changes = Vec::new();
    for _ in 0..30 {
        changes.extend(b.cycle().await);
    }
    let host = &b.core.storage.list_nodes().unwrap()[0];
    assert_eq!(host.consecutive_failures, 1, "exactly one poll was due");
    changes.extend(b.run("rig-01", 300, |_| {}).await);
    assert_eq!(changes, []);
}
