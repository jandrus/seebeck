use chrono::{DateTime, Utc};
use seebeck_protocol::{
    AlarmPolicy, AlertConditionKind, AlertEvent, AlertSeverity, GpuPowerState, SilenceRecord,
    ThresholdPair,
};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::storage::{Storage, StorageError, StoredNodeRuntime};

#[derive(Debug, Clone)]
pub enum AlertTransition {
    Fired(AlertEvent),
    Renotify(AlertEvent),
    Resolved(AlertEvent),
}

#[derive(Debug, Clone)]
struct CandidateBreach {
    fingerprint: String,
    host: String,
    device: Option<String>,
    kind: AlertConditionKind,
    severity: AlertSeverity,
    metric: String,
    value: Option<f64>,
    threshold: Option<f64>,
    message: String,
    for_sec: u64,
}

/// Stateful alarm evaluation engine tracking `for_sec` pending durations and hysteresis.
#[derive(Default)]
pub struct AlertEngine {
    pending_since: Mutex<HashMap<String, DateTime<Utc>>>,
}

impl AlertEngine {
    pub fn evaluate_fleet(
        &self,
        storage: &Storage,
        nodes: &[StoredNodeRuntime],
        now: DateTime<Utc>,
    ) -> Result<Vec<AlertTransition>, StorageError> {
        let silences = storage.list_active_silences(now)?;
        let existing_firing = storage.get_firing_alerts_with_notify_ts()?;
        let firing_map: HashMap<String, (AlertEvent, Option<DateTime<Utc>>)> = existing_firing
            .into_iter()
            .map(|r| (r.alert.fingerprint.clone(), (r.alert, r.last_notified_at)))
            .collect();

        let mut active_candidates: Vec<CandidateBreach> = Vec::new();
        let mut policy_by_host: HashMap<String, AlarmPolicy> = HashMap::new();

        for node in nodes {
            if !node.config.enabled {
                continue;
            }
            let host = &node.config.name;
            let policy = storage.get_effective_alarm_policy(host)?;
            policy_by_host.insert(host.clone(), policy.clone());

            // 1. Offline check
            let offline_breach = check_offline(node, &policy, now);
            let is_offline = offline_breach.is_some();
            if let Some(b) = offline_breach {
                active_candidates.push(b);
            }

            // Do not fire stale metric thresholds while node is offline
            if is_offline {
                continue;
            }

            let Some(snap) = &node.latest_snapshot else {
                continue;
            };

            // 2. Stale telemetry / high scrape latency
            if policy.stale_telemetry_enabled {
                let age_sec = (now - snap.collected_at).num_seconds().max(0) as u64;
                if age_sec > policy.stale_after_sec {
                    active_candidates.push(CandidateBreach {
                        fingerprint: format!("{host}::stale_telemetry"),
                        host: host.clone(),
                        device: None,
                        kind: AlertConditionKind::StaleTelemetry,
                        severity: AlertSeverity::Warning,
                        metric: "telemetry.age_sec".into(),
                        value: Some(age_sec as f64),
                        threshold: Some(policy.stale_after_sec as f64),
                        message: format!(
                            "Telemetry on {host} is stale ({age_sec}s old, limit {}s)",
                            policy.stale_after_sec
                        ),
                        for_sec: 0,
                    });
                } else if let Some(lat) = node.last_latency_ms
                    && lat > policy.high_latency_ms
                {
                    active_candidates.push(CandidateBreach {
                        fingerprint: format!("{host}::high_latency"),
                        host: host.clone(),
                        device: None,
                        kind: AlertConditionKind::StaleTelemetry,
                        severity: AlertSeverity::Warning,
                        metric: "scrape.latency_ms".into(),
                        value: Some(lat as f64),
                        threshold: Some(policy.high_latency_ms as f64),
                        message: format!(
                            "High scrape latency on {host}: {lat}ms (limit {}ms)",
                            policy.high_latency_ms
                        ),
                        for_sec: 30,
                    });
                }
            }

            // 3. CPU Temperature
            if let Some(temp_c) = snap.cpu.temp_c {
                let fp = format!("{host}::cpu_temp");
                let already_firing = firing_map.contains_key(&fp);
                if let Some((sev, thr)) = eval_threshold(
                    temp_c,
                    &policy.cpu_temp,
                    policy.hysteresis_c,
                    already_firing,
                ) {
                    active_candidates.push(CandidateBreach {
                        fingerprint: fp,
                        host: host.clone(),
                        device: Some(snap.cpu.model.clone()),
                        kind: AlertConditionKind::CpuTemp,
                        severity: sev,
                        metric: "cpu.temp_c".into(),
                        value: Some(temp_c),
                        threshold: Some(thr),
                        message: format!(
                            "CPU temperature on {host} ({}) is {temp_c:.1}°C (threshold {thr:.1}°C)",
                            snap.cpu.model
                        ),
                        for_sec: policy.cpu_temp.for_sec,
                    });
                }
            }

            // 4. CPU Usage %
            if let Some(usage) = snap.cpu.usage_pct {
                let fp = format!("{host}::cpu_usage");
                let already_firing = firing_map.contains_key(&fp);
                if let Some((sev, thr)) = eval_threshold(
                    usage,
                    &policy.cpu_usage_pct,
                    policy.hysteresis_pct,
                    already_firing,
                ) {
                    active_candidates.push(CandidateBreach {
                        fingerprint: fp,
                        host: host.clone(),
                        device: Some(snap.cpu.model.clone()),
                        kind: AlertConditionKind::CpuUsage,
                        severity: sev,
                        metric: "cpu.usage_pct".into(),
                        value: Some(usage),
                        threshold: Some(thr),
                        message: format!(
                            "CPU utilization on {host} is {usage:.1}% (threshold {thr:.1}%)"
                        ),
                        for_sec: policy.cpu_usage_pct.for_sec,
                    });
                }
            }

            // 5. Memory Usage %
            {
                let fp = format!("{host}::memory_usage");
                let already_firing = firing_map.contains_key(&fp);
                if let Some((sev, thr)) = eval_threshold(
                    snap.memory.usage_pct,
                    &policy.memory_usage_pct,
                    policy.hysteresis_pct,
                    already_firing,
                ) {
                    active_candidates.push(CandidateBreach {
                        fingerprint: fp,
                        host: host.clone(),
                        device: None,
                        kind: AlertConditionKind::MemoryUsage,
                        severity: sev,
                        metric: "memory.usage_pct".into(),
                        value: Some(snap.memory.usage_pct),
                        threshold: Some(thr),
                        message: format!(
                            "Memory utilization on {host} is {:.1}% (threshold {thr:.1}%)",
                            snap.memory.usage_pct
                        ),
                        for_sec: policy.memory_usage_pct.for_sec,
                    });
                }
            }

            // 6. Per-GPU alarms (Temp, Hotspot, Util High, Util Idle, VRAM)
            for gpu in &snap.gpus {
                let dev_label = format!("GPU {} ({})", gpu.index, gpu.model);

                if let Some(t) = gpu.temp_c {
                    let fp = format!("{host}::gpu:{}:temp", gpu.index);
                    let already_firing = firing_map.contains_key(&fp);
                    if let Some((sev, thr)) = eval_threshold(
                        t,
                        &policy.gpu_temp,
                        policy.hysteresis_c,
                        already_firing,
                    ) {
                        active_candidates.push(CandidateBreach {
                            fingerprint: fp,
                            host: host.clone(),
                            device: Some(dev_label.clone()),
                            kind: AlertConditionKind::GpuTemp,
                            severity: sev,
                            metric: format!("gpu.{}.temp_c", gpu.index),
                            value: Some(t),
                            threshold: Some(thr),
                            message: format!(
                                "{dev_label} on {host} temperature is {t:.1}°C (threshold {thr:.1}°C)"
                            ),
                            for_sec: policy.gpu_temp.for_sec,
                        });
                    }
                }

                if let Some(ht) = gpu.hotspot_temp_c {
                    let fp = format!("{host}::gpu:{}:hotspot", gpu.index);
                    let already_firing = firing_map.contains_key(&fp);
                    if let Some((sev, thr)) = eval_threshold(
                        ht,
                        &policy.gpu_hotspot_temp,
                        policy.hysteresis_c,
                        already_firing,
                    ) {
                        active_candidates.push(CandidateBreach {
                            fingerprint: fp,
                            host: host.clone(),
                            device: Some(dev_label.clone()),
                            kind: AlertConditionKind::GpuHotspotTemp,
                            severity: sev,
                            metric: format!("gpu.{}.hotspot_temp_c", gpu.index),
                            value: Some(ht),
                            threshold: Some(thr),
                            message: format!(
                                "{dev_label} on {host} hotspot temperature is {ht:.1}°C (threshold {thr:.1}°C)"
                            ),
                            for_sec: policy.gpu_hotspot_temp.for_sec,
                        });
                    }
                }

                if let Some(util) = gpu.util_pct {
                    let fp_high = format!("{host}::gpu:{}:util_high", gpu.index);
                    let already_high = firing_map.contains_key(&fp_high);
                    if let Some((sev, thr)) = eval_threshold(
                        util,
                        &policy.gpu_usage_high_pct,
                        policy.hysteresis_pct,
                        already_high,
                    ) {
                        active_candidates.push(CandidateBreach {
                            fingerprint: fp_high,
                            host: host.clone(),
                            device: Some(dev_label.clone()),
                            kind: AlertConditionKind::GpuUsageHigh,
                            severity: sev,
                            metric: format!("gpu.{}.util_pct", gpu.index),
                            value: Some(util),
                            threshold: Some(thr),
                            message: format!(
                                "{dev_label} on {host} utilization is {util:.1}% (threshold {thr:.1}%)"
                            ),
                            for_sec: policy.gpu_usage_high_pct.for_sec,
                        });
                    }

                    if policy.gpu_usage_idle_enabled
                        && gpu.power_state != GpuPowerState::Suspended
                        && util <= policy.gpu_usage_idle_below_pct
                    {
                        active_candidates.push(CandidateBreach {
                            fingerprint: format!("{host}::gpu:{}:util_idle", gpu.index),
                            host: host.clone(),
                            device: Some(dev_label.clone()),
                            kind: AlertConditionKind::GpuUsageIdle,
                            severity: AlertSeverity::Warning,
                            metric: format!("gpu.{}.util_pct", gpu.index),
                            value: Some(util),
                            threshold: Some(policy.gpu_usage_idle_below_pct),
                            message: format!(
                                "{dev_label} on {host} has been idle ({util:.1}% <= {:.1}%)",
                                policy.gpu_usage_idle_below_pct
                            ),
                            for_sec: policy.gpu_usage_idle_for_sec,
                        });
                    }
                }

                if let Some(vp) = gpu.vram_pct {
                    let fp = format!("{host}::gpu:{}:vram", gpu.index);
                    let already_firing = firing_map.contains_key(&fp);
                    if let Some((sev, thr)) = eval_threshold(
                        vp,
                        &policy.gpu_vram_pct,
                        policy.hysteresis_pct,
                        already_firing,
                    ) {
                        active_candidates.push(CandidateBreach {
                            fingerprint: fp,
                            host: host.clone(),
                            device: Some(dev_label.clone()),
                            kind: AlertConditionKind::GpuVramUsage,
                            severity: sev,
                            metric: format!("gpu.{}.vram_pct", gpu.index),
                            value: Some(vp),
                            threshold: Some(thr),
                            message: format!(
                                "{dev_label} on {host} VRAM usage is {vp:.1}% (threshold {thr:.1}%)"
                            ),
                            for_sec: policy.gpu_vram_pct.for_sec,
                        });
                    }
                }
            }

            // 7. Sensor Errors reported by the node
            if policy.sensor_error_enabled {
                for err in &snap.sensor_errors {
                    let dev = err.device.clone().unwrap_or_else(|| err.component.clone());
                    let fp = format!("{host}::sensor_error:{}:{}", err.code, dev);
                    active_candidates.push(CandidateBreach {
                        fingerprint: fp,
                        host: host.clone(),
                        device: Some(dev),
                        kind: AlertConditionKind::SensorError,
                        severity: if err.code == "nvml_init_failed" {
                            AlertSeverity::Critical
                        } else {
                            AlertSeverity::Warning
                        },
                        metric: format!("sensor_error.{}", err.code),
                        value: None,
                        threshold: None,
                        message: format!(
                            "Sensor error on {host} [{}]: {}",
                            err.code, err.message
                        ),
                        for_sec: policy.sensor_error_for_sec,
                    });
                }
            }

            // 8. Hardware Drop Detection (GPU disappeared from PCI/driver or CPU temp vanished)
            if policy.hardware_drop_enabled {
                if let Some(expected_gpus) = node.baseline_gpu_count {
                    let current = snap.gpus.len() as u32;
                    if current < expected_gpus {
                        let current_uuids: HashSet<&str> = snap
                            .gpus
                            .iter()
                            .filter_map(|g| g.uuid.as_deref())
                            .collect();
                        let missing: Vec<&str> = node
                            .baseline_gpu_uuids
                            .iter()
                            .map(String::as_str)
                            .filter(|u| !current_uuids.contains(u))
                            .collect();
                        let missing_note = if missing.is_empty() {
                            String::new()
                        } else {
                            format!(" (missing UUIDs: {})", missing.join(", "))
                        };
                        active_candidates.push(CandidateBreach {
                            fingerprint: format!("{host}::hardware_drop:gpu_count"),
                            host: host.clone(),
                            device: Some("gpu_inventory".into()),
                            kind: AlertConditionKind::HardwareDropped,
                            severity: AlertSeverity::Critical,
                            metric: "gpu.count".into(),
                            value: Some(f64::from(current)),
                            threshold: Some(f64::from(expected_gpus)),
                            message: format!(
                                "GPU count dropped on {host}: detected {current}, previously saw {expected_gpus}{missing_note}"
                            ),
                            for_sec: 30,
                        });
                    }
                }
                if node.baseline_has_cpu_temp && snap.cpu.temp_c.is_none() {
                    active_candidates.push(CandidateBreach {
                        fingerprint: format!("{host}::hardware_drop:cpu_temp"),
                        host: host.clone(),
                        device: Some(snap.cpu.model.clone()),
                        kind: AlertConditionKind::HardwareDropped,
                        severity: AlertSeverity::Warning,
                        metric: "cpu.temp_c".into(),
                        value: None,
                        threshold: None,
                        message: format!(
                            "CPU temperature sensor disappeared on {host} ({})",
                            snap.cpu.model
                        ),
                        for_sec: 30,
                    });
                }
            }
        }

        // Apply pending `for_sec` durations & compute transitions
        let mut transitions = Vec::new();
        let mut seen_candidate_fps: HashSet<String> = HashSet::new();
        let mut still_firing_fps: HashSet<String> = HashSet::new();
        let mut pending = self.pending_since.lock().unwrap_or_else(|e| e.into_inner());

        for cand in active_candidates {
            seen_candidate_fps.insert(cand.fingerprint.clone());
            let onset = *pending.entry(cand.fingerprint.clone()).or_insert(now);
            let elapsed_sec = (now - onset).num_seconds().max(0) as u64;
            let already_firing = firing_map.contains_key(&cand.fingerprint);

            if !already_firing && elapsed_sec < cand.for_sec {
                continue;
            }

            let silenced = is_silenced(&cand.host, cand.kind, &silences);
            let (alert, newly_fired) = storage.upsert_firing_alert(
                &cand.fingerprint,
                &cand.host,
                cand.device.as_deref(),
                cand.kind,
                cand.severity,
                &cand.metric,
                cand.value,
                cand.threshold,
                &cand.message,
                silenced,
                now,
            )?;
            still_firing_fps.insert(cand.fingerprint.clone());

            if newly_fired {
                if !silenced {
                    storage.mark_alert_notified(alert.id, now)?;
                    transitions.push(AlertTransition::Fired(alert));
                }
            } else if !silenced {
                let renotify_min = policy_by_host
                    .get(&cand.host)
                    .map(|p| p.renotify_interval_min)
                    .unwrap_or(60);
                if renotify_min > 0 {
                    let last_notified = firing_map
                        .get(&cand.fingerprint)
                        .and_then(|(_, ts)| *ts)
                        .unwrap_or(alert.started_at);
                    if (now - last_notified).num_minutes() >= i64::from(renotify_min) {
                        storage.mark_alert_notified(alert.id, now)?;
                        transitions.push(AlertTransition::Renotify(alert));
                    }
                }
            }
        }

        // Clear pending timers for cleared candidates
        pending.retain(|fp, _| seen_candidate_fps.contains(fp));

        // Resolve any previously firing alerts no longer active
        for (fp, (prev_alert, _)) in firing_map {
            if !still_firing_fps.contains(&fp)
                && let Some(resolved) = storage.resolve_alert(&fp, now)?
                && !prev_alert.silenced
            {
                transitions.push(AlertTransition::Resolved(resolved));
            }
        }

        Ok(transitions)
    }
}

