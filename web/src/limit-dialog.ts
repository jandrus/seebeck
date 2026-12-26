/**
 * The window that changes alert limits: one rule of a machine with all its devices, one
 * device with all its rules, or one rule of the defaults for new machines.
 *
 * It lies outside the page, so a refresh never touches what somebody types. It hears of a
 * refresh through the event `refreshed`, and then compares what it shows with what is stored.
 */
import { refresh } from "./app";
import { openDialog } from "./dialog";
import { errorText, flag, html, show, toast, type Html } from "./dom";
import { count, duration, isReporting } from "./format";
import { type BasedEdit, Changed, saveLimits } from "./limit-saving";
import { defaultsLine, DEVICES, limitsTable, measured, partsOf, TONES } from "./limit-views";
import { devicesOf, differing, differingDevices, machineIn, outlook, same, standing, storedIn, type Limits } from "./limits";
import { alertAbout, limitsAt, readingOf, rollupOf } from "./lookup";
import { brief, inWords, problemWith, ruleOf, RULES, type Field, type Rule, type Values } from "./policy";
import type { DeviceAlarms } from "./protocol.gen";
import { mayView, state } from "./state";

const machines = (n: number) => count(n, "machine");
const machineAt = (node: number | null) => {
  const limits = limitsAt(node);
  return limits && machineIn(limits);
};
const nodeIn = (el: HTMLElement): number | null => (el.dataset.node ? Number(el.dataset.node) : null);

/** Opens a window whose head and foot stay in view. `mayClose` can keep it open. */
function openWindow(content: Html, look: string, mayClose: () => boolean): HTMLDialogElement {
  const opener = (document.activeElement as HTMLElement | null)?.dataset.key;
  const dialog = document.createElement("dialog");
  dialog.className = `modal-card limits-dialog ${look}`;
  dialog.setAttribute("aria-labelledby", "limitsTitle");
  dialog.innerHTML = content.text;
  document.body.append(dialog);
  dialog.showModal();
  dialog.querySelector<HTMLElement>("#limitsTitle")!.focus();
  dialog.addEventListener("close", () => {
    // Browsers let Escape close any dialog when it is pressed twice.
    if (!mayClose()) return dialog.showModal();
    dialog.remove();
    // A refresh may have drawn the button again that opened it.
    if (opener) document.querySelector<HTMLElement>(`[data-key="${CSS.escape(opener)}"]`)?.focus({ preventScroll: true });
  });
  return dialog;
}

// ---- All limits of a machine ---------------------------------------------------

/** Opens the table of all rules. Each limit in it opens the window for one rule on top. */
export function openAllLimits(el: HTMLElement): void {
  const node = nodeIn(el);
  const limits = machineAt(node);
  if (!limits) return;
  const dialog = openWindow(
    html`<div class="dialog-head"><h3 id="limitsTitle" tabindex="-1">Alert limits of ${limits.host}</h3>
        <p class="panel-sub">They count only for this machine. Choose one to change it.</p></div>
      <div class="dialog-body flush table-wrap" data-table></div>
      <div class="dialog-foot"><span class="inline-row grow" data-defaults></span><button type="button" class="btn primary" data-close>Close</button></div>`,
    "wide",
    () => true
  );
  const draw = () => {
    const now = limitsAt(node);
    if (!now) return;
    show(dialog.querySelector<HTMLElement>("[data-table]")!, limitsTable(now, true));
    show(dialog.querySelector<HTMLElement>("[data-defaults]")!, defaultsLine(now) || html``);
  };
  dialog.querySelector("[data-close]")!.addEventListener("click", () => dialog.close());
  document.addEventListener("refreshed", draw);
  dialog.addEventListener("close", () => document.removeEventListener("refreshed", draw));
  draw();
}

