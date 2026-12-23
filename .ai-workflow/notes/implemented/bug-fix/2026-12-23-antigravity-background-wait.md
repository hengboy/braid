# Agent Note: Antigravity background waits suspend the ACP silence watchdog

Status: implemented

English | [中文](2026-12-23-antigravity-background-wait.zh.md)

## Problem

An Antigravity ACP turn can legitimately wait on provider-managed background work: a `run_command` tool call that Antigravity may move to the background, or an awaited `invoke_subagent` launch whose subagent acknowledges the launch and only later wakes the parent. During that wait the ACP stream is silent, so the staged silence watchdog could not tell a healthy background wait from a hung provider and failed the turn with a silence timeout.

## Decision

The built-in Antigravity ACP adapter drives the shared bounded wait lease of [bounded background wait lease and Turn.wait projection](../feature/2026-12-23-background-wait-lease-and-turn-wait.md) while provider-managed background work is live, through a launch-time adapter policy:

- A running ACP `Command`-category tool call (such as `run_command`) is tracked as live background work and stays tracked until its `ToolCallUpdate` reports `Completed` or `Failed`.
- A completed `invoke_subagent` launch arms an awaiting-subagent wait: the first ACP `messageId` step after launch is the launch acknowledgement and stays suspended, while any different `messageId` step (the wake), a new `ToolCall` after the acknowledgement, or the turn ending clears the wait.
- While the wait lease is live, every silence budget (`Streaming`, `Reasoning` and `ToolRunning`) is skipped, while process exit fails the turn through `fail_on_closed_stream`/`stream_closed` and the absolute `background_wait_timeout_secs` deadline fails it with `background_wait_timeout`.
- Generic configured `AcpAdapter` agents keep `waits_for_background_work = false` and their unchanged staged budgets, and other providers are unchanged. This record adds Antigravity wait semantics beside [Background task per-task stop and admission](../feature/2026-12-16-background-task-stop-and-admission.md), which remains active and owns background-task admission and per-task stop; neither record supersedes the other.

## Alternatives considered

- Only raising `watchdog_streaming_timeout_secs` or adding per-provider timeout configuration: declined because it merely delays the failure and still cannot distinguish a healthy background wait from a genuine hang.
- Suspending the watchdog for every ACP silence or every ACP tool call: declined because it would mask real hangs and change the behavior of generic ACP agents.
- Reading Antigravity's private brain or task logs for liveness: declined because those are private non-protocol internals and machine-specific.
- Requiring Antigravity to emit heartbeats: declined because heartbeats are not available in its advertised ACP capabilities and this is outside Braid.

## Consequences

- Long background waits survive: a running background command or a launched subagent that wakes the parent later no longer trips the silence watchdog.
- A genuinely stuck provider-managed background task fails with `background_wait_timeout` at the configured deadline or earlier when the operator cancels the turn; turn cancellation still works.
- Generic ACP agents and other providers are unchanged, and Antigravity still fails a turn whose provider process exits while waiting.
- Wire, config and schema surfaces live in the shared wait lease record; this record adds Antigravity-specific activation and wake-clearing behavior.
