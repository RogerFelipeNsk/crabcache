# Auditoria crítica de benchmarking — CrabCache vs Redis

- **Data:** 2026-12-03
- **Auditor:** sessão de validação independente (não é o autor dos benches)
- **Escopo:** o que o CrabCache é, como funciona, por que existe; se os números publicados no `README` e nos relatórios de validação são interpretáveis como afirmações sobre sistemas reais; quais testes faltam frente a dores reais de Redis em produção
- **Checkout auditado:** árvore local `crabcache/` (README `v0.13.0`, experimento AWS rotulado `v0.8.0`)
- **Público deste documento:** um segundo agente deve **verificar cada ponto** contra o código e os artefatos, não contra a memória desta sessão

Como ler este relatório:

1. Cada ponto tem um **ID** (`P01`…), uma **afirmação**, **evidência com caminho de arquivo**, **como verificar** e uma **severidade**.
2. Severidades: `FATO` (reproduzível no repo), `INTERPRETAÇÃO` (o fato existe; a leitura é discutível), `LACUNA` (o repo não mede isso).
3. Números copiados dos relatórios usam o separador original do ficheiro (`.` ou `,`). Não arredondar de novo na verificação: conferir o texto-fonte.
4. Caminhos são relativos à raiz do crate `crabcache/` (onde estão `README.md`, `src/`, `docs/`, `benchmarks/`).

Fontes primárias (ler nesta ordem):

| Papel | Caminho |
|---|---|
| Headlines públicos | `README.md` (linhas 30–125, 138–156) |
| Resultado AWS bruto | `benchmarks/aws_experiment/results/2026-12-03_032305Z/REPORT.md` |
| Plano AWS | `docs/experimento-aws.md` |
| Config Redis/CrabCache no experimento | `benchmarks/aws_experiment/infra/user_data/redis.sh.tftpl`, `crabcache.sh.tftpl` |
| Cenários E1–E8 | `benchmarks/aws_experiment/sim/scenarios.go` |
| Head-to-head local | `docs/validation/2026-12-03-full-parity/REPORT.md` |
| Lua pool | `docs/validation/2026-12-03-lua-pool/REPORT.md` |
| CrabPack v0.13.0 | `docs/validation/2026-12-03-crabpack-read-v013/REPORT.md` |
| Chaos/soak | `docs/validation/2026-12-03-hardening/REPORT.md` |
| Benches locais 2026-10-09 | `docs/BENCHMARKS.md` |
| Arquitetura (parcialmente stale) | `docs/ARCHITECTURE.md` |
| Código de invalidação | `src/commands/prefix.rs`, `src/commands/keys.rs`, `src/commands/mod.rs` |

---

## 0. Veredito executivo

Os artefatos numéricos **existem e em geral batem com o `README`** (medianas copiadas corretamente). O problema não é fraude aritmética. O problema é **seleção de células, comparações de APIs diferentes, Redis destunado, NIC com burst, N=3 com amplitude de 7×, e headlines que o próprio `REPORT.md` da AWS contradiz nas linhas vizinhas**.

O CrabCache é um servidor RESP2/RESP3 em Rust, thread-per-core, shards com mutex, persistência sem `fork()`, mais três features que o Redis OSS não tem (`CrabPack`, `PREFIX.DEL` por geração, `SW.SET`/`SW.GET`). Isso é pesquisa/educação (`README` linha 20: “Ainda não é recomendado para produção crítica”). Os números de microbench e o experimento AWS **não substituem** uma validação de produção.

**O que sobrevive a auditoria:** thread-per-core ganha de Redis *single-thread de comando* em pipeline alto; CoW do `fork()` no Redis é real; CrabPack em JSON sintético homogêneo comprime muito no Linux; `PREFIX.DEL` é O(1) *no comando*; o harness local (zero miss, SHA-256, ordem alternada, readback byte-a-byte) é acima da média.

**O que não sobrevive como headline:** 2,90× / 1,95× AWS como resultado estável; −90,3% RAM como expectativa de produção; 1.456× de invalidação; −98,7% de carga no Postgres como vitória do motor; 4M ops/s locais como capacidade de produção; soak de 30 s / ~2,5 min como evidência de estabilidade.

---

## 1. O que o sistema é, como faz, por que faz

### P01 — Modelo de execução

- **Afirmação:** um binário fala Redis (RESP2/RESP3). Thread principal aceita e entrega conexões à thread de I/O menos carregada. Cada I/O é Tokio single-thread; a conexão não migra. `Db` = `2^k` shards (padrão 64 por thread). Strings quentes usam `Entry` de 16 bytes; Hash/ZSet/List/Set/Stream vivem em `Object` auxiliar.
- **Evidência:** `docs/ARCHITECTURE.md` linhas 1–73 (diagrama e shards); `src/store/object.rs` (`new_hash`, `new_zset`, `new_list`, `new_set` usam `HashMap` / `BTreeSet` / `VecDeque` / `HashSet`).
- **Como verificar:** ler o bloco inicial de `ARCHITECTURE.md`; grep `struct Object` e `enum Body` em `src/store/object.rs`. Confirmar que **não** há listpack/intset/quicklist.
- **Severidade:** `FATO`
- **Implicação para bench:** Redis ganha memória em hashes/sets/listas *pequenas* por encodings compactos. Os benches de memória publicados usam **strings** 10/100/1000 B (`docs/BENCHMARKS.md` secção Memória), onde esses encodings não entram.

