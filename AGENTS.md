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
  - **Hard invariant:** `seebeck-node` NEVER stores alarm thresholds, alert state, or credentials, and NEVER exposes `POST`, `PUT`, `DELETE`, or `PATCH` endpoints (all non-`GET`/`HEAD` requests MUST return `405 Method Not Allowed` with `Allow: GET, HEAD`).
- `crates/monitor` (`seebeck`): Central aggregator, SQLite WAL store, alert engine, Telegram notifier, embedded Web UI, agent CLI, and MCP server.
  - `MonitorCore` is the single deep module owning polling, SQLite persistence/rollups, alarm evaluation, Telegram delivery, and RBAC.
  - `cli.rs`, `http.rs`, and `mcp.rs` are thin adapters over `MonitorCore`.
  - **Hard security invariants:** `telegram.bot_token` and `users.password_hash` are NEVER returned in any `GET` response, CLI `--json` output, or MCP tool. All MCP tools are strictly read-only (`readOnlyHint: true`). The last remaining `admin` user cannot be demoted or deleted.
- `web/`: Lightweight TypeScript + Vite SPA compiled into `web/dist/` and embedded into `seebeck` via `rust-embed`.

## Commands

```bash
# Rust tests & lint
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check

# Web UI build
cd web && npm run typecheck && npm run build

# Schema & agent inspection
cargo run -p seebeck -- schema
cargo run -p seebeck-node -- doctor --json
```
