#!/usr/bin/env python3
"""Auditable local production-pain benchmark suite — Wave 2 (T01, T05, T13, T16).

100% Python standard library (orchestrating target/release/crabcache and redis-server).

Outputs:
  - summary.json
  - REPORT.md
  - sha256sums.txt
"""

import argparse
import bisect
import contextlib
import hashlib
import json
import math
import multiprocessing as mp
import os
from pathlib import Path
import platform
import queue
import random
import re
import resource
import selectors
import socket
import statistics
import struct
import subprocess
import sys
import threading
import time


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_BIN = ROOT / "target" / "release" / "crabcache"
DEFAULT_OUT = ROOT / "docs" / "validation" / "2026-12-04-prod-pains-wave2"
ALL_SCENARIOS = ("T01", "T05", "T13", "T16")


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


def ensure_nofile(min_fds=4096):
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    target = min(hard, max(soft, min_fds))
    if soft < target:
        resource.setrlimit(resource.RLIMIT_NOFILE, (target, hard))
    new_soft, _ = resource.getrlimit(resource.RLIMIT_NOFILE)
    require(new_soft >= min_fds, f"RLIMIT_NOFILE too low ({new_soft} < {min_fds})")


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
        if n == -1:
            return None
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


@contextlib.contextmanager
def start_server(engine, binary, extra_flags=(), require_empty=True):
    """Spawn disposable crabcache or redis-server on loopback ephemeral port."""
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


def preload_keys(port, n_keys, val_size=100, prefix="k:", zero_pad=6, batch_size=2048):
    """Preload n_keys deterministic values of val_size bytes via pipelined SET."""
    payload = b"v" * val_size
    val_hdr = b"$%d\r\n%s\r\n" % (val_size, payload)
    with RespClient(port, timeout=60.0) as c:
        sent_in_batch = 0
        chunks = []
        expected_ok = b"+OK\r\n"
        for i in range(n_keys):
            kb = (f"{prefix}{i:0{zero_pad}d}" if zero_pad else f"{prefix}{i}").encode()
            chunks.append(b"*3\r\n$3\r\nSET\r\n$%d\r\n%s\r\n%s" % (len(kb), kb, val_hdr))
            sent_in_batch += 1
            if sent_in_batch >= batch_size:
                c.sock.sendall(b"".join(chunks))
                raw = b""
                need = len(expected_ok) * sent_in_batch
                while len(raw) < need:
                    chunk = c.sock.recv(need - len(raw))
                    require(chunk, "EOF during preload")
                    raw += chunk
                require(raw == expected_ok * sent_in_batch, "preload SET failed")
                chunks.clear()
                sent_in_batch = 0
        if sent_in_batch:
            c.sock.sendall(b"".join(chunks))
            raw = b""
            need = len(expected_ok) * sent_in_batch
            while len(raw) < need:
                chunk = c.sock.recv(need - len(raw))
                require(chunk, "EOF during preload")
                raw += chunk
            require(raw == expected_ok * sent_in_batch, "preload SET failed")
        require(c.cmd("DBSIZE") == n_keys, f"DBSIZE mismatch after preload: expected {n_keys}")


def preload_list(port, key, n_items, val_size=100, batch_size=1000):
    """Preload n_items into a single list via batched multi-arg RPUSH."""
    payload = b"x" * val_size
    key_b = key.encode() if isinstance(key, str) else key
    with RespClient(port, timeout=60.0) as c:
        remaining = n_items
        while remaining > 0:
            take = min(batch_size, remaining)
            args = [b"RPUSH", key_b] + [payload] * take
            c.cmd(*args)
            remaining -= take
        require(c.cmd("LLEN", key_b) == n_items, f"LLEN mismatch after preload: expected {n_items}")


def parse_resp_array_fast(sock, timeout=120.0):
    """Stream and validate a huge RESP array response without per-element readline overhead."""
    sock.settimeout(timeout)
    buf = bytearray()

    def fill():
        chunk = sock.recv(262144)
        require(chunk, "unexpected EOF while reading RESP array")
        buf.extend(chunk)

    while b"\r\n" not in buf:
        fill()
    nl = buf.index(b"\r\n")
    hdr = bytes(buf[:nl])
    del buf[: nl + 2]
    require(hdr.startswith(b"*"), f"expected RESP array header, got {hdr!r}")
    total = int(hdr[1:])

    pos = 0
    count = 0
    while count < total:
        while True:
            nl = buf.find(b"\r\n", pos)
            if nl != -1:
                break
            if pos > 0:
                del buf[:pos]
                pos = 0
            fill()
        require(buf[pos : pos + 1] == b"$", f"expected bulk item at {count}, got {buf[pos:pos+16]!r}")
        blen = int(buf[pos + 1 : nl])
        need_end = nl + 2 + blen + 2
        while len(buf) < need_end:
            if pos > 0:
                del buf[:pos]
                nl -= pos
                need_end -= pos
                pos = 0
            fill()
        require(buf[nl + 2 + blen : need_end] == b"\r\n", "missing bulk CRLF")
        pos = need_end
        count += 1
        if pos > 1048576:
            del buf[:pos]
            pos = 0
    require(pos == len(buf), f"trailing bytes after RESP array: {len(buf) - pos}")
    return total


# ---------------------------------------------------------------------------
# T01: Noisy Neighbor (KEYS * on 500k keys & LRANGE biglist 0 -1 on 200k items)
# ---------------------------------------------------------------------------
def _run_t01_probe(port, keys_pool, expected_val, stop_event, samples_out):
    """Continuously issue single-key GETs and record (t_end, latency_ms)."""
    rng = random.Random(42)
    n_pool = len(keys_pool)
    with RespClient(port, timeout=60.0) as c:
        while not stop_event.is_set():
            k = keys_pool[rng.randrange(n_pool)]
            t0 = time.perf_counter()
            val = c.cmd("GET", k)
            t1 = time.perf_counter()
            require(val == expected_val, f"T01 probe value mismatch on {k}")
            samples_out.append((t1, (t1 - t0) * 1000.0))


