# CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção

- **Data:** `2026-12-03`
- **Branch / Commit:** `test/prod-pains-benchmarks` (`b701f073a3340ef1ba5658bf11c917a6e69db707`)
- **OS / Arch:** `macOS-27.2.1-arm64-arm-64bit` (`arm64`, `10` CPUs)
- **CPU:** `Apple M1 Pro`
- **CrabCache:** `crabcache 0.13.0` (`target/release/crabcache`, SHA-256 `580dfac66537fcee535c8cba33bd751abe8e8aa759886a5dcfec1292dda60746`)
- **Redis:** `Redis server v=8.10.2 sha=00000000:1 malloc=libc bits=64 build=764b3e45065a66fb`
- **Harness:** `scripts/bench-prod-pains.py` (Python stdlib + binários locais)

> Nota de transparência: bateria executada localmente em loopback (`127.0.0.1`) no mesmo host (`malloc=libc` no Redis Homebrew macOS). Todos os resultados — incluindo vitórias do Redis e limitações arquiteturais do CrabCache — estão reportados abaixo.

## T03 — Isolamento de Lua Longo (`~50 ms` em `key:A` vs `GET` paralelo em `key:B` e `key:A`)

Script Lua busy-loop calibrado para ~`50 ms` por chamada sobre `KEYS[1] = key:A` rodando em loop contínuo enquanto 1 cliente paralelo mede `GET key:B` (chave distinta) e `GET key:A` (mesma chave), além de uma segunda sonda `EVALSHA` leitura em `key:B` vs `key:A` para testar `KeyLockStripes` diretamente.

| Braço | Lua P50 (ms) | `GET key:B` P50 [min–max] (ms) | `GET key:B` P99 [min–max] (ms) | `GET key:B` Máx (ms) | `GET key:A` P50 / P99 (ms) | `EVALSHA key:A` P50 (ms) |
| --- | ---: | --- | --- | ---: | --- | ---: |
| `crabcache_spread` | 50.41 | 0.179 [0.174–0.246] | 0.279 [0.231–2.369] | 4.441 | 0.128 / 0.190 | 48.729 |
| `crabcache_default` | 50.56 | 50.635 [49.547–61.416] | 53.160 [50.385–91.807] | 53.635 | 50.507 / 52.158 | 50.675 |
| `redis` | 50.21 | 50.007 [49.689–60.991] | 51.326 [50.613–109.382] | 52.785 | 50.014 / 51.328 | 49.740 |

- **Veredito T03:** Com pool de VMs e distribuição entre threads (`crabcache_spread`, `--threads 4 --io-conns-per-thread 1`), `GET key:B` fica isolado em **0.279 ms** P99 (vs **51.326 ms** no Redis single-thread). Dois achados importantes aparecem com transparência: (1) com o default `--io-conns-per-thread 32` e apenas 2 conexões (`crabcache_default`), ambas caem no mesmo worker Tokio e o Lua bloqueia o evento da thread (**53.160 ms** P99); (2) `KeyLockStripes` serializa Lua-vs-Lua na mesma chave (`EVALSHA key:A` P50 = **48.729 ms**), enquanto `GET key:A` direto só trava brevemente o shard (**0.190 ms** P99).

## T09 — Hotkey Nativo (`INCR hot:counter` 100% na mesma chave, 50 conns, `P=16`)

| Braço | Median RPS [min–max] | Ratio vs Redis Default | P50 [min–max] (ms) | P99 [min–max] (ms) | CPU (s) |
| --- | --- | ---: | --- | --- | ---: |
| `crabcache` | 896,861 [598,802–1,081,081] | 0.955x | 0.191 [0.143–0.215] | 11.279 [10.351–16.943] | 0.170 |
| `redis_default` | 938,967 [909,091–980,392] | 1.000x | 0.519 [0.495–0.567] | 2.551 [2.391–2.687] | 0.180 |
| `redis_tuned` | 1,015,228 [938,967–1,030,928] | 1.081x | 0.463 [0.399–0.487] | 2.799 [1.463–2.831] | 0.320 |

