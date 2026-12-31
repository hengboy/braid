# Thread lifecycle, search and archive

Managing conversations from the sidebar: rename, copy details, delete, pin/archive with undo, archived pagination, search, history navigation and sidebar visibility.

## Sub-features

- rename-copy-delete: rename a thread, copy its details and delete it.
- pin-archive-undo: pin and archive actions revert through the transient undo notice.
- archived-pagination: the Archived section paginates and exposes archived-row actions.
- thread-search: the Search threads dialog finds conversations and opens them.
- history-and-sidebar: Alt+Left/Alt+Right history navigation and Mod+B sidebar toggle.

## How to get to it (user POV)

Open the sidebar; thread cards show the title, status, branch and agent line. Use the row's Thread actions menu for rename, pin, archive, fork and delete. `Search threads` opens the search dialog. `Cmd/Ctrl+B` toggles the sidebar; `Alt+ArrowLeft`/`Alt+ArrowRight` move through thread history.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo` and at least one thread; seed extra rows through `S10` when testing pagination.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S10`.
- Ad-hoc flow:
  - `control-braid start --project e2e-repo`
  - `control-braid new-thread --project e2e-repo`, `control-braid send "hello"` and `wait-settle`
  - `control-braid click --role button --name "Search threads"` then `control-braid type "hello"` and `snapshot`
  - `control-braid press "Meta+KeyB"` for sidebar toggle (use `Control+KeyB` outside macOS)
  - `control-braid screenshot` and `control-braid api /api/projects` for persisted rows.
- The exact row/card selectors and seeded pagination records live in `scripts/e2e/suites/s10-thread-lifecycle-search-archive.js`.

## Gotchas

- The undo notice is transient; capture or click Undo promptly after archive/unpin, or use the fixed suite's controlled timing.
- Delete is destructive. Do not delete fixture threads the suite needs later; restore or recreate them.
- Archived rows live inside a collapsed Archived section and can paginate; absence above the fold is not deletion.
- `Search threads` is not workspace file search; the focus context matters.
- Shortcut rendering differs by platform; use `Ctrl` chords on Windows/Linux.
