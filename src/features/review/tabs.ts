import type {
  AttachmentInfo,
  FileSearchEntry,
  ToolCallProgress,
} from "@braid/protocol-ts";

/** Scope that backs a file tree or single-file viewer tab. */
export type FileTabScope = "workspace" | "project";

/** Git working-tree / checkpoint diff tab, unique per workspace. */
export type DiffTab = {
  id: string;
  kind: "diff";
  workspaceId: string;
  title: string;
  focusPath?: string | null;
  checkpointId?: string | null;
  /** Monotonic counter so re-clicking the same diff path re-scrolls to it. */
  focusNonce?: number;
};

/** Read-only workspace or project file tree tab, unique per scope. */
export type FilesTab = {
  id: string;
  kind: "files";
  scope: FileTabScope;
  scopeId: string;
  title: string;
};

/** Single file viewer tab, unique per scope + normalized relative path. */
export type FileTab = {
  id: string;
  kind: "file";
  scope: FileTabScope;
  scopeId: string;
  path: string;
  title: string;
  line?: number | null;
};

/** Child subagent run tab, unique per thread + subagent id. */
export type SubagentTab = {
  id: string;
  kind: "subagent";
  threadId: string;
  subagentId: string;
  title: string;
};

/** Agent Worker conversation tab, unique per thread + worker id. */
export type AgentTeamWorkerTab = {
  id: string;
  kind: "agent_team_worker";
  threadId: string;
  workerId: string;
  title: string;
};

/** Agent Worker isolated worktree diff tab, unique per thread + worker id. */
export type AgentTeamWorkerDiffTab = {
  id: string;
  kind: "agent_team_worker_diff";
  threadId: string;
  workerId: string;
  title: string;
};

/** Backwards-compatible type aliases for v5 worker tabs. */
export type AgentTeamTab = AgentTeamWorkerTab;
export type AgentTeamDiffTab = AgentTeamWorkerDiffTab;

/** Background task detail tab, unique per thread + task id. */
export type BackgroundTaskTab = {
  id: string;
  kind: "background_task";
  threadId: string;
  taskId: string;
  title: string;
};

/** Generic plugin-contributed panel hosted in the right-hand workbench. */
export type PluginPanelTab = {
  id: string;
  kind: "plugin_panel";
  pluginKey: string;
  panelId: string;
  title: string;
};

/** Expanded tool-call inspector tab, unique per thread + tool call id. */
export type ToolTab = {
  id: string;
  kind: "tool";
  threadId: string;
  toolCallId: string;
  title: string;
  tool?: ToolCallProgress;
};

/** Spilled blob output viewer tab, unique per thread + content digest. */
export type BlobTab = {
  id: string;
  kind: "blob";
  threadId: string;
  sha256: string;
  title: string;
  /** Whether `title` is the default placeholder rather than a caller label. */
  defaultTitle?: boolean;
};

/** Dynamic right-hand browser tab, bound to at most one host browser session. */
export type BrowserTab = {
  id: string;
  kind: "browser";
  /** Bound browser session; null while a fresh session is still pending. */
  sessionId?: string | null;
  projectId?: string | null;
  threadId?: string | null;
  title: string;
  /** Safe favicon URL reported by the bound page, when available. */
  faviconUrl?: string | null;
  /** True when the bound session was opened by a browser subagent run. */
  agent?: boolean;
};

function hasControlCharacter(value: string): boolean {
  for (const character of value) {
    const code = character.codePointAt(0) ?? 0;
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) {
      return true;
    }
  }
  return false;
}

/** Maximum accepted length for a browser tab favicon URL. */
export const MAX_BROWSER_TAB_FAVICON_URL_LENGTH = 2048;

/**
 * Validates and bounds a page favicon URL, mirroring the backend
 * `sanitize_favicon_url`: trimmed, non-empty, bounded, control-char free, and
 * either `http(s):` or a small safe `data:image/` payload.
 */
