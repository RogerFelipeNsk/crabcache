# Arquitetura

O CrabCache v2 (`v0.14.1`) é um único binário que fala o protocolo do Redis, em RESP2 ou RESP3 (via `HELLO 3`). Por isso `redis-cli`,
`redis-benchmark`, `memtier_benchmark` e as bibliotecas cliente do Redis funcionam sem alteração.

```
thread principal: accept + expiração ativa + evictor
  │  entrega cada conexão a uma thread de I/O (adaptativo)
  ▼
threads de I/O (1 por núcleo), cada uma com seu runtime tokio e seu kqueue/epoll
  └─ uma task por conexão
       lê → analisa todos os comandos completos → executa (Lua/ACL/Cluster/Db) → acumula respostas → um write
                                   │
                                   ▼
                     Db: 2^k shards compartilhados, cada um um Mutex<Shard>
                       Shard: strings em blocos (Entry 16B) + objetos auxiliares (Hash/ZSet/List/Set/Stream) + min-heap de expiração
```

## Threads e conexões

* **Thread-per-core.** Cada thread de I/O roda um runtime tokio single-thread com seu próprio driver de
  eventos. Uma conexão é lida, executada e respondida na mesma thread, sem despertares entre threads.
  No runtime multi-thread usado antes (com roubo de tarefas), a eficiência por núcleo caía 27% com 2
  threads e 55% com 4.
* **TLS / mTLS nativo (`src/tls.rs`).** Quando `--tls-port > 0`, a validação dos PEMs ocorre antes de
  abrir sockets e o acceptor usa `tokio-rustls` + `rustls` (provedor `ring`, sem OpenSSL e sem `unsafe`).
  O listener aceita conexões TCP e/ou TLS em paralelo, respeita `--maxclients` e envia o socket para a
  thread de I/O atribuída, onde o handshake TLS roda com timeout de 10 s antes do loop genérico
  `serve<S: AsyncRead + AsyncWrite + Unpin>`. Com `--tls-ca-cert-file`, o servidor exige certificado
  de cliente assinado por essa CA (mTLS).
* **Observabilidade HTTP (`src/metrics_http.rs`).** Quando `--metrics-port > 0`, um listener HTTP/1.1
  mínimo sobre `tokio::net::TcpListener` (sem frameworks HTTP externos, limite de 8 KiB e timeout de 5 s)
  expõe `GET /healthz` (`200 ok\n`, ou `503` durante carregamento de snapshot/WAL) e `GET /metrics` no
  formato Prometheus 0.0.4.
* **Distribuição adaptativa.** A thread principal aceita conexões e entrega cada uma à thread ativa
  menos carregada. Só ficam ativas `ceil(conexões / io-conns-per-thread)` threads (padrão 32). Com carga
  leve, poucas threads bem ocupadas gastam menos CPU com despertares do que muitas threads ociosas.
  Medido: 156k rps com 1 thread contra 93k com 10, para 50 clientes sem pipeline.
* Uma conexão fica na mesma thread até fechar; ainda não há migração entre threads.

## Caminho de uma requisição

* `src/server.rs` lê para um `BytesMut`, analisa e executa **todos** os comandos completos do buffer e
  só então escreve. As respostas se acumulam num único buffer de saída e saem num único `write`
  (descarregado antes se passar de 64 KB). Com pipelining, isso agrupa muitas respostas por syscall.
* `src/protocol/parser.rs` é incremental: um multibulk parcial guarda posição e argumentos entre
  leituras, e uma linha inline incompleta lembra até onde já foi varrida. O parsing é linear nos bytes
  recebidos. Os limites seguem o Redis: linhas inline e cabeçalhos de 64 KB, bulk strings de 512 MB,
  1M de argumentos, mais um limite de buffer por cliente (1 GB por padrão). Erros de protocolo
  respondem `-ERR Protocol error: ...` e fecham a conexão.
* Os argumentos são fatias emprestadas do buffer de leitura; nada é copiado até um valor ser gravado.

## Armazenamento

* `Db` faz hash das chaves com `ahash` e semente aleatória por processo (resistente a hash flooding).
  O shard é escolhido pelos bits 40+ do hash, independentes dos bits que o `hashbrown` usa para
  buckets e tags. O padrão é 64 shards por thread, cada mutex na sua própria linha de cache de 128 bytes.
