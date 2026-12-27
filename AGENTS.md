# Seebeck

Agent-first, zero-Docker Linux hardware monitoring suite (`seebeck-node` + `seebeck` monitor).

## Platform direction

Follow the [approved platform roadmap](docs/PLATFORM-ROADMAP.md). Keep the node
and monitor in Rust. During Linux x86-64 and ARM64 work, isolate OS-specific
collection behind `TelemetryCollector` and distinguish unsupported sensors from
failed or stale readings. Keep one protocol across platforms. Windows x86-64
implementation follows Linux stabilization. Verify unattended temperature
collection before claiming Windows support.

## Workspace Layout & Seams

- `crates/protocol` (`seebeck-protocol`): Single source of truth for telemetry, summaries, alerts, settings, users/RBAC, and Draft 2020-12 JSON Schemas (`schemars`). Never duplicate wire contracts manually.
- `crates/node` (`seebeck-node`): Stateless, strictly read-only HTTP `GET`/`HEAD` node daemon.
  - `TelemetryCollector` is the deep module behind a single `collect()` interface, hiding swappable Linux adapters (`procfs`, `hwmon`, `amd_drm`, `nvidia_nvml`).
  - Every sensor source runs on its own thread (`sampler.rs`), so a stuck driver cannot hold up the others.
  - **Hard invariant:** `seebeck-node` NEVER stores alarm thresholds, alert state, or credentials, and NEVER exposes `POST`, `PUT`, `DELETE`, or `PATCH` endpoints (all non-`GET`/`HEAD` requests MUST return `405 Method Not Allowed` with `Allow: GET, HEAD`).
- `crates/monitor` (`seebeck`): Central aggregator, SQLite WAL store, alert engine, Telegram and email notifiers, embedded Web UI, agent CLI, and MCP server.
  - `MonitorCore` (`core.rs`, `fleet.rs`, `delivery.rs`, `commands.rs`, `alerts.rs`, `rules.rs`, `limits.rs`, `storage/`) is the single deep module owning polling, SQLite persistence, alarm evaluation, Telegram and email delivery, and RBAC.
  - `http.rs` is a thin adapter over `MonitorCore`. `cli.rs` and `mcp.rs` are clients of the running monitor through its local read-only socket (`client.rs`). Only `serve`, `setup`, `setup-code` and `users` open the database.
  - Per-host data is keyed by node id, and GPU data by device id. Names and positions are labels that can change.
  - **Alert rules:** missing data is never good news. Only a fresh reading resolves an alert. An alert change and its notifications are written in one transaction.
  - **Alert limits:** each machine has a complete policy of its own, copied from the defaults when it is added. A device replaces whole rules of its machine (`DeviceRules`), never single numbers. Changes name the `revision` they are based on, and an old one is refused with 409.
  - **The page predicts alerts** (`web/src/limits.ts`), so it repeats the levels of `rules.rs`. `crates/monitor/src/tests/fixtures/levels.json` holds cases that both sides must pass: extend it when a level is computed differently. `web/src/policy.ts` describes every rule and repeats the ranges of `AlarmPolicy::validate`.
  - **Channels:** Telegram and email each have their own queue, retries and record of what they announced (`Channel`). One failing never delays or silences the other.
  - **Telegram commands** (`commands.rs`) only read, are answered only in the configured chat, and show no more than `ReadScope::of(None)`. The list in `README.md` and `docs/ALERTS.md` must match `COMMANDS`; a test compares them.
  - **One word for one thing** in everything people read: an *alert*, never an alarm, and to *mute* it. The code, the command line and the HTTP API keep `alarm` and `silence` in their names.
  - **Tables on phones** become cards (`web/src/readings.ts`): give each cell of a new column a `data-label` or one of the classes named there.
  - **Sorting tables** (`web/src/sort.ts`, `sort-views.ts`): every table has a list of its columns, and the first one is its usual order. A new column needs an entry there, with `reading: true` if it changes all the time, so that old readings of silent hosts stay below current ones in both directions. Draw heads with `headOf`, rows with `ordered`, and the place in the frame with `tablePlace`, which brings the bar for phones. The table of alert limits is not sorted: its groups have a fixed order.
  - **Telegram texts** (`wording.rs`) are put together from the fields of an alarm, with the part and its reading in the first two lines. Changing a sentence in `rules.rs` can break that; `tests/wording.rs` covers every kind of alarm.
  - **Stored times:** SQL compares them as text, so write every one with `db_time()`, never with the date library's own format.
  - A schema change needs a migration step in `storage/` and a test that starts from the old schema (`tests/fixtures/`).
  - **Hard security invariants:** `telegram.bot_token`, the mailbox password and `users.password_hash` are NEVER returned in any `GET` response, CLI `--json` output, or MCP tool. The mailbox password is only sent to the server, port and encryption it was entered for. All MCP tools are strictly read-only (`readOnlyHint: true`). The last remaining `admin` user cannot be demoted or deleted.
- `web/`: Lightweight TypeScript + Vite SPA compiled into `web/dist/` and embedded into `seebeck` via `rust-embed`. `src/protocol.gen.ts` is generated from `crates/protocol`; a test fails when it is out of date.

## Commands

```bash
# Rust tests & lint
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check

# Web UI build (needed before cargo, which embeds web/dist)
cd web && npm run typecheck && npm test && npm run build

# After adding, removing or updating a dependency
./scripts/third-party-notices.py

# After changing how disks are found or the node's service file (needs QEMU, formats only
# the disks of the throwaway machine it makes; about ten minutes from an empty folder)
./scripts/test-disks-qemu.sh

# Nix packages and the NixOS services, in three virtual machines (needs Nix and KVM)
nix flake check -L

# Schema & agent inspection
cargo run -p seebeck -- schema
cargo run -p seebeck-node -- doctor --json
```
