# Revisão independente de `main` (`ced8b05`) — o que o auditor aceita

- **Commit:** `ced8b05a76198ce34a3116e533b730e65d01041b` (`docs(audit): commit critical benchmark audit, independent verification, and updated graph`)
- **Data da revisão:** `2026-12-03`
- **Critério:** as cinco entregas listadas para validação, confrontadas com `src/`, testes, `README.md`, `ARCHITECTURE.md` e artefactos SHA-256. Números de marketing não contam sem reprodução ou relatório versionado.
- **Reprodução nesta máquina:** `cargo test --release --test lazyfree_unlink -- --nocapture` → **3/3 PASS** (4,10 s). SHA-256 de `docs/validation/2026-12-03-prod-pains/` → **OK**.

**Veredito:** a main **não fecha** a auditoria crítica. Fecha transparência da tabela AWS no README, fecha um lazy-free **parcial** (hash grande, não Redis-completo) e fecha uma bateria local honesta de 6/23 dores. Dois documentos oficiais (`ARCHITECTURE.md`, `VERIFICACAO.md`) descrevem o `UNLINK` de um tree **anterior** ao merge.

---

## 1. Entrega 1 — Auditoria + verificação independente

| Artefacto | Veredito | Motivo |
|---|---|---|
| `RELATORIO.md` (`P01`–`P30`, `T01`–`T23`) | **CONFIRMA** como diagnóstico do tree pré-remediação | Continua tecnicamente sólido. Não foi reescrito após os merges. |
| `VERIFICACAO.md` | **CONFIRMA** como verificação do `RELATORIO` original; **REFUTA** como descrição de `HEAD` | Foi commitado **depois** de `deefff8` / `d5685aa` / `ca7db5e`, mas ainda afirma `P03` (ARCHITECTURE só String/Hash/ZSet), `P04` (`UNLINK` → `keys::del`) e `T01`–`T23` **23/23 lacunas**. Isso era verdade no snapshot auditado; é falso em `ced8b05`. |

`VERIFICACAO.md` §2: *«Nenhum desses 23 cenários … possui hoje evidência executada e versionada»*. Em `HEAD` existem evidências versionadas para `T03`, `T09`, `T10` (teste, não o relatório de prod-pains), `T19`, `T20`, `T21`, `T23`.

Não use `VERIFICACAO.md` como checklist do estado actual.

---

## 2. Entrega 2 — Transparência em docs (`ARCHITECTURE` v0.13.0 + README)

### README — **CONFIRMA** (com um furo de descoberta)

A tabela AWS agora tem:

- faixas `[mín–máx]` em E1 seq 500w, MGET 100w, E3 250w/500w, E4 1000w;
- células **Redis vence na mediana**: E1 MGET 250/500/1000w e E3 500w;
- E4 admite Redis `178,5k` vs `158,7k` req/s e API desigual (`SW.GET` vs `GET`+TTL sem Lua lease);
- E6 admite CrabPack acoplado, WAL `508,7` vs AOF `194,0` MiB, recovery `2.084` vs `1.272` ms;
- E7 admite reclaim de RAM **não medido**;
- E8 admite empate Lambda P99 `~1,4 ms` e `10` vs `0` cold starts;
- nota de burst `c7g.xlarge`, `N=3`, Redis **sem `--io-threads`**;
- E2 backlog `v0.8.0` / `--tcp-backlog 4096` na `v0.8.1` **sem reexecução AWS**;
- hardening separado em `3` SIGKILL (`quick`) + `4` (`soak-5m`, `157,6 s` de cluster em `230,3 s` totais).

**Furo:** o README **não liga** `docs/validation/2026-12-03-prod-pains/` nem o T10. A bateria mais honesta do dia (Redis ganha T09, cauda T21, `GET_P16`) ficou fora da vitrine. `CHANGELOG.md` `[0.13.0]` também não menciona lazy-free nem prod-pains.

### ARCHITECTURE — **PARCIAL / REFUTA no ponto que a auditoria pediu**

`P03` (tipos / WATCH / Lua / ACL / repl / cluster) foi actualizado no corpo do documento.

`P04` **não**. Duas frases em `HEAD` ainda mentem sobre o código:

- L156: *«Já `UNLINK` é mapeado para o mesmo handler síncrono de `DEL` (`keys::del` …)»*
- L218 (lacunas): *«`UNLINK` despacha para `keys::del` … sem fila lazy-free»*

