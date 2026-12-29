# Desktop release runbook (Tauri → Electron)

This runbook covers the one-time bridge release, Electron release pipeline,
remote-origin and signing configuration, self-update, rollback, uninstall and
troubleshooting. It is the operator-facing authority for `desktop/` and
`desktop-host/`.

## 1. Release channels and version sources

- Desktop application version lives in `desktop/package.json`; the root
  `package.json`, `Cargo.toml` and `Cargo.lock` workspace version stay in step.
- Tauri used `latest.json` (minisign). Electron uses
  `latest-mac.yml` / `latest.yml` + `.blockmap` (electron-builder). The two
  feeds are not compatible: an old Tauri client can never auto-update into the
  Electron shell.
- Release matrix: macOS 13 Ventura+ arm64 (`dmg` + `zip` + `latest-mac.yml`)
  and Windows 10+ x64 NSIS (`exe` + `latest.yml` + `.blockmap`). No Linux,
  Intel macOS or Windows arm64 builds are supported.

## 2. Bridge release (last Tauri build)

1. Build and publish the bridge tag (for example `v0.1.9`) from a checkout
   that still contains `src-tauri/`. The bridge exports the workbench's
   `braid.*` localStorage state to `~/.braid/desktop-ui-state.json` (schema
   version 1, mode `0600`, atomic sibling temp rename) on startup, changes and
   exit.
2. Tell operators to install the Electron build after the bridge build. The
   bridge export file is written continuously until the Electron app first
   starts; `~/.braid` (SQLite, blobs, worktrees, config, logs, browser
   profiles, remote host registry) is shared unchanged.
3. Release Electron with a strictly higher semver (for example `v0.2.0`).

## 3. Electron first start and migration

- On first start the Electron main process reads
  `~/.braid/desktop-ui-state.json`. The sandboxed preload requests it
  synchronously before page scripts run, imports only keys absent from
  Chromium's `app://braid` localStorage (existing Electron values win; unknown
  `braid.*` keys are preserved), writes
  `~/.braid/desktop-ui-state.migrated.json`, and deletes the source export.
- A valid file with all keys already present still completes and deletes the
  source. A corrupt/unsupported export shows an explicit "UI preferences were
  not migrated" notice and leaves the file in place for diagnosis. When no
  export exists, interface preferences start fresh silently while host data
  stays intact.
- `~/.braid/electron` is the fixed Chromium `userData` directory. Never change
  it or `app://braid` after release: together they are the localStorage key
  namespace.

## 4. Remote hosts and `allowed_origins`

- The local embedded host accepts `app://braid` (plus configured origins and
  debug Vite origins). A remote headless host must list the desktop origin in
  its `~/.braid/config.toml`:
  ```toml
  allowed_origins = ["app://braid", "tauri://localhost", "http://tauri.localhost"]
  ```
  Keep the Tauri origins during transition so still-running bridge clients keep
  working; remove them after all remote operators upgrade.
- If a remote peer rejects the desktop origin, Braid shows actionable guidance:
  add `app://braid` to `allowed_origins` in the remote `config.toml` and
  restart the remote host. Never disable `webSecurity` or add wildcard origins.
- All non-loopback renderer and updater traffic goes through the local host
  relay (`session.setProxy`, loopback bypass
  `<local>;localhost;127.0.0.1;[::1];::1`); QUIC, WebRTC non-proxied UDP and
  preconnect are disabled. LAN plaintext `http`/`ws` is still subject to
  Chromium mixed-content rules; use HTTPS/WSS or the host relay for LAN peers.

## 5. Signing, notarization and keychain

- App identity is immutable: `appId = dev.braid.app`, `productName = Braid`,
  keychain service `dev.braid.app`, data dir `~/.braid`, origin `app://braid`.
- macOS: Developer ID Application certificate + notarization. Team ID must not
  change. Electron helpers/frameworks plus the `extraResources` sidecar
  `braid-desktop-host` are signed (`mac.binaries` in
  `desktop/electron-builder.yml`). `Info.plist` carries
  `LSMinimumSystemVersion=13.0` and `NSLocalNetworkUsageDescription`.
  `@electron/fuses` disables `RunAsNode`, `EnableNodeCliInspectArguments`,
  `EnableNodeOptionsEnvironmentVariable` and enforces `OnlyLoadAppFromAsar`.
- Windows: NSIS per-machine installer with AUMID `dev.braid.app`, valid
  Authenticode signature and `verifyUpdateCodeSignature`; sidecar signing and
  publisher name match the installer. Unsigned/checksum-only acceptance
  requires the explicit operator flag on `scripts/verify-windows-artifact.ps1`.