### P02 — Por que existe (as três contas do Redis OSS)

- **Afirmação:** o desenho ataca (1) uma thread de comando, (2) `fork()`+CoW no snapshot, (3) ausência de compressão por dicionário / invalidação O(1) de prefixo / anti-stampede nativo.
- **Evidência:** tabela “Diferenciais” em `README.md` linhas 30–41; persistência forkless em `ARCHITECTURE.md` linhas 184–188.
- **Como verificar:** a tabela do README; confirmar que o experimento AWS **não** compara DragonflyDB nem KeyDB (grep `dragonfly` / `keydb` no crate — deve ser vazio).
- **Severidade:** `FATO` (intenção) + `LACUNA` (baseline multi-thread ausente)

### P03 — `ARCHITECTURE.md` está stale em relação ao README `v0.13.0`

- **Afirmação:** `ARCHITECTURE.md` ainda declara tipos só `String`/`Hash`/`ZSet` e “ainda sem `WATCH`, Lua, pub/sub, ACL ou replicação”.
- **Evidência:** `docs/ARCHITECTURE.md` linhas 190–193. Contradição: `README.md` linha 20 lista `List`, `Set`, `Stream`, `PUB/SUB`, `WATCH`, Lua, ACL, replicação, cluster; existem `src/lua.rs`, `src/pubsub.rs`, `src/acl.rs`, `tests/streams.rs`, `tests/replication.rs`.
- **Como verificar:** diff mental das duas listas; `ls src/lua.rs src/pubsub.rs src/acl.rs tests/streams.rs`.
- **Severidade:** `FATO` (doc errado). Não invalida benches; invalida quem usar `ARCHITECTURE.md` como mapa do produto.

### P04 — `PREFIX.DEL` não apaga; `UNLINK` não é lazy-free

- **Afirmação A:** `PREFIX.DEL` incrementa geração (`bump_generation`) e responde o id; não percorre shards.
- **Evidência A:** `src/commands/prefix.rs` linhas 12–23.
- **Afirmação B:** RAM só volta no sweep cooperativo (`expire_cycle` ~100 ms). O teste de integração espera até **6 s**.
- **Evidência B:** `docs/ARCHITECTURE.md` linhas 151–153; `tests/prefix_engine.rs` função `o1_prefix_del_latency_and_background_reclaim` (espera `from_secs(6)` após o comando).
- **Afirmação C:** `UNLINK` despacha para `keys::del` (o mesmo handler de `DEL`).
- **Evidência C:** `src/commands/mod.rs` linhas 563–564 (`b"DEL"` e `b"UNLINK"` → `keys::del`).
- **Como verificar:** ler as três referências. No Redis, `UNLINK` é lazy-free assíncrono; aqui não.
- **Severidade:** `FATO`. Muda a leitura de E7 e de qualquer “invalidação sem bloquear”.

### P05 — `KEYS` ainda é O(N) e segura todos os shards

- **Afirmação:** `keys()` itera `0..shard_count()`, dá lock em cada shard, varre entries + objects + spilled.
- **Evidência:** `src/commands/keys.rs` linhas 298–338.
- **Como verificar:** ler a função. Confirmar ausência de limite / yield.
- **Severidade:** `FATO`. O CrabCache **não** resolve a clássica dor `KEYS` em produção; oferece `PREFIX.DEL` como alternativa *se* o cliente migrar de API.

### P06 — `SCAN` admite garantia mais fraca que Redis

- **Afirmação:** cursor `(shard << 32) | position`; `swap_remove` pode pular chave já visitada.
- **Evidência:** comentário em `src/commands/keys.rs` linhas 340–344.
- **Como verificar:** ler o comentário e a implementação de `scan()` abaixo.
- **Severidade:** `FATO`

### P07 — Lua: pool por thread + lock por stripe de chave

- **Afirmação:** após `feat/lua-vm-pool`, scripts em chaves distintas paralelizam; a mesma chave serializa no stripe. Hotkey perde para Redis.
- **Evidência:** `src/lua.rs` `KeyLockStripes` (~linhas 99–182); `docs/validation/2026-12-03-lua-pool/REPORT.md` tabela secção 2: `LUA_EVALSHA_P16` 1.909× Redis; `LUA_EVALSHA_HOTKEY_P16` **0.920×**.
- **Como verificar:** confirmar o script do bench (rate limiter `INCR`+`EXPIRE 60`, keyspace 50k vs 1 key `hot:counter`).
- **Severidade:** `FATO`. O caso Lua mais comum em produção (contador / rate limit *global*) é o que perde.

---

## 2. Auditoria dos headlines do README (AWS E1–E8)

Fonte dos headlines: `README.md` linhas 73–81.
Fonte dos números brutos: `benchmarks/aws_experiment/results/2026-12-03_032305Z/REPORT.md`.
Método declarado: 3 repetições, ordem alternada, mediana `[mín–máx]`.

### P08 — Aritmética dos headlines vs `REPORT.md` (medianas)

O README copia as **medianas** corretamente nas células que escolheu. Verificar célula a célula:

