use jiff::Timestamp;
use seebeck_protocol::{
    AccessSettings, AlarmPolicy, AlarmPolicyOverride, AlertEvent, AlertState,
    BootstrapAdminRequest, ChangePasswordRequest, CreateSilenceRequest, CreateUserRequest,
    HostAlarmOverride, MonitorProblem, NodeConfigEntry, NodeConfigUpsert, NodeSnapshot,
    SilenceRecord, UpdateUserRequest, UserPermissions, UserRole, UserView,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration as StdDuration, Instant};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tracing::{info, warn};

use crate::alerts::{AlertEngine, AlertTransition, Cycle};
use crate::auth::{Actor, hash_password, verify_password};
use crate::commands::Hearing;
use crate::delivery::Outboxes;
use crate::email::Mailer;
use crate::poller::NodeFetcher;
use crate::rules::PollOutcome;
use crate::storage::disks::NewScans;
use crate::storage::nodes::NodeRuntime;
use crate::storage::users::{NewUser, UserChange};
use crate::storage::{Retention, Storage, StorageError};
use crate::telegram::Notifier;

/// Seam for deterministic time in unit tests.
pub trait Clock: Send + Sync {
    /// Wall clock. It can jump when the system clock is corrected.
    fn now(&self) -> Timestamp;
    /// Monotonic clock, for schedules and time limits.
    fn instant(&self) -> Instant;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CoreOptions {
    pub poll_interval_sec: u64,
    pub retention: Retention,
}

#[derive(Default)]
struct PollState {
    /// When a cycle last ended, successful or not.
    returned: Option<Instant>,
    /// When a cycle last recorded everything it polled.
    completed: Option<(Instant, Timestamp)>,
    error: Option<String>,
    last_polled: HashMap<i64, Instant>,
}

/// Single deep domain module owning polling, storage, alarm evaluation,
/// notification delivery, user RBAC, and agent/web projections.
/// Read-only fleet queries are in `fleet.rs` and delivery is in `delivery.rs`.
pub struct MonitorCore {
    pub storage: Arc<Storage>,
    fetcher: Arc<dyn NodeFetcher>,
    pub(crate) notifier: Arc<dyn Notifier>,
    pub(crate) mailer: Arc<dyn Mailer>,
    pub clock: Arc<dyn Clock>,
    pub(crate) options: CoreOptions,
    pub(crate) started: Instant,
    alert_engine: AlertEngine,
    poll: Mutex<PollState>,
    pub(crate) delivery: Outboxes,
    pub hearing: Hearing,
    /// Supplies any field of the stored policy that cannot be read.
    last_valid_policy: Mutex<AlarmPolicy>,
    /// Password hashing uses a lot of memory and CPU, so only a few run at once.
    hashing: Semaphore,
    /// Wakes the poll loop early, after a change that should show soon.
    pub poll_soon: Notify,
}

impl MonitorCore {
    pub fn new(
        storage: Arc<Storage>,
        fetcher: Arc<dyn NodeFetcher>,
        notifier: Arc<dyn Notifier>,
        mailer: Arc<dyn Mailer>,
        clock: Arc<dyn Clock>,
        options: CoreOptions,
    ) -> Self {
        Self {
            storage,
            fetcher,
            notifier,
            mailer,
            started: clock.instant(),
            clock,
            options,
            alert_engine: AlertEngine::default(),
            poll: Mutex::default(),
            delivery: Outboxes::default(),
            hearing: Hearing::default(),
            last_valid_policy: Mutex::new(AlarmPolicy::default()),
            hashing: Semaphore::new(2),
            poll_soon: Notify::new(),
        }
    }

    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn poll_state(&self) -> MutexGuard<'_, PollState> {
        self.poll.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- Polling & Alert Cycle ----------

    /// Polls every node that is due, evaluates alarms and queues notifications.
    ///
    /// The cycle counts as completed only if everything it read was also stored.
    pub async fn run_poll_cycle(&self) -> Result<Vec<AlertTransition>, StorageError> {
        let result = self.poll_and_evaluate().await;
        let mut poll = self.poll_state();
        let instant = self.clock.instant();
        poll.returned = Some(instant);
        match &result {
            Ok(_) => {
                poll.completed = Some((instant, self.now()));
                poll.error = None;
            }
            Err(e) => poll.error = Some(e.to_string()),
        }
        result
    }

