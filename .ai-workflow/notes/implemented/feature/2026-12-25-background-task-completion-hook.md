# Agent Note: Background task completion wake hook

Status: implemented

English | [中文](2026-12-25-background-task-completion-hook.zh.md)

## Problem

Background tasks on the main session could previously continue the thread without the main session opting in: a non-service task defaulted to `wake_policy = on_completion`, an OpenCode provider job could attach `background_wake` whenever the provider woke the session, and host config `background_service_failure_wake = "on_failure"` let a failed service task create a host-directed turn. The operator could not decide per task whether a terminal background result should re-enter the conversation, and a provider wake could continue through a source task the main session never requested.

## Decision

- The Braid-owned `/mcp` tool `background_task_notify` is the only opt-in. It is advertised only to non-leaf controller tokens carrying both `thread_id` and `turn_id`, takes no arguments, validates the existing thread and a non-terminal turn of that thread, and queues one one-shot completion hook in actor memory keyed by `(thread_id, turn_id)`; multiple calls queue multiple hooks.
- The next background task created by that turn consumes one hook and persists `wake_policy = on_completion` as the armed marker: a tool-derived task at creation or a provider-job admission candidate carries the flag through its row. Every other non-host task starts `notify_only`; unbound hooks drop when the turn reaches any terminal state, the thread is archived or deleted, or the host shuts down.
- Migration `0037_background_task_wake_hook.sql` normalizes legacy `on_completion` and `on_failure` task rows to `notify_only`, so tasks persisted before the hook never wake automatically after upgrade.
- Any terminal status (`completed`, `failed`, `cancelled`) of an armed task notifies once from tool completion, provider update, per-task cancel, turn-cancel, auth, rejected-archive and startup-reconciliation closures, or the OpenCode stream-closed fallback; closure notifications force the host-directed path because no provider wake can attach, and a late `running` projection keeps the first `finished_at`. The host enqueues one `origin = directed_wake` turn with wake key `background-task-notify:<task_id>:<finished_at|updated_at>`, a `Background task finished: <title>` message carrying status, exit code when present and a bounded output preview, tail-queued behind active or held work and dispatched immediately when idle and unheld; repeated terminal projections for the same finished timestamp are inert. Startup reconciliation closes every remaining running armed task (including tasks of already completed turns) and one actor request fires those wakes after the commit; an archive that rejects after process cleanup failure still notifies its closed armed tasks, while a committed archive skips them.
- OpenCode provider jobs in class `task` that reach `completed` or `failed` keep the provider-native `WakeRequested` → `attach_wake` path. The host accepts a `WakeRequested` when the source turn owns any armed terminal class-`task` provider-job task (`completed` or `failed`) and cancels the wake otherwise. When the detached watcher stream closes and converges a live job to `failed` with no provider execution to attach, the adapter emits `BackgroundJobStreamClosed { job_id }` after the failed update and the host forces the directed notification wake for that armed task.
- When a Claude CLI process is resumed with a queued background-task notification, the CLI replays that notification as an internal turn and emits an empty success result before it handles the requested user turn. The Claude adapter drops the replayed notification frames through that result, so a host-directed wake turn streams the requested continuation instead of failing as `empty_response`.
- The old `background_service_failure_wake` host config, its `RuntimeConfig` field and the service-failure directed wake are removed; a service task follows the same hook-gated notify path as every other non-host task, while host preview `host_service` tasks remain `never`.
- The workbench `directed_wake` notice uses generic copy in both locales: `Background task finished · continued automatically`.

## Alternatives considered

- Keeping provider-native `attach_wake` for every completed or failed provider job: declined because it lets a provider wake re-enter the main session without the main session choosing to be notified.
- Creating host-directed wakes for every terminal background task instead of provider-native attach for OpenCode class-`task` jobs: declined because the provider already owns the execution and can adopt its buffered wake stream, and two continuations for one job would compete.
- Matching a notify request to a task id returned after launch: declined because the tool must be called before launch, when no task id exists; binding the next task created in the same thread and turn needs no new launch parameter and is one-shot and expirable.
- Letting Braid own background process execution so completion is host-observed: declined because Braid delegates process execution to provider tools and does not own those processes.
- Keeping the `background_service_failure_wake` config as an automatic service-failure wake: declined because service-failure auto-wake bypassed the main session's per-task opt-in and duplicated the hook path.

## Consequences

- The main session opts in per task with one MCP call; an unarmed task never creates a continuation turn or accepts a provider wake, and one hook arms only one task.
- An armed task continues the thread once for any terminal outcome, and repeated terminal frames, duplicate wake keys, archived threads, inactive workspaces and replaced providers stay inert.
- Existing rows stop auto-waking after the `0037_background_task_wake_hook.sql` migration, and the removed `background_service_failure_wake` key is ignored as an unknown config key on load.
- The runtime invariants, memory map, workbench contract and timeline notice copy follow the generic background-task continuation; the provider-native cross-turn mechanism remains owned by [Cross-turn background wake for OpenCode background jobs](2026-12-23-background-wake-cross-turn.md), now hook-gated and extended with the stream-closed fallback.
- The provider-native attach path, directed-wake summaries, hook binding and expiry, migration normalization and MCP scoping are covered by core, adapter, server and frontend tests.