* **`Entry` tem 16 bytes**: um ponteiro para uma única alocação, o tamanho da chave (os dois bits mais
  altos indicam TTL e compressão) e 32 bits de metadados de eviction. A alocação contém
  `[tamanho armazenado: u32][expiração: u64, só com TTL][dicionário: u32, tamanho original: u32, só se
  comprimido][chave][valor]`. Campos opcionais não custam nada quando ausentes. Fora as duas chamadas de configuração do mimalloc em `src/main.rs` e a leitura de RSS em `src/memory_os.rs`, o `unsafe` do armazenamento fica isolado em `src/store/entry.rs`.
* **Armazenamento multi-tipo seguro (`src/store/object.rs`, `src/store/stream.rs`)**: `Hash`, `ZSet`, `List`, `Set` e
  `Stream` vivem em um vetor auxiliar (`objects: Vec<Object>`) com índice próprio (`object_index: HashTable<u32>`)
  por shard, mantendo o `Entry` de 16 bytes e o caminho rápido das Strings inalterados (o caminho de String só
  consulta o mapa auxiliar em misses/sobrescritas):
  * `Hash`: ordem de inserção (`Vec<Option<Box<[u8]>>>` com tombstones) + `HashMap` com TTL opcional por campo (`HEXPIRE`/`HPTTL` com expiração preguiçosa).
  * `ZSet`: `HashMap<Box<[u8]>, f64>` + `BTreeSet<(OrderedF64, Box<[u8]>)>` com `f64::total_cmp` (rejeitando `NaN`).
  * `List` (`src/commands/lists.rs`): `VecDeque<Box<[u8]>>`, com bloqueantes assíncronos `BLPOP`/`BRPOP` coordenados por fila FIFO de *waiters* (`list_waiters`) sem segurar lock do shard.
  * `Set` (`src/commands/sets.rs`): `HashSet<Box<[u8]>>`.
  * `Stream` (`src/store/stream.rs`, `src/commands/streams.rs`): entradas por `StreamId` (`(u64, u64)`), Consumer Groups (`StreamGroup`), consumidores (`StreamConsumer`) e Pending Entry List (`pel: BTreeMap<StreamId, PelEntry>`), suportando `XADD`, `XREAD` (`BLOCK`), `XGROUP`, `XREADGROUP`, `XACK`, `XPENDING`, `XCLAIM` e `XINFO`.
  * Todos os tipos compostos usam coleções padrão Rust (sem encodings compactos como `listpack`, `intset` ou `quicklist`) e participam de `used_memory`, `maxmemory` eviction, expiração de chave, `TYPE`, `SCAN`, `RENAME` e `FLUSH*`.
* **Entradas em blocos fixos de 256** (`src/store/chunked.rs`, 4 KB cada). Um `Vec` comum realoca e
  copia ao crescer, deixando folga e buffers antigos; blocos fixos nunca se movem. A posição continua
  O(1), então a amostragem aleatória da eviction funciona. A tabela hash guarda posições `u32`, e
  remoções usam `swap_remove`, corrigindo o índice da entrada movida.
* Os valores são montados fora do lock do shard e trocados lá dentro.
* O alocador é o mimalloc, configurado na inicialização para devolver páginas livres ao sistema
  imediatamente (`purge_delay = 0`). Com o padrão (1 s), uma thread ociosa nunca devolvia a memória
  liberada quando o índice crescia; isso custava ~14 bytes por chave.

As medições atuais de custo por chave, incluindo baseline e variação entre rodadas, estão em
[`BENCHMARKS.md`](BENCHMARKS.md).

## Compressão (CrabPack)

Valores de cache pequenos comprimem mal sozinhos, mas valores com o mesmo prefixo de chave
compartilham estrutura. Na v0.5 o CrabPack (`src/store/compress.rs`) escolhe, por valor, entre Zstd
com dicionário do prefixo, LZ4 em bloco (sem dicionário) ou plain, e mantém um `DictRegistry`
versionado. As taxas medidas e o impacto na memória física estão em [`BENCHMARKS.md`](BENCHMARKS.md);
o controlador está em [`CRABPACK_V2.md`](CRABPACK_V2.md).

