<img src="web/public/logo.svg" width="96" height="96" alt="">

# Seebeck

**Agent-first, zero-Docker Linux hardware fleet monitor** written in Pure Rust.

Named after the **Seebeck thermoelectric effect** (how thermocouples convert heat across metal junctions into a measurable signal), Seebeck splits monitoring cleanly into two native binaries:

- **`seebeck-node`** — Stateless, strictly **HTTP `GET`/`HEAD`-only** daemon installed on every monitored Linux machine. Zero stored thresholds, zero secrets, zero ROCm/CUDA/DCGM dependencies. Collects `% CPU`, `% RAM`, Intel (`coretemp`) & AMD (`k10temp`/`zenpower`) CPU temperatures, NVIDIA GPUs (runtime `dlopen` of `libnvidia-ml.so.1`), AMD GPUs (mainline Linux kernel `amdgpu` DRM sysfs + `hwmon`), mixed NVIDIA + AMD hosts, and structured `sensor_errors[]`.
- **`seebeck`** (`seebeck-monitor`) — Single native binary running on 1 central Linux host with embedded **SQLite WAL** history, embedded dark **Web UI** (`rust-embed`), full Web UI configuration (Telegram and email, all alarm conditions, offline & sensor-error notifications, node management, and RBAC users with initial `admin` + `viewer` accounts with editable permissions), **Telegram** and **email** alerting, agent-first **CLI (`--json`, `--schema`, `check`)**, **read-only MCP server (`seebeck mcp`)**, and bundled **Agent Skill (`seebeck skill install`)**.

## Platform roadmap

Linux x86-64 and ARM64 are the primary targets for both Rust programs. Windows
x86-64 is planned after Linux stabilization. The first Windows trial will pair
a Windows node with the Linux monitor and verify temperatures before sign-in.
See the [platform roadmap](docs/PLATFORM-ROADMAP.md) for current testing status
and hardware requirements.

## Quick Start (Local Development / Pilot)

```bash
# 1. Build embedded Web UI
cd web && npm ci && npm run build && cd ..   # first: the monitor embeds web/dist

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

The monitor prints a one-time **setup code** in its log. Open `http://127.0.0.1:8080` and enter it to create your initial `admin` account. Then add your `seebeck-node` URLs, set alarm thresholds, turn on Telegram or email alerts, and add `viewer` users with customizable permissions.

### Email alerts

Seebeck sends email through a mailbox you already have. Open **Settings → Email** in the Web UI and enter the mail server, your username and password, and who gets the alerts. **Save and send a test** shows at once whether it works.

| Mailbox | Server | Port | Encryption | Password |
|---|---|---|---|---|
| Gmail | `smtp.gmail.com` | 587 | STARTTLS | an [app password](https://support.google.com/accounts/answer/185833), which needs 2-Step Verification |
| Your own or a company server | ask its administrator | 587 or 465 | STARTTLS or TLS | the one of that mailbox |

- Microsoft is ending password sign-in for sending mail (SMTP AUTH) in Microsoft 365, so those mailboxes may refuse. Signing in with Microsoft is not supported yet.
- A mail server with a private certificate works when the monitor's machine trusts its authority.
- After one email, the next one follows a minute later at the earliest and covers everything that happened in between.
- The password is stored in the monitor's database, which only its service account can read. The API, CLI and logs never show it.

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

After installing the monitor:

- **First administrator:** pass `--admin-user` and `--admin-password-file` to the installer, or run `sudo seebeck setup-code` and enter the code in the web UI.
- **CLI and MCP without sudo:** `sudo usermod -aG seebeck $USER`, then sign out and in again. Members of the `seebeck` group can read the whole fleet's status, but change nothing.
- **Who can read a node:** `--allow-from` takes the monitor's address, or networks. The node itself refuses everyone else. Without it, anyone who can reach the port can read the hardware data. `--allow-from any` removes an earlier limit.

- **Arch / CachyOS AUR:** PKGBUILDs live in `packaging/aur/` (`seebeck`, `seebeck-node-bin`, `seebeck-monitor-bin`).
- **Debian / Ubuntu APT:** `.deb` specs live in `packaging/nfpm/`, published as a GPG-signed DEB822 APT repository via `.github/workflows/release.yml`.

### Upgrading from v0.1.0

Upgrade the nodes and the monitor. The first start of the new monitor converts the database and keeps the old one next to it as `monitor.db.v1-backup`. If v0.1.0 left the database owned by root, run `sudo seebeck setup` once to repair that.

### Encryption

The web UI is plain HTTP, so on a network you do not trust, passwords can be read in transit. Bind the monitor to `127.0.0.1:8080` and put a reverse proxy with TLS in front of it, such as Caddy or nginx. Sign-in attempts are limited per client address, and behind a proxy all clients share one address, so someone guessing passwords can slow down sign-in for everybody.

### Knowing that the monitor itself is alive

A dead monitor cannot send an alert. systemd restarts it if it crashes or its polling stops. To notice a dead machine, run `seebeck check` or request `GET /api/v1/health` (503 when it is not monitoring) from another system, such as Nagios or an uptime checker.

## Agentic Interfaces (Read-Only)

The CLI and the MCP server ask the running monitor over a local socket. They do not open the database.

- **CLI (`--json` + deterministic exit codes):**
  ```bash
  seebeck status --json
  seebeck host rig-01 --json
  seebeck history rig-01 --metric gpu_temp_c --gpu 0 --window 1h --json
  seebeck check --json          # 0=healthy, 1=error or unknown, 10=warning, 11=critical
  seebeck schema                # Draft 2020-12 JSON Schema
  seebeck skill install         # installs ~/.agents/skills/seebeck/SKILL.md
  ```
- **MCP Server (`stdio`):**
  ```json
  { "mcpServers": { "seebeck": { "command": "seebeck", "args": ["mcp"] } } }
  ```
- **HTTP `GET` Discovery:** `GET /api/v1/summary`, `GET /llms.txt`, `GET /openapi.json`.

## License

Seebeck is free software under the [GNU Affero General Public License, version 3](LICENSE). [NOTICE](NOTICE) adds permission to combine it with NVIDIA's management library. [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES) lists the components built into it, with their licenses.

You may use it for free, also at work. If you pass it on, or let others use a changed version over a network, you must offer them the source code under the same license.
