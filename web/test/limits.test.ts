import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  differing,
  levelOf,
  limitAt,
  outlook,
  same,
  standing,
  storedIn,
  updateWith,
  valuesOf,
  type Alert,
  type Reading,
} from "../src/limits.ts";
import {
  brief,
  GROUPS,
  inWords,
  lasts,
  whatDiffers,
  machineValues,
  ownValues,
  problemWith,
  ruleAbout,
  ruleOf,
  RULES,
  withMachine,
  withOwn,
  type Values,
} from "../src/policy.ts";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const types = read("../src/protocol.gen.ts");
/** The fields of a type with the names of their own types. */
const fieldsOf = (type: string) => {
  const body = new RegExp(`export interface ${type} \\{([^}]*)\\}`).exec(types)?.[1] ?? "";
  return new Map([...body.matchAll(/^  (\w+)\??: (\w+)/gm)].map((m) => [m[1], m[2]]));
};
/** Every value in a type, such as `cpu_temp.warn`. */
const placesIn = (type: string): string[] =>
  [...fieldsOf(type)].flatMap(([key, of]) => (/^[A-Z]/.test(of) ? placesIn(of).map((p) => `${key}.${p}`) : [key]));

const pair = (warn: number, crit: number, enabled = true) => ({ enabled, warn, crit, for_sec: 120 });
const policy = {
  cpu_temp: pair(80, 90),
  gpu_temp: pair(80, 85),
  disk_used_pct: pair(90, 95),
  disk_free_warn_gib: 50,
  disk_free_crit_gib: 20,
  disk_not_mounted_enabled: true,
  gpu_usage_idle_enabled: false,
  gpu_usage_idle_below_pct: 5,
  gpu_usage_idle_for_sec: 1800,
  cpu_usage_idle: { enabled: false, below_pct: 5, for_sec: 1800 },
  hysteresis_c: 2,
  hysteresis_pct: 3,
  renotify_interval_min: 60,
} as never;
const machine = (devices: object[] = []) => ({ node_id: 1, host: "atlas", revision: "r1", policy, devices }) as never;
const card = (id: string, own: object = {}) => ({ id, kind: "gpu", name: `GPU ${id}`, own });

// ---------- The rules ----------

test("every limit of a machine and of a device can be changed on the page", () => {
  const known = placesIn("AlarmPolicy");
  assert.ok(known.length > 50);
  assert.deepEqual(RULES.flatMap((r) => Object.values(r.places)).sort(), known.sort());

  const ofDevices = RULES.filter((r) => r.device);
  assert.deepEqual(
    ofDevices.flatMap((r) => Object.values(r.ownPlaces ?? r.places)).sort(),
    placesIn("DeviceRules").sort()
  );
  // Each number has a field, and the switch is the only thing that has none.
  for (const rule of RULES) {
    const names = [...rule.fields, ...(rule.free?.fields ?? [])].map((f) => f.name);
    assert.deepEqual(new Set(["enabled", ...names]), new Set(["enabled", ...Object.keys(rule.places)]), rule.id);
  }
});

test("rules stand in groups, and every kind of alert leads to one", () => {
  assert.deepEqual(new Set(RULES.map((r) => r.group)), new Set(Object.keys(GROUPS)));
  assert.equal(new Set(RULES.map((r) => r.id)).size, RULES.length);
  const kinds = /export type AlertConditionKind = (.*);/.exec(types)![1].match(/\w+/g)!;
  assert.deepEqual(RULES.flatMap((r) => r.kinds).sort(), kinds.sort());
  assert.equal(ruleAbout("gpu_vram_usage" as never).title, "GPU VRAM use");
});

