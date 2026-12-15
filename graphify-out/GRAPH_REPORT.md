# Graph Report - crabcache  (2026-12-15)

## Corpus Check
- 374 files · ~755,274 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 151 file(s) not represented in the graph (top: .log 106, .stdout 24, (none) 7)

## Summary
- 3841 nodes · 9751 edges · 186 communities (161 shown, 25 thin omitted)
- Extraction: 95% EXTRACTED · 5% INFERRED · 0% AMBIGUOUS · INFERRED: 446 edges (avg confidence: 0.86)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `c4037fc2`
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
- tests/lua.rs
- Testes de integração
- bench-lua.py
- Custos de leitura e memória
- BenchmarkValidation
- src/lua.rs
- bench-crabpack-v013.py
- Lua
- lazyfree_unlink.rs
- LuaEngine
- Serialização de respostas RESP
- hashes.rs
- bench-prod-pains.py
- PubSub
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
- src/pubsub.rs
- spill.rs
- parse_i64
- Client
- context.Context
- wal.rs
- WalOp
- Codec
- commands/mod.rs
- Db
- tls_and_metrics.rs
- commands/cluster.rs
- dataset.rs
- Replication
- Object
- .replace_internal
- PrefixRegistry
- Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)
- stream.rs
- replication/mod.rs
- cluster_chaos.py
- Config
- report.go
- AclRegistry
- sets.rs
- StreamObj
- Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas
- app.js
- Raw
- StreamId
- PGStore
- src/acl.rs
- prefix_engine.rs
- hardening_chaos.rs
- Dict
- Ctx
- .new
- dataset.go
- ClusterState
- object.rs
- main.rs
- .hash_mut
- relaxed
- soak.rs
- instant
- metrics.go
- 2026-12-03-hardening/REPORT.md
- Chunked<T>
- .zset
- scenarios.go
- tests/replication.rs
- persistence.rs
- KeySpec
- Clock
- persistence/mod.rs
- net_chaos_proxy.py
- Wal
- main
- tests/cluster.rs
- CmdMask
- ListWaiters
- shard.rs
- lambda/main.go
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)
- swr_and_tiered.rs
- .new
- Entry
- .evict_cycle
- run_hardening.py
- member_mem
- Body
- .hset
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)
- AppendFsync
- .with_kind
- CrabPack adaptativo: implementação e validação local
- CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control
- Principais Novidades
- README.pt-BR.md
- snapshot.rs
- report-read-analysis.py
- Policy
- Branch de testes: perf/crabpack-latency
- Novidades por Bloco
- CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS
- .new
- ClusterInner
- CrabCache v0.14.0 — `UNLINK` lazy-free parcial, cauda de WAL atenuada e `IMPORTING`+`ASKING`
- CompressionAlgo
- super
- .set_user
- CrabCache — Auditable Full Parity Validation Report (2026-12-03)
- AuthError
- parse_restore_payload
- Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)
- Session
- LazyFree
- .offer_sample
- Server
- CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)
- 2. Auditoria dos headlines do README (AWS E1–E8)
- shard.rs
- commands/lua.rs
- destroy.sh
- run.sh
- up.sh
- config.rs
- build.sh
- github.com/rogerfelipensk/crabcache-aws-lambda
- github.com/rogerfelipensk/crabcache-aws-sim
- gen-charts-v013.py
- CI compatibility and artifact validation
- Revisão independente de `main` (`ced8b05`) — o que o auditor aceita
- pel_mem
- MsgKind
- json
- .take_key
- slot.rs
- NoGroup
- importing_without_asking_redirects_when_cluster_ok
- .lock
- .try_new
- Backlog
- RouteDecision
- .gossip_snapshot
- CrabCache v0.14.1 — `BGSAVE` só corta o ponto-no-tempo depois de armar o snapshot
- CrabCache — Artefato Oficial de Validação T10 (`UNLINK` Lazy-Free vs `DEL`)
- Comparação Antes vs Depois (`2026-12-03-prod-pains` vs `perf/bgsave-tail-latency-fix`)
- Benchmarks & Evidências Auditáveis
- Principais Novidades
- cluster/mod.rs
- CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção
- CrabPack: Compressão que Aprende com os Seus Dados
- LuaInner
- 2. Guided Deep-Audit Dimensions (Check Every Item in Code)
- Contributing to CrabCache
- AclUser
- CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória (2026-12-03)
- .with_value
- memory_os.rs
- dispatch_redis_call
- GroupStartId
- StreamSnap

## God Nodes (most connected - your core abstractions)
1. `Ctx` - 242 edges
2. `Args` - 207 edges
3. `Shard` - 154 edges
4. `Db` - 110 edges
5. `Object` - 97 edges
6. `Shared` - 79 edges
7. `Codec` - 74 edges
8. `Persist` - 69 edges
9. `parse_i64()` - 61 edges
10. `Replication` - 59 edges

## Surprising Connections (you probably didn't know these)
- `P21 — N=3 é insuficiente quando a amplitude é 7×` --references--> `SimConfig`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/scenarios.go
- `P13 — E4 não compara o mesmo algoritmo` --references--> `runE4()`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/scenarios.go
- `P17 — E7 compara O(1) de geração com SCAN+UNLINK O(N)` --references--> `runE7()`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/scenarios.go
- `P14 — E5 −90,3% é o melhor caso de JSON homogêneo; o próprio plano usa 2,5×` --references--> `UserMenuJSON()`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/dataset.go
- `P18 — E8: P99 do cliente ≠ latência do cache; cold starts desiguais` --references--> `runE8()`  [INFERRED]
  docs/analises/2026-12-03-auditoria-critica-benchmarks/RELATORIO.md → benchmarks/aws_experiment/sim/scenarios.go

## Import Cycles
- 1-file cycle: `src/commands/server.rs -> src/commands/server.rs`
- 1-file cycle: `src/server.rs -> src/server.rs`
- 1-file cycle: `src/store/compress.rs -> src/store/compress.rs`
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
- 4-file cycle: `src/cluster/mod.rs -> src/replication/mod.rs -> src/commands/mod.rs -> src/commands/cluster.rs -> src/cluster/mod.rs`

## Hyperedges (group relationships)
- **Compact storage memory design** — docs_architecture_compact_entry, docs_architecture_chunked_entries, docs_architecture_mimalloc_purge [EXTRACTED 1.00]
- **Recorded evidence to verified published artifacts** — docs_benchmark_results_2026_10_09_readme_evidence, docs_benchmarks_audit, _github_workflows_ci_benchmark_consistency [EXTRACTED 1.00]
- **Complementary read cost and memory views** — docs_analises_leituras_crabpack_2026_10_11_comparacao_leituras_chart, docs_analises_leituras_crabpack_2026_10_11_memoria_apos_treino_chart, docs_analises_leituras_crabpack_2026_10_11_objeto_pronto_chart, docs_analises_leituras_crabpack_2026_10_11_relatorio_read_analysis [INFERRED 0.95]

## Communities (186 total, 25 thin omitted)

