# Graph Report - crabcache-prod-pains  (2026-12-03)

## Corpus Check
- 356 files · ~706,396 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 151 file(s) not represented in the graph (top: .log 106, .stdout 24, (none) 8)

## Summary
- 3377 nodes · 8711 edges · 154 communities (133 shown, 21 thin omitted)
- Extraction: 95% EXTRACTED · 5% INFERRED · 0% AMBIGUOUS · INFERRED: 397 edges (avg confidence: 0.85)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `ca7db5e0`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- Execução de comandos Redis
- store/mod.rs
- compress.rs
- shard.rs
- Shared
- Parser RESP e configuração
- Entry
- Arquitetura e evidências publicadas
- differential.rs
- graficos.py
- Testes de integração
- duration
- Custos de leitura e memória
- Blocos fixos de entradas
- snapshot.rs
- bench-crabpack-v013.py
- json
- StreamObj
- src/lua.rs
- Serialização de respostas RESP
- report-read-analysis.py
- bench-prod-pains.py
- run_hardening.py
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
- ChaosProxyManager
- spill.rs
- lists.rs
- PrefixRegistry
- context.Context
- wal.rs
- WalOp
- Codec
- commands/mod.rs
- Db
- tls_and_metrics.rs
- commands/cluster.rs
- Clock
- Replication
- Object
- prefix_of
- metrics_http.rs
- Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)
- serve_replica_link
- replication/mod.rs
- cluster_chaos.py
- src/pubsub.rs
- report.go
- AclRegistry
- sets.rs
- instant
- Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas
- app.js
- ClusterState
- Wal
- PGStore
- src/acl.rs
- swr_and_tiered.rs
- hardening_chaos.rs
- Dict
- zsets.rs
- .new
- dataset.go
- cluster/mod.rs
- object.rs
- config.rs
- .hash_mut
- CI compatibility and artifact validation
- soak.rs
- common/mod.rs
- metrics.go
- CrabCache 0.3.0 CrabPack release
- Policy
- .zset
- scenarios.go
- tests/replication.rs
- persistence.rs
- KeySpec
- lfu_decayed
- .get
- parse_i64
- net_chaos_proxy.py
- main
- tests/cluster.rs
- CmdMask
- ListWaiters
- SnapEntry
- lambda/main.go
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)
- Config
- .evict_cycle
- entry.rs
- Backlog
- commands/acl.rs
- member_mem
- Body
- .hset
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção
- crc32c
- .with_kind
- CrabPack adaptativo: implementação e validação local
- CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control
- Principais Novidades
- CrabCache — Auditable Full Parity Validation Report (2026-12-03)
- slot.rs
- Req
- pickUserID
- Branch de testes: perf/crabpack-latency
- Novidades por Bloco
- CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS
- CrabCache Hardening & Chaos Validation Report (2026-12-03)
- Held
- generate_repl_id
- CompressionAlgo
- 2026-12-03-hardening/REPORT.md
- RSS Summary (KiB)
- Parsed
- AuthError
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)
- .with_value
- .offer_sample
- CrabCache v0.4.0 — CrabPack adaptativo
- CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)
- owned_packed_bytes_survive_overwrite_and_disabling_compression
- SwrState
- destroy.sh
- run.sh
- up.sh
- build.sh
- github.com/rogerfelipensk/crabcache-aws-lambda
- github.com/rogerfelipensk/crabcache-aws-sim
- gen-charts-v013.py
- writer
- Mutex protected sharded store
- Principais Novidades

## God Nodes (most connected - your core abstractions)
1. `Ctx` - 237 edges
2. `Args` - 205 edges
3. `Shard` - 154 edges
4. `Db` - 101 edges
5. `Object` - 94 edges
6. `Codec` - 74 edges
7. `Shared` - 69 edges
8. `Persist` - 63 edges
9. `parse_i64()` - 61 edges
10. `Entry` - 55 edges

## Surprising Connections (you probably didn't know these)
- `Components` --references--> `ChaosProxyManager`  [INFERRED]
  docs/HARDENING.md → scripts/chaos/net_chaos_proxy.py
- `Sixteen byte entry layout` --references--> `Entry`  [EXTRACTED]
  docs/ARCHITECTURE.md → src/store/entry.rs
- `Mutex protected sharded store` --references--> `Db`  [EXTRACTED]
  docs/ARCHITECTURE.md → src/store/mod.rs
- `make_datasets()` --calls--> `dataset_info()`  [INFERRED]
  docs/analises/leituras-crabpack-2026-10-11/medir.py → scripts/benchmark.py
- `compression_ready()` --uses--> `Bench`  [INFERRED]
  docs/analises/leituras-crabpack-2026-10-11/medir.py → scripts/benchmark.py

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

## Communities (154 total, 21 thin omitted)

### Community 0 - "Execução de comandos Redis"
Cohesion: 0.09
Nodes (66): asking(), dump(), readonly(), readwrite(), access(), hdel(), hexists(), hexpire() (+58 more)

