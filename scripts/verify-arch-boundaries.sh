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
check_crate braid-core braid-protocol
check_crate braid-adapters braid-protocol braid-core
check_crate braid-git braid-protocol braid-core
check_crate braid-pty braid-protocol braid-core
check_crate braid-browser braid-protocol braid-core
check_crate braid-plugins braid-protocol braid-core
check_crate braid-server braid-protocol braid-core braid-adapters braid-git braid-pty braid-browser braid-plugins
check_crate braid-cli braid-protocol braid-core braid-adapters braid-git braid-pty braid-server braid-plugins

echo "== desktop-host depends only on shared host crates"
check_manifest desktop-host/Cargo.toml braid-protocol braid-core braid-adapters braid-git braid-pty braid-browser braid-server braid-plugins

echo "== No Tauri dependencies in any workspace crate or manifest"
tauri_deps=$(grep -rnE '^[[:space:]]*(tauri|tauri-build|tauri-plugin[a-z0-9_-]*)[[:space:]]*=' crates/*/Cargo.toml desktop-host/Cargo.toml Cargo.toml 2>/dev/null || true)
tauri_tables=$(grep -rnE '^[[:space:]]*\[[^]]*dependencies\.tauri' crates/*/Cargo.toml desktop-host/Cargo.toml Cargo.toml 2>/dev/null || true)
if [ -n "$tauri_deps" ]; then
  while IFS= read -r line; do
    fail "tauri dependency in workspace manifest: $line"
  done <<<"$tauri_deps"
elif [ -n "$tauri_tables" ]; then
  while IFS= read -r line; do
    fail "tauri dependency in workspace manifest: $line"
  done <<<"$tauri_tables"
else
  pass "crates/*, desktop-host and root Cargo.toml contain zero tauri dependencies"
fi

echo "== packages/client-runtime stays UI, Electron and Tauri free"
if [ -f packages/client-runtime/package.json ]; then
  if grep -qE '"(react|react-dom|electron|electron-updater|@tauri-apps/[^"]*)"[[:space:]]*:' packages/client-runtime/package.json; then
    fail "packages/client-runtime/package.json declares react, electron or @tauri-apps dependencies"
  else
    pass "client-runtime declares no react, electron or @tauri-apps dependencies"
  fi
else
  echo "skip: packages/client-runtime/package.json absent (incremental mode)"
fi

echo "== src/ never imports electron or @tauri-apps"
if [ -d src ]; then
  bad_imports=0
  while IFS= read -r file; do
    [ -z "$file" ] && continue
    bad_imports=$((bad_imports + 1))
    fail "renderer source imports electron or @tauri-apps: $file"
  done < <(grep -rlE "(from[[:space:]]+['\"](electron|@tauri-apps/[^'\"]+)['\"]|require\(['\"](electron|@tauri-apps/[^'\"]+)['\"]\)|import\(['\"](electron|@tauri-apps/[^'\"]+)['\"]\))" src 2>/dev/null || true)
  if [ "$bad_imports" -eq 0 ]; then
    pass "no electron or @tauri-apps imports under src/"
  fi
else
  echo "skip: src/ absent (incremental mode)"
fi

echo "== Vite entry has no Tauri or Electron preload leakage"
if [ -f index.html ]; then
  if grep -qE '(src-tauri|@tauri-apps|tauri://)' index.html; then
    fail "index.html references Tauri"
  else
    pass "index.html has no Tauri references"
  fi
fi

echo "== No Tauri packages or legacy shell pointers in package manifests"
for pkg in package.json pnpm-workspace.yaml desktop/package.json packages/*/package.json sidecars/*/package.json; do
  [ -f "$pkg" ] || continue
  if grep -qE '(@tauri-apps/|"tauri"[[:space:]]*:)' "$pkg"; then
    fail "$pkg still declares a Tauri dependency or script"
  fi
done
pass "no package manifest declares Tauri dependencies"

echo "== desktop/ may import electron, src/ must not"
if [ -d desktop/electron ]; then
  if grep -rqE "(from[[:space:]]+['\"]electron['\"]|require\(['\"]electron['\"]\))" desktop/electron 2>/dev/null; then
    pass "desktop/electron uses the Electron main/preload APIs"
  else
    fail "desktop/electron does not import electron"
  fi
else
  echo "skip: desktop/electron absent (incremental mode)"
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
      case "$rel" in
        /*|../*|..) continue ;;
      esac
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
for pkg in package.json desktop/package.json packages/*/package.json sidecars/*/package.json; do
  [ -f "$pkg" ] || continue
  if grep -qE '"(ai|@ai-sdk/[^"]*|@vercel/ai)"[[:space:]]*:' "$pkg"; then
    fail "$pkg declares a Vercel AI SDK dependency"
  fi
done
pass "no Vercel AI SDK dependencies declared"

if [ "$strict_final" -eq 1 ]; then
  echo "== Final target completeness (--strict-final)"
  for crate in braid-protocol braid-core braid-adapters braid-git braid-pty braid-browser braid-plugins braid-server braid-cli; do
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
  [ -f desktop-host/Cargo.toml ] || fail "strict-final: desktop-host/Cargo.toml missing"
  [ -f desktop-host/src/lib.rs ] || fail "strict-final: desktop-host/src/lib.rs missing"
  [ -f desktop-host/src/main.rs ] || fail "strict-final: desktop-host/src/main.rs missing"
  [ -f desktop/package.json ] || fail "strict-final: desktop/package.json missing"
  [ -f desktop/electron/main.ts ] || fail "strict-final: desktop/electron/main.ts missing"
  [ -f desktop/electron/preload.cts ] || fail "strict-final: desktop/electron/preload.cts missing"
  [ -f desktop/electron-builder.yml ] || fail "strict-final: desktop/electron-builder.yml missing"
  [ -f src/platform/electron-adapter.ts ] || fail "strict-final: src/platform/electron-adapter.ts missing"
  [ -d packages/client-runtime ] || fail "strict-final: packages/client-runtime/ missing"
  [ -f dist/index.html ] || fail "strict-final: dist/index.html missing"
  [ -f desktop/dist/main.js ] || fail "strict-final: desktop/dist/main.js missing"
  [ -f desktop/dist/preload.cjs ] || fail "strict-final: desktop/dist/preload.cjs missing"
  if [ -e src-tauri ]; then
    fail "strict-final: legacy src-tauri/ still exists"
  fi
  if [ -f src/platform/tauri-adapter.ts ]; then
    fail "strict-final: legacy src/platform/tauri-adapter.ts still exists"
  fi
fi

if [ "$failures" -ne 0 ]; then
  echo "arch-boundaries: FAILED ($failures violation(s))" >&2
  exit 1
fi

echo "arch-boundaries: OK"
