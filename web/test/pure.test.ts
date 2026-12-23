import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { flag, html } from "../src/dom.ts";
import {
  changedFields,
  editOverride,
  editPolicy,
  LEVEL_RULES,
  OTHER_RULES,
  policyDifferences,
  readPolicy,
} from "../src/policy.ts";
import { axisTicks, colorSlots, segments, windowSeconds } from "../src/series.ts";

const at = (sec: number) => ({ ts: new Date(sec * 1000).toISOString(), value: 1, min: 1, max: 1 });

test("values are escaped in text and attributes, and html is not escaped twice", () => {
  const name = `<img src=x onerror="a('b')">&`;
  const { text } = html`<b title="${name}">${name}</b>${[html`<i>${1}</i>`, false, null]}`;
  assert.equal(text.match(/</g)?.length, 4);
  assert.ok(!/title="[^"]*[<>'][^"]*"/.test(text));
  assert.ok(text.endsWith("<i>1</i>"));
  assert.equal(html`<input${flag("checked", true)}${flag("disabled", false)}>`.text, "<input checked>");
});

test("an outage is a gap and a slowly polled host is not", () => {
  assert.deepEqual(segments([0, 10, 20, 60, 70].map(at), 10).map((s) => s.length), [3, 2]);
  assert.deepEqual(segments([0, 30, 60, 90].map(at), 10).map((s) => s.length), [4]);
  assert.deepEqual(segments([], 10), []);
});

test("filters do not change the colour of what remains", () => {
  const all = [..."abcdefghijkl"];
  const every = colorSlots(all, all);
  assert.equal(every.get("c"), 2);
  assert.equal(every.get("k"), null);
  const some = colorSlots(all, ["c", "k", "l"]);
  assert.equal(some.get("c"), 2);
  assert.deepEqual([some.get("k"), some.get("l")], [0, 1]);
  // A host without readings leaves its colour to others.
  assert.equal(colorSlots(all, all.slice(1)).get("i"), 0);
});

test("axis values are round and cover the data", () => {
  assert.deepEqual(axisTicks([55, 91], 20, 100), [20, 40, 60, 80, 100]);
  assert.deepEqual(axisTicks([12, 104], 20, 100), [0, 20, 40, 60, 80, 100, 120]);
  assert.deepEqual(axisTicks([450], 0, 100), [0, 100, 200, 300, 400, 500]);
  assert.deepEqual(axisTicks([], 0, 100), [0, 20, 40, 60, 80, 100]);
});

test("windows are read as seconds", () => {
  assert.deepEqual(["15m", "6h", "7d"].map(windowSeconds), [900, 21600, 604800]);
});

const pair = { enabled: true, warn: 80, crit: 90, for_sec: 120 };
const fleet = { cpu_temp: pair, gpu_temp: pair, hysteresis_c: 2, offline_enabled: true } as never;

test("a host keeps only the limits that differ", () => {
  const edited = {
    cpu_temp: { ...pair, warn: 70 },
    gpu_temp: { ...pair },
    hysteresis_c: 0,
    offline_enabled: false,
  } as never;
  const diff = policyDifferences(fleet, edited);
  assert.deepEqual(diff, { cpu_temp: { warn: 70 }, hysteresis_c: 0, offline_enabled: false });
  assert.deepEqual(changedFields(diff), ["cpu_temp.warn", "hysteresis_c", "offline_enabled"]);
  assert.deepEqual(policyDifferences(fleet, fleet), {});
});

test("an empty limit is an error and never a zero", () => {
  const form = (inputs: object[]) => ({ querySelectorAll: () => inputs }) as never;
  const warn = { type: "number", name: "cpu_temp.warn", valueAsNumber: 70 };
  const on = { type: "checkbox", name: "cpu_temp.enabled", checked: true };
  const margin = { type: "number", name: "hysteresis_c", valueAsNumber: 2 };
  assert.deepEqual(readPolicy(form([on, warn, margin])), {
    cpu_temp: { enabled: true, warn: 70 },
    hysteresis_c: 2,
  });
  assert.throws(() => readPolicy(form([{ ...warn, valueAsNumber: NaN }])), /needs a number/);
});

test("saving changes only what was edited, whatever happened to the limits meanwhile", () => {
  // The form showed `fleet`. Then somebody else changed the limits for all hosts.
  const shown = { cpu_temp: pair, gpu_temp: pair, hysteresis_c: 2 } as never;
  const now = { cpu_temp: { ...pair, warn: 70 }, gpu_temp: { ...pair, crit: 85 }, hysteresis_c: 2 } as never;
  const edits = policyDifferences(shown, { cpu_temp: pair, gpu_temp: { ...pair, warn: 60 }, hysteresis_c: 2 } as never);

  assert.deepEqual(editOverride({}, now, edits), { gpu_temp: { warn: 60 } });
  assert.deepEqual(editPolicy(now, edits), {
    cpu_temp: { ...pair, warn: 70 },
    gpu_temp: { ...pair, warn: 60, crit: 85 },
    hysteresis_c: 2,
  });

  // Own limits that were not touched stay. One set back to the value for all is dropped.
  const own = { cpu_temp: { warn: 65, crit: null }, gpu_temp: { warn: 50 }, hysteresis_c: 1 } as never;
  const back = { gpu_temp: { warn: 80 }, hysteresis_c: 3 } as never;
  assert.deepEqual(editOverride(own, now, back), { cpu_temp: { warn: 65 }, hysteresis_c: 3 });
});

test("every limit can be edited on the page", () => {
  const shown = [
    ...LEVEL_RULES.flatMap((r) => [r.key, ...(r.fields ?? []).map((f) => f.key)]),
    ...OTHER_RULES.flatMap((r) => [...(r.enabled ? [r.enabled] : []), ...r.fields.map((f) => f.key)]),
  ].sort();
  const types = readFileSync(new URL("../src/protocol.gen.ts", import.meta.url), "utf8");
  const policy = /export interface AlarmPolicy \{([^}]*)\}/.exec(types)?.[1] ?? "";
  const known = [...policy.matchAll(/^  (\w+)\??:/gm)].map((m) => m[1]).sort();
  assert.ok(known.length > 20);
  assert.deepEqual(shown, known);
});
