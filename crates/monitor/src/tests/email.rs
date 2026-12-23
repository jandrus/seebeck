//! Alerts through the user's own mailbox: settings, delivery next to Telegram, and the
//! real SMTP client against a small mail server.

use rusqlite::Connection;
use seebeck_protocol::{AlertConditionKind, NodeSnapshot};
use serde_json::json;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::access::signed_in;
use super::delivery::queued;
use super::*;
use crate::email::{SmtpMailer, digest};
use crate::storage::alerts::{NotificationKind, QueuedNotification};

fn hot(s: &mut NodeSnapshot) {
    s.cpu.temp_c = Some(99.0);
}

fn timed_out() -> Option<SendError> {
    Some(SendError {
        message: "timed out".into(),
        retry_after: None,
    })
}

/// One host with a CPU that will be too hot, and both channels on.
fn bench() -> Bench {
    let b = Bench::with_telegram();
    b.enable_email(true);
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.add("rig-01");
    b
}

fn codes(b: &Bench) -> Vec<String> {
    let problems = b.core.health().problems;
    problems.into_iter().map(|p| p.code).collect()
}

// ---------- Settings ----------

#[test]
fn incomplete_or_wrong_email_settings_are_refused() {
    type Change = fn(&mut EmailSettingsUpdate);
    let refused: [(Change, &str); 11] = [
        (|u| u.host = " ".into(), "a mail server"),
        (|u| u.to = vec![" ".into()], "an address to send to"),
        (|u| u.password = None, "a password"),
        (|u| u.username = "apikey".into(), "a sender address"),
        (|u| u.host = "https://smtp.example.com".into(), "host"),
        (|u| u.host = "smtp.example.com:587".into(), "host"),
        (|u| u.port = 0, "port"),
        (
            |u| u.to.push("ops at example.com".into()),
            "ops at example.com",
        ),
        (|u| u.from = "Seebeck".into(), "Seebeck"),
        (|u| u.encryption = EmailEncryption::None, "encryption"),
        (
            |u| u.dashboard_url = Some("javascript:x".into()),
            "dashboard_url",
        ),
    ];
    for (change, expected) in refused {
        let b = Bench::new();
        let mut update = mailbox();
        change(&mut update);
        let e = b.core.update_email(&update).map(|_| expected).unwrap_err();
        assert!(e.to_string().contains(expected), "{expected}: {e}");
        assert_eq!(b.core.storage.get_email_view().unwrap().host, "");
    }
}

#[test]
fn a_mail_server_without_sign_in_and_a_local_one_without_encryption_are_fine() {
    let b = Bench::new();
    let mut update = mailbox();
    update.encryption = EmailEncryption::None;
    update.username = String::new();
    update.password = None;
    update.from = "seebeck@example.com".into();
    b.core.update_email(&update).unwrap();
    for host in ["localhost", "127.0.0.1", "::1"] {
        let update = EmailSettingsUpdate {
            host: host.into(),
            encryption: EmailEncryption::None,
            ..mailbox()
        };
        b.core.update_email(&update).unwrap();
    }
}

#[test]
fn the_stored_password_is_kept_but_never_sent_to_another_server() {
    let b = Bench::new();
    let keep = EmailSettingsUpdate {
        password: None,
        to: vec!["new@example.com".into()],
        ..mailbox()
    };
    let stored = || b.core.storage.get_email_runtime().unwrap();
    b.core.update_email(&mailbox()).unwrap();
    b.core.update_email(&keep).unwrap();
    assert_eq!(stored().password, PASSWORD);

    // Whoever may change the settings must not be able to have the password sent to
    // a server of their own, or in the clear.
    type Change = fn(&mut EmailSettingsUpdate);
    let elsewhere: [Change; 3] = [
        |u| u.host = "smtp.evil.example".into(),
        |u| u.port = 2525,
        |u| u.encryption = EmailEncryption::Tls,
    ];
    for change in elsewhere {
        for enabled in [true, false] {
            let mut update = keep.clone();
            update.enabled = enabled;
            change(&mut update);
            let e = b.core.update_email(&update).unwrap_err().to_string();
            assert!(e.contains("password again"), "{e}");
            assert_eq!(stored().host, "smtp.example.com");
            update.password = Some("another".into());
            b.core.update_email(&update).unwrap();
            assert_eq!(stored().password, "another");
            b.core.update_email(&mailbox()).unwrap();
        }
    }

    let clear = EmailSettingsUpdate {
        enabled: false,
        clear_password: true,
        ..keep
    };
    let view = b.core.update_email(&clear).unwrap();
    assert!(!view.password_configured && stored().password.is_empty());
}

