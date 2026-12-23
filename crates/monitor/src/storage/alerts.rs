use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use seebeck_protocol::{
    AlertConditionKind, AlertEvent, AlertResolution, AlertSeverity, AlertState,
    CreateSilenceRequest, SilenceRecord, parse_name,
};
use std::collections::HashMap;

use super::nodes::node_id_by_name;
use super::{Result, Storage, StorageError, name_of, opt_dt, parse_dt};

/// An open incident with what the alert engine needs to know about it.
#[derive(Debug, Clone)]
pub struct FiringAlert {
    pub event: AlertEvent,
    pub node_id: i64,
    /// The GPU this incident belongs to.
    pub device_id: Option<String>,
    pub announced: Announcements,
}

/// What each channel was told about an incident. A channel that was not told is absent.
pub type Announcements = HashMap<Channel, Announced>;

#[derive(Debug, Clone, Copy)]
pub struct Announced {
    /// Highest severity a notification was queued for.
    pub severity: AlertSeverity,
    pub at: DateTime<Utc>,
}

/// What a rule found, ready to be written to an incident.
#[derive(Debug, Clone)]
pub struct AlertDetails {
    pub severity: AlertSeverity,
    pub device: Option<String>,
    pub metric: String,
    pub value: Option<f64>,
    pub threshold: Option<f64>,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct ActiveSilence {
    pub node_id: Option<i64>,
    pub record: SilenceRecord,
}

impl ActiveSilence {
    pub fn covers(&self, node_id: i64, kind: AlertConditionKind) -> bool {
        self.node_id.is_none_or(|n| n == node_id) && self.record.kind.is_none_or(|k| k == kind)
    }
}

/// A way notifications reach people. Each has its own queue and is told about every
/// incident on its own, so trouble with one does not hold up or silence the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Telegram,
    Email,
}

impl Channel {
    pub const ALL: [Self; 2] = [Self::Telegram, Self::Email];

    pub fn label(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Email => "Email",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    Fired,
    Escalated,
    Reminder,
    Resolved,
}

#[derive(Debug, Clone)]
pub struct QueuedNotification {
    pub id: i64,
    pub kind: NotificationKind,
    pub event: AlertEvent,
}

/// State of the delivery queue, for health reporting.
#[derive(Debug, Clone, Default)]
pub struct QueueState {
    pub pending: usize,
    pub oldest: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

const EVENT_COLUMNS: &str = "a.id, a.fingerprint, n.name, a.device, a.kind, a.severity, a.state,
    a.metric, a.value, a.threshold, a.message, a.started_at, a.last_seen_at, a.resolved_at,
    a.resolution, a.no_data, a.silenced";
const FROM_ALERTS: &str = "FROM alerts a JOIN nodes n ON n.id = a.node_id";

pub fn firing(conn: &Connection) -> Result<Vec<FiringAlert>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLUMNS}, a.node_id, a.device_id
         {FROM_ALERTS} WHERE a.state = 'firing' ORDER BY a.id"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(FiringAlert {
            event: map_event(r)?,
            node_id: r.get(17)?,
            device_id: r.get(18)?,
            announced: Announcements::new(),
        })
    })?;
    let mut alerts: Vec<FiringAlert> = rows.collect::<rusqlite::Result<_>>()?;
    let mut announced = announcements(conn)?;
    for alert in &mut alerts {
        alert.announced = announced.remove(&alert.event.id).unwrap_or_default();
    }
    Ok(alerts)
}

/// What was announced about each open incident, by alert id.
fn announcements(conn: &Connection) -> Result<HashMap<i64, Announcements>> {
    let mut stmt = conn.prepare(
        "SELECT p.alert_id, p.channel, p.severity, p.notified_at
         FROM announcements p JOIN alerts a ON a.id = p.alert_id WHERE a.state = 'firing'",
    )?;
    let mut rows = stmt.query([])?;
    let mut out: HashMap<i64, Announcements> = HashMap::new();
    while let Some(r) = rows.next()? {
        let channel = parse_name(&r.get::<_, String>(1)?).map_err(StorageError::Validation)?;
        let announced = Announced {
            severity: severity(&r.get::<_, String>(2)?),
            at: parse_dt(&r.get::<_, String>(3)?),
        };
        out.entry(r.get(0)?).or_default().insert(channel, announced);
    }
    Ok(out)
}

pub fn event_by_id(conn: &Connection, id: i64) -> Result<AlertEvent> {
    Ok(conn.query_row(
        &format!("SELECT {EVENT_COLUMNS} {FROM_ALERTS} WHERE a.id = ?1"),
        params![id],
        map_event,
    )?)
}

