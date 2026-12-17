import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  AttachmentInfo,
  FileSearchResponse,
  FsListResponse,
  Project,
  Thread,
  ToolCallProgress,
  Workspace,
} from "@braid/protocol-ts";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  attachmentTabId,
  backgroundTaskTabId,
  blobTabId,
  diffTabId,
  EMPTY_TAB_STATE,
  type FilesSource,
  type FileTabScope,
  filesTabId,
  fileTabId,
  keepOnlyTab,
  normalizeTabFilePath,
  removeTab,
  removeTabsToRight,
  type ScopedTabState,
  subagentTabId,
  tabFileBaseName,
  toolTabId,
  upsertTab,
  type WorkbenchTab,
} from "../features/review";

/**
 * The drawer is sized against the horizontal area left of it (the group minus
 * the sidebar), so a wide sidebar cannot squeeze the "60%" target: these
 * percentages are converted to group percentages by `drawerGroupPercent`.
 */
export const DRAWER_WIDE_REGION_PERCENT = 60;
export const DRAWER_COMPACT_REGION_PERCENT = 30;
export const DRAWER_MIN_REGION_PERCENT = 30;
export const DRAWER_MAX_REGION_PERCENT = 70;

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
    searchWorkspaceFiles?: (
      workspaceId: string,
      query: string,
    ) => Promise<FileSearchResponse>;
    searchProjectFiles?: (
      projectId: string,
      query: string,
    ) => Promise<FileSearchResponse>;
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
  openBackgroundTask: (threadId: string, taskId: string, title: string) => void;
  openToolCall: (tool: ToolCallProgress, title?: string) => void;
  openBlob: (sha256: string, title: string) => void;
  openAttachment: (attachment: AttachmentInfo) => void;
  /** Whether the current scope can host a project-isolated browser tab. */
  canOpenBrowser: boolean;
  /** Whether the browser tab is the active visible drawer tab. */
  browserActive: boolean;
  /** Opens or focuses the project browser tab in the current scope. */
  openBrowser: () => void;
  /** Toolbar shortcut: focuses the browser tab, or closes it when it is the sole tab. */
  toggleBrowserTab: () => void;
  toggleDrawerWidth: () => void;
  closeNarrowDrawer: () => void;
};

/**
 * Owns the dynamic right-hand multi-tab workbench state.
 *
 * Tabs are strictly dynamic (no fixed/pinned surfaces), isolated per thread
 * (or per project while composing a draft), and kept in memory only for the
 * current runtime session so reloading starts clean with the panel hidden.
 */
