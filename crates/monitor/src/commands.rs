//! Answers to people who write to the Telegram bot. Commands only read, and only the chat
//! that gets the alerts is answered. An answer shows no more than a visitor of the web
//! page may see.

use jiff::Timestamp;
use seebeck_protocol::{
    AnomalyItem, Filesystem, FleetStatus, FleetSummary, GpuMetrics, GpuPowerState, HostDetail,
    HostRollup, HostStatus,
};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::Notify;
use tracing::warn;

use crate::core::MonitorCore;
use crate::fleet::{ReadScope, anomaly};
use crate::notify::{SendError, alarm_icon, shortened};
use crate::rules::size;
use crate::storage::StorageError;
use crate::telegram::{Incoming, MAX_MESSAGE_LEN, escape_html, link, message_len};

/// Name and purpose of each command, as people enter them at @BotFather.
pub const COMMANDS: [(&str, &str); 4] = [
    ("status", "See if all machines are fine"),
    ("alerts", "List the active alarms"),
    ("nodes", "List all machines and their state"),
    ("host", "Readings of one machine, such as /host atlas"),
];
/// Names of silent machines that `/status` shows.
const MAX_SILENT: usize = 10;

/// What came of waiting for messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// Telegram is not in use.
    Off,
    Nothing,
    Messages,
}

/// How far the messages to the bot have been read.
#[derive(Default)]
pub struct Hearing {
    place: Mutex<Option<Place>>,
    /// Wakes the loop when the Telegram settings changed.
    pub changed: Notify,
}

struct Place {
    /// Every bot counts its messages from its own number.
    bot_token: String,
    username: String,
    next: Option<i64>,
}

impl Hearing {
    fn place(&self) -> MutexGuard<'_, Option<Place>> {
        self.place.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Status,
    Alerts,
    Nodes,
    Host(String),
    Help,
}

impl Command {
    /// `None` for anything that is not meant for this bot.
    fn read(message: &Incoming, bot: &str) -> Option<Self> {
        let text = message.text.trim();
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let word = word.strip_prefix('/')?;
        let (name, to) = match word.split_once('@') {
            Some((name, to)) => (name, Some(to)),
            None => (word, None),
        };
        if to.is_some_and(|to| !to.eq_ignore_ascii_case(bot)) {
            return None;
        }
        match name.to_ascii_lowercase().as_str() {
            "status" => Some(Self::Status),
            "alerts" => Some(Self::Alerts),
            "nodes" => Some(Self::Nodes),
            "host" => Some(Self::Host(rest.trim().into())),
            "start" | "help" => Some(Self::Help),
            // In a group it may be a command of another bot.
            _ => (message.private || to.is_some()).then_some(Self::Help),
        }
    }
}

impl MonitorCore {
    /// Waits for messages to the bot and answers them.
    ///
    /// A message counts as read before it is answered, so one that cannot be answered
    /// does not come back for ever.
    pub async fn answer_commands(&self) -> Result<Heard, SendError> {
        let cfg = self.storage.get_telegram_runtime().map_err(unreadable)?;
        if !cfg.is_ready() {
            return Ok(Heard::Off);
        }
        let known = self
            .hearing
            .place()
            .as_ref()
            .filter(|p| p.bot_token == cfg.bot_token)
            .map(|p| (p.username.clone(), p.next));
        let (username, from) = match known {
            Some(known) => known,
            None => (self.notifier.username(&cfg).await?, None),
        };
        let received = self.notifier.receive(&cfg, from).await;
        *self.hearing.place() = Some(Place {
            bot_token: cfg.bot_token.clone(),
            username: username.clone(),
            next: received.as_ref().map_or(from, |inbox| inbox.next),
        });

        let messages = received?.messages;
        if messages.is_empty() {
            return Ok(Heard::Nothing);
        }
        // Someone who got no answer at once asks again. One answer is enough.
        let mut answered = Vec::new();
        for message in messages {
            if message.chat_id.to_string() != cfg.chat_id {
                continue;
            }
            let Some(command) = Command::read(&message, &username) else {
                continue;
            };
            if answered.contains(&command) {
                continue;
            }
            let text = self.answer(&command, &cfg.dashboard_url);
            self.notifier.send(&cfg, &text).await?;
            answered.push(command);
        }
        Ok(Heard::Messages)
    }

