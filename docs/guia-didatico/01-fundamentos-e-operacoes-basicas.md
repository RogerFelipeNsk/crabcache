# Guia Didático do CrabCache — Parte 1: Do Zero às Operações Básicas

> **Objetivo deste guia:** explicar de forma 100% visual e passo a passo o que acontece por baixo dos panos desde o momento em que você provisiona uma máquina até o instante em que uma aplicação conecta, escreve, lê, remove, expira e invalida dados no **CrabCache**.

---

## Mapa da Série Didática

- **Parte 1 (este documento):** Provisionamento, inicialização, conexão TCP/RESP, escrita (`SET`), leitura (`GET`), remoção (`DEL`), expiração (`EXPIRE`) e invalidação em massa (`PREFIX.DEL`).
- **Parte 2 *(próxima)*:** Gestão de Memória, Eviction (`LRU`/`LFU`), `--maxmemory-rss` e Compressão Transparente (**CrabPack v2**).
- **Parte 3 *(próxima)*:** Persistência *Forkless* (`.crab` + WAL), Anti-Stampede (`SW.SET`/`SW.GET`) e Tiered Storage (RAM → NVMe).
- **Parte 4 *(próxima)*:** Estruturas Avançadas (`Hash`, `List`, `Set`, `ZSet`, `Stream`), `PUB/SUB`, Transações (`MULTI`/`WATCH`), Lua 5.1 e ACLs Multi-Tenant.
- **Parte 5 *(próxima)*:** Alta Disponibilidade — Replicação *Forkless* (`Primary → Replica`) e **Cluster Mode** (16.384 slots, Gossip, `MIGRATE` e Failover Automático).

---

## 1. Provisionando a Máquina: Premissas Básicas

Antes de subir o CrabCache, vale entender **o que a máquina precisa** — e o que ela **não** precisa (especialmente comparado ao Redis).

### O que importa na máquina
1. **CPU (múltiplos núcleos são aproveitados nativamente):**
   - Diferente do Redis (que executa comandos em **1 única thread**), o CrabCache escala automaticamente conforme o número de núcleos (`--threads`, padrão = nº de vCPUs da máquina).
   - Uma máquina de **4 vCPUs** (ex.: `c7g.xlarge` na AWS) aproveita os 4 núcleos em paralelo com um único processo CrabCache.
2. **Memória RAM:**
   - **Sem reserva de 2× RAM para `fork()`:** no Redis, se você usa `BGSAVE` ou replicação, o Linux faz `fork()` com *Copy-on-Write* (CoW), exigindo frequentemente até **2× a RAM usada** sob escrita pesada e `vm.overcommit_memory = 1`.
   - O CrabCache é **100% *forkless***: você não precisa dobrar a RAM da máquina para tirar snapshots ou replicar dados.
3. **Rede e Kernel (Linux em produção):**
   - Para aguentar rajadas de conexões simultâneas, o SO deve permitir filas grandes de conexões pendentes:
     ```bash
     sudo sysctl -w net.core.somaxconn=65535
     ```
   - O próprio CrabCache já configura `--tcp-backlog 4096` por padrão via `TcpSocket` (evitando retransmissões de SYN em rajadas).

### Subindo o servidor (forma mais simples possível)

Via binário local:
```bash
crabcache --bind 127.0.0.1 --port 6379 --maxmemory 1gb --maxmemory-policy allkeys-lfu
```

Ou via Docker:
```bash
docker run -d --name crabcache \
  -p 127.0.0.1:6379:6379 \
  rogerfelipensk/crabcache:v0.12.0 \
  --bind 0.0.0.0 --maxmemory 1gb --maxmemory-policy allkeys-lfu
```

---

## 2. O Que Acontece Quando o CrabCache Inicializa (Boot)

Nos primeiros milissegundos após executar `crabcache`, o processo monta toda a arquitetura interna na memória antes de aceitar a primeira conexão:

