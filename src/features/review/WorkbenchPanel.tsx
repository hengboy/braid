import type { BrowserClient } from "@braid/client-runtime";
import type {
  AgentTeamPolicy,
  AgentTeamWorkerHotSnapshot,
  AgentTeamWorkerStatus,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  Approval,
  AttachmentInfo,
  BackgroundTaskSummary,
  BrowserSession,
  CheckpointRecord,
  CommitMessageResponse,
  PluginUiNavigation,
  SubagentStatus,
  ToolCallProgress,
  Workspace,
} from "@braid/protocol-ts";
import {
  Blocks,
  Bot,
  FileDiff,
  FileText,
  FolderTree,
  Globe,
  Maximize2,
  Minimize2,
  Paperclip,
  Wrench,
  X,
} from "lucide-react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { BackgroundTaskStatusIcon } from "@/components/agentic/background-task-status-icon";
import { StatusIcon } from "@/components/agentic/status-icon";
import { subagentStatusMeta } from "@/components/agentic/subagent-row";
import { Button } from "@/components/ui/button";
import { ContextMenu, ContextMenuItem } from "@/components/ui/context-menu";
import { describeError, failureOf } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type BrowserOpenUrlRequest,
  BrowserPanel,
  SiteFavicon,
} from "../browser";
import { type PluginPanelClient, PluginPanelView } from "../plugins";
import { AgentTeamDiffPanel, AgentTeamWorkerPanel } from "../thread";
import { BackgroundTaskPane } from "./BackgroundTaskPane";
import {
  DiffViewer,
  type DiffViewSettings,
  type ReviewClient,
} from "./DiffViewer";
import { FilesPanel, type FilesSource } from "./FilesPanel";
import { FileViewerPane } from "./FileViewerPane";
import { FileKindIcon, fileKind } from "./fileIcons";
import { BlobViewerPane, ToolCallPane } from "./ToolCallPane";
import type { SubagentTab, WorkbenchTab } from "./tabs";
import { WorkbenchTabMenu } from "./WorkbenchTabMenu";

export type AgentTeamWorkerTabMeta = {
  title?: string;
  provider?: string;
  status?: AgentTeamWorkerStatus;
  hasPendingApproval?: boolean;
};

/** Legacy alias kept for existing workbench tab metadata callers. */
export type AgentTeamTabMeta = AgentTeamWorkerTabMeta;

export type SubagentTabMeta = {
  title?: string;
  provider?: string;
  status?: SubagentStatus;
  hasPendingApproval?: boolean;
};

