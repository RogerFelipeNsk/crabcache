#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DIST_DIR="${SCRIPT_DIR}/dist"
mkdir -p "$DIST_DIR"

echo "Building Go ARM64 Lambda (provided.al2023)..."
(
  cd "$SCRIPT_DIR"
  GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go build -tags lambda.norpc -trimpath -ldflags="-s -w" -o "$DIST_DIR/bootstrap" .
)

(
  cd "$DIST_DIR"
  rm -f function.zip
  zip -q -j function.zip bootstrap
)

echo "Built $DIST_DIR/function.zip"
