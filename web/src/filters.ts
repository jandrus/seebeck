/** The choices at the top of the dashboard and of the page of a host. */
import { flag, html, type Html } from "./dom";
import { periods } from "./series";
import { state } from "./state";

export const periodChoice = (): Html => html`<div class="var-chip">
  <label for="windowSel">Period</label>
  <select id="windowSel" data-key="window" data-change="window">
    ${periods(state.historyDays).map((w) => html`<option value="${w}"${flag("selected", state.window === w)}>Last ${w}</option>`)}
  </select>
</div>`;

/** Opens the page of a host, or the dashboard for all of them. */
export function hostChoice(): Html {
  const hosts = state.summary?.hosts ?? [];
  const known = state.host === null || hosts.some((h) => h.host === state.host);
  return html`<div class="var-chip">
    <label for="hostSel">Host</label>
    <select id="hostSel" data-key="host" data-change="host">
      <option value="">All${state.summary && ` (${hosts.length})`}</option>
      ${hosts.map((h) => html`<option value="${h.host}"${flag("selected", state.host === h.host)}>${h.host}</option>`)}
      ${!known && html`<option value="${state.host}" selected>${state.host} (unknown)</option>`}
    </select>
  </div>`;
}
