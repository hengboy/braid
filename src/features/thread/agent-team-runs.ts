import type {
  AgentTeamAgentProfile,
  AgentTeamIsolationMode,
  AgentTeamParentContextMode,
  AgentTeamPlaybookDefinition,
  AgentTeamTaskPacket,
  AgentTeamWorkerItemKind,
  AgentTeamWorkerSpawnTarget,
  AgentTeamWorkerStatus,
  AgentTeamWorkerSummary,
  AgentTeamWorktreeMergeState,
  PermissionMode,
} from "@braid/protocol-ts";
import type { StatusIconKind } from "@/components/agentic/status-icon";
import type { BadgeTone } from "@/components/ui/badge";
import {
  agentTeamIsolationModeForPolicy,
  agentTeamPermissionPolicyForMode,
} from "./permissionModes";

export { agentTeamIsolationModeForPolicy, agentTeamPermissionPolicyForMode };

/** Display and status presentation for one Agent Worker. */
export type AgentTeamWorkerStatusMeta = {
  label: string;
  tone: BadgeTone;
  kind: StatusIconKind;
};

/** Legacy alias kept for callers transitioning from runs to workers. */
export type AgentTeamRunStatusMeta = AgentTeamWorkerStatusMeta;

const AGENT_TEAM_STATUS: Record<
  AgentTeamWorkerStatus,
  AgentTeamWorkerStatusMeta
> = {
  queued: { label: "Queued", tone: "neutral", kind: "queued" },
  preparing: { label: "Preparing", tone: "info", kind: "loading" },
  running: { label: "Running", tone: "info", kind: "running" },
  waiting_approval: {
    label: "Waiting approval",
    tone: "warning",
    kind: "waiting",
  },
  completed: { label: "Completed", tone: "success", kind: "done" },
  failed: { label: "Failed", tone: "danger", kind: "failed" },
  cancelled: { label: "Stopped", tone: "warning", kind: "interrupted" },
  interrupted: {
    label: "Interrupted",
    tone: "warning",
    kind: "interrupted",
  },
  unknown: { label: "Unknown", tone: "neutral", kind: "unknown" },
};

export function agentTeamStatusMeta(
  status: AgentTeamWorkerStatus,
): AgentTeamWorkerStatusMeta {
  return AGENT_TEAM_STATUS[status] ?? AGENT_TEAM_STATUS.unknown;
}

const ACTIVE_AGENT_TEAM_STATUSES: ReadonlySet<AgentTeamWorkerStatus> = new Set([
  "queued",
  "preparing",
  "running",
  "waiting_approval",
]);

const TERMINAL_AGENT_TEAM_STATUSES: ReadonlySet<AgentTeamWorkerStatus> =
  new Set(["completed", "failed", "cancelled", "interrupted"]);

/** Whether a worker still accepts steering instead of a new follow-up turn. */
export function agentTeamWorkerActive(worker: AgentTeamWorkerSummary): boolean {
  return ACTIVE_AGENT_TEAM_STATUSES.has(worker.status);
}

export function agentTeamWorkerTerminal(
  worker: AgentTeamWorkerSummary,
): boolean {
  return TERMINAL_AGENT_TEAM_STATUSES.has(worker.status);
}

/** Legacy aliases kept for worker-list callers. */
export const agentTeamRunActive = agentTeamWorkerActive;
export const agentTeamRunTerminal = agentTeamWorkerTerminal;

/** Short model label used by compact sidebar and timeline rows. */
export function shortAgentTeamModel(model: string): string {
  const trimmed = model.trim();
  if (!trimmed) {
    return "";
  }
  const slash = trimmed.lastIndexOf("/");
  return slash >= 0 && slash < trimmed.length - 1
    ? trimmed.slice(slash + 1)
    : trimmed;
}

/** Human label for a worker's workspace isolation mode. */
export function agentTeamIsolationLabel(worker: {
  isolation_mode: AgentTeamIsolationMode;
}): string {
  switch (worker.isolation_mode) {
    case "isolated_worktree":
      return "Worktree";
    case "shared_write":
      return "Shared write";
    case "shared_read":
      return "Shared read";
    default:
      return "Shared";
  }
}

