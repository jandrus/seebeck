/** HTML that is safe to insert into the page. Only the `html` tag creates it. */
export class Html {
  readonly text: string;

  constructor(text: string) {
    this.text = text;
  }
}

type Part = Html | string | number | false | null | undefined | Part[];

/** Builds HTML. Every value is escaped unless it was itself made by `html`. */
export function html(strings: TemplateStringsArray, ...parts: Part[]): Html {
  return new Html(strings.reduce((out, s, i) => out + toText(parts[i - 1]) + s));
}

function toText(part: Part): string {
  if (part === false || part === null || part === undefined) return "";
  if (part instanceof Html) return part.text;
  if (Array.isArray(part)) return part.map(toText).join("");
  return String(part).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

/** An attribute that is present or absent, such as `checked`. */
export function flag(name: "checked" | "selected" | "disabled", on: boolean): Html | false {
  return on && new Html(` ${name}`);
}

const shown = new WeakMap<Element, string>();

/**
 * Shows `content` in `el` if it changed.
 *
 * Text being selected in it is left alone until the selection is gone, and keyboard
 * focus returns to the element with the same `data-key`. The page never scrolls to it:
 * whoever clicked something may be reading further down by now.
 */
export function show(el: HTMLElement, content: Html): void {
  if (shown.get(el) === content.text) return;
  const selection = getSelection();
  if (selection && !selection.isCollapsed && el.contains(selection.anchorNode)) return;

  const active = document.activeElement;
  // A chart is an SVG element, which can have the focus as well.
  const key = el.contains(active) ? (active as HTMLElement | SVGElement).dataset.key : undefined;
  el.innerHTML = content.text;
  shown.set(el, content.text);
  if (key) el.querySelector<HTMLElement | SVGElement>(`[data-key="${CSS.escape(key)}"]`)?.focus({ preventScroll: true });
}

/**
 * Makes the next refresh draw the part around `el` even if the data is unchanged. A
 * checkbox whose change was refused would otherwise keep showing it.
 */
export function forget(el: Element): void {
  const part = el.closest("[data-live]");
  if (part) shown.delete(part);
}

export function byId(id: string): HTMLElement {
  const el = document.getElementById(id);
  if (!el) throw new Error(`the page has no #${id}`);
  return el;
}

/** Shows a short message. It lives outside the page, so it never disturbs a form. */
export function toast(message: string, isError = false): void {
  const el = document.createElement("div");
  el.className = isError ? "toast err" : "toast";
  el.textContent = message;
  byId("toasts").append(el);
  setTimeout(() => el.remove(), isError ? 9000 : 4500);
}

/** Shows for a while what was done, with a button that takes it back. */
export function undoable(message: string, undo: () => Promise<void>): void {
  const el = document.createElement("div");
  el.className = "toast";
  el.innerHTML = html`<span>${message}</span><button class="btn small">Undo</button>`.text;
  el.querySelector("button")!.addEventListener("click", () => {
    el.remove();
    undo().catch((e) => toast(errorText(e), true));
  });
  byId("toasts").append(el);
  setTimeout(() => el.remove(), 12_000);
}

export function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}
