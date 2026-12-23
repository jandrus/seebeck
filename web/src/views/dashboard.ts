import { api } from "../api";
import { chartHolder, drawChart, type ChartData } from "../charts";
import { diskAlert, diskSources, fullest, fullness, shortened, size } from "../disks";
import { byId, flag, html, toast, type Html } from "../dom";
import { count, gib, isReporting, KIND_LABELS, readingAge, statusPill } from "../format";
import type {
  AlarmPolicy,
  AlertConditionKind,
  AlertSeverity,
  AnomalyItem,
  FleetGpuEntry,
  HostDisks,
  HostRollup,
  ThresholdPair,
} from "../protocol.gen";
import { windowSeconds, type Series } from "../series";
import { can, state } from "../state";
import { chooseHost, refresh, showView } from "../app";
import type { View } from "../view";

// ---- Charts --------------------------------------------------------------

type LevelKey = "cpu_temp" | "gpu_temp" | "gpu_hotspot_temp" | "cpu_usage_pct" | "memory_usage_pct" | "gpu_vram_pct" | "nvme_temp";

/** The rule that limits each kind of reading. Disk space is judged by its alerts alone. */
const LIMITS: Partial<Record<AlertConditionKind, LevelKey>> = {
  cpu_temp: "cpu_temp",
  gpu_temp: "gpu_temp",
  gpu_hotspot_temp: "gpu_hotspot_temp",
  cpu_usage: "cpu_usage_pct",
  memory_usage: "memory_usage_pct",
  gpu_vram_usage: "gpu_vram_pct",
  nvme_temp: "nvme_temp",
};

const METRICS: Record<string, { short: string; of: "host" | "gpu" | "disk"; limit?: LevelKey }> = {
  cpu_temp_c: { short: "CPU", of: "host", limit: "cpu_temp" },
  gpu_temp_c: { short: "GPU", of: "gpu", limit: "gpu_temp" },
  gpu_hotspot_temp_c: { short: "hotspot", of: "gpu", limit: "gpu_hotspot_temp" },
  cpu_pct: { short: "CPU", of: "host", limit: "cpu_usage_pct" },
  mem_pct: { short: "RAM", of: "host", limit: "memory_usage_pct" },
  gpu_util_pct: { short: "GPU", of: "gpu" },
  gpu_vram_pct: { short: "VRAM", of: "gpu", limit: "gpu_vram_pct" },
  gpu_power_watts: { short: "GPU", of: "gpu" },
  // Without limits: when a disk counts as full depends on its size.
  disk_used_pct: { short: "disk", of: "disk" },
  disk_inodes_pct: { short: "inodes", of: "disk" },
  nvme_temp_c: { short: "NVMe", of: "disk", limit: "nvme_temp" },
};

const CHARTS: Record<
  string,
  { label: string; metrics: string[]; unit: string; range: [number, number]; format?: ChartData["format"] }
> = {
  temperature: { label: "CPU and GPU temperature", metrics: ["cpu_temp_c", "gpu_temp_c"], unit: "°C", range: [20, 100] },
  cpu_temp: { label: "CPU temperature", metrics: ["cpu_temp_c"], unit: "°C", range: [20, 100] },
  gpu_temp: { label: "GPU temperature", metrics: ["gpu_temp_c"], unit: "°C", range: [20, 100] },
  hotspot: { label: "GPU hotspot temperature", metrics: ["gpu_hotspot_temp_c"], unit: "°C", range: [20, 100] },
  gpu_use: { label: "GPU use", metrics: ["gpu_util_pct"], unit: "%", range: [0, 100] },
  vram: { label: "GPU memory use", metrics: ["gpu_vram_pct"], unit: "%", range: [0, 100] },
  cpu_use: { label: "CPU use", metrics: ["cpu_pct"], unit: "%", range: [0, 100] },
  memory: { label: "Memory use", metrics: ["mem_pct"], unit: "%", range: [0, 100] },
  disk: { label: "Disk space used", metrics: ["disk_used_pct"], unit: "%", range: [0, 100], format: fullness },
  inodes: { label: "Disk inodes used", metrics: ["disk_inodes_pct"], unit: "%", range: [0, 100] },
  nvme_temp: { label: "NVMe temperature", metrics: ["nvme_temp_c"], unit: "°C", range: [20, 100] },
  power: { label: "GPU power", metrics: ["gpu_power_watts"], unit: " W", range: [0, 100] },
};

