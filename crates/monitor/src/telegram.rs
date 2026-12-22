use async_trait::async_trait;
use reqwest::Client;
use seebeck_protocol::{AlertConditionKind, AlertEvent, AlertSeverity};
use std::time::Duration;

use crate::alerts::AlertTransition;
use crate::storage::TelegramRuntimeConfig;

#[async_trait]
pub trait AlertNotifier: Send + Sync {
    async fn send_transition(
        &self,
        cfg: &TelegramRuntimeConfig,
        transition: &AlertTransition,
    ) -> Result<(), String>;

    async fn send_test(&self, cfg: &TelegramRuntimeConfig) -> Result<String, String>;
}

pub struct TelegramNotifier {
    client: Client,
}

impl Default for TelegramNotifier {
    fn default() -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client builder");
        Self { client }
    }
}

#[async_trait]
impl AlertNotifier for TelegramNotifier {
    async fn send_transition(
        &self,
        cfg: &TelegramRuntimeConfig,
        transition: &AlertTransition,
    ) -> Result<(), String> {
        if !cfg.enabled {
            return Ok(());
        }
        if matches!(transition, AlertTransition::Resolved(_)) && !cfg.send_resolved {
            return Ok(());
        }
        if cfg.bot_token.is_empty() || cfg.chat_id.is_empty() {
            return Err("Telegram enabled but bot_token or chat_id is empty".into());
        }
        let html = format_transition_html(transition, &cfg.dashboard_url);
        self.send_html(&cfg.bot_token, &cfg.chat_id, &html).await
    }

    async fn send_test(&self, cfg: &TelegramRuntimeConfig) -> Result<String, String> {
        if cfg.bot_token.is_empty() {
            return Err("Telegram bot token is not configured".into());
        }
        if cfg.chat_id.is_empty() {
            return Err("Telegram chat ID is not configured".into());
        }
        let link = if cfg.dashboard_url.is_empty() {
            String::new()
        } else {
            format!(
                "\n<a href=\"{}\">Open Seebeck Dashboard</a>",
                escape_html(&cfg.dashboard_url)
            )
        };
        let html = format!(
            "<b>✅ Seebeck Test Notification</b>\nTelegram alerting is connected and ready.{link}"
        );
        self.send_html(&cfg.bot_token, &cfg.chat_id, &html).await?;
        Ok("Test notification delivered to Telegram".into())
    }
}

impl TelegramNotifier {
    async fn send_html(&self, bot_token: &str, chat_id: &str, html: &str) -> Result<(), String> {
        let url = format!("https://api.telegram.org/bot{bot_token}/sendMessage");
        let resp = self
            .client
            .post(url)
            .json(&serde_json::json!({
                "chat_id": chat_id,
                "text": html,
                "parse_mode": "HTML",
                "disable_web_page_preview": true
            }))
            .send()
            .await
            .map_err(|e| format!("Telegram HTTP request failed: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("Telegram API error ({status}): {body}"));
        }
        Ok(())
    }
}

pub fn format_transition_html(transition: &AlertTransition, dashboard_url: &str) -> String {
    match transition {
        AlertTransition::Fired(a) => format_alert_card("🔥 [FIRING]", a, dashboard_url),
        AlertTransition::Renotify(a) => format_alert_card("🔁 [STILL FIRING]", a, dashboard_url),
        AlertTransition::Resolved(a) => format_alert_card("✅ [RESOLVED]", a, dashboard_url),
    }
}

fn format_alert_card(prefix: &str, a: &AlertEvent, dashboard_url: &str) -> String {
    let icon = match (a.kind, a.severity) {
        (AlertConditionKind::HostOffline, _) => "🔴",
        (AlertConditionKind::SensorError | AlertConditionKind::HardwareDropped, _) => "⚠️",
        (_, AlertSeverity::Critical) => "🚨",
        (_, AlertSeverity::Warning) => "⚠️",
    };
    let dev = a
        .device
        .as_deref()
        .map(|d| format!(" · <code>{}</code>", escape_html(d)))
        .unwrap_or_default();
    let reading = match (a.value, a.threshold) {
        (Some(v), Some(t)) => format!("\nReading: <b>{v:.1}</b> (threshold {t:.1})"),
        (Some(v), None) => format!("\nReading: <b>{v:.1}</b>"),
        _ => String::new(),
    };
    let link = if dashboard_url.is_empty() {
        String::new()
    } else {
        format!(
            "\n<a href=\"{}/?host={}\">Open {} in Seebeck</a>",
            escape_html(dashboard_url.trim_end_matches('/')),
            escape_html(&a.host),
            escape_html(&a.host)
        )
    };
    format!(
        "<b>{prefix} {icon} {}</b>\nHost: <code>{}</code>{dev}{reading}\n{}{link}",
        escape_html(a.kind.as_str()),
        escape_html(&a.host),
        escape_html(&a.message),
    )
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
