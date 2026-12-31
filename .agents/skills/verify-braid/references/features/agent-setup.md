# Agent setup and session history import

First-run onboarding on a local embedded host: provider readiness, native Claude Code/Codex history scan and import, and the empty-history state.

## Sub-features

- provider-readiness: live provider health with copyable install/sign-in commands and Re-check.
- history-scan: scan and filter real Claude Code/Codex session history for the sandbox projects.
- session-preview: search, group, expand metadata, prompt and recent-turn preview.
- continue-or-backfill: continue an imported session in Braid or backfill a thread from it.
- completion-persistence: the setup guide completes and persists; Settings → Providers reopens it.
- empty-history: a fresh HOME with no sessions shows the no-session-history state.

## How to get to it (user POV)

Launch a fresh local-embedded host in a browser with no seeded onboarding preference. The first-run agent setup page shows provider rows; expand Claude Code or Codex history, search/preview a session, then Continue or Backfill. Settings → Providers reopens the guide.

## Driving it with verify-braid

Preconditions: fresh sandbox. The guide is local-embedded-only; use the desktop surface with `--first-run`, or suite `S15` for the browser flow with dedicated local-embedded hosts.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S15`.
- Ad-hoc desktop first-run (the guide is local-embedded-only; verified on the desktop surface):
  - `control-braid start --surface desktop --first-run`
  - `control-braid eval "Boolean(document.querySelector('[data-testid=\"agent-setup-page\"]'))"` returns `true`
  - `control-braid screenshot`, then `control-braid cleanup`
- Browser first-run onboarding with real Claude/Codex history fixtures and the empty-history host is owned by `S15`; a plain `braid serve` sandbox is a remote headless listener, so `start --first-run` on the browser surface does not render the local-embedded guide.

## Gotchas

- Onboarding is gated by the device-local `braid.preferences.agentSetup.completedAt` value; a normal `start` seeds it (browser) or dismisses it (desktop). The guide is local-embedded-only, so the browser path lives in `S15` and the ad-hoc surface is `--surface desktop --first-run`.
- The suite's seeded history is written only into its throwaway `HOME`, never the operator's `~/.claude` or `~/.codex`.
- Provider readiness reflects the sandbox shims/paths; a missing real CLI is a valid state, not a regression.
- Session import builds threads keyed by provider session id; empty sessions and cross-project conflicts are rejected by design.
- Re-entering setup from Settings → Providers is read-only on remote hosts; the local embedded host is the editable one.