pub fn open_incident(
    conn: &Connection,
    node_id: i64,
    fingerprint: &str,
    kind: AlertConditionKind,
    device_id: Option<&str>,
    d: &AlertDetails,
    now: DateTime<Utc>,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO alerts (node_id, fingerprint, kind, device_id, severity, device, metric,
                             value, threshold, message, state, started_at, last_seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'firing', ?11, ?11)",
        params![
            node_id,
            fingerprint,
            kind.as_str(),
            device_id,
            name_of(d.severity),
            d.device,
            d.metric,
            d.value,
            d.threshold,
            d.message,
            now.to_rfc3339()
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Records a fresh reading that confirms an open incident.
pub fn confirm_incident(
    conn: &Connection,
    id: i64,
    d: &AlertDetails,
    now: DateTime<Utc>,
) -> Result<()> {
    conn.execute(
        "UPDATE alerts SET severity = ?1, device = ?2, metric = ?3, value = ?4, threshold = ?5,
                           message = ?6, last_seen_at = ?7
         WHERE id = ?8",
        params![
            name_of(d.severity),
            d.device,
            d.metric,
            d.value,
            d.threshold,
            d.message,
            now.to_rfc3339(),
            id
        ],
    )?;
    Ok(())
}

pub fn set_flags(conn: &Connection, id: i64, no_data: bool, silenced: bool) -> Result<()> {
    conn.execute(
        "UPDATE alerts SET no_data = ?1, silenced = ?2 WHERE id = ?3",
        params![no_data, silenced, id],
    )?;
    Ok(())
}

pub fn close_incident(
    conn: &Connection,
    id: i64,
    resolution: AlertResolution,
    now: DateTime<Utc>,
) -> Result<()> {
    conn.execute(
        "UPDATE alerts SET state = 'resolved', resolved_at = ?1, resolution = ?2, no_data = 0
         WHERE id = ?3 AND state = 'firing'",
        params![now.to_rfc3339(), name_of(resolution), id],
    )?;
    Ok(())
}

// ---------- Notification queue ----------

/// Queues a notification and remembers that this severity was announced.
pub fn queue_notification(
    conn: &Connection,
    channel: Channel,
    kind: NotificationKind,
    event: &AlertEvent,
    now: DateTime<Utc>,
) -> Result<()> {
    let now = now.to_rfc3339();
    conn.execute(
        "INSERT INTO notifications (alert_id, channel, kind, event_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            event.id,
            name_of(channel),
            name_of(kind),
            serde_json::to_string(event)?,
            now
        ],
    )?;
    if kind != NotificationKind::Resolved {
        // MIN prefers 'critical' to 'warning'.
        conn.execute(
            "INSERT INTO announcements (alert_id, channel, severity, notified_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT DO UPDATE SET severity = MIN(severity, excluded.severity),
                                       notified_at = excluded.notified_at",
            params![event.id, name_of(channel), name_of(event.severity), now],
        )?;
    }
    Ok(())
}

pub fn has_undelivered(conn: &Connection, channel: Channel, alert_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM notifications
                            WHERE alert_id = ?1 AND channel = ?2 AND {OPEN})"
        ),
        params![alert_id, name_of(channel)],
        |r| r.get(0),
    )?)
}

const OPEN: &str = "sent_at IS NULL AND dropped_at IS NULL";

