# Graph Report - crabcache  (2026-12-04)

## Corpus Check
- 370 files · ~735,898 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 150 file(s) not represented in the graph (top: .log 106, .stdout 24, (none) 7)

## Summary
- 3614 nodes · 9217 edges · 178 communities (151 shown, 27 thin omitted)
- Extraction: 95% EXTRACTED · 5% INFERRED · 0% AMBIGUOUS · INFERRED: 420 edges (avg confidence: 0.86)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `d53202f6`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- Execução de comandos Redis
- serve_replica_link
- compress.rs
- bench-prod-pains-wave2.py
- Shared
- Parser RESP e configuração
- Auditoria crítica de benchmarking — CrabCache vs Redis
- Arquitetura e evidências publicadas
- differential.rs
- benchmark.py
- Testes de integração
- benchmark.py
- Custos de leitura e memória
- Raw
- dataset.rs
- bench-crabpack-v013.py
- Chunked<T>
- StreamObj
- src/lua.rs
- Serialização de respostas RESP
- hashes.rs
- bench-prod-pains.py
- run_scenario_1
- session_json
- Argumentos emprestados do protocolo
- Objeto pronto no cliente
- Resumo de latência e CPU
- Identidade visual CrabCache
- Decomposição do tempo de leitura
- Memória de JSON comprimido
- Comparação de memória por chave
- Throughput com uma thread
- Script principal de benchmark
- Script de benchmark monothread
- Script de benchmark CrabPack
- Script de benchmark de memória
- Versão da biblioteca
- Metadados do pacote
- commands/streams.rs
- Shard
- strings.rs
- bus.rs
- Persist
- swr_and_tiered.rs
- spill.rs
- parse_i64
- PrefixRegistry
- context.Context
- wal.rs
- WalOp
- Codec
- commands/mod.rs
- Db
- tls_and_metrics.rs
- commands/cluster.rs
- snapshot.rs
- Replication
- Object
- .replace_internal
- lazyfree_unlink.rs
- Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)
- stream.rs
- replication/mod.rs
- cluster_chaos.py
- run_hardening.py
- report.go
- AclRegistry
- sets.rs
- tests/lua.rs
- Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas
- app.js
- parse_i64
- Wal
- PGStore
- src/acl.rs
- prefix_engine.rs
- hardening_chaos.rs
- Dict
- zsets.rs
- .new
- dataset.go
- cluster/mod.rs
- object.rs
- main.rs
- .hash_mut
- relaxed
- soak.rs
- instant
- metrics.go
- 2026-12-03-hardening/REPORT.md
- Policy
- .zset
- scenarios.go
- tests/replication.rs
- persistence.rs
- KeySpec
- Clock
- Write
- ChaosProxyEngine
- bench-lua.py
- main
- tests/cluster.rs
- CmdMask
- ListWaiters
- SnapKind
- lambda/main.go
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)
- Config
- .new
- Entry
- bench-crabpack-latency.py
- run_scenario_3
- member_mem
- Body
- .hset
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção
- _ProxyRoute
- ObjAccess
- CrabPack adaptativo: implementação e validação local
- CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control
- Principais Novidades
- CrabCache 0.3.0 CrabPack release
- ClusterState
- clone_fields
- run_scenario_2
- Branch de testes: perf/crabpack-latency
- Novidades por Bloco
- CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS
- CrabCache Hardening & Chaos Validation Report (2026-12-03)
- .take_key
- CrabCache v0.14.0 — `UNLINK` lazy-free parcial, cauda de WAL atenuada e `IMPORTING`+`ASKING`
- CompressionAlgo
- .remove_spilled
- Any
- crc32c
- AuthError
- DictRegistry
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)
- PackStats
- LazyFree
- .compress_adaptive
- CrabCache v0.4.0 — CrabPack adaptativo
- CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)
- 2. Auditoria dos headlines do README (AWS E1–E8)
- shard.rs
- ObjKind
- destroy.sh
- run.sh
- up.sh
- parse_xadd_id
- build.sh
- github.com/rogerfelipensk/crabcache-aws-lambda
- github.com/rogerfelipensk/crabcache-aws-sim
- gen-charts-v013.py
- Revisão independente de `main` (`ced8b05`) — o que o auditor aceita
- October 11 complementary CrabPack read analysis
- .try_train
- json
- pel_mem
- slot.rs
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)
- memory_os.rs
- commands/acl.rs
- .try_new
- CrabCache Distributed Hardening & Chaos Suite
- rotated_pre_segments_replay_in_order_and_purge_cleanly
- ClusterClient
- Wal
- .gossip_snapshot
- Parsed
- SwrState
- v0.13.0.md
- RouteDecision
- .unpack_retired_at
- GroupStartId
- CrabCache v0.14.1 — `BGSAVE` só corta o ponto-no-tempo depois de armar o snapshot
- decode_op

## God Nodes (most connected - your core abstractions)
1. `Ctx` - 240 edges
2. `Args` - 207 edges
3. `Shard` - 154 edges
4. `Db` - 109 edges
5. `Object` - 97 edges
6. `Codec` - 74 edges
7. `Shared` - 73 edges
8. `Persist` - 67 edges
9. `parse_i64()` - 61 edges
10. `Entry` - 55 edges

## Surprising Connections (you probably didn't know these)
- `P21 — N=3 é insuficiente quando a amplitude é 7×` --references--> `SimConfig`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/scenarios.go
- `P13 — E4 não compara o mesmo algoritmo` --references--> `runE4()`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/scenarios.go
- `P17 — E7 compara O(1) de geração com SCAN+UNLINK O(N)` --references--> `runE7()`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/scenarios.go
- `Components` --references--> `ChaosProxyManager`  [INFERRED]
  docs/HARDENING.md → scripts/chaos/net_chaos_proxy.py
- `P14 — E5 −90,3% é o melhor caso de JSON homogêneo; o próprio plano usa 2,5×` --references--> `UserMenuJSON()`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/dataset.go

