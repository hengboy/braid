# Command palette and settings

Global navigation and configuration surfaces: command palette, appearance, shortcut recorder, providers, devices, diagnostics redaction and language.

## Sub-features

- command-palette: Cmd/Ctrl+K palette search, keyboard run and focus restore.
- appearance: theme selection, seasonal effects and the shortcut recorder.
- providers-and-devices: provider list, pairing another device and revoking it.
- diagnostics-redaction: redacted diagnostics output in settings.
- language: English default, instant language switch and persistence.

## How to get to it (user POV)

Press `Cmd/Ctrl+K` from most surfaces to open the palette; inside Settings the same chord is preferences search. Click the footer gear (or `Cmd/Ctrl+,`) for Settings. Appearance, Models/Providers, Diagnostics and language controls live in the settings navigation.

## Driving it with verify-braid

Preconditions: signed-in sandbox; fresh `e2e-repo` project for thread-jump palette cases.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S11`.
- Ad-hoc flow:
  - `control-braid start --project e2e-repo`
  - `control-braid press "Meta+KeyK"`, `control-braid type "Settings"`, `control-braid snapshot`
  - `control-braid press "Escape"` to close the palette
  - `control-braid open-settings Appearance`, `control-braid snapshot`, `control-braid screenshot`
  - `control-braid reload` and re-read the stored preference via `control-braid eval "localStorage.getItem('braid.preferences')"`.
- On Windows/Linux use `Control+KeyK` and `Control+Comma`.
- Secondary-device revocation, redacted diagnostics and language assets are exercised in `scripts/e2e/suites/s11-palette-shortcuts-settings.js`.

## Gotchas

- Focus context changes what `Cmd/Ctrl+K` does: with Settings open it opens preferences search instead of the global palette.
- The shortcut recorder captures the next chord on its own focused control; clicking elsewhere or pressing Escape changes the result.
- Revoking another device immediately kills its session; the suite keeps a second minted pairing code for this purpose.
- Diagnostics output is expected to redact credentials; do not attribute missing tokens to a bug.
- Seasonal effects and theme changes persist in local storage/desktop preferences; restore or use a throwaway sandbox.
