//! Alarm rules: turns one host's state into findings. Nothing here has memory or
//! touches storage. Timing, incidents and notifications are in `alerts.rs`.

use jiff::Timestamp;
use seebeck_protocol::{
    AlarmPolicy, AlertConditionKind as Kind, AlertSeverity, Filesystem, FilesystemScan, GpuMetrics,
    GpuPowerState, NodeSnapshot, NvmeScan, SensorError, ThresholdPair,
};

use crate::limits::HostLimits;
use crate::storage::disks::{DiskKind, KnownDisk, NewScans, is_lasting};
use crate::storage::nodes::{NodeRuntime, gpu_id};

/// What the last poll of a host brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollOutcome {
    /// A sample not seen before.
    NewSample,
    /// The node answered with a sample it already sent.
    SameSample,
    Failed,
    /// Not due in this cycle.
    NotPolled,
}

/// One condition that was checked on fresh evidence in this cycle. A condition that
/// could not be checked has no finding, which is neither good news nor bad.
#[derive(Debug, Clone)]
pub struct Finding {
    /// Identifies the condition within its host.
    pub key: String,
    pub kind: Kind,
    pub device: Option<String>,
    pub device_id: Option<String>,
    pub metric: String,
    pub for_sec: u64,
    pub check: Check,
}

#[derive(Debug, Clone)]
pub enum Check {
    /// A measurement with a warning and a critical level.
    Level {
        value: f64,
        warn: f64,
        crit: f64,
        /// How far the value must fall below a level it reached before leaving it.
        warn_margin: f64,
        crit_margin: f64,
        /// Text before the reading, e.g. "CPU temperature on rig-01".
        subject: String,
        unit: &'static str,
    },
    /// Something that is either wrong or not.
    Condition {
        /// The problem, or `None` when all is well.
        problem: Option<String>,
        severity: AlertSeverity,
        value: Option<f64>,
        threshold: Option<f64>,
    },
}

pub struct HostContext<'a> {
    pub node: &'a NodeRuntime,
    pub limits: &'a HostLimits,
    pub outcome: PollOutcome,
    pub new_scans: NewScans,
    /// How often this host is polled.
    pub poll_interval_sec: u64,
    pub now: Timestamp,
}

/// Whether polls have failed often or long enough to call the host offline.
pub fn is_offline(node: &NodeRuntime, policy: &AlarmPolicy, now: Timestamp) -> bool {
    let failing_sec = node.first_failure_at.map_or(0, |t| (now - t).as_secs());
    // A single failed poll does not show how long the host has been away.
    let failing_for_long =
        node.consecutive_failures > 1 && failing_sec >= policy.offline_after_sec as i64;
    node.consecutive_failures > 0
        && (node.consecutive_failures >= policy.offline_after_failures || failing_for_long)
}

/// Age at which this host's readings no longer describe it. Never shorter than a few
/// samples or polls, whatever the policy says.
pub fn stale_limit_sec(node: &NodeRuntime, policy: &AlarmPolicy, poll_interval_sec: u64) -> u64 {
    let sample = node
        .latest_snapshot
        .as_ref()
        .and_then(|s| s.sample_interval_sec)
        .unwrap_or(0);
    policy
        .stale_after_sec
        .max(sample.saturating_mul(3))
        .max(poll_interval_sec.saturating_mul(3))
}

/// The disks that a condition is about: `fs:…`, `nvme:…`, and the errors of reading them.
pub fn disk_kind(key: &str) -> Option<DiskKind> {
    let key = key.strip_prefix(SENSOR_ERROR_KEY).unwrap_or(key);
    match key.split(':').next() {
        Some("fs" | FILESYSTEMS) => Some(DiskKind::Filesystem),
        Some(NVME) => Some(DiskKind::Nvme),
        _ => None,
    }
}

