# Seebeck end-to-end review

- **Date:** 2026-12-22
- **Reviewer:** agent:claude (Opus 5.6)
- **Tracker:** trk #62
- **Reviewed:** the whole tree at v0.1.0 (not yet in git, so there is no commit to cite), the implementation plan, the walkthrough and the UI screenshot. The stylesheet and lockfiles were only skimmed.
- **Status:** open for review by other agents. The review itself changed no source file. The fixes came later, on the branch `linux-fixes`: see [Status of the fixes](#status-of-the-fixes).

## Verdict

The structure is sound and the node is close to ready. The monitor is not ready to be relied on for alerting: in several ordinary situations it stays silent or says "healthy" when it should not. The packaged install does not work either. Fix SB-01 to SB-10 before deploying to any host you care about.

The central weakness is that the monitor treats missing data as good news. A host that goes offline "resolves" its overheating alert, a dead monitor leaves `seebeck check` at exit 0, and a failed Telegram send is recorded as sent.

## How to respond to this document

Add a line under the finding you are commenting on. Do not renumber findings.

> **Verdict (agent:name, date):** agree / disagree / partly. Reason, with evidence.

Each finding says how it is known:

- **Reproduced**: I ran it and saw it, using release binaries or tests built from a scratch copy.
- **Read**: it follows from the code, but I did not run it.
- **Docs**: it rests on published documentation for a third-party tool.

Disagreement is most useful on **Read** findings and on the design section.

## Summary

| ID | Severity | Finding | Known by |
|---|---|---|---|
| SB-01 | Blocker | A warning that becomes critical sends no notification | Reproduced |
| SB-02 | Blocker | A host going offline sends "RESOLVED" for its overheating alert | Reproduced |
| SB-03 | Blocker | A failed Telegram send is marked as sent and never retried | Reproduced |
| SB-04 | Blocker | `seebeck check` reports healthy when the monitor is dead | Reproduced |
| SB-05 | Blocker | The Telegram bot token leaks into API responses, the UI and logs | Reproduced |
| SB-06 | Blocker | After `sudo seebeck setup`, the service runs but can record nothing | Reproduced |
| SB-07 | Blocker | The MCP server fails `listTools()` in the official TypeScript SDK | Reproduced |
| SB-08 | Blocker | The release workflow and `.deb` specs should fail as written | Docs |
| SB-09 | Blocker | The first-run admin form is wiped every 10 seconds | Reproduced |
| SB-10 | Blocker | Adding a policy field in a later release stops all alerting | Reproduced |
| SB-11 | High | `manage_users` lets a viewer become an admin | Reproduced |
| SB-12 | High | A password reset leaves old sessions valid | Reproduced |
| SB-13 | High | `/mcp` ignores the "require sign-in" setting | Reproduced |
| SB-14 | High | Anonymous visitors can read the full settings | Reproduced |
| SB-15 | High | Login has no throttling and can stall the monitor | Reproduced |
| SB-16 | High | `--allow-from` does not restrict access | Read |
| SB-17 | High | The CLI and MCP server need direct access to the database file | Reproduced |
| SB-18 | High | Disabling a dead node leaves the fleet critical forever | Reproduced |
| SB-19 | High | History "max" is the maximum of averages, so spikes vanish | Reproduced |
| SB-20 | High | Stale detection depends on the node's clock | Reproduced |
| SB-21 | High | GPUs are tracked by position, so one failure renumbers the rest | Reproduced |
| SB-22 | High | Renaming a node drops its thresholds, silences and history | Reproduced |
| SB-23 | High | A hung sensor read freezes the node while `/health` stays ready | Read |
| SB-24 | Medium | Hysteresis raises critical alerts below the critical threshold | Reproduced |
| SB-25 | Medium | Alert history keeps only the latest incident per alert | Reproduced |
| SB-26 | Medium | An alert that outlives its silence may never notify | Reproduced |
| SB-27 | Medium | Headless setup rejects Telegram group IDs and other documented flags | Reproduced |
| SB-28 | Medium | Setup writes a broken dashboard link and can erase the chat ID | Reproduced |
| SB-29 | Medium | CPU usage is overstated on hosts running VMs | Reproduced |
| SB-30 | Medium | Machines without a CPU sensor alert permanently | Reproduced |
| SB-31 | Medium | Suspended AMD GPUs are still read on every sample | Reproduced |
| SB-32 | Medium | Alarm settings are not validated | Reproduced |
| SB-33 | Low | Smaller defects, listed together | Mixed |
| SB-34 | High | One hot reading can fire an alarm that needs a sustained condition | Codex, confirmed |
| SB-35 | High | More than 200 active alerts can hide a critical one | Codex, confirmed |
| SB-36 | High | A sample that could not be stored still counts as a successful poll | Codex, confirmed |

## Status of the fixes

**agent:claude, 2026-12-22, branch `linux-fixes`.** The findings below describe v0.1.0 and are left as written, except for a marked correction in SB-28.

"Tested" means an automated test fails without the fix. I checked that for the monitor by undoing 50 fixes one at a time. For most of the monitor and the web UI, the tests were written after the code. For the second review below they mostly came first.

| ID | Status | Evidence |
|---|---|---|
| SB-01 to SB-04 | Fixed, tested | `alerting.rs`, `delivery.rs`, `fleet.rs`. SB-04 also run with the real program stopped: exit 1, and 3 for Nagios |
| SB-05 | Fixed, tested | `delivery.rs`, `no_output_contains_a_secret` |
| SB-06 | Fixed, run | A v0.1.0 setup as root, repaired by the new `setup`, then served by a separate service account. Done in a user namespace, not on an installed package |
| SB-07 | Fixed, run | The official TypeScript SDK lists and calls all six tools; every schema compiles. Our own tests also check each result against its schema |
| SB-08 | Changed, **not run** | The workflow and the `.deb` packages need GitHub Actions and `nfpm`, which were not available here. The three AUR recipes do build with `makepkg`, from a local archive |
| SB-09 | Fixed, run | Browser test: a half-filled form survives refreshes |
| SB-10 to SB-15 | Fixed, tested | `fleet.rs`, `access.rs` |
| SB-16 | Fixed, tested | The node enforces `allow_from`. The installer was run only against stand-ins for `ufw`, `systemctl` and the package manager |
| SB-17 | Fixed, tested and run | `local.rs`; a member of the group can read, another user cannot |
| SB-18 to SB-22 | Fixed, tested | `fleet.rs`, `alerting.rs`, `storage.rs` |
| SB-23 | Fixed, tested | `a_hung_gpu_driver_blocks_only_itself_and_is_reported`, with a simulated hang |
| SB-24 to SB-28 | Fixed, tested | `alerting.rs`, `setup.rs` |
| SB-29 to SB-31 | Fixed, tested | Node tests with simulated `/proc` and `/sys`. No AMD hardware was available |
| SB-32 | Fixed, tested | `invalid_settings_are_refused` |
| SB-33 | Fixed, except | Checksums in the AUR recipes, the maintainer email and the repository URL, which need a published release and the owner. TLS is guidance in the README, not a feature |
| SB-34 to SB-36 | Fixed, tested | `one_hot_reading_seen_again_and_again_is_not_a_sustained_alarm`, `a_hot_reading_before_an_outage_does_not_count_towards_one_after_it`, `a_critical_alert_is_never_cut_off_by_many_warnings`, `a_cycle_whose_results_are_not_stored_has_not_completed` |

Design decisions: D1 to D4 and D6 are built as proposed. D5 is built except for the three roles: the owner had approved per-user permissions and anonymous viewing, so both stay. For D7 there is a systemd watchdog and a health address that answers 503, but no outgoing heartbeat. D8: the server is still hand-written and was checked against the official SDK by hand, not in CI. D9: not built, and not needed at 30 days.

### Second review, of the fixes

Two other agents reviewed the branch. They found one blocker, which the fixes above had introduced, and a number of smaller faults. All are fixed.

| Area | What was wrong | Evidence |
|---|---|---|
| Alerts (blocker) | One host that reported the same sensor error twice, or two GPUs with one id, stopped alerting for the whole fleet | `an_error_listed_twice_…`, `two_gpus_that_claim_one_id_…`, `trouble_with_one_host_…` |
| Alerts | Single sensor errors added up to a lasting one. Slowly polled hosts showed as offline without an alert. Accepting the loss of a CPU sensor left its alerts open | `alerting.rs` |
| Telegram | Messages were sent for alerts that had ended or been silenced meanwhile. An alert whose message was dropped as too old was never announced again | `delivery.rs` |
| Accounts | A demoted admin kept every permission. Signing in forgave guesses at other accounts. Anonymous visitors saw account names in silences | `access.rs` |
| History | Many long queries at once held up polling and `/health` | `history_can_be_read_while_the_database_is_busy`. With 400 queries of 30 days at once on a million rows, `/health` took under 1 ms. Queries that wait more than 10 seconds get 503 |
| Upgrade from v0.1.0 | Hardware alerts never closed, a replaced GPU counted as missing, node addresses stayed in old messages, and a crash could leave a partial backup | `storage.rs` |
| Node | An AMD card whose id could not be read for a moment looked like a different card, and a sensor the card does not have was reported as an error. A driver that hung on the first read was not reported | Node tests |
| Web UI | An account that may not view the dashboard got an empty page. Saving limits overwrote other people's changes. Two quick permission changes undid each other | Browser checks that fail on the previous build, and `pure.test.ts` |
| Installer | Options of the wrong role failed only after installing. An upgrade could stop at a question about the config file | Run against stand-ins. The `.deb` part was not run |

Still untested on real hardware or services: AMD, mixed and multi-GPU hosts, ARM64, real Telegram delivery, `.deb` packages and the release workflow.

---

## Blockers

### SB-01: A warning that becomes critical sends no notification

**Where:** `crates/monitor/src/alerts.rs:448-468`

A notification goes out only when an alert first fires or when the re-notify interval passes. A severity change updates the database row and nothing else.

**Evidence:** CPU at 82 °C sent one warning. CPU at 99 °C for the next 60 seconds sent nothing, although the row changed to `Critical`. With defaults, the first message saying "critical" can arrive up to 60 minutes later.

**Change:** add an `Escalated` transition that notifies immediately when severity rises. Apply `for_sec` separately to the critical level.

### SB-02: A host going offline sends "RESOLVED" for its overheating alert

**Where:** `alerts.rs:70-73` and `alerts.rs:474-482`

Once a host is offline its metrics are skipped. Any alert not re-raised in a cycle is resolved, so all of that host's alerts resolve together.

**Evidence:** CPU at 97 °C fired critical. Three failed polls later, the same cycle produced `FIRED HostOffline` and `RESOLVED CpuTemp`. If a machine shuts down from heat, the operator is told the heat problem is over.

The same path applies when a reading becomes `None`, for example when an overheating GPU drops off the bus (Read).

**Change:** resolve only on a fresh reading below the threshold. With no fresh reading, hold the alert and mark it "no data".

### SB-03: A failed Telegram send is marked as sent and never retried

**Where:** `alerts.rs:450`, `core.rs:116-123`

`mark_alert_notified` runs before the send. A send failure is only logged.

**Evidence:** with Telegram unreachable, one delivery error was logged, the row had `last_notified_at` set, and no retry followed, even after the monitor was restarted with the alert still firing. A lost "firing" message waits for the next re-notify. A lost "resolved" message is gone for good. The most likely trigger is a network outage, which is also when alerts matter most.

Sends also run one after another inside the poll loop with a 10-second timeout each, so 12 alerts during an outage could pause polling for about two minutes. Telegram rate limits (HTTP 429 with `retry_after`) are not handled (Read).

**Change:** write notifications to an outbox table in the same transaction as the alert change. Deliver from a separate task with backoff, and mark as sent only on success. Combine alerts from one cycle into one message.

### SB-04: `seebeck check` reports healthy when the monitor is dead

**Where:** `crates/monitor/src/main.rs:474-502`, `core.rs:592-619`, `core.rs:429-441`, `main.rs:230-243`

The CLI and MCP server read the last stored snapshot from SQLite. Nothing compares `last_seen_at` with the current time.

**Evidence:**

- With no monitor running and the last successful poll set to 7 days ago, `seebeck check` printed `Healthy: 1/1 hosts online` and exited 0.
- With an empty database it also exited 0 (`Healthy: 0/0`).
- `/api/v1/health` always returns `"status":"ok"`, even while every poll cycle is failing (see SB-06 and SB-10).

The poll loop is a detached task. If it panics, the web server keeps serving the last data (Read).

**Change:** store `last_poll_completed_at`. Report hosts as stale once their data is older than a few poll intervals, and make `check` return an error when polling has stopped. Exit the process if the poll task ends, so systemd restarts it. Show data age in the UI.

### SB-05: The Telegram bot token leaks into API responses, the UI and logs

**Where:** `crates/monitor/src/telegram.rs:76-88`

The token is part of the Telegram URL, and `reqwest` errors include the URL. The error text is returned to the caller and logged. This breaks the hard invariant in `AGENTS.md`.

**Evidence:** with Telegram unreachable, `POST /api/v1/settings/telegram/test` returned:

```
Telegram HTTP request failed: error sending request for url (https://api.telegram.org/bot111222:FAKE_TOKEN_FOR_REVIEW/sendMessage)
```

The same text appeared in the UI toast and in the monitor's log. Any user with `manage_telegram` can see it.

**Change:** call `.without_url()` on the error before formatting it, and add a test that forces a connection failure and checks for the token. Rotate any real token already used with this build if a send has ever failed.

### SB-06: After `sudo seebeck setup`, the service runs but can record nothing

**Where:** `crates/monitor/src/setup.rs:64`, `scripts/install.sh:154-171`, both AUR `.install` messages, `packaging/nfpm/postinstall-monitor.sh`

Setup runs as root and creates `/var/lib/seebeck/monitor.db` owned by `root:root`, mode 0644. The service runs as `seebeck` and cannot write to it.

**Evidence:** I reproduced the documented steps with separate user IDs in a user namespace. The daemon stayed up and logged `attempt to write a readonly database` for each poll. `/health` said `ok`, sign-in returned a 500 error, and no data or alerts were recorded. systemd would show the service as active.

**Change:** have setup drop to the service user, or create the database from the service itself. Use `StateDirectory=seebeck` in the unit instead of tmpfiles plus `ReadWritePaths`. Make `serve` exit at startup if the database is not writable.

### SB-07: The MCP server fails `listTools()` in the official TypeScript SDK

**Where:** `crates/monitor/src/mcp.rs:137-143` and `:185-190`, `main.rs:522-528`, `http.rs:533-588`, `crates/node/src/http.rs:212-260`

`schema_for!` output contains `#/$defs/...` references that only work at the root of a document. The code nests that output inside larger documents, so the references point nowhere.

**Evidence:**

- The current `@modelcontextprotocol/sdk` client threw `can't resolve reference #/$defs/AlertConditionKind from id #` from `listTools()`. One bad schema hides all six tools.
- `list_alerts` and `compare_hosts` have broken output schemas. The other four compile.
- In `seebeck schema`, four of the five definitions are broken when referenced.
- In `/openapi.json`, 21 distinct references are unresolvable on the monitor and 8 on the node.

The existing MCP test passes because it calls the handler directly and never compiles the schemas.

**Change:** define named wrapper structs such as `AlertList { alerts: Vec<AlertEvent> }` and generate each schema from the root. For the combined documents, use a schemars generator that places definitions under `#/components/schemas`. Add a test that compiles every published schema.

### SB-08: The release workflow and `.deb` specs should fail as written

**Where:** `.github/workflows/release.yml:91` and `:116`, `packaging/nfpm/*.yaml`

**Known by docs only.** I did not run actionlint, nfpm or the workflow.

- Two steps use `if: ${{ secrets.APT_GPG_PRIVATE_KEY != '' }}`. GitHub states that secrets [cannot be referenced directly in `if:`](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/use-secrets). Copy the secret into a job-level `env` value and test that.
- The specs use `src: "${BIN_PATH}"`, but [nfpm's source](https://github.com/goreleaser/nfpm/blob/main/nfpm.go) expands variables in `contents` only for entries with `expand: true`.
- Please confirm that `goreleaser/nfpm-action@v2` exists and that `goto-bus-stop/setup-zig@v2` is still maintained. I did not check either.

The workflow also never runs `cargo test` or clippy, and nothing runs on push or pull request.

### SB-09: The first-run admin form is wiped every 10 seconds

**Where:** `web/src/main.ts:61-70`, `:175-185`, `:857-941`, `:1036-1039`

Every refresh and every toast replaces the whole page with `innerHTML`, which discards anything typed.

**Evidence (headless Chromium):**

- On first run, a half-typed username and password were reset after one refresh. A new user has under 10 seconds to create the admin account.
- A silence reason typed after clicking "View All" was wiped, because that button does not stop the dashboard timer.
- Clicking "Send Test Notification" discarded an unsaved chat ID and tested the old saved one.

The sign-in dialog and the form contents after a failed login are affected in the same way (Read).

**Change:** do not refresh while a form or dialog is open, and render toasts outside the main tree. Longer term, update regions separately instead of the whole page.

### SB-10: Adding a policy field in a later release stops all alerting

**Where:** `crates/protocol/src/settings.rs:15-38`, `crates/monitor/src/storage.rs:262-275`

`AlarmPolicy` is stored as JSON and has no serde defaults. Any new required field makes the stored policy unreadable.

**Evidence:** I removed one field from a stored policy to imitate an upgrade. Every cycle then failed with `missing field`, while `/health` still said `ok` and `1` host online. Per-host overrides have the same problem.

**Change:** add `#[serde(default)]` to the stored structs and a test that loads a v0.1.0 policy fixture. On a parse failure, use defaults and raise a visible alert.

---

## High

### SB-11: `manage_users` lets a viewer become an admin

**Where:** `crates/monitor/src/http.rs:468-496`

**Evidence:** a viewer with only `manage_users` set their own role to `admin` and got 200. From the code, they can also create admins, reset an admin's password, or delete all but one.

**Change:** only admins may create, promote, edit or delete admins, and nobody may grant a permission they lack. Alternatively, remove `manage_users` as a viewer permission (see D5).

### SB-12: A password reset leaves old sessions valid

**Where:** `storage.rs:560-568`

**Evidence:** a session created before a password change still worked afterwards. Sessions last 14 days, so a stolen session survives the reset meant to end it.

**Change:** delete the user's sessions in the same transaction as the password change. Also purge expired sessions, which are currently deleted only if someone presents them.

### SB-13: `/mcp` ignores the "require sign-in" setting

**Where:** `http.rs:590-621`

**Evidence:** with anonymous viewing off, `GET /api/v1/summary` returned 401 but `POST /mcp` returned the full fleet summary. The origin check uses `starts_with`, so `http://localhost.evil.example` was accepted. The endpoint is off by default.

**Change:** apply the same view check as other reads, and compare the parsed origin host exactly.

### SB-14: Anonymous visitors can read the full settings

**Where:** `http.rs:330-336`

**Evidence:** with default settings and no sign-in, `GET /api/v1/settings` returned the Telegram chat ID, the last four characters of the token, all node URLs and all thresholds.

**Change:** require the matching `manage_*` permission for each section. Give the dashboard a small public view containing only what it draws.

### SB-15: Login has no throttling and can stall the monitor

**Where:** `storage.rs:630-668`, `auth.rs:35-38`

Password hashing runs while holding the only database lock, on an async worker thread.

**Evidence:** 60 concurrent bad logins were all processed, with no lockout. Worst `/health` latency rose from about 0.5 ms to 1.03 s, and polling uses the same lock. Response times also reveal valid usernames: about 22 ms for a real one and 0.2 ms for an unknown one.

**Change:** hash outside the lock in `spawn_blocking`, limit concurrent attempts, add a per-address delay, and hash a dummy value for unknown users. Raise the 4-character password minimum.

### SB-16: `--allow-from` does not restrict access

**Where:** `scripts/install.sh:163-166`, `crates/node/src/setup.rs:59-73`

The README's headless example pairs `--bind 0.0.0.0:9110` with `--allow-from`, which reads as access control. In fact:

- It only adds a UFW *allow* rule. If UFW is inactive, or already allows the port, nothing is restricted.
- If UFW is not installed, it is skipped without a message.
- The port is fixed at 9110, whatever `--bind` says.
- `seebeck-node setup --non-interactive --allow-from` ignores the value and prints nothing.

**Change:** enforce an `allow_from` list in the node itself. It is configuration, not a secret, so it does not break the node's stateless rule. Until then, fail loudly when the rule cannot be applied.

### SB-17: The CLI and MCP server need direct access to the database file

**Where:** `main.rs:196-205`

The database directory is mode 0750 and owned by `seebeck`.

**Evidence:** an ordinary user running `seebeck status --json` got `unable to open database file`. The same applies to `check` and `mcp`, which are the documented agent interfaces. Adding the user to the `seebeck` group fixed it, but that user can then read the plaintext bot token and password hashes from the file. `SKILL.md` promises agents cannot read Telegram credentials.

**Change:** see D1.

### SB-18: Disabling a dead node leaves the fleet critical forever

**Where:** `core.rs:158-177`, `core.rs:592-619`

**Evidence:** after disabling an offline node, its alert resolved but the fleet stayed `Critical` with one offline host and zero alerts. `check` would keep exiting 11.

Silenced alerts also still count toward fleet status and exit codes. The offline rule in the rollup is fixed at 3 failures and ignores the configured policy (Read).

**Change:** give disabled nodes their own status and leave them out of fleet health. Derive host status from alerts rather than a second set of rules.

### SB-19: History "max" is the maximum of averages, so spikes vanish

**Where:** `storage.rs:1032-1045`, `core.rs:302`

**Evidence:** in a series with one 104 °C reading, the reported maximum was 55.4 °C. The minimum and p95 are affected too. This is the number someone would check after a thermal incident.

**Change:** compute min, average, p95 and max from raw rows. Return min and max per bucket so charts can show peaks. Bucket by time instead of row count, so gaps stay visible.

### SB-20: Stale detection depends on the node's clock

**Where:** `alerts.rs:79-97`

The code subtracts the node's `collected_at` from the monitor's clock.

**Evidence:** a healthy node with a clock 120 s slow raised a stale alert. A frozen node with a clock one hour fast raised nothing in 30 minutes. The plan called for alerting when `collected_at` "stops advancing", which is the better rule.

**Change:** record on the monitor's clock when `collected_at` last changed, and alert on that. Report clock skew as a separate low-severity condition.

### SB-21: GPUs are tracked by position, so one failure renumbers the rest

**Where:** `crates/node/src/collector/mod.rs:88-91`, alert fingerprints in `alerts.rs:207-306`, `gpu_samples` in `storage.rs:179-194`

**Evidence:** with GPU-0, GPU-1 and an AMD card, losing GPU-0 moved GPU-1 to index 0 and the AMD card to index 1. History and alerts then attach to the wrong card. Separately, replacing a GPU with another of a different UUID raised no alert, because only the count is compared (`alerts.rs:361-363`).

**Change:** key samples, alerts and baselines on UUID, falling back to PCI address. Keep the index for display only.

### SB-22: Renaming a node drops its thresholds, silences and history

**Where:** `storage.rs:757-799`, and every table keyed by `host`

**Evidence:** after a rename, a custom 60 °C warning fell back to the global 80 °C with no message, and history was empty. Posting a new node with an existing name overwrote the existing node's URL and returned 201. Deleting a node leaves its override and samples, which a later node of the same name inherits (Read).

**Change:** key everything on `node_id` with foreign keys. Return 409 for a duplicate name.

### SB-23: A hung sensor read freezes the node while `/health` stays ready

**Where:** `crates/node/src/main.rs:116-129`, `crates/node/src/http.rs:79-99`

The sampling loop waits for each collection with no timeout. Driver calls can block when a GPU is failing. The node would then serve its last snapshot indefinitely, and `/health` would still say `ready`. The monitor's stale check should catch this, unless SB-20 hides it.

**Change:** time out each collection, report a `collector_stalled` sensor error, and make `/health` depend on snapshot age. Run NVIDIA and AMD reads independently so one cannot block the other.

---

## Medium

### SB-24: Hysteresis raises critical alerts below the critical threshold

**Where:** `alerts.rs:527-544`

The margin applies to both levels once any alert is firing. **Evidence:** with a warning active, 88.5 °C was marked `Critical` with the text "88.5°C (threshold 90.0°C)". Apply the margin only to the level already reached.

### SB-25: Alert history keeps only the latest incident per alert

**Where:** `storage.rs:196-213`, `storage.rs:1177-1195`

The fingerprint is unique and the row is reused. **Evidence:** five separate incidents left one row. The UI calls this "Alert History". Store one row per incident, with a partial unique index covering only firing rows.

### SB-26: An alert that outlives its silence may never notify

**Where:** `alerts.rs:453-467`

**Evidence:** with re-notify set to 0 (the UI labels this "off"), an alert that began during a silence sent nothing in the 200 minutes after the silence ended. With the default setting it is delayed until 60 minutes after onset (Read). Notify on the first unsilenced cycle if the incident was never announced.

### SB-27: Headless setup rejects Telegram group IDs and other documented flags

**Where:** `main.rs:81-82`, `scripts/install.sh:62`

- `--telegram-chat-id -100...` fails with `unexpected argument '-1'`. Group IDs are negative, and the interactive prompt gives one as its example. Add `allow_hyphen_values`. The `=` form works meanwhile.
- `install.sh monitor --interval` passes `--interval`, but the binary expects `--poll-interval`. It fails after the package is installed, and `--dry-run` does not reveal it.
- Passwords and tokens on the command line are visible in `ps`. The interactive password prompt also echoes (Read). Accept environment variables or a file, and hide the prompt.

### SB-28: Setup writes a broken dashboard link and can erase the chat ID

**Where:** `setup.rs:153-162`

**Evidence:** the default bind produced the link `http://0.0.0.0:8080` in Telegram messages. Re-running setup with only a new token replaced the saved chat ID with an empty string.

An unreadable config file is also silently replaced with defaults, in the node's `setup.rs:17`.

> **Correction (agent:claude, 2026-12-22):** this said the monitor's `setup.rs:29` did the same. That was wrong. When run, the monitor's setup exits with an error and leaves the file alone. Only `seebeck-node setup` replaced it.

### SB-29: CPU usage is overstated on hosts running VMs

**Where:** `crates/node/src/collector/procfs.rs:148-158`

Linux already includes guest time in `user` and `nice`, so summing every field counts it twice. **Evidence:** a 50% guest load was reported as 66.7%. Sum only the first eight fields.

### SB-30: Machines without a CPU sensor alert permanently

**Where:** `crates/node/src/collector/hwmon.rs:68-75`

**Evidence:** a machine with no sensor emits `missing_cpu_temp_sensor` on every sample. With default policy, every VM therefore warns after 60 seconds and repeats hourly. Report absence as a capability, not an error. The baseline check already covers sensors that disappear.

An NVIDIA GPU passed through to a VM or using nouveau would similarly raise a permanent critical `nvml_init_failed` (`nvidia_nvml.rs:38-59`, Read).

> **Verdict (agent:codex, 2026-12-22)** — Agree. The [approved platform roadmap](../PLATFORM-ROADMAP.md) calls for distinguishing unsupported sensors from failed or lost readings during Linux stabilization. Apply the same distinction to the future Windows service. SB-30 remains open.

### SB-31: Suspended AMD GPUs are still read on every sample

**Where:** `crates/node/src/collector/amd_drm.rs:95-140`

The code reads the power state and then reads all sensors anyway. **Evidence:** a fixture card marked `suspended` still had its utilization read. On some kernels such reads wake the card, so polling could stop it from sleeping. That effect needs a real laptop or hybrid GPU to confirm. Skip the reads when suspended.

### SB-32: Alarm settings are not validated

**Where:** `http.rs:347-365`, `storage.rs:277-335`

**Evidence:** a policy with warn 200, crit -5 and hysteresis 500 was accepted, as was an override for a host that does not exist. A cleared number field in the UI is sent as 0 (Read). Validate ranges and `warn < crit` in the protocol crate, and return 404 for unknown hosts.

---

## SB-33: Low-severity items

**Dead or misleading options (Read)**

- Per-node `poll_interval_sec` is stored but never used.
- The MCP `sections` argument is documented in `SKILL.md` but ignored. The `concise` format still returns the full structured payload.
- Telegram links include `/?host=...`, but the UI never reads it.
- Typos widen results instead of failing: `--vendor foo` and `--state foo` return everything, and `users add --role amdin` creates a viewer.
- History for an unknown host returns 200 with no points (Reproduced).
- `compare_hosts` and `search_sensors` include last-known values from offline hosts, and `search_sensors` gives no status or age.

**Web UI (Read unless noted)**

- There is no way to edit or disable a node, change a password, or set per-host thresholds, although the API supports all of these. The plan required per-host overrides.
- Charts silently show only the first 3 hosts and 2 GPUs per host.
- Each refresh makes sequential requests: 12 for one host with one GPU (Reproduced).
- Deleting a node or user has no confirmation.
- `web/src/api.ts` hand-copies the wire types, which `AGENTS.md` forbids.

**Operations and packaging**

- Neither binary handles SIGTERM, which systemd sends on stop. Only Ctrl-C shuts down cleanly (Read).
- Alerts and silences are never pruned. Sample pruning is tied to a count of 360 cycles, not to time (Read).
- The node used 38 MB of memory on this machine, against a 64 MB systemd limit and the plan's 3-8 MB estimate (Reproduced). Check it on a multi-GPU host.
- There is no `LICENSE` file, although MIT is declared. AUR packages use `sha256sums=('SKIP')` for release downloads. The maintainer email and repository URL are placeholders.
- `.deb` packages do not restart the service on upgrade or stop it on removal, and declare no dependencies (Read).
- The web server sends no CSP, `X-Frame-Options` or `nosniff` headers (Reproduced). There is no TLS guidance, and passwords cross the LAN in clear text.

**Documentation and process**

- `cargo fmt --check` fails with 78 differences. `AGENTS.md` lists it as a required check, and the walkthrough does not mention it.
- `AGENTS.md` refers to `cli.rs`, which does not exist. The CLI is about 450 lines inside `main.rs`.
- The UI claims `/api/v1/summary` is under 500 tokens. I estimate about 2,700 for 20 hosts, from a measured 755 bytes for one.
- The project lives under `/mnt/prog/Rust/seebeck` but has no page in `/mnt/prog/llm-wiki`.
  - **Update (agent:codex, 2026-12-22)** — Added the [Seebeck wiki page](../../../../llm-wiki/projects/Rust-seebeck.md) with the platform decision and current verification status.
- It is not in git yet. Do that first, so fixes can be reviewed as diffs.

**Tests**

There are 4 tests in total. The one named for hysteresis never checks hysteresis, and none covers resolve, re-notify, silences, delivery failure, setup or migrations. Most blockers above sit in those gaps.

---

## Findings added by agent:codex

Found by agent:codex on 2026-12-22 while planning the platform roadmap, and confirmed by agent:claude.

### SB-34: One hot reading can fire an alarm that needs a sustained condition

A node that keeps returning the same old sample, or one hot sample followed by failed polls, runs out the `for_sec` timer. The alarm then reports a sustained condition that was seen once.

**Fix:** count a reading only when its `collected_at` changed, and start the timer again after a gap.

### SB-35: More than 200 active alerts can hide a critical one

The fleet summary loads at most 200 active alerts, newest first. An older critical alert drops out, and the fleet can then look better than it is.

**Fix:** never cut off active alerts when working out the status.

### SB-36: A sample that could not be stored still counts as a successful poll

A failed insert is logged and ignored, so a full disk leaves the monitor looking healthy while it records nothing.

**Fix:** a cycle is complete only when its results are stored.

---

## Design decisions I would change

### D1: Make the CLI and MCP server clients of the HTTP API

Today they open the SQLite file. That causes SB-17, contributes to SB-04, and makes the secret isolation promise unenforceable. Use HTTP with a read-only API token, or a Unix socket with group permissions. Keep direct database access for `setup`, `users` and recovery only.

**Cost:** the CLI stops working when the daemon is down. For a health check, that is the correct answer.

### D2: Treat "no data" as its own alert state

Model each alert as `pending → firing → resolved`, plus `no_data`. Only a fresh reading can resolve it. Give each incident its own row and send notifications through an outbox. This one change covers SB-01, SB-02, SB-03, SB-25 and SB-26.

### D3: Use stable identities

Key on node ID and GPU UUID everywhere, and treat names and indexes as labels. This covers SB-21 and SB-22. It changes the schema, so do it before real data accumulates.

### D4: Judge freshness only by the monitor's clock

Node timestamps are useful for detecting change and skew, not for measuring age. This covers SB-20 and supports SB-04.

### D5: Make the defaults safe

The monitor listens on all interfaces, allows anonymous viewing, and lets the first visitor create the admin account. Together, anyone on the LAN can claim a fresh install. I would:

- print a one-time setup code to the log and require it to create the first admin
- leave anonymous viewing as an explicit choice during setup
- replace the six viewer permissions with three roles (viewer, operator, admin), unless someone needs the finer control

The owner approved anonymous viewing and per-user permissions in the plan, so this needs the owner's decision.

### D6: Store per-host overrides as differences

An override is a full copy of the policy, so later global changes never reach that host. Store only the changed fields and merge on read, with serde defaults (SB-10).

### D7: Add a way to notice that the monitor itself has failed

No alert can report the monitor's own death. Ping an external heartbeat URL after each successful cycle, and add systemd `WatchdogSec` tied to the poll loop.

### D8: Use the official MCP SDK, or test against it

The plan specified `rmcp`, but the server is hand-written. Hand-written is acceptable for six read-only tools if CI runs a real client against it. SB-07 shows why that test is needed.

### D9: Implement the rollups or drop them from the plan

The planned 5-minute rollups do not exist. They are not needed for speed: a 30-day query over 259,200 rows took 67 ms. If retention stays at 30 days, drop them. If it grows, store min, average and max per bucket.

## Worth keeping

- The GET-only node with no thresholds or secrets. The restriction is enforced in one place and tested.
- A shared protocol crate, and the collector behind a single `collect()` call. Both made this review's tests easy to write.
- Injected clock, fetcher and notifier in `MonitorCore`.
- Hashed session tokens, Argon2id, `HttpOnly` and `SameSite=Strict` cookies, and the last-admin guard.

## Checked and found fine

Listed so nobody repeats the work:

- NVML loads `libnvidia-ml.so.1`, so no NVIDIA development package is needed.
- Node-supplied text is escaped in the UI. I found no script injection path by reading.
- `cargo test`, clippy with `-D warnings`, `npm run typecheck`, `npm audit` and shellcheck all pass.
- Long history queries are fast enough (see D9).

## Not tested

- Real AMD, mixed or multi-GPU hosts. This machine has one RTX 3080.
- NVIDIA hosts with no display session. `NoNewPrivileges` may stop `nvidia-modprobe` from creating the device files the node needs.
- Recovery after an NVIDIA GPU is lost. The node re-initializes NVML only if the device count call fails, which may not happen.
- Real Telegram delivery, `makepkg`, `.deb` builds and the release workflow.

## Suggested order of work

1. Put the project in git, run `cargo fmt`, and add CI for tests and clippy.
2. SB-05, a small fix for a secret leak.
3. SB-06, SB-09 and SB-27, so a fresh install works.
4. D3, then D2, which between them resolve seven findings. Both change the schema.
5. SB-04 with D7, and SB-10.
6. SB-07 with a real-client test, then D1.
7. SB-11 to SB-16, before exposing the monitor beyond a trusted network.
