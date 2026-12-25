//! Read-only views of the fleet, shared by the web UI, the HTTP API, the CLI and MCP.

use jiff::{SignedDuration, Timestamp};
use seebeck_protocol::{
    AlarmPolicy, AlertEvent, AlertSeverity, AnomalyItem, CompareHostEntry, CompareHostsResult,
    CpuVendor, DiskList, FleetCounts, FleetGpuEntry, FleetOverview, FleetStatus, FleetSummary,
    GpuMetrics, GpuVendor, HostBrief, HostDetail, HostDisks, HostRollup, HostStatus,
    MetricHistoryResponse, MonitorHealth, MonitorSettingsView, NodeSnapshot, SCHEMA_VERSION,
    SensorMatch, SensorSearchResult, UserView,
};
use std::collections::HashMap;

use crate::auth::{Permission, has_permission};
use crate::core::{MonitorCore, problem};
use crate::limits::HostLimits;
use crate::rules;
use crate::storage::StorageError;
use crate::storage::alerts::FiringAlert;
use crate::storage::disks::DiskKind;
use crate::storage::history::{MetricScope, Series, SeriesOf, metric_scope};
use crate::storage::nodes::NodeRuntime;

/// Which private details a caller may see in otherwise public answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadScope {
    pub node_urls: bool,
    pub alarm_policy: bool,
    /// Who made a silence. Anonymous visitors must not collect names to sign in with.
    pub account_names: bool,
}

impl ReadScope {
    /// For local callers on the Unix socket.
    pub const LOCAL: Self = Self {
        node_urls: true,
        alarm_policy: true,
        account_names: true,
    };

    pub fn of(user: Option<&UserView>) -> Self {
        let may = |p| user.is_some_and(|u| has_permission(u, p));
        Self {
            node_urls: may(Permission::ManageNodes),
            alarm_policy: may(Permission::ManageAlarms),
            account_names: user.is_some(),
        }
    }
}

/// Which GPU or disk a history query is about.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeviceChoice<'a> {
    pub gpu_index: Option<u32>,
    pub gpu_id: Option<&'a str>,
    /// Id, path of a file system or name of a drive.
    pub disk: Option<&'a str>,
}

/// The disk that a history query means.
struct ChosenDisk {
    id: String,
    name: String,
    /// Its row in the database, if it was ever read.
    row: Option<i64>,
}

/// Anomalies shown in the concise overview.
const OVERVIEW_ANOMALIES: usize = 20;

/// Every node with its status, worked out in one place so all answers agree.
struct Fleet {
    hosts: Vec<FleetHost>,
}

struct FleetHost {
    node: NodeRuntime,
    limits: HostLimits,
    status: HostStatus,
    alerts: Vec<AlertEvent>,
}

impl MonitorCore {
    fn load_fleet(&self) -> Result<Fleet, StorageError> {
        let now = self.now();
        let nodes = self.storage.list_nodes()?;
        let mut limits = self.limits(&nodes)?.0;
        let mut alerts: HashMap<i64, Vec<AlertEvent>> = HashMap::new();
        for FiringAlert { node_id, event, .. } in self.storage.list_firing_alerts(now)? {
            alerts.entry(node_id).or_default().push(event);
        }
        let hosts = nodes
            .into_iter()
            .filter_map(|node| {
                let id = node.config.id;
                let limits = limits.remove(&id)?;
                // Alerts of a host that was just disabled close in the next cycle.
                let alerts = match node.config.enabled {
                    true => alerts.remove(&id).unwrap_or_default(),
                    false => Vec::new(),
                };
                let interval = self.options.poll_interval_sec;
                let status = host_status(&node, limits.machine(), &alerts, interval, now);
                Some(FleetHost {
                    node,
                    limits,
                    status,
                    alerts,
                })
            })
            .collect();
        Ok(Fleet { hosts })
    }