    async fn poll_and_evaluate(&self) -> Result<Vec<AlertTransition>, StorageError> {
        let nodes = self.storage.list_nodes()?;
        let due = self.take_due(&nodes);

        let mut fetches = JoinSet::new();
        for node in nodes.iter().filter(|n| due.contains(&n.config.id)) {
            let fetcher = Arc::clone(&self.fetcher);
            let (id, url) = (node.config.id, node.config.url.clone());
            fetches.spawn(async move { (id, fetcher.fetch(&url).await) });
        }
        let mut fetched = HashMap::new();
        while let Some(done) = fetches.join_next().await {
            if let Ok((id, result)) = done {
                fetched.insert(id, result);
            }
        }

        let now = self.now();
        let mut outcomes = HashMap::new();
        let mut write_error = None;
        for id in due {
            let result = fetched
                .remove(&id)
                .unwrap_or_else(|| Err("the poll ended unexpectedly".into()));
            let recorded = match &result {
                Ok(r) => self
                    .storage
                    .record_poll_success(id, &r.snapshot, r.latency_ms, now)
                    .map(|recorded| match recorded.new_sample {
                        true => (PollOutcome::NewSample, recorded.new_scans),
                        false => (PollOutcome::SameSample, recorded.new_scans),
                    }),
                Err(e) => self
                    .storage
                    .record_poll_failure(id, e, now)
                    .map(|()| (PollOutcome::Failed, NewScans::default())),
            };
            match recorded {
                Ok(outcome) => {
                    outcomes.insert(id, outcome);
                }
                Err(e) => {
                    warn!(node_id = id, "could not store a poll result: {e}");
                    write_error = Some(e);
                }
            }
        }

        let nodes = self.storage.list_nodes()?;
        let (policies, problems) = self.effective_policies(&nodes)?;
        for p in problems {
            warn!("{}", p.message);
        }
        let audience = self.audience()?;
        let result = self.alert_engine.evaluate(
            &self.storage,
            &Cycle {
                nodes: &nodes,
                policies: &policies,
                outcomes: &outcomes,
                poll_interval_sec: self.options.poll_interval_sec,
                audience: &audience,
                now,
            },
        )?;
        for t in &result.transitions {
            log_transition(t);
        }
        if result.queued > 0 {
            self.delivery.wake_all();
        }
        let failed = result.failed.map(|(host, e)| {
            warn!(%host, "could not update the alerts of this host: {e}");
            e
        });
        match write_error.or(failed) {
            Some(e) => Err(e),
            None => Ok(result.transitions),
        }
    }

    /// Picks the enabled nodes whose interval has passed and marks them as polled.
    fn take_due(&self, nodes: &[NodeRuntime]) -> Vec<i64> {
        let now = self.clock.instant();
        let mut poll = self.poll_state();
        poll.last_polled
            .retain(|id, _| nodes.iter().any(|n| n.config.id == *id && n.config.enabled));
        let mut due = Vec::new();
        for node in nodes.iter().filter(|n| n.config.enabled) {
            let interval = self.interval_of(node);
            let last = poll.last_polled.get(&node.config.id);
            if last.is_none_or(|t| now.saturating_duration_since(*t) >= interval) {
                poll.last_polled.insert(node.config.id, now);
                due.push(node.config.id);
            }
        }
        due
    }

    fn interval_of(&self, node: &NodeRuntime) -> StdDuration {
        StdDuration::from_secs(node.poll_interval_sec(self.options.poll_interval_sec))
    }

