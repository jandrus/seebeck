//! How an alarm reads in Telegram: the part, its reading and the limit first, because a
//! locked phone shows little more than two lines.
//!
//! The rules write one sentence for every reader. It repeats the machine and buries the
//! reading, so the text is put together from the fields of the alarm instead. Details that
//! only the sentence holds are cut out of it, and one that cannot be taken apart is shown
//! whole.

use seebeck_protocol::{AlertConditionKind as Kind, AlertSeverity, AnomalyItem};

use crate::notify::shortened;
use crate::rules::{IF_ON_PURPOSE, SENSOR_ERROR_METRIC};

/// Keeps a number and its unit on one line.
pub const NBSP: char = '\u{a0}';

pub struct Wording {
    lines: Vec<String>,
    /// What the machine or the driver said.
    error: Option<String>,
}

impl Wording {
    /// With the error in a box of its own.
    pub fn boxed(self) -> String {
        let error = self.error.map(|e| format!("<blockquote>{e}</blockquote>"));
        joined(self.lines, error)
    }

    /// For a text that is in a box already, because Telegram does not nest them.
    pub fn plain(self) -> String {
        joined(self.lines, self.error)
    }
}

fn joined(mut lines: Vec<String>, error: Option<String>) -> String {
    lines.extend(error);
    lines.join("\n")
}

/// What is wrong, or what was wrong if it is `over`.
pub fn alarm(a: &AnomalyItem, over: bool) -> Wording {
    let (lines, error) = facts(a, over).unwrap_or_else(|| {
        let was = if over { "It was: " } else { "" };
        (vec![format!("{was}{}", text(&a.message))], None)
    });
    Wording { lines, error }
}

fn facts(a: &AnomalyItem, over: bool) -> Option<(Vec<String>, Option<String>)> {
    let device = a.device.as_deref();
    let (name, model) = device.map_or(("", None), split_model);
    let model = model.map(text);
    let cpu = || device.map(text);
    let disk = || device.map(|path| format!("Disk <code>{}</code>", escape_html(path)));
    let is = if over { "was" } else { "is" };
    // "GPU 1 missing" now, and "GPU 1 was missing" later.
    let was = if over { " was" } else { "" };
    let hint = (!over && a.message.ends_with(IF_ON_PURPOSE)).then(|| IF_ON_PURPOSE.to_string());

    let level = |what: String, unit: &str| -> Option<String> {
        let limit = format!("limit{NBSP}{}{unit}", number(a.threshold?));
        let value = format!("{}{unit}", number(a.value?));
        Some(reading(&what, &value, &limit, over))
    };
    let idle = |what: String| -> Option<String> {
        let limit = format!("idle below{NBSP}{}%", number(a.threshold?));
        let value = format!("{}%", number(a.value?));
        Some(reading(&what, &value, &limit, over))
    };
    let celsius = format!("{NBSP}°C");
    let (line, more) = match a.kind {
        Kind::CpuTemp => (level("CPU temperature".into(), &celsius)?, vec![cpu()]),
        Kind::CpuUsage => (level("CPU use".into(), "%")?, vec![cpu()]),
        Kind::CpuUsageIdle => (idle("CPU use".into())?, vec![cpu()]),
        Kind::MemoryUsage => (level("Memory use".into(), "%")?, vec![]),
        Kind::GpuTemp => (
            level(format!("{} temperature", text(name)), &celsius)?,
            vec![model],
        ),
        Kind::GpuHotspotTemp => (
            level(format!("{} hotspot", text(name)), &celsius)?,
            vec![model],
        ),
        Kind::GpuUsageHigh => (level(format!("{} use", text(name)), "%")?, vec![model]),
        Kind::GpuVramUsage => (level(format!("{} VRAM use", text(name)), "%")?, vec![model]),
        Kind::GpuUsageIdle => (idle(format!("{} use", text(name)))?, vec![model]),
        Kind::NvmeTemp => (
            level(format!("NVMe {} temperature", text(name)), &celsius)?,
            vec![model],
        ),
        Kind::DiskSpace => {
            let start = format!("Disk {} on {} has ", device?, a.host);
            let (space, _) = a.message.strip_prefix(&start)?.split_once(" and is ")?;
            let space = space
                .replace(" GiB", &format!("{NBSP}GiB"))
                .replace(" MiB", &format!("{NBSP}MiB"))
                .replace(" TiB", &format!("{NBSP}TiB"));
            let value = format!("{}% full", number(a.value?));
            let limit = format!("limit{NBSP}{}%", number(a.threshold?));
            (
                reading(&disk()?, &value, &limit, over),
                vec![Some(escape_html(&space))],
            )
        }
        Kind::DiskInodes => {
            let value = format!("{}% used", number(a.value?));
            let limit = format!("limit{NBSP}{}%", number(a.threshold?));
            let what = format!("{} inodes", disk()?);
            let line = match over {
                true => format!("{what} were {value} ({limit})"),
                false => reading(&what, &value, &limit, false),
            };
            (line, vec![])
        }
        Kind::DiskNotMounted => (format!("{} {is} not mounted", disk()?), vec![hint]),
        Kind::HardwareDropped => match a.metric.as_str() {
            "gpu.present" => {
                let id = a.device_id.as_deref();
                let id = id.map(|id| format!("<code>{}</code>", escape_html(id)));
                (
                    format!("GPU{was} missing: {}", text(device?)),
                    vec![id, hint],
                )
            }
            "nvme.present" => (
                format!("NVMe drive{was} missing: {}", text(name)),
                vec![model, hint],
            ),
            "cpu.temp_c" => (
                format!("CPU temperature sensor{was} missing"),
                vec![cpu(), hint],
            ),
            _ => return None,
        },
        Kind::StaleTelemetry => {
            let limit = number(a.threshold?);
            let value = number(a.value?);
            let line = match a.metric.as_str() {
                "telemetry.age_sec" if over => {
                    format!("Sent no new readings for {value}{NBSP}s (limit{NBSP}{limit}{NBSP}s)")
                }
                "telemetry.age_sec" => {
                    format!("No new readings for <b>{value}{NBSP}s</b> (limit{NBSP}{limit}{NBSP}s)")
                }
                "scrape.latency_ms" => reading(
                    "Time to answer",
                    &format!("{value}{NBSP}ms"),
                    &format!("limit{NBSP}{limit}{NBSP}ms"),
                    over,
                ),
                _ => return None,
            };
            (line, vec![])
        }
        Kind::ClockSkew => {
            let skew = a.value?;
            let direction = if skew > 0.0 { "ahead" } else { "behind" };
            let value = format!("{}{NBSP}s {direction}", number(skew.abs()));
            let limit = format!("limit{NBSP}{}{NBSP}s", number(a.threshold?));
            (reading("Clock", &value, &limit, over), vec![])
        }
        Kind::HostOffline => {
            let start = format!("Host {} is offline (", a.host);
            let (count, error) = a
                .message
                .strip_prefix(&start)?
                .split_once(" consecutive failures): ")?;
            let state = if over { "Was offline" } else { "Offline" };
            let line = format!("{state} · {} consecutive failures", escape_html(count));
            return Some((vec![line], Some(text(error))));
        }
        Kind::SensorError => {
            let code = a.metric.strip_prefix(SENSOR_ERROR_METRIC)?;
            let (_, error) = a.message.split_once(&format!("[{code}]: "))?;
            let what = if over {
                "Had a sensor error"
            } else {
                "Sensor error"
            };
            let line = format!("{what} · {}", text(device?));
            return Some((vec![line], Some(text(&format!("{error} ({code})")))));
        }
    };
    let lines = std::iter::once(line).chain(more.into_iter().flatten());
    Some((lines.collect(), None))
}