### Community 0 - "Execução de comandos Redis"
Cohesion: 0.06
Nodes (55): ALL_COMMANDS_MASK, CATEGORIES, category_bit_by_name(), category_commands(), acl(), deluser(), getuser(), setuser() (+47 more)

### Community 1 - "serve_replica_link"
Cohesion: 0.18
Nodes (12): encode_resp_cmd(), flush_timeout(), read_exact_from_buf(), read_line_crlf(), replicate_over_stream(), ReplSub, send_ack(), serve_replica_link() (+4 more)

### Community 2 - "compress.rs"
Cohesion: 0.06
Nodes (30): atomic_saturating_sub_u64(), atomic_saturating_sub_usize(), CodecStats, compress_with(), compress_with_gain(), compressor(), configure_compressor(), DEFAULT_LATENCY_TARGET_US (+22 more)

### Community 3 - "bench-prod-pains-wave2.py"
Cohesion: 0.08
Nodes (34): build_report(), build_zipf_cdf(), encode_resp(), ensure_nofile(), fmt_rng(), free_port(), latency_stats(), main() (+26 more)

### Community 4 - "Shared"
Cohesion: 0.06
Nodes (22): admit_conn(), ClientSlot, compute_read_timeout(), dispatch_accept(), evict_task(), expire_task(), io_thread(), MAX_READ_RESERVE (+14 more)

### Community 5 - "Parser RESP e configuração"
Cohesion: 0.10
Nodes (21): args_of(), err(), find_crlf(), hex(), inline_nul_bytes_do_not_loop_and_quoted_nul_is_preserved(), inline_scan_is_incremental(), is_space(), Limits (+13 more)

### Community 6 - "Auditoria crítica de benchmarking — CrabCache vs Redis"
Cohesion: 0.07
Nodes (27): 0. Veredito executivo, 1. O que o sistema é, como faz, por que faz, 3. Metodologia: o que o experimento *não* controla, 4. Head-to-head local e CrabPack CPU — o que o README já admite, 5. Dores reais de Redis em produção × cobertura atual, 6. O que o repo faz *bem* (não apagar na verificação), 8. Bateria mínima antes de republicar headlines, 9. Resumo para o segundo agente (uma página) (+19 more)

### Community 7 - "Arquitetura e evidências publicadas"
Cohesion: 0.09
Nodes (18): Test gated multiarchitecture Docker publishing, Version tag release pipeline, CrabPack six metric read comparison chart, Twenty second post training RAM diagnostic, GET to usable Python object timing chart, October 11 complementary CrabPack read analysis, CrabCache request and storage architecture, Validated background dictionary training (+10 more)

### Community 8 - "differential.rs"
Cohesion: 0.13
Nodes (28): array_items(), reply_len(), commands_match_redis(), compare_state(), connect_pair(), connect_redis(), far_future_secs(), hash_pairs() (+20 more)

### Community 9 - "tests/lua.rs"
Cohesion: 0.13
Nodes (12): acl_isolation_eval_ro_and_timeout_under_pool(), atomic_rate_limiter_via_script_load_and_evalsha(), concurrent_same_key_rmw_atomicity(), lua_memory_limit_string_cjson_bounds_and_eval_ro_policy(), lua_mutations_survive_wal_restart(), lua_sandbox_blocks_bytecode_escapes_and_cross_session_poisoning(), MultiThreadServer, parallel_distinct_keys_and_concurrent_script_flush() (+4 more)

### Community 10 - "Testes de integração"
Cohesion: 0.05
Nodes (7): crabpack_compresses_idle_values_transparently(), effective_somaxconn(), info_field(), info_text(), maxmemory_with_eviction_stays_under_limit(), multi_type_keyspace_flushall_and_maxmemory_eviction(), tcp_backlog_config_and_simultaneous_connection_burst()

### Community 11 - "bench-lua.py"
Cohesion: 0.22
Nodes (7): Client, encode(), main(), read_resp(), run_evalsha_bench(), start_server(), summarize()

### Community 12 - "Custos de leitura e memória"
Cohesion: 0.09
Nodes (19): Synthetic Loopback Benchmark Scope, CrabPack Read Cost Comparison, CrabPack ligado e desligado, Latência de GET individual, GET sob carga concorrente, RAM por chave após treino, Metodologia e limites do benchmark, GET e objeto pronto em Python (+11 more)

### Community 14 - "src/lua.rs"
Cohesion: 0.09
Nodes (19): all_command_defs(), eval_ro_blocks_all_write_admin_dangerous_commands_from_acl(), format_script_error(), has_redis_error_prefix(), HOOK_INSTRUCTION_INTERVAL, KEY_LOCK_STRIPES, MAX_CACHED_SCRIPTS, MAX_CJSON_BYTES (+11 more)

### Community 15 - "bench-crabpack-v013.py"
Cohesion: 0.09
Nodes (32): P27 — Harness local com falha explícita, main(), check_directory(), compute_aggregates(), config_flags(), fmt_mib(), fmt_pt(), generate_dataset() (+24 more)

### Community 16 - "Lua"
Cohesion: 0.22
Nodes (17): account_cjson_bytes(), build_bit_lib(), build_cjson_lib(), build_redis_lib(), cjson_null_value(), configure_sandbox(), json_to_lua(), lua_to_json() (+9 more)

### Community 17 - "lazyfree_unlink.rs"
Cohesion: 0.15
Nodes (13): field_str(), field_u64(), find_same_shard_key(), info_section(), measure_hot_gets_during(), percentile_us(), populate_huge_hash(), populate_large_objects() (+5 more)

### Community 18 - "LuaEngine"
Cohesion: 0.15
Nodes (10): EvalArgs, format_sha1(), LuaEngine, rejects_bytecode_and_oversized_scripts(), run_sandboxed(), script_cache_enforces_count_and_byte_limits_until_flush(), ScriptCache, sha1_bytes() (+2 more)

### Community 19 - "Serialização de respostas RESP"
Cohesion: 0.14
Nodes (13): array(), bulk(), bulk_header(), bulk_int(), double(), error(), invalid_expire(), map() (+5 more)

### Community 20 - "hashes.rs"
Cohesion: 0.23
Nodes (22): access(), hdel(), hexists(), hexpire(), hget(), hgetall(), hincrby(), hkeys() (+14 more)

### Community 21 - "bench-prod-pains.py"
Cohesion: 0.10
Nodes (38): build_report(), build_t20_dataset(), calibrate_lua_iters(), cpu_seconds(), deterministic_rand_bytes(), dir_size_files(), encode_resp(), fmt_rng() (+30 more)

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
Cohesion: 0.09
Nodes (60): access(), BlockStreamMode, Read, ReadGroup, BlockStreamReq, missing_key_xgroup_err(), nogroup_err(), oom() (+52 more)

### Community 39 - "Shard"
Cohesion: 0.08
Nodes (4): DictRegistry, ShardPrefixEntry, Shard, SwrMeta