test("a rule of a device has the same values as that of a machine, in another shape", () => {
  const space = ruleOf("disk_space");
  const values = machineValues(space, policy);
  assert.deepEqual(values, { enabled: true, warn: 90, crit: 95, for_sec: 120, free_warn: 50, free_crit: 20 });

  assert.equal(ownValues(space, {}), null);
  const own = withOwn(space, {}, { ...values, warn: 97, crit: 99 });
  assert.deepEqual(own, { disk_space: { used_pct: pair(97, 99), free_warn_gib: 50, free_crit_gib: 20 } });
  assert.deepEqual(ownValues(space, own), { ...values, warn: 97, crit: 99 });
  assert.deepEqual(withOwn(space, own, null), {});

  const idle = { enabled: true, below: 3, for_sec: 60 };
  assert.deepEqual(withOwn(ruleOf("gpu_usage_idle"), own, idle), {
    ...own,
    gpu_usage_idle: { enabled: true, below_pct: 3, for_sec: 60 },
  });
  assert.deepEqual(withOwn(ruleOf("disk_not_mounted"), {}, { enabled: false }), { disk_not_mounted_enabled: false });
  assert.deepEqual(ownValues(ruleOf("disk_not_mounted"), { disk_not_mounted_enabled: false }), { enabled: false });

  const changed = withMachine(space, policy, { ...values, free_warn: 40 });
  assert.deepEqual(changed, { ...(policy as object), disk_free_warn_gib: 40 });
  // What was read stays as it is.
  assert.equal((policy as { disk_free_warn_gib: number }).disk_free_warn_gib, 50);
});

test("a mistake is named at the field that has it", () => {
  const cpu = ruleOf("cpu_temp");
  const good = machineValues(cpu, policy);
  const wrong = (values: Values, rule = cpu) => problemWith(rule, values);
  assert.equal(wrong(good), null);
  assert.deepEqual(wrong({ ...good, warn: NaN }), { field: "warn", text: "Warning: enter a number." });
  assert.deepEqual(wrong({ ...good, crit: 151 }), { field: "crit", text: "Critical: from 0 to 150." });
  assert.deepEqual(wrong({ ...good, for_sec: 1.5 }), { field: "for_sec", text: "Must last: enter a whole number." });
  assert.equal(wrong({ ...good, warn: 90 })?.text, "The warning (90) must be below the critical limit (90).");
  assert.equal(wrong({ ...good, warn: 90 })?.field, "warn");

  const space = ruleOf("disk_space");
  const free = (free_warn: number, free_crit: number) =>
    wrong({ ...machineValues(space, policy), free_warn, free_crit }, space);
  assert.equal(free(0, 0), null);
  for (const [warn, crit] of [[20, 50], [20, 20], [0, 5], [20, 0]]) {
    assert.equal(free(warn, crit)?.field, "free_crit", `${warn} and ${crit}`);
  }
});

test("limits are said in few words, and in full", () => {
  const short = (id: string, change: Values = {}) =>
    brief(ruleOf(id), { ...machineValues(ruleOf(id), policy), ...change });
  assert.equal(short("cpu_temp"), "80 / 90 °C");
  assert.equal(short("cpu_temp", { enabled: false }), "Off");
  assert.equal(short("disk_space"), "90 / 95%");
  assert.equal(short("gpu_usage_idle", { enabled: true }), "below 5%");
  assert.equal(short("cpu_usage_idle", { enabled: true }), "below 5%");
  assert.equal(short("disk_not_mounted"), "On");
  assert.equal(short("recovery"), "2 °C, 3%, every 60 min");
  assert.equal(short("recovery", { remind: 0 }), "2 °C, 3%, no reminders");
  const long = (id: string) => inWords(ruleOf(id), machineValues(ruleOf(id), policy));
  assert.equal(long("cpu_temp"), "80 / 90 °C, for 2 min");
  assert.equal(long("disk_space"), "90 / 95%, at most 50 / 20 GiB free, for 2 min");
  assert.equal(long("gpu_usage_idle"), "off");
  // What somebody entered is never rounded.
  assert.deepEqual([0, 60, 90, 120, 150, 3600, 5400, 7200].map(lasts), ["0 s", "60 s", "90 s", "2 min", "150 s", "1 h", "90 min", "2 h"]);
});

// ---------- Machines and devices ----------

test("only the part of the default that differs is said", () => {
  const said = (id: string, change: object) => {
    const usual = machineValues(ruleOf(id), policy);
    return whatDiffers(ruleOf(id), usual, { ...usual, ...change });
  };
  assert.equal(said("gpu_temp", {}), "");
  assert.equal(said("gpu_temp", { warn: 70 }), "80 / 85 °C");
  assert.equal(said("gpu_temp", { for_sec: 2 }), "for 2 min");
  assert.equal(said("gpu_temp", { warn: 70, for_sec: 2 }), "80 / 85 °C, for 2 min");
  assert.equal(said("gpu_temp", { enabled: false }), "80 / 85 °C, for 2 min");
  assert.equal(said("disk_space", { free_warn: 10 }), "at most 50 / 20 GiB free");
  assert.equal(said("gpu_usage_idle", { enabled: true }), "off");
});