/// A reading that is too high stands out. One that is over does not.
fn reading(what: &str, value: &str, limit: &str, over: bool) -> String {
    match over {
        true => format!("{what} was {value} ({limit})"),
        false => format!("{what}: <b>{value}</b> ({limit})"),
    }
}

/// `GPU 1 (Model)` becomes `GPU 1` and `Model`.
fn split_model(device: &str) -> (&str, Option<&str>) {
    match device.strip_suffix(')').and_then(|d| d.split_once(" (")) {
        Some((name, model)) => (name, Some(model)),
        None => (device, None),
    }
}

/// One decimal, unless it is zero.
fn number(value: f64) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map(Into::into).unwrap_or(text)
}

pub fn severity_word(severity: AlertSeverity) -> &'static str {
    match severity {
        AlertSeverity::Critical => "Critical",
        AlertSeverity::Warning => "Warning",
    }
}

/// The same rough form as on the web page.
pub fn duration(sec: u64) -> String {
    let rounded = |unit: u64| (sec + unit / 2) / unit;
    match sec {
        0..90 => format!("{sec}{NBSP}s"),
        90..5400 => format!("{}{NBSP}min", rounded(60)),
        5400..129_600 => format!("{}{NBSP}h", rounded(3600)),
        _ => format!("{}{NBSP}days", rounded(86_400)),
    }
}

/// Text from elsewhere, not too long. Telegram makes a command of every word that begins
/// with a slash, except in code, so folders are set as code.
pub fn text(s: &str) -> String {
    let words = shortened(s);
    let words = words.split(' ').map(|word| match word.starts_with('/') {
        true => format!("<code>{}</code>", escape_html(word)),
        false => escape_html(word),
    });
    words.collect::<Vec<_>>().join(" ")
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
