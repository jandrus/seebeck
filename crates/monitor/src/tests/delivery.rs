use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use jiff::tz::TimeZone;
use seebeck_protocol::{AlertConditionKind, NodeSnapshot};
use std::time::Duration;

use super::*;
use crate::notify;
use crate::storage::alerts::{NotificationKind, QueuedNotification};
use crate::telegram::{TelegramNotifier, batches};

fn hot(s: &mut NodeSnapshot) {
    s.cpu.temp_c = Some(99.0);
}

async fn hot_bench() -> Bench {
    let b = Bench::with_telegram();
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.add("rig-01");
    b.run("rig-01", 10, hot).await;
    b
}

fn telegram(token: &str) -> TelegramRuntimeConfig {
    TelegramRuntimeConfig {
        enabled: true,
        bot_token: token.into(),
        chat_id: "-100123".into(),
        send_resolved: true,
        dashboard_url: String::new(),
    }
}

// SB-03
#[tokio::test]
async fn a_failed_send_is_retried_until_it_works() {
    let b = hot_bench().await;
    *b.notifier.failure.lock().unwrap() = Some(SendError {
        message: "timed out".into(),
        retry_after: None,
    });
    assert_eq!(b.deliver().await.len(), 0);
    b.deliver().await;
    assert_eq!(
        *b.notifier.attempts.lock().unwrap(),
        1,
        "it waits before retrying"
    );

    *b.notifier.failure.lock().unwrap() = None;
    b.clock.advance(60);
    assert_eq!(b.deliver().await.len(), 1);
    b.clock.advance(600);
    assert_eq!(b.deliver().await.len(), 0, "sent once");
}

#[tokio::test]
async fn the_wait_a_service_asks_for_is_respected() {
    let b = hot_bench().await;
    *b.notifier.failure.lock().unwrap() = Some(SendError {
        message: "Too Many Requests".into(),
        retry_after: Some(Duration::from_secs(900)),
    });
    b.deliver().await;
    *b.notifier.failure.lock().unwrap() = None;
    b.clock.advance(800);
    assert_eq!(b.deliver().await.len(), 0);
    b.clock.advance(101);
    assert_eq!(b.deliver().await.len(), 1);
}

#[tokio::test]
async fn an_outage_is_reported_and_does_not_pile_up_reminders() {
    let b = hot_bench().await;
    b.policy(|p| p.renotify_interval_min = 1);
    *b.notifier.failure.lock().unwrap() = Some(SendError {
        message: "timed out".into(),
        retry_after: None,
    });
    b.deliver().await;
    b.run("rig-01", 600, hot).await;
    let health = b.core.health();
    assert_eq!(health.notifications_pending, 1);
    assert_eq!(health.status, "degraded");
    assert!(
        health
            .problems
            .iter()
            .any(|p| p.code == "notifications_failing")
    );
}

#[tokio::test]
async fn news_older_than_two_days_is_dropped() {
    let b = hot_bench().await;
    b.clock.advance(49 * 3600);
    assert_eq!(b.deliver().await.len(), 0);
    assert_eq!(b.core.health().notifications_pending, 0);
}

#[tokio::test]
async fn many_alerts_at_once_become_one_message() {
    let b = Bench::with_telegram();
    for host in ["a", "b", "c"] {
        b.add(host);
        b.fail(host);
    }
    for _ in 0..3 {
        b.cycle().await;
    }
    let sent = b.deliver().await;
    assert_eq!(sent.len(), 1);
    for host in ["a", "b", "c"] {
        assert!(sent[0].contains(&format!("Critical · {host}</b>\nOffline")));
    }
}

pub fn queued(id: i64, message: &str) -> QueuedNotification {
    let at = "2026-12-22T10:00:00Z".parse().unwrap();
    QueuedNotification {
        id,
        kind: NotificationKind::Fired,
        event: AlertEvent {
            id,
            fingerprint: String::new(),
            host: "rig <1> & co".into(),
            device: None,
            device_id: None,
            kind: AlertConditionKind::CpuTemp,
            severity: AlertSeverity::Critical,
            state: AlertState::Firing,
            metric: "cpu.temp_c".into(),
            value: None,
            threshold: None,
            message: message.into(),
            started_at: at,
            last_seen_at: at,
            resolved_at: None,
            resolution: None,
            no_data: false,
            silenced: false,
        },
    }
}

#[test]
fn messages_stay_within_the_length_limit_and_lose_nothing() {
    let long = "<🔥&>".repeat(400);
    let queue: Vec<_> = (0..40).map(|id| queued(id, &long)).collect();
    let batches = batches(&queue, "http://10.0.1.5:8080");
    let ids: Vec<i64> = batches.iter().flat_map(|b| b.ids.clone()).collect();
    assert_eq!(ids, (0..40).collect::<Vec<_>>());
    for b in &batches {
        assert!(b.message.encode_utf16().count() <= 4096);
        assert_eq!(
            b.message.matches("<b>").count(),
            b.message.matches("</b>").count()
        );
    }
}

