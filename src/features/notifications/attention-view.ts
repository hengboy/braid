import type {
  AttentionEvent,
  AttentionEventData,
  AttentionEventKind,
  BraidState,
} from "@braid/client-runtime";
import type { Thread } from "@braid/protocol-ts";
import type { Translate } from "@/lib/i18n";
import { projectLabel } from "@/lib/projects";

/** Host slice map carried by the shared client store. */
export type AttentionHosts = BraidState["hosts"];

/** One navigable thread target resolved from an attention event. */
export type AttentionTarget = {
  hostId: string;
  threadId: string;
  projectId: string;
};

/** Readable host, project and thread context of one attention event. */
export type AttentionContext = {
  hostName: string;
  threadTitle: string | null;
  projectName: string | null;
  target: AttentionTarget | null;
};

/** Unique key of one attention event within the in-memory stream. */
export function attentionEventKey(event: AttentionEvent): string {
  return `${event.hostId}:${event.hookEventId}`;
}

/** Human-readable label for one attention event kind. */
export function attentionKindLabel(
  kind: AttentionEventKind,
  t: Translate,
): string {
  switch (kind) {
    case "approval.waiting":
      return t("Approval requested");
    case "approval.resolved":
      return t("Approval resolved");
    case "question.waiting":
      return t("Question waiting");
    case "question.resolved":
      return t("Question resolved");
    case "action_approval.waiting":
      return t("Action approval requested");
    case "action_approval.resolved":
      return t("Action approval resolved");
    case "browser_approval.waiting":
      return t("Browser approval requested");
    case "browser_approval.resolved":
      return t("Browser approval resolved");
    case "auth.required":
      return t("Authentication required");
    case "turn.ended":
      return t("Turn ended");
    case "background_task.started":
      return t("Background task started");
    case "background_task.finished":
      return t("Background task finished");
    case "collab.guardrail_blocked":
      return t("Collaboration guardrail blocked");
  }
}

/** Badge tone matching the urgency of one attention event kind. */
export function attentionKindTone(
  kind: AttentionEventKind,
): "warning" | "success" | "danger" | "info" | "neutral" {
  switch (kind) {
    case "approval.waiting":
    case "question.waiting":
    case "action_approval.waiting":
    case "browser_approval.waiting":
    case "auth.required":
    case "collab.guardrail_blocked":
      return "warning";
    case "turn.ended":
      return "neutral";
    case "background_task.started":
      return "info";
    case "background_task.finished":
      return "neutral";
    default:
      return "neutral";
  }
}

function textField(data: AttentionEventData, key: string): string | null {
  const value = data[key];
  return typeof value === "string" && value.length > 0 ? value : null;
}

function numberField(data: AttentionEventData, key: string): number | null {
  const value = data[key];
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

/** Compact detail line derived from the bounded event observation fields. */
export function attentionDetail(event: AttentionEvent, t: Translate): string {
  const data = event.data;
  const parts: string[] = [];
  const title = textField(data, "title");
  const status = textField(data, "status");
  const provider = textField(data, "provider");
  const message = textField(data, "message");
  const toolName = textField(data, "tool_name");
  const actionKind = textField(data, "action_kind");
  const targetOrigin = textField(data, "target_origin");
  const reason = textField(data, "reason");
  const detail = textField(data, "detail");
  const errorCode = textField(data, "error_code");
  const exitCode = numberField(data, "exit_code");
  if (title) {
    parts.push(title);
  }
  if (provider) {
    parts.push(t("Provider: {provider}", { provider }));
  }
  if (toolName) {
    parts.push(t("Tool: {name}", { name: toolName }));
  }
  if (actionKind) {
    parts.push(t("Action: {kind}", { kind: actionKind }));
  }
  if (targetOrigin) {
    parts.push(t("Origin: {origin}", { origin: targetOrigin }));
  }
  if (reason) {
    parts.push(t("Reason: {reason}", { reason }));
  }
  if (detail) {
    parts.push(detail);
  }
  if (status) {
    parts.push(t("Status: {status}", { status }));
  }
  if (errorCode) {
    parts.push(t("Error: {code}", { code: errorCode }));
  }
  if (exitCode !== null) {
    parts.push(t("Exit code: {code}", { code: exitCode }));
  }
  if (message) {
    parts.push(message);
  }
  return parts.join(" · ");
}

function findThread(
  host: AttentionHosts[string] | undefined,
  threadId: string,
): Thread | undefined {
  if (!host) {
    return undefined;
  }
  const active = host.threads.find((row) => row.thread_id === threadId);
  if (active) {
    return active;
  }
  const archived = host.archivedThreads[threadId];
  if (archived) {
    return archived;
  }
  return Object.values(host.archivedThreads).find(
    (row) => row.thread_id === threadId,
  );
}

/**
 * Resolves the display labels and navigable target of one attention event from
 * the host slices. A thread outside loaded slices keeps its host label and
 * reports no target instead of fabricating a project id.
 */
export function resolveAttentionContext(
  hosts: AttentionHosts,
  event: AttentionEvent,
  hostNames: Readonly<Record<string, string>> | undefined,
  t: Translate,
): AttentionContext {
  const host = hosts[event.hostId];
  const hostName =
    hostNames?.[event.hostId]?.trim() ||
    host?.descriptor?.display_name.trim() ||
    event.hostId;
  const threadId = event.threadId;
  const thread = threadId ? findThread(host, threadId) : undefined;
  const projectId = thread?.project_id ?? null;
  const projectName = projectId
    ? projectLabel(projectId, host?.projects ?? [], t("No Project"))
    : null;
  const threadTitle = thread
    ? thread.title.trim() || t("Untitled thread")
    : null;
  const target =
    threadId && projectId
      ? { hostId: event.hostId, threadId, projectId }
      : null;
  return { hostName, threadTitle, projectName, target };
}
