<p align="center"><img src="assets/logo.png" alt="CrabCache" width="200"></p>

<h1 align="center">CrabCache</h1>

<p align="center">
  Servidor de cache e dados em memória escrito em Rust, compatível com o protocolo do Redis (RESP2/RESP3).<br>
  Multi-thread (<em>thread-per-core</em>), 100% <em>forkless</em> e com compressão transparente por dicionário (CrabPack v2).
</p>

<p align="center">
  <a href="https://github.com/RogerFelipeNsk/crabcache/actions/workflows/ci.yml"><img src="https://github.com/RogerFelipeNsk/crabcache/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/RogerFelipeNsk/crabcache/releases"><img src="https://img.shields.io/github/v/release/RogerFelipeNsk/crabcache" alt="Release"></a>
  <a href="https://hub.docker.com/r/rogerfelipensk/crabcache"><img src="https://img.shields.io/docker/v/rogerfelipensk/crabcache?sort=semver&label=docker" alt="Docker"></a>
  <a href="https://rogerfelipensk.github.io/crabcache/"><img src="https://img.shields.io/badge/guia-interativo-f97316" alt="Guia Interativo"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="Licença MIT"></a>
</p>

<p align="center"><a href="README.md">English</a> · <b>Português (Brasil)</b></p>

O CrabCache fala **RESP2** e **RESP3** nativamente e funciona com `redis-cli`, `redis-benchmark`, `memtier_benchmark` e clientes Redis padrão (`go-redis`, `ioredis`, `redis-py`, `redis-rs`, etc.).