* **Prefixo:** tudo até o primeiro `:` (nos primeiros 32 bytes); chaves sem `:` formam um grupo próprio.
* **Seleção adaptativa:** com `compression-algorithm auto`, a escolha olha o tamanho, a frequência LFU,
  se já existe dicionário, a pressão de `maxmemory` e se a latência observada (P95/P99) passou de
  `compression-latency-target-us`. `zstd` e `lz4` fixam o algoritmo. O modo `auto` pode deixar um valor
  plain quando comprimir não compensa.
* **Amostragem:** a task de background lê entradas aleatórias e guarda até 1.000 amostras (ou 256 KB)
  por prefixo.
* **Treino:** roda numa thread de bloqueio, fora das threads de I/O. Quatro quintos das amostras
  treinam o dicionário e o quinto restante mede o ganho; abaixo de 1.25x o dicionário é descartado e o
  prefixo só é amostrado de novo após 10 minutos.
* **Dicionários versionados:** o `DictRegistry` guarda a versão ativa de cada prefixo. Se a taxa de
  compressão cai em relação à medida no treino (drift de schema ou de distribuição), o prefixo volta
  a ser amostrado e um dicionário novo é treinado. A versão anterior fica `retired` e continua
  disponível para descomprimir as chaves que ainda a referenciam. Quando `active_keys` chega a 0
  (as entradas foram reescritas, expiraram, foram removidas ou migradas), o slot aposentado é
  reclamado.
* **Promoção LFU:** com `compression-hot-maxmemory` acima de zero, valores packed muito quentes podem
  voltar a plain dentro desse orçamento, para não pagar descompressão no caminho quente.
* **Custo-benefício:** a compactação só troca a entrada quando a economia líquida compensa o cabeçalho
  packed, as tabelas do dicionário e o custo de CPU. Valores com TTL restante abaixo de
  `compression-min-ttl` são ignorados. `INFO compression` publica P95/P99, os skips e a economia líquida.
* **Compactação:** um cursor percorre os shards. Entradas sem compressão, com pelo menos
  `compression-min-size` bytes, ociosas há `compression-min-idle` segundos (pelo relógio LRU ou LFU da
  eviction) e aceitas pelo seletor são copiadas sob o lock, comprimidas fora dele e trocadas só se a
  entrada não mudou nesse meio-tempo.
* **Frame enxuto:** a entrada já guarda o dicionário e o tamanho original, então o frame zstd omite o
  magic number, o id do dicionário e o tamanho (~7 bytes por valor). LZ4 usa o id sentinela `u32::MAX`
  e não carrega dicionário.
* **Leitura:** os comandos acessam valores por `Codec::with_value`, que descomprime num buffer da thread
  quando necessário. `STRLEN` e `GETRANGE` usam o tamanho original do cabeçalho; `APPEND`, `SET` e
  `INCR` gravam o valor sem compressão; `RENAME` e `EXPIRE` mantêm a compressão.
* **Contabilidade:** `used_memory` e `maxmemory` usam o tamanho comprimido. Cada shard mantém o total
  de chaves comprimidas, bytes originais e bytes armazenados, que aparecem em `INFO compression`.
  `INFO memory` também publica `used_memory_rss` (memória residente do processo) e
  `mem_fragmentation_ratio` (`used_memory_rss / used_memory`).

Limitações desta versão: durante a compactação inicial, a memória física sobe temporariamente antes
de cair, porque os blocos liberados só voltam ao sistema quando a página inteira fica livre. Valores
muito quentes podem permanecer plain de propósito, e um dicionário aposentado ocupa memória até a
última chave que o referencia desaparecer.

## Expiração

* Preguiçosa: toda busca apaga uma entrada expirada e a reporta como inexistente.
* Ativa: cada shard mantém um min-heap de `(prazo, hash da chave)`. Uma task em background roda a cada
  100 ms e remove os prazos vencidos, com trabalho limitado por shard em cada passada. Itens obsoletos
  do heap (TTL alterado ou chave apagada) são ignorados, e o heap é reconstruído quando passa do dobro
  do número de chaves com TTL.

## Limite de memória e eviction