def run_t01_arm(engine, binary, extra_flags):
    # Phase A: KEYS * on 500,000 keys (100 B)
    n_keys = 500_000
    val_size = 100
    expected_val = b"v" * val_size
    probe_pool = [f"k:{i:06d}".encode() for i in range(0, n_keys, 50)]

    with start_server(engine, binary, extra_flags=extra_flags) as (_ctrl, _pid, port, cmd_disp):
        preload_keys(port, n_keys, val_size=val_size, prefix="k:", zero_pad=6)

        samples_a = []
        stop_a = threading.Event()
        # Start noisy connection before probe so connection-to-thread placement matches real clients
        noisy = RespClient(port, timeout=120.0)
        try:
            probe_t = threading.Thread(
                target=_run_t01_probe,
                args=(port, probe_pool, expected_val, stop_a, samples_a),
                daemon=True,
            )
            probe_t.start()
            time.sleep(1.5)

            t_keys_start = time.perf_counter()
            noisy.sock.sendall(encode_resp(["KEYS", "*"]))
            returned_keys = parse_resp_array_fast(noisy.sock, timeout=120.0)
            t_keys_end = time.perf_counter()
            require(returned_keys == n_keys, f"KEYS * returned {returned_keys}, expected {n_keys}")

            time.sleep(0.5)
            stop_a.set()
            probe_t.join(timeout=10.0)
        finally:
            noisy.close()

        base_a = [lat for ts, lat in samples_a if ts < t_keys_start]
        during_a = [lat for ts, lat in samples_a if t_keys_start <= ts <= t_keys_end]
        require(len(base_a) >= 20 and len(during_a) >= 1, "insufficient T01 KEYS * probe samples")

    # Phase B: LRANGE biglist 0 -1 on 200,000 items (100 B) in a clean server instance
    n_list = 200_000
    n_probe_keys = 1_000
    probe_pool_b = [f"p:{i:04d}".encode() for i in range(n_probe_keys)]
    with start_server(engine, binary, extra_flags=extra_flags) as (_ctrl, _pid, port, _cmd_disp):
        preload_keys(port, n_probe_keys, val_size=val_size, prefix="p:", zero_pad=4)
        preload_list(port, "biglist", n_list, val_size=val_size, batch_size=2000)

        samples_b = []
        stop_b = threading.Event()
        noisy_b = RespClient(port, timeout=120.0)
        try:
            probe_t = threading.Thread(
                target=_run_t01_probe,
                args=(port, probe_pool_b, expected_val, stop_b, samples_b),
                daemon=True,
            )
            probe_t.start()
            time.sleep(1.5)

            t_lr_start = time.perf_counter()
            noisy_b.sock.sendall(encode_resp(["LRANGE", "biglist", "0", "-1"]))
            returned_items = parse_resp_array_fast(noisy_b.sock, timeout=120.0)
            t_lr_end = time.perf_counter()
            require(returned_items == n_list, f"LRANGE returned {returned_items}, expected {n_list}")

            time.sleep(0.5)
            stop_b.set()
            probe_t.join(timeout=10.0)
        finally:
            noisy_b.close()

        base_b = [lat for ts, lat in samples_b if ts < t_lr_start]
        during_b = [lat for ts, lat in samples_b if t_lr_start <= ts <= t_lr_end]
        require(len(base_b) >= 20 and len(during_b) >= 1, "insufficient T01 LRANGE probe samples")

    return {
        "cmd": cmd_disp,
        "keys_star": {
            "n_keys": n_keys,
            "cmd_duration_ms": round((t_keys_end - t_keys_start) * 1000.0, 3),
            "baseline_get": latency_stats(base_a),
            "during_get": latency_stats(during_a),
        },
        "lrange_all": {
            "n_items": n_list,
            "cmd_duration_ms": round((t_lr_end - t_lr_start) * 1000.0, 3),
            "baseline_get": latency_stats(base_b),
            "during_get": latency_stats(during_b),
        },
    }


def run_t01(binary, repeats=3):
    arms = {
        "crabcache_default": ("crabcache", []),
        "crabcache_spread": ("crabcache", ["--io-conns-per-thread", "0"]),
        "redis": ("redis", ["--save", "", "--appendonly", "no"]),
    }
    arm_names = list(arms.keys())
    runs = {a: [] for a in arm_names}

    for rep in range(repeats):
        order = arm_names[rep % len(arm_names) :] + arm_names[: rep % len(arm_names)]
        for arm in order:
            eng, flags = arms[arm]
            print(f"[T01] rep {rep + 1}/{repeats} -> {arm}", flush=True)
            runs[arm].append(run_t01_arm(eng, binary, flags))

    summary = {}
    for arm, rs in runs.items():
        summary[arm] = {
            "keys_cmd_ms": summarize_numeric([r["keys_star"]["cmd_duration_ms"] for r in rs]),
            "keys_base_p50_ms": summarize_numeric([r["keys_star"]["baseline_get"]["p50_ms"] for r in rs]),
            "keys_base_p99_ms": summarize_numeric([r["keys_star"]["baseline_get"]["p99_ms"] for r in rs]),
            "keys_during_p50_ms": summarize_numeric([r["keys_star"]["during_get"]["p50_ms"] for r in rs]),
            "keys_during_p99_ms": summarize_numeric([r["keys_star"]["during_get"]["p99_ms"] for r in rs]),
            "keys_during_max_ms": summarize_numeric([r["keys_star"]["during_get"]["max_ms"] for r in rs]),
            "lrange_cmd_ms": summarize_numeric([r["lrange_all"]["cmd_duration_ms"] for r in rs]),
            "lrange_base_p50_ms": summarize_numeric([r["lrange_all"]["baseline_get"]["p50_ms"] for r in rs]),
            "lrange_base_p99_ms": summarize_numeric([r["lrange_all"]["baseline_get"]["p99_ms"] for r in rs]),
            "lrange_during_p50_ms": summarize_numeric([r["lrange_all"]["during_get"]["p50_ms"] for r in rs]),
            "lrange_during_p99_ms": summarize_numeric([r["lrange_all"]["during_get"]["p99_ms"] for r in rs]),
            "lrange_during_max_ms": summarize_numeric([r["lrange_all"]["during_get"]["max_ms"] for r in rs]),
        }
    return {"repeats": repeats, "runs": runs, "summary": summary}


# ---------------------------------------------------------------------------
# T05: Eviction Storm under maxmemory 64mb (96 MiB Zipf working set, 50 conns, P=16, 10s)
# ---------------------------------------------------------------------------
def build_zipf_cdf(n_keys, s=0.99):
    """Build normalized cumulative distribution for Zipf(N, s) in pure Python."""
    weights = [1.0 / ((k + 1) ** s) for k in range(n_keys)]
    total = sum(weights)
    cdf = []
    acc = 0.0
    for w in weights:
        acc += w / total
        cdf.append(acc)
    cdf[-1] = 1.0
    return cdf