## Import Cycles
- 1-file cycle: `src/commands/server.rs -> src/commands/server.rs`
- 1-file cycle: `src/server.rs -> src/server.rs`
- 1-file cycle: `src/store/compress.rs -> src/store/compress.rs`
- 2-file cycle: `src/commands/mod.rs -> src/commands/replication.rs -> src/commands/mod.rs`
- 2-file cycle: `src/commands/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs`
- 2-file cycle: `src/persistence/mod.rs -> src/replication/mod.rs -> src/persistence/mod.rs`
- 2-file cycle: `src/commands/cluster.rs -> src/commands/mod.rs -> src/commands/cluster.rs`
- 2-file cycle: `src/commands/mod.rs -> src/lua.rs -> src/commands/mod.rs`
- 2-file cycle: `src/cluster/mod.rs -> src/commands/mod.rs -> src/cluster/mod.rs`
- 2-file cycle: `src/commands/mod.rs -> src/commands/streams.rs -> src/commands/mod.rs`
- 2-file cycle: `src/store/mod.rs -> src/store/prefix.rs -> src/store/mod.rs`
- 2-file cycle: `src/store/mod.rs -> src/store/shard.rs -> src/store/mod.rs`
- 3-file cycle: `src/cluster/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs -> src/cluster/mod.rs`
- 3-file cycle: `src/commands/mod.rs -> src/persistence/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs`
- 3-file cycle: `src/cluster/mod.rs -> src/commands/mod.rs -> src/commands/cluster.rs -> src/cluster/mod.rs`
- 3-file cycle: `src/store/mod.rs -> src/store/shard.rs -> src/store/prefix.rs -> src/store/mod.rs`
- 4-file cycle: `src/cluster/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs -> src/commands/cluster.rs -> src/cluster/mod.rs`

## Hyperedges (group relationships)
- **Compact storage memory design** — docs_architecture_compact_entry, docs_architecture_chunked_entries, docs_architecture_mimalloc_purge [EXTRACTED 1.00]
- **Recorded evidence to verified published artifacts** — docs_benchmark_results_2026_10_09_readme_evidence, docs_benchmarks_audit, _github_workflows_ci_benchmark_consistency [EXTRACTED 1.00]
- **Complementary read cost and memory views** — docs_analises_leituras_crabpack_2026_10_11_comparacao_leituras_chart, docs_analises_leituras_crabpack_2026_10_11_memoria_apos_treino_chart, docs_analises_leituras_crabpack_2026_10_11_objeto_pronto_chart, docs_analises_leituras_crabpack_2026_10_11_relatorio_read_analysis [INFERRED 0.95]

## Communities (178 total, 27 thin omitted)

### Community 0 - "Execução de comandos Redis"
Cohesion: 0.07
Nodes (82): asking(), dump(), readonly(), readwrite(), count_existing(), dbsize(), del(), delete_keys() (+74 more)

### Community 1 - "serve_replica_link"
Cohesion: 0.10
Nodes (13): append_repl_msg(), Backlog, PartialResync, ReplicaEntry, ReplicaState, Online, WaitSnap, ReplMsg (+5 more)

### Community 2 - "compress.rs"
Cohesion: 0.06
Nodes (24): CodecStats, compress_lz4_with_gain(), DEFAULT_LATENCY_TARGET_US, DEFAULT_PACK_BUDGET_MS, DEFAULT_PACK_BYTES, DICT_SIZE, DRIFT_RATIO_FACTOR, DRIFT_WINDOW (+16 more)

### Community 3 - "bench-prod-pains-wave2.py"
Cohesion: 0.08
Nodes (34): build_report(), build_zipf_cdf(), encode_resp(), ensure_nofile(), fmt_rng(), free_port(), latency_stats(), main() (+26 more)

### Community 4 - "Shared"
Cohesion: 0.07
Nodes (20): Shared, accept_opt(), admit_conn(), bind_listener(), ClientSlot, dispatch_accept(), evict_task(), expire_task() (+12 more)

### Community 5 - "Parser RESP e configuração"
Cohesion: 0.14
Nodes (16): args_of(), err(), find_crlf(), hex(), inline_scan_is_incremental(), is_space(), Limits, oversized_requests_are_rejected_without_newline() (+8 more)

### Community 6 - "Auditoria crítica de benchmarking — CrabCache vs Redis"
Cohesion: 0.07
Nodes (27): 0. Veredito executivo, 1. O que o sistema é, como faz, por que faz, 3. Metodologia: o que o experimento *não* controla, 4. Head-to-head local e CrabPack CPU — o que o README já admite, 5. Dores reais de Redis em produção × cobertura atual, 6. O que o repo faz *bem* (não apagar na verificação), 8. Bateria mínima antes de republicar headlines, 9. Resumo para o segundo agente (uma página) (+19 more)

### Community 7 - "Arquitetura e evidências publicadas"
Cohesion: 0.11
Nodes (13): Test gated multiarchitecture Docker publishing, Version tag release pipeline, CrabCache request and storage architecture, Validated background dictionary training, Preserved 99 record benchmark evidence, Audit Rust Python and shell validation commands, October 9 reproducible performance audit, 300000 key synthetic JSON CrabPack results (+5 more)

### Community 8 - "differential.rs"
Cohesion: 0.16
Nodes (26): array_items(), reply_len(), commands_match_redis(), compare_state(), connect_pair(), connect_redis(), far_future_secs(), hash_pairs() (+18 more)

### Community 9 - "benchmark.py"
Cohesion: 0.07
Nodes (6): bar(), chart(), rows(), value(), ChartsV013Tests, load_module()

### Community 10 - "Testes de integração"
Cohesion: 0.07
Nodes (5): info_field(), info_text(), maxmemory_with_eviction_stays_under_limit(), multi_type_keyspace_flushall_and_maxmemory_eviction(), unknown_command_and_arity_messages_match_redis()

### Community 11 - "benchmark.py"
Cohesion: 0.10
Nodes (14): generate_dataset(), dataset_info(), encode(), parse_memtier(), parse_redis_benchmark(), read_resp(), Analysis, blocks() (+6 more)

### Community 12 - "Custos de leitura e memória"
Cohesion: 0.09
Nodes (19): Synthetic Loopback Benchmark Scope, CrabPack Read Cost Comparison, CrabPack ligado e desligado, Latência de GET individual, GET sob carga concorrente, RAM por chave após treino, Metodologia e limites do benchmark, GET e objeto pronto em Python (+11 more)

### Community 13 - "Raw"
Cohesion: 0.14
Nodes (4): Raw, TestServer, wait_for_packed(), crabpack_compresses_idle_values_transparently()

### Community 14 - "dataset.rs"
Cohesion: 0.20
Nodes (11): ADJ, api(), CATS, FIRST, LAST, main(), product(), Rng (+3 more)

### Community 15 - "bench-crabpack-v013.py"
Cohesion: 0.12
Nodes (26): P27 — Harness local com falha explícita, check_directory(), compute_aggregates(), config_flags(), fmt_mib(), fmt_pt(), load_dataset(), main() (+18 more)

### Community 16 - "Chunked<T>"
Cohesion: 0.19
Nodes (4): CHUNK, Chunked<T>, drains_to_empty(), matches_vec_semantics()

### Community 17 - "StreamObj"
Cohesion: 0.22
Nodes (3): entry_mem(), group_mem(), StreamObj

