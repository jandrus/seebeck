use jiff::Timestamp;
use seebeck_protocol::{Filesystem, MemoryMetrics, NodeHealth, NodeSnapshot, NvmeDrive};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::error;

use crate::collector::disks::{
    DISK_INTERVAL, DiskSample, DiskScan, DiskScans, DiskSource, Disks, Progress,
};
use crate::collector::{GpuSample, HostSample, STALLED, TelemetryCollector, assemble, stalled};

/// Reads each sensor source on its own thread and combines the latest samples.
///
/// A driver call that never returns therefore blocks one thread, not the node, and
/// stuck calls cannot pile up. Readings older than [`Sampler::stall_after`] are
/// dropped rather than repeated.
///
/// Disks are read less often than the rest, and nothing waits for them: until their first
/// answer they are simply not in the snapshot.
pub struct Sampler {
    host: Slot<HostSample>,
    gpus: Vec<(&'static str, Slot<GpuSample>)>,
    filesystems: DiskSlot<Filesystem>,
    nvme: DiskSlot<NvmeDrive>,
    interval: Duration,
    disk_interval: Duration,
    started_at: Instant,
}

struct Slot<T>(Mutex<Option<Sample<T>>>);

#[derive(Clone)]
struct Sample<T> {
    value: T,
    taken: Instant,
    taken_at: Timestamp,
}

impl<T: Clone> Slot<T> {
    fn empty() -> Self {
        Self(Mutex::new(None))
    }

    fn store(&self, value: T) {
        self.store_as_of(Instant::now(), Timestamp::now(), value);
    }

    fn store_as_of(&self, taken: Instant, taken_at: Timestamp, value: T) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sample {
            value,
            taken,
            taken_at,
        });
    }

    fn latest(&self) -> Option<Sample<T>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl<T> Sample<T> {
    fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.taken)
    }
}

/// The latest sample of a disk source, and what the source is reading now.
struct DiskSlot<T> {
    name: &'static str,
    slot: Slot<DiskSample<T>>,
    progress: Progress,
}

impl<T: Clone> DiskSlot<T> {
    fn empty(name: &'static str) -> Self {
        Self {
            name,
            slot: Slot::empty(),
            progress: Progress::default(),
        }
    }

    /// Reads the source once. The age counts from the beginning, because in a look that
    /// took long the first readings are old.
    fn fill(&self, source: &dyn DiskSource<T>) {
        let (taken, taken_at) = (Instant::now(), Timestamp::now());
        let sample = source.read(&self.progress);
        self.slot.store_as_of(taken, taken_at, sample);
    }

    /// The latest scan. If its readings are too old, the disks are listed without them.
    fn scan(&self, clock: &DiskClock, without_readings: fn(T) -> T) -> Option<DiskScan<T>> {
        let latest = self.slot.latest();
        let taken_at = latest
            .as_ref()
            .map_or(Timestamp::UNIX_EPOCH, |s| s.taken_at);
        let age = match &latest {
            Some(s) => s.age(clock.now),
            None => clock.since_start,
        };
        let sample = if age <= clock.limit {
            latest?.value
        } else {
            let last = latest.and_then(|s| s.value.items);
            let known = last.map(|items| items.into_iter().map(without_readings).collect());
            DiskSample {
                items: known,
                ..DiskSample::failed(stalled(self.name, Some(&self.progress.now())))
            }
        };
        Some(DiskScan {
            taken_at,
            interval_sec: clock.interval.as_secs(),
            sample,
        })
    }
}

struct DiskClock {
    now: Instant,
    since_start: Duration,
    limit: Duration,
    interval: Duration,
}

impl Sampler {
    /// Starts one thread per source.
    pub fn start(collector: Arc<TelemetryCollector>, interval: Duration) -> Arc<Self> {
        Self::start_with(collector, interval, interval.max(DISK_INTERVAL))
    }

    pub fn start_with(
        collector: Arc<TelemetryCollector>,
        interval: Duration,
        disk_interval: Duration,
    ) -> Arc<Self> {
        let names = collector.gpu_sources().iter().map(|s| s.name());
        let sampler = Arc::new(Self {
            host: Slot::empty(),
            gpus: names.map(|n| (n, Slot::empty())).collect(),
            filesystems: DiskSlot::empty(collector.disks().filesystems.name()),
            nvme: DiskSlot::empty(collector.disks().nvme.name()),
            interval,
            disk_interval,
            started_at: Instant::now(),
        });

        let (s, c) = (Arc::clone(&sampler), Arc::clone(&collector));
        spawn("host", interval, move || s.host.store(c.read_host()));
        for (i, source) in collector.gpu_sources().iter().enumerate() {
            let (s, source) = (Arc::clone(&sampler), Arc::clone(source));
            spawn(source.name(), interval, move || {
                s.gpus[i].1.store(source.read_gpus());
            });
        }
        let Disks { filesystems, nvme } = collector.disks().clone();
        let s = Arc::clone(&sampler);
        spawn(filesystems.name(), disk_interval, move || {
            s.filesystems.fill(&*filesystems);
        });
        let s = Arc::clone(&sampler);
        spawn(nvme.name(), disk_interval, move || s.nvme.fill(&*nvme));
        sampler
    }

