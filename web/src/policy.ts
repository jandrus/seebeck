/** The alert rules: what each one is called, what can be set in it, and how it reads. */
import type { AlarmPolicy, AlertConditionKind, DeviceKind, DeviceRules } from "./protocol.gen";

/**
 * What is set in one rule, by the names of its fields. `enabled` is its switch. A rule
 * always changes as a whole, for a machine as well as for one device.
 */
export type Values = Record<string, number | boolean>;

export interface Field {
  name: string;
  label: string;
  /** The same range as `AlarmPolicy::validate` in the monitor. */
  min: number;
  max: number;
  decimals?: boolean;
}

export const GROUPS = {
  load: "Temperature and load",
  disks: "Disks",
  hosts: "Machine and reminders",
};

export interface Rule {
  id: string;
  group: keyof typeof GROUPS;
  title: string;
  /** Tells it from another rule in the same chart. */
  short?: string;
  about?: string;
  /** The alerts that it causes. */
  kinds: AlertConditionKind[];
  /** Of a rule about a reading. */
  unit?: "°C" | "%";
  /** Single devices of this kind can have the rule for themselves. */
  device?: DeviceKind;
  fields: Field[];
  /** More limits, which have to be met as well. */
  free?: { note: string; fields: Field[] };
  /** Where each value stands in the limits of a machine. */
  places: Record<string, string>;
  /** Where it stands in the rules of a device, if that is somewhere else. */
  ownPlaces?: Record<string, string>;
}

const DAY = 86_400;
const whole = (name: string, label: string, min: number, max: number): Field => ({ name, label, min, max });
const decimal = (name: string, label: string, min: number, max: number): Field => ({ name, label, min, max, decimals: true });
const lasting = (max = DAY) => whole("for_sec", "Must last (s)", 0, max);
const levels = (unit: string, min: number, max: number): Field[] => [
  decimal("warn", `Warning (${unit})`, min, max),
  decimal("crit", `Critical (${unit})`, min, max),
  lasting(),
];
const DEGREES = levels("°C", 0, 150);
const PERCENT = levels("%", 0, 100);
const IDLE = [decimal("below", "Below (%)", 0, 100), lasting(7 * DAY)];
/** Leaves room on both sides, so that an alert can always begin and end. */
const DISK_PERCENT = levels("%", 1, 99);
const pairAt = (key: string) => ({
  enabled: `${key}.enabled`,
  warn: `${key}.warn`,
  crit: `${key}.crit`,
  for_sec: `${key}.for_sec`,
});