    pub fn fleet_summary(&self, scope: ReadScope) -> Result<FleetSummary, StorageError> {
        let now = self.now();
        let fleet = self.load_fleet()?;
        let problems = self.problems()?;
        let last_poll_completed_at = self.last_poll_completed_at();

        let mut counts = FleetCounts::default();
        let mut anomalies = Vec::new();
        for h in &fleet.hosts {
            count_host(&mut counts, h);
            anomalies.extend(h.alerts.iter().map(anomaly));
        }
        anomalies.sort_by(|a, b| {
            a.silenced
                .cmp(&b.silenced)
                .then(b.severity.cmp(&a.severity))
                .then(a.host.cmp(&b.host))
                .then(a.since.cmp(&b.since))
        });

        let polling = last_poll_completed_at.is_some()
            && !problems.iter().any(|p| p.code == "polling_stopped");
        let worst = anomalies
            .iter()
            .filter(|a| !a.silenced)
            .map(|a| a.severity)
            .max();
        // Without a single reading there is nothing to call healthy.
        let nothing_known = !polling || counts.pending_hosts == counts.total_hosts;
        let fleet_status = match worst {
            _ if nothing_known => FleetStatus::Unknown,
            Some(AlertSeverity::Critical) => FleetStatus::Critical,
            Some(AlertSeverity::Warning) => FleetStatus::Degraded,
            None if !problems.is_empty() => FleetStatus::Degraded,
            None => FleetStatus::Healthy,
        };

        Ok(FleetSummary {
            schema_version: SCHEMA_VERSION,
            generated_at: now,
            fleet_status,
            problems,
            last_poll_completed_at,
            counts,
            anomalies,
            hosts: fleet.hosts.iter().map(|h| rollup(h, scope, now)).collect(),
        })
    }

    /// A short form of the summary, for agents.
    pub fn fleet_overview(
        &self,
        scope: ReadScope,
        detailed: bool,
    ) -> Result<FleetOverview, StorageError> {
        let summary = self.fleet_summary(scope)?;
        let shown = if detailed {
            summary.anomalies.len()
        } else {
            OVERVIEW_ANOMALIES.min(summary.anomalies.len())
        };
        Ok(FleetOverview {
            fleet_status: summary.fleet_status,
            problems: summary.problems.clone(),
            counts: summary.counts.clone(),
            anomalies: summary.anomalies[..shown].to_vec(),
            anomalies_omitted: summary.anomalies.len() - shown,
            hosts: summary
                .hosts
                .iter()
                .map(|h| HostBrief {
                    host: h.host.clone(),
                    status: h.status,
                    cpu_temp_c: h.cpu_temp_c,
                    cpu_pct: h.cpu_pct,
                    mem_pct: h.mem_pct,
                    gpu_count: h.gpu_count,
                    max_gpu_temp_c: h.max_gpu_temp_c,
                    max_disk_used_pct: h.max_disk_used_pct,
                    max_nvme_temp_c: h.max_nvme_temp_c,
                    data_age_sec: h.data_age_sec,
                })
                .collect(),
            detail: detailed.then_some(summary),
        })
    }

    pub fn list_gpus(
        &self,
        host: Option<&str>,
        vendor: Option<GpuVendor>,
    ) -> Result<Vec<FleetGpuEntry>, StorageError> {
        let fleet = self.load_fleet()?;
        if let Some(name) = host {
            find_host(&fleet, name)?;
        }
        let mut out = Vec::new();
        for h in fleet.hosts {
            if host.is_some_and(|name| name != h.node.config.name) {
                continue;
            }
            for gpu in h.node.latest_snapshot.iter().flat_map(|s| &s.gpus) {
                if vendor.is_none_or(|v| v == gpu.vendor) {
                    out.push(FleetGpuEntry {
                        host: h.node.config.name.clone(),
                        host_status: h.status,
                        last_seen_at: h.node.last_seen_at,
                        gpu_id: h.node.gpu_id(gpu),
                        gpu: gpu.clone(),
                    });
                }
            }
        }
        Ok(out)
    }

    /// The local disks of one host, or of all. Hosts that say nothing about disks are
    /// listed too, so that they are not taken for hosts without any.
    pub fn list_disks(&self, host: Option<&str>) -> Result<DiskList, StorageError> {
        let mut fleet = self.load_fleet()?;
        if let Some(name) = host {
            let index = find_host(&fleet, name)?;
            fleet.hosts = vec![fleet.hosts.swap_remove(index)];
        }
        let hosts = fleet.hosts.into_iter().map(|h| {
            let snap = h.node.latest_snapshot;
            let (filesystems, nvme) = snap.map(|s| (s.filesystems, s.nvme)).unwrap_or_default();
            HostDisks {
                host: h.node.config.name,
                status: h.status,
                filesystems,
                nvme,
            }
        });
        Ok(DiskList {
            hosts: hosts.collect(),
        })
    }