test("a device has its own rule, and otherwise that of its machine", () => {
  const limits = machine([card("a", { gpu_temp: pair(70, 75) }), card("b")]);
  const gpu = ruleOf("gpu_temp");
  assert.equal(valuesOf(limits, gpu).warn, 80);
  assert.equal(valuesOf(limits, gpu, "a").warn, 70);
  assert.equal(valuesOf(limits, gpu, "b").warn, 80);
  assert.equal(valuesOf(limits, gpu, "unknown").warn, 80);
  assert.equal(storedIn(limits, gpu, "a")?.warn, 70);
  assert.equal(storedIn(limits, gpu, "b"), null);
  assert.equal(storedIn(limits, gpu)?.warn, 80);
});

test("saving replaces the edited rules and leaves everything else as it is now", () => {
  const limits = machine([card("a", { gpu_temp: pair(70, 75), gpu_vram_pct: pair(50, 60) }), card("b"), card("c", { gpu_temp: pair(60, 65) })]);
  const gpu = ruleOf("gpu_temp");
  const update = updateWith(limits, [
    { rule: gpu, values: { ...valuesOf(limits, gpu), warn: 82 } },
    { rule: gpu, device: "a", values: null },
    { rule: gpu, device: "b", values: { ...valuesOf(limits, gpu), warn: 75 } },
  ]);
  assert.equal(update.revision, "r1");
  assert.deepEqual(update.policy, { ...(policy as object), gpu_temp: pair(82, 85) });
  assert.deepEqual(update.devices, [
    { id: "a", own: { gpu_vram_pct: pair(50, 60) } },
    { id: "b", own: { gpu_temp: pair(75, 85) } },
    { id: "c", own: { gpu_temp: pair(60, 65) } },
  ]);
  // A device that follows its machine in everything is not listed.
  assert.deepEqual(updateWith(machine([card("b")]), []).devices, []);
});

test("rules that differ from the defaults are found", () => {
  const defaults = { revision: "d", policy: withMachine(ruleOf("cpu_temp"), policy, { ...pair(70, 90) }) } as never;
  // This test has only some of the rules.
  const some = RULES.filter((r) => ["cpu_temp", "gpu_temp", "disk_space", "recovery"].includes(r.id));
  assert.deepEqual(differing(machine(), defaults, some).map((r) => r.id), ["cpu_temp"]);
  assert.ok(same(null, null) && !same(null, { warn: 1 }) && same({ warn: 1 }, { warn: 1 }) && !same({ warn: 1 }, { warn: 2 }));
});

// ---------- What a change does ----------

test("the page expects the same of an alert as the monitor does", () => {
  const cases = JSON.parse(read("../../crates/monitor/src/tests/fixtures/levels.json"));
  assert.ok(cases.length > 10);
  const GIB = 1024 ** 3;
  for (const { what, rule: id, steps } of cases) {
    const rule = ruleOf(id);
    let alert: Alert | null = null;
    for (const [i, step] of steps.entries()) {
      const values: Values = { enabled: true, ...step.limits };
      const reading =
        step.size_gib === undefined
          ? { value: step.value }
          : { value: 100 * (1 - step.free_gib / step.size_gib), free: step.free_gib * GIB, usable: step.size_gib * GIB };
      const level = levelOf(rule, values, reading, { hysteresis_c: 2, hysteresis_pct: 3 }, alert);
      assert.equal(level, step.level, `${what}, step ${i}`);
      alert = level && { severity: level, threshold: limitAt(rule, values, level, reading) };
    }
  }
});