/// The longest time between two readings of one condition that still shows what happened
/// in between. Disks are read less often than the rest.
pub fn longest_gap_sec(ctx: &HostContext<'_>, key: &str) -> u64 {
    let snap = ctx.node.latest_snapshot.as_ref();
    let interval = snap.and_then(|s| match disk_kind(key)? {
        DiskKind::Filesystem => s.filesystems.as_ref().map(|scan| scan.interval_sec),
        DiskKind::Nvme => s.nvme.as_ref().map(|scan| scan.interval_sec),
    });
    stale_limit_sec(ctx.node, ctx.limits.machine(), ctx.poll_interval_sec)
        .max(interval.unwrap_or(0).saturating_mul(3))
}

/// Whether `key` is a sensor error that this cycle would have shown again. If it did not,
/// the error is over.
pub fn error_was_checked(ctx: &HostContext<'_>, key: &str) -> bool {
    key.starts_with(SENSOR_ERROR_KEY)
        && match disk_kind(key) {
            Some(kind) => ctx.new_scans.of(kind),
            None => ctx.outcome == PollOutcome::NewSample,
        }
}

/// Whether the operator, or a new disk in its place, has made the host forget this disk.
pub fn is_forgotten_disk(node: &NodeRuntime, key: &str, device_id: Option<&str>) -> bool {
    disk_kind(key).is_some()
        && device_id.is_some_and(|id| !node.disks.iter().any(|d| d.remembered && d.id == id))
}

/// Whether the policy checks conditions of this kind at all.
pub fn is_enabled(kind: Kind, p: &AlarmPolicy) -> bool {
    match kind {
        Kind::CpuTemp => p.cpu_temp.enabled,
        Kind::GpuTemp => p.gpu_temp.enabled,
        Kind::GpuHotspotTemp => p.gpu_hotspot_temp.enabled,
        Kind::CpuUsage => p.cpu_usage_pct.enabled,
        Kind::CpuUsageIdle => p.cpu_usage_idle.enabled,
        Kind::MemoryUsage => p.memory_usage_pct.enabled,
        Kind::GpuUsageHigh => p.gpu_usage_high_pct.enabled,
        Kind::GpuUsageIdle => p.gpu_usage_idle_enabled,
        Kind::GpuVramUsage => p.gpu_vram_pct.enabled,
        Kind::DiskSpace => p.disk_used_pct.enabled,
        Kind::DiskInodes => p.disk_inodes_pct.enabled,
        Kind::DiskNotMounted => p.disk_not_mounted_enabled,
        Kind::NvmeTemp => p.nvme_temp.enabled,
        Kind::HostOffline => p.offline_enabled,
        Kind::SensorError => p.sensor_error_enabled,
        Kind::HardwareDropped => p.hardware_drop_enabled,
        Kind::StaleTelemetry => p.stale_telemetry_enabled,
        Kind::ClockSkew => p.clock_skew_enabled,
    }
}

/// Checks every enabled rule that this cycle has fresh evidence for.
pub fn evaluate(ctx: &HostContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    match ctx.outcome {
        // An offline host stays offline until a poll succeeds.
        PollOutcome::NotPolled if is_offline(ctx.node, ctx.limits.machine(), ctx.now) => {
            check_offline(ctx, &mut out);
        }
        PollOutcome::NotPolled => return out,
        PollOutcome::Failed => check_offline(ctx, &mut out),
        PollOutcome::SameSample => {
            check_offline(ctx, &mut out);
            check_link(ctx, &mut out);
        }
        PollOutcome::NewSample => {
            check_offline(ctx, &mut out);
            check_link(ctx, &mut out);
            if let Some(snap) = &ctx.node.latest_snapshot {
                check_clock(ctx, &mut out);
                check_host(ctx, snap, &mut out);
                for gpu in &snap.gpus {
                    check_gpu(ctx, gpu, &mut out);
                }
                check_inventory(ctx, snap, &mut out);
            }
        }
    }
    if let Some(snap) = &ctx.node.latest_snapshot {
        check_sensors(ctx, snap, &mut out);
        if let Some(scan) = snap
            .filesystems
            .as_ref()
            .filter(|_| ctx.new_scans.filesystems)
        {
            check_filesystems(ctx, scan, &mut out);
        }
        if let Some(scan) = snap.nvme.as_ref().filter(|_| ctx.new_scans.nvme) {
            check_drives(ctx, scan, &mut out);
        }
    }
    out.retain(|f| is_enabled(f.kind, ctx.limits.of(f.device_id.as_deref())));
    out
}