    pub fn inspect_host(&self, host: &str, scope: ReadScope) -> Result<HostDetail, StorageError> {
        let now = self.now();
        let mut fleet = self.load_fleet()?;
        let index = find_host(&fleet, host)?;
        let h = fleet.hosts.swap_remove(index);
        Ok(HostDetail {
            rollup: rollup(&h, scope, now),
            alarms: scope.alarm_policy.then(|| h.limits.into_view()),
            snapshot: h.node.latest_snapshot,
            active_alerts: h.alerts,
        })
    }

    pub fn host_names(&self) -> Result<Vec<String>, StorageError> {
        Ok(self
            .storage
            .list_nodes()?
            .into_iter()
            .map(|n| n.config.name)
            .collect())
    }

    pub fn query_history(
        &self,
        host: &str,
        metric: &str,
        device: DeviceChoice<'_>,
        window: &str,
        max_points: usize,
    ) -> Result<MetricHistoryResponse, StorageError> {
        let node = self
            .storage
            .list_nodes()?
            .into_iter()
            .find(|n| n.config.name == host)
            .ok_or_else(|| StorageError::NotFound(format!("host '{host}'")))?;
        let (mut gpu_index, mut gpu_id, mut disk) = (None, None, None);
        let of = match metric_scope(metric)? {
            MetricScope::Host => Some(SeriesOf::Host(node.config.id)),
            MetricScope::Gpu => {
                let (index, id) = self.choose_gpu(&node, device)?;
                gpu_index = index;
                let id: &str = gpu_id.insert(id);
                Some(SeriesOf::Gpu(node.config.id, id))
            }
            MetricScope::Disk(kind) => {
                let chosen = disk.insert(choose_disk(&node, kind, device.disk)?);
                chosen.row.map(SeriesOf::Disk)
            }
        };

        let window_sec = parse_window(window)?.as_secs();
        let bucket_sec = (window_sec as u64).div_ceil(max_points.clamp(1, 1000) as u64);
        let since = self.now().as_second() - window_sec;
        let series = match of {
            Some(of) => self.storage.query_series(of, metric, since, bucket_sec)?,
            None => Series::default(),
        };
        let (disk_id, disk) = disk.map(|d| (d.id, d.name)).unzip();
        Ok(MetricHistoryResponse {
            host: host.into(),
            metric: metric.into(),
            gpu_index,
            gpu_id,
            disk_id,
            disk,
            window: window.into(),
            bucket_sec,
            samples: series.samples,
            min: series.min,
            avg: series.avg,
            p95: series.p95,
            max: series.max,
            points: series.points,
        })
    }

    /// Finds the GPU a query means. History belongs to a card, not to a position, so
    /// a position is translated to the card that is there now, or was there last.
    fn choose_gpu(
        &self,
        node: &NodeRuntime,
        choice: DeviceChoice<'_>,
    ) -> Result<(Option<u32>, String), StorageError> {
        let host = &node.config.name;
        let present: Vec<(u32, String)> = node
            .latest_snapshot
            .iter()
            .flat_map(|s| &s.gpus)
            .map(|g| (g.index, node.gpu_id(g)))
            .collect();
        if let Some(id) = choice.gpu_id {
            let index = present.iter().find(|(_, i)| i == id).map(|(n, _)| *n);
            let known = index.is_some() || node.baseline_gpus.iter().any(|b| b.id == id);
            return match known {
                true => Ok((index, id.into())),
                false => Err(StorageError::NotFound(format!(
                    "GPU '{id}' on host '{host}'"
                ))),
            };
        }
        let positions = || {
            let list: Vec<String> = present.iter().map(|(n, _)| n.to_string()).collect();
            match list.is_empty() {
                true => "it has none".to_string(),
                false => format!("it has {}", list.join(", ")),
            }
        };
        match choice.gpu_index {
            Some(index) => {
                let id = match present.iter().find(|(n, _)| *n == index) {
                    Some((_, id)) => Some(id.clone()),
                    None => self.storage.gpu_id_last_at_index(node.config.id, index)?,
                };
                id.map(|id| (Some(index), id)).ok_or_else(|| {
                    StorageError::NotFound(format!(
                        "GPU {index} on host '{host}' ({})",
                        positions()
                    ))
                })
            }
            None => match present.as_slice() {
                [(index, id)] => Ok((Some(*index), id.clone())),
                _ => Err(StorageError::Validation(format!(
                    "choose a GPU of host '{host}' with gpu_index ({})",
                    positions()
                ))),
            },
        }
    }

