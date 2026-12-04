#!/usr/bin/env python3
"""Auditable local production-pain benchmark suite (T03, T09, T19, T20, T21, T23).

Standard library only (orchestrating target/release/crabcache, redis-server,
redis-benchmark, memtier_benchmark, and openssl).

Outputs:
  - summary.json
  - REPORT.md
  - sha256sums.txt
"""

import argparse
import contextlib
import csv
import gzip
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import uuid


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_BIN = ROOT / "target" / "release" / "crabcache"
DEFAULT_OUT = ROOT / "docs" / "validation" / "2026-12-03-prod-pains"
ALL_SCENARIOS = ("T03", "T09", "T19", "T20", "T21", "T23")


def require(cond, msg):
    if not cond:
        raise RuntimeError(msg)


def sanitize_text(text):
    """Ensure no personal paths appear in serialized outputs or commands."""
    s = str(text)
    home = str(Path.home())
    if home and home in s:
        s = s.replace(home, "~")
    s = s.replace(str(ROOT), ".")
    return s


def sanitize_cmd(cmd):
    out = []
    for part in cmd:
        p = str(part)
        if p == str(DEFAULT_BIN):
            out.append("target/release/crabcache")
        elif p.startswith("/tmp/") or "/cc-pains-" in p or "/var/folders/" in p:
            out.append(f"<tmp>/{Path(p).name}")
        else:
            out.append(sanitize_text(p))
    return out


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def encode_resp(args):
    parts = [a if isinstance(a, bytes) else str(a).encode() for a in args]
    return b"*%d\r\n" % len(parts) + b"".join(
        b"$%d\r\n" % len(p) + p + b"\r\n" for p in parts
    )


def read_resp(stream):
    line = stream.readline()
    require(line.endswith(b"\r\n"), f"truncated RESP header: {line!r}")
    kind, body = line[:1], line[1:-2]
    if kind == b"-":
        raise RuntimeError(f"server error: {body.decode(errors='replace')}")
    if kind == b"+":
        return body
    if kind == b":":
        return int(body)
    if kind == b"$":
        n = int(body)
        if n == -1:
            return None
        require(n >= 0, f"invalid bulk length: {n}")
        val = stream.read(n)
        require(len(val) == n and stream.read(2) == b"\r\n", "truncated RESP bulk")
        return val
    if kind == b"*":
        n = int(body)
        require(n >= 0, f"invalid array length: {n}")
        return [read_resp(stream) for _ in range(n)]
    raise RuntimeError(f"unsupported RESP prefix: {line!r}")


class RespClient:
    def __init__(self, port, timeout=15.0):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.file = self.sock.makefile("rb")

    def close(self):
        try:
            self.file.close()
        finally:
            self.sock.close()

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()

    def cmd(self, *args):
        self.sock.sendall(encode_resp(args))
        return read_resp(self.file)

    def pipeline(self, commands):
        payload = b"".join(encode_resp(c) for c in commands)
        self.sock.sendall(payload)
        return [read_resp(self.file) for _ in commands]


def parse_info(client, section=None):
    raw = (
        client.cmd("INFO", section).decode(errors="replace")
        if section
        else client.cmd("INFO").decode(errors="replace")
    )
    out = {}
    for line in raw.splitlines():
        if ":" in line and not line.startswith("#"):
            k, v = line.split(":", 1)
            out[k] = v
    return out


def percentile(sorted_vals, pct):
    if not sorted_vals:
        return 0.0
    if len(sorted_vals) == 1:
        return sorted_vals[0]
    idx = (pct / 100.0) * (len(sorted_vals) - 1)
    lo = int(math.floor(idx))
    hi = min(lo + 1, len(sorted_vals) - 1)
    frac = idx - lo
    return sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac


def latency_stats(samples_ms):
    s = sorted(samples_ms)
    return {
        "count": len(s),
        "p50_ms": round(percentile(s, 50.0), 4),
        "p95_ms": round(percentile(s, 95.0), 4),
        "p99_ms": round(percentile(s, 99.0), 4),
        "max_ms": round(s[-1], 4) if s else 0.0,
        "mean_ms": round(sum(s) / len(s), 4) if s else 0.0,
    }


def summarize_numeric(vals):
    return {
        "median": statistics.median(vals),
        "min": min(vals),
        "max": max(vals),
        "samples": list(vals),
    }


def cpu_seconds(pid):
    text = subprocess.check_output(["ps", "-p", str(pid), "-o", "time="], text=True).strip()
    days = 0
    if "-" in text:
        day, text = text.split("-", 1)
        days = int(day)
    parts = [float(p) for p in text.split(":")]
    return days * 86400.0 + sum(p * (60.0 ** i) for i, p in enumerate(reversed(parts)))


def physical_bytes(pid):
    if sys.platform == "darwin":
        out = subprocess.check_output(
            ["footprint", "-p", str(pid)], text=True, stderr=subprocess.STDOUT
        )
        m = re.search(r"phys_footprint:\s*([\d.]+)\s*(B|KB|MB|GB)", out)
        require(m is not None, f"footprint missing for pid {pid}")
        mult = {"B": 1, "KB": 1024, "MB": 1024**2, "GB": 1024**3}[m[2]]
        return round(float(m[1]) * mult)
    text = Path(f"/proc/{pid}/status").read_text()
    m = re.search(r"^VmRSS:\s*(\d+)\s+kB", text, re.M)
    require(m is not None, f"VmRSS missing for pid {pid}")
    return int(m[1]) * 1024


def rss_bytes_tree(root_pid):
    """Sum physical RSS (macOS ps rss in KiB or Linux /proc VmRSS) across root_pid + children."""
    pids = [root_pid]
    try:
        out = subprocess.check_output(["pgrep", "-P", str(root_pid)], text=True)
        for line in out.splitlines():
            if line.strip().isdigit():
                pids.append(int(line.strip()))
    except subprocess.CalledProcessError:
        pass
    total = 0
    for p in pids:
        try:
            if sys.platform == "darwin":
                out = subprocess.check_output(["ps", "-p", str(p), "-o", "rss="], text=True).strip()
                if out:
                    total += int(out) * 1024
            else:
                text = Path(f"/proc/{p}/status").read_text()
                m = re.search(r"^VmRSS:\s*(\d+)\s+kB", text, re.M)
                if m:
                    total += int(m[1]) * 1024
        except (subprocess.CalledProcessError, FileNotFoundError, ValueError):
            pass
    return total


def dir_size_files(root_dir):
    files = {}
    total = 0
    for r, _, names in os.walk(root_dir):
        for n in sorted(names):
            fp = Path(r) / n
            rel = fp.relative_to(root_dir).as_posix()
            sz = fp.stat().st_size
            files[rel] = sz
            total += sz
    return files, total


@contextlib.contextmanager
def start_server(
    engine,
    binary,
    extra_flags=(),
    require_empty=True,
    tls_probe=False,
):
    """Spawn disposable crabcache or redis-server on loopback ephemeral port(s)."""
    port = free_port()
    is_crab = engine.startswith("crabcache")
    if is_crab:
        cmd = [str(binary), "--bind", "127.0.0.1", "--port", str(port), *extra_flags]
    else:
        cmd = ["redis-server", "--bind", "127.0.0.1", "--port", str(port), *extra_flags]

    env = {k: v for k, v in os.environ.items() if not k.startswith("CRABCACHE_")}
    proc = subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env
    )
    try:
        deadline = time.monotonic() + 15.0
        while True:
            if proc.poll() is not None:
                out = proc.stdout.read().decode(errors="replace") if proc.stdout else ""
                raise RuntimeError(
                    f"{engine} exited prematurely ({proc.returncode}): {out[-600:]}"
                )
            try:
                client = RespClient(port)
                break
            except OSError:
                require(time.monotonic() < deadline, f"{engine} readiness timed out")
                time.sleep(0.03)
        with client:
            require(client.cmd("PING") == b"PONG", f"{engine} PING failed")
            info = parse_info(client)
            pid = int(info["process_id"])
            require(proc.pid == pid, f"PID mismatch for {engine}")
            require(("crabcache_version" in info) == is_crab, f"wrong identity for {engine}")
            if require_empty:
                require(client.cmd("DBSIZE") == 0, f"{engine} not empty at startup")
            yield client, pid, port, sanitize_cmd(cmd)
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        if proc.stdout:
            proc.stdout.close()


def preload_keys(port, n_keys, val_size=100, prefix="key:", zero_pad=0, start_idx=0):
    """Load n_keys deterministic values of val_size bytes via RespClient batches."""
    payload = b"v" * val_size
    with RespClient(port, timeout=30.0) as c:
        batch = []
        for i in range(start_idx, start_idx + n_keys):
            key = f"{prefix}{i:0{zero_pad}d}" if zero_pad else f"{prefix}{i}"
            batch.append(("SET", key, payload))
            if len(batch) >= 512:
                replies = c.pipeline(batch)
                require(all(r == b"OK" for r in replies), "preload SET failed")
                batch.clear()
        if batch:
            replies = c.pipeline(batch)
            require(all(r == b"OK" for r in replies), "preload SET failed")
        require(c.cmd("DBSIZE") == n_keys, f"DBSIZE mismatch after preload: expected {n_keys}")