- **Veredito T09:** Vencedor na mediana: **`redis_tuned`**. Contagem final validada `hot:counter == 200.000` em todas as repetições (`0` perdas). Sob contenção extrema de escrita numa única chave/shard, o paralelismo entre threads é limitado pelo lock do shard quente (vs pipeline/parsing paralelo).

## T19 — Overhead de TLS (`rustls` nativo vs TCP; Redis OpenSSL TLS vs TCP, 20 conns, `P=16`)

| Braço | `SET` RPS [min–max] | `SET` P50 / P99 (ms) | `GET` RPS [min–max] | `GET` P50 / P99 (ms) | CPU (s) |
| --- | --- | --- | --- | --- | ---: |
| `crabcache_tcp` | 628,931 [501,672–804,290] | 0.263 / 1.999 | 542,496 [522,648–826,446] | 0.215 / 4.855 | 0.820 |
| `crabcache_tls` | 603,622 [488,599–847,458] | 0.263 / 1.919 | 465,116 [413,793–598,802] | 0.287 / 5.519 | 0.850 |
| `redis_tcp` | 463,678 [455,235–538,600] | 0.343 / 2.967 | 606,061 [380,711–635,593] | 0.279 / 3.863 | 0.810 |
| `redis_tls` | 471,698 [307,692–566,038] | 0.359 / 3.239 | 434,783 [409,836–459,418] | 0.351 / 5.039 | 0.990 |

- **Veredito T19:** `redis-server` local (`8.10.2`) suportou `--tls-port` (`--tls-auth-clients no`). No CrabCache (`rustls`), o TLS reduziu throughput em **4.0%** no `SET` e **14.3%** no `GET` (delta P99 `SET`: **-0.080 ms**; `GET`: **+0.664 ms**). No Redis TLS, a variação foi de **-1.7%** no `SET` (empate dentro do ruído de loopback) e **28.3%** de queda no `GET`.

## T20 — Payloads Não-JSON / Incompressíveis (`30.000` chaves ~1 KB: `rand:` + `gzip:` + `uuid_bin:`)

| Braço | Chaves | `compressed_keys` | `dicts` / `rejected` | `cost_benefit_skips` | `net_saved_bytes` | `used_memory` (B) | Erros / Mismatches |
| --- | ---: | ---: | --- | ---: | ---: | ---: | --- |
| `crabcache_pack_auto` | 30,000 | **0** | 0 / **3** | 6,541 | -120,000 | 32,396,670 | 0 / 0 |
| `crabcache_plain` | 30,000 | 0 | 0 / 0 | 0 | 0 | 32,276,670 | 0 / 0 |
| `aux_ascii_uuid` (10k texto hex) | 10,000 | 10,000 | 1 / 0 | 0 | 4,266,527 | 6,426,184 | 0 / 0 |

- **Veredito T20:** O controlador de custo-benefício recusou todos os 3 prefixos binários incompressíveis (`compressed_keys = 0`, `compression_dicts = 0`, `dicts_rejected = 3`, `cost_benefit_skips = 6,541`, `0` erros, **30.000/30.000** lidas byte a byte sem divergência). Nota transparente: `compression_net_memory_saved_bytes = -120,000` B (`4 B/chave` do access clock) e `used_memory` teve variação de **+0.372%** vs `plain` — sem inflação relevante de memória. No controle auxiliar com UUIDs em texto ASCII hex (`0-9a-f-`), o CrabPack comprimiu legitimamente **10,000/10.000** chaves (`net_saved = +4,266,527 B`).

## T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`)

