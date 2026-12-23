//! What the two disk sources share.

use jiff::Timestamp;
use seebeck_protocol::{Filesystem, NvmeDrive, SensorError, UnsupportedReading};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::collector::stalled;

/// How often disks are read, unless the node reads everything less often.
pub const DISK_INTERVAL: Duration = Duration::from_secs(30);

/// Everything one look at the file systems, or at the NVMe drives, has found.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskSample<T> {
    /// `None` if this machine cannot tell.
    pub items: Option<Vec<T>>,
    /// Whether `items` is all there is.
    pub complete: bool,
    pub errors: Vec<SensorError>,
    pub unsupported: Vec<UnsupportedReading>,
    /// What was left out or could not be read, for `seebeck-node doctor`.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub name: String,
    pub reason: String,
}

impl<T> DiskSample<T> {
    pub fn of(items: Vec<T>) -> Self {
        Self {
            items: Some(items),
            complete: true,
            errors: Vec::new(),
            unsupported: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// Nothing is known, because of `error`.
    pub fn failed(error: SensorError) -> Self {
        Self {
            complete: false,
            errors: vec![error],
            ..Self::of(Vec::new())
        }
    }

    pub fn unsupported(reading: &str, reason: impl Into<String>) -> Self {
        Self {
            items: None,
            complete: false,
            unsupported: vec![UnsupportedReading {
                reading: reading.into(),
                device: None,
                reason: reason.into(),
            }],
            ..Self::of(Vec::new())
        }
    }

    pub fn note(&mut self, name: impl Into<String>, reason: impl Into<String>) {
        self.notes.push(Note {
            name: name.into(),
            reason: reason.into(),
        });
    }
}

/// Seam for one kind of disk reading. Each source is read on its own thread.
pub trait DiskSource<T>: Send + Sync {
    /// Component name used in sensor errors.
    fn name(&self) -> &'static str;
    /// Says to `progress` what it reads next, before each call that could block.
    fn read(&self, progress: &Progress) -> DiskSample<T>;
}

/// What a source is reading at this moment, so that a call that never returns can be named.
#[derive(Clone, Default)]
pub struct Progress(Arc<Mutex<String>>);

impl Progress {
    pub fn reading(&self, what: &str) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = what.into();
    }

    pub fn now(&self) -> String {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// 16 hex digits that stand for `secret`, which itself never leaves this machine.
pub fn short_hash(purpose: &str, secret: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"seebeck ");
    hash.update(purpose);
    for part in secret {
        hash.update([0]);
        hash.update(part);
    }
    let digits = hash.finalize();
    digits[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// A sample, and when it was taken.
#[derive(Debug, Clone)]
pub struct DiskScan<T> {
    /// When the source began to read. Without items it means nothing.
    pub taken_at: Timestamp,
    pub interval_sec: u64,
    pub sample: DiskSample<T>,
}

/// The sources for disks.
#[derive(Clone)]
pub struct Disks {
    pub filesystems: Arc<dyn DiskSource<Filesystem>>,
    pub nvme: Arc<dyn DiskSource<NvmeDrive>>,
}

/// The latest scan of each source. `None` if there is none yet.
#[derive(Debug, Clone, Default)]
pub struct DiskScans {
    pub filesystems: Option<DiskScan<Filesystem>>,
    pub nvme: Option<DiskScan<NvmeDrive>>,
}

impl DiskScans {
    pub fn notes(&self) -> Vec<Note> {
        let filesystems = self.filesystems.iter().flat_map(|s| &s.sample.notes);
        let nvme = self.nvme.iter().flat_map(|s| &s.sample.notes);
        filesystems.chain(nvme).cloned().collect()
    }
}

impl Disks {
    /// Looks at everything once, and gives up on what does not answer within `limit`.
    pub fn look_once(&self, limit: Duration) -> DiskScans {
        let filesystems = Look::start(&self.filesystems);
        let nvme = Look::start(&self.nvme);
        let deadline = Instant::now() + limit;
        DiskScans {
            filesystems: Some(filesystems.finish(deadline)),
            nvme: Some(nvme.finish(deadline)),
        }
    }
}

/// One look on a thread of its own, which may never return.
struct Look<T> {
    name: &'static str,
    taken_at: Timestamp,
    progress: Progress,
    answer: mpsc::Receiver<DiskSample<T>>,
}

impl<T: Send + 'static> Look<T> {
    fn start(source: &Arc<dyn DiskSource<T>>) -> Self {
        let (send, answer) = mpsc::channel();
        let progress = Progress::default();
        let (source, note) = (Arc::clone(source), progress.clone());
        let name = source.name();
        std::thread::spawn(move || send.send(source.read(&note)));
        Self {
            name,
            taken_at: Timestamp::now(),
            progress,
            answer,
        }
    }

    fn finish(self, deadline: Instant) -> DiskScan<T> {
        let left = deadline.saturating_duration_since(Instant::now());
        let sample = self.answer.recv_timeout(left);
        DiskScan {
            taken_at: self.taken_at,
            interval_sec: DISK_INTERVAL.as_secs(),
            sample: sample.unwrap_or_else(|_| DiskSample {
                items: None,
                ..DiskSample::failed(stalled(self.name, Some(&self.progress.now())))
            }),
        }
    }
}
