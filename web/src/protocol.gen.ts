// Generated from crates/protocol. Do not edit.
// Update: UPDATE_WEB_TYPES=1 cargo test -p seebeck-protocol --test web_types

export interface AccessSettings {
  allow_anonymous_view: boolean;
}

/** The limits that a new machine starts with. Changing them changes no other machine. */
export interface AlarmDefaults {
  policy: AlarmPolicy;
  /** Changes with the limits. Send back the one you read: if somebody else has changed
   * them since, nothing is stored and the answer is 409. */
  revision: string;
}

/** Alarm rules. Every field is required here, because a PUT replaces the whole
 * policy. Use [`AlarmPolicy::from_stored`] for policies written by other versions. */
export interface AlarmPolicy {
  clock_skew_enabled: boolean;
  clock_skew_max_sec: number;
  cpu_temp: ThresholdPair;
  cpu_usage_idle: IdleRule;
  cpu_usage_pct: ThresholdPair;
  disk_free_crit_gib: number;
  /** 0 for both sizes leaves the decision to the percentage alone. */
  disk_free_warn_gib: number;
  disk_inodes_pct: ThresholdPair;
  disk_not_mounted_enabled: boolean;
  /** Reached only when no more than `disk_free_warn_gib` or `disk_free_crit_gib` is free
   * as well, because a few percent of a large disk are still a lot. */
  disk_used_pct: ThresholdPair;
  gpu_hotspot_temp: ThresholdPair;
  gpu_temp: ThresholdPair;
  gpu_usage_high_pct: ThresholdPair;
  gpu_usage_idle_below_pct: number;
  gpu_usage_idle_enabled: boolean;
  gpu_usage_idle_for_sec: number;
  gpu_vram_pct: ThresholdPair;
  hardware_drop_enabled: boolean;
  high_latency_ms: number;
  hysteresis_c: number;
  hysteresis_pct: number;
  memory_usage_pct: ThresholdPair;
  nvme_temp: ThresholdPair;
  offline_after_failures: number;
  offline_after_sec: number;
  offline_enabled: boolean;
  /** 0 turns reminders off. */
  renotify_interval_min: number;
  sensor_error_enabled: boolean;
  sensor_error_for_sec: number;
  stale_after_sec: number;
  stale_telemetry_enabled: boolean;
}

export type AlertConditionKind = "cpu_temp" | "gpu_temp" | "gpu_hotspot_temp" | "cpu_usage" | "cpu_usage_idle" | "memory_usage" | "gpu_usage_high" | "gpu_usage_idle" | "gpu_vram_usage" | "disk_space" | "disk_inodes" | "nvme_temp" | "host_offline" | "sensor_error" | "hardware_dropped" | "stale_telemetry" | "clock_skew" | "disk_not_mounted";

export interface AlertEvent {
  device?: string | null;
  /** Stays the same when names and positions change. The history takes it as `gpu_id` or
   * `disk`. */
  device_id?: string | null;
  fingerprint: string;
  host: string;
  id: number;
  kind: AlertConditionKind;
  /** When a fresh reading last confirmed this condition. */
  last_seen_at: string;
  message: string;
  metric: string;
  /** Still firing, but no fresh reading confirms or clears it. */
  no_data: boolean;
  resolution?: AlertResolution | null;
  resolved_at?: string | null;
  severity: AlertSeverity;
  silenced: boolean;
  started_at: string;
  state: AlertState;
  threshold?: number | null;
  value?: number | null;
}

export interface AlertList {
  alerts: AlertEvent[];
}

/** Why an incident closed. Only `recovered` means a fresh reading was back to normal. */
export type AlertResolution = "recovered" | "rule_disabled" | "host_disabled" | "device_removed";

export type AlertSeverity = "warning" | "critical";

export type AlertState = "firing" | "resolved";

export interface AnomalyItem {
  device?: string | null;
  /** Stays the same when names and positions change. The history takes it as `gpu_id` or
   * `disk`. */
  device_id?: string | null;
  host: string;
  kind: AlertConditionKind;
  message: string;
  metric: string;
  no_data: boolean;
  severity: AlertSeverity;
  silenced: boolean;
  since: string;
  threshold?: number | null;
  value?: number | null;
}