| Headline README | Célula no REPORT AWS | Bate? |
|---|---|---|
| E1 seq 500w CrabCache **173.084** req/s, P99 **6,58 ms** | `crabcache_plain` seq 500: `173084`, P99 `6.579` | Sim (arredondamento 6.579→6,58) |
| E1 seq 500w Redis **59.668**, P99 **15,12 ms** | `redis` seq 500: `59668`, P99 `15.119` | Sim |
| E1 MGET 100w CrabCache **295.134** / Redis **151.380** | `crabcache_plain` mget 100: `295134`; redis `151380` | Sim |
| E3 250w 239.506 vs 131.501 | `crabcache_plain` 250: `239506`; redis `131501` | Sim |
| E4 1000w 40 vs 3.089 queries PG | `crabcache_swr` 1000: Queries PG `40`; redis `3089` | Sim |
| E5 59,0 vs 607,7 MiB | Post-Pack RSS pack `59.0`; redis `607.7` | Sim |
| E6 pico 85,7 vs 1.248,5; overhead +19,2 vs +600,7 | tabela E6 | Sim |
| E7 0,211 vs 307,243 ms | tabela E7 | Sim; 307.243/0.211 ≈ **1456×** |
| E8 client P99 2.089 vs 3.815 ms | crabcache 100: `2088.959`; redis 100: `3815.423` | Sim (2.089 s arredondado) |

- **Severidade:** `FATO` — não há transcrição errada das medianas escolhidas.
- **Como verificar:** abrir os dois ficheiros e cruzar a tabela do README com as linhas E1/E3–E8 do REPORT.

### P09 — Cherry-pick E1 MGET: Redis ganha na mediana em 250/500/1000 workers

O README só publica MGET **100w** (1,95×). O REPORT tem quatro linhas MGET. Copiar da tabela E1:

| Workers | `crabcache_plain` req/s mediana `[min–máx]` | `redis` mediana `[min–máx]` | Vencedor da mediana |
|---:|---|---|---|
| 100 | `295134 [47152–295163]` | `151380 [149040–152215]` | CrabCache |
| 250 | `59600 [44476–295859]` | `147602 [146880–149969]` | **Redis** |
| 500 | `42314 [42205–296118]` | `141289 [139935–141890]` | **Redis** |
| 1000 | `42995 [42895–273307]` | `122123 [121325–124340]` | **Redis** |

Notas:

- Em CrabCache, o **mínimo** de todas as linhas MGET está na banda ~42–47k req/s (teto de shaping que o próprio README admite na nota da linha 85).
- O **máximo** continua ~273–296k. Amplitude de até **7×** em N=3. A mediana de 250/500/1000 cai no piso, não no pico.
- Redis MGET é estável (faixa estreita). Redis **não** atinge o teto de rede porque satura ~1 vCPU (~100% CPU nas linhas redis da mesma tabela).

`295134 / 151380 ≈ 1.95`. A conta do destaque é certa; a **amostra** não representa o experimento MGET.

- **Como verificar:** `REPORT.md` secção “E1 — Cache Quente”, linhas `mget` 100/250/500/1000. Não usar o SVG `docs/img-v013/aws-highlights.svg` como fonte.
- **Severidade:** `FATO` (números) + `INTERPRETAÇÃO` (intenção de cherry-pick). A nota do README sobre burst **existe**, mas o destaque 1,95× não mostra as três células onde a mediana inverte.

### P10 — Cherry-pick E1 seq 500w: o mínimo do CrabCache é pior que Redis

Linha `crabcache_plain` seq 500: `173084 [43266–173946]`.
Linha `redis` seq 500: `59668 [59347–60723]`.

- Mínimo CrabCache **43.266 < 59.668** (Redis).
- P99 CrabCache seq 500: `6.579 [6.543–13.831]` — o README cita 6,58 ms, não o máx 13,8 ms.
- P99 CrabCache seq **1000**: `12.383 [12.351–235.647]` — spike de **236 ms** numa das três rodadas. Não aparece no README.

Ratio da mediana: `173084 / 59668 ≈ 2.90`. Aritmética ok; estabilidade não.

- **Como verificar:** mesmas linhas seq 500 e seq 1000 do REPORT E1.
- **Severidade:** `FATO`

### P11 — Cherry-pick E3: 250w no README, 500w omitido (Redis ganha)

| Workers | CrabCache req/s / P99 | Redis req/s / P99 |
|---:|---|---|
| 250 (README) | `239506` / `6.271 [4.135–11.719]` | `131501` / `4.891` |
| 500 (omitido) | `48323 [47815–48373]` / **`222.207` ms** | `127109` / **`9.719` ms** |

Hit rate 250w: CrabCache 97,4% vs Redis 94,8% — copiado. Em 500w CrabCache cai para 92,6% e o P99 explode.

- **Como verificar:** tabela E3 do REPORT.
- **Severidade:** `FATO`

### P12 — E2 perdido e “corrigido” sem reexecução no REPORT publicado

REPORT E2 `crabcache_plain` 500 workers: Connect P99 `1077.247 [1073.151–1080.319]` ms vs Redis `15.815`.
README linhas 85–86: backlog 128 da v0.8.0, “corrigido na v0.8.1”.
`docs/releases/v0.8.1.md` linhas 7–10: descreve o bug e a flag `--tcp-backlog 4096`.

O REPORT em `results/2026-12-03_032305Z/` é o experimento **v0.8.0**. Não há `REPORT.md` posterior com E2 reexecutado.