### Community 1 - "store/mod.rs"
Cohesion: 0.11
Nodes (19): access_clock_memory_is_lazy_accounted_and_retained_when_disabled(), adaptive_pack_step_selects_zstd_lz4_and_plain(), concurrent_promotions_share_one_maxmemory_reservation(), dynamic_dict_retraining_migrates_entries_and_reclaims_retired_version(), eviction_keeps_memory_near_limit(), expired_budget_and_oversized_values_do_no_compression(), memory_accounting_tracks_writes_and_flush(), net_compression_savings_accounts_for_dicts_headers_and_metadata() (+11 more)

### Community 2 - "compress.rs"
Cohesion: 0.07
Nodes (25): atomic_saturating_sub_usize(), compress_with(), compress_with_gain(), compressor(), configure_compressor(), DEFAULT_LATENCY_TARGET_US, DEFAULT_PACK_BUDGET_MS, DEFAULT_PACK_BYTES (+17 more)

### Community 3 - "shard.rs"
Cohesion: 0.15
Nodes (19): Chunked, access_clocks_follow_swap_remove_and_clear_without_enlarging_entries(), access_or_identical_write_after_snapshot_prevents_packing(), candidate(), clock(), expiry_heap_is_compacted(), get(), insert_overwrite_remove_keep_index_consistent() (+11 more)

### Community 4 - "Shared"
Cohesion: 0.07
Nodes (21): Shared, accept_opt(), admit_conn(), bind_listener(), ClientSlot, dispatch_accept(), evict_task(), expire_task() (+13 more)

### Community 5 - "Parser RESP e configuração"
Cohesion: 0.15
Nodes (15): args_of(), err(), find_crlf(), hex(), inline_scan_is_incremental(), is_space(), Limits, oversized_requests_are_rejected_without_newline() (+7 more)

### Community 7 - "Arquitetura e evidências publicadas"
Cohesion: 0.11
Nodes (13): Test gated multiarchitecture Docker publishing, Version tag release pipeline, CrabCache request and storage architecture, Validated background dictionary training, Preserved 99 record benchmark evidence, Audit Rust Python and shell validation commands, October 9 reproducible performance audit, 300000 key synthetic JSON CrabPack results (+5 more)

### Community 8 - "differential.rs"
Cohesion: 0.15
Nodes (27): v(), array_items(), reply_len(), commands_match_redis(), compare_state(), connect_pair(), connect_redis(), far_future_secs() (+19 more)

### Community 9 - "graficos.py"
Cohesion: 0.06
Nodes (13): aggregate(), audit(), close(), open_dataset(), plot_pairs(), selected(), encode(), bar() (+5 more)

### Community 10 - "Testes de integração"
Cohesion: 0.07
Nodes (6): crabpack_compresses_idle_values_transparently(), info_field(), info_text(), maxmemory_with_eviction_stays_under_limit(), multi_type_keyspace_flushall_and_maxmemory_eviction(), unknown_command_and_arity_messages_match_redis()

### Community 11 - "duration"
Cohesion: 0.08
Nodes (12): assert_noperm(), bulk_text(), multi_tenant_acl_with_prefix_quota_isolation(), multi_tenant_acls_commands_keys_and_inspection(), encode_cmd(), parse_frame_items(), parse_int_reply(), pubsub_multi_client_channels_patterns_and_introspection() (+4 more)

### Community 12 - "Custos de leitura e memória"
Cohesion: 0.09
Nodes (19): Synthetic Loopback Benchmark Scope, CrabPack Read Cost Comparison, CrabPack ligado e desligado, Latência de GET individual, GET sob carga concorrente, RAM por chave após treino, Metodologia e limites do benchmark, GET e objeto pronto em Python (+11 more)

### Community 13 - "Blocos fixos de entradas"
Cohesion: 0.19
Nodes (4): CHUNK, Chunked<T>, drains_to_empty(), matches_vec_semantics()

### Community 14 - "snapshot.rs"
Cohesion: 0.06
Nodes (47): ADJ, api(), CATS, FIRST, LAST, main(), product(), Rng (+39 more)

### Community 15 - "bench-crabpack-v013.py"
Cohesion: 0.08
Nodes (33): check_directory(), compute_aggregates(), config_flags(), fmt_mib(), fmt_pt(), generate_dataset(), main(), measure_memtier() (+25 more)

### Community 16 - "json"
Cohesion: 0.09
Nodes (40): application_readback(), compression_ready(), large_api(), main(), make_datasets(), measure_get(), values_from(), check() (+32 more)

### Community 17 - "StreamObj"
Cohesion: 0.06
Nodes (32): clone_fields(), consumer_mem(), entry_mem(), group_mem(), GroupStartId, Id, Last, NoGroup (+24 more)

### Community 18 - "src/lua.rs"
Cohesion: 0.06
Nodes (44): build_bit_lib(), build_cjson_lib(), build_redis_lib(), cjson_null_value(), configure_sandbox(), dispatch_redis_call(), EvalArgs, format_script_error() (+36 more)

