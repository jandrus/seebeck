import { api } from "../api";
import { refresh } from "../app";
import { confirmDialog, field } from "../dialog";
import { html, toast, type Html } from "../dom";
import { count, dateTime, duration, KIND_LABELS, RESOLUTION_LABELS } from "../format";
import type { AlertConditionKind, AlertEvent } from "../protocol.gen";
import { hostLink, lasting, muteButton, notKnown } from "../readings";
import { can, state } from "../state";
import type { View } from "../view";

function severityPill(severity: AlertEvent["severity"]): Html {
  return severity === "critical"
    ? html`<span class="pill crit">Critical</span>`
    : html`<span class="pill warn">Warning</span>`;
}

function firing(): Html {
  if (!state.summary) return notKnown();
  const alarms = state.summary.anomalies;
  if (alarms.length === 0) return html`<div class="empty-state">No active alerts.</div>`;
  return html`<table class="cards">
    <thead><tr><th>Severity</th><th>Host</th><th>Condition</th><th>Message</th><th>Since</th>${can("manage_silences") && html`<th></th>`}</tr></thead>
    <tbody>
      ${alarms.map(
        (a) => html`<tr class="${a.severity} ${a.silenced && "old"} opens">
          <td class="head">${severityPill(a.severity)}
            ${a.silenced && html`<span class="pill muted">Muted</span>`}
            ${a.no_data && html`<span class="pill muted">No current reading</span>`}</td>
          <td class="lead">${hostLink(a.host, `firing-${a.kind}-${a.device_id ?? ""}`)}</td>
          <td class="next">${KIND_LABELS[a.kind]}</td>
          <td class="wrap full">${a.message}</td>
          <td class="note full">${dateTime(a.since)} <br class="no-phone">${lasting(a)}</td>
          ${can("manage_silences") && html`<td class="full">${muteButton(a)}</td>`}
        </tr>`
      )}
    </tbody>
  </table>`;
}

function silences(): Html {
  if (!state.summary) return notKnown();
  if (state.silences.length === 0) return html`<div class="empty-state">Nothing is muted.</div>`;
  return html`<table class="cards">
    <thead><tr><th>Host</th><th>Condition</th><th>Reason</th><th>Created by</th><th>Ends</th><th></th></tr></thead>
    <tbody>
      ${state.silences.map(
        (s) => html`<tr>
          <td class="lead"><strong>${s.host ?? "All hosts"}</strong></td>
          <td class="next">${s.kind ? KIND_LABELS[s.kind] : "Every condition"}</td>
          <td class="wrap full">${s.reason}</td>
          <td data-label="Created by">${s.created_by || "–"}</td>
          <td data-label="Ends">${dateTime(s.ends_at)}</td>
          <td class="full">${can("manage_silences") && html`<button class="btn small" data-action="endSilence" data-id="${s.id}" data-key="silence-${s.id}">End now</button>`}</td>
        </tr>`
      )}
    </tbody>
  </table>`;
}

function history(): Html {
  if (!state.alerts) return notKnown();
  return pastAlerts(state.alerts.filter((a) => a.state === "resolved"));
}

/** Alerts that have ended. The page of a host leaves its name out. */
export function pastAlerts(past: AlertEvent[]): Html {
  if (past.length === 0) return html`<div class="empty-state">No past alerts.</div>`;
  const everyHost = state.host === null;
  return html`<table class="cards">
    <thead><tr><th>Severity</th>${everyHost && html`<th>Host</th>`}<th>Condition</th><th>Message</th><th>Started</th><th>Lasted</th><th>Ended because</th></tr></thead>
    <tbody>
      ${past.map((a) => {
        const lasted = a.resolved_at && (Date.parse(a.resolved_at) - Date.parse(a.started_at)) / 1000;
        return html`<tr class="${everyHost && "opens"}">
          <td class="head">${severityPill(a.severity)}</td>
          ${everyHost && html`<td class="lead">${hostLink(a.host, `past-${a.id}`)}</td>`}
          <td class="${everyHost ? "next" : "lead"}">${KIND_LABELS[a.kind]}</td>
          <td class="wrap full">${a.message}</td>
          <td class="note" data-label="Started">${dateTime(a.started_at)}</td>
          <td class="note" data-label="Lasted">${typeof lasted === "number" && duration(lasted)}</td>
          <td class="note" data-label="Ended because">${a.resolution && RESOLUTION_LABELS[a.resolution]}</td>
        </tr>`;
      })}
    </tbody>
  </table>`;
}

function silenceForm(): Html {
  const hosts = state.summary?.hosts ?? [];
  return html`<form class="form-section" data-form="silence">
    <div class="inline-row">
      <div class="field"><label for="silHost">Host</label>
        <select id="silHost" name="host"><option value="">All hosts</option>
          ${hosts.map((h) => html`<option>${h.host}</option>`)}</select></div>
      <div class="field"><label for="silKind">Condition</label>
        <select id="silKind" name="kind"><option value="">Every condition</option>
          ${Object.entries(KIND_LABELS).map(([kind, label]) => html`<option value="${kind}">${label}</option>`)}</select></div>
      <div class="field"><label for="silMinutes">Minutes</label>
        <input id="silMinutes" name="minutes" type="number" value="60" min="1" max="43200" required /></div>
      <div class="field grow"><label for="silReason">Reason</label>
        <input id="silReason" name="reason" type="text" placeholder="Driver update" required /></div>
      <button class="btn primary bottom" type="submit">Mute</button>
    </div>
  </form>`;
}

export const alerts: View = {
  title: "Alerts",
  showsFleet: true,
  frame: () => html`<div class="content">
    <section class="panel">
      <div class="panel-header"><h2 class="panel-title">Active alerts</h2></div>
      <div class="table-wrap" data-live="firing"></div>
    </section>
    <section class="panel">
      <div class="panel-header"><h2 class="panel-title">Muted</h2>
        <span class="panel-sub">Muted alerts are recorded but not sent.</span></div>
      ${can("manage_silences") && silenceForm()}
      <div class="table-wrap" data-live="silences"></div>
    </section>
    <section class="panel">
      <div class="panel-header"><h2 class="panel-title">Past alerts</h2></div>
      <div class="table-wrap" data-live="history"></div>
    </section>
  </div>`,
  live: { firing, silences, history },
  load: async () => {
    state.alerts = await api.alerts();
  },
  actions: {
    endSilence: async (el) => {
      await api.deleteSilence(Number(el.dataset.id));
      toast("No longer muted");
      await refresh();
    },
  },
  forms: {
    silence: async (form) => {
      const minutes = Number(field(form, "minutes"));
      const time = count(minutes, "minute");
      const hosts = state.summary?.hosts.length ?? 0;
      if (!field(form, "host") && !field(form, "kind")) {
        const sure = await confirmDialog(
          `Mute every alert of all ${count(hosts, "host")}?`,
          `Nothing is sent for ${time}, not even when a host goes offline.`,
          "Mute everything"
        );
        if (!sure) return;
      }
      await api.createSilence({
        host: field(form, "host") || null,
        kind: (field(form, "kind") || null) as AlertConditionKind | null,
        reason: field(form, "reason").trim(),
        duration_minutes: minutes,
      });
      form.reset();
      toast(`Muted for ${time}`);
      await refresh();
    },
  },
};