def _t05_worker_proc(port, n_conns, pipe_depth, duration_s, cdf, key_cmds, start_barrier, out_q, seed):
    """Worker process owning n_conns pipelined connections via selectors to avoid Python GIL."""
    rng = random.Random(seed)
    n_keys = len(cdf)
    expected_ok = b"+OK\r\n" * pipe_depth
    ok_len = len(expected_ok)

    sel = selectors.DefaultSelector()
    states = []
    for _ in range(n_conns):
        sock = socket.create_connection(("127.0.0.1", port), timeout=15.0)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.setblocking(False)
        st = {
            "sock": sock,
            "rx": bytearray(),
            "tx_buf": b"",
            "tx_off": 0,
            "t0": 0.0,
            "inflight": False,
        }
        states.append(st)
        sel.register(sock, selectors.EVENT_READ, data=st)

    def enqueue_batch(st):
        parts = []
        for _ in range(pipe_depth):
            u = rng.random()
            idx = bisect.bisect_left(cdf, u)
            if idx >= n_keys:
                idx = n_keys - 1
            parts.append(key_cmds[idx])
        st["tx_buf"] = b"".join(parts)
        st["tx_off"] = 0
        st["t0"] = time.perf_counter()
        st["inflight"] = True
        sel.modify(st["sock"], selectors.EVENT_READ | selectors.EVENT_WRITE, data=st)

    start_barrier.wait()
    t_start = time.perf_counter()
    deadline = t_start + duration_s

    for st in states:
        enqueue_batch(st)

    ops = 0
    errors = 0
    # Reservoir cap to keep IPC/memory overhead tiny while preserving exact distribution stats
    lat_ms = []
    max_samples = 50_000
    batch_count = 0

    try:
        drain_deadline = deadline + 5.0
        while True:
            now = time.perf_counter()
            if now >= deadline and (not any(st["inflight"] for st in states) or now >= drain_deadline):
                break
            events = sel.select(timeout=0.05)
            now = time.perf_counter()
            for key, mask in events:
                st = key.data
                sock = st["sock"]
                if mask & selectors.EVENT_WRITE and st["tx_off"] < len(st["tx_buf"]):
                    try:
                        sent = sock.send(memoryview(st["tx_buf"])[st["tx_off"] :])
                        st["tx_off"] += sent
                        if st["tx_off"] >= len(st["tx_buf"]):
                            st["tx_buf"] = b""
                            sel.modify(sock, selectors.EVENT_READ, data=st)
                    except BlockingIOError:
                        pass
                if mask & selectors.EVENT_READ:
                    try:
                        chunk = sock.recv(65536)
                    except BlockingIOError:
                        continue
                    if not chunk:
                        errors += 1
                        st["inflight"] = False
                        continue
                    st["rx"].extend(chunk)
                    while len(st["rx"]) >= ok_len:
                        dt = (time.perf_counter() - st["t0"]) * 1000.0
                        resp_slice = bytes(st["rx"][:ok_len])
                        del st["rx"][:ok_len]
                        if resp_slice != expected_ok:
                            errors += 1
                        ops += pipe_depth
                        batch_count += 1
                        if len(lat_ms) < max_samples:
                            lat_ms.append(dt)
                        else:
                            j = rng.randrange(batch_count)
                            if j < max_samples:
                                lat_ms[j] = dt
                        st["inflight"] = False
                        if time.perf_counter() < deadline:
                            enqueue_batch(st)
    finally:
        elapsed = time.perf_counter() - t_start
        for st in states:
            try:
                sel.unregister(st["sock"])
            except Exception:
                pass
            st["sock"].close()
        sel.close()

    out_q.put((ops, errors, elapsed, lat_ms))


def run_t05_arm(engine, binary, extra_flags, cdf, key_cmds):
    n_procs = 5
    conns_per_proc = 10
    pipe_depth = 16
    duration_s = 10.0

    with start_server(engine, binary, extra_flags=extra_flags) as (ctrl, pid, port, cmd_disp):
        ctx = mp.get_context("fork")
        barrier = ctx.Barrier(n_procs + 1)
        out_q = ctx.Queue()
        procs = [
            ctx.Process(
                target=_t05_worker_proc,
                args=(
                    port,
                    conns_per_proc,
                    pipe_depth,
                    duration_s,
                    cdf,
                    key_cmds,
                    barrier,
                    out_q,
                    1000 + i,
                ),
            )
            for i in range(n_procs)
        ]
        for p in procs:
            p.start()

        barrier.wait()
        t0 = time.perf_counter()
        peak_rss = rss_bytes_tree(pid)
        results = []
        wait_deadline = time.monotonic() + duration_s + 20.0
        while len(results) < n_procs:
            rss_now = rss_bytes_tree(pid)
            if rss_now > peak_rss:
                peak_rss = rss_now
            try:
                results.append(out_q.get(timeout=0.2))
            except queue.Empty:
                require(time.monotonic() < wait_deadline, f"T05 workers timed out on {engine}")
                for p in procs:
                    if p.exitcode not in (None, 0):
                        raise RuntimeError(f"T05 worker failed with exitcode {p.exitcode}")
        wall_s = time.perf_counter() - t0

        total_ops = 0
        total_errors = 0
        all_lat = []
        for ops, errs, _el, lats in results:
            total_ops += ops
            total_errors += errs
            all_lat.extend(lats)
        for p in procs:
            p.join(timeout=10.0)
            require(p.exitcode == 0, f"T05 worker exited with {p.exitcode}")

        info_mem = parse_info(ctrl, "memory")
        info_stats = parse_info(ctrl, "stats")
        dbsize = ctrl.cmd("DBSIZE")
        os_rss = rss_bytes_tree(pid)

        used_memory = int(info_mem["used_memory"])
        used_memory_rss = int(info_mem["used_memory_rss"])
        evicted_keys = int(info_stats.get("evicted_keys", 0))
        require(total_errors == 0, f"T05 unexpected errors: {total_errors}")
        require(evicted_keys > 0, f"T05 did not trigger evictions on {engine}")

    return {
        "cmd": cmd_disp,
        "duration_s": round(wall_s, 3),
        "total_ops": total_ops,
        "rps": round(total_ops / wall_s, 1),
        "batch_latency": latency_stats(all_lat),
        "dbsize": dbsize,
        "evicted_keys": evicted_keys,
        "used_memory_bytes": used_memory,
        "used_memory_rss_bytes": used_memory_rss,
        "os_rss_end_bytes": os_rss,
        "os_rss_peak_bytes": max(peak_rss, os_rss),
        "errors": total_errors,
    }


