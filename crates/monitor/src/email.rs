//! Sends alerts by email through a mailbox the operator already has.

use async_trait::async_trait;
use base64::{Engine, prelude::BASE64_STANDARD};
use lettre::message::header::{ContentType, HeaderName, HeaderValue};
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{CertificateStore, Tls, TlsParameters};
use lettre::transport::smtp::{self, AsyncSmtpTransport};
use lettre::{AsyncTransport, Tokio1Executor};
use seebeck_protocol::EmailEncryption;
use std::error::Error;
use std::time::Duration;

use crate::net::root_cause;
use crate::notify::{SendError, dashboard_link, details, severity_name, times, title};
use crate::storage::alerts::{NotificationKind, QueuedNotification};
use crate::storage::email::EmailRuntimeConfig;

/// How long to leave a server alone after it refused for good. The usual reason is a wrong
/// password, and providers lock accounts after many attempts.
const AFTER_REFUSAL: Duration = Duration::from_secs(1800);
/// How many hosts a subject names.
const HOSTS_IN_SUBJECT: usize = 3;
const MAX_SUBJECT_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub subject: String,
    pub body: String,
}

#[async_trait]
pub trait Mailer: Send + Sync {
    async fn send(&self, cfg: &EmailRuntimeConfig, mail: &Mail) -> Result<(), SendError>;
}

pub struct SmtpMailer {
    /// For the whole exchange with the mail server.
    pub timeout: Duration,
}

impl Default for SmtpMailer {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
        }
    }
}

#[async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, cfg: &EmailRuntimeConfig, mail: &Mail) -> Result<(), SendError> {
        let fail = |message: String, retry_after| SendError {
            message: without_password(&message, cfg),
            retry_after,
        };
        if let Some(missing) = cfg.missing() {
            return Err(fail(format!("Email needs {missing}"), None));
        }
        let message = compose(cfg, mail)
            .map_err(|e| fail(format!("The email could not be written: {e}"), None))?;
        let sent = match connection(cfg) {
            Ok(server) => tokio::time::timeout(self.timeout, server.send(message)).await,
            Err(e) => Ok(Err(e)),
        };
        match sent {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => {
                let wait = e.is_permanent().then_some(AFTER_REFUSAL);
                Err(fail(describe(&e), wait))
            }
            Err(_) => Err(fail(
                "The mail server did not answer in time. Check the server, port and encryption"
                    .into(),
                None,
            )),
        }
    }
}

fn connection(cfg: &EmailRuntimeConfig) -> Result<AsyncSmtpTransport<Tokio1Executor>, smtp::Error> {
    let tls = match cfg.encryption {
        // Not `Opportunistic`, which goes on in the clear when somebody in between hides
        // that the server can encrypt.
        EmailEncryption::Starttls => Tls::Required(certificates(&cfg.host)?),
        EmailEncryption::Tls => Tls::Wrapper(certificates(&cfg.host)?),
        EmailEncryption::None => Tls::None,
    };
    let mut server = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&cfg.host)
        .port(cfg.port)
        .tls(tls);
    if !cfg.username.is_empty() {
        server = server.credentials(Credentials::new(cfg.username.clone(), cfg.password.clone()));
    }
    Ok(server.build())
}

/// Trusts what this machine trusts, which can include a company's own authority. A minimal
/// system may have no list at all, so there is a built-in one.
fn certificates(host: &str) -> Result<TlsParameters, smtp::Error> {
    let store = match rustls_native_certs::load_native_certs().certs.is_empty() {
        true => CertificateStore::WebpkiRoots,
        false => CertificateStore::Default,
    };
    TlsParameters::builder(host.into())
        .certificate_store(store)
        .build()
}

fn describe(e: &smtp::Error) -> String {
    match (e.status(), e.source()) {
        (Some(code), Some(text)) => format!("The mail server answered {code}: {text}"),
        (Some(code), None) => format!("The mail server answered {code}"),
        (None, _) => {
            let cause = root_cause(e);
            match cause.strip_prefix("invalid peer certificate: ") {
                Some(why) => {
                    format!("This machine does not trust the mail server's certificate: {why}")
                }
                None => format!(
                    "The mail server could not be used: {cause}. Check the server, port and encryption"
                ),
            }
        }
    }
}

