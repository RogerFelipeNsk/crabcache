# T6 — Por que o recovery do CrabCache leva 1.400 ms e o snapshot tem 77,7 MiB (validação de 2026-12-19)

Investigação (seções 1 a 6) e o resultado da primeira correção (seção 7, T6a). O experimento da seção 4 foi descartável e revertido. Base da investigação: `origin/main` 3c5e561; a correção da seção 7 está na PR `perf/crc32c-fast`.

- **Máquina:** Apple M1 Pro, macOS 27.2.1, loopback. **Binário:** `target/release/crabcache` (build desta árvore). **Redis:** 8.10.2 (`malloc=libc`, Homebrew).
- **Ferramentas:** `scripts/repro.py`, `repro2.py` (medições), `analyze_profile.py` (agrega o perfil), `t6a_bench.py` (A/B da seção 7), `scripts/bench-prod-pains.py` (T21 do repositório), `samply`, `inferno-flamegraph`.
- **Arquivos desta pasta:** `snapshot-and-recovery-by-engine.log`, `recovery-with-wal-tail.log`, `t21-rerun.log`, `profile-summary.txt`, `flamegraph.svg`, `profile.json.gz` (+ `.syms.json`, `.folded`), `crc-and-lz4-micro.log`, `experiment-*.log`, `t6a-*.log`, `crc-tests.log`, `scripts/`, `sha256sums.txt`.

## 1. Resumo

1. **O snapshot "20 vezes maior" é, em sua maior parte, um efeito dos dados do benchmark, não de overhead do formato.** O T21 grava valores `b"p" * 512`, que o Redis comprime com LZF (`rdbcompression yes`): 3,90 MiB. Com valores aleatórios de 512 B, o RDB do Redis tem **75,14 MiB** e o `.crab` tem 77,71 MiB (**+3,4 %**). O CrabCache não comprime o snapshot (a compressão CrabPack é opcional e vem desligada).
2. **O recovery de 1.400 ms não é lentidão da carga do snapshot.** O snapshot sozinho recupera em ~290 ms (Redis: 196 a 248 ms). O resto é o replay do WAL: no fim do T21 o WAL do CrabCache tem **255 a 264 MiB** (o Redis fica com 17 a 49 MiB porque faz AOF rewrite automático; o CrabCache só compacta o WAL em `SAVE`/`BGSAVE`/`BGREWRITEAOF`).
3. **O maior custo de CPU do recovery é o CRC32C byte a byte** (`src/persistence/crc.rs`, ~376 MB/s). Trocar só isso por *slice-by-8* em código seguro derrubou o recovery medido de **1.270 ms para 532 ms (-58 %)**, sem mudar o formato.

## 2. Números reproduzidos

### 2.1 O T21 do repositório, 3 repetições por motor (`t21-rerun.log`)

| | CrabCache | Redis 8.10.2 |
|---|---:|---:|
| Recovery até `DBSIZE=150k` | 1.343 / 1.300 / 1.258 ms | 289 / 365 / 392 ms |
| Snapshot após `BGSAVE` | 77,71 MiB | 3,90 MiB |
| WAL/AOF ao fim da carga | 264 / 261 / 255 MiB | 17 / 39 / 49 MiB |

O README publica 1.400 ms contra 296 ms e 77,7 contra 3,9 MiB; reproduzido (recovery 10 % menor nesta máquina, mesma ordem de grandeza).

### 2.2 Snapshot e recovery só do snapshot, 150k chaves × 512 B, 3 repetições (`snapshot-and-recovery-by-engine.log`)

| Motor | Dados | Snapshot | B/chave | Recovery (mediana) |
|---|---|---:|---:|---:|
| CrabCache | `p`×512 | 77,71 MiB | 543,3 | 293 ms |
| Redis | `p`×512 | 3,90 MiB | 27,3 | 248 ms |
| CrabCache | aleatório | 77,71 MiB | 543,3 | 286 ms |
| Redis | aleatório | 75,14 MiB | 525,3 | 196 ms |