export const RULES: Rule[] = [
  { id: "cpu_temp", group: "load", title: "CPU temperature", kinds: ["cpu_temp"], unit: "°C", fields: DEGREES, places: pairAt("cpu_temp") },
  { id: "gpu_temp", group: "load", title: "GPU temperature", short: "GPU", kinds: ["gpu_temp"], unit: "°C", device: "gpu", fields: DEGREES, places: pairAt("gpu_temp") },
  { id: "gpu_hotspot_temp", group: "load", title: "AMD GPU hotspot", short: "Hotspot", kinds: ["gpu_hotspot_temp"], unit: "°C", device: "gpu", fields: DEGREES, places: pairAt("gpu_hotspot_temp") },
  { id: "cpu_usage_pct", group: "load", title: "CPU use", short: "High", kinds: ["cpu_usage"], unit: "%", fields: PERCENT, places: pairAt("cpu_usage_pct") },
  {
    id: "cpu_usage_idle",
    group: "load",
    title: "CPU unexpectedly idle",
    short: "Idle",
    kinds: ["cpu_usage_idle"],
    unit: "%",
    fields: IDLE,
    places: { enabled: "cpu_usage_idle.enabled", below: "cpu_usage_idle.below_pct", for_sec: "cpu_usage_idle.for_sec" },
  },
  { id: "memory_usage_pct", group: "load", title: "Memory use", kinds: ["memory_usage"], unit: "%", fields: PERCENT, places: pairAt("memory_usage_pct") },
  { id: "gpu_vram_pct", group: "load", title: "GPU VRAM use", kinds: ["gpu_vram_usage"], unit: "%", device: "gpu", fields: PERCENT, places: pairAt("gpu_vram_pct") },
  { id: "gpu_usage_high_pct", group: "load", title: "GPU use high", short: "High", kinds: ["gpu_usage_high"], unit: "%", device: "gpu", fields: PERCENT, places: pairAt("gpu_usage_high_pct") },
  {
    id: "gpu_usage_idle",
    group: "load",
    title: "GPU unexpectedly idle",
    short: "Idle",
    kinds: ["gpu_usage_idle"],
    unit: "%",
    device: "gpu",
    fields: IDLE,
    places: { enabled: "gpu_usage_idle_enabled", below: "gpu_usage_idle_below_pct", for_sec: "gpu_usage_idle_for_sec" },
    ownPlaces: { enabled: "gpu_usage_idle.enabled", below: "gpu_usage_idle.below_pct", for_sec: "gpu_usage_idle.for_sec" },
  },
  {
    id: "disk_space",
    group: "disks",
    title: "Disk space",
    kinds: ["disk_space"],
    unit: "%",
    device: "filesystem",
    fields: DISK_PERCENT,
    free: {
      note: "But only when no more than this is free as well. 0 for both leaves that out.",
      fields: [whole("free_warn", "Warning (GiB free)", 0, 2 ** 20), whole("free_crit", "Critical (GiB free)", 0, 2 ** 20)],
    },
    places: { ...pairAt("disk_used_pct"), free_warn: "disk_free_warn_gib", free_crit: "disk_free_crit_gib" },
    ownPlaces: { ...pairAt("disk_space.used_pct"), free_warn: "disk_space.free_warn_gib", free_crit: "disk_space.free_crit_gib" },
  },
  {
    id: "disk_inodes_pct",
    group: "disks",
    title: "Disk inodes",
    about: "Too many small files can fill a disk, too.",
    kinds: ["disk_inodes"],
    unit: "%",
    device: "filesystem",
    fields: DISK_PERCENT,
    places: pairAt("disk_inodes_pct"),
  },
  { id: "nvme_temp", group: "disks", title: "NVMe temperature", kinds: ["nvme_temp"], unit: "°C", device: "nvme", fields: DEGREES, places: pairAt("nvme_temp") },
  {
    id: "disk_not_mounted",
    group: "disks",
    title: "Disk not mounted",
    about: "A local file system that was mounted before is gone. USB sticks do not count.",
    kinds: ["disk_not_mounted"],
    device: "filesystem",
    fields: [],
    places: { enabled: "disk_not_mounted_enabled" },
  },
  {
    id: "offline",
    group: "hosts",
    title: "Host offline",
    kinds: ["host_offline"],
    fields: [whole("failures", "Failed polls", 1, 1000), whole("silent", "Or silent for (s)", 5, DAY)],
    places: { enabled: "offline_enabled", failures: "offline_after_failures", silent: "offline_after_sec" },
  },
  {
    id: "stale",
    group: "hosts",
    title: "Stale readings",
    about: "The machine answers, but its readings stopped changing or arrive slowly.",
    kinds: ["stale_telemetry"],
    fields: [whole("after", "Stale after (s)", 5, DAY), whole("slow", "Slow answer (ms)", 1, 60_000)],
    places: { enabled: "stale_telemetry_enabled", after: "stale_after_sec", slow: "high_latency_ms" },
  },
  {
    id: "sensor_error",
    group: "hosts",
    title: "Sensor errors",
    kinds: ["sensor_error"],
    fields: [lasting()],
    places: { enabled: "sensor_error_enabled", for_sec: "sensor_error_for_sec" },
  },
  {
    id: "hardware_drop",
    group: "hosts",
    title: "Missing hardware",
    about: "A GPU, NVMe drive or CPU temperature sensor that was seen before is gone.",
    kinds: ["hardware_dropped"],
    fields: [],
    places: { enabled: "hardware_drop_enabled" },
  },
  {
    id: "clock_skew",
    group: "hosts",
    title: "Clock differs",
    kinds: ["clock_skew"],
    fields: [whole("by", "By more than (s)", 1, DAY)],
    places: { enabled: "clock_skew_enabled", by: "clock_skew_max_sec" },
  },
  {
    id: "recovery",
    group: "hosts",
    title: "Recovery margin and reminders",
    about: "An alert ends once the reading is this far below its limit.",
    kinds: [],
    fields: [
      decimal("degrees", "Margin (°C)", 0, 20),
      decimal("percent", "Margin (%)", 0, 50),
      whole("remind", "Remind every (min, 0 = never)", 0, 10_080),
    ],
    places: { degrees: "hysteresis_c", percent: "hysteresis_pct", remind: "renotify_interval_min" },
  },
];

export function ruleOf(id: string): Rule {
  const rule = RULES.find((r) => r.id === id);
  if (!rule) throw new Error(`there is no rule ${id}`);
  return rule;
}

export function ruleAbout(kind: AlertConditionKind): Rule {
  const rule = RULES.find((r) => r.kinds.includes(kind));
  if (!rule) throw new Error(`no rule is about ${kind}`);
  return rule;
}

/** Whether a rule has a warning and a critical level. */
export const hasLevels = (rule: Rule): boolean => rule.fields.some((f) => f.name === "warn");

// ---- Reading and writing ---------------------------------------------------

type Fields = Record<string, unknown>;

function read(from: object, places: Rule["places"]): Values | null {
  const values: Values = {};
  for (const [name, place] of Object.entries(places)) {
    const value = place.split(".").reduce<unknown>((at, key) => (at as Fields | null | undefined)?.[key], from);
    if (value === null || value === undefined) return null;
    values[name] = value as number | boolean;
  }
  return values;
}

