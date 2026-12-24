use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use std::time::Duration;

use super::disks::{drive, drives, filesystem, filesystems};
use super::*;
use crate::commands::{COMMANDS, Heard};
use crate::telegram::TelegramNotifier;

const GROUP: i64 = -100123;

fn in_group(text: &str) -> Incoming {
    Incoming {
        chat_id: GROUP,
        private: false,
        text: text.into(),
    }
}

fn hot(s: &mut NodeSnapshot) {
    s.cpu.temp_c = Some(99.0);
}

fn broken(message: &str) -> Option<SendError> {
    Some(SendError {
        message: message.into(),
        retry_after: None,
    })
}

impl Bench {
    async fn hear(&self, messages: Vec<Incoming>) -> Vec<String> {
        *self.notifier.inbox.lock().unwrap() = messages;
        let _ = self.core.answer_commands().await;
        let sent = std::mem::take(&mut *self.notifier.sent.lock().unwrap());
        // Numbers stay on one line with their unit.
        sent.iter().map(|s| s.replace('\u{a0}', " ")).collect()
    }

    /// The single answer to a message in the chat that gets the alerts.
    async fn ask(&self, text: &str) -> String {
        let mut answers = self.hear(vec![in_group(text)]).await;
        assert_eq!(answers.len(), 1, "{text}: {answers:?}");
        answers.remove(0)
    }
}

/// `rig-01` is too hot, `rig-02` is fine and `rig-03` never answered.
async fn mixed_fleet() -> Bench {
    let b = Bench::with_telegram();
    b.policy(|p| p.cpu_temp.for_sec = 0);
    for host in ["rig-01", "rig-02", "rig-03"] {
        b.add(host);
    }
    b.fail("rig-03");
    b.report("rig-01", hot);
    b.report("rig-02", |_| {});
    b.cycle().await;
    b
}

#[tokio::test]
async fn status_counts_the_machines_and_names_those_that_are_silent() {
    let b = mixed_fleet().await;
    let text = b.ask("/status").await;
    assert!(text.contains("Critical"), "{text}");
    assert!(text.contains("2 of 3 machines online"), "{text}");
    assert!(text.contains("1 critical alert\n"), "{text}");
    assert!(text.contains("Not answering: rig-03"), "{text}");
    assert!(text.contains("http://10.0.1.5:8080"), "{text}");
}

#[tokio::test]
async fn all_is_well_only_when_every_machine_answers() {
    let b = Bench::with_telegram();
    assert!(b.ask("/status").await.contains("No machine is monitored"));
    b.add("rig-01");
    let before = b.ask("/status").await;
    assert!(!before.contains("All is well"), "{before}");
    b.report("rig-01", |_| {});
    b.cycle().await;
    assert!(b.ask("/status").await.contains("All is well"));

    b.add("rig-02");
    let text = b.ask("/status").await;
    assert!(!text.contains("All is well"), "{text}");
    assert!(text.contains("Not answering: rig-02"), "{text}");
}

#[tokio::test]
async fn alerts_lists_the_worst_first_with_its_age() {
    let b = Bench::with_telegram();
    b.policy(|p| {
        p.cpu_temp.for_sec = 0;
        p.memory_usage_pct.for_sec = 0;
    });
    b.add("a-rig");
    b.add("b-rig");
    for _ in 0..13 {
        b.clock.advance(10);
        b.report("a-rig", |s| s.memory.usage_pct = 90.0);
        b.report("b-rig", hot);
        b.poll().await;
    }
    let text = b.ask("/alerts").await;
    assert!(
        text.contains("2 active alerts: 1 critical, 1 warning"),
        "{text}"
    );
    let at = |name: &str| text.find(name).unwrap_or_else(|| panic!("{name}: {text}"));
    assert!(at("b-rig") < at("a-rig"), "{text}");
    assert!(text.contains("99 °C"), "{text}");
    assert!(text.contains("Critical · b-rig</b> · 2 min\n"), "{text}");

    let silence = CreateSilenceRequest {
        host: Some("b-rig".into()),
        kind: None,
        duration_minutes: 60,
        reason: "maintenance".into(),
    };
    b.core.create_silence(&silence, "james").unwrap();
    let text = b.ask("/alerts").await;
    assert!(text.contains("1 warning · 1 muted"), "{text}");
    let muted = text.split("Muted (1)").nth(1).unwrap();
    assert!(muted.contains("Critical · b-rig"), "{text}");
    assert!(!text.contains("james"), "{text}");
}

