#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."

mode="full"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --no-run)
      cargo bench -p braid-core --bench hot_path --locked --no-run
      exit 0
      ;;
    --quick)
      mode="quick"
      shift
      ;;
    *)
      break
      ;;
  esac
done

if [ "$mode" = "quick" ]; then
  # One measurement per benchmark for a fast smoke run.
  cargo bench -p braid-core --bench hot_path --locked -- --test
  exit 0
fi

if [ "$#" -gt 0 ]; then
  cargo bench -p braid-core --bench hot_path --locked -- "$@"
else
  cargo bench -p braid-core --bench hot_path --locked
fi