test("a reading that is not there says nothing", () => {
  const margins = { hysteresis_c: 2, hysteresis_pct: 3 };
  const values = machineValues(ruleOf("cpu_temp"), policy);
  assert.equal(levelOf(ruleOf("cpu_temp"), values, { value: null }, margins, null), null);
  // It does not end an alert either.
  const alert: Alert = { severity: "critical", threshold: 90 };
  assert.equal(levelOf(ruleOf("cpu_temp"), values, { value: null }, margins, alert), "critical");
  assert.equal(levelOf(ruleOf("cpu_temp"), { ...values, enabled: false }, { value: null }, margins, alert), null);
});

test("a card that sleeps is neither hot nor idle", () => {
  const margins = { hysteresis_c: 2, hysteresis_pct: 3 };
  const asleep = { value: 0, asleep: true };
  const idle = { enabled: true, below: 5, for_sec: 60 };
  assert.equal(levelOf(ruleOf("gpu_usage_idle"), idle, asleep, margins, { severity: "warning" }), null);
  assert.equal(levelOf(ruleOf("gpu_temp"), machineValues(ruleOf("gpu_temp"), policy), asleep, margins, { severity: "critical" }), null);
});

test("the distance to the next limit is said in words", () => {
  const at = (id: string, reading: Reading, change: Values = {}) =>
    standing(ruleOf(id), { ...machineValues(ruleOf(id), policy), ...change }, reading);
  assert.deepEqual(at("cpu_temp", { value: 63.2 }), { level: null, text: "16.8 °C below the warning" });
  assert.deepEqual(at("cpu_temp", { value: 83.1 }), { level: "warning", text: "3.1 °C above the warning" });
  assert.deepEqual(at("cpu_temp", { value: 90 }), { level: "critical", text: "at the critical limit" });
  assert.deepEqual(at("cpu_temp", { value: 95 }, { enabled: false }), { level: null, text: "the rule is off" });
  assert.equal(at("gpu_usage_idle", { value: 3 }, { enabled: true }).text, "below the limit");
  assert.equal(at("gpu_usage_idle", { value: 40 }, { enabled: true }).text, "above the limit");
  assert.deepEqual(at("cpu_usage_idle", { value: 3 }, { enabled: true }), { level: "warning", text: "below the limit" });
  const GIB = 1024 ** 3;
  const disk = (used: number, free: number) => ({ value: used, free: free * GIB, usable: (free * GIB) / (1 - used / 100) });
  assert.equal(at("disk_space", disk(61, 700)).text, "29 points below the warning");
  assert.equal(at("disk_space", disk(96, 89.4)).text, "no alert, because 89.4 GiB are free");
  assert.deepEqual(at("disk_space", disk(97, 15)), { level: "critical", text: "1 point above the critical limit" });
});

test("the page says what saving does to an alert", () => {
  const cpu = ruleOf("cpu_temp");
  const margins = { hysteresis_c: 2, hysteresis_pct: 3 };
  const say = (value: number | null, change: Values, alert: Alert | null, edited = true) =>
    outlook(cpu, { ...machineValues(cpu, policy), ...change }, { value }, margins, alert, edited);
  const warning: Alert = { severity: "warning", threshold: 80 };
  const critical: Alert = { severity: "critical", threshold: 90 };
  assert.deepEqual(say(83, { warn: 85 }, warning), { good: true, text: "Saving this ends the alert." });
  assert.equal(say(81, { warn: 82 }, warning)?.text, "Saving this ends the alert.");
  assert.equal(say(83, { enabled: false }, warning)?.text, "Saving this ends the alert.");
  assert.equal(say(92, { crit: 95 }, critical)?.text, "Saving this turns the alert into a warning.");
  assert.deepEqual(say(72, { warn: 70 }, null), { good: false, text: "You get an alert if it stays there for 2 min." });
  assert.equal(say(72, { warn: 70, for_sec: 0 }, null)?.text, "You get an alert at the next reading.");
  assert.equal(say(83, { warn: 70, crit: 82 }, warning)?.text, "The alert becomes critical if it stays there for 2 min.");
  // The margin holds it.
  assert.equal(say(79, {}, warning, false)?.text, "The alert stays until it is below 78 °C.");
  assert.equal(say(63, { warn: 75 }, null), null);
  // Nothing was changed, or nothing is known.
  assert.equal(say(83, {}, null, false), null);
  assert.equal(say(77, {}, warning, false), null);
  assert.equal(say(null, { warn: 85 }, warning), null);
});
