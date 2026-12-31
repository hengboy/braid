# Tools: usage, forge and quotas

Host-wide tool pages reached from the sidebar footer: usage metrics, pull requests/issues (forge) rows and links, unavailable-provider recovery, and official plan quotas.

## Sub-features

- usage-views: usage periods, metric tabs and Back navigation.
- forge-list: live forge rows, search, sort, filter and refresh.
- forge-unavailable: provider-unavailable state and provider restore.
- forge-links: PR/Issue links open in the built-in browser.
- plan-quotas: official plan quotas appear in Usage and the composer model picker.

## How to get to it (user POV)

Use the sidebar footer actions: `Usage`, `Pull requests` and `Issues`. Usage has period and metric tabs; forge pages expose a table with search/sort/filter/refresh. Clicking a forge link opens it in the right-hand Browser tab. Model quota badges appear in the composer cascade.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo`; the sandbox `gh` shim supplies forge data locally.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S12`.
- Ad-hoc observation:
  - `control-braid start --project e2e-repo`
  - `control-braid click --role button --name "Usage"` then `control-braid snapshot` and `control-braid screenshot`
  - return toward the workbench with the visible Back control
  - `control-braid network-log` corroborates the authenticated reads.
- Forge error/restore, quota seeding and built-in browser link handoff are owned by `scripts/e2e/suites/s12-tools-usage-forge.js`.

## Gotchas

- Forge data comes from the sandbox `gh` shim, not the public internet. Never point a test at a real shared repository.
- Search, sort, filter and refresh are eventually consistent with the shim; wait for visible row state instead of fixed sleeps.
- The unavailable state is intentionally produced by a failing shim; restoring the provider is part of the proof.
- Usage plan quotas depend on provider/account state; missing quota UI can be expected when the fixture lacks it.
- Forge links intentionally open in the built-in browser tab, not the OS browser; assert the in-app tab rather than an external popup.
