/** Alert limits as they stand beside readings, and all of them in one table. */
import { fullness } from "./disks";
import { html, type Html } from "./dom";
import { count, isReporting } from "./format";
import { devicesOf, differing, differingDevices, limitAt, machineIn, same, standing, storedIn, valuesOf, type Limits, type Reading } from "./limits";
import { limitsOf, readingOf, rollupOf } from "./lookup";
import { brief, GROUPS, hasLevels, inWords, lasts, ruleOf, RULES, whatDiffers, withUnit, type Rule } from "./policy";
import type { AlertSeverity, DeviceAlarms, DeviceKind, HostAlarms } from "./protocol.gen";
import { state } from "./state";

export const DEVICES: Record<DeviceKind, { one: string; all: string }> = {
  gpu: { one: "GPU", all: "GPUs" },
  filesystem: { one: "disk", all: "disks" },
  nvme: { one: "NVMe drive", all: "NVMe drives" },
};

export const PENCIL = html`<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linejoin="round" aria-hidden="true"><path d="M4 20l1-5L16 4l4 4L9 19z"/></svg>`;
const SLIDERS = html`<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h16"/><circle cx="9" cy="6" r="2.2"/><circle cx="15" cy="12" r="2.2"/><circle cx="7" cy="18" r="2.2"/></svg>`;

export const TONES: Record<AlertSeverity, string> = { warning: "c-amber", critical: "c-red" };

/** The id of a machine, or nothing for the defaults of new machines. */
const nodeOf = (limits: Limits): number | undefined => machineIn(limits)?.node_id;

/** A device in two parts, such as "GPU 0" and its model. A path stays whole. */
export function partsOf({ kind, name }: Pick<DeviceAlarms, "kind" | "name">): [name: string, model: string] {
  const parts = kind === "filesystem" ? null : /^(GPU \d+|\S+) \((.*)\)$/.exec(name);
  return parts ? [parts[1], parts[2]] : [name, ""];
}

/** A reading as the rest of the page shows it. */
export const measured = (rule: Rule, value: number): string =>
  rule.unit === "°C" ? `${value.toFixed(1)} °C` : rule.device === "filesystem" ? fullness(value) : `${value.toFixed(0)}%`;

/** The devices of a kind that the last readings show. */
export function presentDevices(host: string, kind: DeviceKind): string[] {
  if (kind === "gpu") return state.gpus.filter((g) => g.host === host).map((g) => g.gpu_id);
  const disks = state.disks.find((d) => d.host === host);
  return ((kind === "nvme" ? disks?.nvme : disks?.filesystems)?.items ?? []).map((d) => d.id);
}

interface Shown {
  device?: string;
  /** Instead of the limits. */
  text?: string;
  /** Opens every rule of the device instead of this one of the whole machine. */
  whole?: boolean;
  /** Tells buttons for the same rule apart. */
  place: string;
}

/** Limits that open the window to change them. They look and work the same everywhere. */
export function limitButton(limits: Limits, rule: Rule, { device, text, whole, place }: Shown): Html {
  const values = valuesOf(limits, rule, device);
  const name = devicesOf(limits).find((d) => d.id === device)?.name;
  const about = whole && name ? `all rules of ${name}` : `${rule.title}${name ? ` of ${name}` : ""}`;
  return html`<button type="button" class="limit-btn ${values.enabled === false && "off"}" data-action="limit"
    data-node="${nodeOf(limits)}" data-rule="${!whole && rule.id}" data-device="${device}" data-key="limit-${place}-${rule.id}-${device}"
    title="${rule.title}: ${inWords(rule, values)}" aria-label="${text ?? brief(rule, values)}. Change ${about}">${text ?? brief(rule, values)} ${PENCIL}</button>`;
}

/** The limits under a large number. A click anywhere in the card changes them. */
export function cardLimits(host: string, rule: Rule, device?: string): Html | false {
  const limits = limitsOf(host);
  if (!limits) return false;
  const values = valuesOf(limits, rule, device);
  const row = (name: string, limit: number | boolean, free: number | boolean | undefined) =>
    html`<span class="card-limit"><span>${name}</span> <b>${withUnit(rule, limit)}${!!free && html`, ${String(free)} GiB<span class="no-phone"> free</span>`}</b></span>`;
  return html`<button type="button" class="card-limits" data-action="limit" data-node="${limits.node_id}" data-rule="${rule.id}"
    data-device="${device}" data-key="card-limit-${rule.id}" title="Change the alert limits">
    <span>${values.enabled === false
      ? "Alerts are off"
      : html`${row("Warning", values.warn, values.free_warn)}${row("Critical", values.crit, values.free_crit)}`}</span>${PENCIL}</button>`;
}

/** The limits of what a chart shows, for its head. */
export function chartLimits(host: string, rules: Rule[]): Html | false {
  const limits = limitsOf(host);
  const shown = rules.filter((r) => !r.device || presentDevices(host, r.device).some((id) => readingOf(host, r, id)?.value != null));
  if (!limits || shown.length === 0) return false;
  return html`<span class="chips">${shown.map((rule) => {
    const own = differingDevices(limits, rule).length;
    const name = shown.length > 1 ? rule.short : "Limits";
    const text = `${name} ${brief(rule, valuesOf(limits, rule)).replace("Off", "off")}${own ? ` · ${own} ${own === 1 ? "differs" : "differ"}` : ""}`;
    return limitButton(limits, rule, { text, place: "chart" });
  })}</span>`;
}

export const limitHead = (): Html | false => state.host !== null && !!limitsOf(state.host) && html`<th>Alert limits</th>`;