impl Storage {
    /// Notifications waiting for delivery on a channel, oldest first. Ones that are no longer worth
    /// sending are dropped: older than `max_age`, about an incident that ended without
    /// a message about its end, or silenced since.
    pub fn pending_notifications(
        &self,
        channel: Channel,
        now: DateTime<Utc>,
        max_age: Duration,
        limit: usize,
    ) -> Result<Vec<QueuedNotification>> {
        self.transaction(|tx| {
            drop_outdated(tx, channel, now, now - max_age)?;
            let mut stmt = tx.prepare(&format!(
                "SELECT id, kind, event_json FROM notifications
                 WHERE channel = ?1 AND {OPEN} ORDER BY id LIMIT ?2"
            ))?;
            let mut rows = stmt.query(params![name_of(channel), limit as i64])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(QueuedNotification {
                    id: r.get(0)?,
                    kind: parse_name(&r.get::<_, String>(1)?).map_err(StorageError::Validation)?,
                    event: serde_json::from_str(&r.get::<_, String>(2)?)?,
                });
            }
            Ok(out)
        })
    }

    pub fn mark_notifications_sent(&self, ids: &[i64], now: DateTime<Utc>) -> Result<()> {
        self.transaction(|tx| {
            for id in ids {
                tx.execute(
                    "UPDATE notifications SET sent_at = ?1, attempts = attempts + 1,
                                              last_error = NULL WHERE id = ?2",
                    params![now.to_rfc3339(), id],
                )?;
            }
            Ok(())
        })
    }

    pub fn mark_notifications_failed(&self, ids: &[i64], error: &str) -> Result<()> {
        self.transaction(|tx| {
            for id in ids {
                tx.execute(
                    "UPDATE notifications SET attempts = attempts + 1, last_error = ?1
                     WHERE id = ?2",
                    params![error, id],
                )?;
            }
            Ok(())
        })
    }

    pub fn notification_queue_state(&self, channel: Channel) -> Result<QueueState> {
        let conn = self.conn();
        let channel = name_of(channel);
        let (pending, oldest): (usize, Option<String>) = conn.query_row(
            &format!(
                "SELECT COUNT(*), MIN(created_at) FROM notifications
                 WHERE channel = ?1 AND {OPEN}"
            ),
            params![channel],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let last_error = conn
            .query_row(
                &format!(
                    "SELECT last_error FROM notifications
                     WHERE channel = ?1 AND {OPEN} AND last_error IS NOT NULL
                     ORDER BY id DESC LIMIT 1"
                ),
                params![channel],
                |r| r.get(0),
            )
            .optional()?;
        Ok(QueueState {
            pending,
            oldest: opt_dt(oldest),
            last_error,
        })
    }

    // ---------- Reading alerts ----------

    /// Every open incident, without a limit: a critical one must never fall off the end.
    /// `silenced` is worked out now, so a new silence shows before the next poll.
    pub fn list_firing_alerts(&self, now: DateTime<Utc>) -> Result<Vec<FiringAlert>> {
        let conn = self.conn();
        let silences = active_silences(&conn, now)?;
        let mut alerts = firing(&conn)?;
        for a in &mut alerts {
            a.event.silenced = silences.iter().any(|s| s.covers(a.node_id, a.event.kind));
        }
        Ok(alerts)
    }

    /// Open incidents first and critical ones before warnings, then the most recent.
    pub fn list_alerts(
        &self,
        state: Option<AlertState>,
        host: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AlertEvent>> {
        let conn = self.conn();
        let mut filter = String::from("1 = 1");
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(state) = state {
            args.push(name_of(state).into());
            filter.push_str(&format!(" AND a.state = ?{}", args.len()));
        }
        if let Some(host) = host {
            args.push(node_id_by_name(&conn, host)?.into());
            filter.push_str(&format!(" AND a.node_id = ?{}", args.len()));
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT {EVENT_COLUMNS} {FROM_ALERTS} WHERE {filter}
             ORDER BY a.state = 'firing' DESC,
                      a.state = 'firing' AND a.severity = 'critical' DESC,
                      COALESCE(a.resolved_at, a.last_seen_at) DESC, a.id DESC
             LIMIT {}",
            limit.clamp(1, 1000)
        ))?;
        let rows = stmt.query_map(params_from_iter(&args), map_event)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---------- Silences ----------

    pub fn create_silence(
        &self,
        req: &CreateSilenceRequest,
        created_by: &str,
        now: DateTime<Utc>,
    ) -> Result<SilenceRecord> {
        if !(1..=43_200).contains(&req.duration_minutes) {
            return Err(StorageError::Validation(
                "duration_minutes must be between 1 and 43200 (30 days)".into(),
            ));
        }
        let ends_at = now + Duration::minutes(i64::from(req.duration_minutes));
        let host = req.host.as_deref().map(str::trim).filter(|h| !h.is_empty());
        self.transaction(|tx| {
            // An unknown host is an error, so a typo cannot look like a working silence.
            let node_id = host.map(|h| node_id_by_name(tx, h)).transpose()?;
            tx.execute(
                "INSERT INTO silences (node_id, kind, reason, created_by, starts_at, ends_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    node_id,
                    req.kind.map(|k| k.as_str()),
                    req.reason.trim(),
                    created_by,
                    now.to_rfc3339(),
                    ends_at.to_rfc3339()
                ],
            )?;
            Ok(SilenceRecord {
                id: tx.last_insert_rowid(),
                host: host.map(str::to_string),
                kind: req.kind,
                reason: req.reason.trim().to_string(),
                created_by: created_by.to_string(),
                starts_at: now,
                ends_at,
            })
        })
    }

    pub fn list_active_silences(&self, now: DateTime<Utc>) -> Result<Vec<SilenceRecord>> {
        Ok(active_silences(&self.conn(), now)?
            .into_iter()
            .map(|s| s.record)
            .collect())
    }

    pub fn delete_silence(&self, id: i64) -> Result<()> {
        match self
            .conn()
            .execute("DELETE FROM silences WHERE id = ?1", params![id])?
        {
            0 => Err(StorageError::NotFound(format!("silence id {id}"))),
            _ => Ok(()),
        }
    }
}

