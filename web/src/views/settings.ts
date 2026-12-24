import { api } from "../api";
import { redrawView, refresh } from "../app";
import { confirmDialog, field, isChecked, mayLeave, openDialog } from "../dialog";
import { byId, flag, html, toast, type Html } from "../dom";
import { count, statusPill } from "../format";
import { addHost, hostFields } from "../hosts";
import {
  changedFields,
  editOverride,
  editPolicy,
  GROUPS,
  LEVEL_RULES,
  OTHER_RULES,
  policyDifferences,
  readPolicy,
} from "../policy";
import type { AlarmPolicy, EmailEncryption, NodeConfigEntry, NodeConfigUpsert } from "../protocol.gen";
import { hostLink } from "../readings";
import { can, state } from "../state";
import type { View } from "../view";

type SettingsTab = "alarms" | "telegram" | "email" | "nodes";

const TABS: { id: SettingsTab; label: string; permission: Parameters<typeof can>[0] }[] = [
  { id: "alarms", label: "Alert limits", permission: "manage_alarms" },
  { id: "telegram", label: "Telegram", permission: "manage_telegram" },
  { id: "email", label: "Email", permission: "manage_telegram" },
  { id: "nodes", label: "Hosts", permission: "manage_nodes" },
];

let tab: SettingsTab = "alarms";
/** The host whose alarms are being edited, or null for the whole fleet. */
let alarmHost: string | null = null;
/** The limits as the form on the page showed them, to tell what was edited. */
let shownPolicy: AlarmPolicy | null = null;

// ---- Alarms --------------------------------------------------------------

function alarmsForm(): Html {
  const fleet = state.settings.alarms;
  if (!fleet) return html`<div class="empty-state">Loading…</div>`;
  const override = state.settings.host_overrides?.find((o) => o.host === alarmHost);
  const policy = override?.effective ?? fleet;
  shownPolicy = policy;
  const changed = new Set(override ? changedFields(override.overrides) : []);
  const customised = new Set(state.settings.host_overrides?.map((o) => o.host));
  // An account that may not view the dashboard still needs the names it may edit.
  const hosts =
    state.summary?.hosts.map((h) => h.host) ?? state.settings.nodes?.map((n) => n.name) ?? [...customised];

  const input = (name: string, label: string, value: number, decimals: boolean) => html`
    <div class="field grow ${changed.has(name) && "changed"}">
      <label for="f-${name}">${label}</label>
      <input type="number" id="f-${name}" name="${name}" value="${value}" step="${decimals ? "any" : "1"}" min="0" required />
    </div>`;
  const toggle = (name: string, title: string, on: boolean) => html`
    <label class="check-label ${changed.has(name) && "changed"}"><input type="checkbox" name="${name}" aria-label="On: ${title}"${flag("checked", on)} /> On</label>`;

  return html`<form class="form-section" data-form="alarms" data-unsaved="Alert limits">
    <div class="inline-row">
      <div class="field"><label for="alarmHost">Limits for</label>
        <select id="alarmHost" data-change="alarmHost">
          <option value="">All hosts</option>
          ${hosts.map((host) => html`<option value="${host}"${flag("selected", host === alarmHost)}>${host}${customised.has(host) && " (own limits)"}</option>`)}
        </select></div>
      <p class="panel-sub grow">${
        alarmHost === null
          ? "These limits apply to every host, except where a host has its own."
          : "Only the values you change here are kept for this host, marked with a dot. The rest follow the limits for all hosts."
      }</p>
      ${override && html`<button type="button" class="btn" data-action="followFleet">Remove own limits</button>`}
    </div>
    ${(Object.keys(GROUPS) as (keyof typeof GROUPS)[]).map((group) => html`
      <h3 class="part-title">${GROUPS[group]}</h3>
      <div class="form-grid">
        ${LEVEL_RULES.filter((r) => r.group === group).map(({ key, title, unit, note, fields = [] }) => {
          const pair = policy[key];
          return html`<div class="card-box rule">
            <h4><span>${title}</span>${toggle(`${key}.enabled`, title, pair.enabled)}</h4>
            <div class="inline-row">
              ${input(`${key}.warn`, `Warning (${unit})`, pair.warn, true)}
              ${input(`${key}.crit`, `Critical (${unit})`, pair.crit, true)}
              ${input(`${key}.for_sec`, "For (s)", pair.for_sec, false)}
            </div>
            ${note && html`<p class="panel-sub">${note}</p>`}
            ${fields.length > 0 && html`<div class="inline-row">
              ${fields.map((f) => input(f.key, f.label, policy[f.key], !!f.decimals))}
            </div>`}
          </div>`;
        })}
        ${OTHER_RULES.filter((r) => r.group === group).map(
          ({ title, enabled, note, fields }) => html`<div class="card-box rule">
            <h4><span>${title}</span>${enabled && toggle(enabled, title, policy[enabled])}</h4>
            ${note && html`<p class="panel-sub">${note}</p>`}
            ${fields.length > 0 && html`<div class="inline-row">
              ${fields.map(({ key, label, decimals }) => input(key, label, policy[key], !!decimals))}
            </div>`}
          </div>`
        )}
      </div>`)}
    <div class="save-bar">
      <button class="btn primary" type="submit">${alarmHost === null ? "Save limits" : `Save limits for ${alarmHost}`}</button>
      <button class="btn unsaved" type="reset">Discard</button>
      <span class="unsaved c-amber">Unsaved changes</span>
    </div>
  </form>`;
}

