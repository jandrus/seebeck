//! Alert engine: turns findings into incidents and queues notifications.
//!
//! An incident opens after its condition has held for `for_sec`, and closes only when
//! a fresh reading shows it is over. Missing data does neither.

use jiff::Timestamp;
use rusqlite::Transaction;
use seebeck_protocol::{AlertConditionKind, AlertEvent, AlertResolution, AlertSeverity};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::limits::HostLimits;
use crate::rules::{self, Check, Finding, HostContext, PollOutcome};
use crate::storage::alerts::{
    self as store, ActiveSilence, AlertDetails, Announcements, Channel, FiringAlert,
    NotificationKind,
};
use crate::storage::disks::NewScans;
use crate::storage::nodes::NodeRuntime;
use crate::storage::{Result, Storage, StorageError};

/// A change to an incident in this cycle.
#[derive(Debug, Clone)]
pub enum AlertTransition {
    Fired(AlertEvent),
    Escalated(AlertEvent),
    Resolved(AlertEvent),
}

/// Everything one evaluation needs besides the stored incidents.
pub struct Cycle<'a> {
    pub nodes: &'a [NodeRuntime],
    /// A machine without an entry was deleted in the meantime.
    pub limits: &'a HashMap<i64, HostLimits>,
    /// What each poll brought. Disks have a time of their own.
    pub outcomes: &'a HashMap<i64, (PollOutcome, NewScans)>,
    /// Default poll interval, for nodes without their own.
    pub poll_interval_sec: u64,
    /// The channels that can deliver now. Another one is not told about an incident, and
    /// hears of it once it can.
    pub audience: &'a [Listener],
    pub now: Timestamp,
}

#[derive(Debug, Clone, Copy)]
pub struct Listener {
    pub channel: Channel,
    /// Whether it also wants to know when an incident ends.
    pub resolved: bool,
}

#[derive(Debug, Default)]
pub struct CycleResult {
    pub transitions: Vec<AlertTransition>,
    pub queued: usize,
    /// The first host whose alerts could not be updated, with the reason. The changes
    /// of all other hosts are kept.
    pub failed: Option<(String, StorageError)>,
}

/// How long a condition has held, from fresh readings only.
#[derive(Debug, Clone)]
struct Timer {
    kind: AlertConditionKind,
    device_id: Option<String>,
    warn_since: Option<Timestamp>,
    crit_since: Option<Timestamp>,
    last_checked: Timestamp,
}

#[derive(Default)]
pub struct AlertEngine {
    timers: Mutex<HashMap<String, Timer>>,
}

impl AlertEngine {
    pub fn evaluate(&self, storage: &Storage, cycle: &Cycle<'_>) -> Result<CycleResult> {
        let mut timers = self.timers.lock().unwrap_or_else(|e| e.into_inner());
        // Work on a copy, so that a failed transaction leaves the timers as they were.
        let mut next_timers = timers.clone();
        let result = storage.transaction(|tx| run(tx, cycle, &mut next_timers))?;
        *timers = next_timers;
        Ok(result)
    }
}

fn run(
    tx: &Transaction<'_>,
    cycle: &Cycle<'_>,
    timers: &mut HashMap<String, Timer>,
) -> Result<CycleResult> {
    let silences = store::active_silences(tx, cycle.now)?;
    let mut open: HashMap<i64, Vec<FiringAlert>> = HashMap::new();
    for alert in store::firing(tx)? {
        open.entry(alert.node_id).or_default().push(alert);
    }

    let mut result = CycleResult::default();
    let mut live_timers: HashSet<String> = HashSet::new();
    for node in cycle.nodes {
        let Some(limits) = cycle.limits.get(&node.config.id) else {
            continue;
        };
        let incidents = open.remove(&node.config.id).unwrap_or_default();
        let before = (result.transitions.len(), result.queued);
        tx.execute_batch("SAVEPOINT one_host")?;
        let done = HostRun {
            tx,
            cycle,
            silences: &silences,
            node,
            limits,
            timers,
            live_timers: &mut live_timers,
            result: &mut result,
        }
        .run(incidents);
        match done {
            Ok(()) => tx.execute_batch("RELEASE one_host")?,
            Err(e) => {
                tx.execute_batch("ROLLBACK TO one_host; RELEASE one_host")?;
                result.transitions.truncate(before.0);
                result.queued = before.1;
                let host = node.config.name.clone();
                result.failed.get_or_insert((host, e));
            }
        }
    }
    timers.retain(|key, _| live_timers.contains(key));
    Ok(result)
}