- **Como verificar:** `ls benchmarks/aws_experiment/results/` — só o timestamp `2026-12-03_032305Z`. Grep `1077` nesse REPORT. Grep E2 em `docs/releases/v0.8.1.md`. Confirmar que v0.8.1 **não** republica tabela E2 nova.
- **Severidade:** `FATO` (bug existiu; correção de código reivindicada) + `LACUNA` (número pós-fix ausente)

### P13 — E4 não compara o mesmo algoritmo

`runE4` em `benchmarks/aws_experiment/sim/scenarios.go`:

- `hotKeys = 5` (linha 724)
- CrabCache: `SW.SET` SOFT 1500 / HARD 10000 / LEASE 2000; leitura `SW.GET`; só o holder do lease consulta PG (linhas 737–798)
- Redis: `SET` com TTL `1500 * time.Millisecond`; leitura `GET`; todo miss consulta PG e `SET` de novo (linhas 742–809)
- Workers dormem `2 * time.Millisecond` entre pedidos (linha 815)

Headline −98,7%: `(3089 − 40) / 3089 ≈ 0.987`. Aritmética ok.

Isso mede **lease nativo vs GET+TTL ingênuo em 5 chaves**, não CrabCache vs Redis-the-engine. Redis em produção implementa o mesmo padrão com Lua (`SET key NX PX` + valor stale) ou singleflight no cliente.

- **Como verificar:** ler `runE4` (a partir da linha 715). Confirmar que **não** existe modo `redis_swr` / Lua lease no `scenarios.go` (grep `SW.SET` e `EVAL`).
- **Severidade:** `FATO` (código) + `INTERPRETAÇÃO` (headline como vitória de cache)

Variância omitida no README: CrabCache 1000w req/s `158717 [84038–353500]`, P99 `7.907 [1.640–33.215]`. Redis 1000w é estável `178547 [177473–180299]`, P99 `4.783`. Na mediana de req/s, Redis é *mais alto* (178k vs 159k); o destaque é só queries PG.

### P14 — E5 −90,3% é o melhor caso de JSON homogêneo; o próprio plano usa 2,5×

REPORT E5: payload `494.7` MiB; Redis RSS `607.7`; pack RSS `59.0`; ratio `38.83`.
`(607.7 − 59.0) / 607.7 ≈ 90.29%` → README −90,3%.

O mesmo documento de planeamento (`docs/experimento-aws.md` linha 223) diz: “Para planejamento conservador de produção (dados menos uniformes que JSON sintético), a tabela abaixo usa **2,5× de compressão conservadora**.”

Dataset: `user_perm:` / `user_menu:` / `user_profile:` — três schemas JSON, prefixo até o primeiro `:` de propósito (`experimento-aws.md` linhas 86–96). É o caso para o qual o CrabPack foi desenhado.

- **Como verificar:** E5 no REPORT; parágrafo 223 do plano; `dataset.go` / `UserMenuJSON` para ver schema repetido.
- **Severidade:** `FATO` (Linux RSS caiu) + `INTERPRETAÇÃO` (usar 38.8× / −90% como expectativa)

### P15 — CrabPack no macOS: `used_memory` cai, RSS **sobe**

`docs/validation/2026-12-03-crabpack-read-v013/REPORT.md` tabela secção 2, dataset `session`:

| Config | `used_memory` | `used_memory_rss` (macOS) |
|---|---:|---:|
| plain | 33,41 MiB | 40,98 MiB |
| pack `auto` | 14,26 MiB | **64,86 MiB** |
| redis | 37,55 MiB | 45,52 MiB |

Pack `auto` usa **mais RSS** que Redis no Mac (`MADV_FREE`). O README (linhas 154–155) documenta isso e aponta E5 Linux. Correto — desde que ninguém cite a tabela macOS de `used_memory` como RAM de processo.

`api_large` pack `auto`: `used_memory` 48,16 vs Redis 397,64 (−87,9%), mas RSS macOS **444,88 vs 406,52** (pack pior). Throughput 48×P16: pack `auto` **185.158** GET/s vs Redis **224.414** (Redis mais rápido na descompressão Zstd de ~4 KB).

- **Como verificar:** tabelas 1 e 2 do REPORT crabpack-read-v013.
- **Severidade:** `FATO`

### P16 — E6 mistura forkless **com** CrabPack; WAL maior; recovery mais lento

Config persist CrabCache (`crabcache.sh.tftpl` linhas 229–241): `--compression --compression-algorithm auto --compression-min-idle 0` **e** `--appendonly true`.
Config persist Redis (`redis.sh.tftpl` linhas 215–224): AOF everysec, **sem** compressão de valor.

REPORT E6:

| | Redis | CrabCache |
|---|---:|---:|
| Peak RSS | 1248.5 MiB | 85.7 MiB |
| Overhead RSS | +600.7 | +19.2 |
| Snapshot | 166.45 MiB | 25.79 MiB |
| WAL/AOF | **193.98 MiB** | **508.69 MiB** |
| Recovery | **1272 ms** | **2084 ms** |
| P99 durante BGSAVE | 0.527 ms | 0.481 ms |

`docs/releases/v0.8.1.md` linhas 12–13 **admite** WAL 508.69 MiB e recovery 2084 vs 1272, e adiciona `--aof-compact-on-save`. O README headline só mostra pico RSS 14,5×.

