/** The charts: what each one shows, and how its history is loaded. */
import { api } from "./api";
import { drawChart, type ChartData } from "./charts";
import { diskSources, fullness } from "./disks";
import { byId } from "./dom";
import type { AlertConditionKind, FleetGpuEntry, HostDisks, HostRollup, ThresholdPair } from "./protocol.gen";
import { gpuName, policyOf, severity, visibleDisks, visibleGpus, visibleHosts, type LevelKey } from "./readings";
import { retryAfter, since, windowSeconds, type Series } from "./series";
import { state } from "./state";

const METRICS: Record<string, { short: string; of: "host" | "gpu" | "disk"; alerts: AlertConditionKind[]; limit?: LevelKey }> = {
  cpu_temp_c: { short: "CPU", of: "host", alerts: ["cpu_temp"], limit: "cpu_temp" },
  gpu_temp_c: { short: "GPU", of: "gpu", alerts: ["gpu_temp"], limit: "gpu_temp" },
  gpu_hotspot_temp_c: { short: "hotspot", of: "gpu", alerts: ["gpu_hotspot_temp"], limit: "gpu_hotspot_temp" },
  cpu_pct: { short: "CPU", of: "host", alerts: ["cpu_usage"], limit: "cpu_usage_pct" },
  mem_pct: { short: "RAM", of: "host", alerts: ["memory_usage"], limit: "memory_usage_pct" },
  gpu_util_pct: { short: "GPU", of: "gpu", alerts: ["gpu_usage_high", "gpu_usage_idle"] },
  gpu_vram_pct: { short: "VRAM", of: "gpu", alerts: ["gpu_vram_usage"], limit: "gpu_vram_pct" },
  gpu_power_watts: { short: "GPU", of: "gpu", alerts: [] },
  // Without limits: when a disk counts as full depends on its size.
  disk_used_pct: { short: "disk", of: "disk", alerts: ["disk_space"] },
  disk_inodes_pct: { short: "inodes", of: "disk", alerts: ["disk_inodes"] },
  nvme_temp_c: { short: "NVMe", of: "disk", alerts: ["nvme_temp"], limit: "nvme_temp" },
};

export const CHARTS: Record<
  string,
  { label: string; metrics: string[]; unit: string; range: [number, number]; format?: ChartData["format"] }
> = {
  temperature: { label: "CPU and GPU temperature", metrics: ["cpu_temp_c", "gpu_temp_c"], unit: "°C", range: [20, 100] },
  cpu_temp: { label: "CPU temperature", metrics: ["cpu_temp_c"], unit: "°C", range: [20, 100] },
  gpu_temp: { label: "GPU temperature", metrics: ["gpu_temp_c"], unit: "°C", range: [20, 100] },
  gpu_temps: { label: "GPU temperature", metrics: ["gpu_temp_c", "gpu_hotspot_temp_c"], unit: "°C", range: [20, 100] },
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

/** A place for a chart, with what it shows now. */
export interface Slot {
  id: string;
  chosen: string;
  loaded: string;
  loadedAt: number;
  /** How many times in a row something could not be loaded. */
  failures: number;
  data: ChartData | null;
  sources: Source[];
}

export const newSlot = (id: string, chosen: string): Slot => ({ id, chosen, loaded: "", loadedAt: 0, failures: 0, data: null, sources: [] });

let hurriedAt = 0;

/** Lets the next refresh ask at once for what could not be loaded. */
export function hurry(): void {
  hurriedAt = Date.now();
}

export function drawSlots(slots: Slot[]): void {
  for (const { id, data, sources } of slots) {
    // Alerts come and go more often than a chart is loaded.
    if (data) drawChart(byId(id), { ...data, alerting: sources.filter(hasAlert).map((s) => s.key) });
  }
}

/** Whether there is an alert about what this line shows. */
function hasAlert({ host, metric, gpuName, disk }: Source): boolean {
  const device = gpuName ?? (disk === undefined ? undefined : { id: disk });
  return METRICS[metric].alerts.some((kind) => severity(host, kind, null, device) !== null);
}

interface Source {
  key: string;
  label: string;
  host: string;
  metric: string;
  gpu?: number;
  /** As alerts name the GPU. */
  gpuName?: string;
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
        .map((g) => ({
          key: `${host}/${metric}/${g.index}`,
          label: `${host} ${short} ${g.index}`,
          host,
          metric,
          gpu: g.index,
          gpuName: gpuName(g),
        }));
    })
  );
}

