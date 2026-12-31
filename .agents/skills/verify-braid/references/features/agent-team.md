# Agent Team

Built-in orchestration surfaces: Agent Team settings, Composer mentions and Task Packet, worker collaboration, artifacts, worker detail and usage distribution.

## Sub-features

- settings-tabs: Settings → Agent Team three core tabs (`Built-in Roles`, `Collaboration Policy`, `Automatic Workflow`) with unified zh/en copy and the four built-in roles.
- composer-mentions: `@` mention menu groups Team Agents, Agent Workers, Artifacts & Files and Plugin Mentions; there is no Playbooks group (Playbooks live in Settings → Automatic Workflow, and a typed line-start `@<playbook_id>` still starts a run).
- task-packet-drawer: collapsed Task Packet drawer above the composer with context/isolation/permission fields and Escape contract.
- worker-collaboration: compact `AgentTeamBatchCard` worker rows (one per business direction), feedback banner, plan/decision cards and a closed loop through worker completion.
- artifacts: only `card_document` rows auto-save as Markdown documents and pin/unpin; pinned rows become handoff context.
- worker-detail: route-B worker panel reuses conversation components, shows the Verification Gate and changed files, the tool inspector and failed-worker Retry.
- usage-distribution: Usage source filter and By Agent distribution over real host usage.
- core-without-plugin: core Agent Team settings stay available without a plugin package.

## How to get to it (user POV)

Start an Orchestrator thread from the Composer model picker (`Agent Team (Orchestrator)`), type `@` for mentions, or open Settings → Agent Team. Workers and deliverables render inline on the Main Session timeline as compact worker rows; click a row (or its `›` / Details action) to open the route-B panel. Usage lives in the sidebar footer.

## Driving it with verify-braid

Preconditions: fresh sandbox. Most worker cases need deterministic fake-provider scripts, seeded plan artifacts or SQL state owned by `S16`.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S16`.
- Ad-hoc settings surface:
  - `control-braid start --project e2e-repo`
  - `control-braid open-settings "Agent Team"`
  - `control-braid snapshot` and `control-braid screenshot`
- Ad-hoc Composer mention surface: `control-braid new-thread --project e2e-repo`, `control-braid click --role textbox --name Message`, `control-braid type "@"`, `control-braid snapshot`, `control-braid press "Escape"`.
- The complete worker/plan/review/delivery loop, the deterministic `document card` fixture and the exact selectors live in `scripts/e2e/suites/s16-agent-team-v5.js`.

## Gotchas

- Settings → Agent Team has exactly three tabs: `Built-in Roles`, `Collaboration Policy`, `Automatic Workflow` (zh: `内置角色` / `协作策略` / `全自动工作流`). Role editors are collapsed by default; click `Edit` to reveal provider/model/reasoning-effort and the heterogeneous-avoidance switch. The old `Team Agents (4)` / `Playbooks (3)` tab names and the old create/delete/preview flows are gone.
- `Automatic Workflow` shows the built-in `orchestrator-delivery` workflow section plus one `li[data-testid="agent-team-playbook-<id>"]` per remaining built-in playbook (`feature-flow`, `review-gate`, `parallel-implement`); `orchestrator-delivery` is never duplicated as a playbook row. In Chinese the playbook names, descriptions, stage titles and gates are localized (`特性交付流程`, `评审门禁`, `并行实施`).
- The Composer `@` menu offers `Team Agents` (4 agents), `Agent Workers` (in-flight workers only), `Artifacts & Files` (pinned artifacts then file search) and `Plugin Mentions`. There is no `Playbooks` group and no `@role:` token; a manually typed line-start `@<playbook_id>` still starts that playbook without menu discoverability, and completed workers are not offered as mentions.
- Main Session worker rows are compact `AgentTeamBatchCard` rows: `[data-agent-team-worker]` carries `data-agent-team-worker-status`, the row shows the `agent/direction` handle and the `›` action is `agent-team-worker-open-<worker_id>`. Do not expect the old `Completed` text badge on the compact row; assert the status data attribute or the route-B panel.
- The route-B panel (`agent-team-worker-panel`) renders `agent-worker-verification` (`data-verification-passed`, per-command `data-agent-worker-verification-command` with duration/exit/timeout and output preview) and a `data-changed-files-summary` card from `worker.changed_files`; the same values are readable through `GET /api/agent-team-workers` (`{ workers: [...] }` with `verification_results` and `changed_files`).
- Session Context `Artifacts` lists only persisted `source === "card_document"` rows (formal Markdown document cards auto-saved through `thread_artifact_save_document` without a reload). Legacy `workspace`/`main_session`/`agent_worker` rows stay out of the panel even though the API still returns them; a worker report is persisted as an `agent_worker` row and is not listed there. Pin/Unpin persists through `thread_artifact_set_pinned` and drives the Task Packet `Artifact: <title>` checkbox (`No pinned artifacts.` when none are pinned).
- Agent Team configuration is global-only and built-in-only; custom role creation/editing is intentionally absent, and built-in prompts are immutable.
- Permission inheritance is non-downgrading: a FullAccess thread grants full access to dispatched roles; changing thread mode affects orchestration behavior.
- The Orchestrator delivery workflow has a human `plan_confirm` gate; do not skip it in a proof that claims end-to-end delivery.
- A fake provider does not emit worker/tool events by itself; use the suite's seeded scripts, the `document card` prompt branch or an explicitly live provider.
- Worker cost can be partial; `Partial cost` is expected, not a missing value to fabricate.
- Retry starts a fresh provider session; assert the new attempt row rather than expecting the old session to resume in place.
