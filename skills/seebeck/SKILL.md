---
name: seebeck
description: Monitor heterogeneous Linux hosts (Intel/AMD CPUs, NVIDIA/AMD/mixed GPUs, RAM, thermals, VRAM, sensor errors, and firing alerts) via the seebeck CLI (--json), MCP server (seebeck mcp), or read-only HTTP GET API. Use whenever checking server temperatures, GPU/VRAM load, hardware health, or active fleet alarms.
---

# Seebeck Fleet Hardware Monitor

Seebeck is a read-only agent telemetry interface over a Linux hardware fleet (`seebeck-node` HTTP `GET` daemons aggregated by the central `seebeck` monitor).

## Triage Workflow (Token-Efficient)

Always start narrow and drill down only on unhealthy or relevant machines:

1. **Fleet snapshot first** (anomalies and firing alerts are hoisted to the top):
   - CLI: `seebeck status --json`
   - MCP: `get_fleet_summary` (default `response_format: "concise"`)
   - HTTP: `GET http://<monitor>:8080/api/v1/summary`
2. **Drill down on anomalous hosts only:**
   - CLI: `seebeck host <hostname> --json`
   - MCP: `inspect_host(host="<hostname>", sections=["cpu", "gpu", "alerts"])`
   - HTTP: `GET http://<monitor>:8080/api/v1/hosts/<hostname>`
3. **Check trends or cross-fleet hotspots:**
   - CLI: `seebeck history <hostname> --metric gpu_temp_c --gpu 0 --window 1h --json`
   - MCP: `query_metric_history`, `compare_hosts`, `search_sensors`, `list_alerts`
4. **Exit-code health probes (for scripts / automated checks):**
   - `seebeck check --json` exits `0` (healthy), `1` (runtime/DB error), `2` (usage error), `10` (warning alert firing), `11` (critical alert firing or host offline). Pass `--nagios-exit-codes` for Nagios (`0/1/2/3`).

## Machine Contracts & Guardrails

- Run `seebeck schema` for the exact Draft 2020-12 JSON Schema of all responses.
- Both `seebeck-node` and all agent MCP/CLI query interfaces are **strictly read-only** — agents cannot alter alarm thresholds, silence alerts, modify users, or read Telegram credentials.
- Check `sensor_errors` on any degraded host: `nvml_init_failed` indicates an NVIDIA driver crash on a box with an NVIDIA PCI GPU; `hardware_dropped` indicates a previously seen GPU or CPU thermal sensor vanished.
