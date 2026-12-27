import type {
  AgentTeamPermissionPolicy,
  AgentTeamRunItem,
  AgentTeamRunSpawnTarget,
  AgentTeamRunStatus,
  AgentTeamRunSummary,
  AgentTeamTaskPacket,
  AgentTeamWorktreeMergeState,
  PermissionMode,
} from "@braid/protocol-ts";
import type { StatusIconKind } from "@/components/agentic/status-icon";
import type { BadgeTone } from "@/components/ui/badge";

/** Display and status presentation for one Agent Team child run. */
export type AgentTeamRunStatusMeta = {
  label: string;
  tone: BadgeTone;
  kind: StatusIconKind;
};

const AGENT_TEAM_STATUS: Record<AgentTeamRunStatus, AgentTeamRunStatusMeta> = {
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
  status: AgentTeamRunStatus,
): AgentTeamRunStatusMeta {
  return AGENT_TEAM_STATUS[status] ?? AGENT_TEAM_STATUS.unknown;
}

const ACTIVE_AGENT_TEAM_STATUSES: ReadonlySet<AgentTeamRunStatus> = new Set([
  "queued",
  "preparing",
  "running",
  "waiting_approval",
]);

const TERMINAL_AGENT_TEAM_STATUSES: ReadonlySet<AgentTeamRunStatus> = new Set([
  "completed",
  "failed",
  "cancelled",
  "interrupted",
]);

export function agentTeamRunActive(run: AgentTeamRunSummary): boolean {
  return ACTIVE_AGENT_TEAM_STATUSES.has(run.status);
}

export function agentTeamRunTerminal(run: AgentTeamRunSummary): boolean {
  return TERMINAL_AGENT_TEAM_STATUSES.has(run.status);
}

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

/** Human label for the run's workspace isolation mode. */
export function agentTeamIsolationLabel(run: AgentTeamRunSummary): string {
  switch (run.isolation_mode) {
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

/** Whether a run has an active isolated worktree that can still be inspected. */
export function agentTeamRunHasActiveWorktree(
  run: AgentTeamRunSummary,
): boolean {
  return (
    run.isolation_mode === "isolated_worktree" &&
    (run.worktree_merge_state === "pending" ||
      run.worktree_merge_state === "conflict")
  );
}

/** Maps the composer's permission mode to the child run's mutation policy. */
export function agentTeamPermissionPolicyForMode(
  mode: PermissionMode,
): AgentTeamPermissionPolicy {
  switch (mode) {
    case "full_access":
      return "full_access";
    case "auto":
      return "auto_write";
    case "auto_accept_edits":
      return "isolated_write";
    case "supervised":
      return "read_only";
    default:
      return "read_only";
  }
}

const MENTION_PATTERN = /(^|\s)@role:([\w./:-]+)/g;
const MENTION_CHARACTER = /[\w./:-]/;

/**
 * Extracts unique `@role:` mentions from a draft message in appearance order.
 */
export function extractAgentTeamMentions(
  text: string,
): Array<{ kind: "role"; id: string }> {
  const mentions: Array<{ kind: "role"; id: string }> = [];
  const seen = new Set<string>();
  MENTION_PATTERN.lastIndex = 0;
  let match = MENTION_PATTERN.exec(text);
  while (match) {
    const id = match[2];
    const key = `role:${id}`;
    if (id && !seen.has(key)) {
      seen.add(key);
      mentions.push({ kind: "role", id });
    }
    match = MENTION_PATTERN.exec(text);
  }
  return mentions;
}

/** Removes `@role:` mention tokens, collapsing their spacing. */
export function withoutAgentTeamMentions(text: string): string {
  let result = "";
  let index = 0;
  while (index < text.length) {
    const at = text.indexOf("@", index);
    if (at < 0) {
      result += text.slice(index);
      break;
    }
    const before = at === 0 ? "" : text.charAt(at - 1);
    if (before !== "" && !/\s/.test(before)) {
      result += text.slice(index, at + 1);
      index = at + 1;
      continue;
    }
    const rest = text.slice(at);
    const match = /^@role:/.exec(rest);
    if (!match) {
      result += text.slice(index, at + 1);
      index = at + 1;
      continue;
    }
    let end = at + match[0].length;
    while (end < text.length && MENTION_CHARACTER.test(text.charAt(end))) {
      end += 1;
    }
    result += text.slice(index, at);
    index = end;
    if (text.charAt(index) === " ") {
      index += 1;
    }
  }
  return result.replace(/\s+/g, " ").trim();
}

/** Builds a task packet for a user-mention Agent Team delegation. */
export function agentTeamTaskPacketForMessage(
  message: string,
  goalText?: string,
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
  };
}

/** Spawn targets for the mentions present in a composer message. */
export function agentTeamTargetsForMessage(
  message: string,
  permissionMode: PermissionMode,
  goalText?: string,
): AgentTeamRunSpawnTarget[] {
  const mentions = extractAgentTeamMentions(message);
  if (mentions.length === 0) {
    return [];
  }
  const packet = agentTeamTaskPacketForMessage(message, goalText);
  const permissionPolicy = agentTeamPermissionPolicyForMode(permissionMode);
  return mentions.map((mention) => ({
    role_id: mention.id,
    permission_policy: permissionPolicy,
    task_packet: packet,
  }));
}

/** Human-readable trace item text of one Agent Team child run. */
export function agentTeamRunItemKindLabel(
  kind: AgentTeamRunItem["kind"],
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
