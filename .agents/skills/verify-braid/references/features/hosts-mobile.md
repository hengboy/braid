# Multi-host and mobile shell

Surfaces outside the plain desktop browser workbench: the narrow 390x844 mobile shell and the desktop federation bridge that manages local and remote hosts.

## Sub-features

- mobile-shell: 390x844 drawer navigation, composer cascade and a measured approval round trip.
- federated-hosts: host switcher, host-scoped projects, connected/offline status and isolation.
- cross-host-approvals: approvals aggregate across hosts and reflect in the tray badge/popover.
- peer-outage-recovery: a disconnected peer keeps its state and reconnects.
- reveal-in-finder: the Electron bridge exposes Reveal in Finder for a local workspace.

## How to get to it (user POV)

Resize the browser workbench to a narrow viewport to get the drawer shell. In the Electron desktop app with multiple hosts, the sidebar groups conversations by host and the host switcher switches the active host; approvals from all hosts appear in the aggregate surfaces.

## Driving it with verify-braid

Preconditions: signed-in sandbox for most features. Federation and Reveal in Finder need `--surface desktop` and, for the full three-host scenario, the `S13` harness fixtures.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S13`.
- Ad-hoc desktop shell:
  - `control-braid start --surface desktop --project e2e-repo`
  - `control-braid snapshot` and `control-braid screenshot`
  - `control-braid eval "typeof window.braidDesktop"` returns `"object"` on the Electron surface.
- Mobile viewport, federated peers and cross-host approval aggregation are owned by `scripts/e2e/suites/s13-mobile-and-multi-host.js`; the driver starts a single host and fixed 1440x900 viewport.

## Gotchas

- The shared desktop harness starts a plain headless listener that refuses `/api/hosts` and hides peer/reveal controls; federation cases require the suite's `--local-embedded` host plus peers.
- Remote peers need the local origin in `allowed_origins`; otherwise cross-origin sockets and HTTP reads are refused by design.
- The mobile shell is a viewport behavior, not a separate build; a narrow layout may collapse the sidebar into an overlay.
- Reveal in Finder and tray menus are native OS surfaces; mark them manual unless running on the matching desktop harness.
- A peer outage is expected to leave cached rows read-only, not to erase them.
