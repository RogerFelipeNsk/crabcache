# CrabCache — Auditable Validation Report: Lua VM Pool (`feat/lua-vm-pool`)

- **Date:** `2026-12-03`
- **Branch / Commit:** `feat/lua-vm-pool` (`4f1a1b6723842a11747254cac896f3378fc084cb`)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **OS / Arch:** `Darwin 27.2.0 arm64`
- **Baseline Redis:** `Redis server v=8.10.2 sha=00000000:1 malloc=libc bits=64 build=764b3e45065a66fb`
- **Release Binary:** `target/release/crabcache` (`5,630,104` bytes, SHA-256 `7fdbc864a02a21c480802a1d19493b162f09b5878c2f70dc3500aa493381471d`)
- **Overall Verdict:** **PASS**

## 1. Static Checks & Full `--release` Test Suite (`tests-release.txt`)

- `cargo fmt --all --check`: **PASS**
- `cargo clippy --all-targets -- -D warnings`: **PASS**
- `cargo test --release`: **171 passed, 0 failed, 0 ignored**
  - `src/lib.rs`: `73 passed` (incl. `store::entry::tests::is_sixteen_bytes`)
  - `tests/lua.rs`: `9 passed` (`6` baseline tests + `3` new pool concurrency/flush/ACL/timeout tests + `entry_stays_16_bytes`)
  - `tests/differential.rs` (vs Redis): `2 passed`
  - All other integration suites (`acl`, `cluster`, `crabpack_latency`, `crabpack_v2`, `integration`, `persistence`, `prefix_engine`, `pubsub_and_watch`, `replication`, `soak`, `streams`, `swr_and_tiered`, `tls_and_metrics`): **PASS**

## 2. Head-to-Head Lua Benchmarks vs Redis 8.10.2 (`benchmark-lua-vs-redis.json`)

Methodology: 5 alternating repeats (`crabcache`/`redis`, `redis`/`crabcache`, ...), `50` connections, `200,000` ops/round, `50,000` keyspace (or `1` key `hot:counter` for `HOTKEY`), rate-limiter script (`INCR` + `EXPIRE 60`).

| Workload | CrabCache Median RPS [min–max] | Redis 8 Median RPS [min–max] | Speedup vs Redis | CrabCache p50 / p99 (ms) | Redis p50 / p99 (ms) |
| --- | --- | --- | ---: | --- | --- |
| `LUA_EVALSHA_P16` | **696,864** [687,285–704,225] | 364,964 [363,636–364,964] | **1.909x** | **1.119 / 1.671** | 2.135 / 2.911 |
| `LUA_EVALSHA_P64` | **865,801** [772,201–873,362] | 471,698 [469,484–473,934] | **1.835x** | **3.583 / 5.383** | 6.615 / 8.855 |
| `LUA_EVALSHA_HOTKEY_P16` | 389,105 [383,142–466,200] | 422,833 [414,938–505,051] | **0.920x** | 1.991 / 3.183 | 1.831 / 2.335 |

### Before vs After (`LUA_EVALSHA_P16` vs v0.12.0 Baseline)

| Metric | v0.12.0 Baseline | `feat/lua-vm-pool` | Improvement |
| --- | ---: | ---: | --- |
| Median Throughput (ops/s) | 209,644 | **696,864** | **+232.40% (`3.324x`)** |
| p50 Latency (ms) | 3.790 | **1.119** | **-70.47% (`3.39x` lower)** |
| p99 Latency (ms) | 5.810 | **1.671** | **-71.24% (`3.48x` lower)** |
| Ratio vs Redis 8.10.2 | 0.520x | **1.909x** | Exceeds `>= 400k ops/s` target |

## 3. Concurrency, Atomicity, Isolation & Memory Stress (`lua-stress.json`)

Executed against `--release` `crabcache` (`--threads 4 --io-conns-per-thread 1`):

| Check | Configuration | Result | Verdict |
| --- | --- | --- | --- |
| Same-key RMW atomicity | 32 clients × 2,000 sequential `EVALSHA` (`GET` + `SET val+1`) | `64,000 / 64,000` (`0` deviations, `0` errors, `2.887s`) | **PASS** |
| Concurrent `SCRIPT FLUSH` | 16 workers × 2,000 `EVALSHA` (`32,000` ops) + `533` concurrent `SCRIPT FLUSH` (`4,483` `NOSCRIPT` reloads) | `0` panics, `0` unexpected errors (`1.852s`) | **PASS** |
| Cross-tenant ACL isolation | 16 concurrent `tenant_a` clients × 200 attempts reading `tenant_b:x` inside `EVALSHA` | `3,200 / 3,200` own ops OK; `3,200 / 3,200` blocked with `NOPERM` | **PASS** |
| Memory after 200k Lua execs & flush | 32 pipelined clients (`200,000` ops), then `SCRIPT FLUSH` + `FLUSHALL` | `used_memory`: `0` → `378,480` → `0` B; `used_memory_rss`: `8,880,128` → `10,289,152` → `10,305,536` B; `DBSIZE=0` | **PASS** |
