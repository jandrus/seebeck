//! Tests of the monitor through its public seams: a fake clock, fake nodes and a fake
//! notifier around the real core, storage and HTTP router.

mod access;
mod alerting;
mod commands;
mod delivery;
mod disk_alerts;
mod disks;
mod email;
mod fleet;
mod interfaces;
mod limits;
mod local;
mod setup;
mod storage;
mod wording;

use async_trait::async_trait;
use jiff::{SignedDuration, Timestamp};
use seebeck_protocol::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use crate::alerts::AlertTransition;
use crate::core::{Clock, CoreOptions, MonitorCore};
use crate::email::{Mail, Mailer};
use crate::notify::SendError;
use crate::poller::{FetchResult, NodeFetcher};
use crate::storage::alerts::Channel;
use crate::storage::email::EmailRuntimeConfig;
use crate::storage::{Retention, Storage, StorageError, TelegramRuntimeConfig};
use crate::telegram::{Inbox, Incoming, Notifier};

pub const TOKEN: &str = "999999:SUPER_SECRET_TOKEN_9876";
pub const PASSWORD: &str = "SUPER_SECRET mail pass";

pub struct FakeClock {
    wall: Mutex<Timestamp>,
    started: Instant,
    elapsed: Mutex<StdDuration>,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            wall: Mutex::new("2026-12-22T10:00:00Z".parse().unwrap()),
            started: Instant::now(),
            elapsed: Mutex::default(),
        }
    }

    pub fn advance(&self, secs: u64) {
        *self.elapsed.lock().unwrap() += StdDuration::from_secs(secs);
        self.set_back(-(secs as i64));
    }

    /// Changes only the wall clock, like a time server correcting it.
    pub fn set_back(&self, secs: i64) {
        *self.wall.lock().unwrap() -= SignedDuration::from_secs(secs);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.wall.lock().unwrap()
    }

    fn instant(&self) -> Instant {
        self.started + *self.elapsed.lock().unwrap()
    }
}

#[derive(Default)]
pub struct FakeNodes {
    answers: Mutex<HashMap<String, Result<NodeSnapshot, String>>>,
    pub polled: Mutex<Vec<String>>,
}

#[async_trait]
impl NodeFetcher for FakeNodes {
    async fn fetch(&self, base_url: &str) -> Result<FetchResult, String> {
        self.polled.lock().unwrap().push(base_url.into());
        let answers = self.answers.lock().unwrap();
        answers
            .get(base_url)
            .cloned()
            .unwrap_or_else(|| Err("no such fake node".into()))
            .map(|snapshot| FetchResult {
                snapshot,
                latency_ms: 12,
            })
    }
}

#[derive(Default)]
pub struct FakeNotifier {
    pub sent: Mutex<Vec<String>>,
    pub failure: Mutex<Option<SendError>>,
    pub attempts: Mutex<usize>,
    /// What people wrote to the bot.
    pub inbox: Mutex<Vec<Incoming>>,
    /// Why messages cannot be fetched.
    pub deaf: Mutex<Option<SendError>>,
    /// No message comes, and the request stays open.
    pub hangs: Mutex<bool>,
    /// From where messages were asked for each time.
    pub asked_from: Mutex<Vec<Option<i64>>>,
}

#[async_trait]
impl Notifier for FakeNotifier {
    async fn send(&self, _: &TelegramRuntimeConfig, html: &str) -> Result<(), SendError> {
        *self.attempts.lock().unwrap() += 1;
        if let Some(e) = self.failure.lock().unwrap().clone() {
            return Err(e);
        }
        self.sent.lock().unwrap().push(html.into());
        Ok(())
    }

    async fn username(&self, _: &TelegramRuntimeConfig) -> Result<String, SendError> {
        Ok("rigs_bot".into())
    }

    async fn receive(
        &self,
        _: &TelegramRuntimeConfig,
        from: Option<i64>,
    ) -> Result<Inbox, SendError> {
        self.asked_from.lock().unwrap().push(from);
        if let Some(e) = self.deaf.lock().unwrap().clone() {
            return Err(e);
        }
        let hangs = *self.hangs.lock().unwrap();
        if hangs {
            std::future::pending::<()>().await;
        }
        let messages = std::mem::take(&mut *self.inbox.lock().unwrap());
        let next = from.unwrap_or(500) + messages.len() as i64;
        Ok(Inbox {
            messages,
            next: Some(next),
        })
    }
}

#[derive(Default)]
pub struct FakeMailer {
    pub sent: Mutex<Vec<Mail>>,
    pub failure: Mutex<Option<SendError>>,
    pub attempts: Mutex<usize>,
}

