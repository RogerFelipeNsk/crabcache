# CrabCache — Validação T5 (`FLUSHALL ASYNC` / `FLUSHDB ASYNC` e `UNLINK` de String grande)

- **Data:** `2026-12-19`
- **Base:** `origin/main` @ `1b17e1f` (branch `feat/lazyfree-complete`)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`
- **Máquina:** Apple M1 Pro, macOS 27.2.1, `--release`
- **Comandos:**
  - latência: `cargo test --release --test lazyfree_unlink -- --nocapture` (teste `t5_flushall_async_vs_sync_get_latency_with_one_million_keys`)
  - RSS: `cargo nextest run --release --test lazyfree_rss --no-capture`, repetido 6 vezes (binário real, um processo novo por modo); as 5 primeiras com janelas de 4 s e 10 s, a 6.ª com 3 s
- **Arquivos:** [`before.txt`](before.txt) (código de `origin/main`, onde `ASYNC` era síncrono), [`after.txt`](after.txt), [`rss-runs.txt`](rss-runs.txt), [`sha256sums.txt`](sha256sums.txt)

## 1. Latência: 1M de chaves, `GET` concorrente em uma chave quente por shard

1M de `SET` (valor de ~56 B, `used_memory` 112 MB), `--threads 4 --shards 16`, 2 clientes em loopback fazendo `GET` em 16 chaves quentes (uma por shard) durante o flush.

| | `FLUSHALL SYNC` | `FLUSHALL ASYNC` antes (`before.txt`) | `FLUSHALL ASYNC` depois (`after.txt`) |
|---|---:|---:|---:|
| comando (`cmd`) | 41,26 ms | 37,47 ms | **0,08 ms** |
| pior `GET` durante o flush | 41,19 ms | 37,40 ms | **2,13 ms** |
| `GET` P50 | 37,5 µs | 48,6 µs | 42,0 µs |
| `GET` P99 | 67,1 µs | 83,8 µs | 103,5 µs |
| `used_memory` quando o comando volta | 0 | 0 | 0 |
| tempo até o worker terminar de liberar | 45,1 ms | 41,6 ms | 36,8 ms |

Leitura honesta:

- Antes da mudança, `ASYNC` demorava o mesmo que `SYNC` (37 ms contra 40 ms): era aceito e executado de forma síncrona. O teste novo falha nesse código, com a mensagem `FLUSHALL ASYNC (37.47ms) must return at least 2x faster than FLUSHALL SYNC (39.54ms)` (`before.txt`).
- **O P99 não mostra o ganho.** O bloqueio atinge algumas dezenas de pedidos entre ~15 mil, então fica abaixo do percentil 99. O que muda são o tempo do comando e o pior `GET`. O P99 do `ASYNC` ficou ligeiramente maior (104 µs contra 67 µs); com 1 execução isso é ruído, e a thread `crab-lazyfree` disputa CPU com os clientes durante a liberação.
- O pior `GET` de 2,13 ms no `ASYNC` ainda é um bloqueio, menor que o de 41 ms. Não investiguei a origem; a troca de cada shard sob o lock e a liberação concorrente são candidatas.
- **Uma execução só.** Os números de latência vêm de uma execução por modo.

## 2. RSS (binário real, 5 execuções por modo)

As colunas `RSS` impressas em `before.txt` e `after.txt` vêm do processo de teste, que usa o alocador do sistema e reaproveita as páginas do flush anterior; **não usar**. A medição válida está em `rss-runs.txt`: um processo novo `crabcache` por modo, 1M de chaves, `ps -o rss=` no filho.

| execução | `ASYNC`: ocioso / após tráfego leve | `SYNC`: ocioso / após tráfego leve |
|---:|---:|---:|
| 1 | 109 / 42 MB | 44 / 44 MB |
| 2 | 15 / 15 MB | 53 / 53 MB |
| 3 | 51 / 51 MB | 3 / 3 MB |
| 4 | 3 / 3 MB | 36 / 36 MB |
| 5 | 41 / 41 MB | 109 / 89 MB |

(RSS cheio: 107–109 MB. "Ocioso" é medido até 4 s depois do comando; "tráfego leve" são 3.200 `SET`+`DEL` em 16 conexões.)

- O 6.º par de execuções (versão final do teste, janelas de 3 s; as duas últimas linhas de `rss-runs.txt`) não mostrou queda alguma nos dois modos: 109 MB antes e 109–110 MB depois. O RSS **pode cair** nos dois modos, mas **a variação é grande** (3 a 109 MB sobrando de 109 MB). O mimalloc só devolve ao SO a página liberada por outra thread quando a thread dona volta a alocar (`src/main.rs:15`); num servidor parado parte do RSS fica retida e `ASYNC` não é pior que `SYNC` nessas amostras. 5 amostras por modo não bastam para dizer qual dos dois devolve mais.
- Por isso o teste `tests/lazyfree_rss.rs` afirma só `used_memory == 0` quando o comando volta e imprime o RSS sem afirmar nada sobre ele. Uma primeira versão afirmava que o RSS não crescia e falhou por 1 MB de jitter (109 → 110 MB) na suíte completa; a asserção era inválida e foi removida.
- **Consequência para o critério "o RSS cai depois":** está medido, mas não é garantido, e `FLUSHALL ASYNC` não devolve memória ao SO de forma mais confiável que `SYNC`.

## 3. Correção e interação com WAL/snapshot

Testes em `tests/lazyfree_unlink.rs` e `tests/differential.rs`, todos passando:

- `flush_async_empties_at_once_and_frees_every_type_in_the_background`: `DBSIZE`, `used_memory`, `KEYS`, `EXISTS` zerados quando o `OK` chega; uma chave nova funciona logo em seguida; depois `lazy_free_counts` fecha (`enqueued == freed`); `FLUSH` sem opção e com `SYNC` não enfileiram nada.
- `unlink_hands_large_strings_to_the_background_but_not_small_ones`: `UNLINK` de 100 KiB e de 64 KiB vai ao worker, 1 KiB não, `DEL` nunca.
- `flushall_async_is_not_resurrected_by_wal_replay_or_by_an_older_snapshot`: `SAVE` com 500 chaves, mais 100 no WAL, `FLUSHALL ASYNC`, 1 chave nova, reinício: só a chave nova existe.
- `flushall_async_during_bgsave_keeps_the_point_in_time_snapshot`: o `BGSAVE` que já estava rodando guarda o keyspace como era (30.001 chaves) mesmo com o `FLUSHALL ASYNC` no meio.
- `flush_variants_match` (diferencial contra Redis 8.10.2): `FLUSHALL`/`FLUSHDB` com e sem `ASYNC|SYNC`, em minúsculas, e as opções inválidas devolvem exatamente a mesma resposta, em RESP2 e RESP3.

## 4. Limitações

- Com Tiered Storage, `truncate_all` (remoção dos arquivos de spill) continua síncrono dentro do `FLUSHALL ASYNC`. Entradas em spill no `UNLINK` também.
- Pela leitura do código (não reproduzida em teste), existe uma janela antiga, que esta mudança não cria: entre o esvaziamento dos shards e o `truncate_all`, uma escrita que dispare spill poderia ter o segmento apagado junto. Não corrigida aqui.
- A fila do worker é ilimitada: se vários flushes enormes forem enfileirados mais rápido do que o worker libera, a memória real fica acima de `used_memory` até ele alcançar.
- O RSS do processo depende do alocador e do tempo; ver seção 2.
