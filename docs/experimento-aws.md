# Plano de Experimento na AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu)

> **Status:** Pronto para execução por agente (Infraestrutura como Código com **OpenTofu**, simulador em **Go**, validação complementar opcional em **AWS Lambda**, coleta automatizada e teardown garantido).

---

## 1. Objetivo

Comparar **CrabCache v0.8.0** e **Redis 8** em ambiente real de nuvem (AWS, Linux ARM64, rede de VPC real e PostgreSQL real), medindo:

- Latência (`P50`, `P95`, `P99`) e throughput (`req/s` e `ops/s`).
- Consumo real de CPU e **memória física (`VmRSS` no Linux via `/proc/<pid>/status`)**.
- Comportamento sob alta concorrência (`100`, `250`, `500` e `1.000` workers).
- Diferença entre **conexões persistentes** e **connection storm** (abertura simultânea).
- Comportamento em **cache quente**, **cache frio** e **pico das 8h (stampede)**.
- Impacto real do **CrabPack v2 (`auto`)** no RSS físico do Linux (com `MADV_DONTNEED` do `mimalloc`) sobre **~570 MB** de payload JSON.
- Pressão real gerada no **PostgreSQL** (QPS, conexões ativas, CPU, locks, latência).
- Persistência sob carga (`BGSAVE` forkless `.crab` vs `fork()` `.rdb` + tempo de recovery).
- Invalidação pontual e em massa (`PREFIX.DEL` O(1) vs `SCAN`+`UNLINK`).
- **Custo estimado por milhão de operações** (incluindo potencial redução de tamanho de instância via CrabPack).

---

## 2. Decisão Arquitetural: EC2 Simulador vs AWS Lambda Real

**Faz sentido subir Lambdas em vez de uma aplicação na EC2?**

- **Para o benchmark principal: NÃO.** Usar apenas Lambdas reais para o benchmark principal introduz variáveis fora do nosso controle (cold starts opacos da AWS, escalonamento de concorrência/ENI na VPC, custo de invocação em milhões de requests) que contaminam a comparação entre CrabCache e Redis. Um **simulador em Go rodando em uma EC2 dedicada (`c7g.2xlarge`)** garante controle determinístico de workers, conexões persistentes vs novas conexões, semente fixa e medições em microssegundos.
- **Para validação complementar final: SIM (opcional via OpenTofu).** Após o benchmark principal na EC2, subimos **1 função AWS Lambda real em Go (`provided.al2023`, ARM64)** na mesma VPC para rodar uma bateria curta de **50 a 100 invocações concorrentes** contra CrabCache e Redis, confirmando na prática que os resultados do simulador se mantêm em Lambdas reais (custo praticamente zero).

---

## 3. Arquitetura do Ambiente e Segurança/Custo

```text
               [ EC2 Load Generator (c7g.2xlarge) ]
                  Simulador Lambda em Go (100..1000w)
                                 |
         +-----------------------+-----------------------+
         |                       |                       |
         v                       v                       v
 [ EC2 CrabCache ]         [ EC2 Redis 8 ]     [ AWS Lambda (Go) ]
   (c7g.xlarge)              (c7g.xlarge)       (validação 50-100x)
   :6379  :9090                 :6379                    |
         |                       |                       |
         +-----------+-----------+-----------------------+
                     |
                     v
            [ EC2 PostgreSQL 16 ]
            (m7g.xlarge + gp3)
                  :5432
```

### Estratégia de Infraestrutura (OpenTofu — rápida, segura e barata)

- **Provisionamento 100% em OpenTofu (`tofu init/apply/destroy`):** todos os recursos criados em um único módulo em `playground/aws_experiment/infra/`.
- **Mesma VPC e mesma Availability Zone (AZ):** elimina latência cross-AZ e custos de transferência entre AZs.
- **Zero NAT Gateway (economia real):**
  - As EC2s usam sub-rede com rota para Internet Gateway (para baixar pacotes/imagens Docker no boot via `user_data`), **porém com Security Groups rigorosos**:
    - **Nenhuma porta de entrada pública** (`0.0.0.0/0`) em nenhuma instância (nem SSH `:22`, nem `:6379`, nem `:5432`, nem `:9090`).
    - Administração 100% via **AWS Systems Manager Session Manager (SSM)** (IAM Instance Profile com `AmazonSSMManagedInstanceCore`).
    - `SG-Cache` aceita `:6379` e `:9090` **exclusivamente** de `SG-LoadGen` e `SG-Lambda`.
    - `SG-Postgres` aceita `:5432` **exclusivamente** de `SG-LoadGen` e `SG-Lambda`.