    /// How long to wait before the next cycle. At most the default interval, so alarms
    /// are evaluated regularly even if every node has a longer one.
    pub fn next_poll_in(&self) -> StdDuration {
        let default = StdDuration::from_secs(self.options.poll_interval_sec);
        let Ok(nodes) = self.storage.list_nodes() else {
            return default;
        };
        let now = self.clock.instant();
        let poll = self.poll_state();
        let since_cycle = poll
            .returned
            .map_or(default, |t| now.saturating_duration_since(t));
        nodes
            .iter()
            .filter(|n| n.config.enabled)
            .map(|n| match poll.last_polled.get(&n.config.id) {
                Some(t) => self
                    .interval_of(n)
                    .saturating_sub(now.saturating_duration_since(*t)),
                None => StdDuration::ZERO,
            })
            .chain([default.saturating_sub(since_cycle)])
            .min()
            .unwrap_or(default)
    }

    /// Longest time between completed cycles before polling counts as stopped.
    fn poll_time_limit(&self) -> StdDuration {
        StdDuration::from_secs(self.options.poll_interval_sec * 3 + 30)
    }

    /// Whether the poll loop still turns, even if its cycles fail. A restart helps
    /// when it does not.
    pub fn poll_loop_alive(&self) -> bool {
        let last = self.poll_state().returned.unwrap_or(self.started);
        self.clock.instant().saturating_duration_since(last) <= self.poll_time_limit()
    }

    pub fn last_poll_completed_at(&self) -> Option<Timestamp> {
        self.poll_state().completed.map(|(_, at)| at)
    }

    /// Things wrong with the monitor itself.
    pub fn problems(&self) -> Result<Vec<MonitorProblem>, StorageError> {
        let mut out = Vec::new();
        let now = self.clock.instant();
        {
            let poll = self.poll_state();
            let last = poll.completed.map_or(self.started, |(t, _)| t);
            let silent_for = now.saturating_duration_since(last);
            if silent_for > self.poll_time_limit() {
                out.push(problem(
                    "polling_stopped",
                    format!(
                        "No poll cycle has completed for {}s, so this data is out of date",
                        silent_for.as_secs()
                    ),
                ));
            }
            if let Some(e) = &poll.error {
                out.push(problem(
                    "poll_cycle_failed",
                    format!("The last poll cycle failed: {e}"),
                ));
            }
        }
        out.extend(self.effective_policies(&self.storage.list_nodes()?)?.1);
        out.extend(self.delivery_problems()?);
        Ok(out)
    }

    /// The fleet-wide policy, with what could not be read from the database.
    pub fn fleet_policy(&self) -> Result<(AlarmPolicy, Vec<String>), StorageError> {
        let mut last_valid = self
            .last_valid_policy
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let stored = self.storage.get_alarm_policy(&last_valid)?;
        if stored.unreadable.is_empty() {
            *last_valid = stored.policy.clone();
        }
        Ok((stored.policy, stored.unreadable))
    }

    /// The policy of each node after its overrides.
    pub(crate) fn effective_policies(
        &self,
        nodes: &[NodeRuntime],
    ) -> Result<(HashMap<i64, AlarmPolicy>, Vec<MonitorProblem>), StorageError> {
        let (fleet, unreadable) = self.fleet_policy()?;
        let mut problems = Vec::new();
        if !unreadable.is_empty() {
            problems.push(problem(
                "policy_unreadable",
                format!(
                    "Some stored alarm settings cannot be read and use their last known or \
                     default values: {}. Save the alarm settings again to fix this",
                    unreadable.join("; ")
                ),
            ));
        }
        let mut overrides = HashMap::new();
        for o in self.storage.list_node_overrides()? {
            if let Some(e) = o.unreadable {
                problems.push(problem(
                    "override_unreadable",
                    format!(
                        "The alarm override for {} cannot be read, so it follows the fleet \
                         settings: {e}",
                        o.host
                    ),
                ));
            }
            overrides.insert(o.node_id, o.overrides);
        }
        let policies = nodes
            .iter()
            .map(|n| {
                let id = n.config.id;
                let policy = match overrides.get(&id) {
                    Some(o) => fleet.with_override(o),
                    None => fleet.clone(),
                };
                (id, policy)
            })
            .collect();
        Ok((policies, problems))
    }

    pub fn prune_old_data(&self) -> Result<usize, StorageError> {
        self.storage.prune(self.now(), self.options.retention)
    }

