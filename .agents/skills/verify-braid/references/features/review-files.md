# Review workbench, diffs and files

The right-hand review and file surfaces: live working-tree diff, edit-files rail, Files panel with dynamic tabs, and HTML/SVG previews routed into the built-in browser.

## Sub-features

- live-diff-watcher: a workspace file change refreshes the diff through the host event without reload, and view controls work.
- edit-files-rail: Agent Edit Files rail filters, jumps to a file, resizes and opens the commit affordance.
- files-panel: browse, search workspace files and open dynamic file tabs.
- previews: HTML and SVG previews open in the built-in browser instead of the OS browser.
- empty-and-scope-states: a clean working tree is valid; repo/scope switches update the diff cards.

## How to get to it (user POV)

Open Review from the single Changes row in the session context panel. The diff cards list changed files; the rail filters them. Open Files from the app panes shortcut or right-workbench `+` menu to browse and search; click a file row to open a tab, or Preview on a supported HTML/SVG file.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo` and an active thread/worktree.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S08`.
- Ad-hoc observation:
  - `control-braid start --project e2e-repo`
  - Open a thread or create one, then open Review/Files through their visible controls.
  - `control-braid snapshot`, `control-braid screenshot`
  - `control-braid network-log` and `control-braid console` corroborate the watcher/API reads.
- For deterministic file mutations and isolated worktrees, use `S08`; every case owns its own `e2e-repo` worktree.

## Gotchas

- The sandbox `e2e-repo` is a real Git repository; write fixtures only in its isolated worktree, not in a shared branch.
- Commit actions are split (primary Commit plus a More commit actions caret); cancel destructive git operations during read-only sweeps.
- An empty working tree is a valid state, not a driver failure.
- Previews open in a dynamic Browser tab; a plain page screenshot of the main workbench may not include the preview content until the tab is focused.
- The exact card, rail and tab selectors live in `scripts/e2e/suites/s08-workbench-diff-files.js`.
