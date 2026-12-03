# CrabCache — Auditable Full Parity Validation Report (2026-12-03)

## Environment & Binary
- **Commit:** `b11bcd98d33754b535040713e511c247b8a77463` (`main`)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Baseline Redis:** `Redis server v=8.10.2 sha=00000000:1 malloc=libc bits=64 build=764b3e45065a66fb`
- **OS / Arch:** `Darwin 27.2.0 arm64`
- **Release Binary:** `target/release/crabcache` (`5,610,616` bytes, SHA-256 `e49d6667daffbb3914e91116f5947dfdf33e22e5744780bd09786ad790117109`)

## Stage 1 — Static Quality, Security & `unsafe` Inventory
- `cargo fmt --all --check`: **PASS**
- `cargo clippy --all-targets -- -D warnings`: **PASS**
- `cargo audit`: **0 vulnerabilities**, 1 allowed warning(s) (RUSTSEC-2026-0386) across 168 dependencies
- `python3 -m unittest discover -s scripts -p 'test_*.py' -v`: **7/7 PASS**
- `python3 scripts/report-read-analysis.py --check`: **PASS**
- `unsafe` code files (`src/`): `src/main.rs, src/memory_os.rs, src/store/entry.rs` (total grep lines incl. comments: 15)

## Stage 2 — Full `--release` Test Suite + 100-Seed Differential vs Redis 8
- **Totals:** **168 passed**, 0 failed, 0 ignored

| Target | Status | Passed | Failed | Ignored | Duration |
| --- | --- | ---: | ---: | ---: | ---: |
| `src/lib.rs` | ok | 73 | 0 | 0 | 0.07s |
| `src/main.rs` | ok | 0 | 0 | 0 | 0.00s |
| `tests/acl.rs` | ok | 3 | 0 | 0 | 0.01s |
| `tests/cluster.rs` | ok | 4 | 0 | 0 | 0.82s |
| `tests/crabpack_latency.rs` | ok | 8 | 0 | 0 | 5.75s |
| `tests/crabpack_v2.rs` | ok | 3 | 0 | 0 | 18.26s |
| `tests/differential.rs` | ok | 2 | 0 | 0 | 30.63s |
| `tests/integration.rs` | ok | 32 | 0 | 0 | 6.91s |
| `tests/lua.rs` | ok | 6 | 0 | 0 | 0.11s |
| `tests/persistence.rs` | ok | 10 | 0 | 0 | 30.33s |
| `tests/prefix_engine.rs` | ok | 4 | 0 | 0 | 0.60s |
| `tests/pubsub_and_watch.rs` | ok | 4 | 0 | 0 | 0.13s |
| `tests/replication.rs` | ok | 5 | 0 | 0 | 7.97s |
| `tests/soak.rs` | ok | 1 | 0 | 0 | 5.82s |
| `tests/streams.rs` | ok | 5 | 0 | 0 | 0.13s |
| `tests/swr_and_tiered.rs` | ok | 3 | 0 | 0 | 6.09s |
| `tests/tls_and_metrics.rs` | ok | 5 | 0 | 0 | 0.14s |
| `examples/dataset.rs` | ok | 0 | 0 | 0 | 0.00s |

## Stage 3 — 6-Node Cluster Chaos Test (3 Primaries + 3 Replicas, `SIGKILL`)
- **Topology:** 6 nodes (3 primaries, 3 replicas), `--cluster-node-timeout 1000` ms
- **Gossip Convergence:** `43.58` ms
- **Inserted Keys:** 1000 (string=167, hash=167, list=167, set=167, zset=166, stream=166)
- **Online Slot Migration:** slot `5536` (4 keys migrated)
- **Chaos Injection:** `SIGKILL` on `P1` -> promoted `R1` in **`1215.39` ms**
- **Post-Failover Integrity:** **1000/1000 verified**, 0 missing, 0 corrupted, `cluster_state:ok`