> **Status (`v0.15.1`):** Projeto educacional e de pesquisa em sistemas distribuídos com paridade avançada de protocolo Redis (`String`, `Hash`, `ZSet`, `List`, `Set`, `Stream` + Consumer Groups, `PUB/SUB`, `MULTI`/`EXEC`/`WATCH`, `Lua 5.1` multi-core, ACLs multi-usuário, Replicação *forkless* e Cluster Mode), além de recursos nativos ausentes no Redis OSS (CrabPack v2, `PREFIX.DEL` O(1), Anti-Stampede `SW.SET`/`SW.GET` e Tiered Storage RAM → NVMe) e `UNLINK` lazy-free `UNLINK` (objectos compostos `> 64` elementos e Strings `>= 64 KiB`) mais `FLUSHALL ASYNC` / `FLUSHDB ASYNC`; entradas em spill e a remoção dos ficheiros de spill continuam síncronas. Desde a `v0.15.0` sobe com defaults seguros (protected mode, bus do cluster autenticado, timeout de inatividade); veja a [tabela de migração](docs/releases/v0.15.0.md#guia-de-migração). Ainda não é recomendado para produção crítica.
> A versão legada 0.1 está na tag [`legacy-v1`](https://github.com/RogerFelipeNsk/crabcache/tree/legacy-v1); veja a errata no [CHANGELOG](CHANGELOG.md) e o guia de [migração](#migrando-da-01).

**Comece explorando:**
- **Guia Interativo no navegador:** [rogerfelipensk.github.io/crabcache](https://rogerfelipensk.github.io/crabcache/) — visualize Shards, `Entry` de 16B, TTL e `PREFIX.DEL` ao vivo.
- **Guia Didático passo a passo:** [docs/guia-didatico/01-fundamentos-e-operacoes-basicas.md](docs/guia-didatico/01-fundamentos-e-operacoes-basicas.md) · [Tutorial manual completo](docs/TUTORIAL.md).
- **Experimento Real na AWS (Graviton3 + PostgreSQL 16):** [docs/experimento-aws.md](docs/experimento-aws.md).

---

## Diferenciais Arquiteturais (vs Redis)

| Dimensão | Redis OSS | CrabCache `v0.15.1` |
|---|---|---|
| **Modelo de execução** | 1 thread principal de comandos | Multi-thread (*thread-per-core*) + `64 × threads` shards independentes |
| **Snapshot / Replicação** | `fork()` com *Copy-on-Write* (pico de até 2× RAM) | **100% *forkless*** (pré-imagem por shard + streaming `.crab`) |
| **Memória para JSON repetitivo** | Sem compressão por dicionário | **CrabPack v2** adaptativo (Zstd/LZ4/Plain por prefixo, até **-90,3% RSS** em Linux) |
| **Invalidação em massa** | `SCAN` + `UNLINK` — **O(N)** | `PREFIX.DEL` por geração — **O(1)** (`~211 µs` para 100k chaves) |
| **Proteção contra Stampede** | Implementação manual na aplicação | Nativo: `SW.SET` / `SW.GET` (lease único atômico, **-98,7%** queries ao banco) |
| **Tiered Storage (RAM → Disco)** | Recurso comercial | Nativo: `--spill-dir` (RAM → CrabPack → NVMe com CRC-32C) |
| **Lua 5.1 (`EVALSHA`)** | 1 VM na thread única | Pool de VMs por thread; scripts de escrita rodam com exclusividade (atômicos contra todos os comandos, como no Redis) e scripts somente-leitura (`EVAL_RO`) rodam em paralelo com locks por chave |
| **TLS & Observabilidade** | OpenSSL + exporter externo | TLS/mTLS nativo (`rustls`, zero OpenSSL) + `/metrics` Prometheus + `/healthz` |

---

## Linha do Tempo de Evolução

| Versão | Marco Principal | Destaques & Evidências |
|---|---|---|
| **v0.2.x** | Motor RESP2/RESP3 *thread-per-core* | `Entry` de 16 bytes em blocos `Chunked`, `mimalloc`, testes diferenciais contra Redis |
| **v0.3.0** | **CrabPack v1** | Dicionários Zstd por prefixo de chave ([BENCHMARKS.md](docs/BENCHMARKS.md), [release](docs/releases/v0.3.0.md)) |
| **v0.4.0** | **CrabPack Adaptativo** | Seleção adaptativa de tamanho/nível de dicionário, filtro de TTL e promoção quente ([release](docs/releases/v0.4.0.md)) |
| **v0.5.0** | **CrabPack v2** | Auto-seleção Zstd/LZ4/Plain, retreinamento em *schema drift* e telemetria P95/P99 ([CRABPACK_V2.md](docs/CRABPACK_V2.md)) |
| **v0.6.0** | **Persistência 100% Forkless** | Snapshot `.crab` (já comprimido) + WAL (`always`/`everysec`/`no`) + `BGREWRITEAOF` sem `fork()` |
| **v0.7.0** | **Multi-Tipo, TLS & Prometheus** | `HASH` (com `HEXPIRE`), `ZSET`, `MULTI`/`EXEC`, TLS/mTLS `rustls`, `/metrics`, `--maxmemory-rss` |
| **v0.8.0** | **Prefix-Aware, SWR & Tiered** | `PREFIX.DEL` O(1), quotas multi-tenant, `SW.SET`/`SW.GET` anti-stampede, `--spill-dir` ([release](docs/releases/v0.8.0.md)) |
| **v0.8.1** | **Hardening Pós-AWS** | `--tcp-backlog 4096` (`TcpSocket`), `--aof-compact-on-save`, estudo completo `E1`–`E8` na AWS ([release](docs/releases/v0.8.1.md)) |
| **v0.12.0** | **Paridade Completa (Fases 4–7)** | `LIST`/`SET`/`BLPOP`, `PUB/SUB`, `WATCH`, `Lua 5.1`, `STREAMS` + Consumer Groups, ACLs, Replicação *forkless* e Cluster Mode ([release](docs/releases/v0.12.0.md), [validação](docs/validation/2026-12-03-full-parity/REPORT.md)) |
| **v0.13.0** | **Lua Multi-Core & Chaos Suite** | Pool de VMs Lua (`3,32×` mais rápido, `1,91×` Redis), proxy TCP de chaos + soak 5m, fix de quórum no Cluster e Guia Interativo ([release](docs/releases/v0.13.0.md)) |
| **v0.14.0** | **UNLINK parcial, WAL & Cluster ASK** | `UNLINK` lazy-free só para objectos compostos `> 64` elementos; cauda de `BGSAVE`+WAL **atenuada, não eliminada**; `IMPORTING`+`ASKING` local com cluster down ([release](docs/releases/v0.14.0.md)) |
| **v0.14.1** | **BGSAVE PIT forkless** | `BGSAVE` só responde “started” depois de `arm_snapshot`, para Hash/ZSet não desaparecerem do `.crab` sob mutação concorrente ([release](docs/releases/v0.14.1.md)) |
| **v0.15.0** | **Auditoria de segurança e defaults seguros** | Correção da auditoria white-box completa: bus do cluster com HMAC, sandbox Lua endurecida, ACL fail-closed, protected mode, timeout de inatividade de 300 s e outros 3 defaults alterados ([release](docs/releases/v0.15.0.md)) |
| **v0.15.1** | **WAL no Linux arm64 e persistência no Docker** | Corrige toda escrita no WAL falhando no Linux arm64 (`EINVAL`), `/data` gravável na imagem e smoke Docker em arm64 no CI ([release](docs/releases/v0.15.1.md)) |

---

## Benchmarks & Evidências Auditáveis

Todos os números abaixo têm metodologia, saídas brutas e hashes SHA-256 versionados neste repositório. Limitações e cenários onde o Redis foi mais rápido são reportados de forma transparente.

### 1. Experimento Real na AWS — Graviton3 ARM64 + PostgreSQL 16 (`E1`–`E8`)

Ambiente reproduzível em `us-east-1` ([benchmarks/aws_experiment/](benchmarks/aws_experiment/), [relatório completo](docs/experimento-aws.md)): LoadGen `c7g.2xlarge`, Caches `c7g.xlarge` (4 vCPU, 8 GiB), PostgreSQL 16 `m7g.xlarge`, dataset determinístico de **100.000 usuários (`300.000` chaves, `494,7 MiB` JSON bruto)**, 3 repetições em ordem alternada (mediana):

<p align="center"><img src="docs/img-v013/aws-highlights.svg" alt="Destaques auditáveis do experimento real na AWS Graviton3 ARM64 (E1–E7): CrabCache vs Redis 8." width="880"></p>

| Experimento | Cenário | CrabCache | Redis 8 | Destaque |
|---|---|---:|---:|---|
| **E1** | Cache Quente (500w seq, 4 vCPU) | **173.084** `[43.266–173.946]` req/s (`519k ops/s`, P99 `6,58 [6,54–13,83] ms`; `1000w` P99 até `235,6 ms`) | 59.668 `[59.347–60.723]` req/s (`179k ops/s`, P99 `15,12 ms`) | **2,90×** mediana (mín. abaixo do Redis sob shaping) |
| **E1** | Cache Quente (`MGET`, 100w) | **295.134** `[47.152–295.163]` req/s | 151.380 `[149.040–152.215]` req/s | **1,95×** mediana (`100w`) |
| **E1** | Cache Quente (`MGET`, 250 / 500 / 1000w) | `59,6k / 42,3k / 43,0k` req/s (mín. `42,2k`, máx. `296,1k`) | **147,6k / 141,3k / 122,1k** req/s | **Redis vence na mediana** (teto de *network shaping* `c7g.xlarge`, `N=3`) |
| **E3** | Cold Start + PostgreSQL real (250w) | **239.506** `[52.868–284.862]` req/s (97,4% hit em `2,0 s`, P99 `6,27 ms`) | 131.501 req/s (94,8% hit em `3,0 s`, P99 `4,89 ms`) | **1,82×** mediana (`250w`) |
| **E3** | Cold Start + PostgreSQL real (500w) | 48.323 `[47.815–48.373]` req/s (92,6% hit, P99 **`222,2 ms`**) | **127.109** req/s (95,5% hit, P99 **`9,7 ms`**) | **Redis vence na mediana** (*network shaping* `c7g.xlarge`, `N=3`) |
| **E4** | Pico 8h + Anti-Stampede (`SW.GET`, 1000w, 5 chaves) | **40 queries** ao PostgreSQL (máx. 1 conn; `158,7k [84,0k–353,5k] req/s`, P99 `7,91 ms`) | 3.089 queries ao PostgreSQL (**`178,5k`** `[177,5k–180,3k] req/s`, P99 `4,78 ms`) | **-98,7%** queries PG (`SW.GET` nativo vs `GET`+TTL ingênuo sem Redis+Lua lease; em `req/s` 1000w Redis venceu: `178,5k` vs `158,7k`) |
| **E5** | Memória real Linux (`VmRSS`, 300k JSONs) | **59,0 MiB** (`crabcache_pack auto`, `38,8×`, JSON homogêneo) | 607,7 MiB | **-90,3% RAM** (melhor caso sintético; planejamento conservador usa `2,5×`) |
| **E6** | Persistência sob carga (`BGSAVE` + `AOF/WAL`) | **85,7 MiB** pico (`+19,2 MiB`, snap `25,8 MiB`, WAL `508,7 MiB`, recovery `2.084 ms`) | 1.248,5 MiB pico (`+600,7 MiB` CoW, snap `166,5 MiB`, AOF `194,0 MiB`, recovery `1.272 ms`) | **14,5×** menos pico RSS (rodou com **CrabPack ligado junto**; WAL maior/recovery mais lento motivaram `--aof-compact-on-save` na `v0.8.1`, sem reexecução AWS) |
| **E7** | Invalidação em massa (`user_menu:*`, 100k chaves) | **0,211 ms** (`PREFIX.DEL` O(1) de geração) | 307,243 ms (`SCAN + UNLINK`) | **~1.456×** no comando (bump O(1) vs `SCAN + UNLINK` O(N); reclaim de RAM em background não medido no `E7`) |
| **E8** | AWS Lambda ARM64 (50 e 100 conc.) | `0` erros, Client P99 **2.089 ms** (`conc=100`, Lambda P99 `1,40 ms`); `conc=50`: `0` cold starts, Client P99 `3.373 ms` | `0` erros, Client P99 3.815 ms (`conc=100`, Lambda P99 `1,40 ms`); `conc=50`: `10` cold starts, Client P99 `3.344 ms` | Empate no Lambda P99 interno (`~1,4 ms`); `10` vs `0` cold starts AWS na `conc=50` |

> **Notas transparentes sobre a AWS (`v0.8.0`, `N=3`):**
> - **Network shaping e baseline do Redis:** instâncias `c7g.xlarge` possuem créditos de burst de rede; com `N=3` e amplitude de até `7×`, o CrabCache caiu no teto de *network shaping* (~`41k–52k req/s`) em `E1 MGET` `250/500/1000w` (`59,6k / 42,3k / 43,0k` vs Redis `147,6k / 141,3k / 122,1k`) e `E3 500w` (`48,3k`, P99 `222 ms` vs Redis `127,1k`, P99 `9,7 ms`), dando a mediana ao Redis. Além disso, o Redis rodou na configuração padrão **sem `--io-threads`** (saturando ~1 vCPU).
> - **APIs e variáveis acopladas:** `E4` compara `SW.GET` nativo contra `GET`+TTL ingênuo em 5 chaves (sem implementar lease via Lua no Redis), onde o Redis ainda obteve mediana `req/s` maior em `1000w` (`178,5k` vs `158,7k`). `E6` rodou persistência com CrabPack ligado junto (WAL `508,7` vs `194,0 MiB`, recovery `2.084` vs `1.272 ms`). `E7` mede apenas o comando `PREFIX.DEL` O(1) de geração (o tempo até o reclaim efetivo de RAM em background não foi medido no `E7`). `E8` empatou em latência interna no Lambda (`~1,4 ms` P99) e teve `10` vs `0` cold starts AWS na rodada `conc=50`.
> - **Correções pós-AWS ainda sem reexecução na EC2:** no `E2` (`500–1000w`), o backlog fixo de `128` da `v0.8.0` causou P99 de `1,08 s` — corrigido na `v0.8.1` com `--tcp-backlog 4096` junto com `--aof-compact-on-save`, ambos ainda sem nova bateria AWS publicada.

---

### 2. Head-to-Head Local vs Redis 8.10.2 (`v0.12.0` + `v0.13.0` Lua Pool)

Apple Silicon (`Darwin arm64`), 50 conexões, 50k chaves, repetições alternadas (3 rodadas nos comandos nativos em [2026-12-03-full-parity/REPORT.md](docs/validation/2026-12-03-full-parity/REPORT.md); 5 rodadas em Lua em [2026-12-03-lua-pool/REPORT.md](docs/validation/2026-12-03-lua-pool/REPORT.md)):

<p align="center"><img src="docs/img-v013/head-to-head-ops.svg" alt="Benchmark local head-to-head em 11 workloads (CrabCache v0.13.0 vs Redis 8.10.2)." width="880"></p>

| Workload | CrabCache (Mediana RPS) | CrabCache `p50 / p99` | Redis 8.10.2 (Mediana RPS) | Redis `p50 / p99` | Ratio |
|---|---:|---:|---:|---:|---:|
| `GET_P64` | **4.098.623** | `0,54 / 1,05 ms` | 2.127.796 | `1,34 / 1,85 ms` | **1,93×** |
| `SET_P64` | **3.378.594** | `0,75 / 1,41 ms` | 1.695.024 | `1,74 / 2,17 ms` | **1,99×** |
| `HSET_P16` | **1.376.147** | `0,36 / 0,84 ms` | 996.678 | `0,68 / 1,20 ms` | **1,38×** |
| `SET_P16` | **1.265.823** | `0,41 / 0,82 ms` | 1.038.062 | `0,63 / 1,13 ms` | **1,22×** |
| `LPUSH_P16` | **1.265.823** | `0,41 / 0,83 ms` | 1.098.901 | `0,60 / 1,14 ms` | **1,15×** |
| `SADD_P16` | **1.239.669** | `0,42 / 0,85 ms` | 1.098.901 | `0,60 / 1,18 ms` | **1,13×** |
| `LPOP_P16` | **1.229.508** | `0,42 / 0,83 ms` | 949.367 | `0,72 / 1,28 ms` | **1,30×** |
| `GET_P16` | 1.185.771 | **`0,45 / 0,84 ms`** | **1.265.823** | `0,50 / 1,04 ms` | `0,94×` |
| `LUA_EVALSHA_P64` *(v0.13.0)* | **865.801** | **`3,58 / 5,38 ms`** | 471.698 | `6,62 / 8,86 ms` | **1,84×** |
| `LUA_EVALSHA_P16` *(v0.13.0)* | **696.864** | **`1,12 / 1,67 ms`** | 364.964 | `2,14 / 2,91 ms` | **1,91×** |
| `LUA_EVALSHA_HOTKEY_P16` *(mesma chave)* | 389.105 | `1,99 / 3,18 ms` | **422.833** | `1,83 / 2,34 ms` | `0,92×` |

> **Lua desde a `v0.15.0`:** scripts de escrita são atômicos contra todos os comandos, então `EVALSHA` com várias threads deixou de ser mais rápido que o Redis (~`237k ops/s`, cerca de `0,6×` o Redis 8.10.2 no M1 Pro). As linhas `LUA_*` acima são números históricos da `v0.13.0`.

> Cliente e servidor compartilham a mesma máquina nos testes locais; use o [Experimento AWS](docs/experimento-aws.md) para referência com cliente e servidor em máquinas separadas.

---

### 3. Confiabilidade, Chaos Distribuído & Validação Formal

Todas as evidências abaixo acompanham `sha256sums.txt` verificáveis via `shasum -a 256 -c`:

| Validação | O que foi provado | Evidência |
|---|---|---|
| **Suíte `--release` + Diferencial vs Redis** | **171 passed, 0 failed**, incluindo **100 seeds** diferenciais byte a byte contra Redis 8.10.2 (`0` divergências) | [2026-12-03-lua-pool](docs/validation/2026-12-03-lua-pool/REPORT.md) · [2026-12-03-full-parity](docs/validation/2026-12-03-full-parity/REPORT.md) |
| **Rolling Chaos Cluster (6 nós `3P+3R`)** | `3` rodadas `SIGKILL` (`quick`, `51,4 s`, `63/63` `WAIT 1`) + `4` rodadas rotativas `SIGKILL` (`soak-5m`, `157,6 s` de cluster em `230,3 s` totais sob `--duration-secs 300`) com **~2,58M ops mistas** (6 tipos + `XACK` + `EVALSHA` + ACL): failovers em **`1,10–1,23 s`**, **`84/84`** chaves `WAIT 1` íntegras (`0` perdidas), `0` corrompidas, `cluster_state:ok` | [2026-12-03-hardening](docs/validation/2026-12-03-hardening/REPORT.md) |
| **Partição de Rede via Proxy TCP** | Latência/jitter, `5` `TCP RST` e 2 partições (curta e longa): **`2.085/2.085`** chaves íntegras confirmando **`partial_resync` (`+CONTINUE`)** e **`full_resync` forkless com CrabPack (`+FULLRESYNC`)** | [2026-12-03-hardening](docs/validation/2026-12-03-hardening/REPORT.md) |
| **Crash Loop de Persistência** | `3` `SIGKILL` (`quick`, `27,1 s`) + `4` `SIGKILL` (`soak-5m`, `64,8 s` em `157,6 s` de cluster) sob `BGSAVE` + `BGREWRITEAOF` + WAL `everysec` → **`0` corrupções** de `.crab`/WAL e `100%` dos checkpoints intactos (`18/18` + `24/24` chaves) | [2026-12-03-hardening](docs/validation/2026-12-03-hardening/REPORT.md) |
| **Stress Lua Multi-Core** | `64.000/64.000` atomicidade RMW na mesma chave (`32` clientes), `533` `SCRIPT FLUSH` concorrentes (`0` panics), `3.200/3.200` bloqueios ACL cross-tenant (`NOPERM`), `used_memory=0` pós-flush | [2026-12-03-lua-pool](docs/validation/2026-12-03-lua-pool/REPORT.md) |
| **Stress curto de 30s & Segurança** | `1.096.649` ops em `30 s` (stress curto — soak de longa duração `4h–12h` está no [Roadmap](#roadmap)), `0` mismatches, `used_memory=0` após `FLUSHALL` (RSS `14,83 MiB`); `cargo audit` **0 vulnerabilidades**; `unsafe` restrito a 3 arquivos (`entry.rs`, `memory_os.rs`, `main.rs`) | [2026-12-03-full-parity](docs/validation/2026-12-03-full-parity/REPORT.md) |
| **Bateria Local de Dores de Produção (`T03`, `T09`, `T19`, `T20`, `T21`, `T23`)** | Darwin loopback (`b701f07`, Redis `malloc=libc`) — **baseline pré-fix WAL**. **Ganhos:** `T19` TLS `rustls` (`604k`/`465k` vs `472k`/`435k` Redis TLS), `T20` `0/30k` incompressíveis comprimidos, `T23` vantagem vs Redis `--io-threads 4` (`1,16–1,75×`; `GET_P16` vs Redis default: `0,941×`), `T03` Lua `50 ms` isolado (`0,28 ms` P99) **apenas com `--io-conns-per-thread 1`**. **Derrotas/limites:** `T03` no default (`32` conns/thread) bloqueia como o Redis (`53,2` vs `51,3 ms`); `T09` hotkey nativo (`897k` vs `1,02M` Redis tunado); `T21` neste tree `80/20` + `BGSAVE` vence em ops/s (`626k` vs `581k`), mas perde na cauda durante `BGSAVE` (`17,3 ms` P99 / `1.069 ms` máx vs `2,5` / `8,8 ms`), RSS (`625` vs `216 MiB`) e recovery (`1.153` vs `374 ms`). | [2026-12-03-prod-pains](docs/validation/2026-12-03-prod-pains/REPORT.md) · [Auditoria crítica](docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md) |
| **T10 `UNLINK` lazy-free (300k campos)** | Darwin `--release`. `DEL` no mesmo shard que `hot:k`: cmd ~`23 ms`, GET P99 ~`23 ms`. `UNLINK`: cmd ~`0,06–0,07 ms`, GET P99 ~`0,06 ms` (ordem de grandeza; um run não é constante). **Parcial:** **Âmbito:** Object com `element_count() > 64` e, desde a T5, Strings `>= 64 KiB`; entradas em spill continuam a ser libertadas inline; teste **300k ≠ 1M**. | [2026-12-04-t10-unlink](docs/validation/2026-12-04-t10-unlink/REPORT.md) |
| **T5 `FLUSHALL ASYNC` (1M chaves)** | Darwin `--release`, 1M `SET` de ~56 B, 16 shards, 2 clientes a fazer `GET` numa chave quente por shard. `FLUSHALL SYNC`: cmd ~`41 ms`, pior `GET` ~`41 ms`. `FLUSHALL ASYNC`: cmd ~`0,08 ms`, pior `GET` ~`2,1 ms`, `used_memory` é `0` quando a resposta chega. O P99 não serve aqui (o bloqueio atinge algumas dezenas de pedidos em ~15 mil); contam o máximo e o tempo do comando. O RSS não é um ganho garantido: em 10 corridas ficaram `3–89 MB` de `109 MB` poucos segundos depois do flush nos dois modos, e no último par de corridas (janela de 3 s) nenhum dos modos tinha libertado nada, porque o mimalloc só devolve páginas libertadas por outra thread quando a thread de I/O dona volta a alocar. | [2026-12-19-t5-flush-async](docs/validation/2026-12-19-t5-flush-async/REPORT.md) |
| **T21 pós-fix WAL (`150k`×`512 B`)** | Loopback, binário SHA `bbcb4813…` (worktree `crabcache-bgsave-fix` sobre `559cd27`; WAL commitado em `c3bcd74`). P99 durante `BGSAVE` **`2,47 ms`** (era `17,3`); máx **`20,0 ms`** (era `1.069`) — **atenua, não elimina** o stall (Redis máx `6,85 ms`). RSS **`238` vs `215` MiB**. **Continua a perder:** recovery **`1.400` vs `296` ms**, snapshot `77,7` vs `3,90` MiB, duração `318` vs `195` ms. **O que explica as duas diferenças (T6, [relatório](docs/validation/2026-12-19-t6-recovery/REPORT.md)):** a do snapshot vem dos dados do benchmark, não do formato: os valores são `b"p" * 512`, que o RDB do Redis comprime com LZF, e com valores aleatórios de 512 B os arquivos têm `77,7` vs `75,1` MiB. A do recovery vem da cauda de WAL que sobra no restart (`255–264` MiB contra `17–49` MiB no Redis, que reescreve o AOF sozinho); com a mesma cauda de `254` MiB o Redis recuperou em `1.083` ms e o CrabCache em `1.270` ms, e só o snapshot carrega em ~`290` ms contra `196–248` ms. Ops/s `774k` vs `615k`. P99 sonda `2,47` vs Redis `3,58 ms` **neste** run (Redis em `2026-12-03` era `2,50 ms` — não misturar baselines). | [2026-12-04-t21-bgsave-fix](docs/validation/2026-12-04-t21-bgsave-fix/REPORT.md) |
| **T6a CRC-32C slice-by-8** | Apple M1 Pro, `--release`, A/B alternado, 5 execuções. Recovery do estado que o T21 deixa (150k chaves + cauda de WAL de `254` MiB com 480k `SET`): **`1.301` → `532` ms** (`-59 %`, mesmo formato em disco). Vazão de `SET` (`redis-benchmark`, 512 B): `appendfsync everysec -P 16` `794k` → `810k` ops/s (`+1,9 %`, dentro da variação entre execuções); `appendfsync always` `229` → `226` ops/s (limitado pelo fsync, sem mudança). O ganho no caminho de escrita **não foi demonstrado**. | [2026-12-19-t6-recovery](docs/validation/2026-12-19-t6-recovery/REPORT.md) |
| **Onda 2 (`T01`, `T05`, `T13`, `T16`)** | Loopback, binário SHA `d6e0da33…` (worktree `crabcache-pains-wave2` sobre `559cd27`). **T01** `KEYS *` em **500k** (não 5M): default ainda bloqueia; spread baixa P50, mas KEYS P99 `12,6 ms` / máx `18,9 ms`. **T05** Zipf `maxmemory 64mb`: CC `1,21–1,33×` RPS, RSS `99–102` vs Redis `76`. **T13** contrapressão (`76.980/200k` GETs, RSS `+0,2 MiB`) vs Redis `client-output-buffer-limit 0 0 0` (`+211 MiB`). **T16** 2000 `BLPOP`: wake `28` vs `63 ms`, RSS `96` vs `44` MiB. | [2026-12-04-prod-pains-wave2](docs/validation/2026-12-04-prod-pains-wave2/REPORT.md) |

---

## CrabPack: Compressão que Aprende com os Seus Dados

O **CrabPack v2** (`v0.13.0`) comprime automaticamente valores ociosos semelhantes — como sessões, perfis e respostas de API — agrupando chaves por prefixo e escolhendo de forma adaptativa entre **Zstd com dicionário compartilhado**, **LZ4** ou **Plain**, sempre com **verificação de economia líquida** (nunca infla bases pequenas) e retreinamento automático em *schema drift*:

1. Agrupa as chaves pelo prefixo (`user:`, `session:`, `product:`…) e coleta amostras em background sem bloquear leituras.
2. Treina um dicionário zstd por prefixo e só o mantém se o ganho líquido real pagar o cabeçalho `PACKED_BYTES` (8 B) e as estruturas preparadas do dicionário. No modo `auto` (padrão quando ativado), roteia dinamicamente entre **Zstd com dicionário**, **LZ4** ou **Plain**, com *cost-benefit skip* para valores sem ganho.
3. Comprime valores ociosos (`--compression-min-idle`, 60 s por padrão). Chaves quentes continuam sem compressão e escritas sempre gravam sem compressão.
4. Descomprime de forma transparente: o `GET` devolve exatamente os bytes originais, sem mudar o cliente. A opção vem desligada por padrão; veja [como ativar](#ativando-o-crabpack).

<p align="center"><img src="docs/img-v013/crabpack-memory-v013.svg" alt="Consumo de memória (used_memory em MiB) do CrabPack v2 (v0.13.0) vs CrabCache Plain e Redis 8.10.2 nos 4 datasets de 100k chaves e na base pequena de 10k chaves." width="880"></p>

<a id="cpu-latência-e-memória-do-crabpack"></a>
### CPU, latência e memória do CrabPack (v0.13.0)

Campanha auditável de **03/12/2026** na `v0.13.0` (`--threads 1`, loopback TCP, **100.000 chaves por conjunto**, 3 repetições alternadas de 4 s, 100% conferido **byte a byte** com `0` mismatches/misses contra `Redis 8.10.2` no Apple M1 Pro/macOS):

<p align="center"><img src="docs/img-v013/crabpack-throughput-cpu-v013.svg" alt="Throughput (48×P16 GET/s) e custo de CPU por GET (µs) entre CrabCache Plain, CrabPack LZ4, CrabPack Auto e Redis 8.10.2 nos 4 datasets de 100k chaves." width="880"></p>

| Objeto JSON | Valor médio | GET 1-conn média (µs) `plain / auto / lz4 / Redis` | `48×P16` (GET/s) `plain / auto / lz4 / Redis` | CPU (µs/GET) `plain / auto / lz4 / Redis` | `used_memory` (MiB) `plain / auto / lz4 / Redis` |
|---|---:|---:|---:|---:|---:|
| **Sessão JSON** | 297,4 B | 30,60 / 32,55 / 30,59 / 31,18 | 943.932 / 613.063 / 929.762 / 872.937 | 1,056 / 1,595 / 1,074 / 1,146 | 33,41 / **14,26** (`3,52×`) / 33,78 / 37,55 |
| **Produto JSON** | 281,0 B | 30,32 / 32,35 / 30,20 / 31,52 | 952.060 / 626.361 / 948.511 / 872.378 | 1,042 / 1,568 / 1,058 / 1,144 | 31,84 / **13,06** (`3,90×`) / 32,23 / 36,02 |
| **API JSON** | 315,0 B | 30,56 / 32,23 / 30,92 / 31,30 | 945.799 / 620.722 / 906.694 / 877.545 | 1,058 / 1,578 / 1,107 / 1,139 | 34,70 / **14,40** (`3,50×`) / 31,10 (`1,30×`) / 38,31 |
| **API JSON · 40 itens** | 3.955,1 B | 31,81 / 36,47 / 31,87 / 32,14 | 309.372 / 185.158 / **343.168** / 224.414 | 3,206 / 5,409 / **2,906** / 4,452 | 382,42 / **48,16** (`9,03×`) / 104,48 (`3,84×`) / 397,64 |

- **Economia real e escolha adaptativa (`auto` vs `lz4`):** nos objetos de ~300 B, `auto` (dicionário Zstd adaptativo) reduziu `used_memory` em **62,0–63,7% vs Redis**, enquanto em `API JSON · 40 itens` caiu **-87,9%** (`48,16` vs `397,64 MiB`). Já o modo `lz4` puro rejeitou automaticamente JSONs curtos sem ganho líquido suficiente (`0–92` chaves comprimidas em Produto/Sessão) e entregou **343.168 GET/s** (**+52,9% sobre Redis** e **+10,9% sobre `plain`**) com **-73,7% de `used_memory`** no `API JSON · 40 itens`.
- **Base pequena (`10.000` chaves de `session`):** diferente da antiga v0.3.0, o controle de economia líquida do CrabPack v2 economizou **`+1.895.725 B`** líquidos em `auto` (`1,42 MiB` vs `3,33 MiB` `plain` = **-57,5%**, e **-69,7%** vs `4,67 MiB` Redis) e bloqueou compactação improdutiva em `lz4` (`10/10.000` chaves comprimidas, `26.546` *cost-benefit skips*).
- **`used_memory` vs `RSS` (macOS vs Linux/AWS `E5`):** no macOS, o `mimalloc` usa `MADV_FREE` (o kernel retém páginas liberadas no RSS até pressão de memória). Em produção Linux (`MADV_DONTNEED`, experimento AWS [**E5**](docs/experimento-aws.md) com 300k JSONs), o `VmRSS` caiu de **`607,7 MiB`** (Redis) para **`59,0 MiB`** no CrabCache + CrabPack `auto` (**-90,3% de RAM real**).
- **Evidências & Histórico:** relatório completo, `summary.json` e `sha256sums.txt` da v0.13.0 em [docs/validation/2026-12-03-crabpack-read-v013/REPORT.md](docs/validation/2026-12-03-crabpack-read-v013/REPORT.md) (script [scripts/bench-crabpack-v013.py](scripts/bench-crabpack-v013.py)); ensaio histórico da v0.3.0 preservado em [docs/CRABPACK_LATENCY.md](docs/CRABPACK_LATENCY.md).

> **Referência histórica (v0.3.0):** os gráficos de 1 thread de I/O e memória incremental da campanha de 09/10/2026 continuam preservados em [docs/BENCHMARKS.md](docs/BENCHMARKS.md) e [docs/benchmark-results/2026-10-09](docs/benchmark-results/2026-10-09). Detalhes do CrabPack v2 em [docs/CRABPACK_V2.md](docs/CRABPACK_V2.md) e [docs/CRABPACK_ADAPTIVE.md](docs/CRABPACK_ADAPTIVE.md).

### Ativando o CrabPack

```bash
# Via binário local
target/release/crabcache --compression --compression-algorithm auto

# Ou via Docker (v0.15.1)
docker run -d --name crabcache-pack -p 127.0.0.1:6379:6379 -p 127.0.0.1:9090:9090 \
  -e CRABCACHE_REQUIREPASS=troque-esta-senha \
  -e CRABCACHE_COMPRESSION=true \
  -e CRABCACHE_COMPRESSION_ALGORITHM=auto \
  -e CRABCACHE_METRICS_PORT=9090 \
  -e CRABCACHE_METRICS_BIND=0.0.0.0 \
  rogerfelipensk/crabcache:v0.15.1
```

Em runtime via protocolo Redis:
```bash
redis-cli CONFIG SET compression yes
redis-cli CONFIG SET compression-algorithm auto
redis-cli INFO compression
```

---

## Início Rápido

**Docker** (imagem distroless multi-arquitetura `amd64` e `arm64`, não-root, ~40 MB):

```bash
docker run -d --name crabcache -p 127.0.0.1:6379:6379 \
  -e CRABCACHE_REQUIREPASS=troque-esta-senha \
  rogerfelipensk/crabcache:v0.15.1

redis-cli -a troque-esta-senha --no-auth-warning ping
```

**Persistência no Docker:** a imagem guarda os dados em `/data` (do usuário não-root), então um volume nomeado funciona direto:

```bash
docker run -d --name crabcache -p 127.0.0.1:6379:6379 -v crabcache-data:/data \
  -e CRABCACHE_REQUIREPASS=troque-esta-senha \
  -e CRABCACHE_APPENDONLY=true \
  rogerfelipensk/crabcache:v0.15.1
```

Um diretório do host montado como bind mount precisa ser gravável pelo UID `65532`.

**A partir do código** (Rust 1.99+):

```bash
cargo build --release
target/release/crabcache --maxmemory 2gb --maxmemory-rss 3gb --maxmemory-policy allkeys-lfu --metrics-port 9121
```

**Usando com clientes Redis padrão:**

```python
import redis  # Python redis 8.x (negocia RESP3 automaticamente)

r = redis.Redis(host="localhost", port=6379, decode_responses=True)
r.set("user:42", '{"nome":"Ana"}', ex=3600)
print(r.get("user:42"))
```

```js
import { createClient } from "redis"; // Node.js redis 4.x

const client = await createClient({ url: "redis://localhost:6379" }).connect();
await client.set("user:42", '{"nome":"Ana"}', { EX: 3600 });
console.log(await client.get("user:42"));
```

```rust
// Rust redis 1.x
let mut con = redis::Client::open("redis://127.0.0.1:6379/")?.get_connection()?;
redis::cmd("SET").arg("user:42").arg(r#"{"nome":"Ana"}"#).arg("EX").arg(3600).query::<()>(&mut con)?;
let v: String = redis::cmd("GET").arg("user:42").query(&mut con)?;
```

---

## Comandos Suportados

* **Strings:** `GET`, `SET` (`NX`/`XX`/`GET`/`EX`/`PX`/`EXAT`/`PXAT`/`KEEPTTL`), `SETNX`, `SETEX`, `PSETEX`, `GETSET`, `GETDEL`, `GETEX`, `MGET`, `MSET`, `MSETNX`, `INCR`, `DECR`, `INCRBY`, `DECRBY`, `APPEND`, `STRLEN`, `GETRANGE`/`SUBSTR`
* **Hashes:** `HSET`, `HMSET`, `HGET`, `HMGET`, `HDEL`, `HEXISTS`, `HLEN`, `HGETALL` (RESP2/RESP3), `HKEYS`, `HVALS`, `HINCRBY`, `HSCAN`, `HEXPIRE` (`NX`/`XX`/`GT`/`LT`), `HPTTL`
* **Sorted Sets:** `ZADD` (`NX`/`XX`/`GT`/`LT`/`CH`), `ZREM`, `ZSCORE`, `ZRANK`, `ZREVRANK`, `ZCARD`, `ZRANGE`, `ZREVRANGE`, `ZRANGEBYSCORE`, `ZREMRANGEBYSCORE`, `ZINCRBY`
* **Lists:** `LPUSH`, `RPUSH`, `LPOP`, `RPOP`, `LLEN`, `LRANGE`, `LINDEX`, `LSET`, `LREM`, `LTRIM`, `LPOS`, `LMOVE`, `BLPOP`, `BRPOP`
* **Sets:** `SADD`, `SREM`, `SISMEMBER`, `SMISMEMBER`, `SMEMBERS`, `SCARD`, `SPOP`, `SRANDMEMBER`, `SUNION`, `SINTER`, `SDIFF`, `SUNIONSTORE`, `SINTERSTORE`, `SDIFFSTORE`, `SMOVE`, `SSCAN`
* **Streams:** `XADD` (`MAXLEN`/`MINID`), `XLEN`, `XRANGE`, `XREVRANGE`, `XDEL`, `XTRIM`, `XREAD` (`BLOCK`), `XGROUP`, `XREADGROUP`, `XACK`, `XPENDING`, `XCLAIM`, `XINFO`
* **Pub/Sub:** `SUBSCRIBE`, `UNSUBSCRIBE`, `PSUBSCRIBE`, `PUNSUBSCRIBE`, `PUBLISH`, `PUBSUB`
* **Lua 5.1 Multi-Core:** `EVAL`, `EVALSHA`, `EVAL_RO`, `EVALSHA_RO`, `SCRIPT LOAD|EXISTS|FLUSH` (`cjson`, `bit`, timeout cooperativo)
* **Transações:** `MULTI`, `EXEC`, `DISCARD`, `WATCH`, `UNWATCH` (incluindo `EXECABORT` e descarte em `RESET`/desconexão)
* **ACLs:** `ACL SETUSER|DELUSER|LIST|GETUSER|WHOAMI|CAT`, `AUTH <user> <pass>` (isolamento `~prefix:*` aplicado inclusive dentro de `EVAL`/`redis.call`)
* **Replicação Forkless:** `REPLICAOF`, `REPLICAOF NO ONE`, `WAIT`, `INFO replication`
* **Cluster Mode:** `CLUSTER NODES|SLOTS|SHARDS|INFO|MYID|MEET|ADDSLOTS|ADDSLOTSRANGE|DELSLOTS|REPLICATE|SETSLOT|FAILOVER|KEYSLOT|COUNTKEYSINSLOT|GETKEYSINSLOT`, `ASKING`, `MIGRATE`
* **Chaves:** `DEL`, `UNLINK`, `EXISTS`, `TOUCH`, `EXPIRE`/`PEXPIRE`/`EXPIREAT`/`PEXPIREAT` (`NX`/`XX`/`GT`/`LT`), `TTL`, `PTTL`, `EXPIRETIME`, `PEXPIRETIME`, `PERSIST`, `TYPE`, `KEYS`, `SCAN` (`TYPE`), `RANDOMKEY`, `RENAME`, `RENAMENX`, `DBSIZE`, `FLUSHDB`, `FLUSHALL`
* **Prefix-Aware Engine:** `PREFIX.DEL`, `PREFIX.BUMP`, `PREFIX.CONFIG SET/GET/DEL`, `PREFIX.INFO`, `INFO prefixes`
* **Stale-While-Revalidate (SWR):** `SW.SET` (`SOFT`/`HARD`/`LEASE`), `SW.GET` (`fresh`/`refresh`/`stale`/`miss`)
* **Tiered Storage:** `--spill-dir`, `INFO tiered` e métricas `crabcache_tiered_*` em `/metrics`
* **Persistência:** `SAVE`, `BGSAVE`, `LASTSAVE`, `BGREWRITEAOF`, `SHUTDOWN [SAVE|NOSAVE]`
* **Conexão e servidor:** `PING`, `ECHO`, `SELECT 0`, `QUIT`, `RESET`, `AUTH`, `HELLO 2|3`, `CLIENT`, `COMMAND`, `CONFIG GET/SET/RESETSTAT`, `INFO`, `TIME`, `MEMORY USAGE`

**O que ainda NÃO existe (limites transparentes):**
- Módulos/tipos especializados: `Bitmaps`, `HyperLogLog`, `Geospatial`, `RedisJSON`, `RediSearch`, `TimeSeries`, `Bloom/Cuckoo` e `FCALL` (Redis Functions).
- Múltiplas DBs (`SELECT 1..15` — apenas `SELECT 0`), `CLIENT TRACKING`, `SORT`, `DUMP`/`RESTORE` no formato RDB do Redis e Sentinel dedicado.

---

## Configuração

Toda opção pode vir da linha de comando ou de variável de ambiente (`crabcache --help`):

| Flag | Variável | Padrão | Descrição |
|---|---|---|---|
| `--bind` | `CRABCACHE_BIND` | `127.0.0.1` | Use `0.0.0.0` só com `--requirepass`/ACL ou firewall |
| `--protected-mode` | `CRABCACHE_PROTECTED_MODE` | `true` | Recusa subir num bind fora do loopback sem `--requirepass` (ou mTLS só com TLS) |
| `--port` | `CRABCACHE_PORT` | `6379` | Porta TCP RESP. Com `--tls-port > 0` e sem `--port` explícito, só o TLS abre |
| `--tcp-backlog` | `CRABCACHE_TCP_BACKLOG` | `4096` | Backlog de `listen()` para TCP, TLS e métricas (mín. `128`) |
| `--tls-port` | `CRABCACHE_TLS_PORT` | `0` | Porta TLS nativa (`rustls`, zero OpenSSL) |
| `--tls-cert-file` / `--tls-key-file` / `--tls-ca-cert-file` | `CRABCACHE_TLS_*` | — | Certificado PEM, chave privada e CA opcional (mTLS) |
| `--metrics-port` / `--metrics-bind` | `CRABCACHE_METRICS_*` | `0` / `127.0.0.1` | Endpoint HTTP para `/metrics` (Prometheus) e `/healthz`. No Docker, use `--metrics-bind 0.0.0.0` para publicá-lo |
| `--threads` / `--io-conns-per-thread` | `CRABCACHE_THREADS` / `...` | nº CPUs / `32` | Threads de I/O com ativação adaptativa |
| `--shards` | `CRABCACHE_SHARDS` | `64 × threads` | Shards independentes na memória |
| `--maxmemory` / `--maxmemory-rss` | `CRABCACHE_MAXMEMORY*` | `0` (sem limite) | Limite contabilizado e guarda real de RSS do SO |
| `--maxmemory-policy` / `--maxmemory-samples` | `CRABCACHE_MAXMEMORY_*` | `noeviction` / `5` | `allkeys-lru`, `allkeys-lfu`, `allkeys-random` |
| `--requirepass` / `--maxclients` | `CRABCACHE_*` | — / `10000` | Senha do usuário `default` e limite de conexões |
| `--timeout` | `CRABCACHE_TIMEOUT` | `300` | Fecha conexões ociosas após N segundos (`0` desliga; clientes em `SUBSCRIBE` não são afetados) |
| `--compression` / `--compression-algorithm` | `CRABCACHE_COMPRESSION*` | desligado / `auto` | CrabPack v2 (`auto`, `zstd` ou `lz4`) |
| `--compression-min-idle` / `--compression-min-size` | `CRABCACHE_COMPRESSION_*` | `60` / `64` | Critérios de elegibilidade para compressão |
| `--compression-latency-target-us` | `CRABCACHE_COMPRESSION_LATENCY_TARGET_US` | `500` | Latência-alvo (µs) para recuo adaptativo |
| `--dir` / `--dbfilename` / `--save` | `CRABCACHE_*` | `.` (`/data` no Docker) / `dump.crab` / vazio | Diretório, nome do snapshot e regras de auto-save |
| `--enable-protected-configs` | `CRABCACHE_ENABLE_PROTECTED_CONFIGS` | `no` | Libera `CONFIG SET dir`/`dbfilename` em tempo de execução: `no`, `local` ou `yes` |
| `--appendonly` / `--appendfsync` / `--aof-compact-on-save` | `CRABCACHE_*` | `false` / `everysec` / `true` | WAL *forkless* e compactação automática pós-snapshot |
| `--spill-dir` / `--spill-max-bytes` / `--spill-min-size` | `CRABCACHE_SPILL_*` | vazio / `0` / `256` | Tiered Storage RAM → CrabPack → NVMe/Disco |
| `--lua-time-limit` | `CRABCACHE_LUA_TIME_LIMIT` | `5000` | Timeout cooperativo (ms) para scripts Lua |
| `--replicaof` / `--replica-read-only` / `--repl-backlog-size` | `CRABCACHE_*` | — / `true` / `1mb` | Replicação Primary → Replica 100% *forkless* |
| `--cluster-enabled` / `--cluster-secret` / `--cluster-node-timeout` | `CRABCACHE_CLUSTER_*` | `false` / — / `15000` | Cluster Mode (16.384 slots, gossip e failover). O segredo é obrigatório e precisa ser igual em todos os nós |

---

## Como Funciona

* **Thread-per-core:** cada thread de I/O tem seu próprio runtime e seu próprio `epoll`/`kqueue`. Uma conexão vive na mesma thread sem migrar, e lotes em pipeline saem em um único `write()`.
* **Shards + `Entry` de 16 bytes:** cada chave ocupa exatamente 16 bytes em blocos fixos (`Chunked`, sem realocações de `Vec`) + uma única alocação contígua com chave, valor e TTL opcional.
* **100% *forkless*:** snapshots `.crab`, `BGREWRITEAOF` e full-sync de replicação usam epoch + pré-imagem por shard, evitando picos de *Copy-on-Write* do `fork()`.
* **Parser incremental** com os mesmos limites de protocolo do Redis (`--proto-max-bulk-len`, `--client-query-buffer-limit`).

Detalhes completos em [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) e no [Guia Interativo](https://rogerfelipensk.github.io/crabcache/).

---

## Testes, Chaos & Reprodutibilidade

```bash
# Suíte completa (unitários, integração, persistência, Lua, replicação, cluster e diferencial vs Redis)
cargo nextest run --release

# Teste condensado de hardening/chaos em Rust
cargo test --release --test hardening_chaos -- --ignored --nocapture

# Suíte distribuída multi-nó (Cluster 6 nós + Proxy TCP de partição + Crash Loop)
python3 scripts/chaos/run_hardening.py --profile quick --out-dir /tmp/crabcache-hardening-run

# Benchmark head-to-head Lua vs Redis local
python3 scripts/bench-lua.py --repeats 5

# Verificar consistência dos relatórios e gráficos publicados (executado no CI)
python3 scripts/report-read-analysis.py --check
python3 scripts/gen-charts-v013.py --check
```

O CI executa `fmt`, `clippy -D warnings`, build na MSRV (Rust 1.99), testes completos em Linux e macOS (com `CRABCACHE_REQUIRE_REDIS=1` e `100` seeds diferenciais), `cargo audit`, validação de documentos/gráficos e smoke test da imagem Docker. Instruções de soak de longa duração (1h–12h em Linux/AWS) estão em [docs/HARDENING.md](docs/HARDENING.md).

---

## Migrando da 0.1

| 0.1 | 0.2+ |
|---|---|
| Protocolo de texto próprio (`PUT k v`) e cliente `crabcache-client-js` | Protocolo do Redis: use qualquer cliente Redis (`SET k v`) |
| Porta `8000` / Métricas `9090` | Porta `6379` / `--metrics-port` opcional (`/metrics` + `/healthz`) |
| `CRABCACHE_BIND_ADDR` / `CRABCACHE_SERVER_TYPE` | `CRABCACHE_BIND` (escuta em `127.0.0.1` por padrão) |

## Roadmap

1. **Guia Interativo completo (Módulos 2–5):** expandir o simulador no GitHub Pages com CrabPack v2, Persistência *Forkless*/SWR, Lua/Streams/ACL e Cluster Mode visual (16.384 slots + failover).
2. **Soak distribuído multi-hora em Linux/AWS:** rodar `scripts/chaos/run_hardening.py --profile soak` (1h–12h) em EC2 com `tc netem` real e publicar o relatório.
3. **Consultas estruturadas em JSON:** consultas parciais (`JSON.GET user:1 $.email`) integradas ao CrabPack sem descomprimir o objeto inteiro.
4. **Slabs por shard e strings curtas inline:** reduzir ainda mais o overhead de alocação para valores pequenos.

## Contribuindo

Contribuições são bem-vindas. Veja o [CONTRIBUTING.md](CONTRIBUTING.md) e reporte problemas de segurança de forma privada, como descrito no [SECURITY.md](SECURITY.md).

## Licença

MIT. Veja [LICENSE](LICENSE).