const POINTS = 90;
const slots = [
  { id: "chart0", chosen: "temperature", loaded: "", loadedAt: 0, data: null as ChartData | null },
  { id: "chart1", chosen: "gpu_use", loaded: "", loadedAt: 0, data: null as ChartData | null },
];

interface Source {
  key: string;
  label: string;
  host: string;
  metric: string;
  gpu?: number;
  /** Id of a file system or drive. */
  disk?: string;
}

function sources(
  metrics: string[],
  gpus: FleetGpuEntry[],
  disks: HostDisks[],
  hosts: HostRollup[]
): Source[] {
  return hosts.flatMap(({ host }) =>
    metrics.flatMap((metric): Source[] => {
      const { short, of } = METRICS[metric];
      if (of === "disk") return diskSources(disks.filter((d) => d.host === host), metric);
      if (of === "host") return [{ key: `${host}/${metric}`, label: `${host} ${short}`, host, metric }];
      return gpus
        .filter((g) => g.host === host)
        .map(({ index }) => ({
          key: `${host}/${metric}/${index}`,
          label: `${host} ${short} ${index}`,
          host,
          metric,
          gpu: index,
        }));
    })
  );
}

/** The limits that apply to what a chart shows, for accounts that may see them. */
function limits(metrics: string[]): ChartData["limits"] {
  const policy = policyOf(state.host);
  if (!policy) return [];
  return metrics.flatMap((metric) => {
    const { limit, short } = METRICS[metric];
    const pair: ThresholdPair | undefined = limit && policy[limit];
    if (!pair?.enabled) return [];
    if (metrics.length > 1) return [{ label: `${short} critical`, value: pair.crit }];
    return [
      { label: "Critical", value: pair.crit },
      { label: "Warning", value: pair.warn },
    ];
  });
}

async function loadChart(slot: (typeof slots)[number]): Promise<void> {
  const { summary } = state;
  if (!summary) return;
  const { metrics, unit, range, format } = CHARTS[slot.chosen];
  const all = sources(metrics, state.gpus, state.disks, summary.hosts);
  const wanted = sources(metrics, visibleGpus(), state.disks, visibleHosts());
  const windowSec = windowSeconds(state.window);
  const what = JSON.stringify([slot.chosen, state.window, wanted.map((s) => s.key), limits(metrics)]);
  // A new point appears once per bucket, so asking more often shows nothing new.
  const fresh = Date.now() - slot.loadedAt < Math.max(10, windowSec / POINTS) * 1000;
  if (slot.loaded === what && fresh) return;

  const results = await Promise.allSettled(
    wanted.map(async (s): Promise<Series> => {
      const h = await api.history(s.host, s.metric, state.window, POINTS, s);
      return { key: s.key, label: s.label, bucketSec: h.bucket_sec, points: h.points };
    })
  );
  slot.data = {
    allKeys: all.map((s) => s.key),
    series: results.flatMap((r) => (r.status === "fulfilled" ? [r.value] : [])),
    unit,
    range,
    format,
    limits: limits(metrics),
    windowSec,
    end: new Date(summary.generated_at),
    incomplete: results.some((r) => r.status === "rejected"),
  };
  slot.loaded = what;
  slot.loadedAt = Date.now();
}

// ---- Readings ------------------------------------------------------------

function visibleHosts(): HostRollup[] {
  const hosts = state.summary?.hosts ?? [];
  return state.host === null ? hosts : hosts.filter((h) => h.host === state.host);
}

function visibleGpus(): FleetGpuEntry[] {
  return state.gpus.filter(
    (g) =>
      (state.host === null || g.host === state.host) &&
      (state.vendor === "all" || g.vendor === state.vendor)
  );
}

