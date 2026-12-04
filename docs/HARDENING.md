# CrabCache Distributed Hardening & Chaos Suite

Reproducible soak and distributed fault-injection validation for CrabCache Cluster Mode, forkless `.crab` + CrabPack replication, persistence (`BGSAVE` + WAL + `BGREWRITEAOF`), multi-tenant ACLs, Lua 5.1 (`EVALSHA`), and Streams (`XREADGROUP`/`XACK`).

All local tests run unprivileged (no `root`, `sudo`, `tc`, or `iptables` required) on both macOS and Linux.

---

## Components

1. **Async TCP Fault-Injection Proxy (`scripts/chaos/net_chaos_proxy.py`)**
   - Stdlib `asyncio` TCP proxy supporting multiple named routes.
   - Injects **latency + jitter** (`--delay-ms`, `--jitter-ms`) while preserving stream ordering.
   - Simulates **network partitions** (`mode=partition`, severing active links with TCP `RST`/`FIN` and blocking reconnects) and **silent blackholes** (`mode=blackhole`, dropping or pausing forwarding without `FIN`/`RST`).
   - Supports abrupt **TCP RST** (`SO_LINGER(1, 0)`) bursts via CLI timers or HTTP/JSON control API (`--control host:port`).
   - Exposes `ChaosProxyManager` for direct in-process orchestration.

2. **Multi-Node Chaos & Soak Orchestrator (`scripts/chaos/run_hardening.py`)**
   - Supports `--profile quick` (~2 min) and `--profile soak` (`--duration-secs 3600`+).
   - Produces structured `summary.json` and `REPORT.md` in `--out-dir`, returning exit code `0` only on strict `PASS`.

3. **Condensed Rust Integration Test (`tests/hardening_chaos.rs`)**
   - Marked `#[ignore]` so standard `cargo test` stays fast.
   - Exercises replication partial/full resync with CrabPack, persistence + compaction crash recovery (`SIGKILL`), and multi-round rolling cluster failover.

---

## Running Locally (`--profile quick`)

Run the full ~2-minute hardening suite locally (auto-builds release binary unless `--skip-build` is passed):

```bash
python3 scripts/chaos/run_hardening.py --profile quick --out-dir /tmp/crabcache-hardening-run
```

Run only specific scenarios (e.g., Scenario 2 only):

```bash
python3 scripts/chaos/run_hardening.py --profile quick --scenarios 2 --out-dir /tmp/crabcache-hardening-s2
```

Run the condensed Rust integration test (~30s):

```bash
cargo test --release --test hardening_chaos -- --ignored --nocapture
```

---

## Running Long-Duration Soaks on Linux / AWS (`--profile soak`)

For 1h–12h continuous soak runs on Linux/AWS EC2:

```bash
# Build release binary once
cargo build --release

# 1-hour soak
nohup python3 scripts/chaos/run_hardening.py \
  --profile soak \
  --duration-secs 3600 \
  --skip-build \
  --out-dir ./hardening-soak-1h \
  > ./hardening-soak-1h.log 2>&1 &

# 12-hour overnight soak
nohup python3 scripts/chaos/run_hardening.py \
  --profile soak \
  --duration-secs 43200 \
  --skip-build \
  --out-dir ./hardening-soak-12h \
  > ./hardening-soak-12h.log 2>&1 &
```

### Optional Linux Kernel Network Chaos (`tc netem`)

`net_chaos_proxy.py` requires no privileges and handles TCP-level latency, jitter, blackholes, partitions, and abrupt `RST`s portably across macOS and Linux. On dedicated Linux test hosts where `CAP_NET_ADMIN` / `sudo` is available and you also want kernel packet-level loss/reordering on loopback or NIC interfaces:

```bash
# Example: add 30ms ± 10ms delay and 1% packet loss on eth0 (requires root/sudo)
sudo tc qdisc add dev eth0 root netem delay 30ms 10ms distribution normal loss 1%

# Inspect / remove rule when finished
sudo tc qdisc show dev eth0
sudo tc qdisc del dev eth0 root
```

---

## Standalone Proxy CLI Examples

```bash
# Inject +50ms ± 30ms latency with an HTTP/JSON control endpoint
python3 scripts/chaos/net_chaos_proxy.py \
  --route repl=127.0.0.1:17000->127.0.0.1:6379 \
  --delay-ms 50 --jitter-ms 30 \
  --control 127.0.0.1:18080

# Trigger an abrupt RST, partition, or heal via control API
curl -s -X POST http://127.0.0.1:18080/rst -d '{"route":"repl"}'
curl -s -X POST http://127.0.0.1:18080/partition -d '{"route":"repl"}'
curl -s -X POST http://127.0.0.1:18080/heal -d '{"route":"repl"}'
```

---

## Scenarios & Guaranteed Invariants

### Scenario 1 — Rolling Chaos in 6-Node Cluster (`3P + 3R`)
- **Workload**: Continuous multi-tenant ACL (`tenant_a`, `tenant_b`, `ro_user`) traffic across all 6 data types (`String`, `Hash`, `List`, `Set`, `ZSet`, `Stream` + `XREADGROUP`/`XACK`) and `EVALSHA` Lua scripts, plus `WAIT 1` checkpoints across all 3 slot shards.
- **Faults**: Rotating `SIGKILL` across different primaries, automatic failover, dead node restart and re-join as replica (`CLUSTER MEET` + `CLUSTER REPLICATE`).
- **Invariants**:
  - `0` corrupted keys across all data types
  - `0` `WAIT 1`-acked keys lost across failovers
  - `cluster_state:ok` and `cluster_slots_fail:0` after each round's re-convergence
  - Multi-tenant ACL isolation (`-NOPERM` on cross-tenant / write-on-readonly attempts)
  - Bounded process RSS across rounds (tracked in `summary.json` and `REPORT.md`)

### Scenario 2 — Network Partition & Partial/Full Resync (Primary ↔ Replica via Proxy)
- **Workload**: CrabPack-compressed dictionary dataset (`--compression-algorithm auto`) + all 6 data types + `WAIT 1` checkpoints through `net_chaos_proxy.py`.
- **Faults**:
  1. Latency/jitter injection (`+25ms ± 15ms`) under active replication.
  2. Short partition within `--repl-backlog-size 128kb`.
  3. Abrupt TCP `RST` bursts during active WAL streaming.
  4. Long partition overflowing the 128 KiB circular backlog (> 256 KiB written while partitioned).
- **Invariants**:
  - Short partition recovers via **partial resync** (`sync_partial_ok` increments, `sync_full` stays unchanged).
  - Long partition recovers via **forkless `.crab` + CrabPack full resync** (`sync_full` increments).
  - `100%` key and collection integrity on replica after healing.

### Scenario 3 — Persistence + Compaction + Crash Loop
- **Workload**: Mixed 6-type continuous writes (`--save "5 1" --appendonly true --appendfsync everysec`).
- **Faults**: Repeated `SIGKILL` under active writes and concurrent `BGSAVE` / `BGREWRITEAOF` compaction.
- **Invariants**:
  - Clean startup on every restart (`0` `.crab` snapshot or WAL replay corruption).
  - `100%` retention of durable checkpoints (`BGSAVE` / `BGREWRITEAOF` / flushed `everysec` window) across all 6 types.
  - `0` partially written or corrupted CRC-tagged values among surviving active-load keys.
