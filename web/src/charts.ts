import { html, show, type Html } from "./dom";
import { axisTicks, colorSlots, segments, type Series } from "./series";

export interface ChartData {
  /** Every series of this chart, before filters. Decides the colours. */
  allKeys: string[];
  series: Series[];
  /** The series of devices that have an alert about it. They are never grey. */
  alerting: string[];
  unit: string;
  /** How to write a value with its unit, if not as a whole number. */
  format?: (value: number) => string;
  range: [low: number, high: number];
  limits: { label: string; value: number }[];
  windowSec: number;
  /** The right edge: when the monitor sent this data. */
  end: Date;
  /** How many of all lines could not be loaded or updated this time. */
  failed: number;
  total: number;
}

const HEIGHT = 200;
const MARGIN = { left: 46, right: 12, top: 14, bottom: 24 };
const TOOLTIP_ROWS = 10;
/** How far a finger moves sideways before it reads values instead of scrolling the page. */
const SWIPE = 10;

interface Drawn {
  data: ChartData;
  scale: ReturnType<typeof scales>;
}

const drawn = new WeakMap<HTMLElement, Drawn>();
/** What somebody reads: the values in one chart, at a time that every chart marks. */
let reading: { el: HTMLElement; at: number } | null = null;
const resized = new ResizeObserver((entries) => {
  for (const { target } of entries) {
    const chart = drawn.get(target as HTMLElement);
    if (chart) draw(target as HTMLElement, chart.data);
  }
});

/** The chart that a finger has read last. Unlike a mouse, a finger leaves it at once. */
let touched: HTMLElement | null = null;
document.addEventListener("pointerdown", (e) => {
  if (!touched || touched.contains(e.target as Node)) return;
  point(touched, null);
  touched = null;
});

function listen(el: HTMLElement): void {
  let from = 0;
  const read = (e: MouseEvent) => {
    touched = el;
    point(el, e.clientX);
  };
  el.addEventListener("pointerdown", (e) => (from = e.clientX));
  el.addEventListener("pointermove", (e) => {
    if (e.pointerType !== "touch" || Math.abs(e.clientX - from) > SWIPE) read(e);
  });
  el.addEventListener("click", read);
  el.addEventListener("pointerleave", (e) => {
    if (e.pointerType !== "touch") point(el, null);
  });
  el.addEventListener("keydown", (e) => step(el, e));
  el.addEventListener("focusout", () => point(el, null));
}

/** Draws a line chart that fills the width of `el`. */
export function drawChart(el: HTMLElement, data: ChartData): void {
  if (!drawn.has(el)) {
    resized.observe(el);
    listen(el);
  }
  draw(el, data);
}

function color(slot: number | null | undefined): string {
  return slot == null ? "var(--series-rest)" : `var(--series-${slot + 1})`;
}

function scales(el: HTMLElement, data: ChartData) {
  const width = Math.max(180, el.clientWidth);
  const values = data.series.flatMap((s) => s.points.flatMap((p) => [p.min, p.max]));
  const limits = data.limits.map((l) => l.value);
  const ticks = axisTicks([...values, ...limits], ...data.range);
  const [low, high] = [ticks[0], ticks[ticks.length - 1]];
  const [right, bottom] = [width - MARGIN.right, HEIGHT - MARGIN.bottom];
  const start = data.end.getTime() - data.windowSec * 1000;
  return {
    width,
    right,
    bottom,
    ticks,
    start,
    x: (ms: number) =>
      MARGIN.left + ((ms - start) / (data.windowSec * 1000)) * (right - MARGIN.left),
    y: (value: number) => bottom - ((value - low) / (high - low)) * (bottom - MARGIN.top),
  };
}

const AGAIN = "Choose Refresh to try again now.";

