//! Answers to people who write to the Telegram bot. Commands only read, and only the chat
//! that gets the alerts is answered. An answer shows no more than a visitor of the web
//! page may see.

use jiff::Timestamp;
use seebeck_protocol::{
    AlertConditionKind as Kind, AlertSeverity, AnomalyItem, Filesystem, FleetStatus, FleetSummary,
    GpuMetrics, GpuPowerState, HostDetail, HostRollup, HostStatus, NodeSnapshot,
};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::Notify;
use tracing::warn;

use crate::core::MonitorCore;
use crate::fleet::{ReadScope, anomaly};
use crate::notify::{SendError, alarm_icon};
use crate::rules::size;
use crate::storage::StorageError;
use crate::telegram::{Incoming, MAX_MESSAGE_LEN, link, message_len};
use crate::wording::{NBSP, alarm, duration, escape_html, severity_word, text};

/// Name and purpose of each command, as people enter them at @BotFather.
pub const COMMANDS: [(&str, &str); 4] = [
    ("status", "See if all machines are fine"),
    ("alerts", "List active alerts"),
    ("nodes", "All machines and their state"),
    ("host", "Readings of one machine"),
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
        let mut rows = vec![Row::new(machines_online(&s)), Row::new(alarm_count(&s))];
        rows.extend(doubts(&s));
        let foot = link(dashboard_url, None, "Open Seebeck");
        Ok(fit(verdict(&s), rows, &foot))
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
        let mut rows = doubts(&s);
        let (muted, active): (Vec<_>, Vec<_>) = s.anomalies.iter().partition(|a| a.silenced);
        rows.extend(active.into_iter().map(|a| {
            let icon = alarm_icon(a.kind, a.severity);
            let what = alarm(a, false).boxed();
            Row::new(format!("{icon} {}\n{what}", alarm_head(a, now))).apart()
        }));
        let title = format!("🔕 <b>Muted ({})</b>", muted.len());
        rows.extend(section(
            title,
            muted.into_iter().enumerate().map(|(i, a)| {
                let gap = if i > 0 { "\n" } else { "" };
                let what = alarm(a, false).plain();
                Row::new(format!("{gap}{}\n{what}", alarm_head(a, now))).boxed()
            }),
        ));
        let foot = link(dashboard_url, None, "Open Seebeck");
        let foot = if s.anomalies.is_empty() {
            foot
        } else {
            apart(foot)
        };
        Ok(fit(head, rows, &foot))
    }

    /// Machines that need attention come first, so that a list too long for one message
    /// never leaves them out.
    fn nodes_text(&self, dashboard_url: &str) -> Result<String, StorageError> {
        let s = self.fleet_summary(ReadScope::of(None))?;
        let foot = apart(link(dashboard_url, None, "Open Seebeck"));
        if s.hosts.is_empty() {
            return Ok(fit(
                "❔ <b>No machine is monitored</b>".into(),
                vec![],
                &foot,
            ));
        }
        let of = |status| {
            let mut hosts: Vec<&HostRollup> =
                s.hosts.iter().filter(|h| h.status == status).collect();
            hosts.sort_by(|a, b| a.host.cmp(&b.host));
            hosts
        };
        let line = |h: &&HostRollup| Row::new(node_line(h, &s.anomalies));
        let online = of(HostStatus::Online);
        if online.len() == s.hosts.len() {
            let mut rows: Vec<Row> = online.iter().map(line).collect();
            rows[0].gap = true;
            let head = format!("✅ <b>{}</b>", machines_online(&s));
            return Ok(fit(head, rows, &foot));
        }
        let mut rows = Vec::new();
        for status in [
            HostStatus::Critical,
            HostStatus::Offline,
            HostStatus::Stale,
            HostStatus::Degraded,
            HostStatus::Pending,
            HostStatus::Online,
            HostStatus::Disabled,
        ] {
            let hosts = of(status);
            let (icon, name) = (status_icon(status), status_name(status));
            let title = format!("{icon} <b>{name} ({})</b>", hosts.len());
            rows.extend(section(title, hosts.iter().map(line)));
        }
        Ok(fit(format!("<b>{}</b>", machines_online(&s)), rows, &foot))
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
                (true, _) => "❔ <b>No machine is monitored</b>",
                (_, true) => "<b>Which machine?</b>\nTap one to copy it, then send it.",
                (_, false) => "<b>No machine has this name</b>\nTap one to copy it, then send it.",
            };
            let known = names
                .iter()
                .map(|n| Row::new(format!("<code>/host {}</code>", escape_html(n))));
            return Ok(fit(head.into(), known.collect(), ""));
        };
        let detail = self.inspect_host(&name, ReadScope::of(None))?;
        let label = format!("Open {name} in Seebeck");
        let foot = apart(link(dashboard_url, Some(&name), &label));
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
    let mut out = String::from("<b>Seebeck</b> sends alerts to this chat. You can also ask:\n");
    for (name, what) in COMMANDS {
        out.push_str(&format!("\n/{name} – {what}"));
    }
    out + "\n\nFor example: <code>/host atlas</code>"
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