- **Instâncias não-burstable (Graviton3 ARM64):**

| Componente | Instância | vCPU / RAM | Disco | Observação |
|---|---|---|---|---|
| **Load Generator (Go)** | `c7g.2xlarge` | 8 vCPU / 16 GiB | 30 GiB `gp3` | Maior que o cache para nunca ser gargalo |
| **CrabCache v0.8.0** | `c7g.xlarge` | 4 vCPU / 8 GiB | 30 GiB `gp3` | Imagem `rogerfelipensk/crabcache:v0.8.0` ou binário release |
| **Redis 8** | `c7g.xlarge` | 4 vCPU / 8 GiB | 30 GiB `gp3` | `redis:8-alpine` (ou pacote oficial Redis 8), mesmos recursos |
| **PostgreSQL 16** | `m7g.xlarge` | 4 vCPU / 16 GiB | 50 GiB `gp3` (3000 IOPS, 250 MB/s) | Mesma base para ambos (testados separadamente) |
| **Lambda (Opcional)** | `provided.al2023` (arm64) | 512 MB | — | Controlado por `var.enable_lambda_validation` |

- **Tuning de SO via `user_data` (idêntico nas 4 EC2s):**
  - `ulimit -n 65535` (file descriptors para suportar 1.000+ conexões simultâneas sem erro)
  - `net.core.somaxconn = 65535`, `net.ipv4.tcp_max_syn_backlog = 65535`, `net.ipv4.ip_local_port_range = 1024 65535`
- **Controle rígido de custos:**
  - Tags obrigatórias em 100% dos recursos: `Project = "crabcache-aws-bench"`, `ManagedBy = "opentofu"`, `AutoDestroy = "true"`.
  - Custo estimado total para 3–4 horas de execução completa: **~US$ 3 a US$ 5** (em `us-east-1`).
  - **Teardown obrigatório:** script `scripts/destroy.sh` executa `tofu destroy -auto-approve` e valida via AWS CLI que **zero** EC2, EBS, EIP ou Lambda com tag `Project=crabcache-aws-bench` permaneceram ativos.

---

## 4. Dataset e Modelo de Chaves

Base sintética determinística (semente fixa) com **100.000 usuários** carregados no PostgreSQL e nos caches:

| Entidade | Chave | Tamanho JSON médio | Total (100k usuários) |
|---|---|---:|---:|
| Permissões | `user_perm:{id}` | ~1,5 KB | ~150 MB |
| Menu | `user_menu:{id}` | ~3,0 KB | ~300 MB |
| Perfil | `user_profile:{id}` | ~1,2 KB | ~120 MB |
| **Total** | **300.000 chaves** | **~5,7 KB / usuário** | **~570 MB payload bruto** |

> **Por que `user_perm:{id}` e não `user:{id}:permissions`?**
> O CrabPack e o Prefix-Aware Engine extraem o prefixo **até o primeiro `:`**. Prefixos separados (`user_perm:`, `user_menu:`, `user_profile:`) permitem treinar **3 dicionários Zstd dedicados** (um por schema JSON), coletar `INFO prefixes` por entidade e testar invalidação O(1) de um único domínio (ex.: `PREFIX.DEL user_menu:`) sem afetar perfis ou permissões.

### Padrão de leitura por usuário
Cada invocação de usuário lê as 3 chaves (`user_perm:{id}`, `user_menu:{id}`, `user_profile:{id}`):
1. **Modo A (Sequencial):** 3 `GET`s sequenciais por invocação.
2. **Modo B (Batch/Pipeline):** `MGET` das 3 chaves em 1 único RTT (evidencia ganho real em rede de VPC).

---

## 5. Simulador de AWS Lambda em Go (`playground/aws_experiment/sim/`)

Cada goroutine worker representa um ambiente de execução Lambda:
- Processa 1 invocação por vez.
- Inicializa o cliente de cache fora do handler simulado (reutiliza conexão no modo persistente; abre nova conexão TCP por invocação/onda no modo *cold/connection storm*).
- Suporta distribuição de acesso **Zipfian (80/20)** e **Uniforme**, com semente determinística.
- Em caso de **cache miss**, consulta o **PostgreSQL real** (pool limitado configurável, ex.: `max_conns = 100`) e faz *populate* no cache (`SET` com TTL).
- Registra métricas de alta precisão em microssegundos (HDR histogram / percentis exatos `P50`, `P95`, `P99`), erros, timeouts, tempo de conexão e consultas ao PostgreSQL.
- Exporta cada execução em JSON bruto (`raw.json`) sem transcrição manual.