### Community 40 - "strings.rs"
Cohesion: 0.10
Nodes (49): append(), capture(), commit(), CORRUPT, Deadline, At, deadline(), Past (+41 more)

### Community 41 - "bus.rs"
Cohesion: 0.08
Nodes (42): bind_bus_listener(), bind_tcp(), bus_hmac_accepts_valid_secret_and_rejects_unauth_or_tampered(), BusPacket, Fail, FailoverAuthAck, FailoverAuthReq, Gossip (+34 more)

### Community 42 - "Persist"
Cohesion: 0.07
Nodes (3): parse_save(), Persist, unix_secs()

### Community 43 - "src/pubsub.rs"
Cohesion: 0.17
Nodes (12): ClientSubs, MAX_CHANNEL_NAME_LEN, MAX_GLOBAL_SUBS, MAX_SUBS_PER_CLIENT, PUBSUB_CHANNEL_CAP, PubSubInner, PubSubMsg, Message (+4 more)

### Community 44 - "spill.rs"
Cohesion: 0.09
Nodes (21): cleanup_stale_files(), concurrent_writes_never_exceed_max_bytes_and_use_0600_perms(), CRC_LEN, enforces_min_size_and_max_bytes(), FLAG_PACKED, FRAGMENT_MIN_BYTES, HEADER_LEN, read_exact_at() (+13 more)

### Community 45 - "parse_i64"
Cohesion: 0.10
Nodes (40): access(), blpop(), bpop_generic(), brpop(), lindex(), ListWaitGuard, llen(), lpop() (+32 more)

### Community 47 - "context.Context"
Cohesion: 0.17
Nodes (30): KeysForUser(), FetchCacheInfo(), newLatencyHist(), NewOSMetricsClient(), ParseInfoText(), recordMicros(), summarizeHist(), cacheHost() (+22 more)

### Community 48 - "wal.rs"
Cohesion: 0.05
Nodes (52): open_append_secure(), apply_op(), decode_op(), decode_op_rejects_crafted_vec_counts_and_oversized_key(), flush_writes(), move_key(), OP_DEL, OP_EXPIRE (+44 more)

### Community 49 - "WalOp"
Cohesion: 0.06
Nodes (32): encode_frame(), encode_op(), WalOp, Del, Expire, Flush, HashDel, HashSet (+24 more)

### Community 50 - "Codec"
Cohesion: 0.07
Nodes (4): Codec, compress_lz4_with_gain(), Sampler, ttl_and_pressure_controls_have_explicit_boundaries()

### Community 51 - "commands/mod.rs"
Cohesion: 0.15
Nodes (15): all_keys_exist(), arity_ok(), check_acl(), check_cluster_route(), command_spec(), discard(), execute(), is_write_command() (+7 more)

### Community 53 - "tls_and_metrics.rs"
Cohesion: 0.12
Nodes (15): CertBundle, client_tls_config(), free_port(), generate_certs(), http_request(), make_ca(), make_leaf(), metrics_and_healthz_http_endpoints_work() (+7 more)

### Community 54 - "commands/cluster.rs"
Cohesion: 0.14
Nodes (23): asking(), BlockMigrateReq, cluster(), crc_payload(), dump(), DUMP_MAGIC, DUMP_VER, encode_resp() (+15 more)

### Community 55 - "dataset.rs"
Cohesion: 0.20
Nodes (11): ADJ, api(), CATS, FIRST, LAST, main(), product(), Rng (+3 more)

### Community 56 - "Replication"
Cohesion: 0.06
Nodes (4): connect_and_replicate(), replica_supervisor(), ReplicaDropGuard, Replication

### Community 57 - "Object"
Cohesion: 0.09
Nodes (3): index_range(), list_elem_mem(), Object

### Community 59 - "PrefixRegistry"
Cohesion: 0.09
Nodes (7): EXPLICIT_CAP, explicit_prefix_table_rejects_other_bucket_and_overflow(), MAX_PREFIXES, OTHER_BUCKET, PrefixRegistry, PrefixState, sub_sat()

### Community 60 - "Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)"
Cohesion: 0.11
Nodes (18): 10. Limitações Declaradas, 11. Guia de Dimensionamento e Custo (Quando Usar Cache + Redis vs CrabCache), 1. Objetivo, 2. Decisão Arquitetural: EC2 Simulador vs AWS Lambda Real, 3. Arquitetura do Ambiente e Segurança/Custo, 4. Dataset e Modelo de Chaves, 5. Simulador de AWS Lambda em Go (`playground/aws_experiment/sim/`), 6. Matriz Completa de Experimentos (+10 more)

### Community 61 - "stream.rs"
Cohesion: 0.16
Nodes (12): parse_u64_strict(), parse_xadd_id(), STREAM_CONSUMER_OVERHEAD, STREAM_ENTRY_OVERHEAD, STREAM_FIELD_OVERHEAD, STREAM_GROUP_OVERHEAD, STREAM_PEL_OVERHEAD, StreamGroupInfo (+4 more)

### Community 62 - "replication/mod.rs"
Cohesion: 0.07
Nodes (23): ACK_INTERVAL, append_repl_msg(), FRAME_BATCH_LIMIT, INITIAL_BACKOFF, MAX_BACKOFF, MAX_CONCURRENT_FULL_SYNCS, OUT_FLUSH, REPL_CONNECT_TIMEOUT (+15 more)

### Community 63 - "cluster_chaos.py"
Cohesion: 0.06
Nodes (22): aggregate(), audit(), close(), open_dataset(), plot_pairs(), selected(), Conn, encode() (+14 more)

### Community 64 - "Config"
Cohesion: 0.19
Nodes (6): Config, build_tls_acceptor(), build_tls_connector(), build_tls_connector_from_files(), load_certs(), load_key()

### Community 65 - "report.go"
Cohesion: 0.26
Nodes (22): bytesToMiB(), computeBand(), costPer1MOpsUSD(), DefaultUSPricing(), fmtBand(), renderE1(), renderE2(), renderE3() (+14 more)

### Community 66 - "AclRegistry"
Cohesion: 0.15
Nodes (4): AccessError, CommandDenied, KeyDenied, AclRegistry

### Community 67 - "sets.rs"
Cohesion: 0.16
Nodes (24): access(), oom(), sadd(), scard(), sdiff(), set_op(), SetOp, Diff (+16 more)

### Community 69 - "Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas"
Cohesion: 0.09
Nodes (23): 1. Provisionando a Máquina: Premissas Básicas, 2. O Que Acontece Quando o CrabCache Inicializa (Boot), 3. Quando Uma Aplicação Conecta no CrabCache, 4. Escrevendo Dados (`SET`): Como o Dado é Salvo na RAM, 5. Lendo Dados (`GET` e `MGET`), 6. Removendo e Expirando Dados (`DEL`, `EXPIRE`, `TTL`), 7. Invalidando Dados em Massa (`PREFIX.DEL` vs `SCAN + UNLINK`), 8. Laboratório Prático (Teste Agora no Terminal) (+15 more)

