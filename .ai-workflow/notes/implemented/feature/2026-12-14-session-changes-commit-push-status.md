# Agent Note: Session change commit and push status with checkout hooks

Status: implemented

English | [中文](2026-12-14-session-changes-commit-push-status.zh.md)

## Problem

The session context card always rendered an `Uncommitted` badge and refreshed only its diff, while a session's commit or push happened outside Braid in the checkout. After an agent or terminal committed, the badge stayed misleading and the push preview kept a stale ahead count; external automation had no session hook for either transition.

## Decision

- `braid_git::checkout_progress` reports `HEAD`, the resolved push base, its subject and the commits ahead, using the same base order as the push preview (`@{upstream}`, then `origin/<branch>`, then `origin/HEAD`).
- The workspace watcher marks a change as `git_metadata` when any accepted path has a `.git` component, while `.git/objects` stays filtered. The workspace bridge reads progress only for those events, on an active main checkout or worktree with a branch.
- The bridge keeps one observation per workspace and the first sighting records only. A changed `HEAD` reports `changes.committed`, and commits-ahead falling from positive to zero reports `changes.pushed`; one observation can produce both, commit first.
- Both hooks are detached observations carrying `workspace_id`, `branch`, `head` and, for a commit, `subject`, with the workspace's first thread as the thread context. They never persist thread state and never enter the wire event stream.
- The Changes row keeps one badge: `Uncommitted` while the diff has files, `Pushed` when the diff has loaded clean and a ready push preview reports `ahead === 0`, and `Committed` otherwise. A pending or failed diff read never claims `Pushed`. The push preview refreshes from the same workspace file-change counter as the diff.

## Alternatives considered

- Adding a `ServerEvent` variant for commits and pushes: declined because the state is derived from Git, is not persisted, and the existing `workspace_files_changed` frame already refreshes the card.
- Running the observation on every file event: declined because a content edit cannot change `HEAD` or the push base and would add two Git subprocesses per debounced burst.
- Detecting a push only from commits-ahead reaching zero: kept, because the push base is a local ref and a fetch that advances the base to contain `HEAD` publishes the same commits.
- Persisting a per-session baseline commit: declined because it would need a migration and would still miss commits made before the host observed the checkout.

## Consequences

- The card reports where a session's work sits without the operator reselecting the thread, and external automation can react to commits and pushes.
- A host restart forgets in-memory observations, so the first post-restart Git event records only and never replays an earlier commit as new.
- A checkout whose branch has no resolvable push base never reports `changes.pushed` and keeps `Committed`; a clean checkout with no origin also reads `Committed`.
- The hook runs on the dedicated hook outbox like other session hooks, so a slow observer cannot delay checkpoints or pull requests.
