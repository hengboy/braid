# Queue and steering

Queued follow-ups behind a running turn: isolation, edits, reordering, attachments, promotion, hold/resume and cancellation.

## Sub-features

- queued-follow-up: submitting while a turn streams queues the message instead of interrupting it.
- queue-edit-reorder: edit and reorder queued rows, with optimistic order-save feedback.
- queue-attachments: attach, remove and carry attachments through the queue.
- queue-promote: promote a queued row to steer or interrupt-and-run-now when the provider advertises it.
- queue-hold-resume-cancel: hold/resume the queue, delete with inline confirmation and refuse blank edits.
- queue-persistence: a held queue and its text survive reload.

## How to get to it (user POV)

While a turn is running, submit another message; it appears in the queued-messages bar above the composer. Use the row grip, Move up/down or Alt+Arrow keys to reorder, click the row to edit, use the promote/delete/resume controls, and reload while a queue is held to see persistence.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo`; deterministic provider scripts for a long-running turn.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S05`.
- Ad-hoc shell:
  - `control-braid start --project e2e-repo`
  - `control-braid new-thread --project e2e-repo`
  - `control-braid send "<long-running fixture prompt>"`
  - `control-braid send "follow-up while that runs"`
  - `control-braid snapshot` and `control-braid screenshot`
  - `control-braid reload` while held, then `control-braid snapshot` and `wait-settle`.
- The exact long-running prompt fixture and queued-row selectors live in `scripts/e2e/suites/s05-queue-steering.js`.

## Gotchas

- The queue bar appears only while at least one queued turn exists; a snapshot without the bar may simply mean the first turn already finished.
- Delete uses an inline confirmation, not a modal; do not assume `Escape` confirms or cancels the deletion.
- Editing a queued item after the parent turn finishes can promote it to a normal send; capture the timing.
- Reload is required to prove held-queue persistence; a visual snapshot before reload is not enough.
- Leave no queued turns behind when cleaning up a fixture; they may continue after the suite moves on.