function visibleDisks(): HostDisks[] {
  return state.disks.filter((d) => state.host === null || d.host === state.host);
}

/** The limits a host really has. Null for accounts that may not see them. */
function policyOf(host: string | null): AlarmPolicy | null {
  const own = state.settings.host_overrides?.find((o) => o.host === host);
  return own?.effective ?? state.settings.alarms ?? null;
}

/** The severity of a reading: that of its alert, or of the limit it has just passed. */
function severity(
  host: string,
  kind: AlertConditionKind,
  value?: number | null,
  device?: string | { id: string }
): AlertSeverity | null {
  const isIt = (a: AnomalyItem) =>
    device === undefined || (typeof device === "string" ? a.device === device : a.device_id === device.id);
  const alert = state.summary?.anomalies.find((a) => a.host === host && a.kind === kind && isIt(a));
  if (alert) return alert.severity;
  const rule = LIMITS[kind];
  const pair = rule && policyOf(host)?.[rule];
  if (!pair?.enabled || value == null || value < pair.warn) return null;
  return value >= pair.crit ? "critical" : "warning";
}

const gpuName = (g: FleetGpuEntry) => `GPU ${g.index} (${g.model})`;
const PILL = { warning: "warn", critical: "crit" };

function temperature(value: number | null | undefined, level: AlertSeverity | null): Html {
  if (value == null) return html`<span class="note">—</span>`;
  return html`<span class="pill ${level ? PILL[level] : "plain"}">${level && "▲ "}${value.toFixed(1)} °C</span>`;
}

function gauge(
  value: number | null | undefined,
  level: AlertSeverity | null,
  kind: "cpu" | "ram" | "vram" | "disk",
  detail?: string
): Html {
  if (value == null) return html`<span class="note">—</span>`;
  const width = Math.min(100, Math.max(0, value));
  return html`<div class="gauge">
    <div class="gauge-track"><div class="gauge-fill fill-${level ?? kind}" style="width:${width}%"></div></div>
    <span class="gauge-val">${level && "▲ "}${kind === "disk" ? fullness(value) : `${value.toFixed(0)}%`}</span>
    ${detail && html`<span class="gauge-sub">${detail}</span>`}
  </div>`;
}

function amount(used: number | null | undefined, total: number | null | undefined): string | undefined {
  return used != null && total ? `${gib(used)} / ${gib(total)}` : undefined;
}

// ---- Parts ---------------------------------------------------------------

function filters(): Html {
  const hosts = state.summary?.hosts ?? [];
  const known = state.host === null || hosts.some((h) => h.host === state.host);
  return html`<div class="vars-bar">
    <div class="vars-group-row">
      <div class="var-chip">
        <label for="windowSel">Period</label>
        <select id="windowSel" data-key="window" data-change="window">
          ${["15m", "1h", "6h", "24h", "7d"].map((w) => html`<option value="${w}"${flag("selected", state.window === w)}>Last ${w}</option>`)}
        </select>
      </div>
      <div class="var-chip">
        <label for="hostSel">Host</label>
        <select id="hostSel" data-key="host" data-change="host">
          <option value="">All (${hosts.length})</option>
          ${hosts.map((h) => html`<option value="${h.host}"${flag("selected", state.host === h.host)}>${h.host}</option>`)}
          ${!known && html`<option value="${state.host}" selected>${state.host} (unknown)</option>`}
        </select>
      </div>
      <div class="var-chip">
        <label for="vendorSel">GPU vendor</label>
        <select id="vendorSel" data-key="vendor" data-change="vendor">
          ${[["all", "All"], ["nvidia", "NVIDIA"], ["amd", "AMD"]].map(
            ([value, label]) => html`<option value="${value}"${flag("selected", state.vendor === value)}>${label}</option>`
          )}
        </select>
      </div>
      ${(state.host !== null || state.vendor !== "all") && html`<button class="btn small" data-action="clearFilters">Clear filters</button>`}
    </div>
  </div>`;
}