/** Human label for an isolated worktree's merge lifecycle. */
export function agentTeamWorktreeMergeLabel(
  state: AgentTeamWorktreeMergeState,
): string {
  switch (state) {
    case "pending":
      return "Pending merge";
    case "merged":
      return "Merged";
    case "conflict":
      return "Merge conflict";
    case "discarded":
      return "Discarded";
    default:
      return "";
  }
}

/** Whether a worker has an isolated worktree that is not merged yet. */
export function agentTeamWorkerHasActiveWorktree(
  worker: AgentTeamWorkerSummary,
): boolean {
  return (
    worker.isolation_mode === "isolated_worktree" &&
    (worker.worktree_merge_state === "pending" ||
      worker.worktree_merge_state === "conflict")
  );
}

/** Legacy alias for the active-worktree predicate. */
export const agentTeamRunHasActiveWorktree = agentTeamWorkerHasActiveWorktree;

/** Workers whose isolated worktree can be mounted read-only for review. */
export function unmergedWorktreeWorkers(
  workers: readonly AgentTeamWorkerSummary[] | undefined,
): AgentTeamWorkerSummary[] {
  return (workers ?? []).filter(agentTeamWorkerHasActiveWorktree);
}

/** Derives the 8-char short id from the random suffix of a worker id. */
export function shortIdFromWorkerId(workerId: string): string {
  return workerId.replace(/-/g, "").slice(-8).toLowerCase();
}

/** Resolves a worker's persisted short id, falling back to its worker id suffix. */
export function workerShortId(
  worker: Pick<AgentTeamWorkerSummary, "short_id" | "worker_id">,
): string {
  const short = worker.short_id?.trim() ?? "";
  return short || shortIdFromWorkerId(worker.worker_id);
}

/** Human display name of one worker: `@implementer #impl-2`. */
export function agentTeamWorkerDisplayName(
  worker: Pick<AgentTeamWorkerSummary, "agent_id" | "short_id" | "worker_id">,
): string {
  const agent = worker.agent_id?.trim() || "worker";
  return `@${agent} #${workerShortId(worker)}`;
}

/** Resolves a `@worker:<short_id>` token to the worker's full worker id. */
export function workerIdForShortId(
  shortId: string,
  workers: readonly AgentTeamWorkerSummary[] | undefined,
): string {
  const trimmed = shortId.trim();
  const found = (workers ?? []).find(
    (worker) =>
      worker.short_id === trimmed ||
      worker.worker_id === trimmed ||
      workerShortId(worker) === trimmed,
  );
  return found?.worker_id ?? trimmed;
}

/** Normalizes an existing worker_id or short_id to a full worker id. */
export function normalizeWorkerReference(
  value: string,
  workers: readonly AgentTeamWorkerSummary[] | undefined,
): string {
  const trimmed = value.trim();
  if (!trimmed) {
    return "";
  }
  const byId = (workers ?? []).find((worker) => worker.worker_id === trimmed);
  if (byId) {
    return byId.worker_id;
  }
  const byShort = (workers ?? []).find(
    (worker) =>
      worker.short_id === trimmed || workerShortId(worker) === trimmed,
  );
  return byShort ? byShort.worker_id : trimmed;
}

/** One recognized Agent Team mention in a draft message. */
export type AgentTeamMentionKind = "agent" | "playbook" | "worker";

export type AgentTeamMention = {
  kind: AgentTeamMentionKind;
  /** Agent id, playbook id or worker short id. */
  id: string;
  /** Exact token as typed, including the leading `@`. */
  token: string;
  /** Whether the token starts its line (leading indentation allowed). */
  lineStart: boolean;
  /** Plain-text start offset of the `@`. */
  index: number;
  /** Plain-text end offset after the token. */
  end: number;
};

