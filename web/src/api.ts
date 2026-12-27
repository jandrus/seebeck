import type * as wire from "./protocol.gen";

export class ApiError extends Error {
  constructor(
    message: string,
    /** 0 when the monitor could not be reached. */
    readonly status: number
  ) {
    super(message);
  }
}

async function send<T>(method: string, path: string, body?: unknown): Promise<T> {
  let resp: Response;
  try {
    resp = await fetch(path, {
      method,
      credentials: "same-origin",
      headers: body === undefined ? {} : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError("Cannot reach the monitor", 0);
  }
  if (resp.status === 204) return undefined as T;
  const data = await resp.json().catch(() => null);
  if (!resp.ok) {
    throw new ApiError(data?.error?.message ?? `The monitor answered ${resp.status}`, resp.status);
  }
  if (data === null) throw new ApiError("The monitor sent an answer that is not JSON", resp.status);
  return data as T;
}

const get = <T>(path: string) => send<T>("GET", `/api/v1/${path}`);
const post = <T>(path: string, body?: unknown) => send<T>("POST", `/api/v1/${path}`, body);
const put = <T>(path: string, body: unknown) => send<T>("PUT", `/api/v1/${path}`, body);
const del = (path: string) => send<void>("DELETE", `/api/v1/${path}`);
const enc = encodeURIComponent;

/** Only the latest alerts are loaded: this many of all hosts, and past ones of a single host. */
export const MOST_ALERTS = 200;
export const MOST_PAST_ALERTS = 50;

export const api = {
  authStatus: () => get<wire.AuthStatus>("auth/status"),
  bootstrap: (req: wire.BootstrapAdminRequest) => post<wire.UserView>("auth/bootstrap", req),
  login: (req: wire.LoginRequest) => post<wire.UserView>("auth/login", req),
  logout: () => post<unknown>("auth/logout"),
  changePassword: (req: wire.ChangePasswordRequest) => post<void>("auth/password", req),

  health: () => get<wire.MonitorHealth>("health"),
  summary: () => get<wire.FleetSummary>("summary"),
  gpus: async () => (await get<wire.GpuList>("gpus")).gpus,
  disks: async () => (await get<wire.DiskList>("disks")).hosts,
  alerts: async () => (await get<wire.AlertList>(`alerts?state=all&limit=${MOST_ALERTS}`)).alerts,
  host: (host: string) => get<wire.HostDetail>(`hosts/${enc(host)}`),
  pastAlerts: async (host: string) =>
    (await get<wire.AlertList>(`alerts?state=resolved&limit=${MOST_PAST_ALERTS}&host=${enc(host)}`)).alerts,
  history: (
    host: string,
    metric: string,
    window: string,
    points: number,
    of: { gpu?: string; disk?: string } = {}
  ) => {
    const query = new URLSearchParams({ metric, window, points: String(points) });
    if (of.gpu !== undefined) query.set("gpu_id", of.gpu);
    if (of.disk !== undefined) query.set("disk", of.disk);
    return get<wire.MetricHistoryResponse>(`hosts/${enc(host)}/history?${query}`);
  },

  silences: async () => (await get<wire.SilenceList>("silences")).silences,
  createSilence: (req: wire.CreateSilenceRequest) => post<wire.SilenceRecord>("silences", req),
  deleteSilence: (id: number) => del(`silences/${id}`),

  settings: () => get<wire.MonitorSettingsView>("settings"),
  /** The limits that new machines start with. */
  saveDefaultAlarms: (req: wire.AlarmDefaults) => put<wire.AlarmDefaults>("settings/alarms", req),
  saveHostAlarms: (id: number, req: wire.HostAlarmsUpdate) => put<wire.HostAlarms>(`nodes/${id}/alarms`, req),
  saveTelegram: (req: wire.TelegramSettingsUpdate) =>
    put<wire.TelegramSettingsView>("settings/telegram", req),
  saveEmail: (req: wire.EmailSettingsUpdate) => put<wire.EmailSettingsView>("settings/email", req),
  testEmail: () => post<{ message: string }>("settings/email/test"),
  testTelegram: () => post<{ message: string }>("settings/telegram/test"),
  saveAccess: (req: wire.AccessSettings) => put<wire.AccessSettings>("settings/access", req),

  addNode: (req: wire.NodeConfigUpsert) => post<wire.NodeConfigEntry>("nodes", req),
  updateNode: (id: number, req: wire.NodeConfigUpsert) =>
    put<wire.NodeConfigEntry>(`nodes/${id}`, req),
  deleteNode: (id: number) => del(`nodes/${id}`),
  resetBaseline: (id: number) => post<void>(`nodes/${id}/reset-baseline`),
  probeNode: (url: string) => post<wire.ProbeNodeResponse>("nodes/probe", { url }),

  users: async () => (await get<wire.UserList>("users")).users,
  createUser: (req: wire.CreateUserRequest) => post<wire.UserView>("users", req),
  updateUser: (id: number, req: wire.UpdateUserRequest) => put<wire.UserView>(`users/${id}`, req),
  deleteUser: (id: number) => del(`users/${id}`),
};