fn condition(
    key: impl Into<String>,
    kind: Kind,
    metric: &str,
    severity: AlertSeverity,
    for_sec: u64,
    problem: Option<String>,
) -> Finding {
    Finding {
        key: key.into(),
        kind,
        device: None,
        device_id: None,
        metric: metric.into(),
        for_sec,
        check: Check::Condition {
            problem,
            severity,
            value: None,
            threshold: None,
        },
    }
}

impl Finding {
    fn measured(mut self, reading: f64, limit: f64) -> Self {
        if let Check::Condition {
            value, threshold, ..
        } = &mut self.check
        {
            *value = Some(reading);
            *threshold = Some(limit);
        }
        self
    }

    fn on(mut self, device: impl Into<String>) -> Self {
        self.device = Some(device.into());
        self
    }

    fn on_device(mut self, label: &str, id: &str) -> Self {
        self.device = Some(label.into());
        self.device_id = Some(id.into());
        self
    }
}

fn check_offline(ctx: &HostContext<'_>, out: &mut Vec<Finding>) {
    let node = ctx.node;
    let host = &node.config.name;
    let offline = is_offline(node, ctx.limits.machine(), ctx.now);
    // A few failures are not enough to say either way.
    if !offline && node.consecutive_failures > 0 {
        return;
    }
    let problem = offline.then(|| {
        format!(
            "Host {host} is offline ({} consecutive failures): {}",
            node.consecutive_failures,
            node.last_error.as_deref().unwrap_or("node unreachable")
        )
    });
    out.push(
        condition(
            "host_offline",
            Kind::HostOffline,
            "host.online",
            AlertSeverity::Critical,
            0,
            problem,
        )
        .measured(if offline { 0.0 } else { 1.0 }, 1.0),
    );
}

/// Checks that depend on the node answering, not on what it measured.
fn check_link(ctx: &HostContext<'_>, out: &mut Vec<Finding>) {
    let host = &ctx.node.config.name;
    let limit = stale_limit_sec(ctx.node, ctx.limits.machine(), ctx.poll_interval_sec);
    let age = ctx
        .node
        .advanced_at
        .map_or(0, |t| (ctx.now - t).as_secs().max(0) as u64);
    out.push(
        condition(
            "stale_telemetry",
            Kind::StaleTelemetry,
            "telemetry.age_sec",
            AlertSeverity::Warning,
            0,
            (age > limit).then(|| {
                format!(
                    "Host {host} answers but has sent no new readings for {age}s (limit {limit}s)"
                )
            }),
        )
        .measured(age as f64, limit as f64),
    );

    let latency = ctx.node.last_latency_ms.unwrap_or(0);
    let limit = ctx.limits.machine().high_latency_ms;
    out.push(
        condition(
            "high_latency",
            Kind::StaleTelemetry,
            "scrape.latency_ms",
            AlertSeverity::Warning,
            30,
            (latency > limit)
                .then(|| format!("High scrape latency on {host}: {latency}ms (limit {limit}ms)")),
        )
        .measured(latency as f64, limit as f64),
    );
}

fn check_clock(ctx: &HostContext<'_>, out: &mut Vec<Finding>) {
    let Some(skew) = ctx.node.clock_skew_sec else {
        return;
    };
    let host = &ctx.node.config.name;
    let limit = ctx.limits.machine().clock_skew_max_sec as i64;
    // A sample may be one interval old when it is read, which looks like a slow clock.
    let sample = ctx
        .node
        .latest_snapshot
        .as_ref()
        .and_then(|s| s.sample_interval_sec)
        .unwrap_or(0) as i64;
    let wrong = skew > limit || skew < -(limit + sample);
    let direction = if skew > 0 { "ahead of" } else { "behind" };
    out.push(
        condition(
            "clock_skew",
            Kind::ClockSkew,
            "clock.skew_sec",
            AlertSeverity::Warning,
            60,
            wrong.then(|| {
                format!(
                    "The clock on {host} is {}s {direction} the monitor (limit {limit}s)",
                    skew.abs()
                )
            }),
        )
        .measured(skew as f64, limit as f64),
    );
}