### Community 19 - "Serialização de respostas RESP"
Cohesion: 0.14
Nodes (13): array(), bulk(), bulk_header(), bulk_int(), double(), error(), invalid_expire(), map() (+5 more)

### Community 20 - "report-read-analysis.py"
Cohesion: 0.25
Nodes (7): Analysis, blocks(), chart(), close(), main(), pair(), pt()

### Community 21 - "bench-prod-pains.py"
Cohesion: 0.10
Nodes (38): load_dataset(), build_report(), build_t20_dataset(), cpu_seconds(), deterministic_rand_bytes(), dir_size_files(), encode_resp(), fmt_rng() (+30 more)

### Community 22 - "run_hardening.py"
Cohesion: 0.07
Nodes (37): alloc_free_port_pair(), assert_rss_bounded(), b2s(), ClusterClient, configure_node_acls_and_lua(), CrabNode, _crc16_ccitt(), encode_cmd() (+29 more)

### Community 23 - "session_json"
Cohesion: 0.13
Nodes (19): session_json(), field(), hot_lfu_promotion_preserves_binary_ttl_and_pipeline_replies(), large_get_mget_range_and_getdel_snapshots_survive_concurrent_writes(), large_values_train_from_bounded_fragments_without_two_sample_rejection(), lfu_five_second_idle_compacts_before_first_minute_and_preserves_ttl(), load_sessions(), short_lived_values_are_skipped_after_a_dictionary_is_ready() (+11 more)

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
Cohesion: 0.07
Nodes (6): DictRegistry, ShardPrefixEntry, PackStats, Shard, ShardStats, SwrMeta

### Community 40 - "strings.rs"
Cohesion: 0.10
Nodes (48): append(), capture(), commit(), CORRUPT, Deadline, At, deadline(), Past (+40 more)

### Community 41 - "bus.rs"
Cohesion: 0.07
Nodes (43): bind_bus_listener(), bind_tcp(), BusPacket, Fail, FailoverAuthAck, FailoverAuthReq, Gossip, MfAck (+35 more)

### Community 42 - "Persist"
Cohesion: 0.06
Nodes (3): parse_save(), Persist, unix_secs()

### Community 43 - "ChaosProxyManager"
Cohesion: 0.06
Nodes (22): Components, CrabCache Distributed Hardening & Chaos Suite, Optional Linux Kernel Network Chaos (`tc netem`), Running Locally (`--profile quick`), Running Long-Duration Soaks on Linux / AWS (`--profile soak`), Scenario 1 — Rolling Chaos in 6-Node Cluster (`3P + 3R`), Scenario 2 — Network Partition & Partial/Full Resync (Primary ↔ Replica via Proxy), Scenario 3 — Persistence + Compaction + Crash Loop (+14 more)

### Community 44 - "spill.rs"
Cohesion: 0.08
Nodes (22): Packed, cleanup_stale_files(), CRC_LEN, enforces_min_size_and_max_bytes(), FLAG_PACKED, FRAGMENT_MIN_BYTES, HEADER_LEN, read_exact_at() (+14 more)

### Community 45 - "lists.rs"
Cohesion: 0.16
Nodes (27): access(), blpop(), bpop_generic(), brpop(), lindex(), ListWaitGuard, llen(), lpop() (+19 more)

### Community 46 - "PrefixRegistry"
Cohesion: 0.09
Nodes (6): EXPLICIT_CAP, MAX_PREFIXES, OTHER_BUCKET, PrefixRegistry, PrefixState, sub_sat()

### Community 47 - "context.Context"
Cohesion: 0.19
Nodes (27): KeysForUser(), NewRng(), newLatencyHist(), NewOSMetricsClient(), recordMicros(), StartResourceSampler(), summarizeHist(), cacheHost() (+19 more)

### Community 48 - "wal.rs"
Cohesion: 0.06
Nodes (38): apply_op(), decode_op(), move_key(), OP_DEL, OP_EXPIRE, OP_FLUSH, OP_HDEL, OP_HSET (+30 more)

### Community 49 - "WalOp"
Cohesion: 0.07
Nodes (30): WalOp, Del, Expire, Flush, HashDel, HashSet, ListPop, ListPush (+22 more)

### Community 50 - "Codec"
Cohesion: 0.08
Nodes (3): Codec, compress_lz4_with_gain(), Sampler

### Community 51 - "commands/mod.rs"
Cohesion: 0.08
Nodes (26): AccessError, CommandDenied, KeyDenied, all_keys_exist(), arity_ok(), BlockReq, List, Migrate (+18 more)

### Community 53 - "tls_and_metrics.rs"
Cohesion: 0.09
Nodes (18): build_tls_acceptor(), load_certs(), load_key(), CertBundle, client_tls_config(), free_port(), generate_certs(), http_request() (+10 more)

