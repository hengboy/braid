import type {
  CollabPermissionPolicy,
  CollabRunItem,
  CollabRunSpawnTarget,
  CollabRunStatus,
  CollabRunSummary,
  CollabTaskPacket,
  CollabTriggerSource,
  CollabWorktreeMergeState,
  PermissionMode,
} from "@braid/protocol-ts";
import type { StatusIconKind } from "@/components/agentic/status-icon";
import type { BadgeTone } from "@/components/ui/badge";

/** Display and status presentation for one collaborative child run. */
export type CollabRunStatusMeta = {
  label: string;
  tone: BadgeTone;
  kind: StatusIconKind;
};

const COLLAB_STATUS: Record<CollabRunStatus, CollabRunStatusMeta> = {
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

export function collabStatusMeta(status: CollabRunStatus): CollabRunStatusMeta {
  return COLLAB_STATUS[status] ?? COLLAB_STATUS.unknown;
}

const ACTIVE_COLLAB_STATUSES: ReadonlySet<CollabRunStatus> = new Set([
  "queued",
  "preparing",
  "running",
  "waiting_approval",
]);

const TERMINAL_COLLAB_STATUSES: ReadonlySet<CollabRunStatus> = new Set([
  "completed",
  "failed",
  "cancelled",
  "interrupted",
]);

export function collabRunActive(run: CollabRunSummary): boolean {
  return ACTIVE_COLLAB_STATUSES.has(run.status);
}

export function collabRunTerminal(run: CollabRunSummary): boolean {
  return TERMINAL_COLLAB_STATUSES.has(run.status);
}

/** Short model label used by compact sidebar and timeline rows. */
export function shortCollabModel(model: string): string {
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
export function collabIsolationLabel(run: CollabRunSummary): string {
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
export function collabWorktreeMergeLabel(
  state: CollabWorktreeMergeState,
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
export function collabRunHasActiveWorktree(run: CollabRunSummary): boolean {
  return (
    run.isolation_mode === "isolated_worktree" &&
    (run.worktree_merge_state === "pending" ||
      run.worktree_merge_state === "conflict")
  );
}

/** Maps the composer's permission mode to the child run's mutation policy. */
export function collabPermissionPolicyForMode(
  mode: PermissionMode,
): CollabPermissionPolicy {
  switch (mode) {
    case "full_access":
      return "auto_write";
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

const MENTION_PATTERN = /(^|\s)@(agent|role):([\w./:-]+)/g;
const MENTION_CHARACTER = /[\w./:-]/;

/**
 * Extracts unique `@agent:` / `@role:` mentions from a draft message in
 * appearance order.
 */
export function extractCollabMentions(
  text: string,
): Array<{ kind: "agent" | "role"; id: string }> {
  const mentions: Array<{ kind: "agent" | "role"; id: string }> = [];
  const seen = new Set<string>();
  MENTION_PATTERN.lastIndex = 0;
  let match = MENTION_PATTERN.exec(text);
  while (match) {
    const kind = match[2] === "agent" ? "agent" : "role";
    const id = match[3];
    const key = `${kind}:${id}`;
    if (id && !seen.has(key)) {
      seen.add(key);
      mentions.push({ kind, id });
    }
    match = MENTION_PATTERN.exec(text);
  }
  return mentions;
}

/** Removes `@agent:` / `@role:` mention tokens, collapsing their spacing. */
export function withoutCollabMentions(text: string): string {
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
    const match = /^@(agent|role):/.exec(rest);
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

/** Builds a task packet for a user-mention collaborative delegation. */
export function collabTaskPacketForMessage(
  message: string,
  goalText?: string,
): CollabTaskPacket {
  const stripped = withoutCollabMentions(message);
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
export function collabTargetsForMessage(
  message: string,
  permissionMode: PermissionMode,
  goalText?: string,
): CollabRunSpawnTarget[] {
  const mentions = extractCollabMentions(message);
  if (mentions.length === 0) {
    return [];
  }
  const packet = collabTaskPacketForMessage(message, goalText);
  const permissionPolicy = collabPermissionPolicyForMode(permissionMode);
  return mentions.map((mention) => ({
    ...(mention.kind === "agent"
      ? { provider: mention.id }
      : { role_id: mention.id }),
    permission_policy: permissionPolicy,
    task_packet: packet,
  }));
}

/** Builds the `collab_run_spawn` command parameters for a mention message. */
export function collabSpawnCommand(params: {
  threadId: string;
  message: string;
  permissionMode: PermissionMode;
  triggerSource?: CollabTriggerSource;
  parentTurnId?: string | null;
}): Record<string, unknown> | null {
  const targets = collabTargetsForMessage(
    params.message,
    params.permissionMode,
  );
  if (targets.length === 0) {
    return null;
  }
  return {
    method: "collab_run_spawn",
    thread_id: params.threadId,
    parent_turn_id: params.parentTurnId ?? null,
    trigger_source: params.triggerSource ?? "user_mention",
    targets,
  };
}

/** Human-readable trace item text of one collaborative child run. */
export function collabRunItemKindLabel(kind: CollabRunItem["kind"]): string {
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

export function isCollabPendingApproval(run: CollabRunSummary): boolean {
  return run.status === "waiting_approval";
}
