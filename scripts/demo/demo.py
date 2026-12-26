#!/usr/bin/env python3
"""Demo fleet for the pictures in the README: five simulated machines and a real monitor.

    cargo build --release -p seebeck
    scripts/demo/demo.py                                      # http://127.0.0.1:8099, Ctrl+C ends it
    scripts/demo/demo.py node scripts/demo/record.mjs tour    # runs a command against it

Everything is kept in a temporary folder that is deleted at the end. The machines share one
HTTP proxy, so the monitor can use names such as atlas.lan. All values are functions of the
time, so the prepared history continues in the live readings.
"""
import json
import math
import os
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SEEBECK = os.environ.get("SEEBECK", str(ROOT / "target/release/seebeck"))
PORT = int(os.environ.get("SEEBECK_DEMO_PORT", "8099"))  # The simulated machines use the next one.
WEB, FLEET = f"127.0.0.1:{PORT}", ("127.0.0.1", PORT + 1)
PASSWORD = "demo-password-123"
GIB = 1 << 30
POLL, SCAN = 5, 10  # Seconds. A real node reads its disks every 30 seconds.

R4090, A6000, R3080 = "NVIDIA GeForce RTX 4090", "NVIDIA RTX A6000", "NVIDIA GeForce RTX 3080"
# cpu: model, vendor, threads, °C, use %.   mem: GiB, use %
# gpus: vendor, model, °C, use %, VRAM GiB, VRAM use %, W
# disks: path, type, GiB, use %.   nvme: model, °C, critical °C
HOSTS = {
    "atlas": dict(
        cpu=("AMD Ryzen 9 7950X", "amd", 32, 62, 41), mem=(64, 53),
        gpus=[("nvidia", R4090, 62, 68, 24, 60, 300), ("nvidia", R4090, 72, 96, 24, 83, 420),
              ("amd", "Radeon RX 7900 XTX", 38, 8, 24, 24, 34)],
        disks=[("/", "btrfs", 1862, 61), ("/models", "xfs", 3726, 97.6)],
        nvme=[("Samsung SSD 990 PRO 2TB", 47, 85), ("WD_BLACK SN850X 4000GB", 55, 90)]),
    "ember": dict(
        cpu=("AMD Ryzen 7 5800X", "amd", 16, 56, 27), mem=(32, 61),
        gpus=[("amd", "Radeon RX 6800 XT", 40, 21, 16, 31, 80), ("amd", "Radeon RX 6800 XT", 61, 89, 16, 77, 255)],
        disks=[("/", "ext4", 915, 44)], nvme=[("Samsung SSD 980 PRO 1TB", 44, 85)]),
    "forge": dict(
        cpu=("AMD EPYC 9354 32-Core Processor", "amd", 64, 51, 45), mem=(256, 70),
        gpus=[("nvidia", A6000, 69, 95, 48, 80, 280), ("nvidia", A6000, 71, 95, 48, 80, 280),
              ("nvidia", A6000, 67, 78, 48, 73, 230), ("nvidia", A6000, 69, 80, 48, 77, 235)],
        disks=[("/", "ext4", 439, 83), ("/scratch", "xfs", 14305, 71)],
        nvme=[("SAMSUNG MZQL27T6HBLA", 42, 83), ("SAMSUNG MZQL27T6HBLA", 43, 83)]),
    "nimbus": dict(
        cpu=("Intel(R) Xeon(R) E-2378 CPU @ 2.60GHz", "intel", 16, 38, 19), mem=(128, 43), gpus=[],
        disks=[("/", "ext4", 219, 31), ("/srv/backup", "ext4", 18552, 93)], nvme=[]),
    "quill": dict(
        cpu=("Intel(R) Core(TM) i9-14900K", "intel", 32, 52, 18), mem=(64, 36),
        gpus=[("nvidia", R3080, 42, 17, 10, 27, 72)],
        disks=[("/", "ext4", 457, 58), ("/home", "ext4", 1407, 66)], nvme=[("CT2000T500SSD8", 41, 83)]),
}
# host, kind, severity, message, started (hours ago), lasted (minutes)
PAST_ALERTS = [
    ("quill", "cpu_temp", "warning", "CPU temperature on quill (Intel(R) Core(TM) i9-14900K) is 83.4°C (threshold 80.0°C)", 41.5, 21),
    ("ember", "host_offline", "critical", "Host ember is offline (5 consecutive failures): Connection refused (os error 111)", 31.2, 14),
    ("nimbus", "disk_space", "warning", "Disk / on nimbus has 20.1 GiB free of 219.0 GiB and is 90.8% full (threshold 90.0% full)", 22.7, 47),
    ("forge", "gpu_vram_usage", "warning", "GPU 3 (NVIDIA RTX A6000) on forge VRAM is 92.6% (threshold 90.0%)", 7.2, 39),
]
EVENTS: dict[str, float] = {}  # Name and start of what happens during a recording.