struct Level<'a> {
    key: String,
    kind: Kind,
    metric: String,
    pair: &'a ThresholdPair,
    /// How far below a level counts as over, before it is fitted to the level.
    hysteresis: f64,
    subject: String,
    unit: &'static str,
}

impl Level<'_> {
    fn finding(self, value: f64) -> Finding {
        let margin = |level: f64| {
            // Leaves room above 0, or an alert at a very low limit could never end.
            let margin = self.hysteresis.min(level / 2.0);
            match self.kind {
                // Disks fill up slowly, so their limits may well be just below 100 %.
                Kind::DiskSpace | Kind::DiskInodes => margin.min((100.0 - level) / 2.0),
                _ => margin,
            }
        };
        Finding {
            key: self.key,
            kind: self.kind,
            device: None,
            device_id: None,
            metric: self.metric,
            for_sec: self.pair.for_sec,
            check: Check::Level {
                value,
                warn: self.pair.warn,
                crit: self.pair.crit,
                warn_margin: margin(self.pair.warn),
                crit_margin: margin(self.pair.crit),
                subject: self.subject,
                unit: self.unit,
            },
        }
    }
}

fn check_host(ctx: &HostContext<'_>, snap: &NodeSnapshot, out: &mut Vec<Finding>) {
    let (host, p) = (&ctx.node.config.name, ctx.limits.machine());
    let cpu = &snap.cpu.model;
    if let Some(t) = snap.cpu.temp_c {
        out.push(
            Level {
                key: "cpu_temp".into(),
                kind: Kind::CpuTemp,
                metric: "cpu.temp_c".into(),
                pair: &p.cpu_temp,
                hysteresis: p.hysteresis_c,
                subject: format!("CPU temperature on {host} ({cpu})"),
                unit: "°C",
            }
            .finding(t)
            .on(cpu),
        );
    }
    if let Some(usage) = snap.cpu.usage_pct {
        out.push(
            Level {
                key: "cpu_usage".into(),
                kind: Kind::CpuUsage,
                metric: "cpu.usage_pct".into(),
                pair: &p.cpu_usage_pct,
                hysteresis: p.hysteresis_pct,
                subject: format!("CPU utilization on {host}"),
                unit: "%",
            }
            .finding(usage)
            .on(cpu),
        );
        let rule = &p.cpu_usage_idle;
        out.push(
            condition(
                "cpu_idle",
                Kind::CpuUsageIdle,
                "cpu.usage_pct",
                AlertSeverity::Warning,
                rule.for_sec,
                idle(&format!("CPU on {host}"), usage, rule.below_pct),
            )
            .measured(usage, rule.below_pct)
            .on(cpu),
        );
    }
    // A failed memory read arrives as zero total memory, not as zero use.
    if snap.memory.total_bytes > 0 {
        out.push(
            Level {
                key: "memory_usage".into(),
                kind: Kind::MemoryUsage,
                metric: "memory.usage_pct".into(),
                pair: &p.memory_usage_pct,
                hysteresis: p.hysteresis_pct,
                subject: format!("Memory utilization on {host}"),
                unit: "%",
            }
            .finding(snap.memory.usage_pct),
        );
    }
}

fn idle(what: &str, usage: f64, below: f64) -> Option<String> {
    (usage <= below).then(|| format!("{what} is idle ({usage:.1}% <= {below:.1}%)"))
}