## Stage 4 — Cross-Feature Security & Failover (ACL + Lua + WAL + CrabPack + Replication)
- **Features Active:** ACL, Lua_EVALSHA, WAL_appendonly, CrabPack_auto, Replication
- **ACL + Lua `EVALSHA` Multi-Type Write (`tenant_a`):** OK (string, list, set, stream)
- **Cross-Tenant Lua Read Isolation (`tenant_b:secret`):** ENFORCED (`NOPERM this user has no permissions to access one of the keys used as arguments`)
- **Replication `WAIT 1 5000`:** 1 replica ACK(s)
- **Replica Write Guard:** ENFORCED (`READONLY You can't write against a read only replica.`)
- **Primary `SIGKILL` + `REPLICAOF NO ONE`:** role `master`, data intact=True, writable=True

## Stage 5A — Head-to-Head Benchmark vs Redis 8.10.2 (3 Alternating Repeats, 50 Conns, 100B, 50k Keys)

| Workload | CrabCache Median RPS [min–max] | Redis 8 Median RPS [min–max] | Speedup | CrabCache p50 / p99 (ms) | Redis p50 / p99 (ms) |
| --- | --- | --- | ---: | --- | --- |
| `SET_P16` | 1,265,823 [1,255,230–1,271,186] | 1,038,062 [920,245–1,176,471] | **1.219x** | 0.41 / 0.82 | 0.63 / 1.13 |
| `GET_P16` | 1,185,771 [1,158,301–1,265,823] | 1,265,823 [1,102,941–1,282,051] | **0.937x** | 0.45 / 0.84 | 0.50 / 1.04 |
| `HSET_P16` | 1,376,147 [1,351,351–1,442,308] | 996,678 [983,607–1,034,483] | **1.381x** | 0.36 / 0.84 | 0.68 / 1.20 |
| `LPUSH_P16` | 1,265,823 [1,153,846–1,321,586] | 1,098,901 [1,067,616–1,136,364] | **1.152x** | 0.41 / 0.83 | 0.60 / 1.14 |
| `LPOP_P16` | 1,229,508 [1,214,575–1,244,813] | 949,367 [946,372–996,678] | **1.295x** | 0.42 / 0.83 | 0.72 / 1.28 |
| `SADD_P16` | 1,239,669 [1,229,508–1,304,348] | 1,098,901 [934,579–1,158,301] | **1.128x** | 0.42 / 0.85 | 0.60 / 1.18 |
| `SET_P64` | 3,378,594 [3,378,594–3,472,444] | 1,695,024 [1,689,297–1,718,323] | **1.993x** | 0.75 / 1.41 | 1.74 / 2.17 |
| `GET_P64` | 4,098,623 [4,000,256–4,166,934] | 2,127,796 [2,008,161–2,127,796] | **1.926x** | 0.54 / 1.05 | 1.34 / 1.85 |
| `LUA_EVALSHA_P16` | 209,644 [208,333–217,865] | 403,226 [377,358–403,226] | **0.520x** | 3.79 / 5.81 | 1.81 / 2.83 |

## Stage 5B — Extended Soak Test (30s)
- **Duration / Clients:** 30s, 4 concurrent clients
- **Total Ops:** 1,096,649 (`sets=657,508`, `gets=219,406`, `dels=110,039`, `expires=109,696`)
- **Integrity & Memory:** `mismatches=0`, `used_after_flush=0`, `rss=15,548,416` bytes

## Honest Notes & Limitations
- `cargo audit` reports 0 vulnerabilities and 1 allowed warning (`RUSTSEC-2026-0386` on `tokio 1.53.2`).
- In `GET_P16` (50 clients, P=16), Redis 8 achieved slightly higher median RPS (`0.937x` ratio), while CrabCache outperformed Redis 8 at P=64 (`1.993x` SET, `1.926x` GET) and across `SET_P16`, `HSET_P16`, `LPUSH_P16`, `LPOP_P16`, `SADD_P16` with lower p50/p99 latencies.
- In `LUA_EVALSHA_P16` (`0.520x` vs Redis), CrabCache's sandboxed Lua VM serializes script execution via a global mutex and invokes command dispatch per `redis.call`, trading raw script throughput for safety and multi-threaded non-Lua isolation.