/** Whether the open host has anything that this chart shows. */
export function hasSource(chart: string): boolean {
  return sources(CHARTS[chart].metrics, visibleGpus(), visibleDisks(), visibleHosts()).length > 0;
}

/** The limits that apply to what a chart shows, for accounts that may see them. */
function limits(metrics: string[]): (ChartData["limits"][number] & { metric: string })[] {
  const policy = policyOf(state.host);
  if (!policy) return [];
  return metrics.flatMap((metric) => {
    const { limit, short } = METRICS[metric];
    const pair: ThresholdPair | undefined = limit && policy[limit];
    if (!pair?.enabled) return [];
    if (metrics.length > 1) return [{ metric, label: `${short} critical`, value: pair.crit }];
    return [
      { metric, label: "Critical", value: pair.crit },
      { metric, label: "Warning", value: pair.warn },
    ];
  });
}

export async function loadChart(slot: Slot): Promise<void> {
  const { summary } = state;
  if (!summary) return;
  const { metrics, unit, range, format } = CHARTS[slot.chosen];
  const wanted = sources(metrics, visibleGpus(), state.disks, visibleHosts());
  // On its own page, a host has the colours for itself and its name goes without saying.
  const { host } = state;
  const all = host === null ? sources(metrics, state.gpus, state.disks, summary.hosts) : wanted;
  const label = (s: Source) => (host === null ? s.label : s.label.slice(host.length + 1));
  const windowSec = windowSeconds(state.window);
  const what = JSON.stringify([slot.chosen, state.window, wanted.map((s) => s.key), limits(metrics)]);
  const failures = slot.loaded === what ? slot.failures : 0;
  // A new point appears once per bucket, so asking more often shows nothing new.
  const wait = failures > 0 ? retryAfter(failures) : Math.max(10, windowSec / POINTS);
  const fresh = Date.now() - slot.loadedAt < wait * 1000 && !(failures > 0 && hurriedAt > slot.loadedAt);
  if (slot.loaded === what && fresh) return;

  const results = await Promise.allSettled(
    wanted.map(async (s): Promise<Series> => {
      const h = await api.history(s.host, s.metric, state.window, POINTS, s);
      return { key: s.key, label: label(s), bucketSec: h.bucket_sec, points: h.points };
    })
  );
  const end = new Date(summary.generated_at);
  // A line that could not be updated stays as it was, as long as the period is the same.
  const before = slot.data?.windowSec === windowSec ? since(slot.data.series, end.getTime() - windowSec * 1000) : [];
  const series = results.flatMap((r, i) =>
    r.status === "fulfilled" ? [r.value] : before.filter((s) => s.key === wanted[i].key)
  );
  const failed = results.filter((r) => r.status === "rejected").length;
  const measured = metrics.filter((m) => wanted.some((s) => s.metric === m && series.some((x) => x.key === s.key && x.points.length > 0)));
  slot.data = {
    allKeys: all.map((s) => s.key),
    series,
    alerting: [],
    unit,
    range,
    format,
    // The limit of something this machine does not measure would only confuse.
    limits: limits(metrics).filter(({ metric }) => measured.includes(metric)),
    windowSec,
    end,
    failed,
    total: wanted.length,
  };
  slot.sources = wanted;
  slot.loaded = what;
  slot.loadedAt = Date.now();
  slot.failures = failed > 0 ? failures + 1 : 0;
}
