import { api, MOST_ALERTS } from "../api";
import { refresh } from "../app";
import { confirmDialog, field } from "../dialog";
import { html, toast, type Html } from "../dom";
import { count, dateTime, duration, KIND_LABELS, RESOLUTION_LABELS } from "../format";
import type { AlertConditionKind, AlertEvent, AnomalyItem, SilenceRecord } from "../protocol.gen";
import { hostLink, lasting, muteButton, notKnown, tableId } from "../readings";
import type { Column } from "../sort";
import { headOf, ordered, sortBar, tablePlace, type Table } from "../sort-views";
import { can, state } from "../state";
import type { View } from "../view";

function severityPill(severity: AlertEvent["severity"]): Html {
  return severity === "critical"
    ? html`<span class="pill crit">Critical</span>`
    : html`<span class="pill warn">Warning</span>`;
}

const firingList = (): Table<AnomalyItem> => ({
  id: "firing",
  name: "Active alerts",
  rows: state.summary?.anomalies ?? [],
  keyOf: (a) => `${a.host}/${a.kind}/${a.device_id ?? ""}`,
  columns: [
    { id: "severity", label: "Severity", by: "severity", kind: "badness", value: (a) => (a.silenced ? 0 : 2) + (a.severity === "critical" ? 1 : 0) },
    { id: "host", label: "Host", by: "host", kind: "text", value: (a) => a.host },
    { id: "condition", label: "Condition", by: "condition", kind: "text", value: (a) => KIND_LABELS[a.kind] },
    { id: "message", label: "Message", by: "message", kind: "text", value: (a) => a.message },
    { id: "since", label: "Since", by: "start time", kind: "past", value: (a) => Date.parse(a.since) },
  ],
});

function firing(): Html {
  if (!state.summary) return notKnown();
  const table = firingList();
  if (table.rows.length === 0) return html`<div class="empty-state">No active alerts.</div>`;
  return html`<table class="cards">
    <thead><tr>${table.columns.map((c) => c.id).map(headOf(table))}${can("manage_silences") && html`<th></th>`}</tr></thead>
    <tbody data-table="${table.id}">
      ${ordered(table).map(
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

const silenceList = (): Table<SilenceRecord> => ({
  id: "silences",
  name: "Muted alerts",
  rows: state.silences,
  keyOf: (s) => String(s.id),
  columns: [
    { id: "ends", label: "Ends", by: "end time", kind: "future", value: (s) => Date.parse(s.ends_at) },
    { id: "host", label: "Host", by: "host", kind: "text", value: (s) => s.host ?? "All hosts" },
    { id: "condition", label: "Condition", by: "condition", kind: "text", value: (s) => (s.kind ? KIND_LABELS[s.kind] : "Every condition") },
    { id: "reason", label: "Reason", by: "reason", kind: "text", value: (s) => s.reason },
    { id: "by", label: "Created by", by: "who muted them", kind: "text", value: (s) => s.created_by },
  ],
});

function silences(): Html {
  if (!state.summary) return notKnown();
  const table = silenceList();
  if (state.silences.length === 0) return html`<div class="empty-state">Nothing is muted.</div>`;
  return html`<table class="cards">
    <thead><tr>${["host", "condition", "reason", "by", "ends"].map(headOf(table))}<th></th></tr></thead>
    <tbody data-table="${table.id}">
      ${ordered(table).map(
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

const pastHere = (): AlertEvent[] => (state.alerts ?? []).filter((a) => a.state === "resolved");

function history(): Html {
  if (!state.alerts) return notKnown();
  return pastAlerts(pastHere(), state.alerts.length >= MOST_ALERTS);
}

const lasted = (a: AlertEvent): number | null => (a.resolved_at ? (Date.parse(a.resolved_at) - Date.parse(a.started_at)) / 1000 : null);

export const pastList = (past: AlertEvent[]): Table<AlertEvent> => ({
  id: tableId("past"),
  name: "Past alerts",
  rows: past,
  keyOf: (a) => String(a.id),
  columns: [
    { id: "ended", label: "Ended", by: "end time", kind: "past", value: (a) => a.resolved_at && Date.parse(a.resolved_at) },
    { id: "severity", label: "Severity", by: "severity", kind: "badness", value: (a) => (a.severity === "critical" ? 1 : 0) },
    ...(state.host === null ? [{ id: "host", label: "Host", by: "host", kind: "text", value: (a) => a.host } satisfies Column<AlertEvent>] : []),
    { id: "condition", label: "Condition", by: "condition", kind: "text", value: (a) => KIND_LABELS[a.kind] },
    { id: "message", label: "Message", by: "message", kind: "text", value: (a) => a.message },
    { id: "started", label: "Started", by: "start time", kind: "past", value: (a) => Date.parse(a.started_at) },
    { id: "lasted", label: "Lasted", by: "duration", kind: "duration", value: lasted },
  ],
});

/** Alerts that have ended. The page of a host leaves its name out. `more` says that older ones were not loaded. */
export function pastAlerts(past: AlertEvent[], more: boolean): Html {
  if (past.length === 0) return html`<div class="empty-state">No past alerts.</div>`;
  const everyHost = state.host === null;
  const table = pastList(past);
  const head = headOf(table);
  return html`<table class="cards">
    <thead><tr>${head("severity")}${everyHost && head("host")}${["condition", "message", "started", "lasted", "ended"].map(head)}</tr></thead>
    <tbody data-table="${table.id}">
      ${ordered(table).map((a) => {
        const sec = lasted(a);
        return html`<tr class="${everyHost && "opens"}">
          <td class="head">${severityPill(a.severity)}</td>
          ${everyHost && html`<td class="lead">${hostLink(a.host, `past-${a.id}`)}</td>`}
          <td class="${everyHost ? "next" : "lead"}">${KIND_LABELS[a.kind]}</td>
          <td class="wrap full">${a.message}</td>
          <td class="note" data-label="Started">${dateTime(a.started_at)}</td>
          <td class="note" data-label="Lasted">${sec !== null && duration(sec)}</td>
          <td class="note" data-label="Ended">${a.resolved_at && dateTime(a.resolved_at)} <br class="no-phone">${a.resolution && RESOLUTION_LABELS[a.resolution]}</td>
        </tr>`;
      })}
    </tbody>
  </table>${more && html`<p class="note table-note">Only the latest alerts are listed and sorted.</p>`}`;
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
      ${tablePlace("firing")}
    </section>
    <section class="panel">
      <div class="panel-header"><h2 class="panel-title">Muted</h2>
        <span class="panel-sub">Muted alerts are recorded but not sent.</span></div>
      ${can("manage_silences") && silenceForm()}
      ${tablePlace("silences")}
    </section>
    <section class="panel">
      <div class="panel-header"><h2 class="panel-title">Past alerts</h2></div>
      ${tablePlace("history")}
    </section>
  </div>`,
  live: {
    firing,
    firingSort: () => sortBar(firingList()),
    silences,
    silencesSort: () => sortBar(silenceList()),
    history,
    historySort: () => sortBar(pastList(pastHere())),
  },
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