async function saveAlarms(form: HTMLFormElement): Promise<void> {
  if (!shownPolicy) return;
  // Somebody else may have changed other limits since this form was drawn, so only
  // what was edited here is applied to the limits as they are now.
  const edits = policyDifferences(shownPolicy, readPolicy(form));
  const { alarms: fleet, host_overrides } = await api.settings();
  if (!fleet) throw new Error("You may no longer change the alert limits");
  if (alarmHost === null) {
    await api.saveAlarms(editPolicy(fleet, edits));
    toast("Limits saved");
  } else {
    const own = host_overrides?.find((o) => o.host === alarmHost)?.overrides ?? {};
    const overrides = editOverride(own, fleet, edits);
    const n = changedFields(overrides).length;
    if (n === 0) await api.deleteHostAlarms(alarmHost);
    else await api.saveHostAlarms(alarmHost, overrides);
    toast(n === 0 ? `${alarmHost} follows the limits for all hosts` : `${alarmHost} has ${count(n, "own limit")}`);
  }
  await refresh();
  redrawView();
}

/** Telegram and email store one address together. */
const ADDRESS_NOTE = html`<p class="panel-sub">Your phone must be able to open the address of this dashboard, so 127.0.0.1 does not work there.
  Telegram and email use the same one.</p>`;

// ---- Telegram ------------------------------------------------------------

function telegramForm(): Html {
  const t = state.settings.telegram;
  if (!t) return html`<div class="empty-state">Loading…</div>`;
  return html`<form class="form-section" data-form="telegram" data-unsaved="Telegram settings">
    <div class="card-box">
      <h4><span>Telegram</span>
        <label class="check-label"><input type="checkbox" name="enabled"${flag("checked", t.enabled)} /> Send alerts</label></h4>
      <div class="form-grid">
        <div class="field"><label for="tgToken">Bot token from @BotFather</label>
          <input type="password" id="tgToken" name="token" autocomplete="off"
            placeholder="${t.token_configured ? `Stored (${t.token_hint}). Leave empty to keep it.` : "123456789:AAH…"}" /></div>
        <div class="field"><label for="tgChat">Chat or group ID</label>
          <input type="text" id="tgChat" name="chat" value="${t.chat_id}" placeholder="-1001234567890" /></div>
        <div class="field"><label for="tgUrl">Address of this dashboard, for links in messages</label>
          <input type="url" id="tgUrl" name="url" value="${t.dashboard_url}" placeholder="${location.origin}" /></div>
      </div>
      <p class="panel-sub">While this is on, the bot also answers <code>/status</code>, <code>/alerts</code>, <code>/nodes</code> and <code>/host</code>
        to everyone in this chat. They only read.</p>
      ${ADDRESS_NOTE}
      <div class="inline-row">
        <label class="check-label"><input type="checkbox" name="resolved"${flag("checked", t.send_resolved)} /> Also send when an alert ends</label>
        ${t.token_configured && html`<label class="check-label"><input type="checkbox" name="clear" /> Remove the stored token</label>`}
      </div>
      <div class="inline-row">
        <button class="btn primary" type="submit">Save</button>
        <button class="btn" type="button" data-action="testTelegram">Save and send a test</button>
      </div>
    </div>
  </form>`;
}

