# Agent Team

Multi-agent Agent Team workflows for Braid with Team Agents, collaboration Playbooks, heterogeneous review routing and automatic feedback to the Main Session.

## Highlights

- Composer mentions for Team Agents (`@scout`, `@implementer`, `@reviewer`, `@orchestrator`) and Playbooks (`@feature-flow`, `@review-gate`, `@parallel-implement`).
- Built-in Team Agents: `scout`, `implementer`, `reviewer` and `orchestrator` (delegation depth 1). Their metadata and default prompts live once in host core; the manifest only declares contribution metadata and never duplicates prompts.
- Built-in Playbooks with explicit stages and human gates: `@feature-flow`, `@review-gate` and `@parallel-implement`.
- Heterogeneous routing avoidance against upstream Agent Workers and the Main Session provider, configurable per Agent.
- Permission matrix: Team Agents inherit the Main Session permission mode; `scout` and `reviewer` default to read-only under Supervised, `implementer` defaults to `isolated_worktree` under Supervised, and merging requires explicit confirmation.
- Automatic idempotent feedback from completed Agent Workers to the Main Session, controlled only by the global collaboration policy.
- Dynamic component-tree panels served by the bundled sidecar process.
- Settings → Plugins / Agent Team panel with three tabs: Team Agents, Collaboration Policy and Playbooks.
- Declarative `Agent Team settings...` command (`agent-team.open_settings`) that opens the settings section on the Team Agents tab.
- Controlled host bridge access through `host.agent_team.agents.*`, `host.agent_team.playbooks.list` and `host.agent_team.policy.*`.

## Skills

- `/orchestrate-task` — Break a complex request into parallel subtasks and delegate to Team Agents.
- `/review-gate` — Require an independent Reviewer pass over the current changes before completion.
- `/summarize-runs` — Merge Agent Team worker results into one Main Session summary.

## Runtime

The package declares the `sidecar` execution profile with `bin/agent-team-sidecar.mjs` as its entrypoint. The host launches it with an allowlisted environment and exchanges full-duplex NDJSON JSON-RPC messages over `stdio`. The sidecar acknowledges the bridge capabilities it consumes (`agent:orchestrate`, `settings:own`, `providers:read`) and calls back into the host through `host.*` methods, including `host.ui.invalidate` after mutations.
