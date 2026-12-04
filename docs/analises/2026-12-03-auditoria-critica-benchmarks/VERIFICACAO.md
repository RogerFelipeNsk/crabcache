# Verificação Independente da Auditoria Crítica (`P01`–`P30`, `T01`–`T23`)

- **Data:** `2026-12-03`
- **Commit base verificado (tabela abaixo):** `b701f07` *(snapshot exato auditado por `RELATORIO.md`, **anterior** aos merges de `ced8b05`)*
- **Revisão posterior contra `HEAD`:** ver [`REVISAO-HEAD-ced8b05.md`](./REVISAO-HEAD-ced8b05.md) e o resumo de delta na Secção 4 abaixo.
- **Escopo:** Verificação ponto a ponto de `RELATORIO.md` diretamente contra o código-fonte (`src/`), templates Terraform/Docker (`benchmarks/aws_experiment/`), `README.md`, `docs/ARCHITECTURE.md`, `docs/experimento-aws.md` e relatórios versionados em `docs/validation/` e `benchmarks/aws_experiment/results/2026-12-03_032305Z/`.
- **Critério:** Seguindo estritamente a Secção 7 do `RELATORIO.md` — um ponto `FATO` é confirmado apenas quando verificado no ficheiro-fonte; nuances pontuais de linha/grep são anotadas explicitamente.

---

## 1. Tabela de Verificação (`P01`–`P30`)