function kpis(): Html {
  const summary = state.summary;
  if (!summary) return html`<div class="empty-state">Loading…</div>`;
  const c = summary.counts;
  const missing = [
    [c.offline_hosts, "offline"],
    [c.stale_hosts, "stale"],
    [c.pending_hosts, "without a reading yet"],
    [c.disabled_hosts, "disabled"],
  ].flatMap(([n, label]) => (n ? [`${n} ${label}`] : []));
  const silent = c.total_hosts - c.online_hosts;

  const live = new Set(summary.hosts.filter((h) => isReporting(h.status)).map((h) => h.host));
  const cpu = summary.hosts
    .filter((h) => live.has(h.host) && h.cpu_temp_c != null)
    .sort((a, b) => b.cpu_temp_c! - a.cpu_temp_c!)[0];
  const gpu = state.gpus
    .filter((g) => live.has(g.host) && g.temp_c != null)
    .sort((a, b) => b.temp_c! - a.temp_c!)[0];
  const disk = fullest(state.disks.filter((d) => live.has(d.host)), summary.anomalies);
  const cpuLevel = cpu && severity(cpu.host, "cpu_temp", cpu.cpu_temp_c);
  const gpuLevel = gpu && severity(gpu.host, "gpu_temp", gpu.temp_c, gpuName(gpu));

  const card = (label: string, level: AlertSeverity | null | undefined, value: Html | string, sub: string) =>
    html`<div class="kpi-card ${level && PILL[level]}">
      <div class="kpi-label">${label}</div>
      <div class="kpi-val">${value}</div>
      <div class="kpi-sub" title="${sub}">${sub}</div>
    </div>`;
  const alarmLevel = { healthy: null, unknown: null, degraded: "warning", critical: "critical" } as const;
  const alarmWord = { healthy: "OK", unknown: "Unknown", degraded: "Degraded", critical: "Critical" };

  return html`<section class="kpi-grid">
    ${card(
      "Hosts reporting",
      c.offline_hosts > 0 ? "critical" : silent > 0 ? "warning" : null,
      html`${c.online_hosts} <small>/ ${c.total_hosts}</small>`,
      missing.join(" · ") || (c.total_hosts ? "All hosts are reporting" : "No hosts yet")
    )}
    ${card("GPUs", null, String(c.total_gpus), `${c.nvidia_gpus} NVIDIA · ${c.amd_gpus} AMD · ${count(c.mixed_gpu_hosts, "mixed host")}`)}
    ${card(
      "Hottest CPU",
      cpuLevel,
      cpu ? `${cpu.cpu_temp_c!.toFixed(1)} °C` : "—",
      cpu ? `${cpu.host} · ${cpu.cpu_model ?? ""}` : "No current reading"
    )}
    ${card(
      "Hottest GPU",
      gpuLevel,
      gpu ? `${gpu.temp_c!.toFixed(1)} °C` : "—",
      gpu ? `${gpu.host} · ${gpuName(gpu)}` : "No current reading"
    )}
    ${card(
      "Fullest disk",
      disk?.level,
      disk ? fullness(disk.disk.used_pct!) : "—",
      disk ? `${disk.host} · ${shortened(disk.disk.path, 18)} · ${size(disk.disk.free_bytes ?? 0)} free` : "No current reading"
    )}
    ${card(
      "Active alarms",
      alarmLevel[summary.fleet_status],
      html`${c.firing_alerts} <small>${alarmWord[summary.fleet_status]}</small>`,
      `${count(c.sensor_errors, "sensor error")} · ${count(c.silenced_alerts, "silenced alarm")}`
    )}
  </section>`;
}

