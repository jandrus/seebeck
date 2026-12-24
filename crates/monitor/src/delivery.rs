//! Gets queued notifications to people. Telegram and email are delivered apart, so that
//! one of them failing does not delay the other.

use jiff::SignedDuration;
use seebeck_protocol::{
    EmailSettingsUpdate, EmailSettingsView, MonitorProblem, TelegramSettingsUpdate,
    TelegramSettingsView,
};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration as StdDuration, Instant};
use tokio::sync::Notify;

use crate::alerts::Listener;
use crate::core::{MonitorCore, problem};
use crate::email;
use crate::notify::{Batch, SendError};
use crate::storage::StorageError;
use crate::storage::alerts::{Channel, QueuedNotification};
use crate::telegram;

/// How long an undelivered notification is worth sending.
const MAX_AGE: SignedDuration = SignedDuration::from_hours(48);
const BACKOFF_START: StdDuration = StdDuration::from_secs(15);
pub const BACKOFF_MAX: StdDuration = StdDuration::from_secs(300);
/// Time between two emails. What happens meanwhile goes into the next one, because
/// mail providers limit how many messages an account may send.
const EMAIL_EVERY: StdDuration = StdDuration::from_secs(60);

/// How long to wait after a failure that `failures` others came before.
pub fn backoff(failures: u32, e: &SendError) -> StdDuration {
    let own = BACKOFF_START
        .saturating_mul(1 << failures.min(8))
        .min(BACKOFF_MAX);
    e.retry_after.map_or(own, |asked| asked.max(own))
}

#[derive(Default)]
struct Attempts {
    failures: u32,
    not_before: Option<Instant>,
}

/// The delivery of one channel.
#[derive(Default)]
struct Outbox {
    attempts: Mutex<Attempts>,
    /// Wakes the delivery loop when a notification was queued.
    wake: Notify,
}

impl Outbox {
    fn attempts(&self) -> MutexGuard<'_, Attempts> {
        self.attempts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// New settings deserve a fresh attempt instead of the old backoff.
    fn start_over(&self) {
        *self.attempts() = Attempts::default();
        self.wake.notify_one();
    }
}

#[derive(Default)]
pub struct Outboxes {
    telegram: Outbox,
    email: Outbox,
}

impl Outboxes {
    fn of(&self, channel: Channel) -> &Outbox {
        match channel {
            Channel::Telegram => &self.telegram,
            Channel::Email => &self.email,
        }
    }

    pub fn wake_all(&self) {
        for channel in Channel::ALL {
            self.of(channel).wake.notify_one();
        }
    }
}

impl MonitorCore {
    /// Sends what is queued for a channel, unless an earlier attempt asked to wait.
    pub async fn deliver_notifications(&self, channel: Channel) -> Result<(), String> {
        let instant = self.clock.instant();
        let outbox = self.delivery.of(channel);
        if outbox.attempts().not_before.is_some_and(|t| instant < t) {
            return Ok(());
        }
        let result = match channel {
            Channel::Telegram => self.deliver_telegram().await,
            Channel::Email => self.deliver_email().await,
        };
        let mut attempts = outbox.attempts();
        match result {
            Ok(sent) => {
                let pause = sent && channel == Channel::Email;
                *attempts = Attempts {
                    failures: 0,
                    not_before: pause.then(|| instant + EMAIL_EVERY),
                };
                Ok(())
            }
            Err(e) => {
                attempts.not_before = Some(instant + backoff(attempts.failures, &e));
                attempts.failures += 1;
                Err(e.message)
            }
        }
    }

    async fn deliver_telegram(&self) -> Result<bool, SendError> {
        let cfg = self.storage.get_telegram_runtime().map_err(unreadable)?;
        if !cfg.is_ready() {
            return Ok(false);
        }
        let mut sent = false;
        loop {
            let queue = self.pending(Channel::Telegram)?;
            if queue.is_empty() {
                return Ok(sent);
            }
            for batch in telegram::batches(&queue, &cfg.dashboard_url) {
                let result = self.notifier.send(&cfg, &batch.message).await;
                self.record(&batch, result)?;
                sent = true;
            }
        }
    }

    async fn deliver_email(&self) -> Result<bool, SendError> {
        let cfg = self.storage.get_email_runtime().map_err(unreadable)?;
        if !cfg.is_ready() {
            return Ok(false);
        }
        let queue = self.pending(Channel::Email)?;
        if queue.is_empty() {
            return Ok(false);
        }
        let batch = Batch {
            ids: queue.iter().map(|n| n.id).collect(),
            message: email::digest(&queue, &cfg.dashboard_url),
        };
        let result = self.mailer.send(&cfg, &batch.message).await;
        let result = result.map_err(|e| SendError {
            message: cfg.without_names(&e.message),
            ..e
        });
        self.record(&batch, result)?;
        Ok(true)
    }

