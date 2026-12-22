# Linux fixes implementation plan

> **For agentic workers:** use superpowers:executing-plans to work through this
> task by task. The spec is `docs/reviews/2026-12-22-end-to-end-review.md`
> (findings SB-01 to SB-33, designs D1 to D9). This file records the decisions
> and the order. It does not repeat the code.

**Goal:** make Seebeck safe to rely on for alerting on Linux by fixing the review findings.

**Architecture:** the monitor process is the only owner of the SQLite file. The
CLI and MCP server reach it over a local read-only Unix socket. Everything
stored per host is keyed by node id. The alert engine works on observations
(breach, clear, no data), and only a fresh reading can fire or resolve an alert.
Notifications go through a queue in the same transaction as the alert change.

**Tech stack:** Rust 2024, axum 0.8, rusqlite 0.37, reqwest 0.12, schemars 1, vanilla TypeScript and Vite.

## Global constraints

- `seebeck-node` never stores thresholds, alert state or credentials, and answers
  every method other than GET and HEAD with 405 and `Allow: GET, HEAD`.
- `telegram.bot_token` and `users.password_hash` never appear in any GET response,
  CLI `--json` output, MCP output, error message or log line.
- MCP tools are read-only. The last admin cannot be demoted or deleted.
- Wire types live only in `crates/protocol`. The web types are generated from it.
- `TelemetryCollector::collect()` stays the node's entry point, and OS-specific
  reads sit behind it (docs/PLATFORM-ROADMAP.md).
- Required checks: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --check`, `cd web && npm run typecheck && npm run build`.
- Anonymous viewing and per-user permissions stay as they are. Windows is not part of this plan.

## Decisions

**Alerts (SB-01, 02, 18, 20, 24, 25, 26)**

- A rule produces `Breach`, `Clear` or `NoData`. Only `Clear` from a fresh reading
  resolves an alert. `NoData` holds it and marks it `no_data` once the last
  evidence is older than the stale limit.
- A reading is fresh when the poll succeeded and the node's `collected_at`
  changed. The same reading seen twice counts once, so a frozen node cannot run
  out a `for_sec` timer.
- Warning and critical have separate `for_sec` timers. Hysteresis applies only to
  the level already reached.
- An incident is announced on its first unsilenced cycle, again if its severity
  rises above what was announced, and then at the re-notify interval.
- Each incident is its own row. A partial unique index allows one firing row per
  fingerprint.
- Disabling a host or a rule, or removing a device from the baseline, closes the
  alert with that reason and sends no "resolved" message.
- Staleness is timed on the monitor's clock. Clock skew is its own warning.

**Notifications (SB-03):** queued with the alert change, delivered by a separate
task, combined per batch, retried with backoff, `retry_after` honoured, dropped
after 48 hours.

**Policy (SB-10, SB-32, D6):** missing fields take their defaults. An unreadable
field keeps the last valid value held in memory, otherwise the default for that
field only, and is reported as a monitor problem. Host overrides store only
differences. Both are validated in the protocol crate.

**Status (SB-04, SB-18, D7):** host and fleet status come from unsilenced alerts
and data age. New host states are `stale`, `pending` and `disabled`. Fleet status
is `unknown` when polling has stopped or no host is configured. `check` exits 1 for it.

**Storage (SB-21, SB-22, D3):** schema v2, migrated from v1 after a backup copy.
GPUs are keyed by UUID, then PCI address.

**Access (SB-11 to SB-15, D5):** creating the first admin in the browser needs a
single-use code from the server's log or `sudo seebeck setup-code`. A user can only manage accounts whose permissions they
hold themselves. Each settings section needs its own permission.

**Database ownership (SB-06, SB-17, D1):** `setup` and `users` run as root switch
to the owner of the state directory before opening the database. Everything else
uses `/run/seebeck/monitor.sock` (mode 0660, group `seebeck`).

**Node (SB-16, 23, 29, 30, 31):** one thread per sensor source, so a hung driver
blocks only itself and never piles up. A stalled source keeps its device list
but reports no readings. `allow_from` is enforced by the node.

**Deferred:** D8 (`rmcp`; the existing server is kept and tested against the
official SDK) and D9 (long-term rollups).

## Tasks

- [ ] 1. Protocol types, validation, override merging, one schema document, generated web types
- [ ] 2. Node: sources behind the collector, sampler threads, `allow_from`, SB-29/30/31, SIGTERM, watchdog
- [ ] 3. Small urgent monitor fixes: SB-05, SB-27, SB-28
- [ ] 4. Storage v2 and migration
- [ ] 5. Alert engine and notification queue
- [ ] 6. Status, health, supervision, retention
- [ ] 7. Sign-in and permissions
- [ ] 8. Socket, CLI client, MCP, OpenAPI, history
- [ ] 9. Web UI
- [ ] 10. Packaging, installer, CI
- [ ] 11. Review status, README, AGENTS.md, SKILL.md, wiki, tracker
