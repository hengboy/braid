import type {
  TrayAction,
  TrayHostEntry,
  TrayMenuModel,
  TrayThreadEntry,
} from "./types";

export const MAX_TRAY_HOSTS = 12;
export const MAX_TRAY_THREADS = 8;
export const MAX_TRAY_LABEL_CHARS = 60;

function clampLabel(label: string): string {
  const points = Array.from(label);
  if (points.length <= MAX_TRAY_LABEL_CHARS) {
    return label;
  }
  return `${points.slice(0, MAX_TRAY_LABEL_CHARS - 1).join("")}…`;
}

function stringField(record: Record<string, unknown>, key: string): string {
  const value = record[key];
  return typeof value === "string" ? value : "";
}

function boolField(record: Record<string, unknown>, key: string): boolean {
  return record[key] === true;
}

function numberField(record: Record<string, unknown>, key: string): number {
  const value = record[key];
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.trunc(value)
    : 0;
}

/** Parse a workbench model across the native boundary, ignoring unknown fields. */
export function parseTrayMenuModel(raw: unknown): TrayMenuModel {
  const record =
    raw !== null && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const hosts = Array.isArray(record.hosts)
    ? record.hosts
        .filter(
          (entry): entry is Record<string, unknown> =>
            entry !== null &&
            typeof entry === "object" &&
            !Array.isArray(entry),
        )
        .map((entry) => ({
          hostId: stringField(entry, "hostId"),
          displayName: stringField(entry, "displayName"),
          active: boolField(entry, "active"),
          enabled: boolField(entry, "enabled"),
          pendingApprovals: numberField(entry, "pendingApprovals"),
        }))
    : [];
  const recentThreads = Array.isArray(record.recentThreads)
    ? record.recentThreads
        .filter(
          (entry): entry is Record<string, unknown> =>
            entry !== null &&
            typeof entry === "object" &&
            !Array.isArray(entry),
        )
        .map((entry) => ({
          hostId: stringField(entry, "hostId"),
          projectId: stringField(entry, "projectId"),
          threadId: stringField(entry, "threadId"),
          title: stringField(entry, "title"),
          projectName: stringField(entry, "projectName"),
        }))
    : [];
  return {
    hosts,
    totalPendingApprovals: numberField(record, "totalPendingApprovals"),
    recentThreads,
  };
}

/** Clamp a model to the menu's row and label budgets. */
export function boundedTrayMenuModel(model: TrayMenuModel): TrayMenuModel {
  return {
    totalPendingApprovals: model.totalPendingApprovals,
    hosts: model.hosts.slice(0, MAX_TRAY_HOSTS).map((host) => ({
      hostId: host.hostId,
      displayName: clampLabel(host.displayName),
      active: host.active,
      enabled: host.enabled,
      pendingApprovals: host.pendingApprovals,
    })),
    recentThreads: model.recentThreads
      .slice(0, MAX_TRAY_THREADS)
      .map((thread) => ({
        hostId: thread.hostId,
        projectId: thread.projectId,
        threadId: thread.threadId,
        title: clampLabel(thread.title),
        projectName: clampLabel(thread.projectName),
      })),
  };
}

export type MenuEntry =
  | { kind: "item"; id: string; label: string; enabled: boolean }
  | {
      kind: "check";
      id: string;
      label: string;
      enabled: boolean;
      checked: boolean;
    }
  | { kind: "submenu"; label: string; entries: MenuEntry[] }
  | { kind: "separator" };

export type MenuSpec = {
  header: string;
  entries: MenuEntry[];
};