def wave(seed: str, t: float, size: float) -> float:
    h = sum(ord(c) * (i + 3) for i, c in enumerate(seed))
    return size * (0.5 * math.sin(t / (310 + h % 170) + h) + 0.3 * math.sin(t / (97 + h % 41) + h * 2) + 0.2 * math.sin(t / (31 + h % 13) + h * 3))


def clip(v: float, low: float = 1, high: float = 99.4) -> float:
    return max(low, min(high, v))


def readings(name: str, t: float) -> dict:
    h = HOSTS[name]
    gpus = []
    for i, (_, _, temp, use, _, vram, watts) in enumerate(h["gpus"]):
        key = f"{name}/gpu{i}/"
        temp, use = temp + wave(key + "t", t, 1.6), clip(use + wave(key + "u", t, 14))
        hot, cool = EVENTS.get("gpu_hot", 1e12), EVENTS.get("gpu_cool", 1e12)
        if (name, i) == ("atlas", 1) and t > hot:  # Its fan stops, and runs again at `cool`.
            peak = 18 * (1 - math.exp(-(min(t, cool) - hot) / 11))
            temp, use = temp + peak * math.exp(-max(0, t - cool) / 9), 99
        fan = 0 if (name, i) == ("atlas", 1) and hot < t < cool else round(clip(1.6 * temp - 45, 20, 100))
        gpus.append((temp, use, clip(vram + wave(key + "v", t, 3)), watts * (1 + wave(key + "w", t, 0.08)), fan))
    disks = [use + wave(f"{name}/disk{i}", t, 0.05) for i, (_, _, _, use) in enumerate(h["disks"])]
    if name == "forge" and t > EVENTS.get("disk_full", 1e12):
        disks[0] = 96.4
    return dict(
        cpu_temp=h["cpu"][3] + wave(name + "/ct", t, 5), cpu=clip(h["cpu"][4] + wave(name + "/cu", t, 16)),
        mem=h["mem"][1] + wave(name + "/m", t, 2), gpus=gpus, disks=disks,
        nvme=[temp + wave(f"{name}/nvme{i}", t, 4) for i, (_, temp, _) in enumerate(h["nvme"])])


def iso(t: float) -> str:
    return datetime.fromtimestamp(t, timezone.utc).isoformat()


def inodes(name: str, i: int) -> float:
    return 3.0 + 7 * i + len(name) / 3


