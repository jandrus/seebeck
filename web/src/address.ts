/** Which page an address opens. It needs no page itself, so it can be tested alone. */
import type { ViewId } from "./state";

const NAMED: ViewId[] = ["dashboard", "alerts", "settings", "users", "agents"];

export interface Place {
  view: ViewId;
  /** The host whose page is open. Null on every other page. */
  host: string | null;
}

/** Alert messages link to `/?host=name`, so a host needs no `view`. */
export function readAddress(search: string): Place {
  const query = new URLSearchParams(search);
  const host = query.get("host");
  if (host) return { view: "host", host };
  return { view: NAMED.find((v) => v === query.get("view")) ?? "dashboard", host: null };
}

export function addressOf(view: ViewId, host: string | null): string {
  if (host !== null) return `/?${new URLSearchParams({ host })}`;
  return view === "dashboard" ? "/" : `/?view=${view}`;
}