| Métrica | CrabCache (`appendonly` + `everysec` + `aof-compact-on-save`) | Redis 8 (`appendonly` + `everysec`) |
| --- | ---: | ---: |
| Throughput `80/20` (ops/s) | 625,863 [463,010–639,908] | 581,412 [505,925–590,120] |
| Latência geral `memtier` P50 / P99 (ms) | 0.91 / 1.19 | 0.81 / 2.25 |
| Sonda P99 fora do `BGSAVE` (ms) | 2.041 [1.962–5.632] | 2.677 [1.686–3.437] |
| Sonda P50 / P99 **durante `BGSAVE`** (ms) | 0.984 / **17.258** | 0.683 / **2.500** |
| Sonda Máx durante `BGSAVE` (ms) | 1068.970 [1028.685–1070.497] | 8.843 [6.911–10.176] |
| Duração `BGSAVE` (ms) | 1160.3 [1159.4–1170.2] | 220.3 [206.4–309.9] |
| Pico RSS (MiB) | 625.2 | 216.2 |
| Snapshot após `BGSAVE` (MiB) | 77.71 | 3.90 |
| WAL logo após `BGSAVE` (MiB) | 19.89 | n/a (AOF separado) |
| WAL / AOF dir ao fim da carga (MiB) | 225.84 | 36.20 |
| Restart / Recovery até `DBSIZE=150k` (ms) | 1152.8 [1101.1–1186.3] | 374.0 [320.4–376.5] |

- **Veredito T21:** **Redis vence em latência de cauda durante `BGSAVE`, tamanho em disco, pico de RSS e recovery; CrabCache vence em throughput agregado e P99 geral.** Sob carga contínua `80/20`, CrabCache atingiu **625,863 ops/s** (P99 geral **1.19 ms**) vs Redis **581,412 ops/s** (P99 geral **2.25 ms**). Porém, durante o `BGSAVE` sem `fork()` (150k chaves × 512 B), a sonda no CrabCache sofreu P99 de **17.258 ms** e pico máximo de **1068.970 ms** (vs **2.500 ms** P99 e **8.843 ms** máx no Redis). O WAL do CrabCache compactou para **19.89 MiB** imediatamente após o `BGSAVE`, acumulando **225.84 MiB** nos 3,5 s finais, enquanto o Redis executou `auto-aof-rewrite` (gerando `base.rdb` comprimido com LZF em payloads repetitivos de 512 B) e fechou com **36.20 MiB**, snapshot **3.90 MiB** (vs **77.71 MiB**), pico RSS **216.2 MiB** (vs **625.2 MiB**) e recovery **374.0 ms** (vs **1152.8 ms**).

## T23 — Baseline Justo: CrabCache vs Redis Default vs Redis Tunado (`--io-threads 4 --io-threads-do-reads yes`)

50 conexões, `100 B`, `50k` chaves pré-carregadas, 3 repetições alternadas.

| Workload | CrabCache RPS [min–max] | Redis Default RPS [min–max] | Redis Tunado RPS [min–max] | CrabCache vs Redis Default | CrabCache vs Redis Tunado | P99 CC / RD / RT (ms) |
| --- | --- | --- | --- | ---: | ---: | --- |
| `SET_P16` | 1,168,224 [1,041,667–1,240,695] | 1,035,197 [889,680–1,288,660] | 1,010,101 [959,693–1,016,260] | **1.129x** | **1.157x** | 0.90 / 1.24 / 0.87 |
| `GET_P16` | 1,228,501 [1,010,101–1,265,823] | 1,305,483 [952,381–1,369,863] | 1,004,016 [986,193–1,006,036] | **0.941x** | **1.224x** | 0.86 / 1.03 / 0.85 |
| `SET_P64` | 3,289,474 [3,144,654–3,636,364] | 1,633,987 [1,540,832–1,769,912] | 1,876,173 [1,792,115–1,879,699] | **2.013x** | **1.753x** | 1.40 / 2.74 / 1.98 |
| `GET_P64` | 3,968,254 [3,144,654–4,115,226] | 2,100,840 [1,763,668–2,169,198] | 2,531,646 [2,403,846–2,544,529] | **1.889x** | **1.567x** | 1.00 / 2.11 / 1.57 |

- **Veredito T23:** Em `GET_P16`, **Redis Default vence** (`0.941x` para CrabCache: 1,305k vs 1,229k req/s), enquanto `--io-threads 4 --io-threads-do-reads yes` piora o Redis em `P=16` por overhead de dispatch e só acelera o Redis em `P=64` (`SET_P64` +14.8%, `GET_P64` +20.5%). Mesmo contra o Redis tunado, o CrabCache mantém vantagem em `P=64` (**1.753x** em `SET_P64`, **1.567x** em `GET_P64`) e nos dois braços de `P=16` vs Redis tunado.

