# CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória (2026-12-03)

## Ambiente, Binários e Metodologia

- **Commit / Branch:** `b5e19d4306849a49204bb33c824c1b4a95a8a586` (`docs/crabpack-v013-read-analysis`)
- **CrabCache:** `crabcache 0.13.0` (`target/release/crabcache`, SHA-256 `3240132673c53158ff4b88aa80a97c287f8d61563a9017b3cbdf178846797199`)
- **Redis Baseline:** `Redis server v=8.10.2 sha=00000000:1 malloc=libc bits=64 build=764b3e45065a66fb` (`--save "" --appendonly no`)
- **Ferramenta de Carga:** `memtier_benchmark v=2.5.1 sha=00000000:0 bits=64 libevent=2.1.13-stable openssl=OpenSSL 3.6.3 9 Jun 2026 prometheus=yes`
- **Hardware / OS:** `Apple M1 Pro` (`10` vCPUs), `macOS-27.2.1-arm64-arm-64bit`
- **Configuração:** `--threads 1` (1 thread de I/O, paridade 1:1 com Redis), loopback TCP, **3 repetições alternadas** de **4 s** por modo
- **Modos avaliados:**
  - `crabcache_plain`: CrabPack desligado
  - `crabcache_pack_auto`: `--compression --compression-algorithm auto --compression-min-idle 0`
  - `crabcache_pack_lz4`: `--compression --compression-algorithm lz4 --compression-min-idle 0`
  - `redis`: Redis 8.10.2 baseline
- **Integridade:** 100% das chaves carregadas e relidas com verificação **byte a byte** após compressão e após cada rodada (`0` mismatches, `0` misses, `0` erros de conexão).

## Datasets Determinísticos

| Dataset | Prefixo | Chaves | Payload bruto total | Média / valor | Mín / Máx (B) | SHA-256 |
|---|---|---:|---:|---:|---:|---|
| `session` (Sessão JSON) | `session:` | 100.000 | 28,36 MiB | 297,4 B | 241 / 357 | `4e6e36521303a9a2...` |
| `product` (Produto JSON) | `product:` | 100.000 | 26,80 MiB | 281,0 B | 247 / 323 | `bf5722ccbec2c571...` |
| `api` (API JSON) | `api:` | 100.000 | 30,04 MiB | 315,0 B | 190 / 441 | `71646994dc8e4fae...` |
| `api_large` (API JSON · 40 itens) | `api_large:` | 100.000 | 377,19 MiB | 3.955,1 B | 3673 / 3977 | `7a928e3bbbcc4743...` |
| `session_10k` (Sessão JSON (10k)) | `session:` | 10.000 | 2,84 MiB | 297,5 B | 243 / 355 | `cf70727ea7352edd...` |

## 1. Base Realista (`100.000` chaves/conjunto) — Latência Individual (`1` conexão) e Carga Concorrente (`48` conexões, `P=16`)