### Community 70 - "app.js"
Cohesion: 0.27
Nodes (22): addLog(), backgroundExpireSweep(), bootServer(), cmdDel(), cmdGet(), cmdPrefixDel(), cmdSet(), cmdTtl() (+14 more)

### Community 72 - "StreamId"
Cohesion: 0.24
Nodes (4): clone_fields(), PendingDetail, StreamInfo, XClaimResult

### Community 73 - "PGStore"
Cohesion: 0.13
Nodes (5): NewPGStore(), StartPGSampler(), pgCounters, PGSampler, PGStore

### Community 74 - "src/acl.rs"
Cohesion: 0.10
Nodes (26): ADMIN, command_cats_upper(), command_index_ci(), command_index_upper(), CONNECTION, DANGEROUS, DUMMY_PASSWORD_HASH, HASH (+18 more)

### Community 75 - "prefix_engine.rs"
Cohesion: 0.12
Nodes (8): free_port(), http_get(), info_prefixes_and_prometheus_metrics(), info_used_memory(), MetricsServer, o1_prefix_del_latency_and_background_reclaim(), prefix_invalidation_persists_across_snapshot_v3_and_wal_restart(), TempDir

### Community 76 - "hardening_chaos.rs"
Cohesion: 0.19
Nodes (12): alloc_port_pair(), ChaosTcpProxy, ChildGuard, field_str(), field_u64(), hardening_chaos_condensed_cycle(), info_section(), phase_persistence_compaction_crash_loop() (+4 more)

### Community 77 - "Dict"
Cohesion: 0.12
Nodes (5): Dict, TrainOutcome, Accepted, Failed, Rejected

### Community 78 - "Ctx"
Cohesion: 0.11
Nodes (50): count_existing(), dbsize(), del(), delete_keys(), exists(), expire(), expire_generic(), expire_of() (+42 more)

### Community 79 - ".new"
Cohesion: 0.14
Nodes (15): adaptive_dictionary_optimizes_observed_total_not_only_ratio(), cost_benefit_tracks_p95_p99_and_retires_unprofitable_dictionaries(), direct_decode_appends_binary_and_rolls_back_on_length_or_frame_errors(), drifted_sample_values(), dynamic_dictionary_retrains_on_drift_and_retains_old_version_until_unreferenced(), owned_packed_bytes_survive_overwrite_and_disabling_compression(), packed_decompress_rejects_oversized_original_len(), prepared_memory_cannot_be_amortized_by_a_tiny_population() (+7 more)

### Community 80 - "dataset.go"
Cohesion: 0.11
Nodes (13): TestHandleMissingEnvReturnsStructuredError(), NewRng(), NewZipfSampler(), PayloadForEntity(), UserMenuJSON(), UserPermJSON(), UserProfileJSON(), pickUserID() (+5 more)

### Community 81 - "ClusterState"
Cohesion: 0.14
Nodes (4): ClusterState, count_fresh_fail_reports(), now_unix_ms(), Shared

### Community 82 - "object.rs"
Cohesion: 0.13
Nodes (13): FIELD_OVERHEAD, in_bound(), in_bound_max(), LIST_ELEM_OVERHEAD, MEMBER_OVERHEAD, OBJ_BASE, parse_bound(), parse_score() (+5 more)

### Community 83 - "main.rs"
Cohesion: 0.18
Nodes (5): configure_allocator(), GLOBAL, main(), MI_OPTION_PURGE_DELAY, shutdown_signal()

### Community 84 - ".hash_mut"
Cohesion: 0.18
Nodes (3): Field, FieldExpire, HashObj

### Community 85 - "relaxed"
Cohesion: 0.20
Nodes (10): concurrency_limit_returns_503_and_recovers_when_slots_free(), escape_prom_label(), handle_connection(), MAX_CONCURRENT_CONNS, MAX_REQ_BYTES, READ_TIMEOUT, render_prometheus(), serve() (+2 more)

### Community 86 - "soak.rs"
Cohesion: 0.22
Nodes (15): check_get(), client(), CLIENTS, concurrent_clients_keep_last_write_and_memory_accounting(), duration_ms(), field(), field_u64(), info_section() (+7 more)

### Community 87 - "instant"
Cohesion: 0.08
Nodes (11): assert_noperm(), bulk_text(), multi_tenant_acl_with_prefix_quota_isolation(), multi_tenant_acls_commands_keys_and_inspection(), encode_cmd(), parse_frame_items(), parse_int_reply(), pubsub_multi_client_channels_patterns_and_introspection() (+3 more)

### Community 88 - "metrics.go"
Cohesion: 0.17
Nodes (6): FetchPromMetrics(), StartResourceSampler(), OSMetricsClient, OSMetricsSnapshot, ResourceSample, ResourceSampler

### Community 89 - "2026-12-03-hardening/REPORT.md"
Cohesion: 0.09
Nodes (20): CrabCache Hardening & Chaos Report, RSS Summary (KiB), scenario_1 (peak: 55568 KiB), scenario_2 (peak: 27392 KiB), scenario_3 (peak: 38736 KiB), Scenario Results, CrabCache Hardening & Chaos Validation Report (2026-12-03), Invariant Verification Checklist (+12 more)

### Community 90 - "Chunked<T>"
Cohesion: 0.19
Nodes (4): CHUNK, Chunked<T>, drains_to_empty(), matches_vec_semantics()

### Community 91 - ".zset"
Cohesion: 0.21
Nodes (4): canon(), OrderedF64, ZAddOpts, ZSetObj

### Community 92 - "scenarios.go"
Cohesion: 0.16
Nodes (14): runE8(), P18 — E8: P99 do cliente ≠ latência do cache; cold starts desiguais, E1Run, E2Run, E3Run, E4Run, E5Run, E6Run (+6 more)

### Community 93 - "tests/replication.rs"
Cohesion: 0.33
Nodes (11): continuous_streaming_concurrent_writes_and_wait(), DropProxy, field_str(), field_u64(), full_sync_forkless_crabpack_and_all_types_across_two_replicas(), info_repl(), partial_resync_resumes_from_circular_backlog_without_full_sync(), read_only_rejection_and_failover_with_replicaof_no_one() (+3 more)

### Community 94 - "persistence.rs"
Cohesion: 0.28
Nodes (21): bgrewriteaof_shrinks_the_log_without_losing_the_latest_value(), bgsave_point_in_time_preserves_hash_and_zset_preimages(), bgsave_point_in_time_survives_concurrent_writers(), compression_flags(), config_set_appendonly_yes_fails_cleanly_when_wal_unopenable(), config_set_dir_and_dbfilename_respect_enable_protected_configs(), crabpack_snapshot_roundtrip_keeps_bytes_ttls_and_dicts(), drifted_xml() (+13 more)

### Community 95 - "KeySpec"
Cohesion: 0.13
Nodes (16): CmdDef, COMMANDS, def(), KeySpec, AllButLast, AllFrom1, Arg1, Arg2 (+8 more)