/** The cell of a device in the tables on the page of a machine. */
export function limitCell(host: string, id: string, device: string): Html | false {
  const limits = state.host !== null && limitsOf(host);
  if (!limits) return false;
  const rule = ruleOf(id);
  const known = limits.devices.find((d) => d.id === device);
  if (!known && rule.device !== "gpu") {
    return html`<td data-label="Alert limits"><span class="note" title="Removable and read-only disks are not watched">not watched</span></td>`;
  }
  const own = !!known && Object.keys(known.own).length > 0;
  return html`<td data-label="Limits" class="${own && "full"}"><span class="chips">${limitButton(limits, rule, { device, whole: !!known, place: "table" })}
    ${own && html`<span class="pill own">Own limits</span>`}</span></td>`;
}

/** Opens the table with all limits of a machine. */
export const allLimitsButton = (host: string): Html | false => {
  const limits = limitsOf(host);
  return !!limits && html`<button type="button" class="btn primary all-limits" data-action="allLimits" data-node="${limits.node_id}" data-key="allLimits">${SLIDERS} Alert limits</button>`;
};

// ---- All rules in one table --------------------------------------------------

/** The reading that is closest to its limit, whatever that is for its device. */
function closest(limits: HostAlarms, rule: Rule): { device?: string; reading: Reading; value: number } | undefined {
  const ids = rule.device ? presentDevices(limits.host, rule.device) : [undefined];
  const distance = (device: string | undefined, reading: Reading, value: number) => {
    const limit = limitAt(rule, valuesOf(limits, rule, device), "warning", reading);
    return hasLevels(rule) ? limit - value : value - limit;
  };
  return ids
    .flatMap((device) => {
      const reading = readingOf(limits.host, rule, device);
      return reading?.value != null && !reading.asleep ? [{ device, reading, value: reading.value }] : [];
    })
    .sort((a, b) => distance(a.device, a.reading, a.value) - distance(b.device, b.reading, b.value))[0];
}

function readingNow(limits: HostAlarms, rule: Rule): Html | false {
  if (!rule.unit) return false;
  const status = rollupOf(limits.host)?.status;
  if (!status || !isReporting(status)) return html`<span class="note">No current reading</span>`;
  const found = closest(limits, rule);
  if (!found) {
    const none = rule.device && presentDevices(limits.host, rule.device).length === 0;
    return html`<span class="note">${none ? `No ${DEVICES[rule.device!].one} in this machine` : "Not measured"}</span>`;
  }
  const { level, text } = standing(rule, valuesOf(limits, rule, found.device), found.reading);
  return html`${found.device !== undefined && `${shortName(limits, rule.device!, found.device)}: `}${measured(rule, found.value)}
    <span class="${level ? TONES[level] : "note"}">${level && "▲ "}${text}</span>`;
}

function shortName(limits: Limits, kind: DeviceKind, id: string): string {
  const known = devicesOf(limits).find((d) => d.id === id);
  if (known) return partsOf(known)[0];
  const gpu = state.gpus.find((g) => g.gpu_id === id);
  return gpu ? `GPU ${gpu.index}` : DEVICES[kind].one;
}

/** Every rule of a machine, or of the defaults for new ones. */
export function limitsTable(limits: Limits, withReadings: boolean): Html {
  const defaults = state.settings.alarms;
  const machine = machineIn(limits);
  const anyOwn = RULES.some((rule) => differingDevices(limits, rule).length > 0);
  const readings = withReadings && state.summary !== null && machine;
  const columns = 3 + Number(anyOwn) + Number(!!readings);

  const row = (rule: Rule) => {
    const values = valuesOf(limits, rule);
    const own = differingDevices(limits, rule);
    const usual = defaults && machine && storedIn(defaults, rule);
    const waits = values.for_sec !== undefined && lasts(values.for_sec as number);
    const other = usual && !same(usual, values) && html`<span class="note">${waits && "· "}default ${whatDiffers(rule, usual, values).replace(/^for /, "")}</span>`;
    return html`<tr>
      <td class="lead">${rule.title}</td>
      <td class="head">${limitButton(limits, rule, { place: "all" })}</td>
      ${anyOwn && html`<td class="${own.length > 0 && "full"}">${own.length > 0 && html`<span class="chips">${own.map((d) =>
        limitButton(limits, rule, { device: d.id, text: `${partsOf(d)[0]}: ${brief(rule, valuesOf(limits, rule, d.id))}`, place: "all" })
      )}</span>`}</td>`}
      ${waits ? html`<td data-label="Must last">${waits} ${other}</td>` : html`<td>${other}</td>`}
      ${readings && html`<td class="reading full">${readingNow(readings, rule)}</td>`}
    </tr>`;
  };
  return html`<table class="cards limits-table">
    <thead><tr><th>Rule</th><th>Warning / critical</th>${anyOwn && html`<th>Own limits</th>`}<th>Must last</th>${readings && html`<th>Reading now</th>`}</tr></thead>
    <tbody>${(Object.keys(GROUPS) as (keyof typeof GROUPS)[]).map(
      (group) => html`<tr class="group"><th colspan="${columns}">${GROUPS[group]}</th></tr>${RULES.filter((r) => r.group === group).map(row)}`
    )}</tbody>
  </table>`;
}

/** Below the table: how a machine differs from the defaults, and the way back to them. */
export function defaultsLine(limits: Limits): Html | false {
  const defaults = state.settings.alarms;
  const machine = machineIn(limits);
  if (!defaults || !machine) return false;
  const n = differing(limits, defaults).length;
  return html`<button type="button" class="btn" data-action="loadDefaults" data-node="${machine.node_id}" data-key="loadDefaults">Load the defaults…</button>
    <span class="note grow">${n === 0
      ? `${machine.host} has the same limits as the defaults for new machines.`
      : `${machine.host} differs from the defaults for new machines in ${count(n, "rule")}.`}</span>`;
}
