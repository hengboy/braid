# Agent Note: Background task per-task stop and admission

Status: implemented

English | [中文](2026-12-16-background-task-stop-and-admission.zh.md)

## Problem

The workbench projected every provider-reported shell job as a background task. OpenCode reports each ordinary command as a job, so a single thread could accumulate hundreds of sub-second rows; the operator's local database held more than 1,700 such rows, most of which had already completed in under one second. The same Tasks list offered no way to stop one running task: the only stop control cancelled the whole turn, including unrelated tools and subagents.

## Decision

- A provider-native background job with no existing task row is admitted only after it ran for five seconds. Its first running frame stays an in-memory candidate with one promotion timer; a running job that reaches the threshold commits one running row, a terminal frame after the threshold commits its terminal row, a failure is always kept, and a short completion or cancellation leaves no row.
- Existing tool-derived rows are never gated: local service launches, explicit `run_in_background` commands and CLI delegations keep their existing admission and remain in the list regardless of duration.
- `BackgroundTaskSummary.can_cancel` is an additive wire field. The `background_task_cancel { thread_id, task_id }` command validates that the task belongs to the thread, is running, is cancellable and has a supervised turn, then calls the adapter's per-task cancellation off the serial actor loop and marks only that task cancelled. A task already terminal at commit time is rejected instead of being flipped.
- Adapters expose per-task cancellation only where the provider has it: Claude Code sends the `stop_task` control request for a mapped `local_bash` task, the Claude Agent SDK bridge calls `Query.stopTask`, and OpenCode calls `POST /api/experimental/job/{id}/cancel` for a provider job. Codex and ACP advertise no per-task stop, so their rows never show the control; the host never falls back to `turn_cancel` and never kills a provider process by OS scan.
- A Claude backgrounded shell follows the CLI task lifecycle: the Bash launch acknowledgement does not close its task, the task stays running until the CLI task ends, a provider-managed row is not closed by a later tool completion, and a cancelled outcome is sticky. A completed turn closes its remaining running rows so no dead stop control survives it.
- The Tasks list renders a stop control only for a running task with `can_cancel`. A thread with no projected tasks renders no Background Tasks section at all.
- Migration `0016_background_task_can_cancel.sql` adds the defaulted `can_cancel` flag and deletes legacy `long_running_command`, `script` and `verification` rows.

## Alternatives considered

- Reusing `turn_cancel` for a task stop: declined because it stops unrelated tools and subagents and does not satisfy a per-task stop.
- Scanning and killing the provider's child process: declined because Braid does not own provider tool processes, the match is unreliable, and an OS-level kill is unsafe across platforms.
- Applying the five-second threshold to every task kind: declined because local services, explicit background commands and CLI delegations are intentional operator signals and the operator asked to keep them unchanged.
- Persisting provider task ids and provider-managed flags: declined because the lifecycle tracking is only needed while a turn is live and startup reconciliation already closes unfinished tasks.
- Capping the per-thread task history: declined after the admission change reduced the volume enough that the operator chose no history cap.

## Consequences

- OpenCode's sub-second jobs no longer create rows, so the Tasks list and the `thread.subscribe` snapshot carry only meaningful long-running work.
- Stop availability is provider-specific: Claude CLI, the Claude SDK bridge and OpenCode provider jobs can stop one task; Codex 0.172 and ACP keep the row but show no stop control.
- A cancelled task keeps its outcome against late tool completion, and a provider-managed background shell stays running until its provider reports the terminal status.
- The migration deletes legacy noisy rows once on upgrade and defaults `can_cancel` to false for old peers and old rows.
- The Claude CLI stop path is covered by a scripted stream-json fixture; a live CLI smoke that proves `stop_task` works without an `initialize` handshake remains a follow-up verification gap.