```mermaid
flowchart TD
    A["1. Processo inicia (alocador global mimalloc)"] --> B["2. Lê flags CLI / env (porta, threads, maxmemory, etc.)"]
    B --> C["3. Cria o Db com 64 × threads Shards independentes"]
    C --> D["4. Inicializa subsistemas leves: Clock, PrefixRegistry, ACL, PubSub, LuaEngine"]
    D --> E["5. Abre listeners TCP (backlog 4096), TLS (opcional) e /metrics (opcional)"]
    E --> F["6. Sobe threads de I/O (thread-per-core) + tarefas de background (200ms)"]
    F --> G["7. Pronto para aceitar conexões na porta 6379"]
```

### Entendendo cada peça criada no boot
1. **Alocador `mimalloc`:**
   - Em vez de usar o `malloc` padrão do sistema operacional, o CrabCache usa `mimalloc` (da Microsoft), que reduz fragmentação de memória e devolve páginas livres mais rápido ao SO (especialmente no Linux).
2. **Shards (`64 × threads`):**
   - Imagine o banco em memória não como uma "caixa única gigante com 1 cadeado", mas como **várias gavetas independentes** (ex.: em 4 vCPUs, são **256 shards**, cada um com sua própria tabela hash e seu próprio `Mutex` super leve).
   - Por que isso é crucial? Quando a Thread 1 está escrevendo `user:10` no Shard 12, a Thread 2 pode ler `product:99` no Shard 204 **no mesmo nanossegundo**, sem esperar ninguém.
3. **Threads de I/O com ativação adaptativa (`--io-conns-per-thread`, padrão `32`):**
   - Cada thread de I/O tem seu próprio loop de eventos (`epoll` no Linux / `kqueue` no macOS).
   - Com poucas conexões (ex.: 1 a 32 clientes), o CrabCache concentra tudo em 1 thread para manter o cache L1/L2 da CPU quente e evitar custo de acordar threads ociosas.
   - Assim que passa de 32 conexões, ele ativa a 2ª thread, depois a 3ª, até usar todos os núcleos automaticamente.
4. **Tarefas de background (ticks de 200 ms):**
   - Um ciclo leve fora do caminho crítico cuida de: atualizar o relógio interno, limpar chaves expiradas (amostragem), atualizar o cache de RSS real do SO (`used_memory_rss`) e, se ligado, rodar o CrabPack.

---

## 3. Quando Uma Aplicação Conecta no CrabCache

Qualquer cliente Redis padrão (`redis-cli`, `go-redis`, `ioredis`, `redis-py`, `redis-rs`, `Jedis`) funciona diretamente porque o CrabCache fala **RESP2** e **RESP3** nativamente.

Veja o ciclo completo da primeira conexão até a resposta de um `PING`:

```mermaid
sequenceDiagram
    participant App as Aplicação (Cliente Redis)
    participant Acc as Accept Loop (TCP backlog 4096)
    participant IO as Thread de I/O (epoll/kqueue)
    participant Parser as Parser Incremental RESP
    participant Cmd as Executor de Comandos

    App->>Acc: 1. TCP Handshake (SYN / SYN-ACK / ACK)
    Acc->>IO: 2. Entrega o socket para uma Thread de I/O fixa
    Note over IO: A conexão vive nessa mesma thread até fechar (zero migração)
    App->>IO: 3. Envia "*1\r\n$4\r\nPING\r\n" (ou um lote em pipeline)
    IO->>Parser: 4. Lê bytes no buffer de entrada (respeitando limites de segurança)
    Parser->>Cmd: 5. Extrai comando + argumentos sem cópias desnecessárias
    Cmd->>IO: 6. Escreve "+PONG\r\n" no buffer de saída
    IO->>App: 7. Envia todas as respostas do lote em 1 único write()
```

### Dois detalhes que fazem diferença na prática
- **Pipelining + Batch Write:** se o cliente mandar 16 comandos de uma vez no mesmo pacote TCP, a Thread de I/O decodifica os 16, executa os 16 e devolve as 16 respostas em **uma única chamada de sistema `write()`**, reduzindo drasticamente syscalls e latência.
- **Autenticação e Protocolo:** se `--requirepass` ou ACLs estiverem configurados, a conexão começa não autenticada e só libera comandos após `AUTH <senha>` (ou `AUTH <user> <senha>` / `HELLO 3 AUTH <user> <senha>`).