export interface AuthStatus {
  allow_anonymous_view: boolean;
  authenticated: boolean;
  has_users: boolean;
  user?: UserView | null;
}

export interface BootstrapAdminRequest {
  password: string;
  /** Single-use code from the monitor's log or `sudo seebeck setup-code`. */
  setup_code: string;
  username: string;
}

export interface ChangePasswordRequest {
  current_password: string;
  new_password: string;
}

export type CheckStatus = "ok" | "warn" | "error";

export interface CliError {
  code: string;
  hint?: string | null;
  message: string;
}

export interface CompareHostEntry {
  device?: string | null;
  host: string;
  metric: string;
  status: HostStatus;
  value: number;
}

export interface CompareHostsResult {
  entries: CompareHostEntry[];
  /** Hosts left out because they are not reporting current readings. */
  hosts_not_reporting: string[];
}

export interface CpuMetrics {
  logical_cores: number;
  model: string;
  physical_cores?: number | null;
  sensors?: TempSensorReading[];
  temp_c?: number | null;
  temp_source?: string | null;
  usage_pct?: number | null;
  vendor: CpuVendor;
}

export type CpuVendor = "intel" | "amd" | "arm" | "unknown";

export interface CreateSilenceRequest {
  duration_minutes: number;
  host?: string | null;
  kind?: AlertConditionKind | null;
  reason: string;
}

export interface CreateUserRequest {
  password: string;
  permissions?: UserPermissions | null;
  role?: UserRole;
  username: string;
}

export interface DeviceAlarms {
  /** As `gpu_id` or `disk` elsewhere. */
  id: string;
  kind: DeviceKind;
  /** As alerts name it, such as `GPU 0 (NVIDIA RTX A5000)` or `/data`. */
  name: string;
  own: DeviceRules;
}

/** What kind of part of a machine can have rules of its own. */
export type DeviceKind = "gpu" | "filesystem" | "nvme";

/** The rules in which one device differs from its machine. Each replaces a whole rule, so
 * it makes sense by itself. A rule that is absent follows the machine. */
export interface DeviceRules {
  disk_inodes_pct?: ThresholdPair | null;
  disk_not_mounted_enabled?: boolean | null;
  disk_space?: DiskSpaceRule | null;
  gpu_hotspot_temp?: ThresholdPair | null;
  gpu_temp?: ThresholdPair | null;
  gpu_usage_high_pct?: ThresholdPair | null;
  gpu_usage_idle?: IdleRule | null;
  gpu_vram_pct?: ThresholdPair | null;
  nvme_temp?: ThresholdPair | null;
}

export interface DeviceUpdate {
  id: string;
  own: DeviceRules;
}

export interface DiskList {
  hosts: HostDisks[];
}

/** How full a file system may get. See [`AlarmPolicy::disk_used_pct`]. */
export interface DiskSpaceRule {
  free_crit_gib: number;
  free_warn_gib: number;
  used_pct: ThresholdPair;
}

export interface DoctorCheck {
  detail: string;
  name: string;
  status: CheckStatus;
}

export interface DoctorReport {
  checks: DoctorCheck[];
  component: string;
  ok: boolean;
  version: string;
}

/** How the connection to the mail server is protected. */
export type EmailEncryption = "starttls" | "tls" | "none";

/** Write payload for the mailbox that alerts are sent through. */
export interface EmailSettingsUpdate {
  /** Explicitly wipe the stored password. */
  clear_password?: boolean;
  /** Shared with the Telegram settings. Omit to keep it. */
  dashboard_url?: string | null;
  enabled: boolean;
  encryption?: EmailEncryption;
  from?: string;
  /** Name of the SMTP server, without a port. */
  host: string;
  /** Omit or leave empty to keep the stored password. It is needed again when the
   * server, port or encryption changes. */
  password?: string | null;
  port: number;
  send_resolved: boolean;
  to: string[];
  /** Empty for a server that needs no sign-in. */
  username?: string;
}