Recovery só do log (WAL com 150k `SET` e nada mais, sem snapshot): CrabCache 79,29 MiB em 294 ms (aleatório: 298 ms); Redis AOF 7,46 MiB em 246 ms (aleatório: 75,42 MiB em 198 ms).

### 2.3 Onde o recovery de 1,3 s é gasto (`recovery-with-wal-tail.log`)

Estado que o T21 deixa: snapshot de 150k chaves mais uma cauda de WAL (480 mil `SET` de 512 B em chaves aleatórias), `appendfsync everysec`.

| | Dir | Recovery completo (3 execuções) | Só o snapshot (WAL removido) |
|---|---:|---:|---:|
| CrabCache | 331 MiB (WAL 253,7 MiB) | **1.270 ms** (1.254–1.273) | **289 ms** |
| Redis (auto-rewrite desligado, mesma cauda) | 255 MiB | **1.083 ms** (995–1.239) | n/a |

O replay do WAL custa ~980 ms no CrabCache (77 % do recovery). Por MiB de log, o CrabCache (3,9 ms/MiB) e o Redis (4,3 ms/MiB) são parecidos. A diferença do T21 vem do **tamanho do log no momento do restart**, não da velocidade de replay.

## 3. Por que o snapshot tem 77,7 MiB (divisão por componente)

Layout do registro de String (`src/persistence/snapshot.rs`, `write_stream`, linhas 561-575): tag 1 B + tamanho da chave 4 B + chave + `expire_at` 8 B + `meta` 4 B + flag de packed 1 B + tamanho do valor 4 B + valor.

| Componente (150k chaves, valor 512 B) | Bytes/chave | % |
|---|---:|---:|
| Valor | 512,0 | 94,2 |
| Chave (`key:N`, média) | 9,3 | 1,7 |
| Campos fixos do registro (tag, 2 tamanhos, `expire_at`, `meta`, flag) | 22,0 | 4,0 |
| Cabeçalho (magic, versão, época, 0 dicionários, 0 prefixos) e rodapé (`keys`, CRC) | ~0,0 | 0 |
| **Total** | **543,3** | 100 |

Conferido contra o arquivo: 81.488.944 B ÷ 150.000 = 543,26. O RDB do Redis gasta ~4 B de campos fixos por registro (525,3 − 512 − 9,3, derivado do tamanho medido) contra os 22 B do `.crab` (`expire_at` de 8 B em todo registro, mesmo sem TTL), e daí os 3,4 % a mais com dados incompressíveis.

## 4. Perfil do load (`profile-summary.txt`, `flamegraph.svg`, `profile.json.gz`)

`samply` a 4 kHz sobre o recovery completo (snapshot de 77,7 MiB + WAL de 254 MiB), 6.038 amostras, todas na thread principal (**o recovery é de uma thread só**), ~1,5 s. Perfil de uma execução; os percentuais são de amostras.

| Função (tempo próprio) | % |
|---|---:|
| `wal::replay_one` (inclui `read_frames` e o CRC32C inlinados) | 48,8 |
| `snapshot::load_snapshot_bytes` (inclui o CRC32C inlinado) | 16,0 |
| `_platform_memmove` | 14,1 |
| `Shard::set_value_internal` | 4,6 |
| `mach_absolute_time` (relógio, ver abaixo) | 4,5 |
| `read` | 2,3 |

- **~65 % do tempo está no CRC32C** (49 % + 16 %): 0,98 s de 1,51 s, contra 0,93 s previstos para 332 MiB a 376 MB/s.
- `Timespec::now` + `Db::clock` somam ~6 % inclusivo: `apply_op` chama `db.clock()` a cada operação do replay.
- `memmove` (14 %): cópias por operação (`take_bytes` aloca um `Vec`, `set_value` copia de novo).

### Experimento descartável: CRC32C slice-by-8 (`experiment-*.log`)

`Crc32c::update` trocado por slice-by-8 em Rust seguro (mesmo polinômio, os 3 testes do módulo passam), mesmo estado em disco, 5 recoveries:

| | Recovery completo (ms) | Mediana |
|---|---|---:|
| Baseline | 1.530, 1.271, 1.302, 1.270, 1.267 | **1.270,5** |
| Slice-by-8 | 767, 527, 532, 563, 525 | **532,2** (-58 %) |

