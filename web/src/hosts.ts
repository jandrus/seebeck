/** Adding a host, from the dashboard and from the settings. */
import { api } from "./api";
import { refresh } from "./app";
import { field, openDialog } from "./dialog";
import { byId, errorText, html, toast, type Html } from "./dom";
import { count } from "./format";

export const hostFields = (): Html => html`
  <div class="field grow"><label for="hostUrl">Address</label>
    <input type="url" id="hostUrl" name="url" placeholder="http://10.0.1.11:9110" required /></div>
  <div class="field grow"><label for="hostName">Name</label>
    <input type="text" id="hostName" name="name" placeholder="rig-01" required /></div>`;

/** Asks the address in the form for a reading, and fills in the name it gives. */
export async function probe(el: HTMLElement): Promise<void> {
  const form = el.closest("form")!;
  const url = form.elements.namedItem("url") as HTMLInputElement;
  if (!url.reportValidity()) return;
  const out = byId("probeOutput");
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
      <p class="panel-sub" id="probeOutput" role="status"></p>`,
    onSubmit: addHost,
  });
  if (added) await refresh();
}