fn machines_online(s: &FleetSummary) -> String {
    let c = &s.counts;
    format!("{} of {} machines online", c.online_hosts, c.total_hosts)
}

fn alarm_count(s: &FleetSummary) -> String {
    let of = |severity| {
        let active = s.anomalies.iter().filter(|a| !a.silenced);
        active.filter(|a| a.severity == severity).count()
    };
    let several = |n: usize| if n == 1 { "" } else { "s" };
    let (critical, warnings) = (of(AlertSeverity::Critical), of(AlertSeverity::Warning));
    let mut text = match (critical, warnings) {
        (0, 0) => "No active alerts".into(),
        (c, 0) => format!("{c} critical alert{}", several(c)),
        (0, w) => format!("{w} warning{}", several(w)),
        (c, w) => format!(
            "{} active alerts: {c} critical, {w} warning{}",
            c + w,
            several(w)
        ),
    };
    if s.counts.silenced_alerts > 0 {
        text.push_str(&format!(" · {} muted", s.counts.silenced_alerts));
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
fn doubts(s: &FleetSummary) -> Vec<Row> {
    let mut out = Vec::new();
    let silent = silent(s);
    if !silent.is_empty() {
        let mut names = silent[..silent.len().min(MAX_SILENT)].join(", ");
        if silent.len() > MAX_SILENT {
            names.push_str(&format!(" and {} more", silent.len() - MAX_SILENT));
        }
        out.push(Row::new(format!("Not answering: {}", escape_html(&names))));
    }
    let problems = s.problems.iter();
    out.extend(problems.map(|p| Row::new(format!("⚠️ {}", text(&p.message)))));
    out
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

/// The temperatures of a machine, and in words what else is wrong with it.
fn node_line(h: &HostRollup, anomalies: &[AnomalyItem]) -> String {
    let mut parts = vec![format!("<b>{}</b>", escape_html(&h.host))];
    if h.status.is_reporting() {
        let mine = anomalies.iter().filter(|a| a.host == h.host && !a.silenced);
        let alarms: Vec<Kind> = mine.map(|a| a.kind).collect();
        let hot = |kinds: &[Kind]| alarms.iter().any(|k| kinds.contains(k));
        let temperatures = [
            ("CPU", h.cpu_temp_c, hot(&[Kind::CpuTemp])),
            (
                "GPU",
                h.max_gpu_temp_c,
                hot(&[Kind::GpuTemp, Kind::GpuHotspotTemp]),
            ),
        ];
        for (name, value, hot) in temperatures {
            parts.extend(celsius(value).map(|t| match hot {
                true => format!("{name} <b>{t}</b>"),
                false => format!("{name} {t}"),
            }));
        }
        let mut others: Vec<&str> = alarms.iter().filter_map(|k| other_trouble(*k)).collect();
        others.sort_unstable();
        others.dedup();
        let whole = |s: &str| s.replace(' ', &NBSP.to_string());
        parts.extend(others.into_iter().map(whole));
    } else if h.enabled
        && let Some(age) = h.data_age_sec
    {
        parts.push(format!("last reading {} ago", duration(age)));
    }
    parts.join(" · ")
}

/// Alarms that the temperatures and the state of a machine do not show.
fn other_trouble(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::CpuTemp | Kind::GpuTemp | Kind::GpuHotspotTemp | Kind::HostOffline => return None,
        Kind::CpuUsage => "CPU use",
        Kind::CpuUsageIdle => "CPU idle",
        Kind::MemoryUsage => "memory use",
        Kind::GpuUsageHigh => "GPU use",
        Kind::GpuUsageIdle => "GPU idle",
        Kind::GpuVramUsage => "VRAM use",
        Kind::DiskSpace => "disk space",
        Kind::DiskInodes => "disk inodes",
        Kind::DiskNotMounted => "disk not mounted",
        Kind::NvmeTemp => "NVMe temperature",
        Kind::SensorError => "sensor error",
        Kind::HardwareDropped => "hardware missing",
        Kind::StaleTelemetry => "stale readings",
        Kind::ClockSkew => "clock differs",
    })
}

/// Severity, machine and age of an alarm in a list.
fn alarm_head(a: &AnomalyItem, now: Timestamp) -> String {
    let (severity, host) = (severity_word(a.severity), escape_html(&a.host));
    format!("<b>{severity} · {host}</b> · {}", age(a, now))
}

fn age(a: &AnomalyItem, now: Timestamp) -> String {
    let lasted = now.duration_since(a.since).as_secs().max(0) as u64;
    let no_data = if a.no_data { " · no new readings" } else { "" };
    format!("{}{no_data}", duration(lasted))
}

fn host_text(d: &HostDetail, now: Timestamp, foot: &str) -> String {
    let r = &d.rollup;
    let head = format!(
        "{} <b>{}</b> · {}",
        status_icon(r.status),
        escape_html(&r.host),
        status_name(r.status)
    );
    let mut alarms: Vec<AnomalyItem> = d.active_alerts.iter().map(anomaly).collect();
    alarms.sort_by_key(|a| (a.silenced, std::cmp::Reverse(a.severity)));
    let alarms = alarms.iter().enumerate().map(|(i, a)| {
        let gap = if i > 0 { "\n" } else { "" };
        let (icon, muted) = match a.silenced {
            true => ("🔕", " · muted"),
            false => (alarm_icon(a.kind, a.severity), ""),
        };
        let severity = severity_word(a.severity);
        let what = alarm(a, false).plain();
        Row::new(format!(
            "{gap}{icon} <b>{severity}{muted}</b> · {}\n{what}",
            age(a, now)
        ))
        .boxed()
    });
    let mut rows: Vec<Row> = alarms.collect();
    let Some(s) = &d.snapshot else {
        if r.status != HostStatus::Pending {
            rows.push(Row::new("No reading yet".into()).apart());
        }
        return fit(head, rows, foot);
    };
    let sections = readings(s, r.mem_pct);
    if r.status.is_reporting() {
        for (title, lines) in sections {
            let lines = lines.into_iter().map(Row::new);
            rows.extend(section(format!("<b>{title}</b>"), lines));
        }
    } else {
        // In a box of their own, so that nobody takes them for the present.
        let old = match r.data_age_sec {
            Some(age) => format!("<b>Last reading · {} ago</b>", duration(age)),
            None => "<b>Last reading</b>".into(),
        };
        rows.push(Row::new(old).apart().boxed());
        let lines = sections.into_iter().flat_map(|(_, lines)| lines);
        rows.extend(lines.map(|l| Row::new(l).boxed()));
    }
    fit(head, rows, foot)
}

fn readings(s: &NodeSnapshot, mem_pct: Option<f64>) -> Vec<(&'static str, Vec<String>)> {
    let system = vec![
        reading(
            "CPU",
            [celsius(s.cpu.temp_c), percent(s.cpu.usage_pct, "use")],
        ),
        reading("Memory", [percent(mem_pct, "use")]),
    ];
    let gpus = s.gpus.iter().map(gpu_text).collect();
    let filesystems = s.filesystems.iter().flat_map(|scan| &scan.items);
    let mut disks: Vec<String> = filesystems.map(disk_text).collect();
    let drives = s.nvme.iter().flat_map(|scan| &scan.items);
    disks.extend(drives.map(|n| {
        let name = format!("NVMe {}", escape_html(&n.name));
        reading(&name, [celsius(n.temp_c)])
    }));
    let incomplete = s.filesystems.as_ref().is_some_and(|scan| !scan.complete)
        || s.nvme.as_ref().is_some_and(|scan| !scan.complete);
    if incomplete {
        disks.push("Some disks may be missing here.".into());
    }
    let errors = s.sensor_errors.iter().map(|e| text(&e.message)).collect();
    vec![
        ("System", system),
        ("GPUs", gpus),
        ("Disks", disks),
        ("Sensor errors", errors),
    ]
}

fn gpu_text(g: &GpuMetrics) -> String {
    let name = format!("GPU {}", g.index);
    if g.power_state == GpuPowerState::Suspended {
        return format!("{name}: asleep");
    }
    let memory = g.vram_pct.map(|v| format!("VRAM {v:.0}%"));
    reading(
        &name,
        [celsius(g.temp_c), percent(g.util_pct, "use"), memory],
    )
}

fn disk_text(f: &Filesystem) -> String {
    let free = f.free_bytes.map(|free| {
        let free = size(free).replace(' ', &NBSP.to_string());
        format!("{free} free")
    });
    let name = format!("<code>{}</code>", escape_html(&f.path));
    reading(&name, [percent(f.used_pct, "full"), free])
}

fn reading<const N: usize>(name: &str, values: [Option<String>; N]) -> String {
    let known: Vec<String> = values.into_iter().flatten().collect();
    let values = match known.is_empty() {
        true => "not known".into(),
        false => known.join(" · "),
    };
    format!("{name}: {values}")
}

fn celsius(value: Option<f64>) -> Option<String> {
    value.map(|v| format!("{v:.0}{NBSP}°C"))
}

fn percent(value: Option<f64>, of: &str) -> Option<String> {
    value.map(|v| format!("{v:.0}% {of}"))
}

// ---------- Layout ----------

/// One entry of an answer.
struct Row {
    /// Heading of the entries that begin here.
    title: Option<String>,
    /// An empty line before it.
    gap: bool,
    /// In a box, together with its neighbours.
    boxed: bool,
    text: String,
}

impl Row {
    fn new(text: String) -> Self {
        Self {
            title: None,
            gap: false,
            boxed: false,
            text,
        }
    }

    fn apart(mut self) -> Self {
        self.gap = true;
        self
    }

    fn boxed(mut self) -> Self {
        self.boxed = true;
        self
    }
}

/// Entries under a heading, or nothing if there are none.
fn section(title: String, rows: impl Iterator<Item = Row>) -> Vec<Row> {
    let mut rows: Vec<Row> = rows.collect();
    if let Some(first) = rows.first_mut() {
        first.title = Some(title);
        first.gap = true;
    }
    rows
}

/// The link at the end, after an empty line.
fn apart(foot: String) -> String {
    match foot.is_empty() {
        true => foot,
        false => format!("\n{foot}"),
    }
}

/// Puts the entries under the head. Those that do not fit into one message are counted,
/// so that nobody takes the list for complete.
fn fit(head: String, rows: Vec<Row>, foot: &str) -> String {
    const OPEN: &str = "<blockquote>";
    const CLOSE: &str = "</blockquote>";
    /// Room for the end of a box and the line about the rest.
    const REST: usize = 45;
    let room = MAX_MESSAGE_LEN.saturating_sub(message_len(foot) + REST);
    let mut out = head;
    let mut in_box = false;
    let mut left_out = 0;
    for (i, row) in rows.iter().enumerate() {
        let mut next = String::new();
        let new_box = row.boxed && (!in_box || row.gap);
        if in_box && (new_box || !row.boxed) {
            next.push_str(CLOSE);
        }
        next.push_str(if row.gap { "\n\n" } else { "\n" });
        if let Some(title) = &row.title {
            next.push_str(title);
            next.push('\n');
        }
        if new_box {
            next.push_str(OPEN);
        }
        next.push_str(&row.text);
        if message_len(&out) + message_len(&next) > room {
            left_out = rows.len() - i;
            break;
        }
        out.push_str(&next);
        in_box = row.boxed;
    }
    if in_box {
        out.push_str(CLOSE);
    }
    if left_out > 0 {
        out.push_str(&format!("\n\n… and {left_out} more"));
    }
    out + foot
}
