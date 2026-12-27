import { requireAccount } from "./account";
import { addressOf, readAddress } from "./address";
import { api, ApiError } from "./api";
import { mayLeave } from "./dialog";
import { byId, errorText, flag, html, show, type Html } from "./dom";
import { duration } from "./format";
import { SOURCE_URL } from "./source";
import { can, hasAccess, mayView, state, type ViewId } from "./state";
import type { View } from "./view";
import { agents } from "./views/agents";
import { alerts } from "./views/alerts";
import { dashboard } from "./views/dashboard";
import { hostPage } from "./views/host";
import { maySetUp, settings } from "./views/settings";
import { ROLES, usersView } from "./views/users";

export const VIEWS: Record<ViewId, View> = { dashboard, host: hostPage, alerts, settings, users: usersView, agents };

export const currentView = (): View => VIEWS[state.view];

// ---- Address bar ---------------------------------------------------------

/** Opens the page that the address bar names. */
export function followAddress(): void {
  Object.assign(state, readAddress(location.search));
}

async function go(view: ViewId, host: string | null): Promise<void> {
  if (!(await mayLeave())) return;
  Object.assign(state, { view, host });
  history.pushState(null, "", addressOf(view, host));
  redrawView();
  scrollTo(0, 0);
  return refresh();
}

export function showView(view: ViewId): Promise<void> {
  return go(view, null);
}

/** Opens the page of a host, or the dashboard for null. */
export function openHost(host: string | null): Promise<void> {
  return go(host === null ? "dashboard" : "host", host);
}

/** If the page of `from` is open, it is now the page of `to`. The old name opens nothing. */
export function renameOpenHost(from: string, to: string): void {
  if (state.host !== from) return;
  state.host = to;
  // The frame does not contain the name. Kept, it leaves the page where somebody reads.
  drawn.place = placeOf(true);
  history.replaceState(null, "", addressOf(state.view, to));
}

// ---- Drawing -------------------------------------------------------------

/** What the frame on the page was drawn for. Another account may see other forms. */
let drawn = { place: "", audience: "", signedIn: false };

function audience(): string {
  const user = state.auth?.user;
  if (!hasAccess()) return "nobody";
  return user ? `${user.id} ${user.role} ${JSON.stringify(user.permissions)}` : "anonymous";
}

/** The page that is open. A host that is added or deleted needs another frame. */
const place = () => placeOf(!!state.summary?.hosts.some((h) => h.host === state.host));
const placeOf = (known: boolean) => JSON.stringify([state.view, state.host, known]);

const mayOpen = (view: View) => hasAccess() && (mayView() || !view.showsFleet);

function frame(): Html {
  if (mayOpen(currentView())) return currentView().frame();
  if (!hasAccess()) return html``;
  return html`<div class="content"><div class="panel"><div class="empty-state">
    Your account may not view the dashboard. An administrator can allow it.
    ${can("manage_alarms") && html`<br />You can change the alert limits of every machine under <button class="link" data-action="view" data-view="settings">Settings</button>.`}
  </div></div></div>`;
}

/** Draws the whole view again. Only call this when nothing typed can be lost. */
export function redrawView(): void {
  drawn = { place: place(), audience: audience(), signedIn: !!state.auth?.user };
  byId("view").innerHTML = frame().text;
  drawParts();
}

/** The part of the page that somebody is probably reading. */
function partInView(): Element | undefined {
  const parts = [...byId("view").querySelectorAll(".content [data-live]")]
    // What is only shown on a phone would seem to lie at the very top.
    .filter((el) => el.getClientRects().length > 0)
    .map((el) => ({ el, top: el.getBoundingClientRect().top }));
  const begins = parts.find(({ top }) => top >= 0 && top < innerHeight);
  return (begins ?? parts.filter(({ top }) => top < 0).at(-1))?.el;
}

/**
 * Draws what has changed. If a part above grows, such as the list of alarms, the page
 * scrolls along, so that what somebody reads stays where it is. Only at the very top
 * may a new alarm push the rest down, because there it has to be seen.
 */
export function draw(): void {
  const reading = scrollY > 0 ? partInView() : undefined;
  const before = reading?.getBoundingClientRect().top ?? 0;
  drawParts();
  const moved = reading ? reading.getBoundingClientRect().top - before : 0;
  if (moved !== 0) scrollBy(0, moved);
}

function drawParts(): void {
  document.title = `${currentView().title} · Seebeck`;
  show(byId("rail"), rail());
  show(byId("topbar"), topbar());
  show(byId("banner"), banner());
  show(byId("account"), accountMenu());
  show(byId("foot"), sourceLink("Source code of Seebeck"));
  const view = currentView();
  for (const el of byId("view").querySelectorAll<HTMLElement>("[data-live]")) {
    const part = view.live?.[el.dataset.live!];
    if (part) show(el, part());
  }
  if (mayOpen(view)) view.drawn?.();
}

/** The page of a host has no button here. It belongs to the dashboard. */
const ICONS: Record<Exclude<ViewId, "host">, [label: string, icon: Html]> = {
  dashboard: ["Dashboard", html`<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>`],
  alerts: ["Alerts", html`<path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/>`],
  settings: ["Settings", html`<line x1="4" y1="6" x2="20" y2="6"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="18" x2="20" y2="18"/><circle cx="9" cy="6" r="2.2"/><circle cx="15" cy="12" r="2.2"/><circle cx="7" cy="18" r="2.2"/>`],
  users: ["Users", html`<path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>`],
  agents: ["Agents", html`<polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/>`],
};