---

## 4. Escrevendo Dados (`SET`): Como o Dado é Salvo na RAM

Suponha que sua aplicação envie:

```redis
SET user:42 '{"nome":"Ana","plano":"pro"}' EX 300
```

Veja exatamente o que o CrabCache faz em microssegundos:

```mermaid
flowchart LR
    K["Chave: user:42"] --> H["1. Hash rápido (aHash)"]
    H --> S["2. Seleciona Shard #i<br/>(hash & (N - 1))"]
    S --> L["3. Lock apenas do Shard #i<br/>(outros 255 livres)"]
    L --> A["4. Aloca 1 bloco contíguo:<br/>[key | value | TTL?]"]
    A --> E["5. Grava Entry de 16 bytes<br/>no bloco fixo (Chunked)"]
    E --> P["6. Atualiza índice hashbrown,<br/>used_memory e prefixo 'user:'"]
    P --> R["7. Libera lock e responde +OK"]
```

### Como o dado fica organizado na memória (e a diferença para o Redis)

No **Redis**, uma chave simples de string normalmente gera várias alocações separadas no heap: o nó da tabela hash (`dictEntry`), a string da chave (`sds`), o envelope do objeto (`robj`), a string do valor (`sds`) e, se tiver TTL, mais uma entrada numa segunda tabela hash (`expires`).

No **CrabCache**, o desenho foi feito para caber no cache da CPU:
1. **Metadado fixo (`Entry` = exatamente 16 bytes):**
   - Guarda ponteiro/tags compactas (tipo, se está comprimido, se tem TTL, relógio LRU/LFU).
   - As `Entry` ficam guardadas em **blocos fixos (`Chunked`)** — ou seja, nunca ocorre aquele "congelamento" de realocar e copiar um `Vec` gigante quando o cache cresce.
2. **Payload em 1 única alocação contígua:**
   - Chave (`user:42`), valor (`{"nome":"Ana","plano":"pro"}`) e o timestamp de expiração (`now + 300s`, **só alocado se a chave tiver TTL**) ficam colados lado a lado na mesma alocação.
   - Resultado: menos ponteiros, menos *cache misses* de CPU e muito menos overhead de memória por chave.
3. **Prefixo rastreado automaticamente:**
   - Ao ver `user:42`, o CrabCache extrai o prefixo `user:` (tudo até o primeiro `:`) e contabiliza chaves e memória desse prefixo em contadores locais do shard (sem contenção global!).

> **E se a chave já existir?**
> O CrabCache localiza a `Entry` existente no shard, libera o bloco antigo, grava o novo bloco, ajusta a diferença em `used_memory` (sem nunca perder a conta) e respeita modificadores como `NX` (só grava se não existir), `XX` (só grava se existir) e `KEEPTTL`.

---

## 5. Lendo Dados (`GET` e `MGET`)

Agora sua aplicação envia:

```redis
GET user:42
```

O caminho de leitura é ultra-curto:

```mermaid
flowchart TD
    G["GET user:42"] --> H["1. aHash('user:42') → Shard #i"]
    H --> L["2. Lookup na tabela hashbrown do Shard #i"]
    L --> F{"3. Encontrou Entry?"}
    F -- Não --> N1["Miss → responde nil ($-1)"]
    F -- Sim --> T{"4. TTL expirou OU<br/>geração do prefixo mudou?"}
    T -- Sim --> RM["Remove entrada (lazy cleanup)<br/>Miss → responde nil ($-1)"]
    T -- Não --> HIT["5. Atualiza clock LRU/LFU<br/>Copia bytes do valor no buffer RESP"]
    HIT --> OK["6. Responde '$28\\r\\n{...}\\r\\n'"]
```

