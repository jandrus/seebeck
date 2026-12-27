import "./styles.css";
import { changePassword, signIn } from "./account";
import { api, ApiError } from "./api";
import { addressOf } from "./address";
import { currentView, draw, followAddress, keepFresh, openHost, redrawView, refresh, showView } from "./app";
import { mayLeave, unsavedForm } from "./dialog";
import { byId, errorText, forget, toast, undoable } from "./dom";
import { isEdited } from "./forms";
import { hurry } from "./history";
import { openAddHost, openEditHost, probe } from "./hosts";
import { openAllLimits, openLimits, openLoadDefaults } from "./limit-dialog";
import { chooseOrder, watchRows } from "./sort-views";
import { state, type ViewId } from "./state";
import type { Action } from "./view";

/** The focus goes back to the button of the menu, and from there to a dialog and back. */
const closeAccountMenu = (): void => byId("account").hidePopover();

const actions: Record<string, Action> = {
  view: (el) => showView(el.dataset.view as ViewId),
  signIn: async () => {
    if (await signIn()) await refresh();
  },
  signOut: async () => {
    closeAccountMenu();
    if (!(await mayLeave())) return;
    await api.logout();
    // Nothing of this account may stay on the page.
    location.assign("/");
  },
  changePassword: () => {
    closeAccountMenu();
    return changePassword();
  },
  addHost: openAddHost,
  editHost: openEditHost,
  probe,
  host: (el) => openHost((el instanceof HTMLSelectElement ? el.value : el.dataset.host) || null),
  limit: openLimits,
  allLimits: openAllLimits,
  loadDefaults: openLoadDefaults,
  openAlerts: () => showView("alerts"),
  mute: async (el) => {
    const host = el.dataset.host!;
    const { id } = await api.createSilence({ host, reason: "Muted from the dashboard", duration_minutes: 60 });
    undoable(`All ${host} alerts are muted for 1 hour`, async () => {
      await api.deleteSilence(id);
      toast(`${host} is no longer muted`);
      await refresh();
    });
    await refresh();
  },
  window: (el) => {
    state.window = el instanceof HTMLSelectElement ? el.value : el.dataset.window!;
    return refresh();
  },
  sort: (el) => {
    const said = chooseOrder(el);
    // A part in which text is selected would not be drawn.
    getSelection()?.removeAllRanges();
    draw();
    byId("spoken").textContent = said;
  },
  refresh: () => {
    hurry();
    return refresh();
  },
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
    if (newTab(event as MouseEvent)) return;
    event.preventDefault();
  }
  void run(el, () => action(el));
}

const newTab = (event: MouseEvent): boolean => event.ctrlKey || event.metaKey || event.shiftKey;

/** The link to a host, for a click elsewhere in its row or alarm. */
function linkAround(event: MouseEvent): HTMLAnchorElement | null | undefined {
  const target = event.target as Element;
  // With one of these keys a click can select by itself, such as a whole cell in Firefox.
  const selecting = !newTab(event) && getSelection()?.isCollapsed === false;
  if (selecting || target.closest("a, button, input, select, label")) return null;
  return target.closest(".opens")?.querySelector<HTMLAnchorElement>("a[data-action=host]");
}

document.addEventListener("click", (event) => {
  const link = linkAround(event);
  if (!link) return handle(event, "action");
  if (!newTab(event)) return link.click();
  getSelection()?.removeAllRanges();
  window.open(link.href);
});
document.addEventListener("change", (e) => handle(e, "change"));
/** Lets a form show whether something in it is not saved. */
const showEdited = (form: HTMLFormElement | null) => form?.toggleAttribute("data-edited", isEdited(form));
document.addEventListener("input", (e) => showEdited((e.target as HTMLInputElement).form));
// The fields get their old values only after this event.
document.addEventListener("reset", (e) => setTimeout(() => showEdited(e.target as HTMLFormElement)));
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
window.addEventListener("popstate", async () => {
  if (!(await mayLeave())) {
    // The browser has changed the address already.
    history.pushState(null, "", addressOf(state.view, state.host));
    return;
  }
  followAddress();
  // Drawn at once with what is known, so that the browser can return to where it was.
  redrawView();
  void refresh();
});
window.addEventListener("beforeunload", (event) => {
  if (unsavedForm()) event.preventDefault();
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) void keepFresh();
});

watchRows();
followAddress();
void keepFresh();
