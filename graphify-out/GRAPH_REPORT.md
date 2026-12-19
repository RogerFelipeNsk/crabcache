# Graph Report - crabcache-agente  (2026-12-19)

## Corpus Check
- 384 files · ~775,419 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 168 file(s) not represented in the graph (top: .log 106, (none) 24, .stdout 24)

## Summary
- 4046 nodes · 10333 edges · 197 communities (170 shown, 27 thin omitted)
- Extraction: 96% EXTRACTED · 4% INFERRED · 0% AMBIGUOUS · INFERRED: 455 edges (avg confidence: 0.86)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `0727afb4`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- Args
- Rng
- compress.rs
- bench-prod-pains-wave2.py
- Shared
- Parser RESP e configuração
- Auditoria crítica de benchmarking — CrabCache vs Redis
- Arquitetura e evidências publicadas
- differential.rs
- lua_pattern.rs
- Testes de integração
- bench-lua.py
- Custos de leitura e memória
- lazyfree_unlink.rs
- src/lua.rs
- benchmark.py
- TimeoutState
- hardening_chaos.rs
- LuaEngine
- Serialização de respostas RESP
- prefix_engine.rs
- bench-prod-pains.py
- src/pubsub.rs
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
- crabcache
- commands/streams.rs
- Shard
- strings.rs
- bus.rs
- Persist
- crash_recovery.rs
- spill.rs
- lists.rs
- CrabCache v0.15.0 — Auditoria de segurança e defaults seguros
- context.Context
- wal.rs
- WalOp
- Codec
- commands/mod.rs
- Db
- tls_and_metrics.rs
- parse_i64
- dataset.rs
- Replication
- Object
- Client
- PrefixRegistry
- Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)
- StreamObj
- serve_replica_link
- cluster_chaos.py
- CrabCache v0.15.1 — WAL no Linux arm64 e persistência no Docker
- report.go
- AclRegistry
- sets.rs
- MatchState<'a>
- Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas
- app.js
- prefix_of
- ListWaiters
- runE3
- src/acl.rs
- bench-crabpack-v013.py
- crash_recovery.rs
- Dict
- zsets.rs
- DictRegistry
- dataset.go
- ClusterState
- object.rs
- config.rs
- .hash_mut
- metrics_http.rs
- soak.rs
- arc
- metrics.go
- 2026-12-03-hardening/REPORT.md
- json
- .zset
- scenarios.go
- tests/replication.rs
- persistence.rs
- KeySpec
- SnapKind
- persistence/mod.rs
- ChaosProxyManager
- Wal
- fuzz_api.rs
- tests/cluster.rs
- CmdMask
- relaxed
- Backlog
- lambda/main.go
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)
- Novidades por Bloco
- store/mod.rs
- Entry
- .evict_cycle
- json
- CompressionAlgo
- Body
- .hset
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)
- ObjAccess
- CrabPack adaptativo: implementação e validação local
- CRABPACK_V2.md
- Principais Novidades
- README.pt-BR.md
- snapshot.rs
- run_hardening.py
- Clock
- Branch de testes: perf/crabpack-latency
- CrabCache v0.4.0 — CrabPack adaptativo
- CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS
- tls.rs
- replication/mod.rs
- pathlib
- Comparação Antes vs Depois (`2026-12-03-prod-pains` vs `perf/bgsave-tail-latency-fix`)
- super
- AclUser
- CrabCache — Auditable Full Parity Validation Report (2026-12-03)
- AuthError
- PackStats
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)
- parse_restore_payload
- member_mem
- .offer_sample
- Benchmarks & Evidências Auditáveis
- CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)
- WriteGuard
- shard.rs
- PubSub
- destroy.sh
- run.sh
- up.sh
- run_scenario_2
- build.sh
- github.com/rogerfelipensk/crabcache-aws-lambda
- github.com/rogerfelipensk/crabcache-aws-sim
- gen-charts-v013.py
- CI compatibility and artifact validation
- Revisão independente de `main` (`99f499b`) — revalidação pós-T10/CI/BGSAVE/Wave 2
- Session
- net_chaos_proxy.py
- Packed
- .take_key
- slot.rs
- Any
- main
- .lock
- Mutex protected sharded store
- Backlog
- .try_from_config
- 2. Auditoria dos headlines do README (AWS E1–E8)
- ObjKind
- .try_new
- run_sandboxed
- Principais Novidades
- cluster/mod.rs
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção
- run_scenario_1
- MsgKind
- memory_os.rs
- RouteDecision
- .offer_sample
- lazyfree_rss.rs
- SwrState
- ScriptExecLock
- commands/lua.rs
- AclUser
- Novidades por Bloco
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)
- FailoverMode
- Contributing to CrabCache
- CrabCache — Validação T5 (`FLUSHALL ASYNC` / `FLUSHDB ASYNC` e `UNLINK` de String grande)
- CrabCache v0.4.0 — CrabPack adaptativo
- read_frames
- LinkState
- CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória (2026-12-03)
- sample_values

## God Nodes (most connected - your core abstractions)
1. `Ctx` - 242 edges
2. `Args` - 210 edges
3. `Shard` - 157 edges
4. `Db` - 118 edges
5. `Object` - 97 edges
6. `Shared` - 83 edges
7. `Persist` - 76 edges
8. `Codec` - 74 edges
9. `parse_i64()` - 61 edges
10. `ClusterState` - 59 edges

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
- 1-file cycle: `src/tls.rs -> src/tls.rs`
- 2-file cycle: `src/persistence/mod.rs -> src/persistence/wal.rs -> src/persistence/mod.rs`
- 2-file cycle: `src/commands/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs`
- 2-file cycle: `src/persistence/mod.rs -> src/replication/mod.rs -> src/persistence/mod.rs`
- 2-file cycle: `src/commands/cluster.rs -> src/commands/mod.rs -> src/commands/cluster.rs`
- 2-file cycle: `src/commands/mod.rs -> src/commands/replication.rs -> src/commands/mod.rs`
- 2-file cycle: `src/commands/mod.rs -> src/lua.rs -> src/commands/mod.rs`
- 2-file cycle: `src/cluster/mod.rs -> src/commands/mod.rs -> src/cluster/mod.rs`
- 2-file cycle: `src/commands/mod.rs -> src/commands/streams.rs -> src/commands/mod.rs`
- 2-file cycle: `src/store/mod.rs -> src/store/prefix.rs -> src/store/mod.rs`
- 2-file cycle: `src/store/mod.rs -> src/store/shard.rs -> src/store/mod.rs`
- 3-file cycle: `src/persistence/mod.rs -> src/replication/mod.rs -> src/persistence/wal.rs -> src/persistence/mod.rs`
- 3-file cycle: `src/persistence/mod.rs -> src/replication/mod.rs -> src/persistence/snapshot.rs -> src/persistence/mod.rs`
- 3-file cycle: `src/cluster/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs -> src/cluster/mod.rs`
- 3-file cycle: `src/commands/mod.rs -> src/persistence/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs`
- 3-file cycle: `src/cluster/mod.rs -> src/commands/mod.rs -> src/commands/cluster.rs -> src/cluster/mod.rs`
- 3-file cycle: `src/store/mod.rs -> src/store/shard.rs -> src/store/prefix.rs -> src/store/mod.rs`