- Keychain ACL: the signing identity change can trigger a Keychain prompt for
  existing remote-host credentials stored under `dev.braid.app`. Guide the
  operator to allow access once; if denied, remove and re-pair the remote host
  so a fresh credential is stored.

## 6. Build and package

```bash
pnpm install --frozen-lockfile
pnpm build
cargo build --release -p braid-desktop-host --locked
pnpm --dir desktop build
pnpm --dir desktop exec electron-builder --mac --arm64 --publish never
# Windows runner:
pnpm --dir desktop exec electron-builder --win nsis --x64 --publish never
bash scripts/verify-macos-artifact.sh "desktop/release/mac-arm64/Braid.app"
powershell -File scripts/verify-windows-artifact.ps1 desktop/release/Braid-Setup-<version>.exe
```

`beforePack` (`desktop/scripts/before-pack.cjs`) invokes
`desktop/scripts/prepare-pack.mjs`, which rebuilds `dist/` and the release
sidecar and rejects stale output. The renderer and sidecar are
`extraResources`; `app.asar` contains only `desktop` main-process code and
runtime dependencies.

## 7. Publishing and update feed switch

Order on a tag release (`.github/workflows/release.yml`):

1. Build and sign both platforms; verify artifacts locally/CI.
2. Upload installers and blockmaps first.
3. Upload `latest-mac.yml` and `latest.yml` last, so no client can observe a
   manifest whose artifact is missing.
4. Nightly builds stay prereleases and never update `latest*.yml`.
5. Never publish the Tauri `latest.json` from the Electron workflow.

## 8. Self-update and rollback drills

- Update state machine: `idle → checking → up_to_date | available →
  downloading → restart | error`. `autoDownload=false` and
  `autoInstallOnAppQuit=false`; installation runs only from the user's restart
  action: the shell asks the sidecar to detach, keeps the embedded host and its
  running turns alive, and then calls `quitAndInstall(false, true)`. The
  replacement desktop process attaches over the sidecar's owner-only loopback
  control port and receives the same live in-memory endpoint and session token;
  an update never stops or restarts the backend service. A normal Quit still
  stops the sidecar explicitly.
- updater traffic uses the `electron-updater` partition with the same relay
  proxy as the workbench, and its logs pass through the sidecar's redacted
  logger.
- Update drill: install the previous Electron version in `/Applications`
  (macOS) or per-machine Windows, publish a higher version, check, download,
  restart, confirm the detached sidecar stayed alive with active work intact,
  the new desktop process reattached to its live endpoint and the new version
  keeps all `~/.braid` data; then Quit normally and confirm the sidecar exits.
- Rollback drill: uninstall the Electron version, manually install the last
  Tauri build (`dmg`/NSIS) or previous Electron installer. Chromium
  `app://braid` localStorage does not transfer back to WebKit/WebView2; host
  data under `~/.braid` remains. Document the resulting UI preference reset.

## 9. Uninstall

- macOS: quit Braid, move `Braid.app` to Trash. `~/.braid` is preserved unless
  the operator removes it; keychain entries under `dev.braid.app` remain.
- Windows: uninstall via Settings/Apps (`Braid`, per-machine). `%USERPROFILE%\.braid`
  and Credential Manager entries under `dev.braid.app` are preserved unless
  removed manually.

## 10. Troubleshooting and upgrade checkpoints

- Sidecar handshake failure: check `~/.braid/logs/braid.log.*`; Electron
  reports the failure dialog and exits nonzero. No token is written to argv,
  environment or disk.
- Sidecar crash: Electron reports a recoverable error dialog with Quit/Restart.
  `query-session-end`/`session-end` never block Windows shutdown; stdin EOF
  triggers ordered host shutdown.
- Approval popover: if it steals focus or covers fullscreen Spaces on a new OS
  or Electron major, verify `showInactive()` + `focusable:false` +
  `popoverOrigin` clamping against the tray bounds before shipping.
- Electron future upgrade checkpoint: newer Chromium may enforce Local Network
  Access (LNA) for loopback/LAN requests; grant `loopback-network` /
  `local-network` permission only to the app origin in the permission handler
  and add an Electron E2E case. Keep the signing Team ID and update-manifest
  signing anchors unchanged; review Electron's 8-week release cadence.
- Tauri feed cutover: after the transition window, remove `latest.json`
  publishing and Tauri origins from remote host configs; keep the bridge export
  capability available in the last Tauri build for operators who roll back.
