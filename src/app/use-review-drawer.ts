import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  AttachmentInfo,
  BrowserSession,
  FileSearchResponse,
  FsListResponse,
  OpenPreviewRequest,
  OpenPreviewResponse,
  PluginSummary,
  Project,
  Thread,
  ToolCallProgress,
  Workspace,
} from "@braid/protocol-ts";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { browserStorage } from "@/lib/storage";
import { getActivePluginPanels } from "../features/plugins";
import {
  agentTeamDiffTabId,
  agentTeamTabId,
  attachmentTabId,
  type BrowserTab,
  backgroundTaskTabId,
  blobTabId,
  boundScopedTabs,
  browserTabId,
  diffTabId,
  EMPTY_TAB_STATE,
  type FilesSource,
  type FileTabScope,
  filesTabId,
  fileTabId,
  keepOnlyTab,
  normalizeBrowserTabFaviconUrl,
  normalizeTabFilePath,
  pluginPanelTabId,
  removeTab,
  removeTabsToRight,
  resolveBareFilePath,
  type ScopedTabState,
  subagentTabId,
  tabFileBaseName,
  toolTabId,
  upsertTab,
  type WorkbenchTab,
} from "../features/review";
import { useI18n } from "../lib/i18n";

/**
 * The drawer is sized against the horizontal area left of it (the group minus
 * the sidebar), so a wide sidebar cannot squeeze the "60%" target: these
 * percentages are converted to group percentages by `drawerGroupPercent`.
 */
export const DRAWER_WIDE_REGION_PERCENT = 60;
export const DRAWER_COMPACT_REGION_PERCENT = 30;
export const DRAWER_MIN_REGION_PERCENT = 30;
export const DRAWER_MAX_REGION_PERCENT = 70;

export const WORKBENCH_TABS_STORAGE_KEY = "braid.workbench-tabs";
export const MAX_WORKBENCH_TAB_SCOPES = 24;
export const MAX_WORKBENCH_TABS_PER_SCOPE = 20;
export const MAX_WORKBENCH_TABS_STORAGE_BYTES = 128 * 1024;
export const MAX_BROWSER_TAB_TITLE_LENGTH = 120;

const MAX_SCOPE_KEY_LENGTH = 512;

const textEncoder =
  typeof TextEncoder === "undefined" ? null : new TextEncoder();

