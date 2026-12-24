import "./styles.css";
import { changePassword, signIn } from "./account";
import { api, ApiError } from "./api";
import { currentView, followAddress, keepFresh, openHost, redrawView, refresh, showView } from "./app";
import { errorText, forget, toast } from "./dom";
import { openAddHost, probe } from "./hosts";
import { state, type ViewId } from "./state";
import type { Action } from "./view";

const actions: Record<string, Action> = {
  view: (el) => showView(el.dataset.view as ViewId),
  signIn: async () => {
    if (await signIn()) await refresh();
  },
  signOut: async () => {
    await api.logout();
    // Nothing of this account may stay on the page.
    location.assign("/");
  },
  changePassword,
  addHost: openAddHost,
  probe,
  host: (el) => openHost((el instanceof HTMLSelectElement ? el.value : el.dataset.host) || null),
  openAlerts: () => showView("alerts"),
  mute: async (el) => {
    const host = el.dataset.host!;
    await api.createSilence({ host, reason: "Muted from the dashboard", duration_minutes: 60 });
    toast(`${host} is muted for 1 hour`);
    await refresh();
  },
  window: (el) => {
    state.window = (el as HTMLSelectElement).value;
    return refresh();
  },
  refresh,
  refreshEvery: (el) => {
    state.refreshSec = Number((el as HTMLSelectElement).value);
    return keepFresh();
  },
};

/** Runs a handler and reports what went wrong, without touching the page. */
async function run(source: HTMLElement, work: () => void | Promise<void>): Promise<void> {
  try {
    await work();
  } catch (e) {
    toast(errorText(e), true);
    if (e instanceof ApiError && e.status === 401) await signIn();
    forget(source);
    await refresh();
  }
}

function handle(event: Event, attribute: "action" | "change"): void {
  const el = (event.target as Element).closest<HTMLElement>(`[data-${attribute}]`);
  const name = el?.dataset[attribute];
  const action = name && (actions[name] ?? currentView().actions?.[name]);
  if (!el || !action) return;
  if (el instanceof HTMLAnchorElement) {
    // The browser opens a new tab or window by itself.
    const { ctrlKey, metaKey, shiftKey } = event as MouseEvent;
    if (ctrlKey || metaKey || shiftKey) return;
    event.preventDefault();
  }
  void run(el, () => action(el));
}

document.addEventListener("click", (e) => handle(e, "action"));
document.addEventListener("change", (e) => handle(e, "change"));
document.addEventListener("submit", (event) => {
  const form = event.target as HTMLFormElement;
  const submit = currentView().forms?.[form.dataset.form ?? ""];
  if (!submit) return;
  event.preventDefault();
  const button = form.querySelector<HTMLButtonElement>("[type=submit]");
  if (button) button.disabled = true;
  void run(form, () => submit(form)).finally(() => {
    if (button) button.disabled = false;
  });
});
window.addEventListener("popstate", () => {
  followAddress();
  // Drawn at once with what is known, so that the browser can return to where it was.
  redrawView();
  void refresh();
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) void keepFresh();
});

followAddress();
void keepFresh();