### Community 96 - "Clock"
Cohesion: 0.22
Nodes (8): Clock, candidate(), lfu_counter_grows_logarithmically_and_decays(), lfu_decayed(), lfu_incr(), lfu_minutes(), PackCandidate, Policy

### Community 98 - "net_chaos_proxy.py"
Cohesion: 0.06
Nodes (22): Components, CrabCache Distributed Hardening & Chaos Suite, Optional Linux Kernel Network Chaos (`tc netem`), Running Locally (`--profile quick`), Running Long-Duration Soaks on Linux / AWS (`--profile soak`), Scenario 1 — Rolling Chaos in 6-Node Cluster (`3P + 3R`), Scenario 2 — Network Partition & Partial/Full Resync (Primary ↔ Replica via Proxy), Scenario 3 — Persistence + Compaction + Crash Loop (+14 more)

### Community 99 - "Wal"
Cohesion: 0.12
Nodes (16): create_exclusive_temp(), ensure_secure_dir(), compact_filters_epochs_off_writer_and_keeps_subsequent_frames(), compact_pre_file(), find_pre_wal_files(), read_frames(), ReadStop, Corrupt (+8 more)

### Community 100 - "main"
Cohesion: 0.24
Nodes (7): main(), must(), parseIntList(), parseScenarioSet(), runReportCmd(), NewTargetController(), defaultDate()

### Community 101 - "tests/cluster.rs"
Cohesion: 0.17
Nodes (14): cluster_bus_hmac_secret_isolates_nodes_and_meet_rejects_dns(), cluster_bus_port(), cluster_info(), cluster_myid(), ClusterRouter, field_str(), field_u64(), manual_and_automatic_failover_with_replica() (+6 more)

### Community 102 - "CmdMask"
Cohesion: 0.33
Nodes (4): build_all_mask(), category_mask(), CmdMask, .EMPTY

### Community 104 - "shard.rs"
Cohesion: 0.10
Nodes (19): Chunked, LFU_DECAY_MINUTES, LFU_INIT_VAL, LFU_LOG_FACTOR, snap_image(), snap_object(), SnapEntry, SnapKind (+11 more)

### Community 105 - "lambda/main.go"
Cohesion: 0.27
Nodes (4): getClient(), handle(), Request, Response

### Community 106 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)"
Cohesion: 0.17
Nodes (11): E1 — Cache Quente (Conexões Persistentes), E2 — Connection Storm (Abertura Simultânea de Conexões), E3 — Cache Frio (Cold Start Global com PostgreSQL Real), E4 — Pico das 8h + Anti-Stampede (`SW.GET`/`SW.SET` vs TTL Padrão), E5 — Eficiência de Memória no Linux (Payload Bruto JSON), E6 — Persistência sob Carga (`BGSAVE` + Restart + Integridade), E7 — Consistência & Invalidação em Massa (`user_menu:*` sob Leitura Ativa), E8 — Validação Real em AWS Lambda (`provided.al2023`, ARM64) (+3 more)

### Community 107 - "swr_and_tiered.rs"
Cohesion: 0.18
Nodes (7): free_port(), http_get(), info_field_u64(), swr_persists_through_wal_restart(), TempDir, tiered_storage_ram_crabpack_nvme_and_cleanup(), TieredServer

### Community 108 - ".new"
Cohesion: 0.10
Nodes (11): adaptive_pack_step_selects_zstd_lz4_and_plain(), dynamic_dict_retraining_migrates_entries_and_reclaims_retired_version(), expired_budget_and_oversized_values_do_no_compression(), net_compression_savings_accounts_for_dicts_headers_and_metadata(), PackBudget, PackCursor, packing_respects_byte_budget_and_resumes_without_losing_candidates(), PackWork (+3 more)

### Community 109 - "Entry"
Cohesion: 0.09
Nodes (19): Sampled shard eviction and global evictor, Lazy and min heap active expiration, Mutex protected sharded store, accessors_and_mutation(), dropping_mixed_entries_after_overwrite_frees_every_layout(), empty_and_large_keys_round_trip_binary_values(), Entry, EXPIRE_BYTES (+11 more)

### Community 111 - "run_hardening.py"
Cohesion: 0.04
Nodes (41): main(), alloc_free_port_pair(), assert_rss_bounded(), b2s(), ClusterClient, configure_node_acls_and_lua(), CrabNode, _crc16_ccitt() (+33 more)

### Community 113 - "Body"
Cohesion: 0.15
Nodes (8): Body, Hash, List, Set, Stream, ZSet, ListObj, SetObj

### Community 114 - ".hset"
Cohesion: 0.20
Nodes (6): field_mem(), NumErr, Nan, NotInteger, Overflow, value_delta()

### Community 115 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2)"
Cohesion: 0.29
Nodes (7): CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção (Onda 2), Parte A: `KEYS *` em `500.000` chaves (`100 B`), Parte B: `LRANGE biglist 0 -1` em `200.000` itens (`100 B`), T01 — Vizinho Barulhento (`KEYS *` em `500.000` chaves e `LRANGE biglist 0 -1` em `200.000` itens vs `GET` paralelo), T05 — Eviction Storm sob `maxmemory 64mb` (Working Set `~96 MiB` / `1,5×` RAM, Zipf `α=0.99`, `50` conns, `P=16`, `10s`), T13 — Pipeline Sem Leitura / Output Buffer & Recuperação após Disconnect (`200.000` `GET`s × `1 KiB`), T16 — `BLPOP` Fan-In (`2.000` Clientes Bloqueados + Rajada `2.000` `RPUSH`)

### Community 116 - "AppendFsync"
Cohesion: 0.25
Nodes (4): AppendFsync, Always, EverySec, No

### Community 117 - ".with_kind"
Cohesion: 0.19
Nodes (8): ObjKind, Hash, List, Set, Stream, ZSet, ObjAccess, TypeMismatch

### Community 118 - "CrabPack adaptativo: implementação e validação local"
Cohesion: 0.22
Nodes (8): Controles, CrabPack adaptativo: implementação e validação local, Dataset do playground: 4.500 chaves, Evidências e reprodução, GET sob concorrência, Mudanças, Pacote de teste no Fly, Resultados locais

### Community 119 - "CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control"
Cohesion: 0.22
Nodes (8): 1. Architecture & Configuration, 2. Recorded Benchmark Results (`2026-10-19-crabpack-v2`), 3. Reproducing Validation & Benchmarks, CLI Flags & Environment Variables, CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control, New `INFO compression` Telemetry, Workload A: Mixed-Size & Entropy Dataset (1,800 keys, `1,573,226 B` raw payload, 3 repeats median), Workload B: Dynamic Dictionary Drift, Version Coexistence & Slot Reclamation (2,200 keys, 3 repeats median)

### Community 120 - "Principais Novidades"
Cohesion: 0.22
Nodes (8): CrabCache v0.8.0 — Persistência Forkless, HASH/ZSET, TLS/Prometheus, Prefix-Aware Engine, SWR e Tiered Storage, Diferenciais Nativos (Prefix-Aware Engine, SWR e Tiered Storage), Estruturas de Dados & Transações, Persistência Forkless + WAL, Principais Novidades, Segurança, Observabilidade e Proteção de Memória, Usar a imagem, Validação