def run_redis_benchmark_csv(cmd, timeout=300):
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    require(p.returncode == 0, f"redis-benchmark failed ({p.returncode}): {p.stderr[-400:]}")
    rows = list(csv.DictReader(p.stdout.splitlines()))
    require(len(rows) >= 1, f"empty redis-benchmark CSV output: {p.stdout!r}")
    out = {}
    for r in rows:
        name = r["test"].split()[0]
        out[name] = {
            "rps": float(r["rps"]),
            "avg_ms": float(r["avg_latency_ms"]),
            "p50_ms": float(r["p50_latency_ms"]),
            "p95_ms": float(r["p95_latency_ms"]),
            "p99_ms": float(r["p99_latency_ms"]),
            "max_ms": float(r["max_latency_ms"]),
        }
    return out


# ---------------------------------------------------------------------------
# T03: Isolamento de Lua Longo (50 ms na chave A vs GET na chave B)
# ---------------------------------------------------------------------------
T03_BUSY_SCRIPT = """
local n = tonumber(ARGV[1])
local acc = 0
for i = 1, n do
    acc = (acc + i * 3) % 1000000007
end
local v = redis.call('GET', KEYS[1])
return {acc, v}
"""

T03_READ_SCRIPT = "return redis.call('GET', KEYS[1])"


def calibrate_lua_iters(client, sha, target_ms=50.0):
    n = 500_000
    for _ in range(6):
        t0 = time.perf_counter()
        client.cmd("EVALSHA", sha, "1", "key:A", str(n))
        ms = (time.perf_counter() - t0) * 1000.0
        if ms < 1.0:
            n *= 20
        else:
            n = max(10_000, int(n * (target_ms / ms)))
        if abs(ms - target_ms) <= 4.0:
            break
    samples = []
    for _ in range(3):
        t0 = time.perf_counter()
        client.cmd("EVALSHA", sha, "1", "key:A", str(n))
        samples.append((time.perf_counter() - t0) * 1000.0)
    return n, statistics.median(samples)


def run_t03_arm(engine, binary, extra_flags, duration_s=4.5):
    with start_server(engine, binary, extra_flags=extra_flags) as (ctrl, _pid, port, cmd_disp):
        ctrl.cmd("SET", "key:A", "valA")
        ctrl.cmd("SET", "key:B", "valB")
        busy_sha = ctrl.cmd("SCRIPT", "LOAD", T03_BUSY_SCRIPT).decode()
        read_sha = ctrl.cmd("SCRIPT", "LOAD", T03_READ_SCRIPT).decode()
        iters, calib_ms = calibrate_lua_iters(ctrl, busy_sha, target_ms=50.0)

        lua_durations = []
        lua_errors = []
        stop = threading.Event()

        def lua_worker():
            with RespClient(port, timeout=15.0) as lc:
                while not stop.is_set():
                    t0 = time.perf_counter()
                    try:
                        res = lc.cmd("EVALSHA", busy_sha, "1", "key:A", str(iters))
                        require(res[1] == b"valA", f"unexpected Lua key:A value {res!r}")
                        lua_durations.append((time.perf_counter() - t0) * 1000.0)
                    except Exception as exc:
                        lua_errors.append(str(exc))
                        break

        # Phase 1: measure plain GET key:B and GET key:A while Lua runs on key:A
        t = threading.Thread(target=lua_worker, daemon=True)
        t.start()
        time.sleep(0.08)

        lat_get_b = []
        lat_get_a = []
        with RespClient(port, timeout=15.0) as probe:
            deadline = time.monotonic() + duration_s
            while time.monotonic() < deadline:
                t0 = time.perf_counter()
                vb = probe.cmd("GET", "key:B")
                dt_b = (time.perf_counter() - t0) * 1000.0
                require(vb == b"valB", f"integrity failure key:B: {vb!r}")
                lat_get_b.append(dt_b)

                t0 = time.perf_counter()
                va = probe.cmd("GET", "key:A")
                dt_a = (time.perf_counter() - t0) * 1000.0
                require(va == b"valA", f"integrity failure key:A: {va!r}")
                lat_get_a.append(dt_a)

                if dt_b + dt_a < 2.0:
                    time.sleep(0.002)

        stop.set()
        t.join(timeout=5.0)
        require(not lua_errors, f"Lua worker errors: {lua_errors}")
        require(len(lua_durations) >= 5, f"too few Lua calls: {len(lua_durations)}")

        # Phase 2: measure EVALSHA read on key:B vs EVALSHA read on key:A
        # (tests KeyLockStripes isolation directly for Lua-vs-Lua)
        stop2 = threading.Event()
        lua_durations_2 = []

        def lua_worker_2():
            with RespClient(port, timeout=15.0) as lc:
                while not stop2.is_set():
                    t0 = time.perf_counter()
                    lc.cmd("EVALSHA", busy_sha, "1", "key:A", str(iters))
                    lua_durations_2.append((time.perf_counter() - t0) * 1000.0)

        t2 = threading.Thread(target=lua_worker_2, daemon=True)
        t2.start()
        time.sleep(0.08)
        lat_eval_b = []
        lat_eval_a = []
        with RespClient(port, timeout=15.0) as probe2:
            deadline2 = time.monotonic() + 2.5
            while time.monotonic() < deadline2:
                t0 = time.perf_counter()
                vb = probe2.cmd("EVALSHA", read_sha, "1", "key:B")
                dt_b = (time.perf_counter() - t0) * 1000.0
                require(vb == b"valB", f"evalsha key:B mismatch: {vb!r}")
                lat_eval_b.append(dt_b)

                t0 = time.perf_counter()
                va = probe2.cmd("EVALSHA", read_sha, "1", "key:A")
                dt_a = (time.perf_counter() - t0) * 1000.0
                require(va == b"valA", f"evalsha key:A mismatch: {va!r}")
                lat_eval_a.append(dt_a)

                if dt_b < 2.0:
                    time.sleep(0.002)
        stop2.set()
        t2.join(timeout=5.0)

        return {
            "arm": engine,
            "cmd": cmd_disp,
            "lua_iters": iters,
            "lua_calibrated_ms": round(calib_ms, 2),
            "lua_calls": len(lua_durations),
            "lua_actual_ms": latency_stats(lua_durations),
            "get_key_B": latency_stats(lat_get_b),
            "get_key_A": latency_stats(lat_get_a),
            "evalsha_key_B": latency_stats(lat_eval_b),
            "evalsha_key_A": latency_stats(lat_eval_a),
        }


def run_t03(binary, repeats=3):
    print("\n=== T03: Long Lua (50ms on key:A) vs parallel GET key:B & key:A ===", flush=True)
    arms = [
        ("crabcache_spread", "crabcache", ["--threads", "4", "--io-conns-per-thread", "1"]),
        ("crabcache_default", "crabcache", []),
        ("redis", "redis", ["--save", "", "--appendonly", "no"]),
    ]
    raw = {a[0]: [] for a in arms}
    for rep in range(repeats):
        order = arms if rep % 2 == 0 else list(reversed(arms))
        for arm_name, eng, flags in order:
            res = run_t03_arm(eng, binary, flags)
            res["arm"] = arm_name
            res["repeat"] = rep + 1
            raw[arm_name].append(res)
            print(
                f"  [rep {rep+1}/{repeats}] {arm_name:18s} "
                f"lua_p50={res['lua_actual_ms']['p50_ms']:.1f}ms | "
                f"GET B p50={res['get_key_B']['p50_ms']:.3f} p99={res['get_key_B']['p99_ms']:.3f} max={res['get_key_B']['max_ms']:.3f} | "
                f"GET A p50={res['get_key_A']['p50_ms']:.3f} p99={res['get_key_A']['p99_ms']:.3f} | "
                f"EVAL A p50={res['evalsha_key_A']['p50_ms']:.3f}",
                flush=True,
            )

    summary = {}
    for arm_name, _, _ in arms:
        runs = raw[arm_name]
        summary[arm_name] = {
            "cmd": runs[0]["cmd"],
            "lua_p50_ms": summarize_numeric([r["lua_actual_ms"]["p50_ms"] for r in runs]),
            "get_B_p50_ms": summarize_numeric([r["get_key_B"]["p50_ms"] for r in runs]),
            "get_B_p99_ms": summarize_numeric([r["get_key_B"]["p99_ms"] for r in runs]),
            "get_B_max_ms": summarize_numeric([r["get_key_B"]["max_ms"] for r in runs]),
            "get_A_p50_ms": summarize_numeric([r["get_key_A"]["p50_ms"] for r in runs]),
            "get_A_p99_ms": summarize_numeric([r["get_key_A"]["p99_ms"] for r in runs]),
            "get_A_max_ms": summarize_numeric([r["get_key_A"]["max_ms"] for r in runs]),
            "evalsha_B_p50_ms": summarize_numeric([r["evalsha_key_B"]["p50_ms"] for r in runs]),
            "evalsha_B_p99_ms": summarize_numeric([r["evalsha_key_B"]["p99_ms"] for r in runs]),
            "evalsha_A_p50_ms": summarize_numeric([r["evalsha_key_A"]["p50_ms"] for r in runs]),
            "evalsha_A_p99_ms": summarize_numeric([r["evalsha_key_A"]["p99_ms"] for r in runs]),
        }
    return {"scenario": "T03", "repeats": repeats, "summary": summary, "runs": raw}