/** Asks which rules of a machine to replace with the defaults, and which devices to reset. */
export async function openLoadDefaults(el: HTMLElement): Promise<void> {
  const node = nodeIn(el);
  const [limits, defaults] = [machineAt(node), limitsAt(null)];
  if (!limits || !defaults) return;
  const { host } = limits;
  const rules = differing(limits, defaults);
  const own = limits.devices.filter((d) => Object.keys(d.own).length > 0);
  const ownRules = (d: DeviceAlarms) => RULES.filter((rule) => storedIn(limits, rule, d.id));
  const words = (rule: Rule, of: Limits, device?: string) => inWords(rule, storedIn(of, rule, device)!);
  if (rules.length + own.length === 0) return toast(`${host} has the same limits as the defaults already`);

  const saved = await openDialog({
    title: `Load the defaults into ${host}`,
    intro: rules.length > 0
      ? "These rules differ from the defaults for new machines. Those you tick are replaced."
      : `The rules of ${host} are the same as the defaults. Only single devices differ.`,
    body: html`<div>${rules.map((rule) => html`<label class="pick"><input type="checkbox" name="rule" value="${rule.id}" checked />
        <strong>${rule.title}</strong><span class="note">${words(rule, limits)} → <span class="new">${words(rule, defaults)}</span></span></label>`)}</div>
      ${own.length > 0 && html`<div><h4 class="sub-title">Devices with their own limits</h4>
        <p class="panel-sub">They keep them unless you tick them. A ticked device follows ${host} again.</p>
        ${own.map((d) => html`<label class="pick"><input type="checkbox" name="device" value="${d.id}" />
          <strong>${partsOf(d)[0]}</strong><span class="note">${ownRules(d).map((r) => `${r.title} ${words(r, limits, d.id)}`).join("; ")}</span></label>`)}</div>`}`,
    submit: "Load",
    onSubmit: async (form) => {
      const chosen = (name: string) =>
        [...form.querySelectorAll<HTMLInputElement>(`[name=${name}]:checked`)].map((input) => input.value);
      const edits = [
        ...chosen("rule").map(ruleOf).map((rule) => ({ rule, values: storedIn(defaults, rule), base: storedIn(limits, rule) })),
        ...own.filter((d) => chosen("device").includes(d.id)).flatMap((d) =>
          ownRules(d).map((rule) => ({ rule, device: d.id, values: null, base: storedIn(limits, rule, d.id) }))
        ),
      ];
      if (edits.length === 0) throw new Error("Nothing is ticked");
      await saveLimits(node, edits);
    },
  });
  if (!saved) return;
  await refresh();
  toast(`The defaults are loaded into ${host}`);
}

// ---- One rule, or one device ---------------------------------------------------

/** One set of limits in the window: a rule of the machine, or of one of its devices. */
interface Cell {
  rule: Rule;
  device?: DeviceAlarms;
  /** Why this device cannot have limits of its own. */
  bound?: string;
  /** What was stored when it was drawn. Null for a device that follows its machine. */
  base: Values | null;
  draft: Values | null;
  /** Own limits that were given up, in case somebody wants them back. */
  kept: Values | null;
  /** Whether its mistakes are pointed out. That waits until somebody stops typing. */
  checked: boolean;
}

/** Another machine that can get the same change. */
interface Other {
  node: number;
  host: string;
  ticked: boolean;
  /** Empty once it is saved. */
  failure?: string;
}

/** The GPUs that can only be told apart by their position, which may change. */
function boundGpus(limits: Limits): DeviceAlarms[] {
  const known = devicesOf(limits).map((d) => d.id);
  const gpus = state.gpus.filter((g) => g.host === machineIn(limits)?.host && !known.includes(g.gpu_id));
  return gpus.map((g) => ({ id: g.gpu_id, kind: "gpu", name: `GPU ${g.index} (${g.model})`, own: {} }));
}

