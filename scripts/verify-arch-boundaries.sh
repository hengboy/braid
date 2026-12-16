#!/usr/bin/env bash
set -euo pipefail

strict_final=0
root_dir=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --strict-final)
      strict_final=1
      shift
      ;;
    --root)
      if [ "$#" -lt 2 ] || [ "${2#--}" != "$2" ]; then
        echo "verify-arch-boundaries: --root requires a directory" >&2
        exit 2
      fi
      root_dir=$2
      shift 2
      ;;
    *)
      echo "verify-arch-boundaries: unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [ "$strict_final" -eq 1 ] && [ -n "$root_dir" ]; then
  echo "verify-arch-boundaries: --strict-final and --root are mutually exclusive" >&2
  exit 2
fi

if [ -n "$root_dir" ]; then
  if [ ! -d "$root_dir" ]; then
    echo "verify-arch-boundaries: --root is not a directory: $root_dir" >&2
    exit 2
  fi
  cd "$root_dir"
else
  cd "$(dirname "$0")/.."
fi

failures=0
fail() {
  echo "FAIL: $*" >&2
  failures=$((failures + 1))
}
pass() {
  echo "ok: $*"
}

# Print dependency keys that reference another braid crate.
braid_deps() {
  awk '
    /^[[:space:]]*\[/ {
      in_deps = ($0 ~ /dependencies/)
      next
    }
    in_deps && /^[[:space:]]*braid-[A-Za-z0-9_-]+[[:space:]]*=/ {
      line = $0
      sub(/^[[:space:]]*/, "", line)
      sub(/[[:space:]]*=.*/, "", line)
      print line
    }
  ' "$1"
}

check_manifest() {
  local file=$1
  shift
  local allowed="$*"
  if [ ! -f "$file" ]; then
    echo "skip: $file absent (incremental mode)"
    return 0
  fi
  local bad=""
  local dep
  for dep in $(braid_deps "$file"); do
    local found=1
    local allowed_dep
    for allowed_dep in $allowed; do
      if [ "$dep" = "$allowed_dep" ]; then
        found=0
      fi
    done
    if [ "$found" -ne 0 ]; then
      bad="$bad $dep"
    fi
  done
  if [ -n "$bad" ]; then
    fail "$file has disallowed braid dependencies:$bad"
  else
    pass "$file braid dependencies within {$allowed}"
  fi
}

check_crate() {
  local crate=$1
  shift
  check_manifest "crates/$crate/Cargo.toml" "$@"
}

echo "== Rust layering (L1-L4 unidirectional edges)"
if [ ! -f crates/braid-protocol/Cargo.toml ]; then
  fail "crates/braid-protocol/Cargo.toml is missing"
else
  l1_deps=$(braid_deps crates/braid-protocol/Cargo.toml)
  if [ -n "$l1_deps" ]; then
    fail "crates/braid-protocol/Cargo.toml must have zero braid-* dependencies, found:$(printf ' %s' $l1_deps)"
  else
    pass "braid-protocol has zero braid-* dependencies"
  fi
fi
# braid-sandbox is the second leaf: the policy authority every host layer depends on.
check_crate braid-sandbox
check_crate braid-core braid-protocol braid-sandbox
check_crate braid-adapters braid-protocol braid-core braid-sandbox
check_crate braid-git braid-protocol braid-core
check_crate braid-pty braid-protocol braid-core
check_crate braid-server braid-protocol braid-core braid-adapters braid-git braid-pty braid-sandbox
check_crate braid-cli braid-protocol braid-core braid-adapters braid-git braid-pty braid-server braid-sandbox

echo "== src-tauri L5 dependencies stay within the shared host stack"
check_manifest src-tauri/Cargo.toml braid-protocol braid-core braid-adapters braid-git braid-pty braid-server

echo "== No tauri dependencies in crates/*"
tauri_deps=$(grep -rnE '^[[:space:]]*(tauri|tauri-build|tauri-plugin[a-z0-9_-]*)[[:space:]]*=' crates/*/Cargo.toml 2>/dev/null || true)
tauri_tables=$(grep -rnE '^[[:space:]]*\[[^]]*dependencies\.tauri' crates/*/Cargo.toml 2>/dev/null || true)
if [ -n "$tauri_deps" ]; then
  while IFS= read -r line; do
    fail "tauri dependency in a crates/ manifest: $line"
  done <<<"$tauri_deps"
elif [ -n "$tauri_tables" ]; then
  while IFS= read -r line; do
    fail "tauri dependency in a crates/ manifest: $line"
  done <<<"$tauri_tables"
else
  pass "crates/* contain zero tauri dependencies"
fi

echo "== packages/client-runtime stays UI and Tauri free"
if [ -f packages/client-runtime/package.json ]; then
  if grep -qE '"(react|react-dom|@tauri-apps/[^"]*)"[[:space:]]*:' packages/client-runtime/package.json; then
    fail "packages/client-runtime/package.json declares react or @tauri-apps dependencies"
  else
    pass "client-runtime declares no react or @tauri-apps dependencies"
  fi
else
  echo "skip: packages/client-runtime/package.json absent (incremental mode)"
fi

echo "== @tauri-apps/* confined to src/platform/tauri-adapter.ts"
if [ -d src ]; then
  tauri_importers=0
  while IFS= read -r file; do
    [ -z "$file" ] && continue
    tauri_importers=$((tauri_importers + 1))
    if [ "$file" != "src/platform/tauri-adapter.ts" ]; then
      fail "@tauri-apps/* imported outside src/platform/tauri-adapter.ts: $file"
    fi
  done < <(grep -rlF "@tauri-apps/" src 2>/dev/null || true)
  if [ "$tauri_importers" -eq 0 ]; then
    pass "no @tauri-apps/* imports under src/"
  fi
else
  echo "skip: src/ absent (incremental mode)"
fi

echo "== No deep cross-feature imports under src/features"
if [ -d src/features ]; then
  cross_ok=1
  while IFS= read -r file; do
    feature=${file#src/features/}
    feature=${feature%%/*}
    specs=$(grep -oE "['\"]\.\./[^'\"]+['\"]" "$file" 2>/dev/null | tr -d "\"'" || true)
    for spec in $specs; do
      rel=${spec#../}
      target=${rel%%/*}
      [ -d "src/features/$target" ] || continue
      [ "$target" = "$feature" ] && continue
      if [ "$rel" = "$target" ] || [ "$rel" = "$target/index" ] || [ "$rel" = "$target/index.ts" ]; then
        continue
      fi
      cross_ok=0
      fail "direct cross-feature import '$spec' in $file (only '../$target' or '../$target/index' is allowed)"
    done
  done < <(find src/features -type f \( -name '*.ts' -o -name '*.tsx' \) 2>/dev/null || true)
  if [ "$cross_ok" -eq 1 ]; then
    pass "no deep cross-feature imports under src/features"
  fi
else
  echo "skip: src/features absent (incremental mode)"
fi

echo "== No Vercel AI SDK dependencies"
for pkg in package.json packages/*/package.json; do
  [ -f "$pkg" ] || continue
  if grep -qE '"(ai|@ai-sdk/[^"]*|@vercel/ai)"[[:space:]]*:' "$pkg"; then
    fail "$pkg declares a Vercel AI SDK dependency"
  fi
done
pass "no Vercel AI SDK dependencies declared"

if [ "$strict_final" -eq 1 ]; then
  echo "== Final target completeness (--strict-final)"
  for crate in braid-protocol braid-sandbox braid-core braid-adapters braid-git braid-pty braid-server braid-cli; do
    if [ ! -f "crates/$crate/Cargo.toml" ]; then
      fail "strict-final: crates/$crate/Cargo.toml missing"
      continue
    fi
    if [ "$crate" = "braid-cli" ]; then
      entry="src/main.rs"
    else
      entry="src/lib.rs"
    fi
    if [ ! -f "crates/$crate/$entry" ]; then
      fail "strict-final: crates/$crate/$entry missing"
    fi
  done
  [ -d src-tauri ] || fail "strict-final: src-tauri/ missing"
  [ -d packages/client-runtime ] || fail "strict-final: packages/client-runtime/ missing"
  [ -f src/platform/tauri-adapter.ts ] || fail "strict-final: src/platform/tauri-adapter.ts missing"
  [ -d dist ] || fail "strict-final: dist/ missing"
fi

if [ "$failures" -ne 0 ]; then
  echo "arch-boundaries: FAILED ($failures violation(s))" >&2
  exit 1
fi

echo "arch-boundaries: OK"
