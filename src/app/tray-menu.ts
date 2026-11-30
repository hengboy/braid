import type {
  TrayAction,
  TrayHostEntry,
  TrayMenuModel,
  TrayThreadEntry,
} from "../platform";

/** Maximum host rows a published tray menu carries. */
export const MAX_TRAY_HOSTS = 12;

/** Maximum recent-thread rows a published tray menu carries. */
export const MAX_TRAY_THREADS = 8;

/** Maximum length of one tray label, measured in Unicode code points. */
export const MAX_TRAY_LABEL_CHARS = 60;

/** Workbench action one tray menu entry requests. */
export type TrayIntent =
  | { kind: "open_inbox" }
  | { kind: "open_host_inbox"; hostId: string }
  | { kind: "select_host"; hostId: string }
  | { kind: "add_host" }
  | { kind: "open_thread"; hostId: string; projectId: string; threadId: string }
  | { kind: "open_settings" };

/** Hosts, totals and recent threads the menu is built from. */
export type TrayMenuInput = {
  hosts: readonly TrayHostEntry[];
  totalPendingApprovals: number;
  recentThreads: readonly TrayThreadEntry[];
};

/**
 * Shortens one label to the code-point budget, spending the last position on
 * an ellipsis. Labels already inside the budget are returned unchanged.
 */
function truncateLabel(label: string): string {
  const points = Array.from(label);
  if (points.length <= MAX_TRAY_LABEL_CHARS) {
    return label;
  }
  return `${points.slice(0, MAX_TRAY_LABEL_CHARS - 1).join("")}…`;
}

/** Copies only the declared, credential-free host fields. */
function toHostEntry(entry: TrayHostEntry): TrayHostEntry {
  return {
    hostId: entry.hostId,
    displayName: truncateLabel(entry.displayName),
    active: entry.active,
    enabled: entry.enabled,
    pendingApprovals: entry.pendingApprovals,
  };
}

/** Copies only the declared, credential-free thread fields. */
function toThreadEntry(entry: TrayThreadEntry): TrayThreadEntry {
  return {
    hostId: entry.hostId,
    projectId: entry.projectId,
    threadId: entry.threadId,
    title: truncateLabel(entry.title),
    projectName: truncateLabel(entry.projectName),
  };
}

/**
 * Builds the bounded menu model the shell renders. Hosts and threads keep
 * their input order and are clamped to their limits; the approval total stays
 * the full aggregate rather than the clamped rows' sum.
 */
export function buildTrayMenuModel(input: TrayMenuInput): TrayMenuModel {
  return {
    hosts: input.hosts.slice(0, MAX_TRAY_HOSTS).map(toHostEntry),
    totalPendingApprovals: input.totalPendingApprovals,
    recentThreads: input.recentThreads
      .slice(0, MAX_TRAY_THREADS)
      .map(toThreadEntry),
  };
}

/**
 * Maps one tray action onto the workbench intent that handles it. Native
 * items and any kind this build does not know produce no intent.
 */
export function planTrayAction(action: TrayAction): TrayIntent | null {
  switch (action.kind) {
    case "approvals_open":
      return { kind: "open_inbox" };
    case "approvals_host":
      return { kind: "open_host_inbox", hostId: action.hostId };
    case "host":
      return { kind: "select_host", hostId: action.hostId };
    case "add_host":
      return { kind: "add_host" };
    case "thread":
      return {
        kind: "open_thread",
        hostId: action.hostId,
        projectId: action.projectId,
        threadId: action.threadId,
      };
    case "settings":
      return { kind: "open_settings" };
    default:
      return null;
  }
}

/**
 * Stable string identity of a menu model. Equal models produce equal
 * signatures regardless of object key order, so the shell can skip a rebuild
 * when nothing material changed.
 */
export function trayMenuSignature(model: TrayMenuModel): string {
  return JSON.stringify([
    model.totalPendingApprovals,
    model.hosts.map((host) => [
      host.hostId,
      host.displayName,
      host.active,
      host.enabled,
      host.pendingApprovals,
    ]),
    model.recentThreads.map((thread) => [
      thread.hostId,
      thread.projectId,
      thread.threadId,
      thread.title,
      thread.projectName,
    ]),
  ]);
}