Isolar `fork()` vs forkless exigiria braço CrabCache persist **sem** pack. Esse braço não está em `runE6`.

- **Como verificar:** templates `persist)`; tabela E6; `runE6` em `scenarios.go` (`waitForCrabPack` só no ramo crab).
- **Severidade:** `FATO`

### P17 — E7 compara O(1) de geração com SCAN+UNLINK O(N)

`runE7` (`scenarios.go` ~1135–1265):

- CrabCache: um `PREFIX.DEL user_menu:`
- Redis: loop `SCAN MATCH user_menu:* COUNT 1000` + `UNLINK` das chaves
- Relógio envolve só esse bloco (`t0` / `invElapsed`)
- Verificação posterior: `EXISTS` em cada `user_menu:{id}` deve ser 0 — o que `PREFIX.DEL` satisfaz **sem** ter libertado RAM (P04)

Não há métrica de tempo até `VmRSS`/`used_memory` convergir no E7 AWS.

- **Como verificar:** `runE7` parte (b); comparar com `tests/prefix_engine.rs` que *espera* o reclaim.
- **Severidade:** `FATO` (APIs diferentes) + `INTERPRETAÇÃO` (“1.456× mais rápido” como trabalho equivalente)

### P18 — E8: P99 do cliente ≠ latência do cache; cold starts desiguais

REPORT E8:

| Alvo | Conc | Cold starts | Client P99 | Lambda P99 |
|---|---:|---:|---:|---:|
| redis | 50 | **10** | 3344.383 | 9.535 |
| crabcache | 50 | **0** | 3373.055 | 8.123 |
| redis | 100 | 0 | 3815.423 | **1.404** |
| crabcache | 100 | 0 | 2088.959 | **1.396** |

Na conc=50, Client P99 é **quase igual** (~3,3 s vs ~3,4 s). O destaque 2.089 vs 3.815 é conc=100. Lambda P99 interno empata (~1,4 ms). Cold start 10 vs 0 na primeira ronda é agendamento AWS, não o motor.

- **Como verificar:** tabela E8. `runE8` em `scenarios.go`.
- **Severidade:** `FATO`

---

## 3. Metodologia: o que o experimento *não* controla

### P19 — Redis AWS sem `io-threads`

Comando efetivo (`redis.sh.tftpl` 209–212):

```text
redis-server --bind 0.0.0.0 --port 6379 --protected-mode no
--save "" --appendonly no --maxclients 10000 --loglevel warning
```

Não há `--io-threads`, `--io-threads-do-reads`, `activedefrag`, `lazyfree-*`, `hz`, `tcp-backlog` explícito (Redis default 511, citado em `v0.8.1.md` linha 8).

CPU Redis nas linhas E1 ≈ **100%** (um núcleo). CrabCache seq 500 chega a **369%** (≈3,7/4 vCPU). Comparar “4 vCPU vs 4 vCPU” sem ligar I/O threads do Redis 8 é comparar **arquiteturas** (1 thread de comando vs thread-per-core), o que o README *quer* mostrar — mas não é Redis tunado no mesmo hardware.

Redis `io-threads` **não** paraleliza a execução de comandos (a thread principal continua serial). Mesmo ligando, o teto de GET/SET simples sobe sobretudo no networking. Ainda assim o braço tunado **não foi medido**.

- **Como verificar:** `grep io-threads benchmarks/aws_experiment/` deve ser vazio; CPU% na tabela E1 redis vs crabcache_plain.
- **Severidade:** `FATO` + `INTERPRETAÇÃO` (quão “justo” deve ser o baseline)

### P20 — Contradição “não-burstable” vs burst de rede `c7g.xlarge`

`docs/experimento-aws.md` linha 65: “Instâncias **não-burstable** (Graviton3 ARM64)” — refere família C vs T (CPU credits).

`c7g.xlarge` tem network **“Up to 12–15 Gbps”** (baseline muito menor + burst). README linha 85 admite créditos de rede e teto ~41k–52k req/s.

O plano promete instâncias que não burstam; o resultado **é** burst de NIC. As medianas altas de E1/E3 são créditos; as baixas são shaping.

- **Como verificar:** linha 65 do plano vs nota do README vs coluna `[mín]` E1. Documentação AWS de bandwidth `c7g.xlarge` (externa).
- **Severidade:** `FATO` (texto interno contraditório) + `INTERPRETAÇÃO` (impacto nas medianas — P09/P10 tornam o impacto visível)

### P21 — N=3 é insuficiente quando a amplitude é 7×

`docs/BENCHMARKS.md` linhas 140–144 já avisa: três rodadas não dão significância; cliente e servidor no mesmo host; macOS não dedicado.

O AWS usa o mesmo N=3 com dispersão *maior*. Mediana de três pontos com um outlier de burst não é estatística, é sorte de ordem.

- **Como verificar:** todos os `[mín–máx]` do REPORT AWS; contar `Reps` em `SimConfig` / `run.sh`.
- **Severidade:** `FATO` (N=3) + `INTERPRETAÇÃO` (insuficiência)

### P22 — Benches locais: loopback, persist off, mesmo host, Redis `malloc=libc`

`docs/validation/2026-12-03-full-parity/REPORT.md`: Darwin arm64, Redis `malloc=libc`, Stage 5A 50 conns, 100 B, 50k keys, 3 repeats.