| Dataset | Configuração | GET 1-conn média / `p50` / `p99` (µs) | `48×P16` Throughput (GET/s) | `48×P16` `p50` / `p99` (µs) | CPU servidor (µs CPU/GET) |
|---|---|---:|---:|---:|---:|
| `session` (Sessão JSON) | `crabcache_plain` | 30,60 / 31,0 / 47,0 | **943.932** | 847 / 943 | 1,056 |
| `session` (Sessão JSON) | `crabcache_pack_auto` | 32,55 / 39,0 / 55,0 | **613.063** | 1.247 / 1.439 | 1,595 |
| `session` (Sessão JSON) | `crabcache_pack_lz4` | 30,59 / 31,0 / 47,0 | **929.762** | 855 / 991 | 1,074 |
| `session` (Sessão JSON) | `redis` | 31,18 / 31,0 / 55,0 | **872.937** | 887 / 1.167 | 1,146 |
| `product` (Produto JSON) | `crabcache_plain` | 30,32 / 31,0 / 47,0 | **952.060** | 831 / 927 | 1,042 |
| `product` (Produto JSON) | `crabcache_pack_auto` | 32,35 / 39,0 / 55,0 | **626.361** | 1.223 / 1.407 | 1,568 |
| `product` (Produto JSON) | `crabcache_pack_lz4` | 30,20 / 31,0 / 47,0 | **948.511** | 839 / 927 | 1,058 |
| `product` (Produto JSON) | `redis` | 31,52 / 31,0 / 55,0 | **872.378** | 887 / 1.159 | 1,144 |
| `api` (API JSON) | `crabcache_plain` | 30,56 / 31,0 / 47,0 | **945.799** | 847 / 959 | 1,058 |
| `api` (API JSON) | `crabcache_pack_auto` | 32,23 / 39,0 / 55,0 | **620.722** | 1.223 / 1.447 | 1,578 |
| `api` (API JSON) | `crabcache_pack_lz4` | 30,92 / 31,0 / 47,0 | **906.694** | 879 / 967 | 1,107 |
| `api` (API JSON) | `redis` | 31,30 / 31,0 / 47,0 | **877.545** | 879 / 1.175 | 1,139 |
| `api_large` (API JSON · 40 itens) | `crabcache_plain` | 31,81 / 31,0 / 63,0 | **309.372** | 2.447 / 3.951 | 3,206 |
| `api_large` (API JSON · 40 itens) | `crabcache_pack_auto` | 36,47 / 39,0 / 55,0 | **185.158** | 4.159 / 4.511 | 5,409 |
| `api_large` (API JSON · 40 itens) | `crabcache_pack_lz4` | 31,87 / 31,0 / 55,0 | **343.168** | 2.319 / 2.799 | 2,906 |
| `api_large` (API JSON · 40 itens) | `redis` | 32,14 / 39,0 / 47,0 | **224.414** | 3.215 / 4.895 | 4,452 |

## 2. Memória, Taxa de Compressão e Telemetria CrabPack v2 (`100.000` chaves)

| Dataset | Configuração | `used_memory` | `used_memory_rss` (macOS) | Ratio | Chaves comprimidas (Zstd / LZ4) | `net_memory_saved_bytes` | `obs_p95` / `obs_p99` (µs) |
|---|---|---:|---:|---:|---:|---:|---:|
| `session` | `crabcache_plain` | 33,41 MiB | 40,98 MiB | 1,00× | 0 | +0 B | — |
| `session` | `crabcache_pack_auto` | 14,26 MiB | 64,86 MiB | 3,52× | 100.000 (100.000 / 0) | +19.965.794 B | 1 / 3 |
| `session` | `crabcache_pack_lz4` | 33,78 MiB | 41,94 MiB | 1,18× | 92 (0 / 92) | -395.945 B | 0 / 0 |
| `session` | `redis` | 37,55 MiB | 45,52 MiB | 1,00× | 0 | — | — |
| `product` | `crabcache_plain` | 31,84 MiB | 38,19 MiB | 1,00× | 0 | +0 B | — |
| `product` | `crabcache_pack_auto` | 13,06 MiB | 63,80 MiB | 3,90× | 100.000 (100.000 / 0) | +19.580.561 B | 1 / 7 |
| `product` | `crabcache_pack_lz4` | 32,23 MiB | 39,09 MiB | 1,20× | 1 (0 / 1) | -399.957 B | 0 / 0 |
| `product` | `redis` | 36,02 MiB | 43,88 MiB | 1,00× | 0 | — | — |
| `api` | `crabcache_plain` | 34,70 MiB | 40,58 MiB | 1,00× | 0 | +0 B | — |
| `api` | `crabcache_pack_auto` | 14,40 MiB | 65,00 MiB | 3,50× | 100.000 (100.000 / 0) | +21.176.104 B | 1 / 2 |
| `api` | `crabcache_pack_lz4` | 31,10 MiB | 50,06 MiB | 1,30× | 50.671 (0 / 50.671) | +3.779.233 B | 0 / 0 |
| `api` | `redis` | 38,31 MiB | 46,48 MiB | 1,00× | 0 | — | — |
| `api_large` | `crabcache_plain` | 382,42 MiB | 398,73 MiB | 1,00× | 0 | +0 B | — |
| `api_large` | `crabcache_pack_auto` | 48,16 MiB | 444,88 MiB | 9,03× | 100.000 (100.000 / 0) | +350.383.119 B | 6 / 7 |
| `api_large` | `crabcache_pack_lz4` | 104,48 MiB | 488,98 MiB | 3,84× | 100.000 (0 / 100.000) | +291.444.666 B | 1 / 1 |
| `api_large` | `redis` | 397,64 MiB | 406,52 MiB | 1,00× | 0 | — | — |

