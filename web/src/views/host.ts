import { tally, tallyText } from "../alarms";
import { api, MOST_PAST_ALERTS } from "../api";
import { chartHolder } from "../charts";
import { fullest, fullness, shortened, size } from "../disks";
import { html, type Html } from "../dom";
import { hostChoice, periodChoice } from "../filters";
import { count, duration, gib, isReporting, readingAge, statusPill } from "../format";
import { CHARTS, drawSlots, hasSource, loadChart, newSlot, rulesOf, type Slot } from "../history";
import { allLimitsButton, cardLimits, chartLimits } from "../limit-views";
import { severity } from "../lookup";
import { ruleOf } from "../policy";
import type { AlertEvent, HostDetail, HostRollup, TempSensorReading } from "../protocol.gen";
import {
  alarmList,
  amount,
  card,
  diskList,
  diskTable,
  driveList,
  driveTable,
  gpuList,
  gpuName,
  gpuTable,
  notKnown,
  visibleDisks,
  visibleGpus,
} from "../readings";
import { asShown } from "../sort";
import { headOf, ordered, sortBar, tablePlace, type Table } from "../sort-views";
import { can, state } from "../state";
import type { View } from "../view";
import { pastAlerts, pastList } from "./alerts";

/** The charts of each part. A part shows those that this host has readings for. */
const PARTS = {
  processor: ["cpu_temp", "cpu_use", "memory"],
  gpu: ["gpu_temps", "gpu_use", "vram", "power"],
  disk: ["disk", "nvme_temp", "inodes"],
};

/** What only this page needs, for the host it belongs to. */
interface Loaded {
  host: string | null;
  detail: HostDetail | null;
  past: AlertEvent[] | null;
  slots: Map<string, Slot>;
}

const nothing = (host: string | null): Loaded => ({ host, detail: null, past: null, slots: new Map() });
let loaded = nothing(null);

/** Never what was loaded for the host that was open before. */
function current(): Loaded {
  if (loaded.host !== state.host) loaded = nothing(state.host);
  return loaded;
}

const rollup = (): HostRollup | undefined => state.summary?.hosts.find((h) => h.host === state.host);

function slotsOf(part: keyof typeof PARTS): Slot[] {
  const { slots } = current();
  // Some file systems, such as Btrfs, have no inodes to run out of.
  const inodes = visibleDisks().some((d) => d.filesystems?.items.some((f) => f.inodes_used_pct != null));
  return PARTS[part]
    .filter((chart) => hasSource(chart) && (chart !== "inodes" || inodes))
    .map((chart) => {
      const slot = slots.get(chart) ?? newSlot(`host-${chart}`, chart);
      slots.set(chart, slot);
      return slot;
    });
}

const allSlots = () => (Object.keys(PARTS) as (keyof typeof PARTS)[]).flatMap(slotsOf);

const charts = (part: keyof typeof PARTS) => (): Html => html`${slotsOf(part).map(
  (slot) => html`<section class="panel">
    <div class="panel-header"><h3 class="panel-title">${CHARTS[slot.chosen].label}</h3>${chartLimits(state.host!, rulesOf(slot.chosen))}</div>
    ${chartHolder(slot.id)}
  </section>`
)}`;

function filters(): Html {
  return html`<div class="vars-bar"><div class="vars-group-row">
    ${hostChoice()}
    ${periodChoice()}
    <span class="note">Readings are kept for ${count(state.historyDays, "day")}.</span>
  </div>${allLimitsButton(state.host!)}</div>`;
}

