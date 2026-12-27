import type {
  AlertEvent,
  AuthStatus,
  FleetGpuEntry,
  FleetSummary,
  HostDisks,
  MonitorSettingsView,
  SilenceRecord,
  UserPermissions,
  UserView,
} from "./protocol.gen";
import type { Choice } from "./sort";

export type ViewId = "dashboard" | "host" | "alerts" | "settings" | "users" | "agents";

/** What the page knows. Views draw from it and never change what came from the monitor. */
export const state = {
  view: "dashboard" as ViewId,
  auth: null as AuthStatus | null,
  summary: null as FleetSummary | null,
  gpus: [] as FleetGpuEntry[],
  disks: [] as HostDisks[],
  alerts: null as AlertEvent[] | null,
  silences: [] as SilenceRecord[],
  settings: {} as MonitorSettingsView,
  users: null as UserView[] | null,

  /** The host whose page is open. Null on every other page. */
  host: null as string | null,
  vendor: "all",
  /** The chosen order of each table. Without one, its first column sorts. */
  sort: {} as Record<string, Choice | undefined>,
  window: "1h",
  /** How many days of readings the monitor keeps. */
  historyDays: 30,
  /** 0 pauses it. */
  refreshSec: 10,

  /** Why the last refresh failed, and when the data on the page arrived. */
  failure: null as string | null,
  updatedAt: null as Date | null,
};

export function can(permission: keyof UserPermissions): boolean {
  const user = state.auth?.user;
  return !!user && (user.role === "admin" || user.permissions[permission]);
}

/** Whether there is anything to show: a signed-in user, or open viewing. */
export function hasAccess(): boolean {
  return !!state.auth?.has_users && (!!state.auth.user || state.auth.allow_anonymous_view);
}

/**
 * Whether the fleet may be shown. The monitor asks a signed-in user for the
 * permission even while anyone else may look without an account.
 */
export function mayView(): boolean {
  return hasAccess() && (!state.auth?.user || can("view_dashboard"));
}
