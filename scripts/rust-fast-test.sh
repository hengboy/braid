#!/usr/bin/env bash
# Fast Rust test entry: cargo-nextest runs the workspace test binaries in parallel, and a
# dedicated target dir keeps the lighter build (no dev debug info) from rebuilding the default
# `target/` cache on every switch between this entry and plain `cargo test`.
#
# Usage: bash scripts/rust-fast-test.sh [-p <crate>] [-E '<nextest filter>'] [--test-threads N] ...
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

if ! command -v cargo-nextest >/dev/null 2>&1; then
  echo "cargo-nextest is required for the fast Rust test entry: https://nexte.st/docs/installation/" >&2
  exit 1
fi

# line-tables-only keeps backtrace line numbers while avoiding the full dev debug info whose
# link/write cost dominates incremental test rebuilds. (debug=0 corrupts proc-macro dylibs here.)
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-line-tables-only}"
export CARGO_TARGET_DIR="${BRAID_FAST_TEST_TARGET_DIR:-$root/target/fast}"
exec cargo nextest run --locked "$@"