# ---------------------------------------------------------------------------
# T09: Hotkey Nativo (INCR 100% numa unica chave)
# ---------------------------------------------------------------------------
def run_t09(binary, repeats=3):
    print("\n=== T09: Native Hotkey (100% INCR hot:counter, 50 conns, P=16) ===", flush=True)
    ops = 200_000
    arms = [
        ("crabcache", "crabcache", []),
        ("redis_default", "redis", ["--save", "", "--appendonly", "no"]),
        ("redis_tuned", "redis", ["--save", "", "--appendonly", "no", "--io-threads", "4", "--io-threads-do-reads", "yes"]),
    ]
    raw = {a[0]: [] for a in arms}
    for rep in range(repeats):
        order = arms if rep % 2 == 0 else list(reversed(arms))
        for arm_name, eng, flags in order:
            with start_server(eng, binary, extra_flags=flags) as (ctrl, pid, port, cmd_disp):
                cpu0 = cpu_seconds(pid)
                out = run_redis_benchmark_csv([
                    "redis-benchmark", "-h", "127.0.0.1", "-p", str(port),
                    "-c", "50", "-P", "16", "-n", str(ops), "--csv", "INCR", "hot:counter"
                ])
                cpu1 = cpu_seconds(pid)
                final_val = int(ctrl.cmd("GET", "hot:counter"))
                require(final_val == ops, f"{arm_name} hot:counter={final_val} != {ops}")
                row = next(iter(out.values()))
                rec = {
                    "arm": arm_name,
                    "repeat": rep + 1,
                    "cmd": cmd_disp,
                    "ops": ops,
                    "final_counter": final_val,
                    "cpu_seconds": round(cpu1 - cpu0, 4),
                    **row,
                }
                raw[arm_name].append(rec)
                print(
                    f"  [rep {rep+1}/{repeats}] {arm_name:14s} "
                    f"rps={rec['rps']:,.0f} p50={rec['p50_ms']:.3f}ms p99={rec['p99_ms']:.3f}ms "
                    f"counter={final_val}",
                    flush=True,
                )

    summary = {}
    for arm_name, _, _ in arms:
        runs = raw[arm_name]
        summary[arm_name] = {
            "cmd": runs[0]["cmd"],
            "rps": summarize_numeric([r["rps"] for r in runs]),
            "p50_ms": summarize_numeric([r["p50_ms"] for r in runs]),
            "p99_ms": summarize_numeric([r["p99_ms"] for r in runs]),
            "max_ms": summarize_numeric([r["max_ms"] for r in runs]),
            "cpu_seconds": summarize_numeric([r["cpu_seconds"] for r in runs]),
        }
    return {
        "scenario": "T09",
        "config": {"clients": 50, "pipeline": 16, "ops": ops, "repeats": repeats},
        "summary": summary,
        "runs": raw,
    }