export type AgentTeamMentionParseOptions = {
  agentIds?: readonly string[] | ReadonlySet<string>;
  playbookIds?: readonly string[] | ReadonlySet<string>;
};

const MENTION_TOKEN_CHARACTER = /[\w./:-]/;
const ID_CHARACTER = /[A-Za-z0-9._-]/;
const SHORT_ID_CHARACTER = /[A-Za-z0-9_-]/;

function asMentionSet(
  values: readonly string[] | ReadonlySet<string> | undefined,
): ReadonlySet<string> {
  if (!values) {
    return new Set<string>();
  }
  return values instanceof Set ? values : new Set(values);
}

/**
 * Deterministically classifies every Agent Team mention in a draft.
 *
 * Worker tokens are recognized by their `@worker:` prefix; bare agent and
 * playbook tokens only match ids the caller supplied, keeping files and
 * arbitrary `@` references out of the Agent Team namespace. Legacy role-kind
 * syntax is never recognized.
 */
export function parseAgentTeamMentions(
  text: string,
  options: AgentTeamMentionParseOptions = {},
): AgentTeamMention[] {
  const agentIds = asMentionSet(options.agentIds);
  const playbookIds = asMentionSet(options.playbookIds);
  const mentions: AgentTeamMention[] = [];

  const pushMention = (
    kind: AgentTeamMentionKind,
    id: string,
    start: number,
    end: number,
  ) => {
    const lineStartIndex = text.lastIndexOf("\n", Math.max(0, start - 1)) + 1;
    const linePrefix = text.slice(lineStartIndex, start);
    const lineStart = /^[ \t]*$/.test(linePrefix);
    mentions.push({
      kind,
      id,
      token: text.slice(start, end),
      lineStart,
      index: start,
      end,
    });
  };

  let index = 0;
  while (index < text.length) {
    const at = text.indexOf("@", index);
    if (at === -1) {
      break;
    }
    const before = at === 0 ? "" : text.charAt(at - 1);
    if (before !== "" && !/\s/.test(before)) {
      index = at + 1;
      continue;
    }
    if (text.startsWith("@worker:", at)) {
      let end = at + "@worker:".length;
      const idStart = end;
      while (end < text.length && SHORT_ID_CHARACTER.test(text.charAt(end))) {
        end += 1;
      }
      const after = text.charAt(end);
      if (
        end > idStart &&
        (after === "" || !MENTION_TOKEN_CHARACTER.test(after))
      ) {
        pushMention("worker", text.slice(idStart, end), at, end);
        index = end;
        continue;
      }
      index = at + 1;
      continue;
    }
    let end = at + 1;
    while (end < text.length && ID_CHARACTER.test(text.charAt(end))) {
      end += 1;
    }
    const id = text.slice(at + 1, end);
    const after = text.charAt(end);
    if (
      id.length > 0 &&
      (after === "" || !MENTION_TOKEN_CHARACTER.test(after))
    ) {
      if (agentIds.has(id)) {
        pushMention("agent", id, at, end);
        index = end;
        continue;
      }
      if (playbookIds.has(id)) {
        pushMention("playbook", id, at, end);
        index = end;
        continue;
      }
    }
    index = at + 1;
  }
  return mentions;
}

/** Unique line-start mentions in appearance order. */
export function lineStartAgentTeamMentions(
  text: string,
  options: AgentTeamMentionParseOptions = {},
): AgentTeamMention[] {
  return parseAgentTeamMentions(text, options).filter(
    (mention) => mention.lineStart,
  );
}

/** Unique inline (non-line-start) mentions in appearance order. */
export function inlineAgentTeamMentions(
  text: string,
  options: AgentTeamMentionParseOptions = {},
): AgentTeamMention[] {
  return parseAgentTeamMentions(text, options).filter(
    (mention) => !mention.lineStart,
  );
}

/** Extracts unique Agent Team mentions from a draft message. */
export function extractAgentTeamMentions(
  text: string,
  options: AgentTeamMentionParseOptions = {},
): AgentTeamMention[] {
  return parseAgentTeamMentions(text, options);
}

