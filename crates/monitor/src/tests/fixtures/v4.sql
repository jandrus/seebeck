-- A database of version 4 of the schema, before every machine had limits of its own. A real
-- monitor of that version wrote it. ember's own limits were made unreadable afterwards,
-- quill is disabled and birch never answered. v4-limits.json has the limits that the same
-- monitor used for each machine.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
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
    silenced INTEGER NOT NULL DEFAULT 0);
INSERT INTO "alerts" VALUES(1,5,'demo-0',NULL,NULL,'cpu_temp','warning','resolved','cpu_temp',NULL,NULL,'CPU temperature on quill (Intel(R) Core(TM) i9-14900K) is 83.4°C (threshold 80.0°C)','2026-12-20T16:29:27+00:00','2026-12-20T16:50:27+00:00','2026-12-20T16:50:27+00:00','recovered',0,0);
INSERT INTO "alerts" VALUES(5,1,'1:gpu:GPU-atlas-1:temp','GPU 1 (NVIDIA GeForce RTX 4090)','GPU-atlas-1','gpu_temp','warning','firing','gpu.1.temp_c',71.0,70.0,'GPU 1 (NVIDIA GeForce RTX 4090) on atlas temperature is 71.0°C (threshold 70.0°C)','2026-12-22T09:59:42.718967439+00:00','2026-12-22T09:59:47.720124928+00:00',NULL,NULL,0,0);
INSERT INTO "alerts" VALUES(6,6,'6:host_offline',NULL,NULL,'host_offline','critical','firing','host.online',0.0,1.0,'Host birch is offline (4 consecutive failures): connection closed before message completed','2026-12-22T09:59:44.636650399+00:00','2026-12-22T09:59:49.639461445+00:00',NULL,NULL,0,0);
CREATE TABLE announcements (
    alert_id INTEGER NOT NULL REFERENCES alerts(id) ON DELETE CASCADE,
    channel TEXT NOT NULL,
    severity TEXT NOT NULL,
    notified_at TEXT NOT NULL,
    PRIMARY KEY (alert_id, channel)
) WITHOUT ROWID;
INSERT INTO "announcements" VALUES(5,'telegram','warning','2026-12-22T09:59:47.720124928+00:00');
CREATE TABLE disks (
    id INTEGER PRIMARY KEY,
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('filesystem', 'nvme')),
    disk_id TEXT NOT NULL,
    name TEXT NOT NULL,
    detail TEXT NOT NULL,
    path_key TEXT,
    remembered INTEGER NOT NULL,
    UNIQUE (node_id, disk_id)
);
INSERT INTO "disks" VALUES(1,1,'filesystem','fs-atlas-0','/','btrfs','atlas/',1);
INSERT INTO "disks" VALUES(2,1,'filesystem','fs-atlas-1','/models','xfs','atlas/models',1);
INSERT INTO "disks" VALUES(3,1,'nvme','nvme-atlas-0','nvme0','Samsung SSD 990 PRO 2TB',NULL,1);
INSERT INTO "disks" VALUES(4,1,'nvme','nvme-atlas-1','nvme1','WD_BLACK SN850X 4000GB',NULL,1);
INSERT INTO "disks" VALUES(5,2,'filesystem','fs-ember-0','/','ext4','ember/',1);
INSERT INTO "disks" VALUES(6,2,'nvme','nvme-ember-0','nvme0','Samsung SSD 980 PRO 1TB',NULL,1);
INSERT INTO "disks" VALUES(7,3,'filesystem','fs-forge-0','/','ext4','forge/',1);
INSERT INTO "disks" VALUES(8,3,'filesystem','fs-forge-1','/scratch','xfs','forge/scratch',1);
INSERT INTO "disks" VALUES(9,3,'nvme','nvme-forge-0','nvme0','SAMSUNG MZQL27T6HBLA',NULL,1);
INSERT INTO "disks" VALUES(10,3,'nvme','nvme-forge-1','nvme1','SAMSUNG MZQL27T6HBLA',NULL,1);
INSERT INTO "disks" VALUES(11,4,'filesystem','fs-nimbus-0','/','ext4','nimbus/',1);
INSERT INTO "disks" VALUES(12,4,'filesystem','fs-nimbus-1','/srv/backup','ext4','nimbus/srv/backup',1);
INSERT INTO "disks" VALUES(13,5,'filesystem','fs-quill-0','/','ext4','quill/',1);
INSERT INTO "disks" VALUES(14,5,'filesystem','fs-quill-1','/home','ext4','quill/home',1);
INSERT INTO "disks" VALUES(15,5,'nvme','nvme-quill-0','nvme0','CT2000T500SSD8',NULL,1);
CREATE TABLE filesystem_samples (
    disk INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    used_pct REAL NOT NULL,
    inodes_used_pct REAL,
    PRIMARY KEY (disk, ts)
) WITHOUT ROWID;
INSERT INTO "filesystem_samples" VALUES(1,1797933582,61.036629066418641,NULL);
INSERT INTO "filesystem_samples" VALUES(2,1797933582,97.552034254333236,11.666666666666666);
INSERT INTO "filesystem_samples" VALUES(5,1797933582,44.029443932262225,4.666666666666667);
INSERT INTO "filesystem_samples" VALUES(7,1797933582,82.98456942583239,4.666666666666667);
INSERT INTO "filesystem_samples" VALUES(8,1797933582,71.016442922238653,11.666666666666666);
INSERT INTO "filesystem_samples" VALUES(11,1797933582,30.971179776119723,5.0);
INSERT INTO "filesystem_samples" VALUES(12,1797933582,93.010933005605196,12.0);
INSERT INTO "filesystem_samples" VALUES(13,1797933572,57.9729550596848,4.666666666666667);
INSERT INTO "filesystem_samples" VALUES(14,1797933572,65.97492113532762,11.666666666666666);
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
INSERT INTO "gpu_samples" VALUES(7250,5,'GPU-quill-0',0,'nvidia','NVIDIA GeForce RTX 3080',1797933572,41.0,NULL,15.5,27.2,2921464247,10737418240,68.7);
INSERT INTO "gpu_samples" VALUES(7269,1,'GPU-atlas-0',0,'nvidia','NVIDIA GeForce RTX 4090',1797933587,61.2,NULL,55.9,60.8,15673603773,25769803776,286.2);
INSERT INTO "gpu_samples" VALUES(7270,1,'GPU-atlas-1',1,'nvidia','NVIDIA GeForce RTX 4090',1797933587,71.0,NULL,98.8,83.2,21440599059,25769803776,397.6);
INSERT INTO "gpu_samples" VALUES(7271,1,'GPU-atlas-2',2,'amd','Radeon RX 7900 XTX',1797933587,39.5,49.4,8.6,24.4,6276283804,25769803776,32.8);
INSERT INTO "gpu_samples" VALUES(7272,2,'GPU-ember-0',0,'amd','Radeon RX 6800 XT',1797933587,40.1,50.1,15.3,31.8,5455308990,17179869184,82.6);
INSERT INTO "gpu_samples" VALUES(7273,2,'GPU-ember-1',1,'amd','Radeon RX 6800 XT',1797933587,61.6,77.0,89.7,78.7,13512384832,17179869184,239.4);
INSERT INTO "gpu_samples" VALUES(7274,3,'GPU-forge-0',0,'nvidia','NVIDIA RTX A6000',1797933587,69.6,NULL,95.7,81.7,42083344604,51539607552,262.9);
INSERT INTO "gpu_samples" VALUES(7275,3,'GPU-forge-1',1,'nvidia','NVIDIA RTX A6000',1797933587,70.3,NULL,99.4,79.1,40745072633,51539607552,280.5);
INSERT INTO "gpu_samples" VALUES(7276,3,'GPU-forge-2',2,'nvidia','NVIDIA RTX A6000',1797933587,67.0,NULL,69.0,71.9,37031509429,51539607552,229.1);
INSERT INTO "gpu_samples" VALUES(7277,3,'GPU-forge-3',3,'nvidia','NVIDIA RTX A6000',1797933587,70.0,NULL,89.0,78.6,40528483231,51539607552,237.7);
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
INSERT INTO "host_samples" VALUES(3625,5,1797933572,17.5,55.0,36.7,25220448296,68719476736,0,1);
INSERT INTO "host_samples" VALUES(3634,1,1797933587,42.8,65.1,53.7,36917404063,68719476736,0,1);
INSERT INTO "host_samples" VALUES(3635,2,1797933587,27.9,54.9,60.7,20868106055,34359738368,0,1);
INSERT INTO "host_samples" VALUES(3636,3,1797933587,47.5,53.5,69.3,190586830324,274877906944,0,1);
INSERT INTO "host_samples" VALUES(3637,4,1797933587,19.9,33.4,44.0,60433391154,137438953472,0,1);
CREATE TABLE kv_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT INTO "kv_settings" VALUES('access','{"allow_anonymous_view":true}');
INSERT INTO "kv_settings" VALUES('alarms','{"cpu_temp":{"enabled":true,"warn":77.0,"crit":90.0,"for_sec":120},"gpu_temp":{"enabled":true,"warn":80.0,"crit":85.0,"for_sec":2},"gpu_hotspot_temp":{"enabled":true,"warn":95.0,"crit":105.0,"for_sec":120},"cpu_usage_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":300},"memory_usage_pct":{"enabled":true,"warn":85.0,"crit":95.0,"for_sec":120},"gpu_usage_high_pct":{"enabled":false,"warn":95.0,"crit":99.0,"for_sec":600},"gpu_usage_idle_enabled":false,"gpu_usage_idle_below_pct":5.0,"gpu_usage_idle_for_sec":1800,"gpu_vram_pct":{"enabled":true,"warn":90.0,"crit":98.0,"for_sec":120},"disk_used_pct":{"enabled":true,"warn":90.0,"crit":95.0,"for_sec":2},"disk_free_warn_gib":50,"disk_free_crit_gib":20,"disk_inodes_pct":{"enabled":true,"warn":90.0,"crit":95.0,"for_sec":60},"disk_not_mounted_enabled":true,"nvme_temp":{"enabled":true,"warn":70.0,"crit":80.0,"for_sec":90},"offline_enabled":true,"offline_after_failures":3,"offline_after_sec":60,"sensor_error_enabled":true,"sensor_error_for_sec":60,"hardware_drop_enabled":true,"stale_telemetry_enabled":true,"stale_after_sec":90,"high_latency_ms":2500,"clock_skew_enabled":true,"clock_skew_max_sec":300,"hysteresis_c":2.0,"hysteresis_pct":3.0,"renotify_interval_min":45}');
INSERT INTO "kv_settings" VALUES('telegram_bot_token','123:TOKEN');
INSERT INTO "kv_settings" VALUES('telegram_meta','{"enabled":true,"token_configured":true,"token_hint":"••••OKEN","chat_id":"-100123","send_resolved":true,"dashboard_url":"http://10.0.1.5:8080"}');
CREATE TABLE node_overrides (
    node_id INTEGER PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
    override_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
INSERT INTO "node_overrides" VALUES(1,'{"gpu_temp":{"warn":70.0},"gpu_usage_idle_enabled":true,"gpu_usage_idle_below_pct":2.5,"disk_free_warn_gib":400}','2026-12-22T09:59:34.619815594+00:00');
INSERT INTO "node_overrides" VALUES(2,'{"cpu_temp":{"warn":60.0},"from_somewhere_else":1}','2026-12-22T09:59:34.628461675+00:00');
INSERT INTO "node_overrides" VALUES(4,'{"offline_enabled":false,"hysteresis_c":4.5}','2026-12-22T09:59:34.622626528+00:00');
INSERT INTO "node_overrides" VALUES(5,'{"cpu_usage_pct":{"enabled":false,"crit":99.0}}','2026-12-22T09:59:34.625438374+00:00');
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
INSERT INTO "nodes" VALUES(1,'atlas','http://atlas.lan:9110',1,'[]',NULL,'2026-12-22T09:59:20.589714387+00:00','2026-12-22T09:59:20.589714387+00:00','[{"id":"GPU-atlas-0","model":"NVIDIA GeForce RTX 4090","pci_bus_id":"0000:01:00.0"},{"id":"GPU-atlas-1","model":"NVIDIA GeForce RTX 4090","pci_bus_id":"0000:02:00.0"},{"id":"GPU-atlas-2","model":"Radeon RX 7900 XTX","pci_bus_id":"0000:03:00.0"}]',1,'2026-12-22T09:59:47.720124928+00:00',1,0,NULL,NULL,'{"schema_version":3,"node_version":"0.2.0","hostname":"atlas","os_pretty":"Arch Linux","kernel":"6.18","uptime_sec":864000,"collected_at":"2026-12-22T09:59:47.719686Z","sample_interval_sec":5,"cpu":{"model":"AMD Ryzen 9 7950X","vendor":"amd","logical_cores":32,"usage_pct":42.8,"temp_c":65.1},"memory":{"total_bytes":68719476736,"used_bytes":36917404063,"available_bytes":31802072673,"usage_pct":53.7},"gpus":[{"index":0,"vendor":"nvidia","model":"NVIDIA GeForce RTX 4090","uuid":"GPU-atlas-0","pci_bus_id":"0000:01:00.0","power_state":"active","temp_c":61.2,"util_pct":55.9,"vram_used_bytes":15673603773,"vram_total_bytes":25769803776,"vram_pct":60.8,"power_watts":286.2,"fan_pct":53.0},{"index":1,"vendor":"nvidia","model":"NVIDIA GeForce RTX 4090","uuid":"GPU-atlas-1","pci_bus_id":"0000:02:00.0","power_state":"active","temp_c":71.0,"util_pct":98.8,"vram_used_bytes":21440599059,"vram_total_bytes":25769803776,"vram_pct":83.2,"power_watts":397.6,"fan_pct":69.0},{"index":2,"vendor":"amd","model":"Radeon RX 7900 XTX","uuid":"GPU-atlas-2","pci_bus_id":"0000:03:00.0","power_state":"active","temp_c":39.5,"hotspot_temp_c":49.4,"util_pct":8.6,"vram_used_bytes":6276283804,"vram_total_bytes":25769803776,"vram_pct":24.4,"power_watts":32.8,"fan_pct":20.0}],"filesystems":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[{"id":"fs-atlas-0","temporary_id":false,"path":"/","path_key":"atlas/","fs_type":"btrfs","read_only":false,"removable":false,"total_bytes":1999307276288,"used_bytes":1220309766125,"free_bytes":778997510163,"used_pct":61.03662906641864},{"id":"fs-atlas-1","temporary_id":false,"path":"/models","path_key":"atlas/models","fs_type":"xfs","read_only":false,"removable":false,"total_bytes":4000762036224,"used_bytes":3902824752011,"free_bytes":97937284213,"used_pct":97.55203425433324,"inodes_used_pct":11.666666666666666}]},"nvme":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[{"id":"nvme-atlas-0","name":"nvme0","model":"Samsung SSD 990 PRO 2TB","temp_c":48.0,"crit_c":85.0},{"id":"nvme-atlas-1","name":"nvme1","model":"WD_BLACK SN850X 4000GB","temp_c":53.1,"crit_c":90.0}]},"sensor_errors":[],"unsupported":[]}','2026-12-22T09:59:47.719686+00:00','2026-12-22T09:59:47.720124928+00:00',0);
INSERT INTO "nodes" VALUES(2,'ember','http://ember.lan:9110',1,'[]',NULL,'2026-12-22T09:59:20.589946320+00:00','2026-12-22T09:59:20.589946320+00:00','[{"id":"GPU-ember-0","model":"Radeon RX 6800 XT","pci_bus_id":"0000:01:00.0"},{"id":"GPU-ember-1","model":"Radeon RX 6800 XT","pci_bus_id":"0000:02:00.0"}]',1,'2026-12-22T09:59:47.720124928+00:00',1,0,NULL,NULL,'{"schema_version":3,"node_version":"0.2.0","hostname":"ember","os_pretty":"Arch Linux","kernel":"6.18","uptime_sec":864000,"collected_at":"2026-12-22T09:59:47.719072Z","sample_interval_sec":5,"cpu":{"model":"AMD Ryzen 7 5800X","vendor":"amd","logical_cores":16,"usage_pct":27.9,"temp_c":54.9},"memory":{"total_bytes":34359738368,"used_bytes":20868106055,"available_bytes":13491632313,"usage_pct":60.7},"gpus":[{"index":0,"vendor":"amd","model":"Radeon RX 6800 XT","uuid":"GPU-ember-0","pci_bus_id":"0000:01:00.0","power_state":"active","temp_c":40.1,"hotspot_temp_c":50.1,"util_pct":15.3,"vram_used_bytes":5455308990,"vram_total_bytes":17179869184,"vram_pct":31.8,"power_watts":82.6,"fan_pct":20.0},{"index":1,"vendor":"amd","model":"Radeon RX 6800 XT","uuid":"GPU-ember-1","pci_bus_id":"0000:02:00.0","power_state":"active","temp_c":61.6,"hotspot_temp_c":77.0,"util_pct":89.7,"vram_used_bytes":13512384832,"vram_total_bytes":17179869184,"vram_pct":78.7,"power_watts":239.4,"fan_pct":54.0}],"filesystems":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[{"id":"fs-ember-0","temporary_id":false,"path":"/","path_key":"ember/","fs_type":"ext4","read_only":false,"removable":false,"total_bytes":982473768960,"used_bytes":432577737253,"free_bytes":549896031707,"used_pct":44.029443932262225,"inodes_used_pct":4.666666666666667}]},"nvme":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[{"id":"nvme-ember-0","name":"nvme0","model":"Samsung SSD 980 PRO 1TB","temp_c":46.0,"crit_c":85.0}]},"sensor_errors":[],"unsupported":[]}','2026-12-22T09:59:47.719072+00:00','2026-12-22T09:59:47.720124928+00:00',0);
INSERT INTO "nodes" VALUES(3,'forge','http://forge.lan:9110',1,'[]',NULL,'2026-12-22T09:59:20.590094938+00:00','2026-12-22T09:59:20.590094938+00:00','[{"id":"GPU-forge-0","model":"NVIDIA RTX A6000","pci_bus_id":"0000:01:00.0"},{"id":"GPU-forge-1","model":"NVIDIA RTX A6000","pci_bus_id":"0000:02:00.0"},{"id":"GPU-forge-2","model":"NVIDIA RTX A6000","pci_bus_id":"0000:03:00.0"},{"id":"GPU-forge-3","model":"NVIDIA RTX A6000","pci_bus_id":"0000:04:00.0"}]',1,'2026-12-22T09:59:47.720124928+00:00',1,0,NULL,NULL,'{"schema_version":3,"node_version":"0.2.0","hostname":"forge","os_pretty":"Arch Linux","kernel":"6.18","uptime_sec":864000,"collected_at":"2026-12-22T09:59:47.719354Z","sample_interval_sec":5,"cpu":{"model":"AMD EPYC 9354 32-Core Processor","vendor":"amd","logical_cores":64,"usage_pct":47.5,"temp_c":53.5},"memory":{"total_bytes":274877906944,"used_bytes":190586830324,"available_bytes":84291076620,"usage_pct":69.3},"gpus":[{"index":0,"vendor":"nvidia","model":"NVIDIA RTX A6000","uuid":"GPU-forge-0","pci_bus_id":"0000:01:00.0","power_state":"active","temp_c":69.6,"util_pct":95.7,"vram_used_bytes":42083344604,"vram_total_bytes":51539607552,"vram_pct":81.7,"power_watts":262.9,"fan_pct":66.0},{"index":1,"vendor":"nvidia","model":"NVIDIA RTX A6000","uuid":"GPU-forge-1","pci_bus_id":"0000:02:00.0","power_state":"active","temp_c":70.3,"util_pct":99.4,"vram_used_bytes":40745072633,"vram_total_bytes":51539607552,"vram_pct":79.1,"power_watts":280.5,"fan_pct":67.0},{"index":2,"vendor":"nvidia","model":"NVIDIA RTX A6000","uuid":"GPU-forge-2","pci_bus_id":"0000:03:00.0","power_state":"active","temp_c":67.0,"util_pct":69.0,"vram_used_bytes":37031509429,"vram_total_bytes":51539607552,"vram_pct":71.9,"power_watts":229.1,"fan_pct":62.0},{"index":3,"vendor":"nvidia","model":"NVIDIA RTX A6000","uuid":"GPU-forge-3","pci_bus_id":"0000:04:00.0","power_state":"active","temp_c":70.0,"util_pct":89.0,"vram_used_bytes":40528483231,"vram_total_bytes":51539607552,"vram_pct":78.6,"power_watts":237.7,"fan_pct":67.0}],"filesystems":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[{"id":"fs-forge-0","temporary_id":false,"path":"/","path_key":"forge/","fs_type":"ext4","read_only":false,"removable":false,"total_bytes":471372660736,"used_bytes":391166572902,"free_bytes":80206087834,"used_pct":82.98456942583239,"inodes_used_pct":4.666666666666667},{"id":"fs-forge-1","temporary_id":false,"path":"/scratch","path_key":"forge/scratch","fs_type":"xfs","read_only":false,"removable":false,"total_bytes":15359876792320,"used_bytes":10908038135144,"free_bytes":4451838657176,"used_pct":71.01644292223865,"inodes_used_pct":11.666666666666666}]},"nvme":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[{"id":"nvme-forge-0","name":"nvme0","model":"SAMSUNG MZQL27T6HBLA","temp_c":41.7,"crit_c":83.0},{"id":"nvme-forge-1","name":"nvme1","model":"SAMSUNG MZQL27T6HBLA","temp_c":45.0,"crit_c":83.0}]},"sensor_errors":[],"unsupported":[]}','2026-12-22T09:59:47.719354+00:00','2026-12-22T09:59:47.720124928+00:00',0);
INSERT INTO "nodes" VALUES(4,'nimbus','http://nimbus.lan:9110',1,'[]',NULL,'2026-12-22T09:59:20.590246221+00:00','2026-12-22T09:59:20.590246221+00:00','[]',1,'2026-12-22T09:59:47.720124928+00:00',1,0,NULL,NULL,'{"schema_version":3,"node_version":"0.2.0","hostname":"nimbus","os_pretty":"Arch Linux","kernel":"6.18","uptime_sec":864000,"collected_at":"2026-12-22T09:59:47.718814Z","sample_interval_sec":5,"cpu":{"model":"Intel(R) Xeon(R) E-2378 CPU @ 2.60GHz","vendor":"intel","logical_cores":16,"usage_pct":19.9,"temp_c":33.4},"memory":{"total_bytes":137438953472,"used_bytes":60433391154,"available_bytes":77005562318,"usage_pct":44.0},"gpus":[],"filesystems":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[{"id":"fs-nimbus-0","temporary_id":false,"path":"/","path_key":"nimbus/","fs_type":"ext4","read_only":false,"removable":false,"total_bytes":235149459456,"used_bytes":72828561830,"free_bytes":162320897626,"used_pct":30.971179776119723,"inodes_used_pct":5.0},{"id":"fs-nimbus-1","temporary_id":false,"path":"/srv/backup","path_key":"nimbus/srv/backup","fs_type":"ext4","read_only":false,"removable":false,"total_bytes":19920058318848,"used_bytes":18527832097621,"free_bytes":1392226221227,"used_pct":93.0109330056052,"inodes_used_pct":12.0}]},"nvme":{"taken_at":"2026-12-22T09:59:40Z","interval_sec":10,"complete":true,"items":[]},"sensor_errors":[],"unsupported":[]}','2026-12-22T09:59:47.718814+00:00','2026-12-22T09:59:47.720124928+00:00',0);
INSERT INTO "nodes" VALUES(5,'quill','http://quill.lan:9110',0,'[]',NULL,'2026-12-22T09:59:20.590400900+00:00','2026-12-22T09:59:34.632502979+00:00','[{"id":"GPU-quill-0","model":"NVIDIA GeForce RTX 3080","pci_bus_id":"0000:01:00.0"}]',1,'2026-12-22T09:59:32.714485606+00:00',1,0,NULL,NULL,'{"schema_version":3,"node_version":"0.2.0","hostname":"quill","os_pretty":"Arch Linux","kernel":"6.18","uptime_sec":864000,"collected_at":"2026-12-22T09:59:32.712819Z","sample_interval_sec":5,"cpu":{"model":"Intel(R) Core(TM) i9-14900K","vendor":"intel","logical_cores":32,"usage_pct":17.5,"temp_c":55.0},"memory":{"total_bytes":68719476736,"used_bytes":25220448296,"available_bytes":43499028440,"usage_pct":36.7},"gpus":[{"index":0,"vendor":"nvidia","model":"NVIDIA GeForce RTX 3080","uuid":"GPU-quill-0","pci_bus_id":"0000:01:00.0","power_state":"active","temp_c":41.0,"util_pct":15.5,"vram_used_bytes":2921464247,"vram_total_bytes":10737418240,"vram_pct":27.2,"power_watts":68.7,"fan_pct":21.0}],"filesystems":{"taken_at":"2026-12-22T09:59:30Z","interval_sec":10,"complete":true,"items":[{"id":"fs-quill-0","temporary_id":false,"path":"/","path_key":"quill/","fs_type":"ext4","read_only":false,"removable":false,"total_bytes":490700013568,"used_bytes":284473298343,"free_bytes":206226715225,"used_pct":57.9729550596848,"inodes_used_pct":4.666666666666667},{"id":"fs-quill-1","temporary_id":false,"path":"/home","path_key":"quill/home","fs_type":"ext4","read_only":false,"removable":false,"total_bytes":1510754746368,"used_bytes":996719252464,"free_bytes":514035493904,"used_pct":65.97492113532762,"inodes_used_pct":11.666666666666666}]},"nvme":{"taken_at":"2026-12-22T09:59:30Z","interval_sec":10,"complete":true,"items":[{"id":"nvme-quill-0","name":"nvme0","model":"CT2000T500SSD8","temp_c":37.7,"crit_c":83.0}]},"sensor_errors":[],"unsupported":[]}','2026-12-22T09:59:32.712819+00:00','2026-12-22T09:59:32.714485606+00:00',0);
INSERT INTO "nodes" VALUES(6,'birch','http://127.0.0.1:9',1,'[]',NULL,'2026-12-22T09:59:34.631332321+00:00','2026-12-22T09:59:34.631332321+00:00','[]',0,NULL,NULL,4,'2026-12-22T09:59:34.644887798+00:00','connection closed before message completed',NULL,NULL,NULL,NULL);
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
, channel TEXT NOT NULL DEFAULT 'telegram');
CREATE TABLE nvme_samples (
    disk INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    temp_c REAL NOT NULL,
    PRIMARY KEY (disk, ts)
) WITHOUT ROWID;
INSERT INTO "nvme_samples" VALUES(3,1797933582,48.0);
INSERT INTO "nvme_samples" VALUES(4,1797933582,53.1);
INSERT INTO "nvme_samples" VALUES(6,1797933582,46.0);
INSERT INTO "nvme_samples" VALUES(9,1797933582,41.7);
INSERT INTO "nvme_samples" VALUES(10,1797933582,45.0);
INSERT INTO "nvme_samples" VALUES(15,1797933572,37.7);
CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
CREATE TABLE silences (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id INTEGER REFERENCES nodes(id) ON DELETE CASCADE,
    kind TEXT,
    reason TEXT NOT NULL,
    created_by TEXT NOT NULL,
    starts_at TEXT NOT NULL,
    ends_at TEXT NOT NULL
);
INSERT INTO "silences" VALUES(1,3,NULL,'tests','admin','2026-12-22T09:59:34.633144959+00:00','2026-12-22T10:29:34.633144959+00:00');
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
INSERT INTO "users" VALUES(1,'admin','hash','admin',1,1,1,1,1,1,'2026-12-22T09:59:20.589418283+00:00','2026-12-22T09:59:20.589418283+00:00');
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
CREATE INDEX idx_filesystem_samples_ts ON filesystem_samples(ts);
CREATE INDEX idx_nvme_samples_ts ON nvme_samples(ts);

INSERT INTO "sqlite_sequence" VALUES('users',1);
INSERT INTO "sqlite_sequence" VALUES('nodes',6);
INSERT INTO "sqlite_sequence" VALUES('host_samples',3637);
INSERT INTO "sqlite_sequence" VALUES('gpu_samples',7277);
INSERT INTO "sqlite_sequence" VALUES('alerts',6);
INSERT INTO "sqlite_sequence" VALUES('silences',1);
COMMIT;
PRAGMA user_version = 4;
