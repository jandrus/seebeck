---
name: seebeck
description: Monitor heterogeneous Linux hosts (Intel/AMD CPUs, NVIDIA/AMD/mixed GPUs, RAM, thermals, VRAM, disk space, NVMe temperature, sensor errors, and firing alerts) via the seebeck CLI (--json), MCP server (seebeck mcp), or read-only HTTP GET API. Use whenever checking server temperatures, GPU/VRAM load, free disk space, hardware health, or active fleet alarms.
---

# Seebeck Fleet Hardware Monitor

Seebeck is a read-only agent telemetry interface over a Linux hardware fleet (`seebeck-node` HTTP `GET` daemons aggregated by the central `seebeck` monitor).

## Triage Workflow (Token-Efficient)

Always start narrow and drill down only on unhealthy or relevant machines:

1. **Fleet snapshot first** (anomalies and firing alerts are hoisted to the top). Read `problems` too: it says when the monitor itself is failing, for example when notifications cannot be delivered:
   - CLI: `seebeck status --json`
   - MCP: `get_fleet_summary` (default `response_format: "concise"`)
   - HTTP: `GET http://<monitor>:8080/api/v1/summary`
2. **Drill down on anomalous hosts only:**
   - CLI: `seebeck host <hostname> --json`
   - MCP: `inspect_host(host="<hostname>", sections=["cpu", "gpu", "disks", "alerts"])`
   - HTTP: `GET http://<monitor>:8080/api/v1/hosts/<hostname>`
3. **Check trends or cross-fleet hotspots:**
   - CLI: `seebeck history <hostname> --metric gpu_temp_c --gpu 0 --window 1h --json`
   - CLI, disks: `seebeck disks --host <hostname> --json`, `seebeck history <hostname> --metric disk_used_pct --disk /data --window 7d --json`
   - MCP: `query_metric_history`, `compare_hosts`, `search_sensors`, `list_alerts`
4. **Exit-code health probes (for scripts / automated checks):**
   - `seebeck check --json` exits `0` (healthy), `1` (the monitor does not answer, or nothing is known yet), `2` (usage error), `10` (a warning alert or a problem with the monitor), `11` (critical alert firing, including an offline host). Pass `--nagios-exit-codes` for Nagios (`0/1/2/3`).

## Machine Contracts & Guardrails

- Run `seebeck schema` for the exact Draft 2020-12 JSON Schema of all responses.
- Both `seebeck-node` and all agent MCP/CLI query interfaces are **strictly read-only** — agents cannot alter alarm thresholds, silence alerts, modify users, or read Telegram or mailbox credentials.
- The CLI and `seebeck mcp` talk to the running monitor over a local socket. "You may not talk to the Seebeck monitor" means the user is not in the `seebeck` group. Report that and do not work around it with sudo.
- Never read missing data as good news. A host with status `stale` or `offline` shows its last known values, and `data_age_sec` says how old they are. An alert with `no_data` is still open, but has no fresh reading behind it.
- `unsupported` lists readings the hardware does not have. That is not a fault.
- Check `sensor_errors` on any degraded host: `nvml_init_failed` indicates an NVIDIA driver crash on a box with an NVIDIA PCI GPU; `hardware_dropped` indicates a previously seen GPU, NVMe drive or CPU thermal sensor vanished.
- Disks are the local file systems and NVMe drives of a host. Network drives (SMB, NFS and others) are left out on purpose. Without `filesystems` or `nvme` the node does not report them, which does not mean there are none. `complete: false` means that something could not be read and may be missing from the list.
- `disk_space` fires at a percentage only when little space is left as well, so a large disk can be 95 % full without an alert. `disk_not_mounted` means that a file system that was mounted before is gone.
