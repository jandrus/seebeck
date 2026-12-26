/** Adding a host and changing one, from the dashboard, its own page and the settings. */
import { api } from "./api";
import { betweenRefreshes, refresh, renameOpenHost } from "./app";
import { field, isChecked, openDialog } from "./dialog";
import { errorText, flag, html, toast, type Html } from "./dom";
import { count } from "./format";
import type { NodeConfigEntry } from "./protocol.gen";
import { state } from "./state";

/** The settings can show the form for a new host behind the one for `host`. */
export function hostFields(host?: NodeConfigEntry): Html {
  const id = host ? "edit" : "new";
  return html`
    <div class="field grow"><label for="${id}Url">Address</label>
      <input type="url" id="${id}Url" name="url" placeholder="http://10.0.1.11:9110" value="${host?.url}" required /></div>
    <div class="field grow"><label for="${id}Name">Name</label>
      <input type="text" id="${id}Name" name="name" placeholder="rig-01" value="${host?.name}" required /></div>`;
}

/** Where a form with `hostFields` shows what the host answered. */
export const probeAnswer = (): Html => html`<p class="panel-sub" data-answer role="status"></p>`;

/** Asks the address in the form for a reading, and fills in the name it gives. */
export async function probe(el: HTMLElement): Promise<void> {
  const form = el.closest("form")!;
  const url = form.elements.namedItem("url") as HTMLInputElement;
  if (!url.reportValidity()) return;
  const out = form.querySelector<HTMLElement>("[data-answer]")!;
  out.className = "panel-sub";
  out.textContent = "Asking the host…";
  try {
    const { latency_ms, snapshot } = await api.probeNode(url.value.trim());
    out.className = "c-green";
    out.textContent = `Answered in ${latency_ms} ms: ${snapshot.hostname}, ${snapshot.cpu.model}, ${count(snapshot.gpus.length, "GPU")}`;
    const name = form.elements.namedItem("name") as HTMLInputElement;
    name.value ||= snapshot.hostname;
  } catch (e) {
    out.className = "c-red";
    out.textContent = errorText(e);
  }
}

export async function addHost(form: HTMLFormElement): Promise<void> {
  const name = field(form, "name").trim();
  await api.addNode({ name, url: field(form, "url").trim() });
  toast(`${name} is added. Its readings appear in a few seconds.`);
}

export async function openAddHost(): Promise<void> {
  const added = await openDialog({
    title: "Add a host",
    intro: "seebeck-node must be running on it. Test shows whether it answers, and fills in its name.",
    submit: "Add",
    body: html`${hostFields()}
      <div><button type="button" class="btn" data-action="probe">Test</button></div>
      ${probeAnswer()}`,
    onSubmit: addHost,
  });
  if (added) await refresh();
}

export function hostOf(el: HTMLElement): NodeConfigEntry {
  const host = state.settings.nodes?.find((n) => n.id === Number(el.dataset.id));
  if (!host) throw new Error("This host no longer exists");
  return host;
}

export async function openEditHost(el: HTMLElement): Promise<void> {
  const host = hostOf(el);
  const saved = await openDialog({
    title: `Edit ${host.name}`,
    intro: "Its history, alerts and alert limits stay when its name or address changes. Add another machine as a new host instead.",
    submit: "Save",
    body: html`${hostFields(host)}
      <div><button type="button" class="btn" data-action="probe">Test</button></div>
      ${probeAnswer()}
      <div class="field"><label for="editEvery">Poll every (seconds, empty for the default)</label>
        <input type="number" id="editEvery" name="every" min="1" value="${host.poll_interval_sec}" /></div>
      <div class="field"><label for="editTags">Tags, separated by commas</label>
        <input type="text" id="editTags" name="tags" value="${host.tags.join(", ")}" /></div>
      <label class="check-label"><input type="checkbox" name="enabled"${flag("checked", host.enabled)} /> Poll this host and raise alerts</label>`,
    onSubmit: (form) =>
      betweenRefreshes(async () => {
        const { name } = await api.updateNode(host.id, {
          name: field(form, "name").trim(),
          url: field(form, "url").trim(),
          poll_interval_sec: Number(field(form, "every")) || null,
          tags: field(form, "tags").split(",").map((t) => t.trim()).filter(Boolean),
          enabled: isChecked(form, "enabled"),
        });
        renameOpenHost(host.name, name);
      }),
  });
  if (saved) toast("Host saved");
  await refresh();
}
