/** The limits of machines and devices: which one counts, and what a change would do. */
import { size } from "./disks.ts";
import { hasLevels, lasts, machineValues, ownValues, RULES, withMachine, withOwn, withUnit, type Rule, type Values } from "./policy.ts";
import type { AlarmDefaults, AlarmPolicy, AlertSeverity, DeviceAlarms, HostAlarms, HostAlarmsUpdate } from "./protocol.gen";

/** The limits of a machine, or the defaults for new machines. */
export type Limits = HostAlarms | AlarmDefaults;

export interface Edit {
  rule: Rule;
  /** The id of a device. Without one, the rule is that of the machine. */
  device?: string;
  /** Null lets a device follow its machine again. */
  values: Values | null;
}

/** Null for the defaults. */
export const machineIn = (limits: Limits): HostAlarms | null => ("node_id" in limits ? limits : null);

export const devicesOf = (limits: Limits): DeviceAlarms[] => machineIn(limits)?.devices ?? [];

/** What is stored for a machine or a device. Null for a device that follows its machine. */
export function storedIn(limits: Limits, rule: Rule, device?: string): Values | null {
  if (device === undefined) return machineValues(rule, limits.policy);
  const own = devicesOf(limits).find((d) => d.id === device)?.own;
  return own ? ownValues(rule, own) : null;
}

/** The rule that counts for a machine or a device. */
export function valuesOf(limits: Limits, rule: Rule, device?: string): Values {
  return storedIn(limits, rule, device) ?? machineValues(rule, limits.policy);
}

/** The devices with this rule for themselves. */
export const differingDevices = (limits: Limits, rule: Rule): DeviceAlarms[] =>
  devicesOf(limits).filter((d) => ownValues(rule, d.own));

export const same = (a: Values | null, b: Values | null): boolean => JSON.stringify(a) === JSON.stringify(b);

/** The rules in which a machine differs from the defaults for new ones. */
export const differing = (limits: Limits, defaults: Limits, rules = RULES): Rule[] =>
  rules.filter((rule) => !same(storedIn(limits, rule), storedIn(defaults, rule)));

export function policyWith(policy: AlarmPolicy, edits: Edit[]): AlarmPolicy {
  return edits.reduce((p, { rule, device, values }) => (device === undefined && values ? withMachine(rule, p, values) : p), policy);
}

/** What to send, so that only the edited rules change. */
export function updateWith(limits: HostAlarms, edits: Edit[]): HostAlarmsUpdate {
  const devices = limits.devices.map(({ id, own }) => ({
    id,
    own: edits.reduce((rules, e) => (e.device === id ? withOwn(e.rule, rules, e.values) : rules), own),
  }));
  return {
    revision: limits.revision,
    policy: policyWith(limits.policy, edits),
    devices: devices.filter((d) => Object.keys(d.own).length > 0),
  };
}

// ---- What the monitor will do ------------------------------------------------
//
// A copy of what `rules.rs` and `alerts.rs` decide, only to say it beforehand. Both sides
// are tested with the cases in crates/monitor/src/tests/fixtures/levels.json.

export interface Reading {
  /** Null when it is not known now. */
  value: number | null;
  /** Of a file system: the bytes that are left, and those that programs can use in all. */
  free?: number;
  usable?: number;
  /** A GPU that is powered down is neither hot nor busy, and nobody expects it to work. */
  asleep?: boolean;
}

export interface Alert {
  severity: AlertSeverity;
  /** The limit that it was last compared with. */
  threshold?: number | null;
}

type Margins = Pick<AlarmPolicy, "hysteresis_c" | "hysteresis_pct">;

/** Where a level begins for this reading. For a large disk that depends on what is free. */
export function limitAt(rule: Rule, values: Values, level: AlertSeverity, reading: Reading): number {
  if (!hasLevels(rule)) return values.below as number;
  const [limit, free] = (level === "critical" ? [values.crit, values.free_crit] : [values.warn, values.free_warn]) as number[];
  if (!free || !reading.usable) return limit;
  return Math.max(limit, 100 * (1 - (free * 1024 ** 3) / reading.usable));
}

