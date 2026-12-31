# Plugins and extension catalog

The plugin-management page: market, installed list, detail document, install/update/uninstall and core Agent Team availability.

## Sub-features

- market-view: Market tab with a search-row filter popover, persistent Refresh, cached catalog error banner, rotating Recommended banner and category-sectioned rows.
- plugin-detail: full-page detail with README Markdown, anchored sections, sticky action aside and trust/permissions card.
- installed-view: flat installed rows with state filters, in-row Update, toggle, actions menu, changelog popover and By content view.
- install-update-uninstall: direct install/update, access-growth confirmation, local install path validation, uninstall with opt-in data purge.
- agent-team-core: Agent Team core settings and plugin toggle; the core Agent Team remains available without any plugin package.

## How to get to it (user POV)

Open `Plugins` from the sidebar toolbar or Settings. Market rows open Detail; Installed lists active plugins with Update/Disable/Remove actions. Install from the market row or Local install dialog. The Agent Team plugin row lives under Installed.

## Driving it with verify-braid

Preconditions: signed-in sandbox. Catalog and installed plugin fixtures are owned by `S16`; a plain sandbox may show no installed plugin rows.

- Partial deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S16` covers the core Agent Team settings and the Installed Agent Team plugin toggle.
- Ad-hoc observation:
  - `control-braid start --project e2e-repo`
  - `control-braid click --role button --name "Plugins"` (from the sidebar)
  - `control-braid snapshot` and `control-braid screenshot`
- Full Market/Detail/Installed/By-content behavior is also asserted by the Vitest suites under `src/__tests__/`; use those when a fixture is not present in the browser suite.

## Gotchas

- Catalog data can be cached or unavailable; an empty Market with an error banner is a valid state, not necessarily a broken page.
- Installed plugin state is per host sandbox; a normal start has no preinstalled fixture unless the suite seeds one.
- Access-growth confirmation is mandatory when installing/updating a plugin that adds capabilities; do not click through it silently.
- Uninstall's "also delete local data" checkbox is unchecked by default.
- Core Agent Team is built in; do not report missing functionality just because no plugin package is installed.
