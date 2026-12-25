# Agent Note: Cross-turn background wake for OpenCode background jobs

Status: implemented

English | [中文](2026-12-23-background-wake-cross-turn.zh.md)

## Problem

An OpenCode background job can outlive the turn that launched it. When the turn already completed, OpenCode finishes the job and starts a wake execution on the same session, but the detached post-turn watcher only forwarded `experimental.job.updated` frames and dropped the wake execution's frames. The provider's final answer was produced and then lost, leaving the main conversation idle without a continuation turn.

## Decision

- The OpenCode detached post-turn watcher keeps its SSE stream after the last live job ends for a bounded `TURN_WAKE_GRACE` and recognizes a new `session.execution.started` on the same session after a completed or failed job. A cancelled job is not a wake candidate.
- On a wake signal the adapter registers a pending wake key, emits `NormalizedAgentEvent::WakeRequested { wake_key, provider_session_id }` on the released source-turn channel, and buffers frames belonging to that session and its new child sessions up to a bounded frame/byte limit while the host attaches.
- The supervisor forwards `WakeRequested` after a turn's terminal event. The actor validates the unarchived thread, active workspace and unchanged provider session, accepts the wake only when the source turn owns an armed terminal `provider_job` task in class `task` (`wake_policy = on_completion`), and deduplicates the unique `wake_key` against pending and persisted wakes. When another turn owns the thread the wake stays in runtime memory as a pending implicit continuation without creating a `queued` turn row, queue event or queue count entry; when the thread is idle and unheld the pending wake dispatches ahead of ordinary queued turns and creates one hidden turn with `origin = background_wake`, `wake_of_turn_id` pointing at the immutable source turn, an empty prompt and no synthetic user message. Ignored wakes and pending wakes dropped by archive, delete or shutdown are cancelled back through `ProviderAdapter::cancel_wake`.
- `ProviderAdapter::attach_wake` adopts the buffered wake stream without posting another prompt. The new turn streams text, tools, approvals and its own terminal state normally, and an overflowed buffer fails the new turn explicitly with `wake_buffer_overflow`. The workbench renders a `background_wake` turn as an implicit main-session continuation with no prompt bubble and no wake notice; legacy queued `background_wake` rows are hidden from queued-turn lists. When the detached watcher stream closes and converges a live job to `failed` with no provider wake to attach, the adapter also emits `BackgroundJobStreamClosed { job_id }` so an armed task receives the host-directed notification wake instead.
- Migration `0035_background_wake.sql` adds the additive turn origin/source columns and the unique wake key. Host-synthesized wake for Claude CLI / Claude SDK remains a separate follow-up.

## Alternatives considered

- Holding the original turn open until background jobs end: declined because it blocks the worker slot and turn queue after the answer was delivered.
- Reopening the completed turn when the wake arrives: declined because terminal transitions are at-most-once and replay must stay stable.
- Dropping buffered wake frames on overflow: declined because it would silently lose provider output; the new turn fails explicitly instead.

## Consequences

- An armed background job that finishes after its turn ended now continues the main session implicitly, while the original turn remains unchanged and no synthetic prompt or queued item is shown.
- Duplicate or late wake notifications, cancelled jobs, archived threads and replaced sessions create no turn; an active thread holds the wake in memory as a hidden pending continuation that runs ahead of ordinary queued work.
- `Turn.origin` and `Turn.wake_of_turn_id` are additive wire fields and generated TypeScript stays in sync.
- The provider-native wake path and its stream-closed fallback are now gated by the main-session notify hook and host-directed wake contract recorded in [Background task completion wake hook](2026-12-25-background-task-completion-hook.md).
