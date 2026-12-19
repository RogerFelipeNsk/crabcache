# Contributing to CrabCache

Thanks for your interest! Issues and pull requests are welcome in English or Portuguese.

## Getting started

You need Rust 1.99+ (the MSRV checked in CI) and, for the differential tests, `redis-server` on your `PATH`.

```bash
cargo build --release
cargo install cargo-nextest --locked   # once

# Full suite: unit, integration, persistence, Lua, replication, cluster,
# and byte-for-byte differential tests against a real Redis
CRABCACHE_REQUIRE_REDIS=1 cargo nextest run --release
cargo test --doc
```

Without `CRABCACHE_REQUIRE_REDIS=1`, the differential tests are skipped when no Redis is found. CI always sets it, so a missing Redis can never produce a green build. `CRABCACHE_DIFF_SEEDS` controls how many random command sequences are compared (CI uses 100).

Architecture notes are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Before opening a pull request

CI must pass. These are the same checks it runs:

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
CRABCACHE_REQUIRE_REDIS=1 CRABCACHE_DIFF_SEEDS=100 cargo nextest run --release --no-fail-fast
cargo audit
python3 -m unittest discover -s scripts -p 'test_*.py'
python3 scripts/report-read-analysis.py --check
python3 scripts/gen-charts-v013.py --check
```

- **Redis compatibility:** if you add or change a command, match Redis's replies byte for byte (errors included) and extend `tests/differential.rs` where possible. When Redis behaves differently across platforms, the Linux build is the reference.
- **No flaky tests:** a test that depends on timing or OS limits must hold on a loaded 3–4 core CI runner, on Linux and macOS. Run it under load locally (for example `--test-threads 3` alongside the full suite) before submitting.
- **Small, focused commits** with conventional prefixes (`feat:`, `fix:`, `perf:`, `test:`, `docs:`, `deps:`).

## Fuzzing

Four [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html) targets live in `fuzz/` (a separate crate that needs the nightly toolchain and does not affect `cargo build` or CI):

| Target | What it feeds |
|---|---|
| `resp_parser` | Arbitrary bytes to the RESP request parser, delivered in small chunks (partial frames, pipelines, inline commands, small limits). |
| `snapshot_load` | Arbitrary bytes loaded as a `.crab` snapshot. |
| `wal_replay` | Arbitrary bytes replayed as a WAL segment, including a torn tail. |
| `packed_decompress` | Arbitrary LZ4 or zstd-with-dictionary payloads and declared sizes fed to the CrabPack decompressor. |

```bash
cargo install cargo-fuzz --locked   # once
cd fuzz
mkdir -p corpus/resp_parser
cargo +nightly fuzz run resp_parser corpus/resp_parser seeds/resp_parser -- -max_total_time=120 -timeout=10 -rss_limit_mb=2048
```

`seeds/<target>` holds a few KB of committed seed inputs; `corpus/` and `artifacts/` are generated and git-ignored. Invalid input must come back as an `Err`, never a panic, an unbounded allocation or a hang. The snapshot and WAL formats end in a CRC32C, so the first byte of the input selects whether the wrapper in `src/fuzz_api.rs` repairs the checksum (to reach the structural parser) or leaves it raw.

When the fuzzer finds a crash, it writes the input to `fuzz/artifacts/<target>/`. Minimize it (`cargo +nightly fuzz tmin <target> <file>`), fix the bug, and add a regular test with the minimal input outside the fuzz crate. A weekly workflow (`.github/workflows/fuzz.yml`, also runnable by hand) fuzzes each target for 120 s; it never runs on pull requests.

## Benchmarks and performance claims

This project publishes only numbers that can be reproduced:

- Commit the raw outputs, the exact command lines, the hardware and the versions, plus a `sha256sums.txt`, under `docs/validation/` or `docs/benchmark-results/`.
- Compare against Redis on the same machine, alternating runs, and report the median and the spread.
- Report the cases where Redis wins or where a feature is only partial. A PR that removes an unfavorable result without a new measurement will not be merged.

## Reporting security issues

Please do not open a public issue. See [SECURITY.md](SECURITY.md).

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
