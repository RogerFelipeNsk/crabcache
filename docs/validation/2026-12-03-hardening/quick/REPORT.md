# CrabCache Hardening & Chaos Report

- **Overall Verdict**: `PASS`
- **Profile**: `quick`
- **Platform**: `Darwin 27.2.0 (arm64)`
- **Total Duration**: `86.68s`

## Scenario Results

| Scenario | Status | Duration (s) | Key Invariants |
|---|---|---:|---|
| 1. Rolling Chaos (6-node 3P+3R) | `PASS` | 51.35 | rounds=3, acked_verified=63, failover_ms=[1230.7, 1237.7, 1122.2] |
| 2. Proxy Partition & Resync | `PASS` | 8.22 | keys=2085, partial_ok=1, full_overflow=1 |
| 3. Persistence + Compaction + Crash | `PASS` | 27.08 | rounds=3, chk_verified=18, storm_checked=100 |

## RSS Summary (KiB)

### scenario_1 (peak: 55568 KiB)

| Node | Samples | Start KiB | Peak KiB | End KiB | Delta KiB |
|---|---:|---:|---:|---:|---:|
| `n0` | 35 | 5872 | 36080 | 17904 | 12032 |
| `n1` | 35 | 5824 | 48000 | 21840 | 16016 |
| `n2` | 35 | 5824 | 55568 | 22144 | 16320 |
| `n3` | 35 | 5632 | 48704 | 48704 | 43072 |
| `n4` | 35 | 5632 | 55392 | 55392 | 49760 |
| `n5` | 35 | 5648 | 26432 | 26432 | 20784 |

### scenario_2 (peak: 27392 KiB)

| Node | Samples | Start KiB | Peak KiB | End KiB | Delta KiB |
|---|---:|---:|---:|---:|---:|
| `s2_primary` | 3 | 25264 | 27392 | 27392 | 2128 |
| `s2_replica` | 3 | 5536 | 7936 | 7936 | 2400 |

### scenario_3 (peak: 38736 KiB)

| Node | Samples | Start KiB | Peak KiB | End KiB | Delta KiB |
|---|---:|---:|---:|---:|---:|
| `s3_persist` | 7 | 5024 | 38736 | 20464 | 15440 |