export function openLimits(el: HTMLElement): void {
  const node = nodeIn(el);
  const limits = limitsAt(node);
  if (!limits) return;
  const host = machineIn(limits)?.host ?? null;
  const marked = devicesOf(limits).find((d) => d.id === el.dataset.device);
  const single = el.dataset.rule ? ruleOf(el.dataset.rule) : null;
  if (!single && !marked) return;

  const bound = "It reports neither a UUID nor a PCI address, so it cannot have limits of its own.";
  const inWindow: Pick<Cell, "rule" | "device" | "bound">[] = single
    ? [
        { rule: single },
        ...devicesOf(limits).filter((d) => d.kind === single.device).map((device) => ({ rule: single, device })),
        ...(single.device === "gpu" ? boundGpus(limits).map((device) => ({ rule: single, device, bound })) : []),
      ]
    : RULES.filter((r) => r.device === marked!.kind).map((rule) => ({ rule, device: marked }));
  const cells = inWindow.map((c): Cell => {
    const base = storedIn(limits, c.rule, c.device?.id);
    return { ...c, base, draft: base && { ...base }, kept: null, checked: false };
  });
  /** The rule of the whole machine, when it is in this window. */
  const machine = single && cells[0];
  const others: Other[] = single
    ? (state.settings.host_alarms ?? []).filter((h) => h.node_id !== node).map((h) => ({ node: h.node_id, host: h.host, ticked: false }))
    : [];

  let busy = false;
  let done = false;
  /** Whether the other machines were tried already. */
  let tried = false;
  let conflicts: Cell[] = [];

  /** What a device gets as long as it follows its machine, also while that is being edited. */
  const followed = (c: Cell): Values => machine?.draft ?? storedIn(limitsAt(node) ?? limits, c.rule)!;
  const effective = (c: Cell): Values => c.draft ?? followed(c);
  const isEdited = (c: Cell) => !same(c.draft, c.base);
  const edited = () => cells.filter(isEdited);
  const ticked = () => others.filter((o) => o.ticked);
  const isDirty = () => edited().length > 0 || (ticked().length > 0 && !tried);
  const mistake = (c: Cell) => c.draft && problemWith(c.rule, c.draft);

  // Drawing

  const all = single?.device && DEVICES[single.device].all;
  const input = (i: number, { name, label, min, max, decimals }: Field, value: Values[string]) => html`<div class="field grow">
    <label for="c${i}-${name}">${label}</label>
    <input type="number" id="c${i}-${name}" data-cell="${i}" data-field="${name}" value="${Number.isNaN(value) ? "" : String(value)}"
      min="${min}" max="${max}" step="${decimals ? "any" : "1"}" aria-describedby="c${i}-line" /></div>`;

  const toggle = (i: number, { draft }: Cell, name: string) =>
    draft!.enabled !== undefined && html`<label class="check-label on"><input type="checkbox" data-cell="${i}" data-field="enabled"
      aria-label="On: ${name}"${flag("checked", draft!.enabled === true)} /> On</label>`;

  function fieldsOf(i: number, { rule, draft }: Cell): Html {
    const row = (fields: Field[]) => fields.length > 0 && html`<div class="inline-row">${fields.map((f) => input(i, f, draft![f.name]))}</div>`;
    return html`${row(rule.fields)}
      ${rule.free && html`<p class="panel-sub">${rule.free.note}</p>${row(rule.free.fields)}`}`;
  }

  function cellHtml(c: Cell, i: number): Html {
    if (!c.device) {
      const name = host === null ? "Every new machine" : c.rule.device ? `All ${DEVICES[c.rule.device].all} of ${host}` : host;
      return html`<div class="rule-head"><strong class="grow">${name}</strong>${toggle(i, c, name)}</div>
        ${c.rule.about && html`<p class="panel-sub">${c.rule.about}</p>`}
        ${fieldsOf(i, c)}
        <div class="line"><span class="note" id="c${i}-line" data-line></span>
          ${host !== null && html`<button type="button" class="btn small" data-do="default" data-cell="${i}">Use the default</button>`}</div>
        <div class="line" data-now></div>`;
    }
    const [short, model] = partsOf(c.device);
    const name = single ? short : c.rule.title;
    const [action, label] = c.draft ? ["follow", `Follow ${host}`] : ["own", "Give own limits"];
    return html`<div class="rule-head">
        <span class="grow"><strong>${name}</strong> ${single && model && html`<span class="note">${model}</span>`}</span>
        ${c.draft ? html`<span class="pill own">Own limits</span>` : html`<span class="note" data-follows></span>`}
        ${!c.bound && html`<button type="button" class="btn small" data-do="${action}" data-cell="${i}" aria-label="${label}: ${name}">${label}</button>`}
      </div>
      ${c.draft && html`${toggle(i, c, name)}${fieldsOf(i, c)}`}
      <div class="line" data-now></div>
      <div class="note" id="c${i}-line" data-line>${c.bound}</div>`;
  }

  /** What is measured now, and what a change would do to it. */
  function nowLine(c: Cell): Html {
    if (host === null || (!c.device && c.rule.device) || !mayView()) return html``;
    const { rule, device } = c;
    const status = rollupOf(host)?.status ?? "pending";
    const reading = readingOf(host, rule, device?.id);
    if (status === "pending") return html`<span class="note">No reading yet.</span>`;
    const alert = alertAbout(host, rule.kinds, device?.id) ?? null;
    const values = effective(c);
    const isChanged = isEdited(c) || (!!device && !c.draft && !!machine && isEdited(machine));
    const invalid = problemWith(rule, values) !== null;
    const next = !invalid && outlook(rule, values, reading ?? { value: null }, limitsAt(node)?.policy ?? limits!.policy, alert, isChanged);
    const promise = next && html`<strong class="${next.good ? "c-green" : "c-amber"}">${next.text}</strong>`;
    if (!reading && isReporting(status)) {
      return html`<span class="pill crit">Missing</span><span class="note">Its limits stay, and count again once it is back.</span>${promise}`;
    }
    if (!rule.unit) return html`${alert && html`<span class="${TONES[alert.severity]}">▲ There is an alert now.</span>`}${promise}`;
    if (!reading || reading.value === null) return html`<span class="note">Not measured here.</span>${promise}`;
    const value = measured(rule, reading.value);
    if (!isReporting(status)) {
      const age = rollupOf(host)?.data_age_sec;
      return html`<span class="note">No current reading. The last one was ${value}${age != null && `, ${duration(age)} ago`}.</span>`;
    }
    const { level, text } = standing(rule, values, reading);
    return html`<span>Now <strong>${reading.asleep ? "asleep" : value}</strong></span>
      ${!invalid && !reading.asleep && html`<span class="${level ? TONES[level] : "note"}">${level && "▲ "}${text}</span>`}${promise}`;
  }

  function lineOf(c: Cell): Html {
    const wrong = c.checked && mistake(c);
    if (wrong) return html`<span class="form-error" role="alert">${wrong.text}</span>`;
    if (isEdited(c)) return html`Before: ${c.base ? inWords(c.rule, c.base) : `as ${host}`}`;
    if (c.bound) return html`${c.bound}`;
    const defaults = limitsAt(null);
    if (c.device || host === null || !defaults) return html``;
    const usual = storedIn(defaults, c.rule)!;
    return same(c.draft, usual) ? html`Same as the default for new machines` : html`Default for new machines: ${inWords(c.rule, usual)}`;
  }

  function otherLine(o: Other): Html {
    const now = limitsAt(o.node);
    if (!now || !machine) return html`<span class="note">This machine is gone</span>`;
    if (o.failure === "") return html`<span class="c-green">✓ Saved</span>`;
    const old = storedIn(now, machine.rule)!;
    if (same(old, machine.draft)) return html`<span class="note">Has these limits already</span>`;
    const own = differingDevices(now, machine.rule).length;
    // Two versions can look alike in short and differ in how long a reading must last.
    const say = brief(machine.rule, old) === brief(machine.rule, machine.draft!) ? inWords : brief;
    return html`${o.failure && html`<span class="form-error">Not saved. ${o.failure}</span> `}<span class="note">${say(machine.rule, old)} → </span>${mistake(machine) ? "…" : say(machine.rule, machine.draft!)}
      ${own > 0 && html`<span class="note">· ${count(own, "device")} ${own === 1 ? "keeps" : "keep"} own limits</span>`}`;
  }
  const canGet = (o: Other) => {
    const now = limitsAt(o.node);
    return !!now && !!machine && o.failure !== "" && !same(storedIn(now, machine.rule), machine.draft);
  };

  const dialog = openWindow(
    html`<form novalidate>
      <div class="dialog-head"><h3 id="limitsTitle" tabindex="-1">${single ? single.title : partsOf(marked!)[0]}</h3>
        <p class="panel-sub">${host === null ? "Default for new machines" : single ? `Alert limits on ${host}` : `Alert limits of this ${DEVICES[marked!.kind].one} on ${host}${partsOf(marked!)[1] && ` · ${partsOf(marked!)[1]}`}`}</p></div>
      <div class="dialog-body">
        <div data-notice></div>
        ${host === null && html`<p class="panel-sub">Every machine that you add from now on gets a copy. ${others.length > 0 && `The ${machines(others.length)} you have ${others.length === 1 ? "keeps its" : "keep their"} own limits, unless you tick ${others.length === 1 ? "it" : "them"} below.`}</p>`}
        ${cells.map((c, i) => html`${single && i === 1 && html`<h4 class="sub-title">Single ${all}</h4>`}
          <section class="card-box cell ${single && marked && c.device === marked && "marked"}" data-box="${i}" tabindex="-1"></section>`)}
        ${host !== null && all && cells.length === 1 && html`<p class="note">No ${all} are known on ${host}. These limits count as soon as it has one.</p>`}
        ${others.length > 0 && html`<details class="others"><summary>${host === null ? "Also change machines you have" : "Same change on other machines"}</summary>
          <p class="note">They get this whole rule${all && `, but ${all} with own limits keep them`}. Nothing else changes there.</p>
          <button type="button" class="btn small" data-do="all">Tick all</button>
          <ul>${others.map((o, i) => html`<li data-other="${i}"><label><input type="checkbox" data-tick="${i}" /> <strong>${o.host}</strong> <span data-result></span></label></li>`)}</ul>
        </details>`}
      </div>
      <div class="dialog-foot" data-foot><span class="grow" data-state aria-live="polite"></span>
        <button type="button" class="btn" data-do="cancel">Cancel</button><button type="submit" class="btn primary">Save</button></div>
      <div class="dialog-foot" data-ask hidden><strong class="grow">Discard your changes?</strong>
        <button type="button" class="btn" data-do="stay">Keep editing</button><button type="button" class="btn danger" data-do="discard">Discard</button></div>
    </form>`,
    "",
    () => done || !isDirty()
  );
  const find = <T extends HTMLElement = HTMLElement>(selector: string, within: ParentNode = dialog) => within.querySelector<T>(selector)!;
  const box = (c: Cell) => find(`[data-box="${cells.indexOf(c)}"]`);
  const [foot, ask, save, cancel] = [find("[data-foot]"), find("[data-ask]"), find<HTMLButtonElement>("[type=submit]"), find("[data-do=cancel]")];

  function drawCell(c: Cell, focus?: string): void {
    const at = box(c);
    at.innerHTML = cellHtml(c, cells.indexOf(c)).text;
    at.classList.toggle("follows", !!c.device && !c.draft);
    if (focus) at.querySelector<HTMLElement>(focus)?.focus();
  }

  /** Brings everything up to date except the fields, which belong to whoever types. */
  function update(): void {
    for (const c of cells) {
      const at = box(c);
      const put = (name: string, content: Html) => {
        const part = at.querySelector<HTMLElement>(`[data-${name}]`);
        if (part) show(part, content);
      };
      put("now", nowLine(c));
      put("line", lineOf(c));
      put("follows", html`As ${host}: ${brief(c.rule, followed(c))}`);
      const wrong = c.checked ? mistake(c) : null;
      for (const field of at.querySelectorAll<HTMLInputElement>("input[type=number]")) {
        const name = field.dataset.field!;
        field.classList.toggle("edited", !!c.base && c.draft?.[name] !== c.base[name]);
        field.setAttribute("aria-invalid", String(wrong?.field === name));
      }
      const usual = at.querySelector<HTMLElement>("[data-do=default]");
      const defaults = limitsAt(null);
      if (usual) usual.hidden = !defaults || same(c.draft, storedIn(defaults, c.rule));
    }
    others.forEach((o, i) => {
      const row = find(`[data-other="${i}"]`);
      const tick = find<HTMLInputElement>("input", row);
      if (!canGet(o)) o.ticked = false;
      tick.checked = o.ticked;
      tick.disabled = busy || !canGet(o);
      show(find("[data-result]", row), otherLine(o));
    });

    const [mine, more] = [edited().length > 0, ticked().length];
    const finished = tried && !mine;
    save.disabled = busy || conflicts.length > 0 || (!mine && more === 0);
    save.textContent = busy
      ? "Saving…"
      : finished
        ? `Try again on ${machines(more)}`
        : !mine && more > 0
          ? `Save for ${machines(more)}`
          : `${host === null ? "Save the default" : `Save for ${host}`}${more > 0 ? ` and ${machines(more)}` : ""}`;
    cancel.textContent = finished ? "Close" : "Cancel";
    const text = finished ? (more > 0 ? `${machines(more)} left` : "The rest is saved") : mine || more > 0 ? "Not saved yet" : "Nothing changed yet";
    show(find("[data-state]"), html`<span class="${mine || more > 0 ? "c-amber" : "note"}">${text}</span>`);
  }

  function notice(content: Html | null, isError = false): void {
    find("[data-notice]").innerHTML = content ? html`<div class="notice ${isError && "err"}" role="alert">${content}</div>`.text : "";
    if (content) find(".dialog-body").scrollTo({ top: 0 });
  }

  // Changes by somebody else. Whoever has typed something here decides which one counts.

  function compare(): void {
    const now = limitsAt(node);
    if (!now) return;
    for (const c of cells) {
      const stored = c.bound ? null : storedIn(now, c.rule, c.device?.id);
      if (same(stored, c.base)) continue;
      const mine = isEdited(c);
      c.base = stored;
      if (!mine) {
        c.draft = stored && { ...stored };
        drawCell(c);
      } else if (isEdited(c) && !conflicts.includes(c)) conflicts.push(c);
    }
    conflicts = conflicts.filter(isEdited);
    const [c] = conflicts;
    if (!c) return;
    const say = (values: Values | null) => (values ? inWords(c.rule, values) : `as ${host}`);
    notice(html`<div><strong>Somebody else has changed ${c.rule.title}${c.device && ` of ${partsOf(c.device)[0]}`} meanwhile.</strong> Yours is not saved.</div>
      <div>Now: ${say(c.base)}<br />Yours: ${say(c.draft)}</div>
      <div class="chips"><button type="button" class="btn" data-do="mine">Keep mine</button><button type="button" class="btn" data-do="theirs">Use the new one</button></div>`);
  }

  function decide(theirs: boolean): void {
    const c = conflicts.shift();
    if (c && theirs) {
      c.draft = c.base && { ...c.base };
      drawCell(c);
    }
    notice(null);
    compare();
    cancel.focus();
  }

  // Saving

  async function saveAll(): Promise<void> {
    const wrong = cells.find(mistake);
    if (wrong) {
      wrong.checked = true;
      update();
      return find(`[data-field="${mistake(wrong)!.field}"]`, box(wrong)).focus();
    }
    busy = true;
    notice(null);
    update();
    const mine = edited();
    try {
      if (mine.length > 0) {
        await saveLimits(node, mine.map((c): BasedEdit => ({ rule: c.rule, device: c.device?.id, values: c.draft, base: c.base })));
        for (const c of mine) c.base = c.draft && { ...c.draft };
      }
      // Machine by machine. One that fails does not take the others with it.
      const wanted = ticked();
      for (const o of wanted) {
        const { rule, draft } = machine!;
        o.failure = await saveLimits(o.node, [{ rule, values: draft, base: storedIn(limitsAt(o.node)!, rule) }]).then(() => "", errorText);
        update();
      }
      await refresh();
      const failed = wanted.filter((o) => o.failure);
      const good = [...(mine.length > 0 ? [host ?? "the default"] : []), ...wanted.filter((o) => !o.failure).map((o) => o.host)];
      if (failed.length > 0) {
        tried = true;
        for (const o of failed) o.ticked = true;
        notice(html`<div><strong>Not saved for ${failed.map((o) => o.host).join(", ")}.</strong> ${good.length > 0 && `Saved for ${good.join(", ")}.`}</div>`, true);
        find<HTMLDetailsElement>(".others").open = true;
        return;
      }
      done = true;
      dialog.close();
      const what = single ? single.title : `Limits of ${partsOf(marked!)[0]}`;
      toast(`${what} saved for ${good.length > 3 ? `${good[0]} and ${good.length - 1} more` : good.join(", ")}`);
      // The monitor looks at once whether an alert begins or ends.
      setTimeout(() => void refresh(), 1500);
    } catch (e) {
      await refresh();
      if (e instanceof Changed) compare();
      else notice(html`<div><strong>Not saved.</strong> ${errorText(e)}. What you typed is still here.</div>`, true);
    } finally {
      busy = false;
      if (!done) update();
    }
  }

  // Leaving

  function leaveOrAsk(stay: boolean): void {
    foot.hidden = !stay;
    ask.hidden = stay;
    (stay ? cancel : find("[data-do=stay]")).focus();
  }
  function leave(): void {
    if (busy) return;
    if (isDirty()) return leaveOrAsk(false);
    close();
  }
  function close(): void {
    done = true;
    dialog.close();
  }

  // Events

  let pause = 0;
  dialog.addEventListener("input", ({ target }) => {
    const field = target as HTMLInputElement;
    if (field.dataset.tick) others[Number(field.dataset.tick)].ticked = field.checked;
    const c = field.dataset.cell && cells[Number(field.dataset.cell)];
    if (c) {
      c.draft![field.dataset.field!] = field.type === "checkbox" ? field.checked : field.valueAsNumber;
      clearTimeout(pause);
      pause = window.setTimeout(() => {
        c.checked = true;
        update();
      }, 700);
    }
    update();
  });
  dialog.addEventListener("keydown", (event) => {
    // Only the button saves. Somebody who presses Enter may still want to read what changes.
    if (event.key === "Enter" && (event.target as HTMLElement).matches("input")) event.preventDefault();
  });
  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    if (ask.hidden) leave();
    else leaveOrAsk(true);
  });
  // The wheel would change the number in the field instead of scrolling.
  dialog.addEventListener("wheel", ({ target }) => (target as HTMLElement).matches("input:focus") && (target as HTMLElement).blur(), { passive: true });
  find("form").addEventListener("submit", (event) => {
    event.preventDefault();
    if (!busy) void saveAll();
  });
  dialog.addEventListener("click", (event) => {
    const button = (event.target as Element).closest<HTMLElement>("[data-do]");
    if (!button) return;
    const c = cells[Number(button.dataset.cell)];
    const steps: Record<string, () => void> = {
      own: () => {
        c.draft = c.kept ?? { ...(c.base ?? followed(c)) };
        drawCell(c, "input[type=number], input");
      },
      follow: () => {
        [c.kept, c.draft, c.checked] = [c.draft, null, false];
        drawCell(c, "[data-do=own]");
      },
      default: () => {
        c.draft = { ...storedIn(limitsAt(null)!, c.rule)! };
        drawCell(c, "input[type=number], input");
      },
      all: () => others.filter(canGet).forEach((o) => (o.ticked = true)),
      mine: () => decide(false),
      theirs: () => decide(true),
      cancel: leave,
      stay: () => leaveOrAsk(true),
      discard: close,
    };
    steps[button.dataset.do!]();
    if (!done) update();
  });

  const refreshed = () => {
    if (busy || done) return;
    compare();
    update();
  };
  const unloading = (event: Event) => isDirty() && event.preventDefault();
  document.addEventListener("refreshed", refreshed);
  window.addEventListener("beforeunload", unloading);
  dialog.addEventListener("close", () => {
    if (dialog.isConnected) return;
    document.removeEventListener("refreshed", refreshed);
    window.removeEventListener("beforeunload", unloading);
  });

  for (const c of cells) drawCell(c);
  update();
  const mark = dialog.querySelector<HTMLElement>(".marked");
  mark?.scrollIntoView({ block: "nearest" });
  mark?.focus({ preventScroll: true });
}