    pub async fn probe_node_url(&self, url: &str) -> Result<(NodeSnapshot, u64), String> {
        let res = self.fetcher.fetch(url).await?;
        Ok((res.snapshot, res.latency_ms))
    }

    // ---------- Settings, Nodes, Silences ----------

    pub fn update_access_settings(
        &self,
        access: &AccessSettings,
    ) -> Result<AccessSettings, StorageError> {
        self.storage.set_access_settings(access)?;
        Ok(access.clone())
    }

    pub fn update_alarm_policy(&self, policy: &AlarmPolicy) -> Result<AlarmPolicy, StorageError> {
        self.storage.set_alarm_policy(policy)?;
        self.poll_soon.notify_one();
        Ok(policy.clone())
    }

    pub fn host_overrides(&self) -> Result<Vec<HostAlarmOverride>, StorageError> {
        self.storage.list_host_overrides(&self.fleet_policy()?.0)
    }

    pub fn update_host_alarm_override(
        &self,
        host: &str,
        overrides: &AlarmPolicyOverride,
    ) -> Result<(), StorageError> {
        self.storage
            .set_host_override(host, overrides, self.now())?;
        self.poll_soon.notify_one();
        Ok(())
    }

    pub fn clear_host_alarm_override(&self, host: &str) -> Result<(), StorageError> {
        self.storage.delete_host_override(host)?;
        self.poll_soon.notify_one();
        Ok(())
    }

    pub fn create_node(&self, req: &NodeConfigUpsert) -> Result<NodeConfigEntry, StorageError> {
        let entry = self.storage.create_node(req, self.now())?;
        self.poll_soon.notify_one();
        Ok(entry)
    }

    pub fn update_node(
        &self,
        id: i64,
        req: &NodeConfigUpsert,
    ) -> Result<NodeConfigEntry, StorageError> {
        let entry = self.storage.update_node(id, req, self.now())?;
        self.poll_state().last_polled.remove(&id);
        self.poll_soon.notify_one();
        Ok(entry)
    }

    pub fn delete_node(&self, id: i64) -> Result<(), StorageError> {
        self.storage.delete_node(id)
    }

    pub fn reset_node_baseline(&self, id: i64) -> Result<(), StorageError> {
        self.storage.reset_node_baseline(id)?;
        self.poll_soon.notify_one();
        Ok(())
    }