/** Redacted view of the email settings. Says whether a password is stored, never which. */
export interface EmailSettingsView {
  /** Shared with the Telegram settings. */
  dashboard_url: string;
  enabled: boolean;
  encryption: EmailEncryption;
  /** Address the messages come from. Empty means the username. */
  from: string;
  host: string;
  password_configured: boolean;
  port: number;
  send_resolved: boolean;
  to: string[];
  username: string;
}

export interface Filesystem {
  /** What programs without root can still write. */
  free_bytes?: number | null;
  fs_type: string;
  id: string;
  /** Absent for file systems without a fixed number of inodes. */
  inodes_used_pct?: number | null;
  /** Where it is mounted. User names are cut out. */
  path: string;
  /** Tells two paths apart that look the same after names were cut out. */
  path_key: string;
  read_only: boolean;
  removable: boolean;
  /** Whether `id` was made from the path, because no lasting identity was found. */
  temporary_id: boolean;
  total_bytes?: number | null;
  used_bytes?: number | null;
  /** Share of `used_bytes + free_bytes`, not rounded. */
  used_pct?: number | null;
}

/** One look at the local file systems. Network drives are never part of it. */
export interface FilesystemScan {
  /** Whether this is every file system. If not, one that is not listed may still exist. */
  complete: boolean;
  /** How often the node looks. */
  interval_sec: number;
  items: Filesystem[];
  /** Node clock when this scan began. The same scan can be in several snapshots. */
  taken_at: string;
}

export interface FleetCounts {
  amd_gpus: number;
  disabled_hosts: number;
  /** Firing alerts that are not silenced. */
  firing_alerts: number;
  mixed_gpu_hosts: number;
  nvidia_gpus: number;
  offline_hosts: number;
  /** Hosts whose latest readings are current, whatever their alerts. */
  online_hosts: number;
  pending_hosts: number;
  sensor_errors: number;
  silenced_alerts: number;
  stale_hosts: number;
  total_gpus: number;
  /** Enabled hosts. Disabled hosts are counted only in `disabled_hosts`. */
  total_hosts: number;
}

export interface FleetGpuEntry {
  fan_pct?: number | null;
  /** Stays the same when the position changes. Alerts, limits and history use it. */
  gpu_id: string;
  host: string;
  host_status: HostStatus;
  hotspot_temp_c?: number | null;
  index: number;
  last_seen_at?: string | null;
  memory_temp_c?: number | null;
  model: string;
  pci_bus_id?: string | null;
  power_state: GpuPowerState;
  power_watts?: number | null;
  temp_c?: number | null;
  util_pct?: number | null;
  uuid?: string | null;
  vendor: GpuVendor;
  vram_pct?: number | null;
  vram_total_bytes?: number | null;
  vram_used_bytes?: number | null;
}

/** Result of the MCP tool `get_fleet_summary`. */
export interface FleetOverview {
  anomalies: AnomalyItem[];
  /** Anomalies left out of the concise form. Use `list_alerts` to read them. */
  anomalies_omitted: number;
  counts: FleetCounts;
  /** The full summary, only for `response_format: "detailed"`. */
  detail?: FleetSummary | null;
  fleet_status: FleetStatus;
  hosts: HostBrief[];
  problems: MonitorProblem[];
}

export type FleetStatus = "healthy" | "degraded" | "critical" | "unknown";

export interface FleetSummary {
  /** Every firing alert, critical first. Silenced ones come last and do not affect `fleet_status`. */
  anomalies: AnomalyItem[];
  counts: FleetCounts;
  fleet_status: FleetStatus;
  generated_at: string;
  hosts: HostRollup[];
  last_poll_completed_at?: string | null;
  problems: MonitorProblem[];
  schema_version: number;
}

export interface GpuList {
  gpus: FleetGpuEntry[];
}

export interface GpuMetrics {
  fan_pct?: number | null;
  hotspot_temp_c?: number | null;
  index: number;
  memory_temp_c?: number | null;
  model: string;
  pci_bus_id?: string | null;
  power_state: GpuPowerState;
  power_watts?: number | null;
  temp_c?: number | null;
  util_pct?: number | null;
  uuid?: string | null;
  vendor: GpuVendor;
  vram_pct?: number | null;
  vram_total_bytes?: number | null;
  vram_used_bytes?: number | null;
}

