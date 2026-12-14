# Agent Note: Reopen a cleaned workspace to continue its conversation

Status: implemented

English | [中文](2026-12-14-reopen-cleaned-workspace.zh.md)

## Problem

Finish and Clean remove the isolated checkout and mark the workspace cleaned. Every message, queued-turn edit, promote and resume command then refuses the workspace as inactive, so the conversation is read-only and further work needs a new thread. That loses continuity: the operator must retype context, and a thread that paused after delivery cannot answer a follow-up question or fix a regression in the same checkout.

## Decision

- `workspace_reopen` restores a cleaned worktree in place. It keeps the same workspace id, path and branch, checks out an existing branch without resetting it, recreates only a missing branch from the recorded base, locks the checkout and reattaches the watcher.
- A message submitted to a cleaned workspace runs the same reopen before the turn is inserted. The first send after Finish continues in the same conversation; a rejected reopen persists no message and no turn and leaves the workspace cleaned.
- Reopen is idempotent: an already open workspace or a checkout left by a crashed attempt is adopted instead of duplicated, and the transaction that follows flips the row to `active`.
- The result reports `branch_recreated` and `branch_integrated`; the latter is true only when an existing branch was already contained in the base. The UI explains that only committed content returns.
- The diff toolbar and the cleaned thread notice offer the explicit action when the host advertises `supports_workspace_reopen`; the composer stays enabled for a cleaned workspace on such a host because the send itself is the primary path.
- An `active` workspace whose directory disappeared still reconciles through `workspace_missing`/`cleaned` first; auto-reopen is limited to the state that records a completed cleanup.

## Alternatives considered

- Explicit reopen only: declined because it adds a separate step to the common "delivered, then follow up" path; the command remains as the secondary action.
- Moving the thread to the main checkout: declined because it loses the worktree branch, checkpoint scope, pull-request association and the provider session's working directory.
- Creating a new workspace or thread and importing history: declined because it duplicates conversation rows, loses checkpoint refs and splits the pull-request link.
- Auto-reopening an active workspace whose directory vanished: declined because the disappearance can mean uncommitted work was lost; the existing failure and reconcile notice stay visible before the next send restores only committed content.

## Consequences

- A finished or cleaned conversation is no longer a dead end; the next message restores the checkout and continues with the same provider session.
- Reopen restores committed branch content only. Files removed while uncommitted cannot be recovered, and a squash- or rebase-merged branch may conflict on a later Finish; Finish still aborts and keeps both sides.
- The workspace row, checkpoint refs, pull-request rows and thread history stay attached to the same identifiers, so no migration is needed and no journal is rewritten.
- A rejected reopen is the send's error and no partial state survives the transaction; a crash between the Git mutation and the projection commit converges on the next request.