### Community 18 - "src/lua.rs"
Cohesion: 0.06
Nodes (44): build_bit_lib(), build_cjson_lib(), build_redis_lib(), cjson_null_value(), configure_sandbox(), dispatch_redis_call(), EvalArgs, format_script_error() (+36 more)

### Community 19 - "Serialização de respostas RESP"
Cohesion: 0.14
Nodes (13): array(), bulk(), bulk_header(), bulk_int(), double(), error(), invalid_expire(), map() (+5 more)

### Community 20 - "hashes.rs"
Cohesion: 0.23
Nodes (22): access(), hdel(), hexists(), hexpire(), hget(), hgetall(), hincrby(), hkeys() (+14 more)

### Community 21 - "bench-prod-pains.py"
Cohesion: 0.10
Nodes (37): build_report(), build_t20_dataset(), cpu_seconds(), deterministic_rand_bytes(), dir_size_files(), encode_resp(), fmt_rng(), free_port() (+29 more)

### Community 22 - "run_scenario_1"
Cohesion: 0.17
Nodes (16): b2s(), configure_node_acls_and_lua(), parse_info_kv(), RssSample, run_scenario_1(), all_know_6(), all_replicas_up(), discover_shard_nodes() (+8 more)

### Community 23 - "session_json"
Cohesion: 0.11
Nodes (20): Rng, session_json(), field(), hot_lfu_promotion_preserves_binary_ttl_and_pipeline_replies(), large_get_mget_range_and_getdel_snapshots_survive_concurrent_writes(), large_values_train_from_bounded_fragments_without_two_sample_rejection(), lfu_five_second_idle_compacts_before_first_minute_and_preserves_ttl(), load_sessions() (+12 more)

### Community 25 - "Objeto pronto no cliente"
Cohesion: 0.50
Nodes (5): Cliente: conferir e interpretar JSON, Tempos até objeto pronto com CrabPack, GET: rede e servidor, Metodologia e variação do objeto pronto, Do GET ao objeto utilizável

### Community 26 - "Resumo de latência e CPU"
Cohesion: 0.60
Nodes (4): CrabPack README read latency and CPU summary, Individual GET mean latency comparison, October 11 short synthetic loopback read workload, Server CPU cost per GET under concurrency

### Community 27 - "Identidade visual CrabCache"
Cohesion: 0.67
Nodes (4): Orange Crab Mascot, CrabCache Logo, CrabCache Wordmark, Stacked Storage Symbol

### Community 28 - "Decomposição do tempo de leitura"
Cohesion: 0.67
Nodes (4): Client JSON Validation And Interpretation, GET To Application Ready Object, Ready Object Latency By Workload, Server Side CrabPack Decompression

### Community 29 - "Memória de JSON comprimido"
Cohesion: 0.50
Nodes (4): API JSON Memory Per Key, Synthetic JSON Memory Per Key Benchmark, Product JSON Memory Per Key, Session JSON Memory Per Key

### Community 30 - "Comparação de memória por chave"
Cohesion: 0.50
Nodes (4): CrabCache 0.3, Memória por chave: Redis e CrabCache, Metodologia de memória por chave, Redis 8.10

### Community 31 - "Throughput com uma thread"
Cohesion: 0.67
Nodes (3): Throughput With Pipeline 16, Single I/O Thread Throughput Benchmark, Throughput Without Pipelining

### Community 38 - "commands/streams.rs"
Cohesion: 0.08
Nodes (60): access(), BlockStreamMode, Read, ReadGroup, BlockStreamReq, missing_key_xgroup_err(), nogroup_err(), oom() (+52 more)

### Community 39 - "Shard"
Cohesion: 0.08
Nodes (3): ShardPrefixEntry, Shard, SwrMeta

### Community 40 - "strings.rs"
Cohesion: 0.10
Nodes (47): append(), capture(), commit(), CORRUPT, Deadline, At, deadline(), Past (+39 more)

### Community 41 - "bus.rs"
Cohesion: 0.07
Nodes (47): bind_bus_listener(), bind_tcp(), BusPacket, Fail, FailoverAuthAck, FailoverAuthReq, Gossip, MfAck (+39 more)

### Community 42 - "Persist"
Cohesion: 0.06
Nodes (3): parse_save(), Persist, unix_secs()

### Community 43 - "swr_and_tiered.rs"
Cohesion: 0.18
Nodes (7): free_port(), http_get(), info_field_u64(), swr_persists_through_wal_restart(), TempDir, tiered_storage_ram_crabpack_nvme_and_cleanup(), TieredServer

### Community 44 - "spill.rs"
Cohesion: 0.09
Nodes (18): cleanup_stale_files(), CRC_LEN, enforces_min_size_and_max_bytes(), FLAG_PACKED, FRAGMENT_MIN_BYTES, HEADER_LEN, read_exact_at(), SEGMENT_MAX_BYTES (+10 more)

### Community 45 - "parse_i64"
Cohesion: 0.13
Nodes (32): access(), blpop(), bpop_generic(), brpop(), lindex(), ListWaitGuard, llen(), lpop() (+24 more)

### Community 46 - "PrefixRegistry"
Cohesion: 0.07
Nodes (7): EXPLICIT_CAP, MAX_PREFIXES, OTHER_BUCKET, PrefixRegistry, PrefixSnapshot, PrefixState, sub_sat()

### Community 47 - "context.Context"
Cohesion: 0.17
Nodes (30): KeysForUser(), FetchCacheInfo(), newLatencyHist(), NewOSMetricsClient(), ParseInfoText(), recordMicros(), summarizeHist(), cacheHost() (+22 more)

### Community 48 - "wal.rs"
Cohesion: 0.06
Nodes (34): apply_op(), move_key(), OP_DEL, OP_EXPIRE, OP_FLUSH, OP_HDEL, OP_HSET, OP_LPOP (+26 more)

### Community 49 - "WalOp"
Cohesion: 0.07
Nodes (30): WalOp, Del, Expire, Flush, HashDel, HashSet, ListPop, ListPush (+22 more)

### Community 50 - "Codec"
Cohesion: 0.08
Nodes (3): Codec, Sampler, ttl_and_pressure_controls_have_explicit_boundaries()

### Community 51 - "commands/mod.rs"
Cohesion: 0.05
Nodes (27): all_keys_exist(), arity_ok(), check_acl(), check_cluster_route(), command_spec(), discard(), exec_txn(), execute() (+19 more)

### Community 53 - "tls_and_metrics.rs"
Cohesion: 0.09
Nodes (18): build_tls_acceptor(), load_certs(), load_key(), CertBundle, client_tls_config(), free_port(), generate_certs(), http_request() (+10 more)

### Community 54 - "commands/cluster.rs"
Cohesion: 0.19
Nodes (18): BlockMigrateReq, DUMP_MAGIC, DUMP_VER, encode_resp(), execute_migrate(), put_bytes(), put_u32(), put_u64() (+10 more)