### Escala de Workers
| Workers | Perfil |
|---:|---|
| `100` | Carga base |
| `250` | Crescimento |
| `500` | Pico intermediário |
| `1.000` | Pico elevado / Connection Storm |

---

## 6. Matriz Completa de Experimentos

Executar **3 repetições por cenário** em **ordem alternada** (`R1: Redis -> CrabCache`, `R2: CrabCache -> Redis`, `R3: Redis -> CrabCache`), com aquecimento explícito, reportando **mediana `[mín–máx]`**.

| # | Cenário | O que mede / Compara |
|---|---|---|
| **E1** | **Cache Quente — Conexões Persistentes** (`100`, `250`, `500`, `1000` workers; Sequencial e `MGET`) | Throughput (`req/s`, `ops/s`), `P50`/`P95`/`P99`, CPU e `VmRSS` (Linux): **Redis 8** vs **CrabCache Plain** vs **CrabCache Pack (`auto`)** |
| **E2** | **Connection Storm** (`100`, `500`, `1000` conexões simultâneas novas) | Tempo de abertura de conexão, taxa de erro/recusa, `P99` durante a tempestade e file descriptors |
| **E3** | **Cache Frio (Cold Start Global)** (`250` e `500` workers) | Pressão no PostgreSQL (QPS, conexões ativas, CPU, latência, locks) e tempo até estabilizar o hit rate |
| **E4** | **Pico das 8h + Anti-Stampede** (`500` e `1000` workers em onda simultânea + virada de TTL) | Compara **Redis (TTL padrão)** vs **CrabCache (`SW.SET`/`SW.GET`)** na proteção do PostgreSQL real (queries no banco, fila e `P99`) |
| **E5** | **Eficiência de Memória no Linux (570 MB JSON)** | Mede `VmRSS` real (`/proc/<pid>/status`) e `used_memory` de Redis vs CrabCache Plain vs CrabCache Pack (`auto`); valida se o CrabCache consegue rodar em instância com metade da RAM |
| **E6** | **Persistência sob Carga (`BGSAVE` + Restart)** (570 MB carregados + tráfego ativo) | `P99` antes vs durante `BGSAVE`, **pico de `VmRSS`** (`fork()` CoW do Redis vs Forkless do CrabCache), tamanho em disco (`.rdb` vs `.crab`), tempo de recovery e integridade 100% |
| **E7** | **Consistência & Invalidação em Massa** | (a) 1 usuário alterado no PostgreSQL + invalidação pontual; (b) invalidação total de `100.000` chaves `user_menu:*` sob leitura ativa de `user_perm:*` (`SCAN`+`UNLINK` vs `PREFIX.DEL` O(1)) |
| **E8** | **Validação Real em AWS Lambda** *(opcional, `50` e `100` invocações concorrentes)* | Confirma latência, tempo de conexão na VPC e reutilização de conexão em Lambdas reais Go ARM64 |

---

## 7. Métricas Coletadas (Automatizadas)

- **Cache:** `ops/s`, `hits`, `misses`, `hit_rate`, conexões ativas/rejeitadas, **CPU %**, **`VmRSS` real do Linux (`/proc/<pid>/status`)**, `used_memory`, file descriptors abertos, métricas de CrabPack (`compression_ratio`, `net_memory_saved_bytes`, `decompress_us`) via `INFO` e `/metrics` Prometheus (`:9090`) no CrabCache.
- **Aplicação (Simulador / Lambda):** `RPS`, concorrência efetiva, `P50`, `P95`, `P99`, tempo de conexão TCP, duração da invocação, erros e timeouts (deve ser `0` erros inesperados).
- **PostgreSQL:** `QPS`, `pg_stat_activity` (conexões ativas), CPU %, `VmRSS`, locks, latência de query, I/O EBS.
- **Custo:** preço/hora on-demand da região para cada instância + EBS → cálculo automático de **custo estimado por 1 milhão de operações** e **custo mensal estimado por GB útil em cache**.

---

## 8. Estrutura de Diretórios no Repositório (Reutilizável / Publicável)