### Repare na checagem dupla do passo 4
Antes de devolver o valor, o `GET` faz duas verificações em nanossegundos:
1. **Expirou por tempo (`TTL`)?** Se `now >= expires_at`, a chave é removida na hora e o cliente recebe `nil`.
2. **Foi invalidada por prefixo (`PREFIX.DEL`)?** Se a geração salva na chave for menor que a geração atual do prefixo `user:`, a chave também é tratada como inexistente na hora e limpa preguiçosamente!

### E no `MGET user:1 user:2 user:3`?
O CrabCache percorre as chaves solicitadas acessando apenas o shard correspondente de cada uma (nunca trava o servidor inteiro) e monta o array RESP de resposta na ordem exata pedida pelo cliente.

---

## 6. Removendo e Expirando Dados (`DEL`, `EXPIRE`, `TTL`)

### Remoção explícita (`DEL` / `UNLINK`)
```redis
DEL user:42
```
1. Calcula o shard de `user:42` e pega o lock apenas daquele shard.
2. Remove o índice da tabela `hashbrown`.
3. Faz `swap_remove` da `Entry` de 16 bytes no bloco `Chunked` (mantendo a memória compacta, sem buracos).
4. Libera a alocação do payload e subtrai o tamanho exato de `used_memory` e dos contadores do prefixo `user:`.
5. Responde `:1` (se existia) ou `:0` (se não existia).

### Expiração por tempo (`EXPIRE`, `PEXPIRE`, `TTL`, `PTTL`, `PERSIST`)
Como o CrabCache garante que chaves expiradas **nunca** sejam lidas e **não** fiquem ocupando RAM para sempre? Usando **duas estratégias combinadas** (assim como o Redis):

| Estratégia | Quando roda | O que faz |
|---|---|---|
| **Expiração Preguiçosa (*Lazy*)** | No momento de qualquer leitura/acesso (`GET`, `EXISTS`, `TTL`, etc.) | Se o prazo venceu, remove imediatamente e retorna como inexistente. Custo zero enquanto ninguém acessa. |
| **Expiração Ativa (*Background*)** | A cada tick (`expire_cycle` em background) | Amostra chaves com TTL nos shards e remove as vencidas automaticamente, liberando RAM mesmo que ninguém nunca mais leia aquela chave. |

---

## 7. Invalidando Dados em Massa (`PREFIX.DEL` vs `SCAN + UNLINK`)

Esse é um dos casos mais comuns em sistemas reais:
> *"O catálogo de menus mudou. Preciso invalidar as 50.000 chaves `user_menu:*` agora mesmo, sem travar o cache dos outros usuários."*

### Como acontece no Redis tradicional
No Redis, não existe remoção O(1) por prefixo. A aplicação precisa rodar um loop de `SCAN 0 MATCH user_menu:* COUNT 500` + `UNLINK ...` percorrendo todo o espaço de chaves.
- Complexidade: **O(N)** (proporcional ao total de chaves no banco).
- No nosso experimento na AWS (300k chaves, 100k em `user_menu:*`), isso levou **`307 ms`** e aumentou a latência das outras chaves durante a varredura.

### Como acontece no CrabCache (`PREFIX.DEL`)
No CrabCache, você envia um único comando:

```redis
PREFIX.DEL user_menu:
```

Veja o que acontece por baixo dos panos:

```mermaid
sequenceDiagram
    participant App as Aplicação
    participant Reg as PrefixRegistry
    participant Shard as Shards (Background)

    App->>Reg: 1. PREFIX.DEL user_menu:
    Reg->>Reg: 2. Incrementa generation['user_menu:'] (1 → 2) [O(1) atômico!]
    Reg->>App: 3. Responde +OK em ~200 microssegundos
    Note over App,Reg: Todas as 100.000 chaves user_menu:* estão 100% invisíveis instantaneamente!
    App->>Shard: 4. GET user_menu:42 (geração 1 < 2)
    Shard->>App: 5. Retorna nil imediatamente e descarta a entrada antiga
    Shard->>Shard: 6. expire_cycle limpa em background o restante das chaves antigas sem travar ninguém
```

