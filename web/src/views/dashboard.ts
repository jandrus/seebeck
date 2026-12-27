import { tally, tallyText } from "../alarms";
import { refresh } from "../app";
import { chartHolder } from "../charts";
import { fullest, fullness, shortened, size } from "../disks";
import { flag, html, type Html } from "../dom";
import { hostChoice, periodChoice } from "../filters";
import { badness, count, isReporting, readingAge, statusPill } from "../format";
import { CHARTS, drawSlots, loadChart, newSlot, type Slot } from "../history";
import { severity } from "../lookup";
import type { HostRollup } from "../protocol.gen";
import {
  alarmList,
  amount,
  card,
  diskList,
  diskTable,
  driveList,
  driveTable,
  gauge,
  gpuList,
  gpuName,
  gpuTable,
  hostLink,
  notKnown,
  temperature,
  visibleHosts,
} from "../readings";
import { asShown } from "../sort";
import { headOf, ordered, sortBar, tablePlace, type Table } from "../sort-views";
import { can, state } from "../state";
import type { View } from "../view";

const slots = [newSlot("chart0", "temperature"), newSlot("chart1", "gpu_use")];

// ---- Parts ---------------------------------------------------------------

function filters(): Html {
  return html`<div class="vars-bar">
    <div class="vars-group-row">
      ${hostChoice()}
      ${periodChoice()}
      <div class="var-chip">
        <label for="vendorSel">GPU vendor</label>
        <select id="vendorSel" data-key="vendor" data-change="vendor">
          ${[["all", "All"], ["nvidia", "NVIDIA"], ["amd", "AMD"]].map(
            ([value, label]) => html`<option value="${value}"${flag("selected", state.vendor === value)}>${label}</option>`
          )}
        </select>
      </div>
    </div>
  </div>`;
}

function kpis(): Html {
  const summary = state.summary;
  if (!summary) return notKnown();
  const c = summary.counts;
  const missing = [
    [c.offline_hosts, "offline"],
    [c.stale_hosts, "stale"],
    [c.pending_hosts, "without a reading yet"],
    [c.disabled_hosts, "disabled"],
  ].flatMap(([n, label]) => (n ? [`${n} ${label}`] : []));
  const silent = summary.hosts.filter((h) => h.enabled && !isReporting(h.status));

  const live = new Set(summary.hosts.filter((h) => isReporting(h.status)).map((h) => h.host));
  const cpu = summary.hosts
    .filter((h) => live.has(h.host) && h.cpu_temp_c != null)
    .sort((a, b) => b.cpu_temp_c! - a.cpu_temp_c!)[0];
  const gpu = state.gpus
    .filter((g) => live.has(g.host) && g.temp_c != null)
    .sort((a, b) => b.temp_c! - a.temp_c!)[0];
  const disk = fullest(state.disks.filter((d) => live.has(d.host)), summary.anomalies);
  const cpuLevel = cpu && severity(cpu.host, "cpu_temp", cpu.cpu_temp_c);
  const gpuLevel = gpu && severity(gpu.host, "gpu_temp", gpu.temp_c, gpu.gpu_id);

  const alarmLevel = { healthy: null, unknown: null, degraded: "warning", critical: "critical" } as const;
  // The severity of alarms stands below their number. A monitor problem is not an alarm.
  const problem = c.firing_alerts === 0 && "Monitor problem";
  const alarmWord = { healthy: "OK", unknown: "Unknown", degraded: problem, critical: problem };
  const alarmText = [tallyText(tally(summary.anomalies)), c.sensor_errors > 0 && count(c.sensor_errors, "sensor error")];

  return html`<section class="kpi-grid">
    ${card(
      "Hosts reporting",
      c.offline_hosts > 0 ? "critical" : silent.length > 0 ? "warning" : null,
      html`${c.online_hosts} <small>/ ${c.total_hosts}</small>`,
      missing.join(" · ") || (c.total_hosts ? "All hosts are reporting" : "No hosts yet"),
      silent.length === 1 && silent[0]
    )}
    ${card("GPUs", null, String(c.total_gpus), `${c.nvidia_gpus} NVIDIA · ${c.amd_gpus} AMD · ${count(c.mixed_gpu_hosts, "mixed host")}`)}
    ${card(
      "Hottest CPU",
      cpuLevel,
      cpu ? `${cpu.cpu_temp_c!.toFixed(1)} °C` : "—",
      cpu ? `${cpu.host} · ${cpu.cpu_model ?? ""}` : "No current reading",
      cpu
    )}
    ${card(
      "Hottest GPU",
      gpuLevel,
      gpu ? `${gpu.temp_c!.toFixed(1)} °C` : "—",
      gpu ? `${gpu.host} · ${gpuName(gpu)}` : "No current reading",
      gpu
    )}
    ${card(
      "Fullest disk",
      disk?.level,
      disk ? fullness(disk.disk.used_pct!) : "—",
      disk ? `${disk.host} · ${shortened(disk.disk.path, 18)} · ${size(disk.disk.free_bytes ?? 0)} free` : "No current reading",
      disk
    )}
    ${card(
      "Active alerts",
      alarmLevel[summary.fleet_status],
      html`${c.firing_alerts} <small>${alarmWord[summary.fleet_status]}</small>`,
      alarmText.filter(Boolean).join(" · ") || "None muted",
      "alerts"
    )}
  </section>`;
}