    fn answer(&self, command: &Command, dashboard_url: &str) -> String {
        let answer = match command {
            Command::Status => self.status_text(dashboard_url),
            Command::Alerts => self.alerts_text(dashboard_url),
            Command::Nodes => self.nodes_text(dashboard_url),
            Command::Host(name) => self.host_answer(name, dashboard_url),
            Command::Help => Ok(help_text()),
        };
        answer.unwrap_or_else(|e| {
            warn!("a Telegram command could not be answered: {e}");
            "❔ Seebeck cannot read its data now.".into()
        })
    }

    fn status_text(&self, dashboard_url: &str) -> Result<String, StorageError> {
        let s = self.fleet_summary(ReadScope::of(None))?;
        let c = &s.counts;
        let lines = [
            format!("{} of {} machines online", c.online_hosts, c.total_hosts),
            alarm_count(&s),
        ];
        let foot = link(dashboard_url, None, "Open Seebeck");
        Ok(fit(
            verdict(&s),
            lines.into_iter().chain(doubts(&s)).collect(),
            &foot,
        ))
    }

    fn alerts_text(&self, dashboard_url: &str) -> Result<String, StorageError> {
        let s = self.fleet_summary(ReadScope::of(None))?;
        let good = s.fleet_status == FleetStatus::Healthy && silent(&s).is_empty();
        let icon = match (s.counts.firing_alerts, good) {
            (0, true) => "✅ ",
            (0, false) => "❔ ",
            _ => "",
        };
        let head = format!("{icon}<b>{}</b>", alarm_count(&s));
        let now = self.now();
        let mut blocks = doubts(&s);
        blocks.extend(s.anomalies.iter().map(|a| {
            let host = escape_html(&a.host);
            format!("\n{} <b>{host}</b> · {}", icon_of(a), alarm_text(a, now))
        }));
        Ok(fit(
            head,
            blocks,
            &link(dashboard_url, None, "Open Seebeck"),
        ))
    }

    /// Machines that need attention come first, so that a list too long for one message
    /// never leaves them out.
    fn nodes_text(&self, dashboard_url: &str) -> Result<String, StorageError> {
        let mut s = self.fleet_summary(ReadScope::of(None))?;
        let foot = link(dashboard_url, None, "Open Seebeck");
        if s.hosts.is_empty() {
            return Ok(fit(
                "❔ <b>No machine is monitored</b>".into(),
                vec![],
                &foot,
            ));
        }
        s.hosts
            .sort_by(|a, b| (urgency(a.status), &a.host).cmp(&(urgency(b.status), &b.host)));
        let c = &s.counts;
        let head = format!(
            "<b>{} machines, {} online</b>",
            c.total_hosts, c.online_hosts
        );
        let lines = s.hosts.iter().map(node_line).collect();
        Ok(fit(head, lines, &foot))
    }

    fn host_answer(&self, wanted: &str, dashboard_url: &str) -> Result<String, StorageError> {
        let names = self.host_names()?;
        let found = names
            .iter()
            .find(|n| *n == wanted)
            .or_else(|| {
                let wanted = wanted.to_lowercase();
                names.iter().find(|n| n.to_lowercase() == wanted)
            })
            .cloned();
        let Some(name) = found else {
            let head = match (names.is_empty(), wanted.is_empty()) {
                (true, _) => "❔ No machine is monitored",
                (_, true) => "Which machine? Tap one to copy the command:",
                (_, false) => "No machine has this name. Tap one to copy the command:",
            };
            let known = names
                .iter()
                .map(|n| format!("<code>/host {}</code>", escape_html(n)));
            return Ok(fit(head.into(), known.collect(), ""));
        };
        let detail = self.inspect_host(&name, ReadScope::of(None))?;
        let label = format!("Open {name} in Seebeck");
        let foot = link(dashboard_url, Some(&name), &label);
        Ok(host_text(&detail, self.now(), &foot))
    }
}

fn unreadable(e: StorageError) -> SendError {
    SendError {
        message: e.to_string(),
        retry_after: None,
    }
}

fn help_text() -> String {
    let mut out = String::from("<b>Seebeck</b> sends alerts to this chat. You can also ask:");
    for (name, what) in COMMANDS {
        out.push_str(&format!("\n/{name} – {what}"));
    }
    out
}

