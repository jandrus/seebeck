use async_trait::async_trait;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use reqwest::Client;
use seebeck_protocol::AlertSeverity;
use std::time::Duration;

use crate::fleet::anomaly;
use crate::net::describe_error;
use crate::notify::{Batch, SendError, alarm_icon, dashboard_link, local, span};
use crate::storage::TelegramRuntimeConfig;
use crate::storage::alerts::{NotificationKind, QueuedNotification};
use crate::wording::{alarm, duration, escape_html, severity_word};

/// Telegram's limit for one message.
pub const MAX_MESSAGE_LEN: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long Telegram holds a request for messages open until there is one.
const LISTEN_FOR: Duration = Duration::from_secs(30);

/// A message that someone wrote to the bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub chat_id: i64,
    /// Written to the bot alone, not in a group.
    pub private: bool,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inbox {
    pub messages: Vec<Incoming>,
    /// Where to go on. Asking from here tells Telegram that the earlier ones arrived.
    pub next: Option<i64>,
}

#[async_trait]
pub trait Notifier: Send + Sync {
    async fn send(&self, cfg: &TelegramRuntimeConfig, html: &str) -> Result<(), SendError>;
    /// The name of the bot, without `@`.
    async fn username(&self, cfg: &TelegramRuntimeConfig) -> Result<String, SendError>;
    /// Waits a while for messages to the bot.
    async fn receive(
        &self,
        cfg: &TelegramRuntimeConfig,
        from: Option<i64>,
    ) -> Result<Inbox, SendError>;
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
        let client = Client::builder().build().expect("reqwest client builder");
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

#[derive(serde::Deserialize)]
struct Answer<T> {
    result: T,
}

#[derive(serde::Deserialize)]
struct Update {
    update_id: i64,
    /// Read later, so that one of an unknown form does not block those behind it.
    message: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct Message {
    chat: Chat,
    text: String,
}

#[derive(serde::Deserialize)]
struct Chat {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(serde::Deserialize)]
struct Me {
    username: String,
}

impl TelegramNotifier {
    async fn call(
        &self,
        cfg: &TelegramRuntimeConfig,
        method: &str,
        body: serde_json::Value,
        timeout: Duration,
    ) -> Result<reqwest::Response, SendError> {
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
            .post(format!("{}/bot{}/{method}", self.api_url, cfg.bot_token))
            .timeout(timeout)
            .json(&body)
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
            return Ok(resp);
        }
        let body: ApiFailure = resp.json().await.unwrap_or_default();
        fail(
            format!("Telegram answered {status}: {}", body.description),
            body.parameters.retry_after,
        )
    }
}

async fn result_of<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
) -> Result<T, SendError> {
    match resp.json::<Answer<T>>().await {
        Ok(answer) => Ok(answer.result),
        Err(e) => Err(SendError {
            message: format!(
                "Telegram's answer was not understood: {}",
                describe_error(e)
            ),
            retry_after: None,
        }),
    }
}

#[async_trait]
impl Notifier for TelegramNotifier {
    async fn send(&self, cfg: &TelegramRuntimeConfig, html: &str) -> Result<(), SendError> {
        let body = serde_json::json!({
            "chat_id": cfg.chat_id,
            "text": html,
            "parse_mode": "HTML",
            "disable_web_page_preview": true
        });
        self.call(cfg, "sendMessage", body, TIMEOUT).await?;
        Ok(())
    }

    async fn username(&self, cfg: &TelegramRuntimeConfig) -> Result<String, SendError> {
        let resp = self
            .call(cfg, "getMe", serde_json::json!({}), TIMEOUT)
            .await?;
        Ok(result_of::<Me>(resp).await?.username)
    }

    async fn receive(
        &self,
        cfg: &TelegramRuntimeConfig,
        from: Option<i64>,
    ) -> Result<Inbox, SendError> {
        let mut body = serde_json::json!({
            "timeout": LISTEN_FOR.as_secs(),
            "allowed_updates": ["message"]
        });
        if let Some(from) = from {
            body["offset"] = from.into();
        }
        let resp = self
            .call(cfg, "getUpdates", body, LISTEN_FOR + TIMEOUT)
            .await?;
        let updates: Vec<Update> = result_of(resp).await?;
        let next = updates.iter().map(|u| u.update_id + 1).max().or(from);
        let messages = updates
            .into_iter()
            .filter_map(|u| serde_json::from_value::<Message>(u.message?).ok())
            .map(|m| Incoming {
                chat_id: m.chat.id,
                private: m.chat.kind == "private",
                text: m.text,
            });
        Ok(Inbox {
            messages: messages.collect(),
            next,
        })
    }
}

