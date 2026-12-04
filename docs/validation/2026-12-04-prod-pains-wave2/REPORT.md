# CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)

- **Data:** `2026-12-04`
- **Branch / Commit gravado pelo harness:** `test/prod-pains-wave2` (`559cd27b667241dbad6a48bc8e0fce3eec793d0c`)
- **Proveniência do binário:** worktree `crabcache-pains-wave2` sobre `559cd27`. SHA-256 `d6e0da33de83f886b0c5865b3ba7639801876626ff672e99e4871fc8a68a47a9` (`5 630 840` B). Este SHA **não** é o binário do T21-fix (`bbcb4813…`, `5 632 776` B). **Não** tratar `559cd27` como identidade única dos dois relatórios de `2026-12-04`.
- **OS / Arch:** `macOS-27.2.1-arm64-arm-64bit` (`arm64`, `10` CPUs)
- **CPU:** `Apple M1 Pro`
- **CrabCache:** `crabcache 0.13.0` (`target/release/crabcache`, SHA-256 `d6e0da33de83f886b0c5865b3ba7639801876626ff672e99e4871fc8a68a47a9`)
- **Redis:** `Redis server v=8.10.2 sha=00000000:1 malloc=libc bits=64 build=764b3e45065a66fb`
- **Harness:** `scripts/bench-prod-pains-wave2.py` (100% stdlib Python + binários locais)

> Nota de transparência: bateria executada localmente em loopback (`127.0.0.1`) no mesmo host (`malloc=libc` no Redis Homebrew macOS). Todos os resultados — incluindo derrotas, spikes de latência e comportamentos de buffer do CrabCache e do Redis — estão reportados com transparência. T01 usa **500k** chaves, não os 5M do cenário original.

## T01 — Vizinho Barulhento (`KEYS *` em `500.000` chaves e `LRANGE biglist 0 -1` em `200.000` itens vs `GET` paralelo)

### Parte A: `KEYS *` em `500.000` chaves (`100 B`)

| Braço | Duração `KEYS *` (ms) | `GET` Base P50 / P99 (ms) | `GET` Durante P50 [min–max] (ms) | `GET` Durante P99 [min–max] (ms) | `GET` Durante Máx [min–max] (ms) |
| --- | ---: | ---: | --- | --- | --- |
| `crabcache_default` | 355.5 [354.3–361.5] | 0.034 / 0.079 | 6.414 [6.324–7.703] | 16.073 [15.799–17.589] | 18.498 [18.413–19.693] |
| `crabcache_spread` | 354.5 [353.2–399.0] | 0.033 / 0.070 | 0.035 [0.029–0.039] | 12.642 [12.604–20.025] | 18.938 [13.223–28.407] |
| `redis` | 388.3 [382.6–389.1] | 0.035 / 0.060 | 6.527 [6.349–6.639] | 36.610 [35.390–39.573] | 48.856 [46.395–56.445] |

### Parte B: `LRANGE biglist 0 -1` em `200.000` itens (`100 B`)

| Braço | Duração `LRANGE` (ms) | `GET` Base P50 / P99 (ms) | `GET` Durante P50 [min–max] (ms) | `GET` Durante P99 [min–max] (ms) | `GET` Durante Máx [min–max] (ms) |
| --- | ---: | ---: | --- | --- | --- |
| `crabcache_default` | 152.5 [151.9–163.0] | 0.034 / 0.063 | 3.745 [3.396–5.101] | 22.518 [20.380–47.735] | 23.372 [20.718–50.216] |
| `crabcache_spread` | 155.9 [155.8–158.1] | 0.034 / 0.071 | 0.036 [0.035–0.038] | 8.510 [6.791–11.349] | 20.433 [20.183–22.107] |
| `redis` | 154.0 [151.4–274.6] | 0.034 / 0.060 | 3.466 [0.077–3.468] | 37.612 [12.777–58.291] | 65.521 [13.685–93.932] |

- **Veredito T01:** No Redis single-thread, tanto `KEYS *` (**388.3 ms**) quanto `LRANGE 0 -1` (**154.0 ms**) bloqueiam o vizinho `GET` por toda a duração do comando (`GET` máx **48.9 ms** e **65.5 ms**). No CrabCache com colocação default (`--io-conns-per-thread 32`, `crabcache_default`), as 2 conexões caem no mesmo worker Tokio e o vizinho também sofre bloqueio integral (**18.5 ms** no `KEYS *` e **23.4 ms** no `LRANGE`). Quando as conexões são espalhadas entre threads (`--io-conns-per-thread 0`, `crabcache_spread`), `LRANGE` isola o vizinho em **P99 8.510 ms / máx 20.433 ms** (lock apenas do shard da lista), enquanto `KEYS *` ainda percorre e bloqueia todos os shards sequencialmente, gerando impacto real na cauda (**P99 12.642 ms / máx 18.938 ms**).

## T05 — Eviction Storm sob `maxmemory 64mb` (Working Set `~96 MiB` / `1,5×` RAM, Zipf `α=0.99`, `50` conns, `P=16`, `10s`)

