#!/usr/bin/env python3
"""T6a: before/after for the CRC-32C change. Alternates the two binaries (A B A B ...) so drift hits both.
Usage: t6a_bench.py <before-binary> <after-binary> [reps]
 1. recovery of the state T21 leaves behind (150k keys, snapshot + 480k-SET WAL tail), time to DBSIZE=150000
 2. SET throughput, redis-benchmark, 512 B values, appendonly with appendfsync everysec (-P 16) and always (-P 1)
"""
import json, os, shutil, statistics, subprocess, sys, tempfile, time, random, socket

BEFORE, AFTER = sys.argv[1], sys.argv[2]
REPS = int(sys.argv[3]) if len(sys.argv) > 3 else 5
sys.argv = [sys.argv[0], BEFORE, "1"]
import importlib.util
spec = importlib.util.spec_from_file_location("r1", os.path.join(os.path.dirname(os.path.abspath(__file__)), "repro.py"))
r1 = importlib.util.module_from_spec(spec); spec.loader.exec_module(r1)
N = r1.N
payload = b"p" * 512
EXTRA = ["--appendonly", "true", "--appendfsync", "everysec", "--aof-compact-on-save", "true", "--save", "3600 1"]


def build_state(binary, d):
    r1.CRAB = binary
    port = r1.free_port()
    p = r1.start("crab", d, port, EXTRA)
    try:
        c = r1.wait_ready(port, p)
        r1.fill(c, payload)
        assert c.cmd("SAVE") == b"OK"
        rnd = random.Random(7); batch = []
        for _ in range(480_000):
            batch.append(("SET", f"key:{rnd.randint(1, N)}", payload))
            if len(batch) >= 512:
                c.pipeline(batch); batch.clear()
        time.sleep(1.5)
    finally:
        p.kill(); p.wait()


def recovery(binary, state):
    r1.CRAB = binary
    d = tempfile.mkdtemp(prefix="t6a-rec-")
    shutil.rmtree(d); shutil.copytree(state, d)
    try:
        return r1.recovery_ms("crab", d, EXTRA)
    finally:
        shutil.rmtree(d, ignore_errors=True)


def set_throughput(binary, fsync, pipeline, requests):
    d = tempfile.mkdtemp(prefix="t6a-set-")
    port = r1.free_port()
    p = r1.start("crab", d, port, ["--appendonly", "true", "--appendfsync", fsync])
    try:
        r1.wait_ready(port, p)
        out = subprocess.run(["redis-benchmark", "-p", str(port), "-t", "set", "-n", str(requests), "-c", "50", "-P", str(pipeline),
                              "-d", "512", "-r", "150000", "--csv", "-q"], capture_output=True, text=True, timeout=900).stdout
        # "SET","123456.78","0.40",... : the second field is requests per second
        for line in out.splitlines():
            if line.startswith('"SET'):
                return float(line.split(",")[1].strip('"'))
        raise RuntimeError(out)
    finally:
        p.kill(); p.wait(); shutil.rmtree(d, ignore_errors=True)


def summarize(xs):
    return {"runs": [round(x, 1) for x in xs], "median": round(statistics.median(xs), 1)}


if __name__ == "__main__":
    only_always = os.environ.get("T6A_ONLY") == "always"
    state = tempfile.mkdtemp(prefix="t6a-state-")
    shutil.rmtree(state)
    os.makedirs(state)
    res = {"reps": REPS, "before": os.path.basename(BEFORE), "after": os.path.basename(AFTER)}
    rec = {"before": [], "after": []}
    if not only_always:
        build_state(BEFORE, state)
    for i in range(0 if only_always else REPS):
        for name, b in (("before", BEFORE), ("after", AFTER)) if i % 2 == 0 else (("after", AFTER), ("before", BEFORE)):
            rec[name].append(recovery(b, state)); print("recovery", name, round(rec[name][-1], 1), flush=True)
    if not only_always:
        res["recovery_ms"] = {k: summarize(v) for k, v in rec.items()}
    scen = (("set_always_P1", "always", 1, int(os.environ.get("T6A_ALWAYS_N", "4000"))),) if only_always else (("set_everysec_P16", "everysec", 16, 1_000_000),)
    for label, fsync, pipe, n in scen:
        thr = {"before": [], "after": []}
        for i in range(REPS):
            for name, b in (("before", BEFORE), ("after", AFTER)) if i % 2 == 0 else (("after", AFTER), ("before", BEFORE)):
                thr[name].append(set_throughput(b, fsync, pipe, n)); print(label, name, round(thr[name][-1]), flush=True)
        res[label + "_ops_s"] = {k: summarize(v) for k, v in thr.items()}
    shutil.rmtree(state, ignore_errors=True)
    print(json.dumps(res))