#[test]
fn both_channels_link_to_the_same_dashboard() {
    let b = Bench::with_telegram();
    b.enable_email(true);
    let email = b.core.storage.get_email_view().unwrap();
    assert_eq!(email.dashboard_url, "http://10.0.1.5:8080");
    let update = EmailSettingsUpdate {
        dashboard_url: Some("https://seebeck.example/".into()),
        ..mailbox()
    };
    b.core.update_email(&update).unwrap();
    let telegram = b.core.storage.get_telegram_runtime().unwrap();
    assert_eq!(telegram.dashboard_url, "https://seebeck.example");
    assert_eq!(telegram.bot_token, TOKEN);
}

#[tokio::test]
async fn the_email_settings_can_be_changed_over_http_without_revealing_the_password() {
    let b = Bench::new();
    let web = signed_in(&b, "m", UserRole::Viewer, &["manage_telegram"]).await;
    let saved = web.put("/api/v1/settings/email", json!(mailbox())).await;
    assert_eq!(saved.status, 200, "{}", saved.text);
    let read = web.get("/api/v1/settings").await;
    let email = &read.json()["email"];
    assert_eq!(email["password_configured"], true);
    assert_eq!(email["encryption"], "starttls");
    assert_eq!(email["to"], json!(["ops@example.com", "boss@example.org"]));
    let test = web.post("/api/v1/settings/email/test", json!({})).await;
    assert_eq!(test.status, 200, "{}", test.text);
    assert_eq!(b.mailer.sent.lock().unwrap().len(), 1);
    for text in [&saved.text, &read.text, &test.text] {
        assert!(!text.contains("SUPER_SECRET"), "{text}");
    }
    let cfg = b.core.storage.get_email_runtime().unwrap();
    assert!(!format!("{cfg:?}").contains("SUPER_SECRET"));

    *b.mailer.failure.lock().unwrap() = timed_out();
    let test = web.post("/api/v1/settings/email/test", json!({})).await;
    assert_eq!(test.status, 400);
    assert!(test.text.contains("timed out"));
}

// ---------- Delivery next to Telegram ----------

#[tokio::test]
async fn an_alarm_reaches_both_channels_once() {
    let b = bench();
    b.run("rig-01", 10, hot).await;
    let mails = b.deliver_email().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].subject, "[Seebeck] CRITICAL: cpu temp on rig-01");
    assert_eq!(b.deliver().await.len(), 1);
    b.run("rig-01", 600, hot).await;
    assert_eq!(b.deliver_email().await, []);
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

#[tokio::test]
async fn a_channel_that_fails_does_not_hold_up_the_other() {
    let b = bench();
    *b.mailer.failure.lock().unwrap() = timed_out();
    b.run("rig-01", 10, hot).await;
    assert_eq!(b.deliver_email().await, []);
    assert_eq!(b.deliver().await.len(), 1);
    assert_eq!(b.core.health().notifications_pending, 1);

    // The mailbox works again. Telegram is not told a second time.
    *b.mailer.failure.lock().unwrap() = None;
    b.clock.advance(60);
    assert_eq!(b.deliver_email().await.len(), 1);
    assert_eq!(b.deliver().await, Vec::<String>::new());
    assert_eq!(b.core.health().notifications_pending, 0);
}