def snapshot(name: str, t: float) -> dict:
    h, now, scanned = HOSTS[name], readings(name, t), t // SCAN * SCAN
    then, mem = readings(name, scanned), h["mem"][0] * GIB
    used = int(mem * now["mem"] / 100)
    gpus, disks = [], []
    for i, ((vendor, model, _, _, vram, _, _), (temp, use, vram_use, watts, fan)) in enumerate(zip(h["gpus"], now["gpus"])):
        gpus.append(dict(
            index=i, vendor=vendor, model=model, uuid=f"GPU-{name}-{i}", pci_bus_id=f"0000:0{i + 1}:00.0",
            power_state="active", temp_c=round(temp, 1), util_pct=round(use, 1), vram_pct=round(vram_use, 1),
            vram_used_bytes=int(vram * GIB * vram_use / 100), vram_total_bytes=vram * GIB, power_watts=round(watts, 1), fan_pct=fan,
            **({"hotspot_temp_c": round(temp * 1.25, 1)} if vendor == "amd" else {})))
    for i, ((path, fs_type, size, _), use) in enumerate(zip(h["disks"], then["disks"])):
        full = int(size * GIB * use / 100)
        disks.append(dict(
            id=f"fs-{name}-{i}", temporary_id=False, path=path, path_key=name + path, fs_type=fs_type, read_only=False,
            removable=False, total_bytes=size * GIB, used_bytes=full, free_bytes=size * GIB - full, used_pct=use,
            **({} if fs_type == "btrfs" else {"inodes_used_pct": inodes(name, i)})))
    scan = dict(taken_at=iso(scanned), interval_sec=SCAN, complete=True)
    return dict(
        schema_version=3, node_version="0.2.0", hostname=name, os_pretty="Arch Linux", kernel="6.18", uptime_sec=864000,
        collected_at=iso(t), sample_interval_sec=5, gpus=gpus, sensor_errors=[], unsupported=[],
        cpu=dict(model=h["cpu"][0], vendor=h["cpu"][1], logical_cores=h["cpu"][2], sensors=[],
                 usage_pct=round(now["cpu"], 1), temp_c=round(now["cpu_temp"], 1)),
        memory=dict(total_bytes=mem, used_bytes=used, available_bytes=mem - used, usage_pct=round(now["mem"], 1)),
        filesystems=dict(scan, items=disks),
        nvme=dict(scan, items=[
            dict(id=f"nvme-{name}-{i}", name=f"nvme{i}", model=model, temp_c=round(temp, 1), crit_c=crit)
            for i, ((model, _, crit), temp) in enumerate(zip(h["nvme"], then["nvme"]))]))


class Fleet(BaseHTTPRequestHandler):
    """Proxy for http://<host>.lan, and http://127.0.0.1:8100/<event> to start an event."""

    def do_GET(self) -> None:
        if self.path.startswith("/"):
            EVENTS[self.path[1:]] = time.time()
            body = b"{}"
        else:
            body = json.dumps(snapshot(self.path.split("/")[2].split(".")[0], time.time())).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_: object) -> None:
        pass


def insert(db: sqlite3.Connection, table: str, row: dict) -> None:
    names = ", ".join(row)
    db.execute(f"INSERT OR REPLACE INTO {table} ({names}) VALUES ({', '.join('?' * len(row))})", list(row.values()))


def prepare_history(path: Path, hours: float = 2) -> None:
    db, now = sqlite3.connect(path), int(time.time())
    nodes = dict(db.execute("SELECT name, id FROM nodes"))
    rows = dict(db.execute("SELECT disk_id, id FROM disks"))
    for name, node in nodes.items():
        for t in range(now - int(hours * 3600), now + 1, 10):
            r = readings(name, t)
            insert(db, "host_samples", dict(node_id=node, ts=t, cpu_temp_c=r["cpu_temp"], cpu_pct=r["cpu"], mem_pct=r["mem"], latency_ms=4))
            for i, (temp, use, vram, watts, _) in enumerate(r["gpus"]):
                insert(db, "gpu_samples", dict(
                    node_id=node, ts=t, gpu_id=f"GPU-{name}-{i}", gpu_index=i,
                    vendor=HOSTS[name]["gpus"][i][0], model=HOSTS[name]["gpus"][i][1],
                    temp_c=temp, util_pct=use, vram_pct=vram, power_watts=watts,
                    hotspot_temp_c=temp * 1.25 if HOSTS[name]["gpus"][i][0] == "amd" else None))
            for i, use in enumerate(r["disks"]):
                insert(db, "filesystem_samples", dict(disk=rows[f"fs-{name}-{i}"], ts=t, used_pct=use, inodes_used_pct=inodes(name, i)))
            for i, temp in enumerate(r["nvme"]):
                insert(db, "nvme_samples", dict(disk=rows[f"nvme-{name}-{i}"], ts=t, temp_c=temp))
    for i, (host, kind, severity, message, started, minutes) in enumerate(PAST_ALERTS):
        start = now - started * 3600
        insert(db, "alerts", dict(
            node_id=nodes[host], fingerprint=f"demo-{i}", kind=kind, severity=severity, state="resolved", metric=kind, message=message,
            started_at=iso(start), last_seen_at=iso(start + minutes * 60), resolved_at=iso(start + minutes * 60), resolution="recovered"))
    db.commit()
    db.close()