/** Escapes a literal token for a line-start removal pattern. */
function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * Removes the matching line-start mention token (and one following space),
 * preserving the rest of the draft.
 */
export function stripLeadingAgentTeamMention(
  text: string,
  token: string,
): string {
  const trimmedToken = token.trim();
  if (!trimmedToken) {
    return text;
  }
  const pattern = new RegExp(
    `^([ \\t]*)${escapeRegExp(trimmedToken)}(?=$|\\s) ?`,
    "m",
  );
  return text.replace(pattern, "$1");
}

/** Removes every recognized Agent Team mention token, collapsing spacing. */
export function withoutAgentTeamMentions(
  text: string,
  options: AgentTeamMentionParseOptions = {},
): string {
  const mentions = parseAgentTeamMentions(text, options);
  if (mentions.length === 0) {
    return text;
  }
  let result = text;
  for (const mention of [...mentions].reverse()) {
    let start = mention.index;
    let end = mention.end;
    if (result.charAt(end) === " ") {
      end += 1;
    } else if (start > 0 && result.charAt(start - 1) === " ") {
      start -= 1;
    }
    result = result.slice(0, start) + result.slice(end);
  }
  return result
    .replace(/[ \t]+/g, " ")
    .replace(/ *\n */g, "\n")
    .trim();
}

/** How Main Session context selected for a task packet maps to the wire mode. */
export function agentTeamParentContextModeFor(options: {
  includeRecentDigest?: boolean;
  artifactRefs?: readonly string[];
}): AgentTeamParentContextMode {
  const digest = options.includeRecentDigest === true;
  const artifacts = (options.artifactRefs?.length ?? 0) > 0;
  if (digest && artifacts) {
    return "summary_and_pinned_artifacts";
  }
  if (digest) {
    return "summary";
  }
  if (artifacts) {
    return "pinned_artifacts";
  }
  return "none";
}

/** Splits a read/write scope input into trimmed unique glob entries. */
export function parseScopeList(value: string): string[] {
  const entries: string[] = [];
  const seen = new Set<string>();
  for (const part of value.split(/[\n,]+/)) {
    const trimmed = part.trim();
    if (trimmed.length === 0 || seen.has(trimmed)) {
      continue;
    }
    seen.add(trimmed);
    entries.push(trimmed);
  }
  return entries;
}

/** Splits a verify commands input: one command per line (commands may use &&). */
export function parseVerifyCommands(value: string): string[] {
  const commands: string[] = [];
  const seen = new Set<string>();
  for (const part of value.split(/\r?\n/)) {
    const trimmed = part.trim();
    if (trimmed.length === 0 || seen.has(trimmed)) {
      continue;
    }
    seen.add(trimmed);
    commands.push(trimmed);
  }
  return commands;
}

/** Options captured by the Task Packet drawer before a dispatch. */
export type AgentTeamTaskPacketOptions = {
  /** Main Session recent summary checkbox (`recent_digest` vs `none`). */
  includeRecentDigest: boolean;
  /** Persisted thread artifact ids selected for handoff context. */
  artifactRefs: readonly string[];
  /** Worker ids selected as upstream context. */
  upstreamWorkerIds: readonly string[];
  /** Draft attachment ids carried by the dispatched worker. */
  attachmentIds: readonly string[];
  provider?: string | null;
  model?: string | null;
  reasoningEffort?: string | null;
  isolationMode?: AgentTeamIsolationMode | null;
  readScope: string;
  writeScope: string;
  verifyCommands: string;
  workspaceFromWorkerId?: string | null;
};