#[async_trait]
impl Mailer for FakeMailer {
    async fn send(&self, _: &EmailRuntimeConfig, mail: &Mail) -> Result<(), SendError> {
        *self.attempts.lock().unwrap() += 1;
        if let Some(e) = self.failure.lock().unwrap().clone() {
            return Err(e);
        }
        self.sent.lock().unwrap().push(mail.clone());
        Ok(())
    }
}

/// A monitor with fake surroundings. Hosts are polled every 10 seconds.
pub struct Bench {
    pub core: Arc<MonitorCore>,
    pub clock: Arc<FakeClock>,
    pub nodes: Arc<FakeNodes>,
    pub notifier: Arc<FakeNotifier>,
    pub mailer: Arc<FakeMailer>,
}

impl Bench {
    pub fn new() -> Self {
        Self::on(Storage::open_in_memory().unwrap())
    }

    pub fn on(storage: Storage) -> Self {
        let clock = Arc::new(FakeClock::new());
        let nodes = Arc::new(FakeNodes::default());
        let notifier = Arc::new(FakeNotifier::default());
        let mailer = Arc::new(FakeMailer::default());
        let core = Arc::new(MonitorCore::new(
            Arc::new(storage),
            nodes.clone(),
            notifier.clone(),
            mailer.clone(),
            clock.clone(),
            CoreOptions {
                poll_interval_sec: 10,
                retention: Retention {
                    sample_days: 30,
                    alert_days: 365,
                },
            },
        ));
        Self {
            core,
            clock,
            nodes,
            notifier,
            mailer,
        }
    }

    pub fn with_telegram() -> Self {
        let b = Self::new();
        b.enable_telegram(true);
        b
    }

    pub fn enable_telegram(&self, enabled: bool) {
        self.core
            .update_telegram(&TelegramSettingsUpdate {
                enabled,
                bot_token: Some(TOKEN.into()),
                clear_bot_token: false,
                chat_id: "-100123".into(),
                send_resolved: true,
                dashboard_url: "http://10.0.1.5:8080".into(),
            })
            .unwrap();
    }

    pub fn enable_email(&self, enabled: bool) {
        let update = EmailSettingsUpdate {
            enabled,
            ..mailbox()
        };
        self.core.update_email(&update).unwrap();
    }

    /// Changes the defaults and the limits of every machine on the bench.
    pub fn policy(&self, change: impl Fn(&mut AlarmPolicy)) {
        let mut defaults = self.core.alarm_defaults().unwrap();
        change(&mut defaults.policy);
        self.core.update_alarm_defaults(&defaults).unwrap();
        for host in self.core.host_names().unwrap() {
            self.limit(&host, |u| change(&mut u.policy)).unwrap();
        }
    }

    pub fn limits(&self, host: &str) -> HostAlarms {
        let all = self.core.host_alarms().unwrap();
        all.into_iter().find(|h| h.host == host).unwrap()
    }

    /// Changes the limits of one machine and its devices.
    pub fn limit(
        &self,
        host: &str,
        change: impl FnOnce(&mut HostAlarmsUpdate),
    ) -> Result<HostAlarms, StorageError> {
        let now = self.limits(host);
        let devices = now.devices.into_iter().filter(|d| !d.own.is_empty());
        let mut update = HostAlarmsUpdate {
            revision: now.revision,
            policy: now.policy,
            devices: devices
                .map(|d| DeviceUpdate {
                    id: d.id,
                    own: d.own,
                })
                .collect(),
        };
        change(&mut update);
        self.core.update_host_alarms(now.node_id, &update)
    }

    pub fn add(&self, host: &str) -> i64 {
        self.core.create_node(&node(host)).unwrap().id
    }

    /// Makes `host` answer with a snapshot taken now.
    pub fn report(&self, host: &str, change: impl FnOnce(&mut NodeSnapshot)) {
        let mut snap = snapshot(host, self.core.now());
        change(&mut snap);
        self.nodes
            .answers
            .lock()
            .unwrap()
            .insert(url(host), Ok(snap));
    }

    pub fn fail(&self, host: &str) {
        self.nodes
            .answers
            .lock()
            .unwrap()
            .insert(url(host), Err("Connection refused (os error 111)".into()));
    }

    /// Lets one poll interval pass and polls.
    pub async fn cycle(&self) -> Vec<Change> {
        self.clock.advance(10);
        self.poll().await
    }

    pub async fn poll(&self) -> Vec<Change> {
        let transitions = self.core.run_poll_cycle().await.unwrap();
        transitions.iter().map(Change::from).collect()
    }