fn check_offline(
    node: &StoredNodeRuntime,
    policy: &AlarmPolicy,
    now: DateTime<Utc>,
) -> Option<CandidateBreach> {
    if !policy.offline_enabled || node.consecutive_failures == 0 {
        return None;
    }
    let failed_sec = node
        .first_failure_at
        .map(|t| (now - t).num_seconds().max(0) as u64)
        .unwrap_or(0);
    if node.consecutive_failures >= policy.offline_after_failures
        || failed_sec >= policy.offline_after_sec
    {
        let reason = node
            .last_error
            .as_deref()
            .unwrap_or("node unreachable");
        Some(CandidateBreach {
            fingerprint: format!("{}::host_offline", node.config.name),
            host: node.config.name.clone(),
            device: None,
            kind: AlertConditionKind::HostOffline,
            severity: AlertSeverity::Critical,
            metric: "host.online".into(),
            value: Some(0.0),
            threshold: Some(1.0),
            message: format!(
                "Host {} is offline ({} consecutive failures): {reason}",
                node.config.name, node.consecutive_failures
            ),
            for_sec: 0,
        })
    } else {
        None
    }
}

fn eval_threshold(
    value: f64,
    pair: &ThresholdPair,
    hysteresis: f64,
    already_firing: bool,
) -> Option<(AlertSeverity, f64)> {
    if !pair.enabled {
        return None;
    }
    let margin = if already_firing { hysteresis.max(0.0) } else { 0.0 };
    if value >= (pair.crit - margin) {
        Some((AlertSeverity::Critical, pair.crit))
    } else if value >= (pair.warn - margin) {
        Some((AlertSeverity::Warning, pair.warn))
    } else {
        None
    }
}

fn is_silenced(host: &str, kind: AlertConditionKind, silences: &[SilenceRecord]) -> bool {
    silences.iter().any(|s| {
        let host_ok = s.host.as_deref().is_none_or(|h| h == host);
        let kind_ok = s.kind.is_none_or(|k| k == kind);
        host_ok && kind_ok
    })
}
