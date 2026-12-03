# Experimento AWS: CrabCache v0.8.0 vs Redis 8 (OpenTofu + Go ARM64)

Estrutura reproduzível para comparar **CrabCache v0.8.0** e **Redis 8** em ambiente real AWS (Graviton3 ARM64, VPC Single-AZ, PostgreSQL 16 real e validação complementar opcional em AWS Lambda Go `provided.al2023`).

## Estrutura

```text
playground/aws_experiment/
├── infra/              # OpenTofu (VPC Single-AZ, SGs sem 0.0.0.0/0, IAM SSM, 4 EC2s, Lambda opcional)
│   └── user_data/      # Cloud-init (sysctl/ulimit idênticos, Docker, agente read-only :9100 VmRSS)
├── sim/                # Simulador Lambda & benchmark E1..E8 em Go (HDR Histogram, pgxpool, go-redis)
├── lambda/             # Handler Go ARM64 (provided.al2023) para validação E8 na mesma VPC
├── scripts/
│   ├── up.sh           # Compila binários ARM64, sobe infra (tofu apply) e valida SSM + conectividade
│   ├── run.sh          # Executa smoke ou bateria completa na EC2 LoadGen e baixa raw.json + REPORT.md
│   └── destroy.sh      # tofu destroy -auto-approve + auditoria de 0 recursos órfãos na AWS
└── results/            # Artefatos baixados (raw.json, REPORT.md, sim.log)
```

## Pré-requisitos

- `tofu` (OpenTofu >= 1.6)
- `go` (>= 1.24; testado com 1.26.2)
- `aws` CLI v2 configurado (credenciais via ambiente ou `AWS_PROFILE`)
- `jq` e `zip`

## Segurança e Custos

- **Zero portas públicas (`0.0.0.0/0`) de entrada**: sem SSH `:22`, sem `:6379`, sem `:5432`, sem `:9090`.
- **Zero NAT Gateway**: instâncias usam rota IGW apenas para pull de imagens/SSM com IMDSv2 obrigatório (`http_tokens = "required"`).
- **Administração 100% via AWS SSM Session Manager**.
- **Tags obrigatórias em 100% dos recursos**: `Project = "crabcache-aws-bench"`, `ManagedBy = "opentofu"`, `AutoDestroy = "true"`.
- **Custo estimado (`us-east-1`)**: ~**US$ 0,78/hora** (~**US$ 2,35–3,15** para 3–4 horas).

## Uso

```bash
export AWS_PROFILE=default
export AWS_REGION=us-east-1

# 1. Subir infra + validar SSM/conectividade
./scripts/up.sh

# 2. Smoke test rápido (1.000 usuários, 1 repetição)
./scripts/run.sh smoke

# 3. Benchmark completo (100.000 usuários, 3 repetições alternadas)
./scripts/run.sh run

# 4. Teardown obrigatório + verificação de 0 recursos órfãos
./scripts/destroy.sh
```

Para incluir a validação complementar em AWS Lambda real (**E8**):

```bash
ENABLE_LAMBDA_VALIDATION=true ./scripts/up.sh
./scripts/run.sh run
ENABLE_LAMBDA_VALIDATION=true ./scripts/destroy.sh
```