#[tokio::test]
async fn turning_email_on_announces_what_is_already_wrong_there_only() {
    let b = bench();
    b.enable_email(false);
    b.run("rig-01", 10, hot).await;
    assert_eq!(b.deliver().await.len(), 1);
    b.enable_email(true);
    b.run("rig-01", 10, hot).await;
    assert_eq!(b.deliver_email().await.len(), 1);
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

#[tokio::test]
async fn each_channel_has_its_own_choice_about_the_end_of_an_alarm() {
    let b = bench();
    let quiet = EmailSettingsUpdate {
        send_resolved: false,
        ..mailbox()
    };
    b.core.update_email(&quiet).unwrap();
    b.run("rig-01", 10, hot).await;
    b.deliver().await;
    b.deliver_email().await;
    b.run("rig-01", 120, |_| {}).await;
    assert_eq!(b.deliver_email().await, []);
    assert!(b.deliver().await[0].contains("RESOLVED"));
}

#[tokio::test]
async fn an_end_is_only_told_where_the_alarm_was_told() {
    let b = bench();
    b.enable_email(false);
    b.run("rig-01", 10, hot).await;
    b.enable_email(true);
    // It ends before email could announce it.
    b.run("rig-01", 10, |_| {}).await;
    assert_eq!(b.firing(), []);
    assert_eq!(b.deliver_email().await, []);
    assert_eq!(b.deliver().await.len(), 1);
}

#[tokio::test]
async fn corrected_settings_are_tried_at_once() {
    let b = bench();
    *b.mailer.failure.lock().unwrap() = Some(SendError {
        message: "wrong password".into(),
        retry_after: Some(Duration::from_secs(1800)),
    });
    b.run("rig-01", 10, hot).await;
    b.deliver_email().await;
    *b.mailer.failure.lock().unwrap() = None;
    assert_eq!(b.deliver_email().await, [], "it leaves the server alone");
    b.enable_email(true);
    assert_eq!(b.deliver_email().await.len(), 1);
}

#[tokio::test]
async fn a_reminder_goes_out_while_the_other_channel_is_failing() {
    let b = bench();
    b.policy(|p| p.renotify_interval_min = 5);
    *b.mailer.failure.lock().unwrap() = timed_out();
    b.run("rig-01", 10, hot).await;
    b.deliver_email().await;
    b.deliver().await;
    b.run("rig-01", 310, hot).await;
    assert!(b.deliver().await[0].contains("STILL CRITICAL"));
    assert_eq!(b.core.health().notifications_pending, 1, "none for email");
}

#[tokio::test]
async fn an_alarm_that_is_over_is_not_sent_because_the_other_channel_tells_its_end() {
    let b = Bench::new();
    b.enable_email(true);
    let telegram = TelegramSettingsUpdate {
        enabled: true,
        bot_token: Some(TOKEN.into()),
        clear_bot_token: false,
        chat_id: "-100123".into(),
        send_resolved: false,
        dashboard_url: String::new(),
    };
    b.core.update_telegram(&telegram).unwrap();
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.add("rig-01");
    b.run("rig-01", 10, hot).await;
    b.run("rig-01", 60, |_| {}).await;
    assert_eq!(b.deliver().await, Vec::<String>::new());
    let subject = &b.deliver_email().await[0].subject;
    assert_eq!(subject, "[Seebeck] CRITICAL: 2 updates about rig-01");
}

#[tokio::test]
async fn an_alarm_that_was_critical_before_does_not_get_worse_again() {
    let b = bench();
    b.policy(|p| p.renotify_interval_min = 5);
    let warm = |s: &mut NodeSnapshot| s.cpu.temp_c = Some(85.0);
    b.run("rig-01", 10, hot).await;
    b.deliver_email().await;
    b.run("rig-01", 310, warm).await;
    let subjects = b.deliver_email().await;
    assert_eq!(subjects.len(), 1);
    assert!(subjects[0].body.contains("STILL WARNING"), "{subjects:?}");
    b.clock.advance(20);
    b.run("rig-01", 40, hot).await;
    assert_eq!(b.deliver_email().await, []);
}

#[tokio::test]
async fn what_one_channel_dropped_is_announced_again_on_that_channel_only() {
    let b = bench();
    b.policy(|p| p.renotify_interval_min = 0);
    *b.mailer.failure.lock().unwrap() = timed_out();
    b.run("rig-01", 10, hot).await;
    b.deliver_email().await;
    b.deliver().await;
    b.clock.advance(49 * 3600);
    b.deliver_email().await;
    *b.mailer.failure.lock().unwrap() = None;
    b.run("rig-01", 10, hot).await;
    b.clock.advance(3600);
    assert_eq!(b.deliver_email().await.len(), 1);
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

#[tokio::test]
async fn a_burst_of_alarms_does_not_flood_the_mailbox() {
    let b = bench();
    b.run("rig-01", 10, hot).await;
    assert_eq!(b.deliver_email().await.len(), 1);
    for host in ["a", "b", "c"] {
        b.add(host);
        b.report(host, hot);
        b.cycle().await;
        assert_eq!(b.deliver_email().await, [], "{host} waits for the others");
    }
    b.clock.advance(60);
    let mails = b.deliver_email().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(
        mails[0].subject,
        "[Seebeck] CRITICAL: 3 updates about a, b and c"
    );
}

#[tokio::test]
async fn problems_with_email_are_reported_without_addresses() {
    let b = bench();
    b.run("rig-01", 10, hot).await;
    let refusal = "The mail server smtp.example.com answered 550: <Boss@Example.org>: unknown \
                   user, sender=rigs@example.com";
    *b.mailer.failure.lock().unwrap() = Some(SendError {
        message: refusal.into(),
        retry_after: None,
    });
    b.deliver_email().await;
    let health = b.core.health();
    let problem = &health.problems[0];
    assert_eq!(problem.code, "notifications_failing");
    assert!(problem.message.starts_with("Email: "), "{problem:?}");
    assert!(problem.message.contains("answered 550"), "{problem:?}");
    let shown = problem.message.to_lowercase();
    assert!(!shown.contains("example."), "{shown}");
    // Whoever tests the settings may see all of it.
    assert_eq!(b.core.test_email().await.unwrap_err(), refusal);

    b.core
        .storage
        .execute("DELETE FROM kv_settings WHERE key = 'email_password'");
    assert_eq!(codes(&b), ["notifications_not_configured"]);
    b.enable_email(false);
    assert_eq!(codes(&b), Vec::<String>::new());
    assert_eq!(b.core.health().notifications_pending, 1, "only Telegram's");
}

#[tokio::test]
async fn a_version_2_database_keeps_what_was_announced_and_what_is_queued() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.db");
    let v2 = include_str!("fixtures/v2.sql");
    Connection::open(&path).unwrap().execute_batch(v2).unwrap();
    let b = Bench::on(Storage::open(&path).unwrap());
    let both_hot = |s: &mut NodeSnapshot| {
        hot(s);
        s.gpus.truncate(1);
        s.gpus[0].temp_c = Some(82.0);
    };
    b.report("rig-01", both_hot);
    b.poll().await;
    let sent = b.deliver().await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("WARNING: gpu temp"), "{sent:?}");

    // Email is new to both.
    b.enable_email(true);
    b.run("rig-01", 10, both_hot).await;
    let mails = b.deliver_email().await;
    assert_eq!(
        mails[0].subject,
        "[Seebeck] CRITICAL: 2 updates about rig-01"
    );
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

// ---------- The message ----------

#[test]
fn a_digest_tells_everything_and_names_the_worst_first() {
    let mut resolved = queued(1, "CPU was hot");
    resolved.kind = NotificationKind::Resolved;
    let mut warning = queued(2, "GPU is warm");
    warning.event.severity = AlertSeverity::Warning;
    warning.event.host = "rig-02".into();
    warning.event.device = Some("GPU 1".into());
    let subject = |queue: &[QueuedNotification]| digest(queue, "").subject;

    assert_eq!(
        subject(&[resolved.clone()]),
        "[Seebeck] RESOLVED: cpu temp on rig <1> & co"
    );
    assert_eq!(
        subject(&[resolved.clone(), resolved.clone()]),
        "[Seebeck] RESOLVED: 2 updates about rig <1> & co"
    );
    let queue = [resolved, warning];
    assert_eq!(
        subject(&queue),
        "[Seebeck] WARNING: 2 updates about rig <1> & co and rig-02"
    );
    let mail = digest(&queue, "http://10.0.1.5:8080");
    for part in [
        "It was: CPU was hot",
        "GPU is warm",
        "rig-02",
        "GPU 1",
        "http://10.0.1.5:8080",
    ] {
        assert!(mail.body.contains(part), "{part} in {}", mail.body);
    }

    let many: Vec<_> = (0..9)
        .map(|i| {
            let mut n = queued(i, "x");
            n.event.host = format!("h{i}");
            n
        })
        .collect();
    assert_eq!(
        subject(&many),
        "[Seebeck] CRITICAL: 9 updates about h0, h1, h2 and 6 more"
    );
    let one = digest(&many[..1], "http://10.0.1.5:8080");
    assert!(one.body.contains("http://10.0.1.5:8080/?host=h0"));
}

// ---------- The SMTP client ----------

/// A mail server that writes down what it is told.
struct FakeServer {
    port: u16,
    heard: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    /// `refuse` is a command and the answer it gets instead of a good one.
    async fn start(refuse: Option<(&'static str, &'static str)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = heard.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                write.write_all(b"220 fake\r\n").await.unwrap();
                let mut in_data = false;
                while let Ok(Some(line)) = lines.next_line().await {
                    log.lock().unwrap().push(line.clone());
                    let answer = match (in_data, line.get(..4).unwrap_or(&line)) {
                        (true, ".") => {
                            in_data = false;
                            "250 queued"
                        }
                        (true, _) => continue,
                        (_, command) if refuse.is_some_and(|(c, _)| c == command) => {
                            refuse.unwrap().1
                        }
                        (_, "EHLO") => "250-fake\r\n250 AUTH PLAIN",
                        (_, "DATA") => {
                            in_data = true;
                            "354 go on"
                        }
                        (_, "AUTH") => "235 welcome",
                        _ => "250 fine",
                    };
                    write
                        .write_all(format!("{answer}\r\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
        });
        Self { port, heard }
    }

    fn config(&self) -> EmailRuntimeConfig {
        EmailRuntimeConfig {
            enabled: true,
            host: "127.0.0.1".into(),
            port: self.port,
            encryption: EmailEncryption::None,
            username: "rigs@example.com".into(),
            password: PASSWORD.into(),
            from: "seebeck@example.com".into(),
            to: vec!["ops@example.com".into(), "boss@example.org".into()],
            send_resolved: true,
            dashboard_url: String::new(),
        }
    }

    fn heard(&self) -> String {
        self.heard.lock().unwrap().join("\n")
    }
}

fn mail(subject: &str, body: &str) -> Mail {
    Mail {
        subject: subject.into(),
        body: body.into(),
    }
}

#[tokio::test]
async fn a_message_arrives_complete() {
    let server = FakeServer::start(None).await;
    let text = mail(
        "[Seebeck] rig\r\nBcc: x@evil.example",
        "CPU is 99.0\n.\nlast line",
    );
    SmtpMailer::default()
        .send(&server.config(), &text)
        .await
        .unwrap();
    let heard = server.heard();
    for line in [
        "MAIL FROM:<seebeck@example.com>",
        "RCPT TO:<ops@example.com>",
        "RCPT TO:<boss@example.org>",
        "From: Seebeck <seebeck@example.com>",
        "To: ops@example.com, boss@example.org",
        "Auto-Submitted: auto-generated",
        "CPU is 99.0",
        "..",
        "last line",
    ] {
        assert!(
            heard.lines().any(|l| l.starts_with(line)),
            "{line} in {heard}"
        );
    }
    assert_eq!(heard.matches("Message-ID: <").count(), 1);
    assert_eq!(heard.matches("Date: ").count(), 1);
    assert!(!heard.contains("\nBcc:"), "{heard}");
    assert!(!heard.contains("RCPT TO:<x@evil.example>"), "{heard}");
}

#[tokio::test]
async fn text_that_is_not_ascii_is_encoded() {
    let server = FakeServer::start(None).await;
    let text = mail("Büro", "CPU is 99.0°C");
    SmtpMailer::default()
        .send(&server.config(), &text)
        .await
        .unwrap();
    let heard = server.heard();
    assert!(heard.is_ascii(), "{heard}");
    assert!(heard.contains("Subject: =?utf-8?"), "{heard}");
    // Without this, a reader may show "99.0Â°C".
    let kind = "content-type: text/plain; charset=utf-8";
    assert!(heard.to_lowercase().contains(kind), "{heard}");
}

#[tokio::test]
async fn nothing_private_is_sent_without_the_encryption_that_was_asked_for() {
    let server = FakeServer::start(None).await;
    let mut cfg = server.config();
    cfg.encryption = EmailEncryption::Starttls;
    let e = SmtpMailer::default()
        .send(&cfg, &mail("s", "b"))
        .await
        .unwrap_err();
    assert!(e.message.contains("STARTTLS"), "{}", e.message);
    let heard = server.heard();
    assert!(
        !heard.contains("AUTH") && !heard.contains("MAIL"),
        "{heard}"
    );
}

#[tokio::test]
async fn a_refusal_is_explained_without_the_password_and_not_repeated_soon() {
    // Some servers repeat what they did not understand.
    use base64::{Engine, prelude::BASE64_STANDARD};
    let sign_in = BASE64_STANDARD.encode(format!("\0rigs@example.com\0{PASSWORD}"));
    let echo = format!(
        "535 no: {sign_in} {} {PASSWORD}",
        BASE64_STANDARD.encode(PASSWORD)
    );
    let server = FakeServer::start(Some(("AUTH", echo.leak()))).await;
    let e = SmtpMailer::default()
        .send(&server.config(), &mail("s", "b"))
        .await
        .unwrap_err();
    assert_eq!(
        e.message,
        "The mail server answered 535: no: [password] [password] [password]"
    );
    assert!(e.retry_after.unwrap() >= Duration::from_secs(1800));

    let server = FakeServer::start(Some(("RCPT", "451 try later"))).await;
    let e = SmtpMailer::default()
        .send(&server.config(), &mail("s", "b"))
        .await
        .unwrap_err();
    assert_eq!(e.message, "The mail server answered 451: try later");
    assert_eq!(e.retry_after, None);
}

#[tokio::test]
async fn a_server_that_cannot_be_used_is_an_error_that_helps() {
    let mut cfg = FakeServer::start(None).await.config();
    cfg.port = 1;
    let e = SmtpMailer::default()
        .send(&cfg, &mail("s", "b"))
        .await
        .unwrap_err();
    assert!(
        e.message.contains("refused") && e.message.contains("port"),
        "{}",
        e.message
    );

    // Accepts the connection and then says nothing.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    cfg.port = silent.local_addr().unwrap().port();
    let mailer = SmtpMailer {
        timeout: Duration::from_millis(200),
    };
    let e = tokio::time::timeout(Duration::from_secs(5), mailer.send(&cfg, &mail("s", "b")))
        .await
        .expect("it gives up on its own")
        .unwrap_err();
    assert!(
        e.message.contains("did not answer in time"),
        "{}",
        e.message
    );
}

#[test]
fn the_kinds_of_alert_all_have_a_subject() {
    let mut n = queued(1, "x");
    n.event.kind = AlertConditionKind::HostOffline;
    n.event.host = "rig-01\n".into();
    assert_eq!(
        digest(&[n], "").subject,
        "[Seebeck] CRITICAL: host offline on rig-01"
    );
}