fn check_gpu(ctx: &HostContext<'_>, gpu: &GpuMetrics, out: &mut Vec<Finding>) {
    let host = &ctx.node.config.name;
    let id = gpu_id(gpu, &ctx.node.baseline_gpus);
    let p = ctx.limits.of(Some(&id));
    let label = format!("GPU {} ({})", gpu.index, gpu.model);
    let suspended = gpu.power_state == GpuPowerState::Suspended;

    let levels = [
        (
            "temp",
            Kind::GpuTemp,
            "temp_c",
            &p.gpu_temp,
            p.hysteresis_c,
            "temperature",
            "°C",
            gpu.temp_c,
        ),
        (
            "hotspot",
            Kind::GpuHotspotTemp,
            "hotspot_temp_c",
            &p.gpu_hotspot_temp,
            p.hysteresis_c,
            "hotspot temperature",
            "°C",
            gpu.hotspot_temp_c,
        ),
        (
            "util_high",
            Kind::GpuUsageHigh,
            "util_pct",
            &p.gpu_usage_high_pct,
            p.hysteresis_pct,
            "utilization",
            "%",
            gpu.util_pct,
        ),
        (
            "vram",
            Kind::GpuVramUsage,
            "vram_pct",
            &p.gpu_vram_pct,
            p.hysteresis_pct,
            "VRAM usage",
            "%",
            gpu.vram_pct,
        ),
    ];
    for (suffix, kind, field, pair, hysteresis, noun, unit, value) in levels {
        // The driver powered the card down, so it is neither hot nor busy.
        let value = if suspended { Some(0.0) } else { value };
        let Some(value) = value else { continue };
        out.push(
            Level {
                key: format!("gpu:{id}:{suffix}"),
                kind,
                metric: format!("gpu.{}.{field}", gpu.index),
                pair,
                hysteresis,
                subject: format!("{label} on {host} {noun}"),
                unit,
            }
            .finding(value)
            .on_device(&label, &id),
        );
    }

    let below = p.gpu_usage_idle_below_pct;
    let problem = match gpu.util_pct {
        _ if suspended => None,
        Some(usage) => idle(&format!("{label} on {host}"), usage, below),
        None => return,
    };
    out.push(
        condition(
            format!("gpu:{id}:util_idle"),
            Kind::GpuUsageIdle,
            &format!("gpu.{}.util_pct", gpu.index),
            AlertSeverity::Warning,
            p.gpu_usage_idle_for_sec,
            problem,
        )
        .measured(gpu.util_pct.unwrap_or(0.0), below)
        .on_device(&label, &id),
    );
}

/// Prefix of sensor error keys. Such a condition is over when a new sample no longer
/// lists the error.
pub const SENSOR_ERROR_KEY: &str = "sensor_error:";

/// Prefix of the metric of a sensor error. The code follows.
pub const SENSOR_ERROR_METRIC: &str = "sensor_error.";

/// Names the button on the web page.
pub const IF_ON_PURPOSE: &str =
    "If it was removed on purpose, choose Accept hardware for this host under Settings → Hosts";

/// Error code of a source that no longer answers. The node finds that out by itself at any
/// time, so it does not wait for another look at the disks.
const STALLED: &str = "collector_stalled";

/// Components whose errors belong to a look at the disks.
const FILESYSTEMS: &str = "filesystems";
const NVME: &str = "nvme";

/// The errors that this cycle has fresh evidence for.
fn check_sensors(ctx: &HostContext<'_>, snap: &NodeSnapshot, out: &mut Vec<Finding>) {
    let host = &ctx.node.config.name;
    // One device may fail in several ways with the same code. That is one problem.
    let mut errors: Vec<(String, &SensorError, String)> = Vec::new();
    for err in &snap.sensor_errors {
        // Version 0.1.0 nodes report a machine without a CPU sensor this way.
        if err.code == "missing_cpu_temp_sensor" {
            continue;
        }
        let device = err.device.as_ref().unwrap_or(&err.component);
        let of_disks = matches!(&*err.component, FILESYSTEMS | NVME) && err.code != STALLED;
        let source = match of_disks {
            true => format!("{}:", err.component),
            false => String::new(),
        };
        let key = format!("{SENSOR_ERROR_KEY}{source}{}:{device}", err.code);
        if !error_was_checked(ctx, &key) {
            continue;
        }
        match errors.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, _, messages)) if messages.contains(&err.message) => {}
            Some((_, _, messages)) => *messages = format!("{messages}; {}", err.message),
            None => errors.push((key, err, err.message.clone())),
        }
    }
    for (key, err, messages) in errors {
        out.push(
            condition(
                key,
                Kind::SensorError,
                &format!("{SENSOR_ERROR_METRIC}{}", err.code),
                if err.code == "nvml_init_failed" {
                    AlertSeverity::Critical
                } else {
                    AlertSeverity::Warning
                },
                ctx.limits.machine().sensor_error_for_sec,
                Some(format!("Sensor error on {host} [{}]: {messages}", err.code)),
            )
            .on(err.device.as_ref().unwrap_or(&err.component)),
        );
    }
}