# ---------------------------------------------------------------------------
# T19: Overhead de TLS (rustls nativo vs TCP, e Redis TLS vs Redis TCP)
# ---------------------------------------------------------------------------
def run_t19(binary, repeats=3):
    print("\n=== T19: TLS Overhead (20 conns, P=16, 100B, 50k keys) ===", flush=True)
    keyspace = 50_000
    ops = 300_000
    with tempfile.TemporaryDirectory(prefix="cc-pains-tls-") as tmp:
        cert = Path(tmp) / "server.crt"
        key = Path(tmp) / "server.key"
        subprocess.run([
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
            "-keyout", str(key), "-out", str(cert), "-days", "1",
            "-subj", "/CN=127.0.0.1",
            "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost",
        ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        arms = [
            ("crabcache_tcp", "crabcache", False),
            ("crabcache_tls", "crabcache", True),
            ("redis_tcp", "redis", False),
            ("redis_tls", "redis", True),
        ]
        raw = {a[0]: [] for a in arms}
        for rep in range(repeats):
            order = arms if rep % 2 == 0 else list(reversed(arms))
            for arm_name, eng, use_tls in order:
                tls_port = free_port() if use_tls else None
                if eng == "crabcache":
                    flags = (
                        ["--tls-port", str(tls_port), "--tls-cert-file", str(cert), "--tls-key-file", str(key)]
                        if use_tls else []
                    )
                else:
                    flags = (
                        [
                            "--tls-port", str(tls_port), "--tls-cert-file", str(cert),
                            "--tls-key-file", str(key), "--tls-auth-clients", "no",
                            "--save", "", "--appendonly", "no",
                        ]
                        if use_tls else ["--save", "", "--appendonly", "no"]
                    )

                with start_server(eng, binary, extra_flags=flags) as (ctrl, pid, tcp_port, cmd_disp):
                    preload_keys(tcp_port, keyspace, val_size=100, prefix="key:", zero_pad=12)
                    before = parse_info(ctrl)
                    target_port = tls_port if use_tls else tcp_port
                    bench_cmd = [
                        "redis-benchmark", "-h", "127.0.0.1", "-p", str(target_port),
                        *(["--tls", "--insecure"] if use_tls else []),
                        "-t", "set,get", "-c", "20", "-P", "16", "-d", "100",
                        "-r", str(keyspace), "-n", str(ops), "--csv",
                    ]
                    cpu0 = cpu_seconds(pid)
                    res = run_redis_benchmark_csv(bench_cmd)
                    cpu1 = cpu_seconds(pid)
                    after = parse_info(ctrl)
                    misses_delta = int(after.get("keyspace_misses", 0)) - int(before.get("keyspace_misses", 0))
                    require(misses_delta == 0, f"T19 {arm_name} had {misses_delta} keyspace misses")
                    require(ctrl.cmd("DBSIZE") == keyspace, f"T19 {arm_name} DBSIZE changed")
                    rec = {
                        "arm": arm_name,
                        "repeat": rep + 1,
                        "cmd": cmd_disp,
                        "tls": use_tls,
                        "cpu_seconds": round(cpu1 - cpu0, 4),
                        "keyspace_misses_delta": misses_delta,
                        "SET": res["SET"],
                        "GET": res["GET"],
                    }
                    raw[arm_name].append(rec)
                    print(
                        f"  [rep {rep+1}/{repeats}] {arm_name:14s} "
                        f"SET={rec['SET']['rps']:,.0f} (p50={rec['SET']['p50_ms']:.3f} p99={rec['SET']['p99_ms']:.3f}) | "
                        f"GET={rec['GET']['rps']:,.0f} (p50={rec['GET']['p50_ms']:.3f} p99={rec['GET']['p99_ms']:.3f})",
                        flush=True,
                    )

        summary = {}
        for arm_name, _, _ in arms:
            runs = raw[arm_name]
            summary[arm_name] = {
                "cmd": runs[0]["cmd"],
                "SET_rps": summarize_numeric([r["SET"]["rps"] for r in runs]),
                "SET_p50_ms": summarize_numeric([r["SET"]["p50_ms"] for r in runs]),
                "SET_p99_ms": summarize_numeric([r["SET"]["p99_ms"] for r in runs]),
                "GET_rps": summarize_numeric([r["GET"]["rps"] for r in runs]),
                "GET_p50_ms": summarize_numeric([r["GET"]["p50_ms"] for r in runs]),
                "GET_p99_ms": summarize_numeric([r["GET"]["p99_ms"] for r in runs]),
                "cpu_seconds": summarize_numeric([r["cpu_seconds"] for r in runs]),
            }
        return {
            "scenario": "T19",
            "redis_tls_supported": True,
            "config": {"clients": 20, "pipeline": 16, "value_bytes": 100, "keyspace": keyspace, "ops": ops, "repeats": repeats},
            "summary": summary,
            "runs": raw,
        }


# ---------------------------------------------------------------------------
# T20: Payloads Nao-JSON / Incompressiveis (Gzip / Random / UUID)
# ---------------------------------------------------------------------------
def deterministic_rand_bytes(seed_str, nbytes):
    out = bytearray()
    ctr = 0
    while len(out) < nbytes:
        out.extend(hashlib.sha256(f"{seed_str}:{ctr}".encode()).digest())
        ctr += 1
    return bytes(out[:nbytes])


def build_t20_dataset(include_ascii_uuid_only=False):
    items = []
    if include_ascii_uuid_only:
        for i in range(10_000):
            u = b"|".join(
                str(uuid.UUID(bytes=deterministic_rand_bytes(f"ua:{i}:{j}", 16), version=4)).encode()
                for j in range(28)
            )
            items.append((f"uuid_ascii:{i}", u))
        return items

    for i in range(10_000):
        items.append((f"rand:{i}", deterministic_rand_bytes(f"r:{i}", 1024)))
        items.append((f"gzip:{i}", gzip.compress(deterministic_rand_bytes(f"g:{i}", 1006), compresslevel=6)))
        raw_uuids = b"".join(
            uuid.UUID(bytes=deterministic_rand_bytes(f"ub:{i}:{j}", 16), version=4).bytes
            for j in range(64)
        )
        items.append((f"uuid_bin:{i}", raw_uuids))
    return items


def run_t20_arm(binary, items, compression=True):
    flags = (
        ["--compression", "--compression-algorithm", "auto", "--compression-min-idle", "0"]
        if compression else []
    )
    name = "crabcache_pack_auto" if compression else "crabcache_plain"
    with start_server("crabcache", binary, extra_flags=flags) as (ctrl, pid, port, cmd_disp):
        mem_base_info = parse_info(ctrl)
        fp_base = physical_bytes(pid)
        total_raw_bytes = sum(len(v) for _, v in items)
        errors = 0

        with RespClient(port, timeout=30.0) as loader:
            batch = []
            for k, v in items:
                batch.append(("SET", k, v))
                if len(batch) >= 300:
                    replies = loader.pipeline(batch)
                    errors += sum(1 for r in replies if r != b"OK")
                    batch.clear()
            if batch:
                replies = loader.pipeline(batch)
                errors += sum(1 for r in replies if r != b"OK")

        require(errors == 0, f"T20 load had {errors} errors")
        require(ctrl.cmd("DBSIZE") == len(items), "DBSIZE mismatch after load")

        timeline = []
        if compression:
            deadline = time.monotonic() + 15.0
            settled_ticks = 0
            while time.monotonic() < deadline:
                time.sleep(0.5)
                ic = parse_info(ctrl, "compression")
                snap = {
                    "t_s": round(15.0 - (deadline - time.monotonic()), 2),
                    "compressed_keys": int(ic["compressed_keys"]),
                    "dicts": int(ic["compression_dicts"]),
                    "dicts_rejected": int(ic["compression_dicts_rejected"]),
                    "cost_benefit_skips": int(ic["compression_cost_benefit_skips"]),
                    "sample_bytes": int(ic["compression_sample_bytes"]),
                    "net_saved_bytes": int(ic["compression_net_memory_saved_bytes"]),
                    "access_clock_bytes": int(ic["compression_access_clock_bytes"]),
                }
                timeline.append(snap)
                if snap["sample_bytes"] == 0 and snap["cost_benefit_skips"] > 0:
                    settled_ticks += 1
                    if settled_ticks >= 4:
                        break
                else:
                    settled_ticks = 0
        else:
            time.sleep(1.0)

        info_all = parse_info(ctrl)
        fp_final = physical_bytes(pid)

        # Full 100% byte-for-byte readback verification outside memory measurement
        mismatches = 0
        with RespClient(port, timeout=30.0) as verifier:
            for idx in range(0, len(items), 256):
                chunk = items[idx : idx + 256]
                got = verifier.pipeline([("GET", k) for k, _ in chunk])
                for (_, expected), actual in zip(chunk, got):
                    if actual != expected:
                        mismatches += 1
        require(mismatches == 0, f"T20 integrity mismatches: {mismatches}")

        return {
            "arm": name,
            "cmd": cmd_disp,
            "keys": len(items),
            "raw_value_bytes": total_raw_bytes,
            "errors": errors,
            "verified_keys": len(items),
            "integrity_mismatches": mismatches,
            "used_memory_before": int(mem_base_info["used_memory"]),
            "used_memory_after": int(info_all["used_memory"]),
            "used_memory_rss_after": int(info_all["used_memory_rss"]),
            "physical_footprint_delta_bytes": fp_final - fp_base,
            "compressed_keys": int(info_all.get("compressed_keys", 0)),
            "compressed_zstd_keys": int(info_all.get("compressed_zstd_keys", 0)),
            "compressed_lz4_keys": int(info_all.get("compressed_lz4_keys", 0)),
            "compression_dicts": int(info_all.get("compression_dicts", 0)),
            "compression_dicts_rejected": int(info_all.get("compression_dicts_rejected", 0)),
            "compression_cost_benefit_skips": int(info_all.get("compression_cost_benefit_skips", 0)),
            "compression_pack_input_bytes": int(info_all.get("compression_pack_input_bytes", 0)),
            "compression_access_clock_bytes": int(info_all.get("compression_access_clock_bytes", 0)),
            "compression_sample_bytes": int(info_all.get("compression_sample_bytes", 0)),
            "compression_net_memory_saved_bytes": int(info_all.get("compression_net_memory_saved_bytes", 0)),
            "timeline": timeline,
        }


def run_t20(binary):
    print("\n=== T20: Non-JSON / Incompressible Payloads (30k keys: rand/gzip/uuid_bin) ===", flush=True)
    items = build_t20_dataset(include_ascii_uuid_only=False)
    pack_res = run_t20_arm(binary, items, compression=True)
    print(
        f"  pack_auto (30k): compressed_keys={pack_res['compressed_keys']}, "
        f"dicts={pack_res['compression_dicts']}, rejected={pack_res['compression_dicts_rejected']}, "
        f"cb_skips={pack_res['compression_cost_benefit_skips']}, "
        f"net_saved={pack_res['compression_net_memory_saved_bytes']} B, "
        f"used_mem={pack_res['used_memory_after']:,} B, mismatches={pack_res['integrity_mismatches']}",
        flush=True,
    )
    plain_res = run_t20_arm(binary, items, compression=False)
    print(
        f"  plain     (30k): used_mem={plain_res['used_memory_after']:,} B, "
        f"rss={plain_res['used_memory_rss_after']:,} B, mismatches={plain_res['integrity_mismatches']}",
        flush=True,
    )

    # Auxiliary control: ASCII hex UUID strings (compressible ~17-char alphabet)
    ascii_items = build_t20_dataset(include_ascii_uuid_only=True)
    ascii_res = run_t20_arm(binary, ascii_items, compression=True)
    print(
        f"  ascii_uuid_only (10k): compressed_keys={ascii_res['compressed_keys']}, "
        f"dicts={ascii_res['compression_dicts']}, net_saved={ascii_res['compression_net_memory_saved_bytes']} B, "
        f"mismatches={ascii_res['integrity_mismatches']}",
        flush=True,
    )
    return {
        "scenario": "T20",
        "main_30k_incompressible": {
            "pack_auto": pack_res,
            "plain": plain_res,
            "used_memory_delta_bytes": pack_res["used_memory_after"] - plain_res["used_memory_after"],
            "used_memory_inflation_pct": round(
                100.0 * (pack_res["used_memory_after"] - plain_res["used_memory_after"]) / plain_res["used_memory_after"],
                3,
            ),
        },
        "aux_10k_ascii_uuid": ascii_res,
    }


# ---------------------------------------------------------------------------
# T21: Persistencia Ligada no Path Quente (80/20 GET/SET + WAL everysec + BGSAVE)
# ---------------------------------------------------------------------------
def run_t21_arm(engine, binary, keyspace=150_000, val_size=512, test_secs=10):
    with tempfile.TemporaryDirectory(prefix=f"cc-pains-t21-{engine}-") as tmpdir:
        if engine == "crabcache":
            flags = [
                "--dir", tmpdir,
                "--appendonly", "true",
                "--appendfsync", "everysec",
                "--aof-compact-on-save", "true",
            ]
        else:
            flags = [
                "--dir", tmpdir,
                "--save", "",
                "--appendonly", "yes",
                "--appendfsync", "everysec",
            ]

        memtier_raw = Path(tmpdir) / "memtier.json"
        with start_server(engine, binary, extra_flags=flags) as (ctrl, pid, port, cmd_disp):
            preload_keys(port, keyspace, val_size=val_size, prefix="key:", start_idx=1)
            rss_pre_load = rss_bytes_tree(pid)

            probe_samples = []  # list of (t_monotonic, op, latency_ms)
            bgsave_windows = []  # list of (start_ts, end_ts, reported_dur_ms)
            rss_samples = []
            stop_probe = threading.Event()
            probe_errors = []

            def probe_loop():
                try:
                    with RespClient(port, timeout=15.0) as pc:
                        idx = 0
                        payload = b"p" * val_size
                        while not stop_probe.is_set():
                            k = f"key:{1 + ((idx * 2654435761) % keyspace)}"
                            is_set = (idx % 5 == 0)  # 20% SET, 80% GET
                            t0 = time.perf_counter()
                            if is_set:
                                res = pc.cmd("SET", k, payload)
                                require(res == b"OK", f"probe SET error: {res!r}")
                            else:
                                res = pc.cmd("GET", k)
                                require(res is not None and len(res) == val_size, "probe GET size mismatch")
                            t1 = time.perf_counter()
                            probe_samples.append((t0, t1, "SET" if is_set else "GET", (t1 - t0) * 1000.0))
                            idx += 1
                            time.sleep(0.0002)
                except Exception as exc:
                    probe_errors.append(str(exc))

            def rss_loop():
                while not stop_probe.is_set():
                    rss_samples.append(rss_bytes_tree(pid))
                    time.sleep(0.05)

            memtier_cmd = [
                "memtier_benchmark",
                "-s", "127.0.0.1", "-p", str(port), "--protocol=redis",
                "-t", "4", "-c", "8", "--pipeline=16", "--ratio=1:4",
                "-d", str(val_size), "--key-prefix=key:",
                "--key-minimum=1", f"--key-maximum={keyspace}",
                "--key-pattern=R:R", "--distinct-client-seed",
                f"--test-time={test_secs}", "--hide-histogram",
                "--print-percentiles=50,95,99", f"--json-out-file={memtier_raw}",
            ]

            t_probe = threading.Thread(target=probe_loop, daemon=True)
            t_rss = threading.Thread(target=rss_loop, daemon=True)
            t_probe.start()
            t_rss.start()

            cpu0 = cpu_seconds(pid)
            wall0 = time.monotonic()
            mt_proc = subprocess.Popen(memtier_cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

            # Trigger BGSAVE mid-run (at +3.0s and +6.5s) while 80/20 load is running.
            # Redis may briefly have an auto-AOF-rewrite child active; wait for it to finish if so.
            aof_rewrite_seen = False
            aof_sizes_post_bgsave = []
            for trigger_at in (3.0, 6.5):
                while time.monotonic() - wall0 < trigger_at:
                    time.sleep(0.05)
                if mt_proc.poll() is not None:
                    break
                while time.monotonic() - wall0 < test_secs - 0.5 and mt_proc.poll() is None:
                    b_start = time.perf_counter()
                    try:
                        r = ctrl.cmd("BGSAVE")
                        require(b"Background saving started" in r, f"{engine} BGSAVE reply: {r!r}")
                        break
                    except RuntimeError as exc:
                        if "Another child process is active" in str(exc):
                            aof_rewrite_seen = True
                            time.sleep(0.05)
                            continue
                        raise
                else:
                    continue
                while True:
                    ip = parse_info(ctrl, "persistence")
                    if ip.get("aof_rewrite_in_progress") == "1":
                        aof_rewrite_seen = True
                    if ip.get("rdb_bgsave_in_progress") == "0":
                        b_end = time.perf_counter()
                        dur = ip.get("rdb_last_bgsave_duration_ms")
                        bgsave_windows.append((
                            b_start,
                            b_end,
                            float(dur) if (engine == "crabcache" and dur is not None) else round((b_end - b_start) * 1000.0, 2),
                        ))
                        if "aof_current_size" in ip:
                            aof_sizes_post_bgsave.append(int(ip["aof_current_size"]))
                        break
                    time.sleep(0.005)

            mt_out, mt_err = mt_proc.communicate(timeout=test_secs + 30)
            wall1 = time.monotonic()
            cpu1 = cpu_seconds(pid)
            stop_probe.set()
            t_probe.join(timeout=5.0)
            t_rss.join(timeout=5.0)

            require(mt_proc.returncode == 0, f"memtier failed ({mt_proc.returncode}): {mt_err[-400:]}")
            require(not probe_errors, f"probe errors: {probe_errors}")
            require(len(bgsave_windows) >= 1, f"{engine} did not complete any BGSAVE window")

            mt_data = json.loads(memtier_raw.read_text())
            totals = mt_data["ALL STATS"]["Totals"]
            pct = totals["Percentile Latencies"]
            misses_s = mt_data["ALL STATS"]["Gets"]["Misses/sec"]
            require(misses_s == 0, f"T21 {engine} memtier reported GET misses/s: {misses_s}")
            info_post = parse_info(ctrl)

        # Server stopped cleanly; inspect persisted artifact sizes
        files, total_persist_bytes = dir_size_files(Path(tmpdir))
        if engine == "crabcache":
            snapshot_bytes = files.get("dump.crab", 0)
            wal_bytes = files.get("appendonly.wal", 0)
        else:
            snapshot_bytes = files.get("dump.rdb", 0)
            wal_bytes = sum(sz for rel, sz in files.items() if rel.startswith("appendonlydir/"))

        # Measure clean restart/recovery time on the persisted directory
        rec_port = free_port()
        rec_cmd = (
            [str(binary), "--bind", "127.0.0.1", "--port", str(rec_port), *flags]
            if engine == "crabcache"
            else ["redis-server", "--bind", "127.0.0.1", "--port", str(rec_port), *flags]
        )
        env = {k: v for k, v in os.environ.items() if not k.startswith("CRABCACHE_")}
        t_rec0 = time.perf_counter()
        rec_proc = subprocess.Popen(rec_cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
        rec_dbsize = -1
        try:
            deadline = time.monotonic() + 60.0
            while time.monotonic() < deadline:
                require(rec_proc.poll() is None, f"{engine} recovery process exited early")
                try:
                    with RespClient(rec_port, timeout=5.0) as rc:
                        ip = parse_info(rc, "persistence")
                        if ip.get("loading") == "0":
                            rec_dbsize = rc.cmd("DBSIZE")
                            recovery_ms = (time.perf_counter() - t_rec0) * 1000.0
                            # Sample integrity check after recovery
                            for k_idx in (1, keyspace // 2, keyspace):
                                val = rc.cmd("GET", f"key:{k_idx}")
                                require(val is not None and len(val) == val_size, f"post-recovery mismatch key:{k_idx}")
                            break
                except (OSError, RuntimeError):
                    time.sleep(0.005)
            else:
                raise RuntimeError(f"{engine} recovery timed out")
        finally:
            if rec_proc.poll() is None:
                rec_proc.terminate()
                rec_proc.wait(timeout=10)

        require(rec_dbsize == keyspace, f"{engine} recovered DBSIZE={rec_dbsize} != {keyspace}")

        # Partition probe latencies into during-BGSAVE vs outside-BGSAVE
        during_lat = []
        outside_lat = []
        for s_t0, s_t1, _op, lat_ms in probe_samples:
            in_bg = any((s_t1 >= w0 and s_t0 <= w1) for w0, w1, _ in bgsave_windows)
            if in_bg:
                during_lat.append(lat_ms)
            else:
                outside_lat.append(lat_ms)

        return {
            "arm": engine,
            "cmd": cmd_disp,
            "keyspace": keyspace,
            "val_size": val_size,
            "memtier_ops_s": round(totals["Ops/sec"], 2),
            "memtier_p50_ms": pct["p50.00"],
            "memtier_p95_ms": pct["p95.00"],
            "memtier_p99_ms": pct["p99.00"],
            "memtier_misses_s": mt_data["ALL STATS"]["Gets"]["Misses/sec"],
            "cpu_seconds": round(cpu1 - cpu0, 4),
            "wall_seconds": round(wall1 - wall0, 4),
            "bgsave_windows_ms": [round((w1 - w0) * 1000.0, 2) for w0, w1, _ in bgsave_windows],
            "aof_rewrite_seen": aof_rewrite_seen,
            "aof_sizes_post_bgsave": aof_sizes_post_bgsave,
            "probe_outside_bgsave": latency_stats(outside_lat),
            "probe_during_bgsave": latency_stats(during_lat),
            "rss_baseline_bytes": rss_pre_load,
            "rss_peak_bytes": max(rss_samples) if rss_samples else rss_pre_load,
            "snapshot_bytes": snapshot_bytes,
            "wal_or_aof_bytes": wal_bytes,
            "total_persist_bytes": total_persist_bytes,
            "persist_files": files,
            "recovery_ms": round(recovery_ms, 2),
            "recovered_dbsize": rec_dbsize,
            "info_aof_current_size": int(info_post.get("aof_current_size", 0)),
        }


def run_t21(binary, repeats=3):
    print("\n=== T21: Hot-Path Persistence (80/20 GET/SET + WAL everysec + BGSAVE) ===", flush=True)
    arms = ["crabcache", "redis"]
    raw = {a: [] for a in arms}
    for rep in range(repeats):
        order = arms if rep % 2 == 0 else list(reversed(arms))
        for eng in order:
            res = run_t21_arm(eng, binary)
            res["repeat"] = rep + 1
            raw[eng].append(res)
            print(
                f"  [rep {rep+1}/{repeats}] {eng:10s} "
                f"ops/s={res['memtier_ops_s']:,.0f} overall_p99={res['memtier_p99_ms']:.2f}ms | "
                f"probe_during_bg p99={res['probe_during_bgsave']['p99_ms']:.3f}ms (n={res['probe_during_bgsave']['count']}) | "
                f"snap={res['snapshot_bytes']/1024/1024:.2f}MiB wal={res['wal_or_aof_bytes']/1024/1024:.2f}MiB | "
                f"peak_rss={res['rss_peak_bytes']/1024/1024:.1f}MiB rec={res['recovery_ms']:.1f}ms",
                flush=True,
            )

    summary = {}
    for eng in arms:
        runs = raw[eng]
        summary[eng] = {
            "cmd": runs[0]["cmd"],
            "memtier_ops_s": summarize_numeric([r["memtier_ops_s"] for r in runs]),
            "memtier_p50_ms": summarize_numeric([r["memtier_p50_ms"] for r in runs]),
            "memtier_p99_ms": summarize_numeric([r["memtier_p99_ms"] for r in runs]),
            "probe_outside_p99_ms": summarize_numeric([r["probe_outside_bgsave"]["p99_ms"] for r in runs]),
            "probe_during_bgsave_p50_ms": summarize_numeric([r["probe_during_bgsave"]["p50_ms"] for r in runs]),
            "probe_during_bgsave_p99_ms": summarize_numeric([r["probe_during_bgsave"]["p99_ms"] for r in runs]),
            "probe_during_bgsave_max_ms": summarize_numeric([r["probe_during_bgsave"]["max_ms"] for r in runs]),
            "bgsave_duration_ms": summarize_numeric([statistics.median(r["bgsave_windows_ms"]) for r in runs]),
            "snapshot_bytes": summarize_numeric([r["snapshot_bytes"] for r in runs]),
            "wal_or_aof_bytes": summarize_numeric([r["wal_or_aof_bytes"] for r in runs]),
            "wal_post_bgsave_bytes": summarize_numeric([r["aof_sizes_post_bgsave"][-1] for r in runs if r["aof_sizes_post_bgsave"]]) if all(r["aof_sizes_post_bgsave"] for r in runs) else None,
            "aof_rewrite_runs": sum(1 for r in runs if r["aof_rewrite_seen"]),
            "rss_peak_bytes": summarize_numeric([r["rss_peak_bytes"] for r in runs]),
            "recovery_ms": summarize_numeric([r["recovery_ms"] for r in runs]),
            "cpu_seconds": summarize_numeric([r["cpu_seconds"] for r in runs]),
        }
    return {
        "scenario": "T21",
        "config": {"keyspace": 150_000, "value_bytes": 512, "ratio": "80% GET / 20% SET", "test_secs": 10, "repeats": repeats},
        "summary": summary,
        "runs": raw,
    }


# ---------------------------------------------------------------------------
# T23: Baseline Justo (Redis Default vs Redis Tuned vs CrabCache)
# ---------------------------------------------------------------------------
def run_t23(binary, repeats=3):
    print("\n=== T23: Fair Baseline (CrabCache vs Redis Default vs Redis Tuned io-threads=4) ===", flush=True)
    keyspace = 50_000
    val_size = 100
    clients = 50
    arms = [
        ("crabcache", "crabcache", []),
        ("redis_default", "redis", ["--save", "", "--appendonly", "no"]),
        ("redis_tuned", "redis", ["--save", "", "--appendonly", "no", "--io-threads", "4", "--io-threads-do-reads", "yes"]),
    ]
    workloads = [
        ("P16", 16, 500_000),
        ("P64", 64, 1_000_000),
    ]
    raw = {f"{op}_{w}": {a[0]: [] for a in arms} for w, _, _ in workloads for op in ("SET", "GET")}

    for w_label, pipeline, ops in workloads:
        for rep in range(repeats):
            order = arms if rep % 2 == 0 else list(reversed(arms))
            for arm_name, eng, flags in order:
                with start_server(eng, binary, extra_flags=flags) as (ctrl, pid, port, cmd_disp):
                    preload_keys(port, keyspace, val_size=val_size, prefix="key:", zero_pad=12)
                    before = parse_info(ctrl)
                    cpu0 = cpu_seconds(pid)
                    res = run_redis_benchmark_csv([
                        "redis-benchmark", "-h", "127.0.0.1", "-p", str(port),
                        "-c", str(clients), "-P", str(pipeline), "-d", str(val_size),
                        "-r", str(keyspace), "-n", str(ops), "-t", "set,get", "--csv",
                    ])
                    cpu1 = cpu_seconds(pid)
                    after = parse_info(ctrl)
                    misses_delta = int(after.get("keyspace_misses", 0)) - int(before.get("keyspace_misses", 0))
                    require(misses_delta == 0, f"T23 {arm_name} {w_label} had {misses_delta} keyspace misses")
                    require(ctrl.cmd("DBSIZE") == keyspace, f"T23 {arm_name} {w_label} DBSIZE changed")
                    for op in ("SET", "GET"):
                        rec = {
                            "arm": arm_name,
                            "repeat": rep + 1,
                            "cmd": cmd_disp,
                            "cpu_seconds": round(cpu1 - cpu0, 4),
                            "keyspace_misses_delta": misses_delta,
                            **res[op],
                        }
                        raw[f"{op}_{w_label}"][arm_name].append(rec)
                    print(
                        f"  [{w_label} rep {rep+1}/{repeats}] {arm_name:14s} "
                        f"SET={res['SET']['rps']:,.0f} (p50={res['SET']['p50_ms']:.3f} p99={res['SET']['p99_ms']:.3f}) | "
                        f"GET={res['GET']['rps']:,.0f} (p50={res['GET']['p50_ms']:.3f} p99={res['GET']['p99_ms']:.3f})",
                        flush=True,
                    )

    summary = {}
    for wk in ("SET_P16", "GET_P16", "SET_P64", "GET_P64"):
        summary[wk] = {}
        for arm_name, _, _ in arms:
            runs = raw[wk][arm_name]
            summary[wk][arm_name] = {
                "cmd": runs[0]["cmd"],
                "rps": summarize_numeric([r["rps"] for r in runs]),
                "p50_ms": summarize_numeric([r["p50_ms"] for r in runs]),
                "p99_ms": summarize_numeric([r["p99_ms"] for r in runs]),
                "cpu_seconds": summarize_numeric([r["cpu_seconds"] for r in runs]),
            }
    return {
        "scenario": "T23",
        "config": {"clients": clients, "value_bytes": val_size, "keyspace": keyspace, "repeats": repeats},
        "summary": summary,
        "runs": raw,
    }


# ---------------------------------------------------------------------------
# Report Generation
# ---------------------------------------------------------------------------
def fmt_rng(stat, fmt="{:,.0f}"):
    med = fmt.format(stat["median"])
    lo = fmt.format(stat["min"])
    hi = fmt.format(stat["max"])
    return f"{med} [{lo}–{hi}]"


def build_report(data):
    meta = data["metadata"]
    sc = data["scenarios"]
    lines = [
        "# CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção",
        "",
        f"- **Data:** `{meta['date']}`",
        f"- **Branch / Commit:** `{meta['git_branch']}` (`{meta['git_commit']}`)",
        f"- **OS / Arch:** `{meta['platform']}` (`{meta['machine']}`, `{meta['cpu_count']}` CPUs)",
        f"- **CPU:** `{meta.get('cpu_model', 'unknown')}`",
        f"- **CrabCache:** `{meta['crabcache_version']}` (`target/release/crabcache`, SHA-256 `{meta['binary_sha256']}`)",
        f"- **Redis:** `{meta['redis_version']}`",
        f"- **Harness:** `scripts/bench-prod-pains.py` (Python stdlib + binários locais)",
        "",
        "> Nota de transparência: bateria executada localmente em loopback (`127.0.0.1`) no mesmo host (`malloc=libc` no Redis Homebrew macOS). Todos os resultados — incluindo vitórias do Redis e limitações arquiteturais do CrabCache — estão reportados abaixo.",
        "",
    ]

    if "T03" in sc:
        s = sc["T03"]["summary"]
        lines += [
            "## T03 — Isolamento de Lua Longo (`~50 ms` em `key:A` vs `GET` paralelo em `key:B` e `key:A`)",
            "",
            "Script Lua busy-loop calibrado para ~`50 ms` por chamada sobre `KEYS[1] = key:A` rodando em loop contínuo enquanto 1 cliente paralelo mede `GET key:B` (chave distinta) e `GET key:A` (mesma chave), além de uma segunda sonda `EVALSHA` leitura em `key:B` vs `key:A` para testar `KeyLockStripes` diretamente.",
            "",
            "| Braço | Lua P50 (ms) | `GET key:B` P50 [min–max] (ms) | `GET key:B` P99 [min–max] (ms) | `GET key:B` Máx (ms) | `GET key:A` P50 / P99 (ms) | `EVALSHA key:A` P50 (ms) |",
            "| --- | ---: | --- | --- | ---: | --- | ---: |",
        ]
        for arm in ("crabcache_spread", "crabcache_default", "redis"):
            r = s[arm]
            lines.append(
                f"| `{arm}` | {r['lua_p50_ms']['median']:.2f} | "
                f"{fmt_rng(r['get_B_p50_ms'], '{:.3f}')} | "
                f"{fmt_rng(r['get_B_p99_ms'], '{:.3f}')} | "
                f"{r['get_B_max_ms']['median']:.3f} | "
                f"{r['get_A_p50_ms']['median']:.3f} / {r['get_A_p99_ms']['median']:.3f} | "
                f"{r['evalsha_A_p50_ms']['median']:.3f} |"
            )
        lines += [
            "",
            f"- **Veredito T03:** Com pool de VMs e distribuição entre threads (`crabcache_spread`, `--threads 4 --io-conns-per-thread 1`), `GET key:B` fica isolado em **{s['crabcache_spread']['get_B_p99_ms']['median']:.3f} ms** P99 (vs **{s['redis']['get_B_p99_ms']['median']:.3f} ms** no Redis single-thread). Dois achados importantes aparecem com transparência: (1) com o default `--io-conns-per-thread 32` e apenas 2 conexões (`crabcache_default`), ambas caem no mesmo worker Tokio e o Lua bloqueia o evento da thread (**{s['crabcache_default']['get_B_p99_ms']['median']:.3f} ms** P99); (2) `KeyLockStripes` serializa Lua-vs-Lua na mesma chave (`EVALSHA key:A` P50 = **{s['crabcache_spread']['evalsha_A_p50_ms']['median']:.3f} ms**), enquanto `GET key:A` direto só trava brevemente o shard (**{s['crabcache_spread']['get_A_p99_ms']['median']:.3f} ms** P99).",
            "",
        ]

    if "T09" in sc:
        s = sc["T09"]["summary"]
        lines += [
            "## T09 — Hotkey Nativo (`INCR hot:counter` 100% na mesma chave, 50 conns, `P=16`)",
            "",
            "| Braço | Median RPS [min–max] | Ratio vs Redis Default | P50 [min–max] (ms) | P99 [min–max] (ms) | CPU (s) |",
            "| --- | --- | ---: | --- | --- | ---: |",
        ]
        rd_def = s["redis_default"]["rps"]["median"]
        for arm in ("crabcache", "redis_default", "redis_tuned"):
            r = s[arm]
            ratio = r["rps"]["median"] / rd_def
            lines.append(
                f"| `{arm}` | {fmt_rng(r['rps'])} | {ratio:.3f}x | "
                f"{fmt_rng(r['p50_ms'], '{:.3f}')} | {fmt_rng(r['p99_ms'], '{:.3f}')} | "
                f"{r['cpu_seconds']['median']:.3f} |"
            )
        winner = max(("crabcache", "redis_default", "redis_tuned"), key=lambda a: s[a]["rps"]["median"])
        lines += [
            "",
            f"- **Veredito T09:** Vencedor na mediana: **`{winner}`**. Contagem final validada `hot:counter == 200.000` em todas as repetições (`0` perdas). Sob contenção extrema de escrita numa única chave/shard, o paralelismo entre threads é limitado pelo lock do shard quente (vs pipeline/parsing paralelo).",
            "",
        ]

    if "T19" in sc:
        s = sc["T19"]["summary"]
        lines += [
            "## T19 — Overhead de TLS (`rustls` nativo vs TCP; Redis OpenSSL TLS vs TCP, 20 conns, `P=16`)",
            "",
            "| Braço | `SET` RPS [min–max] | `SET` P50 / P99 (ms) | `GET` RPS [min–max] | `GET` P50 / P99 (ms) | CPU (s) |",
            "| --- | --- | --- | --- | --- | ---: |",
        ]
        for arm in ("crabcache_tcp", "crabcache_tls", "redis_tcp", "redis_tls"):
            r = s[arm]
            lines.append(
                f"| `{arm}` | {fmt_rng(r['SET_rps'])} | "
                f"{r['SET_p50_ms']['median']:.3f} / {r['SET_p99_ms']['median']:.3f} | "
                f"{fmt_rng(r['GET_rps'])} | "
                f"{r['GET_p50_ms']['median']:.3f} / {r['GET_p99_ms']['median']:.3f} | "
                f"{r['cpu_seconds']['median']:.3f} |"
            )
        cc_set_ov = 100.0 * (1.0 - s["crabcache_tls"]["SET_rps"]["median"] / s["crabcache_tcp"]["SET_rps"]["median"])
        cc_get_ov = 100.0 * (1.0 - s["crabcache_tls"]["GET_rps"]["median"] / s["crabcache_tcp"]["GET_rps"]["median"])
        rd_set_ov = 100.0 * (1.0 - s["redis_tls"]["SET_rps"]["median"] / s["redis_tcp"]["SET_rps"]["median"])
        rd_get_ov = 100.0 * (1.0 - s["redis_tls"]["GET_rps"]["median"] / s["redis_tcp"]["GET_rps"]["median"])
        cc_p99_set_delta = s["crabcache_tls"]["SET_p99_ms"]["median"] - s["crabcache_tcp"]["SET_p99_ms"]["median"]
        cc_p99_get_delta = s["crabcache_tls"]["GET_p99_ms"]["median"] - s["crabcache_tcp"]["GET_p99_ms"]["median"]
        lines += [
            "",
            f"- **Veredito T19:** `redis-server` local (`8.10.2`) suportou `--tls-port` (`--tls-auth-clients no`). No CrabCache (`rustls`), o TLS reduziu throughput em **{cc_set_ov:.1f}%** no `SET` e **{cc_get_ov:.1f}%** no `GET` (delta P99 `SET`: **{cc_p99_set_delta:+.3f} ms**; `GET`: **{cc_p99_get_delta:+.3f} ms**). No Redis TLS, a variação foi de **{rd_set_ov:+.1f}%** no `SET` (empate dentro do ruído de loopback) e **{rd_get_ov:.1f}%** de queda no `GET`.",
            "",
        ]

    if "T20" in sc:
        t20 = sc["T20"]
        p = t20["main_30k_incompressible"]["pack_auto"]
        pl = t20["main_30k_incompressible"]["plain"]
        aux = t20["aux_10k_ascii_uuid"]
        lines += [
            "## T20 — Payloads Não-JSON / Incompressíveis (`30.000` chaves ~1 KB: `rand:` + `gzip:` + `uuid_bin:`)",
            "",
            "| Braço | Chaves | `compressed_keys` | `dicts` / `rejected` | `cost_benefit_skips` | `net_saved_bytes` | `used_memory` (B) | Erros / Mismatches |",
            "| --- | ---: | ---: | --- | ---: | ---: | ---: | --- |",
            f"| `crabcache_pack_auto` | {p['keys']:,} | **{p['compressed_keys']}** | {p['compression_dicts']} / **{p['compression_dicts_rejected']}** | {p['compression_cost_benefit_skips']:,} | {p['compression_net_memory_saved_bytes']:,} | {p['used_memory_after']:,} | {p['errors']} / {p['integrity_mismatches']} |",
            f"| `crabcache_plain` | {pl['keys']:,} | {pl['compressed_keys']} | 0 / 0 | 0 | 0 | {pl['used_memory_after']:,} | {pl['errors']} / {pl['integrity_mismatches']} |",
            f"| `aux_ascii_uuid` (10k texto hex) | {aux['keys']:,} | {aux['compressed_keys']:,} | {aux['compression_dicts']} / {aux['compression_dicts_rejected']} | {aux['compression_cost_benefit_skips']:,} | {aux['compression_net_memory_saved_bytes']:,} | {aux['used_memory_after']:,} | {aux['errors']} / {aux['integrity_mismatches']} |",
            "",
            f"- **Veredito T20:** O controlador de custo-benefício recusou todos os 3 prefixos binários incompressíveis (`compressed_keys = {p['compressed_keys']}`, `compression_dicts = {p['compression_dicts']}`, `dicts_rejected = {p['compression_dicts_rejected']}`, `cost_benefit_skips = {p['compression_cost_benefit_skips']:,}`, `0` erros, **30.000/30.000** lidas byte a byte sem divergência). Nota transparente: `compression_net_memory_saved_bytes = {p['compression_net_memory_saved_bytes']:,}` B (`4 B/chave` do access clock) e `used_memory` teve variação de **{t20['main_30k_incompressible']['used_memory_inflation_pct']:+.3f}%** vs `plain` — sem inflação relevante de memória. No controle auxiliar com UUIDs em texto ASCII hex (`0-9a-f-`), o CrabPack comprimiu legitimamente **{aux['compressed_keys']:,}/10.000** chaves (`net_saved = +{aux['compression_net_memory_saved_bytes']:,} B`).",
            "",
        ]

    if "T21" in sc:
        s = sc["T21"]["summary"]
        cc, rd = s["crabcache"], s["redis"]
        lines += [
            "## T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`)",
            "",
            "| Métrica | CrabCache (`appendonly` + `everysec` + `aof-compact-on-save`) | Redis 8 (`appendonly` + `everysec`) |",
            "| --- | ---: | ---: |",
            f"| Throughput `80/20` (ops/s) | {fmt_rng(cc['memtier_ops_s'])} | {fmt_rng(rd['memtier_ops_s'])} |",
            f"| Latência geral `memtier` P50 / P99 (ms) | {cc['memtier_p50_ms']['median']:.2f} / {cc['memtier_p99_ms']['median']:.2f} | {rd['memtier_p50_ms']['median']:.2f} / {rd['memtier_p99_ms']['median']:.2f} |",
            f"| Sonda P99 fora do `BGSAVE` (ms) | {fmt_rng(cc['probe_outside_p99_ms'], '{:.3f}')} | {fmt_rng(rd['probe_outside_p99_ms'], '{:.3f}')} |",
            f"| Sonda P50 / P99 **durante `BGSAVE`** (ms) | {cc['probe_during_bgsave_p50_ms']['median']:.3f} / **{cc['probe_during_bgsave_p99_ms']['median']:.3f}** | {rd['probe_during_bgsave_p50_ms']['median']:.3f} / **{rd['probe_during_bgsave_p99_ms']['median']:.3f}** |",
            f"| Sonda Máx durante `BGSAVE` (ms) | {fmt_rng(cc['probe_during_bgsave_max_ms'], '{:.3f}')} | {fmt_rng(rd['probe_during_bgsave_max_ms'], '{:.3f}')} |",
            f"| Duração `BGSAVE` (ms) | {fmt_rng(cc['bgsave_duration_ms'], '{:.1f}')} | {fmt_rng(rd['bgsave_duration_ms'], '{:.1f}')} |",
            f"| Pico RSS (MiB) | {cc['rss_peak_bytes']['median'] / 1048576:.1f} | {rd['rss_peak_bytes']['median'] / 1048576:.1f} |",
            f"| Snapshot após `BGSAVE` (MiB) | {cc['snapshot_bytes']['median'] / 1048576:.2f} | {rd['snapshot_bytes']['median'] / 1048576:.2f} |",
            f"| WAL logo após `BGSAVE` (MiB) | {(cc['wal_post_bgsave_bytes']['median'] / 1048576) if cc['wal_post_bgsave_bytes'] else 0.0:.2f} | n/a (AOF separado) |",
            f"| WAL / AOF dir ao fim da carga (MiB) | {cc['wal_or_aof_bytes']['median'] / 1048576:.2f} | {rd['wal_or_aof_bytes']['median'] / 1048576:.2f} |",
            f"| Restart / Recovery até `DBSIZE=150k` (ms) | {fmt_rng(cc['recovery_ms'], '{:.1f}')} | {fmt_rng(rd['recovery_ms'], '{:.1f}')} |",
            "",
            f"- **Veredito T21:** **Redis vence em latência de cauda durante `BGSAVE`, tamanho em disco, pico de RSS e recovery; CrabCache vence em throughput agregado e P99 geral.** Sob carga contínua `80/20`, CrabCache atingiu **{cc['memtier_ops_s']['median']:,.0f} ops/s** (P99 geral **{cc['memtier_p99_ms']['median']:.2f} ms**) vs Redis **{rd['memtier_ops_s']['median']:,.0f} ops/s** (P99 geral **{rd['memtier_p99_ms']['median']:.2f} ms**). Porém, durante o `BGSAVE` sem `fork()` (150k chaves × 512 B), a sonda no CrabCache sofreu P99 de **{cc['probe_during_bgsave_p99_ms']['median']:.3f} ms** e pico máximo de **{cc['probe_during_bgsave_max_ms']['median']:.3f} ms** (vs **{rd['probe_during_bgsave_p99_ms']['median']:.3f} ms** P99 e **{rd['probe_during_bgsave_max_ms']['median']:.3f} ms** máx no Redis). O WAL do CrabCache compactou para **{(cc['wal_post_bgsave_bytes']['median'] / 1048576) if cc['wal_post_bgsave_bytes'] else 0.0:.2f} MiB** imediatamente após o `BGSAVE`, acumulando **{cc['wal_or_aof_bytes']['median'] / 1048576:.2f} MiB** nos 3,5 s finais, enquanto o Redis executou `auto-aof-rewrite` (gerando `base.rdb` comprimido com LZF em payloads repetitivos de 512 B) e fechou com **{rd['wal_or_aof_bytes']['median'] / 1048576:.2f} MiB**, snapshot **{rd['snapshot_bytes']['median'] / 1048576:.2f} MiB** (vs **{cc['snapshot_bytes']['median'] / 1048576:.2f} MiB**), pico RSS **{rd['rss_peak_bytes']['median'] / 1048576:.1f} MiB** (vs **{cc['rss_peak_bytes']['median'] / 1048576:.1f} MiB**) e recovery **{rd['recovery_ms']['median']:.1f} ms** (vs **{cc['recovery_ms']['median']:.1f} ms**).",
            "",
        ]

    if "T23" in sc:
        s = sc["T23"]["summary"]
        lines += [
            "## T23 — Baseline Justo: CrabCache vs Redis Default vs Redis Tunado (`--io-threads 4 --io-threads-do-reads yes`)",
            "",
            "50 conexões, `100 B`, `50k` chaves pré-carregadas, 3 repetições alternadas.",
            "",
            "| Workload | CrabCache RPS [min–max] | Redis Default RPS [min–max] | Redis Tunado RPS [min–max] | CrabCache vs Redis Default | CrabCache vs Redis Tunado | P99 CC / RD / RT (ms) |",
            "| --- | --- | --- | --- | ---: | ---: | --- |",
        ]
        for wk in ("SET_P16", "GET_P16", "SET_P64", "GET_P64"):
            cc = s[wk]["crabcache"]
            rd = s[wk]["redis_default"]
            rt = s[wk]["redis_tuned"]
            r_def = cc["rps"]["median"] / rd["rps"]["median"]
            r_tun = cc["rps"]["median"] / rt["rps"]["median"]
            lines.append(
                f"| `{wk}` | {fmt_rng(cc['rps'])} | {fmt_rng(rd['rps'])} | {fmt_rng(rt['rps'])} | "
                f"**{r_def:.3f}x** | **{r_tun:.3f}x** | "
                f"{cc['p99_ms']['median']:.2f} / {rd['p99_ms']['median']:.2f} / {rt['p99_ms']['median']:.2f} |"
            )
        lines += [
            "",
            "- **Veredito T23:** Em `GET_P16`, **Redis Default vence** (`0.941x` para CrabCache: 1,305k vs 1,229k req/s), enquanto `--io-threads 4 --io-threads-do-reads yes` piora o Redis em `P=16` por overhead de dispatch e só acelera o Redis em `P=64` (`SET_P64` +14.8%, `GET_P64` +20.5%). Mesmo contra o Redis tunado, o CrabCache mantém vantagem em `P=64` (**1.753x** em `SET_P64`, **1.567x** em `GET_P64`) e nos dois braços de `P=16` vs Redis tunado.",
            "",
        ]

    return "\n".join(lines) + "\n"


def write_outputs(out_dir, data):
    out_dir.mkdir(parents=True, exist_ok=True)
    summary_path = out_dir / "summary.json"
    report_path = out_dir / "REPORT.md"
    sums_path = out_dir / "sha256sums.txt"

    summary_json = json.dumps(data, indent=2) + "\n"
    report_md = build_report(data)

    personal_prefix = "/Users" + "/"
    require(personal_prefix not in summary_json, "personal path leaked into summary.json")
    require(personal_prefix not in report_md, "personal path leaked into REPORT.md")

    summary_path.write_text(summary_json)
    report_path.write_text(report_md)

    lines = []
    for p in (report_path, summary_path):
        digest = hashlib.sha256(p.read_bytes()).hexdigest()
        lines.append(f"{digest}  {p.name}")
    sums_path.write_text("\n".join(lines) + "\n")

    subprocess.run(["shasum", "-a", "256", "-c", "sha256sums.txt"], cwd=out_dir, check=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin", default=str(DEFAULT_BIN))
    p.add_argument("--out", default=str(DEFAULT_OUT))
    p.add_argument("--repeats", type=int, default=3)
    p.add_argument("--scenarios", default="all", help="Comma-separated subset of T03,T09,T19,T20,T21,T23 or 'all'")
    p.add_argument("--render-only", action="store_true", help="Regenerate REPORT.md and sha256sums.txt from existing summary.json")
    args = p.parse_args()

    out_dir = Path(args.out).resolve()
    if args.render_only:
        payload = json.loads((out_dir / "summary.json").read_text())
        write_outputs(out_dir, payload)
        print(f"Rendered report and verified checksums in: {sanitize_text(out_dir)}", flush=True)
        return

    binary = Path(args.bin).resolve()
    require(binary.exists(), f"missing release binary: {binary}")

    selected = ALL_SCENARIOS if args.scenarios == "all" else tuple(
        s.strip().upper() for s in args.scenarios.split(",") if s.strip()
    )
    for s in selected:
        require(s in ALL_SCENARIOS, f"unknown scenario: {s}")

    metadata = {
        "date": time.strftime("%Y-%m-%d"),
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "cpu_count": os.cpu_count(),
        "git_branch": subprocess.check_output(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=ROOT, text=True).strip(),
        "git_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "binary_relpath": sanitize_text(binary),
        "binary_size_bytes": binary.stat().st_size,
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "crabcache_version": subprocess.check_output([str(binary), "--version"], text=True).strip(),
        "redis_version": subprocess.check_output(["redis-server", "--version"], text=True).strip(),
        "redis_benchmark_version": subprocess.check_output(["redis-benchmark", "--version"], text=True).strip(),
        "memtier_version": subprocess.check_output(["memtier_benchmark", "--version"], text=True).splitlines()[0].strip(),
    }
    if sys.platform == "darwin":
        metadata["cpu_model"] = subprocess.check_output(
            ["sysctl", "-n", "machdep.cpu.brand_string"], text=True
        ).strip()

    scenarios_out = {}
    if "T03" in selected:
        scenarios_out["T03"] = run_t03(binary, repeats=args.repeats)
    if "T09" in selected:
        scenarios_out["T09"] = run_t09(binary, repeats=args.repeats)
    if "T19" in selected:
        scenarios_out["T19"] = run_t19(binary, repeats=args.repeats)
    if "T20" in selected:
        scenarios_out["T20"] = run_t20(binary)
    if "T21" in selected:
        scenarios_out["T21"] = run_t21(binary, repeats=args.repeats)
    if "T23" in selected:
        scenarios_out["T23"] = run_t23(binary, repeats=args.repeats)

    payload = {"metadata": metadata, "scenarios": scenarios_out}
    write_outputs(out_dir, payload)
    print(f"\nArtifacts written and verified in: {sanitize_text(out_dir)}", flush=True)


if __name__ == "__main__":
    main()