Código em `ced8b05`: `src/commands/mod.rs` mapeia `b"UNLINK"` → `keys::unlink`; `keys.rs` chama `delete_keys(..., lazy: true)` e, para `Object` com `element_count() > 64`, `Db::lazy_free` no worker `crab-lazyfree`.

«Transparência total» falha no sítio exacto em que o código mudou.

---

## 3. Entrega 3 — UNLINK lazy-free real (`P04` / `T10`)

### O que é real — **CONFIRMA**

- Thread dedicada `crab-lazyfree`, `mpsc::unbounded_channel<Object>`, `drop` fora do mutex do shard.
- `DEL` continua síncrono (`lazy: false`).
- Teste `tests/lazyfree_unlink.rs`: hash enorme no mesmo shard que `hot:k`, `WATCH`/`MULTI`/`EXEC`/WAL, e preimage de `BGSAVE`. **3/3 PASS** em `--release` nesta revisão.

Reprodução independente (esta máquina, `--release --nocapture`):

```
T10 (300000 hash fields, same shard as hot:k):
	DEL   : cmd=23.910 ms | GET samples=143 | P50=89.0 us | P99=23824.8 us | max=23874.3 us
	UNLINK: cmd=0.069 ms | GET samples=1518 | P50=26.4 us | P99=58.7 us    | max=91.9 us
```

A ordem de grandeza da headline (`~22 ms → ≪1 ms` no comando; GET P99 no mesmo shard deixa de ir a ~22 ms) **confirma**. Os números exactos citados na entrega (`21,9 ms → 0,145 ms` / GET P99 `0,093 ms`) **não estão** em `docs/validation/`; são um run. Aqui o comando UNLINK foi `0,069 ms` e o GET P99 `0,059 ms`. Não use a headline como constante.

### O que não é Redis lazy-free — **PARCIAL**

`delete_keys` com `lazy=true`:

1. **Strings** (`lookup` / `remove_at`): `drop(entry)` **inline**, sempre. UNLINK de value grande **não** é lazy.
2. **Spill:** `remove_spilled` inline.
3. **Object** com `element_count() ≤ 64`: `drop(obj)` inline.
4. **Object** com `element_count() > 64`: enqueue. Threshold alinhado à ideia do Redis (`LAZYFREE_THRESHOLD` 64), não ao comportamento completo.
5. `FLUSHALL` / `FLUSHDB` → `keys::flush`, **sem** lazy-free.
6. Fila **unbounded**; sem backpressure. Storm de UNLINK de hashes grandes pode crescer RAM no worker.
7. `Shard::remove_object_at` faz `self.used -= obj.mem()` **antes** do `drop` no worker. `used_memory` cai na hora; RSS pode ficar alto até o worker drenar. Não há equivalente público a `lazyfree_pending_objects` na vitrine.

T10 original pedia hash de **1M** campos. O teste usa **300k**. Suficiente para provar o mecanismo; não esgota o cenário de produção.

---

## 4. Entrega 4 — Bateria local de dores (`T03`, `T09`, `T19`, `T20`, `T21`, `T23`)

### Integridade — **CONFIRMA**

`docs/validation/2026-12-03-prod-pains/sha256sums.txt` verifica:

- `REPORT.md` SHA-256 `dfc04dada522a9fb906ed50af89e90f7323f4831a8207cc3a645cc81ad00a612` — **OK**
- `summary.json` — **OK**

O relatório é honesto: Redis ganha onde ganha.

### Fairness / alcance — **PARCIAL**