### Community 55 - "snapshot.rs"
Cohesion: 0.14
Nodes (23): DisarmGuard, export_all_shards(), load_snapshot(), load_snapshot_bytes(), MAGIC, parse_into(), read_stream_snap(), SaveReport (+15 more)

### Community 56 - "Replication"
Cohesion: 0.08
Nodes (3): replica_supervisor(), ReplicaDropGuard, Replication

### Community 57 - "Object"
Cohesion: 0.09
Nodes (3): index_range(), list_elem_mem(), Object

### Community 59 - "lazyfree_unlink.rs"
Cohesion: 0.15
Nodes (13): field_str(), field_u64(), find_same_shard_key(), info_section(), measure_hot_gets_during(), percentile_us(), populate_huge_hash(), populate_large_objects() (+5 more)

### Community 60 - "Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)"
Cohesion: 0.07
Nodes (26): 10. Limitações Declaradas, 11. Guia de Dimensionamento e Custo (Quando Usar Cache + Redis vs CrabCache), 1. Objetivo, 2. Decisão Arquitetural: EC2 Simulador vs AWS Lambda Real, 3. Arquitetura do Ambiente e Segurança/Custo, 4. Dataset e Modelo de Chaves, 5. Simulador de AWS Lambda em Go (`playground/aws_experiment/sim/`), 6. Matriz Completa de Experimentos (+18 more)

### Community 61 - "stream.rs"
Cohesion: 0.13
Nodes (11): consumer_mem(), NoGroup, PendingDetail, PendingSummary, STREAM_CONSUMER_OVERHEAD, STREAM_ENTRY_OVERHEAD, STREAM_FIELD_OVERHEAD, STREAM_GROUP_OVERHEAD (+3 more)

### Community 62 - "replication/mod.rs"
Cohesion: 0.12
Nodes (13): ACK_INTERVAL, connect_and_replicate(), encode_resp_cmd(), FRAME_BATCH_LIMIT, INITIAL_BACKOFF, MAX_BACKOFF, OUT_FLUSH, read_exact_from_buf() (+5 more)

### Community 63 - "cluster_chaos.py"
Cohesion: 0.08
Nodes (18): aggregate(), audit(), close(), open_dataset(), plot_pairs(), selected(), Conn, encode() (+10 more)

### Community 64 - "run_hardening.py"
Cohesion: 0.13
Nodes (10): main(), main(), _crc16_ccitt(), find_tags_per_shard(), key_slot(), main(), render_markdown_report(), resolve_binary() (+2 more)

### Community 65 - "report.go"
Cohesion: 0.26
Nodes (22): bytesToMiB(), computeBand(), costPer1MOpsUSD(), DefaultUSPricing(), fmtBand(), renderE1(), renderE2(), renderE3() (+14 more)

### Community 66 - "AclRegistry"
Cohesion: 0.13
Nodes (7): AccessError, CommandDenied, KeyDenied, AclRegistry, AclUser, fast_path_toggles_cleanly(), format_commands_round_trips()

### Community 67 - "sets.rs"
Cohesion: 0.17
Nodes (23): access(), oom(), sadd(), scard(), sdiff(), set_op(), SetOp, Diff (+15 more)

### Community 68 - "tests/lua.rs"
Cohesion: 0.13
Nodes (10): acl_isolation_eval_ro_and_timeout_under_pool(), atomic_rate_limiter_via_script_load_and_evalsha(), concurrent_same_key_rmw_atomicity(), lua_mutations_survive_wal_restart(), MultiThreadServer, parallel_distinct_keys_and_concurrent_script_flush(), redlock_safe_release_and_concurrency(), sandbox_and_lua_time_limit_abort_without_hanging_server() (+2 more)

### Community 69 - "Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas"
Cohesion: 0.09
Nodes (23): 1. Provisionando a Máquina: Premissas Básicas, 2. O Que Acontece Quando o CrabCache Inicializa (Boot), 3. Quando Uma Aplicação Conecta no CrabCache, 4. Escrevendo Dados (`SET`): Como o Dado é Salvo na RAM, 5. Lendo Dados (`GET` e `MGET`), 6. Removendo e Expirando Dados (`DEL`, `EXPIRE`, `TTL`), 7. Invalidando Dados em Massa (`PREFIX.DEL` vs `SCAN + UNLINK`), 8. Laboratório Prático (Teste Agora no Terminal) (+15 more)

### Community 70 - "app.js"
Cohesion: 0.27
Nodes (22): addLog(), backgroundExpireSweep(), bootServer(), cmdDel(), cmdGet(), cmdPrefixDel(), cmdSet(), cmdTtl() (+14 more)

### Community 71 - "parse_i64"
Cohesion: 0.14
Nodes (19): cluster(), migrate(), parse_slot(), restore(), keys(), scan(), BlockWaitReq, replconf() (+11 more)

### Community 72 - "Wal"
Cohesion: 0.18
Nodes (9): flush_writes(), pre_wal_path(), QueueState, Req, Frame, Rotate, Shutdown, rotate_active_file() (+1 more)

### Community 73 - "PGStore"
Cohesion: 0.13
Nodes (5): NewPGStore(), StartPGSampler(), pgCounters, PGSampler, PGStore

### Community 74 - "src/acl.rs"
Cohesion: 0.12
Nodes (19): ADMIN, command_index_ci(), command_index_upper(), CONNECTION, DANGEROUS, HASH, KEYSPACE, LIST (+11 more)

### Community 75 - "prefix_engine.rs"
Cohesion: 0.13
Nodes (8): free_port(), http_get(), info_prefixes_and_prometheus_metrics(), info_used_memory(), MetricsServer, o1_prefix_del_latency_and_background_reclaim(), prefix_invalidation_persists_across_snapshot_v3_and_wal_restart(), TempDir

### Community 76 - "hardening_chaos.rs"
Cohesion: 0.17
Nodes (12): alloc_port_pair(), ChaosTcpProxy, ChildGuard, field_str(), field_u64(), hardening_chaos_condensed_cycle(), info_section(), phase_persistence_compaction_crash_loop() (+4 more)

### Community 78 - "zsets.rs"
Cohesion: 0.24
Nodes (20): access(), note_add(), note_rem(), oom(), range(), rank(), write_range(), write_score() (+12 more)

### Community 79 - ".new"
Cohesion: 0.15
Nodes (12): adaptive_dictionary_optimizes_observed_total_not_only_ratio(), adaptive_selection_switches_between_zstd_lz4_and_plain(), Corrupt, decompressor(), direct_decode_appends_binary_and_rolls_back_on_length_or_frame_errors(), prepared_memory_cannot_be_amortized_by_a_tiny_population(), rejects_dictionaries_that_do_not_help(), repeated_keys_cannot_leak_into_training_and_held_out_samples() (+4 more)