function draw(el: HTMLElement, data: ChartData): void {
  // What somebody is reading stays marked when new readings arrive.
  const before = reading;
  const scale = scales(el, data);
  drawn.set(el, { data, scale });
  const withData = data.series.filter((s) => s.points.length > 0);
  if (withData.length === 0) {
    show(el, html`<div class="empty-state">${data.failed > 0 ? `The history could not be loaded. ${AGAIN}` : "No readings in this period."}</div>`);
    return;
  }
  const { width, right, bottom, ticks, start, x, y } = scale;
  const slots = slotsOf(data);
  const alerting = (s: Series) => data.alerting.includes(s.key);
  const px = (n: number) => n.toFixed(1);

  const grid = ticks.map(
    (value) => html`<line class="grid" x1="${MARGIN.left}" x2="${right}" y1="${px(y(value))}" y2="${px(y(value))}"/>
      <text x="${MARGIN.left - 6}" y="${px(y(value) + 3.5)}" text-anchor="end">${value}${data.unit}</text>`
  );
  const gaps = width < 230 ? 1 : width < 320 ? 2 : 3;
  const dates = Array.from({ length: gaps + 1 }, (_, i) => {
    const at = start + (data.windowSec * 1000 * i) / gaps;
    const anchor = i === 0 ? "start" : i === gaps ? "end" : "middle";
    return html`<text x="${px(x(at))}" y="${HEIGHT - 6}" text-anchor="${anchor}">${tick(at, data.windowSec)}</text>`;
  });
  const byValue = [...data.limits].sort((a, b) => b.value - a.value);
  const limits = byValue.map(
    ({ value }) => html`<line class="limit" x1="${MARGIN.left}" x2="${right}" y1="${px(y(value))}" y2="${px(y(value))}"/>`
  );
  // The higher limit is named above its line and the lower one below, so they never meet.
  const limitNames = byValue.map(
    ({ label, value }, i) =>
      html`<text class="limit-label" x="${MARGIN.left + 4}" y="${px(y(value) + (i === 0 ? -4 : 13))}">${label} ${value}${data.unit}</text>`
  );
  // Grey lines go first, so the coloured ones are drawn over them. What has an alert is on top.
  const height = (s: Series) => (alerting(s) ? 2 : slots.get(s.key) === null ? 0 : 1);
  const order = [...withData].sort((a, b) => height(a) - height(b));
  const lines = order.map((s) =>
    segments(s.points, s.bucketSec).map((part) => {
      const at = (p: { ts: string }, v: number) => `${px(x(Date.parse(p.ts)))},${px(y(v))}`;
      const stroke = color(slots.get(s.key));
      if (part.length === 1) {
        const [cx, cy] = at(part[0], part[0].value).split(",");
        return html`<circle cx="${cx}" cy="${cy}" r="2" style="fill:${stroke}"/>`;
      }
      // The spread within each bucket shows spikes that the average line hides.
      const edge = [
        ...part.map((p) => at(p, p.max)),
        ...[...part].reverse().map((p) => at(p, p.min)),
      ];
      return html`${withData.length <= 3 && html`<polygon class="spread" points="${edge.join(" ")}" style="fill:${stroke}"/>`}
        <polyline class="series" points="${part.map((p) => at(p, p.value)).join(" ")}" style="stroke:${stroke}"/>`;
    })
  );

  const text = data.format ?? ((value: number) => `${value.toFixed(0)}${data.unit}`);
  const named = withData.filter((s) => slots.get(s.key) !== null);
  const rest = withData.length - named.length;
  show(
    el,
    html`<svg width="${width}" height="${HEIGHT}" viewBox="0 0 ${width} ${HEIGHT}" tabindex="0" role="img"
        data-key="chart" aria-label="Line chart. Use the left and right arrow keys to read values.">
        ${grid}${dates}${limits}${lines}${limitNames}
        <line class="crosshair" y1="${MARGIN.top}" y2="${bottom}" hidden/>
      </svg>
      <div class="tooltip" hidden></div>
      <div class="legend-wrap">
        <table class="legend">
          <thead><tr><th></th><th>Latest</th><th>Highest</th></tr></thead>
          <tbody>
            ${named.map((s) => {
              const latest = s.points[s.points.length - 1];
              const highest = Math.max(...s.points.map((p) => p.max));
              return html`<tr>
                <td><span class="line-key" style="background:${color(slots.get(s.key))}"></span>${alerting(s) && html`<span class="c-red" title="It has an active alert">▲</span> `}${s.label}</td>
                <td>${text(latest.value)}</td>
                <td>${text(highest)}</td>
              </tr>`;
            })}
          </tbody>
        </table>
      </div>
      ${rest > 0 && html`<p class="note">${rest} more in grey. Tap or point at the chart to read them.</p>`}
      ${data.failed > 0 && html`<p class="note" role="status">▲ ${data.failed < data.total ? `${data.failed} of ${data.total} lines` : "The history"} could not be updated. ${AGAIN}</p>`}`
  );
  if (before?.el === el) pointAt(el, before.at);
  else mark(el);
}

function slotsOf({ allKeys, series, alerting }: ChartData): ReturnType<typeof colorSlots> {
  return colorSlots(allKeys, series.filter((s) => s.points.length > 0).map((s) => s.key), alerting);
}

