import type {
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookGateKind,
  AgentTeamPlaybookRun,
  AgentTeamPlaybookRunStatus,
  AgentTeamPlaybookStageDefinition,
  AgentTeamPlaybookStageState,
  AgentTeamPlaybookStageStatus,
} from "@braid/protocol-ts";

/** Built-in playbooks offered through Composer `@` mentions. */
export const BUILTIN_PLAYBOOK_IDS = [
  "feature-flow",
  "review-gate",
  "parallel-implement",
] as const;

export type BuiltinPlaybookId = (typeof BUILTIN_PLAYBOOK_IDS)[number];

const ACTIVE_RUN_STATUSES: ReadonlySet<AgentTeamPlaybookRunStatus> = new Set([
  "running",
  "waiting_gate",
  "paused",
]);

/** Whether a playbook run is still in progress and can render a progress bar. */
export function isPlaybookRunActive(
  run: Pick<AgentTeamPlaybookRun, "status">,
): boolean {
  return ACTIVE_RUN_STATUSES.has(run.status);
}

/**
 * Latest active playbook run of a thread. Ties on `updated_at` keep the later
 * entry so a freshly appended snapshot wins.
 */
export function activePlaybookRun(
  runs: readonly AgentTeamPlaybookRun[] | null | undefined,
): AgentTeamPlaybookRun | null {
  if (!runs || runs.length === 0) {
    return null;
  }
  let selected: AgentTeamPlaybookRun | null = null;
  for (const run of runs) {
    if (!isPlaybookRunActive(run)) {
      continue;
    }
    if (!selected || run.updated_at >= selected.updated_at) {
      selected = run;
    }
  }
  return selected;
}

/** Playbook definition matching one run, when the host list is loaded. */
export function playbookDefinitionFor(
  playbooks: readonly AgentTeamPlaybookDefinition[] | null | undefined,
  playbookId: string,
): AgentTeamPlaybookDefinition | null {
  if (!playbooks) {
    return null;
  }
  return (
    playbooks.find((playbook) => playbook.playbook_id === playbookId) ?? null
  );
}

/** Stage definition matching one persisted stage state. */
export function playbookStageDefinitionFor(
  definition: AgentTeamPlaybookDefinition | null | undefined,
  stageId: string,
): AgentTeamPlaybookStageDefinition | null {
  if (!definition) {
    return null;
  }
  return definition.stages.find((stage) => stage.stage_id === stageId) ?? null;
}

/** Persisted stage at the run's current cursor, if any. */
export function currentPlaybookStage(
  run: AgentTeamPlaybookRun,
): AgentTeamPlaybookStageState | null {
  if (run.stages.length === 0) {
    return null;
  }
  const index = Math.min(
    Math.max(run.current_stage_index, 0),
    run.stages.length - 1,
  );
  return run.stages[index] ?? null;
}

/** Whether the run is currently parked on a human gate. */
export function playbookRunWaitingGate(run: AgentTeamPlaybookRun): boolean {
  return run.status === "waiting_gate";
}

/** Whether the review round budget has been fully consumed. */
export function playbookReviewBudgetExhausted(
  run: Pick<AgentTeamPlaybookRun, "review_round" | "review_rounds_limit">,
): boolean {
  return (
    run.review_rounds_limit > 0 && run.review_round >= run.review_rounds_limit
  );
}

function humanizeId(value: string): string {
  const spaced = value.replace(/[_-]+/g, " ").trim();
  if (!spaced) {
    return value;
  }
  return `${spaced.charAt(0).toUpperCase()}${spaced.slice(1)}`;
}

/** Display title of one stage, preferring the definition then a readable id. */
export function playbookStageTitle(
  stageId: string,
  definition?: AgentTeamPlaybookDefinition | null,
): string {
  const stage = playbookStageDefinitionFor(definition, stageId);
  const title = stage?.title.trim();
  if (title) {
    return title;
  }
  return humanizeId(stageId);
}

/** Canonical stage ids of the built-in end-to-end workflow. */
export const PLAYBOOK_CANONICAL_STAGE_IDS = [
  "research",
  "plan_confirm",
  "implement",
  "review",
  "deliver",
] as const;

/** Translation keys of the canonical stages. */
const PLAYBOOK_STAGE_TITLE_KEYS: Record<string, string> = {
  research: "Research",
  plan_confirm: "Plan",
  implement: "Implement",
  review: "Review",
  deliver: "Deliver",
};

/**
 * Display title of one stage: the built-in semantic stages keep their stable
 * short names, and any other stage falls back to its definition title.
 */
export function playbookStageDisplayTitle(
  stageId: string,
  definition: AgentTeamPlaybookDefinition | null | undefined,
  t: (source: string) => string,
): string {
  const key = PLAYBOOK_STAGE_TITLE_KEYS[stageId];
  if (key) {
    return t(key);
  }
  return t(playbookStageTitle(stageId, definition));
}

/** Display name of one playbook, falling back to a readable id. */
export function playbookDisplayName(
  playbookId: string,
  definition?: AgentTeamPlaybookDefinition | null,
): string {
  const name = definition?.display_name.trim();
  return name || humanizeId(playbookId);
}

/** English display key for a playbook run status. */
export function playbookRunStatusLabel(
  status: AgentTeamPlaybookRunStatus,
): string {
  switch (status) {
    case "running":
      return "Running";
    case "waiting_gate":
      return "Waiting for confirmation";
    case "paused":
      return "Paused";
    case "completed":
      return "Completed";
    case "failed":
      return "Failed";
    case "cancelled":
      return "Cancelled";
    default:
      return "Unknown";
  }
}

/** English display key for a playbook stage status. */
export function playbookStageStatusLabel(
  status: AgentTeamPlaybookStageStatus,
): string {
  switch (status) {
    case "pending":
      return "Pending";
    case "active":
      return "Active";
    case "waiting_gate":
      return "Waiting for gate";
    case "completed":
      return "Completed";
    case "failed":
      return "Failed";
    case "skipped":
      return "Skipped";
    default:
      return "Unknown";
  }
}

/** English display key for a playbook gate kind. */
export function playbookGateLabel(gate: AgentTeamPlaybookGateKind): string {
  switch (gate) {
    case "automatic":
      return "Automatic";
    case "human_confirm":
      return "Human confirmation";
    case "human_merge":
      return "Human merge";
    default:
      return "Unknown";
  }
}

/**
 * RPC command that confirms the current human gate or advances one stage.
 * `note` is optional host metadata and stays absent when not supplied.
 */
export function playbookAdvanceCommand(
  threadId: string,
  playbookRunId: string,
  note?: string | null,
): Record<string, unknown> {
  return {
    method: "agent_team_playbook_run_advance",
    thread_id: threadId,
    playbook_run_id: playbookRunId,
    ...(note === undefined ? {} : { note }),
  };
}

/**
 * Skip is sent through the advance RPC with an explicit `skip` note so the
 * host can mark the current gated stage skipped without a new command.
 */
export function playbookSkipCommand(
  threadId: string,
  playbookRunId: string,
): Record<string, unknown> {
  return playbookAdvanceCommand(threadId, playbookRunId, "skip");
}

/** RPC command that cancels one playbook run. */
export function playbookCancelCommand(
  threadId: string,
  playbookRunId: string,
): Record<string, unknown> {
  return {
    method: "agent_team_playbook_run_cancel",
    thread_id: threadId,
    playbook_run_id: playbookRunId,
  };
}
