# Seebeck

**Agent-first, zero-Docker Linux hardware fleet monitor** written in Pure Rust.

Named after the **Seebeck thermoelectric effect** (how thermocouples convert heat across metal junctions into a measurable signal), Seebeck splits monitoring cleanly into two native binaries:

- **`seebeck-node`** — Stateless, strictly **HTTP `GET`/`HEAD`-only** daemon installed on every monitored Linux machine. Zero stored thresholds, zero secrets, zero ROCm/CUDA/DCGM dependencies. Collects `% CPU`, `% RAM`, Intel (`coretemp`) & AMD (`k10temp`/`zenpower`) CPU temperatures, NVIDIA GPUs (runtime `dlopen` of `libnvidia-ml.so.1`), AMD GPUs (mainline Linux kernel `amdgpu` DRM sysfs + `hwmon`), mixed NVIDIA + AMD hosts, and structured `sensor_errors[]`.
- **`seebeck`** (`seebeck-monitor`) — Single native binary running on 1 central Linux host with embedded **SQLite WAL** history, embedded dark **Web UI** (`rust-embed`), full Web UI configuration (Telegram bot token, all alarm conditions, offline & sensor-error notifications, node management, and RBAC users with initial `admin` + `viewer` accounts with editable permissions), **Telegram** alerting, agent-first **CLI (`--json`, `--schema`, `check`)**, **read-only MCP server (`seebeck mcp`)**, and bundled **Agent Skill (`seebeck skill install`)**.

## Platform roadmap

Linux x86-64 and ARM64 are the primary targets for both Rust programs. Windows
x86-64 is planned after Linux stabilization. The first Windows trial will pair
a Windows node with the Linux monitor and verify temperatures before sign-in.
See the [platform roadmap](docs/PLATFORM-ROADMAP.md) for current testing status
and hardware requirements.

## Quick Start (Local Development / Pilot)

```bash
# 1. Build embedded Web UI
cd web && npm install && npm run build && cd ..

# 2. Build & test Rust workspace
cargo test --workspace
cargo build --release --workspace

# 3. Inspect local machine hardware (node)
./target/release/seebeck-node doctor --json
./target/release/seebeck-node snapshot --json

# 4. Run node (strictly read-only HTTP GET on :9110)
./target/release/seebeck-node serve --bind 127.0.0.1:9110

# 5. Run central monitor (Web UI + API on :8080)
./target/release/seebeck serve --db ./seebeck.db --bind 127.0.0.1:8080
```

Open `http://127.0.0.1:8080` to create your initial `admin` account, add your `seebeck-node` URLs, set alarm thresholds, configure Telegram alerts, and add `viewer` users with customizable permissions.

## Native Linux Installation (AUR & Debian/Ubuntu APT)

### One-Command Installer & Setup Wizard

```bash
# On each monitored Linux node:
sudo ./scripts/install.sh node

# On the single central monitor machine:
sudo ./scripts/install.sh monitor

# Headless / agentic deployment (zero prompts):
sudo ./scripts/install.sh node --non-interactive --bind 0.0.0.0:9110 --allow-from 10.0.1.5
```

- **Arch / CachyOS AUR:** PKGBUILDs live in `packaging/aur/` (`seebeck`, `seebeck-node-bin`, `seebeck-monitor-bin`).
- **Debian / Ubuntu APT:** `.deb` specs live in `packaging/nfpm/`, published as a GPG-signed DEB822 APT repository via `.github/workflows/release.yml`.

## Agentic Interfaces (Read-Only)

- **CLI (`--json` + deterministic exit codes):**
  ```bash
  seebeck status --json
  seebeck host rig-01 --json
  seebeck history rig-01 --metric gpu_temp_c --gpu 0 --window 1h --json
  seebeck check --json          # 0=healthy, 1=error, 10=warning, 11=critical
  seebeck schema                # Draft 2020-12 JSON Schema
  seebeck skill install         # installs ~/.agents/skills/seebeck/SKILL.md
  ```
- **MCP Server (`stdio`):**
  ```json
  { "mcpServers": { "seebeck": { "command": "seebeck", "args": ["mcp"] } } }
  ```
- **HTTP `GET` Discovery:** `GET /api/v1/summary`, `GET /llms.txt`, `GET /openapi.json`.
