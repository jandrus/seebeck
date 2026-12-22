import "./styles.css";
import {
  api,
  type AlarmPolicy,
  type AlertEvent,
  type AuthStatus,
  type FleetGpuEntry,
  type FleetSummary,
  type MonitorSettingsView,
  type SilenceRecord,
  type UserPermissions,
  type UserView,
} from "./api";
import { renderLineChartSvg, type SeriesLine } from "./charts";

type ViewId = "dashboard" | "alerts" | "settings" | "users" | "agents";
type SettingsTab = "nodes" | "alarms" | "telegram";

const state = {
  view: "dashboard" as ViewId,
  settingsTab: "alarms" as SettingsTab,
  auth: null as AuthStatus | null,
  summary: null as FleetSummary | null,
  gpus: [] as FleetGpuEntry[],
  alerts: [] as AlertEvent[],
  silences: [] as SilenceRecord[],
  settings: null as MonitorSettingsView | null,
  users: [] as UserView[],
  hostFilter: "all",
  vendorFilter: "all",
  window: "1h",
  refreshSec: 10,
  tempSeries: [] as SeriesLine[],
  utilSeries: [] as SeriesLine[],
  showLoginModal: false,
  toast: null as { msg: string; err: boolean } | null,
};

let refreshTimer: number | null = null;
const PALETTE = ["#f2495c", "#ff9830", "#5794f2", "#73bf69", "#b877d9", "#38bdf8"];