export function normalizeBrowserTabFaviconUrl(
  raw: string | null | undefined,
): string | null {
  if (typeof raw !== "string") {
    return null;
  }
  const trimmed = raw.trim();
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_BROWSER_TAB_FAVICON_URL_LENGTH ||
    hasControlCharacter(trimmed)
  ) {
    return null;
  }
  const lowered = trimmed.toLowerCase();
  if (lowered.startsWith("http://") || lowered.startsWith("https://")) {
    try {
      const parsed = new URL(trimmed);
      return parsed.protocol === "http:" || parsed.protocol === "https:"
        ? trimmed
        : null;
    } catch {
      return null;
    }
  }
  if (lowered.startsWith("data:image/")) {
    const rest = lowered.slice("data:image/".length);
    const comma = rest.indexOf(",");
    if (comma === -1) {
      return null;
    }
    const meta = rest.slice(0, comma);
    const mimeSubtype = (meta.split(";")[0] ?? "").trim();
    if (
      mimeSubtype === "png" ||
      mimeSubtype === "x-icon" ||
      mimeSubtype === "vnd.microsoft.icon" ||
      mimeSubtype === "jpeg" ||
      mimeSubtype === "jpg" ||
      mimeSubtype === "webp" ||
      mimeSubtype === "gif" ||
      mimeSubtype === "avif" ||
      mimeSubtype === "bmp"
    ) {
      return trimmed;
    }
    if (
      mimeSubtype === "svg+xml" &&
      !lowered.includes("<script") &&
      !lowered.includes("javascript:") &&
      !lowered.includes("foreignobject") &&
      !lowered.includes("onload=") &&
      !lowered.includes("onerror=")
    ) {
      return trimmed;
    }
  }
  return null;
}

/** Attachment preview tab, unique per thread + attachment id. */
export type AttachmentTab = {
  id: string;
  kind: "attachment";
  threadId: string;
  attachmentId: string;
  title: string;
  attachment?: AttachmentInfo;
};

/** Every dynamic tab the right-hand workbench panel can host. */
export type WorkbenchTab =
  | DiffTab
  | FilesTab
  | FileTab
  | SubagentTab
  | AgentTeamWorkerTab
  | AgentTeamWorkerDiffTab
  | PluginPanelTab
  | BackgroundTaskTab
  | ToolTab
  | BlobTab
  | AttachmentTab
  | BrowserTab;

export type WorkbenchTabKind = WorkbenchTab["kind"];

/** Picks the workspace file a bare file name refers to, if one matches. */
export function resolveBareFilePath(
  path: string,
  entries: FileSearchEntry[],
): string {
  const exact = entries.find((entry) => entry.path === path);
  if (exact) {
    return exact.path;
  }
  const needle = path.toLowerCase();
  const matches = entries
    .filter((entry) => tabFileBaseName(entry.path).toLowerCase() === needle)
    .map((entry) => entry.path)
    .sort(
      (left, right) =>
        left.split("/").length - right.split("/").length ||
        left.localeCompare(right),
    );
  return matches[0] ?? path;
}

