# Timeline and streaming replies

How completed and in-flight replies render: semantic GFM, code blocks and message controls, streaming follow/pause/stop, copying and saving Markdown.

## Sub-features

- markdown-showcase: headings, lists, tables and fenced code render as semantic GFM.
- streaming-follow: the timeline follows new tokens, pauses when the user scrolls up and exposes the user stop control.
- code-and-message-actions: code-block copy and reply save-as-Markdown.
- turn-state: user message, assistant text, tool rows and terminal state are distinguishable by message attributes.

## How to get to it (user POV)

Open a thread with messages; the transcript fills the center pane. While a turn streams, scroll up to release sticky-bottom and stop the turn from the composer control. Code blocks expose copy; assistant replies expose Save as Markdown.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo`; deterministic fake provider for stable scripts.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S04`.
- Ad-hoc flow:
  - `control-braid start --project e2e-repo`
  - `control-braid new-thread --project e2e-repo`
  - `control-braid send "hello from verify-braid"`
  - `control-braid wait-thread-idle --timeout 60000`
  - `control-braid snapshot` and `control-braid screenshot`
  - `control-braid console` and `control-braid network-log` for diagnostics.
- To prove a specific response, use `control-braid wait-text "<literal>"` or inspect via `control-braid eval` after the turn finishes.

## Gotchas

- Streaming is non-deterministic. Wait on observable terminal state (`wait-thread-idle`/`wait-settle`) rather than a fixed sleep.
- Fake provider responses depend on the prompt fixture; `suite S04` owns the exact markdown showcase and long-stream scripts.
- Copy and download actions may need browser permissions or a download path; the fixed suite owns those assertions.
- Do not assert on raw DOM class names where message role/kind attributes or accessible roles are available.
- Aborting mid-stream is expected to leave a partial reply with a cancelled state; assert cancelled, not clean success.
