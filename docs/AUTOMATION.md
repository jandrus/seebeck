# Scripts and AI agents

There are four ways to read Seebeck without the web page: the command line, an MCP server, an agent skill and HTTP. Everything on this page only reads. It cannot change limits, mute alerts, or show passwords and tokens.

- [Command line](#command-line)
- [Exit codes](#exit-codes)
- [MCP server](#mcp-server)
- [Agent skill](#agent-skill)
- [HTTP](#http)

The command line and the MCP server run on the monitor's machine and ask the running monitor over a local socket. They do not open the database. If the monitor runs as a system service, your user must be in the `seebeck` group: run `sudo usermod -aG seebeck $USER`, then sign out and in again.

The examples use `seebeck` as an installed command. In a trial from the source folder, write `./target/release/seebeck`. The commands `serve`, `setup`, `setup-code` and `users` manage the monitor itself and are not for agents.

## Command line

```bash
seebeck status                # all machines, problems first
seebeck hosts                 # one line for each machine
seebeck host rig-01           # everything about one machine
seebeck gpus --vendor amd     # all GPUs, or those of one vendor or host
seebeck disks --host rig-01   # local disks and NVMe drives
seebeck alerts --state all    # open and past alerts
seebeck history rig-01 --metric gpu_temp_c --gpu 0 --window 1h
seebeck history rig-01 --metric disk_used_pct --disk /data --window 7d
seebeck check                 # state as an exit code
seebeck doctor                # is Seebeck itself set up and working?
seebeck schema                # JSON Schema of every answer (Draft 2020-12)
```

Add `--json` to get JSON on standard output. Messages for people go to standard error.

`history` knows these metrics: `cpu_temp_c`, `cpu_pct`, `mem_pct`, `latency_ms`, `gpu_temp_c`, `gpu_hotspot_temp_c`, `gpu_util_pct`, `gpu_vram_pct`, `gpu_power_watts`, `disk_used_pct`, `disk_inodes_pct`, `nvme_temp_c`. For the last three, `--disk` takes a path, a drive name such as `nvme0`, or an id. An alert about a disk or a GPU carries that id as `device_id`. The window is a number with `m`, `h` or `d`, up to 90 days.

A machine without `filesystems` in an answer has not reported its disks, for example because its node is older. That does not mean it has none. `complete: false` means that a disk may be missing from the list.

## Exit codes

| State | `seebeck check` | `seebeck check --nagios-exit-codes` |
|---|---|---|
| Healthy | `0` | `0` |
| Warning, or a problem with the monitor itself | `10` | `1` |
| Critical, or a machine is offline | `11` | `2` |
| Error, or the state is not known | `1` | `3` |

A mistake in the command itself gives `2`.

A script that acts only on a critical state:

```bash
seebeck check
if [ $? -eq 11 ]; then
  echo "a machine needs help"
fi
```

## MCP server

`seebeck mcp` speaks MCP over standard input and output. Add it to your agent's settings:

```json
{ "mcpServers": { "seebeck": { "command": "seebeck", "args": ["mcp"] } } }
```

| Tool | Answers |
|---|---|
| `get_fleet_summary` | How are all machines? Problems come first |
| `inspect_host` | What is the state of this machine, with its GPUs and disks? |
| `list_alerts` | Which alerts are open or have ended? |
| `query_metric_history` | How did a value change over time? |
| `compare_hosts` | Which machines are the hottest, busiest or fullest? |
| `search_sensors` | Which CPUs or GPUs match these conditions? |

All six are marked as read-only (`readOnlyHint: true`).

## Agent skill

```bash
seebeck skill install   # writes ~/.agents/skills/seebeck/SKILL.md
seebeck skill print     # shows it
```

The [skill](../skills/seebeck/SKILL.md) tells an agent how to go from the overview to the cause, and how to read missing data. Use `--target` for another skills folder.

## HTTP

The monitor answers on its web address:

| Address | Content |
|---|---|
| `GET /api/v1/summary` | all machines, problems first |
| `GET /api/v1/hosts`, `GET /api/v1/hosts/{host}` | machines, one machine |
| `GET /api/v1/hosts/{host}/history` | history of one value |
| `GET /api/v1/gpus` | all GPUs |
| `GET /api/v1/disks` | local disks and NVMe drives of all machines, or of one with `?host=` |
| `GET /api/v1/alerts?state=firing` | open alerts |
| `GET /api/v1/health` | state of the monitor itself, 503 when it is not monitoring |
| `GET /llms.txt` | instructions for agents |
| `GET /openapi.json` | description of every address |

The readings follow the same rule as the dashboard: without an account you get them only while [anyone may view it](INSTALLATION.md#security).

Each node answers on its own port, 9110 by default: `/api/v1/telemetry`, `/api/v1/summary`, `/health`, `/metrics` (Prometheus text format), `/llms.txt` and `/openapi.json`. A node accepts only `GET` and `HEAD`.
