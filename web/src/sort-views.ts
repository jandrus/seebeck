/** Tables that can be sorted: their heads, the bar that stands for the head on a phone, and their rows. */
import { html, type Html } from "./dom";
import { chosen, firstDirection, inOrder, inWords, kept, reversed, type Choice, type Column, type Direction } from "./sort";
import { state } from "./state";

export interface Table<Row> {
  id: string;
  /** Its title on the page. */
  name: string;
  /** The first column gives the order without a choice. */
  columns: Column<Row>[];
  rows: Row[];
  /** Stays the same when readings change. */
  keyOf: (row: Row) => string;
  /** Whether the readings of a row are not current. */
  silent?: (row: Row) => boolean;
}

/** Two arrows of thin lines. The filled triangle already marks a reading with an alert. */
const ARROWS: Record<Direction, string> = { desc: "M4 1v8M1 6l3 3 3-3", asc: "M4 9V1M1 4l3-3 3 3" };
const arrow = (direction: Direction): Html => html`<svg class="sort-arrow" width="8" height="10" viewBox="0 0 8 10" fill="none"
  stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${ARROWS[direction]}"/></svg>`;

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);
const choiceOf = <Row>(table: Table<Row>) => chosen(table.columns, state.sort[table.id]);
/** One row or none has no order. */
const hasOrder = <Row>(table: Table<Row>) => table.rows.length > 1;

/** What `chooseOrder` needs to know about an order. */
const orderOf = <Row>(column: Column<Row>, direction: Direction) => `${column.id} ${direction}`;
const spoken = <Row>(table: Table<Row>, column: Column<Row>, direction: Direction) =>
  `${table.name} sorted by ${column.by}, ${inWords(column, direction)}`;

/** Draws the head of a column by its id. */
export function headOf<Row>(table: Table<Row>): (id: string) => Html {
  const now = choiceOf(table);
  return (id) => {
    const column = table.columns.find((c) => c.id === id)!;
    if (!hasOrder(table)) return html`<th>${column.label}</th>`;
    const active = column === now.column;
    const first = firstDirection(column);
    const next = active ? reversed(now.direction) : first;
    return html`<th class="sorts"${active && html` aria-sort="${now.direction === "asc" ? "ascending" : "descending"}"`}><button type="button" class="sort-btn" data-action="sort"
      data-table="${table.id}" data-order="${orderOf(column, next)}" data-says="${spoken(table, column, next)}" data-key="sort-${table.id}-${id}"
      title="Sort by ${column.by}, ${inWords(column, next)}"><span>${column.label}${arrow(active ? now.direction : first)}</span></button></th>`;
  };
}

/** The same choice for a phone, where a table has no head. A part of its own, so that a refresh does not close the open list. */
export function sortBar<Row>(table: Table<Row>): Html {
  if (!hasOrder(table)) return html``;
  const { column, direction } = choiceOf(table);
  const next = reversed(direction);
  const offered = table.columns.filter((c) => !c.notOnPhone || c === column);
  return html`<div class="var-chip"><label for="sort-${table.id}">Sort by</label>
      <select id="sort-${table.id}" aria-label="Sort ${table.name} by" data-change="sort" data-table="${table.id}" data-key="sortBy-${table.id}">
        ${offered.map((c) => {
          const first = firstDirection(c);
          return html`<option value="${orderOf(c, first)}" data-says="${spoken(table, c, first)}"${c === column && html` selected`}>${capital(c.by)}</option>`;
        })}
      </select></div>
    <button type="button" class="btn" data-action="sort" data-table="${table.id}" data-order="${orderOf(column, next)}" data-says="${spoken(table, column, next)}"
      data-key="sortDirection-${table.id}" title="Change to ${inWords(column, next)}">${arrow(direction)}<span class="only-spoken">Order: </span>${capital(inWords(column, direction))}</button>`;
}

/** The places for a table and its bar in the frame of a page. Its live parts are `name` and `nameSort`. */
export const tablePlace = (name: string): Html => html`<div class="sort-bar" data-live="${name}Sort"></div>
  <div class="table-wrap" data-live="${name}"></div>`;

/** Takes the choice from a head, the list or the button of the bar. Returns what a screen reader says about it. */
export function chooseOrder(el: HTMLElement): string {
  const source = el instanceof HTMLSelectElement ? el.selectedOptions[0]! : el;
  const [column, direction] = (el instanceof HTMLSelectElement ? el.value : el.dataset.order!).split(" ") as [string, Direction];
  const choice: Choice = { column, direction };
  state.sort[el.dataset.table!] = choice;
  used = null;
  return source.dataset.says!;
}

// ---- Rows that somebody is using -----------------------------------------
//
// New readings change the order. While somebody points at the rows they keep their places,
// so that a click does not open another host than the one it was meant for. A mouse that is
// left lying there keeps them only for a while.

const REST_MS = 15_000;
let used: { table: string; until: number } | null = null;
/** The keys of the rows on the page, by table. */
const onPage = new Map<string, string[]>();

/** The rows of a table in their order. */
export function ordered<Row>(table: Table<Row>): Row[] {
  const before = used?.table === table.id && Date.now() < used.until ? onPage.get(table.id) : undefined;
  const rows = before ? kept(table.rows, before, table.keyOf) : inOrder(table.rows, table.columns, state.sort[table.id], table.silent);
  onPage.set(table.id, rows.map(table.keyOf));
  return rows;
}

/** Follows the pointer from now on. */
export function watchRows(): void {
  const use = ({ target }: Event) => {
    const table = (target as Element).closest?.<HTMLElement>("tbody[data-table]")?.dataset.table;
    used = table === undefined ? null : { table, until: Date.now() + REST_MS };
  };
  let last = "";
  document.addEventListener("pointerdown", use);
  document.addEventListener("pointermove", (event) => {
    // Browsers also report a move when the page moves under a pointer that lies still.
    const place = `${event.clientX} ${event.clientY}`;
    if (place !== last) use(event);
    last = place;
  });
  document.documentElement.addEventListener("pointerleave", (event) => {
    if (event.pointerType === "mouse") used = null;
  });
}