export type GpuPowerState = "active" | "suspended" | "unknown";

export type GpuVendor = "nvidia" | "amd" | "intel" | "unknown";

export interface HistoryPoint {
  max: number;
  min: number;
  ts: string;
  /** Average over the bucket. */
  value: number;
}

/** The alert limits of one machine and of its devices. */
export interface HostAlarms {
  /** Every device that can have rules of its own, also one that is missing now. */
  devices: DeviceAlarms[];
  host: string;
  node_id: number;
  policy: AlarmPolicy;
  /** See [`HostAlarmsUpdate::revision`]. */
  revision: string;
}

/** New limits for one machine. They replace all it had. */
export interface HostAlarmsUpdate {
  /** Devices with rules of their own. One that is not listed follows the machine. */
  devices?: DeviceUpdate[];
  policy: AlarmPolicy;
  /** Changes with the limits. Send back the one you read: if somebody else has changed
   * them since, nothing is stored and the answer is 409. */
  revision: string;
}

/** One host in [`FleetOverview`]. */
export interface HostBrief {
  cpu_pct?: number | null;
  cpu_temp_c?: number | null;
  data_age_sec?: number | null;
  gpu_count: number;
  host: string;
  /** Of the file systems that are not removable. */
  max_disk_used_pct?: number | null;
  max_gpu_temp_c?: number | null;
  max_nvme_temp_c?: number | null;
  mem_pct?: number | null;
  status: HostStatus;
}

export interface HostDetail {
  active_alerts: AlertEvent[];
  /** Present only for callers who may manage alarms. */
  alarms?: HostAlarms | null;
  rollup: HostRollup;
  snapshot?: NodeSnapshot | null;
}

/** The local disks of one host. A part that is absent is not known, for example because the
 * node is older. It does not mean that there are none. */
export interface HostDisks {
  filesystems?: FilesystemScan | null;
  host: string;
  nvme?: NvmeScan | null;
  status: HostStatus;
}

/** Result of the MCP tool `inspect_host`. Sections that were not asked for are absent. */
export interface HostInspection {
  alerts?: AlertEvent[] | null;
  cpu?: CpuMetrics | null;
  data_age_sec?: number | null;
  /** Also absent when the node does not report file systems. */
  filesystems?: FilesystemScan | null;
  gpus?: GpuMetrics[] | null;
  host: string;
  last_error?: string | null;
  last_seen_at?: string | null;
  memory?: MemoryMetrics | null;
  nvme?: NvmeScan | null;
  policy?: HostAlarms | null;
  sensor_errors: SensorError[];
  status: HostStatus;
  unsupported: UnsupportedReading[];
}

export interface HostList {
  hosts: HostRollup[];
}

export interface HostRollup {
  amd_gpu_count: number;
  cpu_model?: string | null;
  cpu_pct?: number | null;
  cpu_temp_c?: number | null;
  cpu_vendor?: CpuVendor | null;
  /** Age of these readings: seconds since the host last sent a new one. */
  data_age_sec?: number | null;
  enabled: boolean;
  gpu_count: number;
  host: string;
  id: number;
  last_error?: string | null;
  last_seen_at?: string | null;
  /** Of the file systems that are not removable. */
  max_disk_used_pct?: number | null;
  max_gpu_temp_c?: number | null;
  max_gpu_util_pct?: number | null;
  max_nvme_temp_c?: number | null;
  max_vram_pct?: number | null;
  mem_pct?: number | null;
  mem_total_bytes?: number | null;
  mem_used_bytes?: number | null;
  nvidia_gpu_count: number;
  scrape_latency_ms?: number | null;
  sensor_error_count: number;
  status: HostStatus;
  /** Present only for callers who may manage nodes. */
  url?: string | null;
}

export type HostStatus = "online" | "degraded" | "critical" | "offline" | "stale" | "pending" | "disabled";

