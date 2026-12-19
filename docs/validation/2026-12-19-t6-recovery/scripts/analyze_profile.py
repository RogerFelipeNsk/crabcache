#!/usr/bin/env python3
"""Aggregate a samply profile (saved with --unstable-presymbolicate) by function: self and inclusive samples."""
import bisect, collections, gzip, json, sys
prof_path, syms_path = sys.argv[1], sys.argv[2]
thread_name = sys.argv[3] if len(sys.argv) > 3 else "crabcache"
folded_out = sys.argv[4] if len(sys.argv) > 4 else None
p = json.load(gzip.open(prof_path)); s = json.load(open(syms_path))
st = s["string_table"]
tables = {}
for d in s["data"]:
    syms = sorted((e["rva"], e["size"], e["symbol"]) for e in d["symbol_table"])
    tables[d["debug_name"]] = (syms, [x[0] for x in syms])
libs = p["libs"]
t = next(t for t in p["threads"] if t["name"] == thread_name)
ft, stt, smp = t["frameTable"], t["stackTable"], t["samples"]
res_lib = {}
for i, r in enumerate(t["resourceTable"]["lib"]):
    res_lib[i] = libs[r]["debugName"] if r is not None else None
func_res = t["funcTable"]["resource"]
def name_of(frame):
    addr = ft["address"][frame]
    func = ft["func"][frame]
    lib = res_lib.get(func_res[func])
    if lib in tables and addr is not None and addr >= 0:
        syms, keys = tables[lib]
        i = bisect.bisect_right(keys, addr) - 1
        if i >= 0 and addr < syms[i][0] + max(syms[i][1], 1):
            return st[syms[i][2]]
    return t["stringArray"][t["funcTable"]["name"][func]]
cache = {}
def nm(frame):
    if frame not in cache:
        cache[frame] = name_of(frame)
    return cache[frame]
self_c, incl_c = collections.Counter(), collections.Counter()
folded = collections.Counter()
total = 0
for stack in smp["stack"]:
    if stack is None:
        continue
    total += 1
    chain = []
    s0 = stack
    while s0 is not None:
        chain.append(nm(stt["frame"][s0]))
        s0 = stt["prefix"][s0]
    folded[";".join(reversed(chain))] += 1
    seen = set()
    leaf = True
    while stack is not None:
        n = nm(stt["frame"][stack])
        if leaf:
            self_c[n] += 1; leaf = False
        if n not in seen:
            incl_c[n] += 1; seen.add(n)
        stack = stt["prefix"][stack]
interval_ms = p["meta"]["interval"]
print(f"thread={thread_name} samples={total} interval={interval_ms} ms -> ~{total*interval_ms:.0f} ms")
def clean(n): return n if len(n) < 110 else n[:107] + "..."
print("\n== self time (top 18) ==")
for n, c in self_c.most_common(18): print(f"{100*c/total:5.1f}%  {c:6d}  {clean(n)}")
print("\n== inclusive (top 28) ==")
for n, c in incl_c.most_common(28): print(f"{100*c/total:5.1f}%  {c:6d}  {clean(n)}")

if folded_out:
    with open(folded_out, "w") as f:
        for k, v in folded.items():
            f.write(f"{k} {v}\n")
