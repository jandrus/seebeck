use async_trait::async_trait;
use reqwest::Client;
use std::time::Duration;

use crate::net::describe_error;
use crate::notify::{Batch, SendError, dashboard_link, details, icon, times, title};
use crate::storage::TelegramRuntimeConfig;
use crate::storage::alerts::QueuedNotification;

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
    if let [only] = queue {
        return vec![Batch {
            ids: vec![only.id],
            message: format_card(only, dashboard_url),
        }];
    }
    let footer = link(dashboard_url, None, "Open Seebeck");
    let mut out: Vec<Batch<String>> = Vec::new();
    for n in queue {
        let line = format_line(n);
        match out.last_mut() {
            Some(b) if message_len(&b.message) + message_len(&line) + 2 <= budget(&footer) => {
                b.message.push_str("\n\n");
                b.message.push_str(&line);
                b.ids.push(n.id);
            }
            _ => out.push(Batch {
                ids: vec![n.id],
                message: line,
            }),
        }
    }
    for b in &mut out {
        b.message.push_str(&footer);
    }
    out
}

fn budget(footer: &str) -> usize {
    MAX_MESSAGE_LEN - message_len(footer)
}

/// Telegram counts UTF-16 units. Counting the markup as well only makes this stricter.
pub fn message_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub fn test_message(dashboard_url: &str) -> String {
    format!(
        "<b>✅ Seebeck Test Notification</b>\nTelegram alerting is connected and ready.{}",
        link(dashboard_url, None, "Open Seebeck Dashboard")
    )
}

fn heading(n: &QueuedNotification) -> String {
    format!("{} {}", icon(n), title(n))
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
        escape_html(&details(n)),
        times(n),
        link(
            dashboard_url,
            Some(&a.host),
            &format!("Open {} in Seebeck", a.host)
        ),
    )
}

fn format_line(n: &QueuedNotification) -> String {
    format!(
        "<b>{}</b>\n{}\n{}",
        heading(n),
        escape_html(&details(n)),
        times(n)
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

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