`docs/BENCHMARKS.md`: `--save '' --appendonly no`; memtier/redis-benchmark no loopback.

`GET_P64` 4.098.623 vs 2.127.796 (1.93×) e `SET_P64` 1.99× são o microbench clássico (pipeline esconde RTT). `GET_P16` Redis ganha **0.937×** — o README local *mostra* isso (linha 104). Correto.

Redis em produção Linux usa jemalloc. Homebrew/`malloc=libc` enviesa memória local contra o Redis (`docs/BENCHMARKS.md` memória −13% a −26% em strings). E5 AWS no Linux é o número de RSS que importa.

- **Como verificar:** header do REPORT full-parity (`malloc=libc`); `scripts/benchmark.py` `server()` para Redis (`--save`, `--appendonly no`).
- **Severidade:** `FATO`

### P23 — Soak 30 s e “soak-5m” que corre ~2,5 min de cluster

README linha 125: soak 30 s, 1.096.649 ops — copia `full-parity` Stage 5B (`rss=15,548,416` = 14,83 MiB). Isso não é soak.

README linha 120: chaos ~2,58M ops, 84/84 WAIT 1. Fonte: `docs/validation/2026-12-03-hardening/REPORT.md` Stage 3 cenário 1:

- Header: `--duration-secs 300`, wall total `230.31s`
- Cenário 1 (cluster): **157.64 s** (não 300)
- Soma ops: 322978+321853+322364+322655+322557+322901+322901+322318 = **2.580.527** (+84 WAIT) ≈ 2,58M. Aritmética ok.
- 84 chaves WAIT 1; 672 bg keys. Escala de brinquedo frente a cluster Redis de produção.

README linha 122: “7 SIGKILL” em persistência. Stage 2 quick cenário 3 = **3** SIGKILL; Stage 3 soak cenário 3 = **4** SIGKILL; 3+4=7. O README **agrega duas corridas** (quick+soak) como se fosse um ensaio.

- **Como verificar:** os dois REPORTS; somar as 8 categorias de ops; não assumir 300 s de carga contínua.
- **Severidade:** `FATO`

### P24 — RSS do agente OS soma parent+children (correto para CoW)

`redis.sh.tftpl` / `crabcache.sh.tftpl`: `collect_metrics` soma `VmRSS` de todos os PIDs cujo `comm` casa. Durante `BGSAVE` Redis, o filho entra na soma. É o jeito certo de ver pico CoW.

Risco: Docker + processo auxiliar pode inflar. `match_proc` para redis é `comm.startswith("redis-")`. Verificar se só `redis-server` aparece nos `pids` do `raw.json` (não lido aqui linha-a-linha; o verificador deve abrir `results/2026-12-03_032305Z/raw.json` se existir).

- **Severidade:** `FATO` (método) + `LACUNA` (conferir `pids` no raw)

---

## 4. Head-to-head local e CrabPack CPU — o que o README já admite

### P25 — Redis ganha `GET_P16` e Lua hotkey; Lua v0.12 era 0.52×

Full-parity Stage 5A: `GET_P16` **0.937×**; `LUA_EVALSHA_P16` **0.520×** (mutex global, pré-pool).

Lua-pool REPORT: P16 **1.909×**, P64 **1.835×**, HOTKEY **0.920×**. README usa os números do pool, não o 0.52×. Correto desde que a versão seja v0.13.0.

Não misturar o Lua 0.52× do full-parity (commit `b11bcd98…`) com o 1.91× do pool (commit `4f1a1b67…`). São binários diferentes (SHA-256 distintos nos headers dos dois REPORTS).

- **Como verificar:** headers “Release Binary” / SHA-256 dos dois REPORTS; não média-los.
- **Severidade:** `FATO`

### P26 — CrabPack `auto` custa throughput em GET concorrente

Crabpack-read-v013 tabela 1, `session`, 48×P16 GET/s:

| Config | GET/s | µs CPU/GET |
|---|---:|---:|
| plain | 943.932 | 1,056 |
| pack `auto` | **613.063** | **1,595** |
| lz4 | 929.762 | 1,074 |
| redis | 872.937 | 1,146 |

Pack `auto` é ~30% mais lento que Redis neste GET. README enfatiza memória 3,52×; a tabela fina tem o custo. `lz4` recusa JSON ~300 B (92 chaves comprimidas em session; `net_memory_saved_bytes` **negativo**).

- **Como verificar:** REPORT crabpack-read-v013 tabelas 1–2.
- **Severidade:** `FATO`

---

## 5. Dores reais de Redis em produção × cobertura atual

Referências externas (o verificador deve abrir os URLs; não confiar neste resumo):

- Latência Redis (KEYS, fork, THP, expires): https://redis.io/docs/latest/operate/oss_and_stack/management/optimization/latency/
- MULTI unbounded: https://github.com/videolabs/mirrorbits/issues/149
- RSS/defrag expires: https://github.com/redis/redis/issues/13612
- Cluster PUBLISH OOM: https://github.com/redis/redis/issues/14310
- Replica qbuf OOM: https://github.com/redis/redis/issues/14334
- Rehash dict+expire: https://github.com/redis/redis/issues/11494
- Resharding lento: https://github.com/redis/redis/issues/7366

