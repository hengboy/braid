#!/usr/bin/env bash
# Shared shell setup for the soak and chaos harnesses.
# Callers set HARNESS_NAME, SCRIPT_DIR and REPO_ROOT before sourcing this file.

log() { printf '[%s %s] %s\n' "$HARNESS_NAME" "$(date +%H:%M:%S)" "$*" >&2; }
die() { printf '%s.sh: %s\n' "$HARNESS_NAME" "$*" >&2; exit 2; }

require_harness_prerequisites() {
  command -v node >/dev/null 2>&1 || die "node is required (Node.js >= 22 with global WebSocket)"
  node -e 'process.exit(typeof WebSocket === "function" ? 0 : 1)' >/dev/null 2>&1 \
    || die "Node.js >= 22 with global WebSocket is required (found $(node --version 2>/dev/null || echo unknown))"
  command -v curl >/dev/null 2>&1 || die "curl is required"
  command -v ps >/dev/null 2>&1 || die "ps is required"
}

find_braid_binary() {
  local candidate
  if [[ -n "${BRAID_BIN:-}" ]]; then
    [[ -x "$BRAID_BIN" ]] || die "BRAID_BIN=$BRAID_BIN is not executable"
    printf '%s\n' "$BRAID_BIN"
    return 0
  fi
  for candidate in "$REPO_ROOT/target/release/braid" "$REPO_ROOT/target/debug/braid"; do
    if [[ -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  candidate="$(command -v braid 2>/dev/null || true)"
  if [[ -n "$candidate" && -x "$candidate" ]]; then
    printf '%s\n' "$candidate"
    return 0
  fi
  return 1
}