```text
playground/aws_experiment/
├── README.md                  # Como reproduzir (pré-requisitos, apply, run, destroy)
├── infra/                     # OpenTofu (100% declarativo)
│   ├── versions.tf            # Provider AWS >= 5.x
│   ├── variables.tf           # region, instance_types, enable_lambda_validation, etc.
│   ├── vpc.tf                 # VPC, subnet única AZ, IGW, Security Groups rígidos
│   ├── iam.tf                 # Role SSM (EC2) + Role Lambda (se habilitada)
│   ├── ec2.tf                 # 4 EC2s (LoadGen, CrabCache, Redis, Postgres) + user_data
│   ├── lambda.tf              # Função Lambda Go ARM64 (count = var.enable_lambda_validation ? 1 : 0)
│   ├── outputs.tf             # IPs privados, instance IDs, nomes SSM, comandos prontos
│   └── user_data/             # Scripts cloud-init (tuning kernel, docker/binários, postgres)
├── sim/                       # Simulador Lambda + gerador de carga em Go
│   ├── go.mod
│   ├── main.go                # CLI para rodar E1..E7 e exportar raw.json
│   ├── dataset.go             # Gerador determinístico (100k usuários, ~570 MB)
│   ├── scenarios.go           # Implementação de E1..E7
│   ├── metrics.go             # Coleta /proc/<pid>/status via SSH/SSM ou agent HTTP leve + INFO
│   └── report.go              # Gera REPORT.md automaticamente a partir de raw.json
├── lambda/                    # Handler Go minimalista para E8 (provided.al2023 arm64)
└── scripts/
    ├── up.sh                  # tofu init && tofu apply
    ├── run.sh                 # Dispara E1..E8 via SSM na EC2 LoadGen e baixa raw.json + REPORT.md
    └── destroy.sh             # tofu destroy -auto-approve + verificação de 0 recursos órfãos
```

---

## 9. Instruções para o Agente Executor

Ao executar este plano, siga rigorosamente estas etapas e travas de segurança:

1. **Verificação prévia (antes de gastar 1 centavo):**
   - Valide que `tofu version`, `aws sts get-caller-identity` e `go version` funcionam no ambiente.
   - Confirme a região AWS (padrão `us-east-1`) e garanta que **nenhuma credencial ou IP sensível** seja commitada no repositório.
2. **Construção & Validação Offline Primeiro:**
   - Escreva toda a estrutura em `playground/aws_experiment/` (`infra/`, `sim/`, `lambda/`, `scripts/`).
   - Rode `tofu fmt -check`, `tofu validate`, `tofu plan` (sem aplicar ainda) e `go test ./... && go vet ./...` no simulador.
   - **Pare e mostre o resumo do `tofu plan` + custo/hora estimado** para confirmação antes de rodar `tofu apply` (a menos que o usuário já tenha autorizado explicitamente o `apply` na mesma mensagem).
3. **Execução Controlada na AWS:**
   - Suba a infra (`scripts/up.sh`), aguarde SSM ficar `Online` nas 4 instâncias e valide conectividade privada (`PING` no Redis e CrabCache + `SELECT 1` no PostgreSQL).
   - Execute uma rodada *smoke* pequena (ex.: 1.000 usuários, 10 workers) para validar todo o pipeline de métricas antes da carga cheia de 100.000 usuários.
   - Execute a matriz completa (`E1`–`E7`, 3 repetições alternadas, e `E8` se `enable_lambda_validation=true`).
   - Baixe `raw.json`, logs de metadados e gere `playground/aws_experiment/results/<data>/REPORT.md` automaticamente a partir do `raw.json`.
4. **Teardown Obrigatório (Nunca Deixar Infra Ligada):**
   - Assim que baixar os artefatos (ou imediatamente em caso de erro irrecuperável), execute `scripts/destroy.sh` (`tofu destroy -auto-approve`).
   - Confirme explicitamente no relatório final com saída real da AWS CLI que **0 instâncias EC2, 0 volumes EBS e 0 funções Lambda** com a tag `Project=crabcache-aws-bench` restaram na conta.

---

## 10. Limitações Declaradas

- O simulador em EC2 representa fielmente concorrência, reutilização de conexões e *connection storms*, mas não substitui 100% o escalonamento interno gerenciado do serviço AWS Lambda — por isso existe a validação complementar **E8** com Lambdas reais.
- Resultados de 100 para 1.000 workers não devem ser extrapolados linearmente sem observar gargalos de rede/CPU/file descriptors.
- Todo número publicado no `REPORT.md` deve vir diretamente do `raw.json` preservado, com mediana e faixa `[mín–máx]`.

---

## 11. Guia de Dimensionamento e Custo (Quando Usar Cache + Redis vs CrabCache)

> Números baseados nos resultados medidos no experimento AWS (`benchmarks/aws_experiment/results/2026-12-03_032305Z/REPORT.md`) e preços on-demand em `us-east-1` (Graviton3 ARM64).