## 3. Base Pequena (`10.000` chaves de `session`) — Controle de Economia Líquida (CrabPack v2 vs v0.3.0)

Na v0.3.0, o ensaio de 10.000 chaves usava dicionários fixos de 16 KiB sem controle de economia líquida e sem seleção adaptativa `auto`/`lz4`. Na `v0.13.0` (CrabPack v2):

| Configuração (`session_10k`) | `used_memory` | `used_memory_rss` (macOS) | Chaves comprimidas (Zstd / LZ4) | `cost_benefit_skips` | `net_memory_saved_bytes` | `48×P16` Throughput (GET/s) | CPU (µs/GET) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `crabcache_plain` | 3,33 MiB | 8,64 MiB | 0 | 0 | +0 B | **1.036.141** | 0,956 |
| `crabcache_pack_auto` | 1,42 MiB | 24,52 MiB | 10.000 (10.000 / 0) | 0 | +1.895.725 B | **695.640** | 1,412 |
| `crabcache_pack_lz4` | 3,37 MiB | 9,12 MiB | 10 (0 / 10) | 26.546 | -39.561 B | **1.028.300** | 0,968 |
| `redis` | 4,67 MiB | 11,34 MiB | 0 | 0 | — | **932.186** | 1,068 |

- **Modo `auto` em 10k chaves:** o dicionário adaptativo Zstd atingiu economia líquida positiva real (`net_memory_saved_bytes = +1.895.725 B`), reduzindo `used_memory` em **57,5%** vs `crabcache_plain` e **69,7%** vs Redis (`1,42` MiB vs `4,67` MiB).
- **Modo `lz4` em 10k chaves:** como JSONs curtos (~298 B) sem dicionário raramente superam o piso mínimo de 12,5% líquidos após o cabeçalho `PACKED_BYTES` de 8 B, o controlador de custo-benefício rejeitou a compactação na quase totalidade das chaves (`10/10.000` comprimidas, `26.546` skips), evitando inflação de memória e gasto inútil de CPU.

## 4. Nota Transparente: `used_memory` vs `RSS` (macOS `MADV_FREE` vs Linux `MADV_DONTNEED`)

- **`used_memory` (exato no alocador):** contabiliza exatamente os bytes vivos de entradas, headers e metadados gerenciados pelo CrabCache, refletindo imediatamente a redução real de dados em memória após a compactação.
- **`used_memory_rss` no macOS (`MADV_FREE`):** no kernel Darwin/macOS, o `mimalloc` devolve páginas liberadas via `MADV_FREE` (dealloc preguiçoso). O sistema operacional mantém essas páginas mapeadas no RSS do processo até haver pressão global de memória no host, razão pela qual `used_memory_rss` local após treino/compactação pode permanecer acima de `used_memory` mesmo com `compression_net_memory_saved_bytes` amplamente positivo.
- **Comportamento real em produção Linux (`MADV_DONTNEED`, experimento AWS `E5`):** no Linux (EC2 Graviton3 `c7g.xlarge`), páginas liberadas são imediatamente devolvidas ao kernel (`VmRSS` cai em tempo real). No experimento auditado [**E5**](../../experimento-aws.md), sobre `494,7 MiB` de JSON (`300.000` chaves), o Redis consumiu **`607,7 MiB`** de `VmRSS` contra **`59,0 MiB`** do CrabCache + CrabPack (`auto`) — redução real de **-90,3% de `VmRSS`**.

## Reprodução e Auditoria

```bash
python3 scripts/bench-crabpack-v013.py --out docs/validation/2026-12-03-crabpack-read-v013
python3 scripts/bench-crabpack-v013.py --check docs/validation/2026-12-03-crabpack-read-v013
(cd docs/validation/2026-12-03-crabpack-read-v013 && shasum -a 256 -c sha256sums.txt)
```