## Hyperedges (group relationships)
- **Compact storage memory design** — docs_architecture_compact_entry, docs_architecture_chunked_entries, docs_architecture_mimalloc_purge [EXTRACTED 1.00]
- **Recorded evidence to verified published artifacts** — docs_benchmark_results_2026_10_09_readme_evidence, docs_benchmarks_audit, _github_workflows_ci_benchmark_consistency [EXTRACTED 1.00]
- **Complementary read cost and memory views** — docs_analises_leituras_crabpack_2026_10_11_comparacao_leituras_chart, docs_analises_leituras_crabpack_2026_10_11_memoria_apos_treino_chart, docs_analises_leituras_crabpack_2026_10_11_objeto_pronto_chart, docs_analises_leituras_crabpack_2026_10_11_relatorio_read_analysis [INFERRED 0.95]

## Communities (197 total, 27 thin omitted)

### Community 0 - "Args"
Cohesion: 0.06
Nodes (97): ALL_COMMANDS_MASK, CATEGORIES, category_bit_by_name(), category_commands(), acl(), deluser(), getuser(), setuser() (+89 more)

### Community 1 - "Rng"
Cohesion: 0.15
Nodes (4): Raw, TestServer, wait_for_packed(), crabpack_compresses_idle_values_transparently()

### Community 2 - "compress.rs"
Cohesion: 0.06
Nodes (30): atomic_saturating_sub_u64(), atomic_saturating_sub_usize(), CodecStats, compress_with(), compress_with_gain(), compressor(), configure_compressor(), DEFAULT_LATENCY_TARGET_US (+22 more)

### Community 3 - "bench-prod-pains-wave2.py"
Cohesion: 0.08
Nodes (34): build_report(), build_zipf_cdf(), encode_resp(), ensure_nofile(), fmt_rng(), free_port(), latency_stats(), main() (+26 more)

### Community 4 - "Shared"
Cohesion: 0.06
Nodes (28): Shared, accept_opt(), admit_conn(), bind_listener(), ClientSlot, compute_read_timeout(), dispatch_accept(), evict_task() (+20 more)

### Community 5 - "Parser RESP e configuração"
Cohesion: 0.12
Nodes (19): args_of(), err(), find_crlf(), hex(), inline_nul_bytes_do_not_loop_and_quoted_nul_is_preserved(), inline_scan_is_incremental(), is_space(), Limits (+11 more)

### Community 6 - "Auditoria crítica de benchmarking — CrabCache vs Redis"
Cohesion: 0.07
Nodes (27): 0. Veredito executivo, 1. O que o sistema é, como faz, por que faz, 3. Metodologia: o que o experimento *não* controla, 4. Head-to-head local e CrabPack CPU — o que o README já admite, 5. Dores reais de Redis em produção × cobertura atual, 6. O que o repo faz *bem* (não apagar na verificação), 8. Bateria mínima antes de republicar headlines, 9. Resumo para o segundo agente (uma página) (+19 more)

### Community 7 - "Arquitetura e evidências publicadas"
Cohesion: 0.11
Nodes (13): Test gated multiarchitecture Docker publishing, Version tag release pipeline, CrabCache request and storage architecture, Validated background dictionary training, Preserved 99 record benchmark evidence, Audit Rust Python and shell validation commands, October 9 reproducible performance audit, 300000 key synthetic JSON CrabPack results (+5 more)

### Community 8 - "differential.rs"
Cohesion: 0.15
Nodes (29): array_items(), reply_len(), commands_match_redis(), compare_state(), connect_pair(), connect_redis(), far_future_secs(), flush_variants_match() (+21 more)

### Community 9 - "lua_pattern.rs"
Cohesion: 0.13
Nodes (24): MAX_LUA_PATTERN_BYTES, append_checked(), append_gsub_string_repl(), append_gsub_value(), append_repl_result(), balanced_frontier_gmatch_and_gsub_variants(), classes_sets_quantifiers_captures_and_positions(), find_plain() (+16 more)

### Community 10 - "Testes de integração"
Cohesion: 0.05
Nodes (6): effective_somaxconn(), info_field(), info_text(), maxmemory_with_eviction_stays_under_limit(), multi_type_keyspace_flushall_and_maxmemory_eviction(), tcp_backlog_config_and_simultaneous_connection_burst()

### Community 11 - "bench-lua.py"
Cohesion: 0.15
Nodes (9): main(), Client, encode(), main(), read_resp(), run_evalsha_bench(), start_server(), summarize() (+1 more)

### Community 12 - "Custos de leitura e memória"
Cohesion: 0.09
Nodes (19): Synthetic Loopback Benchmark Scope, CrabPack Read Cost Comparison, CrabPack ligado e desligado, Latência de GET individual, GET sob carga concorrente, RAM por chave após treino, Metodologia e limites do benchmark, GET e objeto pronto em Python (+11 more)

### Community 13 - "lazyfree_unlink.rs"
Cohesion: 0.13
Nodes (14): acl_isolation_eval_ro_and_timeout_under_pool(), atomic_rate_limiter_via_script_load_and_evalsha(), concurrent_same_key_rmw_atomicity(), lua_memory_limit_string_cjson_bounds_and_eval_ro_policy(), lua_mutations_survive_wal_restart(), lua_rust_pattern_preemption_and_aux_memory_caps(), lua_sandbox_blocks_bytecode_escapes_and_cross_session_poisoning(), MultiThreadServer (+6 more)

### Community 14 - "src/lua.rs"
Cohesion: 0.09
Nodes (20): all_command_defs(), effective_aux_cap(), eval_ro_blocks_all_write_admin_dangerous_commands_from_acl(), format_script_error(), has_redis_error_prefix(), HOOK_INSTRUCTION_INTERVAL, KEY_LOCK_STRIPES, LuaInner (+12 more)

### Community 15 - "benchmark.py"
Cohesion: 0.12
Nodes (19): P27 — Harness local com falha explícita, load_dataset(), measure_memtier(), Bench, cpu_seconds(), main(), parse_memtier(), parse_redis_benchmark() (+11 more)

### Community 16 - "TimeoutState"
Cohesion: 0.19
Nodes (25): account_cjson_bytes(), build_bit_lib(), build_cjson_lib(), build_redis_lib(), check_lua_deadline(), cjson_null_value(), configure_sandbox(), dispatch_redis_call() (+17 more)

### Community 17 - "hardening_chaos.rs"
Cohesion: 0.15
Nodes (24): field_str(), field_u64(), find_same_shard_key(), flush_async_empties_at_once_and_frees_every_type_in_the_background(), flush_under_get_load(), flushall_async_during_bgsave_keeps_the_point_in_time_snapshot(), flushall_async_is_not_resurrected_by_wal_replay_or_by_an_older_snapshot(), FlushRun (+16 more)

### Community 18 - "LuaEngine"
Cohesion: 0.12
Nodes (12): EvalArgs, format_sha1(), is_disallowed_in_readonly(), is_forbidden_in_script(), LuaEngine, NEXT_ENGINE_ID, rejects_bytecode_and_oversized_scripts(), script_cache_enforces_count_and_byte_limits_until_flush() (+4 more)

### Community 19 - "Serialização de respostas RESP"
Cohesion: 0.14
Nodes (13): array(), bulk(), bulk_header(), bulk_int(), double(), error(), invalid_expire(), map() (+5 more)