/** Builds the wire task packet from the drawer options and inline mentions. */
export function buildAgentTeamTaskPacket(input: {
  goal: string;
  options: AgentTeamTaskPacketOptions;
  typedMessage?: string;
  workers?: readonly AgentTeamWorkerSummary[];
  inlineWorkerIds?: readonly string[];
  targetAgentId?: string | null;
}): AgentTeamTaskPacket {
  const { options, workers } = input;
  const upstream: string[] = [];
  const seenUpstream = new Set<string>();
  const appendUpstream = (reference: string) => {
    const normalized = normalizeWorkerReference(reference, workers);
    if (!normalized || seenUpstream.has(normalized)) {
      return;
    }
    seenUpstream.add(normalized);
    upstream.push(normalized);
  };
  for (const reference of options.upstreamWorkerIds) {
    appendUpstream(reference);
  }
  for (const reference of input.inlineWorkerIds ?? []) {
    appendUpstream(reference);
  }
  if (input.typedMessage) {
    for (const mention of parseAgentTeamMentions(input.typedMessage)) {
      if (mention.kind === "worker") {
        appendUpstream(mention.id);
      }
    }
  }

  const selectedWorkspaceWorker = options.workspaceFromWorkerId?.trim() ?? "";
  const reviewerMount =
    input.targetAgentId === "reviewer" && !selectedWorkspaceWorker
      ? (unmergedWorktreeWorkers(workers)[0]?.worker_id ?? null)
      : null;
  const workspaceFromWorkerId = selectedWorkspaceWorker
    ? normalizeWorkerReference(selectedWorkspaceWorker, workers)
    : reviewerMount;

  const artifactRefs = dedupeStrings(options.artifactRefs);
  const attachmentIds = dedupeStrings(options.attachmentIds);

  return {
    goal: input.goal.trim(),
    read_scope: parseScopeList(options.readScope),
    write_scope: parseScopeList(options.writeScope),
    anchor_refs: [],
    verify_commands: parseVerifyCommands(options.verifyCommands),
    expected_verdict: null,
    upstream_worker_ids: upstream,
    parent_context_mode: agentTeamParentContextModeFor({
      includeRecentDigest: options.includeRecentDigest,
      artifactRefs,
    }),
    handoff_digest: null,
    artifact_refs: artifactRefs,
    attachment_ids: attachmentIds,
    workspace_from_worker_id: workspaceFromWorkerId,
  };
}

function dedupeStrings(values: readonly string[]): string[] {
  const result: string[] = [];
  const seen = new Set<string>();
  for (const value of values) {
    if (value.length === 0 || seen.has(value)) {
      continue;
    }
    seen.add(value);
    result.push(value);
  }
  return result;
}

/** Target of one line-start quick dispatch. */
export type AgentTeamDispatchTarget = {
  kind: "agent" | "playbook" | "worker";
  /** Agent id, playbook id, or worker short id. */
  id: string;
  token: string;
};

/** Structured quick-dispatch plan carried by a composer draft. */
export type AgentTeamDispatchPlan =
  | {
      kind: "spawn";
      agentId: string;
      targets: AgentTeamWorkerSpawnTarget[];
      taskPacket: AgentTeamTaskPacket;
    }
  | {
      kind: "playbook";
      playbookId: string;
      goal: string;
    }
  | {
      kind: "worker";
      shortId: string;
      workerId: string | null;
      text: string;
    };

export type BuildAgentTeamDispatchInput = {
  target: AgentTeamDispatchTarget;
  typedMessage: string;
  goal: string;
  permissionMode: PermissionMode;
  agents?: readonly AgentTeamAgentProfile[];
  playbooks?: readonly AgentTeamPlaybookDefinition[];
  workers?: readonly AgentTeamWorkerSummary[];
  taskPacketOptions: AgentTeamTaskPacketOptions;
  inlineWorkerIds?: readonly string[];
  /** Set false when a caller already split the exact per-target goal. */
  allowGoalFallback?: boolean;
};

/**
 * Turns one line-start mention into the concrete RPC dispatch plan:
 * spawn for an agent, playbook run start for a playbook, and worker
 * steer/follow-up for `@worker:<short_id>`.
 */
