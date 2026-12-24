import type { AlarmPolicy, AlarmPolicyOverride, ThresholdPair } from "./protocol.gen";

type Key<T> = { [K in keyof AlarmPolicy]: AlarmPolicy[K] extends T ? K : never }[keyof AlarmPolicy];

type Field = { key: Key<number>; label: string; decimals?: boolean };

/** The parts of the settings page, in their order. */
export const GROUPS = {
  load: "Temperature and load",
  disks: "Disks",
  hosts: "Hosts and reminders",
};

type Group = keyof typeof GROUPS;

/** Rules with a warning and a critical level. */
export const LEVEL_RULES: {
  group: Group;
  key: Key<ThresholdPair>;
  title: string;
  unit: string;
  note?: string;
  /** Limits that belong to the rule besides its levels. */
  fields?: Field[];
}[] = [
  { group: "load", key: "cpu_temp", title: "CPU temperature", unit: "°C" },
  { group: "load", key: "gpu_temp", title: "GPU temperature", unit: "°C" },
  { group: "load", key: "gpu_hotspot_temp", title: "AMD GPU hotspot", unit: "°C" },
  { group: "load", key: "cpu_usage_pct", title: "CPU use", unit: "%" },
  { group: "load", key: "memory_usage_pct", title: "Memory use", unit: "%" },
  { group: "load", key: "gpu_vram_pct", title: "GPU VRAM use", unit: "%" },
  { group: "load", key: "gpu_usage_high_pct", title: "GPU use high", unit: "%" },
  {
    group: "disks",
    key: "disk_used_pct",
    title: "Disk space",
    unit: "%",
    note: "But only when no more than this is free as well. 0 for both leaves that out.",
    fields: [
      { key: "disk_free_warn_gib", label: "Warning (GiB free)" },
      { key: "disk_free_crit_gib", label: "Critical (GiB free)" },
    ],
  },
  { group: "disks", key: "disk_inodes_pct", title: "Disk inodes", unit: "%", note: "Too many small files can fill a disk, too." },
  { group: "disks", key: "nvme_temp", title: "NVMe temperature", unit: "°C" },
];

/** Every other rule. */
export const OTHER_RULES: {
  group: Group;
  title: string;
  enabled?: Key<boolean>;
  note?: string;
  fields: Field[];
}[] = [
  {
    group: "hosts",
    title: "Host offline",
    enabled: "offline_enabled",
    fields: [
      { key: "offline_after_failures", label: "Failed polls" },
      { key: "offline_after_sec", label: "Or silent for (s)" },
    ],
  },
  {
    group: "hosts",
    title: "Stale readings",
    enabled: "stale_telemetry_enabled",
    note: "The host answers, but its readings stopped changing or arrive slowly.",
    fields: [
      { key: "stale_after_sec", label: "Stale after (s)" },
      { key: "high_latency_ms", label: "Slow answer (ms)" },
    ],
  },
  {
    group: "hosts",
    title: "Sensor errors",
    enabled: "sensor_error_enabled",
    fields: [{ key: "sensor_error_for_sec", label: "For (s)" }],
  },
  {
    group: "hosts",
    title: "Missing hardware",
    enabled: "hardware_drop_enabled",
    note: "A GPU, NVMe drive or CPU temperature sensor that was seen before is gone.",
    fields: [],
  },
  {
    group: "disks",
    title: "Disk not mounted",
    enabled: "disk_not_mounted_enabled",
    note: "A local file system that was mounted before is gone. USB sticks do not count.",
    fields: [],
  },
  {
    group: "load",
    title: "GPU unexpectedly idle",
    enabled: "gpu_usage_idle_enabled",
    fields: [
      { key: "gpu_usage_idle_below_pct", label: "Below (%)", decimals: true },
      { key: "gpu_usage_idle_for_sec", label: "For (s)" },
    ],
  },
  {
    group: "hosts",
    title: "Clock differs",
    enabled: "clock_skew_enabled",
    fields: [{ key: "clock_skew_max_sec", label: "By more than (s)" }],
  },
  {
    group: "hosts",
    title: "Recovery margin and reminders",
    note: "An alert ends once the reading is this far below its limit.",
    fields: [
      { key: "hysteresis_c", label: "Margin (°C)", decimals: true },
      { key: "hysteresis_pct", label: "Margin (%)", decimals: true },
      { key: "renotify_interval_min", label: "Remind every (min, 0 = never)" },
    ],
  },
];

