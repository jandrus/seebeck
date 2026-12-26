/** What the page knows about one part of a machine: its limits, its reading and its alert. */
import { hasLevels, ruleAbout, type Rule } from "./policy";
import { levelOf, valuesOf, type Limits, type Reading } from "./limits";
import type { AlertConditionKind, AlertSeverity, AnomalyItem, HostAlarms, HostRollup } from "./protocol.gen";
import { state } from "./state";

/** Absent for accounts that may not change limits. They do not see them either. */
export const limitsOf = (host: string): HostAlarms | undefined => state.settings.host_alarms?.find((h) => h.host === host);

/** By the id of a machine, which stays when its name changes. Null stands for the defaults. */
export const limitsAt = (node: number | null): Limits | undefined =>
  (node === null ? state.settings.alarms : state.settings.host_alarms?.find((h) => h.node_id === node)) ?? undefined;

export const rollupOf = (host: string): HostRollup | undefined => state.summary?.hosts.find((h) => h.host === host);

/** The open alert of a rule or kind. `device` is the id of a GPU or disk. */
export function alertAbout(host: string, kinds: AlertConditionKind[], device?: string): AnomalyItem | undefined {
  return state.summary?.anomalies.find(
    (a) => a.host === host && kinds.includes(a.kind) && (device === undefined || a.device_id === device)
  );
}

/** The severity of a reading: that of its alert, or of the limit it has just passed. */
export function severity(host: string, kind: AlertConditionKind, value?: number | null, device?: string): AlertSeverity | null {
  const alert = alertAbout(host, [kind], device);
  if (alert) return alert.severity;
  const limits = limitsOf(host);
  const rule = ruleAbout(kind);
  if (!limits || value == null || !hasLevels(rule)) return null;
  return levelOf(rule, valuesOf(limits, rule, device), { value }, limits.policy, null);
}

/** The last reading that a rule judges. Null for a device that is not there. */
export function readingOf(host: string, rule: Rule, device?: string): Reading | null {
  if (rule.device === "gpu") {
    const gpu = state.gpus.find((g) => g.host === host && g.gpu_id === device);
    if (!gpu) return null;
    if (gpu.power_state === "suspended") return { value: 0, asleep: true };
    const use = gpu.util_pct;
    const values: Record<string, number | null | undefined> = {
      gpu_temp: gpu.temp_c,
      gpu_hotspot_temp: gpu.hotspot_temp_c,
      gpu_vram_pct: gpu.vram_pct,
      gpu_usage_high_pct: use,
      gpu_usage_idle: use,
    };
    return { value: values[rule.id] ?? null };
  }
  if (rule.device) {
    const disks = state.disks.find((d) => d.host === host);
    if (rule.device === "nvme") {
      const drive = disks?.nvme?.items.find((d) => d.id === device);
      return drive ? { value: drive.temp_c ?? null } : null;
    }
    const fs = disks?.filesystems?.items.find((f) => f.id === device);
    if (!fs) return null;
    if (rule.id !== "disk_space") return { value: rule.id === "disk_inodes_pct" ? fs.inodes_used_pct ?? null : null };
    const free = fs.free_bytes ?? 0;
    return { value: fs.used_pct ?? null, free, usable: free + (fs.used_bytes ?? 0) };
  }
  const now = rollupOf(host);
  const values: Record<string, number | null | undefined> = {
    cpu_temp: now?.cpu_temp_c,
    cpu_usage_pct: now?.cpu_pct,
    cpu_usage_idle: now?.cpu_pct,
    memory_usage_pct: now?.mem_pct,
  };
  return { value: values[rule.id] ?? null };
}