/// The state of all machines in a few words. Silence is never called good.
fn verdict(s: &FleetSummary) -> String {
    let (icon, text) = match s.fleet_status {
        _ if s.counts.total_hosts == 0 => ("❔", "No machine is monitored"),
        FleetStatus::Unknown => ("❔", "The state is not known"),
        FleetStatus::Critical => ("🚨", "Critical"),
        FleetStatus::Degraded => ("⚠️", "Degraded"),
        FleetStatus::Healthy if silent(s).is_empty() => ("✅", "All is well"),
        FleetStatus::Healthy => ("❔", "Not every machine answers"),
    };
    format!("{icon} <b>{text}</b>")
}

fn alarm_count(s: &FleetSummary) -> String {
    let mut text = match s.counts.firing_alerts {
        0 => "No active alarms".into(),
        1 => "1 active alarm".into(),
        n => format!("{n} active alarms"),
    };
    if s.counts.silenced_alerts > 0 {
        text.push_str(&format!(", {} muted", s.counts.silenced_alerts));
    }
    text
}

fn silent(s: &FleetSummary) -> Vec<&str> {
    s.hosts
        .iter()
        .filter(|h| h.enabled && !h.status.is_reporting())
        .map(|h| h.host.as_str())
        .collect()
}

/// What makes the rest of an answer less certain.
fn doubts(s: &FleetSummary) -> Vec<String> {
    let mut out = Vec::new();
    let silent = silent(s);
    if !silent.is_empty() {
        let mut names = silent[..silent.len().min(MAX_SILENT)].join(", ");
        if silent.len() > MAX_SILENT {
            names.push_str(&format!(" and {} more", silent.len() - MAX_SILENT));
        }
        out.push(format!("Not answering: {}", escape_html(&names)));
    }
    let problems = s.problems.iter();
    out.extend(problems.map(|p| format!("⚠️ {}", escape_html(&shortened(&p.message)))));
    out
}

fn urgency(status: HostStatus) -> u8 {
    match status {
        HostStatus::Critical => 0,
        HostStatus::Offline => 1,
        HostStatus::Stale => 2,
        HostStatus::Degraded => 3,
        HostStatus::Pending => 4,
        HostStatus::Online => 5,
        HostStatus::Disabled => 6,
    }
}

fn status_name(status: HostStatus) -> &'static str {
    match status {
        HostStatus::Online => "Online",
        HostStatus::Degraded => "Degraded",
        HostStatus::Critical => "Critical",
        HostStatus::Offline => "Offline",
        HostStatus::Stale => "Stale",
        HostStatus::Pending => "No reading yet",
        HostStatus::Disabled => "Disabled",
    }
}

fn status_icon(status: HostStatus) -> &'static str {
    match status {
        HostStatus::Online => "🟢",
        HostStatus::Degraded => "⚠️",
        HostStatus::Critical => "🚨",
        HostStatus::Offline => "🔴",
        HostStatus::Stale | HostStatus::Pending => "❔",
        HostStatus::Disabled => "⏸",
    }
}

fn node_line(h: &HostRollup) -> String {
    let mut parts = vec![format!("<b>{}</b>", escape_html(&h.host))];
    // Online is what the icon says.
    if h.status != HostStatus::Online {
        parts.push(status_name(h.status).into());
    }
    if h.status.is_reporting() {
        let temperatures = [("CPU", h.cpu_temp_c), ("GPU", h.max_gpu_temp_c)];
        let known = temperatures.map(|(name, t)| Some(format!("{name} {}", celsius(t)?)));
        parts.extend(known.into_iter().flatten());
    } else if h.enabled
        && let Some(age) = h.data_age_sec
    {
        parts.push(format!("last reading {} ago", duration(age)));
    }
    format!("{} {}", status_icon(h.status), parts.join(" · "))
}

fn icon_of(a: &AnomalyItem) -> &'static str {
    match a.silenced {
        true => "🔕",
        false => alarm_icon(a.kind, a.severity),
    }
}

fn alarm_text(a: &AnomalyItem, now: Timestamp) -> String {
    let lasted = now.duration_since(a.since).as_secs().max(0) as u64;
    let muted = if a.silenced { ", muted" } else { "" };
    let no_data = if a.no_data { ", no new readings" } else { "" };
    format!(
        "for {}{muted}{no_data}\n{}",
        duration(lasted),
        escape_html(&shortened(&a.message))
    )
}