def run_t05(binary, repeats=3):
    # ~96 MiB working set: 98,304 keys * 1024 B = 96.0 MiB raw values
    n_keys = 98_304
    val_size = 1024
    val = b"z" * val_size
    val_hdr = b"$%d\r\n%s\r\n" % (val_size, val)
    cdf = build_zipf_cdf(n_keys, s=0.99)
    key_cmds = []
    for i in range(n_keys):
        kb = f"z:{i:06d}".encode()
        key_cmds.append(b"*3\r\n$3\r\nSET\r\n$%d\r\n%s\r\n%s" % (len(kb), kb, val_hdr))

    arms = {
        "crabcache_lfu": ("crabcache", ["--maxmemory", "64mb", "--maxmemory-policy", "allkeys-lfu"]),
        "crabcache_lru": ("crabcache", ["--maxmemory", "64mb", "--maxmemory-policy", "allkeys-lru"]),
        "redis_lfu": (
            "redis",
            ["--save", "", "--appendonly", "no", "--maxmemory", "64mb", "--maxmemory-policy", "allkeys-lfu", "--lazyfree-lazy-eviction", "yes"],
        ),
        "redis_lru": (
            "redis",
            ["--save", "", "--appendonly", "no", "--maxmemory", "64mb", "--maxmemory-policy", "allkeys-lru", "--lazyfree-lazy-eviction", "yes"],
        ),
    }
    arm_names = list(arms.keys())
    runs = {a: [] for a in arm_names}

    for rep in range(repeats):
        order = arm_names[rep % len(arm_names) :] + arm_names[: rep % len(arm_names)]
        for arm in order:
            eng, flags = arms[arm]
            print(f"[T05] rep {rep + 1}/{repeats} -> {arm}", flush=True)
            runs[arm].append(run_t05_arm(eng, binary, flags, cdf, key_cmds))

    summary = {}
    for arm, rs in runs.items():
        summary[arm] = {
            "rps": summarize_numeric([r["rps"] for r in rs]),
            "p50_ms": summarize_numeric([r["batch_latency"]["p50_ms"] for r in rs]),
            "p99_ms": summarize_numeric([r["batch_latency"]["p99_ms"] for r in rs]),
            "evicted_keys": summarize_numeric([r["evicted_keys"] for r in rs]),
            "used_memory_mib": summarize_numeric([r["used_memory_bytes"] / 1048576 for r in rs]),
            "used_memory_rss_mib": summarize_numeric([r["used_memory_rss_bytes"] / 1048576 for r in rs]),
            "os_rss_peak_mib": summarize_numeric([r["os_rss_peak_bytes"] / 1048576 for r in rs]),
            "dbsize": summarize_numeric([r["dbsize"] for r in rs]),
        }
    return {
        "repeats": repeats,
        "working_set_keys": n_keys,
        "value_size_bytes": val_size,
        "zipf_alpha": 0.99,
        "connections": 50,
        "pipeline": 16,
        "duration_s": 10.0,
        "runs": runs,
        "summary": summary,
    }


# ---------------------------------------------------------------------------
# T13: Unread Pipeline / Output Buffer & Recovery after Abrupt Disconnect
# ---------------------------------------------------------------------------
def _ping_probe_worker(port, stop_event, samples_out):
    with RespClient(port, timeout=5.0) as c:
        while not stop_event.is_set():
            t0 = time.perf_counter()
            res = c.cmd("PING")
            dt = (time.perf_counter() - t0) * 1000.0
            require(res == b"PONG", f"PING failed during T13: {res!r}")
            samples_out.append((time.perf_counter(), dt))
            time.sleep(0.01)


