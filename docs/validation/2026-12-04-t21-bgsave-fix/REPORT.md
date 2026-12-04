# CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção

- **Data:** `2026-12-04`
- **Branch / Commit gravado pelo harness:** `perf/bgsave-tail-latency-fix` (`559cd27b667241dbad6a48bc8e0fce3eec793d0c`)
- **Proveniência do binário:** worktree `crabcache-bgsave-fix` com o rewrite do WAL **ainda não commitado** nesse hash. SHA-256 `bbcb481392f87f7ec690cde46c5cdf047ce7c428cb5d0937ba4cee6622b28209` (`5 632 776` B). O código correspondente entrou em `c3bcd74`. **Não** tratar `559cd27` como tree limpo deste binário.
- **OS / Arch:** `macOS-27.2.1-arm64-arm-64bit` (`arm64`, `10` CPUs)
- **CPU:** `Apple M1 Pro`
- **CrabCache:** `crabcache 0.13.0` (`target/release/crabcache`, SHA-256 `bbcb481392f87f7ec690cde46c5cdf047ce7c428cb5d0937ba4cee6622b28209`)
- **Redis:** `Redis server v=8.10.2 sha=00000000:1 malloc=libc bits=64 build=764b3e45065a66fb`
- **Harness:** `scripts/bench-prod-pains.py` (Python stdlib + binários locais)

> Nota de transparência: bateria executada localmente em loopback (`127.0.0.1`) no mesmo host (`malloc=libc` no Redis Homebrew macOS). Todos os resultados — incluindo vitórias do Redis, regressões vs o run de `2026-12-03` e o facto de o stall de cauda ter sido **atenuado, não eliminado** — estão reportados abaixo.

## T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`)

| Métrica | CrabCache (`appendonly` + `everysec` + `aof-compact-on-save`) | Redis 8 (`appendonly` + `everysec`) |
| --- | ---: | ---: |
| Throughput `80/20` (ops/s) | 773,559 [770,350–776,796] | 615,306 [610,686–616,923] |
| Latência geral `memtier` P50 / P99 (ms) | 0.92 / 1.11 | 0.78 / 1.39 |
| Sonda P99 fora do `BGSAVE` (ms) | 1.969 [1.950–2.019] | 1.701 [1.678–1.794] |
| Sonda P50 / P99 **durante `BGSAVE`** (ms) | 0.972 / **2.467** | 0.626 / **3.579** |
| Sonda Máx durante `BGSAVE` (ms) | 20.023 [18.982–20.654] | 6.851 [6.505–7.064] |
| Duração `BGSAVE` (ms) | 317.7 [313.6–325.8] | 195.2 [176.3–212.6] |
| Pico RSS (MiB) | 237.9 | 215.4 |
| Snapshot após `BGSAVE` (MiB) | 77.71 | 3.90 |
| WAL logo após `BGSAVE` (MiB) | 24.75 | n/a (AOF separado) |
| WAL / AOF dir ao fim da carga (MiB) | 285.20 | 26.96 |
| Restart / Recovery até `DBSIZE=150k` (ms) | 1399.5 [1386.2–1408.7] | 295.7 [259.8–331.4] |

- **Veredito T21 (pós-fix):** o stall de ~1 s **saiu**; o P99 da sonda durante `BGSAVE` caiu de `17.258` para **`2.467` ms** e o máximo de `1068.970` para **`20.023` ms**. Isso **atenua** a contenção do WAL, **não elimina** o efeito no vizinho (Redis máx **`6.851` ms**, duração **`195.2` vs `317.7` ms**). Neste run, CrabCache ganha throughput (`773,559` vs `615,306 ops/s`) e P99 geral (`1.11` vs `1.39 ms`). O P99 da sonda (`2.467` vs Redis `3.579 ms`) **não** deve ser lido como vitória estável contra Redis: no run de `2026-12-03` o Redis estava em **`2.500` ms**. Redis continua à frente em recovery (`295.7` vs `1399.5 ms`), snapshot (`3.90` vs `77.71 MiB`) e máx isolado. RSS ficou próximo (`237.9` vs `215.4 MiB`).

