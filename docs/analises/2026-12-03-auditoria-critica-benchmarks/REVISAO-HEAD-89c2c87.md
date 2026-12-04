# Revisão independente de `main` (`89c2c87`) — bloqueadores de `ced8b05`

- **Commit:** `89c2c875940bebdf4ac67f16145a4872f4743e44`
- **Pai:** `ced8b05` (revisão em `REVISAO-HEAD-ced8b05.md`)
- **Critério:** os 4 pontos bloqueadores da revisão anterior, contra `src/` e artefactos SHA-256. Números do README confrontados com `docs/validation/2026-12-03-prod-pains/REPORT.md`.
- **Reproduzido aqui:** `python3 scripts/report-read-analysis.py --check` e `python3 scripts/gen-charts-v013.py --check` — ambos OK. Unittest 9/9 e varredura de vazamentos **não** reexecutados.

**Veredito:** os 4 bloqueadores de documentação **fecharam**. A auditoria crítica **não** está fechada: Prioridade 1 AWS e 17/23 `T*` continuam abertos. Residuais abaixo não reabrem os bloqueadores.

---

## 1. `ARCHITECTURE.md` UNLINK — **CONFIRMA (fechado)**

`docs/ARCHITECTURE.md` L157 e L219 descrevem o código de `HEAD`:

- `UNLINK` → `keys::unlink` (`src/commands/mod.rs`);
- lazy só se `Object.element_count() > 64` (`LAZY_FREE_THRESHOLD` em `keys.rs`);
- worker `crab-lazyfree`, fila `mpsc` ilimitada;
- `String`, spill, objectos `<= 64` e `FLUSHALL` síncronos;
- `used_memory` abatido no `remove_object_at` antes do RSS.

Grep em `docs/ARCHITECTURE.md`: zero ocorrências de `keys::del` / «UNLINK é síncrono».

**Residual:** `FLUSHDB` também vai a `keys::flush` (síncrono) e não é nomeado; só `FLUSHALL`. Não muda o sentido.

---

## 2. `VERIFICACAO.md` datado + delta — **CONFIRMA (fechado)**

Cabeçalho fixa a tabela em `b701f07` (anterior aos merges de `ced8b05`) e aponta `REVISAO-HEAD-ced8b05.md`. Secção 4 lista P03 fechado, P04 parcial, README AWS/hardening fechado, T03/T09/T19/T20/T21/T23 medidos, T10 300k não 1M, Prioridade 1 + 17/23 `T*` abertos. Isto coincide com a revisão de `ced8b05` e com o código.

**Residual:** §2 ainda diz *«possui **hoje** evidência»* = nenhuma para T01–T23, e §3 ainda conclui 23/23 lacunas no presente. Só é correcto se o leitor vir o cabeçalho (`b701f07`). Quem aterrar na tabela P04 lê `UNLINK` → `keys::del` como se fosse `HEAD`. Não é o mesmo defeito de `ced8b05` (documento vendido como verificação de main); é risco de leitura.

---

## 3. README prod-pains — **CONFIRMA (fechado)**

Nova linha em `README.md` L128 liga `docs/validation/2026-12-03-prod-pains/REPORT.md` e o `RELATORIO.md`. Números vs relatório versionado (arredondamento a milhares / 1 casa):

| Claim no README | Relatório | |
|---|---|---|
| T19 TLS `604k`/`465k` vs `472k`/`435k` | `603622`/`465116` vs `471698`/`434783` | **CONFIRMA** |
| T20 `0/30k` incompressíveis | `compressed_keys=0` / 30 000 | **CONFIRMA** |
| T23 vs Redis `--io-threads 4` `1,16–1,75×` | `1.157×`–`1.753×` (SET_P16 / SET_P64 vs tunado) | **CONFIRMA** o intervalo vs tunado |
| T03 `0,28 ms` P99 só com `--io-conns-per-thread 1` | `0.279 ms` | **CONFIRMA** |
| T03 default `53,2` vs `51,3 ms` | `53.160` vs `51.326` | **CONFIRMA** |
| T09 `897k` vs `1,02M` Redis tunado | `896861` vs `1015228` | **CONFIRMA** |
| T21 ops/s `626k` vs `581k` | `625863` vs `581412` | **CONFIRMA** |
| T21 P99/máx BGSAVE `17,3` / `1.069` vs `2,5` / `8,8` | `17.258` / `1068.970` vs `2.500` / `8.843` | **CONFIRMA** |
| T21 RSS `625` vs `216`; recovery `1.153` vs `374` | `625.2` / `216.2`; `1152.8` / `374.0` | **CONFIRMA** |
| Darwin loopback, `b701f07`, `malloc=libc` | metadata do `summary.json` | **CONFIRMA** |

**Residuais (não bloqueiam):**

- Título `T19–T23` inclui **T22** (Dragonfly/KeyDB), que **não** foi medido.
- T23 no README só cita vitória vs Redis tunado; `GET_P16` vs Redis **default** (`0.941×`) fica no relatório (e já na tabela head-to-head).

---

## 4. Checks — **PARCIAL**

| Check | Nesta revisão |
|---|---|
| `report-read-analysis.py --check` | **CONFIRMA** (reproduzido) |
| `gen-charts-v013.py --check` | **CONFIRMA** (reproduzido) |
| unittest 9/9 | **não reexecutado** |
| varredura de vazamentos | **não reexecutada** |

---

## O que continua aberto (não era bloqueador de docs)

Prioridade 1 AWS (`c7g` sem burst, `N≥11`, Redis `--io-threads`, E2 pós-backlog, E4 Lua lease, E6 4 braços, E7 reclaim). T01, T02, T04–T08, T11–T18, T22. T10 só a 300k campos. UNLINK continua lazy-free **parcial**. T03 default continua a bloquear.

Os bloqueadores de `REVISAO-HEAD-ced8b05.md` §7 itens 1–3 estão cumpridos em `89c2c87`.