#[test]
fn host_names_are_escaped_in_text_and_links() {
    let html = &batches(&[queued(1, "x")], "http://10.0.1.5:8080")[0].message;
    assert!(html.contains("rig &lt;1&gt; &amp; co"));
    assert!(html.contains("http://10.0.1.5:8080/?host=rig+%3C1%3E+%26+co"));
}

// SB-05
#[tokio::test]
async fn the_bot_token_never_appears_in_an_error() {
    let notifier = TelegramNotifier::new("http://127.0.0.1:1");
    let e = notifier.send(&telegram(TOKEN), "x").await.unwrap_err();
    assert!(!e.message.contains("SUPER_SECRET"), "{}", e.message);
    assert!(e.message.contains("refused"), "still useful: {}", e.message);
    assert!(!format!("{:?}", telegram(TOKEN)).contains("SUPER_SECRET"));
}

#[tokio::test]
async fn the_telegram_api_error_and_its_wait_are_understood() {
    let app = Router::new().fallback(post(async |uri: axum::http::Uri| {
        // An answer that repeats the URL must not leak the token either.
        let body = serde_json::json!({
            "ok": false,
            "description": format!("Too Many Requests: {uri}"),
            "parameters": { "retry_after": 42 }
        });
        (StatusCode::TOO_MANY_REQUESTS, axum::Json(body))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());

    let notifier = TelegramNotifier::new(&format!("http://{addr}"));
    let e = notifier.send(&telegram(TOKEN), "x").await.unwrap_err();
    assert_eq!(e.retry_after, Some(Duration::from_secs(42)));
    assert!(e.message.contains("Too Many Requests"));
    assert!(!e.message.contains("SUPER_SECRET"), "{}", e.message);
}

fn failing() -> Option<SendError> {
    Some(SendError {
        message: "timed out".into(),
        retry_after: None,
    })
}

#[tokio::test]
async fn an_alarm_that_ended_while_telegram_was_off_is_not_sent_later() {
    let b = hot_bench().await;
    *b.notifier.failure.lock().unwrap() = failing();
    b.deliver().await;
    b.enable_telegram(false);
    b.run("rig-01", 3600, |_| {}).await;
    assert_eq!(b.firing(), []);
    *b.notifier.failure.lock().unwrap() = None;
    b.enable_telegram(true);
    assert_eq!(b.deliver().await, Vec::<String>::new());
}

#[tokio::test]
async fn an_alarm_that_came_and_went_during_an_outage_is_told_with_its_end() {
    let b = hot_bench().await;
    *b.notifier.failure.lock().unwrap() = failing();
    b.deliver().await;
    b.run("rig-01", 60, |_| {}).await;
    *b.notifier.failure.lock().unwrap() = None;
    b.clock.advance(900);
    let sent = b.deliver().await.join("\n");
    assert!(
        sent.contains("Critical") && sent.contains("Resolved"),
        "{sent}"
    );
}

#[tokio::test]
async fn a_silence_also_holds_back_what_is_already_queued() {
    let b = hot_bench().await;
    let silence = CreateSilenceRequest {
        host: Some("rig-01".into()),
        kind: None,
        duration_minutes: 60,
        reason: "maintenance".into(),
    };
    b.core.create_silence(&silence, "james").unwrap();
    assert_eq!(b.deliver().await, Vec::<String>::new());
    // Still wrong when the silence ends, so it is news then.
    b.run("rig-01", 3700, hot).await;
    assert_eq!(b.deliver().await.len(), 1);
}

#[tokio::test]
async fn an_alarm_whose_message_was_too_old_is_announced_again() {
    let b = hot_bench().await;
    b.policy(|p| p.renotify_interval_min = 0);
    *b.notifier.failure.lock().unwrap() = failing();
    b.deliver().await;
    b.clock.advance(49 * 3600);
    b.deliver().await;
    *b.notifier.failure.lock().unwrap() = None;
    b.run("rig-01", 10, hot).await;
    b.clock.advance(3600);
    assert_eq!(b.deliver().await.len(), 1);
}

#[test]
fn messages_show_local_time_as_it_was_that_day() {
    let new_york = || TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
    let shown = |t: &str| notify::day_and_time(t.parse().unwrap(), new_york());
    assert_eq!(shown("2026-11-01T05:59:00Z"), "01 Nov 01:59");
    assert_eq!(shown("2026-11-01T06:01:00Z"), "01 Nov 01:01");
    assert_eq!(shown("2026-07-04T03:30:00Z"), "03 Jul 23:30");
}
