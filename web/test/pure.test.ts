import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { addressOf, readAddress } from "../src/address.ts";
import { tally, tallyText } from "../src/alarms.ts";
import { diskAlert, diskSources, fullest, fullness, shortened, size } from "../src/disks.ts";
import { flag, html } from "../src/dom.ts";
import { isEdited } from "../src/forms.ts";
import {
  changedFields,
  editOverride,
  editPolicy,
  GROUPS,
  LEVEL_RULES,
  OTHER_RULES,
  policyDifferences,
  readPolicy,
} from "../src/policy.ts";
import { axisTicks, colorSlots, periods, retryAfter, segments, since, windowSeconds } from "../src/series.ts";
import { SOURCE_URL } from "../src/source.ts";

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

test("what has an alert never hides among the grey lines", () => {
  const all = [..."abcdefghijkl"];
  const slots = colorSlots(all, all, ["k"]);
  // It takes the colour of the last one without an alert. All others keep theirs.
  assert.equal(slots.get("k"), 7);
  assert.equal(slots.get("h"), null);
  assert.deepEqual([..."abcdefg"].map((key) => slots.get(key)), [0, 1, 2, 3, 4, 5, 6]);
  // One with a colour already keeps it.
  assert.deepEqual([...colorSlots(all, all, ["b"])], [...colorSlots(all, all)]);
  // Nobody with an alert loses a colour to another.
  const many = colorSlots(all, all, [..."efghijkl"]);
  assert.ok([..."efghijkl"].every((key) => many.get(key) !== null));
  assert.equal(new Set([..."efghijkl"].map((key) => many.get(key))).size, 8);
  assert.equal([...colorSlots(all, all, all).values()].filter((slot) => slot !== null).length, 8);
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

test("limits stand in groups, and none is left out", () => {
  const rules = [...LEVEL_RULES, ...OTHER_RULES];
  assert.deepEqual(new Set(rules.map((r) => r.group)), new Set(Object.keys(GROUPS)));
  const disks = rules.filter((r) => r.group === "disks").map((r) => r.title);
  assert.deepEqual(disks, ["Disk space", "Disk inodes", "NVMe temperature", "Disk not mounted"]);
});

const disk = (id: string, path: string, used_pct: number | null, removable = false) =>
  ({ id, path, path_key: id, used_pct, removable }) as never;
const hostWith = (host: string, items: never[], drives: never[] = []) =>
  ({ host, status: "online", filesystems: { items }, nvme: { items: drives } }) as never;
const diskFull = (host: string, device_id: string, severity: string) =>
  ({ host, device_id, severity, kind: "disk_space", device: "/home/…" }) as never;

test("sizes have a unit that fits", () => {
  const gib = 1024 ** 3;
  assert.deepEqual(
    [0, 25 * 1024 ** 2, gib, 41.2 * gib, 1023 * gib, 20 * 1024 * gib].map(size),
    ["0.0 MiB", "25.0 MiB", "1.0 GiB", "41.2 GiB", "1023.0 GiB", "20.0 TiB"]
  );
});

test("a disk is 100 % full only when nothing is left", () => {
  assert.deepEqual([0, 44.4, 98.96, 99.0, 99.97, 100].map(fullness), ["0%", "44%", "99%", "99.0%", "99.9%", "100%"]);
});

test("a long path keeps its beginning and end", () => {
  assert.equal(shortened("/srv/data"), "/srv/data");
  const short = shortened(`/srv/${"x".repeat(100)}/data`);
  assert.equal([...short].length, 36);
  assert.ok(short.startsWith("/srv/") && short.endsWith("/data"));
});

test("a disk has a colour only because of its own alert", () => {
  const alerts = [diskFull("a", "1", "critical")];
  // The same path on the page, but another disk. And 99 % says nothing by itself.
  assert.equal(diskAlert(alerts, "a", "disk_space", "2"), null);
  assert.equal(diskAlert(alerts, "b", "disk_space", "1"), null);
  assert.equal(diskAlert(alerts, "a", "disk_inodes", "1"), null);
  assert.equal(diskAlert(alerts, "a", "disk_space", "1"), "critical");
});

test("the card shows the disk that needs attention", () => {
  const hosts = [
    hostWith("a", [disk("1", "/", 40), disk("2", "/large", 99), disk("usb", "/stick", 100, true)]),
    hostWith("b", [disk("3", "/small", 91), disk("4", "/tiny", 95), disk("5", "/closed", null)]),
    { host: "old", status: "online" } as never,
  ];
  assert.equal(fullest(hosts, [])?.disk.path, "/large");
  assert.equal(fullest(hosts, [diskFull("b", "3", "warning")])?.disk.path, "/small");
  const both = [diskFull("b", "3", "warning"), diskFull("b", "4", "critical")];
  assert.deepEqual([fullest(hosts, both)?.disk.path, fullest(hosts, both)?.level], ["/tiny", "critical"]);
  assert.equal(fullest([], []), undefined);
});

test("lines of a disk chart are told apart by identity", () => {
  const hosts = [
    hostWith("a", [disk("1", "/home/…", 40), disk("2", "/home/…", 50), disk("usb", "/stick", 9, true)], [
      { id: "n1", name: "nvme0" } as never,
    ]),
  ];
  const used = diskSources(hosts, "disk_used_pct");
  assert.deepEqual(used.map((s) => s.key), ["a/disk_used_pct/1", "a/disk_used_pct/2"]);
  assert.deepEqual(used.map((s) => s.disk), ["1", "2"]);
  assert.deepEqual(diskSources(hosts, "nvme_temp_c").map((s) => s.label), ["a nvme0"]);
});

test("the page offers the source code at the address of the repository", () => {
  const cargo = readFileSync(new URL("../../Cargo.toml", import.meta.url), "utf8");
  assert.equal(SOURCE_URL, /^repository = "(.+)"$/m.exec(cargo)?.[1]);
});

test("no period goes further back than readings are kept", () => {
  assert.deepEqual(periods(30), ["15m", "1h", "6h", "24h", "7d", "30d"]);
  assert.deepEqual(periods(1), ["15m", "1h", "6h", "24h"]);
  assert.deepEqual(periods(45).slice(-2), ["30d", "45d"]);
  // The monitor answers for at most 90 days.
  assert.deepEqual(periods(365).slice(-2), ["30d", "90d"]);
});

test("a host has its own address, and alert messages link to it", () => {
  assert.deepEqual(readAddress("?host=rig+%3C1%3E+%26+co"), { view: "host", host: "rig <1> & co" });
  assert.deepEqual(readAddress(""), { view: "dashboard", host: null });
  assert.deepEqual(readAddress("?view=alerts"), { view: "alerts", host: null });
  for (const wrong of ["?view=nothing", "?view=toString", "?view=host", "?host="]) {
    assert.deepEqual(readAddress(wrong), { view: "dashboard", host: null }, wrong);
  }
  for (const [view, host] of [["host", "rig <1> & co"], ["settings", null], ["dashboard", null]] as const) {
    const address = addressOf(view, host);
    assert.deepEqual(readAddress(new URL(address, "http://monitor").search), { view, host });
  }
});

test("alarms are counted by severity, and silenced ones apart", () => {
  const alarm = (severity: string, silenced = false) => ({ severity, silenced }) as never;
  const some = tally([alarm("critical"), alarm("warning"), alarm("warning"), alarm("critical", true)]);
  assert.deepEqual(some, { critical: 1, warning: 2, silenced: 1 });
  assert.equal(tallyText(some), "1 critical · 2 warnings · 1 muted");
  assert.equal(tallyText(tally([alarm("warning")])), "1 warning");
  assert.equal(tallyText(tally([])), "");
});

test("a history that cannot be loaded is asked for less and less often", () => {
  assert.deepEqual([1, 2, 3, 4, 5, 50].map(retryAfter), [10, 20, 40, 80, 120, 120]);
});

test("lines that could not be updated lose what is older than the period", () => {
  const line = { key: "a", label: "a", bucketSec: 10, points: [10, 20, 30].map(at) };
  assert.deepEqual(since([line], 20_000)[0].points, [20, 30].map(at));
  assert.equal(line.points.length, 3);
});

test("a form counts as edited only while something differs from how it was drawn", () => {
  const text = { tagName: "INPUT", type: "number", name: "warn", value: "80", defaultValue: "80" };
  const box = { tagName: "INPUT", type: "checkbox", name: "on", checked: true, defaultChecked: true, value: "on", defaultValue: "on" };
  const options = [{ value: "tls", defaultSelected: false }, { value: "none", defaultSelected: false }];
  const select = { tagName: "SELECT", name: "encryption", value: "tls", options };
  const edited = (...elements: object[]) => isEdited({ elements } as never);
  assert.equal(edited(text, box, select), false);
  assert.equal(edited({ ...text, value: "72" }), true);
  assert.equal(edited({ ...box, checked: false }), true);
  // Without a chosen option the browser shows the first.
  assert.equal(edited({ ...select, value: "none" }), true);
  assert.equal(edited({ ...select, value: "none", options: [options[0], { ...options[1], defaultSelected: true }] }), false);
  // What has no name is not saved either, such as the choice of the machine.
  assert.equal(edited({ ...text, name: "", value: "72" }), false);
});