Microbenchmark isolado (`crc-and-lz4-micro.log`, 77,7 MiB do snapshot real): byte a byte **376 MB/s**, slice-by-8 **2.149 MB/s** (5,7x), instrução de hardware `crc32c` (aarch64) **8.061 MB/s** (21x); os três dão o mesmo CRC. O experimento foi revertido (`git checkout src`, binário refeito, baseline acima).

### CRC32C também está no caminho de escrita

`Persist::note` chama `wal::encode_frame` (que calcula o CRC32C do frame) na thread que executa o comando, e o escritor de snapshot calcula o CRC de tudo que grava. Um `SET` de 512 B gasta ~1,4 µs só no CRC a 376 MB/s. **Não medi o ganho no caminho de escrita.**

## 5. Três propostas, ordenadas por ganho e risco

### P1. CRC32C rápido (slice-by-8 em código seguro; instruções de hardware depois)

- **Ganho medido:** recovery do T21 **1.270 → 532 ms** (slice-by-8). **Estimado, não medido:** com instrução de hardware, o CRC (332 MiB) cairia de 162 ms para ~43 ms e o recovery para ~410 ms. Provável ganho também no `SET` com `appendonly` e no tempo de escrita do snapshot (não medido).
- **Formato `.crab` e WAL:** nenhum impacto. É o mesmo CRC-32C (polinômio `0x82F63B78`); arquivos antigos e novos são intercambiáveis nos dois sentidos.
- **Risco:** baixo para slice-by-8 (código seguro, o vetor `123456789` e os testes existentes cobrem). Para instrução de hardware: `unsafe` com detecção em tempo de execução (`aarch64` `crc`, `x86_64` `sse4.2`), e o cabeçalho de `crc.rs` hoje diz "built in safe code": decisão dos mantenedores. Esforço: ~1 dia (slice-by-8 com testes de equivalência e benchmark), +1 dia para hardware.

### P2. Compactação automática do WAL (equivalente ao auto-rewrite do AOF do Redis)

- **O que:** disparar o snapshot + compactação quando o WAL passar de um limite (por exemplo, o maior entre 64 MiB e 100 % do tamanho após a última compactação), como o `auto-aof-rewrite-*` do Redis. Hoje só `SAVE`, `BGSAVE` e `BGREWRITEAOF` compactam.
- **Ganho:** é o que explica o T21 (WAL de 255 a 264 MiB contra 17 a 49 MiB no Redis). **Estimado por proporção, não medido:** com o log limitado a 64 MiB, o replay cai de ~980 ms para ~245 ms (3,9 ms/MiB), e o recovery fica em ~535 ms. Combinado com P1 (replay a ~1,65 ms/MiB e snapshot a ~110 ms, inferidos do experimento), ficaria em torno de 215 ms.
- **Formato:** nenhum impacto.
- **Risco: médio.** Muda comportamento visível (snapshots que o usuário não pediu, uso de disco e de I/O, cauda de latência durante o snapshot: o T21 mede P99 de 2 a 6 ms durante `BGSAVE`), interage com replicação e precisa de configuração e padrão cuidadosos. Esforço: 2 a 4 dias com testes.

### P3. Compressão do snapshot (LZ4)

- **Ganho:** só para dados compressíveis. Protótipo isolado (`lz4_flex`, já dependência) sobre o `.crab` real do T21: **77,71 → 1,40 MiB (55,6x)**, compressão 9 ms, descompressão 26 ms; em dados aleatórios 77,71 → 78,02 MiB (**sem ganho, +0,4 %**). Não medi o efeito no tempo de recovery nem o de escrita com a compressão dentro do formato.
- **Formato `.crab`:** precisa de **versão nova** (v4, com um bit de compressão no campo `flags`, hoje sempre `0`). O leitor mantém v1, v2 e v3. **Um binário antigo não lê um `.crab` v4:** quebra o downgrade. Mitigação: desligado por padrão ou gravado só quando a compressão compensa.
- **Risco: médio.** Mudança de formato, o fuzzing do snapshot (T3) cobriria o novo caminho, e o ganho depende dos dados do usuário. Esforço: 3 a 5 dias.