function cards(): Html {
  const host = rollup();
  if (!host) return notKnown();
  const live = isReporting(host.status);
  const snapshot = current().detail?.snapshot;
  const none = "No current reading";
  const value = (v: number | null | undefined, text: (v: number) => string) => (live && v != null ? text(v) : "—");
  const at = (kind: Parameters<typeof severity>[1], v?: number | null) => (live ? severity(host.host, kind, v) : null);
  const limits = (rule: string, device?: string) => cardLimits(host.host, ruleOf(rule), device);

  const gpu = visibleGpus()
    .filter((g) => live && g.temp_c != null)
    .sort((a, b) => b.temp_c! - a.temp_c!)[0];
  const disk = live ? fullest(visibleDisks(), state.summary?.anomalies ?? []) : undefined;
  const alarms = state.summary?.anomalies.filter((a) => a.host === host.host) ?? [];
  const counts = tally(alarms);
  const worst = counts.critical > 0 ? "critical" : counts.warning > 0 ? "warning" : null;

  return html`<section class="kpi-grid">
    ${card(
      "CPU temperature",
      at("cpu_temp", host.cpu_temp_c),
      value(host.cpu_temp_c, (v) => `${v.toFixed(1)} °C`),
      live && host.cpu_temp_c != null ? host.cpu_model ?? "" : none,
      false,
      limits("cpu_temp")
    )}
    ${card(
      "CPU use",
      at("cpu_usage", host.cpu_pct) ?? at("cpu_usage_idle"),
      value(host.cpu_pct, (v) => `${v.toFixed(0)}%`),
      live && snapshot ? count(snapshot.cpu.logical_cores, "thread") : none,
      false,
      limits("cpu_usage_pct")
    )}
    ${card(
      "Memory",
      at("memory_usage", host.mem_pct),
      value(host.mem_pct, (v) => `${v.toFixed(0)}%`),
      (live && amount(host.mem_used_bytes, host.mem_total_bytes)) || none,
      false,
      limits("memory_usage_pct")
    )}
    ${card(
      "Hottest GPU",
      gpu && severity(gpu.host, "gpu_temp", gpu.temp_c, gpu.gpu_id),
      gpu ? `${gpu.temp_c!.toFixed(1)} °C` : "—",
      gpu ? gpuName(gpu) : host.gpu_count ? none : "No GPUs",
      false,
      host.gpu_count > 0 && limits("gpu_temp", gpu?.gpu_id)
    )}
    ${card(
      "Fullest disk",
      disk?.level,
      disk ? fullness(disk.disk.used_pct!) : "—",
      disk ? `${shortened(disk.disk.path, 18)} · ${size(disk.disk.free_bytes ?? 0)} free` : none,
      false,
      limits("disk_space", disk?.disk.id)
    )}
    ${card("Active alerts", worst, String(counts.critical + counts.warning), tallyText(counts) || "None muted")}
  </section>`;
}

function about(): Html {
  const host = rollup();
  if (!host) return notKnown();
  const snapshot = current().detail?.snapshot;
  const facts: [name: string, value: Html | string | false | null | undefined][] = [
    ["Status", html`${statusPill(host.status)} ${readingAge(host)}`],
    ["Problem", !isReporting(host.status) && host.status !== "disabled" && host.last_error],
    ["Address", host.url],
    ["System", snapshot && `${snapshot.os_pretty}, Linux ${snapshot.kernel}`],
    ["Running for", snapshot && `${duration(snapshot.uptime_sec)}${isReporting(host.status) ? "" : " at the last reading"}`],
    ["Processor", host.cpu_model],
    ["Memory", host.mem_total_bytes ? gib(host.mem_total_bytes) : null],
    ["seebeck-node", snapshot && `Version ${snapshot.node_version}`],
    ...(snapshot?.sensor_errors ?? []).map((e): [string, string] => ["Sensor error", `${e.component}: ${e.message}`]),
    ...(snapshot?.unsupported ?? []).map((u): [string, string] => ["Not available", `${u.reading}: ${u.reason}`]),
  ];
  return html`<dl class="facts">
    ${facts.map(([name, value]) => value && html`<dt>${name}</dt><dd>${value}</dd>`)}
  </dl>`;
}

const isOld = () => !isReporting(rollup()?.status ?? "pending");

const sensorList = (): Table<TempSensorReading> => ({
  id: "host-sensors",
  name: "Temperature sensors",
  rows: current().detail?.snapshot?.cpu.sensors ?? [],
  keyOf: (s) => `${s.chip}/${s.label}`,
  silent: isOld,
  columns: [
    { id: "sensor", label: "Sensor", by: "sensor name", kind: "text", value: (s) => `${s.chip} ${s.label}` },
    { id: "temp", label: "Temperature", by: "temperature", kind: "number", reading: true, value: (s) => asShown(s.temp_c, 1) },
    { id: "highest", label: "Highest allowed", by: "highest allowed temperature", kind: "number", value: (s) => asShown(s.crit_c ?? s.high_c, 1) },
  ],
});