### Community 20 - "prefix_engine.rs"
Cohesion: 0.07
Nodes (15): free_port(), http_get(), info_prefixes_and_prometheus_metrics(), info_used_memory(), MetricsServer, o1_prefix_del_latency_and_background_reclaim(), prefix_invalidation_persists_across_snapshot_v3_and_wal_restart(), TempDir (+7 more)

### Community 21 - "bench-prod-pains.py"
Cohesion: 0.10
Nodes (38): build_report(), build_t20_dataset(), calibrate_lua_iters(), cpu_seconds(), deterministic_rand_bytes(), dir_size_files(), encode_resp(), fmt_rng() (+30 more)

### Community 22 - "src/pubsub.rs"
Cohesion: 0.14
Nodes (13): ClientSubs, MAX_CHANNEL_NAME_LEN, MAX_GLOBAL_SUB_BYTES, MAX_GLOBAL_SUBS, MAX_SUBS_PER_CLIENT, PUBSUB_CHANNEL_CAP, PubSubInner, PubSubMsg (+5 more)

### Community 23 - "session_json"
Cohesion: 0.10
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
Cohesion: 0.09
Nodes (61): access(), BlockStreamMode, Read, ReadGroup, BlockStreamReq, missing_key_xgroup_err(), nogroup_err(), oom() (+53 more)

### Community 39 - "Shard"
Cohesion: 0.07
Nodes (5): DictRegistry, ShardPrefixEntry, Shard, SnapTrack, SwrMeta

### Community 40 - "strings.rs"
Cohesion: 0.10
Nodes (49): append(), capture(), commit(), CORRUPT, Deadline, At, deadline(), Past (+41 more)

### Community 41 - "bus.rs"
Cohesion: 0.08
Nodes (45): bind_bus_listener(), bind_tcp(), bus_hmac_accepts_valid_secret_and_rejects_unauth_or_tampered(), BusPacket, Fail, FailoverAuthAck, FailoverAuthReq, Gossip (+37 more)

### Community 43 - "crash_recovery.rs"
Cohesion: 0.19
Nodes (3): prefix_of(), Footprint, snap_image()

### Community 44 - "spill.rs"
Cohesion: 0.09
Nodes (23): cleanup_stale_files(), concurrent_writes_never_exceed_max_bytes_and_use_0600_perms(), CRC_LEN, enforces_min_size_and_max_bytes(), FLAG_PACKED, FRAGMENT_MIN_BYTES, HEADER_LEN, min_size_uses_logical_size_for_packed_entries() (+15 more)

### Community 45 - "lists.rs"
Cohesion: 0.16
Nodes (27): access(), blpop(), bpop_generic(), brpop(), lindex(), ListWaitGuard, llen(), lpop() (+19 more)

### Community 46 - "CrabCache v0.15.0 — Auditoria de segurança e defaults seguros"
Cohesion: 0.25
Nodes (8): 1. Segurança (`src/cluster/`, `src/acl*`, `src/lua*.rs`, `src/server.rs`, `src/persistence/`), 2. Cluster: gossip desatualizado não apaga mais slots (`src/cluster/mod.rs`, `src/cluster/bus.rs`), 3. Desempenho, CrabCache v0.15.0 — Auditoria de segurança e defaults seguros, Evidências, Guia de migração, Principais mudanças, Usar a imagem

### Community 47 - "context.Context"
Cohesion: 0.17
Nodes (30): KeysForUser(), FetchCacheInfo(), newLatencyHist(), NewOSMetricsClient(), ParseInfoText(), recordMicros(), summarizeHist(), cacheHost() (+22 more)

### Community 48 - "wal.rs"
Cohesion: 0.06
Nodes (40): decode_op(), decode_op_rejects_crafted_vec_counts_and_oversized_key(), encode_frame(), encode_op(), OP_DEL, OP_EXPIRE, OP_FLUSH, OP_HDEL (+32 more)

### Community 49 - "WalOp"
Cohesion: 0.07
Nodes (30): WalOp, Del, Expire, Flush, HashDel, HashSet, ListPop, ListPush (+22 more)

### Community 50 - "Codec"
Cohesion: 0.07
Nodes (5): Codec, compress_lz4_with_gain(), restore_dicts_rejects_oversized_max_id_and_corrupt_dict_atomically(), Sampler, ttl_and_pressure_controls_have_explicit_boundaries()

### Community 51 - "commands/mod.rs"
Cohesion: 0.15
Nodes (13): arity_ok(), check_acl(), command_spec(), discard(), exec_txn(), execute_inner(), is_write_command(), MAX_SCRIPT_LOCK_SLOTS (+5 more)

### Community 52 - "Db"
Cohesion: 0.13
Nodes (3): Db, MetricsSnapshot, PrefixSnapshot

### Community 53 - "tls_and_metrics.rs"
Cohesion: 0.14
Nodes (16): CertBundle, client_tls_config(), free_port(), generate_certs(), http_request(), make_ca(), make_leaf(), metrics_and_healthz_http_endpoints_work() (+8 more)

### Community 54 - "parse_i64"
Cohesion: 0.09
Nodes (37): key_slot(), asking(), BlockMigrateReq, cluster(), crc_payload(), dump(), DUMP_MAGIC, DUMP_VER (+29 more)

### Community 55 - "dataset.rs"
Cohesion: 0.20
Nodes (11): ADJ, api(), CATS, FIRST, LAST, main(), product(), Rng (+3 more)

### Community 56 - "Replication"
Cohesion: 0.07
Nodes (3): replica_supervisor(), ReplicaDropGuard, Replication

### Community 57 - "Object"
Cohesion: 0.09
Nodes (3): index_range(), list_elem_mem(), Object

### Community 58 - "Client"
Cohesion: 0.16
Nodes (15): check(), display_path(), main(), run(), check(), Client, dataset(), display_path() (+7 more)

### Community 59 - "PrefixRegistry"
Cohesion: 0.08
Nodes (7): EXPLICIT_CAP, explicit_prefix_table_rejects_other_bucket_and_overflow(), MAX_PREFIXES, OTHER_BUCKET, PrefixRegistry, PrefixState, sub_sat()

### Community 60 - "Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)"
Cohesion: 0.11
Nodes (18): 10. Limitações Declaradas, 11. Guia de Dimensionamento e Custo (Quando Usar Cache + Redis vs CrabCache), 1. Objetivo, 2. Decisão Arquitetural: EC2 Simulador vs AWS Lambda Real, 3. Arquitetura do Ambiente e Segurança/Custo, 4. Dataset e Modelo de Chaves, 5. Simulador de AWS Lambda em Go (`playground/aws_experiment/sim/`), 6. Matriz Completa de Experimentos (+10 more)

### Community 61 - "StreamObj"
Cohesion: 0.06
Nodes (32): clone_fields(), consumer_mem(), entry_mem(), group_mem(), GroupStartId, Id, Last, NoGroup (+24 more)

### Community 62 - "serve_replica_link"
Cohesion: 0.13
Nodes (13): connect_and_replicate(), encode_resp_cmd(), flush_timeout(), process_replica_acks(), read_exact_from_buf(), read_line_crlf(), replicate_over_stream(), ReplSub (+5 more)

### Community 63 - "cluster_chaos.py"
Cohesion: 0.12
Nodes (11): Conn, free_port(), main(), converged(), failed_over(), Node, parse_kv(), read_resp() (+3 more)

