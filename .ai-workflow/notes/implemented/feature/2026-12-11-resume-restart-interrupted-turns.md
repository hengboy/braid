# Agent Note: Resuming restart-interrupted turns

Status: implemented

English | [中文](2026-12-11-resume-restart-interrupted-turns.zh.md)

## Problem

A host restart ended every unfinished turn as `interrupted` and left it there until the operator sent another message. The thread detail told the operator to continue manually, so an unattended run, an update relaunch or a crash stopped the agent's work until someone noticed and typed a message. The persisted turn already carried its user message, attachments, provider, model and provider session, so the information needed to continue was present; only the startup path discarded the decision to continue.

## Decision

- After reconciliation commits and before the listener binds, the actor collects the newest interrupted turn of every unarchived thread. Each eligible turn is reset to `preparing` under its original turn id, ordinal and persisted user message in its own transaction, which commits `turn_started` and `thread_updated`; the thread becomes `preparing` while its held queue stays held. The provider dispatch then runs in a background task, so a slow CLI never delays host bind or the serial command path.
- A turn that had started (`started_at` present and a persisted provider session) is dispatched once more on that provider session with one host-restart continuation prompt, and its persisted attachments are not re-sent because the provider already received them. A turn the provider never started is dispatched with its original message and attachments, because the provider never saw the request.
- Only the thread's newest non-queued ordinal is eligible, because a queued turn is a future message rather than work that already ran. Archived threads, threads whose workspace is no longer active, rolled-back turns, and interrupted turns that a later turn already superseded are skipped and keep the terminal `interrupted` state for the operator to decide.

## Alternatives considered

- Replaying every interrupted turn with its original message: declined because a started provider session already holds the request and any partial output, so replaying it duplicates the prompt and invites repeated tool calls.
- Sending a continuation prompt even when the provider never started: declined because a continuation without the original request is meaningless.
- Resuming all interrupted turns instead of the newest per thread: declined because an older interrupted turn has already been superseded by later conversation, and re-running it would rewrite history.
- Dispatching the resume inside the reconciliation transaction or before reconciliation: declined because the static reconciliation path owns no supervisor or adapters, and a provider call inside the single writer would delay startup.
- Resuming through the retrying outbox: declined because an unbounded retry would repeat destructive work without a bounded restart decision.

## Consequences

- An in-flight turn resumes after a crash, a host restart or an update relaunch without operator input; the same turn moves from `interrupted` back to `preparing` and then `working`.
- A resumed provider session may repeat a tool call whose result was not recorded before the crash. The continuation prompt asks the model to inspect the current state before repeating a call and not to repeat a known result, but this remains best-effort rather than a guarantee.
- A turn that cannot resume keeps the `Turn interrupted` card and still needs a new message to continue the thread.
- A provider that cannot start turns the resumed turn `failed` instead of leaving it `interrupted`, so the same row is not retried forever.
- The queue stays held, so queued messages still wait for the operator's queue resume.
- The pass is idempotent: a second restart either retries the still-interrupted row or observes the terminal failed or completed outcome.
