//! What Telegram messages say about each kind of alarm, made by the real rules.

use super::delivery::queued;
use super::disks::{drive, drives, filesystem, filesystems};
use super::*;
use crate::storage::alerts::NotificationKind;
use crate::telegram::batches;

fn good(s: &mut NodeSnapshot) {
    let disks = vec![filesystem("/", 40.0), filesystem("/data", 40.0)];
    s.filesystems = filesystems(s.collected_at, disks);
    s.nvme = drives(s.collected_at, vec![drive("nvme0", 45.0)]);
}

fn disk(s: &mut NodeSnapshot) -> &mut Filesystem {
    &mut s.filesystems.as_mut().unwrap().items[1]
}

/// The first message that a change of a healthy machine causes, and the one when it is over.
async fn told(change: impl Fn(&mut NodeSnapshot)) -> (String, String) {
    let b = Bench::with_telegram();
    b.policy(|p| {
        for level in [
            &mut p.cpu_temp,
            &mut p.gpu_temp,
            &mut p.gpu_hotspot_temp,
            &mut p.cpu_usage_pct,
            &mut p.memory_usage_pct,
            &mut p.gpu_usage_high_pct,
            &mut p.gpu_vram_pct,
            &mut p.nvme_temp,
            &mut p.disk_used_pct,
            &mut p.disk_inodes_pct,
        ] {
            level.enabled = true;
            level.for_sec = 0;
        }
        p.gpu_usage_idle_enabled = true;
        p.gpu_usage_idle_for_sec = 0;
        p.cpu_usage_idle.enabled = true;
        p.cpu_usage_idle.for_sec = 0;
        p.high_latency_ms = 100;
    });
    b.add("atlas");
    b.run("atlas", 10, good).await;
    b.run("atlas", 180, |s| {
        good(s);
        change(s);
    })
    .await;
    let sentence = b.firing()[0].message.clone();
    let start = b.deliver().await.remove(0).replace('\u{a0}', " ");
    assert!(!start.contains(&sentence), "not put together: {start}");
    b.run("atlas", 180, good).await;
    let end = b.deliver().await.remove(0).replace('\u{a0}', " ");
    (start, end)
}

#[tokio::test]
async fn measured_alarms_name_the_part_the_reading_and_the_limit() {
    type Case = (fn(&mut NodeSnapshot), &'static str, &'static str);
    let cases: [Case; 11] = [
        (
            |s| s.cpu.temp_c = Some(99.0),
            "🚨 <b>Critical · atlas</b>\nCPU temperature: <b>99 °C</b> (limit 90 °C)\nAMD Ryzen 9 7950X\nSince",
            "✅ <b>Resolved · atlas</b>\nCPU temperature was 99 °C (limit 90 °C)\nAMD Ryzen 9 7950X\nWas critical · lasted 3 min\n",
        ),
        (
            |s| s.gpus[0].temp_c = Some(82.5),
            "⚠️ <b>Warning · atlas</b>\nGPU 0 temperature: <b>82.5 °C</b> (limit 80 °C)\nCard 0\nSince",
            "GPU 0 temperature was 82.5 °C (limit 80 °C)\nCard 0\nWas warning",
        ),
        (
            |s| s.gpus[0].hotspot_temp_c = Some(107.0),
            "GPU 0 hotspot: <b>107 °C</b> (limit 105 °C)\nCard 0\n",
            "GPU 0 hotspot was 107 °C",
        ),
        (
            |s| s.cpu.usage_pct = Some(99.0),
            "CPU use: <b>99%</b> (limit 98%)",
            "CPU use was 99%",
        ),
        (
            |s| s.cpu.usage_pct = Some(2.0),
            "⚠️ <b>Warning · atlas</b>\nCPU use: <b>2%</b> (idle below 5%)\nAMD Ryzen 9 7950X\nSince",
            "CPU use was 2% (idle below 5%)\nAMD Ryzen 9 7950X\nWas warning",
        ),
        (
            |s| s.memory.usage_pct = 97.0,
            "Memory use: <b>97%</b> (limit 95%)\nSince",
            "Memory use was 97%",
        ),
        (
            |s| s.gpus[1].vram_pct = Some(99.0),
            "GPU 1 VRAM use: <b>99%</b> (limit 98%)\nCard 1\n",
            "GPU 1 VRAM use was 99%",
        ),
        (
            |s| s.gpus[1].util_pct = Some(2.0),
            "GPU 1 use: <b>2%</b> (idle below 5%)\nCard 1\n",
            "GPU 1 use was 2% (idle below 5%)",
        ),
        (
            |s| *disk(s) = filesystem("/data", 99.0),
            "Disk <code>/data</code>: <b>99% full</b> (limit 98%)\n10.0 GiB free of 1000.0 GiB\nSince",
            "Disk <code>/data</code> was 99% full (limit 98%)\n10.0 GiB free of 1000.0 GiB\n",
        ),
        (
            |s| disk(s).inodes_used_pct = Some(99.0),
            "Disk <code>/data</code> inodes: <b>99% used</b> (limit ",
            "Disk <code>/data</code> inodes were 99% used",
        ),
        (
            |s| s.nvme.as_mut().unwrap().items[0].temp_c = Some(90.0),
            "NVMe nvme0 temperature: <b>90 °C</b> (limit ",
            "NVMe nvme0 temperature was 90 °C",
        ),
    ];
    for (change, start, end) in cases {
        let (started, ended) = told(change).await;
        assert!(started.contains(start), "{start}\n---\n{started}");
        assert!(ended.contains(end), "{end}\n---\n{ended}");
        assert!(!ended.contains(": <b>"), "it is over: {ended}");
    }
}