/** How far below its limit a reading must fall before the alert ends. */
function marginAt(rule: Rule, limit: number, margins: Margins): number {
  const most = Math.min(rule.unit === "°C" ? margins.hysteresis_c : margins.hysteresis_pct, limit / 2);
  return rule.device === "filesystem" ? Math.min(most, (100 - limit) / 2) : most;
}

/** A limit that rises by less was not raised by anybody, as in the monitor (`RAISED` in `alerts.rs`). */
const RAISED = 0.05;

/** The level of a reading with these limits. An alert that is open goes on for a while below its limit. */
export function levelOf(rule: Rule, values: Values, reading: Reading, margins: Margins, alert: Alert | null): AlertSeverity | null {
  if (values.enabled === false) return null;
  const { value } = reading;
  // Without a reading nothing begins, and nothing ends.
  if (value === null) return alert?.severity ?? null;
  if (!hasLevels(rule)) return !reading.asleep && value <= (values.below as number) ? "warning" : null;

  const [warn, crit] = (["warning", "critical"] as const).map((level) => limitAt(rule, values, level, reading));
  const margin = (limit: number) => marginAt(rule, limit, margins);
  const critical = alert?.severity === "critical";
  const now = critical ? crit : warn;
  // An alert must not go on because of a limit that somebody has raised since.
  const raised = alert?.threshold != null && now - alert.threshold > RAISED;
  const begins = (limit: number, reached: boolean) => limit - (reached && !raised ? margin(limit) : 0);
  if (value >= begins(crit, critical)) return "critical";
  return value >= begins(warn, alert !== null) ? "warning" : null;
}

/** An amount that leaves out what nobody needs, such as "78 °C" or "81.5 °C". */
const amount = (rule: Rule, value: number): string => withUnit(rule, String(Number(value.toFixed(1))));

/** Where a reading stands compared with its limits. */
export function standing(rule: Rule, values: Values, reading: Reading): { level: AlertSeverity | null; text: string } {
  const { value } = reading;
  if (values.enabled === false) return { level: null, text: "the rule is off" };
  if (reading.asleep) return { level: null, text: "asleep" };
  if (value === null) return { level: null, text: "not measured" };
  const level = levelOf(rule, values, reading, { hysteresis_c: 0, hysteresis_pct: 0 }, null);
  if (!hasLevels(rule)) return { level, text: level ? "below the limit" : "above the limit" };

  const warn = values.warn as number;
  if (!level && value >= warn) return { level, text: `no alert, because ${size(reading.free!)} are free` };
  const name = level === "critical" ? "critical limit" : "warning";
  const apart = Math.abs(value - (level ? limitAt(rule, values, level, reading) : warn));
  const points = Math.round(apart);
  const distance = rule.unit === "°C" ? `${apart.toFixed(1)} °C` : `${points} ${points === 1 ? "point" : "points"}`;
  // Nobody wants to read about a distance of nothing.
  if (/^0(\.0)? /.test(distance)) return { level, text: `${level ? "at" : "just below"} the ${name}` };
  return { level, text: `${distance} ${level ? "above" : "below"} the ${name}` };
}

/** What becomes of the alert, or of the reading without one. Null when there is nothing to say. */
export function outlook(
  rule: Rule,
  values: Values,
  reading: Reading,
  margins: Margins,
  alert: Alert | null,
  edited: boolean
): { good: boolean; text: string } | null {
  if (alert && edited && values.enabled === false) return { good: true, text: "Saving this ends the alert." };
  if (reading.value === null) return null;
  const next = levelOf(rule, values, reading, margins, alert);
  if (alert && next === alert.severity && hasLevels(rule)) {
    const limit = limitAt(rule, values, next, reading);
    const end = amount(rule, limit - marginAt(rule, limit, margins));
    if (reading.value < limit) return { good: false, text: `The alert stays until it is below ${end}.` };
  }
  if (!edited) return null;
  const waits = values.for_sec === 0 ? "at the next reading" : `if it stays there for ${lasts(values.for_sec as number)}`;
  if (alert && !next) return { good: true, text: "Saving this ends the alert." };
  if (alert?.severity === "critical" && next === "warning") return { good: true, text: "Saving this turns the alert into a warning." };
  if (alert?.severity === "warning" && next === "critical") return { good: false, text: `The alert becomes critical ${waits}.` };
  if (!alert && next) return { good: false, text: `You get an alert ${waits}.` };
  return null;
}
