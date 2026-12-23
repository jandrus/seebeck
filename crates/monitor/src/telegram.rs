use async_trait::async_trait;
use reqwest::Client;
use std::time::Duration;

use crate::net::describe_error;
use crate::notify::{Batch, SendError, dashboard_link, details, icon, times, title};
use crate::storage::TelegramRuntimeConfig;
use crate::storage::alerts::QueuedNotification;

/// Telegram's limit for one message.
const MAX_MESSAGE_LEN: usize = 4096;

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

fn link(dashboard_url: &str, host: Option<&str>, label: &str) -> String {
    dashboard_link(dashboard_url, host).map_or_else(String::new, |url| {
        format!(
            "\n<a href=\"{}\">{}</a>",
            escape_html(url.as_str()),
            escape_html(label)
        )
    })
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
