#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
INFRA_DIR="${ROOT_DIR}/infra"

export AWS_PROFILE="${AWS_PROFILE:-default}"
export AWS_REGION="${AWS_REGION:-us-east-1}"

MODE="${1:-run}" # "smoke" or "run"
SCENARIOS="${SCENARIOS:-E1,E2,E3,E4,E5,E6,E7,E8}"
USERS="${USERS:-100000}"
REPS="${REPS:-3}"
DIST="${DIST:-zipf}"

STAMP="$(date -u +%Y-%m-%d_%H%M%SZ)"
OUT_LOCAL="${ROOT_DIR}/results/${STAMP}"
mkdir -p "${OUT_LOCAL}"

BUCKET="$(tofu -chdir="${INFRA_DIR}" output -raw artifacts_bucket)"
LOADGEN_ID="$(tofu -chdir="${INFRA_DIR}" output -json instance_ids | jq -r '.loadgen')"
CRAB_ID="$(tofu -chdir="${INFRA_DIR}" output -json instance_ids | jq -r '.crabcache')"
REDIS_ID="$(tofu -chdir="${INFRA_DIR}" output -json instance_ids | jq -r '.redis')"
CRAB_IP="$(tofu -chdir="${INFRA_DIR}" output -json private_ips | jq -r '.crabcache')"
REDIS_IP="$(tofu -chdir="${INFRA_DIR}" output -json private_ips | jq -r '.redis')"
PG_IP="$(tofu -chdir="${INFRA_DIR}" output -json private_ips | jq -r '.postgres')"
PG_PASS="$(tofu -chdir="${INFRA_DIR}" output -raw postgres_password)"
LAMBDA_NAME="$(tofu -chdir="${INFRA_DIR}" output -raw lambda_function_name)"

echo "==> Syncing latest Linux ARM64 simulator binary..."
mkdir -p "${ROOT_DIR}/sim/dist"
(
  cd "${ROOT_DIR}/sim"
  GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o "${ROOT_DIR}/sim/dist/sim-linux-arm64" .
)
aws s3 cp --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  "${ROOT_DIR}/sim/dist/sim-linux-arm64" "s3://${BUCKET}/bin/sim-linux-arm64"

REMOTE_OUT="/opt/crabcache-bench/results/${STAMP}"
SIM_CMD="/usr/local/bin/crabcache-aws-sim ${MODE} \
  --crabcache ${CRAB_IP}:6379 \
  --redis ${REDIS_IP}:6379 \
  --pg-dsn 'postgres://bench:${PG_PASS}@${PG_IP}:5432/crabbench?sslmode=disable' \
  --crabcache-instance-id ${CRAB_ID} \
  --redis-instance-id ${REDIS_ID} \
  --region ${AWS_REGION} \
  --scenarios ${SCENARIOS} \
  --dist ${DIST} \
  --out ${REMOTE_OUT}"

if [[ "${MODE}" == "run" ]]; then
  SIM_CMD="${SIM_CMD} --users ${USERS} --reps ${REPS}"
fi
if [[ -n "${LAMBDA_NAME}" ]]; then
  SIM_CMD="${SIM_CMD} --lambda-name ${LAMBDA_NAME}"
fi

echo "==> Starting benchmark (${MODE}, scenarios=${SCENARIOS}) on LoadGen ${LOADGEN_ID} via SSM..."
RUN_SCRIPT="$(cat <<EOF
set -euo pipefail
ulimit -n 65535
aws s3 cp s3://${BUCKET}/bin/sim-linux-arm64 /usr/local/bin/crabcache-aws-sim
chmod +x /usr/local/bin/crabcache-aws-sim
mkdir -p ${REMOTE_OUT}
${SIM_CMD} 2>&1 | tee ${REMOTE_OUT}/sim.log
aws s3 cp ${REMOTE_OUT}/raw.json s3://${BUCKET}/results/${STAMP}/raw.json
aws s3 cp ${REMOTE_OUT}/REPORT.md s3://${BUCKET}/results/${STAMP}/REPORT.md
aws s3 cp ${REMOTE_OUT}/sim.log s3://${BUCKET}/results/${STAMP}/sim.log
EOF
)"
PARAMS_JSON="$(jq -nc --arg cmd "${RUN_SCRIPT}" '{commands: [$cmd]}')"

CMD_ID="$(aws ssm send-command \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --instance-ids "${LOADGEN_ID}" \
  --document-name "AWS-RunShellScript" \
  --timeout-seconds 14400 \
  --parameters "${PARAMS_JSON}" \
  --query 'Command.CommandId' --output text)"

echo "==> Waiting for SSM command ${CMD_ID}..."
while true; do
  STATUS="$(aws ssm get-command-invocation \
    --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
    --command-id "${CMD_ID}" --instance-id "${LOADGEN_ID}" \
    --query 'Status' --output text 2>/dev/null || echo "Pending")"
  case "${STATUS}" in
    Success)
      echo "    Benchmark completed successfully."
      break
      ;;
    Failed|Cancelled|TimedOut)
      echo "ERROR: Benchmark failed with status ${STATUS}" >&2
      aws ssm get-command-invocation \
        --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
        --command-id "${CMD_ID}" --instance-id "${LOADGEN_ID}" \
        --query '{Stdout:StandardOutputContent,Stderr:StandardErrorContent}' --output json
      exit 1
      ;;
    *)
      sleep 15
      ;;
  esac
done

echo "==> Downloading artifacts to ${OUT_LOCAL}..."
aws s3 cp --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  "s3://${BUCKET}/results/${STAMP}/raw.json" "${OUT_LOCAL}/raw.json"
aws s3 cp --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  "s3://${BUCKET}/results/${STAMP}/REPORT.md" "${OUT_LOCAL}/REPORT.md"
aws s3 cp --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  "s3://${BUCKET}/results/${STAMP}/sim.log" "${OUT_LOCAL}/sim.log"

echo "Results saved to: ${OUT_LOCAL}"
