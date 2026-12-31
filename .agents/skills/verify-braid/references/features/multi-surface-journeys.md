# Multi-surface journeys

Journeys that span several features. Per-surface selectors live in the linked files; read those first, then sequence the journey. Baseline preconditions in [the feature-map README](README.md) apply.

## Multi-thread isolation with streaming and queue

Two threads live at once must not corrupt each other, and queued follow-ups must survive a switch.

- Start `control-braid start --project e2e-repo`; register/select the project.
- Open thread A with `new-thread --project e2e-repo`, send a long-running fixture prompt.
- While A streams, open thread B with `new-thread --project e2e-repo`, send another prompt and wait for its reply.
- Switch back to A (snapshot then click the A row); assert A's stream and queued follow-up are intact and B is unaffected.
- Queue a follow-up in A, switch to B and back, then `reload`; assert the queue and drafts persist.
- Evidence: `snapshot`, `screenshot` for both threads, `wait-settle`, `console`, `network-log`.
- Exact seeding and selectors: `S05` and `S10`; cross-feature contract in `docs/workbench-contracts.md`.

## Review diff, checkpoint restore and undo

- In an isolated worktree thread, mutate a file through the fixture or agent tool path.
- Assert the live diff updates via host event (not reload), then restore a checkpoint and confirm Undo reverses it.
- Verify the Files panel and any HTML/SVG preview still open the right content after the restore.
- Evidence: `snapshot` of diff cards, `screenshot` before/after, `console`/`network-log`, `eval` of diff state.
- Exact fixture files, 1 KiB checkpoint limit and confirmation dialogs: `S08` and `S09`.

## Built-in browser annotation to composer to timeline

- Open a local loopback fixture in the session's Browser tab.
- Use page annotation/Add to Chat; assert the pending composer item appears with the quoted context and attachment.
- Send and assert the timeline renders the expandable annotation block/capsule.
- Evidence: browser and composer screenshots, `snapshot`, `eval` of persisted `braid.composer-drafts` before send, `reload` round trip.
- Keep pages local and allowed by the Space policy; exact flow in `S14` and `docs/workbench-contracts.md`.

## Settings persistence across reload

- Open Settings, change a persisted preference (theme/language/shortcut), then `reload`.
- Assert the setting and visible UI match after reload; use `eval` to read `braid.preferences` or the relevant preference key.
- Do not change unrelated persistent preferences; restore in a throwaway sandbox.
- Exact provider/device/redaction and shortcut recursion cases: `S11`.

## Multi-host desktop journey

- Start `control-braid start --surface desktop --project e2e-repo` for the shell check; the three-host federation scenario needs `S13`'s `--local-embedded` primary host plus remote peers.
- Switch hosts, confirm projects/threads stay host-scoped, create a cross-host approval and verify the tray badge/popover aggregate; take one peer offline and confirm reconnect behavior.
- Evidence: `snapshot`/`screenshot` per host, `api` projections through the desktop endpoint, tray badge state through `window.braidDesktop`.
- Exact peer setup, `allowed_origins`, outage and Reveal in Finder fixtures live in `scripts/e2e/suites/s13-mobile-and-multi-host.js`.

## Agent Team delivery loop

- In an Orchestrator thread, submit a plan, confirm the `plan_confirm` card, then let fake-provider workers run.
- Assert worker cards/batch grouping, Artifacts pin/unpin, worker detail and failed-worker Retry; finish at the delivery card and check Usage By Agent distribution.
- Evidence: snapshots at plan/worker/delivery stages, screenshots, `eval`/`api` readbacks, `wait-thread-idle`.
- Exact prompts, fake worker scripts, worktree writes and RPC seeds are in `scripts/e2e/suites/s16-agent-team-v5.js`.

## Empty, cancel and error variants

Every journey above also has non-happy paths that belong in the proof:

- cancelling a destructive confirmation (worktree clean, delete, merge, uninstall) leaves state unchanged;
- aborting a streaming turn leaves a cancelled state, not a silent success;
- an unavailable provider/forge/catalog produces a visible error/empty surface and recovers after retry/restore;
- a reload during a pending queue/approval never drops persisted work.

Name any path the current fixture cannot reach and why (provider, entitlement, OS native surface or missing seed) instead of claiming it passed.