### Community 64 - "CrabCache v0.15.1 — WAL no Linux arm64 e persistência no Docker"
Cohesion: 0.25
Nodes (8): 1. O WAL não gravava nada no Linux arm64 (`src/persistence/mod.rs`), 2. Persistência com volume na imagem Docker (`Dockerfile`), 3. Mensagem de erro na inicialização (`src/main.rs`), CI, Correções, CrabCache v0.15.1 — WAL no Linux arm64 e persistência no Docker, Documentação, Usar a imagem

### Community 65 - "report.go"
Cohesion: 0.26
Nodes (22): bytesToMiB(), computeBand(), costPer1MOpsUSD(), DefaultUSPricing(), fmtBand(), renderE1(), renderE2(), renderE3() (+14 more)

### Community 66 - "AclRegistry"
Cohesion: 0.18
Nodes (4): AccessError, CommandDenied, KeyDenied, AclRegistry

### Community 67 - "sets.rs"
Cohesion: 0.16
Nodes (24): access(), oom(), sadd(), scard(), sdiff(), set_op(), SetOp, Diff (+16 more)

### Community 68 - "MatchState<'a>"
Cohesion: 0.23
Nodes (7): CaptureState, Len, Position, Unfinished, match_bracket_class(), match_class(), MatchState<'a>

### Community 69 - "Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas"
Cohesion: 0.09
Nodes (23): 1. Provisionando a Máquina: Premissas Básicas, 2. O Que Acontece Quando o CrabCache Inicializa (Boot), 3. Quando Uma Aplicação Conecta no CrabCache, 4. Escrevendo Dados (`SET`): Como o Dado é Salvo na RAM, 5. Lendo Dados (`GET` e `MGET`), 6. Removendo e Expirando Dados (`DEL`, `EXPIRE`, `TTL`), 7. Invalidando Dados em Massa (`PREFIX.DEL` vs `SCAN + UNLINK`), 8. Laboratório Prático (Teste Agora no Terminal) (+15 more)

### Community 70 - "app.js"
Cohesion: 0.27
Nodes (22): addLog(), backgroundExpireSweep(), bootServer(), cmdDel(), cmdGet(), cmdPrefixDel(), cmdSet(), cmdTtl() (+14 more)

### Community 71 - "prefix_of"
Cohesion: 0.17
Nodes (5): parse_algo_arg(), CompressionAlgo, Auto, Lz4, Zstd

### Community 73 - "runE3"
Cohesion: 0.13
Nodes (5): NewPGStore(), StartPGSampler(), pgCounters, PGSampler, PGStore

### Community 74 - "src/acl.rs"
Cohesion: 0.10
Nodes (26): ADMIN, command_cats_upper(), command_index_ci(), command_index_upper(), CONNECTION, DANGEROUS, DUMMY_PASSWORD_HASH, HASH (+18 more)

### Community 75 - "bench-crabpack-v013.py"
Cohesion: 0.16
Nodes (17): check_directory(), compute_aggregates(), config_flags(), fmt_mib(), fmt_pt(), generate_dataset(), large_api_value(), main() (+9 more)

### Community 76 - "crash_recovery.rs"
Cohesion: 0.15
Nodes (12): alloc_port_pair(), ChaosTcpProxy, ChildGuard, field_str(), field_u64(), hardening_chaos_condensed_cycle(), info_section(), phase_persistence_compaction_crash_loop() (+4 more)

### Community 78 - "zsets.rs"
Cohesion: 0.24
Nodes (20): access(), note_add(), note_rem(), oom(), range(), rank(), write_range(), write_score() (+12 more)

### Community 79 - "DictRegistry"
Cohesion: 0.21
Nodes (4): TrainOutcome, Accepted, Failed, Rejected

### Community 80 - "dataset.go"
Cohesion: 0.11
Nodes (13): TestHandleMissingEnvReturnsStructuredError(), NewRng(), NewZipfSampler(), PayloadForEntity(), UserMenuJSON(), UserPermJSON(), UserProfileJSON(), pickUserID() (+5 more)

### Community 81 - "ClusterState"
Cohesion: 0.08
Nodes (11): AuthRequest, ClusterInner, ClusterNode, ClusterState, count_fresh_fail_reports(), CronActions, enabled(), GossipVersion (+3 more)

### Community 82 - "object.rs"
Cohesion: 0.14
Nodes (13): FIELD_OVERHEAD, in_bound(), in_bound_max(), LIST_ELEM_OVERHEAD, MEMBER_OVERHEAD, OBJ_BASE, parse_bound(), parse_score() (+5 more)

### Community 83 - "config.rs"
Cohesion: 0.13
Nodes (9): Config, parse_bulk_limit_arg(), parse_mem_arg(), parse_pack_bytes(), parse_policy_arg(), ProtectedConfigs, Local, No (+1 more)

### Community 84 - ".hash_mut"
Cohesion: 0.18
Nodes (3): Field, FieldExpire, HashObj

### Community 85 - "metrics_http.rs"
Cohesion: 0.18
Nodes (10): concurrency_limit_returns_503_and_recovers_when_slots_free(), escape_prom_label(), handle_connection(), MAX_CONCURRENT_CONNS, MAX_REQ_BYTES, READ_TIMEOUT, render_prometheus(), serve() (+2 more)

### Community 86 - "soak.rs"
Cohesion: 0.20
Nodes (15): check_get(), client(), CLIENTS, concurrent_clients_keep_last_write_and_memory_accounting(), duration_ms(), field(), field_u64(), info_section() (+7 more)

### Community 87 - "arc"
Cohesion: 0.07
Nodes (12): assert_noperm(), bulk_text(), keys_scan_randomkey_filter_by_acl_key_pattern(), multi_tenant_acl_with_prefix_quota_isolation(), multi_tenant_acls_commands_keys_and_inspection(), encode_cmd(), parse_frame_items(), parse_int_reply() (+4 more)

### Community 88 - "metrics.go"
Cohesion: 0.17
Nodes (6): FetchPromMetrics(), StartResourceSampler(), OSMetricsClient, OSMetricsSnapshot, ResourceSample, ResourceSampler

### Community 89 - "2026-12-03-hardening/REPORT.md"
Cohesion: 0.09
Nodes (20): CrabCache Hardening & Chaos Report, RSS Summary (KiB), scenario_1 (peak: 55568 KiB), scenario_2 (peak: 27392 KiB), scenario_3 (peak: 38736 KiB), Scenario Results, CrabCache Hardening & Chaos Validation Report (2026-12-03), Invariant Verification Checklist (+12 more)

### Community 90 - "json"
Cohesion: 0.14
Nodes (21): verify_all_byte_by_byte(), build_mixed_dataset(), check(), display_path(), drifted_xml(), large_blob_json(), main(), measure_gets() (+13 more)

### Community 91 - ".zset"
Cohesion: 0.21
Nodes (4): canon(), OrderedF64, ZAddOpts, ZSetObj

### Community 92 - "scenarios.go"
Cohesion: 0.16
Nodes (14): runE8(), P18 — E8: P99 do cliente ≠ latência do cache; cold starts desiguais, E1Run, E2Run, E3Run, E4Run, E5Run, E6Run (+6 more)

### Community 93 - "tests/replication.rs"
Cohesion: 0.30
Nodes (11): continuous_streaming_concurrent_writes_and_wait(), DropProxy, field_str(), field_u64(), full_sync_forkless_crabpack_and_all_types_across_two_replicas(), info_repl(), partial_resync_resumes_from_circular_backlog_without_full_sync(), read_only_rejection_and_failover_with_replicaof_no_one() (+3 more)