/// Compares the hardware in this sample with everything the host has had.
fn check_inventory(ctx: &HostContext<'_>, snap: &NodeSnapshot, out: &mut Vec<Finding>) {
    let host = &ctx.node.config.name;
    let present: Vec<String> = snap
        .gpus
        .iter()
        .map(|g| gpu_id(g, &ctx.node.baseline_gpus))
        .collect();
    for known in &ctx.node.baseline_gpus {
        let missing = !present.contains(&known.id);
        let mut finding = condition(
            format!("gpu:{}:missing", known.id),
            Kind::HardwareDropped,
            "gpu.present",
            AlertSeverity::Critical,
            30,
            missing.then(|| {
                format!(
                    "{} is missing from {host} ({}). {IF_ON_PURPOSE}",
                    known.model, known.id
                )
            }),
        );
        finding.device = Some(known.model.clone());
        finding.device_id = Some(known.id.clone());
        out.push(finding);
    }

    let host_stalled = snap
        .sensor_errors
        .iter()
        .any(|e| e.component == "host" && e.code == STALLED);
    if ctx.node.baseline_has_cpu_temp && !host_stalled {
        out.push(
            condition(
                "cpu_temp:missing",
                Kind::HardwareDropped,
                "cpu.temp_c",
                AlertSeverity::Warning,
                30,
                snap.cpu.temp_c.is_none().then(|| {
                    format!(
                        "CPU temperature sensor disappeared on {host} ({})",
                        snap.cpu.model
                    )
                }),
            )
            .on(&snap.cpu.model),
        );
    }
}

/// The disks of a kind that this host should have.
fn remembered(node: &NodeRuntime, kind: DiskKind) -> impl Iterator<Item = &KnownDisk> {
    let disks = node.disks.iter();
    disks.filter(move |d| d.remembered && d.kind == kind)
}

fn check_filesystems(ctx: &HostContext<'_>, scan: &FilesystemScan, out: &mut Vec<Finding>) {
    let host = &ctx.node.config.name;
    for known in remembered(ctx.node, DiskKind::Filesystem) {
        let p = ctx.limits.of(Some(&known.id));
        let label = shortened(&known.name);
        let listed = scan.items.iter().find(|f| f.id == known.id);
        if let Some(f) = listed {
            out.extend(check_space(host, p, &label, f));
            out.extend(f.inodes_used_pct.map(|used| {
                let pair = &p.disk_inodes_pct;
                Level {
                    key: format!("fs:{}:inodes", f.id),
                    kind: Kind::DiskInodes,
                    metric: "disk.inodes_used_pct".into(),
                    pair,
                    hysteresis: p.hysteresis_pct,
                    subject: format!("Inode use of disk {label} on {host}"),
                    unit: "%",
                }
                .finding(used)
                .on_device(&label, &f.id)
            }));
        }
        // Something at its place that may be there only for now, such as a USB stick, hides
        // whether it is really gone.
        let hidden = || {
            let mut others = scan.items.iter().filter(|f| !is_lasting(f));
            others.any(|f| Some(&f.path_key) == known.path_key.as_ref())
        };
        // Only a complete list shows that something is not there.
        if listed.is_some() || (scan.complete && !hidden()) {
            out.push(
                condition(
                    format!("fs:{}:mounted", known.id),
                    Kind::DiskNotMounted,
                    "disk.mounted",
                    AlertSeverity::Warning,
                    120,
                    listed
                        .is_none()
                        .then(|| format!("Disk {label} on {host} is not mounted. {IF_ON_PURPOSE}")),
                )
                .on_device(&label, &known.id),
            );
        }
    }
}

