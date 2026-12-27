# Agent Team

Multi-agent Agent Team sessions for Braid with automatic lead feedback and an orchestrator workflow.

## Highlights

- `@role:*` composer mentions; each role is bound to an agent tool.
- Built-in roles: `orchestrator` (delegation depth 1), `scout`, `implementer`, `reviewer`.
- Automatic idempotent feedback from completed child runs to the lead thread, controlled only by the global collaboration policy.
- Dynamic component-tree panel served by the bundled sidecar process.
- Settings → Plugins / Agent Team panel with unified Agents cards, per-Agent detail dialogs and the global collaboration policy.
- Declarative `Agent Team settings...` command that opens the settings section on the Agents tab.
- Controlled host bridge access to providers, global Agent Team roles and the global collaboration policy.

## Skills

- `/orchestrate-task` — Break a complex request into parallel subtasks and delegate to Orchestrator roles.
- `/review-gate` — Require an independent Reviewer pass over the current changes before completion.
- `/summarize-runs` — Merge child-agent results into one lead-session summary.

## Runtime

The package declares the `sidecar` execution profile with `bin/agent-team-sidecar.mjs` as its entrypoint. The host launches it with an allowlisted environment and exchanges full-duplex NDJSON JSON-RPC messages over `stdio`. The sidecar acknowledges the bridge capabilities it consumes (`role:orchestrate`, `settings:own`, `providers:read`) and calls back into the host through `host.*` methods, including `host.ui.invalidate` after mutations.