    /// Ranks hosts, GPUs or disks by a current reading, highest first.
    pub fn compare_hosts(
        &self,
        metric: &str,
        limit: usize,
    ) -> Result<CompareHostsResult, StorageError> {
        let scope = metric_scope(metric)?;
        let fleet = self.load_fleet()?;
        let mut entries = Vec::new();
        for h in fleet.hosts.iter().filter(|h| h.status.is_reporting()) {
            let Some(snap) = &h.node.latest_snapshot else {
                continue;
            };
            let mut add = |device: Option<String>, value: Option<f64>| {
                if let Some(value) = value {
                    entries.push(CompareHostEntry {
                        host: h.node.config.name.clone(),
                        device,
                        metric: metric.into(),
                        value,
                        status: h.status,
                    });
                }
            };
            match scope {
                MetricScope::Gpu => {
                    for g in &snap.gpus {
                        add(Some(gpu_label(g)), gpu_reading(g, metric));
                    }
                }
                MetricScope::Disk(DiskKind::Filesystem) => {
                    let disks = snap.filesystems.iter().flat_map(|s| &s.items);
                    for f in disks.filter(|f| !f.removable) {
                        let value = match metric {
                            "disk_used_pct" => f.used_pct,
                            _ => f.inodes_used_pct,
                        };
                        add(Some(f.path.clone()), value);
                    }
                }
                MetricScope::Disk(DiskKind::Nvme) => {
                    for d in snap.nvme.iter().flat_map(|s| &s.items) {
                        add(Some(format!("{} ({})", d.name, d.model)), d.temp_c);
                    }
                }
                MetricScope::Host => {
                    let memory = &snap.memory;
                    let value = match metric {
                        "cpu_temp_c" => snap.cpu.temp_c,
                        "cpu_pct" => snap.cpu.usage_pct,
                        "mem_pct" => (memory.total_bytes > 0).then_some(memory.usage_pct),
                        "latency_ms" => h.node.last_latency_ms.map(|v| v as f64),
                        _ => None,
                    };
                    add(Some(snap.cpu.model.clone()), value);
                }
            }
        }
        entries.sort_by(|a, b| b.value.total_cmp(&a.value));
        entries.truncate(limit.clamp(1, 100));
        Ok(CompareHostsResult {
            entries,
            hosts_not_reporting: not_reporting(&fleet),
        })
    }

    /// Finds CPUs and GPUs whose current readings are at or above the given minimums.
    pub fn search_sensors(
        &self,
        vendor: Option<&str>,
        min_temp_c: Option<f64>,
        min_util_pct: Option<f64>,
        min_vram_pct: Option<f64>,
    ) -> Result<SensorSearchResult, StorageError> {
        let vendor = vendor.map(str::to_ascii_lowercase);
        if let Some(v) = &vendor
            && !["intel", "amd", "arm", "nvidia"].contains(&v.as_str())
        {
            return Err(StorageError::Validation(format!(
                "unknown vendor '{v}'; use intel, amd, arm or nvidia"
            )));
        }
        let at_least = |min: Option<f64>, value: Option<f64>| {
            min.is_none_or(|m| value.is_some_and(|v| v >= m))
        };
        let fleet = self.load_fleet()?;
        let mut matches = Vec::new();
        for h in fleet.hosts.iter().filter(|h| h.status.is_reporting()) {
            let Some(snap) = &h.node.latest_snapshot else {
                continue;
            };
            let cpu = SensorMatch {
                host: h.node.config.name.clone(),
                host_status: h.status,
                last_seen_at: h.node.last_seen_at,
                sensor_type: "cpu".into(),
                device: snap.cpu.model.clone(),
                vendor: Some(cpu_vendor_name(snap.cpu.vendor).into()),
                temp_c: snap.cpu.temp_c,
                util_pct: snap.cpu.usage_pct,
                vram_pct: None,
            };
            let gpus = snap.gpus.iter().map(|g| SensorMatch {
                sensor_type: "gpu".into(),
                device: gpu_label(g),
                vendor: Some(gpu_vendor_name(g.vendor).into()),
                temp_c: g.temp_c,
                util_pct: g.util_pct,
                vram_pct: g.vram_pct,
                ..cpu.clone()
            });
            matches.extend([cpu.clone()].into_iter().chain(gpus).filter(|m| {
                (vendor.is_none() || m.vendor == vendor)
                    && at_least(min_temp_c, m.temp_c)
                    && at_least(min_util_pct, m.util_pct)
                    && at_least(min_vram_pct, m.vram_pct)
            }));
        }
        Ok(SensorSearchResult {
            matches,
            hosts_not_reporting: not_reporting(&fleet),
        })
    }

