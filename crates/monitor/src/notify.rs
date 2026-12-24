//! What Telegram messages and emails have in common.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use reqwest::Url;
use seebeck_protocol::{AlertConditionKind, AlertSeverity};
use std::time::Duration;

use crate::storage::alerts::{NotificationKind, QueuedNotification};

/// Longest part of one alert that is shown.
const MAX_TEXT_CHARS: usize = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendError {
    /// Safe to show and log: never contains the bot token or a password.
    pub message: String,
    /// How long to wait at least before trying again.
    pub retry_after: Option<Duration>,
}

/// One message covering one or more queued notifications.
pub struct Batch<T> {
    pub ids: Vec<i64>,
    pub message: T,
}

/// The words beside it say the same, for those who cannot tell the pictures apart.
pub fn alarm_icon(kind: AlertConditionKind, severity: AlertSeverity) -> &'static str {
    match (kind, severity) {
        (AlertConditionKind::HostOffline, _) => "🔴",
        (_, AlertSeverity::Critical) => "🚨",
        (_, AlertSeverity::Warning) => "⚠️",
    }
}

pub fn title(n: &QueuedNotification) -> String {
    let severity = severity_name(n.event.severity);
    let what = n.event.kind.as_str().replace('_', " ");
    match n.kind {
        NotificationKind::Fired => format!("{severity}: {what}"),
        NotificationKind::Escalated => format!("NOW {severity}: {what}"),
        NotificationKind::Reminder => format!("STILL {severity}: {what}"),
        NotificationKind::Resolved => format!("RESOLVED: {what}"),
    }
}

pub fn severity_name(severity: AlertSeverity) -> &'static str {
    match severity {
        AlertSeverity::Critical => "CRITICAL",
        AlertSeverity::Warning => "WARNING",
    }
}

pub fn times(n: &QueuedNotification) -> String {
    let a = &n.event;
    match (n.kind, a.resolved_at) {
        (NotificationKind::Resolved, Some(end)) => {
            format!("From {} to {}", local(a.started_at), local(end))
        }
        _ if a.no_data => format!(
            "Since {}. No new readings since {}",
            local(a.started_at),
            local(a.last_seen_at)
        ),
        _ => format!("Since {}", local(a.started_at)),
    }
}

pub fn local(t: Timestamp) -> String {
    day_and_time(t, TimeZone::system())
}

/// From one time to another. The day is named once if it is the same.
pub fn span(start: Timestamp, end: Timestamp, zone: TimeZone) -> String {
    let (start, end) = (
        start.to_zoned_datetime(zone.clone()),
        end.to_zoned_datetime(zone),
    );
    let same_day = start.date() == end.date();
    let end = end.strftime(if same_day { "%H:%M" } else { "%d %b %H:%M" });
    format!("{} – {end}", start.strftime("%d %b %H:%M"))
}

pub fn day_and_time(t: Timestamp, zone: TimeZone) -> String {
    t.to_zoned_datetime(zone)
        .strftime("%d %b %H:%M")
        .to_string()
}

pub fn shortened(message: &str) -> String {
    let mut text: String = message.chars().take(MAX_TEXT_CHARS).collect();
    if text.len() < message.len() {
        text.push('…');
    }
    text
}

pub fn details(n: &QueuedNotification) -> String {
    let text = shortened(&n.event.message);
    match n.kind {
        NotificationKind::Resolved => format!("It was: {text}"),
        _ => text,
    }
}

/// Address of the dashboard, or of one host in it. `None` if no address is configured.
pub fn dashboard_link(dashboard_url: &str, host: Option<&str>) -> Option<Url> {
    let mut url = Url::parse(dashboard_url).ok()?;
    if let Some(host) = host {
        url.query_pairs_mut().append_pair("host", host);
    }
    Some(url)
}