### Community 94 - "persistence.rs"
Cohesion: 0.25
Nodes (23): appendonly_startup_fails_closed_when_wal_unopenable(), bgrewriteaof_shrinks_the_log_without_losing_the_latest_value(), bgsave_point_in_time_preserves_hash_and_zset_preimages(), bgsave_point_in_time_survives_concurrent_writers(), compression_flags(), config_set_appendonly_yes_fails_cleanly_when_wal_unopenable(), config_set_dir_and_dbfilename_respect_enable_protected_configs(), crabpack_snapshot_roundtrip_keeps_bytes_ttls_and_dicts() (+15 more)

### Community 95 - "KeySpec"
Cohesion: 0.13
Nodes (16): CmdDef, COMMANDS, def(), KeySpec, AllButLast, AllFrom1, Arg1, Arg2 (+8 more)

### Community 96 - "SnapKind"
Cohesion: 0.18
Nodes (9): ShardGarbage, snap_object(), SnapKind, Hash, List, Set, Stream, String (+1 more)

### Community 98 - "ChaosProxyManager"
Cohesion: 0.21
Nodes (3): ChaosProxyEngine, main(), _run_cli()

### Community 99 - "Wal"
Cohesion: 0.10
Nodes (18): compact_filters_epochs_off_writer_and_keeps_subsequent_frames(), find_pre_wal_files(), flush_writes(), pre_wal_path(), QueueState, replay(), replay_one(), Req (+10 more)

### Community 100 - "fuzz_api.rs"
Cohesion: 0.40
Nodes (3): load_snapshot(), push_frame(), replay_wal()

### Community 101 - "tests/cluster.rs"
Cohesion: 0.21
Nodes (13): cluster_bus_hmac_secret_isolates_nodes_and_meet_rejects_dns(), cluster_bus_port(), cluster_info(), cluster_myid(), ClusterRouter, field_str(), field_u64(), manual_and_automatic_failover_with_replica() (+5 more)

### Community 102 - "CmdMask"
Cohesion: 0.33
Nodes (4): build_all_mask(), category_mask(), CmdMask, .EMPTY

### Community 103 - "relaxed"
Cohesion: 0.14
Nodes (11): config(), del(), format_prefixes_section(), info(), INFO_MAX_PREFIXES, sanitize_prefix_name(), write_prefix_line(), match_class() (+3 more)

### Community 104 - "Backlog"
Cohesion: 0.22
Nodes (8): append_repl_msg(), ReplicaEntry, ReplicaState, Online, WaitSnap, ReplMsg, Disconnect, GetAck

### Community 105 - "lambda/main.go"
Cohesion: 0.27
Nodes (4): getClient(), handle(), Request, Response

### Community 106 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)"
Cohesion: 0.17
Nodes (11): E1 — Cache Quente (Conexões Persistentes), E2 — Connection Storm (Abertura Simultânea de Conexões), E3 — Cache Frio (Cold Start Global com PostgreSQL Real), E4 — Pico das 8h + Anti-Stampede (`SW.GET`/`SW.SET` vs TTL Padrão), E5 — Eficiência de Memória no Linux (Payload Bruto JSON), E6 — Persistência sob Carga (`BGSAVE` + Restart + Integridade), E7 — Consistência & Invalidação em Massa (`user_menu:*` sob Leitura Ativa), E8 — Validação Real em AWS Lambda (`provided.al2023`, ARM64) (+3 more)

### Community 107 - "Novidades por Bloco"
Cohesion: 0.16
Nodes (15): b2s(), ClusterClient, configure_node_acls_and_lua(), parse_info_kv(), run_scenario_1(), all_know_6(), all_replicas_up(), bg_worker() (+7 more)

### Community 108 - "store/mod.rs"
Cohesion: 0.10
Nodes (20): access_clock_memory_is_lazy_accounted_and_retained_when_disabled(), adaptive_pack_step_selects_zstd_lz4_and_plain(), concurrent_promotions_share_one_maxmemory_reservation(), dynamic_dict_retraining_migrates_entries_and_reclaims_retired_version(), expired_budget_and_oversized_values_do_no_compression(), memory_accounting_tracks_writes_and_flush(), metrics_snapshot_matches_individual_sweeps(), net_compression_savings_accounts_for_dicts_headers_and_metadata() (+12 more)

### Community 109 - "Entry"
Cohesion: 0.19
Nodes (4): CHUNK, Chunked<T>, drains_to_empty(), matches_vec_semantics()

### Community 111 - "json"
Cohesion: 0.07
Nodes (18): aggregate(), audit(), close(), open_dataset(), plot_pairs(), selected(), application_readback(), compression_ready() (+10 more)

### Community 113 - "Body"
Cohesion: 0.18
Nodes (7): Body, Hash, List, Set, Stream, ZSet, ListObj

### Community 114 - ".hset"
Cohesion: 0.20
Nodes (6): field_mem(), NumErr, Nan, NotInteger, Overflow, value_delta()

### Community 115 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)"
Cohesion: 0.08
Nodes (20): CrabCache 0.3.0 CrabPack release, 1. `UNLINK` lazy-free parcial (`src/commands/keys.rs`, `src/store/mod.rs`), 2. Cauda de `BGSAVE` + compactação de WAL (`src/persistence/`), 3. Cluster: `IMPORTING` + `ASKING` com `cluster_state=fail` (`src/cluster/mod.rs`), CrabCache v0.14.0 — `UNLINK` lazy-free parcial, cauda de WAL atenuada e `IMPORTING`+`ASKING`, Evidências e transparência, Principais Novidades, Usar a imagem (+12 more)

### Community 118 - "CrabPack adaptativo: implementação e validação local"
Cohesion: 0.22
Nodes (8): Controles, CrabPack adaptativo: implementação e validação local, Dataset do playground: 4.500 chaves, Evidências e reprodução, GET sob concorrência, Mudanças, Pacote de teste no Fly, Resultados locais

### Community 119 - "CRABPACK_V2.md"
Cohesion: 0.22
Nodes (8): 1. Architecture & Configuration, 2. Recorded Benchmark Results (`2026-10-19-crabpack-v2`), 3. Reproducing Validation & Benchmarks, CLI Flags & Environment Variables, CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control, New `INFO compression` Telemetry, Workload A: Mixed-Size & Entropy Dataset (1,800 keys, `1,573,226 B` raw payload, 3 repeats median), Workload B: Dynamic Dictionary Drift, Version Coexistence & Slot Reclamation (2,200 keys, 3 repeats median)

### Community 120 - "Principais Novidades"
Cohesion: 0.22
Nodes (8): CrabCache v0.8.0 — Persistência Forkless, HASH/ZSET, TLS/Prometheus, Prefix-Aware Engine, SWR e Tiered Storage, Diferenciais Nativos (Prefix-Aware Engine, SWR e Tiered Storage), Estruturas de Dados & Transações, Persistência Forkless + WAL, Principais Novidades, Segurança, Observabilidade e Proteção de Memória, Usar a imagem, Validação

### Community 121 - "README.pt-BR.md"
Cohesion: 0.08
Nodes (22): 1. Experimento Real na AWS — Graviton3 ARM64 + PostgreSQL 16 (`E1`–`E8`), 2. Head-to-Head Local vs Redis 8.10.2 (`v0.12.0` + `v0.13.0` Lua Pool), 3. Confiabilidade, Chaos Distribuído & Validação Formal, Ativando o CrabPack, Benchmarks & Evidências Auditáveis, Comandos Suportados, Como Funciona, Configuração (+14 more)

