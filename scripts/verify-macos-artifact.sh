#!/usr/bin/env bash
#
# Verify a signed Braid Electron macOS application bundle.
#
# Fails unless the bundle is a validly signed application with Braid's bundle
# identifier, certificate-anchored designated requirement, Electron sidecar,
# renderer resources, minimum macOS version, local-network usage text and
# updater metadata. Ad-hoc signatures are rejected.
#
# Usage:
#   verify-macos-artifact.sh <path-to-Braid.app>

set -euo pipefail

EXPECTED_IDENTIFIER="dev.braid.app"

if [ "$#" -ne 1 ]; then
  echo "usage: $(basename "$0") <path-to-Braid.app>" >&2
  exit 2
fi

bundle="$1"

if [ ! -d "$bundle" ]; then
  echo "error: app bundle not found: $bundle" >&2
  exit 1
fi

verify_signature() {
  local target="$1"
  local label="$2"
  local output
  output="$(codesign --verify --strict "$target" 2>&1)" || {
    echo "error: codesign --verify --strict failed for $label ($target)" >&2
    printf '%s\n' "$output" >&2
    exit 1
  }
}

verify_signature "$bundle" "app bundle"

display="$(codesign -dvvv "$bundle" 2>&1 || true)"
requirement_output="$(codesign -d -r- "$bundle" 2>&1 || true)"

identifier="$(printf '%s\n' "$display" | sed -n 's/^Identifier=//p' | head -n 1)"
if [ "$identifier" != "$EXPECTED_IDENTIFIER" ]; then
  echo "error: expected identifier '$EXPECTED_IDENTIFIER', got '${identifier:-<none>}'" >&2
  exit 1
fi

if printf '%s\n' "$display" | grep -q '^Signature=adhoc'; then
  echo "error: bundle is ad-hoc signed (Signature=adhoc): $bundle" >&2
  exit 1
fi

requirement_line="$(printf '%s\n' "$requirement_output" | grep -E 'designated =>' | head -n 1)"
if [ -z "$requirement_line" ]; then
  echo "error: could not read the designated requirement of $bundle" >&2
  printf '%s\n' "$requirement_output" >&2
  exit 1
fi

if ! printf '%s\n' "$requirement_line" | grep -E -q 'certificate (root|leaf) = H"[0-9A-Fa-f]{40}"'; then
  echo "error: designated requirement is not certificate-anchored: $requirement_line" >&2
  exit 1
fi

resources="$bundle/Contents/Resources"
for required in \
  "$resources/app.asar" \
  "$resources/app-update.yml" \
  "$resources/renderer/index.html" \
  "$resources/bin/braid-desktop-host" \
  "$resources/plugins/catalog/braid-catalog.json" \
  "$resources/plugins/agent-team/bin/agent-team-sidecar.mjs"; do
  if [ ! -e "$required" ]; then
    echo "error: missing required bundle resource: $required" >&2
    exit 1
  fi
done
if [ ! -x "$resources/bin/braid-desktop-host" ]; then
  echo "error: sidecar is not executable: $resources/bin/braid-desktop-host" >&2
  exit 1
fi
if [ ! -x "$resources/plugins/agent-team/bin/agent-team-sidecar.mjs" ]; then
  echo "error: agent-team plugin sidecar is not executable: $resources/plugins/agent-team/bin/agent-team-sidecar.mjs" >&2
  exit 1
fi
verify_signature "$resources/bin/braid-desktop-host" "desktop sidecar"

info="$bundle/Contents/Info.plist"
plist_value() {
  /usr/libexec/PlistBuddy -c "Print :$1" "$info" 2>/dev/null || true
}
minimum="$(plist_value LSMinimumSystemVersion)"
case "$minimum" in
  13.*) ;;
  *)
    echo "error: LSMinimumSystemVersion must be 13.x, got '${minimum:-<none>}'" >&2
    exit 1
    ;;
esac
usage="$(plist_value NSLocalNetworkUsageDescription)"
if [ -z "$usage" ]; then
  echo "error: NSLocalNetworkUsageDescription is missing from Info.plist" >&2
  exit 1
fi
bundle_id="$(plist_value CFBundleIdentifier)"
if [ "$bundle_id" != "$EXPECTED_IDENTIFIER" ]; then
  echo "error: Info.plist CFBundleIdentifier '$bundle_id' != '$EXPECTED_IDENTIFIER'" >&2
  exit 1
fi

# The updater feed must not be checked into the app as a Tauri latest.json
# reference; Electron uses app-update.yml with latest-mac.yml.
if grep -q 'tauri' "$resources/app-update.yml" 2>/dev/null; then
  echo "error: app-update.yml still references Tauri" >&2
  exit 1
fi

echo "Verified signed Electron macOS bundle: $bundle ($identifier)"
