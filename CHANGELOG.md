# Changelog

Todas as mudanças notáveis neste projeto serão documentadas neste arquivo.

O formato é baseado em [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
e este projeto adere ao [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Adicionado
- **`FLUSHALL ASYNC` e `FLUSHDB ASYNC` de verdade** (`src/commands/keys.rs`, `Db::flush_async`, `Shard::clear_deferred`): o comando devolve `OK` quando o keyspace já está vazio e `used_memory`/`DBSIZE` já estão zerados, e a memória é liberada na thread `crab-lazyfree`, sem segurar o lock do shard por um `free` por chave. Antes `ASYNC` era aceito mas executava de forma síncrona. Com 1M de chaves: comando `~41 ms → ~0,08 ms` e pior `GET` concorrente `~41 ms → ~2,1 ms` (macOS; ver `docs/validation/2026-12-19-t5-flush-async/`). `FLUSHALL`/`FLUSHDB` sem opção e com `SYNC` continuam síncronos, como no Redis, e as respostas são idênticas às do Redis em teste diferencial.
- **`UNLINK` libera `String` grande em background** (valor armazenado `>= 64 KiB`); strings menores e `DEL` continuam inline.
- **Testes de crash recovery** (`tests/crash_recovery.rs`): sobem o binário real com `--appendonly true`, matam com SIGKILL e reiniciam: `always` sem perda de escrita confirmada, janela do `everysec` medida, SIGKILL durante o BGSAVE, cauda do WAL truncada em 4 pontos (com o `.torn` e dois recoveries seguidos), frame do meio corrompido, bit flip no snapshot (o servidor se recusa a subir, com erro claro) e todos os tipos com TTL.
- **Fuzzing** (`fuzz/`, cargo-fuzz): alvos para o parser RESP, o carregamento do snapshot `.crab`, o replay do WAL e a descompressão CrabPack, com corpus semente e o workflow semanal `fuzz.yml` (nightly, 120 s por alvo, nunca em PR). As funções ficam atrás da feature `fuzzing` (`src/fuzz_api.rs`, `#[doc(hidden)]`); a API pública não muda. Como rodar: `CONTRIBUTING.md`.

### Alterado
- **Desempenho: CRC-32C com slice-by-8 em código seguro** (`src/persistence/crc.rs`): 2,1 GB/s contra 376 MB/s do laço byte a byte; mesmo polinômio e mesmo formato de WAL e `.crab`. Recovery do estado que o T21 deixa (snapshot de 150k chaves + cauda de WAL de 254 MiB): **1.301 → 532 ms** (mediana de 5 execuções alternadas). A vazão de `SET` com `appendonly` não mudou de forma mensurável (`everysec` +1,9 %, dentro da variação; `always` limitado pelo fsync).
- **`tokio` 1.53.2 → 1.54.2** (`Cargo.lock`): fecha o RUSTSEC-2026-0386 (`AsyncFd::new` e construtores relacionados aceitavam qualquer descritor; o código não usa `AsyncFd`, então não era alcançado diretamente). `cargo audit` fica sem avisos.
- O *lazy-free* continua parcial: entradas em spill, objetos com até 64 elementos e a remoção dos arquivos de spill do flush seguem síncronos. Num servidor ocioso o mimalloc pode manter parte do RSS até cada thread de I/O voltar a alocar.
- **TLS: `rustls` 0.23.47 → 0.23.49** (`Cargo.lock`, `src/tls.rs`): a 0.23.48 depreciou `rustls::crypto::ring::default_provider()` (o *ring* não tem troca de chaves pós-quântica) e a 0.23.49 passou a quebrar o `clippy -D warnings`. O provedor é construído num único ponto (`ring_provider()` em `src/tls.rs`) com `#[allow(deprecated)]` e a justificativa. Mesmos TLS 1.2 e 1.3 e mesmas suítes de cifras. **Muda o grupo de troca de chaves negociado**: desde a 0.23.48 o servidor escolhe, entre os grupos que o cliente oferece, o de menor `NamedGroup::rank()` (P-384 antes de X25519 e P-256) e usa a ordem do provedor só para desempate, então reordenar `kx_groups` não restaura o X25519. Medido com `openssl s_client` contra o servidor: TLS 1.3 `X25519` → `secp384r1` e TLS 1.2 `X25519` → `secp384r1`; um cliente que oferece só `secp256r1` ou só `secp384r1` continua negociando esses grupos. O handshake com P-384 custa um pouco mais de CPU que com X25519.
- **CI:** o job `test` também roda em `ubuntu-24.04-arm` (Linux arm64), onde a v0.15.0 quebrou o WAL; a suíte completa, incluindo `tests/crash_recovery.rs`, passa a ser exercitada nessa arquitetura a cada PR.
- **CI:** o `redis-server` de referência dos testes diferenciais no Linux vem da imagem oficial `redis` 8.10.2 fixada por digest, em vez de `packages.redis.io` (o endpoint da chave GPG passou a devolver 403). O passo imprime a versão, exige a major 8 e falha se faltar alguma biblioteca.
- **CI:** `actions/checkout` (v7), `actions/configure-pages` (v6), `actions/deploy-pages` (v5), `actions/upload-pages-artifact` (v5), `docker/setup-qemu-action` (v4), `docker/setup-buildx-action` (v4), `docker/login-action` (v4) e `docker/build-push-action` (v7) atualizadas para versões que rodam em Node 24, mantendo o pin por SHA completo.

### Corrigido
- **README: linha T10 sem link e linha T5 com célula a mais** (EN e PT-BR): a edição da PR do `FLUSHALL ASYNC` partiu a linha da tabela de resultados; cada linha volta a ter 4 células e o link do relatório T10.
- **Documentação: o recovery lento e o snapshot "20× maior" do T21 não vinham do formato** (README em EN e PT-BR, `docs/validation/2026-12-19-t6-recovery/`): o snapshot de 3,9 MiB do Redis é efeito dos valores `b"p"*512`, que o RDB comprime (com valores aleatórios: 77,7 contra 75,1 MiB); o recovery de 1,3 s vem da cauda de WAL que sobra no restart (255 a 264 MiB contra 17 a 49 MiB do Redis, que reescreve o AOF sozinho) e do CRC32C lento.
- **`fuzz.yml` falhava no build no GitHub** (`.github/workflows/fuzz.yml`): o `cargo-fuzz` instalado pelo `install-action` é o binário musl e usa o próprio triple como `--target` padrão, que o nightly do runner não tem (`can't find crate for core`). O workflow agora passa o triple do host.
- **Amplificação de memória ao descomprimir valores CrabPack LZ4 corrompidos** (`src/store/compress.rs`, `append_packed` e `with_packed_value`): achada pelo fuzzing. Um `original_len` declarado de até 512 MiB com poucos bytes comprimidos fazia o decoder alocar e zerar o buffer inteiro antes de perceber que o bloco não podia expandir tanto. Agora um bloco LZ4 com `original_len` acima de ~255x o tamanho armazenado é rejeitado como corrompido antes de alocar. Regressão: `lz4_decompress_rejects_implausible_original_len_without_allocating`.
- **WAL: escritas confirmadas depois de um recovery com WAL truncado podiam se perder no próximo crash** (`src/persistence/wal.rs`, `replay_one`): o replay descartava o registro parcial só em memória e deixava os bytes no arquivo; o WAL reaberto em append gravava os frames novos depois do lixo, e o replay seguinte os descartava junto com a "cauda truncada". Agora, no boot, o replay do WAL ativo corta o arquivo no fim do último frame completo, depois de copiar os bytes removidos para `appendonly.wal.torn-<unix-ms>` (o `WARN` informa o caminho). Só uma cauda realmente incompleta (até o fim do arquivo) é cortada; um frame completo com checksum errado, ou com dados válidos depois, continua falhando o boot sem alterar o arquivo. Limite conhecido: um bit invertido no prefixo de tamanho de um frame do meio faz o frame parecer maior que o arquivo e é tratado como cauda truncada; os bytes cortados ficam no `.torn`. Achado por `tests/crash_recovery.rs`. Regressões: `replay_cuts_a_torn_tail_so_later_frames_are_not_swallowed` e os cenários de cauda truncada.
- **Tiered Storage: chave perdida quando a compressão em background rodava antes do despejo** (`src/store/spill.rs`, `Shard::evict_one`): `--spill-min-size` era comparado com o tamanho já comprimido, então um valor muito compressível (ex.: 1,6 KB → 13 bytes) deixava de ser elegível ao spill e era despejado de verdade, dependendo só do timing do CrabPack. Agora o limite usa o tamanho lógico (original, para entradas CrabPack). Regressão: `min_size_uses_logical_size_for_packed_entries`; também corrige o teste instável `tiered_storage_ram_crabpack_nvme_and_cleanup`.

## [0.15.1] - 2026-12-16

Corrige a persistência no Linux arm64 e na imagem Docker. **Quem usa `appendonly` em Linux arm64 (AWS Graviton, Docker em Apple Silicon, Raspberry Pi) deve atualizar.** Notas em [docs/releases/v0.15.1.md](docs/releases/v0.15.1.md).

### Corrigido
- **WAL não gravava nada no Linux arm64** (`src/persistence/mod.rs`): a `v0.15.0` passou a abrir o WAL com `O_NOFOLLOW`, mas o valor era escrito à mão por arquitetura e, no Linux arm64/arm/powerpc/m68k, usava `0x10000`, que nessas arquiteturas é **`O_DIRECT`** (o `O_NOFOLLOW` certo é `0x8000`). Com `O_DIRECT`, toda escrita desalinhada falha com `EINVAL`, então cada `SET` registrava `wal write failed: Invalid argument` e nada chegava ao disco. O valor agora vem de `libc::O_NOFOLLOW`. x86_64 e macOS não eram afetados. Teste de regressão: append desalinhado pelo mesmo caminho do WAL e symlink recusado.
- **Persistência com volume na imagem Docker** (`Dockerfile`): o servidor roda como `nonroot`, mas o diretório de dados era a raiz do container, sem permissão de escrita, e um volume em `/data` nascia com dono root. Na `v0.15.0` isso fazia o container sair com código `1` ao ligar `appendonly`. A imagem agora cria `/data` com dono `nonroot` e define `CRABCACHE_DIR=/data`: um volume nomeado em `/data` funciona sem configuração extra.
- **Mensagem de erro na inicialização** (`src/main.rs`, `src/persistence/mod.rs`): qualquer falha ao subir (config, TLS, WAL, snapshot ou porta) aparecia como `failed to bind`. Agora é `failed to start server`, com o diretório de dados, e o erro do WAL inclui o caminho do arquivo.

### CI
- O smoke da imagem Docker roda também num runner **Linux arm64** e testa persistência com volume nomeado (snapshot e WAL sobrevivendo a `docker stop`/`start`) e o `/healthz` publicado.

### Documentação
- README (inglês e português): status `v0.15.1`, linha do Lua corrigida (scripts de escrita exclusivos desde a `v0.15.0`, o `1,91×` era da `v0.13.0`), exemplo de persistência com volume, `CRABCACHE_METRICS_BIND=0.0.0.0` no exemplo com métricas (sem ele a porta mapeada não respondia) e os novos defaults na tabela de configuração.

## [0.15.0] - 2026-12-15

Release de segurança: corrige os achados da auditoria white-box com o Strix (PR #10) e **muda 5 defaults**, então leia "Alterado (breaking)" antes de atualizar. Guia de migração em [docs/releases/v0.15.0.md](docs/releases/v0.15.0.md).

### Segurança
- **Bus do cluster:** frames autenticados com HMAC-SHA256 (`--cluster-secret` obrigatório), handshake de gossip exigido antes de frames de controle, ID do peer amarrado à conexão, rebaixamento automático só com réplica verificada, saltos de epoch limitados, quorum para `FAIL`/failover, limite de 1024 nós e bloqueio de faixas de IP (anti-SSRF).
- **Auth e ACL:** busca de comando fail-closed, paridade total de `command_spec`, padrões de chave aplicados em `MIGRATE`/`KEYS`/`SCAN`/`RANDOMKEY`/`PREFIX.CONFIG`, ACL de canais Pub/Sub, `ACL DELUSER` desconecta sessões ativas, senhas guardadas em SHA-256, comparação em tempo constante, throttling de `AUTH` e `INFO` filtrado.
- **Sandbox Lua 5.1:** loaders, bytecode e reflexão bloqueados; stdlib exposta só por proxies somente-leitura; limites de memória e de cache de scripts; motor de patterns próprio em Rust e preemptível (`src/lua_pattern.rs`); scripts de escrita atômicos contra todos os comandos; `EVAL_RO` classificado pela ACL.
- **Protocolo e DoS:** loop com `NUL` em comando inline corrigido, reserva de bulk limitada, prazo cumulativo para comandos parciais, `MULTI`/`EXEC` e buffers de saída limitados, limite de passos no glob, endpoint de métricas com limites de concorrência e escrita.
- **Persistência, replicação e spill:** desserialização limitada (`try_reserve`), limites de chave e de valor compactado, `O_NOFOLLOW` e permissões `0600`/`0700`, erros do WAL propagados (fail-closed), correção da cota de spill, `AUTH`/TLS na replicação e filas limitadas.
- **Higiene:** mTLS com CN amarrado a usuário ACL, `Dockerfile` com imagens fixadas por digest e GitHub Actions fixadas por SHA.

### Alterado (breaking)
- **`--protected-mode` ligado por padrão** (`CRABCACHE_PROTECTED_MODE`, default `true`): um bind fora do loopback (ex.: `--bind 0.0.0.0`) agora exige `--requirepass` ou TLS-only com mTLS (`--tls-port` + `--tls-ca-cert-file`, sem `--port` em texto plano). Sem isso o servidor não sobe: registra `non-loopback bind requires --requirepass ...` e sai com código `1`. **Isso afeta a imagem Docker**, que usa `CRABCACHE_BIND=0.0.0.0`: `docker run rogerfelipensk/crabcache` sem `CRABCACHE_REQUIREPASS` deixa de funcionar. Para migrar, defina `CRABCACHE_REQUIREPASS=<senha>` (recomendado) ou, só em rede isolada, `CRABCACHE_PROTECTED_MODE=false`. Binds em loopback (`127.0.0.1`, `::1`, `localhost`) não mudam.
- **`--cluster-enabled` exige `--cluster-secret`** (`CRABCACHE_CLUSTER_SECRET`): os frames do bus do cluster agora são autenticados com HMAC-SHA256, e o servidor não sobe com cluster ligado sem um segredo não vazio (`--cluster-enabled requires a non-empty --cluster-secret`). **Um cluster existente não volta depois do upgrade sem o segredo**, e todos os nós precisam do mesmo valor. Nós da versão anterior não conversam com os novos, então o upgrade precisa trocar o cluster inteiro de uma vez, não nó por nó.
- **`--tls-port` sozinho desliga a porta em texto plano**: com `--tls-port > 0` e sem `--port` explícito, o servidor escuta **só em TLS** (antes ele também abria `6379` em texto plano). Para manter as duas portas, passe `--port 6379` (ou `CRABCACHE_PORT=6379`); o servidor registra um aviso quando as duas estão ativas. Sem `--tls-port`, a porta padrão continua `6379`.
- **`--enable-protected-configs` passa a ser `no` por padrão** (`CRABCACHE_ENABLE_PROTECTED_CONFIGS`): `CONFIG SET dir` e `CONFIG SET dbfilename` são recusados em tempo de execução. Os valores continuam configuráveis na inicialização (`--dir`, `--dbfilename`). Para liberar só para clientes locais, use `local`; para liberar para todos, use `yes`.
- **`--timeout` passa a ser `300` segundos** (`CRABCACHE_TIMEOUT`): conexões autenticadas ociosas são fechadas depois de 5 minutos (antes não havia timeout de inatividade). Clientes em `SUBSCRIBE` não são afetados. Use `--timeout 0` para desligar. Independentemente desse valor, clientes não autenticados e comandos parciais têm um limite fixo de 30s.

### Corrigido
- **Gossip do cluster aplicava frames diretos desatualizados** (`src/cluster/mod.rs`, `src/cluster/bus.rs`): frames de gossip são codificados quando o cron os enfileira, e um link novo envia o handshake (snapshot atual) **antes** dos frames antigos da fila. Além disso, cada par de nós conversa por dois links TCP sem ordem entre si. Um frame anterior ao `ADDSLOTS` do remetente, com o mesmo `configEpoch`, chegava depois do estado novo e zerava slots válidos até o próximo ping. Isso causava falha intermitente em `three_primaries_gossip_moved_and_distributed_types` no macOS do CI (`CLUSTER SLOTS` com 2 faixas logo após `CLUSTER INFO` mostrar 16384 slots ok). Cada snapshot agora leva `(incarnation, seq)`: `seq` é monotônico por processo e `incarnation` é aleatória a cada inicialização. Um frame direto mais antigo que o último aplicado do mesmo nó só atualiza liveness e não altera slots, papel nem relatos de falha. A propagação de `DELSLOTS` continua valendo para frames mais novos. O par vai anexado ao fim do frame, e frames sem ele continuam sendo aceitos. Nós da versão anterior recusam o frame novo, mas eles já não conversavam com esta versão por causa do HMAC obrigatório do bus.
- **T10 no CI:** o gate é duração do comando (`UNLINK` ≥ 2× mais rápido que `DEL` num hash de `300k` campos; `DEL` ≥ `10 ms`), não rácio P99/max de GET. O teste corre sozinho no nextest (sem treino CrabPack em paralelo). No macOS do GHA da `v0.14.1` o P99 do GET durante `UNLINK` (`3,8 ms`) perdia para o do `DEL` (`0,35 ms`) com `DEL` `43,6 ms` vs `UNLINK` `0,26 ms`; um gate de 10× no cmd falhou depois com `UNLINK` `5,5 ms` vs `DEL` `51,5 ms`.

### Desempenho
- **Overhead do hardening removido do caminho quente** (`src/commands/mod.rs`, `src/lua.rs`): o lock de atomicidade dos scripts virou um lock "big reader" por thread, e os proxies da sandbox Lua passaram a ser criados uma vez e limpos após cada script. Pipeline (`P=64`) fica a `-1,3%`/`-0,5%` da `v0.14.1` em `SET`/`GET`.
- **Lua multi-thread caiu de propósito:** scripts de escrita agora são atômicos contra **todos** os comandos (como no Redis), então `EVALSHA` com várias threads mede ~`237k ops/s` contra ~`673k` da `v0.14.1` (cerca de `0,6×` o Redis no M1 Pro). Single-thread fica em ~`319k ops/s`.

### Documentação
- README em inglês (o português segue em `README.pt-BR.md`), `CONTRIBUTING.md` e `SECURITY.md`; `LICENSE` passa a ser o texto MIT puro.
- `graphify-out/graph.html` (~4 MB, gerado) deixou de ser versionado; o GitHub voltava a mostrar HTML como linguagem principal.

## [0.14.1] - 2026-12-04

### Corrigido
- **`BGSAVE` forkless só respondia “started” depois de enfileirar o job:** o loop de accept é que spawnava `crabcache-bgsave`, então mutações (incl. `DEL` em Hash/ZSet) podiam ganhar a corrida contra `arm_snapshot`. O worker arranca na thread do comando e a resposta espera `snapshot_active` (como o `fork()` do Redis). O teste `bgsave_point_in_time_preserves_hash_and_zset_preimages` falhava no Ubuntu do `release.yml` da `v0.14.0`. Notas em [docs/releases/v0.14.1.md](docs/releases/v0.14.1.md).

## [0.14.0] - 2026-12-04

### Adicionado
- **`UNLINK` lazy-free parcial** (`src/commands/keys.rs`, `src/store/mod.rs`, `tests/lazyfree_unlink.rs`): objectos compostos com `element_count() > 64` vão para a thread `crab-lazyfree` (fila `mpsc` ilimitada). String, spill, objectos `<= 64` e `FLUSHDB`/`FLUSHALL` continuam síncronos. Evidência versionada em [docs/validation/2026-12-04-t10-unlink/REPORT.md](docs/validation/2026-12-04-t10-unlink/REPORT.md) (`300k` campos, não `1M`): `DEL` ~`23 ms` no shard vizinho vs `UNLINK` ≪ `1 ms`.
- **Baterias locais de dores de produção:** [2026-12-03-prod-pains](docs/validation/2026-12-03-prod-pains/REPORT.md) (`T03`, `T09`, `T19`, `T20`, `T21`, `T23`) e [2026-12-04-prod-pains-wave2](docs/validation/2026-12-04-prod-pains-wave2/REPORT.md) (`T01` 500k chaves, `T05`, `T13`, `T16`). Loopback Darwin, Redis `malloc=libc`.
- **Auditoria crítica de benchmarks** em [docs/analises/2026-12-03-auditoria-critica-benchmarks/](docs/analises/2026-12-03-auditoria-critica-benchmarks/) (`RELATORIO.md`, `VERIFICACAO.md`, revisões de `HEAD`).
- CI: `python3 scripts/gen-charts-v013.py --check` no job de lint.
- Notas da release em [docs/releases/v0.14.0.md](docs/releases/v0.14.0.md).

### Corrigido
- **Cauda de `BGSAVE` + compactação de WAL** (`src/persistence/`): `rotate_for_snapshot` + compactação em streaming fora da thread `crabcache-wal`. **Atenua, não elimina** o stall. Relatório [2026-12-04-t21-bgsave-fix](docs/validation/2026-12-04-t21-bgsave-fix/REPORT.md): P99 da sonda `17,3 → 2,47 ms`, máximo `1069 → 20 ms` (Redis máx `6,85 ms`); recovery **pior** `1153 → 1399 ms`.
- **`IMPORTING` + `ASKING` com `cluster_state=fail`:** `route_slot` servia `CLUSTERDOWN` antes de honrar `ASKING` (Redis `getNodeByQuery` serve o slot localmente). Isso fazia `MIGRATE` → `RESTORE` no destino falhar no CI Ubuntu (`online_slot_migration_with_ask_asking_and_migrate`). O teste agora espera gossip nos 3 nós.

### Documentação
- README: tabela AWS com `[mín–máx]` e células em que o Redis vence; linhas T10 / T21 pós-fix / Onda 2; baseline `b701f07` mantida como pré-fix WAL.
- `docs/ARCHITECTURE.md`: `UNLINK` parcial e rotate/purge do WAL alinhados ao código.

## [0.13.0] - 2026-12-03

### Melhorado
- **Pool de VMs Lua por Thread + Striped Key Locks (`src/lua.rs`, `src/commands/lua.rs`):**
  - Substituição do `Mutex` global único da VM Lua por um pool `thread_local!` indexado por `engine_id` (com limpeza automática via `alive: Arc<AtomicBool>` no `Drop`) e `KeyLockStripes` (256 stripes alinhados em 128 B com caminhos zero-alloc para 0/1/2 chaves e bitset ordenado para N chaves, garantindo atomicidade estrita em chaves concorrentes e zero deadlock).
  - Otimizações de hot path em `EVALSHA` (lookup direto no registry compilado da VM antes do `ScriptCache`, reuso de tabelas `KEYS`/`ARGV`, `LuaScratch` para dispatch de `redis.call`, formatação lazy de SHA-1 apenas em miss/erro).
  - Resultado auditado em [docs/validation/2026-12-03-lua-pool/REPORT.md](docs/validation/2026-12-03-lua-pool/REPORT.md) (5 repetições alternadas vs Redis 8.10.2, 50 conexões):
    - `LUA_EVALSHA_P16`: **`696.864 ops/s`** (`+232,4%` / `3,32×` vs v0.12.0; **`1,91×`** Redis `364.964 ops/s`), `p99` reduzido de `5,81 ms` para **`1,67 ms`** (`-71,2%`).
    - `LUA_EVALSHA_P64`: **`865.801 ops/s`** (**`1,84×`** Redis `471.698 ops/s`).
    - `LUA_EVALSHA_HOTKEY_P16` (100% mesma chave): `389.105 ops/s` (`0,92×` Redis), mantendo atomicidade `64.000/64.000` sem desvios.

### Adicionado
- **Suíte de Endurecimento Distribuído & Chaos (`scripts/chaos/`, `tests/hardening_chaos.rs`, `docs/HARDENING.md`):**
  - Proxy TCP assíncrono de injeção de falhas sem `sudo` (`scripts/chaos/net_chaos_proxy.py`: latência/jitter, partição, blackhole e TCP `RST` com API HTTP/JSON).
  - Orquestrador multi-nó (`scripts/chaos/run_hardening.py`) com perfis `--profile quick` (~2 min) e `--profile soak` (horas em Linux/AWS) cobrindo Rolling Chaos em Cluster 6 nós (`3P + 3R`), Partição + Partial/Full Resync via proxy e Crash Loop de persistência (`BGSAVE` + `BGREWRITEAOF` + WAL).
  - Evidências auditáveis (`quick` + `soak-5m` com ~2,58M ops mistas e 4 failovers rotativos) em [docs/validation/2026-12-03-hardening/REPORT.md](docs/validation/2026-12-03-hardening/REPORT.md).
- **Guia Didático & Guia Interativo no GitHub Pages (`docs/guia-didatico/`, `docs/guia-interativo/`, `.github/workflows/pages.yml`):**
  - Simulador web interativo passo a passo publicado em `https://rogerfelipensk.github.io/crabcache/`.
  - Notas da release em [docs/releases/v0.13.0.md](docs/releases/v0.13.0.md).

### Corrigido
- **Quórum de Cluster em Failovers Rotativos (`src/cluster/mod.rs`):** `ClusterInner::primary_count()` agora contabiliza apenas primários com `slot_count() > 0` (espelhando `cluster->size` do Redis), impedindo que ex-primários mortos que já perderam seus slots inflem o quórum em rodadas subsequentes de failover automático.

## [0.12.0] - 2026-12-03

> Esta release consolida quatro grandes blocos de funcionalidades de paridade Redis (Fases 4 a 7), mantendo `Entry` em 16 bytes, zero `unsafe` novo e arquitetura 100% *forkless*.

### Adicionado
- **Lists & Sets (`src/commands/lists.rs`, `src/commands/sets.rs`):**
  - `LIST` (`LPUSH`, `RPUSH`, `LPOP`, `RPOP`, `LLEN`, `LRANGE`, `LINDEX`, `LSET`, `LREM`, `LTRIM`, `LPOS`, `LMOVE`) e bloqueantes assíncronos (`BLPOP`, `BRPOP` com timeout fracionário e fila FIFO de waiters).
  - `SET` (`SADD`, `SREM`, `SISMEMBER`, `SMISMEMBER`, `SMEMBERS`, `SCARD`, `SPOP`, `SRANDMEMBER`, `SUNION`, `SINTER`, `SDIFF`, `SUNIONSTORE`, `SINTERSTORE`, `SDIFFSTORE`, `SMOVE`, `SSCAN`).
  - Persistência completa de `List` e `Set` em `.crab` e WAL, com validação diferencial byte a byte contra Redis 8.10.2.
- **Pub/Sub & Transações Otimistas `WATCH`/`UNWATCH` (`src/pubsub.rs`, `src/commands/pubsub.rs`):**
  - `SUBSCRIBE`, `UNSUBSCRIBE`, `PSUBSCRIBE`, `PUNSUBSCRIBE`, `PUBLISH`, `PUBSUB CHANNELS|NUMSUB|NUMPAT`, com push frames RESP3 e desconexão protetiva de *slow consumers*.
  - `WATCH` / `UNWATCH` com versionamento *lazy* por chave no shard, abortando `EXEC` com resposta nula (`nil`) em conflito concorrente e limpando estado em `DISCARD`/`RESET`/desconexão.
- **Lua 5.1 Sandboxed (`src/lua.rs`, `src/commands/lua.rs`):**
  - `EVAL`, `EVALSHA`, `EVAL_RO`, `EVALSHA_RO` e `SCRIPT LOAD|EXISTS|FLUSH` via `mlua` (`lua51` vendored) com módulo `cjson`, `redis.call` / `redis.pcall` e timeout cooperativo `--lua-time-limit` (`CRABCACHE_LUA_TIME_LIMIT`, padrão `5000 ms`).
  - Sem acesso a `io`, `os`, `package`, `debug` ou `dofile`; comandos de escrita bloqueados em `*_RO` e todas as chamadas internas sujeitas às regras de ACL da sessão.
- **Streams & Consumer Groups (`src/store/stream.rs`, `src/commands/streams.rs`):**
  - `XADD` (auto-ID `*` e `MAXLEN`/`MINID`), `XLEN`, `XRANGE`, `XREVRANGE`, `XDEL`, `XTRIM`, `XREAD` (incluindo `BLOCK` assíncrono), `XGROUP CREATE|DESTROY|DELCONSUMER|SETID`, `XREADGROUP`, `XACK`, `XPENDING`, `XCLAIM` e `XINFO STREAM|GROUPS|CONSUMERS`.
  - Persistência integral de entradas, consumer groups e PEL em `.crab` e WAL.
- **ACLs Multi-Usuário (`src/acl.rs`, `src/commands/acl.rs`):**
  - `ACL SETUSER`, `ACL DELUSER`, `ACL LIST`, `ACL GETUSER`, `ACL WHOAMI`, `ACL CAT` e `AUTH <user> <pass>` (mantendo compatibilidade retroativa com `--requirepass` / usuário `default`).
  - Isolamento por padrões de chave (`~tenant:*`), categorias (`+@read`, `-@dangerous`) e comandos individuais, aplicado inclusive dentro de `EVAL`/`redis.call` e replicado com segurança.
- **Replicação Primary → Replica 100% Forkless (`src/replication/mod.rs`, `src/commands/replication.rs`):**
  - Sincronização inicial via streaming direto de snapshot `.crab` (já comprimido com CrabPack, sem `fork()`) e ressincronização parcial via backlog circular de WAL (`--repl-backlog-size`).
  - Comandos `REPLICAOF <host> <port>` / `REPLICAOF NO ONE`, `WAIT <numreplicas> <timeout>`, `INFO replication`, modo somente leitura `-READONLY` (`--replica-read-only`) e flags `--replicaof`.
- **Cluster Mode — Sharding, Gossip, Migração Online e Failover (`src/cluster/`, `src/commands/cluster.rs`):**
  - 16.384 slots CRC16-CCITT com suporte a `{hash_tag}`, redirecionamento `MOVED`/`ASK`/`ASKING` e validação `CROSSSLOT`.
  - Comandos `CLUSTER NODES`, `CLUSTER SLOTS`, `CLUSTER SHARDS`, `CLUSTER INFO`, `CLUSTER MYID`, `CLUSTER MEET`, `CLUSTER ADDSLOTS`/`ADDSLOTSRANGE`, `CLUSTER DELSLOTS`, `CLUSTER REPLICATE`, `CLUSTER SETSLOT`, `CLUSTER FAILOVER`, `CLUSTER KEYSLOT`, `CLUSTER COUNTKEYSINSLOT`, `CLUSTER GETKEYSINSLOT` e migração online `MIGRATE`.
  - Bus de gossip dedicado (porta `+10000`), detecção de falhas (`PFAIL`/`FAIL`), eleição por maioria e promoção automática de réplica (`--cluster-enabled`, `--cluster-node-timeout`, `--cluster-announce-ip`, `--cluster-announce-port`, `--cluster-announce-bus-port`).

### Validado
- Relatório completo de evidências auditáveis com hashes SHA-256 em [docs/validation/2026-12-03-full-parity/REPORT.md](docs/validation/2026-12-03-full-parity/REPORT.md):
  - **168/168** testes `--release` passando (incluindo diferencial 100 seeds vs Redis 8.10.2 com 0 divergências).
  - **Chaos de Cluster (6 nós, 3P + 3R):** convergência em `43,58 ms`, migração online de slot, `SIGKILL` no Primary 1 com failover automático em `1.215,39 ms` e `1.000/1.000` chaves íntegras nos 6 tipos.
  - **Benchmark vs Redis 8.10.2 (3 rodadas alternadas):** até `4,10M ops/s` em `GET_P64` (`1,93x` Redis) e `3,38M ops/s` em `SET_P64` (`1,99x` Redis); `LUA_EVALSHA_P16` em `209,6k ops/s` (`0,52x` Redis, registrado de forma transparente como ponto futuro de otimização).
  - **Soak test 30s:** `1.096.649` operações, `0` divergências, `0` bytes retidos após `FLUSHALL` e RSS final de `14,83 MiB`.
  - **Notas da release:** [docs/releases/v0.12.0.md](docs/releases/v0.12.0.md).

## [0.8.1] - 2026-12-03

### Adicionado
- **`--tcp-backlog` / `CRABCACHE_TCP_BACKLOG`** (padrão `4096`, mínimo `128`, visível em `CONFIG GET tcp-backlog`): substitui `TcpListener::bind` (que fixava o backlog em `128`) por um helper baseado em `tokio::net::TcpSocket` (`set_reuseaddr(true)`, `bind`, `listen(backlog)`) para os listeners TCP, TLS e métricas em `src/server.rs`, resolvendo suporte a IPv4, IPv6 e hostnames via `tokio::net::lookup_host` e eliminando retransmissões/quedas de SYN em rajadas de 500+ conexões simultâneas.
- **`--aof-compact-on-save` / `CRABCACHE_AOF_COMPACT_ON_SAVE`** (padrão `true`, configurável em runtime via `CONFIG GET|SET aof-compact-on-save`): quando `appendonly` está habilitado, compacta automaticamente o WAL após qualquer `SAVE` ou `BGSAVE` bem-sucedido descartando frames com `epoch < snapshot_epoch` pelo mesmo mecanismo sem `fork()` já usado em `BGREWRITEAOF`.

### Corrigido & Atualizado
- **Segurança & CI:** atualização de dependências no `Cargo.lock` (`zstd 0.14.5`, `zstd-safe 8.4.0`, `zstd-sys 2.2.0`, `url 2.5.9`, `pin-project-lite 0.2.19`) e correção de lint do `clippy` no leitor de RSS do Linux (`src/memory_os.rs`).
- **Notas da release:** resumo do experimento AWS (`E1`–`E8` em ARM64 Graviton3) em [docs/releases/v0.8.1.md](docs/releases/v0.8.1.md).

## [0.8.0] - 2026-12-02

### Adicionado
- **Prefix-Aware Engine (`src/store/prefix.rs`, `src/commands/prefix.rs`):**
  - `PrefixRegistry` global por prefixo (`MAX_PREFIXES = 4096` com fallback `__other__`), mantendo `generation`, quotas (`maxmemory`, `policy`) e contadores atômicos lock-free (`keys`, `used_memory_bytes`, `hits`, `misses`, `evicted`, `invalidations`).
  - Invalidação O(1) via `PREFIX.DEL <prefix>` / alias `PREFIX.BUMP <prefix>` usando vetor paralelo lazy `Shard::entry_gen: Option<Chunked<u64>>` (mantendo `Entry` em 16 bytes e zero `unsafe` novo) e `Object::generation`, com limpeza preguiçosa em leituras/consultas e recuperação gradual de RAM em background no `expire_cycle`.
  - Quotas multi-tenant isoladas (`PREFIX.CONFIG SET|GET|DEL`) com eviction restrita ao prefixo alvo ou rejeição `-OOM prefix '<P>' memory limit exceeded` em `noeviction`.
  - Observabilidade em tempo real com `PREFIX.INFO [prefix]`, `INFO prefixes` e séries Prometheus `crabcache_prefix_{keys,used_memory_bytes,hits_total,misses_total,evicted_total}` (top 32 prefixos) em `GET /metrics`.
  - Persistência de invalidações por prefixo em `.crab` v3 (com leitura retrocompatível v1/v2) e opcode `OP_PREFIX_DEL` no WAL.
- **Proteção nativa contra Cache Stampede — Stale-While-Revalidate (`src/commands/swr.rs`):**
  - Comandos `SW.SET key value SOFT <soft_ms> HARD <hard_ms> [LEASE <lease_ms>]` (padrão `lease_ms = 5000`) e `SW.GET key` retornando `[value_or_nil, "fresh"|"refresh"|"stale"|"miss"]`, com concessão atômica de exatamente 1 lease de refresh por janela sob o lock do shard e persistência no WAL (`OP_SW_SET`).
  - Metadados *lazy* `SwrMeta` por shard (sem ampliar `Entry` de 16 bytes) com limpeza automática em `SET`, `DEL`, `EXPIRE`, `FLUSH*` e `PREFIX.DEL`.
- **Tiered Storage RAM → CrabPack → NVMe/Disco (`src/store/spill.rs`):**
  - Flags `--spill-dir`, `--spill-max-bytes` e `--spill-min-size` (desligado por padrão, zero impacto no hot path quando desativado).
  - Spill append-only seguro em Rust com CRC-32C por registro preservando payload comprimido (`LZ4` / `Zstd` + `Packed`), TTL, geração de prefixo e contagem de referências no `DictRegistry` (`spilled_dict_usage`).
  - Leitura transparente sob demanda em `GET`/`MGET`/`STRLEN`/`GETRANGE`/`GETDEL`/`GETEX`/`INCR`/`APPEND`/`SW.GET` e comandos de chave (`DEL`, `EXISTS`, `TOUCH`, `EXPIRE*`, `TTL*`, `PERSIST`, `TYPE`, `KEYS`, `SCAN`, `RANDOMKEY`, `RENAME`, `DBSIZE`, `FLUSH*`, `MEMORY USAGE`), com promoção automática quando há folga em RAM e compactação/remoção automática de segmentos mortos.
  - Telemetria via `INFO tiered` e séries Prometheus `crabcache_tiered_{spilled_keys,spilled_bytes,disk_bytes,spill_writes_total,spill_reads_total,promotions_total}`.

## [0.7.0] - 2026-12-02

### Adicionado
- Armazenamento multi-tipo no `Shard` (`String`, `Hash` e `ZSet`) mantendo `Entry` em 16 bytes e sem `unsafe` novo, com suporte completo a `TYPE`, `WRONGTYPE`, `MEMORY USAGE`, expiração, `SCAN ... TYPE`, `RENAME`, `FLUSHALL` (`used_memory == 0`) e eviction (`maxmemory`).
- Comandos `HASH` (`HSET`/`HMSET`, `HGET`, `HMGET`, `HDEL`, `HEXISTS`, `HLEN`, `HGETALL` em RESP2/RESP3, `HKEYS`, `HVALS`, `HINCRBY`, `HSCAN`) e TTL por campo (`HEXPIRE`, `HPTTL`) com expiração preguiçosa e remoção automática da chave vazia.
- Comandos `ZSET` (`ZADD` com `NX`/`XX`/`GT`/`LT`/`CH`, `ZREM`, `ZSCORE`, `ZRANK`, `ZREVRANK`, `ZCARD`, `ZRANGE`, `ZREVRANGE`, `ZRANGEBYSCORE`, `ZREMRANGEBYSCORE`, `ZINCRBY`) com desempate lexicográfico, `-inf`/`+inf` e rejeição de `NaN`.
- Transações básicas `MULTI` / `EXEC` / `DISCARD` na sessão (com `EXECABORT` em erro de enfileiramento e descarte em `RESET`/desconexão).
- Persistência `.crab` v2 (leitura retrocompatível de v1) e WAL estendidos (`HSET`, `HDEL`, `ZADD`, `ZREM`), incluindo pré-imagem forkless de `Hash` e `ZSet` durante `BGSAVE` e gravação no WAL de mutações dentro de `MULTI`/`EXEC`.
- TLS e mTLS nativos com `rustls` + `tokio-rustls` (backend `ring`, zero OpenSSL, zero `unsafe`) via `--tls-port`, `--tls-cert-file`, `--tls-key-file` e `--tls-ca-cert-file`, com handshake na thread de I/O (timeout de 10 s) e suporte a modo TCP, só TLS (`--port 0 --tls-port > 0`) ou dual-stack.
- Endpoint HTTP/1.1 mínimo (`--metrics-port`, `--metrics-bind`) expondo `GET /metrics` (formato Prometheus 0.0.4) e `GET /healthz` (`200 ok\n` ou `503` durante carregamento de persistência).
- Guarda real de RSS (`--maxmemory-rss`, `CRABCACHE_MAXMEMORY_RSS`, `CONFIG GET|SET maxmemory-rss` e campos `maxmemory_rss`/`maxmemory_rss_human` em `INFO memory`) com `cached_rss` atualizado a cada 200 ms fora do hot path.

## [0.6.0] - 2026-12-01

### Adicionado
- Persistência forkless opcional: snapshot `.crab` v1 (CrabPack já comprimido, dicionários com o mesmo `dict_id`) e WAL segmentado com `appendfsync` `always`/`everysec`/`no`.
- Comandos `SAVE`, `BGSAVE`, `LASTSAVE`, `BGREWRITEAOF` e `SHUTDOWN [SAVE|NOSAVE]`.
- Flags `--dir`, `--dbfilename`, `--save`, `--appendonly` e `--appendfsync`, também via ambiente e `CONFIG GET|SET`.
- Seção `INFO persistence`. A persistência continua desligada por padrão.

## [0.5.0] - 2026-10-19

### Adicionado
- **Compressão adaptativa (`--compression-algorithm auto|zstd|lz4`)**: seleciona Zstd com dicionário por prefixo, LZ4 sem dicionário (`LZ4_DICT_ID`) ou armazenamento sem compressão (`Plain`) conforme o tamanho do valor, frequência de acesso (LFU), pressão de latência/memória e economia líquida obtida.
- **Dicionários dinâmicos com retreinamento e versionamento**: detecta *schema drift* em prefixos ativos (`compression_dict_drifts`), retreina uma nova versão do dicionário (`version=2, 3, ...`) em background (`compression_dicts_retrained`), mantém versões aposentadas em memória enquanto houver valores que dependam delas (`compression_dicts_retired`, `active_keys`) e libera automaticamente o slot quando `active_keys` chega a zero (`compression_dicts_reclaimed`).
- **Controle por custo-benefício e telemetria P95/P99**: contabiliza a economia líquida real de memória (`compression_net_memory_saved_bytes`, descontando cabeçalhos `PACKED_BYTES`, `prepared_dict_bytes`, buffers do sampler e metadados dos shards), monitora latência P95/P99 (`--compression-latency-target-us`, `compression_observed_p95_us`, `compression_observed_p99_us`) e tempo de CPU de descompressão (`compression_decompress_calls`, `compression_decompress_us`), além de aposentar dicionários cujo saldo líquido permanece negativo.
- Suíte de testes de integração (`tests/crabpack_v2.rs`), benchmark reprodutível (`scripts/bench-crabpack-v2.py`) e relatório em [docs/CRABPACK_V2.md](docs/CRABPACK_V2.md).

### Mudou
- MSRV (`rust-version`) atualizado para **Rust 1.99**.

## [0.4.0] - 2026-10-14

### Adicionado
- Seleção adaptativa de tamanho e nível dos dicionários Zstd pelo payload estimado mais as
  estruturas preparadas; usa amostras separadas e fica ligada quando CrabPack é habilitado.
- Filtro de TTL restante para amostragem/compactação (2 s por padrão) e manutenção adaptativa
  após comandos lentos amostrados, com prioridade à compactação perto de maxmemory.
- Promoção opcional e limitada de valores quentes compactados em allkeys-lfu; desligada por padrão.
- CONFIG, CLI, ambiente e métricas INFO para as políticas novas e os orçamentos de manutenção.
- Evidências locais e instruções em [docs/CRABPACK_ADAPTIVE.md](docs/CRABPACK_ADAPTIVE.md).

### Melhorado
- Descompressão de valores completos diretamente no buffer RESP e liberação antecipada de locks
  em leituras compactadas grandes.
- Treinamento serial em background e compactação com limites cooperativos por tick (512 KiB/2 ms).
- Contra a otimização anterior, o dataset local do playground usou 77% menos bytes de estruturas
  de dicionários e 2% menos payload. Em JSONs grandes já compactados: GET médio -6,7%, p99 mediano
  -7,3% e CPU/GET -10,5%. Não são resultados de produção/Fly nem de comparação com Redis.

### Corrigido
- Relógio de ociosidade sob LFU, preservando a elegibilidade correta para compactação.
- Reserva concorrente de memória das promoções quentes e preservação de TTL/metadados ao
  escrever, remover, mover índices ou limpar entradas.

### Validação e limites
- 84 testes Rust, diferencial contra Redis, 7 regressões de benchmark, CI Linux/macOS,
  Rust 1.85, lint, auditoria e smoke Docker; artefatos brutos preservados.
- O treinamento adaptativo levou aproximadamente o dobro do tempo local. Não foi demonstrada
  redução geral de RSS; dicionários aceitos continuam residentes, sem retreinamento.

## [0.3.0] - 2026-10-10

### Adicionado
- **CrabPack** (`--compression`): compressão transparente e opcional de valores ociosos com
  dicionários zstd treinados por prefixo de chave (`session:`, `user:`). Na auditoria local de JSON
  sintético, as medianas de três rodadas mostraram 55–63% menos memória que o Redis 8.10.2.
  Leituras devolvem os bytes originais; escritas gravam sem compressão e valores voltam a ser
  candidatos quando ficam ociosos. Descompressão custa CPU; limites e resultados por rodada estão
  em [docs/BENCHMARKS.md](docs/BENCHMARKS.md).
- `INFO compression` e `CONFIG GET/SET` para `compression`, `compression-min-idle` e
  `compression-min-size`. Ativação também por `CRABCACHE_COMPRESSION=true`; padrão desligado,
  idle de 60 s e tamanho mínimo de 64 B. Desativar mantém os valores já comprimidos legíveis.
- Gerador determinístico de JSON sintético (`examples/dataset.rs`), benchmarks com três repetições,
  artefatos brutos preservados e geração de tabelas/gráficos a partir dos resumos.
- Testes reforçados em RESP2/RESP3: 57 testes em release e debug, incluindo 1,53 milhão de comandos
  gerados comparados ao Redis na auditoria local, além de bytes binários, TTL exato e FLUSHALL/reuso.
- Sete regressões do benchmark, conferência independente de 99 registros e validação no CI de que
  os documentos/gráficos publicados coincidem com os dados.
- Smoke test do CrabPack na imagem Docker, cobrindo compactação e conferência integral de 2.000
  valores binários, TTL e leitura/escrita após desativar a compactação.
- README com ativação por CLI, Docker, configuração em tempo de execução e demonstração local.

### Corrigido
- A comparação diferencial de TTL preserva o valor numérico, em vez de considerar todo TTL
  positivo equivalente. Valores e TTLs finais também são comparados.
- Benchmarks agora verificam carga completa, zero misses, cobertura integral da compressão,
  contagem limitada aos pedidos em trânsito e consumo real de CPU. Tamanhos de valores são
  medidos em bytes RESP, incluindo UTF-8, e timeouts invalidam a rodada.
- Descrições e resultados antigos foram substituídos por informações auditáveis. JSON gerado é
  identificado como sintético; amostras posteriores à carga não são apresentadas como pico máximo.

### Limitações
- CrabPack fase 1: sem retreino dos dicionários; valores comprimidos permanecem assim até serem
  reescritos. Memória temporária de treino e custo de descompressão variam conforme os dados.
- Continua um projeto experimental: somente strings, sem persistência, replicação ou transações.

## [0.2.1] - 2026-10-07

### Adicionado
- RESP3 via `HELLO 3`. O `redis-py` 8 negocia RESP3 por padrão, sem fallback, e não conseguia
  conectar na 0.2.0. Os testes diferenciais agora rodam em RESP2 e RESP3 contra um Redis real.
- Gráficos de benchmark no README (`scripts/gen-charts.py`).

### Corrigido
- O workflow de release pode ser reexecutado sem falhar quando a release do GitHub já existe.

## [0.2.0] - 2026-10-07

Reescrita completa ("v2"). O código anterior está preservado na tag `legacy-v1`.

### Mudou
- **Protocolo RESP2 compatível com Redis** (multibulk + inline). Funciona com `redis-cli`,
  `redis-benchmark`, `memtier_benchmark` e bibliotecas cliente Redis. O protocolo de texto próprio e os
  7 servidores alternativos foram substituídos por um único servidor.
- Respostas acumuladas e enviadas com uma única escrita por leitura (pipelining eficiente).
- Threads de I/O thread-per-core (um runtime e um kqueue/epoll por thread), com distribuição adaptativa
  de conexões (`--io-conns-per-thread`).
- Store em shards com entrada de 16 bytes (uma alocação com chave, valor e TTL opcional), entradas em
  blocos fixos e mimalloc devolvendo memória livre imediatamente. Usa 14% menos memória que o Redis 8.10
  com valores de 100 B (27% menos com 10 B).
- Porta padrão 6379, bind padrão `127.0.0.1`.

### Adicionado
- Comandos de string (GET/SET com NX/XX/GET/EX/PX/EXAT/PXAT/KEEPTTL, MGET/MSET/MSETNX, INCR*,
  APPEND, GETRANGE, GETEX, GETDEL...), chaves (DEL, EXISTS, EXPIRE* com NX/XX/GT/LT, TTL/PTTL, PERSIST,
  KEYS, SCAN, RENAME...) e servidor (AUTH, HELLO, CLIENT, CONFIG GET/SET, INFO, ...).
- TTL com expiração preguiçosa e ativa.
- `maxmemory` com `noeviction`, `allkeys-lru`, `allkeys-lfu` e `allkeys-random`.
- `requirepass` (comparação em tempo constante).
- Testes diferenciais contra um Redis real (respostas idênticas byte a byte), testes de integração com
  o cliente oficial `redis`, CI sem `continue-on-error`.

### Corrigido (em relação à 0.1.0)
- Valores com espaços, binários e a string `"NULL"` agora são armazenados corretamente.
- Sobrescrever uma chave sempre atualiza o valor (o mapa lock-free antigo mantinha o valor antigo).
- Um cliente enviando dados sem `\n` não consome mais CPU indefinidamente (parsing era O(n²)).
- 3 vulnerabilidades em dependências (bytes, crossbeam-epoch, protobuf) eliminadas.

### Errata da 0.1.0
As afirmações abaixo da 0.1.0 não se sustentaram na auditoria de 2026-10-06: o protocolo TOON do
servidor era um stub e o cliente JS nunca o usava; os números de desempenho vinham de testes com
resolução de 1 ms e sem verificação dos valores; o CI ignorava falhas de teste. Ver `docs/BENCHMARKS.md`
para medições reproduzíveis.

## [0.1.0] - 2026-01-03

### 🎨 Major Release - TOON Protocol & Production-Ready Server

**Importante**: Esta é uma versão de produção com suporte ao protocolo TOON e servidor estável.

### Added
- ✨ **ToonHybridServer**: Servidor de produção estável com suporte ao protocolo TOON
  - 🎨 **TOON Protocol Support**: Reconhecimento automático de magic bytes TOON
  - 📝 **Dual Protocol**: Suporte simultâneo a protocolos TOON e texto
  - 🔄 **Auto-detection**: Detecção automática de protocolo com fallback
  - 🛡️ **Stable Architecture**: Baseado em DashMap lock-free comprovado

### Performance
- ⚡ **71,429+ ops/sec**: Performance validada em testes locais
- 🚀 **Sub-millisecond latency**: Latência de 0.01ms comprovada
- 💪 **100% Test Success**: 13/13 testes aprovados (100% success rate)
- 🔗 **Multi-connection**: 5+ conexões simultâneas estáveis

### Infrastructure
- 🐳 **Production Docker**: Multi-stage build otimizado para produção
- 📊 **Complete Monitoring**: Metrics server (port 9090) com Prometheus
- 🏥 **Health Checks**: Endpoint HTTP para health checks
- 🎯 **Default Server**: ToonHybridServer como servidor padrão

### Technical Improvements
- 🔧 **Lock-free Storage**: DashMap para acesso concorrente otimizado
- 🌐 **TCP Optimizations**: TCP_NODELAY e buffers otimizados (8KB)
- 🔄 **Async Processing**: Tokio async para máxima concorrência
- 📈 **Memory Efficient**: Zero vazamentos, overhead mínimo

### CI/CD & DevOps
- ✅ **CI/CD Validation**: Pipeline completo validado
- 🚀 **Multi-platform**: Suporte Linux (amd64/arm64) e macOS (x64/ARM64)
- 📦 **Docker Hub**: Deployment automático para Docker Hub
- 🏷️ **Version Tags**: Tags automáticas de versão

### Monitoring & Observability
- 📊 **Prometheus Metrics**: Métricas completas para monitoramento
- 🎛️ **Web Dashboard**: Interface web para monitoramento visual
- 🏥 **Health Endpoints**: Endpoints de saúde para Docker health checks
- 📝 **Structured Logging**: Logging JSON estruturado

### Protocol Support
- 🎨 **TOON Magic Bytes**: Reconhecimento de `544f4f4e01000100`
- 📝 **Text Commands**: PING, PUT, GET, DEL, STATS, TOON_TEST
- 🔄 **Protocol Switching**: Mudança automática entre protocolos
- 📊 **TOON Stats**: Resposta automática TOON_STATS

### Stability & Reliability
- 💪 **100% Uptime**: Sem falhas durante todos os testes
- 🔗 **Connection Stability**: 5/5 conexões simultâneas estáveis
- ⚡ **Zero Timeouts**: Nenhum timeout ou falha de conexão
- 🛡️ **Error Handling**: Tratamento robusto de erros

### Changed
- 🎯 **Default Server**: ToonHybridServer agora é o servidor padrão
- 📦 **Version**: Bump para 0.1.0 (major milestone)
- 🐳 **Docker**: Atualizado para usar ToonHybridServer por padrão

### Fixed
- 🔧 **Server Initialization**: Resolvidos problemas de inicialização dos servidores Ultimate
- 🔒 **Lock Contention**: Eliminado lock contention usando DashMap
- 📊 **Metrics Integration**: Metrics server integrado desde inicialização

### Performance Comparison
| Servidor | Status | Performance | TOON Protocol | Estabilidade |
|----------|--------|-------------|---------------|--------------|
| **ToonHybridServer** | ✅ **WORKING** | **71k+ ops/sec** | ✅ **Suporta** | ✅ **100%** |
| ToonUltimateServer | ❌ Hangs | N/A | ❌ Não funciona | ❌ 0% |
| UltimateServer | ❌ Hangs | N/A | ❌ Não suporta | ❌ 0% |
| HybridServer | ✅ Working | ~80k ops/sec | ❌ Não suporta | ✅ 95% |

### Repository Information
- **GitHub**: https://github.com/RogerFelipeNsk/crabcache
- **Docker Hub**: rogerfelipensk/crabcache:0.1.0
- **License**: MIT
- **Author**: Roger Felipe <rogerfelipe.nsk@gmail.com>

---

## [0.0.2] - 2025-01-01

### 🔒 Security Updates

#### Fixed
- **CVE-2025-68973**: Corrigida vulnerabilidade no gnupg2 (Severity: 7.8 High)
  - Atualizado Dockerfile para fazer upgrade explícito do gnupg2
  - Afetava versões >=2.2.40-1.1+deb12u1 da imagem base Debian
  - Implementado em ambos Dockerfiles (raiz e docker/)

#### Added
- 🛡️ **Security Documentation**: Adicionado [SECURITY.md](docs/SECURITY.md) com guidelines completas
- 🔍 **Vulnerability Scanner**: Script manual `scripts/security-scan.sh`
  - Suporte para Docker Scout, Trivy e Grype
  - Relatórios JSON e resumo em Markdown
  - Execução manual para evitar pipelines duplicadas
- 📋 **Security Monitoring**: Documentação de práticas de segurança
- 🔄 **Container Hardening**: Melhorias na segurança dos containers

#### Changed
- 📦 **Base Image Security**: Processo de build atualizado para incluir patches de segurança
- 📚 **README**: Adicionada seção de segurança de container
- 🏷️ **Docker Labels**: Metadados de segurança nos containers

#### Removed
- ❌ **Automatic Security Workflow**: Removido workflow automático que causava pipelines duplicadas
  - Security scan agora é executado manualmente via script
  - Evita conflitos com o pipeline principal de CI/CD

## [0.0.1] - 2025-12-23

### 🎓 Educational Release - Initial Learning Version

**Importante**: Esta é uma versão educacional desenvolvida para fins de aprendizado através de VibeCoding.

### Added
- ✨ **Core Cache Engine**: Sistema básico de cache em memória
- 🧠 **TinyLFU Eviction**: Algoritmo de eviction inteligente com Count-Min Sketch
- 💾 **WAL Persistence**: Sistema de Write-Ahead Log para durabilidade opcional
- 🚀 **Pipeline Processing**: Suporte a processamento em lote de comandos
- 🔐 **Security Framework**: Autenticação, rate limiting e filtros de IP
- 📊 **Observability**: Métricas Prometheus e dashboard web
- 🐳 **Docker Support**: Imagens Docker otimizadas para desenvolvimento
- 📚 **Documentation**: Documentação completa para fins educacionais
- 🧪 **Testing Suite**: Testes funcionais e de performance
- ⚙️ **Configuration**: Sistema flexível de configuração via TOML

### Educational Features
- **Rust Learning**: Demonstração de conceitos avançados de Rust
- **Systems Programming**: Implementação de estruturas de dados lock-free
- **Network Programming**: Servidor TCP com otimizações de performance
- **Concurrency**: Programação assíncrona e gerenciamento de recursos
- **DevOps**: Containerização e práticas de deployment

### Performance (Educational Environment)
- **Single Commands**: ~17,000 ops/sec (ambiente de desenvolvimento)
- **Pipeline Batches**: ~139,000+ ops/sec (demonstração conceitual)
- **Mixed Workloads**: ~205,000+ ops/sec (testes locais)
- **Latency**: Sub-millisecond em ambiente controlado

### Technical Highlights
- **Memory Safety**: Implementação 100% safe Rust
- **Zero Dependencies**: Minimal external dependencies
- **Modular Design**: Arquitetura modular para facilitar aprendizado
- **Comprehensive Testing**: Suite completa de testes educacionais
- **Docker Ready**: Imagens otimizadas para experimentação

### Learning Resources
- **Examples**: Exemplos práticos de uso em Rust e Python
- **Benchmarks**: Scripts de benchmark para análise de performance
- **Documentation**: Guias detalhados de arquitetura e implementação
- **Configuration**: Exemplos de configuração para diferentes cenários

### Known Educational Limitations
- **Single Node**: Implementação focada em aprendizado, sem clustering
- **Development Environment**: Otimizado para ambiente de desenvolvimento
- **Limited Protocol**: Conjunto básico de comandos para fins educacionais
- **Validation Required**: Benchmarks devem ser validados independentemente

### Repository Information
- **GitHub**: https://github.com/RogerFelipeNsk/crabcache
- **Docker Hub**: rogerfelipensk/crabcache:0.0.1
- **License**: MIT (uso educacional)
- **Author**: Roger Felipe <rogerfelipe.nsk@gmail.com>

---

## Versões Futuras (Planejadas para Aprendizado)

### [0.1.0] - Planejado
- **Client Libraries**: Bibliotecas cliente em diferentes linguagens
- **Enhanced Protocols**: Protocolos mais robustos
- **Advanced Metrics**: Métricas mais detalhadas
- **Performance Improvements**: Otimizações adicionais

### [0.2.0] - Planejado
- **Clustering Concepts**: Demonstração de conceitos de clustering
- **Replication**: Implementação educacional de replicação
- **Advanced Security**: TLS/SSL e recursos de segurança avançados
- **Monitoring**: Sistema de monitoramento mais completo

---

**Nota**: Este changelog documenta o progresso educacional do projeto CrabCache, desenvolvido para fins de aprendizado e experimentação com Rust e sistemas de cache.