### Community 80 - "dataset.go"
Cohesion: 0.11
Nodes (13): TestHandleMissingEnvReturnsStructuredError(), NewRng(), NewZipfSampler(), PayloadForEntity(), UserMenuJSON(), UserPermJSON(), UserProfileJSON(), pickUserID() (+5 more)

### Community 81 - "cluster/mod.rs"
Cohesion: 0.08
Nodes (16): AuthRequest, CronActions, enabled(), FailoverMode, Force, Graceful, Takeover, importing_asking_is_local_when_cluster_down() (+8 more)

### Community 82 - "object.rs"
Cohesion: 0.14
Nodes (13): FIELD_OVERHEAD, in_bound(), in_bound_max(), LIST_ELEM_OVERHEAD, MEMBER_OVERHEAD, OBJ_BASE, parse_bound(), parse_score() (+5 more)

### Community 83 - "main.rs"
Cohesion: 0.16
Nodes (6): configure_allocator(), GLOBAL, main(), MI_OPTION_PURGE_DELAY, shutdown_signal(), log_startup()

### Community 84 - ".hash_mut"
Cohesion: 0.18
Nodes (3): Field, FieldExpire, HashObj

### Community 85 - "relaxed"
Cohesion: 0.27
Nodes (7): escape_prom_label(), handle_connection(), MAX_REQ_BYTES, READ_TIMEOUT, render_prometheus(), serve(), write_response()

### Community 86 - "soak.rs"
Cohesion: 0.22
Nodes (15): check_get(), client(), CLIENTS, concurrent_clients_keep_last_write_and_memory_accounting(), duration_ms(), field(), field_u64(), info_section() (+7 more)

### Community 87 - "instant"
Cohesion: 0.08
Nodes (12): assert_noperm(), bulk_text(), multi_tenant_acl_with_prefix_quota_isolation(), multi_tenant_acls_commands_keys_and_inspection(), encode_cmd(), parse_frame_items(), parse_int_reply(), pubsub_multi_client_channels_patterns_and_introspection() (+4 more)

### Community 88 - "metrics.go"
Cohesion: 0.17
Nodes (6): FetchPromMetrics(), StartResourceSampler(), OSMetricsClient, OSMetricsSnapshot, ResourceSample, ResourceSampler

### Community 89 - "2026-12-03-hardening/REPORT.md"
Cohesion: 0.13
Nodes (12): CrabCache Hardening & Chaos Report, RSS Summary (KiB), scenario_1 (peak: 55568 KiB), scenario_2 (peak: 27392 KiB), scenario_3 (peak: 38736 KiB), Scenario Results, CrabCache Hardening & Chaos Report, RSS Summary (KiB) (+4 more)

### Community 90 - "Policy"
Cohesion: 0.15
Nodes (7): parse_policy_arg(), Padded, Policy, AllKeysLfu, AllKeysLru, AllKeysRandom, NoEviction

### Community 91 - ".zset"
Cohesion: 0.21
Nodes (4): canon(), OrderedF64, ZAddOpts, ZSetObj

### Community 92 - "scenarios.go"
Cohesion: 0.16
Nodes (14): runE8(), P18 — E8: P99 do cliente ≠ latência do cache; cold starts desiguais, E1Run, E2Run, E3Run, E4Run, E5Run, E6Run (+6 more)

### Community 93 - "tests/replication.rs"
Cohesion: 0.33
Nodes (10): continuous_streaming_concurrent_writes_and_wait(), DropProxy, field_str(), field_u64(), full_sync_forkless_crabpack_and_all_types_across_two_replicas(), info_repl(), partial_resync_resumes_from_circular_backlog_without_full_sync(), read_only_rejection_and_failover_with_replicaof_no_one() (+2 more)

### Community 94 - "persistence.rs"
Cohesion: 0.31
Nodes (19): bgrewriteaof_shrinks_the_log_without_losing_the_latest_value(), bgsave_point_in_time_preserves_hash_and_zset_preimages(), bgsave_point_in_time_survives_concurrent_writers(), compression_flags(), crabpack_snapshot_roundtrip_keeps_bytes_ttls_and_dicts(), drifted_xml(), field_str(), field_u64() (+11 more)

### Community 95 - "KeySpec"
Cohesion: 0.14
Nodes (15): CmdDef, COMMANDS, def(), KeySpec, AllButLast, AllFrom1, Arg1, Arg2 (+7 more)

### Community 96 - "Clock"
Cohesion: 0.19
Nodes (7): prefix_of(), Clock, lfu_counter_grows_logarithmically_and_decays(), lfu_decayed(), lfu_incr(), lfu_minutes(), Policy

### Community 97 - "Write"
Cohesion: 0.23
Nodes (8): Crc32c, known_vector_and_split_matches(), POLY, table_once(), put_bytes(), put_u32(), put_u64(), write_stream_snap()

### Community 98 - "ChaosProxyEngine"
Cohesion: 0.19
Nodes (5): ChaosProxyEngine, _parse_host_port(), _parse_route_spec(), RouteConfig, _run_cli()

### Community 99 - "bench-lua.py"
Cohesion: 0.22
Nodes (7): Client, encode(), main(), read_resp(), run_evalsha_bench(), start_server(), summarize()

### Community 100 - "main"
Cohesion: 0.24
Nodes (7): main(), must(), parseIntList(), parseScenarioSet(), runReportCmd(), NewTargetController(), defaultDate()

### Community 101 - "tests/cluster.rs"
Cohesion: 0.25
Nodes (12): cluster_bus_port(), cluster_info(), cluster_myid(), ClusterRouter, field_str(), field_u64(), manual_and_automatic_failover_with_replica(), meet_node() (+4 more)

### Community 102 - "CmdMask"
Cohesion: 0.33
Nodes (4): build_all_mask(), category_mask(), CmdMask, .EMPTY

### Community 104 - "SnapKind"
Cohesion: 0.17
Nodes (11): snap_image(), snap_object(), SnapEntry, SnapKind, Hash, List, Set, Stream (+3 more)

### Community 105 - "lambda/main.go"
Cohesion: 0.27
Nodes (4): getClient(), handle(), Request, Response

### Community 106 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)"
Cohesion: 0.17
Nodes (11): E1 — Cache Quente (Conexões Persistentes), E2 — Connection Storm (Abertura Simultânea de Conexões), E3 — Cache Frio (Cold Start Global com PostgreSQL Real), E4 — Pico das 8h + Anti-Stampede (`SW.GET`/`SW.SET` vs TTL Padrão), E5 — Eficiência de Memória no Linux (Payload Bruto JSON), E6 — Persistência sob Carga (`BGSAVE` + Restart + Integridade), E7 — Consistência & Invalidação em Massa (`user_menu:*` sob Leitura Ativa), E8 — Validação Real em AWS Lambda (`provided.al2023`, ARM64) (+3 more)