### Community 54 - "commands/cluster.rs"
Cohesion: 0.18
Nodes (18): BlockMigrateReq, DUMP_MAGIC, DUMP_VER, encode_resp(), execute_migrate(), put_bytes(), put_u32(), put_u64() (+10 more)

### Community 55 - "Clock"
Cohesion: 0.11
Nodes (29): count_existing(), dbsize(), del(), exists(), expire(), expire_generic(), expire_of(), expireat() (+21 more)

### Community 56 - "Replication"
Cohesion: 0.09
Nodes (4): replica_supervisor(), ReplicaDropGuard, Replication, wait_generation_change()

### Community 57 - "Object"
Cohesion: 0.09
Nodes (3): index_range(), list_elem_mem(), Object

### Community 59 - "metrics_http.rs"
Cohesion: 0.24
Nodes (7): escape_prom_label(), handle_connection(), MAX_REQ_BYTES, READ_TIMEOUT, render_prometheus(), serve(), write_response()

### Community 60 - "Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)"
Cohesion: 0.07
Nodes (26): 10. Limitações Declaradas, 11. Guia de Dimensionamento e Custo (Quando Usar Cache + Redis vs CrabCache), 1. Objetivo, 2. Decisão Arquitetural: EC2 Simulador vs AWS Lambda Real, 3. Arquitetura do Ambiente e Segurança/Custo, 4. Dataset e Modelo de Chaves, 5. Simulador de AWS Lambda em Go (`playground/aws_experiment/sim/`), 6. Matriz Completa de Experimentos (+18 more)

### Community 61 - "serve_replica_link"
Cohesion: 0.16
Nodes (7): append_repl_msg(), PartialResync, ReplMsg, Disconnect, GetAck, serve_replica_link(), stream_to_replica()

### Community 62 - "replication/mod.rs"
Cohesion: 0.11
Nodes (12): ACK_INTERVAL, connect_and_replicate(), encode_resp_cmd(), FRAME_BATCH_LIMIT, INITIAL_BACKOFF, MAX_BACKOFF, OUT_FLUSH, read_exact_from_buf() (+4 more)

### Community 63 - "cluster_chaos.py"
Cohesion: 0.12
Nodes (11): Conn, free_port(), main(), converged(), failed_over(), Node, parse_kv(), read_resp() (+3 more)

### Community 64 - "src/pubsub.rs"
Cohesion: 0.11
Nodes (10): ClientSubs, PubSub, PUBSUB_CHANNEL_CAP, PubSubInner, PubSubMsg, Message, PMessage, SubHandle (+2 more)

### Community 65 - "report.go"
Cohesion: 0.26
Nodes (22): bytesToMiB(), computeBand(), costPer1MOpsUSD(), DefaultUSPricing(), fmtBand(), renderE1(), renderE2(), renderE3() (+14 more)

### Community 66 - "AclRegistry"
Cohesion: 0.17
Nodes (4): AclRegistry, AclUser, fast_path_toggles_cleanly(), format_commands_round_trips()

### Community 67 - "sets.rs"
Cohesion: 0.17
Nodes (23): access(), oom(), sadd(), scard(), sdiff(), set_op(), SetOp, Diff (+15 more)

### Community 68 - "instant"
Cohesion: 0.14
Nodes (10): acl_isolation_eval_ro_and_timeout_under_pool(), atomic_rate_limiter_via_script_load_and_evalsha(), concurrent_same_key_rmw_atomicity(), lua_mutations_survive_wal_restart(), MultiThreadServer, parallel_distinct_keys_and_concurrent_script_flush(), redlock_safe_release_and_concurrency(), sandbox_and_lua_time_limit_abort_without_hanging_server() (+2 more)

### Community 69 - "Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas"
Cohesion: 0.09
Nodes (23): 1. Provisionando a Máquina: Premissas Básicas, 2. O Que Acontece Quando o CrabCache Inicializa (Boot), 3. Quando Uma Aplicação Conecta no CrabCache, 4. Escrevendo Dados (`SET`): Como o Dado é Salvo na RAM, 5. Lendo Dados (`GET` e `MGET`), 6. Removendo e Expirando Dados (`DEL`, `EXPIRE`, `TTL`), 7. Invalidando Dados em Massa (`PREFIX.DEL` vs `SCAN + UNLINK`), 8. Laboratório Prático (Teste Agora no Terminal) (+15 more)

### Community 70 - "app.js"
Cohesion: 0.27
Nodes (22): addLog(), backgroundExpireSweep(), bootServer(), cmdDel(), cmdGet(), cmdPrefixDel(), cmdSet(), cmdTtl() (+14 more)

### Community 71 - "ClusterState"
Cohesion: 0.09
Nodes (6): ClusterInner, ClusterState, count_fresh_fail_reports(), GossipEntry, now_unix_ms(), bitmap_to_ranges()

### Community 72 - "Wal"
Cohesion: 0.12
Nodes (5): AppendFsync, Always, EverySec, No, Wal

