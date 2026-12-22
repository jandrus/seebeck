use async_trait::async_trait;
use chrono::{DateTime, Local, Utc};
use reqwest::{Client, Url};
use seebeck_protocol::{AlertConditionKind, AlertSeverity};
use std::time::Duration;

use crate::net::describe_error;
use crate::storage::TelegramRuntimeConfig;
use crate::storage::alerts::{NotificationKind, QueuedNotification};

/// Telegram's limit for one message.
const MAX_MESSAGE_LEN: usize = 4096;
/// Longest part of one alert that is shown.
const MAX_TEXT_CHARS: usize = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendError {
    /// Safe to show and log: never contains the bot token.
    pub message: String,
    /// How long the service asked us to wait.
    pub retry_after: Option<Duration>,
}

#[async_trait]
pub trait Notifier: Send + Sync {
    async fn send(&self, cfg: &TelegramRuntimeConfig, html: &str) -> Result<(), SendError>;
}

pub struct TelegramNotifier {
    client: Client,
    api_url: String,
}

impl Default for TelegramNotifier {
    fn default() -> Self {
        Self::new("https://api.telegram.org")
    }
}

impl TelegramNotifier {
    pub fn new(api_url: &str) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client builder");
        Self {
            client,
            api_url: api_url.into(),
        }
    }
}

#[derive(serde::Deserialize, Default)]
struct ApiFailure {
    #[serde(default)]
    description: String,
    #[serde(default)]
    parameters: ApiFailureParameters,
}

#[derive(serde::Deserialize, Default)]
struct ApiFailureParameters {
    retry_after: Option<u64>,
}

#[async_trait]
impl Notifier for TelegramNotifier {
    async fn send(&self, cfg: &TelegramRuntimeConfig, html: &str) -> Result<(), SendError> {
        let fail = |message: String, retry_after: Option<u64>| {
            Err(SendError {
                message: message.replace(&cfg.bot_token, "[token]"),
                retry_after: retry_after.map(Duration::from_secs),
            })
        };
        if cfg.bot_token.is_empty() || cfg.chat_id.is_empty() {
            return Err(SendError {
                message: "Telegram needs a bot token and a chat ID".into(),
                retry_after: None,
            });
        }
        let resp = self
            .client
            .post(format!("{}/bot{}/sendMessage", self.api_url, cfg.bot_token))
            .json(&serde_json::json!({
                "chat_id": cfg.chat_id,
                "text": html,
                "parse_mode": "HTML",
                "disable_web_page_preview": true
            }))
            .send()
            .await;
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                return fail(
                    format!("Telegram could not be reached: {}", describe_error(e)),
                    None,
                );
            }
        };
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body: ApiFailure = resp.json().await.unwrap_or_default();
        fail(
            format!("Telegram answered {status}: {}", body.description),
            body.parameters.retry_after,
        )
    }
}

/// One message covering one or more queued notifications.
pub struct Batch {
    pub ids: Vec<i64>,
    pub html: String,
}

/// Turns queued notifications into as few messages as Telegram's length limit allows.
pub fn batches(queue: &[QueuedNotification], dashboard_url: &str) -> Vec<Batch> {
    if let [only] = queue {
        return vec![Batch {
            ids: vec![only.id],
            html: format_card(only, dashboard_url),
        }];
    }
    let footer = link(dashboard_url, None, "Open Seebeck");
    let mut out: Vec<Batch> = Vec::new();
    for n in queue {
        let line = format_line(n);
        match out.last_mut() {
            Some(b) if message_len(&b.html) + message_len(&line) + 2 <= budget(&footer) => {
                b.html.push_str("\n\n");
                b.html.push_str(&line);
                b.ids.push(n.id);
            }
            _ => out.push(Batch {
                ids: vec![n.id],
                html: line,
            }),
        }
    }
    for b in &mut out {
        b.html.push_str(&footer);
    }
    out
}

fn budget(footer: &str) -> usize {
    MAX_MESSAGE_LEN - message_len(footer)
}

/// Telegram counts UTF-16 units. Counting the markup as well only makes this stricter.
fn message_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub fn test_message(dashboard_url: &str) -> String {
    format!(
        "<b>✅ Seebeck Test Notification</b>\nTelegram alerting is connected and ready.{}",
        link(dashboard_url, None, "Open Seebeck Dashboard")
    )
}

fn heading(n: &QueuedNotification) -> String {
    let a = &n.event;
    let icon = match (a.kind, a.severity) {
        (AlertConditionKind::HostOffline, _) => "🔴",
        (AlertConditionKind::SensorError | AlertConditionKind::HardwareDropped, _) => "⚠️",
        (_, AlertSeverity::Critical) => "🚨",
        (_, AlertSeverity::Warning) => "⚠️",
    };
    let severity = match a.severity {
        AlertSeverity::Critical => "CRITICAL",
        AlertSeverity::Warning => "WARNING",
    };
    let what = a.kind.as_str().replace('_', " ");
    match n.kind {
        NotificationKind::Fired => format!("{icon} {severity}: {what}"),
        NotificationKind::Escalated => format!("{icon} NOW {severity}: {what}"),
        NotificationKind::Reminder => format!("🔁 STILL {severity}: {what}"),
        NotificationKind::Resolved => format!("✅ RESOLVED: {what}"),
    }
}

fn times(n: &QueuedNotification) -> String {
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

fn local(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%d %b %H:%M").to_string()
}

fn body(n: &QueuedNotification) -> String {
    let message = &n.event.message;
    let mut text: String = message.chars().take(MAX_TEXT_CHARS).collect();
    if text.len() < message.len() {
        text.push('…');
    }
    let prefix = match n.kind {
        NotificationKind::Resolved => "It was: ",
        _ => "",
    };
    format!("{prefix}{}", escape_html(&text))
}

fn format_card(n: &QueuedNotification, dashboard_url: &str) -> String {
    let a = &n.event;
    let device = a
        .device
        .as_deref()
        .map(|d| format!(" · <code>{}</code>", escape_html(d)))
        .unwrap_or_default();
    format!(
        "<b>{}</b>\nHost: <code>{}</code>{device}\n{}\n{}{}",
        heading(n),
        escape_html(&a.host),
        body(n),
        times(n),
        link(
            dashboard_url,
            Some(&a.host),
            &format!("Open {} in Seebeck", a.host)
        ),
    )
}

fn format_line(n: &QueuedNotification) -> String {
    format!("<b>{}</b>\n{}\n{}", heading(n), body(n), times(n))
}

fn link(dashboard_url: &str, host: Option<&str>, label: &str) -> String {
    let Ok(mut url) = Url::parse(dashboard_url) else {
        return String::new();
    };
    if let Some(host) = host {
        url.query_pairs_mut().append_pair("host", host);
    }
    format!(
        "\n<a href=\"{}\">{}</a>",
        escape_html(url.as_str()),
        escape_html(label)
    )
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