* A memória é estimada por entrada (`alocação + 36 bytes` para Strings; `OBJ_BASE + campo/membro/elemento` para
  `Hash`/`ZSet`/`List`/`Set`/`Stream`), contada por shard e publicada num contador global quando o lock do shard é liberado.
* **Guarda `--maxmemory-rss`:** `Db` mantém `cached_rss: AtomicU64` atualizado a cada 200 ms em
  background via `memory_os::resident_size()` (e sob demanda ao configurar `maxmemory-rss`), evitando
  syscalls de OS no caminho quente de escrita.
* `noeviction` rejeita escritas que alocam/crescem com `-OOM ... 'maxmemory'` ou `-OOM ... 'maxmemory-rss'`,
  mantendo leituras, `DEL` e `FLUSH*` liberados.
* `allkeys-lru`, `allkeys-lfu` e `allkeys-random` removem do próprio shard do escritor (limitado por rodada),
  amostrando `maxmemory-samples` entradas aleatórias. O LFU usa o contador logarítmico com decaimento do Redis.
  Se um shard sozinho não cobrir o excesso (ou sob pressão de RSS), um evictor em background varre todos os shards.

* **Prefix-Aware Engine (`src/store/prefix.rs`, `src/commands/prefix.rs`):**
  * **Geração O(1) sem engordar `Entry`:** cada shard mantém um vetor paralelo preguiçoso (`entry_gen: Option<Chunked<u64>>`, alocado somente quando alguma geração > 0 é ativada) para Strings, e um campo `generation: u64` em `Object` (`Hash`/`ZSet`/`List`/`Set`/`Stream`). `Entry` permanece em 16 bytes.
  * **Invalidação instantânea (`PREFIX.DEL` / `PREFIX.BUMP`):** incrementa `PrefixState::generation`, zera `keys` e `used_memory_bytes` do prefixo sob `gen_lock` e registra `WalOp::PrefixDel` no WAL (e gerações ativas no snapshot `.crab` v3) **sem varrer shards**. Leituras comparam `entry_gen < prefix_current_gen` e o sweep cooperativo em `expire_cycle` (a cada ~100 ms) recupera a RAM em background sem pausar o servidor.
  * **`UNLINK` e `FLUSHALL`/`FLUSHDB ASYNC` com *lazy-free* (`src/commands/keys.rs`, `src/store/mod.rs`, `src/store/shard.rs`):** `UNLINK` despacha para `keys::unlink`. Para objetos compostos grandes (`Hash`/`List`/`Set`/`ZSet`/`Stream` com `element_count() > 64`) e para `String` com valor armazenado `>= 64 KiB`, a entrada é destacada em O(1) sob o mutex do shard e enviada a uma thread dedicada (`crab-lazyfree`, fila `mpsc` ilimitada) para `Drop` fora do lock. `FLUSHALL ASYNC`/`FLUSHDB ASYNC` chamam `Db::flush_async`: cada shard troca suas entradas, objetos e tabelas de índice por vazios (`Shard::clear_deferred`) sob o lock e o lixo vai para a mesma thread; `DBSIZE` e `used_memory` já estão zerados quando a resposta sai. Sem `ASYNC` (e `SYNC`), o `FLUSH` continua síncrono, como no Redis. Entradas em *spill*, objetos com `<= 64` elementos, strings pequenas e a remoção dos arquivos de spill continuam síncronos. `used_memory` é abatido ao destacar, antes de o RSS do SO cair.
  * **Quotas multi-tenant e observabilidade:** `PREFIX.CONFIG SET <prefix> maxmemory <bytes> [policy ...]` isola a pressão de memória por prefixo (`admit_prefix` / `evict_one_prefix`), sem afetar chaves de outros prefixos. `INFO prefixes`, `PREFIX.INFO` e o endpoint `/metrics` (`crabcache_prefix_*`, top 32 prefixos por memória) expõem as métricas em tempo real.

## Stale-While-Revalidate e Tiered Storage (`src/commands/swr.rs`, `src/store/spill.rs`)

