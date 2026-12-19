#!/usr/bin/env python3
"""T6: snapshot size and recovery time, CrabCache vs Redis, 150k keys x 512 B.
Data kinds: 'p' = b"p"*512 (what scripts/bench-prod-pains.py T21 uses), 'rand' = os.urandom(512).
Usage: repro.py <crabcache-binary> [reps]"""
import json, os, shutil, socket, statistics, subprocess, sys, tempfile, time

CRAB = sys.argv[1]
REPS = int(sys.argv[2]) if len(sys.argv) > 2 else 3
N, SIZE = 150_000, 512


def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p


class Resp:
    def __init__(self, port):
        self.s = socket.create_connection(("127.0.0.1", port), timeout=30)
        self.f = self.s.makefile("rb")

    def send(self, *args):
        out = [b"*%d\r\n" % len(args)]
        for a in args:
            a = a if isinstance(a, bytes) else str(a).encode()
            out.append(b"$%d\r\n%s\r\n" % (len(a), a))
        return b"".join(out)

    def read(self):
        line = self.f.readline()
        t, rest = line[:1], line[1:-2]
        if t in b"+-:":
            return rest
        if t == b"$":
            n = int(rest)
            if n < 0:
                return None
            d = self.f.read(n + 2)
            return d[:-2]
        raise RuntimeError(line)

    def cmd(self, *args):
        self.s.sendall(self.send(*args)); return self.read()

    def pipeline(self, cmds):
        self.s.sendall(b"".join(self.send(*c) for c in cmds))
        return [self.read() for _ in cmds]


def start(kind, d, port, extra):
    if kind == "crab":
        argv = [CRAB, "--bind", "127.0.0.1", "--port", str(port), "--dir", d] + extra
    else:
        argv = ["redis-server", "--bind", "127.0.0.1", "--port", str(port), "--dir", d, "--daemonize", "no"] + extra
    p = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return p


def wait_ready(port, p, timeout=60):
    t0 = time.perf_counter()
    while time.perf_counter() - t0 < timeout:
        if p.poll() is not None:
            raise RuntimeError("server exited")
        try:
            c = Resp(port)
            return c
        except OSError:
            time.sleep(0.001)
    raise RuntimeError("timeout")


def recovery_ms(kind, d, extra):
    port = free_port()
    t0 = time.perf_counter()
    p = start(kind, d, port, extra)
    try:
        c = wait_ready(port, p)
        while True:
            r = c.cmd("DBSIZE")
            if not r.startswith(b"LOADING") and int(r) == N:
                return (time.perf_counter() - t0) * 1000.0
            time.sleep(0.0005)
    finally:
        p.kill(); p.wait()


def fill(c, data):
    batch = []
    for i in range(1, N + 1):
        batch.append(("SET", f"key:{i}", data() if callable(data) else data))
        if len(batch) >= 512:
            assert all(r == b"OK" for r in c.pipeline(batch)); batch.clear()
    if batch:
        c.pipeline(batch)
    assert int(c.cmd("DBSIZE")) == N


def sizes(d):
    return {f: os.path.getsize(os.path.join(d, f)) for f in sorted(os.listdir(d)) if os.path.isfile(os.path.join(d, f))}


def run_snapshot(kind, datakind):
    d = tempfile.mkdtemp(prefix=f"t6-{kind}-")
    port = free_port()
    extra = ["--save", "3600 1"] if kind == "crab" else ["--save", "3600 1", "--appendonly", "no"]
    p = start(kind, d, port, extra)
    try:
        c = wait_ready(port, p)
        data = b"p" * SIZE if datakind == "p" else (lambda: os.urandom(SIZE))
        fill(c, data)
        t = time.perf_counter(); r = c.cmd("SAVE"); save_ms = (time.perf_counter() - t) * 1000
        assert r == b"OK", r
    finally:
        p.kill(); p.wait()
    sz = sizes(d)
    snap = sz.get("dump.crab" if kind == "crab" else "dump.rdb")
    rec = [recovery_ms(kind, d, extra) for _ in range(REPS)]
    shutil.rmtree(d, ignore_errors=True)
    return {"engine": kind, "data": datakind, "snapshot_bytes": snap, "snapshot_MiB": round(snap / 1048576, 2),
            "bytes_per_key": round(snap / N, 1), "save_ms": round(save_ms, 1), "recovery_ms_runs": [round(x, 1) for x in rec],
            "recovery_ms_median": round(statistics.median(rec), 1)}


def run_wal(kind, datakind):
    """Recovery from the write-ahead log only (no snapshot)."""
    d = tempfile.mkdtemp(prefix=f"t6w-{kind}-")
    port = free_port()
    extra = ["--appendonly", "true", "--appendfsync", "everysec"] if kind == "crab" else ["--appendonly", "yes", "--appendfsync", "everysec", "--save", ""]
    p = start(kind, d, port, extra)
    try:
        c = wait_ready(port, p)
        data = b"p" * SIZE if datakind == "p" else (lambda: os.urandom(SIZE))
        fill(c, data)
        time.sleep(1.5)
    finally:
        p.kill(); p.wait()
    sz = sizes(d)
    if kind == "redis":
        sz = {os.path.join("appendonlydir", f): os.path.getsize(os.path.join(d, "appendonlydir", f)) for f in os.listdir(os.path.join(d, "appendonlydir"))}
    total = sum(sz.values())
    rec = [recovery_ms(kind, d, extra) for _ in range(REPS)]
    shutil.rmtree(d, ignore_errors=True)
    return {"engine": kind, "data": datakind, "log_bytes": total, "log_MiB": round(total / 1048576, 2),
            "recovery_ms_runs": [round(x, 1) for x in rec], "recovery_ms_median": round(statistics.median(rec), 1)}


if __name__ == "__main__":
    out = {"keys": N, "value_bytes": SIZE, "reps": REPS, "snapshot": [], "log_only": []}
    for dk in ("p", "rand"):
        for kind in ("crab", "redis"):
            r = run_snapshot(kind, dk); out["snapshot"].append(r); print(json.dumps(r), flush=True)
    for dk in ("p", "rand"):
        for kind in ("crab", "redis"):
            r = run_wal(kind, dk); out["log_only"].append(r); print(json.dumps(r), flush=True)
    print(json.dumps(out))
