# CrabCache Hardening & Chaos Report

- **Overall Verdict**: `PASS`
- **Profile**: `soak`
- **Platform**: `Darwin 27.2.0 (arm64)`
- **Total Duration**: `230.31s`

## Scenario Results

| Scenario | Status | Duration (s) | Key Invariants |
|---|---|---:|---|
| 1. Rolling Chaos (6-node 3P+3R) | `PASS` | 157.64 | rounds=4, acked_verified=84, failover_ms=[1211.7, 1184.1, 1226.3, 1102.1] |
| 2. Proxy Partition & Resync | `PASS` | 7.81 | keys=2085, partial_ok=1, full_overflow=1 |
| 3. Persistence + Compaction + Crash | `PASS` | 64.78 | rounds=4, chk_verified=24, storm_checked=100 |

## RSS Summary (KiB)

### scenario_1 (peak: 112608 KiB)

| Node | Samples | Start KiB | Peak KiB | End KiB | Delta KiB |
|---|---:|---:|---:|---:|---:|
| `n0` | 106 | 5872 | 79248 | 79248 | 73376 |
| `n1` | 106 | 5824 | 47936 | 44736 | 38912 |
| `n2` | 106 | 5856 | 53152 | 44336 | 38480 |
| `n3` | 106 | 5648 | 66576 | 66576 | 60928 |
| `n4` | 106 | 5664 | 80064 | 63056 | 57392 |
| `n5` | 106 | 5648 | 112608 | 108928 | 103280 |

### scenario_2 (peak: 21888 KiB)

| Node | Samples | Start KiB | Peak KiB | End KiB | Delta KiB |
|---|---:|---:|---:|---:|---:|
| `s2_primary` | 3 | 19760 | 21888 | 21888 | 2128 |
| `s2_replica` | 3 | 5552 | 7920 | 7920 | 2368 |

### scenario_3 (peak: 68752 KiB)

| Node | Samples | Start KiB | Peak KiB | End KiB | Delta KiB |
|---|---:|---:|---:|---:|---:|
| `s3_persist` | 9 | 5024 | 68752 | 18160 | 13136 |