| Ponto | Facto |
|---|---|
| Commit do binário | `git_commit` = `b701f07` (merge charts-v013), **antes** de `d5685aa` (lazy-free). T21/T03 **não** exercitam o UNLINK novo. Aceitável para esses T*, desde que não se venda como bateria pós-unlink. |
| Path do binário | `binary_relpath` aponta para worktree `crabcache-prod-pains`, SHA `580dfac6…`. Não é o binário de `ced8b05`. |
| Plataforma | Darwin arm64 loopback, Redis Homebrew `malloc=libc`. Microbench local, não capacidade de produção (o próprio `P22`). |
| T03 | Isolamento `GET key:B` P99 **0,279 ms** só com `--threads 4 --io-conns-per-thread 1`. Default (`32`) **53,160 ms** P99 — mesmo padrão de bloqueio do Redis single-thread (~51 ms). A vitória é de configuração, não do default. |
| T09 | **Redis tuned vence** mediana RPS (`1.015k` vs `897k`); CrabCache P99 **11,3 ms** vs Redis **2,55 ms**. |
| T19 | TLS local; Redis `--tls-port` funcionou. Overhead CrabCache GET TLS **−14,3%** RPS. |
| T20 | Pack recusou prefixos incompressíveis (`compressed_keys=0`). Controlo ASCII hex comprimiu 10k/10k. Honesto. |
| T21 | **Redis vence** cauda durante BGSAVE (P99 **2,500** vs **17,258 ms**; máx **8,8** vs **1069 ms**), RSS (**216** vs **625 MiB**), snapshot, AOF e recovery (**374** vs **1153 ms**). CrabCache vence ops/s 80/20 (`626k` vs `581k`). Isto contradiz qualquer leitura simplista de «forkless = latência livre». **Não está no README.** |
| T23 | `GET_P16`: Redis default **vence** (`0,941×`). `--io-threads 4` piora Redis em P=16 e ajuda em P=64. Útil; ainda é loopback. |
| T10 | **Não** está nesta bateria. Só o teste Rust. |

**T\* ainda abertos (17/23):** T01, T02, T04–T08, T11–T18, T22 (KEYS 5M + vizinho P99, BGSAVE 8–16 GiB+THP, rehash 2²⁴, `tc netem`, PUBLISH fan-out cluster, TLS em carga real, Dragonfly/KeyDB, AWS com NIC sem burst, etc.).

---

## 5. Entrega 5 — Checks finais pós-merge

| Check | Nesta revisão |
|---|---|
| `lazyfree_unlink` 3/3 `--release` | **CONFIRMA** (reproduzido) |
| `fmt` / `clippy -D warnings` / `report-read-analysis --check` / `gen-charts-v013 --check` / unittest 9/9 / `graphify update` / worktrees limpos | **não reexecutados** — não atesto |

Worktree `crabcache/` em `main...origin/main` no instante da revisão; esta nota (`REVISAO-HEAD-ced8b05.md`) é posterior ao commit.

---

## 6. Estado dos pontos originais em `ced8b05`

### Fechados ou materialmente reduzidos

| ID | Estado |
|---|---|
| P03 (ARCHITECTURE tipos / WATCH / Lua / …) | **Fechado no texto de tipos.** Residual: UNLINK nas lacunas (P04). |
| P08–P11, P13, P16–P18, P29 (README cherry-pick AWS) | **Fechados** na tabela + notas. |
| P23 (7 SIGKILL / soak 30s) | **Fechado** (3+4 e soak-5m vs stress 30s). |
| P04 / T10 | **Parcialmente fechados** no código + teste; docs oficiais ainda dizem o contrário. |
| T03, T09, T19, T20, T21, T23 | **Parcialmente fechados** em loopback, com Redis a ganhar várias células. |

### Continuam abertos (Prioridade 1 da auditoria original)

- P12 / E2: sem reexecução AWS pós `--tcp-backlog 4096`.
- P19: Redis AWS ainda sem braço `--io-threads 4 --io-threads-do-reads yes`.
- P20–P21: `c7g.xlarge` burst + `N=3`.
- P17 / E7: reclaim de RAM não medido.
- P13 / E4: Redis ainda sem Lua lease.
- P16 / E6: persistência ainda misturada com CrabPack na única corrida AWS.
- T01–T02, T04–T08, T11–T18, T22.

---

## 7. O que o auditor manda corrigir antes de chamar isto «validado»

1. **Corrigir `ARCHITECTURE.md` L156 e L218** para o comportamento real (`keys::unlink`, threshold 64, strings/spill/FLUSH síncronos). Sem isto, a transparência da entrega 2 está **quebrada**.
2. **Datar `VERIFICACAO.md`** como verificação do tree pré-`d5685aa`/`deefff8`, ou republicá-la contra `HEAD`.
3. **Ligar** `docs/validation/2026-12-03-prod-pains/` no README (e a derrota T21 na cauda do BGSAVE). Esconder a bateria honesta depois de a correr é o mesmo viés que a auditoria original criticou.
4. Não vender UNLINK como «lazy-free Redis-completo». É **objectos grandes**; strings grandes e `FLUSH*` continuam no caminho do comando.
5. Não tratar T03 default como isolamento multi-core: o default `--io-conns-per-thread 32` **não** isola Lua longo.

Até (1) e (2), a main tem código melhor do que os docs que o auditor foi chamado a validar.