#[tokio::test]
async fn alarms_without_a_measurement_say_what_is_wrong_and_what_to_do() {
    type Case = (fn(&mut NodeSnapshot), &'static str, &'static str);
    const HINT: &str = "If it was removed on purpose, choose Accept hardware";
    let cases: [Case; 6] = [
        (
            |s| s.filesystems.as_mut().unwrap().items.truncate(1),
            "Disk <code>/data</code> is not mounted\nIf it was removed on purpose, choose Accept hardware",
            "Disk <code>/data</code> was not mounted\n",
        ),
        (
            |s| s.nvme.as_mut().unwrap().items.clear(),
            "🚨 <b>Critical · atlas</b>\nNVMe drive missing: nvme0\nFast SSD\nIf it was",
            "NVMe drive was missing: nvme0\n",
        ),
        (
            |s| s.gpus.truncate(1),
            "GPU missing: Card 1\n<code>GPU-1</code>\nIf it was",
            "GPU was missing: Card 1\n",
        ),
        (
            |s| s.cpu.temp_c = None,
            "CPU temperature sensor missing\nAMD Ryzen 9 7950X\n",
            "CPU temperature sensor was missing\n",
        ),
        (
            |s| s.sensor_errors = vec![sensor_error("nvml_init_failed")],
            "🚨 <b>Critical · atlas</b>\nSensor error · nvidia\n<blockquote>driver crashed (nvml_init_failed)</blockquote>\nSince",
            "Had a sensor error · nvidia\n<blockquote>driver crashed (nvml_init_failed)</blockquote>\n",
        ),
        (
            |s| s.collected_at += SignedDuration::from_secs(500),
            "Clock: <b>500 s ahead</b> (limit ",
            "Clock was 500 s ahead",
        ),
    ];
    for (change, start, end) in cases {
        let (started, ended) = told(change).await;
        assert!(started.contains(start), "{start}\n---\n{started}");
        assert!(ended.contains(end), "{end}\n---\n{ended}");
        assert!(!ended.contains(HINT), "nothing left to do: {ended}");
    }
}

#[tokio::test]
async fn a_silent_machine_shows_the_error_apart() {
    let b = Bench::with_telegram();
    b.add("atlas");
    b.run("atlas", 10, good).await;
    b.fail("atlas");
    for _ in 0..10 {
        b.cycle().await;
    }
    let text = b.deliver().await.remove(0);
    let expected = "🔴 <b>Critical · atlas</b>\nOffline · 3 consecutive failures\n\
                    <blockquote>Connection refused (os error 111)</blockquote>\nSince ";
    assert!(text.starts_with(expected), "{text}");
    b.run("atlas", 10, good).await;
    let text = b.deliver().await.remove(0);
    assert!(text.contains("\nWas offline · "), "{text}");
}

#[tokio::test]
async fn old_samples_and_slow_answers_are_told() {
    let b = Bench::with_telegram();
    b.policy(|p| p.high_latency_ms = 5);
    b.add("atlas");
    b.run("atlas", 60, good).await;
    let text = b.deliver().await.remove(0).replace('\u{a0}', " ");
    assert!(
        text.contains("Time to answer: <b>12 ms</b> (limit 5 ms)"),
        "{text}"
    );

    let b = Bench::with_telegram();
    b.add("atlas");
    b.run("atlas", 10, good).await;
    for _ in 0..12 {
        b.cycle().await;
    }
    let text = b.deliver().await.remove(0).replace('\u{a0}', " ");
    assert!(text.contains("No new readings for <b>"), "{text}");
}

#[tokio::test]
async fn what_happened_is_in_the_first_words() {
    let b = Bench::with_telegram();
    b.policy(|p| {
        p.cpu_temp.for_sec = 0;
        p.renotify_interval_min = 60;
    });
    b.add("atlas");
    let at = |t: f64| move |s: &mut NodeSnapshot| s.cpu.temp_c = Some(t);
    let mut first = Vec::new();
    for (secs, temperature) in [(10, 86.0), (10, 99.0), (3610, 99.0), (60, 40.0)] {
        b.run("atlas", secs, at(temperature)).await;
        first.push(b.deliver().await.remove(0));
    }
    let heads = [
        "⚠️ <b>Warning · atlas</b>",
        "🚨 <b>Now critical · atlas</b>",
        "🚨 <b>Still critical · atlas</b>",
        "✅ <b>Resolved · atlas</b>",
    ];
    for (text, head) in first.iter().zip(heads) {
        assert!(text.starts_with(head), "{head}: {text}");
    }
    let reminder = first[2].replace('\u{a0}', " ");
    assert!(
        reminder.contains("\nFor 60 min · since 22 Dec "),
        "{reminder}"
    );
}

