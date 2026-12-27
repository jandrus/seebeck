/** Current readings, as the dashboard and the page of a host show them. */
import { addressOf } from "./address";
import { diskAlert, fullness, shortened, size } from "./disks";
import { html, type Html } from "./dom";
import { dateTime, duration, gib, isReporting, KIND_LABELS, statusPill } from "./format";
import { limitCell, limitHead, PENCIL } from "./limit-views";
import { limitsOf, rollupOf, severity } from "./lookup";
import { hasLevels, ruleAbout } from "./policy";
import { asShown, type Column } from "./sort";
import { headOf, ordered, type Table } from "./sort-views";
import type {
  AlertConditionKind,
  AlertSeverity,
  AnomalyItem,
  Filesystem,
  FleetGpuEntry,
  HostDisks,
  HostRollup,
  HostStatus,
  NvmeDrive,
} from "./protocol.gen";
import { can, state } from "./state";

/** The hosts to show: all on the dashboard, and one on its own page. */
export function visibleHosts(): HostRollup[] {
  const hosts = state.summary?.hosts ?? [];
  return state.host === null ? hosts : hosts.filter((h) => h.host === state.host);
}

export function visibleGpus(): FleetGpuEntry[] {
  // The vendor is a filter of the dashboard. The page of a host shows every GPU.
  return state.gpus.filter((g) =>
    state.host === null ? state.vendor === "all" || g.vendor === state.vendor : g.host === state.host
  );
}

export function visibleDisks(): HostDisks[] {
  return state.disks.filter((d) => state.host === null || d.host === state.host);
}

/** Stands where data is missing, so that an empty list is not taken for good news. */
export const notKnown = (): Html =>
  html`<div class="empty-state">${state.failure ? "Not known. The data could not be loaded." : "Loading…"}</div>`;

export const gpuName = (g: FleetGpuEntry) => `GPU ${g.index} (${g.model})`;
const PILL = { warning: "warn", critical: "crit" };

export function temperature(value: number | null | undefined, level: AlertSeverity | null): Html {
  if (value == null) return html`<span class="note">—</span>`;
  return html`<span class="pill ${level ? PILL[level] : "plain"}">${level && "▲ "}${value.toFixed(1)} °C</span>`;
}