    /// Polls `host` for `secs` seconds with a fresh reading each time.
    pub async fn run(
        &self,
        host: &str,
        secs: u64,
        change: impl Fn(&mut NodeSnapshot),
    ) -> Vec<Change> {
        let mut all = Vec::new();
        for _ in 0..secs / 10 {
            self.clock.advance(10);
            self.report(host, &change);
            all.extend(self.poll().await);
        }
        all
    }

    pub async fn deliver(&self) -> Vec<String> {
        let _ = self.core.deliver_notifications(Channel::Telegram).await;
        std::mem::take(&mut *self.notifier.sent.lock().unwrap())
    }

    pub async fn deliver_email(&self) -> Vec<Mail> {
        let _ = self.core.deliver_notifications(Channel::Email).await;
        std::mem::take(&mut *self.mailer.sent.lock().unwrap())
    }

    pub fn firing(&self) -> Vec<AlertEvent> {
        self.core
            .list_alerts(Some(AlertState::Firing), None, 1000)
            .unwrap()
    }
}

/// What happened to an alert, in a form that is easy to compare.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Fired(AlertConditionKind, AlertSeverity),
    Escalated(AlertConditionKind),
    Closed(AlertConditionKind, AlertResolution),
}

impl From<&AlertTransition> for Change {
    fn from(t: &AlertTransition) -> Self {
        match t {
            AlertTransition::Fired(a) => Self::Fired(a.kind, a.severity),
            AlertTransition::Escalated(a) => Self::Escalated(a.kind),
            AlertTransition::Resolved(a) => Self::Closed(a.kind, a.resolution.unwrap()),
        }
    }
}

/// Complete email settings.
pub fn mailbox() -> EmailSettingsUpdate {
    EmailSettingsUpdate {
        enabled: true,
        host: "smtp.example.com".into(),
        port: 587,
        encryption: EmailEncryption::Starttls,
        username: "rigs@example.com".into(),
        password: Some(PASSWORD.into()),
        clear_password: false,
        from: String::new(),
        to: vec!["ops@example.com".into(), "boss@example.org".into()],
        send_resolved: true,
        dashboard_url: None,
    }
}

pub fn url(host: &str) -> String {
    format!("http://{}:9110", host.replace(' ', "-"))
}

pub fn node(host: &str) -> NodeConfigUpsert {
    NodeConfigUpsert {
        name: host.into(),
        url: url(host),
        enabled: true,
        tags: vec![],
        poll_interval_sec: None,
    }
}

pub fn gpu(index: u32) -> GpuMetrics {
    GpuMetrics {
        index,
        vendor: if index == 0 {
            GpuVendor::Nvidia
        } else {
            GpuVendor::Amd
        },
        model: format!("Card {index}"),
        uuid: Some(format!("GPU-{index}")),
        pci_bus_id: Some(format!("0000:0{}:00.0", index + 1)),
        power_state: GpuPowerState::Active,
        temp_c: Some(60.0),
        hotspot_temp_c: Some(70.0),
        memory_temp_c: None,
        util_pct: Some(75.0),
        vram_used_bytes: Some(12_000_000_000),
        vram_total_bytes: Some(24_000_000_000),
        vram_pct: Some(50.0),
        power_watts: Some(280.0),
        fan_pct: Some(60.0),
    }
}

pub fn sensor_error(code: &str) -> SensorError {
    SensorError {
        component: "nvml".into(),
        code: code.into(),
        device: Some("nvidia".into()),
        message: "driver crashed".into(),
    }
}

/// A healthy host with two GPUs.
pub fn snapshot(host: &str, at: Timestamp) -> NodeSnapshot {
    NodeSnapshot {
        schema_version: SCHEMA_VERSION,
        node_version: "0.2.0".into(),
        hostname: host.into(),
        os_pretty: "CachyOS Linux".into(),
        kernel: "6.12".into(),
        uptime_sec: 1000,
        collected_at: at,
        sample_interval_sec: Some(5),
        cpu: CpuMetrics {
            model: "AMD Ryzen 9 7950X".into(),
            vendor: CpuVendor::Amd,
            logical_cores: 32,
            physical_cores: Some(16),
            usage_pct: Some(40.0),
            temp_c: Some(55.0),
            temp_source: Some("k10temp/Tdie".into()),
            sensors: vec![],
        },
        memory: MemoryMetrics {
            total_bytes: 64_000_000_000,
            used_bytes: 32_000_000_000,
            available_bytes: 32_000_000_000,
            usage_pct: 50.0,
        },
        gpus: vec![gpu(0), gpu(1)],
        filesystems: None,
        nvme: None,
        sensor_errors: vec![],
        unsupported: vec![],
    }
}