function sensors(): Html {
  if (!current().detail) return notKnown();
  const table = sensorList();
  const old = isOld();
  if (table.rows.length === 0) return html`<div class="empty-state">No other temperature sensors.</div>`;
  const degrees = (v?: number | null) => (v == null ? html`<span class="note">—</span>` : `${v.toFixed(1)} °C`);
  return html`<table class="cards">
    <thead><tr>${table.columns.map((c) => c.id).map(headOf(table))}</tr></thead>
    <tbody data-table="${table.id}">${ordered(table).map(
      (s) => html`<tr class="${old && "old"}"><td class="lead">${s.chip} <span class="note">${s.label}</span></td>
        <td class="head">${degrees(s.temp_c)}</td><td data-label="Highest allowed">${degrees(s.crit_c ?? s.high_c)}</td></tr>`
    )}</tbody>
  </table>`;
}

/** The title over current readings. Those of a silent host stand under their age instead. */
const heading = (now: string, otherwise: string) => (): Html => {
  const host = rollup();
  if (!host || isReporting(host.status)) return html`${now}`;
  return html`${otherwise} ${statusPill(host.status)} ${readingAge(host)}`;
};

const TITLES = {
  gpusTitle: heading("Now", "GPUs"),
  disksTitle: heading("Local disks now", "Local disks"),
  drivesTitle: heading("NVMe drives now", "NVMe drives"),
  sensorsTitle: heading("Temperature sensors", "Temperature sensors"),
};

const panel = (title: string, live: string, button?: Html | false) => html`<section class="panel">
  <div class="panel-header"><h3 class="panel-title">${title}</h3>${button}</div>
  <div class="table-wrap" data-live="${live}"></div>
</section>`;

const editButton = () =>
  can("manage_nodes") && html`<button class="btn small" data-action="editHost" data-id="${rollup()?.id}" title="Change its name, address and polling">Edit</button>`;

const readingsPanel = (live: "gpus" | "disks" | "drives" | "sensors") => html`<section class="panel">
  <div class="panel-header"><h3 class="panel-title" data-live="${live}Title"></h3></div>
  ${tablePlace(live)}
</section>`;

export const hostPage: View = {
  get title() {
    return state.host ?? "Host";
  },
  showsFleet: true,
  frame: () => {
    if (state.summary && !rollup()) {
      return html`<div data-live="filters"></div><div class="content"><div class="panel"><div class="empty-state">
        There is no host named <strong>${state.host}</strong>. It may have been renamed or deleted.
      </div></div></div>`;
    }
    return html`<div data-live="filters"></div>
      <div class="content">
        <div data-live="cards"></div>
        <div class="chart-grid">${panel("Active alerts", "alarms")}${panel("This machine", "about", editButton())}</div>
        <h2 class="part-title">Processor and memory</h2>
        <div class="chart-grid" data-live="processorCharts"></div>
        <h2 class="part-title">GPUs</h2>
        ${readingsPanel("gpus")}
        <div class="chart-grid" data-live="gpuCharts"></div>
        <h2 class="part-title">Disks</h2>
        ${readingsPanel("disks")}
        ${readingsPanel("drives")}
        <div class="chart-grid" data-live="diskCharts"></div>
        <h2 class="part-title">More</h2>
        ${readingsPanel("sensors")}
        <section class="panel">
          <div class="panel-header"><h3 class="panel-title">Past alerts</h3></div>
          ${tablePlace("past")}
        </section>
      </div>`;
  },
  live: {
    ...TITLES,
    filters,
    cards,
    about,
    alarms: () => alarmList(),
    processorCharts: charts("processor"),
    gpus: gpuTable,
    gpusSort: () => sortBar(gpuList()),
    gpuCharts: charts("gpu"),
    disks: diskTable,
    disksSort: () => sortBar(diskList()),
    drives: driveTable,
    drivesSort: () => sortBar(driveList()),
    diskCharts: charts("disk"),
    sensors,
    sensorsSort: () => sortBar(sensorList()),
    past: () => {
      const { past } = current();
      return past ? pastAlerts(past, past.length >= MOST_PAST_ALERTS) : notKnown();
    },
    pastSort: () => sortBar(pastList(current().past ?? [])),
  },
  load: async () => {
    const here = current();
    if (here.host === null || !rollup()) return;
    [here.detail, here.past] = await Promise.all([api.host(here.host), api.pastAlerts(here.host)]);
    await Promise.all(allSlots().map(loadChart));
  },
  drawn: () => {
    if (rollup()) drawSlots(allSlots());
  },
};
