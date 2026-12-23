# Agent Note: Bounded background wait lease and Turn.wait projection

Status: implemented

English | [中文](2026-12-23-background-wait-lease-and-turn-wait.zh.md)

## Problem

An active turn can legitimately stay silent while provider-managed background work runs, such as live OpenCode native child sessions, an Antigravity `Command`-category tool call, or an awaited `invoke_subagent` launch. The staged silence watchdog could not distinguish that wait from a hung provider, the workbench could not show what the turn was waiting for, and an unbounded suspension would mask genuinely stuck background work forever.

## Decision

The host and adapters share one bounded wait contract instead of per-adapter boolean watchdog bypasses:

- `ActivityMonitor` holds a `WaitLease` with an absolute deadline; while the lease is live the staged silence budgets (`Streaming`, `Reasoning` and `ToolRunning`) are skipped, while process exit, closed streams and the deadline are always enforced.
- Adapters publish normalized `WaitStarted`, `WaitUpdated` and `WaitEnded` events; `WaitUpdated` carries the current `TurnWaitKind` so a wait changing from `background_command` to `awaited_subagent` updates the projection instead of leaving it stale. OpenCode drives the lease for live native child sessions and keeps its bounded wake grace; the Antigravity ACP adapter drives it for running `Command` calls and awaited `invoke_subagent` launches as recorded in [Antigravity background waits](../bug-fix/2026-12-23-antigravity-background-wait.md).
- The host actor persists waits in `proj_turn_waits` (migration `0034_turn_waits.sql`) keyed by `(turn_id, wait_id)` and projects the additive nullable `Turn.wait` field (`TurnWaitSummary { wait_id, kind, summary, started_at, last_activity_at, deadline_at }`) on snapshots and `turn_updated` events; provider-controlled ids, summaries and references are capped before persistence.
- `~/.braid/config.toml` configures `background_wait_timeout_secs` (default 3600, fail-closed on zero or wrong type). Adapter watchdogs fail an expired wait with `background_wait_timeout`, and the supervisor keeps an independent deadline backstop keyed by the active `wait_id` whose timer is aborted when the wait, turn or worker ends.
- Terminal turn transitions close active waits in the same transaction, startup reconciliation closes leftover waiting rows as `interrupted`, and the workbench renders a status notice for active turns from `Turn.wait`. Generic ACP agents, Codex, Claude CLI and the Claude SDK bridge keep their existing staged budgets; cross-turn auto-wake for provider background jobs remains a separate follow-up.

## Alternatives considered

- Raising the staged watchdog thresholds: declined because it only delays misclassification and still cannot tell a healthy wait from a hang.
- Suspending the watchdog for any provider silence or tool call: declined because it masks real hangs and weakens every provider.
- Reopening a terminal turn when late background results arrive: declined because terminal transitions are at-most-once and replay must stay stable; cross-turn continuation belongs in a new turn.
- Letting each adapter keep its own boolean suspension and UI-invisible state: declined because the workbench, supervisor backstop and persistence need one provider-neutral lifecycle.

## Consequences

- Legitimate long waits survive the shorter streaming, reasoning and tool silence budgets without extending past their absolute deadline.
- A genuinely stuck wait still fails deterministically with `background_wait_timeout`; process exit and stream close remain immediate failures.
- `Turn.wait` is additive on the wire, old clients ignore it, and the generated TypeScript bindings stay in sync.
- Wait state survives reconnect and is auditable in `proj_turn_waits`, while host startup never leaves a row in `waiting`.
- Background jobs that outlive a completed turn still only update their task rows and do not reopen the completed turn or auto-create a wake turn.
