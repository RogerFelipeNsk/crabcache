#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
INFRA_DIR="${ROOT_DIR}/infra"

export AWS_PROFILE="${AWS_PROFILE:-default}"
export AWS_REGION="${AWS_REGION:-us-east-1}"
ENABLE_LAMBDA="${ENABLE_LAMBDA_VALIDATION:-false}"

echo "==> [1/5] Building Linux ARM64 binaries locally..."
mkdir -p "${ROOT_DIR}/sim/dist"
(
  cd "${ROOT_DIR}/sim"
  GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o "${ROOT_DIR}/sim/dist/sim-linux-arm64" .
)
bash "${ROOT_DIR}/lambda/build.sh"

echo "==> [2/5] Initializing & applying OpenTofu (profile=${AWS_PROFILE}, region=${AWS_REGION}, lambda=${ENABLE_LAMBDA})..."
tofu -chdir="${INFRA_DIR}" init -input=false
tofu -chdir="${INFRA_DIR}" apply -auto-approve \
  -var="aws_profile=${AWS_PROFILE}" \
  -var="aws_region=${AWS_REGION}" \
  -var="enable_lambda_validation=${ENABLE_LAMBDA}"

BUCKET="$(tofu -chdir="${INFRA_DIR}" output -raw artifacts_bucket)"
LOADGEN_ID="$(tofu -chdir="${INFRA_DIR}" output -json instance_ids | jq -r '.loadgen')"
CRAB_ID="$(tofu -chdir="${INFRA_DIR}" output -json instance_ids | jq -r '.crabcache')"
REDIS_ID="$(tofu -chdir="${INFRA_DIR}" output -json instance_ids | jq -r '.redis')"
PG_ID="$(tofu -chdir="${INFRA_DIR}" output -json instance_ids | jq -r '.postgres')"
CRAB_IP="$(tofu -chdir="${INFRA_DIR}" output -json private_ips | jq -r '.crabcache')"
REDIS_IP="$(tofu -chdir="${INFRA_DIR}" output -json private_ips | jq -r '.redis')"
PG_IP="$(tofu -chdir="${INFRA_DIR}" output -json private_ips | jq -r '.postgres')"
PG_PASS="$(tofu -chdir="${INFRA_DIR}" output -raw postgres_password)"

echo "==> [3/5] Uploading simulator binary to s3://${BUCKET}/bin/sim-linux-arm64..."
aws s3 cp --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  "${ROOT_DIR}/sim/dist/sim-linux-arm64" "s3://${BUCKET}/bin/sim-linux-arm64"

echo "==> [4/5] Waiting for SSM Online on all 4 EC2 instances..."
for id in "${LOADGEN_ID}" "${CRAB_ID}" "${REDIS_ID}" "${PG_ID}"; do
  for attempt in $(seq 1 60); do
    status="$(aws ssm describe-instance-information \
      --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
      --filters "Key=InstanceIds,Values=${id}" \
      --query 'InstanceInformationList[0].PingStatus' --output text 2>/dev/null || echo "None")"
    if [[ "${status}" == "Online" ]]; then
      echo "    SSM Online: ${id}"
      break
    fi
    if [[ "${attempt}" -eq 60 ]]; then
      echo "ERROR: SSM did not come online for ${id}" >&2
      exit 1
    fi
    sleep 5
  done
done

echo "==> [5/5] Installing simulator on LoadGen & verifying private connectivity..."
BOOTSTRAP_SCRIPT="$(cat <<EOF
set -euo pipefail
for i in \$(seq 1 60); do [ -f /opt/crabcache-bench/s3_bucket.txt ] && break; sleep 5; done
aws s3 cp s3://${BUCKET}/bin/sim-linux-arm64 /usr/local/bin/crabcache-aws-sim
chmod +x /usr/local/bin/crabcache-aws-sim
for i in \$(seq 1 60); do
  if python3 -c "import socket; s=socket.create_connection(('${CRAB_IP}',6379),1); s.sendall(b'*1\r\n\x244\r\nPING\r\n'); assert b'PONG' in s.recv(32); s.close()" 2>/dev/null; then break; fi
  sleep 5
done
for i in \$(seq 1 60); do
  if python3 -c "import socket; s=socket.create_connection(('${REDIS_IP}',6379),1); s.sendall(b'*1\r\n\x244\r\nPING\r\n'); assert b'PONG' in s.recv(32); s.close()" 2>/dev/null; then break; fi
  sleep 5
done
for i in \$(seq 1 60); do
  if python3 -c "import socket; s=socket.create_connection(('${PG_IP}',5432),1); s.close()" 2>/dev/null; then break; fi
  sleep 5
done
/usr/local/bin/crabcache-aws-sim seed-pg --users 1000 --pg-dsn 'postgres://bench:${PG_PASS}@${PG_IP}:5432/crabbench?sslmode=disable'
echo CONNECTIVITY_OK
EOF
)"
PARAMS_JSON="$(jq -nc --arg cmd "${BOOTSTRAP_SCRIPT}" '{commands: [$cmd]}')"

CMD_ID="$(aws ssm send-command \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --instance-ids "${LOADGEN_ID}" \
  --document-name "AWS-RunShellScript" \
  --parameters "${PARAMS_JSON}" \
  --query 'Command.CommandId' --output text)"

aws ssm wait command-executed \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --command-id "${CMD_ID}" --instance-id "${LOADGEN_ID}" || true

aws ssm get-command-invocation \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --command-id "${CMD_ID}" --instance-id "${LOADGEN_ID}" \
  --query '{Status:Status,Stdout:StandardOutputContent,Stderr:StandardErrorContent}' --output json

STATUS="$(aws ssm get-command-invocation \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --command-id "${CMD_ID}" --instance-id "${LOADGEN_ID}" \
  --query 'Status' --output text)"
if [[ "${STATUS}" != "Success" ]]; then
  echo "ERROR: LoadGen bootstrap/connectivity failed with status ${STATUS}" >&2
  exit 1
fi

echo "Environment is UP and verified!"