    /// State of the monitor itself. This answers even when the database does not.
    pub fn health(&self) -> MonitorHealth {
        let mut health = MonitorHealth {
            status: "ok".into(),
            problems: Vec::new(),
            last_poll_completed_at: self.last_poll_completed_at(),
            notifications_pending: 0,
            version: env!("CARGO_PKG_VERSION").into(),
            schema_version: SCHEMA_VERSION,
            uptime_sec: self
                .clock
                .instant()
                .saturating_duration_since(self.started)
                .as_secs(),
            hosts_configured: 0,
            hosts_online: 0,
            alerts_firing: 0,
            db_size_bytes: self.storage.db_size_bytes(),
            history_days: self.options.retention.sample_days,
        };
        let filled = self
            .fleet_summary(ReadScope::of(None))
            .and_then(|s| Ok((s, self.notifications_pending()?)));
        match filled {
            Ok((s, pending)) => {
                health.problems = s.problems;
                health.hosts_configured = s.counts.total_hosts;
                health.hosts_online = s.counts.online_hosts;
                health.alerts_firing = s.counts.firing_alerts;
                health.notifications_pending = pending;
            }
            Err(e) => health.problems.push(problem(
                "storage_unreadable",
                format!("The database cannot be read: {e}"),
            )),
        }
        let failing = ["polling_stopped", "storage_unreadable"];
        if health
            .problems
            .iter()
            .any(|p| failing.contains(&p.code.as_str()))
        {
            health.status = "failing".into();
        } else if !health.problems.is_empty() {
            health.status = "degraded".into();
        }
        health
    }

    /// Settings for which `may` holds the matching permission, without secrets.
    pub fn settings_view(
        &self,
        may: impl Fn(Permission) -> bool,
    ) -> Result<MonitorSettingsView, StorageError> {
        let mut view = MonitorSettingsView::default();
        if may(Permission::ManageUsers) {
            view.access = Some(self.storage.get_access_settings()?);
        }
        if may(Permission::ManageAlarms) {
            view.alarms = Some(self.alarm_defaults()?);
            view.host_alarms = Some(self.host_alarms()?);
        }
        if may(Permission::ManageTelegram) {
            view.telegram = Some(self.storage.get_telegram_view()?);
            view.email = Some(self.storage.get_email_view()?);
        }
        if may(Permission::ManageNodes) {
            let nodes = self.storage.list_nodes()?;
            view.nodes = Some(nodes.into_iter().map(|n| n.config).collect());
        }
        Ok(view)
    }
}

fn host_status(
    node: &NodeRuntime,
    policy: &AlarmPolicy,
    alerts: &[AlertEvent],
    default_interval_sec: u64,
    now: Timestamp,
) -> HostStatus {
    if !node.config.enabled {
        return HostStatus::Disabled;
    }
    if rules::is_offline(node, policy, now) {
        return HostStatus::Offline;
    }
    let Some(last) = node.last_reading_at() else {
        return HostStatus::Pending;
    };
    if node.latest_snapshot.is_none() {
        return HostStatus::Pending;
    }
    let interval = node.poll_interval_sec(default_interval_sec);
    let limit = rules::stale_limit_sec(node, policy, interval);
    if (now - last).as_secs() > limit as i64 {
        return HostStatus::Stale;
    }
    match alerts
        .iter()
        .filter(|a| !a.silenced)
        .map(|a| a.severity)
        .max()
    {
        Some(AlertSeverity::Critical) => HostStatus::Critical,
        Some(AlertSeverity::Warning) => HostStatus::Degraded,
        None => HostStatus::Online,
    }
}

