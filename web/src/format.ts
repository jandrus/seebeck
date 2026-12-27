import { html, type Html } from "./dom";
import type { AlertConditionKind, AlertResolution, HostRollup, HostStatus } from "./protocol.gen";

export const KIND_LABELS: Record<AlertConditionKind, string> = {
  cpu_temp: "CPU temperature",
  gpu_temp: "GPU temperature",
  gpu_hotspot_temp: "GPU hotspot",
  cpu_usage: "CPU use",
  cpu_usage_idle: "CPU idle",
  memory_usage: "Memory use",
  gpu_usage_high: "GPU use high",
  gpu_usage_idle: "GPU idle",
  gpu_vram_usage: "VRAM use",
  disk_space: "Disk space",
  disk_inodes: "Disk inodes",
  disk_not_mounted: "Disk not mounted",
  nvme_temp: "NVMe temperature",
  host_offline: "Host offline",
  sensor_error: "Sensor error",
  hardware_dropped: "Hardware missing",
  stale_telemetry: "Stale readings",
  clock_skew: "Clock differs",
};

export const RESOLUTION_LABELS: Record<AlertResolution, string> = {
  recovered: "Recovered",
  rule_disabled: "Rule turned off",
  host_disabled: "Host disabled",
  device_removed: "Device removed",
};

/** The last number says how bad it is, in the same order as the answers in Telegram (`commands.rs`). */
const STATUS: Record<HostStatus, [pill: string, label: string, badness: number]> = {
  critical: ["crit", "Critical", 6],
  offline: ["crit", "Offline", 5],
  stale: ["warn", "Stale", 4],
  degraded: ["warn", "Degraded", 3],
  pending: ["muted", "No reading yet", 2],
  online: ["ok", "Online", 1],
  disabled: ["muted", "Disabled", 0],
};

export const badness = (status: HostStatus): number => STATUS[status][2];

export function statusPill(status: HostStatus): Html {
  const [pill, label] = STATUS[status];
  return html`<span class="pill ${pill}">● ${label}</span>`;
}

/** Whether a host's readings are current, whatever its alerts. */
export function isReporting(status: HostStatus): boolean {
  return status === "online" || status === "degraded" || status === "critical";
}

/** How old a host's readings are, when they are not current. */
export function readingAge(host: HostRollup): Html | false {
  if (isReporting(host.status) || host.data_age_sec == null) return false;
  return html`<span class="note">last reading ${duration(host.data_age_sec)} ago</span>`;
}

export function duration(sec: number): string {
  if (sec < 90) return `${Math.max(0, Math.round(sec))} s`;
  if (sec < 90 * 60) return `${Math.round(sec / 60)} min`;
  if (sec < 36 * 3600) return `${Math.round(sec / 3600)} h`;
  return `${Math.round(sec / 86400)} days`;
}

export function dateTime(iso: string): string {
  return new Date(iso).toLocaleString();
}

export function gib(bytes: number): string {
  return `${(bytes / 1024 ** 3).toFixed(1)} GiB`;
}

export function count(n: number, noun: string): string {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}