- Complexidade: **O(1)** — independente de existir 100 ou 10 milhões de chaves naquele prefixo!
- No mesmo experimento na AWS, `PREFIX.DEL` levou **`0,211 ms` (`211 µs`)** — cerca de **1.456× mais rápido** que `SCAN + UNLINK`, sem nenhum pico de latência nas outras chaves (`user_perm:*`).
- E se você gravar uma chave nova `SET user_menu:42 "..."` logo após o `PREFIX.DEL`, ela nasce automaticamente com **geração 2** e fica imediatamente válida!

---

## 8. Laboratório Prático (Teste Agora no Terminal)

Em um terminal, suba o CrabCache:
```bash
crabcache --bind 127.0.0.1 --port 6379 --maxmemory 256mb --maxmemory-policy allkeys-lfu
```

Em outro terminal, execute passo a passo com `redis-cli`:

```bash
# 1. Testar conexão
redis-cli PING
# -> PONG

# 2. Escrever chaves com prefixo e TTL
redis-cli SET user:1 '{"nome":"Ana"}' EX 300
redis-cli SET user:2 '{"nome":"Bruno"}' EX 300
redis-cli SET user_menu:1 '["home","relatorios"]'
redis-cli SET user_menu:2 '["home","config"]'

# 3. Ler dados e inspecionar TTL e memória usada por uma chave
redis-cli GET user:1
# -> "{\"nome\":\"Ana\"}"
redis-cli TTL user:1
# -> (integer) 298
redis-cli MEMORY USAGE user:1
# -> tamanho exato em bytes contabilizados

# 4. Inspecionar estatísticas por prefixo
redis-cli PREFIX.INFO
# -> mostra chaves, memória, hits e misses separados por "user:" e "user_menu:"

# 5. Remover uma única chave
redis-cli DEL user:2
# -> (integer) 1
redis-cli GET user:2
# -> (nil)

# 6. Invalidar TODAS as chaves de um prefixo em O(1)
redis-cli PREFIX.DEL user_menu:
# -> (integer) 1  (nova geração do prefixo)
redis-cli GET user_menu:1
# -> (nil)
redis-cli GET user_menu:2
# -> (nil)
redis-cli GET user:1
# -> "{\"nome\":\"Ana\"}"  (outros prefixos permanecem intactos!)

# 7. Ver visão geral de memória real vs contabilizada
redis-cli INFO memory
```

---

## 9. Resumo Comparativo (Operações Básicas: CrabCache vs Redis)

| Aspecto | Redis | CrabCache |
|---|---|---|
| **Protocolo** | RESP2 / RESP3 | RESP2 / RESP3 (100% compatível com clientes Redis) |
| **Execução de comandos** | 1 thread principal | Multi-thread (*thread-per-core*) + `64 × threads` shards |
| **Layout em RAM (String)** | Várias alocações (`dictEntry` + `robj` + `sds` + tabela `expires`) | `Entry` fixa de 16 bytes em `Chunked` + 1 alocação contígua `[key\|val\|ttl?]` |
| **Alocador de memória** | `jemalloc` | `mimalloc` |
| **Invalidação por prefixo** | `SCAN` + `UNLINK` — **O(N)** | `PREFIX.DEL` por geração — **O(1)** (~200 µs) |
| **Snapshot / Replicação** | `fork()` (Copy-on-Write, pico de até 2× RAM) | **100% *forkless*** (sem pico de CoW) |

---

### O que vem na Parte 2?
Na próxima parte vamos acompanhar o que acontece quando a memória começa a encher: **Eviction (`LRU`/`LFU`)**, guarda real de RAM do SO (**`--maxmemory-rss`**), quotas isoladas por cliente (**`PREFIX.CONFIG`**) e como o **CrabPack v2** aprende o formato dos seus JSONs em background para reduzir em até **90%** a RAM usada sem mudar uma linha na sua aplicação.