fn count_host(c: &mut FleetCounts, h: &FleetHost) {
    match h.status {
        HostStatus::Disabled => {
            c.disabled_hosts += 1;
            return;
        }
        HostStatus::Offline => c.offline_hosts += 1,
        HostStatus::Stale => c.stale_hosts += 1,
        HostStatus::Pending => c.pending_hosts += 1,
        HostStatus::Online | HostStatus::Degraded | HostStatus::Critical => c.online_hosts += 1,
    }
    c.total_hosts += 1;
    for a in &h.alerts {
        match a.silenced {
            true => c.silenced_alerts += 1,
            false => c.firing_alerts += 1,
        }
    }
    if let Some(s) = &h.node.latest_snapshot {
        let nvidia = count_vendor(&s.gpus, GpuVendor::Nvidia);
        let amd = count_vendor(&s.gpus, GpuVendor::Amd);
        c.total_gpus += s.gpus.len();
        c.nvidia_gpus += nvidia;
        c.amd_gpus += amd;
        c.mixed_gpu_hosts += usize::from(nvidia > 0 && amd > 0);
        if h.status.is_reporting() {
            c.sensor_errors += s.sensor_errors.len();
        }
    }
}

fn rollup(h: &FleetHost, scope: ReadScope, now: Timestamp) -> HostRollup {
    let node = &h.node;
    let snap = node.latest_snapshot.as_ref();
    let gpus = snap.map_or(&[][..], |s| &s.gpus);
    let memory = snap.map(|s| &s.memory).filter(|m| m.total_bytes > 0);
    let highest =
        |read: fn(&GpuMetrics) -> Option<f64>| gpus.iter().filter_map(read).reduce(f64::max);
    HostRollup {
        id: node.config.id,
        host: node.config.name.clone(),
        url: scope.node_urls.then(|| node.config.url.clone()),
        status: h.status,
        enabled: node.config.enabled,
        cpu_vendor: snap.map(|s| s.cpu.vendor),
        cpu_model: snap.map(|s| s.cpu.model.clone()),
        cpu_pct: snap.and_then(|s| s.cpu.usage_pct),
        cpu_temp_c: snap.and_then(|s| s.cpu.temp_c),
        mem_pct: memory.map(|m| m.usage_pct),
        mem_used_bytes: memory.map(|m| m.used_bytes),
        mem_total_bytes: memory.map(|m| m.total_bytes),
        gpu_count: gpus.len(),
        nvidia_gpu_count: count_vendor(gpus, GpuVendor::Nvidia),
        amd_gpu_count: count_vendor(gpus, GpuVendor::Amd),
        max_gpu_temp_c: highest(|g| g.temp_c),
        max_gpu_util_pct: highest(|g| g.util_pct),
        max_vram_pct: highest(|g| g.vram_pct),
        max_disk_used_pct: snap.and_then(NodeSnapshot::max_disk_used_pct),
        max_nvme_temp_c: snap.and_then(NodeSnapshot::max_nvme_temp_c),
        sensor_error_count: snap.map_or(0, |s| s.sensor_errors.len()),
        scrape_latency_ms: node.last_latency_ms,
        last_seen_at: node.last_seen_at,
        data_age_sec: node
            .last_reading_at()
            .map(|t| (now - t).as_secs().max(0) as u64),
        last_error: node.last_error.clone(),
    }
}

pub fn anomaly(a: &AlertEvent) -> AnomalyItem {
    AnomalyItem {
        host: a.host.clone(),
        severity: a.severity,
        kind: a.kind,
        metric: a.metric.clone(),
        device: a.device.clone(),
        device_id: a.device_id.clone(),
        value: a.value,
        threshold: a.threshold,
        message: a.message.clone(),
        since: a.started_at,
        no_data: a.no_data,
        silenced: a.silenced,
    }
}

