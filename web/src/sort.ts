/** The order of the rows in a table. It needs no page itself, so it can be tested alone. */

export type Direction = "asc" | "desc";

/** What is compared: the direction that shows first what matters most, and names for both. */
const KINDS = {
  text: { first: "asc", asc: "A to Z", desc: "Z to A" },
  number: { first: "desc", asc: "lowest first", desc: "highest first" },
  count: { first: "desc", asc: "fewest first", desc: "most first" },
  /** What is left of something. */
  space: { first: "asc", asc: "least first", desc: "most first" },
  position: { first: "asc", asc: "lowest first", desc: "highest first" },
  badness: { first: "desc", asc: "worst last", desc: "worst first" },
  past: { first: "desc", asc: "oldest first", desc: "newest first" },
  future: { first: "asc", asc: "soonest first", desc: "latest first" },
  duration: { first: "desc", asc: "shortest first", desc: "longest first" },
  permission: { first: "desc", asc: "not allowed first", desc: "allowed first" },
} as const;

type Value = string | number | null | undefined;

export interface Column<Row> {
  id: string;
  /** What the head of the table says. */
  label: string;
  /** What it sorts by, within a sentence. */
  by: string;
  kind: keyof typeof KINDS;
  value: (row: Row) => Value;
  /** It changes all the time, so that of a silent host is old. */
  reading?: boolean;
  /** The cards on a phone do not show it. */
  notOnPhone?: boolean;
}

export interface Choice {
  column: string;
  direction: Direction;
}

export const reversed = (direction: Direction): Direction => (direction === "asc" ? "desc" : "asc");
export const firstDirection = <Row>(column: Column<Row>): Direction => KINDS[column.kind].first;
export const inWords = <Row>(column: Column<Row>, direction: Direction): string => KINDS[column.kind][direction];

/** The chosen column, or the first one while that choice does not exist. */
export function chosen<Row>(columns: Column<Row>[], choice: Choice | undefined): { column: Column<Row>; direction: Direction } {
  const column = columns.find((c) => c.id === choice?.column);
  if (column && choice) return { column, direction: choice.direction };
  return { column: columns[0]!, direction: firstDirection(columns[0]!) };
}

/** A reading as the page shows it. Rows that look equal are equal, and do not change places. */
export const asShown = (value: number | null | undefined, digits = 0): number | null =>
  value == null ? null : Number(value.toFixed(digits));

const collator = new Intl.Collator("en", { numeric: true, sensitivity: "base" });
const compare = (a: Value, b: Value): number =>
  typeof a === "string" && typeof b === "string" ? collator.compare(a, b) : Number(a) - Number(b);

const isMissing = (value: Value): boolean => value == null || value === "" || Number.isNaN(value);

/**
 * The rows in order. Current readings come first, then the last ones of silent hosts, then
 * those without any, in both directions: a host that is off must not lead the list of hot
 * ones. Rows with equal values keep their places.
 */
export function sorted<Row>(rows: Row[], column: Column<Row>, direction: Direction, silent?: (row: Row) => boolean): Row[] {
  const sign = direction === "asc" ? 1 : -1;
  return rows
    .map((row) => {
      const value = column.value(row);
      return { row, value, group: isMissing(value) ? 2 : column.reading && silent?.(row) ? 1 : 0 };
    })
    .sort((a, b) => a.group - b.group || (a.group === 2 ? 0 : sign * compare(a.value, b.value)))
    .map(({ row }) => row);
}

/** The rows by the choice. Equal ones follow the first column, which is the usual order of the table. */
export function inOrder<Row>(rows: Row[], columns: Column<Row>[], choice: Choice | undefined, silent?: (row: Row) => boolean): Row[] {
  const usual = chosen(columns, undefined);
  const { column, direction } = chosen(columns, choice);
  const before = sorted(rows, usual.column, usual.direction, silent);
  return column === usual.column && direction === usual.direction ? before : sorted(before, column, direction, silent);
}

/** The rows in the order that is on the page. New ones go to the end. */
export function kept<Row>(rows: Row[], keys: string[], keyOf: (row: Row) => string): Row[] {
  const places = new Map(keys.map((key, place) => [key, place]));
  const place = (row: Row) => places.get(keyOf(row)) ?? keys.length;
  return [...rows].sort((a, b) => place(a) - place(b));
}
