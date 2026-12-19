#!/usr/bin/env python3
"""T6: where the T21 recovery time goes. Builds the state T21 ends with (a snapshot, then a long WAL tail)
and times recovery with and without the tail. Same tail on Redis (auto AOF rewrite disabled) for comparison.
Usage: repro2.py <crabcache-binary> [tail_sets] [reps]"""
import json, os, shutil, statistics, sys, tempfile, time, random
sys.argv_saved = list(sys.argv)
sys.argv = [sys.argv[0], sys.argv[1], sys.argv[3] if len(sys.argv) > 3 else "3"]
import importlib.util
spec = importlib.util.spec_from_file_location("r1", os.path.join(os.path.dirname(os.path.abspath(__file__)), "repro.py"))
r1 = importlib.util.module_from_spec(spec); spec.loader.exec_module(r1)
TAIL = int(sys.argv_saved[2]) if len(sys.argv_saved) > 2 else 480_000
REPS = r1.REPS
N, SIZE = r1.N, r1.SIZE
payload = b"p" * SIZE


def dirbytes(d):
    t = 0
    for root, _, fs in os.walk(d):
        for f in fs:
            t += os.path.getsize(os.path.join(root, f))
    return t


def tail_writes(c):
    rnd = random.Random(7)
    batch = []
    for _ in range(TAIL):
        batch.append(("SET", f"key:{rnd.randint(1, N)}", payload))
        if len(batch) >= 512:
            c.pipeline(batch); batch.clear()
    if batch:
        c.pipeline(batch)


def scenario(kind):
    d = tempfile.mkdtemp(prefix=f"t6b-{kind}-")
    port = r1.free_port()
    if kind == "crab":
        extra = ["--appendonly", "true", "--appendfsync", "everysec", "--aof-compact-on-save", "true", "--save", "3600 1"]
    else:
        extra = ["--appendonly", "yes", "--appendfsync", "everysec", "--save", "", "--auto-aof-rewrite-percentage", "0"]
    p = r1.start(kind, d, port, extra)
    try:
        c = r1.wait_ready(port, p)
        r1.fill(c, payload)
        if kind == "crab":
            assert c.cmd("SAVE") == b"OK"      # snapshot, WAL compacted
        else:
            assert c.cmd("BGREWRITEAOF").startswith(b"Background")  # base RDB + empty incr
            time.sleep(1.0)
        tail_writes(c)
        time.sleep(1.5)
    finally:
        p.kill(); p.wait()
    total = dirbytes(d)
    full = [r1.recovery_ms(kind, d, extra) for _ in range(REPS)]
    res = {"engine": kind, "tail_sets": TAIL, "dir_MiB": round(total / 1048576, 2),
           "full_recovery_ms_runs": [round(x, 1) for x in full], "full_recovery_ms_median": round(statistics.median(full), 1)}
    if kind == "crab":
        wal = os.path.join(d, "appendonly.wal")
        res["wal_MiB"] = round(os.path.getsize(wal) / 1048576, 2)
        shutil.move(wal, wal + ".moved")
        extra_snap = ["--save", "3600 1"]
        # snapshot only: DBSIZE is N because the tail rewrites existing keys
        snap = [r1.recovery_ms(kind, d, ["--save", "3600 1"]) for _ in range(REPS)]
        res["snapshot_only_recovery_ms_median"] = round(statistics.median(snap), 1)
        res["snapshot_only_recovery_ms_runs"] = [round(x, 1) for x in snap]
    shutil.rmtree(d, ignore_errors=True)
    return res


if __name__ == "__main__":
    for kind in ("crab", "redis"):
        print(json.dumps(scenario(kind)), flush=True)
