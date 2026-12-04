# Revisão independente de `main` (`99f499b`) — revalidação pós-T10/CI/BGSAVE/Wave 2

- **Commit:** `99f499b9779a9d5354a8dab9aecb0c4473655aa5`
- **Anterior auditado:** `89c2c87` (`REVISAO-HEAD-89c2c87.md`)
- **Critério:** artefactos SHA-256, `src/`, reprodução de T10. Não reexecutei T21 nem Wave 2 (minutos de carga).
- **Reproduzido aqui:** `cargo test --release --test lazyfree_unlink -- --nocapture` (3/3 PASS); `python3 scripts/gen-charts-v013.py --check`; `python3 scripts/report-read-analysis.py --check`. SHA-256 de T10, T21-fix, Wave 2 e prod-pains 2026-12-03: **OK**.

**Veredito:** o pedido de **versionar T10** e **meter `gen-charts-v013 --check` no CI** fechou. O fix de BGSAVE **existe no código** e o relatório local mostra ordem de grandeza melhor (P99 `17,3 → 2,47 ms`, máx `1069 → 20 ms`). **Não** aceito a headline de merge «eliminate … stall» nem o `git_commit: 559cd27` como identidade do binário. O README de `HEAD` ainda descreve o T21 de `b701f07` (`17,3 ms` / `1.069 ms`) e **não liga** os artefactos de 2026-12-04.

---

## 1. T10 versionado — **CONFIRMA** (pedido do auditor)

`docs/validation/2026-12-04-t10-unlink/{REPORT.md,run.txt,sha256sums.txt}`:

| | Artefacto | Reprodução nesta revisão (`99f499b`) |
|---|---|---|
| `DEL` cmd | 22.994 ms | 22.431 ms |
| `UNLINK` cmd | 0.064 ms | 0.070 ms |
| GET P99 | 22.940 → 0.057 ms | 22.313 → 0.060 ms |
| Suíte | 3/3 em 4.09 s | 3/3 em 4.13 s |

Ordem de grandeza **confirma**. O relatório **não** canoniza `21,9 ms` e admite 300k ≠ 1M e lazy-free parcial. Correcto.

`git_commit` `559cd27` é o pai do commit que *grava* o artefacto (`f282a88`). Para T10 o código do teste não mudou nesse commit — aceitável.

---

## 2. CI `gen-charts-v013 --check` — **CONFIRMA**

`.github/workflows/ci.yml` L39–40: job lint corre `python3 scripts/gen-charts-v013.py --check`. Reproduzido localmente: **OK**.

---

## 3. Fix T21 BGSAVE / WAL — **PARCIAL**

### Código — **CONFIRMA** o mecanismo

- `Persist::wal` é `RwLock<Option<Arc<Wal>>>`; `wal_handle()` clona o `Arc` e larga o lock (`src/persistence/mod.rs` L445–447).
- `save_with_compaction` faz `rotate_for_snapshot()` **antes** do snapshot e `purge_pre_segments` se o snapshot gravar (`L240–265`).
- `Wal::compact` / `compact_pre_file` lê em chunks de 256 KiB (`read_frames` + `buf.drain`); **não** há `sync_channel` nem `read_to_end` do WAL inteiro.
- Compactação corre fora da thread `crabcache-wal` (no caminho de `run_requested_save`).

Isto é um fix real da contenção descrita (lock/WAL writer saturado durante `compact`+`fsync`).

### Relatório `2026-12-04-t21-bgsave-fix` — **PARCIAL**

SHA-256 **OK**. Números internos consistentes com `summary.json`.

| Métrica | `2026-12-03` (b701f07) | `2026-12-04` (relatório) | Redis 2026-12-04 |
|---|---:|---:|---:|
| P99 durante BGSAVE | 17.258 ms | **2.467 ms** | 3.579 ms |
| Máx durante BGSAVE | 1068.970 ms | **20.023 ms** | 6.851 ms |
| Duração BGSAVE | 1160.3 ms | 317.7 ms | 195.2 ms |
| RSS pico | 625.2 MiB | 237.9 MiB | 215.4 MiB |
| ops/s 80/20 | 625 863 | 773 559 | 615 306 |
| Recovery | **1152.8 ms** | **1399.5 ms** | 295.7 ms |
| WAL dir fim | 225.84 MiB | 285.20 MiB | 26.96 MiB AOF |

**O que o auditor aceita:** o stall de ~1 s saiu; P99 caiu ~7×; RSS caiu ~62%. Coerente com deixar de reler/reescrever o WAL sob o lock do writer.

**O que recusa ou reduz:**