| Braço | Throughput RPS [min–max] | `P=16` Batch P50 [min–max] (ms) | `P=16` Batch P99 [min–max] (ms) | `evicted_keys` [min–max] | `used_memory` (MiB) | `used_memory_rss` / Pico OS (MiB) |
| --- | --- | --- | --- | --- | ---: | --- |
| `crabcache_lfu` | 816,913 [708,497–877,881] | 0.892 [0.880–0.910] | 2.203 [1.085–5.101] | 652,511 [557,240–702,576] | 64.00 | 102.2 / 102.2 |
| `crabcache_lru` | 864,742 [862,354–876,801] | 0.885 [0.880–0.891] | 1.109 [1.086–1.195] | 830,507 [819,343–832,866] | 64.00 | 99.2 / 99.2 |
| `redis_lfu` | 674,564 [671,269–676,022] | 1.154 [1.150–1.157] | 1.516 [1.464–1.768] | 526,553 [520,139–526,944] | 63.64 | 76.3 / 76.3 |
| `redis_lru` | 647,923 [610,750–666,234] | 1.170 [1.170–1.200] | 2.278 [1.515–3.349] | 625,261 [584,612–642,977] | 63.57 | 76.2 / 76.2 |

- **Veredito T05:** Sob eviction storm contínua em `maxmemory 64mb` (working set Zipf de `96 MiB` de valores `1 KiB`), CrabCache atingiu **1.21×** o throughput do Redis em `allkeys-lfu` (**816,913** vs **674,564 ops/s**) e **1.33×** em `allkeys-lru` (**864,742** vs **647,923 ops/s**), mantendo `0` erros OOM e `used_memory` respeitando o teto de `64 MiB` (**64.00 MiB** LFU / **64.00 MiB** LRU vs Redis **63.64 MiB** / **63.57 MiB**). Compare também as latências `P=16` P99 e `used_memory_rss` na tabela acima para ver onde cada motor pressiona cauda ou RSS.

## T13 — Pipeline Sem Leitura / Output Buffer & Recuperação após Disconnect (`200.000` `GET`s × `1 KiB`)

| Braço | Comandos Aceitos (de `200k`) | `used_memory` Antes / Pico / Settle (MiB) | RSS Antes / Pico [min–max] / Settle (MiB) | Delta RSS Pico (MiB) | `PING` Durante P99 (ms) | `PING` Pós-Disconnect P99 / Máx (ms) | Conexões Vazadas |
| --- | ---: | ---: | --- | ---: | ---: | --- | ---: |
| `crabcache` | 76,980 [76,980–76,980] | 1.0 / 1.0 / 1.0 | 11.9 / 12.1 [12.0–12.1] / 12.1 | +0.2 | 2.288 | 0.320 / 0.328 | 0 |
| `redis` | 200,000 [200,000–200,000] | 2.2 / 199.3 / 2.2 | 8.8 / 219.9 [219.8–219.9] / 219.9 | +211.1 | 2.020 | 3.284 / 5.958 | 0 |

- **Veredito T13:** Diferença arquitetural clara: no CrabCache (`OUT_FLUSH = 64 KiB` + `write_all().await`), quando o cliente para de ler o socket, a contrapressão TCP suspende a task da conexão após **76,980** `GET`s, limitando o pico de RSS a **+0.2 MiB** (pico **12.1 MiB**). No Redis (default `client-output-buffer-limit normal 0 0 0`), o servidor lê todos os **200,000** `GET`s e acumula as respostas em RAM (`used_memory` pico **199.3 MiB**, RSS pico **219.9 MiB**, delta **+211.1 MiB**). Após o disconnect abrupto (`RST`), ambos liberaram o `used_memory` para **1.0** / **2.2 MiB** (nota: no macOS `malloc=libc`, o Redis retém páginas no RSS pós-free em **219.9 MiB** apesar de liberar o `used_memory`), fecharam com **0** / **0** conexões vazadas e apresentaram CrabCache `PING` pós-disconnect máx **0.328 ms** (< 5 ms) vs Redis **5.958 ms** (>= 5 ms; P99 **3.284 ms**).

## T16 — `BLPOP` Fan-In (`2.000` Clientes Bloqueados + Rajada `2.000` `RPUSH`)

| Braço | Tempo Total Wake (ms) [min–max] | Entrega P50 [min–max] (ms) | Entrega P99 [min–max] (ms) | Entrega Máx (ms) | RSS Idle / Bloqueado / Pós-Close (MiB) | Erros / Timeouts |
| --- | --- | --- | --- | ---: | --- | ---: |
| `crabcache` | 28.24 [28.15–32.91] | 21.03 [20.86–21.08] | 28.16 [28.07–32.83] | 28.24 | 7.6 / 95.5 / 95.7 | 0 |
| `redis` | 62.54 [56.63–64.65] | 49.05 [48.04–49.96] | 62.36 [56.56–64.47] | 62.54 | 7.3 / 43.6 / 43.9 | 0 |

- **Veredito T16:** Todos os `2.000` waiters acordaram com `2.000` itens únicos entregues e `0` erros/timeouts em todas as repetições de ambos os motores. Tempo total para acordar `2.000` clientes: CrabCache **28.24 ms** (P50 **21.03 ms**, P99 **28.16 ms**) vs Redis **62.54 ms** (P50 **49.05 ms**, P99 **62.36 ms**). Em contrapartida, o footprint RSS com `2.000` conexões bloqueadas foi maior no CrabCache (**95.5 MiB** vs **43.6 MiB** no Redis) devido ao overhead por conexão/task Tokio.