### Community 121 - "README.pt-BR.md"
Cohesion: 0.09
Nodes (21): CrabCache 0.3.0 CrabPack release, CrabCache v0.4.0 — CrabPack adaptativo, Evidência e limites, Mudanças, Usar a imagem, 1. Static Checks & Full `--release` Test Suite (`tests-release.txt`), 2. Head-to-Head Lua Benchmarks vs Redis 8.10.2 (`benchmark-lua-vs-redis.json`), 3. Concurrency, Atomicity, Isolation & Memory Stress (`lua-stress.json`) (+13 more)

### Community 122 - "snapshot.rs"
Cohesion: 0.11
Nodes (32): bounded_vec(), reject_symlink(), unique_tmp_path(), DisarmGuard, export_all_shards(), frame_with_crc(), header(), load_snapshot() (+24 more)

### Community 123 - "report-read-analysis.py"
Cohesion: 0.23
Nodes (7): Analysis, blocks(), chart(), close(), main(), pair(), pt()

### Community 124 - "Policy"
Cohesion: 0.14
Nodes (7): Padded, Policy, AllKeysLfu, AllKeysLru, AllKeysRandom, NoEviction, PrefixSnapshot

### Community 125 - "Branch de testes: perf/crabpack-latency"
Cohesion: 0.25
Nodes (7): Branch de testes: perf/crabpack-latency, Comportamento implementado, Configuração para o playground, CPU, latência e memória do CrabPack, Evidência local, Resumo histórico de memória e leituras (`v0.3.0` — 09/10 e 11/10/2026), Verificação e reprodução

### Community 126 - "Novidades por Bloco"
Cohesion: 0.25
Nodes (8): 1. Lists, Sets, Pub/Sub e `WATCH`/`UNWATCH`, 2. Lua 5.1 Sandboxed e Streams com Consumer Groups, 3. ACLs Multi-Usuário e Replicação 100% Forkless, 4. Cluster Mode — Sharding, Gossip, Migração Online e Failover Automático, CrabCache v0.12.0 — Paridade Completa: Lists, Sets, Pub/Sub, WATCH, Lua 5.1, Streams, ACLs, Replicação Forkless e Cluster Mode, Evidências da Validação Pesada, Novidades por Bloco, Usar a imagem

### Community 127 - "CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS"
Cohesion: 0.25
Nodes (7): 1. Listen Backlog Configurável (`--tcp-backlog`, padrão `4096`), 2. Compactação Automática do WAL após `SAVE` / `BGSAVE` (`--aof-compact-on-save`), 3. Atualizações de Segurança & Correções de CI, CrabCache v0.8.1 — Backlog Configurável, Compactação Automática de WAL e Hardening Pós-Experimento AWS, Principais Melhorias, Resumo do Experimento AWS (`E1`–`E8`, Graviton3 ARM64), Usar a imagem

### Community 128 - ".new"
Cohesion: 0.29
Nodes (9): access_clock_memory_is_lazy_accounted_and_retained_when_disabled(), concurrent_promotions_share_one_maxmemory_reservation(), memory_accounting_tracks_writes_and_flush(), noeviction_rejects_writes_over_limit(), packed(), promoted_resident_accounting_follows_expire_and_persist(), promotion_budget_reserves_space_for_a_future_ttl(), promotion_cannot_evict_or_exceed_maxmemory_or_resident_budget() (+1 more)

### Community 129 - "ClusterInner"
Cohesion: 0.20
Nodes (6): ClusterInner, ClusterNode, LinkState, Connected, Disconnected, PendingMeet

### Community 130 - "CrabCache v0.14.0 — `UNLINK` lazy-free parcial, cauda de WAL atenuada e `IMPORTING`+`ASKING`"
Cohesion: 0.29
Nodes (7): 1. `UNLINK` lazy-free parcial (`src/commands/keys.rs`, `src/store/mod.rs`), 2. Cauda de `BGSAVE` + compactação de WAL (`src/persistence/`), 3. Cluster: `IMPORTING` + `ASKING` com `cluster_state=fail` (`src/cluster/mod.rs`), CrabCache v0.14.0 — `UNLINK` lazy-free parcial, cauda de WAL atenuada e `IMPORTING`+`ASKING`, Evidências e transparência, Principais Novidades, Usar a imagem

### Community 131 - "CompressionAlgo"
Cohesion: 0.17
Nodes (5): parse_algo_arg(), CompressionAlgo, Auto, Lz4, Zstd

### Community 132 - "super"
Cohesion: 0.20
Nodes (10): Crc32c, crc32c(), known_vector_and_split_matches(), POLY, table_once(), put_bytes(), put_u32(), put_u64() (+2 more)

### Community 133 - ".set_user"
Cohesion: 0.29
Nodes (5): channel_acls_and_hashed_passwords_with_redacted_debug(), deleted_user_session_cannot_piggyback_on_fast_unrestricted(), every_dispatched_command_is_registered_and_unknown_fails_closed(), fast_path_toggles_cleanly(), format_commands_round_trips()

### Community 134 - "CrabCache — Auditable Full Parity Validation Report (2026-12-03)"
Cohesion: 0.22
Nodes (9): CrabCache — Auditable Full Parity Validation Report (2026-12-03), Environment & Binary, Honest Notes & Limitations, Stage 1 — Static Quality, Security & `unsafe` Inventory, Stage 2 — Full `--release` Test Suite + 100-Seed Differential vs Redis 8, Stage 3 — 6-Node Cluster Chaos Test (3 Primaries + 3 Replicas, `SIGKILL`), Stage 4 — Cross-Feature Security & Failover (ACL + Lua + WAL + CrabPack + Replication), Stage 5A — Head-to-Head Benchmark vs Redis 8.10.2 (3 Alternating Repeats, 50 Conns, 100B, 50k Keys) (+1 more)

### Community 135 - "AuthError"
Cohesion: 0.43
Nodes (5): AuthError, NoPasswordConfigured, WrongPass, secure_eq(), sha256_hex()

### Community 136 - "parse_restore_payload"
Cohesion: 0.22
Nodes (14): parse_restore_payload(), ParsedRestore, Hash, List, Set, Str, Stream, ZSet (+6 more)

### Community 137 - "Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)"
Cohesion: 0.33
Nodes (5): Estrutura, Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64), Pré-requisitos, Segurança e Custos, Uso

### Community 138 - "Session"
Cohesion: 0.19
Nodes (3): exec_txn(), run_queued(), Session

### Community 141 - "Server"
Cohesion: 0.26
Nodes (4): accept_opt(), bind_listener(), log_startup(), Server

### Community 142 - "CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício)"
Cohesion: 0.40
Nodes (4): CrabCache v0.5.0 — CrabPack v2 (Compressão Adaptativa, Dicionários Dinâmicos e Custo-Benefício), Evidência e validação, Mudanças, Usar a imagem