## Comparação Antes vs Depois (`2026-12-03-prod-pains` vs `perf/bgsave-tail-latency-fix`)

| Métrica (`T21`, 3 repetições `--release`) | CrabCache Antes (`2026-12-03`) | CrabCache Depois (`2026-12-04`) | Delta | Redis 8.10.2 (`2026-12-04`) |
| --- | ---: | ---: | ---: | ---: |
| Throughput `80/20` (ops/s) | 625,863 | **773,559** | **+23.6%** | 615,306 |
| Latência geral `memtier` P99 (ms) | 1.19 | **1.11** | -6.7% | 1.39 |
| Sonda P99 fora do `BGSAVE` (ms) | 2.041 | **1.969** | -3.5% | 1.701 |
| Sonda P50 / P99 **durante `BGSAVE`** (ms) | 0.984 / **17.258** | 0.972 / **2.467** | **-85.7% (7.0x menor)** | 0.626 / 3.579 |
| Sonda Máx **durante `BGSAVE`** (ms) | **1068.970** | **20.023** | **-98.1% (53.4x menor)** | 6.851 |
| Duração `BGSAVE` (ms) | 1160.3 | **317.7** | **-72.6% (3.65x mais rápido)** | 195.2 |
| Pico RSS (MiB) | 625.2 | **237.9** | **-61.9% (-387.3 MiB)** | 215.4 |
| WAL logo após `BGSAVE` (MiB) | 19.89 | 24.75 | +24.4% | n/a |
| WAL / AOF dir ao fim da carga (MiB) | 225.84 | 285.20 | **+26.3%** | 26.96 |
| Restart / Recovery até `DBSIZE=150k` (ms) | 1152.8 | 1399.5 | **+21.4% (pior)** | 295.7 |

### Causa Raiz e Correção Aplicada
1. **Contenção no lock global do WAL (`src/persistence/mod.rs`):** `Persist::compact_wal()` mantinha `self.wal.lock()` durante toda a chamada síncrona `wal.compact(epoch)`, bloqueando `Persist::note()` no hot path de todos os `SET`s e congelando as threads de I/O (`crabcache-io-*`) que multiplexavam conexões. Substituído por `RwLock<Option<Arc<wal::Wal>>>` com `wal_handle()` clonando o `Arc` e liberando o lock imediatamente antes de `log_frame`, `rotate_for_snapshot` e `compact`.
2. **Compatação síncrona na thread escritora + canal limitado (`src/persistence/wal.rs`):** `Wal::compact()` executava `compact_file()` (com `file.sync_all()`, `read_to_end` alocando ~280 MiB, validação CRC32C, escrita de `.tmp`, `sync_all`, `rename` e `dir.sync_all()`) na única thread `crabcache-wal`, saturando o `sync_channel(4096)` em ~33 ms e travando novos `log_frame()`. Agora:
   - `Wal` usa fila não-bloqueante em lote (`Mutex<QueueState>` + `Condvar` com swap O(1) e `write_all` em lote).
   - Antes do snapshot (quando `aof-compact-on-save` ou `BGREWRITEAOF` está ativo), `rotate_for_snapshot()` renomeia `appendonly.wal` para um segmento imutável `appendonly.wal.pre.<seq>` em microssegundos e abre um novo `appendonly.wal` imediatamente.
   - Se o snapshot falhar, `appendonly.wal.pre.<seq>` permanece íntegro e é reproduzido antes de `appendonly.wal` pelo `wal::replay()` em streaming; quando o snapshot é confirmado atomicamente em disco (`*.tmp` + `fsync` + `rename` + `fsync` do diretório), `purge_pre_segments()` remove o segmento pré-snapshot sem reler nem reescrever centenas de MiB.
   - O caminho `Wal::compact()` também executa `rotate_for_snapshot()` + filtragem em streaming fora da thread `crabcache-wal`.
3. **Alocação/drop fora da trava de shard (`src/store/mod.rs`, `src/store/shard.rs`):** `SnapTrack` pré-dimensiona `visited` com `RandomState` e é descartado fora dos mutexes de shard em `Db::disarm_snapshot()`.

