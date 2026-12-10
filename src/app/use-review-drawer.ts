import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  FileSearchResponse,
  FsListResponse,
  Project,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import { useMemo, useState } from "react";
import type { FilesSource } from "../features/review";

type DrawerClient = {
  store: {
    setPreferences: (value: {
      drawer?: { open?: boolean; tab?: string };
    }) => void;
  };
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
  drawerOpen: boolean;
  drawerTab: string;
  drawerExpanded: boolean;
  focusedDiffPath: string | null;
  focusedPtySession: string | null;
  setFocusedPtySession: (sessionId: string | null) => void;
  drawerProjectId: string | null;
  drawerTargetVisible: boolean;
  drawerFiles: FilesSource | undefined;
  toggleDrawer: () => void;
  changeDrawerTab: (tab: string) => void;
  openDiff: (path: string) => void;
  openTerminalSession: (sessionId: string) => void;
  toggleDrawerWidth: () => void;
  openSurface: (tab: string) => void;
  closeNarrowDrawer: () => void;
};

/**
 * Owns the review drawer: the stored open flag and tab, the widened width, the
 * file or terminal the drawer was asked to focus, and the confined file surface
 * it browses. The drawer is the only consumer, so its transient focus state
 * never has to live beside the thread selection.
 */
export function useReviewDrawer(input: {
  client: DrawerClient;
  preferences: { drawer?: { open?: boolean; tab?: string } };
  toolPage: unknown;
  selectedThread: Thread | undefined;
  selectedProjectId: string | null;
  workspace: Workspace | null | undefined;
  knownProjects: Project[];
  defaultDrawerPercent: number;
  expandedDrawerPercent: number;
  drawerPanelRef: {
    current?: { resize: (size: string) => void } | null;
  };
}): ReviewDrawer {
  const {
    client,
    defaultDrawerPercent,
    drawerPanelRef,
    expandedDrawerPercent,
    knownProjects,
    preferences,
    selectedProjectId,
    selectedThread,
    toolPage,
    workspace,
  } = input;
  const drawerOpen = preferences.drawer?.open ?? false;
  const drawerTab = preferences.drawer?.tab ?? "diff";
  const [drawerExpanded, setDrawerExpanded] = useState(false);
  /** Changed file a tool row asked the review drawer to reveal. */
  const [focusedDiffPath, setFocusedDiffPath] = useState<string | null>(null);
  /** Retained setup PTY a timeline row asked the Terminal tab to attach. */
  const [focusedPtySession, setFocusedPtySession] = useState<string | null>(
    null,
  );

  const toggleDrawer = () => {
    if (drawerOpen) {
      setFocusedDiffPath(null);
      setFocusedPtySession(null);
    }
    client.store.setPreferences({
      drawer: { open: !drawerOpen, tab: drawerTab },
    });
  };

  const changeDrawerTab = (tab: string) => {
    if (tab !== "diff") {
      setFocusedDiffPath(null);
    }
    client.store.setPreferences({ drawer: { tab } });
  };

  /** Opens the drawer on the Diff tab with one changed file in focus. */
  const openDiff = (path: string) => {
    setFocusedDiffPath(path);
    client.store.setPreferences({ drawer: { open: true, tab: "diff" } });
  };

  /**
   * Opens the drawer's Terminal tab on a retained session a timeline row named,
   * so a worktree setup PTY reuses the drawer's single terminal surface.
   */
  const openTerminalSession = (sessionId: string) => {
    setFocusedPtySession(sessionId);
    client.store.setPreferences({ drawer: { open: true, tab: "terminal" } });
  };

  /** Widens or restores the review panel from its header control. */
  const toggleDrawerWidth = () => {
    const next = !drawerExpanded;
    setDrawerExpanded(next);
    drawerPanelRef.current?.resize(
      `${next ? expandedDrawerPercent : defaultDrawerPercent}%`,
    );
  };

  /** Opens one workbench surface through the stored drawer preference. */
  const openSurface = (tab: string) => {
    changeDrawerTab(tab);
    client.store.setPreferences({ drawer: { open: true } });
  };

  const closeNarrowDrawer = () => {
    client.store.setPreferences({ drawer: { open: false, tab: drawerTab } });
  };

  // The panel follows the selected thread when there is one and otherwise the
  // selected project, so a draft can browse the project root before a thread
  // exists. The hidden No Project space and a tool page keep it closed.
  const drawerProjectId =
    selectedThread?.project_id ?? selectedProjectId ?? null;
  const drawerTargetVisible =
    toolPage === null &&
    drawerOpen &&
    drawerProjectId !== null &&
    drawerProjectId !== NO_PROJECT_ID;
  const drawerFilesRoot =
    workspace?.worktree_path ||
    knownProjects.find((project) => project.project_id === drawerProjectId)
      ?.root_path ||
    "";
  const listFs = client.http.listFs;
  const projectFileRead = client.http.getProjectFile;
  const workspaceFileRead = client.http.getWorkspaceFile;
  const workspaceSearch = client.http.searchWorkspaceFiles;
  const projectSearch = client.http.searchProjectFiles;
  const drawerWorkspaceId =
    workspace?.workspace_id && workspace.worktree_path
      ? workspace.workspace_id
      : "";
  const drawerFiles = useMemo(() => {
    if (!drawerTargetVisible || !drawerFilesRoot || !listFs) {
      return undefined;
    }
    const root = drawerFilesRoot.replace(/\/+$/, "") || drawerFilesRoot;
    const relativePath = (path: string) => {
      if (path === root) {
        return "";
      }
      return path.startsWith(`${root}/`) ? path.slice(root.length + 1) : path;
    };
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
    drawerTargetVisible,
    drawerWorkspaceId,
    listFs,
    projectFileRead,
    projectSearch,
    workspaceFileRead,
    workspaceSearch,
  ]);

  return {
    drawerOpen,
    drawerTab,
    drawerExpanded,
    focusedDiffPath,
    focusedPtySession,
    setFocusedPtySession,
    drawerProjectId,
    drawerTargetVisible,
    drawerFiles,
    toggleDrawer,
    changeDrawerTab,
    openDiff,
    openTerminalSession,
    toggleDrawerWidth,
    openSurface,
    closeNarrowDrawer,
  };
}