### Community 108 - ".new"
Cohesion: 0.11
Nodes (20): access_clock_memory_is_lazy_accounted_and_retained_when_disabled(), adaptive_pack_step_selects_zstd_lz4_and_plain(), concurrent_promotions_share_one_maxmemory_reservation(), dynamic_dict_retraining_migrates_entries_and_reclaims_retired_version(), eviction_keeps_memory_near_limit(), expired_budget_and_oversized_values_do_no_compression(), memory_accounting_tracks_writes_and_flush(), net_compression_savings_accounts_for_dicts_headers_and_metadata() (+12 more)

### Community 109 - "Entry"
Cohesion: 0.09
Nodes (19): Sampled shard eviction and global evictor, Lazy and min heap active expiration, Mutex protected sharded store, accessors_and_mutation(), dropping_mixed_entries_after_overwrite_frees_every_layout(), empty_and_large_keys_round_trip_binary_values(), Entry, ENTRY_OVERHEAD (+11 more)

### Community 110 - "bench-crabpack-latency.py"
Cohesion: 0.19
Nodes (12): check(), Client, dataset(), display_path(), encode(), main(), measure_process(), parsed_gets() (+4 more)

### Community 111 - "run_scenario_3"
Cohesion: 0.16
Nodes (7): alloc_free_port_pair(), assert_rss_bounded(), CrabNode, make_tagged_payload(), run_scenario_3(), storm_worker(), verify_tagged_payload()

### Community 113 - "Body"
Cohesion: 0.18
Nodes (7): Body, Hash, List, Set, Stream, ZSet, ListObj

### Community 114 - ".hset"
Cohesion: 0.20
Nodes (6): field_mem(), NumErr, Nan, NotInteger, Overflow, value_delta()

