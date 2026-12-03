#!/usr/bin/env python3
"""Head-to-head LUA_EVALSHA_P16 benchmark: CrabCache vs local Redis.

Uses 3 alternating repeats, 50 connections, pipeline 16, 50k keyspace, 100k ops
(matching docs/validation/2026-12-03-full-parity/benchmark-vs-redis.json).
"""
import argparse
import contextlib
import csv
import json
import os
from pathlib import Path
import socket
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]

DEFAULT_SCRIPT = (
    "local c = redis.call('INCR', KEYS[1]); "
    "if c == 1 then redis.call('EXPIRE', KEYS[1], 60) end; "
    "return c"
)


def encode(args):
    parts = [a if isinstance(a, bytes) else str(a).encode() for a in args]
    return b"*%d\r\n" % len(parts) + b"".join(
        b"$%d\r\n" % len(p) + p + b"\r\n" for p in parts
    )


def read_resp(stream):
    line = stream.readline()
    if not line.endswith(b"\r\n"):
        raise RuntimeError(f"truncated RESP header: {line!r}")
    kind, body = line[:1], line[1:-2]
    if kind == b"-":
        raise RuntimeError(f"server error: {body!r}")
    if kind == b"+":
        return body
    if kind == b":":
        return int(body)
    if kind == b"$":
        n = int(body)
        if n == -1:
            return None
        val = stream.read(n)
        if len(val) != n or stream.read(2) != b"\r\n":
            raise RuntimeError("truncated RESP bulk")
        return val
    if kind == b"*":
        n = int(body)
        return [read_resp(stream) for _ in range(n)]
    raise RuntimeError(f"unsupported RESP: {line!r}")


class Client:
    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=10)
        self.file = self.sock.makefile("rb")

    def close(self):
        self.file.close()
        self.sock.close()

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()

    def cmd(self, *args):
        self.sock.sendall(encode(args))
        return read_resp(self.file)


@contextlib.contextmanager
def start_server(name, binary):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]

    if name == "redis":
        cmd = [
            "redis-server",
            "--bind",
            "127.0.0.1",
            "--port",
            str(port),
            "--save",
            "",
            "--appendonly",
            "no",
        ]
    else:
        cmd = [str(binary), "--bind", "127.0.0.1", "--port", str(port)]

    env = {k: v for k, v in os.environ.items() if not k.startswith("CRABCACHE_")}
    proc = subprocess.Popen(
        cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env
    )
    try:
        deadline = time.monotonic() + 10
        while True:
            if proc.poll() is not None:
                raise RuntimeError(f"{name} exited prematurely ({proc.returncode})")
            try:
                c = Client(port)
                break
            except OSError:
                if time.monotonic() >= deadline:
                    raise RuntimeError(f"{name} timed out waiting to listen")
                time.sleep(0.05)
        with c:
            if c.cmd("PING") != b"PONG":
                raise RuntimeError(f"{name} PING failed")
            yield c, port
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def run_evalsha_bench(port, sha, clients, pipeline, keyspace, ops, script_args):
    cmd = [
        "redis-benchmark",
        "-h",
        "127.0.0.1",
        "-p",
        str(port),
        "--csv",
        "-c",
        str(clients),
        "-P",
        str(pipeline),
        "-r",
        str(keyspace),
        "-n",
        str(ops),
        "EVALSHA",
        sha,
        "1",
        "lua:__rand_int__",
        *script_args,
    ]
    out = subprocess.check_output(cmd, text=True, stderr=subprocess.STDOUT)
    rows = list(csv.DictReader(out.splitlines()))
    if not rows:
        raise RuntimeError(f"empty redis-benchmark csv output: {out!r}")
    row = rows[-1]
    return {
        "rps": float(row["rps"]),
        "p50_ms": float(row["p50_latency_ms"]),
        "p99_ms": float(row["p99_latency_ms"]),
    }


def summarize(samples):
    rps = [s["rps"] for s in samples]
    p50 = [s["p50_ms"] for s in samples]
    p99 = [s["p99_ms"] for s in samples]
    return {
        "rps_median": statistics.median(rps),
        "rps_min": min(rps),
        "rps_max": max(rps),
        "rps_samples": rps,
        "p50_median": statistics.median(p50),
        "p50_samples": p50,
        "p99_median": statistics.median(p99),
        "p99_samples": p99,
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin", default=str(ROOT / "target/release/crabcache"))
    p.add_argument("--repeats", type=int, default=3)
    p.add_argument("--clients", type=int, default=50)
    p.add_argument("--pipeline", type=int, default=16)
    p.add_argument("--keyspace", type=int, default=50000)
    p.add_argument("--ops", type=int, default=100000)
    p.add_argument("--script", default=DEFAULT_SCRIPT)
    p.add_argument("--arg", action="append", default=[])
    p.add_argument("--crabcache-only", action="store_true")
    args = p.parse_args()

    binary = Path(args.bin).resolve()
    if not binary.exists():
        sys.exit(f"missing binary: {binary}")

    results = {"crabcache": [], "redis": []}
    for rep in range(args.repeats):
        if args.crabcache_only:
            order = ["crabcache"]
        else:
            order = ["crabcache", "redis"] if rep % 2 == 0 else ["redis", "crabcache"]
        for target in order:
            with start_server(target, binary) as (client, port):
                sha = client.cmd("SCRIPT", "LOAD", args.script).decode()
                # Warmup a few calls across keys before measurement.
                for i in range(100):
                    client.cmd("EVALSHA", sha, "1", f"warmup:{i}", *args.arg)
                sample = run_evalsha_bench(
                    port,
                    sha,
                    args.clients,
                    args.pipeline,
                    args.keyspace,
                    args.ops,
                    args.arg,
                )
                results[target].append(sample)
                print(
                    f"[repeat {rep + 1}/{args.repeats}] {target:9s} "
                    f"rps={sample['rps']:,.0f} p50={sample['p50_ms']:.2f}ms p99={sample['p99_ms']:.2f}ms",
                    flush=True,
                )

    summary = {"config": vars(args), "crabcache": summarize(results["crabcache"])}
    if not args.crabcache_only:
        summary["redis"] = summarize(results["redis"])
        summary["speedup_vs_redis"] = (
            summary["crabcache"]["rps_median"] / summary["redis"]["rps_median"]
        )
    print("\n=== SUMMARY ===")
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