export function gauge(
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

export function amount(used: number | null | undefined, total: number | null | undefined): string | undefined {
  return used != null && total ? `${gib(used)} / ${gib(total)}` : undefined;
}

/** One of the large numbers at the top of a page. It can lead to a host or to the alerts, or show its limits. */
export function card(
  label: string,
  level: AlertSeverity | null | undefined,
  value: Html | string,
  sub: string,
  leadsTo?: { host: string } | "alerts" | false,
  limits?: Html | false
): Html {
  const look = html`kpi-card ${level && PILL[level]}`;
  const content = html`<div class="kpi-label">${label}</div>
    <div class="kpi-val">${value}</div>
    <div class="kpi-sub" title="${sub}">${sub}</div>`;
  if (!leadsTo) return html`<div class="${look}">${content}${limits}</div>`;
  const link =
    leadsTo === "alerts"
      ? html`href="${addressOf("alerts", null)}" data-action="view" data-view="alerts"`
      : html`href="${addressOf("host", leadsTo.host)}" data-action="host" data-host="${leadsTo.host}"`;
  return html`<a class="${look}" ${link} data-key="card-${label}">${content}</a>`;
}

// ---- Tables --------------------------------------------------------------
//
// On a phone each row of a table with the class `cards` becomes a card. Its first line has
// the cells `lead`, `next` and `head`, a cell `full` has a line for itself, and the others
// follow with their `data-label`, because the head of the table is not shown there.

/** The name of a host, which opens its page. `place` tells links in one table apart. */
export function hostLink(host: string, place: string): Html {
  return html`<a class="link" href="${addressOf("host", host)}" data-action="host" data-host="${host}" data-key="${place}-${host}">${host}</a>`;
}

/** Where a click in a row opens the page of its host. On that page it has nothing to open. */
const opens = () => state.host === null && "opens";

/** The page of a host does not repeat its name in every row. */
const hostHead = (head: (id: string) => Html) => state.host === null && head("host");
const hostColumn = <Row>(hostOf: (row: Row) => string): Column<Row>[] =>
  state.host === null ? [{ id: "host", label: "Host", by: "host", kind: "text", value: hostOf }] : [];
/** The dashboard and the pages of hosts each have an order of their own. */
export const tableId = (name: string) => (state.host === null ? name : `host-${name}`);
const hostCell = (host: string, status: HostStatus, place: string) =>
  state.host === null && html`<td class="lead">${hostLink(host, place)} ${!isReporting(status) && statusPill(status)}</td>`;
/** The place of the second column, which is the first one on the page of a host. */
const second = (place: "next" | "full") => (state.host === null ? place : "lead");

export const gpuList = (): Table<FleetGpuEntry> => ({
  id: tableId("gpus"),
  name: "GPUs",
  rows: visibleGpus(),
  keyOf: (g) => `${g.host}/${g.gpu_id}`,
  silent: (g) => !isReporting(g.host_status),
  columns: [
    ...hostColumn<FleetGpuEntry>((g) => g.host),
    // In one host the position tells them apart, and among all hosts the model does.
    state.host === null
      ? { id: "gpu", label: "GPU", by: "GPU model", kind: "text", value: (g) => `${g.vendor} ${g.model}` }
      : { id: "gpu", label: "GPU", by: "GPU number", kind: "position", value: (g) => g.index },
    { id: "temp", label: "Temperature (hotspot)", by: "temperature", kind: "number", reading: true, value: (g) => asShown(g.temp_c, 1) },
    { id: "use", label: "GPU use", by: "GPU use", kind: "number", reading: true, value: (g) => asShown(g.util_pct) },
    { id: "vram", label: "VRAM", by: "VRAM use", kind: "number", reading: true, value: (g) => asShown(g.vram_pct) },
    { id: "power", label: "Power", by: "power", kind: "number", reading: true, value: (g) => asShown(g.power_watts) },
    { id: "fan", label: "Fan", by: "fan speed", kind: "number", reading: true, value: (g) => asShown(g.fan_pct) },
  ],
});

export function gpuTable(): Html {
  if (!state.summary) return notKnown();
  const table = gpuList();
  const head = headOf(table);
  if (table.rows.length === 0) return html`<div class="empty-state">${state.host === null ? "No GPUs match the filters." : "No GPUs."}</div>`;
  return html`<table class="cards">
    <thead><tr>${hostHead(head)}${head("gpu")}${head("temp")}${limitHead()}${["use", "vram", "power", "fan"].map(head)}</tr></thead>
    <tbody data-table="${table.id}">
      ${ordered(table).map((g) => {
        const at = (kind: AlertConditionKind, value?: number | null) => severity(g.host, kind, value, g.gpu_id);
        const hotspot = at("gpu_hotspot_temp", g.hotspot_temp_c);
        const temp = at("gpu_temp", g.temp_c);
        const asleep = g.power_state === "suspended";
        return html`<tr class="${temp === "critical" && "row-crit"} ${!isReporting(g.host_status) && "old"} ${opens()}">
          ${hostCell(g.host, g.host_status, `gpu${g.index}`)}
          <td class="${second("full")}"><span class="vbadge ${g.vendor}">${g.vendor.toUpperCase()}</span>${g.index} · ${g.model}
            ${asleep && html`<span class="pill muted">Asleep</span>`}</td>
          <td class="head">${temperature(g.temp_c, temp)}
            ${g.hotspot_temp_c != null && html`<span class="${hotspot ? `pill ${PILL[hotspot]}` : "note"}">(<span class="only-phone">hotspot </span>${g.hotspot_temp_c.toFixed(0)} °C)</span>`}</td>
          ${limitCell(g.host, "gpu_temp", g.gpu_id)}
          <td data-label="Use">${gauge(g.util_pct, at("gpu_usage_high") ?? at("gpu_usage_idle"), "cpu")}</td>
          <td data-label="VRAM">${gauge(g.vram_pct, at("gpu_vram_usage", g.vram_pct), "vram", amount(g.vram_used_bytes, g.vram_total_bytes))}</td>
          <td>${g.power_watts != null ? `${g.power_watts.toFixed(0)} W` : "—"}</td>
          <td data-label="Fan">${g.fan_pct != null ? `${g.fan_pct.toFixed(0)}%` : html`<span class="note">—</span>`}</td>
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

type DiskRow = { d: HostDisks; f: Filesystem };

export const diskList = (): Table<DiskRow> => ({
  id: tableId("disks"),
  name: "Disks",
  rows: visibleDisks().flatMap((d) => (d.filesystems?.items ?? []).map((f) => ({ d, f }))),
  keyOf: ({ d, f }) => `${d.host}/${f.id}`,
  silent: ({ d }) => !isReporting(d.status),
  columns: [
    ...hostColumn<DiskRow>(({ d }) => d.host),
    { id: "disk", label: "Disk", by: "path", kind: "text", value: ({ f }) => f.path },
    { id: "used", label: "Used", by: "used space", kind: "number", reading: true, value: ({ f }) => (f.used_pct == null ? null : parseFloat(fullness(f.used_pct))) },
    { id: "free", label: "Free", by: "free space", kind: "space", reading: true, value: ({ f }) => (f.total_bytes == null ? null : f.free_bytes) },
    { id: "inodes", label: "Inodes", by: "used inodes", kind: "number", reading: true, value: ({ f }) => asShown(f.inodes_used_pct) },
    { id: "type", label: "Type", by: "type", kind: "text", value: ({ f }) => f.fs_type },
  ],
});

export function diskTable(): Html {
  if (!state.summary) return notKnown();
  const alerts = state.summary.anomalies;
  const table = diskList();
  const head = headOf(table);
  if (table.rows.length === 0) return html`<div class="empty-state">No disk readings.</div>${unknownDisks("filesystems")}`;
  return html`<table class="cards">
    <thead><tr>${hostHead(head)}${head("disk")}${head("used")}${limitHead()}${["free", "inodes", "type"].map(head)}</tr></thead>
    <tbody data-table="${table.id}">
      ${ordered(table).map(({ d, f }) => {
        const space = diskAlert(alerts, d.host, "disk_space", f.id);
        const inodes = diskAlert(alerts, d.host, "disk_inodes", f.id);
        return html`<tr class="${space === "critical" && "row-crit"} ${!isReporting(d.status) && "old"} ${opens()}">
          ${hostCell(d.host, d.status, f.id)}
          <td class="path ${second("next")}" title="${f.path}">${shortened(f.path)}</td>
          <td class="head">${gauge(f.used_pct, space, "disk")}</td>
          ${limitCell(d.host, "disk_space", f.id)}
          <td data-label="Free">${f.free_bytes != null && f.total_bytes != null
            ? html`${size(f.free_bytes)} <span class="note">of ${size(f.total_bytes)}</span>`
            : "—"}</td>
          <td data-label="Inodes">${f.inodes_used_pct == null
            ? html`<span class="note">—</span>`
            : html`<span class="pill ${inodes ? PILL[inodes] : "plain"}">${inodes && "▲ "}${f.inodes_used_pct.toFixed(0)}%</span>`}</td>
          <td data-label="Type">${f.fs_type}
            ${f.read_only && html`<span class="pill muted">Read-only</span>`}
            ${f.removable && html`<span class="pill muted">Removable</span>`}</td>
        </tr>`;
      })}
    </tbody>
  </table>${unknownDisks("filesystems")}`;
}

type DriveRow = { d: HostDisks; n: NvmeDrive };

export const driveList = (): Table<DriveRow> => ({
  id: tableId("drives"),
  name: "NVMe drives",
  rows: visibleDisks().flatMap((d) => (d.nvme?.items ?? []).map((n) => ({ d, n }))),
  keyOf: ({ d, n }) => `${d.host}/${n.id}`,
  silent: ({ d }) => !isReporting(d.status),
  columns: [
    ...hostColumn<DriveRow>(({ d }) => d.host),
    { id: "drive", label: "Drive", by: "drive name", kind: "text", value: ({ n }) => n.name },
    { id: "temp", label: "Temperature", by: "temperature", kind: "number", reading: true, value: ({ n }) => asShown(n.temp_c, 1) },
    { id: "critical", label: "Critical for the drive", by: "critical temperature", kind: "number", value: ({ n }) => asShown(n.crit_c) },
    { id: "model", label: "Model", by: "model", kind: "text", value: ({ n }) => n.model },
  ],
});

export function driveTable(): Html {
  if (!state.summary) return notKnown();
  const table = driveList();
  const head = headOf(table);
  if (table.rows.length === 0) return html`<div class="empty-state">No NVMe drives.</div>${unknownDisks("nvme")}`;
  return html`<table class="cards">
    <thead><tr>${hostHead(head)}${head("drive")}${head("temp")}${limitHead()}${["critical", "model"].map(head)}</tr></thead>
    <tbody data-table="${table.id}">
      ${ordered(table).map(({ d, n }) => {
        const level = severity(d.host, "nvme_temp", n.temp_c, n.id);
        return html`<tr class="${level === "critical" && "row-crit"} ${!isReporting(d.status) && "old"} ${opens()}">
          ${hostCell(d.host, d.status, n.id)}
          <td class="${second("next")}">${n.name}</td>
          <td class="head">${temperature(n.temp_c, level)}</td>
          ${limitCell(d.host, "nvme_temp", n.id)}
          <td data-label="Critical for the drive">${n.crit_c != null ? `${n.crit_c.toFixed(0)} °C` : html`<span class="note">not stated</span>`}</td>
          <td class="full">${n.model}</td>
        </tr>`;
      })}
    </tbody>
  </table>${unknownDisks("nvme")}`;
}

/** How long an alarm has lasted, by the clock of the monitor. */
export function lasting({ since }: AnomalyItem): Html {
  const now = Date.parse(state.summary?.generated_at ?? since);
  const sec = Math.max(0, (now - Date.parse(since)) / 1000);
  return html`<span class="note" title="Since ${dateTime(since)}">for ${duration(sec)}</span>`;
}

export const muteButton = (a: AnomalyItem): Html | false =>
  can("manage_silences") && !a.silenced && html`<button class="btn small" data-action="mute" data-host="${a.host}"
    data-key="mute-${a.host}-${a.kind}-${a.device_id ?? ""}" title="Nothing about ${a.host} is sent for one hour. Its alerts still appear here.">Mute all ${a.host} alerts for 1 h</button>`;

/** Opens the rule behind an alert, with the device that it is about. */
function changeButton(a: AnomalyItem): Html | false {
  const limits = limitsOf(a.host);
  const rule = ruleAbout(a.kind);
  return !!limits && html`<button class="btn small" data-action="limit" data-node="${limits.node_id}" data-rule="${rule.id}" data-device="${rule.device && a.device_id}"
    data-key="change-${a.host}-${a.kind}-${a.device_id ?? ""}">${PENCIL} Change this ${hasLevels(rule) ? "limit" : "rule"}</button>`;
}

/** The active alarms, or the first few of them. */
export function alarmList(longest = Infinity): Html {
  const summary = state.summary;
  if (!summary) return notKnown();
  const alarms = summary.anomalies.filter((a) => state.host === null || a.host === state.host);
  if (alarms.length === 0) {
    const host = state.host === null ? null : rollupOf(state.host);
    const unknown = host ? !isReporting(host.status) : summary.fleet_status === "unknown";
    // Without any alert, only the monitor itself can be the reason.
    const problem = summary.fleet_status === "degraded" && summary.anomalies.length === 0;
    return html`<div class="empty-state">${
      unknown ? "There are no current readings to judge." : problem ? "No alerts, but the monitor has a problem." : "No active alerts."
    }</div>`;
  }
  return html`<div class="alert-list">
    ${alarms.slice(0, longest).map(
      (a) => html`<div class="alert-item ${a.severity} ${opens()}">
        <div class="alert-head">
          <strong>${state.host === null && html`${hostLink(a.host, `alarm-${a.kind}-${a.device_id ?? ""}`)} · `}${KIND_LABELS[a.kind]}</strong>
          ${lasting(a)}
          <span class="pill ${a.silenced ? "muted" : PILL[a.severity]}">${a.silenced ? "Muted" : a.severity === "critical" ? "Critical" : "Warning"}</span>
        </div>
        <div class="note wrap">${a.message}${a.no_data && " (no current reading)"}</div>
        <div class="chips">${changeButton(a)}${muteButton(a)}</div>
      </div>`
    )}
    ${alarms.length > longest && html`<button class="btn small" data-action="openAlerts" data-key="more">${alarms.length - longest} more</button>`}
  </div>`;
}