### Community 122 - "snapshot.rs"
Cohesion: 0.10
Nodes (36): create_exclusive_temp(), reject_symlink(), unique_tmp_path(), DisarmGuard, export_all_shards(), frame_with_crc(), header(), load_snapshot() (+28 more)

### Community 123 - "run_hardening.py"
Cohesion: 0.11
Nodes (18): alloc_free_port_pair(), assert_rss_bounded(), CrabNode, _crc16_ccitt(), find_tags_per_shard(), key_slot(), main(), make_session_json() (+10 more)

### Community 124 - "Clock"
Cohesion: 0.13
Nodes (15): apply_op(), move_key(), rename_in(), replay_access(), Clock, Policy, AllKeysLfu, AllKeysLru (+7 more)

### Community 125 - "Branch de testes: perf/crabpack-latency"
Cohesion: 0.25
Nodes (7): Branch de testes: perf/crabpack-latency, Comportamento implementado, Configuração para o playground, CPU, latência e memória do CrabPack, Evidência local, Resumo histórico de memória e leituras (`v0.3.0` — 09/10 e 11/10/2026), Verificação e reprodução

### Community 127 - "CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS"
Cohesion: 0.25
Nodes (7): 1. Listen Backlog Configurável (`--tcp-backlog`, padrão `4096`), 2. Compactação Automática do WAL após `SAVE` / `BGSAVE` (`--aof-compact-on-save`), 3. Atualizações de Segurança & Correções de CI, CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS, Principais Melhorias, Resumo do Experimento AWS (`E1`–`E8`, Graviton3 ARM64), Usar a imagem

### Community 128 - "tls.rs"
Cohesion: 0.14
Nodes (8): build_tls_acceptor(), build_tls_connector(), build_tls_connector_from_files(), DerReader, DerReader<'a>, extract_peer_cn(), load_certs(), load_key()

### Community 129 - "replication/mod.rs"
Cohesion: 0.10
Nodes (14): ACK_INTERVAL, FRAME_BATCH_LIMIT, INITIAL_BACKOFF, MAX_BACKOFF, MAX_CONCURRENT_FULL_SYNCS, OUT_FLUSH, REPL_CONNECT_TIMEOUT, REPL_ID_SEQ (+6 more)

### Community 130 - "pathlib"
Cohesion: 0.11
Nodes (3): BenchmarkValidation, ChartsV013Tests, load_module()

### Community 131 - "Comparação Antes vs Depois (`2026-12-03-prod-pains` vs `perf/bgsave-tail-latency-fix`)"
Cohesion: 0.12
Nodes (8): EXPIRE_BYTES, KEY_LEN_MASK, LEN_BYTES, LZ4_DICT_ID, MAX_KEY_LEN, PACKED_BYTES, PACKED_FLAG, TTL_FLAG

### Community 132 - "super"
Cohesion: 0.20
Nodes (10): Crc32c, crc32c(), known_vector_and_split_matches(), POLY, table_once(), put_bytes(), put_u32(), put_u64() (+2 more)

### Community 133 - "AclUser"
Cohesion: 0.29
Nodes (5): channel_acls_and_hashed_passwords_with_redacted_debug(), deleted_user_session_cannot_piggyback_on_fast_unrestricted(), every_dispatched_command_is_registered_and_unknown_fails_closed(), fast_path_toggles_cleanly(), format_commands_round_trips()

### Community 134 - "CrabCache — Auditable Full Parity Validation Report (2026-12-03)"
Cohesion: 0.22
Nodes (9): CrabCache — Auditable Full Parity Validation Report (2026-12-03), Environment & Binary, Honest Notes & Limitations, Stage 1 — Static Quality, Security & `unsafe` Inventory, Stage 2 — Full `--release` Test Suite + 100-Seed Differential vs Redis 8, Stage 3 — 6-Node Cluster Chaos Test (3 Primaries + 3 Replicas, `SIGKILL`), Stage 4 — Cross-Feature Security & Failover (ACL + Lua + WAL + CrabPack + Replication), Stage 5A — Head-to-Head Benchmark vs Redis 8.10.2 (3 Alternating Repeats, 50 Conns, 100B, 50k Keys) (+1 more)

### Community 135 - "AuthError"
Cohesion: 0.36
Nodes (5): AuthError, NoPasswordConfigured, WrongPass, secure_eq(), sha256_hex()

### Community 137 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)"
Cohesion: 0.33
Nodes (5): Estrutura, Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64), Pré-requisitos, Segurança e Custos, Uso

### Community 138 - "parse_restore_payload"
Cohesion: 0.19
Nodes (15): parse_restore_payload(), ParsedRestore, Hash, List, Set, Str, Stream, ZSet (+7 more)

### Community 139 - "member_mem"
Cohesion: 0.14
Nodes (6): Garbage, Entry, Object, Shard, lazy_free_drains_on_drop_and_keeps_entry_at_16_bytes(), LazyFree

### Community 140 - ".offer_sample"
Cohesion: 0.13
Nodes (15): adaptive_dictionary_optimizes_observed_total_not_only_ratio(), adaptive_selection_switches_between_zstd_lz4_and_plain(), cost_benefit_tracks_p95_p99_and_retires_unprofitable_dictionaries(), direct_decode_appends_binary_and_rolls_back_on_length_or_frame_errors(), drifted_sample_values(), dynamic_dictionary_retrains_on_drift_and_retains_old_version_until_unreferenced(), owned_packed_bytes_survive_overwrite_and_disabling_compression(), packed_decompress_rejects_oversized_original_len() (+7 more)

### Community 142 - "CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)"
Cohesion: 0.40
Nodes (4): CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício), Evidência e validação, Mudanças, Usar a imagem

### Community 143 - "WriteGuard"
Cohesion: 0.18
Nodes (10): Components, CrabCache Distributed Hardening & Chaos Suite, Optional Linux Kernel Network Chaos (`tc netem`), Running Locally (`--profile quick`), Running Long-Duration Soaks on Linux / AWS (`--profile soak`), Scenario 1 — Rolling Chaos in 6-Node Cluster (`3P + 3R`), Scenario 2 — Network Partition & Partial/Full Resync (Primary ↔ Replica via Proxy), Scenario 3 — Persistence + Compaction + Crash Loop (+2 more)

### Community 144 - "shard.rs"
Cohesion: 0.15
Nodes (19): Chunked, access_clocks_follow_swap_remove_and_clear_without_enlarging_entries(), access_or_identical_write_after_snapshot_prevents_packing(), candidate(), clock(), expiry_heap_is_compacted(), get(), insert_overwrite_remove_keep_index_consistent() (+11 more)

### Community 145 - "PubSub"
Cohesion: 0.15
Nodes (3): global_sub_bytes_cap_tracks_insert_and_unsubscribe_and_numpat_filtered(), PubSub, subscription_limits_reject_atomically_without_partial_state()

### Community 146 - "destroy.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, destroy.sh script

### Community 147 - "run.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, run.sh script

### Community 148 - "up.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, up.sh script

### Community 149 - "run_scenario_2"
Cohesion: 0.16
Nodes (6): configure_allocator(), GLOBAL, main(), MI_OPTION_PURGE_DELAY, shutdown_signal(), log_startup()