    pub fn list_alerts(
        &self,
        state: Option<AlertState>,
        host: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AlertEvent>, StorageError> {
        self.storage.list_alerts(state, host, limit)
    }

    pub fn list_silences(&self) -> Result<Vec<SilenceRecord>, StorageError> {
        self.storage.list_active_silences(self.now())
    }

    pub fn create_silence(
        &self,
        req: &CreateSilenceRequest,
        created_by: &str,
    ) -> Result<SilenceRecord, StorageError> {
        self.storage.create_silence(req, created_by, self.now())
    }

    pub fn delete_silence(&self, id: i64) -> Result<(), StorageError> {
        self.storage.delete_silence(id)
    }

    // ---------- Users & Sessions ----------

    /// Runs password hashing or checking away from the async threads, a few at a time.
    async fn hashing<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> T {
        let _permit = self.hashing.acquire().await.expect("never closed");
        tokio::task::spawn_blocking(work)
            .await
            .expect("password hashing does not panic")
    }

    async fn hash(&self, password: &str) -> Result<String, StorageError> {
        let password = password.to_string();
        self.hashing(move || hash_password(&password)).await
    }

    /// Checks a user's password and returns their id and the hash that matched.
    async fn check_password(
        &self,
        username: &str,
        password: &str,
    ) -> Result<Option<(i64, String)>, StorageError> {
        let found = self.storage.password_hash_of(username)?;
        let password = password.to_string();
        Ok(self
            .hashing(move || {
                let ok = verify_password(&password, found.as_ref().map(|(_, h)| h.as_str()));
                found.filter(|_| ok)
            })
            .await)
    }

    /// Creates the first administrator from the web UI, which needs the setup code.
    pub async fn bootstrap_admin(
        &self,
        req: &BootstrapAdminRequest,
    ) -> Result<(UserView, String), StorageError> {
        let hash = self.hash(&req.password).await?;
        let user = self.storage.create_first_admin(
            &req.username,
            &hash,
            Some(&req.setup_code),
            self.now(),
        )?;
        let session = self.storage.create_session(user.id, &hash, self.now())?;
        session.ok_or_else(|| StorageError::NotFound("the new user".into()))
    }

    /// Creates the first administrator from the command line.
    pub async fn create_first_admin(
        &self,
        username: &str,
        password: &str,
    ) -> Result<UserView, StorageError> {
        let hash = self.hash(password).await?;
        self.storage
            .create_first_admin(username, &hash, None, self.now())
    }

    pub async fn login(
        &self,
        username: &str,
        password: &str,
    ) -> Result<Option<(UserView, String)>, StorageError> {
        match self.check_password(username, password).await? {
            Some((id, hash)) => self.storage.create_session(id, &hash, self.now()),
            None => Ok(None),
        }
    }

    pub fn logout(&self, raw_token: &str) -> Result<(), StorageError> {
        self.storage.delete_session(raw_token)
    }

    pub fn session_user(&self, raw_token: &str) -> Result<Option<UserView>, StorageError> {
        self.storage.get_session_user(raw_token, self.now())
    }

    pub async fn create_user(
        &self,
        actor: Actor<'_>,
        req: &CreateUserRequest,
    ) -> Result<UserView, StorageError> {
        let user = NewUser {
            username: req.username.clone(),
            password_hash: self.hash(&req.password).await?,
            role: req.role,
            permissions: match req.role {
                UserRole::Admin => UserPermissions::admin_all(),
                UserRole::Viewer => req
                    .permissions
                    .unwrap_or_else(UserPermissions::viewer_default),
            },
        };
        self.storage.create_user(actor, &user, self.now())
    }

    /// Changes a user. `keep_session` is the caller's own session, which survives a
    /// password change when they edit themselves.
    pub async fn update_user(
        &self,
        actor: Actor<'_>,
        id: i64,
        req: &UpdateUserRequest,
        keep_session: Option<String>,
    ) -> Result<UserView, StorageError> {
        let password_hash = match req.password.as_deref() {
            Some(p) if !p.is_empty() => Some(self.hash(p).await?),
            _ => None,
        };
        let change = UserChange {
            role: req.role,
            permissions: req.permissions,
            password_hash,
            keep_session,
        };
        self.storage.update_user(actor, id, &change, self.now())
    }

    /// Lets a signed-in user change their own password. Returns false if the current
    /// password is wrong.
    pub async fn change_own_password(
        &self,
        user: &UserView,
        req: &ChangePasswordRequest,
        session: &str,
    ) -> Result<bool, StorageError> {
        let current = self
            .check_password(&user.username, &req.current_password)
            .await?;
        if current.is_none() {
            return Ok(false);
        }
        let change = UpdateUserRequest {
            role: None,
            permissions: None,
            password: Some(req.new_password.clone()),
        };
        self.update_user(
            Actor::User(user),
            user.id,
            &change,
            Some(session.to_string()),
        )
        .await?;
        Ok(true)
    }

    pub fn delete_user(&self, actor: Actor<'_>, id: i64) -> Result<(), StorageError> {
        self.storage.delete_user(actor, id)
    }
}

pub(crate) fn problem(code: &str, message: String) -> MonitorProblem {
    MonitorProblem {
        code: code.into(),
        message,
    }
}

fn log_transition(t: &AlertTransition) {
    match t {
        AlertTransition::Fired(a) => {
            warn!(host = %a.host, severity = ?a.severity, "alert: {}", a.message);
        }
        AlertTransition::Escalated(a) => {
            warn!(host = %a.host, severity = ?a.severity, "alert is worse: {}", a.message);
        }
        AlertTransition::Resolved(a) => {
            info!(host = %a.host, reason = ?a.resolution, "alert over: {}", a.message);
        }
    }
}
