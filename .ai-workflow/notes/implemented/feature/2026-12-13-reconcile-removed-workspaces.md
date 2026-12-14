# Agent Note: Reconcile a worktree removed during a turn

Status: implemented

English | [中文](2026-12-13-reconcile-removed-workspaces.zh.md)

## Problem

An agent asked to finish its own isolated worktree removed that checkout while its provider turn was still running. The provider then failed on the missing directory, and the host took the ordinary failure path: the turn was persisted as `workspace_missing`, the thread became `error`, its queue stayed held, and an `active` workspace row kept pointing at a directory that no longer existed — even though the work had already been committed and merged. Nothing in that state was actionable: the checkout could not be retried, the failure code blamed a pre-dispatch problem that had not happened, and the red thread and held queue described a workspace that could never run again.

## Decision

- A provider failure that arrives after an active worktree's checkout disappeared during the turn is persisted `failed` with `workspace_removed`, while a turn that never contacted the provider because the directory was already gone keeps `workspace_missing`; both are terminal for the workspace.
- The same transaction marks the workspace `cleaned`, cancels its queued and staged turns, sets every bound thread `idle` with `queue_held = 0`, closes running child runs and appends one `system` activity. The failed turn keeps its buffered outputs and the tool calls that did the work, so the operator can still read what ran.
- Host startup runs the same reconciliation for every active worktree whose directory is gone, after interrupted turns are classified and before the newest interrupted turn resumes, so a resume pass never dispatches into a cleaned workspace. A legacy `failed` / `workspace_missing` turn that had `started_at` set is renamed `workspace_removed` by that pass.
- `workspace_finish` on a missing checkout runs its existing busy-turn and running-terminal guards, then marks the record `cleaned` and returns `committed = false`, `commit_sha = null` and an empty `merged_commit_sha` instead of failing on the missing checkout. The host deliberately does not infer whether the removed checkout's work was merged; the explicit Finish recorded in [Finish an isolated worktree in one step](2026-12-11-finish-isolated-worktree.md) remains the supported delivery path.

## Alternatives considered

- Inferring completion from Git evidence, such as the last checkpoint tree already present in the base branch or a merge whose second parent descends from the branch head: declined because a checkpoint tree can already be in the base branch through earlier work and unrelated branches can share ancestry, so delivery cannot be distinguished from loss without owning the merge.
- Keeping the thread in `error`: declined because a removed checkout cannot be retried, so the red state and the held queue are not actionable and make the thread look recoverable when it is not.
- Finishing the worktree automatically when the turn completes: declined because the turn may have stopped half-done, and an automatic merge would push incomplete work into the base branch.
- Adding an agent-facing deferred finish in this change: deferred as a new capability. This fix only makes an out-of-band removal terminal; it does not let an agent schedule a later delivery.

## Consequences

- The thread ends read-only with a failed turn plus a system activity explaining the removal, until the next send or an explicit reopen restores the committed branch content; the operator still inspects Git to learn what the removed checkout contained. See [Reopen a cleaned workspace to continue its conversation](2026-12-14-reopen-cleaned-workspace.md).
- Braid changes only its own state: it never touches the branch, the main checkout or the remaining Git objects, so any commit or merge that already happened survives untouched.
- No active workspace points at a missing directory, and queued messages cannot loop against a workspace that will never dispatch them.
- Startup repairs rows written by older builds, so a host upgraded after such an incident converges on the same terminal state instead of keeping a stale `error` thread.