/// Finds the disk that `wanted` means: an id, a path or the name of a drive. What is in
/// the host now comes first, then what was there earlier.
fn choose_disk(
    node: &NodeRuntime,
    kind: DiskKind,
    wanted: Option<&str>,
) -> Result<ChosenDisk, StorageError> {
    let host = &node.config.name;
    let snap = node.latest_snapshot.as_ref();
    let present: Vec<(&str, &str)> = match kind {
        DiskKind::Filesystem => {
            let items = snap.iter().flat_map(|s| &s.filesystems);
            let items = items.flat_map(|s| &s.items);
            items.map(|f| (f.id.as_str(), f.path.as_str())).collect()
        }
        DiskKind::Nvme => {
            let items = snap.iter().flat_map(|s| &s.nvme).flat_map(|s| &s.items);
            items.map(|d| (d.id.as_str(), d.name.as_str())).collect()
        }
    };
    let known: Vec<_> = node.disks.iter().filter(|d| d.kind == kind).collect();
    let earlier: Vec<(&str, &str)> = known.iter().map(|d| (&*d.id, &*d.name)).collect();
    let chosen = |(id, name): (&str, &str)| ChosenDisk {
        id: id.into(),
        name: name.into(),
        row: known.iter().find(|d| d.id == id).map(|d| d.row),
    };
    let names = || {
        let names: Vec<&str> = present.iter().map(|(_, name)| *name).collect();
        match names.is_empty() {
            true => "it has none".to_string(),
            false => format!("it has {}", names.join(", ")),
        }
    };

    let Some(wanted) = wanted else {
        return match present[..] {
            [only] => Ok(chosen(only)),
            _ => Err(StorageError::Validation(format!(
                "choose a disk of host '{host}' with disk ({})",
                names()
            ))),
        };
    };
    for list in [&present, &earlier] {
        if let Some(found) = list.iter().find(|(id, _)| *id == wanted) {
            return Ok(chosen(*found));
        }
        let same: Vec<_> = list.iter().filter(|(_, name)| *name == wanted).collect();
        match same[..] {
            [] => {}
            [only] => return Ok(chosen(*only)),
            _ => {
                let ids: Vec<&str> = same.iter().map(|(id, _)| *id).collect();
                return Err(StorageError::Validation(format!(
                    "host '{host}' has had several disks called '{wanted}'; choose one by its \
                     id: {}",
                    ids.join(", ")
                )));
            }
        }
    }
    Err(StorageError::NotFound(format!(
        "disk '{wanted}' on host '{host}' ({})",
        names()
    )))
}

fn find_host(fleet: &Fleet, name: &str) -> Result<usize, StorageError> {
    fleet
        .hosts
        .iter()
        .position(|h| h.node.config.name == name)
        .ok_or_else(|| StorageError::NotFound(format!("host '{name}'")))
}

fn not_reporting(fleet: &Fleet) -> Vec<String> {
    fleet
        .hosts
        .iter()
        .filter(|h| !h.status.is_reporting() && h.status != HostStatus::Disabled)
        .map(|h| h.node.config.name.clone())
        .collect()
}

fn count_vendor(gpus: &[GpuMetrics], vendor: GpuVendor) -> usize {
    gpus.iter().filter(|g| g.vendor == vendor).count()
}

fn gpu_label(g: &GpuMetrics) -> String {
    format!("GPU {} ({})", g.index, g.model)
}

fn gpu_reading(g: &GpuMetrics, metric: &str) -> Option<f64> {
    match metric {
        "gpu_temp_c" => g.temp_c,
        "gpu_hotspot_temp_c" => g.hotspot_temp_c,
        "gpu_util_pct" => g.util_pct,
        "gpu_vram_pct" => g.vram_pct,
        "gpu_power_watts" => g.power_watts,
        _ => None,
    }
}

fn cpu_vendor_name(v: CpuVendor) -> &'static str {
    match v {
        CpuVendor::Intel => "intel",
        CpuVendor::Amd => "amd",
        CpuVendor::Arm => "arm",
        CpuVendor::Unknown => "unknown",
    }
}

fn gpu_vendor_name(v: GpuVendor) -> &'static str {
    match v {
        GpuVendor::Nvidia => "nvidia",
        GpuVendor::Amd => "amd",
        GpuVendor::Intel => "intel",
        GpuVendor::Unknown => "unknown",
    }
}

/// Parses windows such as `15m`, `6h` or `7d`, up to 90 days.
pub fn parse_window(window: &str) -> Result<SignedDuration, StorageError> {
    let invalid = || {
        StorageError::Validation(format!(
            "invalid window '{window}'; use for example 15m, 1h, 6h, 24h or 7d"
        ))
    };
    let w = window.trim().to_ascii_lowercase();
    let unit = w.chars().last().ok_or_else(invalid)?;
    let minutes_per_unit = match unit {
        'm' => 1,
        'h' => 60,
        'd' => 1440,
        _ => return Err(invalid()),
    };
    let n: i64 = w[..w.len() - 1].parse().map_err(|_| invalid())?;
    let minutes = n.saturating_mul(minutes_per_unit);
    if !(1..=90 * 1440).contains(&minutes) {
        return Err(invalid());
    }
    Ok(SignedDuration::from_mins(minutes))
}
