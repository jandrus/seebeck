-- Schema created by the v0.1.0 binary, with hand-written rows.
CREATE TABLE kv_settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
CREATE TABLE users (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    username TEXT NOT NULL UNIQUE,
                    password_hash TEXT NOT NULL,
                    role TEXT NOT NULL CHECK (role IN ('admin', 'viewer')),
                    can_view_dashboard INTEGER NOT NULL DEFAULT 1,
                    can_manage_silences INTEGER NOT NULL DEFAULT 0,
                    can_manage_alarms INTEGER NOT NULL DEFAULT 0,
                    can_manage_telegram INTEGER NOT NULL DEFAULT 0,
                    can_manage_nodes INTEGER NOT NULL DEFAULT 0,
                    can_manage_users INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
CREATE TABLE sessions (
                    token_hash TEXT PRIMARY KEY,
                    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                    created_at TEXT NOT NULL,
                    expires_at TEXT NOT NULL
                );
CREATE INDEX idx_sessions_expires ON sessions(expires_at);
CREATE TABLE nodes (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL UNIQUE,
                    url TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    tags_json TEXT NOT NULL DEFAULT '[]',
                    poll_interval_sec INTEGER,
                    baseline_gpu_count INTEGER,
                    baseline_gpu_uuids_json TEXT NOT NULL DEFAULT '[]',
                    baseline_has_cpu_temp INTEGER NOT NULL DEFAULT 0,
                    last_seen_at TEXT,
                    last_latency_ms INTEGER,
                    consecutive_failures INTEGER NOT NULL DEFAULT 0,
                    first_failure_at TEXT,
                    last_error TEXT,
                    latest_snapshot_json TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
CREATE TABLE host_overrides (
                    host TEXT PRIMARY KEY,
                    policy_json TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
CREATE TABLE host_samples (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    host TEXT NOT NULL,
                    ts INTEGER NOT NULL,
                    cpu_pct REAL,
                    cpu_temp_c REAL,
                    mem_pct REAL,
                    mem_used_bytes INTEGER,
                    mem_total_bytes INTEGER,
                    sensor_error_count INTEGER NOT NULL DEFAULT 0,
                    latency_ms INTEGER
                );
CREATE INDEX idx_host_samples_host_ts ON host_samples(host, ts);
CREATE TABLE gpu_samples (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    host TEXT NOT NULL,
                    gpu_index INTEGER NOT NULL,
                    vendor TEXT NOT NULL,
                    model TEXT NOT NULL,
                    ts INTEGER NOT NULL,
                    temp_c REAL,
                    hotspot_temp_c REAL,
                    util_pct REAL,
                    vram_pct REAL,
                    vram_used_bytes INTEGER,
                    vram_total_bytes INTEGER,
                    power_watts REAL
                );
CREATE INDEX idx_gpu_samples_host_ts ON gpu_samples(host, gpu_index, ts);
CREATE TABLE alerts (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    fingerprint TEXT NOT NULL UNIQUE,
                    host TEXT NOT NULL,
                    device TEXT,
                    kind TEXT NOT NULL,
                    severity TEXT NOT NULL,
                    state TEXT NOT NULL,
                    metric TEXT NOT NULL,
                    value REAL,
                    threshold REAL,
                    message TEXT NOT NULL,
                    started_at TEXT NOT NULL,
                    last_seen_at TEXT NOT NULL,
                    resolved_at TEXT,
                    last_notified_at TEXT,
                    silenced INTEGER NOT NULL DEFAULT 0
                );
CREATE INDEX idx_alerts_state ON alerts(state);
CREATE TABLE silences (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    host TEXT,
                    kind TEXT,
                    reason TEXT NOT NULL,
                    created_by TEXT NOT NULL,
                    starts_at TEXT NOT NULL,
                    ends_at TEXT NOT NULL
                );
CREATE INDEX idx_silences_ends ON silences(ends_at);
PRAGMA user_version = 1;
INSERT INTO kv_settings VALUES ('alarms','{"cpu_temp":{"enabled":true,"warn":60.0,"crit":150.0,"for_sec":0},"gpu_temp":{"enabled":true,"warn":80.0,"crit":85.0,"for_sec":120},"gpu_hotspot_temp":{"enabled":true,"warn":95.0,"crit":105.0,"for_sec":120},"cpu_usage_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":300},"memory_usage_pct":{"enabled":true,"warn":85.0,"crit":95.0,"for_sec":120},"gpu_usage_high_pct":{"enabled":false,"warn":95.0,"crit":99.0,"for_sec":600},"gpu_usage_idle_enabled":false,"gpu_usage_idle_below_pct":5.0,"gpu_usage_idle_for_sec":1800,"gpu_vram_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":120},"offline_enabled":true,"offline_after_failures":5,"offline_after_sec":60,"sensor_error_enabled":true,"sensor_error_for_sec":60,"hardware_drop_enabled":true,"stale_telemetry_enabled":true,"stale_after_sec":90,"high_latency_ms":2500,"hysteresis_c":2.0,"hysteresis_pct":3.0,"renotify_interval_min":60}'),('telegram_bot_token','123:TOKEN'),('telegram_meta','{"enabled":true,"token_configured":true,"token_hint":"\u2022\u2022\u2022\u2022OKEN","chat_id":"-100123","send_resolved":true,"dashboard_url":"http://10.0.1.5:8080"}');
INSERT INTO users VALUES (1,'james','$argon2id$fake','admin',1,1,1,1,1,1,'2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00');
INSERT INTO nodes VALUES (1,'rig-01','http://10.0.1.11:9110',1,'["lab"]',NULL,2,'["GPU-aaaa","GPU-bbbb"]',1,'2026-12-20T10:00:00+00:00',12,0,NULL,NULL,'{"schema_version":1,"node_version":"0.1.0","hostname":"rig-01","os_pretty":"CachyOS","kernel":"6.12.0","uptime_sec":982157,"collected_at":"2026-12-22T18:29:13.186746089Z","cpu":{"model":"AMD Ryzen 9 7900X3D 12-Core Processor","vendor":"amd","logical_cores":24,"physical_cores":12,"usage_pct":0.5,"temp_c":41.1,"temp_source":"k10temp/Tctl","sensors":[]},"memory":{"total_bytes":67104751616,"used_bytes":14741458944,"available_bytes":52363292672,"usage_pct":22.0},"gpus":[{"index":0,"vendor":"nvidia","model":"NVIDIA GeForce RTX 3080","uuid":"GPU-aaaa","pci_bus_id":"00000000:01:00.0","power_state":"active","temp_c":32.0,"util_pct":0.0,"vram_used_bytes":22085632,"vram_total_bytes":10737418240,"vram_pct":0.2,"power_watts":25.7,"fan_pct":0.0},{"index":1,"vendor":"nvidia","model":"NVIDIA GeForce RTX 3080","uuid":"GPU-bbbb","pci_bus_id":"00000000:02:00.0","power_state":"active","temp_c":32.0,"util_pct":0.0,"vram_used_bytes":22085632,"vram_total_bytes":10737418240,"vram_pct":0.2,"power_watts":25.7,"fan_pct":0.0}],"sensor_errors":[]}','2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00');
INSERT INTO nodes VALUES (2,'rig-02','http://10.0.1.12:9110',1,'[]',NULL,NULL,'[]',0,NULL,NULL,0,NULL,NULL,NULL,'2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00');
INSERT INTO host_overrides VALUES ('rig-01','{"cpu_temp":{"enabled":true,"warn":55.0,"crit":150.0,"for_sec":0},"gpu_temp":{"enabled":true,"warn":80.0,"crit":85.0,"for_sec":120},"gpu_hotspot_temp":{"enabled":true,"warn":95.0,"crit":105.0,"for_sec":120},"cpu_usage_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":300},"memory_usage_pct":{"enabled":true,"warn":85.0,"crit":95.0,"for_sec":120},"gpu_usage_high_pct":{"enabled":false,"warn":95.0,"crit":99.0,"for_sec":600},"gpu_usage_idle_enabled":false,"gpu_usage_idle_below_pct":5.0,"gpu_usage_idle_for_sec":1800,"gpu_vram_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":120},"offline_enabled":true,"offline_after_failures":5,"offline_after_sec":60,"sensor_error_enabled":true,"sensor_error_for_sec":60,"hardware_drop_enabled":true,"stale_telemetry_enabled":true,"stale_after_sec":90,"high_latency_ms":2500,"hysteresis_c":2.0,"hysteresis_pct":3.0,"renotify_interval_min":60}','2026-12-20T10:00:00+00:00'),('deleted-host','{"cpu_temp":{"enabled":true,"warn":55.0,"crit":150.0,"for_sec":0},"gpu_temp":{"enabled":true,"warn":80.0,"crit":85.0,"for_sec":120},"gpu_hotspot_temp":{"enabled":true,"warn":95.0,"crit":105.0,"for_sec":120},"cpu_usage_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":300},"memory_usage_pct":{"enabled":true,"warn":85.0,"crit":95.0,"for_sec":120},"gpu_usage_high_pct":{"enabled":false,"warn":95.0,"crit":99.0,"for_sec":600},"gpu_usage_idle_enabled":false,"gpu_usage_idle_below_pct":5.0,"gpu_usage_idle_for_sec":1800,"gpu_vram_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":120},"offline_enabled":true,"offline_after_failures":5,"offline_after_sec":60,"sensor_error_enabled":true,"sensor_error_for_sec":60,"hardware_drop_enabled":true,"stale_telemetry_enabled":true,"stale_after_sec":90,"high_latency_ms":2500,"hysteresis_c":2.0,"hysteresis_pct":3.0,"renotify_interval_min":60}','2026-12-20T10:00:00+00:00');
INSERT INTO host_samples (host,ts,cpu_pct,cpu_temp_c,mem_pct,sensor_error_count) VALUES ('rig-01',1000,10,50,20,0),('rig-01',1010,11,51,21,0),('deleted-host',1000,1,1,1,0);
INSERT INTO gpu_samples (host,gpu_index,vendor,model,ts,temp_c) VALUES ('rig-01',0,'nvidia','A',1000,60),('rig-01',1,'nvidia','B',1000,70),('rig-01',5,'amd','gone',1000,80);
INSERT INTO alerts VALUES (1,'rig-01::cpu_temp','rig-01',NULL,'cpu_temp','warning','firing','m',85,80,'msg','2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00',NULL,'2026-12-20T10:00:00+00:00',0);
INSERT INTO alerts VALUES (2,'rig-01::gpu:1:temp','rig-01',NULL,'gpu_temp','warning','firing','m',85,80,'msg','2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00',NULL,NULL,0);
INSERT INTO alerts VALUES (3,'rig-01::memory_usage','rig-01',NULL,'memory_usage','warning','resolved','m',85,80,'msg','2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00',0);
INSERT INTO alerts VALUES (4,'deleted-host::cpu_temp','deleted-host',NULL,'cpu_temp','warning','firing','m',85,80,'msg','2026-12-20T10:00:00+00:00','2026-12-20T10:00:00+00:00',NULL,NULL,0);
INSERT INTO silences VALUES (1,'rig-01',NULL,'move','james','2026-12-20T10:00:00+00:00','2099-01-01T00:00:00+00:00'),(2,NULL,'gpu_temp','all','james','2026-12-20T10:00:00+00:00','2099-01-01T00:00:00+00:00'),(3,'deleted-host',NULL,'x','james','2026-12-20T10:00:00+00:00','2099-01-01T00:00:00+00:00');
