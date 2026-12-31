# Desktop shell and sidecar

The Electron desktop application and its Rust sidecar: `app://braid` workbench launch, window/preload IPC, loopback proxy, native tray/menu/helpers and updater state.

## Sub-features

- core-shell: Electron loads `app://braid`, embedded sidecar serves the workbench and first-run onboarding finishes.
- proxy-relay: the desktop local host endpoint exposes a loopback relay on its own port.
- native-bridge: `window.braidDesktop` preload API, tray badge and menu updates, app quit guard and Reveal in Finder.
- updater: update state, feed checks, restart/pending states and migration paths.
- desktop-projects: Add project from the desktop shell's own dialog flow.

## How to get to it (user POV)

Launch the packaged/dev Electron app. The window opens on `app://braid`; the sidecar starts inside the desktop host process. The tray menu and badge live in the OS menu bar; window close may show the quit guard. Updates appear in the sidebar Updates popover.

## Driving it with verify-braid

Preconditions: desktop artifacts built (`pnpm build`, `cargo build -p braid-desktop-host`, `pnpm --dir desktop build`).

- Fixed deterministic coverage:
  - `node scripts/verify-braid/control-braid.mjs suite --surface desktop --suite core`
  - `node scripts/verify-braid/control-braid.mjs suite --surface desktop --suite proxy,native,upgrade`
- Ad-hoc desktop session:
  - `control-braid doctor --surface desktop`
  - `control-braid start --surface desktop --project e2e-repo`
  - `control-braid snapshot`, `control-braid screenshot`
  - `control-braid eval "typeof window.braidDesktop"` returns `"object"`
  - `control-braid api /api/projects` uses the desktop local-host endpoint token.
  - `control-braid cleanup`
- Use `--first-run` on `start` to observe the desktop onboarding surface instead of dismissing it.
- `scripts/verify-braid/control-braid.mjs suite --surface desktop -- <args>` forwards all runner options to `desktop/e2e/runner.mjs`.

## Gotchas

- Desktop pages are `app://braid`, not HTTP; same-origin relative fetches do not carry the host token. Use the driver's `api`/`eval` path, which reads `window.braidDesktop.getLocalHostEndpoint()`.
- `--live` is not supported on the desktop surface; desktop sessions use deterministic provider shims.
- Tray interactions, native context menus, system permission dialogs and real update installation are OS-native; mark them manual unless the fixed suite covers the exact IPC path.
- `app.exit(0)` is the harness shutdown path that avoids the interactive quit guard; do not assume a normal window close exits immediately.
- Desktop `Add project` uses its own dialog sequence and must avoid the browser helper's native-folder-picker path.