async function saveTelegram(form: HTMLFormElement): Promise<void> {
  await api.saveTelegram({
    enabled: isChecked(form, "enabled"),
    bot_token: field(form, "token").trim() || null,
    clear_bot_token: isChecked(form, "clear"),
    chat_id: field(form, "chat").trim(),
    send_resolved: isChecked(form, "resolved"),
    dashboard_url: field(form, "url").trim(),
  });
  await refresh();
  redrawView();
}

// ---- Email ---------------------------------------------------------------

const ENCRYPTION: { id: EmailEncryption; label: string; port: number }[] = [
  { id: "starttls", label: "STARTTLS", port: 587 },
  { id: "tls", label: "TLS", port: 465 },
  { id: "none", label: "None", port: 25 },
];

function emailForm(): Html {
  const e = state.settings.email;
  if (!e) return html`<div class="empty-state">Loading…</div>`;
  return html`<form class="form-section" data-form="email" data-unsaved="Email settings">
    <div class="card-box">
      <h4><span>Email through your own mailbox</span>
        <label class="check-label"><input type="checkbox" name="enabled"${flag("checked", e.enabled)} /> Send alerts</label></h4>
      <div class="form-grid">
        <div class="field"><label for="emHost">Mail server (SMTP)</label>
          <input type="text" id="emHost" name="host" value="${e.host}" placeholder="smtp.gmail.com" /></div>
        <div class="inline-row">
          <div class="field grow"><label for="emEncryption">Encryption</label>
            <select id="emEncryption" name="encryption" data-change="emailEncryption">
              ${ENCRYPTION.map(({ id, label }) => html`<option value="${id}"${flag("selected", id === e.encryption)}>${label}</option>`)}
            </select></div>
          <div class="field grow"><label for="emPort">Port</label>
            <input type="number" id="emPort" name="port" value="${e.port}" min="1" max="65535" required /></div>
        </div>
        <div class="field"><label for="emUser">Username, usually your email address</label>
          <input type="text" id="emUser" name="username" value="${e.username}" autocomplete="off" placeholder="you@gmail.com" /></div>
        <div class="field"><label for="emPassword">Password</label>
          <input type="password" id="emPassword" name="password" autocomplete="new-password"
            placeholder="${e.password_configured && "Stored. Leave empty to keep it."}" /></div>
        <div class="field"><label for="emTo">Send to, separated by commas</label>
          <input type="text" id="emTo" name="to" value="${e.to.join(", ")}" placeholder="you@gmail.com" /></div>
        <div class="field"><label for="emFrom">Sender address, if it is not the username</label>
          <input type="text" id="emFrom" name="from" value="${e.from}" /></div>
        <div class="field"><label for="emUrl">Address of this dashboard, for links in messages</label>
          <input type="url" id="emUrl" name="url" value="${e.dashboard_url}" placeholder="${location.origin}" /></div>
      </div>
      <p class="panel-sub">Gmail and many others need an app password here instead of your normal one.
        Microsoft 365 is ending password sign-in, so it may refuse.</p>
      ${ADDRESS_NOTE}
      <div class="inline-row">
        <label class="check-label"><input type="checkbox" name="resolved"${flag("checked", e.send_resolved)} /> Also send when an alert ends</label>
        ${e.password_configured && html`<label class="check-label"><input type="checkbox" name="clear" /> Remove the stored password</label>`}
      </div>
      <div class="inline-row">
        <button class="btn primary" type="submit">Save</button>
        <button class="btn" type="button" data-action="testEmail">Save and send a test</button>
      </div>
    </div>
  </form>`;
}

async function saveEmail(form: HTMLFormElement): Promise<void> {
  await api.saveEmail({
    enabled: isChecked(form, "enabled"),
    host: field(form, "host").trim(),
    port: Number(field(form, "port")),
    encryption: field(form, "encryption") as EmailEncryption,
    username: field(form, "username").trim(),
    password: field(form, "password") || null,
    clear_password: isChecked(form, "clear"),
    from: field(form, "from").trim(),
    to: field(form, "to").split(",").map((a) => a.trim()).filter(Boolean),
    send_resolved: isChecked(form, "resolved"),
    dashboard_url: field(form, "url").trim(),
  });
  await refresh();
  redrawView();
}