export type WorkbenchPanelProps = {
  open: boolean;
  tabs: WorkbenchTab[];
  activeTabId: string | null;
  client: ReviewClient;
  projectId?: string;
  threadId?: string;
  workspace?: Workspace;
  checkpointId?: string | null;
  /** Whether this thread solely owns an active isolated worktree. */
  workspaceExclusive?: boolean;
  /** Thread checkpoints, newest last, shared by the diff viewer. */
  checkpoints?: CheckpointRecord[];
  /** Activates one open dynamic tab. */
  onActivateTab?: (tabId: string) => void;
  /** Closes one open dynamic tab. */
  onCloseTab?: (tabId: string) => void;
  /** Closes every open tab except `tabId`. */
  onCloseOtherTabs?: (tabId: string) => void;
  /** Closes every open tab after `tabId`. */
  onCloseTabsToRight?: (tabId: string) => void;
  /** Closes every open tab and hides the panel. */
  onCloseAllTabs?: () => void;
  /** Opens or focuses the Diff tab (also triggered by `D` while open). */
  onOpenDiff?: (path?: string | null) => void;
  /** Opens or focuses the Files tab (also triggered by `F` while open). */
  onOpenFiles?: () => void;
  /** Opens or focuses the browser tab from the workbench tab menu. */
  onOpenBrowser?: () => void;
  /** Whether this scope offers the browser tab. */
  canOpenBrowser?: boolean;
  /** Whether this scope offers the Files tab. */
  canOpenFiles?: boolean;
  /** Whether this scope offers the Review (Diff) tab. */
  canOpenDiff?: boolean;
  /** Opens or focuses a single-file viewer tab. */
  onOpenFile?: (path: string) => void;
  /** Opens one preview URL in the built-in browser, returning whether it did. */
  onOpenBrowserUrl?: (url: string) => boolean;
  /** Opens or focuses a spilled blob output tab. */
  onOpenBlob?: (sha256: string, title: string) => void;
  /** Whether the panel currently occupies the widened desktop width. */
  expanded?: boolean;
  /** Toggles the widened desktop width; the panel tracks it when omitted. */
  onToggleExpand?: () => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /**
   * Generates a commit message from the working-tree diff. Resolving `null`
   * means the diff is empty, which the panel reports instead of an error.
   */
  onGenerateCommitMessage?: (
    workspaceId: string,
    threadId: string,
  ) => Promise<CommitMessageResponse | null>;
  /** Read-only file source powering the Files tree and single-file viewer tabs. */
  files?: FilesSource;
  /** Reads a spilled output blob by digest for tool and blob tabs. */
  getBlob?: (sha256: string) => Promise<Blob>;
  /** Reads an uploaded attachment by id for attachment tabs. */
  getAttachmentBlob?: (attachmentId: string) => Promise<Blob>;
  /** Resolves the latest tool progress for an open tool tab. */
  resolveTool?: (toolCallId: string) => ToolCallProgress | undefined;
  /** Resolves the latest attachment record for an open attachment tab. */
  resolveAttachment?: (attachmentId: string) => AttachmentInfo | undefined;
  /** Resolves live subagent header metadata (title, provider, status) for tab pills. */
  resolveSubagentMeta?: (subagentId: string) => SubagentTabMeta | undefined;
  /** Resolves live Agent Worker header metadata for tab pills. */
  resolveAgentTeamWorkerMeta?: (
    workerId: string,
  ) => AgentTeamWorkerTabMeta | undefined;
  /** Legacy alias for `resolveAgentTeamWorkerMeta`. */
  resolveAgentTeamMeta?: (
    workerId: string,
  ) => AgentTeamWorkerTabMeta | undefined;
  /** Agent Workers available to the open conversation tabs. */
  agentTeamWorkers?: AgentTeamWorkerSummary[];
  /** Structured conversation turns keyed by worker id. */
  agentTeamWorkerTurns?: Record<string, AgentTeamWorkerTurn[]>;
  /** Live merged hot snapshots keyed by worker id. */
  agentTeamWorkerHotSnapshots?: Record<string, AgentTeamWorkerHotSnapshot>;
  /** Thread approvals, including worker child approvals. */
  agentTeamApprovals?: Approval[];
  /** Agent Team policy of the thread whose worker is open. */
  agentTeamPolicy?: AgentTeamPolicy | null;
  /** Whether the Agent Team plugin is active; false renders worker tabs read-only. */
  agentTeamPluginActive?: boolean;
  /** Client used to render generic plugin-contributed panels. */
  pluginPanelClient?: PluginPanelClient | null;
  /** Host plugin revision; a change refreshes open plugin panels in place. */
  pluginRevision?: number;
  /** Dispatches a controlled navigation intent returned by a plugin panel. */
  onPluginNavigation?: (
    pluginKey: string,
    navigation: PluginUiNavigation,
    context: { projectId: string | null; threadId: string | null },
  ) => void;
  /** Reads one Agent Worker's structured turns and live hot snapshot. */
  onLoadAgentTeamWorkerTurns?: (
    threadId: string,
    workerId: string,
  ) => Promise<unknown>;
  /** Legacy alias for `onLoadAgentTeamWorkerTurns`. */
  onLoadAgentTeamHistory?: (
    threadId: string,
    workerId: string,
  ) => Promise<unknown>;
  /** Opens one Agent Worker worktree diff tab. */
  onOpenAgentTeamDiff?: (
    threadId: string,
    workerId: string,
    title?: string,
  ) => void;
  /** Opens a tool call inspector in a dedicated right-pane tab. */
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  /** Resolves the latest background task projection for a tab. */
  resolveBackgroundTask?: (taskId: string) => BackgroundTaskSummary | undefined;
  /** Renders the active subagent tab body (supplied by the app shell to avoid cross-feature imports). */
  renderSubagent?: (tab: SubagentTab) => ReactNode;
  /** Optional browser REST/WS client built by the app shell with the host token. */
  browserClient?: BrowserClient | null;
  /** Whether local desktop Electron webviews host browser pages for this host. */
  nativeBrowserSurface?: boolean;
  /** Display name of the project whose isolated Browser Space opens in a tab. */
  browserProjectName?: string;
  /** Pending requests to open one URL, keyed by browser tab id. */
  openUrlRequests?: Readonly<Record<string, BrowserOpenUrlRequest>>;
  /** Called once when a browser panel has consumed its link-open request. */
  onOpenUrlHandled?: (requestId: number, tabId?: string) => void;
  /** Reports one browser tab's page title for its workbench tab label. */
  onBrowserTitleChange?: (tabId: string, title: string) => void;
  /** Reports one browser tab's page favicon; null clears the stale icon. */
  onBrowserFaviconChange?: (tabId: string, faviconUrl: string | null) => void;
  /** Binds a browser tab to the session it resolved after booting. */
  onBrowserSessionResolved?: (tabId: string, session: BrowserSession) => void;
  /** Opens or focuses the workbench tab bound to one browser session. */
  onOpenBrowserSession?: (sessionId: string) => void;
  /** Browser sessions whose tab pill should show a compact attention dot. */
  browserAttentionSessionIds?: ReadonlySet<string>;
};

function commitMessageFailure(error: unknown, t: Translate): string {
  return error instanceof Error && error.message
    ? error.message
    : t("Could not generate a commit message.");
}

/** Whether a stored diff view preference applies. */
export function readDiffView(client: ReviewClient): DiffViewSettings {
  const stored = client.store?.getState().preferences.diff?.view;
  return stored === "split" ? "split" : "unified";
}

function tabTooltip(tab: WorkbenchTab, resolvedTitle: string): string {
  if (tab.kind === "file") {
    return tab.path;
  }
  return resolvedTitle;
}