1. **Proveniência.** `git_commit` = `559cd27` (docs residuals). O WAL foi commitado em `c3bcd74`. Binário `~/…/crabcache-bgsave-fix/target/release/crabcache` SHA `bbcb4813…` — worktree suja, não o tree de `559cd27`.
2. **«Eliminate stall».** Máx ainda **20 ms** vs Redis **6,85 ms**. Duração BGSAVE ainda **318 vs 195 ms**. Não eliminou; atenuou.
3. **«Supera Redis no P99 durante BGSAVE».** Redis P99 no run novo é **3,579 ms**; no run de 3/12 era **2,500 ms**. A vitória é contra um Redis mais lento no mesmo dia, não contra o baseline anterior. CrabCache 2,467 ≈ Redis antigo 2,500.
4. **Tabela antes/depois omite regressões:** recovery **1153 → 1399 ms** (+21 %) e WAL dir **226 → 285 MiB**. Estão na tabela vs Redis, **não** na tabela de delta. Mesmo viés de recorte.
5. **Não reproduzido** nesta revisão. Loopback Darwin, `malloc=libc`, 150k×512 B — não é BGSAVE 8–16 GiB + THP (T21 original).

---

## 4. Wave 2 (`T01`, `T05`, `T13`, `T16`) — **PARCIAL** (honesto, escala menor)

SHA-256 **OK**. Harness `scripts/bench-prod-pains-wave2.py`. Mesmo defeito de `git_commit: 559cd27` com **outro** binário (`d6e0da33…`, worktree `crabcache-pains-wave2`, 5 630 840 B ≠ 5 632 776 B do T21-fix). Dois SHA, um commit-label.

| ID | O que o relatório mostra | vs T\* original | Veredito |
|---|---|---|---|
| T01 | KEYS **500k** (não 5M) + LRANGE 200k. Default bloqueia; spread (`io-conns-per-thread 0`) baixa P50 mas KEYS ainda P99 **12,6 ms** / máx **18,9 ms**. Redis máx **48,9 / 65,5 ms**. | Escala 10× abaixo | **Parcial.** Isolamento default **não** existe (igual T03). KEYS continua global. |
| T05 | Zipf α=0,99 real (`bisect` sobre CDF). `maxmemory 64mb`, used_memory 64,00. CC **1,21–1,33×** RPS vs Redis; RSS CC **99–102** vs Redis **76**. 0 OOM. | Não é 1,2× RAM de dezenas de GiB | **Parcial.** Fair vs Redis default; RSS acima do cap. |
| T13 | CC pára aos **76 980 / 200k** GETs (`OUT_FLUSH` 64 KiB); Redis lê 200k, RSS **+211 MiB** (`client-output-buffer-limit 0 0 0`). | Footgun Redis default — comparação justa como dor | **Confirma** o fenómeno. Não é «mais rápido»; é contrapressão vs buffer ilimitado. |
| T16 | 2000 BLPOP: CC wake **28 ms** vs Redis **63 ms**; RSS **95,5 vs 43,6 MiB**. | Fan-in local, não cluster PUBLISH | **Parcial.** |

Não ligado no README.

---

## 5. Docs de `HEAD` vs código de `HEAD`

| Superfície | Estado |
|---|---|
| README L128 T21 | Ainda `17,3 ms` / `1.069 ms` / RSS 625, **explicitamente** `b701f07`. Verdadeiro para esse artefacto. **Falso como desempenho de `99f499b`.** Sem link T10, T21-fix, Wave 2. |
| `VERIFICACAO.md` §4 | Ainda «6/23 + T10 300k» e «17/23 abertos». Em `HEAD`: T01/T05/T13/T16 medidos → cerca de **11/23** tocados, **12** intocados. **Stale.** |
| `ARCHITECTURE.md` UNLINK | Continua alinhado (incl. `FLUSHDB`). Persistência **não** documenta rotate/purge do WAL. |
| Residuais 89c2c87 (T19–T23, GET_P16 0,941×, §2 «hoje») | Fechados em `559cd27`. |

---

## 6. T\* ainda abertos

T02, T04, T06, T07, T08, T11, T12, T14, T15, T17, T18, T22. T01/T10 em escala reduzida. T21 local 150k chaves, não 8–16 GiB. Prioridade 1 AWS intacta.

---

## O que o auditor manda corrigir (docs, barato)

1. README: linha **nova** (não substituir a de `b701f07`) para T21 pós-fix **e** Wave 2/T10, com P99 2,47, máx 20 ms, recovery 1 400 vs 296, RSS 238 vs 215, e links SHA-256.
2. Em T21-fix e Wave 2: gravar `git_commit` do tree que compilou o binário (ou SHA do binário + «dirty worktree»), não o pai de docs.
3. Tabela antes/depois T21: recovery e WAL dir. Sem recorte.
4. `VERIFICACAO.md` §4: 11 tocados / 12 abertos; T21-fix parcial.
5. Não usar «eliminate stall» no merge/README enquanto máx=20 ms.

Até (1), `HEAD` tem código e relatórios melhores do que a vitrine.