const hostList = (): Table<HostRollup> => ({
  id: "hosts",
  name: "Hosts",
  rows: visibleHosts(),
  keyOf: (h) => String(h.id),
  silent: (h) => !isReporting(h.status),
  columns: [
    { id: "host", label: "Host", by: "host", kind: "text", value: (h) => h.host },
    { id: "status", label: "Status", by: "status", kind: "badness", value: (h) => badness(h.status) },
    { id: "cpu", label: "CPU model", by: "CPU model", kind: "text", notOnPhone: true, value: (h) => h.cpu_model && `${h.cpu_vendor ?? ""} ${h.cpu_model}` },
    { id: "cpu_temp", label: "CPU temperature", by: "CPU temperature", kind: "number", reading: true, value: (h) => asShown(h.cpu_temp_c, 1) },
    { id: "cpu_use", label: "CPU use", by: "CPU use", kind: "number", reading: true, value: (h) => asShown(h.cpu_pct) },
    { id: "memory", label: "Memory", by: "memory use", kind: "number", reading: true, value: (h) => asShown(h.mem_pct) },
    { id: "gpus", label: "GPUs", by: "number of GPUs", kind: "count", value: (h) => h.gpu_count },
  ],
});

function hostTable(): Html {
  if (!state.summary) return notKnown();
  const table = hostList();
  if (table.rows.length === 0) {
    return html`<div class="empty-state">No hosts yet. ${can("manage_nodes")
      ? html`<button class="btn small" data-action="addHost">Add the first one</button>`
      : "Someone who may manage nodes can add them under Settings."}</div>`;
  }
  return html`<table class="cards">
    <thead><tr>${table.columns.map((c) => c.id).map(headOf(table))}</tr></thead>
    <tbody data-table="${table.id}">${ordered(table).map(hostRow)}</tbody>
  </table>`;
}

function hostRow(h: HostRollup): Html {
  const old = !isReporting(h.status);
  const gpus = [
    [h.nvidia_gpu_count, "NVIDIA"],
    [h.amd_gpu_count, "AMD"],
    [h.gpu_count - h.nvidia_gpu_count - h.amd_gpu_count, "other"],
  ].flatMap(([n, vendor]) => (n ? [`${n} ${vendor}`] : []));
  return html`<tr class="${h.status === "critical" || h.status === "offline" ? "row-crit" : ""} ${old && "old"} opens">
    <td class="lead">${hostLink(h.host, "host")}
      ${h.url && html`<span class="note url">${h.url}</span>`}</td>
    <td class="head">${statusPill(h.status)}
      ${h.sensor_error_count > 0 && html`<span class="pill warn">${count(h.sensor_error_count, "sensor error")}</span>`}
      ${readingAge(h)}
      ${old && h.status !== "disabled" && h.last_error && html`<div class="note wrap">${h.last_error}</div>`}</td>
    <td class="no-phone">${h.cpu_vendor && html`<span class="vbadge ${h.cpu_vendor}">${h.cpu_vendor.toUpperCase()}</span>`}${h.cpu_model ?? "—"}</td>
    <td data-label="CPU">${temperature(h.cpu_temp_c, severity(h.host, "cpu_temp", h.cpu_temp_c))}</td>
    <td data-label="CPU use">${gauge(h.cpu_pct, severity(h.host, "cpu_usage", h.cpu_pct) ?? severity(h.host, "cpu_usage_idle"), "cpu")}</td>
    <td data-label="Memory">${gauge(h.mem_pct, severity(h.host, "memory_usage", h.mem_pct), "ram", amount(h.mem_used_bytes, h.mem_total_bytes))}</td>
    <td data-label="GPUs">${gpus.join(" + ") || html`<span class="note">none</span>`}</td>
  </tr>`;
}

function chartPanel(slot: Slot): Html {
  return html`<div class="panel">
    <div class="panel-header">
      <select class="ctrl chart-select" aria-label="Chart" data-change="chart" data-slot="${slot.id}">
        ${Object.entries(CHARTS).filter(([id]) => id !== "gpu_temps").map(([id, { label }]) => html`<option value="${id}"${flag("selected", slot.chosen === id)}>${label}</option>`)}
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
        <div class="panel-header"><h2 class="panel-title">Active alerts</h2>
          <button class="btn small" data-action="openAlerts">View all</button></div>
        <div data-live="alarms"></div>
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">Hosts</h2>
          ${can("manage_nodes") && html`<button class="btn small" data-action="addHost">Add host</button>`}</div>
        ${tablePlace("hosts")}
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">GPUs</h2></div>
        ${tablePlace("gpus")}
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">Disks</h2></div>
        ${tablePlace("disks")}
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">NVMe drives</h2></div>
        ${tablePlace("drives")}
      </section>
      <section class="bottom-grid">
        ${slots.map(chartPanel)}
      </section>
    </div>`,
  live: {
    filters,
    kpis,
    hosts: hostTable,
    hostsSort: () => sortBar(hostList()),
    gpus: gpuTable,
    gpusSort: () => sortBar(gpuList()),
    disks: diskTable,
    disksSort: () => sortBar(diskList()),
    drives: driveTable,
    drivesSort: () => sortBar(driveList()),
    alarms: () => alarmList(5),
  },
  load: async () => {
    await Promise.all(slots.map(loadChart));
  },
  drawn: () => drawSlots(slots),
  actions: {
    vendor: (el) => {
      state.vendor = (el as HTMLSelectElement).value;
      return refresh();
    },
    chart: (el) => {
      const slot = slots.find((s) => s.id === el.dataset.slot);
      if (slot) slot.chosen = (el as HTMLSelectElement).value;
      return refresh();
    },
  },
};
