# Session context, children and background tasks

Thread detail surfaces around the conversation: work log, reasoning, changed-file attribution, the session context panel, child runs, background tasks and worktree setup.

## Sub-features

- work-log: tool/work rows, reasoning rows and attributed changed files render in the timeline.
- session-context-panel: host, changes and steps summary appears in the right-hand context panel.
- child-runs: child sessions and their status/timeline are reachable from the parent thread.
- background-tasks: host and provider background tasks appear in the context panel grouped by host service or running/history.
- worktree-setup: the worktree setup card reports setup, retry and skip states.

## How to get to it (user POV)

Open a thread with tool activity. The work log sits in the timeline; the session context panel opens from the right-workbench `+` menu or the `Customize session context` control. Children and background tasks appear as sections inside that panel; worktree setup appears when a thread starts in an isolated worktree.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo`.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S07`.
- Ad-hoc observation:
  - `control-braid start --project e2e-repo`
  - `control-braid click --role button --name "Customize session context"` (or open the session context panel via its visible control)
  - `control-braid snapshot` and `control-braid screenshot`
  - `control-braid eval` a stable data-testid such as `[data-testid="session-context-panel"]` to confirm presence.
- For child runs, background tasks and worktree setup, prefer suite seeds: the fake provider only streams assistant text and does not emit tool/child events by itself. See `scripts/e2e/suites/s07-session-detail-context-subagent.js`.

## Gotchas

- The deterministic shims only stream assistant text; tool calls, reasoning deltas, child runs and background tasks require suite fixtures or SQL seeds.
- Context panel sections depend on live state (a host may be offline, a change may be empty); snapshot before asserting a specific label.
- Worktree setup cards need an isolated worktree and may involve failure/retry states; do not assume every new thread gets one.
- Fixed sleeps around streaming can hide missing reasoning rows; wait on the final row state or `wait-thread-idle`.
