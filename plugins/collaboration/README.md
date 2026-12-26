# Collaboration

Multi-agent thread collaboration for Braid with automatic lead feedback and an orchestrator workflow.

## Highlights

- `@agent` and `@role:*` composer mentions.
- Built-in roles: `orchestrator` (delegation depth 1), `scout`, `implementer`, `reviewer`.
- Automatic idempotent feedback from completed child runs to the lead thread.
- Dynamic component-tree panel served by the bundled sidecar process.
- Settings → Plugins / Collaboration panel for role models, prompts, permissions and thread policy.
- Declarative `Collaboration roles...` command that opens the settings section.
- Declarative settings for auto-feedback and default child permission policy.
- Controlled host bridge access to providers, collaboration roles and thread policy.

## Skills

- `/orchestrate-task` — Break a complex request into parallel subtasks and delegate to Orchestrator roles.
- `/review-gate` — Require an independent Reviewer pass over the current changes before completion.
- `/summarize-runs` — Merge child-agent results into one lead-session summary.

## Runtime

The package declares the `sidecar` execution profile with `bin/collab-sidecar.mjs` as its entrypoint. The host launches it with an allowlisted environment and exchanges full-duplex NDJSON JSON-RPC messages over `stdio`. The sidecar acknowledges the bridge capabilities it consumes (`role:orchestrate`, `settings:own`, `providers:read`) and calls back into the host through `host.*` methods, including `host.ui.invalidate` after mutations.