| ID | Severidade original | Veredito | Evidência verificada diretamente no repositório |
|---|---|---|---|
| **P01** | `FATO` | **CONFIRMA** | `src/store/object.rs` usa `HashMap`, `BTreeSet`, `VecDeque`, `HashSet` (linhas 7, 72, 98–107). Não há listpack/intset/quicklist; benches de memória antigos focam Strings. |
| **P02** | `FATO` + `LACUNA` | **CONFIRMA** *(nuance no grep)* | Não existe nenhum benchmark contra DragonflyDB ou KeyDB no repositório (`LACUNA` confirmada). Nuance menor: `grep -ri dragonfly` retorna 1 menção em prosa em `docs/releases/v0.8.0.md:3`, não vazio absoluto. |
| **P03** | `FATO` | **CONFIRMA** | `docs/ARCHITECTURE.md:190–193` ainda declara apenas `String`/`Hash`/`ZSet` e “ainda sem `WATCH`, Lua, pub/sub, ACL ou replicação”, desatualizado frente ao código `v0.13.0`. |
| **P04** | `FATO` | **CONFIRMA** | `src/commands/prefix.rs:16–23` faz apenas `bump_generation` + `WalOp::PrefixDel` (O(1) sem varrer shards); `src/commands/mod.rs:563–564` mapeia `b"UNLINK"` para o mesmo handler síncrono `keys::del` (não é lazy-free como no Redis). |
| **P05** | `FATO` | **CONFIRMA** | `src/commands/keys.rs:298–338` itera `0..shard_count()`, trava cada shard sequencialmente e varre `entries`, `objects` e `spilled` sem yield/limite. |
| **P06** | `FATO` | **CONFIRMA** | Comentário explícito em `src/commands/keys.rs:340–344` documenta cursor `(shard << 32) | position` com `swap_remove` podendo pular chave movida para posição já visitada. |
| **P07** | `FATO` | **CONFIRMA** | `src/lua.rs` implementa `KeyLockStripes`; `docs/validation/2026-12-03-lua-pool/REPORT.md` confirma `LUA_EVALSHA_P16` `1.909x` e `LUA_EVALSHA_HOTKEY_P16` `0.920x` vs Redis 8.10.2. |
| **P08** | `FATO` | **CONFIRMA** | Todas as medianas citadas no `README.md` batem aritmeticamente com `benchmarks/aws_experiment/results/2026-12-03_032305Z/REPORT.md` (`173084/59668=2.90`, `295134/151380=1.95`, `(3089-40)/3089=98.7%`, `(607.7-59.0)/607.7=90.3%`, `307.243/0.211=1456x`, `1248.5/85.7=14.57x`). |
| **P09** | `FATO` + `INTERPRETAÇÃO` | **CONFIRMA** | No `REPORT.md` AWS (linhas 32–43), `crabcache_plain` MGET 250w (`59600`), 500w (`42314`) e 1000w (`42995`) perdem na mediana para Redis (`147602`, `141289`, `122123`) devido ao teto de *network shaping* da `c7g.xlarge` (amplitude `42k–296k` em N=3). Embora o README cite o shaping em nota, a tabela de destaque só mostra `100w`. |
| **P10** | `FATO` | **CONFIRMA** | `REPORT.md` AWS linhas 26–30 confirmam: `seq 500` min `43266 < 59668` (Redis), P99 máx `13.831 ms`; `seq 1000` P99 `12.383 [12.351–235.647] ms`. |
| **P11** | `FATO` | **CONFIRMA** | `REPORT.md` AWS linhas 60–63 confirmam: E3 500w `crabcache_plain` cai para `48323 req/s` / P99 `222.207 ms` (hit `92.6%`) vs Redis `127109` / P99 `9.719 ms` (`95.5%`), omitido na tabela resumo do README. |
| **P12** | `FATO` + `LACUNA` | **CONFIRMA** | `ls benchmarks/aws_experiment/results/` contém apenas `2026-12-03_032305Z` (v0.8.0, E2 500w P99 `1077.247 ms`). O fix `--tcp-backlog 4096` existe na v0.8.1+, mas não houve nova execução AWS para republicar E2 pós-fix. |
| **P13** | `FATO` + `INTERPRETAÇÃO` | **CONFIRMA** | `scenarios.go:724–815` confirma `hotKeys = 5`, `SW.SET`/`SW.GET` (`SOFT 1500 HARD 10000 LEASE 2000`) no CrabCache vs `SET`/`GET` TTL `1500 ms` ingênuo no Redis (sem Lua lease) e `Sleep(2ms)`. Além disso, em `1000w`, a mediana de `req/s` do Redis (`178547`) é superior à do `crabcache_swr` (`158717`). |
| **P14** | `FATO` + `INTERPRETAÇÃO` | **CONFIRMA** | `REPORT.md` E5 confirma `59.0` vs `607.7 MiB` (`ratio 38.83`) em JSON sintético homogêneo; `docs/experimento-aws.md:223` recomenda explicitamente `2,5×` conservador para planejamento de produção. |
| **P15** | `FATO` | **CONFIRMA** | `docs/validation/2026-12-03-crabpack-read-v013/REPORT.md` confirma RSS macOS maior com `pack auto` (`64,86` vs `45,52 MiB` em `session`; `444,88` vs `406,52 MiB` em `api_large`) por `MADV_FREE`, e `api_large` `48×P16` `pack auto` (`185k`) abaixo do Redis (`224k`), embora `lz4` (`343k`) supere o Redis. |
| **P16** | `FATO` | **CONFIRMA** | `crabcache.sh.tftpl:229–241` liga `--compression --compression-algorithm auto` junto com `--appendonly true` no modo `persist`; `redis.sh.tftpl:215–224` roda AOF sem compressão. `REPORT.md` E6 confirma WAL `508.69` vs AOF `193.98 MiB` e recovery `2084` vs `1272 ms` (causa que motivou `--aof-compact-on-save` na v0.8.1, ainda sem reexecução AWS). |
| **P17** | `FATO` + `INTERPRETAÇÃO` | **CONFIRMA** | `scenarios.go:1195–1228` compara `PREFIX.DEL` (bump de geração O(1) sem aguardar reclaim de RAM) contra `SCAN COUNT 1000` + `UNLINK` O(N) no Redis; não mede tempo até convergência de `VmRSS`/`used_memory`. |
| **P18** | `FATO` | **CONFIRMA** | `REPORT.md` E8 (linhas 100–103) confirma `conc=50`: Redis `10` cold starts / Client P99 `3344 ms` vs CrabCache `0` cold starts / `3373 ms`; `conc=100`: Lambda P99 interno empata (`1.404` vs `1.396 ms`). |
| **P19** | `FATO` + `INTERPRETAÇÃO` | **CONFIRMA** | `grep -ri io-threads benchmarks/aws_experiment/` é vazio; `redis.sh.tftpl:209–212` roda Redis default (CPU ~100% = 1 vCPU). Comparação válida contra Redis default, mas falta braço com `--io-threads 4 --io-threads-do-reads yes`. |
| **P20** | `FATO` + `INTERPRETAÇÃO` | **CONFIRMA** | `docs/experimento-aws.md:65` diz “Instâncias não-burstable (Graviton3 ARM64)” (CPU), mas `c7g.xlarge` possui burst de rede (“Up to 12.5 Gbps”), gerando o teto de shaping ~41k–52k req/s observado nas medianas. |
| **P21** | `FATO` + `INTERPRETAÇÃO` | **CONFIRMA** | N=3 com amplitude de até 7× (por conta do burst de NIC) torna a mediana sensível à ordem das rodadas. |
| **P22** | `FATO` | **CONFIRMA** | Benches locais rodam em Darwin arm64 loopback com Redis `malloc=libc` e persistência desligada — válido como microbenchmark comparativo local, não como capacidade de produção. |
| **P23** | `FATO` | **CONFIRMA** | `hardening/REPORT.md` confirma `--duration-secs 300` com wall total `230.31s` e Cenário 1 de `157.64s` (`2.580.527` ops + `84` WAIT 1). O número “7 SIGKILL” no README soma os `3` do `quick` + `4` do `soak-5m`, e o soak de `30s` é um smoke/stress curto, não um soak de horas. |
| **P24** | `FATO` + `LACUNA` | **CONFIRMA** | `benchmarks/aws_experiment/results/2026-12-03_032305Z/raw.json` não armazena a lista de `pids` individuais capturados por amostra, apenas valores agregados. |
| **P25** | `FATO` | **CONFIRMA** | Os relatórios `2026-12-03-full-parity` (v0.12.0, Lua `0.520x`) e `2026-12-03-lua-pool` (v0.13.0, Lua `1.909x`) têm binários/SHA-256 distintos; o README identifica corretamente os números da v0.13.0. |
| **P26** | `FATO` | **CONFIRMA** | Em `crabpack-read-v013`, `pack auto` custa ~30% de throughput em `session` `48×P16` (`613k` vs `873k` Redis) e `lz4` recusa quase todo JSON curto (~300 B) via cost-benefit. |
| **P27** | `FATO` | **CONFIRMA** | O harness local (`scripts/benchmark.py` e `scripts/bench-crabpack-v013.py`) impõe servidor vazio, 0 erros no load, `DBSIZE==N`, 0 misses, verificação byte-a-byte e ordem alternada. |
| **P28** | `FATO` | **CONFIRMA** | `tests/differential.rs` + CI `CRABCACHE_REQUIRE_REDIS=1` (`100` seeds, `171` testes passando) garante equivalência byte-a-byte no subconjunto testado. |
| **P29** | `FATO` | **CONFIRMA** | O README já admite derrotas locais (`GET_P16` `0,94×`, Lua hotkey `0,92×`), nota de burst AWS e E2 backlog; o ponto fraco era justamente o recorte da tabela resumo AWS. |
| **P30** | `FATO` | **CONFIRMA** | `README.md` declara explicitamente status educacional / não recomendado para produção crítica. |