struct HostRun<'a> {
    tx: &'a Transaction<'a>,
    cycle: &'a Cycle<'a>,
    silences: &'a [ActiveSilence],
    node: &'a NodeRuntime,
    limits: &'a HostLimits,
    timers: &'a mut HashMap<String, Timer>,
    live_timers: &'a mut HashSet<String>,
    result: &'a mut CycleResult,
}

impl HostRun<'_> {
    fn run(&mut self, incidents: Vec<FiringAlert>) -> Result<()> {
        let id = self.node.config.id;
        if !self.node.config.enabled {
            for alert in incidents {
                self.close(alert, AlertResolution::HostDisabled)?;
            }
            return Ok(());
        }

        let (outcome, new_scans) = self
            .cycle
            .outcomes
            .get(&id)
            .copied()
            .unwrap_or((PollOutcome::NotPolled, NewScans::default()));
        let ctx = HostContext {
            node: self.node,
            limits: self.limits,
            outcome,
            new_scans,
            poll_interval_sec: self.node.poll_interval_sec(self.cycle.poll_interval_sec),
            now: self.cycle.now,
        };
        let findings = rules::evaluate(&ctx);

        let prefix = format!("{id}:");
        // Conditions not checked now keep their timers for as long as the host exists and
        // the rule is on. A sensor error that would have been listed again, and was not, is
        // over.
        let lasting = |fingerprint: &str, timer: &Timer| {
            fingerprint
                .strip_prefix(&prefix)
                .is_some_and(|key| !rules::error_was_checked(&ctx, key))
                && rules::is_enabled(timer.kind, self.limits.of(timer.device_id.as_deref()))
        };
        let known: Vec<String> = self
            .timers
            .iter()
            .filter(|(fingerprint, timer)| lasting(fingerprint, timer))
            .map(|(fingerprint, _)| fingerprint.clone())
            .collect();
        self.live_timers.extend(known);

        let mut incidents: HashMap<String, FiringAlert> = incidents
            .into_iter()
            .map(|a| (a.event.fingerprint.clone(), a))
            .collect();
        let mut seen = HashSet::new();
        for finding in findings {
            // Two devices that claim one id cannot have two incidents.
            if !seen.insert(finding.key.clone()) {
                continue;
            }
            let fingerprint = format!("{prefix}{}", finding.key);
            let incident = incidents.remove(&fingerprint);
            let longest_gap = rules::longest_gap_sec(&ctx, &finding.key) as i64;
            self.apply(finding, fingerprint, incident, longest_gap)?;
        }
        for (fingerprint, alert) in incidents {
            let key = fingerprint.strip_prefix(&prefix).unwrap_or(&fingerprint);
            self.without_finding(key, alert, &ctx)?;
        }
        Ok(())
    }

    /// Handles a condition that fresh evidence speaks to.
    fn apply(
        &mut self,
        finding: Finding,
        fingerprint: String,
        incident: Option<FiringAlert>,
        longest_gap: i64,
    ) -> Result<()> {
        let now = self.cycle.now;
        let current = incident.as_ref().map(|a| a.event.severity);
        let before = incident.as_ref().and_then(|a| a.event.threshold);
        let (warn_met, crit_met) = levels_met(&finding.check, current, before);

        let timer = self
            .timers
            .entry(fingerprint.clone())
            .or_insert_with(|| Timer {
                kind: finding.kind,
                device_id: finding.device_id.clone(),
                warn_since: None,
                crit_since: None,
                last_checked: now,
            });
        // Two hot readings with a long silence between them do not show that it was
        // hot throughout. A negative gap means the monitor's clock was set back.
        if !(0..=longest_gap).contains(&(now - timer.last_checked).as_secs()) {
            timer.warn_since = None;
            timer.crit_since = None;
        }
        timer.last_checked = now;
        let held = |met: bool, since: &mut Option<Timestamp>| {
            if !met {
                *since = None;
                return false;
            }
            (now - *since.get_or_insert(now)).as_secs() >= finding.for_sec as i64
        };
        let warn_held = held(warn_met, &mut timer.warn_since);
        let crit_held = held(crit_met, &mut timer.crit_since);

        let severity = if crit_met && (crit_held || current == Some(AlertSeverity::Critical)) {
            Some(AlertSeverity::Critical)
        } else if warn_met && (warn_held || current.is_some()) {
            Some(AlertSeverity::Warning)
        } else {
            None
        };
        if warn_met || crit_met {
            self.live_timers.insert(fingerprint.clone());
        } else {
            self.live_timers.remove(&fingerprint);
        }

        let Some(severity) = severity else {
            return match incident {
                Some(alert) => self.close(alert, AlertResolution::Recovered),
                None => Ok(()),
            };
        };
        let details = describe(&finding, severity);
        let silenced = self.is_silenced(finding.kind);
        let (id, announced) = match incident {
            Some(a) => {
                store::confirm_incident(self.tx, a.event.id, &details, now)?;
                (a.event.id, a.announced)
            }
            None => {
                let id = store::open_incident(
                    self.tx,
                    self.node.config.id,
                    &fingerprint,
                    finding.kind,
                    finding.device_id.as_deref(),
                    &details,
                    now,
                )?;
                (id, Announcements::new())
            }
        };
        store::set_flags(self.tx, id, false, silenced)?;
        let event = store::event_by_id(self.tx, id)?;
        match current {
            None => self
                .result
                .transitions
                .push(AlertTransition::Fired(event.clone())),
            Some(before) if severity > before => self
                .result
                .transitions
                .push(AlertTransition::Escalated(event.clone())),
            Some(_) => {}
        }
        self.announce(&event, &announced)
    }

    /// Handles an open incident that nothing in this cycle speaks to.
    fn without_finding(
        &mut self,
        key: &str,
        alert: FiringAlert,
        ctx: &HostContext<'_>,
    ) -> Result<()> {
        let limits = self.limits.of(alert.event.device_id.as_deref());
        if !rules::is_enabled(alert.event.kind, limits) {
            return self.close(alert, AlertResolution::RuleDisabled);
        }
        if rules::error_was_checked(ctx, key) {
            return self.close(alert, AlertResolution::Recovered);
        }
        if rules::is_forgotten_disk(self.node, key, alert.event.device_id.as_deref()) {
            return self.close(alert, AlertResolution::DeviceRemoved);
        }
        if ctx.outcome == PollOutcome::NewSample {
            // The operator reset the baseline, so this device is gone on purpose.
            if let Some(device) = &alert.event.device_id
                && rules::disk_kind(key).is_none()
                && !self.node.baseline_gpus.iter().any(|b| b.id == *device)
            {
                return self.close(alert, AlertResolution::DeviceRemoved);
            }
            // The same for the CPU sensor. With a reading there would be a finding.
            if matches!(key, "cpu_temp" | "cpu_temp:missing") && !self.node.baseline_has_cpu_temp {
                return self.close(alert, AlertResolution::DeviceRemoved);
            }
        }

        let age = (self.cycle.now - alert.event.last_seen_at).as_secs();
        let no_data = age > rules::longest_gap_sec(ctx, key) as i64
            || rules::is_offline(self.node, self.limits.machine(), self.cycle.now);
        let silenced = self.is_silenced(alert.event.kind);
        store::set_flags(self.tx, alert.event.id, no_data, silenced)?;
        let event = store::event_by_id(self.tx, alert.event.id)?;
        self.announce(&event, &alert.announced)
    }

    fn close(&mut self, alert: FiringAlert, resolution: AlertResolution) -> Result<()> {
        store::close_incident(self.tx, alert.event.id, resolution, self.cycle.now)?;
        let event = store::event_by_id(self.tx, alert.event.id)?;
        if resolution == AlertResolution::Recovered && !self.is_silenced(event.kind) {
            for to in self.cycle.audience {
                if to.resolved && alert.announced.contains_key(&to.channel) {
                    self.queue(to.channel, NotificationKind::Resolved, &event)?;
                }
            }
        }
        self.result
            .transitions
            .push(AlertTransition::Resolved(event));
        Ok(())
    }

    /// Queues a notification for each channel that does not know about this incident yet,
    /// has not heard how bad it got, or is due a reminder.
    fn announce(&mut self, event: &AlertEvent, announced: &Announcements) -> Result<()> {
        if event.silenced {
            return Ok(());
        }
        for &Listener { channel, .. } in self.cycle.audience {
            let kind = match announced.get(&channel) {
                None => NotificationKind::Fired,
                Some(known) if event.severity > known.severity => NotificationKind::Escalated,
                Some(known) => {
                    let every = i64::from(self.limits.machine().renotify_interval_min);
                    let due = (self.cycle.now - known.at).as_mins() >= every;
                    // Reminders must not pile up while delivery is failing.
                    if every == 0 || !due || store::has_undelivered(self.tx, channel, event.id)? {
                        continue;
                    }
                    NotificationKind::Reminder
                }
            };
            self.queue(channel, kind, event)?;
        }
        Ok(())
    }

    fn queue(
        &mut self,
        channel: Channel,
        kind: NotificationKind,
        event: &AlertEvent,
    ) -> Result<()> {
        store::queue_notification(self.tx, channel, kind, event, self.cycle.now)?;
        self.result.queued += 1;
        Ok(())
    }

    fn is_silenced(&self, kind: AlertConditionKind) -> bool {
        self.silences
            .iter()
            .any(|s| s.covers(self.node.config.id, kind))
    }
}

