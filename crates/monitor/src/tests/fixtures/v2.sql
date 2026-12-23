-- A database as the first builds of 0.2.0 made it, before email: one alarm that Telegram
-- was told about and one that is still waiting to be sent.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE kv_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT INTO kv_settings VALUES('telegram_bot_token','123:TOKEN');
INSERT INTO kv_settings VALUES('telegram_meta','{"enabled":true,"token_configured":true,"token_hint":"••••OKEN","chat_id":"-100123","send_resolved":true,"dashboard_url":"http://10.0.1.5:8080"}');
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
CREATE TABLE nodes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    url TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    tags_json TEXT NOT NULL DEFAULT '[]',
    poll_interval_sec INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    baseline_gpus_json TEXT NOT NULL DEFAULT '[]',
    baseline_has_cpu_temp INTEGER NOT NULL DEFAULT 0,
    last_seen_at TEXT,
    last_latency_ms INTEGER,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    first_failure_at TEXT,
    last_error TEXT,
    latest_snapshot_json TEXT,
    last_collected_at TEXT,
    advanced_at TEXT,
    clock_skew_sec INTEGER
);
INSERT INTO nodes VALUES(1,'rig-01','http://rig-01:9110',1,'[]',NULL,'2026-12-23T00:33:15.040954147+00:00','2026-12-23T00:33:15.040954147+00:00','[]',0,NULL,NULL,0,NULL,NULL,NULL,NULL,NULL,NULL);
CREATE TABLE node_overrides (
    node_id INTEGER PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
    override_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE host_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    cpu_pct REAL,
    cpu_temp_c REAL,
    mem_pct REAL,
    mem_used_bytes INTEGER,
    mem_total_bytes INTEGER,
    sensor_error_count INTEGER NOT NULL DEFAULT 0,
    latency_ms INTEGER
);
CREATE TABLE gpu_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    gpu_id TEXT NOT NULL,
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
CREATE TABLE alerts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL,
    device TEXT,
    device_id TEXT,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('firing', 'resolved')),
    metric TEXT NOT NULL,
    value REAL,
    threshold REAL,
    message TEXT NOT NULL,
    started_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    resolved_at TEXT,
    resolution TEXT,
    no_data INTEGER NOT NULL DEFAULT 0,
    silenced INTEGER NOT NULL DEFAULT 0,
    announced_severity TEXT,
    last_notified_at TEXT
);
INSERT INTO alerts VALUES(1,1,'1:cpu_temp',NULL,NULL,'cpu_temp','critical','firing','cpu.temp_c',99,90,'CPU temperature is 99.0°C (threshold 90.0°C)','2026-12-22T09:50:00+00:00','2026-12-22T09:59:50+00:00',NULL,NULL,0,0,'critical','2026-12-22T09:50:00+00:00');
INSERT INTO alerts VALUES(2,1,'1:gpu:GPU-0:temp','GPU 0','GPU-0','gpu_temp','warning','firing','gpu.0.temp_c',82,80,'GPU 0 temperature is 82.0°C (threshold 80.0°C)','2026-12-22T09:50:00+00:00','2026-12-22T09:59:50+00:00',NULL,NULL,0,0,'warning','2026-12-22T09:59:00+00:00');
CREATE TABLE silences (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER REFERENCES nodes(id) ON DELETE CASCADE,
    kind TEXT,
    reason TEXT NOT NULL,
    created_by TEXT NOT NULL,
    starts_at TEXT NOT NULL,
    ends_at TEXT NOT NULL
);
CREATE TABLE notifications (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alert_id INTEGER NOT NULL REFERENCES alerts(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    event_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    sent_at TEXT,
    dropped_at TEXT
);
INSERT INTO notifications VALUES(1,1,'fired','{"id": 1, "fingerprint": "1:cpu_temp", "host": "rig-01", "device": null, "kind": "cpu_temp", "severity": "critical", "state": "firing", "metric": "cpu.temp_c", "value": 99.0, "threshold": 90.0, "message": "CPU temperature is 99.0°C (threshold 90.0°C)", "started_at": "2026-12-22T09:50:00Z", "last_seen_at": "2026-12-22T09:59:50Z", "no_data": false, "silenced": false}','2026-12-22T09:50:00+00:00',1,NULL,'2026-12-22T09:50:01+00:00',NULL);
INSERT INTO notifications VALUES(2,2,'fired','{"id": 2, "fingerprint": "1:gpu:GPU-0:temp", "host": "rig-01", "device": "GPU 0", "kind": "gpu_temp", "severity": "warning", "state": "firing", "metric": "gpu.0.temp_c", "value": 82.0, "threshold": 80.0, "message": "GPU 0 temperature is 82.0°C (threshold 80.0°C)", "started_at": "2026-12-22T09:50:00Z", "last_seen_at": "2026-12-22T09:59:50Z", "no_data": false, "silenced": false}','2026-12-22T09:59:00+00:00',1,'timed out',NULL,NULL);
CREATE INDEX idx_sessions_expires ON sessions(expires_at);
CREATE INDEX idx_host_samples_node_ts ON host_samples(node_id, ts);
CREATE INDEX idx_host_samples_ts ON host_samples(ts);
CREATE INDEX idx_gpu_samples_gpu_ts ON gpu_samples(node_id, gpu_id, ts);
CREATE INDEX idx_gpu_samples_ts ON gpu_samples(ts);
CREATE UNIQUE INDEX idx_alerts_open ON alerts(fingerprint) WHERE state = 'firing';
CREATE INDEX idx_alerts_state_seen ON alerts(state, last_seen_at);
CREATE INDEX idx_alerts_node ON alerts(node_id);
CREATE INDEX idx_silences_ends ON silences(ends_at);
CREATE INDEX idx_notifications_open ON notifications(id)
    WHERE sent_at IS NULL AND dropped_at IS NULL;
CREATE INDEX idx_notifications_alert ON notifications(alert_id);
COMMIT;
PRAGMA user_version = 2;
