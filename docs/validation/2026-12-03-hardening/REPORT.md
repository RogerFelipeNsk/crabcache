# CrabCache Hardening & Chaos Validation Report (2026-12-03)

- **Branch**: `feat/hardening-chaos-suite`
- **Platform**: `Darwin 27.2.0 (arm64)`
- **Overall Verdict**: `PASS`
- **Artifacts**:
  - [tests-release.txt](./tests-release.txt)
  - [quick/REPORT.md](./quick/REPORT.md) & [quick/summary.json](./quick/summary.json)
  - [soak-5m/REPORT.md](./soak-5m/REPORT.md) & [soak-5m/summary.json](./soak-5m/summary.json)
  - [summary.json](./summary.json)
  - [sha256sums.txt](./sha256sums.txt)

---

## Stage 1 — Static Analysis & Rust Release Tests (`tests-release.txt`)

| Check | Result | Details |
|---|---|---|
| `cargo fmt --all --check` | `PASS` | exit 0 |
| `cargo clippy --all-targets -- -D warnings` | `PASS` | exit 0 |
| `cargo test --release --test cluster` | `PASS` | 4 passed, 0 failed (`0.83s`) |
| `cargo test --release --test persistence` | `PASS` | 10 passed, 0 failed (`52.76s`) |
| `cargo test --release --test replication` | `PASS` | 5 passed, 0 failed (`8.55s`) |
| `cargo test --release --test hardening_chaos -- --ignored --nocapture` | `PASS` | 1 passed, 0 failed (`12.15s` test / `12.41s` wall) |

---

## Stage 2 — Quick Profile (`quick/`, `86.68s`)

| Scenario | Status | Duration (s) | Key Invariants |
|---|---|---:|---|
| 1. Rolling Chaos (6-node `3P+3R`) | `PASS` | 51.35 | 3 `SIGKILL` rounds (`n0`, `n1`, `n2`), failover `[1230.7, 1237.7, 1122.2] ms`, `63/63` `WAIT 1` acked keys verified (`0` lost), `672` bg keys checked (`0` corrupt), `errors_nonfatal=0`, peak RSS `55568 KiB` |
| 2. Proxy Partition & Resync | `PASS` | 8.22 | `2085/2085` keys verified (CrabPack + all 6 types), `partial_resyncs_ok=1`, `full_resyncs_after_overflow=1`, `partitions_injected=2`, `rsts_injected=5`, peak RSS `27392 KiB` |
| 3. Persistence + Compaction + Crash | `PASS` | 27.08 | 3 `SIGKILL` rounds under `BGSAVE`/`BGREWRITEAOF` + WAL `everysec`, `18/18` checkpoint keys verified, `100` storm keys checked (`0` corrupt), peak RSS `38736 KiB` |

### Quick Scenario 1 Op Breakdown
- `string`: `89,758` | `hash`: `89,358` | `list`: `89,802` | `set`: `89,389` | `zset`: `89,722` | `stream`: `90,350` | `xack`: `90,350` | `evalsha`: `89,279` | `wait1_acked`: `63`

---

## Stage 3 — Extended Soak (`soak-5m/`, `--duration-secs 300`, `230.31s`)

| Scenario | Status | Duration (s) | Key Invariants |
|---|---|---:|---|
| 1. Rolling Chaos (6-node `3P+3R`) | `PASS` | 157.64 | 4 rotating `SIGKILL` rounds (`n0->n3`, `n1->n4`, `n2->n5`, `n3->n0`), failover `[1211.7, 1184.1, 1226.3, 1102.1] ms`, `84/84` `WAIT 1` acked keys verified (`0` lost), `672` bg keys checked (`0` corrupt), `cluster_state:ok` & `cluster_slots_fail:0`, `errors_nonfatal=0`, peak RSS `112608 KiB` |
| 2. Proxy Partition & Resync | `PASS` | 7.81 | `2085/2085` keys verified, `partial_resyncs_ok=1`, `full_resyncs_after_overflow=1`, `partitions_injected=2`, `rsts_injected=5`, `bytes_s2c=786216`, peak RSS `21888 KiB` |
| 3. Persistence + Compaction + Crash | `PASS` | 64.78 | 4 `SIGKILL` rounds under `BGSAVE`/`BGREWRITEAOF` + WAL `everysec`, `24/24` checkpoint keys verified, `100` storm keys checked (`0` corrupt), `dump.crab` `85460–87893 B`, `wal` `8.7–12.7 MB`, peak RSS `68752 KiB` |

### Soak Scenario 1 Op Breakdown
- `string`: `322,978` | `hash`: `321,853` | `list`: `322,364` | `set`: `322,655` | `zset`: `322,557` | `stream`: `322,901` | `xack`: `322,901` | `evalsha`: `322,318` | `wait1_acked`: `84`

### Soak Scenario 1 RSS Curve (OS RSS KiB over `106` samples, `0s → 158s`)
- `n0`: `5872 → 20800 (39s) → 26960 (79s) → 38704 (118s) → 79248 (158s, promoted back to primary in round 4)`
- `n1`: `5824 → 32432 (39s) → 34352 (79s) → 44464 (118s) → 44736 (158s)`
- `n2`: `5856 → 31728 (39s) → 40352 (79s) → 49232 (118s) → 44336 (158s)`
- `n3`: `5648 → 24544 (39s) → 60528 (79s) → 62560 (118s) → 66576 (158s)`
- `n4`: `5664 → 12480 (39s) → 43760 (79s) → 77840 (118s) → 63056 (158s)`
- `n5`: `5648 → 12336 (39s) → 19952 (79s) → 67888 (118s) → 108928 (158s, peak 112608)`

---

## Invariant Verification Checklist

- [x] `0` corrupted keys across all 6 data types + `EVALSHA` in quick & soak runs
- [x] `0` `WAIT 1`-acked keys lost across all rolling `SIGKILL` failovers (`63/63` quick, `84/84` soak)
- [x] Multi-round rotating primary `SIGKILL` quorum validated (`4` rounds in soak, confirming `primary_count()` fix) with `cluster_state:ok` and `cluster_slots_fail:0`
- [x] Both partial resync (`+CONTINUE`) and forkless `.crab` + CrabPack full resync (`+FULLRESYNC`) confirmed via TCP chaos proxy
- [x] `0` `.crab` or WAL corruption across `3` (quick) + `4` (soak) `SIGKILL` crash loops
- [x] Bounded RSS across all nodes (max peak `112608 KiB` under ~2.58M mixed cluster ops)
- [x] Zero personal home-directory paths and zero credentials in validation artifacts