function hostTable(): Html {
  const hosts = visibleHosts();
  if (hosts.length === 0) {
    if (state.host !== null) {
      return html`<div class="empty-state">There is no host named <strong>${state.host}</strong>. It may have been renamed or deleted.</div>`;
    }
    return html`<div class="empty-state">No hosts yet. ${can("manage_nodes")
      ? html`<button class="btn small" data-action="openNodes">Add the first one</button>`
      : "Someone who may manage nodes can add them under Settings."}</div>`;
  }
  return html`<table>
    <thead><tr><th>Host</th><th>Status</th><th>CPU</th><th>CPU temperature</th><th>CPU use</th><th>Memory</th><th>GPUs</th></tr></thead>
    <tbody>${hosts.map(hostRow)}</tbody>
  </table>`;
}

function hostRow(h: HostRollup): Html {
  const old = !isReporting(h.status);
  const gpus = [
    [h.nvidia_gpu_count, "NVIDIA"],
    [h.amd_gpu_count, "AMD"],
    [h.gpu_count - h.nvidia_gpu_count - h.amd_gpu_count, "other"],
  ].flatMap(([n, vendor]) => (n ? [`${n} ${vendor}`] : []));
  return html`<tr class="${h.status === "critical" || h.status === "offline" ? "row-crit" : ""} ${old && "old"}">
    <td><button class="link" data-action="host" data-host="${h.host}" data-key="host-${h.id}">${h.host}</button>
      ${h.url && html`<span class="note">${h.url}</span>`}</td>
    <td>${statusPill(h.status)}
      ${h.sensor_error_count > 0 && html`<span class="pill warn">${count(h.sensor_error_count, "sensor error")}</span>`}
      ${readingAge(h)}
      ${old && h.status !== "disabled" && h.last_error && html`<div class="note wrap">${h.last_error}</div>`}</td>
    <td>${h.cpu_vendor && html`<span class="vbadge ${h.cpu_vendor}">${h.cpu_vendor.toUpperCase()}</span>`}${h.cpu_model ?? "—"}</td>
    <td>${temperature(h.cpu_temp_c, severity(h.host, "cpu_temp", h.cpu_temp_c))}</td>
    <td>${gauge(h.cpu_pct, severity(h.host, "cpu_usage", h.cpu_pct), "cpu")}</td>
    <td>${gauge(h.mem_pct, severity(h.host, "memory_usage", h.mem_pct), "ram", amount(h.mem_used_bytes, h.mem_total_bytes))}</td>
    <td>${gpus.join(" + ") || html`<span class="note">none</span>`}</td>
  </tr>`;
}

function gpuTable(): Html {
  const gpus = visibleGpus();
  if (gpus.length === 0) return html`<div class="empty-state">No GPUs match the filters.</div>`;
  return html`<table>
    <thead><tr><th>Host</th><th>GPU</th><th>Temperature (hotspot)</th><th>GPU use</th><th>VRAM</th><th>Power</th></tr></thead>
    <tbody>
      ${gpus.map((g) => {
        const at = (kind: AlertConditionKind, value?: number | null) => severity(g.host, kind, value, gpuName(g));
        const hotspot = at("gpu_hotspot_temp", g.hotspot_temp_c);
        const temp = at("gpu_temp", g.temp_c);
        const asleep = g.power_state === "suspended";
        return html`<tr class="${temp === "critical" && "row-crit"} ${!isReporting(g.host_status) && "old"}">
          <td>${g.host} ${!isReporting(g.host_status) && statusPill(g.host_status)}</td>
          <td><span class="vbadge ${g.vendor}">${g.vendor.toUpperCase()}</span>${g.index} · ${g.model}
            ${asleep && html`<span class="pill muted">Asleep</span>`}</td>
          <td>${temperature(g.temp_c, temp)}
            ${g.hotspot_temp_c != null && html`<span class="${hotspot ? `pill ${PILL[hotspot]}` : "note"}">(${g.hotspot_temp_c.toFixed(0)} °C)</span>`}</td>
          <td>${gauge(g.util_pct, at("gpu_usage_high") ?? at("gpu_usage_idle"), "cpu")}</td>
          <td>${gauge(g.vram_pct, at("gpu_vram_usage", g.vram_pct), "vram", amount(g.vram_used_bytes, g.vram_total_bytes))}</td>
          <td>${g.power_watts != null ? `${g.power_watts.toFixed(0)} W` : "—"}</td>
        </tr>`;
      })}
    </tbody>
  </table>`;
}