fn host_text(d: &HostDetail, now: Timestamp, foot: &str) -> String {
    let r = &d.rollup;
    let head = format!(
        "<b>{}</b> · {}",
        escape_html(&r.host),
        status_name(r.status)
    );
    let mut blocks = Vec::new();
    for a in d.active_alerts.iter().map(anomaly) {
        blocks.push(format!("{} {}", icon_of(&a), alarm_text(&a, now)));
    }
    let Some(s) = &d.snapshot else {
        if r.status != HostStatus::Pending {
            blocks.push("No reading yet".into());
        }
        return fit(head, blocks, foot);
    };
    let first = blocks.len();
    if !r.status.is_reporting()
        && let Some(age) = r.data_age_sec
    {
        blocks.push(format!("Last reading {} ago:", duration(age)));
    }
    blocks.push(reading(
        "CPU",
        [celsius(s.cpu.temp_c), percent(s.cpu.usage_pct, "in use")],
    ));
    blocks.push(reading("Memory", [percent(r.mem_pct, "in use")]));
    blocks.extend(s.gpus.iter().map(gpu_text));
    let disks = s.filesystems.iter().flat_map(|scan| &scan.items);
    blocks.extend(disks.map(disk_text));
    let drives = s.nvme.iter().flat_map(|scan| &scan.items);
    blocks.extend(drives.map(|n| reading(&n.name, [celsius(n.temp_c)])));
    let incomplete = s.filesystems.as_ref().is_some_and(|scan| !scan.complete)
        || s.nvme.as_ref().is_some_and(|scan| !scan.complete);
    if incomplete {
        blocks.push("Some disks may be missing here.".into());
    }
    let errors = s.sensor_errors.iter();
    blocks.extend(errors.map(|e| format!("⚠️ {}", escape_html(&shortened(&e.message)))));
    if first > 0 {
        blocks[first].insert(0, '\n');
    }
    fit(head, blocks, foot)
}

fn gpu_text(g: &GpuMetrics) -> String {
    let name = format!("GPU {}", g.index);
    if g.power_state == GpuPowerState::Suspended {
        return format!("{name}: asleep");
    }
    let memory = percent(g.vram_pct, "full").map(|full| format!("memory {full}"));
    reading(
        &name,
        [celsius(g.temp_c), percent(g.util_pct, "in use"), memory],
    )
}

fn disk_text(f: &Filesystem) -> String {
    let free = f.free_bytes.map(|free| format!("{} free", size(free)));
    reading(
        &format!("Disk {}", f.path),
        [percent(f.used_pct, "full"), free],
    )
}

fn reading<const N: usize>(name: &str, values: [Option<String>; N]) -> String {
    let known: Vec<String> = values.into_iter().flatten().collect();
    let text = match known.is_empty() {
        true => "not known".into(),
        false => known.join(", "),
    };
    format!("{}: {text}", escape_html(name))
}

fn celsius(value: Option<f64>) -> Option<String> {
    value.map(|v| format!("{v:.0} °C"))
}

fn percent(value: Option<f64>, of: &str) -> Option<String> {
    value.map(|v| format!("{v:.0}% {of}"))
}

/// The same rough form as on the web page.
fn duration(sec: u64) -> String {
    let rounded = |unit: u64| (sec + unit / 2) / unit;
    match sec {
        0..90 => format!("{sec} s"),
        90..5400 => format!("{} min", rounded(60)),
        5400..129_600 => format!("{} h", rounded(3600)),
        _ => format!("{} days", rounded(86_400)),
    }
}

/// Puts the blocks under the head, one per line. Those that do not fit into one message
/// are counted, so that nobody takes the list for complete.
fn fit(head: String, blocks: Vec<String>, foot: &str) -> String {
    /// Room for the line about the rest.
    const REST: usize = 30;
    let mut out = head;
    let room = MAX_MESSAGE_LEN.saturating_sub(message_len(foot) + REST);
    for (i, block) in blocks.iter().enumerate() {
        if message_len(&out) + 1 + message_len(block) > room {
            out.push_str(&format!("\n\n… and {} more", blocks.len() - i));
            break;
        }
        out.push('\n');
        out.push_str(block);
    }
    out + foot
}