// ---- Hosts ---------------------------------------------------------------

function nodesTab(): Html {
  return html`<div class="form-section">
    <form class="card-box" data-form="addNode">
      <h4><span>Add a host running <code>seebeck-node</code></span></h4>
      <div class="inline-row">
        ${hostFields()}
        <button type="button" class="btn bottom" data-action="probe">Test</button>
        <button type="submit" class="btn primary bottom">Add</button>
      </div>
      <p class="panel-sub" id="probeOutput" role="status"></p>
    </form>
  </div>
  <div class="table-wrap" data-live="nodes"></div>`;
}

function nodeTable(): Html {
  const nodes = state.settings.nodes;
  if (!nodes) return html`<div class="empty-state">Sign in to see the hosts.</div>`;
  if (nodes.length === 0) return html`<div class="empty-state">No hosts yet.</div>`;
  const status = new Map(state.summary?.hosts.map((h) => [h.id, h.status]));
  const tags = nodes.some((n) => n.tags.length > 0);
  return html`<table class="cards">
    <thead><tr><th>Name</th><th>Address</th><th>Status</th><th>Polled every</th>${tags && html`<th>Tags</th>`}<th></th></tr></thead>
    <tbody>
      ${nodes.map((n) => {
        const now = status.get(n.id);
        const button = (action: string, label: string, kind = "", title = label) =>
          html`<button class="btn small ${kind}" data-action="${action}" data-id="${n.id}" data-key="${action}-${n.id}" title="${title}">${label}</button>`;
        return html`<tr>
          <td class="lead">${now ? hostLink(n.name, "node") : html`<strong>${n.name}</strong>`}</td>
          <td class="full"><code>${n.url}</code></td>
          <td class="head">${now && statusPill(now)}</td>
          <td data-label="Polled every">${n.poll_interval_sec ? `${n.poll_interval_sec} s` : "default"}</td>
          ${tags && html`<td data-label="Tags">${n.tags.join(", ") || "–"}</td>`}
          <td class="full"><div class="inline-row">
            ${button("editNode", "Edit")}
            ${button("toggleNode", n.enabled ? "Disable" : "Enable")}
            ${button("acceptHardware", "Accept hardware", "", "No longer report hardware and disks that are missing now")}
            ${button("deleteNode", "Delete", "danger")}
          </div></td>
        </tr>`;
      })}
    </tbody>
  </table>`;
}

function nodeOf(el: HTMLElement): NodeConfigEntry {
  const node = state.settings.nodes?.find((n) => n.id === Number(el.dataset.id));
  if (!node) throw new Error("This host no longer exists");
  return node;
}

function asUpsert(node: NodeConfigEntry): Required<NodeConfigUpsert> {
  const { name, url, enabled, tags, poll_interval_sec = null } = node;
  return { name, url, enabled, tags, poll_interval_sec };
}

async function editNode(node: NodeConfigEntry): Promise<void> {
  const saved = await openDialog({
    title: `Edit ${node.name}`,
    submit: "Save",
    body: html`
      <div class="field"><label for="eName">Name</label><input type="text" id="eName" name="name" value="${node.name}" required /></div>
      <div class="field"><label for="eUrl">Address</label><input type="url" id="eUrl" name="url" value="${node.url}" required /></div>
      <div class="field"><label for="eEvery">Poll every (seconds, empty for the default)</label>
        <input type="number" id="eEvery" name="every" min="1" value="${node.poll_interval_sec}" /></div>
      <div class="field"><label for="eTags">Tags, separated by commas</label><input type="text" id="eTags" name="tags" value="${node.tags.join(", ")}" /></div>
      <label class="check-label"><input type="checkbox" name="enabled"${flag("checked", node.enabled)} /> Poll this host and raise alerts</label>`,
    onSubmit: async (form) => {
      await api.updateNode(node.id, {
        name: field(form, "name").trim(),
        url: field(form, "url").trim(),
        poll_interval_sec: Number(field(form, "every")) || null,
        tags: field(form, "tags").split(",").map((t) => t.trim()).filter(Boolean),
        enabled: isChecked(form, "enabled"),
      });
    },
  });
  if (saved) toast("Host saved");
  await refresh();
}