/** Names hosts whose disks are not all known, so that a short list is not taken for good news. */
function unknownDisks(part: "filesystems" | "nvme"): Html | false {
  const reporting = visibleDisks().filter((d) => isReporting(d.status));
  const names = (hosts: HostDisks[]) => hosts.map((d) => d.host).join(", ");
  const silent = reporting.filter((d) => !d[part]);
  const partial = reporting.filter((d) => d[part]?.complete === false);
  if (silent.length + partial.length === 0) return false;
  return html`<p class="note table-note">
    ${silent.length > 0 && html`Not reported by ${names(silent)}. The node there may need an update. `}
    ${partial.length > 0 && html`Not everything could be read on ${names(partial)}.`}
  </p>`;
}

const rowHost = (d: HostDisks) => html`<td>${d.host} ${!isReporting(d.status) && statusPill(d.status)}</td>`;

function diskTable(): Html {
  const alerts = state.summary?.anomalies ?? [];
  const rows = visibleDisks().flatMap((d) => (d.filesystems?.items ?? []).map((f) => ({ d, f })));
  if (rows.length === 0) return html`<div class="empty-state">No disk readings.</div>${unknownDisks("filesystems")}`;
  return html`<table>
    <thead><tr><th>Host</th><th>Disk</th><th>Used</th><th>Free</th><th>Inodes</th><th>Type</th></tr></thead>
    <tbody>
      ${rows.map(({ d, f }) => {
        const space = diskAlert(alerts, d.host, "disk_space", f.id);
        const inodes = diskAlert(alerts, d.host, "disk_inodes", f.id);
        return html`<tr class="${space === "critical" && "row-crit"} ${!isReporting(d.status) && "old"}">
          ${rowHost(d)}
          <td class="path" title="${f.path}">${shortened(f.path)}</td>
          <td>${gauge(f.used_pct, space, "disk")}</td>
          <td>${f.free_bytes != null && f.total_bytes != null
            ? html`${size(f.free_bytes)} <span class="note">of ${size(f.total_bytes)}</span>`
            : "—"}</td>
          <td>${f.inodes_used_pct == null
            ? html`<span class="note">—</span>`
            : html`<span class="pill ${inodes ? PILL[inodes] : "plain"}">${inodes && "▲ "}${f.inodes_used_pct.toFixed(0)}%</span>`}</td>
          <td>${f.fs_type}
            ${f.read_only && html`<span class="pill muted">Read-only</span>`}
            ${f.removable && html`<span class="pill muted">Removable</span>`}</td>
        </tr>`;
      })}
    </tbody>
  </table>${unknownDisks("filesystems")}`;
}

function driveTable(): Html {
  const rows = visibleDisks().flatMap((d) => (d.nvme?.items ?? []).map((n) => ({ d, n })));
  if (rows.length === 0) return html`<div class="empty-state">No NVMe drives.</div>${unknownDisks("nvme")}`;
  return html`<table>
    <thead><tr><th>Host</th><th>Drive</th><th>Temperature</th><th>Critical for the drive</th><th>Model</th></tr></thead>
    <tbody>
      ${rows.map(({ d, n }) => {
        const level = severity(d.host, "nvme_temp", n.temp_c, n);
        return html`<tr class="${level === "critical" && "row-crit"} ${!isReporting(d.status) && "old"}">
          ${rowHost(d)}
          <td>${n.name}</td>
          <td>${temperature(n.temp_c, level)}</td>
          <td>${n.crit_c != null ? `${n.crit_c.toFixed(0)} °C` : html`<span class="note">not stated</span>`}</td>
          <td>${n.model}</td>
        </tr>`;
      })}
    </tbody>
  </table>${unknownDisks("nvme")}`;
}