/// Turns queued notifications into as few messages as Telegram's length limit allows.
pub fn batches(queue: &[QueuedNotification], dashboard_url: &str) -> Vec<Batch<String>> {
    let mut groups: Vec<Vec<&QueuedNotification>> = Vec::new();
    for n in queue {
        if let Some(group) = groups.last_mut() {
            group.push(n);
            if message_len(&message(group, dashboard_url)) <= MAX_MESSAGE_LEN {
                continue;
            }
            group.pop();
        }
        groups.push(vec![n]);
    }
    let batches = groups.iter().map(|group| Batch {
        ids: group.iter().map(|n| n.id).collect(),
        message: message(group, dashboard_url),
    });
    batches.collect()
}

fn message(group: &[&QueuedNotification], dashboard_url: &str) -> String {
    let host = &group[0].event.host;
    let host = group.iter().all(|n| n.event.host == *host).then_some(host);
    let resolved = |n: &&QueuedNotification| n.kind == NotificationKind::Resolved;
    // The heading says all that theirs would.
    let short = group.len() > 1 && host.is_some() && group.iter().all(resolved);
    let mut blocks: Vec<String> = group.iter().map(|n| block(n, short)).collect();
    if group.len() > 1 {
        blocks.insert(0, heading(group, host));
    }
    let label = host.map_or("Open Seebeck".into(), |h| format!("Open {h} in Seebeck"));
    let foot = link(dashboard_url, host.map(String::as_str), &label);
    let gap = if foot.is_empty() { "" } else { "\n" };
    format!("{}{gap}{foot}", blocks.join("\n\n"))
}

/// How many alarms a message is about.
fn heading(group: &[&QueuedNotification], host: Option<&String>) -> String {
    let open = |n: &&&QueuedNotification| n.kind != NotificationKind::Resolved;
    let active = group.iter().filter(open).count();
    let over = group.len() - active;
    let alarms = match active {
        1 => "1 alarm".into(),
        n => format!("{n} alarms"),
    };
    let text = match (active, over) {
        (0, n) => format!("{n} alarms resolved"),
        (_, 0) => alarms,
        (_, n) => format!("{alarms}, {n} resolved"),
    };
    let worst = group.iter().filter(open).map(|n| n.event.severity).max();
    let icon = match worst {
        Some(AlertSeverity::Critical) => "🚨",
        Some(AlertSeverity::Warning) => "⚠️",
        None => "✅",
    };
    let on = host.map_or(String::new(), |h| format!(" · {}", escape_html(h)));
    format!("{icon} <b>{text}{on}</b>")
}

fn block(n: &QueuedNotification, short: bool) -> String {
    let a = &n.event;
    let severity = severity_word(a.severity);
    let state = match n.kind {
        NotificationKind::Fired => severity.into(),
        NotificationKind::Escalated => format!("Now {}", severity.to_lowercase()),
        NotificationKind::Reminder => format!("Still {}", severity.to_lowercase()),
        NotificationKind::Resolved => "Resolved".into(),
    };
    let over = n.kind == NotificationKind::Resolved;
    let what = format!("{}\n{}", alarm(&anomaly(a), over).boxed(), time(n));
    if short {
        return what;
    }
    let icon = match over {
        true => "✅",
        false => alarm_icon(a.kind, a.severity),
    };
    format!("{icon} <b>{state} · {}</b>\n{what}", escape_html(&a.host))
}

fn time(n: &QueuedNotification) -> String {
    let a = &n.event;
    let start = local(a.started_at);
    let lasted =
        |end: Timestamp| duration(end.duration_since(a.started_at).as_secs().max(0) as u64);
    match (n.kind, a.resolved_at) {
        (NotificationKind::Resolved, Some(end)) => format!(
            "Was {} · lasted {}\n{}",
            severity_word(a.severity).to_lowercase(),
            lasted(end),
            span(a.started_at, end, TimeZone::system())
        ),
        _ if a.no_data => format!(
            "Since {start}\nNo new readings since {}",
            local(a.last_seen_at)
        ),
        (NotificationKind::Reminder, _) => {
            format!("For {} · since {start}", lasted(a.last_seen_at))
        }
        _ => format!("Since {start}"),
    }
}

/// Telegram counts UTF-16 units. Counting the markup as well only makes this stricter.
pub fn message_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub fn test_message(dashboard_url: &str) -> String {
    format!(
        "✅ <b>Test alert</b>\nTelegram alerts are working.{}",
        link(dashboard_url, None, "Open Seebeck")
    )
}

pub fn link(dashboard_url: &str, host: Option<&str>, label: &str) -> String {
    dashboard_link(dashboard_url, host).map_or_else(String::new, |url| {
        format!(
            "\n<a href=\"{}\">{}</a>",
            escape_html(url.as_str()),
            escape_html(label)
        )
    })
}