* **Anti-stampede nativo (`SW.SET` / `SW.GET`):** metadados *lazy* por shard (`swr_meta: HashMap<Box<[u8]>, SwrMeta>`) mantêm `Entry` em 16 bytes e armazenam `soft_expire_at`, `lease_ms` e `refresh_lease_until`. Quando uma leitura ocorre entre `soft_expire_at` e `hard_expire_at`, a verificação e a concessão do lease ocorrem atomicamente sob o mutex do shard: exatamente 1 cliente recebe `[val, "refresh"]`, enquanto leitores concorrentes dentro do lease recebem `[val, "stale"]` sem bloqueio. `SET`, `DEL`, `EXPIRE`, `FLUSH*`, `PREFIX.DEL` e expiração limpam `SwrMeta`.
* **Tiered Storage (RAM → CrabPack → Disco/NVMe):** com `--spill-dir`, `Shard::evict_one` transfere entradas `String` elegíveis (tamanho lógico `>= spill_min_size`: o tamanho original para entradas CrabPack e `stored.len()` para as planas, para que o spill não dependa de a compressão em background já ter encolhido o valor) no seu formato armazenado (`Plain`, `LZ4` ou `Zstd` + `Packed`) para segmentos append-only com CRC-32C por registro (`spill-<seg>.dat`), mantendo em RAM apenas um índice leve `spilled: HashMap<Box<[u8]>, SpillLoc>`. Entradas comprimidas por dicionário em disco preservam a contagem de referências em `DictRegistry` (`spilled_dict_usage`) para que dicionários aposentados não sejam reclamados antes da hora. Leituras descomprimem/servem do disco transparentemente e promovem para RAM quando há folga; `FLUSHALL` remove todos os segmentos e `expire_cycle` compacta segmentos fragmentados / remove segmentos mortos.

## Testes de compatibilidade

`tests/differential.rs` envia sequências aleatórias de comandos (válidos, inválidos, com overflow,
com aridade errada) a um Redis real e ao CrabCache, e exige respostas idênticas byte a byte. Respostas
que dependem do tempo são comparadas numericamente, com tolerância de 100 ms mais o tempo da
requisição/lote (e arredondamento de 1 s para comandos em segundos); `-1` e `-2` devem coincidir
exatamente. A saída de `KEYS` é ordenada. Valores e TTLs finais também são comparados. O CI
roda contra o Redis 8 e falha se o Redis não estiver disponível, em vez de pular o teste.

Entradas que o gerador evita de propósito:

* Expiração relativa (`EX`/`PX`) em que `agora + n` estoura um i64. O Redis detecta esse caso por
  overflow de inteiro com sinal, que é comportamento indefinido em C. O build Linux (gcc) responde
  `ERR invalid expire time`, como pretendido, e o build do Homebrew no macOS (clang) aceita o comando.
  O CrabCache segue o comportamento pretendido, coberto por teste de integração.
* `GT`/`LT` com expirações relativas: aplicar o mesmo TTL duas vezes no mesmo milissegundo produz
  prazos iguais, então a resposta dependeria do tempo.

Na auditoria de 09/10/2026, 500 sementes × 1.500 comandos × 2 protocolos, mais 20.000 comandos
em pipeline e 10.000 sobre valores comprimidos, passaram contra Redis 8.10.2 no macOS: 1.530.000
comandos gerados, além de preparação e conferência de estado. A mesma suíte passou em debug com
100 sementes. Linux continua coberto pelo CI, mas não foi reexecutado nesta auditoria local.

## Pub/Sub, Transações (`WATCH`) e Scripting Lua 5.1

