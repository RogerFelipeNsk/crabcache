# CrabCache — Artefato Oficial de Validação T10 (`UNLINK` Lazy-Free vs `DEL`)

- **Data:** `2026-12-04`
- **Branch base / `HEAD`:** `main` (`559cd27b667241dbad6a48bc8e0fce3eec793d0c`)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **OS / Arch:** `Darwin 27.2.0 arm64`
- **CPU:** `Apple M1 Pro` (`10` CPUs)
- **Binário de teste compilado (`--release`):** `target/release/build/crabcache/d2c5eb6590fbf2a8/out/lazyfree_unlink-d2c5eb6590fbf2a8` (`6,972,016` bytes, SHA-256 `5b61d00b6cf58d6ce1e43c2c4dfd55120684e404749789c82e86cbb714cf122a`)
- **Comando executado:** `cargo test --release --test lazyfree_unlink -- --nocapture` (`run.txt`)
- **Veredito da suíte:** **PASS** (`3 passed; 0 failed; 0 ignored` em `4.09s`)

## 1. Resultados Medidos — T10 (`300k` campos no mesmo shard que `hot:k`)

O teste `t10_unlink_vs_del_huge_hash_same_shard_hot_get_latency` mede a latência do comando (`DEL` vs `UNLINK`) sobre um hash de `300,000` campos alocado no **mesmo shard** da chave `hot:k`, enquanto 2 clientes paralelos executam `GET hot:k` continuamente em loopback (`127.0.0.1`, `--threads 4 --shards 16`).

Números registrados em [`run.txt`](run.txt):

| Operação | Latência do Comando (`cmd`) | `GET hot:k` P99 (ms / us) | `GET hot:k` P50 (us) | `GET hot:k` Máx (ms / us) | Amostras `GET` |
| --- | ---: | ---: | ---: | ---: | ---: |
| `DEL` (síncrono) | **22.994 ms** | **22.940 ms** (`22,940.3 us`) | `89.1 us` | **22.957 ms** (`22,957.1 us`) | `145` |
| `UNLINK` (lazy-free) | **0.064 ms** | **0.057 ms** (`56.6 us`) | `26.7 us` | **0.078 ms** (`78.0 us`) | `1,512` |

### Ordem de Grandeza (sem canonizar um único run)

Os números exatos oscilam entre execuções locais (por exemplo, na execução imediatamente anterior com o mesmo binário e `HEAD`, observamos `DEL cmd = 24.267 ms` / `GET P99 = 24.227 ms` vs `UNLINK cmd = 0.073 ms` / `GET P99 = 0.064 ms`). Portanto, o resultado auditável não é uma constante decimal fixa de um único run, e sim a **mudança de ordem de grandeza**:

- **Latência do comando (`DEL` → `UNLINK`):** `~20+ ms → ≪ 1 ms` (`22.994 ms → 0.064 ms` no run registrado, ~`359x` menor).
- **Latência de cauda do vizinho no mesmo shard (`GET hot:k` P99):** `~20+ ms → ≪ 1 ms` (`22.940 ms → 0.057 ms` no run registrado, ~`405x` menor), eliminando o bloqueio do lock do shard durante a liberação de memória.
- **Latência máxima observada (`GET hot:k` max):** `22.957 ms → 0.078 ms` (~`294x` menor).

Demais testes funcionais da suíte [`tests/lazyfree_unlink.rs`](../../../tests/lazyfree_unlink.rs):
- `unlink_all_types_watch_multi_exec_wal_and_immediate_accounting`: **PASS**
- `unlink_bgsave_preserves_preimage_while_dropping_live_memory`: **PASS**

## 2. Notas de Escopo e Limitações (Transparência)

1. **Escala do hash (`300k` vs `1M`):** o cenário T10 original previa um hash com **`1,000,000` (`1M`)** campos. O teste de integração em `tests/lazyfree_unlink.rs` utiliza **`300,000` (`300k`)** campos (`FIELDS = 300_000`), suficiente para demonstrar o desbloqueio do shard e a mudança de ordem de grandeza (`~20 ms → ≪ 1 ms`), mas menor que o alvo de `1M` campos.
2. **`UNLINK` é *lazy-free* parcial:** conforme documentado no código (`LAZY_FREE_THRESHOLD = 64`), apenas **objetos compostos com `element_count() > 64`** (Hash, List, Set, ZSet, Stream) são enviados para a thread dedicada `crab-lazyfree` (canal `mpsc` ilimitado).
   - `String` (de qualquer tamanho), entradas em *spill*, objetos compostos com `<= 64` elementos e comandos `FLUSHALL` / `FLUSHDB` continuam sendo liberados de forma **síncrona** (*inline*).
3. **Contabilização imediata vs RSS:** `used_memory` é abatido imediatamente quando a chave é removida do shard; o RSS do processo só cai após a thread `crab-lazyfree` concluir o `drop` dos objetos enfileirados.
