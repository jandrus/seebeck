use chrono::{DateTime, Duration, Utc};
use seebeck_protocol::{
    AccessSettings, AlarmPolicy, AlertEvent, AlertSeverity, AlertState, AnomalyItem,
    BootstrapAdminRequest, CompareHostEntry, CreateSilenceRequest, CreateUserRequest, FleetCounts,
    FleetGpuEntry, FleetStatus, FleetSummary, GpuVendor, HostDetail, HostRollup, HostStatus,
    MetricHistoryResponse, MonitorHealth, MonitorSettingsView, NodeConfigEntry, NodeConfigUpsert,
    NodeSnapshot, SCHEMA_VERSION, SensorMatch, SilenceRecord, TelegramSettingsUpdate,
    TelegramSettingsView, UpdateUserRequest, UserRole, UserView,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use tracing::warn;

use crate::alerts::{AlertEngine, AlertTransition};
use crate::poller::NodeFetcher;
use crate::storage::{Storage, StorageError, StoredNodeRuntime};
use crate::telegram::AlertNotifier;

/// Seam for deterministic time in unit tests.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Single deep domain module owning polling, storage, alarm evaluation,
/// Telegram delivery, user RBAC, and agent/web projections.
pub struct MonitorCore {
    pub storage: Arc<Storage>,
    pub fetcher: Arc<dyn NodeFetcher>,
    pub notifier: Arc<dyn AlertNotifier>,
    pub clock: Arc<dyn Clock>,
    alert_engine: AlertEngine,
    started_at: Instant,
    raw_retention_days: u32,
}

impl MonitorCore {
    pub fn new(
        storage: Arc<Storage>,
        fetcher: Arc<dyn NodeFetcher>,
        notifier: Arc<dyn AlertNotifier>,
        clock: Arc<dyn Clock>,
        raw_retention_days: u32,
    ) -> Self {
        Self {
            storage,
            fetcher,
            notifier,
            clock,
            alert_engine: AlertEngine::default(),
            started_at: Instant::now(),
            raw_retention_days,
        }
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    // ---------- Polling & Alert Cycle ----------

    pub async fn run_poll_cycle(&self) -> Result<Vec<AlertTransition>, StorageError> {
        let nodes = self.storage.list_nodes_runtime()?;
        let now = self.now();

        let mut handles = Vec::new();
        for node in nodes {
            if !node.config.enabled {
                continue;
            }
            let fetcher = Arc::clone(&self.fetcher);
            let url = node.config.url.clone();
            let id = node.config.id;
            let name = node.config.name.clone();
            handles.push(tokio::spawn(async move {
                (id, name, fetcher.fetch(&url).await)
            }));
        }

        for h in handles {
            if let Ok((id, name, outcome)) = h.await {
                match outcome {
                    Ok(res) => {
                        if let Err(e) = self.storage.record_poll_success(
                            id,
                            &name,
                            &res.snapshot,
                            res.latency_ms,
                            now,
                        ) {
                            warn!(host = %name, "failed recording poll success: {e}");
                        }
                    }
                    Err(err_msg) => {
                        if let Err(e) = self.storage.record_poll_failure(id, &err_msg, now) {
                            warn!(host = %name, "failed recording poll failure: {e}");
                        }
                    }
                }
            }
        }

        let updated_nodes = self.storage.list_nodes_runtime()?;
        let transitions = self
            .alert_engine
            .evaluate_fleet(&self.storage, &updated_nodes, now)?;

        if !transitions.is_empty() {
            let tg_cfg = self.storage.get_telegram_runtime()?;
            for tr in &transitions {
                if let Err(e) = self.notifier.send_transition(&tg_cfg, tr).await {
                    warn!("Telegram notification delivery error: {e}");
                }
            }
        }

        Ok(transitions)
    }

    pub fn prune_old_data(&self) -> Result<usize, StorageError> {
        let cutoff = self.now() - Duration::days(i64::from(self.raw_retention_days.max(1)));
        self.storage.prune_old_samples(cutoff.timestamp())
    }

    pub async fn probe_node_url(&self, url: &str) -> Result<(NodeSnapshot, u64), String> {
        let res = self.fetcher.fetch(url).await?;
        Ok((res.snapshot, res.latency_ms))
    }

    // ---------- Read-Only Fleet Queries (Web UI, CLI, HTTP GET, MCP) ----------

    pub fn fleet_summary(&self) -> Result<FleetSummary, StorageError> {
        let nodes = self.storage.list_nodes_runtime()?;
        let firing = self
            .storage
            .list_alerts(Some(AlertState::Firing), None, 200)?;

        let mut alerts_by_host: HashMap<&str, Vec<&AlertEvent>> = HashMap::new();
        for a in &firing {
            alerts_by_host.entry(a.host.as_str()).or_default().push(a);
        }

        let mut hosts = Vec::with_capacity(nodes.len());
        let mut online_hosts = 0usize;
        let mut offline_hosts = 0usize;
        let mut total_gpus = 0usize;
        let mut nvidia_gpus = 0usize;
        let mut amd_gpus = 0usize;
        let mut mixed_gpu_hosts = 0usize;
        let mut sensor_errors = 0usize;

        for node in &nodes {
            let host_alerts = alerts_by_host
                .get(node.config.name.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let rollup = build_host_rollup(node, host_alerts);
            if rollup.status == HostStatus::Offline {
                offline_hosts += 1;
            } else {
                online_hosts += 1;
            }
            total_gpus += rollup.gpu_count;
            nvidia_gpus += rollup.nvidia_gpu_count;
            amd_gpus += rollup.amd_gpu_count;
            if rollup.nvidia_gpu_count > 0 && rollup.amd_gpu_count > 0 {
                mixed_gpu_hosts += 1;
            }
            sensor_errors += rollup.sensor_error_count;
            hosts.push(rollup);
        }

        // Anomalies hoisted first, sorted critical -> warning
        let mut anomalies: Vec<AnomalyItem> = firing
            .iter()
            .map(|a| AnomalyItem {
                host: a.host.clone(),
                severity: a.severity,
                kind: a.kind,
                metric: a.metric.clone(),
                device: a.device.clone(),
                value: a.value,
                threshold: a.threshold,
                message: a.message.clone(),
                since: a.started_at,
            })
            .collect();
        anomalies.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.host.cmp(&b.host)));

        let fleet_status = if anomalies
            .iter()
            .any(|a| a.severity == AlertSeverity::Critical)
            || offline_hosts > 0
        {
            FleetStatus::Critical
        } else if !anomalies.is_empty() || sensor_errors > 0 {
            FleetStatus::Degraded
        } else {
            FleetStatus::Healthy
        };

        Ok(FleetSummary {
            schema_version: SCHEMA_VERSION,
            generated_at: self.now(),
            fleet_status,
            counts: FleetCounts {
                total_hosts: hosts.len(),
                online_hosts,
                offline_hosts,
                total_gpus,
                nvidia_gpus,
                amd_gpus,
                mixed_gpu_hosts,
                firing_alerts: firing.len(),
                sensor_errors,
            },
            anomalies,
            hosts,
        })
    }

    pub fn list_gpus(
        &self,
        host_filter: Option<&str>,
        vendor_filter: Option<GpuVendor>,
    ) -> Result<Vec<FleetGpuEntry>, StorageError> {
        let summary = self.fleet_summary()?;
        let status_map: HashMap<String, HostStatus> = summary
            .hosts
            .into_iter()
            .map(|h| (h.host, h.status))
            .collect();
        let nodes = self.storage.list_nodes_runtime()?;

        let mut out = Vec::new();
        for node in nodes {
            if let Some(hf) = host_filter
                && node.config.name != hf
            {
                continue;
            }
            let status = status_map
                .get(&node.config.name)
                .copied()
                .unwrap_or(HostStatus::Offline);
            if let Some(snap) = node.latest_snapshot {
                for gpu in snap.gpus {
                    if let Some(vf) = vendor_filter
                        && gpu.vendor != vf
                    {
                        continue;
                    }
                    out.push(FleetGpuEntry {
                        host: node.config.name.clone(),
                        host_status: status,
                        gpu,
                    });
                }
            }
        }
        Ok(out)
    }

    pub fn inspect_host(&self, host: &str) -> Result<HostDetail, StorageError> {
        let nodes = self.storage.list_nodes_runtime()?;
        let node = nodes
            .into_iter()
            .find(|n| n.config.name == host)
            .ok_or_else(|| StorageError::NotFound(format!("host '{host}'")))?;
        let active_alerts = self
            .storage
            .list_alerts(Some(AlertState::Firing), Some(host), 100)?;
        let alert_refs: Vec<&AlertEvent> = active_alerts.iter().collect();
        let rollup = build_host_rollup(&node, &alert_refs);
        let effective_policy = self.storage.get_effective_alarm_policy(host)?;
        Ok(HostDetail {
            rollup,
            snapshot: node.latest_snapshot,
            active_alerts,
            effective_policy,
        })
    }

    pub fn query_history(
        &self,
        host: &str,
        metric: &str,
        gpu_index: Option<u32>,
        window: &str,
        max_points: usize,
    ) -> Result<MetricHistoryResponse, StorageError> {
        let dur = parse_window(window)?;
        let since_ts = (self.now() - dur).timestamp();
        let points = self
            .storage
            .query_metric_history(host, metric, gpu_index, since_ts, max_points)?;

        let (min, avg, p95, max) = summarize_series(&points);
        Ok(MetricHistoryResponse {
            host: host.to_string(),
            metric: metric.to_string(),
            gpu_index,
            window: window.to_string(),
            min,
            avg,
            p95,
            max,
            points,
        })
    }

    pub fn compare_hosts(
        &self,
        metric: &str,
        limit: usize,
    ) -> Result<Vec<CompareHostEntry>, StorageError> {
        let summary = self.fleet_summary()?;
        let mut entries = Vec::new();
        match metric {
            "cpu_temp_c" | "cpu_pct" | "mem_pct" => {
                for h in summary.hosts {
                    let val = match metric {
                        "cpu_temp_c" => h.cpu_temp_c,
                        "cpu_pct" => h.cpu_pct,
                        "mem_pct" => h.mem_pct,
                        _ => None,
                    };
                    if let Some(value) = val {
                        entries.push(CompareHostEntry {
                            host: h.host,
                            device: h.cpu_model,
                            metric: metric.to_string(),
                            value,
                            status: h.status,
                        });
                    }
                }
            }
            "gpu_temp_c" | "gpu_util_pct" | "gpu_vram_pct" | "gpu_power_watts" => {
                let gpus = self.list_gpus(None, None)?;
                for g in gpus {
                    let val = match metric {
                        "gpu_temp_c" => g.gpu.temp_c,
                        "gpu_util_pct" => g.gpu.util_pct,
                        "gpu_vram_pct" => g.gpu.vram_pct,
                        "gpu_power_watts" => g.gpu.power_watts,
                        _ => None,
                    };
                    if let Some(value) = val {
                        entries.push(CompareHostEntry {
                            host: g.host,
                            device: Some(format!("GPU {} ({})", g.gpu.index, g.gpu.model)),
                            metric: metric.to_string(),
                            value,
                            status: g.host_status,
                        });
                    }
                }
            }
            _ => {
                return Err(StorageError::Validation(format!(
                    "unsupported compare metric '{metric}'"
                )));
            }
        }
        entries.sort_by(|a, b| b.value.total_cmp(&a.value));
        entries.truncate(limit.clamp(1, 100));
        Ok(entries)
    }

    pub fn search_sensors(
        &self,
        vendor: Option<&str>,
        min_temp_c: Option<f64>,
        min_util_pct: Option<f64>,
        min_vram_pct: Option<f64>,
    ) -> Result<Vec<SensorMatch>, StorageError> {
        let nodes = self.storage.list_nodes_runtime()?;
        let vendor_l = vendor.map(|v| v.to_ascii_lowercase());
        let mut out = Vec::new();

        for node in nodes {
            let Some(snap) = node.latest_snapshot else {
                continue;
            };
            let cpu_v = format!("{:?}", snap.cpu.vendor).to_ascii_lowercase();
            let cpu_match = vendor_l.as_deref().is_none_or(|v| v == cpu_v)
                && min_temp_c.is_none_or(|t| snap.cpu.temp_c.is_some_and(|x| x >= t))
                && min_util_pct.is_none_or(|u| snap.cpu.usage_pct.is_some_and(|x| x >= u))
                && min_vram_pct.is_none();
            if cpu_match {
                out.push(SensorMatch {
                    host: node.config.name.clone(),
                    sensor_type: "cpu".into(),
                    device: snap.cpu.model.clone(),
                    vendor: Some(cpu_v),
                    temp_c: snap.cpu.temp_c,
                    util_pct: snap.cpu.usage_pct,
                    vram_pct: None,
                });
            }

            for gpu in snap.gpus {
                let gv = format!("{:?}", gpu.vendor).to_ascii_lowercase();
                let gpu_match = vendor_l.as_deref().is_none_or(|v| v == gv)
                    && min_temp_c.is_none_or(|t| gpu.temp_c.is_some_and(|x| x >= t))
                    && min_util_pct.is_none_or(|u| gpu.util_pct.is_some_and(|x| x >= u))
                    && min_vram_pct.is_none_or(|vp| gpu.vram_pct.is_some_and(|x| x >= vp));
                if gpu_match {
                    out.push(SensorMatch {
                        host: node.config.name.clone(),
                        sensor_type: "gpu".into(),
                        device: format!("GPU {}: {}", gpu.index, gpu.model),
                        vendor: Some(gv),
                        temp_c: gpu.temp_c,
                        util_pct: gpu.util_pct,
                        vram_pct: gpu.vram_pct,
                    });
                }
            }
        }
        Ok(out)
    }

    pub fn health(&self) -> Result<MonitorHealth, StorageError> {
        let summary = self.fleet_summary()?;
        Ok(MonitorHealth {
            status: "ok".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            schema_version: SCHEMA_VERSION,
            uptime_sec: self.started_at.elapsed().as_secs(),
            hosts_configured: summary.counts.total_hosts,
            hosts_online: summary.counts.online_hosts,
            alerts_firing: summary.counts.firing_alerts,
            db_size_bytes: self.storage.db_size_bytes(),
        })
    }

    // ---------- Settings, Telegram, Nodes, Silences & Users ----------

    pub fn get_settings_redacted(&self) -> Result<MonitorSettingsView, StorageError> {
        let nodes = self
            .storage
            .list_nodes_runtime()?
            .into_iter()
            .map(|n| n.config)
            .collect();
        Ok(MonitorSettingsView {
            access: self.storage.get_access_settings()?,
            alarms: self.storage.get_alarm_policy()?,
            telegram: self.storage.get_telegram_view()?,
            nodes,
            host_overrides: self.storage.list_host_overrides()?,
        })
    }

    pub fn update_access_settings(
        &self,
        access: &AccessSettings,
    ) -> Result<AccessSettings, StorageError> {
        self.storage.set_access_settings(access)?;
        Ok(access.clone())
    }

    pub fn update_alarm_policy(&self, policy: &AlarmPolicy) -> Result<AlarmPolicy, StorageError> {
        self.storage.set_alarm_policy(policy)?;
        Ok(policy.clone())
    }

    pub fn update_host_alarm_override(
        &self,
        host: &str,
        policy: &AlarmPolicy,
    ) -> Result<(), StorageError> {
        self.storage
            .set_host_alarm_override(host, policy, self.now())
    }

    pub fn clear_host_alarm_override(&self, host: &str) -> Result<(), StorageError> {
        self.storage.delete_host_alarm_override(host)
    }

    pub fn update_telegram(
        &self,
        upd: &TelegramSettingsUpdate,
    ) -> Result<TelegramSettingsView, StorageError> {
        self.storage.update_telegram(upd)
    }

    pub async fn test_telegram(&self) -> Result<String, String> {
        let cfg = self
            .storage
            .get_telegram_runtime()
            .map_err(|e| e.to_string())?;
        self.notifier.send_test(&cfg).await
    }

    pub fn upsert_node(
        &self,
        id: Option<i64>,
        req: &NodeConfigUpsert,
    ) -> Result<NodeConfigEntry, StorageError> {
        self.storage.upsert_node(id, req, self.now())
    }

    pub fn delete_node(&self, id: i64) -> Result<(), StorageError> {
        self.storage.delete_node(id)
    }

    pub fn reset_node_baseline(&self, id: i64) -> Result<(), StorageError> {
        self.storage.reset_node_baseline(id)
    }

    pub fn list_alerts(
        &self,
        state: Option<AlertState>,
        host: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AlertEvent>, StorageError> {
        self.storage.list_alerts(state, host, limit)
    }

    pub fn list_silences(&self) -> Result<Vec<SilenceRecord>, StorageError> {
        self.storage.list_active_silences(self.now())
    }

    pub fn create_silence(
        &self,
        req: &CreateSilenceRequest,
        created_by: &str,
    ) -> Result<SilenceRecord, StorageError> {
        self.storage.create_silence(req, created_by, self.now())
    }

    pub fn delete_silence(&self, id: i64) -> Result<(), StorageError> {
        self.storage.delete_silence(id)
    }

    pub fn bootstrap_initial_admin(
        &self,
        req: &BootstrapAdminRequest,
    ) -> Result<(UserView, String), StorageError> {
        if self.storage.user_count()? > 0 {
            return Err(StorageError::Conflict(
                "initial admin user already exists".into(),
            ));
        }
        let user = self.storage.create_user(
            &CreateUserRequest {
                username: req.username.clone(),
                password: req.password.clone(),
                role: UserRole::Admin,
                permissions: None,
            },
            self.now(),
        )?;
        let token = self.storage.create_session_for_user(user.id, self.now())?;
        Ok((user, token))
    }

    pub fn login(
        &self,
        username: &str,
        password: &str,
    ) -> Result<Option<(UserView, String)>, StorageError> {
        self.storage
            .authenticate_and_create_session(username, password, self.now())
    }

    pub fn logout(&self, raw_token: &str) -> Result<(), StorageError> {
        self.storage.delete_session(raw_token)
    }

    pub fn session_user(&self, raw_token: &str) -> Result<Option<UserView>, StorageError> {
        self.storage.get_session_user(raw_token, self.now())
    }

    pub fn list_users(&self) -> Result<Vec<UserView>, StorageError> {
        self.storage.list_users()
    }

    pub fn create_user(&self, req: &CreateUserRequest) -> Result<UserView, StorageError> {
        self.storage.create_user(req, self.now())
    }

    pub fn update_user(&self, id: i64, req: &UpdateUserRequest) -> Result<UserView, StorageError> {
        self.storage.update_user(id, req, self.now())
    }

    pub fn delete_user(&self, id: i64) -> Result<(), StorageError> {
        self.storage.delete_user(id)
    }
}

fn build_host_rollup(node: &StoredNodeRuntime, active_alerts: &[&AlertEvent]) -> HostRollup {
    let has_offline_alert = active_alerts
        .iter()
        .any(|a| a.kind == seebeck_protocol::AlertConditionKind::HostOffline);
    let has_critical = active_alerts
        .iter()
        .any(|a| a.severity == AlertSeverity::Critical);
    let has_warning = !active_alerts.is_empty();

    let status = if has_offline_alert
        || (node.latest_snapshot.is_none() && node.consecutive_failures > 0)
        || node.consecutive_failures >= 3
    {
        HostStatus::Offline
    } else if has_critical {
        HostStatus::Critical
    } else if has_warning
        || node
            .latest_snapshot
            .as_ref()
            .is_some_and(|s| !s.sensor_errors.is_empty())
    {
        HostStatus::Degraded
    } else if node.latest_snapshot.is_some() {
        HostStatus::Online
    } else {
        HostStatus::Offline
    };

    let (
        cpu_vendor,
        cpu_model,
        cpu_pct,
        cpu_temp_c,
        mem_pct,
        mem_used_bytes,
        mem_total_bytes,
        gpu_count,
        nvidia_gpu_count,
        amd_gpu_count,
        max_gpu_temp_c,
        max_gpu_util_pct,
        max_vram_pct,
        sensor_error_count,
    ) = match &node.latest_snapshot {
        Some(s) => (
            Some(s.cpu.vendor),
            Some(s.cpu.model.clone()),
            s.cpu.usage_pct,
            s.cpu.temp_c,
            Some(s.memory.usage_pct),
            Some(s.memory.used_bytes),
            Some(s.memory.total_bytes),
            s.gpus.len(),
            s.gpus
                .iter()
                .filter(|g| g.vendor == GpuVendor::Nvidia)
                .count(),
            s.gpus.iter().filter(|g| g.vendor == GpuVendor::Amd).count(),
            s.gpus.iter().filter_map(|g| g.temp_c).reduce(f64::max),
            s.gpus.iter().filter_map(|g| g.util_pct).reduce(f64::max),
            s.gpus.iter().filter_map(|g| g.vram_pct).reduce(f64::max),
            s.sensor_errors.len(),
        ),
        None => (
            None, None, None, None, None, None, None, 0, 0, 0, None, None, None, 0,
        ),
    };

    HostRollup {
        id: node.config.id,
        host: node.config.name.clone(),
        url: node.config.url.clone(),
        status,
        enabled: node.config.enabled,
        cpu_vendor,
        cpu_model,
        cpu_pct,
        cpu_temp_c,
        mem_pct,
        mem_used_bytes,
        mem_total_bytes,
        gpu_count,
        nvidia_gpu_count,
        amd_gpu_count,
        max_gpu_temp_c,
        max_gpu_util_pct,
        max_vram_pct,
        sensor_error_count,
        scrape_latency_ms: node.last_latency_ms,
        last_seen_at: node.last_seen_at,
        last_error: node.last_error.clone(),
    }
}

pub fn parse_window(window: &str) -> Result<Duration, StorageError> {
    let w = window.trim().to_ascii_lowercase();
    if let Some(m) = w.strip_suffix('m') {
        let n = m
            .parse::<i64>()
            .map_err(|_| StorageError::Validation(format!("invalid window '{window}'")))?;
        return Ok(Duration::minutes(n.clamp(1, 43_200)));
    }
    if let Some(h) = w.strip_suffix('h') {
        let n = h
            .parse::<i64>()
            .map_err(|_| StorageError::Validation(format!("invalid window '{window}'")))?;
        return Ok(Duration::hours(n.clamp(1, 2160)));
    }
    if let Some(d) = w.strip_suffix('d') {
        let n = d
            .parse::<i64>()
            .map_err(|_| StorageError::Validation(format!("invalid window '{window}'")))?;
        return Ok(Duration::days(n.clamp(1, 90)));
    }
    Err(StorageError::Validation(format!(
        "invalid window '{window}'; use e.g. 15m, 1h, 6h, 24h, 7d"
    )))
}

fn summarize_series(
    points: &[seebeck_protocol::HistoryPoint],
) -> (Option<f64>, Option<f64>, Option<f64>, Option<f64>) {
    if points.is_empty() {
        return (None, None, None, None);
    }
    let mut vals: Vec<f64> = points.iter().map(|p| p.value).collect();
    vals.sort_by(|a, b| a.total_cmp(b));
    let min = vals[0];
    let max = vals[vals.len() - 1];
    let avg = (vals.iter().sum::<f64>() / vals.len() as f64 * 10.0).round() / 10.0;
    let p95_idx = ((vals.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(vals.len() - 1);
    let p95 = vals[p95_idx];
    (Some(min), Some(avg), Some(p95), Some(max))
}