    fn pending(&self, channel: Channel) -> Result<Vec<QueuedNotification>, SendError> {
        self.storage
            .pending_notifications(channel, self.now(), MAX_AGE, 200)
            .map_err(unreadable)
    }

    /// Notes what became of a message, and passes a failure on.
    fn record<T>(&self, batch: &Batch<T>, result: Result<(), SendError>) -> Result<(), SendError> {
        match result {
            Ok(()) => self
                .storage
                .mark_notifications_sent(&batch.ids, self.now())
                .map_err(unreadable),
            Err(e) => {
                self.storage
                    .mark_notifications_failed(&batch.ids, &e.message)
                    .map_err(unreadable)?;
                Err(e)
            }
        }
    }

    /// Returns when a channel may have something to deliver.
    pub async fn delivery_due(&self, channel: Channel) {
        let outbox = self.delivery.of(channel);
        let now = self.clock.instant();
        let not_before = outbox.attempts().not_before;
        let wait = not_before.map_or(BACKOFF_MAX, |t| t.saturating_duration_since(now));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = outbox.wake.notified() => {}
        }
    }

    pub async fn test_telegram(&self) -> Result<String, String> {
        let cfg = self
            .storage
            .get_telegram_runtime()
            .map_err(|e| e.to_string())?;
        self.notifier
            .send(&cfg, &telegram::test_message(&cfg.dashboard_url))
            .await
            .map_err(|e| e.message)?;
        Ok("Test notification delivered to Telegram".into())
    }

    pub async fn test_email(&self) -> Result<String, String> {
        let cfg = self
            .storage
            .get_email_runtime()
            .map_err(|e| e.to_string())?;
        self.mailer
            .send(&cfg, &email::test_mail(&cfg.dashboard_url))
            .await
            .map_err(|e| e.message)?;
        Ok(format!(
            "The mail server accepted a test for {}",
            cfg.to.join(", ")
        ))
    }

    pub fn update_telegram(
        &self,
        upd: &TelegramSettingsUpdate,
    ) -> Result<TelegramSettingsView, StorageError> {
        let view = self.storage.update_telegram(upd)?;
        self.delivery.telegram.start_over();
        self.hearing.changed.notify_one();
        self.poll_soon.notify_one();
        Ok(view)
    }

    pub fn update_email(
        &self,
        upd: &EmailSettingsUpdate,
    ) -> Result<EmailSettingsView, StorageError> {
        let view = self.storage.update_email(upd)?;
        self.delivery.email.start_over();
        self.poll_soon.notify_one();
        Ok(view)
    }

    /// The channels that can deliver now.
    pub(crate) fn audience(&self) -> Result<Vec<Listener>, StorageError> {
        let telegram = self.storage.get_telegram_runtime()?;
        let email = self.storage.get_email_runtime()?;
        let all = [
            (
                telegram.is_ready(),
                Channel::Telegram,
                telegram.send_resolved,
            ),
            (email.is_ready(), Channel::Email, email.send_resolved),
        ];
        let ready = all.into_iter().filter(|(ready, ..)| *ready);
        Ok(ready
            .map(|(_, channel, resolved)| Listener { channel, resolved })
            .collect())
    }

    /// How many notifications wait for delivery on the channels that are in use.
    pub(crate) fn notifications_pending(&self) -> Result<usize, StorageError> {
        let mut pending = 0;
        for listener in self.audience()? {
            let queue = self.storage.notification_queue_state(listener.channel)?;
            pending += queue.pending;
        }
        Ok(pending)
    }

    /// What keeps notifications from reaching people.
    pub(crate) fn delivery_problems(&self) -> Result<Vec<MonitorProblem>, StorageError> {
        let mut out = Vec::new();
        let telegram = self.storage.get_telegram_runtime()?;
        if telegram.enabled && !telegram.is_ready() {
            out.push(problem(
                "notifications_not_configured",
                "Telegram is turned on but has no bot token or chat ID".into(),
            ));
        }
        let email = self.storage.get_email_runtime()?;
        if email.enabled
            && let Some(missing) = email.missing()
        {
            out.push(problem(
                "notifications_not_configured",
                format!("Email is turned on but needs {missing}"),
            ));
        }
        for Listener { channel, .. } in self.audience()? {
            let queue = self.storage.notification_queue_state(channel)?;
            if let (Some(error), Some(oldest)) = (&queue.last_error, queue.oldest) {
                out.push(problem(
                    "notifications_failing",
                    format!(
                        "{}: {} notification(s) could not be delivered since {}: {error}",
                        channel.label(),
                        queue.pending,
                        oldest.strftime("%Y-%m-%d %H:%M UTC")
                    ),
                ));
            }
        }
        Ok(out)
    }
}

fn unreadable(e: StorageError) -> SendError {
    SendError {
        message: e.to_string(),
        retry_after: None,
    }
}