* **Pub/Sub (`src/pubsub.rs`, `src/commands/pubsub.rs`):** broker em memória sob `RwLock` com suporte a canais exatos (`SUBSCRIBE`), padrões glob (`PSUBSCRIBE`), `PUBLISH`, `PUBSUB CHANNELS|NUMSUB|NUMPAT` e push frames RESP3. Cada cliente inscrito recebe uma fila `mpsc` limitada (`PUBSUB_CHANNEL_CAP = 1024`) para isolar e desconectar *slow consumers*.
* **Transações otimistas (`MULTI`/`EXEC`/`DISCARD`/`WATCH`/`UNWATCH`):** `src/commands/mod.rs` enfileira comandos em `Txn` e `WATCH` registra as versões das chaves observadas; mutações no shard chamam `bump_key_version`, fazendo `EXEC` abortar com resposta `nil` em caso de conflito concorrente (além de `EXECABORT` e limpeza em `RESET`/desconexão).
* **Lua 5.1 multi-core (`src/lua.rs`, `src/commands/lua.rs`):** `EVAL`, `EVALSHA`, `EVAL_RO`, `EVALSHA_RO` e `SCRIPT LOAD|EXISTS|FLUSH` rodam sobre `mlua` (`lua51` vendored) em sandbox (sem `io`/`os`/`package`/`debug`), com módulos `cjson` e `bit` e timeout cooperativo (`--lua-time-limit`, padrão `5000 ms`). Na `v0.13.0`, cada thread de I/O mantém uma VM `thread_local!` (com reuso de tabelas `KEYS`/`ARGV` e buffers `LuaScratch`), e a atomicidade entre scripts concorrentes é garantida por `KeyLockStripes` (`256` mutexes alinhados a 128 bytes travados em ordem crescente estrita para evitar deadlock). Scripts em chaves distintas paralelizam entre núcleos; scripts sobre a mesma *hotkey* serializam no mesmo stripe. Chamadas `redis.call`/`redis.pcall` aplicam as regras de ACL da sessão.

## ACLs Multi-Usuário (`src/acl.rs`, `src/commands/acl.rs`)

* Suporta `ACL SETUSER|DELUSER|LIST|GETUSER|WHOAMI|CAT` e `AUTH <user> <pass>`, com permissões por comando/categoria (`CmdMask`) e padrão de chave (`~prefix:*`), preservando compatibilidade com `--requirepass`.
* **Caminho rápido (`fast_unrestricted`):** enquanto apenas o usuário `default` existir habilitado com `+@all ~*`, a execução de comandos evita locks de ACL e extração de chaves com uma única leitura atômica (`AtomicBool`).

## Replicação Primary → Replica *Forkless* (`src/replication/mod.rs`, `src/commands/replication.rs`)

* Suporta `REPLICAOF`, `REPLICAOF NO ONE`, `WAIT` e `INFO replication` sem `fork()`.
* A sincronização inicial (`+FULLRESYNC`) transmite por streaming um snapshot `.crab` (incluindo entradas já comprimidas pelo CrabPack e dicionários), e reconexões dentro da janela do backlog circular de WAL em memória (`--repl-backlog-size`) usam ressincronização parcial (`+CONTINUE`) por offset. Réplicas rejeitam escritas com `-READONLY` por padrão (`--replica-read-only`).

## Cluster Mode (`src/cluster/`, `src/commands/cluster.rs`)

* **Sharding e roteamento:** 16.384 hash slots via CRC16-CCITT (XMODEM) com suporte a `{hash_tag}`, redirecionamentos `MOVED`/`ASK`, `ASKING` e validação `CROSSSLOT`.
* **Gossip, migração online e failover:** bus TCP dedicado (`porta + 10000`, protocolo binário `CCBS` em `src/cluster/bus.rs`), comandos `CLUSTER NODES|SLOTS|SHARDS|INFO|MYID|MEET|ADDSLOTS|ADDSLOTSRANGE|DELSLOTS|REPLICATE|SETSLOT|FAILOVER|KEYSLOT|COUNTKEYSINSLOT|GETKEYSINSLOT`, migração online `MIGRATE`, detecção `PFAIL`/`FAIL` e promoção automática ou manual de réplica com quórum calculado por `primary_count()` (contando apenas primários com slots atribuídos).

## Persistência

O snapshot `.crab` v3 (com leitura retrocompatível de v1 e v2) não usa `fork()`. No início do `SAVE`/`BGSAVE` o epoch sobe e cada shard passa a publicar a imagem anterior de uma chave ainda não visitada (Strings, `Hash` com TTL de campo, `ZSet` com scores em bits IEEE-754, `List`, `Set` e `Stream` com grupos/PEL, além das gerações de prefixo ativas) antes de mutá-la. Para Strings, o arquivo grava os valores como já estão (`Plain`, `LZ4` ou `Zstd` com `dict_id`) e os bytes crus dos dicionários, para o boot recolocá-los no mesmo slot sem retreinar. A escrita é atômica (`*.tmp.<pid>`, `fsync`, `rename`, `fsync` do diretório).

