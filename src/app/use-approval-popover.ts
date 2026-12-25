import { asRecord, type PendingHostApproval } from "@braid/client-runtime";
import type { ApprovalRequest, Thread } from "@braid/protocol-ts";
import { useEffect, useRef } from "react";
import type { HostSwitcherHost } from "../features/hosts";
import { type Translate, translate } from "../lib/i18n";
import {
  type ApprovalPopoverEntry,
  getPlatform,
  platformMode,
} from "../platform";
import type { AppHostManager } from "./App";

/** Debounce that merges approvals arriving together into one popover. */
export const APPROVAL_POPOVER_DEBOUNCE_MS = 1_500;

/** English fallback for callers that do not supply a translator. */
const english: Translate = (source, vars) => translate("en", source, vars);

/** Fallback detail when neither a question nor a tool names the action. */
const FALLBACK_DETAIL = "Open Braid to review the approval";

/** Payload lists a structured question may carry. */
const QUESTION_LISTS = ["questions", "fields"] as const;

/** Payload keys a structured question may carry its first label under. */
const QUESTION_TEXT_KEYS = ["question", "header", "prompt", "label", "message"];

/** One popover row plus the approval it came from. */
export type ApprovalPopoverRow = ApprovalPopoverEntry & {
  /** Identity remembered across popovers, so one batch pops only once. */
  approvalId: string;
};

/** Collapses newlines and repeated whitespace into one line. */
function collapse(text: string): string {
  return text
    .split(/\s+/u)
    .filter((part) => part.length > 0)
    .join(" ");
}

/** First non-empty collapsed string among the record's keys. */
function firstText(
  record: Record<string, unknown>,
  keys: readonly string[],
): string | null {
  for (const key of keys) {
    const value = record[key];
    if (typeof value !== "string") {
      continue;
    }
    const text = collapse(value);
    if (text.length > 0) {
      return text;
    }
  }
  return null;
}

/**
 * First question label from the provider-specific payload, mirroring the
 * shell's own `question_detail` rule.
 */
function questionText(payload: unknown): string | null {
  const record = asRecord(payload);
  if (!record) {
    return null;
  }
  for (const listKey of QUESTION_LISTS) {
    const list = record[listKey];
    if (!Array.isArray(list)) {
      continue;
    }
    const first = asRecord(list[0]);
    const text = first ? firstText(first, QUESTION_TEXT_KEYS) : null;
    if (text !== null) {
      return text;
    }
  }
  return firstText(record, ["question", "prompt", "message"]);
}

/** Number of questions in a structured payload, defaulting to one. */
function questionCount(payload: unknown): number {
  const record = asRecord(payload);
  if (!record) {
    return 1;
  }
  for (const listKey of QUESTION_LISTS) {
    const list = record[listKey];
    if (Array.isArray(list)) {
      return Math.max(list.length, 1);
    }
  }
  return 1;
}

/** Human description of a question, its fallbacks and its question count. */
function questionDetail(
  request: ApprovalRequest,
  payload: unknown,
  t: Translate,
): string {
  const question =
    questionText(payload) ||
    (request.command ? collapse(request.command) : "") ||
    request.tool_name?.trim() ||
    t(FALLBACK_DETAIL);
  const count = questionCount(payload);
  return count > 1
    ? t("{question} ({count} questions)", { question, count })
    : question;
}

/** Human description of a tool approval, including its subagent origin. */
function toolDetail(
  request: ApprovalRequest,
  subagent: boolean,
  t: Translate,
): string {
  const tool = request.tool_name?.trim();
  const name = tool !== undefined && tool.length > 0 ? tool : t("Tool");
  const command = request.command ? collapse(request.command) : "";
  const detail = command.length > 0 ? `${name}: ${command}` : name;
  return subagent ? t("Subagent · {detail}", { detail }) : detail;
}

/**
 * Derives one popover row per pending approval from the data the workbench
 * already holds. A thread outside the page's current host contributes no title
 * or project, which keeps the row usable while still naming the host.
 */
