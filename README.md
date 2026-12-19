<p align="center"><img src="assets/logo.png" alt="CrabCache" width="200"></p>

<h1 align="center">CrabCache</h1>

<p align="center">
  An in-memory cache and data server written in Rust, compatible with the Redis protocol (RESP2/RESP3).<br>
  Multi-threaded (<em>thread-per-core</em>), 100% <em>forkless</em>, with transparent dictionary compression (CrabPack v2).
</p>

<p align="center">
  <a href="https://github.com/RogerFelipeNsk/crabcache/actions/workflows/ci.yml"><img src="https://github.com/RogerFelipeNsk/crabcache/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/RogerFelipeNsk/crabcache/releases"><img src="https://img.shields.io/github/v/release/RogerFelipeNsk/crabcache" alt="Release"></a>
  <a href="https://hub.docker.com/r/rogerfelipensk/crabcache"><img src="https://img.shields.io/docker/v/rogerfelipensk/crabcache?sort=semver&label=docker" alt="Docker"></a>
  <a href="https://rogerfelipensk.github.io/crabcache/"><img src="https://img.shields.io/badge/guide-interactive-f97316" alt="Interactive Guide"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT License"></a>
</p>

<p align="center"><b>English</b> · <a href="README.pt-BR.md">Português (Brasil)</a></p>

CrabCache speaks **RESP2** and **RESP3** natively and works with `redis-cli`, `redis-benchmark`, `memtier_benchmark` and standard Redis clients (`go-redis`, `ioredis`, `redis-py`, `redis-rs`, etc.).