// ---- View ----------------------------------------------------------------

const allowedTabs = () => TABS.filter((t) => can(t.permission));

/** Whether there is anything on this page for the account. */
export const maySetUp = (): boolean => allowedTabs().length > 0;

function currentTab(): SettingsTab | undefined {
  const allowed = allowedTabs();
  return (allowed.find((t) => t.id === tab) ?? allowed[0])?.id;
}

export const settings: View = {
  title: "Settings",
  frame: () => {
    const current = currentTab();
    if (!current) {
      return html`<div class="content"><div class="panel"><div class="empty-state">
        ${state.auth?.user ? "Your account may not change any settings. An administrator can allow it." : "Sign in to change settings."}
      </div></div></div>`;
    }
    const body = { alarms: alarmsForm, telegram: telegramForm, email: emailForm, nodes: nodesTab }[current];
    return html`<div class="content"><section class="panel">
      <div class="tabs">
        ${allowedTabs().map((t) => html`<button class="tab-btn ${t.id === current && "active"}" data-action="tab" data-tab="${t.id}">${t.label}</button>`)}
      </div>
      ${body()}
    </section></div>`;
  },
  live: { nodes: nodeTable },
  actions: {
    tab: async (el) => {
      if (!(await mayLeave())) return;
      tab = el.dataset.tab as SettingsTab;
      await refresh();
      redrawView();
    },
    alarmHost: async (el) => {
      const select = el as HTMLSelectElement;
      const chosen = select.value || null;
      if (await mayLeave()) {
        alarmHost = chosen;
        redrawView();
      } else select.value = alarmHost ?? "";
    },
    followFleet: async () => {
      if (alarmHost === null || !(await mayLeave())) return;
      await api.deleteHostAlarms(alarmHost);
      toast(`${alarmHost} follows the limits for all hosts`);
      await refresh();
      redrawView();
    },
    testTelegram: async (el) => {
      const form = el.closest("form")!;
      if (!form.reportValidity()) return;
      await saveTelegram(form);
      toast((await api.testTelegram()).message);
    },
    testEmail: async (el) => {
      const form = el.closest("form")!;
      if (!form.reportValidity()) return;
      await saveEmail(form);
      toast((await api.testEmail()).message);
    },
    emailEncryption: (el) => {
      const port = el.closest("form")!.elements.namedItem("port") as HTMLInputElement;
      const usual = ENCRYPTION.find((e) => e.id === (el as HTMLSelectElement).value);
      // A port somebody chose on purpose stays.
      if (usual && ENCRYPTION.some((e) => e.port === Number(port.value))) port.value = String(usual.port);
    },
    editNode: (el) => editNode(nodeOf(el)),
    toggleNode: async (el) => {
      const node = nodeOf(el);
      await api.updateNode(node.id, { ...asUpsert(node), enabled: !node.enabled });
      toast(node.enabled ? `${node.name} is no longer polled` : `${node.name} is polled again`);
      await refresh();
    },
    acceptHardware: async (el) => {
      const node = nodeOf(el);
      const ok = await confirmDialog(
        `Accept the hardware ${node.name} has now?`,
        "Hardware and disks that are missing now will no longer be reported as missing.",
        "Accept"
      );
      if (!ok) return;
      await api.resetBaseline(node.id);
      toast(`The hardware of ${node.name} is accepted`);
      await refresh();
    },
    deleteNode: async (el) => {
      const node = nodeOf(el);
      const ok = await confirmDialog(
        `Delete ${node.name}?`,
        "Its history, alerts, muting and own limits are deleted too. To keep them, disable the host instead.",
        "Delete"
      );
      if (!ok) return;
      await api.deleteNode(node.id);
      toast(`${node.name} is deleted`);
      await refresh();
    },
  },
  forms: {
    alarms: saveAlarms,
    telegram: async (form) => {
      await saveTelegram(form);
      toast("Telegram settings saved");
    },
    email: async (form) => {
      await saveEmail(form);
      toast("Email settings saved");
    },
    addNode: async (form) => {
      await addHost(form);
      form.reset();
      byId("probeOutput").textContent = "";
      await refresh();
    },
  },
};