/** A CPU or GPU that should be busy and is not. */
export interface IdleRule {
  below_pct: number;
  enabled: boolean;
  for_sec: number;
}

export interface LoginRequest {
  password: string;
  username: string;
}

export interface MemoryMetrics {
  available_bytes: number;
  total_bytes: number;
  usage_pct: number;
  used_bytes: number;
}

export interface MetricHistoryResponse {
  avg?: number | null;
  /** Width of each point. Buckets without samples are left out, so gaps are visible. */
  bucket_sec: number;
  /** Path of the file system or name of the drive. */
  disk?: string | null;
  disk_id?: string | null;
  gpu_id?: string | null;
  gpu_index?: number | null;
  host: string;
  max?: number | null;
  metric: string;
  min?: number | null;
  p95?: number | null;
  points: HistoryPoint[];
  /** Raw samples in the window. `min`, `avg`, `p95` and `max` are computed from these. */
  samples: number;
  window: string;
}

export interface MonitorHealth {
  alerts_firing: number;
  db_size_bytes: number;
  /** How many days of readings are kept. */
  history_days: number;
  hosts_configured: number;
  hosts_online: number;
  last_poll_completed_at?: string | null;
  /** Notifications waiting to be delivered. */
  notifications_pending: number;
  problems: MonitorProblem[];
  schema_version: number;
  /** "ok", "degraded" (running with a problem) or "failing" (not monitoring). */
  status: string;
  uptime_sec: number;
  version: string;
}

/** Something wrong with the monitor itself rather than with a host. */
export interface MonitorProblem {
  /** Stable code, e.g. "polling_stopped", "storage_write_failed", "notifications_failing". */
  code: string;
  message: string;
}

/** Settings the caller may see. A section is absent without its `manage_*` permission. */
export interface MonitorSettingsView {
  access?: AccessSettings | null;
  alarms?: AlarmDefaults | null;
  email?: EmailSettingsView | null;
  host_alarms?: HostAlarms[] | null;
  nodes?: NodeConfigEntry[] | null;
  telegram?: TelegramSettingsView | null;
}

export interface NodeConfigEntry {
  created_at: string;
  enabled: boolean;
  id: number;
  name: string;
  poll_interval_sec?: number | null;
  tags: string[];
  updated_at: string;
  url: string;
}

export interface NodeConfigUpsert {
  enabled?: boolean;
  name: string;
  poll_interval_sec?: number | null;
  tags?: string[];
  url: string;
}

export interface NodeHealth {
  hostname: string;
  last_collected_at: string | null;
  ready: boolean;
  sensor_error_count: number;
  snapshot_age_sec: number | null;
  /** "starting", "ok", "degraded" (a GPU or disk source stalled) or "stalled". */
  status: string;
  uptime_sec: number;
  version: string;
}

export interface NodeSnapshot {
  /** Node clock when the newest CPU, memory or GPU reading was taken. It stops advancing
   * if sampling stops. Disks have their own times. */
  collected_at: string;
  cpu: CpuMetrics;
  /** Absent if nothing is known: an older node, no scan yet, or not supported. */
  filesystems?: FilesystemScan | null;
  gpus: GpuMetrics[];
  hostname: string;
  kernel: string;
  memory: MemoryMetrics;
  node_version: string;
  /** Absent if nothing is known: an older node, no scan yet, or not supported. */
  nvme?: NvmeScan | null;
  os_pretty: string;
  /** How often this node samples its sensors. */
  sample_interval_sec?: number | null;
  schema_version: number;
  /** Reads that should have worked and failed. */
  sensor_errors: SensorError[];
  /** Readings this machine cannot supply. */
  unsupported: UnsupportedReading[];
  uptime_sec: number;
}

export interface NodeSummary {
  collected_at: string;
  cpu_model: string;
  cpu_temp_c: number | null;
  cpu_usage_pct: number | null;
  cpu_vendor: CpuVendor;
  gpu_count: number;
  hostname: string;
  /** Of the file systems that are not removable. */
  max_disk_used_pct?: number | null;
  max_gpu_temp_c: number | null;
  max_gpu_util_pct: number | null;
  max_nvme_temp_c?: number | null;
  max_vram_pct: number | null;
  mem_total_bytes: number;
  mem_usage_pct: number;
  mem_used_bytes: number;
  schema_version: number;
  sensor_error_count: number;
}