function write<T extends object>(to: T, places: Rule["places"], values: Values): T {
  const out = structuredClone(to);
  for (const [name, place] of Object.entries(places)) {
    const path = place.split(".");
    const last = path.pop()!;
    let at = out as Fields;
    for (const key of path) at = (at[key] ??= {}) as Fields;
    at[last] = values[name];
  }
  return out;
}

export function machineValues(rule: Rule, policy: AlarmPolicy): Values {
  const values = read(policy, rule.places);
  if (!values) throw new Error(`The monitor sent no limits for ${rule.title}`);
  return values;
}

export function withMachine(rule: Rule, policy: AlarmPolicy, values: Values): AlarmPolicy {
  return write(policy, rule.places, values);
}

/** Null when the device follows its machine in this rule. */
export function ownValues(rule: Rule, own: DeviceRules): Values | null {
  return read(own, rule.ownPlaces ?? rule.places);
}

/** The rules of a device with this one replaced, or left out for null. */
export function withOwn(rule: Rule, own: DeviceRules, values: Values | null): DeviceRules {
  const places = rule.ownPlaces ?? rule.places;
  if (values) return write(own, places, values);
  const keys = Object.values(places).map((place) => place.split(".")[0]);
  return Object.fromEntries(Object.entries(own).filter(([key]) => !keys.includes(key)));
}

// ---- Mistakes ----------------------------------------------------------------

/** What the monitor would refuse, in words, with the field to look at. */
export function problemWith(rule: Rule, values: Values): { field: string; text: string } | null {
  for (const { name, label, min, max, decimals } of [...rule.fields, ...(rule.free?.fields ?? [])]) {
    const value = values[name];
    const problem = (text: string) => ({ field: name, text: `${label.replace(/ \(.*/, "")}: ${text}.` });
    if (typeof value !== "number" || Number.isNaN(value)) return problem("enter a number");
    if (value < min || value > max) return problem(`from ${min} to ${max}`);
    if (!decimals && !Number.isInteger(value)) return problem("enter a whole number");
  }
  const { warn, crit, free_warn, free_crit } = values as Record<string, number>;
  if (hasLevels(rule) && warn >= crit) {
    return { field: "warn", text: `The warning (${warn}) must be below the critical limit (${crit}).` };
  }
  if (rule.free && (free_warn !== 0 || free_crit !== 0) && !(0 < free_crit && free_crit < free_warn)) {
    return { field: "free_crit", text: "The critical size must be above 0 and below that of the warning. Or set both to 0." };
  }
  return null;
}

// ---- Words -------------------------------------------------------------------

/** A duration that somebody entered. It is never rounded. */
export function lasts(sec: number): string {
  if (sec >= 3600 && sec % 3600 === 0) return `${sec / 3600} h`;
  if (sec >= 120 && sec % 60 === 0) return `${sec / 60} min`;
  return `${sec} s`;
}

/** A value with the unit of its rule, such as "80 °C" or "90%". */
export const withUnit = (rule: Rule, value: number | boolean | string): string =>
  rule.unit === "°C" ? `${value} °C` : `${value}%`;

/** What little of a rule fits next to a reading. */
export function brief(rule: Rule, values: Values): string {
  if (values.enabled === false) return "Off";
  if (hasLevels(rule)) return withUnit(rule, `${values.warn} / ${values.crit}`);
  switch (rule.id) {
    case "cpu_usage_idle":
    case "gpu_usage_idle":
      return `below ${values.below}%`;
    case "offline":
      return `${values.failures} polls or ${lasts(values.silent as number)}`;
    case "stale":
      return `${lasts(values.after as number)} or ${values.slow} ms`;
    case "clock_skew":
      return `more than ${lasts(values.by as number)}`;
    case "recovery":
      return `${values.degrees} °C, ${values.percent}%, ${values.remind ? `every ${values.remind} min` : "no reminders"}`;
    default:
      return "On";
  }
}

function wordsOf(rule: Rule, values: Values): string[] {
  if (values.enabled === false) return ["off"];
  const words = [brief(rule, values)];
  if (rule.free) words.push(values.free_warn ? `at most ${values.free_warn} / ${values.free_crit} GiB free` : "whatever is free");
  if (values.for_sec !== undefined) words.push(`for ${lasts(values.for_sec as number)}`);
  return words;
}

/** The whole rule, to compare two versions of it. */
export const inWords = (rule: Rule, values: Values): string => wordsOf(rule, values).join(", ");

/** Those parts of a rule that other values do not share. */
export function whatDiffers(rule: Rule, values: Values, others: Values): string {
  const theirs = wordsOf(rule, others);
  return wordsOf(rule, values).filter((words) => !theirs.includes(words)).join(", ");
}