### Community 115 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção"
Cohesion: 0.29
Nodes (7): CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção, T03 — Isolamento de Lua Longo (`~50 ms` em `key:A` vs `GET` paralelo em `key:B` e `key:A`), T09 — Hotkey Nativo (`INCR hot:counter` 100% na mesma chave, 50 conns, `P=16`), T19 — Overhead de TLS (`rustls` nativo vs TCP; Redis OpenSSL TLS vs TCP, 20 conns, `P=16`), T20 — Payloads Não-JSON / Incompressíveis (`30.000` chaves ~1 KB: `rand:` + `gzip:` + `uuid_bin:`), T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`), T23 — Baseline Justo: CrabCache vs Redis Default vs Redis Tunado (`--io-threads 4 --io-threads-do-reads yes`)

### Community 116 - "_ProxyRoute"
Cohesion: 0.19
Nodes (6): _abort_with_rst(), _ActiveConn, _close_graceful(), _ProxyRoute, RouteStats, _set_nodelay()

### Community 118 - "CrabPack adaptativo: implementação e validação local"
Cohesion: 0.22
Nodes (8): Controles, CrabPack adaptativo: implementação e validação local, Dataset do playground: 4.500 chaves, Evidências e reprodução, GET sob concorrência, Mudanças, Pacote de teste no Fly, Resultados locais

### Community 119 - "CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control"
Cohesion: 0.22
Nodes (8): 1. Architecture & Configuration, 2. Recorded Benchmark Results (`2026-10-19-crabpack-v2`), 3. Reproducing Validation & Benchmarks, CLI Flags & Environment Variables, CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control, New `INFO compression` Telemetry, Workload A: Mixed-Size & Entropy Dataset (1,800 keys, `1,573,226 B` raw payload, 3 repeats median), Workload B: Dynamic Dictionary Drift, Version Coexistence & Slot Reclamation (2,200 keys, 3 repeats median)

### Community 120 - "Principais Novidades"
Cohesion: 0.22
Nodes (8): CrabCache v0.8.0 — Persistência Forkless, HASH/ZSET, TLS/Prometheus, Prefix-Aware Engine, SWR e Tiered Storage, Diferenciais Nativos (Prefix-Aware Engine, SWR e Tiered Storage), Estruturas de Dados & Transações, Persistência Forkless + WAL, Principais Novidades, Segurança, Observabilidade e Proteção de Memória, Usar a imagem, Validação

### Community 121 - "CrabCache 0.3.0 CrabPack release"
Cohesion: 0.10
Nodes (18): CrabCache 0.3.0 CrabPack release, CrabCache — Auditable Full Parity Validation Report (2026-12-03), Environment & Binary, Honest Notes & Limitations, Stage 1 — Static Quality, Security & `unsafe` Inventory, Stage 2 — Full `--release` Test Suite + 100-Seed Differential vs Redis 8, Stage 3 — 6-Node Cluster Chaos Test (3 Primaries + 3 Replicas, `SIGKILL`), Stage 4 — Cross-Feature Security & Failover (ACL + Lua + WAL + CrabPack + Replication) (+10 more)

### Community 122 - "ClusterState"
Cohesion: 0.10
Nodes (5): ClusterInner, ClusterNode, ClusterState, count_fresh_fail_reports(), now_unix_ms()

### Community 123 - "clone_fields"
Cohesion: 0.23
Nodes (5): clone_fields(), StreamGroupSnap, StreamInfo, StreamSnap, XClaimResult

### Community 125 - "Branch de testes: perf/crabpack-latency"
Cohesion: 0.25
Nodes (7): Branch de testes: perf/crabpack-latency, Comportamento implementado, Configuração para o playground, CPU, latência e memória do CrabPack, Evidência local, Resumo histórico de memória e leituras (`v0.3.0` — 09/10 e 11/10/2026), Verificação e reprodução

### Community 126 - "Novidades por Bloco"
Cohesion: 0.25
Nodes (8): 1. Lists, Sets, Pub/Sub e `WATCH`/`UNWATCH`, 2. Lua 5.1 Sandboxed e Streams com Consumer Groups, 3. ACLs Multi-Usuário e Replicação 100% Forkless, 4. Cluster Mode — Sharding, Gossip, Migração Online e Failover Automático, CrabCache v0.12.0 — Paridade Completa: Lists, Sets, Pub/Sub, WATCH, Lua 5.1, Streams, ACLs, Replicação Forkless e Cluster Mode, Evidências da Validação Pesada, Novidades por Bloco, Usar a imagem

### Community 127 - "CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS"
Cohesion: 0.25
Nodes (7): 1. Listen Backlog Configurável (`--tcp-backlog`, padrão `4096`), 2. Compactação Automática do WAL após `SAVE` / `BGSAVE` (`--aof-compact-on-save`), 3. Atualizações de Segurança & Correções de CI, CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS, Principais Melhorias, Resumo do Experimento AWS (`E1`–`E8`, Graviton3 ARM64), Usar a imagem

### Community 128 - "CrabCache Hardening & Chaos Validation Report (2026-12-03)"
Cohesion: 0.25
Nodes (8): CrabCache Hardening & Chaos Validation Report (2026-12-03), Invariant Verification Checklist, Quick Scenario 1 Op Breakdown, Soak Scenario 1 Op Breakdown, Soak Scenario 1 RSS Curve (OS RSS KiB over `106` samples, `0s → 158s`), Stage 1 — Static Analysis & Rust Release Tests (`tests-release.txt`), Stage 2 — Quick Profile (`quick/`, `86.68s`), Stage 3 — Extended Soak (`soak-5m/`, `--duration-secs 300`, `230.31s`)

### Community 129 - ".take_key"
Cohesion: 0.27
Nodes (3): Held, Obj, Str

### Community 130 - "CrabCache v0.14.0 — `UNLINK` lazy-free parcial, cauda de WAL atenuada e `IMPORTING`+`ASKING`"
Cohesion: 0.29
Nodes (7): 1. `UNLINK` lazy-free parcial (`src/commands/keys.rs`, `src/store/mod.rs`), 2. Cauda de `BGSAVE` + compactação de WAL (`src/persistence/`), 3. Cluster: `IMPORTING` + `ASKING` com `cluster_state=fail` (`src/cluster/mod.rs`), CrabCache v0.14.0 — `UNLINK` lazy-free parcial, cauda de WAL atenuada e `IMPORTING`+`ASKING`, Evidências e transparência, Principais Novidades, Usar a imagem

### Community 131 - "CompressionAlgo"
Cohesion: 0.18
Nodes (7): parse_algo_arg(), parse_mem_arg(), parse_pack_bytes(), CompressionAlgo, Auto, Lz4, Zstd

### Community 133 - "Any"
Cohesion: 0.29
Nodes (4): encode_cmd(), read_resp(), RespClient, RespError

### Community 134 - "crc32c"
Cohesion: 0.33
Nodes (6): crc32c(), decode_frame(), read_frames(), ReadStop, Corrupt, TornTail

### Community 135 - "AuthError"
Cohesion: 0.33
Nodes (4): AuthError, NoPasswordConfigured, WrongPass, secure_eq()

### Community 136 - "DictRegistry"
Cohesion: 0.18
Nodes (6): atomic_saturating_sub_u64(), atomic_saturating_sub_usize(), cost_benefit_tracks_p95_p99_and_retires_unprofitable_dictionaries(), DictRegistry, drifted_sample_values(), dynamic_dictionary_retrains_on_drift_and_retains_old_version_until_unreferenced()

### Community 137 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)"
Cohesion: 0.33
Nodes (5): Estrutura, Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64), Pré-requisitos, Segurança e Custos, Uso

### Community 141 - "CrabCache v0.4.0 — CrabPack adaptativo"
Cohesion: 0.40
Nodes (4): CrabCache v0.4.0 — CrabPack adaptativo, Evidência e limites, Mudanças, Usar a imagem

### Community 142 - "CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)"
Cohesion: 0.40
Nodes (4): CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício), Evidência e validação, Mudanças, Usar a imagem

### Community 143 - "2. Auditoria dos headlines do README (AWS E1–E8)"
Cohesion: 0.22
Nodes (9): 2. Auditoria dos headlines do README (AWS E1–E8), P08 — Aritmética dos headlines vs `REPORT.md` (medianas), P09 — Cherry-pick E1 MGET: Redis ganha na mediana em 250/500/1000 workers, P10 — Cherry-pick E1 seq 500w: o mínimo do CrabCache é pior que Redis, P11 — Cherry-pick E3: 250w no README, 500w omitido (Redis ganha), P12 — E2 perdido e “corrigido” sem reexecução no REPORT publicado, P13 — E4 não compara o mesmo algoritmo, P15 — CrabPack no macOS: `used_memory` cai, RSS **sobe** (+1 more)

### Community 144 - "shard.rs"
Cohesion: 0.18
Nodes (18): Chunked, access_clocks_follow_swap_remove_and_clear_without_enlarging_entries(), access_or_identical_write_after_snapshot_prevents_packing(), candidate(), clock(), expiry_heap_is_compacted(), get(), insert_overwrite_remove_keep_index_consistent() (+10 more)

### Community 145 - "ObjKind"
Cohesion: 0.22
Nodes (6): ObjKind, Hash, List, Set, Stream, ZSet

### Community 146 - "destroy.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, destroy.sh script

### Community 147 - "run.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, run.sh script

### Community 148 - "up.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, up.sh script

### Community 149 - "parse_xadd_id"
Cohesion: 0.47
Nodes (5): parse_xadd_id(), XAddId, Auto, AutoSeq, Exact

### Community 153 - "gen-charts-v013.py"
Cohesion: 0.37
Nodes (10): build_aws_highlights(), build_crabpack_memory(), build_crabpack_throughput_cpu(), build_head_to_head_ops(), _crabpack_index(), draw_legend(), hbar(), pt_dec() (+2 more)

### Community 155 - "Revisão independente de `main` (`ced8b05`) — o que o auditor aceita"
Cohesion: 0.05
Nodes (39): 1. `ARCHITECTURE.md` UNLINK — **CONFIRMA (fechado)**, 2. `VERIFICACAO.md` datado + delta — **CONFIRMA (fechado)**, 3. README prod-pains — **CONFIRMA (fechado)**, 4. Checks — **PARCIAL**, O que continua aberto (não era bloqueador de docs), Revisão independente de `main` (`89c2c87`) — bloqueadores de `ced8b05`, 1. T10 versionado — **CONFIRMA** (pedido do auditor), 2. CI `gen-charts-v013 --check` — **CONFIRMA** (+31 more)

### Community 156 - "October 11 complementary CrabPack read analysis"
Cohesion: 0.14
Nodes (11): CI compatibility and artifact validation, Mandatory Redis differential tests, Authenticated Docker and CrabPack smoke test, Rust 1.85 minimum supported version, CrabPack six metric read comparison chart, Twenty second post training RAM diagnostic, GET to usable Python object timing chart, October 11 complementary CrabPack read analysis (+3 more)

### Community 157 - ".try_train"
Cohesion: 0.23
Nodes (8): compress_with(), compress_with_gain(), compressor(), configure_compressor(), TrainOutcome, Accepted, Failed, Rejected

### Community 158 - "json"
Cohesion: 0.11
Nodes (30): application_readback(), compression_ready(), large_api(), main(), make_datasets(), measure_get(), values_from(), check() (+22 more)

### Community 159 - "pel_mem"
Cohesion: 0.25
Nodes (5): pel_mem(), PelEntry, StreamConsumer, StreamGroup, XClaimOpts

### Community 160 - "slot.rs"
Cohesion: 0.24
Nodes (9): bitmap_roundtrip_ranges(), BITMAP_WORDS, crc16(), CRC16_TAB, hash_tag(), key_slot(), ranges_to_bitmap(), SLOTS (+1 more)

### Community 161 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)"
Cohesion: 0.25
Nodes (7): CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2), Parte A: `KEYS *` em `500.000` chaves (`100 B`), Parte B: `LRANGE biglist 0 -1` em `200.000` itens (`100 B`), T01 — Vizinho Barulhento (`KEYS *` em `500.000` chaves e `LRANGE biglist 0 -1` em `200.000` itens vs `GET` paralelo), T05 — Eviction Storm sob `maxmemory 64mb` (Working Set `~96 MiB` / `1,5×` RAM, Zipf `α=0.99`, `50` conns, `P=16`, `10s`), T13 — Pipeline Sem Leitura / Output Buffer & Recuperação após Disconnect (`200.000` `GET`s × `1 KiB`), T16 — `BLPOP` Fan-In (`2.000` Clientes Bloqueados + Rajada `2.000` `RPUSH`)

### Community 162 - "memory_os.rs"
Cohesion: 0.48
Nodes (5): linux_statm_rss(), os_resident_size(), parse_status_vm_rss(), resident_size(), resident_size_matches_the_platform()

### Community 163 - "commands/acl.rs"
Cohesion: 0.33
Nodes (9): ALL_COMMANDS_MASK, CATEGORIES, category_bit_by_name(), category_commands(), sha256_hex(), acl(), deluser(), getuser() (+1 more)

### Community 165 - "CrabCache Distributed Hardening & Chaos Suite"
Cohesion: 0.18
Nodes (10): Components, CrabCache Distributed Hardening & Chaos Suite, Optional Linux Kernel Network Chaos (`tc netem`), Running Locally (`--profile quick`), Running Long-Duration Soaks on Linux / AWS (`--profile soak`), Scenario 1 — Rolling Chaos in 6-Node Cluster (`3P + 3R`), Scenario 2 — Network Partition & Partial/Full Resync (Primary ↔ Replica via Proxy), Scenario 3 — Persistence + Compaction + Crash Loop (+2 more)

### Community 166 - "rotated_pre_segments_replay_in_order_and_purge_cleanly"
Cohesion: 0.25
Nodes (9): compact_filters_epochs_off_writer_and_keeps_subsequent_frames(), compact_pre_file(), encode_frame(), encode_op(), put_bytes(), replay(), replay_one(), rotated_pre_segments_replay_in_order_and_purge_cleanly() (+1 more)

### Community 168 - "Wal"
Cohesion: 0.15
Nodes (6): AppendFsync, Always, EverySec, No, find_pre_wal_files(), Wal

### Community 170 - "Parsed"
Cohesion: 0.29
Nodes (4): Parsed, Command, Empty, Incomplete

### Community 171 - "SwrState"
Cohesion: 0.40
Nodes (4): SwrState, Fresh, Refresh, Stale

### Community 172 - "v0.13.0.md"
Cohesion: 0.14
Nodes (11): 1. Pool de VMs Lua por Thread + Striped Key Locks (`src/lua.rs`), 2. Suíte de Endurecimento Distribuído & Chaos + Fix de Quórum de Cluster, 3. Guia Interativo no GitHub Pages, CrabCache v0.13.0 — Lua Multi-Core (`3,3×` mais rápido), Suíte de Chaos Distribuído, Fix de Quórum de Cluster e Guia Interativo, Principais Novidades, Usar a imagem, 1. Static Checks & Full `--release` Test Suite (`tests-release.txt`), 2. Head-to-Head Lua Benchmarks vs Redis 8.10.2 (`benchmark-lua-vs-redis.json`) (+3 more)

### Community 173 - "RouteDecision"
Cohesion: 0.33
Nodes (6): RouteDecision, CheckImporting, CheckMigrating, ClusterDown, Local, Moved

### Community 175 - "GroupStartId"
Cohesion: 0.50
Nodes (3): GroupStartId, Id, Last

### Community 176 - "CrabCache v0.14.1 — `BGSAVE` só corta o ponto-no-tempo depois de armar o snapshot"
Cohesion: 0.40
Nodes (4): Causa, Correção, CrabCache v0.14.1 — `BGSAVE` só corta o ponto-no-tempo depois de armar o snapshot, Usar a imagem

### Community 177 - "decode_op"
Cohesion: 0.50
Nodes (5): decode_op(), take_bytes(), take_u32(), take_u64(), take_u8()

## Knowledge Gaps
- **192 isolated node(s):** `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE`, `AWS_REGION`, `AWS_PROFILE` (+187 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 1004 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **27 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `require()` connect `bench-crabpack-v013.py` to `benchmark.py`, `bench-crabpack-latency.py`?**
  _High betweenness centrality (0.091) - this node is a cross-community bridge._
- **What connects `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE` to the rest of the system?**
  _192 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Execução de comandos Redis` be split into smaller, more focused modules?**
  _Cohesion score 0.06562819203268641 - nodes in this community are weakly interconnected._