### Community 153 - "gen-charts-v013.py"
Cohesion: 0.37
Nodes (10): build_aws_highlights(), build_crabpack_memory(), build_crabpack_throughput_cpu(), build_head_to_head_ops(), _crabpack_index(), draw_legend(), hbar(), pt_dec() (+2 more)

### Community 154 - "CI compatibility and artifact validation"
Cohesion: 0.29
Nodes (6): CI compatibility and artifact validation, Mandatory Redis differential tests, Authenticated Docker and CrabPack smoke test, Rust 1.85 minimum supported version, Byte exact Redis compatibility validation, Preserved 96 record complementary read evidence

### Community 155 - "Revisão independente de `main` (`99f499b`) — revalidação pós-T10/CI/BGSAVE/Wave 2"
Cohesion: 0.05
Nodes (39): 1. `ARCHITECTURE.md` UNLINK — **CONFIRMA (fechado)**, 2. `VERIFICACAO.md` datado + delta — **CONFIRMA (fechado)**, 3. README prod-pains — **CONFIRMA (fechado)**, 4. Checks — **PARCIAL**, O que continua aberto (não era bloqueador de docs), Revisão independente de `main` (`89c2c87`) — bloqueadores de `ced8b05`, 1. T10 versionado — **CONFIRMA** (pedido do auditor), 2. CI `gen-charts-v013 --check` — **CONFIRMA** (+31 more)

### Community 156 - "Session"
Cohesion: 0.17
Nodes (7): execute(), execute_in_script(), run_queued(), Session, Txn, wal_write_error_fails_closed_for_write_commands_but_allows_reads(), watch()

### Community 157 - "net_chaos_proxy.py"
Cohesion: 0.13
Nodes (9): _abort_with_rst(), _ActiveConn, _close_graceful(), _parse_host_port(), _parse_route_spec(), _ProxyRoute, RouteConfig, RouteStats (+1 more)

### Community 158 - "Packed"
Cohesion: 0.29
Nodes (7): accessors_and_mutation(), dropping_mixed_entries_after_overwrite_frees_every_layout(), empty_and_large_keys_round_trip_binary_values(), memory_usage_counts_optional_fields_only_when_present(), Packed, packed_entries_keep_their_header_through_every_mutation(), plain_packed_and_ttl_transitions_survive_overwrite_and_drop()

### Community 159 - ".take_key"
Cohesion: 0.14
Nodes (4): Held, Obj, Str, SpillLoc

### Community 160 - "slot.rs"
Cohesion: 0.15
Nodes (8): bitmap_roundtrip_ranges(), bitmap_to_ranges(), BITMAP_WORDS, crc16(), CRC16_TAB, hash_tag(), ranges_to_bitmap(), SLOTS

### Community 161 - "Any"
Cohesion: 0.29
Nodes (4): encode_cmd(), read_resp(), RespClient, RespError

### Community 162 - "main"
Cohesion: 0.24
Nodes (7): main(), must(), parseIntList(), parseScenarioSet(), runReportCmd(), NewTargetController(), defaultDate()

### Community 163 - ".lock"
Cohesion: 0.23
Nodes (8): KeyLockGuard, Many, None, Pair, Single, KeyLockStripes, PaddedMutex, stripe_index()

### Community 164 - "Mutex protected sharded store"
Cohesion: 0.17
Nodes (8): CrabPack six metric read comparison chart, Twenty second post training RAM diagnostic, GET to usable Python object timing chart, October 11 complementary CrabPack read analysis, Sampled shard eviction and global evictor, Lazy and min heap active expiration, Mutex protected sharded store, Transparent decompression and write semantics

### Community 166 - "Backlog"
Cohesion: 0.16
Nodes (6): Backlog, PartialResync, replica_rejects_oversized_snapshot_and_oversized_wal_and_preserves_db_on_corrupt_snap(), Frame, slow_replica_disconnects_on_bounded_queue_overflow_and_write_timeout(), test_shared()

### Community 168 - "2. Auditoria dos headlines do README (AWS E1–E8)"
Cohesion: 0.22
Nodes (9): 2. Auditoria dos headlines do README (AWS E1–E8), P08 — Aritmética dos headlines vs `REPORT.md` (medianas), P09 — Cherry-pick E1 MGET: Redis ganha na mediana em 250/500/1000 workers, P10 — Cherry-pick E1 seq 500w: o mínimo do CrabCache é pior que Redis, P11 — Cherry-pick E3: 250w no README, 500w omitido (Redis ganha), P12 — E2 perdido e “corrigido” sem reexecução no REPORT publicado, P13 — E4 não compara o mesmo algoritmo, P15 — CrabPack no macOS: `used_memory` cai, RSS **sobe** (+1 more)

### Community 169 - "ObjKind"
Cohesion: 0.20
Nodes (9): held_obj_kind(), rename_across(), rename_same_shard(), ObjKind, Hash, List, Set, Stream (+1 more)

### Community 170 - ".try_new"
Cohesion: 0.25
Nodes (3): parse_replicaof(), generate_repl_id(), UpstreamState

### Community 171 - "run_sandboxed"
Cohesion: 0.40
Nodes (3): MemLimitLift, MemLimitLift<'a>, run_sandboxed()

### Community 172 - "Principais Novidades"
Cohesion: 0.14
Nodes (11): 1. Pool de VMs Lua por Thread + Striped Key Locks (`src/lua.rs`), 2. Suíte de Endurecimento Distribuído & Chaos + Fix de Quórum de Cluster, 3. Guia Interativo no GitHub Pages, CrabCache v0.13.0 — Lua Multi-Core (`3,3×` mais rápido), Suíte de Chaos Distribuído, Fix de Quórum de Cluster e Guia Interativo, Principais Novidades, Usar a imagem, 1. Static Checks & Full `--release` Test Suite (`tests-release.txt`), 2. Head-to-Head Lua Benchmarks vs Redis 8.10.2 (`benchmark-lua-vs-redis.json`) (+3 more)

### Community 173 - "cluster/mod.rs"
Cohesion: 0.09
Nodes (24): cluster_ip_validation_blocks_metadata_unspecified_link_local_and_respects_loopback(), direct_two_step_gossip_without_replsync_cannot_demote_and_epoch_jump_is_bounded(), dummy_gossip(), fail_notice_requires_valid_primary_reporter_and_quorum(), failover_votes_reject_slotless_voters_and_absurd_epochs(), GossipEntry, is_valid_cluster_ip(), MAX_CLUSTER_NODES (+16 more)