O WAL é um log append-only segmentado de mutações lógicas (`SET`, `DEL`, `EXPIRE`, `RENAME`, `FLUSH`, `HSET`/`HDEL`, `ZADD`/`ZREM`, `LPUSH`..`LTRIM`, `SADD`/`SREM`, `XADD`..`XCLAIM`, `PREFIX.DEL`, `SW.SET`, incluindo mutações executadas via `MULTI`/`EXEC` e Lua), com CRC-32C por frame e `fsync` configurado por `--appendfsync`. No boot, com `--save` ou `--appendonly`, carrega-se o `.crab` e só os frames com `epoch` maior ou igual ao do snapshot. Uma cauda truncada no fim do WAL é descartada; checksum inválido no meio do WAL ou do `.crab` impede o boot. `BGREWRITEAOF` (e `--aof-compact-on-save`, ligado por padrão desde a `v0.8.1`) grava um snapshot e, em seguida, `purge_pre_segments` remove os segmentos `appendonly.wal.pre.<seq>` cobertos por esse epoch. Antes do snapshot, `rotate_for_snapshot` congela o WAL activo num segmento imutável e abre um ficheiro novo, para `log_frame` no caminho quente não esperar `fsync`/`compact` da thread `crabcache-wal`. A compactação de segmentos pré-snapshot (`compact_pre_file`) lê em streaming (chunks de 256 KiB), não `read_to_end` do log inteiro. Isto **atenua** a cauda de `BGSAVE` sob carga; não a zera (ver `docs/validation/2026-12-04-t21-bgsave-fix/REPORT.md`: P99 local `2,47 ms`, máximo ainda `~20 ms`).

## Lacunas conhecidas

* **`KEYS` é O(N) bloqueante (`src/commands/keys.rs`):** `KEYS` percorre `0..shard_count()`, adquire o lock de cada shard sequencialmente e varre `entries`, `objects` e `spilled` sem *yield* ou limite, podendo bloquear threads sob milhões de chaves.
* **`SCAN` tem garantia mais fraca sob `swap_remove` (`src/commands/keys.rs`):** o cursor codifica `(shard << 32) | position`; como remoções usam `swap_remove`, uma deleção concorrente pode mover uma chave para uma posição já visitada e fazê-la ser pulada durante a varredura (diferente do cursor reverso binário do Redis).
* **O *lazy-free* cobre `UNLINK` de objetos compostos com `element_count() > 64` e de `String` `>= 64 KiB`, e `FLUSHALL`/`FLUSHDB ASYNC` (`src/commands/keys.rs`, `src/store/mod.rs`):** o worker `crab-lazyfree` usa uma fila `mpsc` ilimitada. Entradas em *spill*, objetos `<= 64` elementos, strings pequenas, `DEL` e `FLUSH` sem `ASYNC` fazem `drop` síncrono inline, e `used_memory` é abatido no destaque antes de o worker liberar RSS. Se o flush de um keyspace enorme for enfileirado mais rápido do que o worker consegue liberar, o lixo fica na fila (memória real acima do `used_memory`) até o worker alcançar.
* **Tipos compostos sem encodings compactos (`src/store/object.rs`, `src/store/stream.rs`):** `Hash`, `List`, `Set`, `ZSet` e `Stream` usam coleções padrão Rust (`HashMap`, `VecDeque`, `HashSet`, `BTreeSet`, `BTreeMap`) em vez de representações compactas como `listpack`, `intset` ou `quicklist`.
* **`APPEND` copia o valor:** custo `O(n)` por chamada, regravando a entrada sem compressão.
* **Afinidade fixa de conexão:** conexões não migram entre threads de I/O; uma thread com poucas conexões muito ativas pode saturar enquanto outras ficam ociosas.
* **Escopo e recursos ausentes:** persistência (snapshot `.crab` e WAL) é opcional e desligada por padrão; continuam fora do escopo múltiplas DBs (`SELECT 1..15`), `Bitmaps`, `HyperLogLog`, `Geospatial`, `SORT`, `CLIENT TRACKING`, `DUMP`/`RESTORE` RDB e `FCALL`.