export interface NvmeDrive {
  /** The critical temperature the drive reports. */
  crit_c?: number | null;
  id: string;
  model: string;
  /** The kernel's name, such as "nvme0". It can change at the next start. */
  name: string;
  temp_c?: number | null;
}

/** One look at the NVMe drives inside this machine. */
export interface NvmeScan {
  /** Whether this is every drive. If not, one that is not listed may still exist. */
  complete: boolean;
  /** How often the node looks. */
  interval_sec: number;
  items: NvmeDrive[];
  /** Node clock when this scan began. The same scan can be in several snapshots. */
  taken_at: string;
}

export interface ProbeNodeRequest {
  url: string;
}

export interface ProbeNodeResponse {
  latency_ms: number;
  snapshot: NodeSnapshot;
}

export interface SensorError {
  /** Stable machine-readable error code (e.g. "nvml_init_failed", "hwmon_read_error"). */
  code: string;
  /** Subsystem where the error occurred (e.g. "hwmon", "amd_drm", "nvml", "procfs"). */
  component: string;
  /** Specific device or sensor path, if applicable. */
  device?: string | null;
  /** Human-readable diagnostic message. */
  message: string;
}

export interface SensorMatch {
  device: string;
  host: string;
  host_status: HostStatus;
  last_seen_at?: string | null;
  sensor_type: string;
  temp_c?: number | null;
  util_pct?: number | null;
  vendor?: string | null;
  vram_pct?: number | null;
}

export interface SensorSearchResult {
  /** Hosts left out because they are not reporting current readings. */
  hosts_not_reporting: string[];
  matches: SensorMatch[];
}

export interface SilenceList {
  silences: SilenceRecord[];
}

export interface SilenceRecord {
  created_by: string;
  ends_at: string;
  host?: string | null;
  id: number;
  kind?: AlertConditionKind | null;
  reason: string;
  starts_at: string;
}

/** Write payload for updating Telegram settings from Web UI or CLI setup. */
export interface TelegramSettingsUpdate {
  /** Provide a new BotFather token to set/rotate it; omit or pass empty to preserve existing. */
  bot_token?: string | null;
  chat_id: string;
  /** Explicitly wipe stored bot token. */
  clear_bot_token?: boolean;
  dashboard_url?: string;
  enabled: boolean;
  send_resolved: boolean;
}

/** Redacted view of Telegram settings. Never contains the raw bot token. */
export interface TelegramSettingsView {
  chat_id: string;
  dashboard_url: string;
  enabled: boolean;
  send_resolved: boolean;
  token_configured: boolean;
  token_hint?: string | null;
}

export interface TempSensorReading {
  chip: string;
  crit_c?: number | null;
  high_c?: number | null;
  label: string;
  temp_c: number;
}

export interface ThresholdPair {
  crit: number;
  enabled: boolean;
  /** How long a level must hold before it fires. Warning and critical are timed separately. */
  for_sec: number;
  warn: number;
}

/** A reading this hardware or driver cannot supply. This is a capability, not a fault. */
export interface UnsupportedReading {
  device?: string | null;
  /** Name of the missing reading (e.g. "cpu.temp_c", "gpu"). */
  reading: string;
  reason: string;
}

export interface UpdateUserRequest {
  password?: string | null;
  permissions?: UserPermissions | null;
  role?: UserRole | null;
}

export interface UserList {
  users: UserView[];
}

export interface UserPermissions {
  manage_alarms: boolean;
  manage_nodes: boolean;
  manage_silences: boolean;
  /** Every way alerts are sent: Telegram and email. */
  manage_telegram: boolean;
  manage_users: boolean;
  view_dashboard: boolean;
}

export type UserRole = "admin" | "viewer";

/** Safe public view of a user account. Never includes password hashes. */
export interface UserView {
  created_at: string;
  id: number;
  permissions: UserPermissions;
  role: UserRole;
  updated_at: string;
  username: string;
}