### Community 174 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção"
Cohesion: 0.29
Nodes (7): CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção, T03 — Isolamento de Lua Longo (`~50 ms` em `key:A` vs `GET` paralelo em `key:B` e `key:A`), T09 — Hotkey Nativo (`INCR hot:counter` 100% na mesma chave, 50 conns, `P=16`), T19 — Overhead de TLS (`rustls` nativo vs TCP; Redis OpenSSL TLS vs TCP, 20 conns, `P=16`), T20 — Payloads Não-JSON / Incompressíveis (`30.000` chaves ~1 KB: `rand:` + `gzip:` + `uuid_bin:`), T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`), T23 — Baseline Justo: CrabCache vs Redis Default vs Redis Tunado (`--io-threads 4 --io-threads-do-reads yes`)

### Community 175 - "run_scenario_1"
Cohesion: 0.17
Nodes (7): AppendFsync, Always, EverySec, No, ensure_secure_dir(), open_append_secure(), secure_append_open_takes_unaligned_writes_and_rejects_symlinks()

### Community 176 - "MsgKind"
Cohesion: 0.20
Nodes (10): MsgKind, Fail, FailoverAuthAck, FailoverAuthReq, Meet, MfAck, MfStart, Ping (+2 more)

### Community 177 - "memory_os.rs"
Cohesion: 0.48
Nodes (5): linux_statm_rss(), os_resident_size(), parse_status_vm_rss(), resident_size(), resident_size_matches_the_platform()

### Community 178 - "RouteDecision"
Cohesion: 0.33
Nodes (6): RouteDecision, CheckImporting, CheckMigrating, ClusterDown, Local, Moved

### Community 180 - "lazyfree_rss.rs"
Cohesion: 0.27
Nodes (8): BIN, flush_modes_zero_used_memory_at_once_and_report_rss(), KEYS, Proc, rss_mb(), run(), start(), used_memory()

### Community 182 - "SwrState"
Cohesion: 0.40
Nodes (4): SwrState, Fresh, Refresh, Stale

### Community 183 - "ScriptExecLock"
Cohesion: 0.25
Nodes (4): script_exec_lock_writer_excludes_readers_on_every_thread(), ScriptExecLock, ScriptLockSlot, ScriptWriteGuard

### Community 184 - "commands/lua.rs"
Cohesion: 0.33
Nodes (10): eval(), eval_impl(), eval_ro(), evalsha(), evalsha_impl(), evalsha_ro(), script(), STACK_EVAL_SLICE (+2 more)

### Community 186 - "Novidades por Bloco"
Cohesion: 0.25
Nodes (8): 1. Lists, Sets, Pub/Sub e `WATCH`/`UNWATCH`, 2. Lua 5.1 Sandboxed e Streams com Consumer Groups, 3. ACLs Multi-Usuário e Replicação 100% Forkless, 4. Cluster Mode — Sharding, Gossip, Migração Online e Failover Automático, CrabCache v0.12.0 — Paridade Completa: Lists, Sets, Pub/Sub, WATCH, Lua 5.1, Streams, ACLs, Replicação Forkless e Cluster Mode, Evidências da Validação Pesada, Novidades por Bloco, Usar a imagem

### Community 187 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)"
Cohesion: 0.25
Nodes (7): CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2), Parte A: `KEYS *` em `500.000` chaves (`100 B`), Parte B: `LRANGE biglist 0 -1` em `200.000` itens (`100 B`), T01 — Vizinho Barulhento (`KEYS *` em `500.000` chaves e `LRANGE biglist 0 -1` em `200.000` itens vs `GET` paralelo), T05 — Eviction Storm sob `maxmemory 64mb` (Working Set `~96 MiB` / `1,5×` RAM, Zipf `α=0.99`, `50` conns, `P=16`, `10s`), T13 — Pipeline Sem Leitura / Output Buffer & Recuperação após Disconnect (`200.000` `GET`s × `1 KiB`), T16 — `BLPOP` Fan-In (`2.000` Clientes Bloqueados + Rajada `2.000` `RPUSH`)

### Community 188 - "FailoverMode"
Cohesion: 0.40
Nodes (5): FailoverMode, Force, Graceful, Takeover, ManualFailover

### Community 190 - "Contributing to CrabCache"
Cohesion: 0.29
Nodes (7): Before opening a pull request, Benchmarks and performance claims, Contributing to CrabCache, Fuzzing, Getting started, License, Reporting security issues

### Community 191 - "CrabCache — Validação T5 (`FLUSHALL ASYNC` / `FLUSHDB ASYNC` e `UNLINK` de String grande)"
Cohesion: 0.33
Nodes (5): 1. Latência: 1M de chaves, `GET` concorrente em uma chave quente por shard, 2. RSS (binário real, 5 execuções por modo), 3. Correção e interação com WAL/snapshot, 4. Limitações, CrabCache — Validação T5 (`FLUSHALL ASYNC` / `FLUSHDB ASYNC` e `UNLINK` de String grande)

### Community 192 - "CrabCache v0.4.0 — CrabPack adaptativo"
Cohesion: 0.40
Nodes (4): CrabCache v0.4.0 — CrabPack adaptativo, Evidência e limites, Mudanças, Usar a imagem

### Community 193 - "read_frames"
Cohesion: 0.67
Nodes (4): read_frames(), ReadStop, Corrupt, TornTail

### Community 194 - "LinkState"
Cohesion: 0.67
Nodes (3): LinkState, Connected, Disconnected

### Community 202 - "CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória (2026-12-03)"
Cohesion: 0.25
Nodes (8): 1. Base Realista (`100.000` chaves/conjunto) — Latência Individual (`1` conexão) e Carga Concorrente (`48` conexões, `P=16`), 2. Memória, Taxa de Compressão e Telemetria CrabPack v2 (`100.000` chaves), 3. Base Pequena (`10.000` chaves de `session`) — Controle de Economia Líquida (CrabPack v2 vs v0.3.0), 4. Nota Transparente: `used_memory` vs `RSS` (macOS `MADV_FREE` vs Linux `MADV_DONTNEED`), Ambiente, Binários e Metodologia, CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória (2026-12-03), Datasets Determinísticos, Reprodução e Auditoria

### Community 203 - "sample_values"
Cohesion: 0.33
Nodes (4): Corrupt, decompressor(), lz4_decompress_rejects_implausible_original_len_without_allocating(), lz4_len_is_plausible()

## Knowledge Gaps
- **205 isolated node(s):** `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE`, `AWS_REGION`, `AWS_PROFILE` (+200 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 1128 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **27 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `Db` connect `Db` to `Args`, `Shared`, `parse_restore_payload`, `member_mem`, `Session`, `Mutex protected sharded store`, `.wal_handle`, `commands/streams.rs`, `.try_from_config`, `strings.rs`, `Shard`, `Persist`, `spill.rs`, `lists.rs`, `wal.rs`, `Codec`, `commands/mod.rs`, `parse_i64`, `PrefixRegistry`, `ListWaiters`, `persistence/mod.rs`, `Wal`, `fuzz_api.rs`, `store/mod.rs`, `.evict_cycle`, `BenchmarkValidation`, `snapshot.rs`, `Clock`?**
  _High betweenness centrality (0.122) - this node is a cross-community bridge._
- **What connects `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE` to the rest of the system?**
  _205 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Args` be split into smaller, more focused modules?**
  _Cohesion score 0.060805860805860805 - nodes in this community are weakly interconnected._
- **Why does `CrabCache request and storage architecture` connect `Arquitetura e evidências publicadas` to `README.pt-BR.md`, `Mutex protected sharded store`, `CRABPACK_V2.md`?**
  _High betweenness centrality (0.105) - this node is a cross-community bridge._
- **Should `compress.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.06201550387596899 - nodes in this community are weakly interconnected._
- **Why does `Auditoria crítica de benchmarking — CrabCache vs Redis` connect `Auditoria crítica de benchmarking — CrabCache vs Redis` to `2. Auditoria dos headlines do README (AWS E1–E8)`, `context.Context`?**
  _High betweenness centrality (0.086) - this node is a cross-community bridge._
- **Should `bench-prod-pains-wave2.py` be split into smaller, more focused modules?**
  _Cohesion score 0.08395989974937343 - nodes in this community are weakly interconnected._