#[tokio::test]
async fn an_alarm_without_new_readings_says_so() {
    let b = Bench::with_telegram();
    b.policy(|p| {
        p.cpu_temp.for_sec = 0;
        p.renotify_interval_min = 5;
    });
    b.add("atlas");
    b.run("atlas", 10, |s| s.cpu.temp_c = Some(99.0)).await;
    b.deliver().await;
    b.fail("atlas");
    for _ in 0..40 {
        b.cycle().await;
    }
    let text = b.deliver().await.join("\n");
    assert!(text.contains("CPU temperature: "), "{text}");
    assert!(text.contains("\nNo new readings since "), "{text}");
}

/// Texts from an older version, or that a later one words differently.
#[test]
fn a_sentence_that_cannot_be_taken_apart_is_shown_whole() {
    let mut n = queued(1, "Disk /srv/a&b is odd");
    n.event.kind = AlertConditionKind::DiskSpace;
    let url = "http://10.0.1.5:8080";
    let text = &batches(std::slice::from_ref(&n), url)[0].message;
    assert!(
        text.contains("\nDisk <code>/srv/a&amp;b</code> is odd\n"),
        "{text}"
    );
    n.kind = NotificationKind::Resolved;
    let text = &batches(&[n], url)[0].message;
    assert!(text.contains("\nIt was: Disk <code>"), "{text}");
}

#[test]
fn several_alarms_begin_with_their_number() {
    let head = |hosts: &[&str], over: usize| {
        let mut queue: Vec<_> = hosts.iter().map(|_| queued(1, "x")).collect();
        for (i, (n, host)) in queue.iter_mut().zip(hosts).enumerate() {
            n.event.host = (*host).into();
            if i < over {
                n.kind = NotificationKind::Resolved;
            }
        }
        let message = batches(&queue, "http://10.0.1.5:8080").remove(0).message;
        let last = message.lines().last().unwrap().to_string();
        (message.lines().next().unwrap().to_string(), last)
    };
    let (first, last) = head(&["a", "b", "c"], 0);
    assert_eq!(first, "🚨 <b>3 alerts</b>");
    assert_eq!(last, "<a href=\"http://10.0.1.5:8080/\">Open Seebeck</a>");
    assert_eq!(
        head(&["a", "b", "c"], 1).0,
        "🚨 <b>2 alerts, 1 resolved</b>"
    );
    let (first, last) = head(&["a", "a"], 2);
    assert_eq!(first, "✅ <b>2 alerts resolved · a</b>");
    assert!(last.contains("?host=a"), "{last}");
}

#[tokio::test]
async fn alarms_that_end_together_name_the_machine_once() {
    let b = Bench::with_telegram();
    b.policy(|p| {
        p.cpu_temp.for_sec = 0;
        p.memory_usage_pct.for_sec = 0;
    });
    b.add("atlas");
    let bad = |s: &mut NodeSnapshot| {
        s.cpu.temp_c = Some(99.0);
        s.memory.usage_pct = 97.0;
    };
    b.run("atlas", 10, bad).await;
    b.deliver().await;
    b.run("atlas", 180, |_| {}).await;
    let text = b.deliver().await.concat();
    let start = "✅ <b>2 alerts resolved · atlas</b>\n\nCPU temperature was";
    assert!(text.starts_with(start), "{text}");
    assert_eq!(text.matches("atlas</b>").count(), 1, "{text}");
}

#[test]
fn a_day_is_named_once() {
    let at = |t: &str| t.parse().unwrap();
    let span = |a, b| crate::notify::span(at(a), at(b), jiff::tz::TimeZone::UTC);
    assert_eq!(
        span("2026-12-22T05:02:00Z", "2026-12-22T06:20:00Z"),
        "22 Dec 05:02 – 06:20"
    );
    assert_eq!(
        span("2026-12-22T23:50:00Z", "2026-12-23T00:10:00Z"),
        "22 Dec 23:50 – 23 Dec 00:10"
    );
}

/// Otherwise a phone breaks the line in the middle of them.
#[tokio::test]
async fn a_limit_stays_on_one_line() {
    let b = Bench::with_telegram();
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.add("atlas");
    b.run("atlas", 10, |s| s.cpu.temp_c = Some(99.0)).await;
    let text = b.deliver().await.concat();
    assert!(text.contains("(limit\u{a0}90\u{a0}°C)"), "{text}");
}