fn check_space(host: &str, p: &AlarmPolicy, label: &str, f: &Filesystem) -> Option<Finding> {
    let (used_pct, used, free) = (f.used_pct?, f.used_bytes?, f.free_bytes?);
    let usable = used.saturating_add(free);
    let level = |pct, free_gib| effective_pct(pct, free_gib, usable);
    let pair = ThresholdPair {
        warn: level(p.disk_used_pct.warn, p.disk_free_warn_gib),
        crit: level(p.disk_used_pct.crit, p.disk_free_crit_gib),
        ..p.disk_used_pct
    };
    let total = f.total_bytes.unwrap_or(usable);
    let finding = Level {
        key: format!("fs:{}:space", f.id),
        kind: Kind::DiskSpace,
        metric: "disk.used_pct".into(),
        pair: &pair,
        hysteresis: p.hysteresis_pct,
        subject: format!(
            "Disk {label} on {host} has {} free of {} and",
            size(free),
            size(total)
        ),
        unit: "% full",
    }
    .finding(used_pct);
    Some(finding.on_device(label, &f.id))
}

fn check_drives(ctx: &HostContext<'_>, scan: &NvmeScan, out: &mut Vec<Finding>) {
    let host = &ctx.node.config.name;
    for known in remembered(ctx.node, DiskKind::Nvme) {
        let p = ctx.limits.of(Some(&known.id));
        let label = known.label();
        let listed = scan.items.iter().find(|d| d.id == known.id);
        if let Some(temp) = listed.and_then(|d| d.temp_c) {
            out.push(
                Level {
                    key: format!("nvme:{}:temp", known.id),
                    kind: Kind::NvmeTemp,
                    metric: "nvme.temp_c".into(),
                    pair: &p.nvme_temp,
                    hysteresis: p.hysteresis_c,
                    subject: format!("NVMe {label} on {host} temperature"),
                    unit: "°C",
                }
                .finding(temp)
                .on_device(&label, &known.id),
            );
        }
        if listed.is_some() || scan.complete {
            out.push(
                condition(
                    format!("nvme:{}:missing", known.id),
                    Kind::HardwareDropped,
                    "nvme.present",
                    AlertSeverity::Critical,
                    60,
                    listed
                        .is_none()
                        .then(|| format!("NVMe {label} is missing from {host}. {IF_ON_PURPOSE}")),
                )
                .on_device(&label, &known.id),
            );
        }
    }
}

const GIB: f64 = (1u64 << 30) as f64;

/// The percentage at which a file system reaches a limit: at `pct`, but only when no more
/// than `free_gib` is free as well.
fn effective_pct(pct: f64, free_gib: u64, usable_bytes: u64) -> f64 {
    if free_gib == 0 || usable_bytes == 0 {
        return pct;
    }
    pct.max(100.0 * (1.0 - free_gib as f64 * GIB / usable_bytes as f64))
}

/// A number of bytes for people, such as "41.2 GiB".
pub fn size(bytes: u64) -> String {
    let gib = bytes as f64 / GIB;
    if gib < 1.0 {
        format!("{:.1} MiB", gib * 1024.0)
    } else if gib < 1024.0 {
        format!("{gib:.1} GiB")
    } else {
        format!("{:.1} TiB", gib / 1024.0)
    }
}

/// Cuts a long path in the middle, so that a message always has room for the numbers.
fn shortened(path: &str) -> String {
    const LONGEST: usize = 60;
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= LONGEST {
        return path.into();
    }
    let half = (LONGEST - 1) / 2;
    let text = |part: &[char]| part.iter().collect::<String>();
    format!(
        "{}…{}",
        text(&chars[..LONGEST - 1 - half]),
        text(&chars[chars.len() - half..])
    )
}
