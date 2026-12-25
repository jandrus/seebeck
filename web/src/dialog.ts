import { errorText, html, type Html } from "./dom";
import { isEdited } from "./forms";
import { SOURCE_URL } from "./source";

interface DialogOptions {
  title: string;
  intro?: string;
  body?: Html;
  submit: string;
  danger?: boolean;
  /** False when the page cannot be used until this is completed. */
  canCancel?: boolean;
  onSubmit?: (form: HTMLFormElement) => Promise<void>;
}

/**
 * Opens a form in a dialog. It stays open, with everything that was typed, until
 * `onSubmit` succeeds. The result is false if it was cancelled.
 */
export function openDialog(options: DialogOptions): Promise<boolean> {
  const canCancel = options.canCancel ?? true;
  const dialog = document.createElement("dialog");
  dialog.className = "modal-card";
  dialog.innerHTML = html`<form>
    <h3 id="dialogTitle">${options.title}</h3>
    ${options.intro && html`<p class="panel-sub">${options.intro}</p>`}
    ${options.body}
    <p class="form-error" role="alert" hidden></p>
    <div class="inline-row end">
      ${
        canCancel
          ? html`<button type="button" class="btn" data-cancel>Cancel</button>`
          : // The link in the sidebar is out of reach behind this dialog.
            html`<a class="source-link" href="${SOURCE_URL}" target="_blank" rel="noopener">Source code</a>`
      }
      <button type="submit" class="btn ${options.danger ? "danger" : "primary"}">${options.submit}</button>
    </div>
  </form>`.text;
  dialog.setAttribute("aria-labelledby", "dialogTitle");
  document.body.append(dialog);
  dialog.showModal();

  const form = dialog.querySelector("form")!;
  const error = dialog.querySelector<HTMLElement>(".form-error")!;
  const submit = dialog.querySelector<HTMLButtonElement>("[type=submit]")!;

  return new Promise((resolve) => {
    let done = false;
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      submit.disabled = true;
      error.hidden = true;
      try {
        await options.onSubmit?.(form);
        done = true;
        dialog.close();
      } catch (e) {
        error.textContent = errorText(e);
        error.hidden = false;
      } finally {
        submit.disabled = false;
      }
    });
    dialog.querySelector("[data-cancel]")?.addEventListener("click", () => dialog.close());
    dialog.addEventListener("close", () => {
      // Browsers let Escape close any dialog when it is pressed twice.
      if (!done && !canCancel) return dialog.showModal();
      dialog.remove();
      resolve(done);
    });
  });
}

export function confirmDialog(title: string, intro: string, submit: string): Promise<boolean> {
  return openDialog({ title, intro, submit, danger: true });
}

/** The form with changes that are not saved. Its `data-unsaved` names what it holds. */
export function unsavedForm(): HTMLFormElement | undefined {
  return [...document.querySelectorAll<HTMLFormElement>("form[data-unsaved]")].find(isEdited);
}

/** Asks before unsaved changes are lost. False means: stay where you are. */
export async function mayLeave(): Promise<boolean> {
  const limits = document.querySelector(".limits-dialog[open]");
  if (limits) {
    // It closes, or asks by itself if something in it is not saved.
    limits.dispatchEvent(new Event("cancel", { cancelable: true }));
    return false;
  }
  const form = unsavedForm();
  if (!form) return true;
  if (document.querySelector("dialog[open]")) return false;
  const discard = await confirmDialog(
    "Discard your changes?",
    `${form.dataset.unsaved} that you changed are not saved yet.`,
    "Discard changes"
  );
  if (discard) form.reset();
  return discard;
}

/** The value of a named field. */
export function field(form: HTMLFormElement, name: string): string {
  const el = form.elements.namedItem(name);
  if (el instanceof HTMLInputElement || el instanceof HTMLSelectElement) return el.value;
  throw new Error(`the form has no field ${name}`);
}

export function isChecked(form: HTMLFormElement, name: string): boolean {
  const el = form.elements.namedItem(name);
  return el instanceof HTMLInputElement && el.checked;
}