function esc(s: unknown): string {
  return String(s ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function fmtGiB(bytes?: number): string {
  if (bytes === undefined || bytes === null) return "—";
  return `${(bytes / 1_073_741_824).toFixed(1)} GB`;
}

function can(perm: keyof UserPermissions): boolean {
  const u = state.auth?.user;
  if (!u) return false;
  return u.role === "admin" || Boolean(u.permissions[perm]);
}

function notify(msg: string, err = false): void {
  state.toast = { msg, err };
  render();
  window.setTimeout(() => {
    if (state.toast?.msg === msg) {
      state.toast = null;
      render();
    }
  }, 4200);
}

async function loadAll(): Promise<void> {
  try {
    state.auth = await api.authStatus();
    if (!state.auth.has_users || (!state.auth.authenticated && !state.auth.allow_anonymous_view)) {
      render();
      return;
    }
    const [summary, gpusRes, alertsRes, silencesRes, settings] = await Promise.all([
      api.summary(),
      api.gpus(),
      api.alerts("all"),
      api.silences(),
      api.settings(),
    ]);
    state.summary = summary;
    state.gpus = gpusRes.gpus;
    state.alerts = alertsRes.alerts;
    state.silences = silencesRes.silences;
    state.settings = settings;

    if (can("manage_users")) {
      try {
        state.users = (await api.listUsers()).users;
      } catch {
        state.users = [];
      }
    }

    await loadCharts();
  } catch (e) {
    notify(e instanceof Error ? e.message : String(e), true);
  }
  render();
}

async function loadCharts(): Promise<void> {
  if (!state.summary || state.summary.hosts.length === 0) {
    state.tempSeries = [];
    state.utilSeries = [];
    return;
  }
  const targetHosts =
    state.hostFilter === "all"
      ? state.summary.hosts.slice(0, 3)
      : state.summary.hosts.filter((h) => h.host === state.hostFilter);

  const tempLines: SeriesLine[] = [];
  const utilLines: SeriesLine[] = [];
  let cIdx = 0;

  for (const h of targetHosts) {
    try {
      const cpuT = await api.history(h.host, "cpu_temp_c", state.window);
      if (cpuT.points.length > 0) {
        tempLines.push({
          label: `${h.host} CPU`,
          color: PALETTE[cIdx++ % PALETTE.length],
          points: cpuT.points,
        });
      }
      const hostGpus = state.gpus.filter((g) => g.host === h.host).slice(0, 2);
      for (const g of hostGpus) {
        const gpuT = await api.history(h.host, "gpu_temp_c", state.window, g.index);
        if (gpuT.points.length > 0) {
          tempLines.push({
            label: `${h.host} GPU${g.index}`,
            color: PALETTE[cIdx++ % PALETTE.length],
            points: gpuT.points,
          });
        }
        const gpuU = await api.history(h.host, "gpu_util_pct", state.window, g.index);
        if (gpuU.points.length > 0) {
          utilLines.push({
            label: `${h.host} GPU${g.index} %GPU`,
            color: PALETTE[cIdx++ % PALETTE.length],
            points: gpuU.points,
          });
        }
        const vramU = await api.history(h.host, "gpu_vram_pct", state.window, g.index);
        if (vramU.points.length > 0) {
          utilLines.push({
            label: `${h.host} GPU${g.index} %VRAM`,
            color: PALETTE[cIdx++ % PALETTE.length],
            points: vramU.points,
          });
        }
      }
      const memU = await api.history(h.host, "mem_pct", state.window);
      if (memU.points.length > 0) {
        utilLines.push({
          label: `${h.host} %RAM`,
          color: PALETTE[cIdx++ % PALETTE.length],
          points: memU.points,
        });
      }
    } catch {
      // Ignore individual history fetch failures
    }
  }
  state.tempSeries = tempLines;
  state.utilSeries = utilLines;
}

function resetAutoRefresh(): void {
  if (refreshTimer !== null) {
    window.clearInterval(refreshTimer);
    refreshTimer = null;
  }
  if (state.refreshSec > 0 && state.view === "dashboard") {
    refreshTimer = window.setInterval(() => {
      void loadAll();
    }, state.refreshSec * 1000);
  }
}

function tempPill(val?: number, warn = 75, crit = 85): string {
  if (val === undefined || val === null) return `<span style="color:var(--text-muted)">—</span>`;
  const cls = val >= crit ? "crit" : val >= warn ? "warn" : "ok";
  return `<span class="pill ${cls}">${val >= crit ? "🔥 " : ""}${val.toFixed(1)} °C</span>`;
}

function barGauge(pct?: number, kind: "cpu" | "ram" | "gpu" | "vram" = "cpu", sub?: string): string {
  if (pct === undefined || pct === null) return `<span style="color:var(--text-muted)">—</span>`;
  const fill =
    pct >= 90
      ? "fill-red"
      : pct >= 75
        ? "fill-amber"
        : kind === "vram"
          ? "fill-purple"
          : kind === "ram"
            ? "fill-blue"
            : "fill-green";
  return `<div class="gauge">
    <div class="gauge-track"><div class="gauge-fill ${fill}" style="width:${Math.min(100, Math.max(0, pct))}%"></div></div>
    <span class="gauge-val">${pct.toFixed(0)}%</span>
    ${sub ? `<span class="gauge-sub">${esc(sub)}</span>` : ""}
  </div>`;
}

function renderDashboard(): string {
  const s = state.summary;
  if (!s) return `<div class="empty-state">Loading fleet telemetry...</div>`;

  const hosts = s.hosts.filter((h) => state.hostFilter === "all" || h.host === state.hostFilter);
  const gpus = state.gpus.filter(
    (g) =>
      (state.hostFilter === "all" || g.host === state.hostFilter) &&
      (state.vendorFilter === "all" || g.vendor === state.vendorFilter)
  );
  const hottestCpu = [...s.hosts]
    .filter((h) => h.cpu_temp_c !== undefined)
    .sort((a, b) => (b.cpu_temp_c ?? 0) - (a.cpu_temp_c ?? 0))[0];
  const hottestGpu = [...state.gpus]
    .filter((g) => g.temp_c !== undefined)
    .sort((a, b) => (b.temp_c ?? 0) - (a.temp_c ?? 0))[0];

  const firing = state.alerts.filter((a) => a.state === "firing");
  const gpuCritThr = state.settings?.alarms.gpu_temp.crit ?? 85;
  const cpuCritThr = state.settings?.alarms.cpu_temp.crit ?? 90;

  return `
    <div class="vars-bar">
      <div class="vars-group-row">
        <div class="var-chip">
          <label for="hostSel">Host</label>
          <select id="hostSel">
            <option value="all" ${state.hostFilter === "all" ? "selected" : ""}>All (${s.counts.total_hosts})</option>
            ${s.hosts.map((h) => `<option value="${esc(h.host)}" ${state.hostFilter === h.host ? "selected" : ""}>${esc(h.host)}</option>`).join("")}
          </select>
        </div>
        <div class="var-chip">
          <label for="vendorSel">GPU Vendor</label>
          <select id="vendorSel">
            <option value="all" ${state.vendorFilter === "all" ? "selected" : ""}>All (NVIDIA + AMD)</option>
            <option value="nvidia" ${state.vendorFilter === "nvidia" ? "selected" : ""}>NVIDIA</option>
            <option value="amd" ${state.vendorFilter === "amd" ? "selected" : ""}>AMD</option>
          </select>
        </div>
        ${
          state.hostFilter !== "all" || state.vendorFilter !== "all"
            ? `<button class="btn small" id="clearFiltersBtn">Clear filters</button>`
            : ""
        }
      </div>
      <div class="vars-group-row" style="font-size:12px;color:var(--text-muted);">
        <span>Telegram: <strong style="color:${state.settings?.telegram.enabled ? "var(--tg-blue)" : "var(--text-muted)"}">${state.settings?.telegram.enabled ? "Enabled" : "Off"}</strong></span>
      </div>
    </div>

    <div class="content">
      <section class="kpi-grid">
        <div class="kpi-card ${s.counts.offline_hosts > 0 ? "crit" : ""}">
          <div class="kpi-label">Nodes Online</div>
          <div class="kpi-val ${s.counts.offline_hosts > 0 ? "c-amber" : "c-green"}">${s.counts.online_hosts} <span style="font-size:15px;color:var(--text-muted)">/ ${s.counts.total_hosts}</span></div>
          <div class="kpi-sub">${s.counts.offline_hosts > 0 ? `${s.counts.offline_hosts} offline` : "All nodes responding"}</div>
        </div>
        <div class="kpi-card">
          <div class="kpi-label">GPUs Monitored</div>
          <div class="kpi-val c-blue">${s.counts.total_gpus}</div>
          <div class="kpi-sub">${s.counts.nvidia_gpus} NVIDIA · ${s.counts.amd_gpus} AMD · ${s.counts.mixed_gpu_hosts} mixed</div>
        </div>
        <div class="kpi-card ${(hottestCpu?.cpu_temp_c ?? 0) >= cpuCritThr ? "crit" : (hottestCpu?.cpu_temp_c ?? 0) >= 75 ? "warn" : ""}">
          <div class="kpi-label">Hottest CPU</div>
          <div class="kpi-val ${(hottestCpu?.cpu_temp_c ?? 0) >= cpuCritThr ? "c-red" : (hottestCpu?.cpu_temp_c ?? 0) >= 75 ? "c-amber" : "c-green"}">${hottestCpu?.cpu_temp_c !== undefined ? `${hottestCpu.cpu_temp_c.toFixed(1)} °C` : "—"}</div>
          <div class="kpi-sub">${hottestCpu ? `${esc(hottestCpu.host)} · ${esc(hottestCpu.cpu_model ?? "")}` : "No samples yet"}</div>
        </div>
        <div class="kpi-card ${(hottestGpu?.temp_c ?? 0) >= gpuCritThr ? "crit" : (hottestGpu?.temp_c ?? 0) >= 75 ? "warn" : ""}">
          <div class="kpi-label">Hottest GPU</div>
          <div class="kpi-val ${(hottestGpu?.temp_c ?? 0) >= gpuCritThr ? "c-red" : (hottestGpu?.temp_c ?? 0) >= 75 ? "c-amber" : "c-green"}">${hottestGpu?.temp_c !== undefined ? `${hottestGpu.temp_c.toFixed(1)} °C` : "—"}</div>
          <div class="kpi-sub">${hottestGpu ? `${esc(hottestGpu.host)} GPU ${hottestGpu.index} · ${esc(hottestGpu.model)}` : "No GPUs detected"}</div>
        </div>
        <div class="kpi-card ${firing.length > 0 ? "crit" : ""}">
          <div class="kpi-label">Active Alarms</div>
          <div class="kpi-val ${firing.length > 0 ? "c-red" : "c-green"}">${firing.length} <span style="font-size:14px">${firing.length > 0 ? "FIRING" : "OK"}</span></div>
          <div class="kpi-sub">${s.counts.sensor_errors} sensor error(s) · ${state.silences.length} silence(s)</div>
        </div>
      </section>

      <section class="panel">
        <div class="panel-header">
          <div class="panel-title">Machines Overview — Hostname, CPU Model, CPU Temp, % CPU &amp; RAM</div>
          <span class="panel-sub">Click any row to filter dashboard to that machine</span>
        </div>
        <div class="table-wrap">
          ${
            hosts.length === 0
              ? `<div class="empty-state">No nodes configured yet. Open <strong>Settings → Nodes</strong> to add your first <code>seebeck-node</code>.</div>`
              : `<table>
                  <thead>
                    <tr>
                      <th>Hostname</th>
                      <th>Status</th>
                      <th>CPU Model</th>
                      <th>CPU Temp</th>
                      <th>% CPU</th>
                      <th>Memory (% &amp; Used / Total)</th>
                      <th>GPUs</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${hosts
                      .map((h) => {
                        const stCls =
                          h.status === "online"
                            ? "ok"
                            : h.status === "degraded"
                              ? "warn"
                              : "crit";
                        const mixed = h.nvidia_gpu_count > 0 && h.amd_gpu_count > 0;
                        const gpuTxt =
                          h.gpu_count === 0
                            ? "0 (CPU-only)"
                            : mixed
                              ? `${h.gpu_count} (${h.nvidia_gpu_count} NV + ${h.amd_gpu_count} AMD)`
                              : h.nvidia_gpu_count > 0
                                ? `${h.gpu_count} NVIDIA`
                                : `${h.gpu_count} AMD`;
                        return `<tr class="clickable ${h.status === "offline" || h.status === "critical" ? "row-crit" : ""}" data-host="${esc(h.host)}">
                          <td><strong>${esc(h.host)}</strong> <span style="color:var(--text-muted);font-size:11px">${esc(h.url)}</span></td>
                          <td><span class="pill ${stCls}">● ${esc(h.status.toUpperCase())}</span>${h.sensor_error_count > 0 ? ` <span class="pill warn">⚠ ${h.sensor_error_count} err</span>` : ""}</td>
                          <td><span class="vbadge ${esc(h.cpu_vendor ?? "unknown")}">${esc((h.cpu_vendor ?? "cpu").toUpperCase())}</span>${esc(h.cpu_model ?? "—")}</td>
                          <td>${tempPill(h.cpu_temp_c, state.settings?.alarms.cpu_temp.warn ?? 80, cpuCritThr)}</td>
                          <td>${h.status === "offline" ? `<span style="color:var(--red);font-size:11.5px">${esc(h.last_error ?? "Offline")}</span>` : barGauge(h.cpu_pct, "cpu")}</td>
                          <td>${barGauge(h.mem_pct, "ram", h.mem_total_bytes ? `${fmtGiB(h.mem_used_bytes)} / ${fmtGiB(h.mem_total_bytes)}` : undefined)}</td>
                          <td><span class="pill ${mixed ? "mixed" : "muted"}">${esc(gpuTxt)}</span></td>
                        </tr>`;
                      })
                      .join("")}
                  </tbody>
                </table>`
          }
        </div>
      </section>

      <section class="panel">
        <div class="panel-header">
          <div class="panel-title">GPU Inventory &amp; Live Telemetry — Mixed NVIDIA &amp; AMD Fleet</div>
          <span class="panel-sub">Showing ${gpus.length} GPU(s)</span>
        </div>
        <div class="table-wrap">
          ${
            gpus.length === 0
              ? `<div class="empty-state">No GPUs matching current filter.</div>`
              : `<table>
                  <thead>
                    <tr>
                      <th>Hostname</th>
                      <th>Index</th>
                      <th>GPU Model</th>
                      <th>GPU Temp (Hotspot)</th>
                      <th>% GPU Compute</th>
                      <th>VRAM (% &amp; Used / Total)</th>
                      <th>Power</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${gpus
                      .map(
                        (g) => `<tr class="clickable ${(g.temp_c ?? 0) >= gpuCritThr ? "row-crit" : ""}" data-host="${esc(g.host)}">
                          <td><strong>${esc(g.host)}</strong></td>
                          <td style="color:var(--text-muted)">GPU ${g.index}</td>
                          <td><span class="vbadge ${esc(g.vendor)}">${esc(g.vendor.toUpperCase())}</span>${esc(g.model)}${g.power_state === "suspended" ? ` <span class="pill muted">D3 Sleep</span>` : ""}</td>
                          <td>${tempPill(g.temp_c, state.settings?.alarms.gpu_temp.warn ?? 80, gpuCritThr)}${g.hotspot_temp_c !== undefined ? ` <span style="color:var(--text-muted);font-size:11px">(${g.hotspot_temp_c.toFixed(0)}° hot)</span>` : ""}</td>
                          <td>${barGauge(g.util_pct, "gpu")}</td>
                          <td>${barGauge(g.vram_pct, "vram", g.vram_total_bytes ? `${fmtGiB(g.vram_used_bytes)} / ${fmtGiB(g.vram_total_bytes)}` : undefined)}</td>
                          <td>${g.power_watts !== undefined ? `${g.power_watts.toFixed(0)} W` : "—"}</td>
                        </tr>`
                      )
                      .join("")}
                  </tbody>
                </table>`
          }
        </div>
      </section>

      <section class="bottom-grid">
        <div class="panel">
          <div class="panel-header">
            <div class="panel-title">Temperature History (°C) — ${esc(state.window)}</div>
          </div>
          <div class="chart-wrap">
            ${renderLineChartSvg(state.tempSeries, {
              yMin: 25,
              yMax: 105,
              unit: "°",
              threshold: { value: gpuCritThr, label: `GPU Crit: ${gpuCritThr}°C`, color: "#f2495c" },
            })}
          </div>
        </div>

        <div class="panel">
          <div class="panel-header">
            <div class="panel-title">Utilization History (%) — ${esc(state.window)}</div>
          </div>
          <div class="chart-wrap">
            ${renderLineChartSvg(state.utilSeries, { yMin: 0, yMax: 100, unit: "%" })}
          </div>
        </div>

        <div class="panel">
          <div class="panel-header">
            <div class="panel-title">Active Alarms (${firing.length})</div>
            <button class="btn small" id="gotoAlertsBtn">View All</button>
          </div>
          <div class="alert-list">
            ${
              firing.length === 0
                ? `<div class="empty-state">All monitored hosts &amp; sensors are healthy.</div>`
                : firing
                    .slice(0, 5)
                    .map(
                      (a) => `<div class="alert-item ${a.severity}">
                        <div style="display:flex;justify-content:space-between;gap:8px;align-items:center;">
                          <strong>${esc(a.host)} · ${esc(a.kind)}</strong>
                          <span class="pill ${a.severity === "critical" ? "crit" : "warn"}">${a.silenced ? "SILENCED" : a.severity.toUpperCase()}</span>
                        </div>
                        <div style="font-size:11.5px;color:var(--text-muted);margin-top:3px;">${esc(a.message)}</div>
                        ${
                          can("manage_silences") && !a.silenced
                            ? `<div style="margin-top:6px"><button class="btn small quick-silence-btn" data-host="${esc(a.host)}">Mute host 1h</button></div>`
                            : ""
                        }
                      </div>`
                    )
                    .join("")
            }
          </div>
        </div>
      </section>
    </div>
  `;
}

function renderAlertsView(): string {
  return `
    <div class="content">
      <section class="panel">
        <div class="panel-header">
          <div class="panel-title">Maintenance Silences (${state.silences.length} active)</div>
        </div>
        <div class="form-section">
          ${
            can("manage_silences")
              ? `<form id="silenceForm" class="inline-row">
                  <input type="text" id="silHost" placeholder="Host (blank = all hosts)" style="background:var(--bg-input);border:1px solid var(--border-strong);color:var(--text-bright);padding:6px 10px;border-radius:4px;" />
                  <input type="number" id="silMins" value="60" min="1" max="43200" style="width:90px;background:var(--bg-input);border:1px solid var(--border-strong);color:var(--text-bright);padding:6px 10px;border-radius:4px;" />
                  <input type="text" id="silReason" placeholder="Reason (e.g. driver update)" required style="flex:1;min-width:180px;background:var(--bg-input);border:1px solid var(--border-strong);color:var(--text-bright);padding:6px 10px;border-radius:4px;" />
                  <button class="btn primary" type="submit">Add Silence (mins)</button>
                </form>`
              : `<div class="panel-sub">Sign in with <code>manage_silences</code> permission to mute alerts.</div>`
          }
          <div class="table-wrap">
            <table>
              <thead><tr><th>Scope</th><th>Reason</th><th>Created By</th><th>Ends At</th><th></th></tr></thead>
              <tbody>
                ${
                  state.silences.length === 0
                    ? `<tr><td colspan="5" class="empty-state">No active silences.</td></tr>`
                    : state.silences
                        .map(
                          (s) => `<tr>
                            <td>${esc(s.host ?? "All Hosts")}</td>
                            <td>${esc(s.reason)}</td>
                            <td>${esc(s.created_by)}</td>
                            <td>${new Date(s.ends_at).toLocaleString()}</td>
                            <td>${can("manage_silences") ? `<button class="btn small danger del-silence-btn" data-id="${s.id}">Remove</button>` : ""}</td>
                          </tr>`
                        )
                        .join("")
                }
              </tbody>
            </table>
          </div>
        </div>
      </section>

      <section class="panel">
        <div class="panel-header"><div class="panel-title">Alert History (${state.alerts.length})</div></div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>State</th><th>Severity</th><th>Host</th><th>Condition</th><th>Message</th><th>Started</th></tr></thead>
            <tbody>
              ${
                state.alerts.length === 0
                  ? `<tr><td colspan="6" class="empty-state">No alerts recorded yet.</td></tr>`
                  : state.alerts
                      .map(
                        (a) => `<tr>
                          <td><span class="pill ${a.state === "firing" ? "crit" : "ok"}">${esc(a.state.toUpperCase())}</span></td>
                          <td><span class="pill ${a.severity === "critical" ? "crit" : "warn"}">${esc(a.severity.toUpperCase())}</span></td>
                          <td><strong>${esc(a.host)}</strong></td>
                          <td><code>${esc(a.kind)}</code></td>
                          <td>${esc(a.message)}</td>
                          <td style="color:var(--text-muted)">${new Date(a.started_at).toLocaleString()}</td>
                        </tr>`
                      )
                      .join("")
              }
            </tbody>
          </table>
        </div>
      </section>
    </div>
  `;
}

function thresholdCard(idPrefix: string, title: string, unit: string, pair: { enabled: boolean; warn: number; crit: number; for_sec: number }, disabled: boolean): string {
  const dis = disabled ? "disabled" : "";
  return `<div class="card-box">
    <h4>
      <span>${title}</span>
      <label class="check-label"><input type="checkbox" id="${idPrefix}_en" ${pair.enabled ? "checked" : ""} ${dis}/> Enabled</label>
    </h4>
    <div class="inline-row">
      <div class="field" style="flex:1"><label>Warn (${unit})</label><input type="number" step="0.5" id="${idPrefix}_warn" value="${pair.warn}" ${dis}/></div>
      <div class="field" style="flex:1"><label>Crit (${unit})</label><input type="number" step="0.5" id="${idPrefix}_crit" value="${pair.crit}" ${dis}/></div>
      <div class="field" style="flex:1"><label>For (sec)</label><input type="number" id="${idPrefix}_for" value="${pair.for_sec}" ${dis}/></div>
    </div>
  </div>`;
}

function renderSettingsView(): string {
  const s = state.settings;
  if (!s) return `<div class="empty-state">Loading settings...</div>`;

  const canAlarms = can("manage_alarms");
  const canTelegram = can("manage_telegram");
  const canNodes = can("manage_nodes");

  let body = "";
  if (state.settingsTab === "nodes") {
    body = `<div class="form-section">
      ${
        canNodes
          ? `<form id="addNodeForm" class="card-box">
              <h4>Add Monitored Linux Node (<code>seebeck-node</code>)</h4>
              <div class="inline-row">
                <div class="field" style="flex:1"><label>Friendly Hostname</label><input type="text" id="nodeName" placeholder="rig-01" required /></div>
                <div class="field" style="flex:2"><label>Node HTTP GET URL</label><input type="text" id="nodeUrl" placeholder="http://10.0.1.11:9110" required /></div>
                <div style="display:flex;gap:8px;align-self:flex-end;">
                  <button type="button" class="btn" id="probeNodeBtn">Probe Node</button>
                  <button type="submit" class="btn primary">Save Node</button>
                </div>
              </div>
              <div id="probeOutput" style="font-size:12px;color:var(--text-muted)"></div>
            </form>`
          : `<div class="panel-sub">Sign in as admin or a user with <code>manage_nodes</code> permission to edit nodes.</div>`
      }
      <div class="table-wrap">
        <table>
          <thead><tr><th>Name</th><th>URL</th><th>Enabled</th><th>Actions</th></tr></thead>
          <tbody>
            ${
              s.nodes.length === 0
                ? `<tr><td colspan="4" class="empty-state">No nodes added yet.</td></tr>`
                : s.nodes
                    .map(
                      (n) => `<tr>
                        <td><strong>${esc(n.name)}</strong></td>
                        <td><code>${esc(n.url)}</code></td>
                        <td><span class="pill ${n.enabled ? "ok" : "muted"}">${n.enabled ? "YES" : "NO"}</span></td>
                        <td class="inline-row">
                          ${
                            canNodes
                              ? `<button class="btn small reset-base-btn" data-id="${n.id}">Reset HW Baseline</button>
                                 <button class="btn small danger del-node-btn" data-id="${n.id}">Delete</button>`
                              : `<span style="color:var(--text-muted)">Read-only</span>`
                          }
                        </td>
                      </tr>`
                    )
                    .join("")
            }
          </tbody>
        </table>
      </div>
    </div>`;
  } else if (state.settingsTab === "telegram") {
    const tg = s.telegram;
    const dis = canTelegram ? "" : "disabled";
    body = `<form id="telegramForm" class="form-section">
      ${!canTelegram ? `<div class="panel-sub">Sign in with <code>manage_telegram</code> permission to edit Telegram credentials.</div>` : ""}
      <div class="card-box">
        <h4>
          <span>Telegram Bot Alerting</span>
          <label class="check-label"><input type="checkbox" id="tgEnabled" ${tg.enabled ? "checked" : ""} ${dis}/> Enable Telegram Notifications</label>
        </h4>
        <div class="form-grid">
          <div class="field">
            <label>Bot API Token (from @BotFather) — write-only / masked</label>
            <input type="password" id="tgToken" placeholder="${tg.token_configured ? `Configured (${esc(tg.token_hint)}) — leave blank to keep` : "123456789:AAH..."}" ${dis}/>
          </div>
          <div class="field">
            <label>Chat / Group ID (e.g. -1001234567890)</label>
            <input type="text" id="tgChatId" value="${esc(tg.chat_id)}" placeholder="-1001234567890" ${dis}/>
          </div>
          <div class="field">
            <label>Monitor Dashboard URL (for clickable alert links)</label>
            <input type="text" id="tgDashUrl" value="${esc(tg.dashboard_url)}" placeholder="http://10.0.1.5:8080" ${dis}/>
          </div>
        </div>
        <div class="inline-row">
          <label class="check-label"><input type="checkbox" id="tgResolved" ${tg.send_resolved ? "checked" : ""} ${dis}/> Send "Resolved / Back Online" notifications</label>
          ${tg.token_configured && canTelegram ? `<label class="check-label"><input type="checkbox" id="tgClearToken" /> Clear stored bot token</label>` : ""}
        </div>
        ${
          canTelegram
            ? `<div class="inline-row">
                <button class="btn primary" type="submit">Save Telegram Settings</button>
                <button class="btn" type="button" id="testTelegramBtn">Send Test Notification</button>
              </div>`
            : ""
        }
      </div>
    </form>`;
  } else {
    const a = s.alarms;
    const dis = canAlarms ? "" : "disabled";
    body = `<form id="alarmsForm" class="form-section">
      ${!canAlarms ? `<div class="panel-sub">Sign in with <code>manage_alarms</code> permission to modify alarm thresholds.</div>` : ""}
      <div class="form-grid">
        ${thresholdCard("cpu_temp", "CPU Temperature", "°C", a.cpu_temp, !canAlarms)}
        ${thresholdCard("gpu_temp", "GPU Temperature", "°C", a.gpu_temp, !canAlarms)}
        ${thresholdCard("gpu_hot", "AMD GPU Hotspot / Junction", "°C", a.gpu_hotspot_temp, !canAlarms)}
        ${thresholdCard("cpu_use", "CPU Utilization", "%", a.cpu_usage_pct, !canAlarms)}
        ${thresholdCard("mem_use", "Memory (RAM) Usage", "%", a.memory_usage_pct, !canAlarms)}
        ${thresholdCard("gpu_vram", "GPU VRAM Usage", "%", a.gpu_vram_pct, !canAlarms)}
        ${thresholdCard("gpu_high", "GPU Compute High", "%", a.gpu_usage_high_pct, !canAlarms)}

        <div class="card-box">
          <h4>
            <span>Offline / Unreachable Node</span>
            <label class="check-label"><input type="checkbox" id="off_en" ${a.offline_enabled ? "checked" : ""} ${dis}/> Enabled</label>
          </h4>
          <div class="inline-row">
            <div class="field" style="flex:1"><label>Failed polls</label><input type="number" id="off_fail" value="${a.offline_after_failures}" ${dis}/></div>
            <div class="field" style="flex:1"><label>Or offline (sec)</label><input type="number" id="off_sec" value="${a.offline_after_sec}" ${dis}/></div>
          </div>
        </div>

        <div class="card-box">
          <h4>
            <span>Sensor Errors &amp; Hardware Drops</span>
            <label class="check-label"><input type="checkbox" id="serr_en" ${a.sensor_error_enabled ? "checked" : ""} ${dis}/> Sensor Errors</label>
          </h4>
          <div class="field"><label>Sensor error sustained (sec)</label><input type="number" id="serr_for" value="${a.sensor_error_for_sec}" ${dis}/></div>
          <label class="check-label"><input type="checkbox" id="hwdrop_en" ${a.hardware_drop_enabled ? "checked" : ""} ${dis}/> Alert if previously-seen GPU or CPU temp sensor disappears</label>
        </div>

        <div class="card-box">
          <h4>
            <span>Stale Telemetry &amp; Latency</span>
            <label class="check-label"><input type="checkbox" id="stale_en" ${a.stale_telemetry_enabled ? "checked" : ""} ${dis}/> Enabled</label>
          </h4>
          <div class="inline-row">
            <div class="field" style="flex:1"><label>Stale after (sec)</label><input type="number" id="stale_sec" value="${a.stale_after_sec}" ${dis}/></div>
            <div class="field" style="flex:1"><label>High latency (ms)</label><input type="number" id="lat_ms" value="${a.high_latency_ms}" ${dis}/></div>
          </div>
        </div>

        <div class="card-box">
          <h4>
            <span>GPU Unexpectedly Idle</span>
            <label class="check-label"><input type="checkbox" id="idle_en" ${a.gpu_usage_idle_enabled ? "checked" : ""} ${dis}/> Enabled</label>
          </h4>
          <div class="inline-row">
            <div class="field" style="flex:1"><label>Below (%)</label><input type="number" step="0.5" id="idle_pct" value="${a.gpu_usage_idle_below_pct}" ${dis}/></div>
            <div class="field" style="flex:1"><label>For (sec)</label><input type="number" id="idle_for" value="${a.gpu_usage_idle_for_sec}" ${dis}/></div>
          </div>
        </div>

        <div class="card-box">
          <h4><span>Anti-Flapping &amp; Re-Notify</span></h4>
          <div class="inline-row">
            <div class="field" style="flex:1"><label>Hysteresis (°C)</label><input type="number" step="0.5" id="hyst_c" value="${a.hysteresis_c}" ${dis}/></div>
            <div class="field" style="flex:1"><label>Hysteresis (%)</label><input type="number" step="0.5" id="hyst_pct" value="${a.hysteresis_pct}" ${dis}/></div>
            <div class="field" style="flex:1"><label>Re-notify (min, 0=off)</label><input type="number" id="renotify" value="${a.renotify_interval_min}" ${dis}/></div>
          </div>
        </div>
      </div>
      ${canAlarms ? `<div><button class="btn primary" type="submit">Save All Alarm Conditions</button></div>` : ""}
    </form>`;
  }

  return `
    <div class="content">
      <section class="panel">
        <div class="tabs">
          <button class="tab-btn ${state.settingsTab === "alarms" ? "active" : ""}" data-tab="alarms">Alarm Conditions</button>
          <button class="tab-btn ${state.settingsTab === "telegram" ? "active" : ""}" data-tab="telegram">Telegram Alerts</button>
          <button class="tab-btn ${state.settingsTab === "nodes" ? "active" : ""}" data-tab="nodes">Monitored Nodes (${s.nodes.length})</button>
        </div>
        ${body}
      </section>
    </div>
  `;
}

function renderUsersView(): string {
  if (!can("manage_users")) {
    return `<div class="content"><div class="panel"><div class="empty-state">Sign in as an <strong>Admin</strong> user to manage users and editable permissions.</div></div></div>`;
  }
  const anon = state.settings?.access.allow_anonymous_view ?? true;
  return `
    <div class="content">
      <section class="panel">
        <div class="panel-header"><div class="panel-title">LAN Access Policy</div></div>
        <div class="form-section">
          <label class="check-label">
            <input type="checkbox" id="anonViewChk" ${anon ? "checked" : ""}/>
            Allow anonymous read-only dashboard viewing on the local network (editing always requires signing in)
          </label>
        </div>
      </section>

      <section class="panel">
        <div class="panel-header"><div class="panel-title">Add User Account (Default: Viewer with Editable Permissions)</div></div>
        <form id="createUserForm" class="form-section">
          <div class="inline-row">
            <div class="field"><label>Username</label><input type="text" id="newUsername" required placeholder="operator1" /></div>
            <div class="field"><label>Password (min 4 chars)</label><input type="password" id="newUserPass" required /></div>
            <div class="field">
              <label>Role</label>
              <select id="newUserRole">
                <option value="viewer" selected>Viewer (customizable permissions)</option>
                <option value="admin">Admin (all permissions)</option>
              </select>
            </div>
            <button class="btn primary" type="submit" style="align-self:flex-end;">Create User</button>
          </div>
        </form>
      </section>

      <section class="panel">
        <div class="panel-header"><div class="panel-title">Users &amp; Editable Permissions (${state.users.length})</div></div>
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Username</th>
                <th>Role</th>
                <th>View</th>
                <th>Silences</th>
                <th>Alarms</th>
                <th>Telegram</th>
                <th>Nodes</th>
                <th>Users</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              ${state.users
                .map((u) => {
                  const isAdm = u.role === "admin";
                  const chk = (k: keyof UserPermissions) =>
                    `<input type="checkbox" class="perm-chk" data-uid="${u.id}" data-perm="${k}" ${u.permissions[k] ? "checked" : ""} ${isAdm ? "disabled" : ""}/>`;
                  return `<tr>
                    <td><strong>${esc(u.username)}</strong></td>
                    <td>
                      <select class="role-sel ctrl" data-uid="${u.id}">
                        <option value="viewer" ${u.role === "viewer" ? "selected" : ""}>viewer</option>
                        <option value="admin" ${u.role === "admin" ? "selected" : ""}>admin</option>
                      </select>
                    </td>
                    <td>${chk("view_dashboard")}</td>
                    <td>${chk("manage_silences")}</td>
                    <td>${chk("manage_alarms")}</td>
                    <td>${chk("manage_telegram")}</td>
                    <td>${chk("manage_nodes")}</td>
                    <td>${chk("manage_users")}</td>
                    <td><button class="btn small danger del-user-btn" data-uid="${u.id}">Delete</button></td>
                  </tr>`;
                })
                .join("")}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  `;
}

function renderAgentsView(): string {
  const origin = window.location.origin;
  return `
    <div class="content">
      <section class="panel">
        <div class="panel-header"><div class="panel-title">Built for AI Agents — CLI, MCP, HTTP GET &amp; Agent Skill</div></div>
        <div class="form-section">
          <div class="card-box">
            <h4>1. Agent CLI (Zero-Ambient-Token Cost)</h4>
            <div class="code-block">seebeck status --json
seebeck host rig-01 --json
seebeck history rig-01 --metric gpu_temp_c --gpu 0 --window 1h --json
seebeck check --json              # exit 0=ok, 10=warn, 11=crit
seebeck schema                    # Draft 2020-12 JSON Schema
seebeck skill install             # installs ~/.agents/skills/seebeck/SKILL.md</div>
          </div>
          <div class="card-box">
            <h4>2. Model Context Protocol (Read-Only Stdio MCP)</h4>
            <div class="code-block">{
  "mcpServers": {
    "seebeck": {
      "command": "seebeck",
      "args": ["mcp"]
    }
  }
}</div>
          </div>
          <div class="card-box">
            <h4>3. Self-Describing Read-Only HTTP GET Endpoints</h4>
            <div class="code-block">GET ${esc(origin)}/api/v1/summary      # <500 token anomaly-first fleet snapshot
GET ${esc(origin)}/api/v1/hosts        # all hosts
GET ${esc(origin)}/api/v1/gpus         # mixed NVIDIA + AMD GPU inventory
GET ${esc(origin)}/api/v1/alerts       # active &amp; historical alerts
GET ${esc(origin)}/llms.txt            # llms.txt agent instructions
GET ${esc(origin)}/openapi.json        # OpenAPI 3.1.1 specification</div>
          </div>
        </div>
      </section>
    </div>
  `;
}

function renderAuthGate(): string {
  const bootstrap = state.auth && !state.auth.has_users;
  return `<div class="modal-backdrop">
    <form id="${bootstrap ? "bootstrapForm" : "loginForm"}" class="modal-card">
      <h3 style="color:var(--text-bright)">${bootstrap ? "Create Initial Admin Account" : "Sign In to Seebeck"}</h3>
      <p style="font-size:12px;color:var(--text-muted)">${
        bootstrap
          ? "First-time setup: create the initial admin user to manage alarm thresholds, Telegram notifications, nodes, and viewer accounts."
          : "Sign in to access your role permissions (admin or viewer)."
      }</p>
      <div class="field"><label>Username</label><input type="text" id="authUser" value="${bootstrap ? "admin" : ""}" required autofocus /></div>
      <div class="field"><label>Password</label><input type="password" id="authPass" required /></div>
      <div class="inline-row" style="justify-content:flex-end;">
        ${!bootstrap && state.auth?.allow_anonymous_view ? `<button type="button" class="btn" id="cancelLoginBtn">Cancel</button>` : ""}
        <button type="submit" class="btn primary">${bootstrap ? "Create Admin & Continue" : "Sign In"}</button>
      </div>
    </form>
  </div>`;
}

function render(): void {
  const root = document.getElementById("app")!;
  const firingCount = state.alerts.filter((a) => a.state === "firing").length;
  const needGate =
    state.auth !== null &&
    (!state.auth.has_users ||
      (!state.auth.authenticated && !state.auth.allow_anonymous_view) ||
      state.showLoginModal);

  const mainView =
    state.view === "dashboard"
      ? renderDashboard()
      : state.view === "alerts"
        ? renderAlertsView()
        : state.view === "settings"
          ? renderSettingsView()
          : state.view === "users"
            ? renderUsersView()
            : renderAgentsView();

  const user = state.auth?.user;

  root.innerHTML = `
    <div class="app-shell">
      <aside class="sidebar">
        <div class="logo-mark" title="Seebeck">
          <svg width="26" height="26" viewBox="0 0 32 32" fill="none">
            <circle cx="16" cy="16" r="14" fill="url(#sb)" opacity="0.22"/>
            <path d="M16 5c-2.5 3.6-6.5 6-6.5 11.5 0 4.2 3 7.5 6.8 8.3-1.1-1.2-1.6-2.8-1.2-4.5.5-2 2.2-3.2 3-5 1.3 1.5 2.7 3.5 2.2 6.2-.3 1.6-1.1 2.9-2.2 3.6 3.9-.7 7.1-4.3 7.1-8.8 0-4.9-3.4-7.9-5.8-9.9-.2 2-1.5 3.5-2.4 4.2.4-2-.1-3.8-1-5.6z" fill="url(#sb)"/>
            <defs><linearGradient id="sb" x1="6" y1="5" x2="26" y2="27" gradientUnits="userSpaceOnUse"><stop stop-color="#FFB357"/><stop offset="1" stop-color="#F05A28"/></linearGradient></defs>
          </svg>
        </div>
        <button class="rail-btn ${state.view === "dashboard" ? "active" : ""}" data-view="dashboard" title="Fleet Dashboard">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>
        </button>
        <button class="rail-btn ${state.view === "alerts" ? "active" : ""}" data-view="alerts" title="Alerts & Silences">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/></svg>
          ${firingCount > 0 ? `<span class="rail-badge">${firingCount}</span>` : ""}
        </button>
        <button class="rail-btn ${state.view === "settings" ? "active" : ""}" data-view="settings" title="Settings (Alarms, Telegram, Nodes)">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>
        </button>
        <button class="rail-btn ${state.view === "users" ? "active" : ""}" data-view="users" title="Users & Permissions">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>
        </button>
        <button class="rail-btn ${state.view === "agents" ? "active" : ""}" data-view="agents" title="AI Agent CLI / MCP / API" style="margin-top:auto;">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>
        </button>
      </aside>

      <div class="main">
        <header class="topbar">
          <div class="breadcrumbs">
            <strong>Seebeck</strong>
            <span>/</span>
            <span>${esc(state.view.charAt(0).toUpperCase() + state.view.slice(1))}</span>
            <span class="tag-pill ro">Nodes: HTTP GET Only</span>
          </div>
          <div class="topbar-right">
            <select id="windowSel" class="ctrl">
              ${["15m", "1h", "6h", "24h", "7d"].map((w) => `<option value="${w}" ${state.window === w ? "selected" : ""}>Last ${w}</option>`).join("")}
            </select>
            <select id="refreshSel" class="ctrl">
              <option value="5" ${state.refreshSec === 5 ? "selected" : ""}>↻ 5s</option>
              <option value="10" ${state.refreshSec === 10 ? "selected" : ""}>↻ 10s</option>
              <option value="30" ${state.refreshSec === 30 ? "selected" : ""}>↻ 30s</option>
              <option value="0" ${state.refreshSec === 0 ? "selected" : ""}>Paused</option>
            </select>
            <button class="btn" id="refreshNowBtn">Refresh</button>
            ${
              user
                ? `<span class="tag-pill">${esc(user.username)} (${esc(user.role)})</span><button class="btn" id="logoutBtn">Sign Out</button>`
                : `<button class="btn primary" id="openLoginBtn">Sign In</button>`
            }
          </div>
        </header>
        ${mainView}
      </div>
    </div>
    ${needGate ? renderAuthGate() : ""}
    ${state.toast ? `<div class="toast ${state.toast.err ? "err" : ""}">${esc(state.toast.msg)}</div>` : ""}
  `;

  bindEvents();
}

function bindEvents(): void {
  document.querySelectorAll<HTMLButtonElement>(".rail-btn").forEach((b) => {
    b.onclick = () => {
      state.view = b.dataset.view as ViewId;
      resetAutoRefresh();
      render();
    };
  });

  const winSel = document.getElementById("windowSel") as HTMLSelectElement | null;
  if (winSel) {
    winSel.onchange = async () => {
      state.window = winSel.value;
      await loadCharts();
      render();
    };
  }

  const refSel = document.getElementById("refreshSel") as HTMLSelectElement | null;
  if (refSel) {
    refSel.onchange = () => {
      state.refreshSec = Number(refSel.value);
      resetAutoRefresh();
    };
  }

  document.getElementById("refreshNowBtn")?.addEventListener("click", () => void loadAll());
  document.getElementById("openLoginBtn")?.addEventListener("click", () => {
    state.showLoginModal = true;
    render();
  });
  document.getElementById("cancelLoginBtn")?.addEventListener("click", () => {
    state.showLoginModal = false;
    render();
  });
  document.getElementById("logoutBtn")?.addEventListener("click", async () => {
    await api.logout();
    state.showLoginModal = false;
    notify("Signed out");
    await loadAll();
  });

  // Bootstrap / Login forms
  document.getElementById("bootstrapForm")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const u = (document.getElementById("authUser") as HTMLInputElement).value;
    const p = (document.getElementById("authPass") as HTMLInputElement).value;
    try {
      await api.bootstrap(u, p);
      state.showLoginModal = false;
      notify("Initial admin account created");
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  document.getElementById("loginForm")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const u = (document.getElementById("authUser") as HTMLInputElement).value;
    const p = (document.getElementById("authPass") as HTMLInputElement).value;
    try {
      await api.login(u, p);
      state.showLoginModal = false;
      notify(`Signed in as ${u}`);
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  // Dashboard filters
  const hostSel = document.getElementById("hostSel") as HTMLSelectElement | null;
  if (hostSel) {
    hostSel.onchange = async () => {
      state.hostFilter = hostSel.value;
      await loadCharts();
      render();
    };
  }
  const vendorSel = document.getElementById("vendorSel") as HTMLSelectElement | null;
  if (vendorSel) {
    vendorSel.onchange = () => {
      state.vendorFilter = vendorSel.value;
      render();
    };
  }
  document.getElementById("clearFiltersBtn")?.addEventListener("click", async () => {
    state.hostFilter = "all";
    state.vendorFilter = "all";
    await loadCharts();
    render();
  });
  document.getElementById("gotoAlertsBtn")?.addEventListener("click", () => {
    state.view = "alerts";
    render();
  });
  document.querySelectorAll<HTMLTableRowElement>("tr.clickable").forEach((tr) => {
    tr.onclick = async () => {
      const h = tr.dataset.host!;
      state.hostFilter = state.hostFilter === h ? "all" : h;
      await loadCharts();
      render();
    };
  });
  document.querySelectorAll<HTMLButtonElement>(".quick-silence-btn").forEach((btn) => {
    btn.onclick = async (e) => {
      e.stopPropagation();
      try {
        await api.createSilence({
          host: btn.dataset.host,
          reason: "Quick mute from dashboard",
          duration_minutes: 60,
        });
        notify(`Muted ${btn.dataset.host} for 60 minutes`);
        await loadAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), true);
      }
    };
  });

  // Silences form
  document.getElementById("silenceForm")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const host = (document.getElementById("silHost") as HTMLInputElement).value.trim();
    const mins = Number((document.getElementById("silMins") as HTMLInputElement).value);
    const reason = (document.getElementById("silReason") as HTMLInputElement).value.trim();
    try {
      await api.createSilence({ host: host || undefined, reason, duration_minutes: mins });
      notify("Silence added");
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });
  document.querySelectorAll<HTMLButtonElement>(".del-silence-btn").forEach((b) => {
    b.onclick = async () => {
      try {
        await api.deleteSilence(Number(b.dataset.id));
        notify("Silence removed");
        await loadAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), true);
      }
    };
  });

  // Settings tabs
  document.querySelectorAll<HTMLButtonElement>(".tab-btn").forEach((b) => {
    b.onclick = () => {
      state.settingsTab = b.dataset.tab as SettingsTab;
      render();
    };
  });

  // Nodes settings
  document.getElementById("probeNodeBtn")?.addEventListener("click", async () => {
    const url = (document.getElementById("nodeUrl") as HTMLInputElement).value.trim();
    const out = document.getElementById("probeOutput")!;
    if (!url) return;
    out.textContent = "Probing node over HTTP GET...";
    try {
      const res = await api.probeNode(url);
      out.style.color = "var(--green)";
      out.textContent = `✓ Reachable in ${res.latency_ms}ms — ${res.snapshot.hostname} | ${res.snapshot.cpu.model} | ${res.snapshot.gpus.length} GPU(s)`;
      const nameInput = document.getElementById("nodeName") as HTMLInputElement;
      if (!nameInput.value.trim()) nameInput.value = res.snapshot.hostname;
    } catch (err) {
      out.style.color = "var(--red)";
      out.textContent = `✗ ${err instanceof Error ? err.message : String(err)}`;
    }
  });

  document.getElementById("addNodeForm")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = (document.getElementById("nodeName") as HTMLInputElement).value.trim();
    const url = (document.getElementById("nodeUrl") as HTMLInputElement).value.trim();
    try {
      await api.addNode({ name, url, enabled: true });
      notify(`Saved node ${name}`);
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  document.querySelectorAll<HTMLButtonElement>(".del-node-btn").forEach((b) => {
    b.onclick = async () => {
      try {
        await api.deleteNode(Number(b.dataset.id));
        notify("Node deleted");
        await loadAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), true);
      }
    };
  });

  document.querySelectorAll<HTMLButtonElement>(".reset-base-btn").forEach((b) => {
    b.onclick = async () => {
      try {
        await api.resetBaseline(Number(b.dataset.id));
        notify("Hardware baseline reset");
        await loadAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), true);
      }
    };
  });

  // Telegram settings
  document.getElementById("telegramForm")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const token = (document.getElementById("tgToken") as HTMLInputElement).value.trim();
    const clear = (document.getElementById("tgClearToken") as HTMLInputElement | null)?.checked ?? false;
    try {
      await api.saveTelegram({
        enabled: (document.getElementById("tgEnabled") as HTMLInputElement).checked,
        bot_token: token || undefined,
        clear_bot_token: clear,
        chat_id: (document.getElementById("tgChatId") as HTMLInputElement).value.trim(),
        send_resolved: (document.getElementById("tgResolved") as HTMLInputElement).checked,
        dashboard_url: (document.getElementById("tgDashUrl") as HTMLInputElement).value.trim(),
      });
      notify("Telegram settings saved");
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  document.getElementById("testTelegramBtn")?.addEventListener("click", async () => {
    try {
      const res = await api.testTelegram();
      notify(res.message);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  // Alarms settings
  document.getElementById("alarmsForm")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const num = (id: string) => Number((document.getElementById(id) as HTMLInputElement).value);
    const chk = (id: string) => (document.getElementById(id) as HTMLInputElement).checked;
    const readPair = (p: string) => ({
      enabled: chk(`${p}_en`),
      warn: num(`${p}_warn`),
      crit: num(`${p}_crit`),
      for_sec: num(`${p}_for`),
    });
    const policy: AlarmPolicy = {
      cpu_temp: readPair("cpu_temp"),
      gpu_temp: readPair("gpu_temp"),
      gpu_hotspot_temp: readPair("gpu_hot"),
      cpu_usage_pct: readPair("cpu_use"),
      memory_usage_pct: readPair("mem_use"),
      gpu_usage_high_pct: readPair("gpu_high"),
      gpu_vram_pct: readPair("gpu_vram"),
      gpu_usage_idle_enabled: chk("idle_en"),
      gpu_usage_idle_below_pct: num("idle_pct"),
      gpu_usage_idle_for_sec: num("idle_for"),
      offline_enabled: chk("off_en"),
      offline_after_failures: num("off_fail"),
      offline_after_sec: num("off_sec"),
      sensor_error_enabled: chk("serr_en"),
      sensor_error_for_sec: num("serr_for"),
      hardware_drop_enabled: chk("hwdrop_en"),
      stale_telemetry_enabled: chk("stale_en"),
      stale_after_sec: num("stale_sec"),
      high_latency_ms: num("lat_ms"),
      hysteresis_c: num("hyst_c"),
      hysteresis_pct: num("hyst_pct"),
      renotify_interval_min: num("renotify"),
    };
    try {
      await api.saveAlarms(policy);
      notify("Alarm conditions saved");
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  // Users & Permissions
  document.getElementById("anonViewChk")?.addEventListener("change", async (e) => {
    try {
      await api.saveAccess((e.target as HTMLInputElement).checked);
      notify("LAN anonymous viewing policy updated");
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  document.getElementById("createUserForm")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const username = (document.getElementById("newUsername") as HTMLInputElement).value.trim();
    const password = (document.getElementById("newUserPass") as HTMLInputElement).value;
    const role = (document.getElementById("newUserRole") as HTMLSelectElement).value as "admin" | "viewer";
    try {
      await api.createUser({ username, password, role });
      notify(`Created user '${username}' (${role})`);
      await loadAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), true);
    }
  });

  document.querySelectorAll<HTMLInputElement>(".perm-chk").forEach((el) => {
    el.onchange = async () => {
      const uid = Number(el.dataset.uid);
      const perm = el.dataset.perm as keyof UserPermissions;
      const u = state.users.find((x) => x.id === uid);
      if (!u) return;
      const next: UserPermissions = { ...u.permissions, [perm]: el.checked };
      try {
        await api.updateUser(uid, { permissions: next });
        notify(`Updated permissions for ${u.username}`);
        await loadAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), true);
      }
    };
  });

  document.querySelectorAll<HTMLSelectElement>(".role-sel").forEach((el) => {
    el.onchange = async () => {
      const uid = Number(el.dataset.uid);
      try {
        await api.updateUser(uid, { role: el.value as "admin" | "viewer" });
        notify("Updated user role");
        await loadAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), true);
        render();
      }
    };
  });

  document.querySelectorAll<HTMLButtonElement>(".del-user-btn").forEach((el) => {
    el.onclick = async () => {
      try {
        await api.deleteUser(Number(el.dataset.uid));
        notify("User deleted");
        await loadAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), true);
      }
    };
  });
}

void loadAll().then(resetAutoRefresh);