function alarmList(): Html {
  const summary = state.summary;
  if (!summary) return html``;
  const alarms = summary.anomalies.filter((a) => state.host === null || a.host === state.host);
  if (alarms.length === 0) {
    const quiet = {
      healthy: "No active alarms.",
      unknown: "There are no current readings to judge.",
      degraded: "No alarms, but the monitor has a problem.",
      critical: "No alarms on this host.",
    };
    return html`<div class="empty-state">${state.host === null ? quiet[summary.fleet_status] : "No alarms on this host."}</div>`;
  }
  return html`<div class="alert-list">
    ${alarms.slice(0, 5).map(
      (a) => html`<div class="alert-item ${a.severity}">
        <div class="alert-head">
          <strong>${a.host} · ${KIND_LABELS[a.kind]}</strong>
          <span class="pill ${a.silenced ? "muted" : PILL[a.severity]}">${a.silenced ? "Silenced" : a.severity === "critical" ? "Critical" : "Warning"}</span>
        </div>
        <div class="note wrap">${a.message}${a.no_data && " (no current reading)"}</div>
        ${can("manage_silences") && !a.silenced && html`<button class="btn small" data-action="mute" data-host="${a.host}">Mute host for 1 h</button>`}
      </div>`
    )}
    ${alarms.length > 5 && html`<button class="btn small" data-action="openAlerts">${alarms.length - 5} more</button>`}
  </div>`;
}

function chartPanel(slot: (typeof slots)[number]): Html {
  return html`<div class="panel">
    <div class="panel-header">
      <select class="ctrl chart-select" aria-label="Chart" data-change="chart" data-slot="${slot.id}">
        ${Object.entries(CHARTS).map(([id, { label }]) => html`<option value="${id}"${flag("selected", slot.chosen === id)}>${label}</option>`)}
      </select>
    </div>
    ${chartHolder(slot.id)}
  </div>`;
}

export const dashboard: View = {
  title: "Dashboard",
  showsFleet: true,
  frame: () => html`
    <div data-live="filters"></div>
    <div class="content">
      <div data-live="kpis"></div>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">Hosts</h2></div>
        <div class="table-wrap" data-live="hosts"></div>
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">GPUs</h2></div>
        <div class="table-wrap" data-live="gpus"></div>
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">Disks</h2></div>
        <div class="table-wrap" data-live="disks"></div>
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">NVMe drives</h2></div>
        <div class="table-wrap" data-live="drives"></div>
      </section>
      <section class="bottom-grid">
        ${slots.map(chartPanel)}
        <div class="panel">
          <div class="panel-header"><h2 class="panel-title">Active alarms</h2>
            <button class="btn small" data-action="openAlerts">View all</button></div>
          <div data-live="alarms"></div>
        </div>
      </section>
    </div>`,
  live: {
    filters,
    kpis,
    hosts: hostTable,
    gpus: gpuTable,
    disks: diskTable,
    drives: driveTable,
    alarms: alarmList,
  },
  load: async () => {
    await Promise.all(slots.map(loadChart));
  },
  drawn: () => {
    for (const slot of slots) if (slot.data) drawChart(byId(slot.id), slot.data);
  },
  actions: {
    window: (el) => {
      state.window = (el as HTMLSelectElement).value;
      return refresh();
    },
    host: (el) => chooseHost(el instanceof HTMLSelectElement ? el.value || null : toggled(el.dataset.host!)),
    vendor: (el) => {
      state.vendor = (el as HTMLSelectElement).value;
      return refresh();
    },
    clearFilters: () => {
      state.vendor = "all";
      return chooseHost(null);
    },
    chart: (el) => {
      const slot = slots.find((s) => s.id === el.dataset.slot);
      if (slot) slot.chosen = (el as HTMLSelectElement).value;
      return refresh();
    },
    openAlerts: () => showView("alerts"),
    openNodes: () => showView("settings", "nodes"),
    mute: async (el) => {
      const host = el.dataset.host!;
      await api.createSilence({ host, reason: "Muted from the dashboard", duration_minutes: 60 });
      toast(`${host} is muted for 1 hour`);
      await refresh();
    },
  },
};

const toggled = (host: string) => (state.host === host ? null : host);