export function buildAgentTeamDispatch(
  input: BuildAgentTeamDispatchInput,
): AgentTeamDispatchPlan | null {
  const { target, taskPacketOptions } = input;
  const goal =
    input.goal.trim() ||
    (input.allowGoalFallback === false
      ? ""
      : stripLeadingAgentTeamMention(input.typedMessage, target.token).trim() ||
        withoutAgentTeamMentions(input.typedMessage).trim() ||
        input.typedMessage.trim());

  if (target.kind === "playbook") {
    const playbookId = target.id.trim();
    if (!playbookId) {
      return null;
    }
    return { kind: "playbook", playbookId, goal };
  }

  if (target.kind === "worker") {
    const shortId = target.id.trim();
    if (!shortId) {
      return null;
    }
    const worker = (input.workers ?? []).find(
      (candidate) =>
        candidate.short_id === shortId ||
        candidate.worker_id === shortId ||
        workerShortId(candidate) === shortId,
    );
    return {
      kind: "worker",
      shortId,
      workerId: worker?.worker_id ?? null,
      text: goal,
    };
  }

  const agentId = target.id.trim();
  if (!agentId) {
    return null;
  }
  const permissionPolicy = agentTeamPermissionPolicyForMode(
    input.permissionMode,
    agentId,
  );
  const reviewerMount =
    agentId === "reviewer"
      ? taskPacketOptions.workspaceFromWorkerId?.trim() ||
        unmergedWorktreeWorkers(input.workers)[0]?.worker_id ||
        null
      : taskPacketOptions.workspaceFromWorkerId?.trim() || null;
  const computedIsolation = agentTeamIsolationModeForPolicy(permissionPolicy, {
    workspaceFromWorkerId: reviewerMount,
  });
  const isolationMode =
    agentId === "reviewer" && reviewerMount
      ? "shared_read"
      : (taskPacketOptions.isolationMode ?? computedIsolation);
  const taskPacket = buildAgentTeamTaskPacket({
    goal,
    options: {
      ...taskPacketOptions,
      workspaceFromWorkerId: reviewerMount,
    },
    typedMessage: input.typedMessage,
    workers: input.workers,
    inlineWorkerIds: input.inlineWorkerIds,
    targetAgentId: agentId,
  });
  const provider = taskPacketOptions.provider?.trim() ?? "";
  const model = taskPacketOptions.model?.trim() ?? "";
  const reasoningEffort = taskPacketOptions.reasoningEffort?.trim() ?? "";
  const targetSpec: AgentTeamWorkerSpawnTarget = {
    agent_id: agentId,
    ...(provider ? { provider } : {}),
    ...(model ? { model } : {}),
    ...(reasoningEffort ? { reasoning_effort: reasoningEffort } : {}),
    permission_policy: permissionPolicy,
    isolation_mode: isolationMode,
    task_packet: taskPacket,
  };
  return {
    kind: "spawn",
    agentId,
    targets: [targetSpec],
    taskPacket,
  };
}

/** Builds a task packet for a user-mention Agent Team delegation. */
export function agentTeamTaskPacketForMessage(
  message: string,
  goalText?: string,
  overrides: Partial<AgentTeamTaskPacket> = {},
): AgentTeamTaskPacket {
  const stripped = withoutAgentTeamMentions(message);
  const goal = (goalText?.trim() || stripped || message.trim()).trim();
  return {
    goal,
    read_scope: [],
    write_scope: [],
    anchor_refs: [],
    verify_commands: [],
    expected_verdict: null,
    upstream_worker_ids: [],
    parent_context_mode: "none",
    handoff_digest: null,
    artifact_refs: [],
    attachment_ids: [],
    workspace_from_worker_id: null,
    ...overrides,
  };
}

const DEFAULT_AGENT_TEAM_AGENT_IDS = [
  "scout",
  "implementer",
  "reviewer",
  "orchestrator",
] as const;
const DEFAULT_AGENT_TEAM_PLAYBOOK_IDS = [
  "feature-flow",
  "review-gate",
  "parallel-implement",
] as const;

