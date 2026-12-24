/** The parts of the charts that do not need a page, so they can be tested alone. */
import type { HistoryPoint } from "./protocol.gen";

export interface Series {
  /** Stays the same when filters change, and so does the colour. */
  key: string;
  label: string;
  bucketSec: number;
  points: HistoryPoint[];
}

export const COLORS = 8;

/**
 * A colour slot for each visible series, or null for grey when there are too many.
 * Slots follow the position among `all` series, so a filter does not repaint the ones
 * that remain. Slots that nothing visible uses go to series without one.
 *
 * What is in `alerting` never stays grey. It takes the colour of the last series without
 * an alert, so that all others keep theirs.
 */
export function colorSlots(all: string[], visible: string[], alerting: string[] = []): Map<string, number | null> {
  const fixed = new Map(all.slice(0, COLORS).map((key, slot) => [key, slot]));
  const slots = new Map(visible.map((key) => [key, fixed.get(key) ?? null]));
  const used = new Set(slots.values());
  const free = [...Array(COLORS).keys()].filter((slot) => !used.has(slot));
  for (const [key, slot] of slots) if (slot === null) slots.set(key, free.shift() ?? null);
  const calm = [...slots]
    .filter(([key, slot]) => slot !== null && !alerting.includes(key))
    .sort(([, a], [, b]) => a! - b!)
    .map(([key]) => key);
  for (const key of alerting) {
    const last = slots.get(key) === null && calm.pop();
    if (!last) continue;
    slots.set(key, slots.get(last)!);
    slots.set(last, null);
  }
  return slots;
}

/** The lines without what is older than `start`, in milliseconds. */
export function since(series: Series[], start: number): Series[] {
  return series.map((s) => ({ ...s, points: s.points.filter((p) => Date.parse(p.ts) >= start) }));
}

/** Seconds to wait after a history could not be loaded for this many times in a row. */
export function retryAfter(failures: number): number {
  return Math.min(120, 10 * 2 ** (failures - 1));
}

/** Splits a series where readings are missing, so a line never bridges an outage. */
export function segments(points: HistoryPoint[], bucketSec: number): HistoryPoint[][] {
  const times = points.map((p) => Date.parse(p.ts));
  const steps = times.slice(1).map((t, i) => t - times[i]);
  const usual = [...steps].sort((a, b) => a - b)[Math.floor(steps.length / 2)] ?? 0;
  // A slowly polled host leaves buckets empty all the time. That is not an outage.
  const limit = Math.max(bucketSec * 1000 * 1.5, usual * 2.5);
  const out: HistoryPoint[][] = [];
  points.forEach((point, i) => {
    if (i === 0 || steps[i - 1] > limit) out.push([]);
    out[out.length - 1].push(point);
  });
  return out;
}

const STEPS = [10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000];

/** Round axis values that cover the data and at least `low` to `high`. */
export function axisTicks(values: number[], low: number, high: number): number[] {
  const min = Math.min(low, ...values);
  const max = Math.max(high, ...values);
  const step = STEPS.find((s) => (max - min) / s <= 5) ?? max - min;
  const ticks = [Math.floor(min / step) * step];
  while (ticks[ticks.length - 1] < max) ticks.push(ticks[ticks.length - 1] + step);
  return ticks;
}

export function windowSeconds(window: string): number {
  const unit = { m: 60, h: 3600, d: 86400 }[window.slice(-1)] ?? 0;
  return Number(window.slice(0, -1)) * unit;
}

/** The periods to choose from. None goes further back than readings are kept. */
export function periods(historyDays: number): string[] {
  // The monitor answers for at most 90 days.
  const longest = Math.min(historyDays, 90);
  const shorter = ["15m", "1h", "6h", "24h", "7d", "30d"].filter((w) => windowSeconds(w) < longest * 86400);
  return [...shorter, longest === 1 ? "24h" : `${longest}d`];
}