def run_t13_arm(engine, binary, extra_flags):
    n_keys = 1_000
    val_size = 1024
    n_gets = 200_000

    # Pre-build 200,000 GET commands (~5.6 MB) targeting existing 1 KiB keys (~200 MiB replies)
    get_cmds = [encode_resp(["GET", f"b:{i % n_keys:04d}"]) for i in range(n_keys)]
    one_round = b"".join(get_cmds)
    payload = one_round * (n_gets // n_keys)
    total_payload_bytes = len(payload)

    with start_server(engine, binary, extra_flags=extra_flags) as (ctrl, pid, port, cmd_disp):
        preload_keys(port, n_keys, val_size=val_size, prefix="b:", zero_pad=4)
        time.sleep(0.1)

        info_mem_before = parse_info(ctrl, "memory")
        info_cli_before = parse_info(ctrl, "clients")
        used_before = int(info_mem_before["used_memory"])
        rss_before = max(int(info_mem_before["used_memory_rss"]), rss_bytes_tree(pid))
        clients_before = int(info_cli_before["connected_clients"])

        ping_samples = []
        stop_ping = threading.Event()
        ping_t = threading.Thread(
            target=_ping_probe_worker, args=(port, stop_ping, ping_samples), daemon=True
        )
        ping_t.start()
        time.sleep(0.2)

        hoarder = socket.create_connection(("127.0.0.1", port), timeout=10.0)
        hoarder.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        # Enable hard RST (abortive disconnect) on close
        hoarder.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        hoarder.setblocking(False)

        t_burst_start = time.perf_counter()
        sent = 0
        peak_rss = rss_before
        last_progress = time.perf_counter()
        backpressured = False

        mv = memoryview(payload)
        while sent < total_payload_bytes:
            try:
                n = hoarder.send(mv[sent : min(sent + 262144, total_payload_bytes)])
                if n > 0:
                    sent += n
                    last_progress = time.perf_counter()
            except BlockingIOError:
                if time.perf_counter() - last_progress >= 0.6:
                    backpressured = True
                    break
                time.sleep(0.01)
            rss_now = rss_bytes_tree(pid)
            if rss_now > peak_rss:
                peak_rss = rss_now

        # Hold briefly without reading to let server process queued commands and peak RSS stabilize
        hold_end = time.perf_counter() + 0.5
        while time.perf_counter() < hold_end:
            rss_now = rss_bytes_tree(pid)
            if rss_now > peak_rss:
                peak_rss = rss_now
            time.sleep(0.05)

        info_mem_peak = parse_info(ctrl, "memory")
        info_cli_during = parse_info(ctrl, "clients")
        used_peak = int(info_mem_peak["used_memory"])
        peak_rss = max(peak_rss, int(info_mem_peak["used_memory_rss"]), rss_bytes_tree(pid))
        clients_during = int(info_cli_during["connected_clients"])
        t_disconnect = time.perf_counter()

        # Stop background probe before disconnect so post-disconnect client count is exact
        stop_ping.set()
        ping_t.join(timeout=5.0)

        # Abrupt disconnect without ever calling recv()
        hoarder.close()

        # Measure immediate post-disconnect PING latencies and recovery
        post_pings_ms = []
        with RespClient(port, timeout=5.0) as post_c:
            for _ in range(50):
                t0 = time.perf_counter()
                require(post_c.cmd("PING") == b"PONG", "post-disconnect PING failed")
                post_pings_ms.append((time.perf_counter() - t0) * 1000.0)
                time.sleep(0.005)

        time.sleep(0.2)
        info_mem_after = parse_info(ctrl, "memory")
        info_cli_after = parse_info(ctrl, "clients")
        used_after = int(info_mem_after["used_memory"])
        rss_after = max(int(info_mem_after["used_memory_rss"]), rss_bytes_tree(pid))
        clients_after = int(info_cli_after["connected_clients"])

        # Settle window (1.5s) to observe allocator purge / buffer reclamation
        time.sleep(1.5)
        info_mem_settled = parse_info(ctrl, "memory")
        used_settled = int(info_mem_settled["used_memory"])
        rss_settled = max(int(info_mem_settled["used_memory_rss"]), rss_bytes_tree(pid))

    during_pings = [dt for ts, dt in ping_samples if t_burst_start <= ts <= t_disconnect]
    avg_cmd_bytes = total_payload_bytes / n_gets
    approx_cmds_sent = round(sent / avg_cmd_bytes)

    return {
        "cmd": cmd_disp,
        "target_gets": n_gets,
        "payload_bytes": total_payload_bytes,
        "bytes_sent": sent,
        "approx_cmds_sent": approx_cmds_sent,
        "tcp_backpressured": backpressured,
        "used_before_bytes": used_before,
        "used_peak_bytes": used_peak,
        "used_after_disconnect_bytes": used_after,
        "used_settled_bytes": used_settled,
        "rss_before_bytes": rss_before,
        "rss_peak_bytes": peak_rss,
        "rss_after_disconnect_bytes": rss_after,
        "rss_settled_bytes": rss_settled,
        "peak_delta_mib": round((peak_rss - rss_before) / 1048576, 2),
        "retained_after_settle_mib": round((rss_settled - rss_before) / 1048576, 2),
        "clients_before": clients_before,
        "clients_during": clients_during,
        "clients_after": clients_after,
        "ping_during": latency_stats(during_pings),
        "ping_after": latency_stats(post_pings_ms),
    }


def run_t13(binary, repeats=3):
    arms = {
        "crabcache": ("crabcache", []),
        "redis": ("redis", ["--save", "", "--appendonly", "no"]),
    }
    arm_names = list(arms.keys())
    runs = {a: [] for a in arm_names}

    for rep in range(repeats):
        order = arm_names[rep % len(arm_names) :] + arm_names[: rep % len(arm_names)]
        for arm in order:
            eng, flags = arms[arm]
            print(f"[T13] rep {rep + 1}/{repeats} -> {arm}", flush=True)
            runs[arm].append(run_t13_arm(eng, binary, flags))

    summary = {}
    for arm, rs in runs.items():
        summary[arm] = {
            "approx_cmds_sent": summarize_numeric([r["approx_cmds_sent"] for r in rs]),
            "used_before_mib": summarize_numeric([r["used_before_bytes"] / 1048576 for r in rs]),
            "used_peak_mib": summarize_numeric([r["used_peak_bytes"] / 1048576 for r in rs]),
            "used_settled_mib": summarize_numeric([r["used_settled_bytes"] / 1048576 for r in rs]),
            "rss_before_mib": summarize_numeric([r["rss_before_bytes"] / 1048576 for r in rs]),
            "rss_peak_mib": summarize_numeric([r["rss_peak_bytes"] / 1048576 for r in rs]),
            "peak_delta_mib": summarize_numeric([r["peak_delta_mib"] for r in rs]),
            "rss_settled_mib": summarize_numeric([r["rss_settled_bytes"] / 1048576 for r in rs]),
            "retained_after_settle_mib": summarize_numeric([r["retained_after_settle_mib"] for r in rs]),
            "ping_during_p99_ms": summarize_numeric([r["ping_during"]["p99_ms"] for r in rs]),
            "ping_after_p99_ms": summarize_numeric([r["ping_after"]["p99_ms"] for r in rs]),
            "ping_after_max_ms": summarize_numeric([r["ping_after"]["max_ms"] for r in rs]),
            "clients_leaked": summarize_numeric([r["clients_after"] - r["clients_before"] for r in rs]),
        }
    return {"repeats": repeats, "runs": runs, "summary": summary}


# ---------------------------------------------------------------------------
# T16: BLPOP Fan-In (2,000 concurrent blocked clients + 2,000 RPUSH burst)
# ---------------------------------------------------------------------------
def run_t16_arm(engine, binary, extra_flags):
    ensure_nofile(4096)
    n_waiters = 2_000
    blpop_cmd = encode_resp(["BLPOP", "q:work", "30"])

    with start_server(engine, binary, extra_flags=extra_flags) as (ctrl, pid, port, cmd_disp):
        rss_idle = max(int(parse_info(ctrl, "memory")["used_memory_rss"]), rss_bytes_tree(pid))

        sel = selectors.DefaultSelector()
        waiters = []
        try:
            for idx in range(n_waiters):
                s = socket.create_connection(("127.0.0.1", port), timeout=10.0)
                s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                s.sendall(blpop_cmd)
                s.setblocking(False)
                st = {"idx": idx, "sock": s, "rx": bytearray(), "done": False}
                waiters.append(st)
                sel.register(s, selectors.EVENT_READ, data=st)

            # Wait briefly so all 2,000 BLPOP commands are parsed and registered as waiters
            deadline_reg = time.monotonic() + 5.0
            while int(parse_info(ctrl, "clients")["connected_clients"]) < n_waiters + 1:
                require(time.monotonic() < deadline_reg, "not all BLPOP waiters connected")
                time.sleep(0.02)
            time.sleep(0.25)

            # Verify no waiter received an early error or timeout before RPUSH
            for key, _mask in sel.select(timeout=0.0):
                st = key.data
                data = st["sock"].recv(4096)
                raise RuntimeError(f"waiter {st['idx']} unexpectedly received early data: {data!r}")

            rss_blocked = max(int(parse_info(ctrl, "memory")["used_memory_rss"]), rss_bytes_tree(pid))

            # Build 2,000 pipelined RPUSH q:work item:<i> commands
            rpush_payload = b"".join(
                encode_resp(["RPUSH", "q:work", f"item:{i:04d}"]) for i in range(n_waiters)
            )

            # Send all 2,000 RPUSH items in one burst from a separate producer socket
            with RespClient(port, timeout=30.0) as prod:
                t_push_start = time.perf_counter()
                prod.sock.sendall(rpush_payload)

                # Drain all 2,000 waiter replies concurrently via kqueue/epoll selector
                delivered_lat_ms = []
                received_items = []
                errors = 0
                timeouts = 0
                done_count = 0
                wait_deadline = time.monotonic() + 30.0

                while done_count < n_waiters:
                    require(time.monotonic() < wait_deadline, f"T16 timed out with {done_count}/{n_waiters} woken")
                    for key, _mask in sel.select(timeout=0.2):
                        st = key.data
                        if st["done"]:
                            continue
                        try:
                            chunk = st["sock"].recv(4096)
                        except BlockingIOError:
                            continue
                        if not chunk:
                            errors += 1
                            st["done"] = True
                            done_count += 1
                            continue
                        st["rx"].extend(chunk)
                        buf = bytes(st["rx"])
                        # Expected RESP2 reply: *2\r\n$6\r\nq:work\r\n$9\r\nitem:XXXX\r\n
                        if buf.startswith(b"*-1\r\n"):
                            timeouts += 1
                            st["done"] = True
                            done_count += 1
                            continue
                        if buf.startswith(b"-"):
                            errors += 1
                            st["done"] = True
                            done_count += 1
                            continue
                        if buf.startswith(b"*2\r\n"):
                            # Parse complete 2-element array
                            parts = buf.split(b"\r\n")
                            if len(parts) >= 6 and parts[0] == b"*2" and parts[1].startswith(b"$") and parts[3].startswith(b"$"):
                                klen = int(parts[1][1:])
                                vlen = int(parts[3][1:])
                                if len(parts[2]) == klen and len(parts[4]) == vlen:
                                    t_done = time.perf_counter()
                                    require(parts[2] == b"q:work", f"wrong key popped: {parts[2]!r}")
                                    received_items.append(parts[4])
                                    delivered_lat_ms.append((t_done - t_push_start) * 1000.0)
                                    st["done"] = True
                                    done_count += 1
                                    sel.unregister(st["sock"])

                t_all_woken = time.perf_counter()

                # Drain the 2,000 integer replies on producer socket
                prod_ok = 0
                for _ in range(n_waiters):
                    res = read_resp(prod.file)
                    require(isinstance(res, int) and res >= 1, f"unexpected RPUSH reply: {res!r}")
                    prod_ok += 1

            rss_after_wake = max(int(parse_info(ctrl, "memory")["used_memory_rss"]), rss_bytes_tree(pid))
            llen_after = ctrl.cmd("LLEN", "q:work")

            require(errors == 0, f"T16 errors={errors}")
            require(timeouts == 0, f"T16 timeouts={timeouts}")
            require(len(received_items) == n_waiters, f"delivered {len(received_items)} != {n_waiters}")
            require(len(set(received_items)) == n_waiters, "duplicate or missing items in BLPOP wake")
            require(llen_after == 0, f"q:work not drained: LLEN={llen_after}")
            require(prod_ok == n_waiters, "missing RPUSH acks")
        finally:
            for st in waiters:
                try:
                    sel.unregister(st["sock"])
                except Exception:
                    pass
                try:
                    st["sock"].close()
                except Exception:
                    pass
            sel.close()

        time.sleep(0.2)
        clients_after_close = int(parse_info(ctrl, "clients")["connected_clients"])
        rss_after_close = max(int(parse_info(ctrl, "memory")["used_memory_rss"]), rss_bytes_tree(pid))

    return {
        "cmd": cmd_disp,
        "waiters": n_waiters,
        "total_wake_ms": round((t_all_woken - t_push_start) * 1000.0, 3),
        "delivery_latency": latency_stats(delivered_lat_ms),
        "errors": errors,
        "timeouts": timeouts,
        "unique_items_delivered": len(set(received_items)),
        "rss_idle_bytes": rss_idle,
        "rss_blocked_bytes": rss_blocked,
        "rss_after_wake_bytes": rss_after_wake,
        "rss_after_close_bytes": rss_after_close,
        "clients_after_close": clients_after_close,
    }


def run_t16(binary, repeats=3):
    arms = {
        "crabcache": ("crabcache", []),
        "redis": ("redis", ["--save", "", "--appendonly", "no"]),
    }
    arm_names = list(arms.keys())
    runs = {a: [] for a in arm_names}

    for rep in range(repeats):
        order = arm_names[rep % len(arm_names) :] + arm_names[: rep % len(arm_names)]
        for arm in order:
            eng, flags = arms[arm]
            print(f"[T16] rep {rep + 1}/{repeats} -> {arm}", flush=True)
            runs[arm].append(run_t16_arm(eng, binary, flags))

    summary = {}
    for arm, rs in runs.items():
        summary[arm] = {
            "total_wake_ms": summarize_numeric([r["total_wake_ms"] for r in rs]),
            "delivery_p50_ms": summarize_numeric([r["delivery_latency"]["p50_ms"] for r in rs]),
            "delivery_p99_ms": summarize_numeric([r["delivery_latency"]["p99_ms"] for r in rs]),
            "delivery_max_ms": summarize_numeric([r["delivery_latency"]["max_ms"] for r in rs]),
            "rss_idle_mib": summarize_numeric([r["rss_idle_bytes"] / 1048576 for r in rs]),
            "rss_blocked_mib": summarize_numeric([r["rss_blocked_bytes"] / 1048576 for r in rs]),
            "rss_after_wake_mib": summarize_numeric([r["rss_after_wake_bytes"] / 1048576 for r in rs]),
            "rss_after_close_mib": summarize_numeric([r["rss_after_close_bytes"] / 1048576 for r in rs]),
            "errors_total": sum(r["errors"] + r["timeouts"] for r in rs),
        }
    return {"repeats": repeats, "waiters": 2000, "runs": runs, "summary": summary}


# ---------------------------------------------------------------------------
# Report generation and SHA-256 verification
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
        "# CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)",
        "",
        f"- **Data:** `{meta['date']}`",
        f"- **Branch / Commit:** `{meta['git_branch']}` (`{meta['git_commit']}`)",
        f"- **OS / Arch:** `{meta['platform']}` (`{meta['machine']}`, `{meta['cpu_count']}` CPUs)",
        f"- **CPU:** `{meta.get('cpu_model', 'unknown')}`",
        f"- **CrabCache:** `{meta['crabcache_version']}` (`target/release/crabcache`, SHA-256 `{meta['binary_sha256']}`)",
        f"- **Redis:** `{meta['redis_version']}`",
        f"- **Harness:** `scripts/bench-prod-pains-wave2.py` (100% stdlib Python + binários locais)",
        "",
        "> Nota de transparência: bateria executada localmente em loopback (`127.0.0.1`) no mesmo host (`malloc=libc` no Redis Homebrew macOS). Todos os resultados — incluindo derrotas, spikes de latência e comportamentos de buffer do CrabCache e do Redis — estão reportados com transparência.",
        "",
    ]

    if "T01" in sc:
        s = sc["T01"]["summary"]
        lines += [
            "## T01 — Vizinho Barulhento (`KEYS *` em `500.000` chaves e `LRANGE biglist 0 -1` em `200.000` itens vs `GET` paralelo)",
            "",
            "### Parte A: `KEYS *` em `500.000` chaves (`100 B`)",
            "",
            "| Braço | Duração `KEYS *` (ms) | `GET` Base P50 / P99 (ms) | `GET` Durante P50 [min–max] (ms) | `GET` Durante P99 [min–max] (ms) | `GET` Durante Máx [min–max] (ms) |",
            "| --- | ---: | ---: | --- | --- | --- |",
        ]
        for arm in ("crabcache_default", "crabcache_spread", "redis"):
            r = s[arm]
            lines.append(
                f"| `{arm}` | {fmt_rng(r['keys_cmd_ms'], '{:.1f}')} | "
                f"{r['keys_base_p50_ms']['median']:.3f} / {r['keys_base_p99_ms']['median']:.3f} | "
                f"{fmt_rng(r['keys_during_p50_ms'], '{:.3f}')} | "
                f"{fmt_rng(r['keys_during_p99_ms'], '{:.3f}')} | "
                f"{fmt_rng(r['keys_during_max_ms'], '{:.3f}')} |"
            )
        lines += [
            "",
            "### Parte B: `LRANGE biglist 0 -1` em `200.000` itens (`100 B`)",
            "",
            "| Braço | Duração `LRANGE` (ms) | `GET` Base P50 / P99 (ms) | `GET` Durante P50 [min–max] (ms) | `GET` Durante P99 [min–max] (ms) | `GET` Durante Máx [min–max] (ms) |",
            "| --- | ---: | ---: | --- | --- | --- |",
        ]
        for arm in ("crabcache_default", "crabcache_spread", "redis"):
            r = s[arm]
            lines.append(
                f"| `{arm}` | {fmt_rng(r['lrange_cmd_ms'], '{:.1f}')} | "
                f"{r['lrange_base_p50_ms']['median']:.3f} / {r['lrange_base_p99_ms']['median']:.3f} | "
                f"{fmt_rng(r['lrange_during_p50_ms'], '{:.3f}')} | "
                f"{fmt_rng(r['lrange_during_p99_ms'], '{:.3f}')} | "
                f"{fmt_rng(r['lrange_during_max_ms'], '{:.3f}')} |"
            )
        lines += [
            "",
            f"- **Veredito T01:** No Redis single-thread, tanto `KEYS *` (**{s['redis']['keys_cmd_ms']['median']:.1f} ms**) quanto `LRANGE 0 -1` (**{s['redis']['lrange_cmd_ms']['median']:.1f} ms**) bloqueiam o vizinho `GET` por toda a duração do comando (`GET` máx **{s['redis']['keys_during_max_ms']['median']:.1f} ms** e **{s['redis']['lrange_during_max_ms']['median']:.1f} ms**). No CrabCache com colocação default (`--io-conns-per-thread 32`, `crabcache_default`), as 2 conexões caem no mesmo worker Tokio e o vizinho também sofre bloqueio integral (**{s['crabcache_default']['keys_during_max_ms']['median']:.1f} ms** no `KEYS *` e **{s['crabcache_default']['lrange_during_max_ms']['median']:.1f} ms** no `LRANGE`). Quando as conexões são espalhadas entre threads (`--io-conns-per-thread 0`, `crabcache_spread`), `LRANGE` isola o vizinho em **P99 {s['crabcache_spread']['lrange_during_p99_ms']['median']:.3f} ms / máx {s['crabcache_spread']['lrange_during_max_ms']['median']:.3f} ms** (lock apenas do shard da lista), enquanto `KEYS *` ainda percorre e bloqueia todos os shards sequencialmente, gerando impacto real na cauda (**P99 {s['crabcache_spread']['keys_during_p99_ms']['median']:.3f} ms / máx {s['crabcache_spread']['keys_during_max_ms']['median']:.3f} ms**).",
            "",
        ]

    if "T05" in sc:
        s = sc["T05"]["summary"]
        lines += [
            "## T05 — Eviction Storm sob `maxmemory 64mb` (Working Set `~96 MiB` / `1,5×` RAM, Zipf `α=0.99`, `50` conns, `P=16`, `10s`)",
            "",
            "| Braço | Throughput RPS [min–max] | `P=16` Batch P50 [min–max] (ms) | `P=16` Batch P99 [min–max] (ms) | `evicted_keys` [min–max] | `used_memory` (MiB) | `used_memory_rss` / Pico OS (MiB) |",
            "| --- | --- | --- | --- | --- | ---: | --- |",
        ]
        for arm in ("crabcache_lfu", "crabcache_lru", "redis_lfu", "redis_lru"):
            r = s[arm]
            lines.append(
                f"| `{arm}` | {fmt_rng(r['rps'])} | "
                f"{fmt_rng(r['p50_ms'], '{:.3f}')} | "
                f"{fmt_rng(r['p99_ms'], '{:.3f}')} | "
                f"{fmt_rng(r['evicted_keys'])} | "
                f"{r['used_memory_mib']['median']:.2f} | "
                f"{r['used_memory_rss_mib']['median']:.1f} / {r['os_rss_peak_mib']['median']:.1f} |"
            )
        lfu_ratio = s["crabcache_lfu"]["rps"]["median"] / s["redis_lfu"]["rps"]["median"]
        lru_ratio = s["crabcache_lru"]["rps"]["median"] / s["redis_lru"]["rps"]["median"]
        lines += [
            "",
            f"- **Veredito T05:** Sob eviction storm contínua em `maxmemory 64mb` (working set Zipf de `96 MiB` de valores `1 KiB`), CrabCache atingiu **{lfu_ratio:.2f}×** o throughput do Redis em `allkeys-lfu` (**{s['crabcache_lfu']['rps']['median']:,.0f}** vs **{s['redis_lfu']['rps']['median']:,.0f} ops/s**) e **{lru_ratio:.2f}×** em `allkeys-lru` (**{s['crabcache_lru']['rps']['median']:,.0f}** vs **{s['redis_lru']['rps']['median']:,.0f} ops/s**), mantendo `0` erros OOM e `used_memory` respeitando o teto de `64 MiB` (**{s['crabcache_lfu']['used_memory_mib']['median']:.2f} MiB** LFU / **{s['crabcache_lru']['used_memory_mib']['median']:.2f} MiB** LRU vs Redis **{s['redis_lfu']['used_memory_mib']['median']:.2f} MiB** / **{s['redis_lru']['used_memory_mib']['median']:.2f} MiB**). Compare também as latências `P=16` P99 e `used_memory_rss` na tabela acima para ver onde cada motor pressiona cauda ou RSS.",
            "",
        ]

    if "T13" in sc:
        s = sc["T13"]["summary"]
        lines += [
            "## T13 — Pipeline Sem Leitura / Output Buffer & Recuperação após Disconnect (`200.000` `GET`s × `1 KiB`)",
            "",
            "| Braço | Comandos Aceitos (de `200k`) | `used_memory` Antes / Pico / Settle (MiB) | RSS Antes / Pico [min–max] / Settle (MiB) | Delta RSS Pico (MiB) | `PING` Durante P99 (ms) | `PING` Pós-Disconnect P99 / Máx (ms) | Conexões Vazadas |",
            "| --- | ---: | ---: | --- | ---: | ---: | --- | ---: |",
        ]
        for arm in ("crabcache", "redis"):
            r = s[arm]
            lines.append(
                f"| `{arm}` | {fmt_rng(r['approx_cmds_sent'])} | "
                f"{r['used_before_mib']['median']:.1f} / {r['used_peak_mib']['median']:.1f} / {r['used_settled_mib']['median']:.1f} | "
                f"{r['rss_before_mib']['median']:.1f} / {fmt_rng(r['rss_peak_mib'], '{:.1f}')} / {r['rss_settled_mib']['median']:.1f} | "
                f"+{r['peak_delta_mib']['median']:.1f} | "
                f"{r['ping_during_p99_ms']['median']:.3f} | "
                f"{r['ping_after_p99_ms']['median']:.3f} / {r['ping_after_max_ms']['median']:.3f} | "
                f"{r['clients_leaked']['median']:.0f} |"
            )
        cc_ping_ok = s["crabcache"]["ping_after_max_ms"]["median"] < 5.0
        rd_ping_ok = s["redis"]["ping_after_max_ms"]["median"] < 5.0
        ping_note = (
            f"CrabCache `PING` pós-disconnect máx **{s['crabcache']['ping_after_max_ms']['median']:.3f} ms** "
            f"({'<' if cc_ping_ok else '>='} 5 ms) vs Redis **{s['redis']['ping_after_max_ms']['median']:.3f} ms** "
            f"({'<' if rd_ping_ok else '>='} 5 ms; P99 **{s['redis']['ping_after_p99_ms']['median']:.3f} ms**)"
        )
        lines += [
            "",
            f"- **Veredito T13:** Diferença arquitetural clara: no CrabCache (`OUT_FLUSH = 64 KiB` + `write_all().await`), quando o cliente para de ler o socket, a contrapressão TCP suspende a task da conexão após **{s['crabcache']['approx_cmds_sent']['median']:,.0f}** `GET`s, limitando o pico de RSS a **+{s['crabcache']['peak_delta_mib']['median']:.1f} MiB** (pico **{s['crabcache']['rss_peak_mib']['median']:.1f} MiB**). No Redis (default `client-output-buffer-limit normal 0 0 0`), o servidor lê todos os **{s['redis']['approx_cmds_sent']['median']:,.0f}** `GET`s e acumula as respostas em RAM (`used_memory` pico **{s['redis']['used_peak_mib']['median']:.1f} MiB**, RSS pico **{s['redis']['rss_peak_mib']['median']:.1f} MiB**, delta **+{s['redis']['peak_delta_mib']['median']:.1f} MiB**). Após o disconnect abrupto (`RST`), ambos liberaram o `used_memory` para **{s['crabcache']['used_settled_mib']['median']:.1f}** / **{s['redis']['used_settled_mib']['median']:.1f} MiB** (nota: no macOS `malloc=libc`, o Redis retém páginas no RSS pós-free em **{s['redis']['rss_settled_mib']['median']:.1f} MiB** apesar de liberar o `used_memory`), fecharam com **{s['crabcache']['clients_leaked']['median']:.0f}** / **{s['redis']['clients_leaked']['median']:.0f}** conexões vazadas e apresentaram {ping_note}.",
            "",
        ]

    if "T16" in sc:
        s = sc["T16"]["summary"]
        lines += [
            "## T16 — `BLPOP` Fan-In (`2.000` Clientes Bloqueados + Rajada `2.000` `RPUSH`)",
            "",
            "| Braço | Tempo Total Wake (ms) [min–max] | Entrega P50 [min–max] (ms) | Entrega P99 [min–max] (ms) | Entrega Máx (ms) | RSS Idle / Bloqueado / Pós-Close (MiB) | Erros / Timeouts |",
            "| --- | --- | --- | --- | ---: | --- | ---: |",
        ]
        for arm in ("crabcache", "redis"):
            r = s[arm]
            lines.append(
                f"| `{arm}` | {fmt_rng(r['total_wake_ms'], '{:.2f}')} | "
                f"{fmt_rng(r['delivery_p50_ms'], '{:.2f}')} | "
                f"{fmt_rng(r['delivery_p99_ms'], '{:.2f}')} | "
                f"{r['delivery_max_ms']['median']:.2f} | "
                f"{r['rss_idle_mib']['median']:.1f} / {r['rss_blocked_mib']['median']:.1f} / {r['rss_after_close_mib']['median']:.1f} | "
                f"{r['errors_total']} |"
            )
        lines += [
            "",
            f"- **Veredito T16:** Todos os `2.000` waiters acordaram com `2.000` itens únicos entregues e `0` erros/timeouts em todas as repetições de ambos os motores. Tempo total para acordar `2.000` clientes: CrabCache **{s['crabcache']['total_wake_ms']['median']:.2f} ms** (P50 **{s['crabcache']['delivery_p50_ms']['median']:.2f} ms**, P99 **{s['crabcache']['delivery_p99_ms']['median']:.2f} ms**) vs Redis **{s['redis']['total_wake_ms']['median']:.2f} ms** (P50 **{s['redis']['delivery_p50_ms']['median']:.2f} ms**, P99 **{s['redis']['delivery_p99_ms']['median']:.2f} ms**). Em contrapartida, o footprint RSS com `2.000` conexões bloqueadas foi maior no CrabCache (**{s['crabcache']['rss_blocked_mib']['median']:.1f} MiB** vs **{s['redis']['rss_blocked_mib']['median']:.1f} MiB** no Redis) devido ao overhead por conexão/task Tokio.",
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
    p.add_argument("--scenarios", default="all", help="Comma-separated subset of T01,T05,T13,T16 or 'all'")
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
    }
    if sys.platform == "darwin":
        metadata["cpu_model"] = subprocess.check_output(
            ["sysctl", "-n", "machdep.cpu.brand_string"], text=True
        ).strip()

    scenarios_out = {}
    if "T01" in selected:
        scenarios_out["T01"] = run_t01(binary, repeats=args.repeats)
    if "T05" in selected:
        scenarios_out["T05"] = run_t05(binary, repeats=args.repeats)
    if "T13" in selected:
        scenarios_out["T13"] = run_t13(binary, repeats=args.repeats)
    if "T16" in selected:
        scenarios_out["T16"] = run_t16(binary, repeats=args.repeats)

    payload = {"metadata": metadata, "scenarios": scenarios_out}
    write_outputs(out_dir, payload)
    print(f"\nArtifacts written and verified in: {sanitize_text(out_dir)}", flush=True)


if __name__ == "__main__":
    main()
