import assert from "node:assert/strict";
import { test } from "node:test";
import { asShown, chosen, firstDirection, inOrder, inWords, kept, reversed, sorted, type Column } from "../src/sort.ts";

interface Row {
  name: string;
  temp?: number | null;
  silent?: boolean;
}

const name: Column<Row> = { id: "name", label: "Host", by: "host", kind: "text", value: (r) => r.name };
const temp: Column<Row> = { id: "temp", label: "CPU", by: "CPU temperature", kind: "number", reading: true, value: (r) => asShown(r.temp, 1) };
const silent = (r: Row) => !!r.silent;
const names = (rows: Row[]) => rows.map((r) => r.name).join(" ");

test("numbers in names count as numbers, and capitals do not matter", () => {
  const rows = ["node10", "Node2", "atlas", "node1"].map((name) => ({ name }));
  assert.equal(names(sorted(rows, name, "asc")), "atlas node1 Node2 node10");
  assert.equal(names(sorted(rows, name, "desc")), "node10 Node2 node1 atlas");
  assert.equal(names(rows), "node10 Node2 atlas node1", "the data keeps its order");
});

test("old and missing readings stay below current ones in both directions", () => {
  const rows: Row[] = [
    { name: "none", temp: null },
    { name: "offline-hot", temp: 97, silent: true },
    { name: "cool", temp: 40 },
    { name: "offline-cool", temp: 30, silent: true },
    { name: "zero", temp: 0 },
    { name: "hot", temp: 80 },
    { name: "offline-none", silent: true },
  ];
  assert.equal(names(sorted(rows, temp, "desc", silent)), "hot cool zero offline-hot offline-cool none offline-none");
  assert.equal(names(sorted(rows, temp, "asc", silent)), "zero cool hot offline-cool offline-hot none offline-none");
  // Only readings grow old. A name does not.
  assert.equal(names(sorted(rows.slice(0, 3), name, "asc", silent)), "cool none offline-hot");
});

test("what cannot be compared counts as missing", () => {
  const time: Column<Row> = { ...temp, value: (r) => Date.parse(r.name) };
  const rows = ["never", "2026-01-02", "2026-01-01"].map((name) => ({ name }));
  assert.equal(names(sorted(rows, time, "asc")), "2026-01-01 2026-01-02 never");
  const rowsOfText = ["", "b", "a"].map((name) => ({ name }));
  assert.equal(names(sorted(rowsOfText, name, "desc")), "b a ");
});

test("rows that look equal keep their places, whatever the direction", () => {
  const rows: Row[] = [
    { name: "a", temp: 50.04 },
    { name: "b", temp: 49.96 },
    { name: "c", temp: 50.01 },
    { name: "d", temp: 60 },
  ];
  assert.equal(names(sorted(rows, temp, "desc")), "d a b c");
  assert.equal(names(sorted(rows, temp, "asc")), "a b c d");
  assert.deepEqual([asShown(49.96, 1), asShown(17.4), asShown(null), asShown(undefined), asShown(0)], [50, 17, null, null, 0]);
});

test("equal rows follow the usual order of the table, also when the order is reversed", () => {
  const rows: Row[] = [
    { name: "node10", temp: 50 },
    { name: "node2", temp: 50 },
    { name: "atlas", temp: 60 },
    { name: "node3", temp: null },
    { name: "ember", temp: null },
  ];
  const by = (direction: "asc" | "desc") => names(inOrder(rows, [name, temp], { column: "temp", direction }));
  assert.equal(by("desc"), "atlas node2 node10 ember node3");
  assert.equal(by("asc"), "node2 node10 atlas ember node3");
  assert.equal(names(inOrder(rows, [name, temp], undefined)), "atlas ember node2 node3 node10");
});

test("an order that rests keeps its rows, and new ones go to the end", () => {
  const rows = ["new", "a", "b", "newer", "c"].map((name) => ({ name }));
  assert.equal(names(kept(rows, ["c", "gone", "a", "b"], (r) => r.name)), "c a b new newer");
});

test("without a valid choice, the first column sorts", () => {
  const columns = [name, temp];
  assert.deepEqual(chosen(columns, undefined), { column: name, direction: "asc" });
  assert.deepEqual(chosen(columns, { column: "temp", direction: "asc" }), { column: temp, direction: "asc" });
  // Such as the tags of hosts, which are only a column while there are any.
  assert.deepEqual(chosen(columns, { column: "tags", direction: "desc" }), { column: name, direction: "asc" });
});

test("the first click shows what matters most, and the next one the opposite", () => {
  const first = (kind: Column<Row>["kind"]) => {
    const column = { ...name, kind };
    const direction = firstDirection(column);
    return [inWords(column, direction), inWords(column, reversed(direction))];
  };
  assert.deepEqual(first("number"), ["highest first", "lowest first"]);
  assert.deepEqual(first("text"), ["A to Z", "Z to A"]);
  assert.deepEqual(first("badness"), ["worst first", "worst last"]);
  assert.deepEqual(first("space"), ["least first", "most first"]);
  assert.deepEqual(first("count"), ["most first", "fewest first"]);
  assert.deepEqual(first("position"), ["lowest first", "highest first"]);
  assert.deepEqual(first("past"), ["newest first", "oldest first"]);
  assert.deepEqual(first("future"), ["soonest first", "latest first"]);
  assert.deepEqual(first("duration"), ["longest first", "shortest first"]);
  assert.deepEqual(first("permission"), ["allowed first", "not allowed first"]);
});