/// Some servers repeat a command they did not understand, which can be the sign-in.
fn without_password(message: &str, cfg: &EmailRuntimeConfig) -> String {
    if cfg.password.is_empty() {
        return message.into();
    }
    let sign_in = format!("\0{}\0{}", cfg.username, cfg.password);
    message
        .replace(&BASE64_STANDARD.encode(sign_in), "[password]")
        .replace(&BASE64_STANDARD.encode(&cfg.password), "[password]")
        .replace(&cfg.password, "[password]")
}

fn compose(cfg: &EmailRuntimeConfig, mail: &Mail) -> Result<Message, Box<dyn Error + Send + Sync>> {
    let sender: lettre::Address = cfg.sender().parse()?;
    let id = format!("<{:032x}@{}>", rand::random::<u128>(), sender.domain());
    let mut message = Message::builder()
        .from(Mailbox::new(Some("Seebeck".into()), sender))
        .subject(mail.subject.as_str())
        .message_id(Some(id))
        .header(ContentType::TEXT_PLAIN)
        // Keeps "I am on holiday" answers away.
        .raw_header(HeaderValue::new(
            HeaderName::new_from_ascii_str("Auto-Submitted"),
            "auto-generated".into(),
        ));
    for address in &cfg.to {
        message = message.to(Mailbox::new(None, address.parse()?));
    }
    Ok(message.body(mail.body.clone())?)
}

/// Host names come from outside. A line break in one must not start another header.
fn one_line(s: &str) -> String {
    let words: Vec<&str> = s
        .split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect();
    let line = words.join(" ");
    match line.char_indices().nth(MAX_SUBJECT_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// One email about everything that is queued.
pub fn digest(queue: &[QueuedNotification], dashboard_url: &str) -> Mail {
    let blocks: Vec<String> = queue.iter().map(block).collect();
    let mut body = blocks.join("\n\n");
    let (subject, link) = match queue {
        [only] => {
            let host = &only.event.host;
            (
                format!("{} on {host}", title(only)),
                link(dashboard_url, Some(host)),
            )
        }
        _ => (
            format!(
                "{}: {} updates about {}",
                worst(queue),
                queue.len(),
                hosts(queue)
            ),
            link(dashboard_url, None),
        ),
    };
    body.push_str(&link);
    Mail {
        subject: one_line(&format!("[Seebeck] {subject}")),
        body,
    }
}

pub fn test_mail(dashboard_url: &str) -> Mail {
    Mail {
        subject: "[Seebeck] Test".into(),
        body: format!(
            "Email alerts from Seebeck work.{}",
            link(dashboard_url, None)
        ),
    }
}

fn block(n: &QueuedNotification) -> String {
    let device = n.event.device.as_deref().map(|d| format!(", {d}"));
    format!(
        "{}\nHost: {}{}\n{}\n{}",
        title(n),
        n.event.host,
        device.unwrap_or_default(),
        details(n),
        times(n)
    )
}

fn link(dashboard_url: &str, host: Option<&str>) -> String {
    dashboard_link(dashboard_url, host)
        .map_or_else(String::new, |url| format!("\n\nOpen Seebeck: {url}\n"))
}

fn worst(queue: &[QueuedNotification]) -> &'static str {
    queue
        .iter()
        .filter(|n| n.kind != NotificationKind::Resolved)
        .map(|n| n.event.severity)
        .max()
        .map_or("RESOLVED", severity_name)
}

/// "a", "a and b", "a, b and c" or "a, b, c and 6 more".
fn hosts(queue: &[QueuedNotification]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for n in queue {
        if !names.contains(&n.event.host.as_str()) {
            names.push(&n.event.host);
        }
    }
    let more = names.len().saturating_sub(HOSTS_IN_SUBJECT);
    names.truncate(HOSTS_IN_SUBJECT);
    let last = match more {
        0 => names.pop().unwrap_or_default().to_string(),
        n => format!("{n} more"),
    };
    match names.is_empty() {
        true => last,
        false => format!("{} and {last}", names.join(", ")),
    }
}