export type ResolveAgentTeamDispatchInput = {
  text: string;
  permissionMode: PermissionMode;
  agentIds?: readonly string[] | ReadonlySet<string>;
  playbookIds?: readonly string[] | ReadonlySet<string>;
  agents?: readonly AgentTeamAgentProfile[];
  playbooks?: readonly AgentTeamPlaybookDefinition[];
  workers?: readonly AgentTeamWorkerSummary[];
  taskPacketOptions: AgentTeamTaskPacketOptions;
  inlineWorkerIds?: readonly string[];
  /** Annotations or context markdown shared by every dispatch target. */
  goalPrefix?: string;
};

export type AgentTeamDispatchResolution =
  | { status: "none"; inlineHint: string | null }
  | { status: "invalid"; reason: string }
  | {
      status: "dispatch";
      plan: AgentTeamDispatchPlan;
      targets: AgentTeamMention[];
      goals: string[];
    };

/**
 * Resolves one composer draft into either no dispatch (with an inline hint),
 * an explicit validation error for unsupported mixed targets, or a concrete
 * dispatch plan. Multiple agent mentions become sibling spawn targets whose
 * goals are split between consecutive target mentions; inline `@worker:` tokens
 * stay in the goal and join upstream context.
 */
export function resolveAgentTeamDispatch(
  input: ResolveAgentTeamDispatchInput,
): AgentTeamDispatchResolution {
  const agentIds =
    input.agentIds !== undefined
      ? asMentionSet(input.agentIds)
      : input.agents !== undefined
        ? new Set(input.agents.map((agent) => agent.agent_id))
        : new Set(DEFAULT_AGENT_TEAM_AGENT_IDS);
  const playbookIds =
    input.playbookIds !== undefined
      ? asMentionSet(input.playbookIds)
      : input.playbooks !== undefined
        ? new Set(input.playbooks.map((playbook) => playbook.playbook_id))
        : new Set(DEFAULT_AGENT_TEAM_PLAYBOOK_IDS);
  const mentions = parseAgentTeamMentions(input.text, {
    agentIds,
    playbookIds,
  });
  const lineStart = mentions.some((mention) => mention.lineStart);
  if (!lineStart) {
    const inlineAgent = mentions.find((mention) => mention.kind === "agent");
    return {
      status: "none",
      inlineHint: inlineAgent
        ? "Inline @mentions are handled by the Main Session. Start a line with @agent to dispatch Agent Workers."
        : null,
    };
  }
  const targetMentions = mentions.filter(
    (mention) =>
      mention.kind === "agent" ||
      mention.kind === "playbook" ||
      (mention.kind === "worker" && mention.lineStart),
  );
  if (targetMentions.length > 1) {
    const nonAgent = targetMentions.find((mention) => mention.kind !== "agent");
    if (nonAgent) {
      return {
        status: "invalid",
        reason: `Agent Team dispatch cannot mix ${nonAgent.token} with other targets (${targetMentions
          .map((mention) => mention.token)
          .join(
            ", ",
          )}). Use one @agent per dispatch, or a single playbook or worker target.`,
      };
    }
  }
  const prefixParts = [input.goalPrefix?.trim() ?? ""];
  const preamble = input.text.slice(0, targetMentions[0]?.index ?? 0).trim();
  if (preamble) {
    prefixParts.push(preamble);
  }
  const prefix = prefixParts.filter((part) => part.length > 0).join("\n\n");
  const goals = targetMentions.map((mention, index) => {
    const next = targetMentions[index + 1];
    const segment = input.text
      .slice(mention.end, next ? next.index : input.text.length)
      .trim();
    return [prefix, segment]
      .filter((part) => part.length > 0)
      .join("\n\n")
      .trim();
  });
  const allowGoalFallback = targetMentions.length === 1;

  if (targetMentions.length === 1 && targetMentions[0].kind !== "agent") {
    const mention = targetMentions[0];
    const plan = buildAgentTeamDispatch({
      target: { kind: mention.kind, id: mention.id, token: mention.token },
      typedMessage: input.text,
      goal: goals[0],
      permissionMode: input.permissionMode,
      agents: input.agents,
      playbooks: input.playbooks,
      workers: input.workers,
      taskPacketOptions: input.taskPacketOptions,
      inlineWorkerIds: input.inlineWorkerIds,
      allowGoalFallback,
    });
    if (!plan) {
      return {
        status: "invalid",
        reason: `Agent Team target ${mention.token} could not be resolved.`,
      };
    }
    return { status: "dispatch", plan, targets: targetMentions, goals };
  }

  const targets: AgentTeamWorkerSpawnTarget[] = [];
  let firstAgentId = "";
  let firstTaskPacket: AgentTeamTaskPacket | null = null;
  for (let index = 0; index < targetMentions.length; index += 1) {
    const mention = targetMentions[index];
    const plan = buildAgentTeamDispatch({
      target: { kind: "agent", id: mention.id, token: mention.token },
      typedMessage: input.text,
      goal: goals[index],
      permissionMode: input.permissionMode,
      agents: input.agents,
      playbooks: input.playbooks,
      workers: input.workers,
      taskPacketOptions: input.taskPacketOptions,
      inlineWorkerIds: input.inlineWorkerIds,
      allowGoalFallback,
    });
    if (plan?.kind !== "spawn") {
      return {
        status: "invalid",
        reason: `Agent Team target ${mention.token} could not be resolved.`,
      };
    }
    if (index === 0) {
      firstAgentId = plan.agentId;
      firstTaskPacket = plan.taskPacket;
    }
    targets.push(...plan.targets);
  }
  if (!firstTaskPacket) {
    return { status: "none", inlineHint: null };
  }
  return {
    status: "dispatch",
    plan: {
      kind: "spawn",
      agentId: firstAgentId,
      targets,
      taskPacket: firstTaskPacket,
    },
    targets: targetMentions,
    goals,
  };
}

