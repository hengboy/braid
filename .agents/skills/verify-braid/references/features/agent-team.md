# Agent Team

Built-in orchestration surfaces: Agent Team settings, Composer mentions and Task Packet, worker collaboration, artifacts, worker detail and usage distribution.

## Sub-features

- settings-tabs: Settings → Agent Team three core tabs with unified zh/en copy and built-in roles.
- composer-mentions: `@` mention menu groups Team Agents, Playbooks, Agent Workers, Artifacts & Files and Plugin Mentions.
- task-packet-drawer: collapsed Task Packet drawer above the composer with context/isolation/permission fields and Escape contract.
- worker-collaboration: real worker cards, feedback banner, plan/decision cards and a closed loop through worker completion.
- artifacts: session artifacts auto-save as Markdown documents and pin/unpin; pinned rows become handoff context.
- worker-detail: route-B worker panel reuses conversation components, tool inspector and failed-worker Retry.
- usage-distribution: Usage source filter and By Agent distribution over real host usage.
- core-without-plugin: core Agent Team settings stay available without a plugin package.

## How to get to it (user POV)

Start an Orchestrator thread from the Composer model picker (`Agent Team (Orchestrator)`), type `@` for mentions, or open Settings → Agent Team. Workers and deliverables render inline on the Main Session timeline; click a worker row to open its panel. Usage lives in the sidebar footer.

## Driving it with verify-braid

Preconditions: fresh sandbox. Most worker cases need deterministic fake-provider scripts, seeded plan artifacts or SQL state owned by `S16`.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S16`.
- Ad-hoc settings surface:
  - `control-braid start --project e2e-repo`
  - `control-braid open-settings "Agent Team"`
  - `control-braid snapshot` and `control-braid screenshot`
- Ad-hoc Composer mention surface: `control-braid new-thread --project e2e-repo`, `control-braid click --role textbox --name Message`, `control-braid type "@"`, `control-braid snapshot`, `control-braid press "Escape"`.
- The complete worker/plan/review/delivery loop and exact fixtures live in `scripts/e2e/suites/s16-agent-team-v5.js`.

## Gotchas

- Agent Team configuration is global-only and built-in-only; custom role creation/editing is intentionally absent, and built-in prompts are immutable.
- Permission inheritance is non-downgrading: a FullAccess thread grants full access to dispatched roles; changing thread mode affects orchestration behavior.
- The Orchestrator delivery workflow has a human `plan_confirm` gate; do not skip it in a proof that claims end-to-end delivery.
- A fake provider does not emit worker/tool events by itself; use the suite's seeded scripts or an explicitly live provider.
- Worker cost can be partial; `Partial cost` is expected, not a missing value to fabricate.
- Retry starts a fresh provider session; assert the new attempt row rather than expecting the old session to resume in place.