#[tokio::test]
async fn no_alarm_is_not_good_news_while_a_machine_is_silent() {
    let b = Bench::with_telegram();
    b.add("rig-01");
    b.report("rig-01", |_| {});
    b.cycle().await;
    assert!(b.ask("/alerts").await.contains("✅"));
    b.add("rig-02");
    let text = b.ask("/alerts").await;
    assert!(!text.contains("✅"), "{text}");
    assert!(text.contains("No active alerts"), "{text}");
    assert!(text.contains("Not answering: rig-02"), "{text}");
}

#[tokio::test]
async fn nodes_lists_every_machine_and_what_needs_attention_first() {
    let b = mixed_fleet().await;
    // Until it counts as offline.
    for _ in 0..3 {
        b.report("rig-01", hot);
        b.report("rig-02", |_| {});
        b.cycle().await;
    }
    let off = NodeConfigUpsert {
        enabled: false,
        ..node("a-spare")
    };
    b.core.create_node(&off).unwrap();
    b.add("b-new");
    let text = b.ask("/nodes").await;
    assert!(text.contains("2 of 4 machines online"), "{text}");
    let at = |name: &str| text.find(name).unwrap_or_else(|| panic!("{name}: {text}"));
    let order = ["rig-01", "rig-03", "b-new", "rig-02", "a-spare"].map(at);
    assert!(order.is_sorted(), "{text}");
    for part in [
        "<b>Critical (1)</b>\n<b>rig-01</b> · CPU <b>99 °C</b> · GPU 60 °C\n",
        "<b>Offline (1)</b>\n<b>rig-03</b>\n",
        "<b>No reading yet (1)</b>\n<b>b-new</b>\n",
        "<b>Online (1)</b>\n<b>rig-02</b> · CPU 55 °C · GPU 60 °C\n",
        "<b>Disabled (1)</b>\n<b>a-spare</b>\n",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[tokio::test]
async fn nodes_says_why_a_machine_needs_attention() {
    let b = Bench::with_telegram();
    b.policy(|p| p.memory_usage_pct.for_sec = 0);
    b.add("rig-01");
    b.report("rig-01", |_| {});
    b.cycle().await;
    let text = b.ask("/nodes").await;
    assert!(
        text.starts_with("✅ <b>1 of 1 machines online</b>\n\n<b>rig-01</b>"),
        "{text}"
    );
    b.run("rig-01", 10, |s| s.memory.usage_pct = 97.0).await;
    let text = b.ask("/nodes").await;
    assert!(text.contains("GPU 60 °C · memory use\n"), "{text}");
}

#[tokio::test]
async fn nodes_shows_no_old_reading_as_current() {
    let b = mixed_fleet().await;
    b.fail("rig-02");
    b.clock.advance(590);
    b.cycle().await;
    let text = b.ask("/nodes").await;
    let line = text.lines().find(|l| l.contains("rig-02")).unwrap();
    assert!(line.contains("last reading 10 min ago"), "{text}");
    assert!(!line.contains("°C"), "{text}");
}

#[tokio::test]
async fn nodes_without_any_machine_says_so() {
    let b = Bench::with_telegram();
    assert!(b.ask("/nodes").await.contains("No machine is monitored"));
}

#[tokio::test]
async fn host_shows_the_alarms_and_readings_of_one_machine() {
    let b = mixed_fleet().await;
    // Phones start a word with a capital letter.
    let text = b.ask("/host Rig-01").await;
    for part in [
        "🚨 <b>rig-01</b> · Critical",
        "<blockquote>🚨 <b>Critical</b> · 0 s\nCPU temperature: <b>99 °C</b>",
        "CPU: 99 °C · 40% use",
        "Memory: 50% use",
        "GPU 0: 60 °C · 75% use · VRAM 50%",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("reading"), "it is current: {text}");
    assert!(text.contains("?host=rig-01"), "{text}");
}

#[tokio::test]
async fn host_shows_local_disks() {
    let b = Bench::with_telegram();
    b.add("rig-01");
    b.report("rig-01", |s| {
        s.filesystems = filesystems(s.collected_at, vec![filesystem("/data", 81.0)]);
        s.nvme = drives(s.collected_at, vec![drive("nvme0", 45.0)]);
    });
    b.cycle().await;
    let text = b.ask("/host rig-01").await;
    assert!(
        text.contains("<code>/data</code>: 81% full · 190.0 GiB free"),
        "{text}"
    );
    assert!(text.contains("NVMe nvme0: 45 °C"), "{text}");
}

#[tokio::test]
async fn old_readings_are_marked_as_old() {
    let b = mixed_fleet().await;
    b.fail("rig-02");
    b.clock.advance(590);
    b.cycle().await;
    let text = b.ask("/host rig-02").await;
    let old = text.split("<blockquote><b>Last reading · 10 min ago</b>\n");
    let old = old.last().unwrap().split("</blockquote>").next().unwrap();
    assert!(
        old.contains("CPU: 55 °C") && old.contains("GPU 1"),
        "{text}"
    );
    let text = b.ask("/host rig-03").await;
    assert!(text.contains("No reading yet"), "{text}");
    assert!(!text.contains("CPU"), "{text}");
}

#[tokio::test]
async fn an_unknown_or_missing_name_gets_the_list_of_machines() {
    let b = mixed_fleet().await;
    for question in ["/host", "/host rig", "/host <b>"] {
        let text = b.ask(question).await;
        assert!(text.contains("<code>/host rig-02</code>"), "{text}");
        assert_eq!(text.matches("<b>").count(), text.matches("</b>").count());
    }
}

#[tokio::test]
async fn only_the_chat_that_gets_the_alerts_is_answered() {
    let b = mixed_fleet().await;
    let stranger = |private| Incoming {
        chat_id: 4711,
        private,
        text: "/status".into(),
    };
    let answers = b.hear(vec![stranger(true), stranger(false)]).await;
    assert_eq!(answers, Vec::<String>::new());
}

#[tokio::test]
async fn in_a_group_other_bots_and_talk_are_left_alone() {
    let b = mixed_fleet().await;
    for text in ["/status@other_bot", "/weather", "hello", "status", ""] {
        let answers = b.hear(vec![in_group(text)]).await;
        assert_eq!(answers, Vec::<String>::new(), "{text}");
    }
    b.ask("/status@Rigs_Bot").await;
    assert!(b.ask("/host@rigs_bot rig-02").await.contains("rig-02"));
}

#[tokio::test]
async fn someone_who_starts_the_bot_or_mistypes_gets_help() {
    let b = Bench::with_telegram();
    let mistyped = Incoming {
        private: true,
        ..in_group("/alert")
    };
    let help = b.hear(vec![mistyped]).await.join("\n");
    for (name, _) in COMMANDS {
        assert!(help.contains(&format!("/{name}")), "{help}");
    }
    assert_eq!(b.ask("/start").await, help);
    assert_eq!(b.ask("/help@rigs_bot").await, help);
}

#[tokio::test]
async fn the_same_question_sent_several_times_gets_one_answer() {
    let b = mixed_fleet().await;
    let texts = ["/status", "/status", "/host rig-01", "/host rig-02"];
    let answers = b.hear(texts.map(in_group).to_vec()).await;
    assert_eq!(answers.len(), 3);
}

#[tokio::test]
async fn long_answers_are_cut_between_alarms_and_say_so() {
    let b = Bench::with_telegram();
    let names: Vec<String> = (0..60)
        .map(|n| format!("{n:02}<&>{}", "x".repeat(100)))
        .collect();
    for (n, name) in names.iter().enumerate() {
        let entry = NodeConfigUpsert {
            url: format!("http://10.0.2.{n}:9110"),
            ..node(name)
        };
        b.core.create_node(&entry).unwrap();
    }
    for _ in 0..12 {
        b.cycle().await;
    }
    for question in ["/status", "/alerts", "/nodes", "/host"] {
        let text = b.ask(question).await;
        assert!(text.encode_utf16().count() <= 4096, "{question}");
        assert!(text.contains(" more"), "{question}: {text}");
        assert!(text.contains("&lt;&amp;&gt;"), "{question}: {text}");
        assert!(!text.contains("<&>"), "{question}: {text}");
        for tag in ["b", "code", "a", "blockquote"] {
            let open = text.matches(&format!("<{tag}>")).count()
                + text.matches(&format!("<{tag} ")).count();
            let close = text.matches(&format!("</{tag}>")).count();
            assert_eq!(open, close, "{question} <{tag}>: {text}");
        }
    }
}

#[tokio::test]
async fn answers_hold_nothing_that_visitors_may_not_see() {
    let b = mixed_fleet().await;
    for question in [
        "/status",
        "/alerts",
        "/nodes",
        "/host rig-03",
        "/host",
        "/help",
    ] {
        let text = b.ask(question).await;
        assert!(!text.contains(":9110"), "address of a node: {text}");
        assert!(!text.contains("SUPER_SECRET"), "{text}");
    }
}

#[tokio::test]
async fn an_answer_that_cannot_be_sent_is_not_tried_again() {
    let b = mixed_fleet().await;
    *b.notifier.failure.lock().unwrap() = broken("400 Bad Request");
    *b.notifier.inbox.lock().unwrap() = vec![in_group("/status")];
    assert!(b.core.answer_commands().await.is_err());
    *b.notifier.failure.lock().unwrap() = None;
    assert_eq!(b.hear(vec![]).await, Vec::<String>::new());
    assert_eq!(
        *b.notifier.asked_from.lock().unwrap(),
        [None, Some(501)],
        "the message counts as received"
    );
}

#[tokio::test]
async fn alerts_go_out_while_commands_cannot_be_fetched() {
    let b = mixed_fleet().await;
    *b.notifier.deaf.lock().unwrap() = broken("409 Conflict");
    assert!(b.core.answer_commands().await.is_err());
    assert_eq!(b.deliver().await.len(), 1);
    assert!(
        b.core.health().problems.is_empty(),
        "monitoring itself works"
    );
}

/// Telegram makes a command of every word that begins with a slash, except in code.
#[tokio::test]
async fn folders_do_not_become_commands() {
    let b = Bench::with_telegram();
    b.policy(|p| p.disk_used_pct.for_sec = 0);
    b.add("rig-01");
    let bad = |s: &mut NodeSnapshot| {
        let disks = vec![filesystem("/", 40.0), filesystem("/data", 99.0)];
        s.filesystems = filesystems(s.collected_at, disks);
        let mut error = sensor_error("read_error");
        error.message = "/home: Input/output error".into();
        s.sensor_errors = vec![error];
    };
    b.run("rig-01", 100, bad).await;
    let mut texts = b.deliver().await;
    for question in ["/status", "/alerts", "/nodes", "/host rig-01"] {
        texts.push(b.ask(question).await);
    }
    for text in texts {
        let outside: String = text
            .split("<code>")
            .map(|part| part.split_once("</code>").map_or(part, |(_, rest)| rest))
            .collect();
        for word in ["/data", "/home"] {
            assert!(!outside.contains(word), "{word}: {text}");
        }
    }
}

/// The next request tells Telegram that they arrived, so it must not wait.
#[tokio::test]
async fn messages_are_reported_even_if_none_gets_an_answer() {
    let b = Bench::with_telegram();
    *b.notifier.inbox.lock().unwrap() = vec![in_group("hello")];
    assert_eq!(b.core.answer_commands().await, Ok(Heard::Messages));
}

#[tokio::test]
async fn nothing_is_fetched_while_telegram_is_off() {
    let b = Bench::with_telegram();
    b.enable_telegram(false);
    assert_eq!(b.core.answer_commands().await, Ok(Heard::Off));
    assert_eq!(b.notifier.asked_from.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn another_bot_starts_with_its_own_first_message() {
    let b = Bench::with_telegram();
    assert_eq!(b.core.answer_commands().await, Ok(Heard::Nothing));
    b.core.answer_commands().await.unwrap();
    let other = TelegramSettingsUpdate {
        enabled: true,
        bot_token: Some("111:OTHER".into()),
        clear_bot_token: false,
        chat_id: GROUP.to_string(),
        send_resolved: true,
        dashboard_url: String::new(),
    };
    b.core.update_telegram(&other).unwrap();
    b.core.answer_commands().await.unwrap();
    assert_eq!(
        *b.notifier.asked_from.lock().unwrap(),
        [None, Some(500), None]
    );
}

#[tokio::test]
async fn a_fetch_that_was_broken_off_does_not_bring_old_questions_back() {
    let b = mixed_fleet().await;
    b.ask("/status").await;
    *b.notifier.hangs.lock().unwrap() = true;
    let waited = tokio::time::timeout(Duration::from_millis(20), b.core.answer_commands()).await;
    assert!(waited.is_err());
    *b.notifier.hangs.lock().unwrap() = false;
    b.hear(vec![]).await;
    assert_eq!(
        *b.notifier.asked_from.lock().unwrap(),
        [None, Some(501), Some(501)]
    );
}

/// People copy this list from the documentation into Telegram.
#[test]
fn the_documented_command_list_is_the_real_one() {
    let list: String = COMMANDS
        .iter()
        .map(|(name, what)| format!("{name} - {what}\n"))
        .collect();
    let block = format!("```text\n{list}```");
    for (file, text) in [
        ("README.md", include_str!("../../../../README.md")),
        ("ALERTS.md", include_str!("../../../../docs/ALERTS.md")),
    ] {
        assert!(text.contains(&block), "{file} must contain:\n{block}");
    }
    for (name, what) in COMMANDS {
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        assert!(name.chars().all(plain) && name.len() <= 32, "{name}");
        assert!((3..=256).contains(&what.len()), "{what}");
    }
}

// ---------- The real connection, against a stand-in for Telegram ----------

type Requests = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

/// Answers every method with `status` and `answer`, and keeps what was asked.
async fn stand_in(status: StatusCode, answer: serde_json::Value) -> (TelegramNotifier, Requests) {
    let seen = Requests::default();
    let app = Router::new()
        .fallback(
            async move |State(seen): State<Requests>, uri: axum::http::Uri, body: String| {
                let body = serde_json::from_str(&body).unwrap_or_default();
                seen.lock().unwrap().push((uri.path().into(), body));
                (status, axum::Json(answer))
            },
        )
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    (TelegramNotifier::new(&format!("http://{addr}")), seen)
}

fn runtime() -> TelegramRuntimeConfig {
    Bench::with_telegram()
        .core
        .storage
        .get_telegram_runtime()
        .unwrap()
}

#[tokio::test]
async fn messages_are_read_and_odd_ones_do_not_block_the_rest() {
    let answer = serde_json::json!({ "ok": true, "result": [
        { "update_id": 7, "message": { "chat": { "id": 42, "type": "private" }, "text": "/status" } },
        { "update_id": 8, "message": { "chat": { "id": GROUP, "type": "supergroup" }, "photo": [] } },
        { "update_id": 9, "message": { "chat": "unexpected" } },
        { "update_id": 10, "something_new": {} },
        { "update_id": 11, "message": { "chat": { "id": GROUP, "type": "supergroup" }, "text": "/alerts" } },
    ]});
    let (telegram, seen) = stand_in(StatusCode::OK, answer).await;
    let inbox = telegram.receive(&runtime(), Some(7)).await.unwrap();
    let expected = [
        Incoming {
            chat_id: 42,
            private: true,
            text: "/status".into(),
        },
        in_group("/alerts"),
    ];
    assert_eq!(inbox.messages, expected);
    assert_eq!(inbox.next, Some(12));

    let (path, body) = seen.lock().unwrap().remove(0);
    assert!(path.ends_with("/getUpdates"), "{path}");
    assert_eq!(body["offset"], 7);
    assert_eq!(body["allowed_updates"], serde_json::json!(["message"]));
    assert!(body["timeout"].as_u64().unwrap() >= 10, "it waits: {body}");
}

#[tokio::test]
async fn no_message_keeps_the_place() {
    let (telegram, seen) = stand_in(
        StatusCode::OK,
        serde_json::json!({ "ok": true, "result": [] }),
    )
    .await;
    let inbox = telegram.receive(&runtime(), Some(12)).await.unwrap();
    assert_eq!(inbox.next, Some(12));
    telegram.receive(&runtime(), None).await.unwrap();
    assert_eq!(seen.lock().unwrap()[1].1.get("offset"), None);
}

#[tokio::test]
async fn the_name_of_the_bot_is_read() {
    let answer = serde_json::json!({ "ok": true, "result": { "username": "rigs_bot" } });
    let (telegram, _) = stand_in(StatusCode::OK, answer).await;
    assert_eq!(telegram.username(&runtime()).await.unwrap(), "rigs_bot");
}

#[tokio::test]
async fn a_refused_fetch_says_why_without_the_token() {
    let answer = serde_json::json!({
        "ok": false,
        "description": format!("Conflict: terminated by other getUpdates request {TOKEN}"),
        "parameters": { "retry_after": 5 }
    });
    let (telegram, _) = stand_in(StatusCode::CONFLICT, answer).await;
    let e = telegram.receive(&runtime(), None).await.unwrap_err();
    assert!(e.message.contains("other getUpdates"), "{}", e.message);
    assert!(!e.message.contains("SUPER_SECRET"), "{}", e.message);
    assert_eq!(e.retry_after, Some(Duration::from_secs(5)));
}
