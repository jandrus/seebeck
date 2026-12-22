export interface UserPermissions {
  view_dashboard: boolean;
  manage_silences: boolean;
  manage_alarms: boolean;
  manage_telegram: boolean;
  manage_nodes: boolean;
  manage_users: boolean;
}

export interface UserView {
  id: number;
  username: string;
  role: "admin" | "viewer";
  permissions: UserPermissions;
  created_at: string;
  updated_at: string;
}

export interface AuthStatus {
  authenticated: boolean;
  allow_anonymous_view: boolean;
  has_users: boolean;
  user?: UserView;
}

export interface ThresholdPair {
  enabled: boolean;
  warn: number;
  crit: number;
  for_sec: number;
}

export interface AlarmPolicy {
  cpu_temp: ThresholdPair;
  gpu_temp: ThresholdPair;
  gpu_hotspot_temp: ThresholdPair;
  cpu_usage_pct: ThresholdPair;
  memory_usage_pct: ThresholdPair;
  gpu_usage_high_pct: ThresholdPair;
  gpu_usage_idle_enabled: boolean;
  gpu_usage_idle_below_pct: number;
  gpu_usage_idle_for_sec: number;
  gpu_vram_pct: ThresholdPair;
  offline_enabled: boolean;
  offline_after_failures: number;
  offline_after_sec: number;
  sensor_error_enabled: boolean;
  sensor_error_for_sec: number;
  hardware_drop_enabled: boolean;
  stale_telemetry_enabled: boolean;
  stale_after_sec: number;
  high_latency_ms: number;
  hysteresis_c: number;
  hysteresis_pct: number;
  renotify_interval_min: number;
}

export interface TelegramSettingsView {
  enabled: boolean;
  token_configured: boolean;
  token_hint?: string;
  chat_id: string;
  send_resolved: boolean;
  dashboard_url: string;
}

export interface NodeConfigEntry {
  id: number;
  name: string;
  url: string;
  enabled: boolean;
  tags: string[];
  poll_interval_sec?: number;
}

export interface MonitorSettingsView {
  access: { allow_anonymous_view: boolean };
  alarms: AlarmPolicy;
  telegram: TelegramSettingsView;
  nodes: NodeConfigEntry[];
}

export interface HostRollup {
  id: number;
  host: string;
  url: string;
  status: "online" | "degraded" | "critical" | "offline";
  enabled: boolean;
  cpu_vendor?: string;
  cpu_model?: string;
  cpu_pct?: number;
  cpu_temp_c?: number;
  mem_pct?: number;
  mem_used_bytes?: number;
  mem_total_bytes?: number;
  gpu_count: number;
  nvidia_gpu_count: number;
  amd_gpu_count: number;
  max_gpu_temp_c?: number;
  max_gpu_util_pct?: number;
  max_vram_pct?: number;
  sensor_error_count: number;
  scrape_latency_ms?: number;
  last_seen_at?: string;
  last_error?: string;
}

export interface AnomalyItem {
  host: string;
  severity: "warning" | "critical";
  kind: string;
  metric: string;
  device?: string;
  value?: number;
  threshold?: number;
  message: string;
  since: string;
}

export interface FleetSummary {
  schema_version: number;
  generated_at: string;
  fleet_status: "healthy" | "degraded" | "critical";
  counts: {
    total_hosts: number;
    online_hosts: number;
    offline_hosts: number;
    total_gpus: number;
    nvidia_gpus: number;
    amd_gpus: number;
    mixed_gpu_hosts: number;
    firing_alerts: number;
    sensor_errors: number;
  };
  anomalies: AnomalyItem[];
  hosts: HostRollup[];
}

export interface FleetGpuEntry {
  host: string;
  host_status: string;
  index: number;
  vendor: "nvidia" | "amd" | "intel" | "unknown";
  model: string;
  power_state: "active" | "suspended" | "unknown";
  temp_c?: number;
  hotspot_temp_c?: number;
  util_pct?: number;
  vram_used_bytes?: number;
  vram_total_bytes?: number;
  vram_pct?: number;
  power_watts?: number;
}

export interface AlertEvent {
  id: number;
  fingerprint: string;
  host: string;
  device?: string;
  kind: string;
  severity: "warning" | "critical";
  state: "firing" | "resolved";
  metric: string;
  value?: number;
  threshold?: number;
  message: string;
  started_at: string;
  last_seen_at: string;
  resolved_at?: string;
  silenced: boolean;
}

export interface SilenceRecord {
  id: number;
  host?: string;
  kind?: string;
  reason: string;
  created_by: string;
  starts_at: string;
  ends_at: string;
}