export function buildApprovalPopoverRows(input: {
  pending: readonly PendingHostApproval[];
  hosts: readonly HostSwitcherHost[];
  threads: readonly Thread[];
  t?: Translate;
}): ApprovalPopoverRow[] {
  const t = input.t ?? english;
  const hostNames = new Map(
    input.hosts.map((host) => [host.hostId, host.displayName] as const),
  );
  const threadsById = new Map(
    input.threads.map((thread) => [thread.thread_id, thread] as const),
  );
  return input.pending.map(({ hostId, approval }) => {
    const thread = threadsById.get(approval.thread_id);
    const detail =
      approval.kind === "user_input_question"
        ? questionDetail(approval.request, approval.request.payload, t)
        : toolDetail(approval.request, approval.subagent_id != null, t);
    return {
      approvalId: approval.approval_id,
      hostId,
      threadId: approval.thread_id,
      projectId: thread?.project_id ?? null,
      hostName: hostNames.get(hostId) ?? hostId,
      title: thread?.title ?? "",
      detail,
    };
  });
}

/**
 * Whether the current approvals include one the popover never showed. A set
 * that only shrank, or an unchanged batch, stays quiet.
 */
export function shouldPopApprovalPopover(
  shownIds: ReadonlySet<string>,
  entries: readonly ApprovalPopoverRow[],
): boolean {
  return entries.some((entry) => !shownIds.has(entry.approvalId));
}

/** Strips the internal approval identity from one published entry. */
function toPopoverEntry(row: ApprovalPopoverRow): ApprovalPopoverEntry {
  return {
    hostId: row.hostId,
    threadId: row.threadId,
    projectId: row.projectId,
    hostName: row.hostName,
    title: row.title,
    detail: row.detail,
  };
}

/**
 * Pops the approval reminder popover once per new batch of pending approvals.
 * A batch is debounced so approvals that arrive together show in one card, and
 * the set that triggers it is remembered, so resolving an approval never pops.
 * Only the desktop shell owns the popover; a browser build never calls it.
 */
export function useApprovalPopover(input: {
  manager?: Pick<AppHostManager, "pendingApprovals">;
  entries: ApprovalPopoverRow[];
}): void {
  const { manager, entries } = input;
  /** Approval ids a popover already showed. */
  const shownIds = useRef<Set<string>>(new Set());
  /** Whether a popped card is still on screen. */
  const popped = useRef(false);
  /** Latest rows, read when the debounce fires. */
  const entriesRef = useRef(entries);
  entriesRef.current = entries;
  // The countdown keys on approval identities, not the array, so an unrelated
  // re-render (streaming output, typing) never restarts it.
  const pendingKey = entries.map((entry) => entry.approvalId).join("\n");

  useEffect(() => {
    if (platformMode !== "desktop" || !manager) {
      return;
    }
    // Resolving the last approval retires the card instead of leaving a stale
    // row up for the rest of the auto-dismiss countdown.
    if (entriesRef.current.length === 0) {
      if (!popped.current) {
        return;
      }
      popped.current = false;
      void getPlatform()
        .then((platform) => platform.hideApprovalPopover())
        .catch(() => {
          // A rejected invoke leaves the reminders untouched.
        });
      return;
    }
    if (!shouldPopApprovalPopover(shownIds.current, entriesRef.current)) {
      return;
    }
    const timer = setTimeout(() => {
      const current = entriesRef.current;
      if (current.length === 0) {
        return;
      }
      for (const entry of current) {
        shownIds.current.add(entry.approvalId);
      }
      popped.current = true;
      void getPlatform()
        .then((platform) =>
          platform.showApprovalPopover(current.map(toPopoverEntry)),
        )
        .catch(() => {
          // A rejected invoke leaves the reminders untouched.
        });
    }, APPROVAL_POPOVER_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [manager, pendingKey]);
}