### Community 73 - "PGStore"
Cohesion: 0.14
Nodes (5): NewPGStore(), StartPGSampler(), pgCounters, PGSampler, PGStore

### Community 74 - "src/acl.rs"
Cohesion: 0.11
Nodes (18): ADMIN, CmdDef, command_index_ci(), COMMANDS, CONNECTION, DANGEROUS, def(), HASH (+10 more)

### Community 75 - "swr_and_tiered.rs"
Cohesion: 0.08
Nodes (15): free_port(), http_get(), info_prefixes_and_prometheus_metrics(), info_used_memory(), MetricsServer, o1_prefix_del_latency_and_background_reclaim(), prefix_invalidation_persists_across_snapshot_v3_and_wal_restart(), TempDir (+7 more)

### Community 76 - "hardening_chaos.rs"
Cohesion: 0.17
Nodes (12): alloc_port_pair(), ChaosTcpProxy, ChildGuard, field_str(), field_u64(), hardening_chaos_condensed_cycle(), info_section(), phase_persistence_compaction_crash_loop() (+4 more)

### Community 78 - "zsets.rs"
Cohesion: 0.24
Nodes (20): access(), note_add(), note_rem(), oom(), range(), rank(), write_range(), write_score() (+12 more)

### Community 79 - ".new"
Cohesion: 0.12
Nodes (14): adaptive_dictionary_optimizes_observed_total_not_only_ratio(), adaptive_selection_switches_between_zstd_lz4_and_plain(), cost_benefit_tracks_p95_p99_and_retires_unprofitable_dictionaries(), direct_decode_appends_binary_and_rolls_back_on_length_or_frame_errors(), drifted_sample_values(), dynamic_dictionary_retrains_on_drift_and_retains_old_version_until_unreferenced(), prepared_memory_cannot_be_amortized_by_a_tiny_population(), rejects_dictionaries_that_do_not_help() (+6 more)

### Community 80 - "dataset.go"
Cohesion: 0.15
Nodes (9): TestHandleMissingEnvReturnsStructuredError(), NewZipfSampler(), PayloadForEntity(), UserMenuJSON(), UserPermJSON(), UserProfileJSON(), TestDatasetDeterminismAndPayloadSize(), TestParseInfoTextAndLatencySummary() (+1 more)

### Community 81 - "cluster/mod.rs"
Cohesion: 0.06
Nodes (22): AuthRequest, ClusterNode, CronActions, FailoverMode, Force, Graceful, Takeover, LinkState (+14 more)

### Community 82 - "object.rs"
Cohesion: 0.13
Nodes (13): FIELD_OVERHEAD, in_bound(), in_bound_max(), LIST_ELEM_OVERHEAD, MEMBER_OVERHEAD, OBJ_BASE, parse_bound(), parse_score() (+5 more)

### Community 83 - "config.rs"
Cohesion: 0.13
Nodes (9): parse_mem_arg(), parse_pack_bytes(), parse_policy_arg(), configure_allocator(), GLOBAL, main(), MI_OPTION_PURGE_DELAY, shutdown_signal() (+1 more)

### Community 84 - ".hash_mut"
Cohesion: 0.18
Nodes (3): Field, FieldExpire, HashObj

### Community 85 - "CI compatibility and artifact validation"
Cohesion: 0.29
Nodes (6): CI compatibility and artifact validation, Mandatory Redis differential tests, Authenticated Docker and CrabPack smoke test, Rust 1.85 minimum supported version, Byte exact Redis compatibility validation, Preserved 96 record complementary read evidence

### Community 86 - "soak.rs"
Cohesion: 0.22
Nodes (15): check_get(), client(), CLIENTS, concurrent_clients_keep_last_write_and_memory_accounting(), duration_ms(), field(), field_u64(), info_section() (+7 more)

### Community 87 - "common/mod.rs"
Cohesion: 0.12
Nodes (4): Raw, Rng, TestServer, wait_for_packed()

### Community 88 - "metrics.go"
Cohesion: 0.15
Nodes (7): FetchCacheInfo(), FetchPromMetrics(), ParseInfoText(), CacheInfo, OSMetricsSnapshot, ResourceSample, ResourceSampler

### Community 89 - "CrabCache 0.3.0 CrabPack release"
Cohesion: 0.22
Nodes (6): CrabCache 0.3.0 CrabPack release, 1. Static Checks & Full `--release` Test Suite (`tests-release.txt`), 2. Head-to-Head Lua Benchmarks vs Redis 8.10.2 (`benchmark-lua-vs-redis.json`), 3. Concurrency, Atomicity, Isolation & Memory Stress (`lua-stress.json`), Before vs After (`LUA_EVALSHA_P16` vs v0.12.0 Baseline), CrabCache — Auditable Validation Report: Lua VM Pool (`feat/lua-vm-pool`)

