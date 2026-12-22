export interface SeriesLine {
  label: string;
  color: string;
  points: { ts: string; value: number }[];
}

export function renderLineChartSvg(
  series: SeriesLine[],
  opts: {
    yMin: number;
    yMax: number;
    unit: string;
    threshold?: { value: number; label: string; color: string };
  }
): string {
  const width = 520;
  const height = 185;
  const left = 40;
  const right = 496;
  const top = 16;
  const bottom = 156;

  const allTs = series.flatMap((s) => s.points.map((p) => Date.parse(p.ts))).filter(Number.isFinite);
  if (allTs.length === 0) {
    return `<div class="empty-state">Waiting for historical samples...</div>`;
  }

  const minT = Math.min(...allTs);
  const maxT = Math.max(minT + 1000, Math.max(...allTs));
  const ySpan = Math.max(1, opts.yMax - opts.yMin);

  const mapX = (t: number) => left + ((t - minT) / (maxT - minT)) * (right - left);
  const mapY = (v: number) => {
    const clamped = Math.max(opts.yMin, Math.min(opts.yMax, v));
    return bottom - ((clamped - opts.yMin) / ySpan) * (bottom - top);
  };

  const gridLines: string[] = [];
  for (let i = 0; i <= 4; i++) {
    const val = opts.yMin + (ySpan * i) / 4;
    const y = mapY(val);
    gridLines.push(
      `<line x1="${left}" y1="${y.toFixed(1)}" x2="${right}" y2="${y.toFixed(1)}" stroke="#262a33" stroke-width="1"/>` +
        `<text x="${left - 6}" y="${(y + 3.5).toFixed(1)}" fill="#8e929e" font-size="10" text-anchor="end">${Math.round(val)}${opts.unit}</text>`
    );
  }

  const xTicks: string[] = [];
  for (let i = 0; i <= 3; i++) {
    const t = minT + ((maxT - minT) * i) / 3;
    const x = mapX(t);
    const d = new Date(t);
    const lbl = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
    xTicks.push(
      `<text x="${x.toFixed(1)}" y="176" fill="#8e929e" font-size="10" text-anchor="middle">${lbl}</text>`
    );
  }

  let thrHtml = "";
  if (opts.threshold && opts.threshold.value >= opts.yMin && opts.threshold.value <= opts.yMax) {
    const ty = mapY(opts.threshold.value);
    thrHtml =
      `<rect x="${left}" y="${top}" width="${right - left}" height="${Math.max(0, ty - top).toFixed(1)}" fill="rgba(242,73,92,0.08)"/>` +
      `<line x1="${left}" y1="${ty.toFixed(1)}" x2="${right}" y2="${ty.toFixed(1)}" stroke="${opts.threshold.color}" stroke-width="1.2" stroke-dasharray="5,4"/>` +
      `<text x="${left + 8}" y="${Math.max(top + 11, ty - 5).toFixed(1)}" fill="${opts.threshold.color}" font-size="10" font-weight="600">${opts.threshold.label}</text>`;
  }

  const polylines = series
    .filter((s) => s.points.length > 0)
    .map((s) => {
      const pts = s.points
        .map((p) => `${mapX(Date.parse(p.ts)).toFixed(1)},${mapY(p.value).toFixed(1)}`)
        .join(" ");
      return `<polyline fill="none" stroke="${s.color}" stroke-width="2" points="${pts}"/>`;
    })
    .join("");

  const legend = series
    .filter((s) => s.points.length > 0)
    .map((s) => {
      const latest = s.points[s.points.length - 1]?.value;
      const valText = latest !== undefined ? ` ${latest.toFixed(1)}${opts.unit}` : "";
      return `<span><span class="legend-dot" style="background:${s.color}"></span>${escapeHtml(s.label)}${valText}</span>`;
    })
    .join("");

  return `
    <svg viewBox="0 0 ${width} ${height}" style="width:100%;height:185px;display:block;">
      ${gridLines.join("")}
      ${xTicks.join("")}
      ${thrHtml}
      ${polylines}
    </svg>
    <div class="chart-legend">${legend}</div>
  `;
}

function escapeHtml(s: string): string {
  return s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}