export function useReviewDrawer(input: {
  client: DrawerClient;
  toolPage: unknown;
  selectedThread: Thread | undefined;
  selectedProjectId: string | null;
  workspace: Workspace | null | undefined;
  knownProjects: Project[];
  /** Converts a percentage of the region right of the sidebar to a group size. */
  drawerSizeForRegion: (regionPercent: number) => string | null;
  drawerPanelRef: {
    current?: { resize: (size: string) => void } | null;
  };
}): ReviewDrawer {
  const {
    client,
    drawerPanelRef,
    drawerSizeForRegion,
    knownProjects,
    selectedProjectId,
    selectedThread,
    toolPage,
    workspace,
  } = input;

  const [tabsByScope, setTabsByScope] = useState<
    Record<string, ScopedTabState>
  >({});
  const [drawerExpanded, setDrawerExpanded] = useState(false);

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
  // The Panel unmounts whenever the drawer is hidden — with the last tab, or
  // while a host tool page covers the workspace — so the transition also
  // restores the toggle's expanded state. Its percentage default is normalized
  // against the other panels when it mounts, so a group-relative resize after
  // the layout settles is what actually puts it at the region's 60%; the ref
  // keeps the latest converter without re-running this on sidebar changes.
  const drawerSizeRef = useRef(drawerSizeForRegion);
  useEffect(() => {
    drawerSizeRef.current = drawerSizeForRegion;
  }, [drawerSizeForRegion]);
  useEffect(() => {
    if (!drawerTargetVisible) {
      return;
    }
    setDrawerExpanded(true);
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
  const workspaceSearch = client.http.searchWorkspaceFiles;
  const projectSearch = client.http.searchProjectFiles;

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
        if (drawerWorkspaceId && workspaceFileRead) {
          return workspaceFileRead(drawerWorkspaceId, target);
        }
        if (projectFileRead && drawerProjectId) {
          return projectFileRead(drawerProjectId, target);
        }
        return Promise.reject(new Error("file read is unavailable"));
      },
      search:
        drawerWorkspaceId && workspaceSearch
          ? (query: string) => workspaceSearch(drawerWorkspaceId, query)
          : projectSearch && drawerProjectId
            ? (query: string) => projectSearch(drawerProjectId, query)
            : undefined,
    };
  }, [
    drawerFilesRoot,
    drawerProjectId,
    drawerWorkspaceId,
    hasRealProject,
    listFs,
    projectFileRead,
    projectSearch,
    workspaceFileRead,
    workspaceSearch,
  ]);

  const canOpenFiles = Boolean(fileScope && fileScopeId && drawerFiles);
  const canOpenDiff = Boolean(
    hasRealProject && selectedThread && workspace?.workspace_id,
  );

  const updateCurrentScope = useCallback(
    (updater: (current: ScopedTabState) => ScopedTabState) => {
      if (!scopeKey) {
        return;
      }
      setTabsByScope((previous) => {
        const current = previous[scopeKey] ?? EMPTY_TAB_STATE;
        const next = updater(current);
        if (next === current) {
          return previous;
        }
        if (next.tabs.length === 0) {
          if (!(scopeKey in previous)) {
            return previous;
          }
          const copy = { ...previous };
          delete copy[scopeKey];
          return copy;
        }
        return { ...previous, [scopeKey]: next };
      });
    },
    [scopeKey],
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
          title: "Review",
          focusPath: normalized,
          checkpointId: checkpointId ?? undefined,
          focusNonce: 1,
        }),
      );
    },
    [canOpenDiff, drawerFilesRoot, updateCurrentScope, workspace],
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
        title: "Files",
      }),
    );
  }, [canOpenFiles, fileScope, fileScopeId, updateCurrentScope]);

  const openFile = useCallback(
    (rawPath: string, line?: number | null) => {
      if (!fileScope || !fileScopeId) {
        return;
      }
      const normalized = normalizeTabFilePath(rawPath, drawerFilesRoot);
      if (!normalized) {
        return;
      }
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: fileTabId(fileScope, fileScopeId, normalized),
          kind: "file",
          scope: fileScope,
          scopeId: fileScopeId,
          path: normalized,
          title: tabFileBaseName(normalized),
          line: line ?? undefined,
        }),
      );
    },
    [drawerFilesRoot, fileScope, fileScopeId, updateCurrentScope],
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
      updateCurrentScope((current) =>
        upsertTab(current, {
          id: blobTabId(selectedThread.thread_id, sha256),
          kind: "blob",
          threadId: selectedThread.thread_id,
          sha256,
          title: title.trim() || "Output",
        }),
      );
    },
    [selectedThread, updateCurrentScope],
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
  const browserProjectName = drawerProjectId
    ? knownProjects.find((project) => project.project_id === drawerProjectId)
        ?.name
    : undefined;

  const openBrowser = useCallback(() => {
    if (!scopeKey) {
      return;
    }
    updateCurrentScope((current) =>
      upsertTab(current, {
        id: `browser:${scopeKey}`,
        kind: "browser",
        projectId: drawerProjectId,
        threadId: selectedThread?.thread_id ?? null,
        title: browserProjectName
          ? `Browser · ${browserProjectName}`
          : "Browser",
      }),
    );
  }, [
    browserProjectName,
    drawerProjectId,
    scopeKey,
    selectedThread?.thread_id,
    updateCurrentScope,
  ]);

  const toggleBrowserTab = useCallback(() => {
    if (!scopeKey) {
      return;
    }
    const targetId = `browser:${scopeKey}`;
    if (tabs.length === 1 && activeTab?.id === targetId) {
      closeTab(targetId);
      return;
    }
    openBrowser();
  }, [activeTab?.id, closeTab, openBrowser, scopeKey, tabs.length]);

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
    openBackgroundTask,
    openToolCall,
    openBlob,
    openAttachment,
    canOpenBrowser,
    browserActive,
    openBrowser,
    toggleBrowserTab,
    toggleDrawerWidth,
    closeNarrowDrawer: closeAllTabs,
  };
}
