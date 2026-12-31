# Git checkpoints, worktrees, forks and guards

Thread-level Git safety: checkpoint snapshots and restore, undo, oversize file disclosure, dirty-worktree clean confirmation, forks and provider capability hints.

## Sub-features

- checkpoint-restore: restoring a checkpoint rewrites the worktree and Undo reverses it.
- oversize-skip: files above `checkpoint_max_file_bytes` are skipped, disclosed and preserved on disk.
- dirty-worktree-guard: force-cleaning a dirty worktree requires explicit confirmation and the workspace reopens afterward.
- fork-divider: forking links the original and forked conversations with a divider.
- capability-hints: provider capability hints gate unavailable actions.

## How to get to it (user POV)

Open a thread in a worktree, make or let the agent make a change, then use the thread's checkpoint/restore control from Review or the thread actions. Clean/remove a worktree from its workspace control; the confirmation dialog names the dirty state. Fork from the thread actions menu.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo` and an active worktree thread. The sandbox host config sets `checkpoint_max_file_bytes = 1024`.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S09`.
- Ad-hoc flow:
  - `control-braid start --project e2e-repo`
  - create/select a worktree-backed thread through the composer or `new-thread`
  - `control-braid snapshot` to find checkpoint, clean and fork actions
  - `control-braid screenshot` before and after a confirmed action
  - `control-braid eval` or `control-braid api` for the resulting workspace/diff projection.
- Use `S09` for exact seed files, 4 KiB oversize fixtures and confirmation assertions.

## Gotchas

- Checkpoint restore and force-clean are destructive. Use disposable fixtures and cancel out during read-only sweeps.
- The oversize skip case relies on the sandbox's 1 KiB checkpoint limit; a file appears "missing" from the snapshot because it was skipped, not because the restore failed.
- Fork creates a new thread and links both conversations; it does not remove the original.
- Provider capability hints are provider-specific; a disabled action may be expected for the chosen model.
- Always close leftover PTY sessions and worktrees before cleanup; see `closeRunningPtySessions` in `scripts/e2e/helpers.js`.