### Community 143 - "2. Auditoria dos headlines do README (AWS E1–E8)"
Cohesion: 0.22
Nodes (9): 2. Auditoria dos headlines do README (AWS E1–E8), P08 — Aritmética dos headlines vs `REPORT.md` (medianas), P09 — Cherry-pick E1 MGET: Redis ganha na mediana em 250/500/1000 workers, P10 — Cherry-pick E1 seq 500w: o mínimo do CrabCache é pior que Redis, P11 — Cherry-pick E3: 250w no README, 500w omitido (Redis ganha), P12 — E2 perdido e “corrigido” sem reexecução no REPORT publicado, P13 — E4 não compara o mesmo algoritmo, P15 — CrabPack no macOS: `used_memory` cai, RSS **sobe** (+1 more)

### Community 144 - "shard.rs"
Cohesion: 0.17
Nodes (13): access_clocks_follow_swap_remove_and_clear_without_enlarging_entries(), access_or_identical_write_after_snapshot_prevents_packing(), clock(), expiry_heap_is_compacted(), get(), insert_overwrite_remove_keep_index_consistent(), lazy_and_active_expiry(), lfu_compression_idle_clock_has_second_precision_across_minute_boundary() (+5 more)

### Community 145 - "commands/lua.rs"
Cohesion: 0.33
Nodes (10): eval(), eval_impl(), eval_ro(), evalsha(), evalsha_impl(), evalsha_ro(), script(), STACK_EVAL_SLICE (+2 more)

### Community 146 - "destroy.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, destroy.sh script

### Community 147 - "run.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, run.sh script

### Community 148 - "up.sh"
Cohesion: 0.50
Nodes (3): AWS_PROFILE, AWS_REGION, up.sh script

### Community 149 - "config.rs"
Cohesion: 0.22
Nodes (8): parse_bulk_limit_arg(), parse_mem_arg(), parse_pack_bytes(), parse_policy_arg(), ProtectedConfigs, Local, No, Yes

### Community 153 - "gen-charts-v013.py"
Cohesion: 0.37
Nodes (11): build_aws_highlights(), build_crabpack_memory(), build_crabpack_throughput_cpu(), build_head_to_head_ops(), _crabpack_index(), draw_legend(), hbar(), main() (+3 more)

### Community 154 - "CI compatibility and artifact validation"
Cohesion: 0.29
Nodes (6): CI compatibility and artifact validation, Mandatory Redis differential tests, Authenticated Docker and CrabPack smoke test, Rust 1.85 minimum supported version, Byte exact Redis compatibility validation, Preserved 96 record complementary read evidence

### Community 155 - "Revisão independente de `main` (`ced8b05`) — o que o auditor aceita"
Cohesion: 0.05
Nodes (39): 1. `ARCHITECTURE.md` UNLINK — **CONFIRMA (fechado)**, 2. `VERIFICACAO.md` datado + delta — **CONFIRMA (fechado)**, 3. README prod-pains — **CONFIRMA (fechado)**, 4. Checks — **PARCIAL**, O que continua aberto (não era bloqueador de docs), Revisão independente de `main` (`89c2c87`) — bloqueadores de `ced8b05`, 1. T10 versionado — **CONFIRMA** (pedido do auditor), 2. CI `gen-charts-v013 --check` — **CONFIRMA** (+31 more)

### Community 156 - "pel_mem"
Cohesion: 0.25
Nodes (5): pel_mem(), PelEntry, StreamConsumer, StreamGroup, XClaimOpts

### Community 157 - "MsgKind"
Cohesion: 0.20
Nodes (10): MsgKind, Fail, FailoverAuthAck, FailoverAuthReq, Meet, MfAck, MfStart, Ping (+2 more)

### Community 158 - "json"
Cohesion: 0.10
Nodes (40): application_readback(), compression_ready(), large_api(), main(), make_datasets(), measure_get(), values_from(), check() (+32 more)

### Community 159 - ".take_key"
Cohesion: 0.15
Nodes (5): Held, Obj, Str, SpillLoc, SpillRecord

### Community 160 - "slot.rs"
Cohesion: 0.27
Nodes (8): bitmap_roundtrip_ranges(), BITMAP_WORDS, crc16(), CRC16_TAB, hash_tag(), key_slot(), ranges_to_bitmap(), SLOTS

### Community 161 - "NoGroup"
Cohesion: 0.29
Nodes (4): consumer_mem(), NoGroup, PendingSummary, StreamConsumerInfo

### Community 162 - "importing_without_asking_redirects_when_cluster_ok"
Cohesion: 0.47
Nodes (3): enabled(), importing_asking_is_local_when_cluster_down(), importing_without_asking_redirects_when_cluster_ok()

### Community 163 - ".lock"
Cohesion: 0.23
Nodes (8): KeyLockGuard, Many, None, Pair, Single, KeyLockStripes, PaddedMutex, stripe_index()

### Community 164 - ".try_new"
Cohesion: 0.25
Nodes (3): parse_replicaof(), generate_repl_id(), UpstreamState

### Community 165 - "Backlog"
Cohesion: 0.22
Nodes (3): Backlog, PartialResync, Frame

### Community 166 - "RouteDecision"
Cohesion: 0.33
Nodes (6): RouteDecision, CheckImporting, CheckMigrating, ClusterDown, Local, Moved

### Community 167 - ".gossip_snapshot"
Cohesion: 0.15
Nodes (5): GossipEntry, NodeRole, Primary, Replica, bitmap_to_ranges()

### Community 168 - "CrabCache v0.14.1 — `BGSAVE` só corta o ponto-no-tempo depois de armar o snapshot"
Cohesion: 0.40
Nodes (4): Causa, Correção, CrabCache v0.14.1 — `BGSAVE` só corta o ponto-no-tempo depois de armar o snapshot, Usar a imagem

### Community 169 - "CrabCache — Artefato Oficial de Validação T10 (`UNLINK` Lazy-Free vs `DEL`)"
Cohesion: 0.50
Nodes (4): 1. Resultados Medidos — T10 (`300k` campos no mesmo shard que `hot:k`), 2. Notas de Escopo e Limitações (Transparência), CrabCache — Artefato Oficial de Validação T10 (`UNLINK` Lazy-Free vs `DEL`), Ordem de Grandeza (sem canonizar um único run)