| ID | Dor de produção | O que o repo tem | O que falta (teste concreto) |
|---|---|---|---|
| T01 | `KEYS` / `SORT` / `LRANGE` / `SINTER` bloqueiam | `KEYS` O(N) (P05); sem bench de vizinho | Enquanto um cliente corre `KEYS *` em 5M keys, outro corre GET; HDR P99. Idem `LRANGE 0 -1` lista 1M, `ZRANGE` 500k, `SINTER` 2×1M |
| T02 | `fork()` + THP + CoW em dezenas de GB | E6 em ~0,6 GiB, THP não factorizado | Dataset 8–16 GiB, `BGSAVE` 60/60s, writes 50k/s, THP `always` vs `never` |
| T03 | Lua longo bloqueia o *server* | Pool + timeout; hotkey medido | Script 50 ms na key A; P99 GET na key B (deve isolar) e na key A (deve serializar) |
| T04 | Stampede de TTL | E4 vs GET ingênuo (P13) | Braço Redis+Lua lease; 10k keys com o mesmo `EXPIREAT` |
| T05 | Eviction storm `maxmemory` | testes de limite unitários | Working set 1.2× RAM, Zipf 0.99, 100k SET/s, P99 vs Redis `lazyfree-lazy-eviction` |
| T06 | Fragmentação RSS / expire dict | mimalloc `purge_delay=0` | 10M keys TTL curto, horas, `mem_fragmentation_ratio` |
| T07 | Replica `qbuf` → OOM | chaos partição 2k keys | `tc netem` 100 ms / 10% loss, master 100k SET/s, teto de buffer |
| T08 | `PUBLISH` fan-out no cluster | pub/sub + chaos sem PUBLISH | 2k clients `PUBLISH` em cluster 3P; RSS |
| T09 | Big key / hot key | Zipf E1, valores 1–3 KB | GET/DEL de 100 MiB; `INCR` 100% numa key (nativo, não só Lua) |
| T10 | `UNLINK` vs `DEL` objeto grande | `UNLINK`=`DEL` (P04) | DEL hash 1M campos; P99 GET paralelo |
| T11 | Rehash ~2^24 keys | — | Cruzar 16.777.216 keys com TTL; P99 no resize |
| T12 | `BGREWRITEAOF` / WAL I/O | crash loop curto; WAL E6 508 MiB | Rewrite sob 50k writes/s em gp3 3000 IOPS |
| T13 | Pipeline sem leitura / output buffer | limites de parser 1M args / 1 GB | 1M GET pipelined sem `read`; RSS após disconnect |
| T14 | Connection storm | E2 perdido (P12) | Reexecutar v0.8.1+; 5k SYN; Redis backlog 511 vs 4096 |
| T15 | Cluster resharding | migração de **4 keys** / 1 slot (full-parity Stage 3) | 10 GiB, 200 slots, tráfego misto |
| T16 | `BLPOP` / `XREAD BLOCK` wake | implementado | 10k clients bloqueados + 1 `LPUSH` |
| T17 | Streams PEL | testes funcionais | `XADD` 100k/s, 1 consumer lento, RAM do PEL |
| T18 | AOF/WAL `everysec` perda ≤1 s | SIGKILL em crash loop | Matar no pior instante; contar SET ACK perdidos vs Redis |
| T19 | TLS | rustls nativo; bench sem TLS | `redis-benchmark --tls` vs Redis |
| T20 | Payload não-JSON / já comprimido | datasets JSON sintéticos | protobuf, gzip, JPEG, UUID — pack deve recusar (cost-benefit) |
| T21 | Persistência **ligada** no path quente | quase todos os GET/SET locais com save off | 80/20 GET/SET, WAL everysec, BGSAVE 60s — mix de produção |
| T22 | Baseline Dragonfly/KeyDB | grep vazio (P02) | Mesmo harness E1/E5/E6 |
| T23 | Redis tunado | P19 | `--io-threads 4 --io-threads-do-reads yes` **e** default, lado a lado |

---

## 6. O que o repo faz *bem* (não apagar na verificação)

Estes pontos existem para o segundo agente **não** concluir que tudo é marketing.

### P27 — Harness local com falha explícita

`scripts/benchmark.py`: servidor tem de estar vazio; load `--pipe` zero erros e N replies; `DBSIZE==N`; zero `keyspace_misses`; readback byte-a-byte fora do timer; ordem invertida na 2ª repetição; artefacto stdout/stderr/command.json por passo.

- **Como verificar:** `Bench.load`, `verify_all`, `memtier`, `server()` no script.
- **Severidade:** `FATO` (qualidade do harness)

### P28 — Differential vs Redis real

`tests/differential.rs` + CI `CRABCACHE_REQUIRE_REDIS`. Full-parity: 168 passed (depois lua-pool 171). Não prova performance; prova que o subconjunto de comandos gerados não diverge em bytes (com tolerância de TTL).

### P29 — README local admite derrotas pontuais

`GET_P16` 0,94×; Lua hotkey 0,92×; nota de burst AWS; E2 backlog. O pecadilho é o **destaque** AWS, não a ausência total de notas.

### P30 — Status educacional explícito

`README.md` linha 20. Qualquer claim de “produção crítica” contradiz o próprio projeto.

---

## 7. Protocolo para o agente verificador