Não recomendo reduzir os 22 B de campos fixos por registro (varint, `expire_at` opcional): rende ~3 % em dados incompressíveis e exige mudança de formato.

### Outros pontos observados (menores)

- `db.clock()` por operação no replay: ~6 % (hoisting seria trivial).
- O recovery usa 1 thread de 10: nenhuma paralelização da carga do snapshot ou do replay.

## 6. Limitações desta investigação

- Medições locais em loopback no macOS arm64; 3 repetições (5 no experimento), sem intervalo de confiança.
- O estado da seção 2.3 é sintético: reproduz o tamanho do WAL do T21 (254 MiB contra 255 a 264 MiB), não os frames exatos do `memtier`.
- O perfil é de uma execução. O `samply` não resolve símbolos dentro de funções inlinadas (por isso o CRC aparece como tempo próprio de `replay_one` e `load_snapshot_bytes`); a atribuição ao CRC vem de eles baterem com o tempo previsto pela velocidade medida do CRC (0,98 s contra 0,93 s) e com o experimento que o substitui.
- O Redis foi medido com `appendonly yes` e, na seção 2.3, `auto-aof-rewrite-percentage 0`.
- O T21 do README foi medido em outro dia; reproduzido aqui na mesma ordem de grandeza, não igual.

## 7. Resultado da primeira correção (T6a, PR `perf/crc32c-fast`)

Decisão do revisor: implementar só P1, com slice-by-8 **seguro** (sem `unsafe`); P2 (compactação automática do WAL) e P3 (LZ4 no `.crab`, formato v4) ficam como propostas para depois da v0.16.0.

Mudança: `Crc32c::update` em `src/persistence/crc.rs` passa a processar 8 bytes por passo com 8 tabelas de 256 entradas (`as_chunks::<8>`). Mesmo polinômio, mesmo formato.

**Testes** (`crc-tests.log`): vetor `123456789` → `0xE3069283`; vetores de teste do RFC 3720 (32 bytes de zeros, de `0xFF`, crescente, decrescente); equivalência contra a implementação byte a byte antiga em 10.000 entradas pseudoaleatórias de 0 a 4.096 bytes; todos os alinhamentos de início (0 a 15) e comprimentos de 0 a 80; atualizações divididas em qualquer ponto. 7 testes do módulo e dos vizinhos passam.

**Medição A/B, alternando antes e depois, 5 repetições** (`t6a-recovery-and-set-everysec.log`, `t6a-set-always.log`; binário "antes" e "depois" do mesmo `origin/main` 0a8cbc8):

| | Antes (mediana) | Depois (mediana) | Observação |
|---|---:|---:|---|
| Recovery do estado do T21 (150k chaves + cauda de WAL de 254 MiB) | **1.301 ms** (1.290–1.324) | **532 ms** (526–703) | **−59 %** |
| `SET` 512 B, `appendfsync everysec`, `-P 16` | 794.281 ops/s | 809.717 ops/s | +1,9 %, dentro da variação entre execuções (785k a 820k antes, 795k a 818k depois): **sem ganho demonstrado** |
| `SET` 512 B, `appendfsync always`, `-P 1`, 4.000 requisições | 228,6 ops/s | 226,4 ops/s | limitado pelo `fsync` (~228 ops/s nos dois): sem mudança |

O ganho no caminho de escrita **não foi demonstrado**: a estimativa de ~1,4 µs por `SET` só no CRC (seção 4) não aparece como vazão com o `redis-benchmark` neste hardware.

**Fuzz com o código novo** (2 minutos por alvo, `logs` `t6a-fuzz-*` mantidos no canal de revisão): `wal_replay` 19.969 execuções e `snapshot_load` 550.575, sem crash.

**P2 e P3 continuam abertos**: sem a compactação automática, o recovery do T21 passa de ~1,3 s para ~0,53 s mas continua dependendo do tamanho do WAL que sobra; com o LZ4 no snapshot o arquivo cairia nos dados compressíveis, ao custo de um formato v4 que um binário antigo não lê.