/** Normalizes a file path relative to an optional scope root for tab identity. */
export function normalizeTabFilePath(
  rawPath: string,
  root?: string | null,
): string {
  const trimmed = rawPath.trim().replace(/\\/g, "/");
  if (!trimmed) {
    return "";
  }
  const cleanRoot = root?.trim().replace(/\\/g, "/").replace(/\/+$/, "") ?? "";
  let relative = trimmed;
  if (cleanRoot) {
    if (relative === cleanRoot) {
      relative = "";
    } else if (relative.startsWith(`${cleanRoot}/`)) {
      relative = relative.slice(cleanRoot.length + 1);
    }
  }
  relative = relative.replace(/^\.\//, "");
  return relative;
}

/** Short display label derived from the last segment of a file path. */
export function tabFileBaseName(path: string): string {
  const parts = path.split("/").filter(Boolean);
  return parts.pop() ?? path;
}

export function diffTabId(workspaceId: string): string {
  return `diff:${workspaceId}`;
}

export function filesTabId(scope: FileTabScope, scopeId: string): string {
  return `files:${scope}:${scopeId}`;
}

export function fileTabId(
  scope: FileTabScope,
  scopeId: string,
  normalizedPath: string,
): string {
  return `file:${scope}:${scopeId}:${normalizedPath}`;
}

export function subagentTabId(threadId: string, subagentId: string): string {
  return `subagent:${threadId}:${subagentId}`;
}

export function agentTeamWorkerTabId(
  threadId: string,
  workerId: string,
): string {
  return `agent_team_worker:${threadId}:${workerId}`;
}

export function agentTeamWorkerDiffTabId(
  threadId: string,
  workerId: string,
): string {
  return `agent_team_worker_diff:${threadId}:${workerId}`;
}

export const agentTeamTabId = agentTeamWorkerTabId;
export const agentTeamDiffTabId = agentTeamWorkerDiffTabId;

export function pluginPanelTabId(pluginKey: string, panelId: string): string {
  return `plugin_panel:${pluginKey}:${panelId}`;
}

export function backgroundTaskTabId(threadId: string, taskId: string): string {
  return `background-task:${threadId}:${taskId}`;
}

export function toolTabId(threadId: string, toolCallId: string): string {
  return `tool:${threadId}:${toolCallId}`;
}

export function blobTabId(threadId: string, sha256: string): string {
  return `blob:${threadId}:${sha256}`;
}

export function browserTabId(sessionId: string): string {
  return `browser:${sessionId}`;
}

export function attachmentTabId(
  threadId: string,
  attachmentId: string,
): string {
  return `attachment:${threadId}:${attachmentId}`;
}

/** Per-scope in-memory tab list and active selection. */
export type ScopedTabState = {
  tabs: WorkbenchTab[];
  activeTabId: string | null;
};

export const EMPTY_TAB_STATE: ScopedTabState = {
  tabs: [],
  activeTabId: null,
};

/**
 * Inserts a new dynamic tab or reuses the existing tab with the same unique
 * `id`, updating its focus/payload fields in place and activating it.
 */
export function upsertTab(
  current: ScopedTabState,
  incoming: WorkbenchTab,
): ScopedTabState {
  const existingIndex = current.tabs.findIndex((tab) => tab.id === incoming.id);
  if (existingIndex === -1) {
    return {
      tabs: [...current.tabs, incoming],
      activeTabId: incoming.id,
    };
  }
  const existing = current.tabs[existingIndex];
  const merged = mergeTab(existing, incoming);
  const nextTabs = [...current.tabs];
  nextTabs[existingIndex] = merged;
  return {
    tabs: nextTabs,
    activeTabId: merged.id,
  };
}

function mergeTab(
  existing: WorkbenchTab,
  incoming: WorkbenchTab,
): WorkbenchTab {
  if (existing.kind === "diff" && incoming.kind === "diff") {
    return {
      ...existing,
      ...incoming,
      focusPath:
        incoming.focusPath !== undefined
          ? incoming.focusPath
          : existing.focusPath,
      checkpointId:
        incoming.checkpointId !== undefined
          ? incoming.checkpointId
          : existing.checkpointId,
      focusNonce: (existing.focusNonce ?? 0) + 1,
    };
  }
  if (existing.kind === "file" && incoming.kind === "file") {
    return {
      ...existing,
      ...incoming,
      line: incoming.line !== undefined ? incoming.line : existing.line,
    };
  }
  if (existing.kind === "tool" && incoming.kind === "tool") {
    return {
      ...existing,
      ...incoming,
      tool: incoming.tool ?? existing.tool,
    };
  }
  if (existing.kind === "attachment" && incoming.kind === "attachment") {
    return {
      ...existing,
      ...incoming,
      attachment: incoming.attachment ?? existing.attachment,
    };
  }
  if (existing.kind === "browser" && incoming.kind === "browser") {
    // The browser tab keeps the page title reported by its bound session;
    // re-opening the tab only refreshes its binding fields.
    return {
      ...existing,
      ...incoming,
      sessionId:
        incoming.sessionId !== undefined
          ? incoming.sessionId
          : existing.sessionId,
      agent: incoming.agent !== undefined ? incoming.agent : existing.agent,
      title: existing.title,
      faviconUrl:
        existing.faviconUrl !== undefined
          ? existing.faviconUrl
          : incoming.faviconUrl,
    };
  }
  return { ...existing, ...incoming } as WorkbenchTab;
}

/** Removes one tab and moves focus to its right sibling, else left sibling. */
export function removeTab(
  current: ScopedTabState,
  tabId: string,
): ScopedTabState {
  const index = current.tabs.findIndex((tab) => tab.id === tabId);
  if (index === -1) {
    return current;
  }
  const nextTabs = current.tabs.filter((tab) => tab.id !== tabId);
  if (nextTabs.length === 0) {
    return EMPTY_TAB_STATE;
  }
  if (current.activeTabId !== tabId) {
    return { tabs: nextTabs, activeTabId: current.activeTabId };
  }
  const nextActive = nextTabs[Math.min(index, nextTabs.length - 1)];
  return { tabs: nextTabs, activeTabId: nextActive.id };
}

/** Keeps only the named tab and activates it. */
export function keepOnlyTab(
  current: ScopedTabState,
  tabId: string,
): ScopedTabState {
  const target = current.tabs.find((tab) => tab.id === tabId);
  if (!target) {
    return current;
  }
  return { tabs: [target], activeTabId: target.id };
}

/** Closes every tab to the right of `tabId`, shifting focus if needed. */
export function removeTabsToRight(
  current: ScopedTabState,
  tabId: string,
): ScopedTabState {
  const index = current.tabs.findIndex((tab) => tab.id === tabId);
  if (index === -1) {
    return current;
  }
  const nextTabs = current.tabs.slice(0, index + 1);
  const stillPresent = nextTabs.some((tab) => tab.id === current.activeTabId);
  return {
    tabs: nextTabs,
    activeTabId: stillPresent ? current.activeTabId : tabId,
  };
}

/**
 * Bounds the in-memory scope map, keeping the active/target scope newest while
 * dropping the oldest scopes and oldest tabs within every scope. A surviving
 * scope always keeps an active tab id that exists in its bounded tab list.
 */
export function boundScopedTabs(
  scopes: Record<string, ScopedTabState>,
  keepKey: string,
  maxScopes: number,
  maxTabsPerScope: number,
): Record<string, ScopedTabState> {
  const entries = Object.entries(scopes);
  const keepIndex = entries.findIndex(([key]) => key === keepKey);
  if (keepIndex !== -1 && keepIndex !== entries.length - 1) {
    const [kept] = entries.splice(keepIndex, 1);
    if (kept) {
      entries.push(kept);
    }
  }
  const boundedEntries =
    entries.length > maxScopes
      ? entries.slice(entries.length - maxScopes)
      : entries;
  const bounded: Record<string, ScopedTabState> = {};
  for (const [key, state] of boundedEntries) {
    const tabs =
      state.tabs.length > maxTabsPerScope
        ? state.tabs.slice(state.tabs.length - maxTabsPerScope)
        : state.tabs;
    const activeTabId = tabs.some((tab) => tab.id === state.activeTabId)
      ? state.activeTabId
      : (tabs[tabs.length - 1]?.id ?? null);
    bounded[key] =
      tabs === state.tabs && activeTabId === state.activeTabId
        ? state
        : { tabs, activeTabId };
  }
  return bounded;
}
