#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

cargo run -q -p braid-protocol --bin export-ts -- --check

if [ -d node_modules ]; then
  pnpm --filter @braid/protocol-ts typecheck
else
  echo "verify-protocol-ts: node_modules absent; skipping TypeScript typecheck (run pnpm install first)"
fi

echo "verify-protocol-ts: OK"