> **Status (`v0.15.1`):** An educational and research project in distributed systems with extensive Redis protocol parity (`String`, `Hash`, `ZSet`, `List`, `Set`, `Stream` + Consumer Groups, `PUB/SUB`, `MULTI`/`EXEC`/`WATCH`, multi-core `Lua 5.1`, multi-user ACLs, *forkless* replication and Cluster Mode), plus native features missing from Redis OSS (CrabPack v2, O(1) `PREFIX.DEL`, anti-stampede `SW.SET`/`SW.GET` and RAM → NVMe Tiered Storage), and lazy-free `UNLINK` (composite objects `> 64` elements and Strings `>= 64 KiB`) plus `FLUSHALL ASYNC` / `FLUSHDB ASYNC`; spilled entries and the removal of spill files stay synchronous. Since `v0.15.0` it starts with secure defaults (protected mode, authenticated cluster bus, idle timeout); see the [migration table](docs/releases/v0.15.0.md#guia-de-migração). Not yet recommended for critical production use.
> The legacy 0.1 version lives in the [`legacy-v1`](https://github.com/RogerFelipeNsk/crabcache/tree/legacy-v1) tag; see the errata in the [CHANGELOG](CHANGELOG.md) and the [migration guide](#migrating-from-01).

**Start exploring** (the guides below are currently in Portuguese):
- **Interactive in-browser guide:** [rogerfelipensk.github.io/crabcache](https://rogerfelipensk.github.io/crabcache/) — watch shards, the 16 B `Entry`, TTL and `PREFIX.DEL` live.
- **Step-by-step teaching guide:** [docs/guia-didatico/01-fundamentos-e-operacoes-basicas.md](docs/guia-didatico/01-fundamentos-e-operacoes-basicas.md) · [Full hands-on tutorial](docs/TUTORIAL.md).
- **Real-world AWS experiment (Graviton3 + PostgreSQL 16):** [docs/experimento-aws.md](docs/experimento-aws.md).

---

## Architectural Differences (vs Redis)

| Dimension | Redis OSS | CrabCache `v0.15.1` |
|---|---|---|
| **Execution model** | 1 main command thread | Multi-threaded (*thread-per-core*) + `64 × threads` independent shards |
| **Snapshot / Replication** | `fork()` with *Copy-on-Write* (up to 2× RAM peak) | **100% *forkless*** (per-shard pre-image + `.crab` streaming) |
| **Memory for repetitive JSON** | No dictionary compression | Adaptive **CrabPack v2** (Zstd/LZ4/Plain per prefix, up to **-90.3% RSS** on Linux) |
| **Mass invalidation** | `SCAN` + `UNLINK` — **O(N)** | Generation-based `PREFIX.DEL` — **O(1)** (`~211 µs` for 100k keys) |
| **Stampede protection** | Hand-rolled in the application | Native: `SW.SET` / `SW.GET` (atomic single lease, **-98.7%** database queries) |
| **Tiered Storage (RAM → Disk)** | Commercial feature | Native: `--spill-dir` (RAM → CrabPack → NVMe with CRC-32C) |
| **Lua 5.1 (`EVALSHA`)** | 1 VM on the single thread | Per-thread VM pool; write scripts run exclusively (atomic against every command, as in Redis) and read-only scripts (`EVAL_RO`) run in parallel with per-key locks |
| **TLS & Observability** | OpenSSL + external exporter | Native TLS/mTLS (`rustls`, zero OpenSSL) + Prometheus `/metrics` + `/healthz` |

---

## Evolution Timeline

| Version | Milestone | Highlights & Evidence |
|---|---|---|
| **v0.2.x** | *Thread-per-core* RESP2/RESP3 engine | 16-byte `Entry` in `Chunked` blocks, `mimalloc`, differential tests against Redis |
| **v0.3.0** | **CrabPack v1** | Per-key-prefix Zstd dictionaries ([BENCHMARKS.md](docs/BENCHMARKS.md), [release](docs/releases/v0.3.0.md)) |
| **v0.4.0** | **Adaptive CrabPack** | Adaptive dictionary size/level selection, TTL filter and hot-key promotion ([release](docs/releases/v0.4.0.md)) |
| **v0.5.0** | **CrabPack v2** | Zstd/LZ4/Plain auto-selection, retraining on *schema drift* and P95/P99 telemetry ([CRABPACK_V2.md](docs/CRABPACK_V2.md)) |
| **v0.6.0** | **100% Forkless Persistence** | `.crab` snapshot (already compressed) + WAL (`always`/`everysec`/`no`) + `BGREWRITEAOF` without `fork()` |
| **v0.7.0** | **Multi-Type, TLS & Prometheus** | `HASH` (with `HEXPIRE`), `ZSET`, `MULTI`/`EXEC`, `rustls` TLS/mTLS, `/metrics`, `--maxmemory-rss` |
| **v0.8.0** | **Prefix-Aware, SWR & Tiered** | O(1) `PREFIX.DEL`, multi-tenant quotas, anti-stampede `SW.SET`/`SW.GET`, `--spill-dir` ([release](docs/releases/v0.8.0.md)) |
| **v0.8.1** | **Post-AWS Hardening** | `--tcp-backlog 4096` (`TcpSocket`), `--aof-compact-on-save`, full `E1`–`E8` study on AWS ([release](docs/releases/v0.8.1.md)) |
| **v0.12.0** | **Full Parity (Phases 4–7)** | `LIST`/`SET`/`BLPOP`, `PUB/SUB`, `WATCH`, `Lua 5.1`, `STREAMS` + Consumer Groups, ACLs, *forkless* replication and Cluster Mode ([release](docs/releases/v0.12.0.md), [validation](docs/validation/2026-12-03-full-parity/REPORT.md)) |
| **v0.13.0** | **Multi-Core Lua & Chaos Suite** | Lua VM pool (`3.32×` faster, `1.91×` Redis), TCP chaos proxy + 5-minute soak, Cluster quorum fix and Interactive Guide ([release](docs/releases/v0.13.0.md)) |
| **v0.14.0** | **Partial UNLINK, WAL & Cluster ASK** | Lazy-free `UNLINK` only for composite objects `> 64` elements; `BGSAVE`+WAL tail **reduced, not eliminated**; local `IMPORTING`+`ASKING` while the cluster is down ([release](docs/releases/v0.14.0.md)) |
| **v0.14.1** | **Forkless point-in-time BGSAVE** | `BGSAVE` only replies “started” after `arm_snapshot`, so Hashes/ZSets no longer vanish from the `.crab` under concurrent mutation ([release](docs/releases/v0.14.1.md)) |
| **v0.15.0** | **Security audit & secure defaults** | Full white-box audit remediation: HMAC-authenticated cluster bus, hardened Lua sandbox, ACL fail-closed, protected mode, 300 s idle timeout and 3 other changed defaults ([release](docs/releases/v0.15.0.md)) |
| **v0.15.1** | **Linux arm64 WAL & Docker persistence** | Fixes every WAL write failing on Linux arm64 (`EINVAL`), a writable `/data` in the image, and adds arm64 Docker smoke to CI ([release](docs/releases/v0.15.1.md)) |

---

## Benchmarks & Auditable Evidence

Every number below has its methodology, raw outputs and SHA-256 hashes versioned in this repository. Limitations and scenarios where Redis was faster are reported openly.

### 1. Real-World AWS Experiment — Graviton3 ARM64 + PostgreSQL 16 (`E1`–`E8`)

Reproducible environment in `us-east-1` ([benchmarks/aws_experiment/](benchmarks/aws_experiment/), [full report](docs/experimento-aws.md)): `c7g.2xlarge` load generator, `c7g.xlarge` caches (4 vCPU, 8 GiB), PostgreSQL 16 on `m7g.xlarge`, deterministic dataset of **100,000 users (`300,000` keys, `494.7 MiB` of raw JSON)**, 3 repetitions in alternating order (median):

<p align="center"><img src="docs/img-v013/aws-highlights.svg" alt="Auditable highlights of the real-world AWS Graviton3 ARM64 experiment (E1–E7): CrabCache vs Redis 8." width="880"></p>

| Experiment | Scenario | CrabCache | Redis 8 | Highlight |
|---|---|---:|---:|---|
| **E1** | Warm cache (500w seq, 4 vCPU) | **173,084** `[43,266–173,946]` req/s (`519k ops/s`, P99 `6.58 [6.54–13.83] ms`; `1000w` P99 up to `235.6 ms`) | 59,668 `[59,347–60,723]` req/s (`179k ops/s`, P99 `15.12 ms`) | **2.90×** median (min. below Redis under shaping) |
| **E1** | Warm cache (`MGET`, 100w) | **295,134** `[47,152–295,163]` req/s | 151,380 `[149,040–152,215]` req/s | **1.95×** median (`100w`) |
| **E1** | Warm cache (`MGET`, 250 / 500 / 1000w) | `59.6k / 42.3k / 43.0k` req/s (min. `42.2k`, max. `296.1k`) | **147.6k / 141.3k / 122.1k** req/s | **Redis wins on the median** (`c7g.xlarge` *network shaping* ceiling, `N=3`) |
| **E3** | Cold start + real PostgreSQL (250w) | **239,506** `[52,868–284,862]` req/s (97.4% hits in `2.0 s`, P99 `6.27 ms`) | 131,501 req/s (94.8% hits in `3.0 s`, P99 `4.89 ms`) | **1.82×** median (`250w`) |
| **E3** | Cold start + real PostgreSQL (500w) | 48,323 `[47,815–48,373]` req/s (92.6% hits, P99 **`222.2 ms`**) | **127,109** req/s (95.5% hits, P99 **`9.7 ms`**) | **Redis wins on the median** (`c7g.xlarge` *network shaping*, `N=3`) |
| **E4** | 8 a.m. peak + anti-stampede (`SW.GET`, 1000w, 5 keys) | **40 queries** to PostgreSQL (max. 1 conn; `158.7k [84.0k–353.5k] req/s`, P99 `7.91 ms`) | 3,089 queries to PostgreSQL (**`178.5k`** `[177.5k–180.3k] req/s`, P99 `4.78 ms`) | **-98.7%** PG queries (native `SW.GET` vs naive `GET`+TTL without a Redis+Lua lease; on `req/s` at 1000w Redis won: `178.5k` vs `158.7k`) |
| **E5** | Real Linux memory (`VmRSS`, 300k JSONs) | **59.0 MiB** (`crabcache_pack auto`, `38.8×`, homogeneous JSON) | 607.7 MiB | **-90.3% RAM** (synthetic best case; conservative planning uses `2.5×`) |
| **E6** | Persistence under load (`BGSAVE` + `AOF/WAL`) | **85.7 MiB** peak (`+19.2 MiB`, snapshot `25.8 MiB`, WAL `508.7 MiB`, recovery `2,084 ms`) | 1,248.5 MiB peak (`+600.7 MiB` CoW, snapshot `166.5 MiB`, AOF `194.0 MiB`, recovery `1,272 ms`) | **14.5×** lower peak RSS (ran **with CrabPack enabled**; the larger WAL and slower recovery led to `--aof-compact-on-save` in `v0.8.1`, not yet re-run on AWS) |
| **E7** | Mass invalidation (`user_menu:*`, 100k keys) | **0.211 ms** (O(1) generation `PREFIX.DEL`) | 307.243 ms (`SCAN + UNLINK`) | **~1,456×** on the command (O(1) bump vs O(N) `SCAN + UNLINK`; background RAM reclaim not measured in `E7`) |
| **E8** | AWS Lambda ARM64 (50 and 100 concurrency) | `0` errors, Client P99 **2,089 ms** (`conc=100`, Lambda P99 `1.40 ms`); `conc=50`: `0` cold starts, Client P99 `3,373 ms` | `0` errors, Client P99 3,815 ms (`conc=100`, Lambda P99 `1.40 ms`); `conc=50`: `10` cold starts, Client P99 `3,344 ms` | Tie on internal Lambda P99 (`~1.4 ms`); `10` vs `0` AWS cold starts at `conc=50` |

> **Transparency notes on AWS (`v0.8.0`, `N=3`):**
> - **Network shaping and the Redis baseline:** `c7g.xlarge` instances have network burst credits; with `N=3` and a spread of up to `7×`, CrabCache hit the *network shaping* ceiling (~`41k–52k req/s`) in `E1 MGET` `250/500/1000w` (`59.6k / 42.3k / 43.0k` vs Redis `147.6k / 141.3k / 122.1k`) and `E3 500w` (`48.3k`, P99 `222 ms` vs Redis `127.1k`, P99 `9.7 ms`), giving Redis the median. Also, Redis ran with its default configuration **without `--io-threads`** (saturating ~1 vCPU).
> - **Coupled APIs and variables:** `E4` compares native `SW.GET` against a naive `GET`+TTL on 5 keys (without implementing a Lua lease on Redis), where Redis still got a higher median `req/s` at `1000w` (`178.5k` vs `158.7k`). `E6` ran persistence with CrabPack enabled (WAL `508.7` vs `194.0 MiB`, recovery `2,084` vs `1,272 ms`). `E7` only measures the O(1) generation `PREFIX.DEL` command (time until background RAM reclaim was not measured in `E7`). `E8` tied on internal Lambda latency (`~1.4 ms` P99) and had `10` vs `0` AWS cold starts in the `conc=50` round.
> - **Post-AWS fixes not yet re-run on EC2:** in `E2` (`500–1000w`), the fixed backlog of `128` in `v0.8.0` caused a P99 of `1.08 s` — fixed in `v0.8.1` with `--tcp-backlog 4096` together with `--aof-compact-on-save`, both still without a new published AWS run.

---

### 2. Local Head-to-Head vs Redis 8.10.2 (`v0.12.0` + `v0.13.0` Lua Pool)

Apple Silicon (`Darwin arm64`), 50 connections, 50k keys, alternating repetitions (3 rounds for native commands in [2026-12-03-full-parity/REPORT.md](docs/validation/2026-12-03-full-parity/REPORT.md); 5 rounds for Lua in [2026-12-03-lua-pool/REPORT.md](docs/validation/2026-12-03-lua-pool/REPORT.md)):

<p align="center"><img src="docs/img-v013/head-to-head-ops.svg" alt="Local head-to-head benchmark across 11 workloads (CrabCache v0.13.0 vs Redis 8.10.2)." width="880"></p>

| Workload | CrabCache (median RPS) | CrabCache `p50 / p99` | Redis 8.10.2 (median RPS) | Redis `p50 / p99` | Ratio |
|---|---:|---:|---:|---:|---:|
| `GET_P64` | **4,098,623** | `0.54 / 1.05 ms` | 2,127,796 | `1.34 / 1.85 ms` | **1.93×** |
| `SET_P64` | **3,378,594** | `0.75 / 1.41 ms` | 1,695,024 | `1.74 / 2.17 ms` | **1.99×** |
| `HSET_P16` | **1,376,147** | `0.36 / 0.84 ms` | 996,678 | `0.68 / 1.20 ms` | **1.38×** |
| `SET_P16` | **1,265,823** | `0.41 / 0.82 ms` | 1,038,062 | `0.63 / 1.13 ms` | **1.22×** |
| `LPUSH_P16` | **1,265,823** | `0.41 / 0.83 ms` | 1,098,901 | `0.60 / 1.14 ms` | **1.15×** |
| `SADD_P16` | **1,239,669** | `0.42 / 0.85 ms` | 1,098,901 | `0.60 / 1.18 ms` | **1.13×** |
| `LPOP_P16` | **1,229,508** | `0.42 / 0.83 ms` | 949,367 | `0.72 / 1.28 ms` | **1.30×** |
| `GET_P16` | 1,185,771 | **`0.45 / 0.84 ms`** | **1,265,823** | `0.50 / 1.04 ms` | `0.94×` |
| `LUA_EVALSHA_P64` *(v0.13.0)* | **865,801** | **`3.58 / 5.38 ms`** | 471,698 | `6.62 / 8.86 ms` | **1.84×** |
| `LUA_EVALSHA_P16` *(v0.13.0)* | **696,864** | **`1.12 / 1.67 ms`** | 364,964 | `2.14 / 2.91 ms` | **1.91×** |
| `LUA_EVALSHA_HOTKEY_P16` *(same key)* | 389,105 | `1.99 / 3.18 ms` | **422,833** | `1.83 / 2.34 ms` | `0.92×` |

> **Lua since `v0.15.0`:** write scripts are atomic against every command, so multi-threaded `EVALSHA` is no longer faster than Redis (~`237k ops/s`, about `0.6×` Redis 8.10.2 on the M1 Pro). The `LUA_*` rows above are historical `v0.13.0` numbers.

> Client and server share the same machine in local tests; use the [AWS Experiment](docs/experimento-aws.md) as the reference with client and server on separate machines.

---

### 3. Reliability, Distributed Chaos & Formal Validation

All the evidence below ships with `sha256sums.txt` files you can verify with `shasum -a 256 -c`:

| Validation | What was proven | Evidence |
|---|---|---|
| **`--release` suite + differential vs Redis** | **171 passed, 0 failed**, including **100** byte-for-byte differential **seeds** against Redis 8.10.2 (`0` divergences) | [2026-12-03-lua-pool](docs/validation/2026-12-03-lua-pool/REPORT.md) · [2026-12-03-full-parity](docs/validation/2026-12-03-full-parity/REPORT.md) |
| **Rolling chaos cluster (6 nodes `3P+3R`)** | `3` `SIGKILL` rounds (`quick`, `51.4 s`, `63/63` `WAIT 1`) + `4` rotating `SIGKILL` rounds (`soak-5m`, `157.6 s` of cluster time in `230.3 s` total under `--duration-secs 300`) with **~2.58M mixed ops** (6 types + `XACK` + `EVALSHA` + ACL): failovers in **`1.10–1.23 s`**, **`84/84`** `WAIT 1` keys intact (`0` lost), `0` corrupted, `cluster_state:ok` | [2026-12-03-hardening](docs/validation/2026-12-03-hardening/REPORT.md) |
| **Network partition via TCP proxy** | Latency/jitter, `5` `TCP RST`s and 2 partitions (short and long): **`2,085/2,085`** keys intact, confirming **`partial_resync` (`+CONTINUE`)** and **forkless `full_resync` with CrabPack (`+FULLRESYNC`)** | [2026-12-03-hardening](docs/validation/2026-12-03-hardening/REPORT.md) |
| **Persistence crash loop** | `3` `SIGKILL`s (`quick`, `27.1 s`) + `4` `SIGKILL`s (`soak-5m`, `64.8 s` in `157.6 s` of cluster time) under `BGSAVE` + `BGREWRITEAOF` + `everysec` WAL → **`0` corruptions** of `.crab`/WAL and `100%` of checkpoints intact (`18/18` + `24/24` keys) | [2026-12-03-hardening](docs/validation/2026-12-03-hardening/REPORT.md) |
| **Multi-core Lua stress** | `64,000/64,000` RMW atomicity on the same key (`32` clients), `533` concurrent `SCRIPT FLUSH`es (`0` panics), `3,200/3,200` cross-tenant ACL blocks (`NOPERM`), `used_memory=0` after flush | [2026-12-03-lua-pool](docs/validation/2026-12-03-lua-pool/REPORT.md) |
| **Short 30 s stress & security** | `1,096,649` ops in `30 s` (short stress — a long-running `4h–12h` soak is on the [Roadmap](#roadmap)), `0` mismatches, `used_memory=0` after `FLUSHALL` (RSS `14.83 MiB`); `cargo audit` **0 vulnerabilities**; `unsafe` restricted to 3 files (`entry.rs`, `memory_os.rs`, `main.rs`) | [2026-12-03-full-parity](docs/validation/2026-12-03-full-parity/REPORT.md) |
| **Local production-pain battery (`T03`, `T09`, `T19`, `T20`, `T21`, `T23`)** | Darwin loopback (`b701f07`, Redis `malloc=libc`) — **pre-WAL-fix baseline**. **Wins:** `T19` `rustls` TLS (`604k`/`465k` vs `472k`/`435k` Redis TLS), `T20` `0/30k` incompressible values compressed, `T23` lead vs Redis `--io-threads 4` (`1.16–1.75×`; `GET_P16` vs default Redis: `0.941×`), `T03` isolated `50 ms` Lua (`0.28 ms` P99) **only with `--io-conns-per-thread 1`**. **Losses/limits:** `T03` on the default (`32` conns/thread) blocks like Redis (`53.2` vs `51.3 ms`); `T09` native hot key (`897k` vs `1.02M` tuned Redis); `T21` in this tree, `80/20` + `BGSAVE` wins on ops/s (`626k` vs `581k`) but loses on the tail during `BGSAVE` (`17.3 ms` P99 / `1,069 ms` max vs `2.5` / `8.8 ms`), RSS (`625` vs `216 MiB`) and recovery (`1,153` vs `374 ms`). | [2026-12-03-prod-pains](docs/validation/2026-12-03-prod-pains/REPORT.md) · [Critical audit](docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md) |
| **T10 lazy-free `UNLINK` (300k fields)** | Darwin `--release`. `DEL` on the same shard as `hot:k`: cmd ~`23 ms`, GET P99 ~`23 ms`. `UNLINK`: cmd ~`0.06–0.07 ms`, GET P99 ~`0.06 ms` (order of magnitude; a single run is not constant). **Scope:** Objects with `element_count() > 64` and, since T5, Strings `>= 64 KiB`; spilled entries are still freed inline; test is **300k ≠ 1M**. | [2026-12-04-t10-unlink](docs/validation/2026-12-04-t10-unlink/REPORT.md) |
| **T5 `FLUSHALL ASYNC` (1M keys)** | Darwin `--release`, 1M `SET`s of ~56 B, 16 shards, 2 clients running `GET` on one hot key per shard. `FLUSHALL SYNC`: cmd ~`41 ms`, worst `GET` ~`41 ms`. `FLUSHALL ASYNC`: cmd ~`0.08 ms`, worst `GET` ~`2.1 ms`, `used_memory` is `0` when the reply arrives. P99 is not a useful metric here (the stall hits a few dozen requests out of ~15k); max and the command time are. RSS is not a reliable win: in 10 runs `3–89 MB` of `109 MB` were left a few seconds after the flush in both modes, and in the last pair of runs (3 s window) neither mode had released anything, because mimalloc returns pages freed by another thread only when the owning I/O thread allocates again. | [2026-12-19-t5-flush-async](docs/validation/2026-12-19-t5-flush-async/REPORT.md) |
| **T21 after the WAL fix (`150k`×`512 B`)** | Loopback, binary SHA `bbcb4813…` (worktree `crabcache-bgsave-fix` on `559cd27`; WAL committed in `c3bcd74`). P99 during `BGSAVE` **`2.47 ms`** (was `17.3`); max **`20.0 ms`** (was `1,069`) — **reduces, does not eliminate** the stall (Redis max `6.85 ms`). RSS **`238` vs `215` MiB**. **Still loses:** recovery **`1,400` vs `296` ms**, snapshot `77.7` vs `3.90` MiB, duration `318` vs `195` ms. **What explains the two gaps (T6, [report](docs/validation/2026-12-19-t6-recovery/REPORT.md)):** the snapshot gap comes from the benchmark data, not from the format: the values are `b"p" * 512`, which Redis's RDB compresses with LZF, and with random 512 B values the files are `77.7` vs `75.1` MiB. The recovery gap comes from the WAL tail left at restart (`255–264` MiB vs `17–49` MiB for Redis, which rewrites its AOF automatically); with the same `254` MiB tail Redis recovered in `1,083` ms and CrabCache in `1,270` ms, and the snapshot alone loads in ~`290` ms vs `196–248` ms. Ops/s `774k` vs `615k`. Probe P99 `2.47` vs Redis `3.58 ms` **in this** run (Redis on `2026-12-03` was `2.50 ms` — do not mix baselines). | [2026-12-04-t21-bgsave-fix](docs/validation/2026-12-04-t21-bgsave-fix/REPORT.md) |
| **T6a CRC-32C slice-by-8** | Apple M1 Pro, `--release`, A/B alternating 5 runs. Recovery of the state T21 leaves behind (150k keys + 480k-`SET` WAL tail of `254` MiB): **`1,301` → `532` ms** (`-59 %`, same on-disk format). `SET` throughput (`redis-benchmark`, 512 B): `appendfsync everysec -P 16` `794k` → `810k` ops/s (`+1.9 %`, inside the run-to-run spread); `appendfsync always` `229` → `226` ops/s (fsync-bound, no change). The write path gain is therefore **not demonstrated**. | [2026-12-19-t6-recovery](docs/validation/2026-12-19-t6-recovery/REPORT.md) |
| **Wave 2 (`T01`, `T05`, `T13`, `T16`)** | Loopback, binary SHA `d6e0da33…` (worktree `crabcache-pains-wave2` on `559cd27`). **T01** `KEYS *` on **500k** (not 5M): the default still blocks; spreading lowers P50, but KEYS P99 `12.6 ms` / max `18.9 ms`. **T05** Zipf `maxmemory 64mb`: CC `1.21–1.33×` RPS, RSS `99–102` vs Redis `76`. **T13** backpressure (`76,980/200k` GETs, RSS `+0.2 MiB`) vs Redis `client-output-buffer-limit 0 0 0` (`+211 MiB`). **T16** 2000 `BLPOP`s: wake `28` vs `63 ms`, RSS `96` vs `44` MiB. | [2026-12-04-prod-pains-wave2](docs/validation/2026-12-04-prod-pains-wave2/REPORT.md) |

---

## CrabPack: Compression That Learns From Your Data

**CrabPack v2** (`v0.13.0`) automatically compresses similar idle values — such as sessions, profiles and API responses — by grouping keys by prefix and adaptively choosing between **Zstd with a shared dictionary**, **LZ4** or **Plain**, always with a **net-savings check** (it never inflates small datasets) and automatic retraining on *schema drift*:

1. Groups keys by prefix (`user:`, `session:`, `product:`…) and samples them in the background without blocking reads.
2. Trains a zstd dictionary per prefix and keeps it only if the real net gain pays for the `PACKED_BYTES` header (8 B) and the dictionary's prepared structures. In `auto` mode (the default once enabled), it routes dynamically between **dictionary Zstd**, **LZ4** or **Plain**, with a *cost-benefit skip* for values that gain nothing.
3. Compresses idle values (`--compression-min-idle`, 60 s by default). Hot keys stay uncompressed and writes are always stored uncompressed.
4. Decompresses transparently: `GET` returns exactly the original bytes, with no client changes. It is off by default; see [how to enable it](#enabling-crabpack).

<p align="center"><img src="docs/img-v013/crabpack-memory-v013.svg" alt="Memory usage (used_memory in MiB) of CrabPack v2 (v0.13.0) vs plain CrabCache and Redis 8.10.2 on the four 100k-key datasets and the small 10k-key dataset." width="880"></p>

<a id="crabpack-cpu-latency-and-memory"></a>
### CrabPack CPU, latency and memory (v0.13.0)

Auditable campaign from **2026-12-03** on `v0.13.0` (`--threads 1`, TCP loopback, **100,000 keys per dataset**, 3 alternating 4 s repetitions, 100% verified **byte for byte** with `0` mismatches/misses against `Redis 8.10.2` on an Apple M1 Pro/macOS):

<p align="center"><img src="docs/img-v013/crabpack-throughput-cpu-v013.svg" alt="Throughput (48×P16 GET/s) and CPU cost per GET (µs) for plain CrabCache, CrabPack LZ4, CrabPack Auto and Redis 8.10.2 on the four 100k-key datasets." width="880"></p>

| JSON object | Mean value size | 1-conn GET mean (µs) `plain / auto / lz4 / Redis` | `48×P16` (GET/s) `plain / auto / lz4 / Redis` | CPU (µs/GET) `plain / auto / lz4 / Redis` | `used_memory` (MiB) `plain / auto / lz4 / Redis` |
|---|---:|---:|---:|---:|---:|
| **Session JSON** | 297.4 B | 30.60 / 32.55 / 30.59 / 31.18 | 943,932 / 613,063 / 929,762 / 872,937 | 1.056 / 1.595 / 1.074 / 1.146 | 33.41 / **14.26** (`3.52×`) / 33.78 / 37.55 |
| **Product JSON** | 281.0 B | 30.32 / 32.35 / 30.20 / 31.52 | 952,060 / 626,361 / 948,511 / 872,378 | 1.042 / 1.568 / 1.058 / 1.144 | 31.84 / **13.06** (`3.90×`) / 32.23 / 36.02 |
| **API JSON** | 315.0 B | 30.56 / 32.23 / 30.92 / 31.30 | 945,799 / 620,722 / 906,694 / 877,545 | 1.058 / 1.578 / 1.107 / 1.139 | 34.70 / **14.40** (`3.50×`) / 31.10 (`1.30×`) / 38.31 |
| **API JSON · 40 items** | 3,955.1 B | 31.81 / 36.47 / 31.87 / 32.14 | 309,372 / 185,158 / **343,168** / 224,414 | 3.206 / 5.409 / **2.906** / 4.452 | 382.42 / **48.16** (`9.03×`) / 104.48 (`3.84×`) / 397.64 |

- **Real savings and adaptive choice (`auto` vs `lz4`):** on ~300 B objects, `auto` (adaptive Zstd dictionary) cut `used_memory` by **62.0–63.7% vs Redis**, and on `API JSON · 40 items` by **-87.9%** (`48.16` vs `397.64 MiB`). Pure `lz4` mode automatically rejected short JSONs without enough net gain (`0–92` compressed keys for Product/Session) and delivered **343,168 GET/s** (**+52.9% over Redis** and **+10.9% over `plain`**) with **-73.7% `used_memory`** on `API JSON · 40 items`.
- **Small dataset (`10,000` `session` keys):** unlike the old v0.3.0, CrabPack v2's net-savings control saved **`+1,895,725 B`** net in `auto` (`1.42 MiB` vs `3.33 MiB` `plain` = **-57.5%**, and **-69.7%** vs `4.67 MiB` Redis) and blocked unproductive compaction in `lz4` (`10/10,000` keys compressed, `26,546` *cost-benefit skips*).
- **`used_memory` vs `RSS` (macOS vs Linux/AWS `E5`):** on macOS, `mimalloc` uses `MADV_FREE` (the kernel keeps freed pages in RSS until there is memory pressure). On production Linux (`MADV_DONTNEED`, AWS experiment [**E5**](docs/experimento-aws.md) with 300k JSONs), `VmRSS` dropped from **`607.7 MiB`** (Redis) to **`59.0 MiB`** with CrabCache + CrabPack `auto` (**-90.3% real RAM**).
- **Evidence & history:** the full v0.13.0 report, `summary.json` and `sha256sums.txt` are in [docs/validation/2026-12-03-crabpack-read-v013/REPORT.md](docs/validation/2026-12-03-crabpack-read-v013/REPORT.md) (script [scripts/bench-crabpack-v013.py](scripts/bench-crabpack-v013.py)); the historical v0.3.0 study is preserved in [docs/CRABPACK_LATENCY.md](docs/CRABPACK_LATENCY.md).

> **Historical reference (v0.3.0):** the single-I/O-thread and incremental-memory charts from the 2026-10-09 campaign are preserved in [docs/BENCHMARKS.md](docs/BENCHMARKS.md) and [docs/benchmark-results/2026-10-09](docs/benchmark-results/2026-10-09). CrabPack v2 details are in [docs/CRABPACK_V2.md](docs/CRABPACK_V2.md) and [docs/CRABPACK_ADAPTIVE.md](docs/CRABPACK_ADAPTIVE.md).

### Enabling CrabPack

```bash
# Local binary
target/release/crabcache --compression --compression-algorithm auto

# Or with Docker (v0.15.1)
docker run -d --name crabcache-pack -p 127.0.0.1:6379:6379 -p 127.0.0.1:9090:9090 \
  -e CRABCACHE_REQUIREPASS=change-this-password \
  -e CRABCACHE_COMPRESSION=true \
  -e CRABCACHE_COMPRESSION_ALGORITHM=auto \
  -e CRABCACHE_METRICS_PORT=9090 \
  -e CRABCACHE_METRICS_BIND=0.0.0.0 \
  rogerfelipensk/crabcache:v0.15.1
```

At runtime through the Redis protocol:
```bash
redis-cli CONFIG SET compression yes
redis-cli CONFIG SET compression-algorithm auto
redis-cli INFO compression
```

---

## Quick Start

**Docker** (multi-arch `amd64` and `arm64` distroless image, non-root, ~40 MB):

```bash
docker run -d --name crabcache -p 127.0.0.1:6379:6379 \
  -e CRABCACHE_REQUIREPASS=change-this-password \
  rogerfelipensk/crabcache:v0.15.1

redis-cli -a change-this-password --no-auth-warning ping
```

**Persistence in Docker:** the image keeps its data in `/data` (owned by the non-root user), so a named volume works as is:

```bash
docker run -d --name crabcache -p 127.0.0.1:6379:6379 -v crabcache-data:/data \
  -e CRABCACHE_REQUIREPASS=change-this-password \
  -e CRABCACHE_APPENDONLY=true \
  rogerfelipensk/crabcache:v0.15.1
```

A bind-mounted host directory must be writable by UID `65532`.

**From source** (Rust 1.99+):

```bash
cargo build --release
target/release/crabcache --maxmemory 2gb --maxmemory-rss 3gb --maxmemory-policy allkeys-lfu --metrics-port 9121
```

**With standard Redis clients:**

```python
import redis  # Python redis 8.x (negotiates RESP3 automatically)

r = redis.Redis(host="localhost", port=6379, decode_responses=True)
r.set("user:42", '{"name":"Ana"}', ex=3600)
print(r.get("user:42"))
```

```js
import { createClient } from "redis"; // Node.js redis 4.x

const client = await createClient({ url: "redis://localhost:6379" }).connect();
await client.set("user:42", '{"name":"Ana"}', { EX: 3600 });
console.log(await client.get("user:42"));
```

```rust
// Rust redis 1.x
let mut con = redis::Client::open("redis://127.0.0.1:6379/")?.get_connection()?;
redis::cmd("SET").arg("user:42").arg(r#"{"name":"Ana"}"#).arg("EX").arg(3600).query::<()>(&mut con)?;
let v: String = redis::cmd("GET").arg("user:42").query(&mut con)?;
```

---

## Supported Commands

* **Strings:** `GET`, `SET` (`NX`/`XX`/`GET`/`EX`/`PX`/`EXAT`/`PXAT`/`KEEPTTL`), `SETNX`, `SETEX`, `PSETEX`, `GETSET`, `GETDEL`, `GETEX`, `MGET`, `MSET`, `MSETNX`, `INCR`, `DECR`, `INCRBY`, `DECRBY`, `APPEND`, `STRLEN`, `GETRANGE`/`SUBSTR`
* **Hashes:** `HSET`, `HMSET`, `HGET`, `HMGET`, `HDEL`, `HEXISTS`, `HLEN`, `HGETALL` (RESP2/RESP3), `HKEYS`, `HVALS`, `HINCRBY`, `HSCAN`, `HEXPIRE` (`NX`/`XX`/`GT`/`LT`), `HPTTL`
* **Sorted Sets:** `ZADD` (`NX`/`XX`/`GT`/`LT`/`CH`), `ZREM`, `ZSCORE`, `ZRANK`, `ZREVRANK`, `ZCARD`, `ZRANGE`, `ZREVRANGE`, `ZRANGEBYSCORE`, `ZREMRANGEBYSCORE`, `ZINCRBY`
* **Lists:** `LPUSH`, `RPUSH`, `LPOP`, `RPOP`, `LLEN`, `LRANGE`, `LINDEX`, `LSET`, `LREM`, `LTRIM`, `LPOS`, `LMOVE`, `BLPOP`, `BRPOP`
* **Sets:** `SADD`, `SREM`, `SISMEMBER`, `SMISMEMBER`, `SMEMBERS`, `SCARD`, `SPOP`, `SRANDMEMBER`, `SUNION`, `SINTER`, `SDIFF`, `SUNIONSTORE`, `SINTERSTORE`, `SDIFFSTORE`, `SMOVE`, `SSCAN`
* **Streams:** `XADD` (`MAXLEN`/`MINID`), `XLEN`, `XRANGE`, `XREVRANGE`, `XDEL`, `XTRIM`, `XREAD` (`BLOCK`), `XGROUP`, `XREADGROUP`, `XACK`, `XPENDING`, `XCLAIM`, `XINFO`
* **Pub/Sub:** `SUBSCRIBE`, `UNSUBSCRIBE`, `PSUBSCRIBE`, `PUNSUBSCRIBE`, `PUBLISH`, `PUBSUB`
* **Multi-core Lua 5.1:** `EVAL`, `EVALSHA`, `EVAL_RO`, `EVALSHA_RO`, `SCRIPT LOAD|EXISTS|FLUSH` (`cjson`, `bit`, cooperative timeout)
* **Transactions:** `MULTI`, `EXEC`, `DISCARD`, `WATCH`, `UNWATCH` (including `EXECABORT` and discard on `RESET`/disconnect)
* **ACLs:** `ACL SETUSER|DELUSER|LIST|GETUSER|WHOAMI|CAT`, `AUTH <user> <pass>` (`~prefix:*` isolation enforced even inside `EVAL`/`redis.call`)
* **Forkless replication:** `REPLICAOF`, `REPLICAOF NO ONE`, `WAIT`, `INFO replication`
* **Cluster Mode:** `CLUSTER NODES|SLOTS|SHARDS|INFO|MYID|MEET|ADDSLOTS|ADDSLOTSRANGE|DELSLOTS|REPLICATE|SETSLOT|FAILOVER|KEYSLOT|COUNTKEYSINSLOT|GETKEYSINSLOT`, `ASKING`, `MIGRATE`
* **Keys:** `DEL`, `UNLINK`, `EXISTS`, `TOUCH`, `EXPIRE`/`PEXPIRE`/`EXPIREAT`/`PEXPIREAT` (`NX`/`XX`/`GT`/`LT`), `TTL`, `PTTL`, `EXPIRETIME`, `PEXPIRETIME`, `PERSIST`, `TYPE`, `KEYS`, `SCAN` (`TYPE`), `RANDOMKEY`, `RENAME`, `RENAMENX`, `DBSIZE`, `FLUSHDB`, `FLUSHALL`
* **Prefix-Aware Engine:** `PREFIX.DEL`, `PREFIX.BUMP`, `PREFIX.CONFIG SET/GET/DEL`, `PREFIX.INFO`, `INFO prefixes`
* **Stale-While-Revalidate (SWR):** `SW.SET` (`SOFT`/`HARD`/`LEASE`), `SW.GET` (`fresh`/`refresh`/`stale`/`miss`)
* **Tiered Storage:** `--spill-dir`, `INFO tiered` and `crabcache_tiered_*` metrics on `/metrics`
* **Persistence:** `SAVE`, `BGSAVE`, `LASTSAVE`, `BGREWRITEAOF`, `SHUTDOWN [SAVE|NOSAVE]`
* **Connection and server:** `PING`, `ECHO`, `SELECT 0`, `QUIT`, `RESET`, `AUTH`, `HELLO 2|3`, `CLIENT`, `COMMAND`, `CONFIG GET/SET/RESETSTAT`, `INFO`, `TIME`, `MEMORY USAGE`

**What does NOT exist yet (known limits):**
- Modules/specialized types: `Bitmaps`, `HyperLogLog`, `Geospatial`, `RedisJSON`, `RediSearch`, `TimeSeries`, `Bloom/Cuckoo` and `FCALL` (Redis Functions).
- Multiple DBs (`SELECT 1..15` — only `SELECT 0`), `CLIENT TRACKING`, `SORT`, `DUMP`/`RESTORE` in Redis's RDB format, and a dedicated Sentinel.

---

## Configuration

Every option can come from the command line or from an environment variable (`crabcache --help`):

| Flag | Variable | Default | Description |
|---|---|---|---|
| `--bind` | `CRABCACHE_BIND` | `127.0.0.1` | Use `0.0.0.0` only with `--requirepass`/ACL or a firewall |
| `--protected-mode` | `CRABCACHE_PROTECTED_MODE` | `true` | Refuse to start on a non-loopback bind without `--requirepass` (or TLS-only mTLS) |
| `--port` | `CRABCACHE_PORT` | `6379` | RESP TCP port. With `--tls-port > 0` and no explicit `--port`, only TLS opens |
| `--tcp-backlog` | `CRABCACHE_TCP_BACKLOG` | `4096` | `listen()` backlog for TCP, TLS and metrics (min. `128`) |
| `--tls-port` | `CRABCACHE_TLS_PORT` | `0` | Native TLS port (`rustls`, zero OpenSSL) |
| `--tls-cert-file` / `--tls-key-file` / `--tls-ca-cert-file` | `CRABCACHE_TLS_*` | — | PEM certificate, private key and optional CA (mTLS) |
| `--metrics-port` / `--metrics-bind` | `CRABCACHE_METRICS_*` | `0` / `127.0.0.1` | HTTP endpoint for `/metrics` (Prometheus) and `/healthz`. In Docker, set `--metrics-bind 0.0.0.0` to publish it |
| `--threads` / `--io-conns-per-thread` | `CRABCACHE_THREADS` / `...` | # of CPUs / `32` | I/O threads with adaptive activation |
| `--shards` | `CRABCACHE_SHARDS` | `64 × threads` | Independent in-memory shards |
| `--maxmemory` / `--maxmemory-rss` | `CRABCACHE_MAXMEMORY*` | `0` (no limit) | Accounted memory limit and real OS RSS guard |
| `--maxmemory-policy` / `--maxmemory-samples` | `CRABCACHE_MAXMEMORY_*` | `noeviction` / `5` | `allkeys-lru`, `allkeys-lfu`, `allkeys-random` |
| `--requirepass` / `--maxclients` | `CRABCACHE_*` | — / `10000` | Password for the `default` user and connection limit |
| `--timeout` | `CRABCACHE_TIMEOUT` | `300` | Close idle connections after N seconds (`0` disables; `SUBSCRIBE` clients are exempt) |
| `--compression` / `--compression-algorithm` | `CRABCACHE_COMPRESSION*` | off / `auto` | CrabPack v2 (`auto`, `zstd` or `lz4`) |
| `--compression-min-idle` / `--compression-min-size` | `CRABCACHE_COMPRESSION_*` | `60` / `64` | Eligibility criteria for compression |
| `--compression-latency-target-us` | `CRABCACHE_COMPRESSION_LATENCY_TARGET_US` | `500` | Target latency (µs) for adaptive back-off |
| `--dir` / `--dbfilename` / `--save` | `CRABCACHE_*` | `.` (`/data` in Docker) / `dump.crab` / empty | Directory, snapshot file name and auto-save rules |
| `--enable-protected-configs` | `CRABCACHE_ENABLE_PROTECTED_CONFIGS` | `no` | Allow `CONFIG SET dir`/`dbfilename` at runtime: `no`, `local` or `yes` |
| `--appendonly` / `--appendfsync` / `--aof-compact-on-save` | `CRABCACHE_*` | `false` / `everysec` / `true` | *Forkless* WAL and automatic post-snapshot compaction |
| `--spill-dir` / `--spill-max-bytes` / `--spill-min-size` | `CRABCACHE_SPILL_*` | empty / `0` / `256` | Tiered Storage RAM → CrabPack → NVMe/disk |
| `--lua-time-limit` | `CRABCACHE_LUA_TIME_LIMIT` | `5000` | Cooperative timeout (ms) for Lua scripts |
| `--replicaof` / `--replica-read-only` / `--repl-backlog-size` | `CRABCACHE_*` | — / `true` / `1mb` | 100% *forkless* Primary → Replica replication |
| `--cluster-enabled` / `--cluster-secret` / `--cluster-node-timeout` | `CRABCACHE_CLUSTER_*` | `false` / — / `15000` | Cluster Mode (16,384 slots, gossip and failover). The secret is required and must match on every node |

---

## How It Works

* **Thread-per-core:** each I/O thread has its own runtime and its own `epoll`/`kqueue`. A connection lives on the same thread without migrating, and pipelined batches go out in a single `write()`.
* **Shards + 16-byte `Entry`:** each key takes exactly 16 bytes in fixed blocks (`Chunked`, no `Vec` reallocations) + a single contiguous allocation holding the key, value and optional TTL.
* **100% *forkless*:** `.crab` snapshots, `BGREWRITEAOF` and replication full-sync use an epoch + per-shard pre-image, avoiding `fork()` *Copy-on-Write* spikes.
* **Incremental parser** with the same protocol limits as Redis (`--proto-max-bulk-len`, `--client-query-buffer-limit`).

Full details in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and the [Interactive Guide](https://rogerfelipensk.github.io/crabcache/) (both in Portuguese for now).

---

## Tests, Chaos & Reproducibility

```bash
# Full suite (unit, integration, persistence, Lua, replication, cluster and differential vs Redis)
cargo nextest run --release

# Condensed hardening/chaos test in Rust
cargo test --release --test hardening_chaos -- --ignored --nocapture

# Distributed multi-node suite (6-node cluster + partitioning TCP proxy + crash loop)
python3 scripts/chaos/run_hardening.py --profile quick --out-dir /tmp/crabcache-hardening-run

# Local Lua head-to-head benchmark vs Redis
python3 scripts/bench-lua.py --repeats 5

# Verify the consistency of published reports and charts (run in CI)
python3 scripts/report-read-analysis.py --check
python3 scripts/gen-charts-v013.py --check
```

CI runs `fmt`, `clippy -D warnings`, an MSRV build (Rust 1.99), the full test suite on Linux and macOS (with `CRABCACHE_REQUIRE_REDIS=1` and `100` differential seeds), `cargo audit`, document/chart validation and a Docker image smoke test. Instructions for long-running soaks (1h–12h on Linux/AWS) are in [docs/HARDENING.md](docs/HARDENING.md).

---

## Migrating from 0.1

| 0.1 | 0.2+ |
|---|---|
| Custom text protocol (`PUT k v`) and the `crabcache-client-js` client | Redis protocol: use any Redis client (`SET k v`) |
| Port `8000` / metrics on `9090` | Port `6379` / optional `--metrics-port` (`/metrics` + `/healthz`) |
| `CRABCACHE_BIND_ADDR` / `CRABCACHE_SERVER_TYPE` | `CRABCACHE_BIND` (listens on `127.0.0.1` by default) |

## Roadmap

1. **Complete Interactive Guide (Modules 2–5):** extend the GitHub Pages simulator with CrabPack v2, *forkless* persistence/SWR, Lua/Streams/ACL and a visual Cluster Mode (16,384 slots + failover).
2. **Multi-hour distributed soak on Linux/AWS:** run `scripts/chaos/run_hardening.py --profile soak` (1h–12h) on EC2 with real `tc netem` and publish the report.
3. **Structured JSON queries:** partial queries (`JSON.GET user:1 $.email`) integrated with CrabPack without decompressing the whole object.
4. **Per-shard slabs and inline short strings:** further reduce allocation overhead for small values.

## Contributing

Contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md), and report security issues privately as described in [SECURITY.md](SECURITY.md).

## License

MIT. See [LICENSE](LICENSE).