/** Reads a policy from fields named after its keys, such as `cpu_temp.warn`. */
export function readPolicy(form: HTMLFormElement): AlarmPolicy {
  const policy: Record<string, unknown> = {};
  for (const input of form.querySelectorAll<HTMLInputElement>("input[name]")) {
    const value = input.type === "checkbox" ? input.checked : input.valueAsNumber;
    if (Number.isNaN(value)) throw new Error("Every limit needs a number");
    const [key, part] = input.name.split(".");
    if (part === undefined) policy[key] = value;
    else policy[key] = { ...(policy[key] as object | undefined), [part]: value };
  }
  return policy as unknown as AlarmPolicy;
}

/** What `edited` changes compared with `shown`. */
export function policyDifferences(shown: AlarmPolicy, edited: AlarmPolicy): AlarmPolicyOverride {
  return differences({ ...shown }, { ...edited }) as AlarmPolicyOverride;
}

type Fields = Record<string, unknown>;
const isGroup = (v: unknown): v is Fields => v !== null && typeof v === "object";

/** `policy` with the edited fields replaced and everything else as it is. */
export function editPolicy(policy: AlarmPolicy, edits: AlarmPolicyOverride): AlarmPolicy {
  const merge = (from: Fields, changes: Fields): Fields => {
    const out = { ...from };
    for (const [key, value] of Object.entries(changes)) {
      out[key] = isGroup(value) ? merge(from[key] as Fields, value) : value;
    }
    return out;
  };
  return merge({ ...policy }, { ...edits }) as unknown as AlarmPolicy;
}

/**
 * The own limits of a host after `edits`. A field set to the value for all hosts
 * follows them again. Fields that were not edited stay as they are.
 */
export function editOverride(
  own: AlarmPolicyOverride,
  fleet: AlarmPolicy,
  edits: AlarmPolicyOverride
): AlarmPolicyOverride {
  const merge = (from: Fields, all: Fields, changes: Fields): Fields => {
    const out = Object.fromEntries(Object.entries(from).filter(([, v]) => v != null));
    for (const [key, value] of Object.entries(out)) {
      if (isGroup(value)) out[key] = merge(value, {}, {});
    }
    for (const [key, value] of Object.entries(changes)) {
      if (isGroup(value)) {
        const group = merge((out[key] ?? {}) as Fields, all[key] as Fields, value);
        if (Object.keys(group).length > 0) out[key] = group;
        else delete out[key];
      } else if (value === all[key]) delete out[key];
      else out[key] = value;
    }
    return out;
  };
  return merge({ ...own }, { ...fleet }, { ...edits }) as AlarmPolicyOverride;
}

function differences(
  from: Record<string, unknown>,
  to: Record<string, unknown>
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(to)) {
    if (value !== null && typeof value === "object") {
      const inner = differences({ ...(from[key] as object) }, { ...value });
      if (Object.keys(inner).length > 0) out[key] = inner;
    } else if (value !== from[key]) {
      out[key] = value;
    }
  }
  return out;
}

/** Names of the changed fields, such as `cpu_temp.warn`. */
export function changedFields(overrides: AlarmPolicyOverride): string[] {
  return Object.entries(overrides).flatMap(([key, value]) => {
    if (value == null) return [];
    if (typeof value !== "object") return [key];
    const parts = Object.entries(value).filter(([, v]) => v != null);
    return parts.map(([part]) => `${key}.${part}`);
  });
}