function TabLeadingIcon({
  tab,
  subagentMeta,
  agentTeamMeta,
  backgroundTask,
}: {
  tab: WorkbenchTab;
  subagentMeta?: SubagentTabMeta;
  agentTeamMeta?: AgentTeamTabMeta;
  backgroundTask?: BackgroundTaskSummary;
}) {
  switch (tab.kind) {
    case "diff":
      return (
        <FileDiff
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "files":
      return (
        <FolderTree
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "file":
      return (
        <FileKindIcon
          kind={fileKind(tab.title)}
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "subagent":
      return subagentMeta?.provider ? (
        <AgentLogo
          providerId={subagentMeta.provider}
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      ) : (
        <Bot
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "agent_team_worker":
      return agentTeamMeta?.provider ? (
        <AgentLogo
          providerId={agentTeamMeta.provider}
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      ) : (
        <Bot
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "agent_team_worker_diff":
      return (
        <FileDiff
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "plugin_panel":
      return (
        <Blocks
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "background_task":
      return (
        <BackgroundTaskStatusIcon
          status={backgroundTask?.status ?? "unknown"}
          size="sm"
        />
      );
    case "tool":
      return (
        <Wrench
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "blob":
      return (
        <FileText
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "attachment":
      return (
        <Paperclip
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
      );
    case "browser":
      return (
        <SiteFavicon
          url={tab.faviconUrl}
          className="size-5 rounded-md"
          testId="browser-tab-favicon"
          fallback={
            <span
              aria-hidden="true"
              data-testid="browser-tab-favicon-fallback"
              className="inline-flex size-5 shrink-0 items-center justify-center rounded-md bg-gradient-to-br from-accent/85 to-accent/55 text-accent-foreground"
            >
              <Globe aria-hidden="true" className="size-2.5" />
            </span>
          }
        />
      );
  }
}

/**
 * Dynamic right-hand multi-tab workbench panel.
 *
 * No surface is fixed or pinned: the panel renders only while at least one tab
 * is open, lets the reader switch, middle-click or context-menu close any tab,
 * and disappears automatically once the last tab closes.
 */
export function WorkbenchPanel({
  open,
  tabs,
  activeTabId,
  client,
  projectId,
  threadId,
  workspace,
  checkpointId = null,
  workspaceExclusive = true,
  checkpoints = [],
  onActivateTab,
  onCloseTab,
  onCloseOtherTabs,
  onCloseTabsToRight,
  onCloseAllTabs,
  onOpenDiff,
  onOpenFiles,
  onOpenBrowser,
  canOpenBrowser,
  canOpenFiles,
  canOpenDiff,
  onOpenFile,
  onOpenBrowserUrl,
  onOpenBlob,
  expanded,
  onToggleExpand,
  onCommand,
  onGenerateCommitMessage,
  files,
  getBlob,
  getAttachmentBlob,
  resolveTool,
  resolveAttachment,
  resolveSubagentMeta,
  resolveAgentTeamWorkerMeta,
  resolveAgentTeamMeta,
  agentTeamWorkers = [],
  agentTeamWorkerTurns = {},
  agentTeamWorkerHotSnapshots = {},
  agentTeamApprovals = [],
  agentTeamPolicy = null,
  agentTeamPluginActive = true,
  pluginPanelClient = null,
  pluginRevision,
  onPluginNavigation,
  onLoadAgentTeamWorkerTurns,
  onLoadAgentTeamHistory,
  onOpenAgentTeamDiff,
  onOpenToolCall,
  resolveBackgroundTask,
  renderSubagent,
  browserClient,
  nativeBrowserSurface = false,
  browserProjectName,
  openUrlRequests,
  onOpenUrlHandled,
  onBrowserTitleChange,
  onBrowserFaviconChange,
  onBrowserSessionResolved,
  onOpenBrowserSession,
  browserAttentionSessionIds,
}: WorkbenchPanelProps) {
  const t = useT();
  const [view, setView] = useState<DiffViewSettings>(() =>
    readDiffView(client),
  );
  const [localExpanded, setLocalExpanded] = useState(false);
  const widthExpanded = expanded ?? localExpanded;
  const toggleWidth = () => {
    if (expanded === undefined) {
      setLocalExpanded((current) => !current);
    }
    onToggleExpand?.();
  };

  const [tabMenu, setTabMenu] = useState<{
    tabId: string;
    x: number;
    y: number;
  } | null>(null);
  const tabRefs = useRef<Record<string, HTMLDivElement | null>>({});

  const threadScope =
    threadId && workspace ? `${threadId}|${workspace.workspace_id}` : "";
  const [banner, setBanner] = useState<{
    scope: string;
    message: string | null;
  }>({ scope: threadScope, message: null });
  const bannerMessage = banner.scope === threadScope ? banner.message : null;
  const reportError = useCallback(
    (message: string) => setBanner({ scope: threadScope, message }),
    [threadScope],
  );

  const [commitDraft, setCommitDraft] = useState<{
    scope: string;
    value: string;
  }>({ scope: threadScope, value: "" });
  const commitInput =
    commitDraft.scope === threadScope ? commitDraft.value : "";
  const [commitNotice, setCommitNotice] = useState<{
    scope: string;
    status: "idle" | "empty" | "error";
    message: string;
  }>({ scope: threadScope, status: "idle", message: "" });
  const commitState =
    commitNotice.scope === threadScope
      ? commitNotice
      : { scope: threadScope, status: "idle" as const, message: "" };
  const [commitPending, setCommitPending] = useState<{
    scope: string;
    action: "commit" | "push" | null;
  }>({ scope: threadScope, action: null });
  const [commitGenerating, setCommitGenerating] = useState<string | null>(null);
  const commitEditedRef = useRef<string | null>(null);
  const autoCommitScopeRef = useRef<string | null>(null);
  const activeCommitScopeRef = useRef(threadScope);
  const commitGenerationRef = useRef<{
    scope: string;
    promise: Promise<CommitMessageResponse | null>;
  } | null>(null);
  const pendingAction =
    commitPending.scope === threadScope ? commitPending.action : null;
  const pendingCommit = pendingAction !== null;
  const workspaceActive =
    workspace !== undefined &&
    workspace.status === "active" &&
    (workspace.kind === "worktree" || workspace.kind === "main");
  const commitDisabled =
    !onCommand || !workspaceActive || pendingCommit || !threadId || !workspace;

  const activeTab =
    tabs.find((tab) => tab.id === activeTabId) ??
    (tabs.length > 0 ? tabs[tabs.length - 1] : null);

  // Keep the newly activated tab scrolled into view inside the horizontal strip.
  useEffect(() => {
    if (!activeTab) {
      return;
    }
    const element = tabRefs.current[activeTab.id];
    if (element && typeof element.scrollIntoView === "function") {
      element.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  }, [activeTab]);

  const changeView = (next: DiffViewSettings) => {
    setView(next);
    client.store?.setPreferences({ diff: { view: next } });
  };

  const requestCommitMessage = (
    scope: string,
    workspaceId: string,
    targetThreadId: string,
  ): Promise<CommitMessageResponse | null> => {
    const existing = commitGenerationRef.current;
    if (existing && existing.scope === scope) {
      return existing.promise;
    }
    if (!onGenerateCommitMessage) {
      return Promise.resolve(null);
    }
    const entry: {
      scope: string;
      promise: Promise<CommitMessageResponse | null>;
    } = { scope, promise: Promise.resolve(null) };
    entry.promise = Promise.resolve()
      .then(() => onGenerateCommitMessage(workspaceId, targetThreadId))
      .finally(() => {
        if (commitGenerationRef.current === entry) {
          commitGenerationRef.current = null;
        }
      });
    commitGenerationRef.current = entry;
    return entry.promise;
  };

  useEffect(() => {
    activeCommitScopeRef.current = threadScope;
  }, [threadScope]);

  const reviewActive =
    open &&
    activeTab?.kind === "diff" &&
    workspaceActive &&
    Boolean(threadId && workspace && onGenerateCommitMessage);

  useEffect(() => {
    if (!reviewActive) {
      autoCommitScopeRef.current = null;
      return;
    }
    if (!workspace || !threadId || !onGenerateCommitMessage) {
      return;
    }
    const scope = threadScope;
    if (autoCommitScopeRef.current === scope) {
      return;
    }
    if (commitDraft.scope === scope && commitDraft.value.trim().length > 0) {
      return;
    }
    autoCommitScopeRef.current = scope;
    commitEditedRef.current = null;
    const workspaceId = workspace.workspace_id;
    setCommitNotice({ scope, status: "idle", message: "" });
    setCommitGenerating(scope);
    void (async () => {
      try {
        const generated = await requestCommitMessage(
          scope,
          workspaceId,
          threadId,
        );
        if (
          activeCommitScopeRef.current !== scope ||
          commitEditedRef.current === scope
        ) {
          return;
        }
        if (!generated) {
          setCommitNotice({ scope, status: "empty", message: "" });
          return;
        }
        const message = generated.message.trim();
        if (!message) {
          setCommitNotice({
            scope,
            status: "error",
            message: t("Could not generate a commit message."),
          });
          return;
        }
        setCommitDraft((current) =>
          current.scope === scope && current.value.trim().length > 0
            ? current
            : { scope, value: message },
        );
      } catch (error) {
        if (
          activeCommitScopeRef.current !== scope ||
          commitEditedRef.current === scope
        ) {
          return;
        }
        setCommitNotice({
          scope,
          status: "error",
          message: commitMessageFailure(error, t),
        });
      } finally {
        setCommitGenerating((current) => (current === scope ? null : current));
      }
    })();
  }, [
    commitDraft,
    onGenerateCommitMessage,
    reviewActive,
    t,
    threadId,
    threadScope,
    workspace,
  ]);

  const commitChanges = async () => {
    if (
      !onCommand ||
      !threadId ||
      !workspace ||
      !workspaceActive ||
      pendingCommit
    ) {
      return;
    }
    const scope = threadScope;
    setCommitNotice({ scope, status: "idle", message: "" });
    setCommitPending({ scope, action: "commit" });
    let message = commitInput.trim();
    try {
      if (!message) {
        if (!onGenerateCommitMessage) {
          setCommitNotice({
            scope,
            status: "error",
            message: t("Enter a commit message."),
          });
          return;
        }
        try {
          const generated = await requestCommitMessage(
            scope,
            workspace.workspace_id,
            threadId,
          );
          if (!generated) {
            setCommitNotice({ scope, status: "empty", message: "" });
            return;
          }
          message = generated.message.trim();
          if (!message) {
            setCommitNotice({
              scope,
              status: "error",
              message: t("Could not generate a commit message."),
            });
            return;
          }
          setCommitDraft({ scope, value: message });
        } catch (error) {
          setCommitNotice({
            scope,
            status: "error",
            message: commitMessageFailure(error, t),
          });
          return;
        }
      }
      const result = await onCommand({
        method: "workspace_commit",
        project_id: projectId ?? "",
        workspace_id: workspace.workspace_id,
        message,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setCommitNotice({ scope, status: "error", message: failure });
      }
    } catch (error) {
      setCommitNotice({
        scope,
        status: "error",
        message: describeError(error),
      });
    } finally {
      setCommitPending((current) =>
        current.scope === scope && current.action === "commit"
          ? { scope, action: null }
          : current,
      );
    }
  };

  const pushChanges = async () => {
    if (
      !onCommand ||
      !threadId ||
      !workspace ||
      !workspaceActive ||
      pendingCommit
    ) {
      return;
    }
    const scope = threadScope;
    setCommitNotice({ scope, status: "idle", message: "" });
    setCommitPending({ scope, action: "push" });
    try {
      const result = await onCommand({
        method: "workspace_push",
        project_id: projectId ?? "",
        workspace_id: workspace.workspace_id,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setCommitNotice({ scope, status: "error", message: failure });
      }
    } catch (error) {
      setCommitNotice({
        scope,
        status: "error",
        message: describeError(error),
      });
    } finally {
      setCommitPending((current) =>
        current.scope === scope && current.action === "push"
          ? { scope, action: null }
          : current,
      );
    }
  };

  // While the dynamic panel is open and focus sits outside editable fields,
  // `D` opens/focuses Review (Diff) and `F` opens/focuses Files.
  useEffect(() => {
    if (!open || tabs.length === 0) {
      return;
    }
    let handled: KeyboardEvent | null = null;
    const onKeyDown = (event: KeyboardEvent) => {
      if (handled === event || event.defaultPrevented) {
        return;
      }
      if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) {
        return;
      }
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      const key = event.key.toLowerCase();
      if (key === "d" && onOpenDiff && threadId && workspace) {
        handled = event;
        event.preventDefault();
        onOpenDiff();
      } else if (key === "f" && onOpenFiles && files) {
        handled = event;
        event.preventDefault();
        onOpenFiles();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [files, onOpenDiff, onOpenFiles, open, tabs.length, threadId, workspace]);

  if (!open || !activeTab) {
    return null;
  }

  const menuTabIndex = tabMenu
    ? tabs.findIndex((tab) => tab.id === tabMenu.tabId)
    : -1;
  const previewFile = files?.preview;
  const previewActiveFile =
    previewFile && onOpenBrowserUrl && activeTab.kind === "file"
      ? async () => {
          const response = await previewFile(activeTab.path);
          if (!onOpenBrowserUrl(response.url)) {
            throw new Error(
              t("Could not open preview in the built-in browser."),
            );
          }
        }
      : undefined;

  return (
    <section
      aria-label={t("Workbench panel")}
      data-width={widthExpanded ? "expanded" : "compact"}
      className="flex h-full min-h-0 flex-col border-l border-border bg-surface/60"
    >
      {bannerMessage ? (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 border-b border-danger/60 bg-danger-surface px-2 py-1 text-xs text-danger"
        >
          <span className="min-w-0 truncate">{bannerMessage}</span>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setBanner({ scope: threadScope, message: null })}
          >
            {t("Dismiss")}
          </Button>
        </div>
      ) : null}

      <div
        role="toolbar"
        aria-label={t("Workbench header")}
        className="flex shrink-0 items-center gap-1 border-b border-border bg-surface/80 px-2 py-1.5"
      >
        <div
          role="tablist"
          aria-label={t("Workbench tabs")}
          className="chat-code-scroll flex min-w-0 flex-1 items-center gap-1 overflow-x-auto"
        >
          {tabs.map((tab) => {
            const active = tab.id === activeTab.id;
            const subagentMeta =
              tab.kind === "subagent"
                ? resolveSubagentMeta?.(tab.subagentId)
                : undefined;
            const resolveWorkerMeta =
              resolveAgentTeamWorkerMeta ?? resolveAgentTeamMeta;
            const agentTeamMeta =
              tab.kind === "agent_team_worker"
                ? resolveWorkerMeta?.(tab.workerId)
                : undefined;
            const backgroundTask =
              tab.kind === "background_task"
                ? resolveBackgroundTask?.(tab.taskId)
                : undefined;
            const label =
              tab.kind === "diff"
                ? t("Review")
                : tab.kind === "files"
                  ? t("Files")
                  : tab.kind === "blob" && tab.defaultTitle === true
                    ? t("Output")
                    : (tab.kind === "subagent" &&
                        subagentMeta?.title?.trim()) ||
                      (tab.kind === "agent_team_worker" &&
                        agentTeamMeta?.title?.trim()) ||
                      (tab.kind === "background_task" &&
                        backgroundTask?.title.trim()) ||
                      tab.title;
            const tooltip = tabTooltip(tab, label);
            const subagentRunning =
              tab.kind === "subagent" && subagentMeta?.status === "running";
            const subagentApproval =
              (tab.kind === "subagent" &&
                Boolean(subagentMeta?.hasPendingApproval)) ||
              (tab.kind === "agent_team_worker" &&
                Boolean(agentTeamMeta?.hasPendingApproval));
            const agentTeamRunning =
              tab.kind === "agent_team_worker" &&
              (agentTeamMeta?.status === "running" ||
                agentTeamMeta?.status === "preparing" ||
                agentTeamMeta?.status === "queued");
            return (
              <div
                key={tab.id}
                ref={(node) => {
                  tabRefs.current[tab.id] = node;
                }}
                data-workbench-tab-id={tab.id}
                data-workbench-tab-kind={tab.kind}
                className={cn(
                  "group/tab flex max-w-48 shrink-0 items-center gap-0.5 rounded-md border transition-colors",
                  active
                    ? "border-border-strong bg-surface-raised text-foreground shadow-xs"
                    : "border-transparent bg-transparent text-muted-foreground hover:bg-surface-muted/70 hover:text-foreground",
                )}
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={active}
                  title={tooltip}
                  className={cn(
                    "flex min-w-0 items-center gap-1.5 rounded-l-md py-1 pl-2 pr-1 text-xs",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                    active && "font-medium",
                  )}
                  onClick={() => onActivateTab?.(tab.id)}
                  onAuxClick={(event) => {
                    if (event.button === 1) {
                      event.preventDefault();
                      onCloseTab?.(tab.id);
                    }
                  }}
                  onContextMenu={(event) => {
                    event.preventDefault();
                    setTabMenu({
                      tabId: tab.id,
                      x: event.clientX,
                      y: event.clientY,
                    });
                  }}
                >
                  <TabLeadingIcon
                    tab={tab}
                    subagentMeta={subagentMeta}
                    agentTeamMeta={agentTeamMeta}
                    backgroundTask={backgroundTask}
                  />
                  <span className="max-w-32 truncate">{label}</span>
                  {tab.kind === "browser" &&
                  tab.sessionId &&
                  browserAttentionSessionIds?.has(tab.sessionId) ? (
                    <span
                      aria-hidden="true"
                      data-testid="browser-tab-attention"
                      className="size-1.5 shrink-0 rounded-full bg-warning"
                    />
                  ) : null}
                  {subagentApproval ? (
                    <StatusIcon
                      kind="waiting"
                      size="xs"
                      title={t("Waiting approval")}
                    />
                  ) : subagentRunning && subagentMeta?.status ? (
                    <StatusIcon
                      kind={subagentStatusMeta(subagentMeta.status).kind}
                      size="xs"
                      title={t("Running")}
                      data-running-marker=""
                    />
                  ) : agentTeamRunning ? (
                    <StatusIcon
                      kind="running"
                      size="xs"
                      title={t("Running")}
                      data-running-marker=""
                    />
                  ) : null}
                </button>
                {onCloseTab ? (
                  <button
                    type="button"
                    aria-label={t("Close {label}", { label })}
                    title={t("Close {label}", { label })}
                    className={cn(
                      "mr-1 flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                      "hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent",
                      active
                        ? "opacity-80 hover:opacity-100"
                        : "opacity-60 group-hover/tab:opacity-100",
                    )}
                    onClick={(event) => {
                      event.stopPropagation();
                      onCloseTab(tab.id);
                    }}
                  >
                    <X aria-hidden="true" className="size-3" />
                  </button>
                ) : null}
              </div>
            );
          })}
        </div>

        <WorkbenchTabMenu
          canOpenBrowser={canOpenBrowser}
          canOpenFiles={canOpenFiles}
          canOpenDiff={canOpenDiff}
          onOpenBrowser={onOpenBrowser}
          onOpenFiles={onOpenFiles}
          onOpenDiff={onOpenDiff ? () => onOpenDiff() : undefined}
          className="shrink-0"
        />

        <Button
          size="sm"
          variant="ghost"
          aria-label={t(widthExpanded ? "Restore panel" : "Expand panel")}
          aria-pressed={widthExpanded}
          className="shrink-0 px-1.5"
          onClick={toggleWidth}
        >
          {widthExpanded ? (
            <Minimize2 aria-hidden="true" className="size-4" />
          ) : (
            <Maximize2 aria-hidden="true" className="size-4" />
          )}
        </Button>
        {onCloseAllTabs ? (
          <Button
            size="sm"
            variant="ghost"
            aria-label={t("Close panel")}
            title={t("Close all tabs")}
            className="shrink-0 px-1.5"
            onClick={onCloseAllTabs}
          >
            <X aria-hidden="true" className="size-4" />
          </Button>
        ) : null}
      </div>

      <div className="relative flex min-h-0 flex-1 flex-col">
        {activeTab.kind === "diff" ? (
          threadId && workspace ? (
            <>
              <div className="mx-2 mt-2 flex flex-col gap-1 rounded-lg border border-border bg-surface px-2 py-1.5">
                <div className="flex items-center gap-1.5">
                  <textarea
                    rows={1}
                    aria-label={t("Commit message")}
                    aria-busy={
                      commitGenerating === threadScope ||
                      pendingAction === "commit"
                    }
                    placeholder={
                      commitGenerating === threadScope
                        ? t("Generating commit message…")
                        : t("Commit message")
                    }
                    value={commitInput}
                    disabled={pendingCommit}
                    onChange={(event) => {
                      commitEditedRef.current = threadScope;
                      setCommitDraft({
                        scope: threadScope,
                        value: event.target.value,
                      });
                    }}
                    className="min-w-0 flex-1 resize-none rounded-md border border-border bg-surface-raised px-2 py-1 text-xs text-foreground placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
                  />
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={commitDisabled}
                    aria-busy={pendingAction === "commit"}
                    onClick={() => void commitChanges()}
                  >
                    {t("Commit")}
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={commitDisabled}
                    aria-busy={pendingAction === "push"}
                    onClick={() => void pushChanges()}
                  >
                    {t("Push")}
                  </Button>
                </div>
                {commitState.status === "empty" ? (
                  <p className="text-xs text-muted-foreground">
                    {t("No uncommitted changes to summarize.")}
                  </p>
                ) : null}
                {commitState.status === "error" ? (
                  <p role="alert" className="text-xs text-danger">
                    {commitState.message}
                  </p>
                ) : null}
              </div>
              <DiffViewer
                client={client}
                projectId={projectId ?? ""}
                threadId={threadId}
                workspace={workspace}
                checkpointId={activeTab.checkpointId ?? checkpointId}
                view={view}
                onViewChange={changeView}
                onCommand={onCommand}
                checkpoints={checkpoints}
                workspaceExclusive={workspaceExclusive}
                focusPath={activeTab.focusPath ?? null}
                focusNonce={activeTab.focusNonce}
                onError={reportError}
              />
            </>
          ) : (
            <p className="px-3 pt-2 text-xs text-muted-foreground">
              {t("Diff needs an active thread workspace.")}
            </p>
          )
        ) : null}

        {activeTab.kind === "files" ? (
          files ? (
            <FilesPanel files={files} onOpenFile={onOpenFile} />
          ) : (
            <p className="px-3 pt-2 text-xs text-muted-foreground">
              {t("Files need a project or workspace.")}
            </p>
          )
        ) : null}

        {activeTab.kind === "file" ? (
          files ? (
            <FileViewerPane
              key={activeTab.id}
              name={activeTab.title}
              subtitle={activeTab.path}
              readBlob={() => files.read(activeTab.path)}
              onPreviewWeb={previewActiveFile}
            />
          ) : (
            <p className="px-3 pt-2 text-xs text-muted-foreground">
              {t("File preview is unavailable without a project or workspace.")}
            </p>
          )
        ) : null}

        {activeTab.kind === "subagent" ? (
          renderSubagent ? (
            renderSubagent(activeTab)
          ) : (
            <p className="px-3 pt-2 text-xs text-muted-foreground">
              {t("Subagent view is unavailable here.")}
            </p>
          )
        ) : null}

        {activeTab.kind === "agent_team_worker" ? (
          <AgentTeamWorkerPanel
            key={activeTab.id}
            embedded
            threadId={activeTab.threadId}
            workerId={activeTab.workerId}
            worker={agentTeamWorkers.find(
              (worker) => worker.worker_id === activeTab.workerId,
            )}
            turns={agentTeamWorkerTurns[activeTab.workerId] ?? []}
            hot={agentTeamWorkerHotSnapshots[activeTab.workerId] ?? null}
            approvals={agentTeamApprovals}
            pluginEnabled={agentTeamPluginActive}
            onCommand={onCommand ?? (() => undefined)}
            onLoadTurns={onLoadAgentTeamWorkerTurns ?? onLoadAgentTeamHistory}
            onOpenWorkerDiff={
              onOpenAgentTeamDiff
                ? (threadId, workerId, title) =>
                    onOpenAgentTeamDiff(threadId, workerId, title)
                : undefined
            }
            getBlob={getBlob}
            workspaceFileFetcher={files?.read}
            workspaceRoot={files?.root ?? workspace?.worktree_path ?? null}
            onOpenFile={onOpenFile}
            onOpenDiff={onOpenDiff}
            onOpenToolCall={onOpenToolCall}
            onOpenBlob={onOpenBlob}
          />
        ) : null}

        {activeTab.kind === "agent_team_worker_diff" ? (
          <AgentTeamDiffPanel
            key={activeTab.id}
            threadId={activeTab.threadId}
            workerId={activeTab.workerId}
            title={activeTab.title}
            client={client}
            pluginEnabled={agentTeamPluginActive}
            onCommand={onCommand ?? (() => undefined)}
          />
        ) : null}

        {activeTab.kind === "plugin_panel" ? (
          pluginPanelClient ? (
            <PluginPanelView
              key={activeTab.id}
              client={pluginPanelClient}
              pluginKey={activeTab.pluginKey}
              panelId={activeTab.panelId}
              title={activeTab.title}
              threadId={threadId ?? null}
              projectId={projectId ?? null}
              revision={pluginRevision}
              onNavigation={
                onPluginNavigation
                  ? (navigation) =>
                      onPluginNavigation(activeTab.pluginKey, navigation, {
                        projectId: projectId ?? null,
                        threadId: threadId ?? null,
                      })
                  : undefined
              }
            />
          ) : (
            <p className="px-3 pt-2 text-xs text-muted-foreground">
              {t("Plugin panels are unavailable on this host.")}
            </p>
          )
        ) : null}

        {activeTab.kind === "background_task" ? (
          <BackgroundTaskPane
            key={activeTab.id}
            task={resolveBackgroundTask?.(activeTab.taskId) ?? null}
            getBlob={getBlob}
            onOpenBlob={onOpenBlob}
          />
        ) : null}

        {activeTab.kind === "tool" ? (
          <ToolCallPane
            key={activeTab.id}
            tool={resolveTool?.(activeTab.toolCallId) ?? activeTab.tool ?? null}
            getBlob={getBlob}
            onOpenDiff={onOpenDiff ? (path) => onOpenDiff(path) : undefined}
            onOpenFile={onOpenFile}
            onOpenBlob={onOpenBlob}
            workspaceFileFetcher={files?.read}
            workspaceRoot={files?.root ?? null}
          />
        ) : null}

        {activeTab.kind === "blob" ? (
          <BlobViewerPane
            key={activeTab.id}
            sha256={activeTab.sha256}
            title={activeTab.title}
            getBlob={getBlob}
          />
        ) : null}

        {activeTab.kind === "attachment" ? (
          getAttachmentBlob ? (
            (() => {
              const attachment =
                resolveAttachment?.(activeTab.attachmentId) ??
                activeTab.attachment;
              const name = attachment?.name ?? activeTab.title;
              return (
                <FileViewerPane
                  key={activeTab.id}
                  name={name}
                  subtitle={attachment?.mime_type || name}
                  mimeTypeHint={attachment?.mime_type}
                  blockActiveExtensions={false}
                  readBlob={() => getAttachmentBlob(activeTab.attachmentId)}
                />
              );
            })()
          ) : (
            <p className="px-3 pt-2 text-xs text-muted-foreground">
              {t("Attachment preview is unavailable here.")}
            </p>
          )
        ) : null}

        {tabs
          .filter((tab) => tab.kind === "browser")
          .map((browserTab) => {
            const isActive = activeTab.id === browserTab.id;
            const hostId = client.hostId;
            const store = client.store;
            const attachmentHttp = client.http as {
              uploadAttachment?: (
                threadId: string,
                file: File,
              ) => Promise<AttachmentInfo>;
            };
            const uploadAttachment = attachmentHttp.uploadAttachment
              ? async (targetThreadId: string, file: File) => {
                  const uploaded = await attachmentHttp.uploadAttachment?.(
                    targetThreadId,
                    file,
                  );
                  if (!uploaded) {
                    throw new Error(t("attachment upload is unavailable"));
                  }
                  if (store && hostId) {
                    store.addAttachment(hostId, targetThreadId, uploaded);
                  }
                  return uploaded;
                }
              : undefined;
            return (
              <div
                key={browserTab.id}
                data-browser-tab-slot={browserTab.id}
                data-browser-tab-active={isActive ? "true" : "false"}
                aria-hidden={!isActive || undefined}
                className={
                  isActive
                    ? "relative flex min-h-0 flex-1 flex-col"
                    : "pointer-events-none invisible absolute inset-0 flex min-h-0 flex-col"
                }
                style={
                  isActive
                    ? undefined
                    : {
                        visibility: "hidden",
                        pointerEvents: "none",
                        position: "absolute",
                        inset: 0,
                      }
                }
              >
                {hostId && store ? (
                  <BrowserPanel
                    client={{
                      hostId,
                      store,
                      baseUrl: client.baseUrl,
                      wsUrl: client.wsUrl,
                    }}
                    browserClient={browserClient}
                    nativeBrowserSurface={nativeBrowserSurface}
                    projectId={browserTab.projectId ?? projectId ?? null}
                    projectName={browserProjectName}
                    threadId={
                      browserTab.threadId !== undefined
                        ? browserTab.threadId
                        : (threadId ?? null)
                    }
                    sessionId={browserTab.sessionId ?? null}
                    onSessionResolved={
                      onBrowserSessionResolved
                        ? (session: BrowserSession) =>
                            onBrowserSessionResolved(browserTab.id, session)
                        : undefined
                    }
                    onSwitchSession={onOpenBrowserSession}
                    openUrlRequest={openUrlRequests?.[browserTab.id] ?? null}
                    onOpenUrlHandled={
                      onOpenUrlHandled
                        ? (requestId) =>
                            onOpenUrlHandled(requestId, browserTab.id)
                        : undefined
                    }
                    onTitleChange={
                      onBrowserTitleChange
                        ? (title) => onBrowserTitleChange(browserTab.id, title)
                        : undefined
                    }
                    onFaviconChange={
                      onBrowserFaviconChange
                        ? (faviconUrl) =>
                            onBrowserFaviconChange(browserTab.id, faviconUrl)
                        : undefined
                    }
                    visible={isActive}
                    onUploadAttachment={uploadAttachment}
                  />
                ) : (
                  <p className="px-3 pt-2 text-xs text-muted-foreground">
                    Browser panel needs a connected host.
                  </p>
                )}
              </div>
            );
          })}
      </div>

      <ContextMenu
        open={tabMenu !== null}
        x={tabMenu?.x ?? 0}
        y={tabMenu?.y ?? 0}
        label={t("Tab actions")}
        onClose={() => setTabMenu(null)}
      >
        <ContextMenuItem
          disabled={!onCloseTab || !tabMenu}
          onClick={() => {
            if (tabMenu) {
              onCloseTab?.(tabMenu.tabId);
            }
            setTabMenu(null);
          }}
        >
          {t("Close")}
        </ContextMenuItem>
        <ContextMenuItem
          disabled={!onCloseOtherTabs || !tabMenu || tabs.length <= 1}
          onClick={() => {
            if (tabMenu) {
              onCloseOtherTabs?.(tabMenu.tabId);
            }
            setTabMenu(null);
          }}
        >
          {t("Close others")}
        </ContextMenuItem>
        <ContextMenuItem
          disabled={
            !onCloseTabsToRight ||
            !tabMenu ||
            menuTabIndex < 0 ||
            menuTabIndex >= tabs.length - 1
          }
          onClick={() => {
            if (tabMenu) {
              onCloseTabsToRight?.(tabMenu.tabId);
            }
            setTabMenu(null);
          }}
        >
          {t("Close tabs to the right")}
        </ContextMenuItem>
        <ContextMenuItem
          disabled={!onCloseAllTabs || tabs.length === 0}
          onClick={() => {
            onCloseAllTabs?.();
            setTabMenu(null);
          }}
        >
          {t("Close all")}
        </ContextMenuItem>
      </ContextMenu>
    </section>
  );
}