function tick(ms: number, windowSec: number): string {
  const date = new Date(ms);
  return windowSec > 86400
    ? date.toLocaleDateString(undefined, { month: "short", day: "numeric" })
    : date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

/** Shows the time that somebody reads in one of the charts. */
function mark(el: HTMLElement): void {
  const chart = drawn.get(el);
  const line = el.querySelector<SVGLineElement>(".crosshair");
  if (!chart || !line) return;
  const { data, scale } = chart;
  // Another chart may have been loaded a little earlier, so that it ends before this time.
  const late = data.end.getTime() + data.windowSec * 25;
  const inside = reading !== null && reading.at >= scale.start && reading.at <= late;
  line.toggleAttribute("hidden", !inside);
  if (!inside) return;
  const x = Math.min(scale.right, scale.x(reading!.at)).toFixed(1);
  line.setAttribute("x1", x);
  line.setAttribute("x2", x);
}

function markAll(): void {
  for (const el of document.querySelectorAll<HTMLElement>(".chart-wrap")) mark(el);
}

/** Reads the values nearest to `clientX`, or stops reading. */
function point(el: HTMLElement, clientX: number | null): void {
  const chart = drawn.get(el);
  const svg = el.querySelector("svg");
  if (!chart || !svg) return;
  const { data, scale } = chart;
  const wanted = clientX === null ? null : clientX - svg.getBoundingClientRect().left;
  if (wanted === null || wanted < MARGIN.left - 8 || wanted > scale.right + 8) return pointAt(el, null);
  const times = data.series.flatMap((s) => s.points.map((p) => Date.parse(p.ts)));
  pointAt(el, times.reduce((a, b) => (Math.abs(scale.x(b) - wanted) < Math.abs(scale.x(a) - wanted) ? b : a)));
}

/** Shows the values of this chart at a time, and marks that time in all of them. */
function pointAt(el: HTMLElement, at: number | null): void {
  const chart = drawn.get(el);
  const tooltip = el.querySelector<HTMLElement>(".tooltip");
  if (at === null && reading?.el !== el) return;
  const last = reading?.el;
  reading = at === null ? null : { el, at };
  if (last && last !== el) last.querySelector(".tooltip")?.toggleAttribute("hidden", true);
  markAll();
  if (tooltip) tooltip.hidden = at === null;
  if (at === null || !chart || !tooltip) return;

  const { data, scale: { x } } = chart;
  const slots = slotsOf(data);
  const rows = data.series
    .flatMap((s) => {
      const p = s.points.find((p) => Math.abs(Date.parse(p.ts) - at) < s.bucketSec * 500);
      return p ? [{ s, p }] : [];
    })
    .sort((a, b) => b.p.max - a.p.max);
  show(
    tooltip,
    html`<div class="note">${new Date(at).toLocaleString()}</div>
      ${rows.slice(0, TOOLTIP_ROWS).map(({ s, p }) => {
        const spike = p.max - p.value >= 1 && html` <span class="note">max ${p.max.toFixed(1)}</span>`;
        return html`<div><span class="line-key" style="background:${color(slots.get(s.key))}"></span>
          <strong>${p.value.toFixed(1)}${data.unit}</strong> ${s.label}${spike}</div>`;
      })}
      ${rows.length > TOOLTIP_ROWS && html`<div class="note">${rows.length - TOOLTIP_ROWS} more</div>`}`
  );
  const left = x(at) + 14;
  const flip = left + tooltip.offsetWidth > el.clientWidth;
  tooltip.style.left = `${flip ? Math.max(0, x(at) - tooltip.offsetWidth - 14) : left}px`;
}

function step(el: HTMLElement, event: KeyboardEvent): void {
  if (event.key === "Escape") return pointAt(el, null);
  const direction = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
  const data = drawn.get(el)?.data;
  if (!direction || !data) return;
  event.preventDefault();
  const all = data.series.flatMap((s) => s.points.map((p) => Date.parse(p.ts)));
  const times = [...new Set(all)].sort((a, b) => a - b);
  const current = reading?.el === el ? times.indexOf(reading.at) : -1;
  const next = current === -1 ? times.length - 1 : current + direction;
  const at = times[Math.min(times.length - 1, Math.max(0, next))];
  if (at !== undefined) pointAt(el, at);
}

export function chartHolder(id: string): Html {
  return html`<div class="chart-wrap" id="${id}"><div class="empty-state">Loading history…</div></div>`;
}