### Community 170 - "Comparação Antes vs Depois (`2026-12-03-prod-pains` vs `perf/bgsave-tail-latency-fix`)"
Cohesion: 0.50
Nodes (4): Causa Raiz e Correção Aplicada, Comparação Antes vs Depois (`2026-12-03-prod-pains` vs `perf/bgsave-tail-latency-fix`), CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção, T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`)

### Community 171 - "Benchmarks & Evidências Auditáveis"
Cohesion: 0.50
Nodes (4): 1. Experimento Real na AWS — Graviton3 ARM64 + PostgreSQL 16 (`E1`–`E8`), 2. Head-to-Head Local vs Redis 8.10.2 (`v0.12.0` + `v0.13.0` Lua Pool), 3. Confiabilidade, Chaos Distribuído & Validação Formal, Benchmarks & Evidências Auditáveis

### Community 172 - "Principais Novidades"
Cohesion: 0.33
Nodes (6): 1. Pool de VMs Lua por Thread + Striped Key Locks (`src/lua.rs`), 2. Suíte de Endurecimento Distribuído & Chaos + Fix de Quórum de Cluster, 3. Guia Interativo no GitHub Pages, CrabCache v0.13.0 — Lua Multi-Core (`3,3×` mais rápido), Suíte de Chaos Distribuído, Fix de Quórum de Cluster e Guia Interativo, Principais Novidades, Usar a imagem

### Community 173 - "cluster/mod.rs"
Cohesion: 0.09
Nodes (17): AuthRequest, CronActions, dummy_gossip(), fail_notice_requires_valid_primary_reporter_and_quorum(), failover_votes_reject_slotless_voters_and_absurd_epochs(), FailoverMode, Force, Graceful (+9 more)

### Community 174 - "CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção"
Cohesion: 0.29
Nodes (7): CrabCache v0.13.0 vs Redis 8.10.2 — Bateria Local de Dores Reais de Produção, T03 — Isolamento de Lua Longo (`~50 ms` em `key:A` vs `GET` paralelo em `key:B` e `key:A`), T09 — Hotkey Nativo (`INCR hot:counter` 100% na mesma chave, 50 conns, `P=16`), T19 — Overhead de TLS (`rustls` nativo vs TCP; Redis OpenSSL TLS vs TCP, 20 conns, `P=16`), T20 — Payloads Não-JSON / Incompressíveis (`30.000` chaves ~1 KB: `rand:` + `gzip:` + `uuid_bin:`), T21 — Persistência Ligada no Path Quente (`80/20 GET/SET` + WAL `everysec` + `BGSAVE`, `150k` chaves × `512 B`), T23 — Baseline Justo: CrabCache vs Redis Default vs Redis Tunado (`--io-threads 4 --io-threads-do-reads yes`)

### Community 175 - "CrabPack: Compressão que Aprende com os Seus Dados"
Cohesion: 0.67
Nodes (3): Ativando o CrabPack, CPU, latência e memória do CrabPack (v0.13.0), CrabPack: Compressão que Aprende com os Seus Dados

### Community 176 - "LuaInner"
Cohesion: 0.33
Nodes (3): LuaInner, LuaScratch, ScriptCacheInner

### Community 178 - "2. Guided Deep-Audit Dimensions (Check Every Item in Code)"
Cohesion: 0.15
Nodes (12): 0. Scanning Hygiene, Stack Facts & Anti-False-Positive Rules, 1. Codebase Map (Go Straight to These Modules), 2. Guided Deep-Audit Dimensions (Check Every Item in Code), 3. Required Output Format, A. Memory Safety, `unsafe` Soundness & C FFI Boundaries, B. Authentication, ACL Enforcement & Privilege Escalation, C. Lua 5.1 Sandboxing & Host Isolation (`src/lua.rs`, `src/commands/lua.rs`), D. RESP Parser, Network Listeners & DoS / Resource Exhaustion (+4 more)

### Community 190 - "Contributing to CrabCache"
Cohesion: 0.17
Nodes (10): Before opening a pull request, Benchmarks and performance claims, Contributing to CrabCache, Getting started, License, Reporting security issues, Reporting a vulnerability, Scope (+2 more)

### Community 202 - "CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória (2026-12-03)"
Cohesion: 0.25
Nodes (8): 1. Base Realista (`100.000` chaves/conjunto) — Latência Individual (`1` conexão) e Carga Concorrente (`48` conexões, `P=16`), 2. Memória, Taxa de Compressão e Telemetria CrabPack v2 (`100.000` chaves), 3. Base Pequena (`10.000` chaves de `session`) — Controle de Economia Líquida (CrabPack v2 vs v0.3.0), 4. Nota Transparente: `used_memory` vs `RSS` (macOS `MADV_FREE` vs Linux `MADV_DONTNEED`), Ambiente, Binários e Metodologia, CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória (2026-12-03), Datasets Determinísticos, Reprodução e Auditoria

### Community 203 - ".with_value"
Cohesion: 0.36
Nodes (3): adaptive_selection_switches_between_zstd_lz4_and_plain(), Corrupt, decompressor()

### Community 204 - "memory_os.rs"
Cohesion: 0.48
Nodes (5): linux_statm_rss(), os_resident_size(), parse_status_vm_rss(), resident_size(), resident_size_matches_the_platform()

### Community 207 - "dispatch_redis_call"
Cohesion: 0.33
Nodes (4): dispatch_redis_call(), is_disallowed_in_readonly(), is_forbidden_in_script(), ScriptExecCtx

### Community 211 - "GroupStartId"
Cohesion: 0.29
Nodes (4): group_mem(), GroupStartId, Id, Last

## Knowledge Gaps
- **199 isolated node(s):** `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE`, `AWS_REGION`, `AWS_PROFILE` (+194 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 1090 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **25 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `Db` connect `Db` to `.new`, `parse_restore_payload`, `Session`, `LazyFree`, `commands/streams.rs`, `Shard`, `strings.rs`, `Persist`, `spill.rs`, `parse_i64`, `wal.rs`, `Codec`, `commands/mod.rs`, `commands/cluster.rs`, `PrefixRegistry`, `Ctx`, `ClusterState`, `persistence/mod.rs`, `Wal`, `ListWaiters`, `.new`, `Entry`, `.evict_cycle`, `snapshot.rs`, `Policy`?**
  _High betweenness centrality (0.155) - this node is a cross-community bridge._
- **What connects `crabcache`, `github.com/rogerfelipensk/crabcache-aws-lambda`, `AWS_PROFILE` to the rest of the system?**
  _199 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Execução de comandos Redis` be split into smaller, more focused modules?**
  _Cohesion score 0.0553116769095698 - nodes in this community are weakly interconnected._
- **Why does `CrabCache request and storage architecture` connect `Arquitetura e evidências publicadas` to `README.pt-BR.md`, `Entry`, `Contributing to CrabCache`, `CrabPack v2: Adaptive Compression, Dynamic Dictionaries & Cost-Benefit Control`?**
  _High betweenness centrality (0.121) - this node is a cross-community bridge._
- **Should `compress.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.06201550387596899 - nodes in this community are weakly interconnected._
- **Why does `Auditoria crítica de benchmarking — CrabCache vs Redis` connect `Auditoria crítica de benchmarking — CrabCache vs Redis` to `context.Context`, `2. Auditoria dos headlines do README (AWS E1–E8)`?**
  _High betweenness centrality (0.113) - this node is a cross-community bridge._
- **Should `bench-prod-pains-wave2.py` be split into smaller, more focused modules?**
  _Cohesion score 0.08287961282516637 - nodes in this community are weakly interconnected._