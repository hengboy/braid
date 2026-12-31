# Onboarding and authentication

How a browser reaches the embedded single-binary workbench, pairs with the host, keeps an HttpOnly session, handles signed-out projections and deep links, logs out and pairs again.

## Sub-features

- embedded-spa-bootstrap: the copied `braid` binary serves the embedded SPA and deep links.
- pairing-dialog: `#pairing-code` redemption creates the HttpOnly `braid_session` cookie.
- unauthenticated-projection: signed-out API reads fail closed and the shell does not render authenticated chrome.
- logout-and-repair: logout revokes the session; redeeming a fresh pairing code restores it.

## How to get to it (user POV)

Open the host URL in a fresh browser context: the pairing dialog asks for the code printed by `braid serve --pair`. After pairing, the workbench shell (sidebar, search, composer) renders. Logout lives in the account footer; pairing again uses a newly minted code from `braid pair`.

## Driving it with verify-braid

Preconditions: fresh build artifacts and a fresh sandbox. `control-braid start` handles the normal pairing path automatically because the driver needs an authenticated page to run other commands.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S01`.
- Ad-hoc authenticated check: `control-braid start`, then `control-braid api /api/projects` returns a JSON projection and `control-braid eval "location.origin"` shows the host origin.
- Use `control-braid snapshot` to confirm the sidebar and composer exist, then `control-braid screenshot`.
- Continue the signed-out, logout and re-pair paths through `S01`; it owns the fresh-context flow and checks that no token lands in browser storage.

## Gotchas

- `control-braid start` pairs during startup, so it cannot by itself observe the signed-out screen; use suite `S01` for that path.
- `[data-component="root"]`-style generic roots are not proof of signed-in state; assert on real authenticated chrome and missing pairing dialog.
- Browser console logs during initial navigation can contain expected 401/WebSocket failures before pairing completes. Check their timestamps before filing a regression.
- Never copy the pairing code or session cookie into evidence. The driver session token is stored in `target/verify-braid/session.json` with mode `0600`.
- The source of truth for exact selectors and cookie assertions is `scripts/e2e/suites/s01-bootstrap-auth.js`.