def shorten_waits() -> None:
    """Lets alerts for hot GPUs and full disks start after 2 seconds. The usual times are too long to film."""
    web = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor())

    def call(method: str, path: str, body: dict | None = None) -> dict:
        data = None if body is None else json.dumps(body).encode()
        headers = {"Content-Type": "application/json"}
        with web.open(urllib.request.Request(f"http://{WEB}/api/v1/{path}", data, headers, method=method), timeout=5) as answer:
            return json.load(answer)

    call("POST", "auth/login", dict(username="admin", password=PASSWORD))
    for machine in call("GET", "settings")["host_alarms"]:
        policy = machine["policy"]
        policy["gpu_temp"]["for_sec"] = policy["disk_used_pct"]["for_sec"] = 2
        call("PUT", f"nodes/{machine['node_id']}/alarms", dict(revision=machine["revision"], policy=policy))


def main() -> int:
    server = ThreadingHTTPServer(FLEET, Fleet)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="seebeck-demo-") as folder:
        run = Path(folder)
        config = run / "monitor.toml"
        config.write_text(f'bind = "{WEB}"\ndb_path = "{run}/m.db"\nsocket_path = "{run}/s.sock"\npoll_interval_sec = {POLL}\n')
        env = {**os.environ, "http_proxy": "http://%s:%d" % FLEET, "SEEBECK_ADMIN_PASSWORD": PASSWORD}
        base = [SEEBECK, "--config", str(config), "--db", f"{run}/m.db", "--socket", f"{run}/s.sock"]
        nodes = [x for h in HOSTS for x in ("--node", f"{h}=http://{h}.lan:9110")]
        subprocess.run([*base, "setup", "--non-interactive", "--admin-user", "admin", "--allow-anonymous-view", "true",
                        "--bind", WEB, "--poll-interval", str(POLL), *nodes], env=env, check=True, stdout=subprocess.DEVNULL)

        def start() -> subprocess.Popen:
            return subprocess.Popen([*base, "serve"], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)

        with open(run / "log", "w") as log:
            monitor = start()  # Once, so that it knows the machines and their disks.
            try:
                time.sleep(POLL + 2)
                monitor.terminate()
                monitor.wait()
                prepare_history(run / "m.db")
                monitor = start()
                time.sleep(POLL + 1)
                shorten_waits()
                command = run / "seebeck"  # For the recording of the command line.
                command.write_text("#!/bin/sh\nexec '" + "' '".join(base) + "' \"$@\"\n")
                command.chmod(0o755)
                if len(sys.argv) > 1:
                    path = f"{run}:{os.environ['PATH']}"
                    return subprocess.run(sys.argv[1:], env={**os.environ, "PATH": path}).returncode
                print(f"http://{WEB}  (admin / {PASSWORD}). Ctrl+C ends it.", flush=True)
                signal.pause()
            except KeyboardInterrupt:
                pass
            finally:
                monitor.terminate()
                monitor.wait()
    return 0


if __name__ == "__main__":
    sys.exit(main())