/** Build the native status menu description for an already-bounded model. */
export function menuSpec(state: TrayMenuModel): MenuSpec {
  const header =
    state.hosts.find((host) => host.active)?.displayName ?? "Braid";
  const hosts: MenuEntry[] = state.hosts.map((host) => ({
    kind: "check",
    id: `host:${host.hostId}`,
    label: host.displayName,
    enabled: host.enabled,
    checked: host.active,
  }));
  hosts.push({ kind: "separator" });
  hosts.push({
    kind: "item",
    id: "hosts:add",
    label: "Add Remote Host…",
    enabled: true,
  });
  const recentThreads: MenuEntry[] =
    state.recentThreads.length === 0
      ? [
          {
            kind: "item",
            id: "recent:none",
            label: "No recent threads",
            enabled: false,
          },
        ]
      : state.recentThreads.map((thread) => ({
          kind: "item",
          id: `thread:${thread.hostId}:${thread.projectId}:${thread.threadId}`,
          label: `${thread.projectName} — ${thread.title}`,
          enabled: true,
        }));
  return {
    header,
    entries: [
      { kind: "item", id: "header", label: header, enabled: false },
      { kind: "item", id: "open", label: "Open Braid", enabled: true },
      { kind: "submenu", label: "Hosts", entries: hosts },
      { kind: "submenu", label: "Recent Threads", entries: recentThreads },
      { kind: "item", id: "settings", label: "Settings…", enabled: true },
      { kind: "item", id: "about", label: "About Braid", enabled: true },
      { kind: "separator" },
      { kind: "item", id: "quit", label: "Quit Braid", enabled: true },
    ],
  };
}

function validIdSegment(segment: string): boolean {
  return /^[A-Za-z0-9_-]+$/.test(segment);
}

/** Resolve a native menu id to an action; unknown or stale ids return null. */
export function actionForMenuId(id: string): TrayAction | null {
  switch (id) {
    case "open":
      return { kind: "open" };
    case "hosts:add":
      return { kind: "add_host" };
    case "settings":
      return { kind: "settings" };
    case "about":
      return { kind: "about" };
    case "quit":
      return { kind: "quit" };
    default:
      break;
  }
  const separator = id.indexOf(":");
  if (separator === -1) {
    return null;
  }
  const prefix = id.slice(0, separator);
  const rest = id.slice(separator + 1);
  if (prefix === "host") {
    return validIdSegment(rest) ? { kind: "host", hostId: rest } : null;
  }
  if (prefix === "thread") {
    const parts = rest.split(":");
    if (parts.length !== 3) {
      return null;
    }
    const [hostId, projectId, threadId] = parts;
    if (
      !validIdSegment(hostId) ||
      !validIdSegment(projectId) ||
      !validIdSegment(threadId)
    ) {
      return null;
    }
    return { kind: "thread", hostId, projectId, threadId };
  }
  return null;
}

/** Forwarded workbench actions reveal the main window before dispatching. */
export function actionRevealsWindow(action: TrayAction): boolean {
  return (
    action.kind === "host" ||
    action.kind === "add_host" ||
    action.kind === "thread" ||
    action.kind === "settings"
  );
}

/** Stable signature of everything the native menu renders. */
export function menuSignature(state: TrayMenuModel): string {
  const bounded = boundedTrayMenuModel(state);
  return JSON.stringify([
    bounded.totalPendingApprovals,
    bounded.hosts.map((host: TrayHostEntry) => [
      host.hostId,
      host.displayName,
      host.active,
      host.enabled,
      host.pendingApprovals,
    ]),
    bounded.recentThreads.map((thread: TrayThreadEntry) => [
      thread.hostId,
      thread.projectId,
      thread.threadId,
      thread.title,
      thread.projectName,
    ]),
  ]);
}

export function aboutText(
  version: string,
  protocol: number,
  displayName: string,
  hostId: string,
): string {
  return `Braid ${version}\nProtocol version ${protocol}\nHost: ${displayName} (${hostId})`;
}

export function trayBadge(count: number | null | undefined): {
  badge: string | null;
  tooltip: string;
} {
  if (typeof count === "number" && Number.isFinite(count) && count > 0) {
    const pending = Math.trunc(count);
    return {
      badge: String(pending),
      tooltip: `${pending} pending approval(s)`,
    };
  }
  return { badge: null, tooltip: "No pending approvals" };
}

export function trayBadgeText(count: number | null | undefined): string | null {
  return trayBadge(count).badge;
}

export function dockBadgeCount(
  count: number | null | undefined,
): number | null {
  if (typeof count === "number" && Number.isFinite(count) && count > 0) {
    return Math.trunc(count);
  }
  return null;
}
