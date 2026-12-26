# Collaboration

Multi-agent thread collaboration for Braid with automatic lead feedback and an orchestrator workflow.

## Highlights

- `@agent` and `@role:*` composer mentions.
- Built-in roles: `orchestrator` (delegation depth 1), `scout`, `implementer`, `reviewer`.
- Automatic idempotent feedback from completed child runs to the lead thread.
- Dynamic component-tree panel served by the bundled sidecar process.
- Declarative settings for auto-feedback and default child permission policy.

## Runtime

The package declares the `sidecar` execution profile with `bin/collab-sidecar.mjs` as its entrypoint. The host launches it with an allowlisted environment and exchanges NDJSON JSON-RPC messages over `stdio`.