---

## 2. Verificação das Lacunas de Produção (`T01`–`T23` em `b701f07`)

**Veredito geral `T01`–`T23` (no snapshot `b701f07`): CONFIRMA (23/23 lacunas reais naquele commit).**
Na árvore `b701f07`, nenhum desses 23 cenários de estresse extremo de produção (ex.: `KEYS *` em 5M chaves com vizinho medindo P99, `BGSAVE` em 8–16 GiB com THP, `UNLINK` em hash de 1M campos, rehash 2²⁴ chaves, `tc netem` 10% loss a 100k SET/s, `PUBLISH` fan-out de 2k clientes no cluster, benchmark TLS, payload não-JSON/incompressível, Dragonfly/KeyDB e Redis `--io-threads 4`) possuía evidência executada e versionada no repositório. *(Para o estado atualizado em `HEAD`, veja a Secção 4: ~11/23 `T*` tocados em loopback, 12 intocados.)*

---

## 3. Conclusão e Ações Imediatas Recomendadas

A auditoria crítica é **tecnicamente sólida, justa e confirmada em 30/30 pontos (`P01`–`P30`) e 23/23 lacunas (`T01`–`T23`)** (com apenas uma nuance menor de grep em `P02`).

### Ações rápidas (sem gastar AWS, 100% honestidade imediata)
1. **Atualizar `docs/ARCHITECTURE.md` (`P03`):** remover a lista desatualizada de “lacunas” que ainda nega `List`, `Set`, `Stream`, `WATCH`, Lua, Pub/Sub, ACL, Replicação e Cluster, e documentar claramente `UNLINK` = síncrono (`P04`) e semântica de `SCAN` (`P06`).
2. **Enriquecer a tabela AWS no `README.md` (`P09`–`P13`, `P16`–`P18`, `P23`):**
   - Exibir as células onde o Redis venceu na mediana (`E1 MGET 250–1000w`, `E3 500w`) e as faixas `[mín–máx]` / P99 alto sob shaping.
   - Deixar explícito em E4 (`SW.GET` vs `GET` sem Lua), E6 (`forkless` + `CrabPack` juntos, WAL `508 MiB`, recovery `2084 ms`), E7 (`O(1)` de geração sem tempo de reclaim medido) e E8 (empate de Lambda P99 `~1,4 ms`).
   - Separar explicitamente `3 SIGKILL (quick)` + `4 SIGKILL (soak-5m, 157s cluster)` em vez de agregar como “7 SIGKILL” ou chamar 30s de “soak”.

