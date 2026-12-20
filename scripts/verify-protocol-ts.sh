#!/usr/bin/env bash
set -euo pipefail

check_dir=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --check-dir|--fixture-dir)
      if [ "$#" -lt 2 ] || [ "${2#--}" != "$2" ]; then
        echo "verify-protocol-ts: $1 requires a directory" >&2
        exit 2
      fi
      check_dir=$2
      shift 2
      ;;
    *)
      echo "verify-protocol-ts: unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [ -n "$check_dir" ]; then
  if [ ! -d "$check_dir" ]; then
    echo "verify-protocol-ts: check directory is not a directory: $check_dir" >&2
    exit 2
  fi
  check_dir=$(cd "$check_dir" && pwd)
fi

cd "$(dirname "$0")/.."

cargo run -q -p braid-protocol --bin export-ts -- --check

if [ -n "$check_dir" ]; then
  drift=0
  for name in browser.d.ts host.d.ts domain.d.ts rpc.d.ts http.d.ts error.d.ts index.ts; do
    expected="packages/protocol-ts/src/$name"
    actual="$check_dir/$name"
    if [ ! -f "$actual" ]; then
      echo "verify-protocol-ts: missing: $actual" >&2
      drift=1
    elif ! cmp -s "$expected" "$actual"; then
      echo "verify-protocol-ts: drift: $actual" >&2
      drift=1
    fi
  done
  if [ "$drift" -ne 0 ]; then
    exit 1
  fi
  echo "verify-protocol-ts: OK"
  exit 0
fi

if [ -d node_modules ]; then
  pnpm --filter @braid/protocol-ts typecheck
else
  echo "verify-protocol-ts: node_modules absent; skipping TypeScript typecheck (run pnpm install first)"
fi

echo "verify-protocol-ts: OK"