function serializedByteLength(value: string): number {
  return textEncoder ? textEncoder.encode(value).length : value.length;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isValidScopeKey(key: string): boolean {
  return (
    key.length > 0 &&
    key.length <= MAX_SCOPE_KEY_LENGTH &&
    /^(thread|draft):[^:]+:.+$/.test(key)
  );
}

function nonEmptyString(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 ? value : null;
}

function fileScope(value: unknown): FileTabScope | null {
  return value === "workspace" || value === "project" ? value : null;
}

function sanitizeTab(value: unknown): WorkbenchTab | null {
  if (!isRecord(value)) {
    return null;
  }
  const id = nonEmptyString(value.id);
  const title = nonEmptyString(value.title);
  if (!id || !title) {
    return null;
  }
  switch (value.kind) {
    case "diff": {
      const workspaceId = nonEmptyString(value.workspaceId);
      if (!workspaceId) {
        return null;
      }
      return {
        id,
        kind: "diff",
        workspaceId,
        title,
        focusPath:
          typeof value.focusPath === "string" || value.focusPath === null
            ? value.focusPath
            : undefined,
        checkpointId:
          typeof value.checkpointId === "string" || value.checkpointId === null
            ? value.checkpointId
            : undefined,
        focusNonce:
          typeof value.focusNonce === "number" &&
          Number.isFinite(value.focusNonce)
            ? value.focusNonce
            : undefined,
      };
    }
    case "files": {
      const scope = fileScope(value.scope);
      const scopeId = nonEmptyString(value.scopeId);
      if (!scope || !scopeId) {
        return null;
      }
      return { id, kind: "files", scope, scopeId, title };
    }
    case "file": {
      const scope = fileScope(value.scope);
      const scopeId = nonEmptyString(value.scopeId);
      const path = nonEmptyString(value.path);
      if (!scope || !scopeId || !path) {
        return null;
      }
      return {
        id,
        kind: "file",
        scope,
        scopeId,
        path,
        title,
        line:
          typeof value.line === "number" && Number.isFinite(value.line)
            ? value.line
            : value.line === null
              ? null
              : undefined,
      };
    }
    case "subagent": {
      const threadId = nonEmptyString(value.threadId);
      const subagentId = nonEmptyString(value.subagentId);
      if (!threadId || !subagentId) {
        return null;
      }
      return { id, kind: "subagent", threadId, subagentId, title };
    }
    case "agent_team_worker": {
      const threadId = nonEmptyString(value.threadId);
      const workerId = nonEmptyString(value.workerId);
      if (!threadId || !workerId) {
        return null;
      }
      return { id, kind: "agent_team_worker", threadId, workerId, title };
    }
    case "agent_team_worker_diff": {
      const threadId = nonEmptyString(value.threadId);
      const workerId = nonEmptyString(value.workerId);
      if (!threadId || !workerId) {
        return null;
      }
      return { id, kind: "agent_team_worker_diff", threadId, workerId, title };
    }
    case "plugin_panel": {
      const pluginKey = nonEmptyString(value.pluginKey);
      const panelId = nonEmptyString(value.panelId);
      if (!pluginKey || !panelId) {
        return null;
      }
      return { id, kind: "plugin_panel", pluginKey, panelId, title };
    }
    case "background_task": {
      const threadId = nonEmptyString(value.threadId);
      const taskId = nonEmptyString(value.taskId);
      if (!threadId || !taskId) {
        return null;
      }
      return { id, kind: "background_task", threadId, taskId, title };
    }
    case "tool": {
      const threadId = nonEmptyString(value.threadId);
      const toolCallId = nonEmptyString(value.toolCallId);
      if (!threadId || !toolCallId) {
        return null;
      }
      // Tool payloads are re-resolved from the thread history; persisting them
      // would duplicate potentially sensitive command input/output.
      return { id, kind: "tool", threadId, toolCallId, title };
    }
    case "blob": {
      const threadId = nonEmptyString(value.threadId);
      const sha256 = nonEmptyString(value.sha256);
      if (!threadId || !sha256) {
        return null;
      }
      return {
        id,
        kind: "blob",
        threadId,
        sha256,
        title,
        ...(value.defaultTitle === true ? { defaultTitle: true } : {}),
      };
    }
    case "attachment": {
      const threadId = nonEmptyString(value.threadId);
      const attachmentId = nonEmptyString(value.attachmentId);
      if (!threadId || !attachmentId) {
        return null;
      }
      return { id, kind: "attachment", threadId, attachmentId, title };
    }
    case "browser": {
      const normalizedTitle = title
        .trim()
        .slice(0, MAX_BROWSER_TAB_TITLE_LENGTH);
      if (!normalizedTitle) {
        return null;
      }
      const rawSessionId = value.sessionId;
      if (rawSessionId !== null && nonEmptyString(rawSessionId) === null) {
        // Legacy persisted browser tabs without a session binding are dropped.
        return null;
      }
      const sessionId =
        rawSessionId === null ? null : nonEmptyString(rawSessionId);
      const faviconUrl = normalizeBrowserTabFaviconUrl(
        typeof value.faviconUrl === "string" ? value.faviconUrl : null,
      );
      return {
        id,
        kind: "browser",
        sessionId,
        title: normalizedTitle,
        projectId:
          typeof value.projectId === "string" || value.projectId === null
            ? value.projectId
            : undefined,
        threadId:
          typeof value.threadId === "string" || value.threadId === null
            ? value.threadId
            : undefined,
        ...(faviconUrl ? { faviconUrl } : {}),
        ...(value.agent === true ? { agent: true } : {}),
      };
    }
    default:
      return null;
  }
}

function normalizeScopedTabs(
  rawTabs: unknown,
  rawActiveTabId: unknown,
): ScopedTabState | null {
  if (!Array.isArray(rawTabs)) {
    return null;
  }
  const tabs: WorkbenchTab[] = [];
  const seen = new Set<string>();
  for (const entry of rawTabs) {
    const tab = sanitizeTab(entry);
    if (!tab || seen.has(tab.id)) {
      continue;
    }
    seen.add(tab.id);
    tabs.push(tab);
  }
  const bounded =
    tabs.length > MAX_WORKBENCH_TABS_PER_SCOPE
      ? tabs.slice(tabs.length - MAX_WORKBENCH_TABS_PER_SCOPE)
      : tabs;
  if (bounded.length === 0) {
    return null;
  }
  const activeTabId =
    typeof rawActiveTabId === "string" &&
    bounded.some((tab) => tab.id === rawActiveTabId)
      ? rawActiveTabId
      : bounded[bounded.length - 1].id;
  return { tabs: bounded, activeTabId };
}

function readStoredTabs(): Record<string, ScopedTabState> {
  const store = browserStorage();
  if (!store) {
    return {};
  }
  let raw: string | null;
  try {
    raw = store.getItem(WORKBENCH_TABS_STORAGE_KEY);
  } catch {
    return {};
  }
  if (
    !raw ||
    raw.length > MAX_WORKBENCH_TABS_STORAGE_BYTES ||
    serializedByteLength(raw) > MAX_WORKBENCH_TABS_STORAGE_BYTES
  ) {
    return {};
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return {};
  }
  if (!isRecord(parsed)) {
    return {};
  }
  const entries = Object.entries(parsed).filter(([key]) =>
    isValidScopeKey(key),
  );
  const boundedEntries =
    entries.length > MAX_WORKBENCH_TAB_SCOPES
      ? entries.slice(entries.length - MAX_WORKBENCH_TAB_SCOPES)
      : entries;
  const stored: Record<string, ScopedTabState> = {};
  for (const [key, value] of boundedEntries) {
    if (!isRecord(value)) {
      continue;
    }
    const state = normalizeScopedTabs(value.tabs, value.activeTabId);
    if (state) {
      stored[key] = state;
    }
  }
  return stored;
}

function serializeScopedTabs(
  scopes: Record<string, ScopedTabState>,
): string | null {
  const entries: Array<[string, ScopedTabState]> = [];
  for (const [key, state] of Object.entries(scopes)) {
    if (!isValidScopeKey(key)) {
      continue;
    }
    const normalized = normalizeScopedTabs(state.tabs, state.activeTabId);
    if (normalized) {
      entries.push([key, normalized]);
    }
  }
  const boundedEntries =
    entries.length > MAX_WORKBENCH_TAB_SCOPES
      ? entries.slice(entries.length - MAX_WORKBENCH_TAB_SCOPES)
      : entries;
  if (boundedEntries.length === 0) {
    return null;
  }
  let serialized = JSON.stringify(Object.fromEntries(boundedEntries));
  while (serializedByteLength(serialized) > MAX_WORKBENCH_TABS_STORAGE_BYTES) {
    if (boundedEntries.length > 1) {
      boundedEntries.shift();
      serialized = JSON.stringify(Object.fromEntries(boundedEntries));
      continue;
    }
    const [key, state] = boundedEntries[0];
    if (state.tabs.length <= 1) {
      return null;
    }
    const normalized = normalizeScopedTabs(
      state.tabs.slice(1),
      state.activeTabId,
    );
    if (!normalized) {
      return null;
    }
    boundedEntries[0] = [key, normalized];
    serialized = JSON.stringify(Object.fromEntries(boundedEntries));
  }
  return serialized;
}

function persistScopedTabs(scopes: Record<string, ScopedTabState>): void {
  const store = browserStorage();
  if (!store) {
    return;
  }
  const serialized = serializeScopedTabs(scopes);
  try {
    const current = store.getItem(WORKBENCH_TABS_STORAGE_KEY);
    if (serialized === null) {
      if (current !== null) {
        store.removeItem(WORKBENCH_TABS_STORAGE_KEY);
      }
      return;
    }
    if (current === serialized) {
      return;
    }
    store.setItem(WORKBENCH_TABS_STORAGE_KEY, serialized);
  } catch {
    // A full or blocked storage drops persistence without breaking the drawer.
  }
}

/**
 * Converts a percentage of the region right of the sidebar into a percentage
 * of the whole resize group. Returns null when the group or region has no
 * usable extent, so the caller can keep its static fallback.
 */
export function drawerGroupPercent(
  regionPercent: number,
  groupWidth: number,
  sidebarWidth: number,
): number | null {
  if (!Number.isFinite(groupWidth) || groupWidth <= 0) {
    return null;
  }
  const sidebar = Math.min(groupWidth, Math.max(0, sidebarWidth));
  const region = groupWidth - sidebar;
  if (region <= 0) {
    return null;
  }
  const percent = (regionPercent * region) / groupWidth;
  if (!Number.isFinite(percent) || percent <= 0) {
    return null;
  }
  return Math.min(100, percent);
}

type DrawerClient = {
  hostId?: string;
  http: {
    listFs?: (path?: string) => Promise<FsListResponse>;
    getProjectFile?: (projectId: string, path: string) => Promise<Blob>;
    getWorkspaceFile?: (workspaceId: string, path: string) => Promise<Blob>;
    getFsFile?: (path: string) => Promise<Blob>;
    searchWorkspaceFiles?: (
      workspaceId: string,
      query: string,
    ) => Promise<FileSearchResponse>;
    searchProjectFiles?: (
      projectId: string,
      query: string,
    ) => Promise<FileSearchResponse>;
    openFilePreview?: (
      request: OpenPreviewRequest,
    ) => Promise<OpenPreviewResponse>;
  };
};

export type ReviewDrawer = {
  tabs: WorkbenchTab[];
  activeTabId: string | null;
  activeTab: WorkbenchTab | null;
  drawerOpen: boolean;
  drawerExpanded: boolean;
  drawerProjectId: string | null;
  /** True only when not on a host tool page and at least one tab is open. */
  drawerTargetVisible: boolean;
  /** Scope key backing the selected thread or draft; null when no scope can host tabs. */
  scopeKey: string | null;
  /** Persisted tab stacks keyed by owning scope. */
  tabsByScope: Record<string, ScopedTabState>;
  canOpenFiles: boolean;
  canOpenDiff: boolean;
  diffActive: boolean;
  filesActive: boolean;
  drawerFiles: FilesSource | undefined;
  activateTab: (tabId: string) => void;
  closeTab: (tabId: string) => void;
  closeOtherTabs: (tabId: string) => void;
  closeTabsToRight: (tabId: string) => void;
  closeAllTabs: () => void;
  /** Top-bar Review toggle: opens/focuses Diff, or closes if it's the sole active tab. */
  toggleReviewTab: () => void;
  /** Top-bar Files toggle: opens/focuses Files, or closes if it's the sole active tab. */
  toggleFilesTab: () => void;
  openDiff: (path?: string | null, checkpointId?: string | null) => void;
  openFiles: () => void;
  openFile: (path: string, line?: number | null) => void;
  /** Opens or focuses a subagent run tab without replacing the main timeline. */
  openSubagent: (subagentId: string, title?: string) => void;
  /** Opens or focuses an Agent Worker conversation tab (read-only when plugin disabled). */
  openAgentTeamWorker: (
    workerId: string,
    title?: string,
    threadId?: string,
  ) => void;
  /** Opens or focuses an Agent Worker worktree diff tab. */
  openAgentTeamWorkerDiff: (
    workerId: string,
    title?: string,
    threadId?: string,
  ) => void;
  /** Legacy alias for `openAgentTeamWorker`. */
  openAgentTeam: (workerId: string, title?: string, threadId?: string) => void;
  /** Legacy alias for `openAgentTeamWorkerDiff`. */
  openAgentTeamDiff: (
    workerId: string,
    title?: string,
    threadId?: string,
  ) => void;
  /** Opens or focuses a generic plugin-contributed panel tab. */
  openPluginPanel: (pluginKey: string, panelId: string, title?: string) => void;
  openBackgroundTask: (threadId: string, taskId: string, title: string) => void;
  openToolCall: (tool: ToolCallProgress, title?: string) => void;
  openBlob: (sha256: string, title: string) => void;
  openAttachment: (attachment: AttachmentInfo) => void;
  /** Whether the current scope can host a project-isolated browser tab. */
  canOpenBrowser: boolean;
  /** Whether the browser tab is the active visible drawer tab. */
  browserActive: boolean;
  /** Opens or focuses a dynamic browser tab and returns its tab id. */
  openBrowserTab: (input: OpenBrowserTabInput) => string;
  /** Binds a resolved host session to its browser tab, merging duplicates. */
  resolveBrowserSession: (tabId: string, session: BrowserSession) => void;
  /** Updates one browser tab label from its bound page title. */
  setBrowserTabTitle: (tabId: string, title: string) => void;
  /** Updates one browser tab favicon from its bound page; null clears it. */
  setBrowserTabFavicon: (tabId: string, faviconUrl: string | null) => void;
  toggleDrawerWidth: () => void;
  closeNarrowDrawer: () => void;
};

export type OpenBrowserTabInput = {
  tabId?: string;
  sessionId?: string | null;
  projectId?: string | null;
  threadId?: string | null;
  title: string;
  agent?: boolean;
};

/**
 * Owns the dynamic right-hand multi-tab workbench state.
 *
 * Tabs are strictly dynamic (no fixed/pinned surfaces), isolated per thread
 * (or per project while composing a draft), and persisted per scope in
 * localStorage so reloading/restarting restores the selected scope's stack.
 */
export function useReviewDrawer(input: {
  client: DrawerClient;
  toolPage: unknown;
  selectedThread: Thread | undefined;
  selectedProjectId: string | null;
  workspace: Workspace | null | undefined;
  knownProjects: Project[];
  /** Whether the Agent Team plugin is active; historical worker tabs stay read-only. */
  agentTeamPluginActive?: boolean;
  /**
   * Loaded plugin summaries. Once provided, open `plugin_panel` tabs whose
   * plugin/panel is no longer active close immediately; omitted keeps them.
   */
  plugins?: readonly PluginSummary[];
  /** Converts a percentage of the region right of the sidebar to a group size. */
  drawerSizeForRegion: (regionPercent: number) => string | null;
  drawerPanelRef: {
    current?: {
      resize: (size: string) => void;
      collapse?: () => void;
      expand?: () => void;
    } | null;
  };
}): ReviewDrawer {
  const {
    client,
    drawerPanelRef,
    drawerSizeForRegion,
    knownProjects,
    plugins,
    selectedProjectId,
    selectedThread,
    toolPage,
    workspace,
  } = input;
  const { language, t } = useI18n();

  const [tabsByScope, setTabsByScope] = useState<
    Record<string, ScopedTabState>
  >(() => readStoredTabs());
  const [drawerExpanded, setDrawerExpanded] = useState(false);
  const pendingBrowserTabRef = useRef(0);

  useEffect(() => {
    persistScopedTabs(tabsByScope);
  }, [tabsByScope]);

  // Hot-disabling the Agent Team plugin keeps historical Worker tabs open in
  // read-only mode; WorkbenchPanel gates every mutation control instead.

  // Disabling, uninstalling or removing a plugin closes its open generic
  // plugin_panel tabs immediately, mirroring the agent-team cleanup above.
  useEffect(() => {
    if (!plugins) {
      return;
    }
    const activePanels = getActivePluginPanels(plugins);
    setTabsByScope((previous) => {
      let changed = false;
      const next: Record<string, ScopedTabState> = {};
      for (const [key, state] of Object.entries(previous)) {
        const tabs = state.tabs.filter(
          (tab) =>
            tab.kind !== "plugin_panel" ||
            activePanels.some(
              ({ plugin, panel }) =>
                plugin.qualified_key === tab.pluginKey &&
                panel.id === tab.panelId,
            ),
        );
        if (tabs.length === state.tabs.length) {
          next[key] = state;
          continue;
        }
        changed = true;
        if (tabs.length === 0) {
          continue;
        }
        const activeTabId = tabs.some((tab) => tab.id === state.activeTabId)
          ? state.activeTabId
          : (tabs[tabs.length - 1]?.id ?? null);
        next[key] = { tabs, activeTabId };
      }
      return changed ? next : previous;
    });
  }, [plugins]);

  const hostKey = client.hostId ?? "local";
  const drawerProjectId =
    selectedThread?.project_id ?? selectedProjectId ?? null;
  const hasRealProject =
    drawerProjectId !== null && drawerProjectId !== NO_PROJECT_ID;

  // Every thread (including No Project threads) gets its own isolated tab stack
  // so subagents, tools and attachments can open beside the timeline. Drafts
  // without a thread isolate by real project so Files/File tabs stay scoped.
  const scopeKey = selectedThread
    ? `thread:${hostKey}:${selectedThread.thread_id}`
    : hasRealProject && drawerProjectId
      ? `draft:${hostKey}:${drawerProjectId}`
      : null;

  const scopedState = scopeKey
    ? (tabsByScope[scopeKey] ?? EMPTY_TAB_STATE)
    : EMPTY_TAB_STATE;
  const { tabs, activeTabId } = scopedState;
  const activeTab = useMemo(
    () =>
      tabs.find((tab) => tab.id === activeTabId) ??
      (tabs.length > 0 ? tabs[tabs.length - 1] : null),
    [activeTabId, tabs],
  );

  const drawerOpen = tabs.length > 0;
  const drawerTargetVisible = toolPage === null && drawerOpen;

  // Every false→true transition of drawer visibility opens the drawer wide.
  // The Panel collapses while the drawer is hidden (it may stay mounted to
  // keep agent-owned browser surfaces alive), so the transition also restores
  // the toggle's expanded state. Its percentage default is normalized against
  // the other panels, so a group-relative resize after the layout settles is
  // what actually puts it at the region's 60%; the ref keeps the latest
  // converter without re-running this on sidebar changes.
  const drawerSizeRef = useRef(drawerSizeForRegion);
  useEffect(() => {
    drawerSizeRef.current = drawerSizeForRegion;
  }, [drawerSizeForRegion]);
  useEffect(() => {
    if (!drawerTargetVisible) {
      try {
        drawerPanelRef.current?.collapse?.();
      } catch {
        // The panel may not be mounted in narrow or collapsed layouts.
      }
      return;
    }
    setDrawerExpanded(true);
    try {
      drawerPanelRef.current?.expand?.();
    } catch {
      // A host without a settled group layout keeps the panel's default.
    }
    if (typeof window.requestAnimationFrame !== "function") {
      return;
    }
    const frame = window.requestAnimationFrame(() => {
      const target = drawerSizeRef.current(DRAWER_WIDE_REGION_PERCENT);
      if (!target) {
        return;
      }
      try {
        drawerPanelRef.current?.resize(target);
      } catch {
        // A host without a settled group layout keeps the panel's default.
      }
    });
    return () => window.cancelAnimationFrame(frame);
  }, [drawerTargetVisible, drawerPanelRef]);

  const drawerFilesRoot = hasRealProject
    ? workspace?.worktree_path ||
      knownProjects.find((project) => project.project_id === drawerProjectId)
        ?.root_path ||
      ""
    : "";
  const drawerWorkspaceId =
    hasRealProject && workspace?.workspace_id && workspace.worktree_path
      ? workspace.workspace_id
      : "";
  const fileScope: FileTabScope | null = drawerWorkspaceId
    ? "workspace"
    : hasRealProject && drawerProjectId
      ? "project"
      : null;
  const fileScopeId =
    fileScope === "workspace"
      ? drawerWorkspaceId
      : fileScope === "project"
        ? (drawerProjectId ?? "")
        : "";

  const listFs = client.http.listFs;
  const projectFileRead = client.http.getProjectFile;
  const workspaceFileRead = client.http.getWorkspaceFile;
  const fsFileRead = client.http.getFsFile;
  const workspaceSearch = client.http.searchWorkspaceFiles;
  const projectSearch = client.http.searchProjectFiles;
  const openFilePreview = client.http.openFilePreview;

  const drawerFiles = useMemo<FilesSource | undefined>(() => {
    if (!hasRealProject || !drawerFilesRoot || !listFs) {
      return undefined;
    }
    const root = drawerFilesRoot.replace(/\/+$/, "") || drawerFilesRoot;
    const relativePath = (path: string) => normalizeTabFilePath(path, root);
    return {
      root: drawerFilesRoot,
      list: (path?: string) => listFs(path),
      read: (path: string) => {
        const target = relativePath(path);
        const absolute = target.startsWith("/") || /^[A-Za-z]:\//.test(target);
        const insideRoot = target === root || target.startsWith(`${root}/`);
        if (fsFileRead && absolute && !insideRoot) {
          return fsFileRead(target);
        }
        if (drawerWorkspaceId && workspaceFileRead) {
          return workspaceFileRead(drawerWorkspaceId, target);
        }
        if (projectFileRead && drawerProjectId) {
          return projectFileRead(drawerProjectId, target);
        }
        return Promise.reject(new Error(t("file read is unavailable")));
      },
      search:
        drawerWorkspaceId && workspaceSearch
          ? (query: string) => workspaceSearch(drawerWorkspaceId, query)
          : projectSearch && drawerProjectId
            ? (query: string) => projectSearch(drawerProjectId, query)
            : undefined,
      preview: openFilePreview
        ? (path: string) => {
            const target = relativePath(path);
            return openFilePreview(
              drawerWorkspaceId
                ? {
                    workspace_id: drawerWorkspaceId,
                    project_id: null,
                    thread_id: selectedThread?.thread_id ?? null,
                    path: target,
                  }
                : {
                    workspace_id: null,
                    project_id: drawerProjectId,
                    thread_id: selectedThread?.thread_id ?? null,
                    path: target,
                  },
            );
          }
        : undefined,
    };
  }, [
    drawerFilesRoot,
    drawerProjectId,
    drawerWorkspaceId,
    selectedThread?.thread_id,
    fsFileRead,
    hasRealProject,
    listFs,
    openFilePreview,
    projectFileRead,
    projectSearch,
    workspaceFileRead,
    workspaceSearch,
    t,
    language,
  ]);

  const canOpenFiles = Boolean(fileScope && fileScopeId && drawerFiles);
  const canOpenDiff = Boolean(
    hasRealProject && selectedThread && workspace?.workspace_id,
  );

  const updateScopeKey = useCallback(
    (
      targetKey: string | null,
      updater: (current: ScopedTabState) => ScopedTabState,
    ) => {
      if (!targetKey) {
        return;
      }
      setTabsByScope((previous) => {
        const current = previous[targetKey] ?? EMPTY_TAB_STATE;
        const next = updater(current);
        if (next === current) {
          return previous;
        }
        if (next.tabs.length === 0) {
          if (!(targetKey in previous)) {
            return previous;
          }
          const copy = { ...previous };
          delete copy[targetKey];
          return boundScopedTabs(
            copy,
            targetKey,
            MAX_WORKBENCH_TAB_SCOPES,
            MAX_WORKBENCH_TABS_PER_SCOPE,
          );
        }
        return boundScopedTabs(
          { ...previous, [targetKey]: next },
          targetKey,
          MAX_WORKBENCH_TAB_SCOPES,
          MAX_WORKBENCH_TABS_PER_SCOPE,
        );
      });
    },
    [],
  );

  const updateCurrentScope = useCallback(
    (updater: (current: ScopedTabState) => ScopedTabState) => {
      updateScopeKey(scopeKey, updater);
    },
    [scopeKey, updateScopeKey],
  );

  const activateTab = useCallback(
    (tabId: string) => {
      updateCurrentScope((current) =>
        current.tabs.some((tab) => tab.id === tabId)
          ? { ...current, activeTabId: tabId }
          : current,
      );
    },
    [updateCurrentScope],
  );

  const closeTab = useCallback(
    (tabId: string) => {
      updateCurrentScope((current) => removeTab(current, tabId));
    },
    [updateCurrentScope],
  );

  const closeOtherTabs = useCallback(
    (tabId: string) => {
      updateCurrentScope((current) => keepOnlyTab(current, tabId));
    },
    [updateCurrentScope],
  );

  const closeTabsToRight = useCallback(
    (tabId: string) => {
      updateCurrentScope((current) => removeTabsToRight(current, tabId));
    },
    [updateCurrentScope],
  );

  const closeAllTabs = useCallback(() => {
    updateCurrentScope(() => EMPTY_TAB_STATE);
  }, [updateCurrentScope]);

  const openDiff = useCallback(
    (path?: string | null, checkpointId?: string | null) => {
      if (!canOpenDiff || !workspace) {
        return;
      }
      const normalized =
        path && drawerFilesRoot
          ? normalizeTabFilePath(path, drawerFilesRoot)
          : (path ?? null);
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: diffTabId(workspace.workspace_id),
          kind: "diff",
          workspaceId: workspace.workspace_id,
          title: t("Review"),
          focusPath: normalized,
          checkpointId: checkpointId ?? undefined,
          focusNonce: 1,
        }),
      );
    },
    [canOpenDiff, drawerFilesRoot, updateCurrentScope, workspace, t],
  );

  const openFiles = useCallback(() => {
    if (!canOpenFiles || !fileScope || !fileScopeId) {
      return;
    }
    updateCurrentScope((current) =>
      upsertTab(current, {
        id: filesTabId(fileScope, fileScopeId),
        kind: "files",
        scope: fileScope,
        scopeId: fileScopeId,
        title: t("Files"),
      }),
    );
  }, [canOpenFiles, fileScope, fileScopeId, updateCurrentScope, t]);

  const openFile = useCallback(
    (rawPath: string, line?: number | null) => {
      if (!fileScope || !fileScopeId) {
        return;
      }
      const normalized = normalizeTabFilePath(rawPath, drawerFilesRoot);
      if (!normalized) {
        return;
      }
      const openPath = (path: string) =>
        updateCurrentScope((current) =>
          upsertTab(current, {
            id: fileTabId(fileScope, fileScopeId, path),
            kind: "file",
            scope: fileScope,
            scopeId: fileScopeId,
            path,
            title: tabFileBaseName(path),
            line: line ?? undefined,
          }),
        );
      const search = drawerFiles?.search;
      if (normalized.includes("/") || !search) {
        openPath(normalized);
        return;
      }
      void search(normalized)
        .then((response) => {
          const resolved = normalizeTabFilePath(
            resolveBareFilePath(normalized, response.entries),
            drawerFilesRoot,
          );
          openPath(resolved || normalized);
        })
        .catch(() => openPath(normalized));
    },
    [
      drawerFiles?.search,
      drawerFilesRoot,
      fileScope,
      fileScopeId,
      updateCurrentScope,
    ],
  );

  const openSubagent = useCallback(
    (subagentId: string, title?: string) => {
      if (!selectedThread || !subagentId) {
        return;
      }
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: subagentTabId(selectedThread.thread_id, subagentId),
          kind: "subagent",
          threadId: selectedThread.thread_id,
          subagentId,
          title: title?.trim() || subagentId,
        }),
      );
    },
    [selectedThread, updateCurrentScope],
  );

  const updateThreadScope = useCallback(
    (
      threadId: string | undefined,
      updater: (current: ScopedTabState) => ScopedTabState,
    ) => {
      const targetKey = threadId ? `thread:${hostKey}:${threadId}` : scopeKey;
      updateScopeKey(targetKey, updater);
    },
    [hostKey, scopeKey, updateScopeKey],
  );

  const openAgentTeamWorker = useCallback(
    (workerId: string, title?: string, threadId?: string) => {
      const targetThreadId = threadId ?? selectedThread?.thread_id;
      if (!targetThreadId || !workerId) {
        return;
      }
      updateThreadScope(threadId, (current) =>
        upsertTab(current, {
          id: agentTeamTabId(targetThreadId, workerId),
          kind: "agent_team_worker",
          threadId: targetThreadId,
          workerId,
          title: title?.trim() || workerId,
        }),
      );
    },
    [selectedThread, updateThreadScope],
  );

  const openAgentTeamWorkerDiff = useCallback(
    (workerId: string, title?: string, threadId?: string) => {
      const targetThreadId = threadId ?? selectedThread?.thread_id;
      if (!targetThreadId || !workerId) {
        return;
      }
      updateThreadScope(threadId, (current) =>
        upsertTab(current, {
          id: agentTeamDiffTabId(targetThreadId, workerId),
          kind: "agent_team_worker_diff",
          threadId: targetThreadId,
          workerId,
          title: title?.trim() || workerId,
        }),
      );
    },
    [selectedThread, updateThreadScope],
  );

  const openPluginPanel = useCallback(
    (pluginKey: string, panelId: string, title?: string) => {
      if (!pluginKey || !panelId) {
        return;
      }
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: pluginPanelTabId(pluginKey, panelId),
          kind: "plugin_panel",
          pluginKey,
          panelId,
          title: title?.trim() || panelId,
        }),
      );
    },
    [updateCurrentScope],
  );

  const openBackgroundTask = useCallback(
    (threadId: string, taskId: string, title: string) => {
      if (!threadId || !taskId) {
        return;
      }
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: backgroundTaskTabId(threadId, taskId),
          kind: "background_task",
          threadId,
          taskId,
          title: title.trim() || taskId,
        }),
      );
    },
    [updateCurrentScope],
  );

  const openToolCall = useCallback(
    (tool: ToolCallProgress, title?: string) => {
      if (!selectedThread || !tool.tool_call_id) {
        return;
      }
      const label =
        title?.trim() ||
        tool.title?.trim() ||
        tool.name?.trim() ||
        tool.tool_call_id;
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: toolTabId(selectedThread.thread_id, tool.tool_call_id),
          kind: "tool",
          threadId: selectedThread.thread_id,
          toolCallId: tool.tool_call_id,
          title: label,
          tool,
        }),
      );
    },
    [selectedThread, updateCurrentScope],
  );

  const openBlob = useCallback(
    (sha256: string, title: string) => {
      if (!selectedThread || !sha256) {
        return;
      }
      const trimmedTitle = title.trim();
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: blobTabId(selectedThread.thread_id, sha256),
          kind: "blob",
          threadId: selectedThread.thread_id,
          sha256,
          title: trimmedTitle || t("Output"),
          defaultTitle: trimmedTitle.length === 0,
        }),
      );
    },
    [selectedThread, updateCurrentScope, t],
  );

  const openAttachment = useCallback(
    (attachment: AttachmentInfo) => {
      if (!selectedThread || !attachment.attachment_id) {
        return;
      }
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: attachmentTabId(
            selectedThread.thread_id,
            attachment.attachment_id,
          ),
          kind: "attachment",
          threadId: selectedThread.thread_id,
          attachmentId: attachment.attachment_id,
          title: attachment.name || attachment.attachment_id,
          attachment,
        }),
      );
    },
    [selectedThread, updateCurrentScope],
  );

  const canOpenBrowser = Boolean(scopeKey);

  const openBrowserTab = useCallback(
    (input: OpenBrowserTabInput): string => {
      const targetThreadId = input.threadId ?? null;
      const targetProjectId = input.projectId ?? null;
      const targetScopeKey = targetThreadId
        ? `thread:${hostKey}:${targetThreadId}`
        : targetProjectId && targetProjectId !== NO_PROJECT_ID
          ? `draft:${hostKey}:${targetProjectId}`
          : null;
      if (!targetScopeKey) {
        return "";
      }
      const sessionId = input.sessionId ?? null;
      if (sessionId !== null) {
        const existing = (
          tabsByScope[targetScopeKey] ?? EMPTY_TAB_STATE
        ).tabs.find(
          (tab) => tab.kind === "browser" && tab.sessionId === sessionId,
        );
        if (existing) {
          updateScopeKey(targetScopeKey, (current) =>
            current.tabs.some((tab) => tab.id === existing.id) &&
            current.activeTabId !== existing.id
              ? { ...current, activeTabId: existing.id }
              : current,
          );
          return existing.id;
        }
      }
      const targetId =
        input.tabId ??
        (sessionId !== null
          ? browserTabId(sessionId)
          : `browser:pending:${Date.now().toString(36)}-${++pendingBrowserTabRef.current}`);
      const title =
        input.title.trim().slice(0, MAX_BROWSER_TAB_TITLE_LENGTH) || "Browser";
      const tab: BrowserTab = {
        id: targetId,
        kind: "browser",
        sessionId,
        projectId: targetProjectId,
        threadId: targetThreadId,
        title,
        ...(input.agent === true ? { agent: true } : {}),
      };
      updateScopeKey(targetScopeKey, (current) => upsertTab(current, tab));
      return targetId;
    },
    [hostKey, tabsByScope, updateScopeKey],
  );

  // Updates whichever scope owns `tabId`, so async panel callbacks can never
  // rewrite a tab in a different conversation that happens to be on screen.
  const updateTabInOwningScope = useCallback(
    (
      tabId: string,
      updater: (current: ScopedTabState, index: number) => ScopedTabState,
    ) => {
      setTabsByScope((previous) => {
        let changed = false;
        const next: Record<string, ScopedTabState> = {};
        for (const [key, current] of Object.entries(previous)) {
          const index = current.tabs.findIndex((tab) => tab.id === tabId);
          if (index === -1) {
            next[key] = current;
            continue;
          }
          const updated = updater(current, index);
          if (updated === current) {
            next[key] = current;
            continue;
          }
          changed = true;
          if (updated.tabs.length === 0) {
            delete next[key];
          } else {
            next[key] = updated;
          }
        }
        return changed ? next : previous;
      });
    },
    [],
  );

  const resolveBrowserSession = useCallback(
    (tabId: string, session: BrowserSession): void => {
      const sessionId = session.session_id;
      const rawTitle = session.title.trim();
      const normalizedTitle = rawTitle.slice(0, MAX_BROWSER_TAB_TITLE_LENGTH);
      const usableTitle =
        normalizedTitle &&
        normalizedTitle.toLowerCase() !== "about:blank" &&
        normalizedTitle.toLowerCase() !== "new tab"
          ? normalizedTitle
          : null;
      updateTabInOwningScope(tabId, (current, index) => {
        const target = current.tabs[index];
        if (target?.kind !== "browser") {
          return current;
        }
        const duplicate = current.tabs.find(
          (tab) =>
            tab.id !== tabId &&
            tab.kind === "browser" &&
            tab.sessionId === sessionId,
        );
        if (duplicate) {
          return {
            tabs: current.tabs.filter((tab) => tab.id !== tabId),
            activeTabId:
              current.activeTabId === tabId
                ? duplicate.id
                : current.activeTabId,
          };
        }
        const nextTabs = [...current.tabs];
        const normalizedFavicon = normalizeBrowserTabFaviconUrl(
          session.favicon_url ?? null,
        );
        nextTabs[index] = {
          ...target,
          sessionId,
          threadId: session.thread_id ?? target.threadId,
          title: usableTitle ?? target.title,
          ...(normalizedFavicon ? { faviconUrl: normalizedFavicon } : {}),
        };
        return {
          tabs: nextTabs,
          activeTabId:
            current.activeTabId === tabId ? tabId : current.activeTabId,
        };
      });
    },
    [updateTabInOwningScope],
  );

  const setBrowserTabTitle = useCallback(
    (tabId: string, title: string) => {
      const normalized = title.trim().slice(0, MAX_BROWSER_TAB_TITLE_LENGTH);
      if (!normalized) {
        return;
      }
      updateTabInOwningScope(tabId, (current, index) => {
        const tab = current.tabs[index];
        if (tab?.kind !== "browser" || tab.title === normalized) {
          return current;
        }
        const nextTabs = [...current.tabs];
        nextTabs[index] = { ...tab, title: normalized };
        return { ...current, tabs: nextTabs };
      });
    },
    [updateTabInOwningScope],
  );

  const setBrowserTabFavicon = useCallback(
    (tabId: string, faviconUrl: string | null) => {
      const normalized = normalizeBrowserTabFaviconUrl(faviconUrl);
      updateTabInOwningScope(tabId, (current, index) => {
        const tab = current.tabs[index];
        if (tab?.kind !== "browser") {
          return current;
        }
        const currentFavicon = tab.faviconUrl ?? null;
        if (currentFavicon === normalized) {
          return current;
        }
        const next = { ...tab };
        if (normalized) {
          next.faviconUrl = normalized;
        } else {
          delete next.faviconUrl;
        }
        const nextTabs = [...current.tabs];
        nextTabs[index] = next;
        return { ...current, tabs: nextTabs };
      });
    },
    [updateTabInOwningScope],
  );

  const toggleReviewTab = useCallback(() => {
    if (!canOpenDiff || !workspace) {
      return;
    }
    const targetId = diffTabId(workspace.workspace_id);
    if (tabs.length === 1 && activeTab?.id === targetId) {
      closeTab(targetId);
      return;
    }
    openDiff();
  }, [activeTab?.id, canOpenDiff, closeTab, openDiff, tabs.length, workspace]);

  const toggleFilesTab = useCallback(() => {
    if (!canOpenFiles || !fileScope || !fileScopeId) {
      return;
    }
    const targetId = filesTabId(fileScope, fileScopeId);
    if (tabs.length === 1 && activeTab?.id === targetId) {
      closeTab(targetId);
      return;
    }
    openFiles();
  }, [
    activeTab?.id,
    canOpenFiles,
    closeTab,
    fileScope,
    fileScopeId,
    openFiles,
    tabs.length,
  ]);

  const toggleDrawerWidth = useCallback(() => {
    setDrawerExpanded((current) => {
      const next = !current;
      const regionPercent = next
        ? DRAWER_WIDE_REGION_PERCENT
        : DRAWER_COMPACT_REGION_PERCENT;
      drawerPanelRef.current?.resize(
        drawerSizeForRegion(regionPercent) ?? `${regionPercent}%`,
      );
      return next;
    });
  }, [drawerPanelRef, drawerSizeForRegion]);

  const diffActive = drawerTargetVisible && activeTab?.kind === "diff";
  const filesActive = drawerTargetVisible && activeTab?.kind === "files";
  const browserActive = drawerTargetVisible && activeTab?.kind === "browser";

  return {
    tabs,
    activeTabId: activeTab?.id ?? null,
    activeTab,
    drawerOpen,
    drawerExpanded,
    drawerProjectId,
    drawerTargetVisible,
    scopeKey,
    tabsByScope,
    canOpenFiles,
    canOpenDiff,
    diffActive,
    filesActive,
    drawerFiles,
    activateTab,
    closeTab,
    closeOtherTabs,
    closeTabsToRight,
    closeAllTabs,
    toggleReviewTab,
    toggleFilesTab,
    openDiff,
    openFiles,
    openFile,
    openSubagent,
    openAgentTeamWorker,
    openAgentTeamWorkerDiff,
    openAgentTeam: openAgentTeamWorker,
    openAgentTeamDiff: openAgentTeamWorkerDiff,
    openPluginPanel,
    openBackgroundTask,
    openToolCall,
    openBlob,
    openAttachment,
    canOpenBrowser,
    browserActive,
    openBrowserTab,
    resolveBrowserSession,
    setBrowserTabTitle,
    setBrowserTabFavicon,
    toggleDrawerWidth,
    closeNarrowDrawer: closeAllTabs,
  };
}
