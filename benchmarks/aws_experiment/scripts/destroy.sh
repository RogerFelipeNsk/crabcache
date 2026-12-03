#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
INFRA_DIR="${ROOT_DIR}/infra"

export AWS_PROFILE="${AWS_PROFILE:-default}"
export AWS_REGION="${AWS_REGION:-us-east-1}"
PROJECT_TAG="${PROJECT_TAG:-crabcache-aws-bench}"
ENABLE_LAMBDA="${ENABLE_LAMBDA_VALIDATION:-false}"

echo "==> [1/2] Running tofu destroy -auto-approve (profile=${AWS_PROFILE}, region=${AWS_REGION})..."
tofu -chdir="${INFRA_DIR}" destroy -auto-approve \
  -var="aws_profile=${AWS_PROFILE}" \
  -var="aws_region=${AWS_REGION}" \
  -var="enable_lambda_validation=${ENABLE_LAMBDA}"

echo "==> [2/2] Verifying zero orphan resources with Project=${PROJECT_TAG}..."

EC2_COUNT="$(aws ec2 describe-instances \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --filters "Name=tag:Project,Values=${PROJECT_TAG}" "Name=instance-state-name,Values=pending,running,stopping,stopped" \
  --query 'length(Reservations[].Instances[])' --output text)"

VOL_COUNT="$(aws ec2 describe-volumes \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --filters "Name=tag:Project,Values=${PROJECT_TAG}" \
  --query 'length(Volumes[])' --output text)"

EIP_COUNT="$(aws ec2 describe-addresses \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --filters "Name=tag:Project,Values=${PROJECT_TAG}" \
  --query 'length(Addresses[])' --output text)"

LAMBDA_COUNT="$(aws lambda list-functions \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --query "length(Functions[?starts_with(FunctionName, '${PROJECT_TAG}')])" --output text)"

BUCKET_COUNT="$(aws s3api list-buckets \
  --profile "${AWS_PROFILE}" --region "${AWS_REGION}" \
  --query "length(Buckets[?starts_with(Name, '${PROJECT_TAG}-')])" --output text)"

echo "Orphan check results:"
echo "  EC2 instances (non-terminated): ${EC2_COUNT}"
echo "  EBS volumes:                    ${VOL_COUNT}"
echo "  Elastic IPs:                    ${EIP_COUNT}"
echo "  Lambda functions:               ${LAMBDA_COUNT}"
echo "  S3 artifact buckets:            ${BUCKET_COUNT}"

if [[ "${EC2_COUNT}" != "0" || "${VOL_COUNT}" != "0" || "${EIP_COUNT}" != "0" || "${LAMBDA_COUNT}" != "0" || "${BUCKET_COUNT}" != "0" ]]; then
  echo "ERROR: Orphan resources detected! Check AWS console/CLI immediately." >&2
  exit 1
fi

echo "Verified: ZERO orphan resources remain in ${AWS_REGION}."