export type AgentTeamTargetsForMessageOptions = {
  goalText?: string;
  agentIds?: readonly string[];
  taskPacketOptions?: AgentTeamTaskPacketOptions;
  inlineWorkerIds?: readonly string[];
  workers?: readonly AgentTeamWorkerSummary[];
};

/** Spawn targets for agent mentions present in a composer message. */
export function agentTeamTargetsForMessage(
  message: string,
  permissionMode: PermissionMode,
  options: AgentTeamTargetsForMessageOptions = {},
): AgentTeamWorkerSpawnTarget[] {
  const resolution = resolveAgentTeamDispatch({
    text: message,
    permissionMode,
    agentIds: options.agentIds,
    workers: options.workers,
    taskPacketOptions: options.taskPacketOptions ?? {
      includeRecentDigest: false,
      artifactRefs: [],
      upstreamWorkerIds: [],
      attachmentIds: [],
      readScope: "",
      writeScope: "",
      verifyCommands: "",
    },
    inlineWorkerIds: options.inlineWorkerIds,
  });
  if (resolution.status !== "dispatch" || resolution.plan.kind !== "spawn") {
    return [];
  }
  if (options.goalText === undefined) {
    return resolution.plan.targets;
  }
  const goal = options.goalText.trim();
  return resolution.plan.targets.map((target) => ({
    ...target,
    task_packet: { ...target.task_packet, goal },
  }));
}

/** Human-readable trace item text of one Agent Worker item. */
export function agentTeamWorkerItemKindLabel(
  kind: AgentTeamWorkerItemKind,
): string {
  switch (kind) {
    case "reasoning":
      return "Reasoning";
    case "assistant_text":
      return "Agent";
    case "tool_call":
      return "Tool";
    case "user_steer":
      return "Steer";
    case "user_followup":
      return "Follow-up";
    case "guardrail_blocked":
      return "Guardrail";
    case "system_note":
      return "System";
    default:
      return "Item";
  }
}

/** Legacy alias for the item-kind label helper. */
export const agentTeamRunItemKindLabel = agentTeamWorkerItemKindLabel;