function rail(): Html {
  const firing = state.summary?.counts.firing_alerts ?? 0;
  const views = (Object.keys(ICONS) as (keyof typeof ICONS)[]).filter(
    (v) => (v !== "users" || can("manage_users")) && (v !== "settings" || maySetUp())
  );
  return html`${views.map((id) => {
    const [label, icon] = ICONS[id];
    const current = state.view === id || (state.view === "host" && id === "dashboard");
    return html`<button class="rail-btn ${current && "active"}" data-action="view" data-view="${id}" data-key="view-${id}"
      aria-current="${state.view === id ? "page" : "false"}">
      <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">${icon}</svg>
      <span>${label}</span>
      ${id === "alerts" && firing > 0 && html`<span class="rail-badge">${firing}</span>`}
    </button>`;
  })}
  ${sourceLink("Source")}`;
}

const sourceLink = (text: string): Html =>
  html`<a class="source-link" href="${SOURCE_URL}" target="_blank" rel="noopener" data-key="source" title="Source code of Seebeck">${text}</a>`;

function accountMenu(): Html {
  const user = state.auth?.user;
  if (!user) return html``;
  return html`<p class="note">Signed in as <strong>${user.username}</strong> (${ROLES[user.role]})</p>
    <button class="btn" data-action="changePassword">Change password</button>
    <button class="btn" data-action="signOut">Sign out</button>`;
}

function topbar(): Html {
  const user = state.auth?.user;
  return html`<div class="breadcrumbs">
    <a class="logo-small" href="/" data-action="view" data-view="dashboard" data-key="home" aria-label="Seebeck dashboard"><img src="/logo.svg" width="26" height="26" alt="" /></a>
    <span class="way"><strong>Seebeck</strong><span>/</span>
    ${state.host !== null && html`<a class="link" href="/" data-action="view" data-view="dashboard" data-key="up">Dashboard</a><span>/</span>`}</span><h1>${currentView().title}</h1></div>
    <div class="topbar-right">
      <select class="ctrl" aria-label="Refresh" data-change="refreshEvery" data-key="refreshEvery">
        ${[5, 10, 30, 0].map((sec) => html`<option value="${sec}"${flag("selected", state.refreshSec === sec)}>${sec ? `↻ ${sec} s` : "Paused"}</option>`)}
      </select>
      <button class="btn" data-action="refresh" data-key="refresh">Refresh</button>
      ${
        user
          ? html`<button class="btn account-btn" popovertarget="account" data-key="account" title="Your account">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/></svg>
              <span>${user.username}</span> ▾</button>`
          : state.auth?.has_users && html`<button class="btn primary" data-action="signIn" data-key="signin">Sign in</button>`
      }
    </div>`;
}

/** Problems that make everything else on the page less reliable. */
function banner(): Html {
  const lines: Html[] = [];
  if (state.failure) {
    const age = state.updatedAt && (Date.now() - state.updatedAt.getTime()) / 1000;
    lines.push(
      html`<strong>${state.failure}.</strong> ${age !== null && `What you see is ${duration(age)} old.`} Trying again.`
    );
  }
  for (const p of state.summary?.problems ?? []) lines.push(html`<strong>Monitor problem:</strong> ${p.message}`);
  return html`${lines.map((line) => html`<div class="banner" role="alert">${line}</div>`)}`;
}

// ---- Loading -------------------------------------------------------------

const historyDays = api.health().then((h) => h.history_days, () => null);

async function load(): Promise<void> {
  try {
    state.auth = await api.authStatus();
    state.historyDays = (await historyDays) ?? state.historyDays;
    const view = mayView();
    [state.summary, state.gpus, state.disks, state.silences, state.settings] = await Promise.all([
      view ? api.summary() : null,
      view ? api.gpus() : [],
      view ? api.disks() : [],
      view ? api.silences() : [],
      state.auth.authenticated ? api.settings() : {},
    ]);
    if (mayOpen(currentView())) await currentView().load?.();
    state.failure = null;
    state.updatedAt = new Date();
  } catch (e) {
    state.failure = e instanceof ApiError && e.status === 401 ? null : errorText(e);
  }
}

let queue: Promise<void> = Promise.resolve();

/**
 * Loads the data and draws the live parts. Calls run one after another, so what is
 * drawn after a change always includes that change.
 */
export function refresh(): Promise<void> {
  queue = queue.then(async () => {
    await load();
    // Losing the session must not throw away a half-filled form.
    const sessionLost = drawn.signedIn && !state.auth?.authenticated;
    const sameFrame = drawn.place === place() && (drawn.audience === audience() || sessionLost);
    if (sameFrame) draw();
    else redrawView();
    // For what lies outside the page, such as an open dialog.
    document.dispatchEvent(new Event("refreshed"));
    void requireAccount();
  });
  return queue;
}

/** Runs `work` while no refresh is under way, which would see only half of what it changes. */
export function betweenRefreshes(work: () => Promise<void>): Promise<void> {
  const done = queue.then(work);
  queue = done.catch(() => {});
  return done;
}

let timer = 0;

/** Refreshes now and then every `refreshSec` seconds while the page is visible. */
export async function keepFresh(): Promise<void> {
  clearTimeout(timer);
  if (!document.hidden) await refresh();
  clearTimeout(timer);
  if (state.refreshSec > 0) {
    timer = window.setTimeout(() => void keepFresh(), state.refreshSec * 1000);
  }
}