export interface MetricHistoryResponse {
  host: string;
  metric: string;
  gpu_index?: number;
  window: string;
  min?: number;
  avg?: number;
  p95?: number;
  max?: number;
  points: { ts: string; value: number }[];
}

async function req<T>(path: string, init?: RequestInit): Promise<T> {
  const resp = await fetch(path, {
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", ...(init?.headers ?? {}) },
    ...init,
  });
  if (resp.status === 204) return undefined as T;
  const data = await resp.json().catch(() => ({}));
  if (!resp.ok) {
    throw new Error(data?.error?.message ?? data?.message ?? `HTTP ${resp.status}`);
  }
  return data as T;
}

export const api = {
  authStatus: () => req<AuthStatus>("/api/v1/auth/status"),
  bootstrap: (username: string, password: string) =>
    req<UserView>("/api/v1/auth/bootstrap", {
      method: "POST",
      body: JSON.stringify({ username, password }),
    }),
  login: (username: string, password: string) =>
    req<UserView>("/api/v1/auth/login", {
      method: "POST",
      body: JSON.stringify({ username, password }),
    }),
  logout: () => req<{ ok: boolean }>("/api/v1/auth/logout", { method: "POST" }),
  summary: () => req<FleetSummary>("/api/v1/summary"),
  gpus: () => req<{ gpus: FleetGpuEntry[] }>("/api/v1/gpus"),
  alerts: (state = "all") => req<{ alerts: AlertEvent[] }>(`/api/v1/alerts?state=${state}`),
  silences: () => req<{ silences: SilenceRecord[] }>("/api/v1/silences"),
  createSilence: (body: { host?: string; reason: string; duration_minutes: number }) =>
    req<SilenceRecord>("/api/v1/silences", { method: "POST", body: JSON.stringify(body) }),
  deleteSilence: (id: number) => req<void>(`/api/v1/silences/${id}`, { method: "DELETE" }),
  history: (host: string, metric: string, window: string, gpuIndex?: number) => {
    const q = new URLSearchParams({ metric, window, points: "90" });
    if (gpuIndex !== undefined) q.set("gpu_index", String(gpuIndex));
    return req<MetricHistoryResponse>(`/api/v1/hosts/${encodeURIComponent(host)}/history?${q}`);
  },
  settings: () => req<MonitorSettingsView>("/api/v1/settings"),
  saveAlarms: (policy: AlarmPolicy) =>
    req<AlarmPolicy>("/api/v1/settings/alarms", { method: "PUT", body: JSON.stringify(policy) }),
  saveTelegram: (body: {
    enabled: boolean;
    bot_token?: string;
    clear_bot_token?: boolean;
    chat_id: string;
    send_resolved: boolean;
    dashboard_url: string;
  }) =>
    req<TelegramSettingsView>("/api/v1/settings/telegram", {
      method: "PUT",
      body: JSON.stringify(body),
    }),
  testTelegram: () =>
    req<{ ok: boolean; message: string }>("/api/v1/settings/telegram/test", { method: "POST" }),
  saveAccess: (allow_anonymous_view: boolean) =>
    req<{ allow_anonymous_view: boolean }>("/api/v1/settings/access", {
      method: "PUT",
      body: JSON.stringify({ allow_anonymous_view }),
    }),
  addNode: (body: { name: string; url: string; enabled: boolean }) =>
    req<NodeConfigEntry>("/api/v1/nodes", { method: "POST", body: JSON.stringify(body) }),
  deleteNode: (id: number) => req<void>(`/api/v1/nodes/${id}`, { method: "DELETE" }),
  resetBaseline: (id: number) =>
    req<void>(`/api/v1/nodes/${id}/reset-baseline`, { method: "POST" }),
  probeNode: (url: string) =>
    req<{ ok: boolean; latency_ms: number; snapshot: { hostname: string; cpu: { model: string }; gpus: { model: string }[] } }>(
      "/api/v1/nodes/probe",
      { method: "POST", body: JSON.stringify({ url }) }
    ),
  listUsers: () => req<{ users: UserView[] }>("/api/v1/users"),
  createUser: (body: {
    username: string;
    password: string;
    role: "admin" | "viewer";
    permissions?: UserPermissions;
  }) => req<UserView>("/api/v1/users", { method: "POST", body: JSON.stringify(body) }),
  updateUser: (
    id: number,
    body: { role?: "admin" | "viewer"; permissions?: UserPermissions; password?: string }
  ) => req<UserView>(`/api/v1/users/${id}`, { method: "PUT", body: JSON.stringify(body) }),
  deleteUser: (id: number) => req<void>(`/api/v1/users/${id}`, { method: "DELETE" }),
};