- **Why does `Db` connect `Db` to `Execução de comandos Redis`, `Shared`, `LazyFree`, `slot.rs`, `commands/streams.rs`, `rotated_pre_segments_replay_in_order_and_purge_cleanly`, `strings.rs`, `Shard`, `Persist`, `spill.rs`, `parse_i64`, `PrefixRegistry`, `wal.rs`, `Codec`, `commands/mod.rs`, `commands/cluster.rs`, `snapshot.rs`, `Policy`, `ListWaiters`, `.new`, `Entry`?**
  _High betweenness centrality (0.082) - this node is a cross-community bridge._
- **Should `serve_replica_link` be split into smaller, more focused modules?**
  _Cohesion score 0.09523809523809523 - nodes in this community are weakly interconnected._
- **Why does `CrabCache 0.3.0 CrabPack release` connect `CrabCache 0.3.0 CrabPack release` to `CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)`, `Arquitetura e evidências publicadas`, `v0.13.0.md`, `CrabCache v0.14.1 — `BGSAVE` só corta o ponto-no-tempo depois de armar o snapshot`, `CrabPack adaptativo: implementação e validação local`, `CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control`, `2026-12-03-hardening/REPORT.md`, `CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS`?**
  _High betweenness centrality (0.078) - this node is a cross-community bridge._
- **Should `compress.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.06190476190476191 - nodes in this community are weakly interconnected._