### Community 90 - "Policy"
Cohesion: 0.12
Nodes (11): format_prefixes_section(), info(), INFO_MAX_PREFIXES, sanitize_prefix_name(), write_prefix_line(), Policy, AllKeysLfu, AllKeysLru (+3 more)

### Community 91 - ".zset"
Cohesion: 0.21
Nodes (4): canon(), OrderedF64, ZAddOpts, ZSetObj

### Community 92 - "scenarios.go"
Cohesion: 0.19
Nodes (13): E1Run, E2Run, E3Run, E4Run, E5Run, E6Run, E7Run, E8Run (+5 more)

### Community 93 - "tests/replication.rs"
Cohesion: 0.33
Nodes (10): continuous_streaming_concurrent_writes_and_wait(), DropProxy, field_str(), field_u64(), full_sync_forkless_crabpack_and_all_types_across_two_replicas(), info_repl(), partial_resync_resumes_from_circular_backlog_without_full_sync(), read_only_rejection_and_failover_with_replicaof_no_one() (+2 more)

### Community 94 - "persistence.rs"
Cohesion: 0.31
Nodes (19): bgrewriteaof_shrinks_the_log_without_losing_the_latest_value(), bgsave_point_in_time_preserves_hash_and_zset_preimages(), bgsave_point_in_time_survives_concurrent_writers(), compression_flags(), crabpack_snapshot_roundtrip_keeps_bytes_ttls_and_dicts(), drifted_xml(), field_str(), field_u64() (+11 more)

### Community 95 - "KeySpec"
Cohesion: 0.17
Nodes (12): KeySpec, AllButLast, AllFrom1, Arg1, Arg2, Eval, FirstTwo, MemoryUsage (+4 more)

### Community 96 - "lfu_decayed"
Cohesion: 0.40
Nodes (5): lfu_counter_grows_logarithmically_and_decays(), lfu_decayed(), lfu_incr(), lfu_minutes(), Policy

### Community 97 - ".get"
Cohesion: 0.21
Nodes (4): TrainOutcome, Accepted, Failed, Rejected

### Community 98 - "parse_i64"
Cohesion: 0.11
Nodes (24): command_index_upper(), visit_command_keys(), visit_keys(), visit_stream_read_keys(), cluster(), migrate(), parse_slot(), restore() (+16 more)

### Community 99 - "net_chaos_proxy.py"
Cohesion: 0.11
Nodes (9): main(), Client, encode(), main(), read_resp(), run_evalsha_bench(), start_server(), summarize() (+1 more)

### Community 100 - "main"
Cohesion: 0.22
Nodes (7): main(), must(), parseIntList(), parseScenarioSet(), runReportCmd(), NewTargetController(), defaultDate()

### Community 101 - "tests/cluster.rs"
Cohesion: 0.25
Nodes (12): cluster_bus_port(), cluster_info(), cluster_myid(), ClusterRouter, field_str(), field_u64(), manual_and_automatic_failover_with_replica(), meet_node() (+4 more)

### Community 102 - "CmdMask"
Cohesion: 0.33
Nodes (4): build_all_mask(), category_mask(), CmdMask, .EMPTY

### Community 104 - "SnapEntry"
Cohesion: 0.21
Nodes (11): snap_image(), snap_object(), SnapEntry, SnapKind, Hash, List, Set, Stream (+3 more)

### Community 105 - "lambda/main.go"
Cohesion: 0.21
Nodes (4): getClient(), handle(), Request, Response

### Community 106 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)"
Cohesion: 0.17
Nodes (11): E1 — Cache Quente (Conexões Persistentes), E2 — Connection Storm (Abertura Simultânea de Conexões), E3 — Cache Frio (Cold Start Global com PostgreSQL Real), E4 — Pico das 8h + Anti-Stampede (`SW.GET`/`SW.SET` vs TTL Padrão), E5 — Eficiência de Memória no Linux (Payload Bruto JSON), E6 — Persistência sob Carga (`BGSAVE` + Restart + Integridade), E7 — Consistência & Invalidação em Massa (`user_menu:*` sob Leitura Ativa), E8 — Validação Real em AWS Lambda (`provided.al2023`, ARM64) (+3 more)

### Community 109 - "entry.rs"
Cohesion: 0.12
Nodes (12): accessors_and_mutation(), empty_and_large_keys_round_trip_binary_values(), EXPIRE_BYTES, KEY_LEN_MASK, LEN_BYTES, LZ4_DICT_ID, memory_usage_counts_optional_fields_only_when_present(), PACKED_BYTES (+4 more)

### Community 110 - "Backlog"
Cohesion: 0.18
Nodes (6): Backlog, ReplicaEntry, ReplicaState, Online, WaitSnap, Frame

### Community 111 - "commands/acl.rs"
Cohesion: 0.33
Nodes (9): ALL_COMMANDS_MASK, CATEGORIES, category_bit_by_name(), category_commands(), sha256_hex(), acl(), deluser(), getuser() (+1 more)