### Quando NÃO precisa de cache vs quando ele se torna necessário

- **Não coloque cache ainda** se sua carga de leitura for baixa/moderada (**< 300–500 req/s**), o banco estiver abaixo de ~40% de CPU e um P99 de 10–30 ms atender o SLA. Cache introduz custo fixo, invalidação e um componente a mais para operar.
- **Ponto de inflexão (quando o cache se paga sozinho):** no cenário `E3` na AWS, o **PostgreSQL 16 (`m7g.xlarge`, 4 vCPU, 16 GiB, ~$119/mês)** atingiu saturação total de CPU (~400–500% em 4 vCPUs) entre **5.800 e 6.700 QPS** — o que equivale a ~**2.000 req/s** com 3 leituras por usuário. Em vez de subir o banco para `m7g.4xlarge` (~$476/mês) ou pagar Read Replicas, uma camada de cache absorve **95%–99%** das leituras e eleva o teto para **60k–170k+ req/s** com P99 < 2 ms.

### Dimensionamento de RAM e Custo: Redis 8 vs CrabCache + CrabPack

Três fatores medidos no Linux (EC2) reduzem o tamanho de instância necessário no CrabCache:
1. **Compressão real de `VmRSS` no Linux (`E5`):** sobre `494,7 MiB` de JSON, Redis consumiu **`607,7 MiB`** (`1,23×`), enquanto CrabCache + CrabPack (`auto`) consumiu **`59,0 MiB`** (**−90,3%**). Para planejamento conservador de produção (dados menos uniformes que JSON sintético), a tabela abaixo usa **2,5× de compressão conservadora**.
2. **Persistência Forkless (`E6`):** no Redis, `BGSAVE` com `fork()` CoW dobrou o pico de RSS (`647 → 1.248 MiB`, `+600,7 MiB`), exigindo ~`2,5×` o payload bruto em RAM; no CrabCache, o overhead foi de apenas `+19,2 MiB`.
3. **Multi-core sem Cluster (`E1`):** 1 nó `c7g.xlarge` de Redis satura em ~`180k ops/s` (1 vCPU); acima disso exige Redis Cluster (mínimo 3 nós), enquanto o CrabCache entregou até `519k ops/s` num único nó.

| Cenário de Produção (com `BGSAVE` ligado) | **Redis 8** (RAM necessária + Instância) | **CrabCache + CrabPack** *(conservador 2,5×)* | Economia Mensal |
|---|---|---|---|
| **Base de `3 GiB` JSON** *(~100k ops/s)* | Normal `3,7 GiB` · Pico `BGSAVE` **`~7,4 GiB`** → **`r7g.large` (16 GiB)** (~**$78/mês** EC2 · ~$131/mês ElastiCache) | Normal `~1,4 GiB` · Pico `BGSAVE` **`~1,8 GiB`** → **`c7g.large` (4 GiB, 2 vCPU)** (~**$53/mês**) ou **`t4g.medium` (4 GiB)** (~**$25/mês** em carga moderada) | **−32% a −68%** *(16 GB → 4 GB)* |
| **Base de `10 GiB` JSON** *(~300k ops/s)* | Normal `12,3 GiB` · Pico `BGSAVE` **`~25 GiB`** + >180k ops/s → **3 nós `r7g.large` Cluster** (~**$234/mês** EC2 · ~$393/mês ElastiCache) | Normal `~4,5 GiB` · Pico `BGSAVE` **`~5,5 GiB`** + 4 vCPUs (até 500k ops/s) → **1 nó `c7g.xlarge` (8 GiB)** (~**$105/mês**) | **−55% a −73%** *(3×16 GB → 1×8 GB)* |
| **Base de `25 GiB` JSON** *(quente + frio)* | Pico `BGSAVE` **`~60 GiB`** → **`r7g.2xlarge` (64 GiB)** (~**$312/mês**) | Com CrabPack (`~11 GiB`) → **`r7g.large` (16 GiB, ~$78/mês)** — ou com **`--spill-dir` NVMe** em **`c7g.xlarge` (8 GiB, ~$105/mês)** | **−66% a −75%** |

### Custo indireto evitado no PostgreSQL (Anti-Stampede `E4`)
No pico das 8h com `1.000` workers simultâneos, o Redis deixou passar **3.089 queries** no PostgreSQL contra **40 queries** no CrabCache com `SW.SET`/`SW.GET` (**−98,7%**), evitando o superdimensionamento do banco primário só para absorver ondas de expiração de cache.
