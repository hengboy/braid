# Agent Note: Finish an isolated worktree in one step

Status: implemented

English | [中文](2026-12-11-finish-isolated-worktree.zh.md)

## Problem

Work in an isolated worktree ends with uncommitted files. Merging refuses a dirty source and cleaning refuses a dirty tree, so the operator has to find the checkout, commit it by hand, merge it into the branch it was cut from and then remove the checkout. The three steps fail independently and the order matters: cleaning before merging destroys the only copy of the work, and merging after a forgotten commit silently leaves that work behind.

## Decision

- `workspace_finish` is one explicit command, exposed as `Finish` beside `Merge`, `Clean` and `Restore` in the diff toolbar. No turn completion, idle transition or thread deletion starts it on its own.
- The Git port stages every working-tree change with `git add -A` and commits only when the tree is dirty, using `braid: <thread title>` as the subject. A clean checkout skips the commit and still merges.
- The commit and the merge run under the project's repository lock, and the merge uses the recorded `proj_workspaces.base_branch` with the guards a manual merge already enforces: the target branch exists, the main checkout is on it and clean with no operation in progress, and neither source nor main workspace has an active or queued turn. A running terminal blocks the request before anything is committed.
- A conflict or a failed precondition aborts the merge, keeps the new commit, the checkout and the main checkout, and leaves the workspace active. Neither side's code is discarded or overwritten.
- Only a successful merge removes the checkout without force and then marks the workspace cleaned, cancels its pending approvals, releases its watcher, purges exited terminals and schedules the owner's pull-request sync. The cleaned record, approval cancellation and cleanup actions are shared with `workspace_clean`.

## Alternatives considered

- Finishing automatically when a turn completes or the thread becomes idle: declined because any pause would merge half-done work into the target branch and delete the checkout the operator still wants to edit.
- Resolving a conflict by preferring one side: declined because both branches carry work the operator asked to keep, and a silent overwrite is worse than a reported conflict.
- Checking out the target branch when the main checkout sits on another branch: declined because switching the operator's checkout is a larger mutation than the finish request describes.
- Deleting the `braid/*` branch after a successful merge: declined because the branch is the remaining handle for manual repair, and cleanup only promises to remove the worktree.

## Consequences

- A finished conversation becomes read-only until the next send or an explicit `workspace_reopen`, which restores the same checkout; only committed branch content returns. See [Reopen a cleaned workspace to continue its conversation](2026-12-14-reopen-cleaned-workspace.md).
- Finishing requires the main checkout to be on the recorded base branch and clean, so an operator who switched branches or has local edits gets an error and keeps the commit and checkout for a later retry.
- A conflicted finish leaves both sides intact and a retry repeats the commit-then-merge path; a clean tree merges without creating an empty commit.