    /// A sampler that holds these samples and never takes another.
    #[cfg(test)]
    pub fn idle(
        host: HostSample,
        gpus: Vec<(&'static str, GpuSample)>,
        disks: DiskScans,
        interval: Duration,
    ) -> Arc<Self> {
        let sampler = Self {
            host: Slot::empty(),
            gpus: gpus.iter().map(|(n, _)| (*n, Slot::empty())).collect(),
            filesystems: DiskSlot::empty("filesystems"),
            nvme: DiskSlot::empty("nvme"),
            interval,
            disk_interval: interval.max(DISK_INTERVAL),
            started_at: Instant::now(),
        };
        sampler.host.store(host);
        for (slot, (_, sample)) in sampler.gpus.iter().zip(gpus) {
            slot.1.store(sample);
        }
        sampler.put_disks(disks);
        Arc::new(sampler)
    }

    #[cfg(test)]
    pub fn put_disks(&self, disks: DiskScans) {
        let now = Instant::now();
        if let Some(scan) = disks.filesystems {
            let slot = &self.filesystems.slot;
            slot.store_as_of(now, scan.taken_at, scan.sample);
        }
        if let Some(scan) = disks.nvme {
            let slot = &self.nvme.slot;
            slot.store_as_of(now, scan.taken_at, scan.sample);
        }
    }

    /// How old a reading may get before its source counts as stalled.
    pub fn stall_after(&self) -> Duration {
        stall_after(self.interval)
    }

    fn disk_scans(&self, now: Instant) -> DiskScans {
        let clock = DiskClock {
            now,
            since_start: now.saturating_duration_since(self.started_at),
            limit: stall_after(self.disk_interval),
            interval: self.disk_interval,
        };
        DiskScans {
            filesystems: self.filesystems.scan(&clock, Filesystem::without_readings),
            nvme: self.nvme.scan(&clock, NvmeDrive::without_readings),
        }
    }

    /// The current state of this machine, or `None` until every source has either
    /// answered once or run out of time.
    pub fn snapshot(&self, now: Instant) -> Option<NodeSnapshot> {
        let limit = self.stall_after();
        let host = self.host.latest()?;
        let samples: Vec<_> = self.gpus.iter().map(|(n, s)| (*n, s.latest())).collect();
        let starting = now.saturating_duration_since(self.started_at) <= limit;
        if starting && samples.iter().any(|(_, s)| s.is_none()) {
            return None;
        }

        let collected_at = samples
            .iter()
            .filter_map(|(_, s)| s.as_ref().map(|s| s.taken_at))
            .fold(host.taken_at, Ord::max);

        let host = if host.age(now) > limit {
            stalled_host(host.value)
        } else {
            host.value
        };
        let gpus = samples
            .into_iter()
            .map(|(name, sample)| match sample {
                Some(s) if s.age(now) <= limit => s.value,
                other => stalled_gpus(name, other.map(|s| s.value)),
            })
            .collect();
        Some(assemble(
            host,
            gpus,
            self.disk_scans(now),
            collected_at,
            Some(self.interval.as_secs()),
        ))
    }

    /// Whether CPU and memory were read at least once.
    pub fn has_started(&self) -> bool {
        self.host.latest().is_some()
    }

    pub fn health(&self, now: Instant) -> NodeHealth {
        let limit = self.stall_after();
        let host = self.host.latest();
        let snapshot = self.snapshot(now);
        let host_stalled = match &host {
            Some(h) => h.age(now) > limit,
            None => now.saturating_duration_since(self.started_at) > limit,
        };
        let status = match &snapshot {
            _ if host_stalled => "stalled",
            None => "starting",
            Some(s) if s.sensor_errors.iter().any(|e| e.code == STALLED) => "degraded",
            Some(_) => "ok",
        };
        NodeHealth {
            status: status.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            ready: matches!(status, "ok" | "degraded"),
            hostname: host
                .as_ref()
                .map(|h| h.value.hostname.clone())
                .unwrap_or_default(),
            uptime_sec: now.saturating_duration_since(self.started_at).as_secs(),
            last_collected_at: snapshot.as_ref().map(|s| s.collected_at),
            snapshot_age_sec: host.map(|h| h.age(now).as_secs()),
            sensor_error_count: snapshot.map_or(0, |s| s.sensor_errors.len()),
        }
    }
}

fn stall_after(interval: Duration) -> Duration {
    (interval * 3).max(Duration::from_secs(15))
}

fn spawn(name: &str, interval: Duration, mut read: impl FnMut() + Send + 'static) {
    let label = name.to_string();
    std::thread::Builder::new()
        .name(format!("sample-{name}"))
        .spawn(move || {
            loop {
                // A panic in one driver wrapper must not end its thread for good.
                if catch_unwind(AssertUnwindSafe(&mut read)).is_err() {
                    error!(source = %label, "sensor read panicked, retrying");
                }
                std::thread::sleep(interval);
            }
        })
        .expect("failed to start a sampling thread");
}

/// The machine is still known, but nothing measured.
fn stalled_host(mut host: HostSample) -> HostSample {
    host.cpu.usage_pct = None;
    host.cpu.temp_c = None;
    host.cpu.temp_source = None;
    host.cpu.sensors.clear();
    host.memory = MemoryMetrics {
        total_bytes: 0,
        used_bytes: 0,
        available_bytes: 0,
        usage_pct: 0.0,
    };
    host.errors = vec![stalled("host", None)];
    host
}

fn stalled_gpus(name: &str, last: Option<GpuSample>) -> GpuSample {
    let last = last.unwrap_or_default();
    GpuSample {
        gpus: last
            .gpus
            .into_iter()
            .map(|g| g.without_readings())
            .collect(),
        errors: vec![stalled(name, None)],
        unsupported: last.unsupported,
    }
}