### Community 113 - "Body"
Cohesion: 0.18
Nodes (7): Body, Hash, List, Set, Stream, ZSet, ListObj

### Community 114 - ".hset"
Cohesion: 0.20
Nodes (6): field_mem(), NumErr, Nan, NotInteger, Overflow, value_delta()

### Community 115 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção"
Cohesion: 0.25
Nodes (7): CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção, T03 — Isolamento de Lua Longo (`~50 ms` em `key:A` vs `GET` paralelo em `key:B` e `key:A`), T09 — Hotkey Nativo (`INCR hot:counter` 100% na mesma chave, 50 conns, `P=16`), T19 — Overhead de TLS (`rustls` nativo vs TCP; Redis OpenSSL TLS vs TCP, 20 conns, `P=16`), T20 — Payloads Não-JSON / Incompressíveis (`30.000` chaves ~1 KB: `rand:` + `gzip:` + `uuid_bin:`), T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`), T23 — Baseline Justo: CrabCache vs Redis Default vs Redis Tunado (`--io-threads 4 --io-threads-do-reads yes`)

### Community 116 - "crc32c"
Cohesion: 0.33
Nodes (5): crc32c(), decode_frame(), encode_frame(), encode_op(), put_bytes()

### Community 117 - ".with_kind"
Cohesion: 0.18
Nodes (7): ObjKind, Hash, List, Set, Stream, ZSet, TypeMismatch

### Community 118 - "CrabPack adaptativo: implementação e validação local"
Cohesion: 0.22
Nodes (8): Controles, CrabPack adaptativo: implementação e validação local, Dataset do playground: 4.500 chaves, Evidências e reprodução, GET sob concorrência, Mudanças, Pacote de teste no Fly, Resultados locais

### Community 119 - "CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control"
Cohesion: 0.22
Nodes (8): 1. Architecture & Configuration, 2. Recorded Benchmark Results (`2026-10-19-crabpack-v2`), 3. Reproducing Validation & Benchmarks, CLI Flags & Environment Variables, CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control, New `INFO compression` Telemetry, Workload A: Mixed-Size & Entropy Dataset (1,800 keys, `1,573,226 B` raw payload, 3 repeats median), Workload B: Dynamic Dictionary Drift, Version Coexistence & Slot Reclamation (2,200 keys, 3 repeats median)

### Community 120 - "Principais Novidades"
Cohesion: 0.22
Nodes (8): CrabCache v0.8.0 — Persistência Forkless, HASH/ZSET, TLS/Prometheus, Prefix-Aware Engine, SWR e Tiered Storage, Diferenciais Nativos (Prefix-Aware Engine, SWR e Tiered Storage), Estruturas de Dados & Transações, Persistência Forkless + WAL, Principais Novidades, Segurança, Observabilidade e Proteção de Memória, Usar a imagem, Validação

### Community 121 - "CrabCache — Auditable Full Parity Validation Report (2026-12-03)"
Cohesion: 0.22
Nodes (9): CrabCache — Auditable Full Parity Validation Report (2026-12-03), Environment & Binary, Honest Notes & Limitations, Stage 1 — Static Quality, Security & `unsafe` Inventory, Stage 2 — Full `--release` Test Suite + 100-Seed Differential vs Redis 8, Stage 3 — 6-Node Cluster Chaos Test (3 Primaries + 3 Replicas, `SIGKILL`), Stage 4 — Cross-Feature Security & Failover (ACL + Lua + WAL + CrabPack + Replication), Stage 5A — Head-to-Head Benchmark vs Redis 8.10.2 (3 Alternating Repeats, 50 Conns, 100B, 50k Keys) (+1 more)

### Community 122 - "slot.rs"
Cohesion: 0.24
Nodes (9): bitmap_roundtrip_ranges(), BITMAP_WORDS, crc16(), CRC16_TAB, hash_tag(), key_slot(), ranges_to_bitmap(), SLOTS (+1 more)

### Community 123 - "Req"
Cohesion: 0.40
Nodes (4): Req, Compact, Frame, Shutdown

### Community 124 - "pickUserID"
Cohesion: 0.43
Nodes (3): pickUserID(), Rng, ZipfSampler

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

### Community 129 - "Held"
Cohesion: 0.60
Nodes (3): Held, Obj, Str

### Community 130 - "generate_repl_id"
Cohesion: 0.25
Nodes (3): parse_replicaof(), generate_repl_id(), UpstreamState

### Community 131 - "CompressionAlgo"
Cohesion: 0.22
Nodes (5): parse_algo_arg(), CompressionAlgo, Auto, Lz4, Zstd

### Community 132 - "2026-12-03-hardening/REPORT.md"
Cohesion: 0.25
Nodes (6): CrabCache Hardening & Chaos Report, RSS Summary (KiB), scenario_1 (peak: 55568 KiB), scenario_2 (peak: 27392 KiB), scenario_3 (peak: 38736 KiB), Scenario Results

### Community 133 - "RSS Summary (KiB)"
Cohesion: 0.29
Nodes (6): CrabCache Hardening & Chaos Report, RSS Summary (KiB), scenario_1 (peak: 112608 KiB), scenario_2 (peak: 21888 KiB), scenario_3 (peak: 68752 KiB), Scenario Results

### Community 134 - "Parsed"
Cohesion: 0.29
Nodes (4): Parsed, Command, Empty, Incomplete

### Community 135 - "AuthError"
Cohesion: 0.33
Nodes (4): AuthError, NoPasswordConfigured, WrongPass, secure_eq()

### Community 137 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)"
Cohesion: 0.33
Nodes (5): Estrutura, Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64), Pré-requisitos, Segurança e Custos, Uso

### Community 141 - "CrabCache v0.4.0 — CrabPack adaptativo"
Cohesion: 0.40
Nodes (4): CrabCache v0.4.0 — CrabPack adaptativo, Evidência e limites, Mudanças, Usar a imagem

### Community 142 - "CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)"
Cohesion: 0.40
Nodes (4): CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício), Evidência e validação, Mudanças, Usar a imagem

### Community 143 - "owned_packed_bytes_survive_overwrite_and_disabling_compression"
Cohesion: 0.29
Nodes (4): atomic_saturating_sub_u64(), CodecStats, owned_packed_bytes_survive_overwrite_and_disabling_compression(), Training

### Community 145 - "SwrState"
Cohesion: 0.40
Nodes (4): SwrState, Fresh, Refresh, Stale

### Community 146 - "destroy.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, destroy.sh script

### Community 147 - "run.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, run.sh script

### Community 148 - "up.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, up.sh script

### Community 153 - "gen-charts-v013.py"
Cohesion: 0.33
Nodes (11): build_aws_highlights(), build_crabpack_memory(), build_crabpack_throughput_cpu(), build_head_to_head_ops(), _crabpack_index(), draw_legend(), hbar(), main() (+3 more)

### Community 154 - "writer"
Cohesion: 0.33
Nodes (6): compact_file(), read_frames(), ReadStop, Corrupt, TornTail, writer()

### Community 156 - "Mutex protected sharded store"
Cohesion: 0.17
Nodes (8): CrabPack six metric read comparison chart, Twenty second post training RAM diagnostic, GET to usable Python object timing chart, October 11 complementary CrabPack read analysis, Sampled shard eviction and global evictor, Lazy and min heap active expiration, Mutex protected sharded store, Transparent decompression and write semantics

### Community 158 - "Principais Novidades"
Cohesion: 0.33
Nodes (6): 1. Pool de VMs Lua por Thread + Striped Key Locks (`src/lua.rs`), 2. Suíte de Endurecimento Distribuído & Chaos + Fix de Quórum de Cluster, 3. Guia Interativo no GitHub Pages, CrabCache v0.13.0 — Lua Multi-Core (`3,3×` mais rápido), Suíte de Chaos Distribuído, Fix de Quórum de Cluster e Guia Interativo, Principais Novidades, Usar a imagem

## Knowledge Gaps
- **192 isolated node(s):** `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE`, `AWS_REGION`, `AWS_PROFILE` (+187 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 920 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **21 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `Db` connect `Db` to `Execução de comandos Redis`, `store/mod.rs`, `Shared`, `snapshot.rs`, `Mutex protected sharded store`, `commands/streams.rs`, `Shard`, `strings.rs`, `Persist`, `spill.rs`, `lists.rs`, `PrefixRegistry`, `wal.rs`, `Codec`, `commands/mod.rs`, `commands/cluster.rs`, `Policy`, `ListWaiters`, `.evict_cycle`, `slot.rs`?**
  _High betweenness centrality (0.084) - this node is a cross-community bridge._
- **What connects `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE` to the rest of the system?**
  _192 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Execução de comandos Redis` be split into smaller, more focused modules?**
  _Cohesion score 0.08959311424100157 - nodes in this community are weakly interconnected._
- **Why does `Ctx` connect `Execução de comandos Redis` to `parse_i64`, `sets.rs`, `Shared`, `commands/streams.rs`, `strings.rs`, `lists.rs`, `zsets.rs`, `commands/acl.rs`, `src/lua.rs`, `commands/mod.rs`, `Db`, `commands/cluster.rs`, `Clock`, `Policy`?**
  _High betweenness centrality (0.066) - this node is a cross-community bridge._
- **Should `store/mod.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.10569105691056911 - nodes in this community are weakly interconnected._
- **Why does `CrabCache 0.3.0 CrabPack release` connect `CrabCache 0.3.0 CrabPack release` to `2026-12-03-hardening/REPORT.md`, `Arquitetura e evidências publicadas`, `CrabPack adaptativo: implementação e validação local`, `CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control`, `CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS`?**
  _High betweenness centrality (0.059) - this node is a cross-community bridge._
- **Should `compress.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.07057057057057058 - nodes in this community are weakly interconnected._