Executar nesta ordem. Marcar cada ID `CONFIRMA` / `REFUTA` / `PARCIAL` com citação.

1. **Cruzar README × REPORT AWS** — P08 a P18. Não usar SVGs. Recalcular ratios: `173084/59668`, `295134/151380`, `(3089-40)/3089`, `(607.7-59.0)/607.7`, `307.243/0.211`, `1248.5/85.7`.
2. **Ler `runE4` e `runE7`** — P13, P17. Confirmar 5 hot keys, TTL 1500 ms, ausência de Lua no Redis, SCAN COUNT 1000.
3. **Ler templates Docker** — P16, P19. Redis sem `io-threads`; CrabCache persist com `--compression`.
4. **Ler `prefix.rs` + `mod.rs` UNLINK + `keys.rs` KEYS/SCAN** — P04, P05, P06.
5. **Ler `ARCHITECTURE.md` 190–193 vs README 20** — P03.
6. **Lua REPORT vs full-parity Lua** — P07, P25. Binários/SHA diferentes.
7. **CrabPack v013 tabelas 1–2** — P15, P26. RSS macOS vs `used_memory`.
8. **Hardening REPORT** — P23. Somar ops; duração 157.64 s vs flag 300; 3+4 SIGKILL.
9. **Grep `dragonfly` / `keydb` / `io-threads`** — P02, P19, T22.
10. **Não reexecutar AWS** salvo se o utilizador pedir. A auditoria é dos artefactos versionados. Se reexecutar: instância com bandwidth baseline documentado, N≥11, Redis com e sem `io-threads`, E2 na v0.8.1+, quatro braços no E6, Redis+Lua no E4, métrica de reclaim no E7.

Critério de refutação: um ponto `FATO` só cai se o ficheiro citado **não** contém o texto/número indicado (path mudou, linha shiftou, número diferente). Um ponto `INTERPRETAÇÃO` pode ser contestado com argumento; o facto subjacente permanece.

---

## 8. Bateria mínima antes de republicar headlines

Prioridade 1 (mesmo harness AWS, sem burst):

1. Caches em instância de network baseline (não “up to 15 Gbps”), ou caches `c7g.2xlarge`.
2. Redis default **e** Redis `--io-threads 4 --io-threads-do-reads yes`.
3. N≥11, publicar p10/p50/p90, não só mediana de 3.
4. README com **todas** as células E1 MGET 250–1000 e E3 500w (incluindo onde Redis ganha).
5. E2 reexecutado com `--tcp-backlog 4096`.
6. E6 em quatro braços: Redis persist; CrabCache persist plain; CrabCache persist pack; Redis `save ""` (controle).
7. E4 com Redis+Lua lease.
8. E7 com (a) latência do comando, (b) tempo até RSS/`used_memory`, (c) P99 GET no prefixo e fora dele durante o sweep.

Prioridade 2: T01–T04, T09–T10, T14, T21, T22 da tabela da secção 5.

Prioridade 3: corrigir `ARCHITECTURE.md`; documentar `UNLINK`=síncrono e `SCAN` mais fraco; soak 4–12 h com curva de RSS; não agregar quick+soak como um único “7 SIGKILL”.

---

## 9. Resumo para o segundo agente (uma página)

| Headline público | Número no artefacto | O que o artefacto *também* diz | Veredito |
|---|---|---|---|
| E1 2,90× seq 500w | mediana 173084 vs 59668 | min CrabCache 43266; P99 até 13,8 ms (500w) / 236 ms (1000w) | Mediana ok; estabilidade não |
| E1 1,95× MGET 100w | 295134 vs 151380 | MGET 250/500/1000: mediana CrabCache 42–60k, Redis 122–148k | Cherry-pick |
| E3 1,82× 250w | 239506 vs 131501 | E3 500w: 48323 / P99 222 ms vs Redis 127109 / 9,7 ms | Cherry-pick |
| E4 −98,7% PG | 40 vs 3089 | 5 keys; SW vs GET ingênuo; Redis req/s mediana *maior* em 1000w | Feature, não engine |
| E5 −90,3% RSS | 59.0 vs 607.7 | JSON sintético; plano usa 2,5×; Mac RSS sobe com pack | Melhor caso |
| E6 14,5× pico RSS | 85.7 vs 1248.5 | Pack ligado; WAL 508 vs AOF 194; recovery 2084 vs 1272 | Mistura forkless+pack |
| E7 1456× | 0.211 vs 307.243 ms | Bump de geração vs SCAN+UNLINK; reclaim não medido no E7 | APIs diferentes |
| E8 P99 2,1 vs 3,8 s | 2088.959 vs 3815.423 | Lambda P99 ~1,4 ms empate; cold starts 0 vs 10 na ronda 50 | Dominado pela Lambda |
| Local 4M GET P64 | 4098623 vs 2127796 | Loopback, P=64, persist off, mesmo host; GET_P16 Redis ganha | Microbench |
| Lua 1,91× | 696864 vs 364964 | Hotkey 0.92×; v0.12 era 0.52× noutro binário | Depende da chave |
| Soak / chaos 2,58M ops | soma das 8 categorias | 157 s de cluster, 84 keys WAIT, 6 nós | Smoke, não soak |

Fim do relatório. O verificador deve anexar uma tabela `ID → CONFIRMA/REFUTA/PARCIAL` a este diretório quando terminar.