### Ações de médio prazo (quando quiser nova rodada AWS / benchmarks)
- Seguir a **Prioridade 1** da Secção 8 do `RELATORIO.md`: instância sem burst de rede (`c7g.2xlarge` ou `c7gn`), `N ≥ 11`, Redis default **+** `--io-threads 4 --io-threads-do-reads yes`, E2 reexecutado na `v0.13.0+`, E4 com Redis+Lua lease, E6 com 4 braços (isolando *forkless* sem CrabPack) e E7 medindo também tempo de reclaim de RAM.

---

## 4. Delta Pós-Correções (`ced8b05` → `99f499b`)

Após a verificação acima sobre `b701f07`, os seguintes itens mudaram em `HEAD` (cruzado em [`REVISAO-HEAD-ced8b05.md`](./REVISAO-HEAD-ced8b05.md), [`REVISAO-HEAD-89c2c87.md`](./REVISAO-HEAD-89c2c87.md) e [`REVISAO-HEAD-99f499b.md`](./REVISAO-HEAD-99f499b.md)):

| Item | Estado em `b701f07` | Estado atual em `HEAD` |
|---|---|---|
| **P03 (`ARCHITECTURE.md`)** | Desatualizado (`String`/`Hash`/`ZSet`) | **Corrigido** (atualizado para `v0.13.0` e `UNLINK` parcial alinhado ao código) |
| **P04 (`UNLINK`)** | Síncrono (`keys::del`) | **Parcialmente corrigido:** `UNLINK` usa worker `crab-lazyfree` para objetos compostos com `element_count() > 64`; `String`/spill/objetos `<= 64` e `FLUSHDB`/`FLUSHALL` seguem síncronos |
| **P09–P11, P13, P16–P18, P23 (`README.md`)** | Recorte otimista na tabela AWS / `7 SIGKILL` | **Corrigido** (faixas `[mín–máx]`, derrotas MGET 250–1000w / E3 500w, notas E4/E6/E7/E8, `3+4` SIGKILL, stress 30s, links para prod-pains / T10 / T21-fix / Wave 2) |
| **`T03`, `T09`, `T19`, `T20`, `T21`, `T23`** | Sem medição | **Medidos** em `docs/validation/2026-12-03-prod-pains/REPORT.md` (`b701f07`). T21 **re-medido** após rewrite WAL em `docs/validation/2026-12-04-t21-bgsave-fix/REPORT.md` (P99 `17,3→2,47 ms`, máx `1069→20 ms` — atenuado, não eliminado; recovery `1153→1399 ms` pior) |
| **`T10` (Hash gigante `UNLINK`)** | Sem medição | **Parcialmente medido e versionado** em `docs/validation/2026-12-04-t10-unlink/` (`300k` campos, não `1M`) |
| **`T01`, `T05`, `T13`, `T16`** | Sem medição | **Medidos em escala reduzida** em `docs/validation/2026-12-04-prod-pains-wave2/REPORT.md` (T01 = 500k chaves, não 5M; T01 default ainda bloqueia) |
| **Prioridade 1 AWS + 12/23 `T*` intocados** | Aberto | **Ainda aberto:** T02, T04, T06–T08, T11, T12, T14, T15, T17, T18, T22; T01/T10 abaixo da escala original; T21 local 150k chaves (não 8–16 GiB + THP); AWS sem burst / `N≥11` / Redis `--io-threads` / E2 pós-fix / E4 Lua lease / E6 4 braços / E7 reclaim |