/// A limit that rises by less was not raised by anybody: a large disk is judged by what is
/// free, and that limit moves a little in percent when the size of the disk does.
const RAISED: f64 = 0.05;

/// Which levels the reading is at. The margin applies only to a level the incident
/// has already reached, so it can hold an alert but never raise one. `before` is the limit
/// that the incident was last compared with.
fn levels_met(check: &Check, current: Option<AlertSeverity>, before: Option<f64>) -> (bool, bool) {
    match check {
        Check::Level {
            value,
            warn,
            crit,
            warn_margin,
            crit_margin,
            ..
        } => {
            let critical = current == Some(AlertSeverity::Critical);
            // Somebody raised the limit. An alert must not go on because of the old one.
            let limit = if critical { crit } else { warn };
            let raised = before.is_some_and(|before| limit - before > RAISED);
            let slack = |reached: bool, margin: &f64| match reached && !raised {
                true => *margin,
                false => 0.0,
            };
            (
                *value >= warn - slack(current.is_some(), warn_margin),
                *value >= crit - slack(critical, crit_margin),
            )
        }
        Check::Condition {
            problem, severity, ..
        } => {
            let active = problem.is_some();
            (active, active && *severity == AlertSeverity::Critical)
        }
    }
}

fn describe(finding: &Finding, severity: AlertSeverity) -> AlertDetails {
    let (value, threshold, message) = match &finding.check {
        Check::Level {
            value,
            warn,
            crit,
            subject,
            unit,
            ..
        } => {
            let limit = match severity {
                AlertSeverity::Critical => crit,
                AlertSeverity::Warning => warn,
            };
            (
                Some(*value),
                Some(*limit),
                format!("{subject} is {value:.1}{unit} (threshold {limit:.1}{unit})"),
            )
        }
        Check::Condition {
            problem,
            value,
            threshold,
            ..
        } => (*value, *threshold, problem.clone().unwrap_or_default()),
    };
    AlertDetails {
        severity,
        device: finding.device.clone(),
        metric: finding.metric.clone(),
        value,
        threshold,
        message,
    }
}