fn drop_outdated(
    conn: &Connection,
    channel: Channel,
    now: DateTime<Utc>,
    oldest: DateTime<Utc>,
) -> Result<()> {
    let channel = name_of(channel);
    let silences = active_silences(conn, now)?;
    let mut stmt = conn.prepare(
        "SELECT q.id, q.alert_id, q.created_at, q.kind = 'resolved', a.state = 'firing',
                a.node_id, a.kind,
                EXISTS (SELECT 1 FROM notifications e
                        WHERE e.alert_id = q.alert_id AND e.channel = q.channel
                              AND e.kind = 'resolved'
                              AND e.sent_at IS NULL AND e.dropped_at IS NULL)
         FROM notifications q JOIN alerts a ON a.id = q.alert_id
         WHERE q.channel = ?1 AND q.sent_at IS NULL AND q.dropped_at IS NULL",
    )?;
    let mut rows = stmt.query(params![channel])?;
    let mut outdated = Vec::new();
    while let Some(r) = rows.next()? {
        let (id, alert): (i64, i64) = (r.get(0)?, r.get(1)?);
        let about_the_end: bool = r.get(3)?;
        let firing: bool = r.get(4)?;
        let node: i64 = r.get(5)?;
        let end_follows: bool = r.get(7)?;
        let silenced = parse_name(&r.get::<_, String>(6)?)
            .is_ok_and(|kind| silences.iter().any(|s| s.covers(node, kind)));
        let too_old = parse_dt(&r.get::<_, String>(2)?) < oldest;
        let pointless = match firing {
            true => silenced,
            false => !end_follows,
        };
        if too_old || (!about_the_end && pointless) {
            outdated.push((id, alert));
        }
    }
    for (id, alert) in outdated {
        conn.execute(
            "UPDATE notifications SET dropped_at = ?1 WHERE id = ?2",
            params![now.to_rfc3339(), id],
        )?;
        // Whoever reads this channel knows only what was sent. If the incident is still
        // open, the rest is news again. MIN prefers 'critical' to 'warning'.
        conn.execute(
            "DELETE FROM announcements WHERE alert_id = ?1 AND channel = ?2",
            params![alert, channel],
        )?;
        conn.execute(
            "INSERT INTO announcements (alert_id, channel, severity, notified_at)
             SELECT alert_id, channel, MIN(json_extract(event_json, '$.severity')),
                    MAX(created_at)
             FROM notifications
             WHERE alert_id = ?1 AND channel = ?2 AND kind <> 'resolved'
                   AND sent_at IS NOT NULL
             GROUP BY alert_id, channel",
            params![alert, channel],
        )?;
    }
    Ok(())
}

pub fn active_silences(conn: &Connection, now: DateTime<Utc>) -> Result<Vec<ActiveSilence>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, n.name, s.kind, s.reason, s.created_by, s.starts_at, s.ends_at, s.node_id
         FROM silences s LEFT JOIN nodes n ON n.id = s.node_id
         WHERE s.ends_at > ?1 ORDER BY s.ends_at",
    )?;
    let mut rows = stmt.query(params![now.to_rfc3339()])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let kind: Option<String> = r.get(2)?;
        // A silence for a condition this version does not know must not widen to all.
        let Ok(kind) = kind.map(|k| parse_name(&k)).transpose() else {
            continue;
        };
        out.push(ActiveSilence {
            node_id: r.get(7)?,
            record: SilenceRecord {
                id: r.get(0)?,
                host: r.get(1)?,
                kind,
                reason: r.get(3)?,
                created_by: r.get(4)?,
                starts_at: parse_dt(&r.get::<_, String>(5)?),
                ends_at: parse_dt(&r.get::<_, String>(6)?),
            },
        });
    }
    Ok(out)
}

fn severity(name: &str) -> AlertSeverity {
    parse_name(name).unwrap_or(AlertSeverity::Critical)
}

fn map_event(r: &Row<'_>) -> rusqlite::Result<AlertEvent> {
    let kind: String = r.get(4)?;
    Ok(AlertEvent {
        id: r.get(0)?,
        fingerprint: r.get(1)?,
        host: r.get(2)?,
        device: r.get(3)?,
        kind: parse_name(&kind).unwrap_or(AlertConditionKind::SensorError),
        severity: severity(&r.get::<_, String>(5)?),
        state: match r.get::<_, String>(6)?.as_str() {
            "firing" => AlertState::Firing,
            _ => AlertState::Resolved,
        },
        metric: r.get(7)?,
        value: r.get(8)?,
        threshold: r.get(9)?,
        message: r.get(10)?,
        started_at: parse_dt(&r.get::<_, String>(11)?),
        last_seen_at: parse_dt(&r.get::<_, String>(12)?),
        resolved_at: opt_dt(r.get(13)?),
        resolution: r
            .get::<_, Option<String>>(14)?
            .and_then(|s| parse_name(&s).ok()),
        no_data: r.get(15)?,
        silenced: r.get(16)?,
    })
}
