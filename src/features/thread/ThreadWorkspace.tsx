import {
  type BraidStoreApi,
  type ComposerDefaultPreferences,
  type FavoriteModelPreference,
  NO_PROJECT_ID,
} from "@braid/client-runtime";
import type {
  Activity,
  AgentExtensionList,
  Approval,
  ApprovalDecision,
  AttachmentInfo,
  BackgroundTaskSummary,
  HostAccessScopeDefaults,
  HostDescriptor,
  PathAccessMode,
  PathGrantSource,
  PathPreflightResult,
  Project,
  ProjectBranchesResponse,
  QuickPresetDir,
  SessionAccessScope,
  SessionCapability,
  SessionIsolationMode,
  SessionPathGrant,
  SubagentItem,
  SubagentSummary,
  Thread,
  ThreadStatus,
  ToolCallProgress,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { FolderOpen, FolderTree, Info, PanelRight } from "lucide-react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useBraidSlice } from "@/app/use-braid-slice";
import { approvalFailureMessage } from "@/components/agentic/approval-card";
import type { OpenFileHandler } from "@/components/agentic/open-file";
import { PendingQuestionPanel } from "@/components/agentic/pending-question-panel";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { HostConnectionStatus } from "../hosts";
import {
  defaultGrantsToSessionGrants,
  type SetAccessScopeDefaultInput,
  type SetAccessScopeDefaultResult,
} from "./AccessScopeSection";
import {
  localPathVerdict,
  reconcilePreflightWithScope,
  verdictFromPreflight,
} from "./authorized-paths";
import {
  Composer,
  type ComposerDraft,
  type ComposerInputState,
} from "./Composer";
import {
  clearThreadDraft,
  readThreadInput,
  writeThreadInput,
} from "./composer-drafts";
import { resolveComposerDefaults } from "./composerDefaults";
import { QueueBar } from "./QueueBar";
import { SessionContextPanel } from "./SessionContextPanel";
import { SubagentPanel } from "./SubagentPanel";
import { latestSessionArtifacts } from "./session-artifacts";
import { latestSessionTodos } from "./session-todos";
import {
  normalizeSessionCapabilities,
  scopeSessionCapabilities,
  toggleSessionCapability,
} from "./sessionCapabilities";
import { ProjectBadge, ScratchProjectIcon } from "./thread-card-meta";
import { isUnstartedThread, threadDisplayTitle } from "./thread-sections";
import { type PushPreviewSource, usePushPreview } from "./usePushPreview";
import {
  type SessionChangesSource,
  useSessionChanges,
} from "./useSessionChanges";
import { VirtualTimeline, type VirtualTimelineProps } from "./VirtualTimeline";

/** Whether the composer holds something the operator would notice losing. */
function hasComposerContent(input: ComposerInputState): boolean {
  return (
    input.text.trim() !== "" ||
    input.attachments.length > 0 ||
    input.selectedExtensions.length > 0
  );
}

/**
 * Restores the browser-local unsent input for a conversation when the
 * in-memory cache has nothing, so a reload reopens the composer with its
 * message, attachments, picked extensions and posture.
 */
function storedDraftInput(
  threadId: string,
): Partial<ComposerInputState> | undefined {
  const draft = readThreadInput(threadId);
  if (!draft) {
    return undefined;
  }
  return {
    text: draft.text,
    ...(draft.attachments ? { attachments: draft.attachments } : {}),
    ...(draft.selectedExtensions
      ? { selectedExtensions: draft.selectedExtensions }
      : {}),
    ...(draft.providerId !== undefined ? { providerId: draft.providerId } : {}),
    ...(draft.modelId !== undefined ? { modelId: draft.modelId } : {}),
    ...(draft.reasoningEffort !== undefined
      ? { reasoningEffort: draft.reasoningEffort ?? "" }
      : {}),
    ...(draft.permissionMode !== undefined
      ? { permissionMode: draft.permissionMode }
      : {}),
  };
}

export type ThreadWorkspaceProps = {
  descriptor?: HostDescriptor;
  thread?: Thread;
  turns: Turn[];
  /** Whether older turns remain beyond the loaded window. */
  hasOlderTurns?: boolean;
  /** Requests the previous page of turns when the timeline nears the top. */
  onLoadOlderTurns?: () => void;
  queuedTurns: Turn[];
  approvals: Approval[];
  /** Store and host used to subscribe the live timeline to hot deltas. */
  store?: BraidStoreApi;
  hostId?: string;
  hotThreadId?: string;
  /** Live turn identity, or `null` when the thread has no running hot turn. */
  hotTurnId?: string | null;
  /** Live turn's active tools; unchanged by streaming text deltas. */
  hotActiveTools?: ToolCallProgress[];
  activeTurn?: Turn;
  onComposerSubmit: (
    draft: ComposerDraft,
  ) => void | boolean | Promise<void | boolean>;
  onCommand: (command: Record<string, unknown>) => unknown;
  onGetBlob: (sha256: string) => Promise<Blob>;
  /** Reads one file of the selected thread's workspace as raw bytes. */
  onGetWorkspaceFile?: (workspaceId: string, path: string) => Promise<Blob>;
  /** Workspace of the selected thread, when the host reported one. */
  workspace?: Workspace | null;
  /**
   * Read-only source of the checkout's live diff totals for the session card;
   * omitted renders zero totals on a reported Git checkout.
   */
  changesSource?: SessionChangesSource;
  /** Project origin remote URL shown in the session card; absent hides it. */
  remoteUrl?: string | null;
  /**
   * Read-only source of the checkout's commits to push for the session card;
   * omitted keeps the Push Repository row hidden.
   */
  pushSource?: PushPreviewSource;
  /** Current branch of the draft's target project before a thread binds one. */
  draftBranch?: string;
  /** Whether the target project is a Git repository the host can isolate worktrees from. */
  repositoryAvailable?: boolean;
  /** Local branches of the draft's target project for the draft branch picker. */
  projectBranches?: ProjectBranchesResponse | null;
  /** Whether the draft branch list is loading. */
  projectBranchesFetching?: boolean;
  /** Whether the draft branch list failed; the picker offers a retry. */
  projectBranchesError?: boolean;
  /** Re-reads the draft branch list when the picker opens or retries. */
  onRefreshProjectBranches?: () => void;
  /** Committed warning activities of the selected thread. */
  activities?: Activity[];
  /** Child runs the selected thread launched. */
  subagents?: SubagentSummary[];
  /** Ordered child evidence already read for each run. */
  subagentItemsByRun?: Record<string, SubagentItem[]>;
  /** Reads one child run's ordered history and applies it to the store. */
  onLoadSubagentHistory?: (
    threadId: string,
    subagentId: string,
  ) => Promise<unknown>;
  attachments?: AttachmentInfo[];
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Lists the skills and commands the selected agent loads for this project. */
  onLoadAgentExtensions?: (providerId: string) => Promise<AgentExtensionList>;
  reviewOpen: boolean;
  onToggleReview: () => void;
  /**
   * Whether the right-hand dynamic tab drawer holds at least one tab. The
   * wide context column and the composer gutter yield to it; standalone
   * renders without a drawer keep the card.
   */
  drawerOpen?: boolean;
  /** Whether the Files dynamic tab is currently active. */
  filesOpen?: boolean;
  /** Opens or toggles the Files dynamic tab. */
  onToggleFiles?: () => void;
  /** Display name of the thread's project, shown in the workspace breadcrumb. */
  projectName?: string;
  /**
   * Id of the project the breadcrumb names, including the hidden No Project
   * space. The breadcrumb renders only when an id and a name are present.
   */
  projectId?: string | null;
  /**
   * Runs the sidebar project-group `New Thread` action for that project: a
   * click on the breadcrumb name resumes that project's unstarted draft or
   * creates a thread in it.
   */
  onNewThreadInProject?: (projectId: string) => void;
  /** Known hosts for the composer context control. */
  hosts?: { hostId: string; displayName: string }[];
  activeHostId?: string;
  /** Display name of the active host, shown in the session context panel. */
  hostName?: string;
  /** Connection state of the active host, shown as a read-only status dot. */
  hostStatus?: HostConnectionStatus;
  /** First snapshot for the selected thread is still loading. */
  stepsLoading?: boolean;
  /** The selected thread projection may be stale after a sync failure. */
  stepsStale?: boolean;
  /** Re-subscribes the selected thread after a sync failure. */
  onRetrySteps?: () => void;
  onSelectHost?: (hostId: string) => void;
  /** Desktop management path: the composer Host trigger opens the panel. */
  onToggleHosts?: () => void;
  /** Whether the composer host switcher panel is open. */
  hostsOpen?: boolean;
  /** Closes the composer host switcher panel. */
  onCloseHosts?: () => void;
  /** Mounted host switcher panel rendered above the composer Host trigger. */
  hostSwitcher?: ReactNode;
  /** Pending approvals across every connected host, shown on the trigger. */
  pendingApprovals?: number;
  /** Reserves the macOS overlay title bar row and drag region on the top bar. */
  macTitlebar?: boolean;
  /**
   * Whether the macOS traffic-light inset still applies to the workspace top
   * bar. The inset belongs to the window's left edge, so it is only reserved
   * while the sidebar pane is hidden and the workspace reaches that edge.
   */
  macTitlebarInset?: boolean;
  /** Known projects and the selected one for the composer context control. */
  projects?: Project[];
  selectedProjectId?: string | null;
  onSelectProject?: (projectId: string) => void;
  /**
   * Ensures the hidden "No Project" scratch space exists. It may be async; a
   * caller that starts a thread there awaits it first, and a resolved `false`
   * means the space is not usable, so no thread should be created in it.
   */
  onSelectNoProject?: () => Promise<unknown> | void;
  /** Opens the project registration flow for the composer control. */
  onNewProject?: () => void;
  /** Opens the project picker dialog on the welcome page. */
  onOpenProjectPicker?: () => void;
  /**
   * Starts a thread in the pending target. An explicit project id overrides the
   * pending target so the hidden No Project start cannot race a selection
   * update.
   */
  onStartThread?: (
    mode: "auto" | "worktree" | "main",
    projectId?: string,
    worktreeBaseBranch?: string,
  ) => void | Promise<void>;
  /** Persisted favorite model pairs forwarded to the composer cascade. */
  favoriteModels?: FavoriteModelPreference[];
  onToggleFavoriteModel?: (providerId: string, modelId: string) => void;
  /** Asks the host for a current provider catalog when a picker opens. */
  onRefreshProviders?: () => void;
  /** Renames the thread; the header edits the title inline when supplied. */
  onRenameThread?: (threadId: string, title: string) => void;
  /** Opens the review tab, optionally focused on one changed file path. */
  onOpenDiff?: (path?: string | null) => void;
  /** Opens a workspace file in a dedicated right-pane file tab. */
  onOpenFile?: OpenFileHandler;
  /** Opens a child subagent run in a right-pane tab without replacing the timeline. */
  onOpenSubagent?: (subagentId: string, title?: string) => void;
  /** Effective isolation scope of the selected thread, from the host store. */
  accessScope?: SessionAccessScope | null;
  /** Persisted host defaults inherited by new sessions and the draft. */
  hostAccessDefaults?: HostAccessScopeDefaults | null;
  /** Saves session paths and capabilities as the host defaults. */
  onUpdateHostAccessDefaults?: (
    input: SetAccessScopeDefaultInput,
  ) => SetAccessScopeDefaultResult | Promise<SetAccessScopeDefaultResult>;
  /** One-click pre-authorization directories offered by the host. */
  quickPresets?: QuickPresetDir[];
  /** Opens the native picker for one external file or directory. */
  onPickExternalPath?: (kind: "file" | "directory") => Promise<string | null>;
  /** Background tasks the selected thread projected. */
  backgroundTasks?: BackgroundTaskSummary[];
  /** Opens a background task in a right-pane tab without replacing the timeline. */
  onOpenBackgroundTask?: (taskId: string) => void;
  /** Opens a tool call inspector in a dedicated right-pane tab. */
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  /** Opens spilled output in a dedicated blob viewer tab. */
  onOpenBlob?: (sha256: string, title: string) => void;
  /** Opens an attachment preview in a dedicated attachment tab. */
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
  /** Closes the running worktree setup action's PTY session. */
  onCloseTerminal?: (sessionId: string) => void;
  /** Streams a retained setup PTY's tail; returns its cleanup. */
  onWatchSetupTail?: (
    sessionId: string,
    onChunk: (text: string) => void,
  ) => () => void;
  /** Selects the target of a source-side fork divider. */
  onOpenFork?: (threadId: string) => void;
  /** Last-used composer posture stored in the device preferences. */
  composerDefaults?: ComposerDefaultPreferences;
  /** Records an explicit composer selection for the next fresh draft. */
  onComposerDefaultsChange?: (defaults: ComposerDefaultPreferences) => void;
  /** Whether the composer shows its seasonal snowfall, snow cap and frost. */
  seasonalEffects?: boolean;
  /** Persists the seasonal effect's dismissal from the composer corner control. */
  onDisableSeasonalEffects?: () => void;
};

/**
 * Name of the project a welcome state is about. A real project gets its own
 * copy, while the hidden No Project space and an unset target keep the generic
 * greeting. The breadcrumb name is preferred because it is already resolved for
 * the pending target or the selected thread.
 */
function resolveWelcomeProjectName(
  projectId: string | null | undefined,
  projectName: string | undefined,
  projects: readonly Project[] | undefined,
): string | undefined {
  if (!projectId || projectId === NO_PROJECT_ID) {
    return undefined;
  }
  const resolved =
    projectName?.trim() ||
    projects?.find((project) => project.project_id === projectId)?.name.trim();
  return resolved || undefined;
}

const THREAD_STATUS: Record<
  ThreadStatus,
  { label: string; tone: "neutral" | "info" | "success" | "warning" | "danger" }
> = {
  idle: { label: "Idle", tone: "neutral" },
  preparing: { label: "Preparing", tone: "info" },
  working: { label: "Working", tone: "info" },
  waiting_approval: { label: "Waiting approval", tone: "warning" },
  auth_required: { label: "Authentication required", tone: "danger" },
  interrupted: { label: "Interrupted", tone: "warning" },
  error: { label: "Error", tone: "danger" },
  unknown: { label: "Unknown", tone: "neutral" },
};

/**
 * Subscribes one timeline to the selected thread's full hot snapshot. Only
 * this wrapper and `VirtualTimeline` re-render on streaming text deltas;
 * `ThreadWorkspace`, the composer and the context panel don't subscribe to the
 * hot buffer at all.
 */
function LiveThreadTimeline({
  store,
  hostId,
  hotThreadId,
  ...props
}: Omit<VirtualTimelineProps, "hot"> & {
  store: BraidStoreApi;
  hostId: string;
  hotThreadId?: string;
}) {
  const hot = useBraidSlice(store, (state) =>
    hotThreadId ? state.hosts[hostId]?.hotByThread[hotThreadId] : undefined,
  );
  return <VirtualTimeline {...props} hot={hot} />;
}

/** Thread status label used by status-driven surfaces such as previews. */
export function ThreadStatusBadge({ status }: { status: ThreadStatus }) {
  const t = useT();
  const descriptor = THREAD_STATUS[status] ?? THREAD_STATUS.unknown;
  return <Badge tone={descriptor.tone}>{t(descriptor.label)}</Badge>;
}

/**
 * Project identity of the workspace top bar. It reuses the sidebar's
 * `ProjectBadge`, so a real project shows the same monogram square and the
 * hidden No Project space shows the same dashed folder outline as the sidebar
 * header. A project with a known id and a click handler becomes the sidebar
 * `New Thread` entry point for that project.
 */
function HeaderProjectEntry({
  projectId,
  projectName,
  onNewThreadInProject,
}: {
  projectId?: string | null;
  projectName: string;
  onNewThreadInProject?: (projectId: string) => void;
}) {
  const t = useT();
  const badge = (
    <ProjectBadge
      projectId={projectId ?? projectName}
      projectName={projectName}
    />
  );
  const label = "text-sm text-muted-foreground";
  return (
    <>
      {projectId && onNewThreadInProject ? (
        <button
          type="button"
          aria-label={t("New thread in {project}", { project: projectName })}
          title={t("New thread in {project}", { project: projectName })}
          onClick={() => onNewThreadInProject(projectId)}
          className={cn(
            "inline-flex min-w-0 max-w-40 items-center gap-1.5 rounded-sm transition-colors",
            "hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            label,
          )}
        >
          {badge}
          <span className="min-w-0 truncate">{projectName}</span>
        </button>
      ) : (
        <span
          className={cn(
            "inline-flex min-w-0 max-w-40 items-center gap-1.5",
            label,
          )}
        >
          {badge}
          <span className="min-w-0 truncate">{projectName}</span>
        </span>
      )}
      <span aria-hidden="true" className="text-sm text-muted-foreground">
        /
      </span>
    </>
  );
}

/**
 * Right-hand workbench pane for one thread: header controls, the virtualized
 * timeline, the queue bar and the composer. The review drawer is a sibling
 * pane, so this component only offers its toggle and stays the scroll owner of
 * exactly one scroll container.
 */
export function ThreadWorkspace({
  descriptor,
  thread,
  turns,
  hasOlderTurns = false,
  onLoadOlderTurns,
  queuedTurns,
  approvals,
  store,
  hostId,
  hotThreadId,
  hotTurnId,
  hotActiveTools,
  activeTurn,
  onComposerSubmit,
  onCommand,
  onGetBlob,
  onGetWorkspaceFile,
  workspace,
  changesSource,
  remoteUrl,
  pushSource,
  draftBranch,
  projectBranches = null,
  projectBranchesFetching = false,
  projectBranchesError = false,
  onRefreshProjectBranches,
  activities,
  subagents = [],
  subagentItemsByRun = {},
  onLoadSubagentHistory,
  backgroundTasks = [],
  onOpenBackgroundTask,
  accessScope = null,
  hostAccessDefaults = null,
  onUpdateHostAccessDefaults,
  quickPresets = [],
  onPickExternalPath,
  attachments,
  onUploadAttachment,
  onGetAttachment,
  repositoryAvailable,
  onLoadAgentExtensions,
  reviewOpen,
  onToggleReview,
  drawerOpen = false,
  filesOpen = false,
  onToggleFiles,
  projectName,
  projectId,
  onNewThreadInProject,
  hosts,
  activeHostId,
  hostName,
  hostStatus,
  stepsLoading,
  stepsStale,
  onRetrySteps,
  onSelectHost,
  onToggleHosts,
  hostsOpen,
  onCloseHosts,
  hostSwitcher,
  pendingApprovals,
  macTitlebar = false,
  macTitlebarInset = false,
  projects,
  selectedProjectId,
  onSelectProject,
  onSelectNoProject,
  onNewProject,
  onOpenProjectPicker,
  onStartThread,
  favoriteModels,
  onToggleFavoriteModel,
  onRefreshProviders,
  onRenameThread,
  onOpenDiff,
  onOpenFile,
  onOpenSubagent,
  onOpenToolCall,
  onOpenBlob,
  onOpenAttachment,
  onCloseTerminal,
  onWatchSetupTail,
  onOpenFork,
  composerDefaults,
  onComposerDefaultsChange,
  seasonalEffects,
  onDisableSeasonalEffects,
}: ThreadWorkspaceProps) {
  const t = useT();
  const hasHot = (hotTurnId ?? null) !== null;
  const hotToolsSnapshot = useMemo(
    () => (hotActiveTools ? { active_tools: hotActiveTools } : undefined),
    [hotActiveTools],
  );
  /**
   * The primary stop this workspace requested, bound to the thread that made
   * the request so a thread switch can never attribute it to another
   * conversation.
   */
  const [stopRequest, setStopRequest] = useState<{
    threadId: string;
    turnId: string;
  } | null>(null);
  /**
   * Whether the reader's own stop ended the last turn, so a one-line
   * `Run interrupted` notice sits above the composer until the next send.
   */
  const [stopNotice, setStopNotice] = useState(false);
  /** In-progress inline title edit; `null` keeps the title as a heading. */
  const [titleDraft, setTitleDraft] = useState<string | null>(null);
  /** Child run whose pane replaces the parent timeline. */
  const [openSubagentId, setOpenSubagentId] = useState<string | null>(null);
  /**
   * Resolutions already seen for this thread. A later snapshot that carries
   * only pending approvals must not erase an outcome the reader already saw.
   */
  const [resolvedApprovals, setResolvedApprovals] = useState<Approval[]>([]);
  /** Host error reported for a question answer that was rejected. */
  const [questionErrors, setQuestionErrors] = useState<Record<string, string>>(
    {},
  );
  /** Whether the narrow-window context overlay is open over the conversation. */
  const [contextOpen, setContextOpen] = useState(false);
  /**
   * Live `Working for` fold disclosure the reader chose, kept per conversation
   * so switching threads away and back restores the same state.
   */
  const [liveWorkFoldExpanded, setLiveWorkFoldExpanded] = useState<
    Record<string, boolean>
  >({});
  const titleInputRef = useRef<HTMLInputElement>(null);
  const pendingQuestionContainerRef = useRef<HTMLDivElement>(null);
  /** Set by Escape so the input's blur does not commit the abandoned draft. */
  const cancellingTitleEdit = useRef(false);
  /**
   * The workbench loads quick-grant presets when the selected thread changes.
   * A fresh draft never changes that selection, so a load that raced the
   * still-opening socket would leave the panel empty forever; backfill the
   * presets the first time the authorized-paths panel opens.
   */
  const presetsRequestedRef = useRef(false);
  const onCommandRef = useRef(onCommand);
  onCommandRef.current = onCommand;
  // Draft-only path grants, shipped after the thread is created. Untouched
  // drafts follow the host defaults for new sessions.
  const [draftPathGrants, setDraftPathGrants] = useState<SessionPathGrant[]>(
    () => defaultGrantsToSessionGrants(hostAccessDefaults),
  );
  /** Draft-only host capabilities, applied after the thread is created. */
  const [draftCapabilities, setDraftCapabilities] = useState<
    SessionCapability[]
  >(() => normalizeSessionCapabilities(hostAccessDefaults?.capabilities ?? []));
  // Whether the operator changed the draft's scope in this draft session.
  const draftScopeTouchedRef = useRef(false);
  const appliedDefaultsRevisionRef = useRef<number | null>(null);
  /** Draft-only state reset helper shared by submit and Reset. */
  const applyDraftDefaults = useCallback(() => {
    setDraftPathGrants(defaultGrantsToSessionGrants(hostAccessDefaults));
    setDraftCapabilities(
      normalizeSessionCapabilities(hostAccessDefaults?.capabilities ?? []),
    );
  }, [hostAccessDefaults]);
  useEffect(() => {
    if (!hostAccessDefaults) {
      return;
    }
    if (appliedDefaultsRevisionRef.current === hostAccessDefaults.revision) {
      return;
    }
    appliedDefaultsRevisionRef.current = hostAccessDefaults.revision;
    if (draftScopeTouchedRef.current) {
      return;
    }
    applyDraftDefaults();
  }, [hostAccessDefaults, applyDraftDefaults]);
  const requestQuickPresets = useCallback(() => {
    if (presetsRequestedRef.current || quickPresets.length > 0) {
      return;
    }
    presetsRequestedRef.current = true;
    void Promise.resolve(
      onCommandRef.current({
        method: "quick_grant_presets_list",
        thread_id: null,
      }),
    ).catch(() => {
      presetsRequestedRef.current = false;
    });
  }, [quickPresets.length]);

  const focusPendingQuestionPanel = useCallback(() => {
    const container = pendingQuestionContainerRef.current;
    if (!container) {
      return;
    }
    container.scrollIntoView?.({ behavior: "smooth", block: "nearest" });
    const focusable = container.querySelector<HTMLElement>(
      "textarea, input, button:not([disabled])",
    );
    focusable?.focus();
  }, []);

  // The title editor takes the caret with its text selected, so typing
  // replaces the old name and Enter saves it.
  const editingTitle = titleDraft !== null;
  useEffect(() => {
    if (!editingTitle) {
      return;
    }
    const input = titleInputRef.current;
    if (!input) {
      return;
    }
    input.focus();
    input.select();
  }, [editingTitle]);

  const threadId = thread?.thread_id ?? null;
  // The hidden "No Project" space binds no checkout, so the card names neither
  // a workspace nor live diff totals there.
  const hiddenSpace = thread?.project_id === NO_PROJECT_ID;
  const sessionChanges = useSessionChanges({
    source: changesSource,
    workspace: hiddenSpace ? null : workspace,
    enabled: descriptor?.capabilities.supports_paginated_diff !== false,
  });
  const sessionPush = usePushPreview({
    source: pushSource,
    workspace: hiddenSpace ? null : workspace,
    enabled: Boolean(remoteUrl),
  });
  /** Bumped after an accepted send so the timeline reveals the newest row. */
  const [timelineBottomRequest, setTimelineBottomRequest] = useState(0);
  /**
   * Submits the composer draft and, when the send is accepted, asks the
   * timeline to reveal the newest row even if the reader had scrolled up.
   */
  const submitAndRevealLatest = (
    draft: ComposerDraft,
  ): ReturnType<typeof onComposerSubmit> => {
    const targetThreadId = threadId;
    const reveal = (accepted: Awaited<ReturnType<typeof onComposerSubmit>>) => {
      if (accepted !== false) {
        // A rejected send keeps the stored draft for a retry.
        if (targetThreadId !== null) {
          clearThreadDraft(targetThreadId);
        }
        setStopNotice(false);
        setTimelineBottomRequest((current) => current + 1);
      }
      return accepted;
    };
    const outcome = onComposerSubmit(draft);
    return outcome instanceof Promise ? outcome.then(reveal) : reveal(outcome);
  };
  /** Local composer input kept per conversation across workspace switches. */
  const composerInputsRef = useRef(new Map<string, ComposerInputState>());
  /** The threadless New Thread composer owns one cache of its own. */
  const draftComposerInputRef = useRef<ComposerInputState | undefined>(
    undefined,
  );
  /** Latest edit of the composer on screen, read when a Branch action moves it. */
  const latestComposerInputRef = useRef<ComposerInputState | undefined>(
    undefined,
  );
  /**
   * The Branch menu starts or resumes a thread asynchronously, and a threadless
   * draft may auto-select the new row as soon as the store receives it. Keep
   * the edit pending until a different thread renders, then move it there.
   */
  const branchDraftTransferRef = useRef<{
    sourceThreadId: string | null;
    input: ComposerInputState;
  } | null>(null);
  const threadIdRef = useRef(threadId);
  threadIdRef.current = threadId;
  const rememberComposerInput = useCallback(
    (input: ComposerInputState) => {
      latestComposerInputRef.current = input;
      if (threadId === null) {
        draftComposerInputRef.current = input;
        return;
      }
      composerInputsRef.current.set(threadId, input);
      writeThreadInput(threadId, input);
    },
    [threadId],
  );
  const branchTransfer = branchDraftTransferRef.current;
  const initialComposerInput =
    threadId === null
      ? draftComposerInputRef.current
      : branchTransfer && threadId !== branchTransfer.sourceThreadId
        ? branchTransfer.input
        : (composerInputsRef.current.get(threadId) ??
          storedDraftInput(threadId));
  /**
   * A Branch action moves the unsent draft into the thread it starts or resumes,
   * so the composer never mounts empty after the operator picked a checkout.
   */
  const startThreadWithDraft = useCallback(
    (mode: "auto" | "worktree" | "main", worktreeBaseBranch?: string) => {
      const sourceThreadId = threadId;
      const input = latestComposerInputRef.current;
      if (input && hasComposerContent(input)) {
        branchDraftTransferRef.current = { sourceThreadId, input };
      }
      const outcome = onStartThread?.(mode, undefined, worktreeBaseBranch);
      const clearIfUnmoved = () => {
        // The new selection can render after the command promise settles, so
        // clear the pending edit on the next task rather than inline.
        window.setTimeout(() => {
          if (threadIdRef.current === sourceThreadId) {
            branchDraftTransferRef.current = null;
          }
        }, 0);
      };
      if (outcome) {
        void outcome.then(clearIfUnmoved, clearIfUnmoved);
      } else {
        clearIfUnmoved();
      }
    },
    [onStartThread, threadId],
  );
  useEffect(() => {
    const transfer = branchDraftTransferRef.current;
    if (!transfer) {
      return;
    }
    if (threadId === null || threadId === transfer.sourceThreadId) {
      return;
    }
    composerInputsRef.current.set(threadId, transfer.input);
    if (transfer.sourceThreadId === null) {
      draftComposerInputRef.current = undefined;
    } else {
      composerInputsRef.current.delete(transfer.sourceThreadId);
      clearThreadDraft(transfer.sourceThreadId);
    }
    writeThreadInput(threadId, transfer.input);
    branchDraftTransferRef.current = null;
  }, [threadId]);
  // The workspace stays mounted across a host's thread switch, so the inline
  // title edit, the in-flight stop and the resolution history reset with the
  // selected thread.
  useEffect(() => {
    setStopRequest(null);
    setStopNotice(false);
    setTitleDraft(null);
    setOpenSubagentId(null);
    setResolvedApprovals([]);
    setQuestionErrors({});
    setContextOpen(false);
  }, [threadId]);

  // The narrow context overlay joins the shared non-modal Escape stack.
  useEscapeDismiss(contextOpen, () => setContextOpen(false));

  useEffect(() => {
    const resolutions = approvals.filter(
      (approval) => approval.status !== "pending",
    );
    if (resolutions.length === 0) {
      return;
    }
    setResolvedApprovals((current) => {
      const byId = new Map(
        current.map((approval) => [approval.approval_id, approval] as const),
      );
      for (const approval of resolutions) {
        byId.set(approval.approval_id, approval);
      }
      return [...byId.values()];
    });
  }, [approvals]);

  const timelineApprovals = useMemo(() => {
    const liveIds = new Set(approvals.map((approval) => approval.approval_id));
    const cached = resolvedApprovals.filter(
      (approval) => !liveIds.has(approval.approval_id),
    );
    return cached.length > 0 ? [...approvals, ...cached] : approvals;
  }, [approvals, resolvedApprovals]);

  // A child-run approval belongs to its run's pane and the global inbox, never
  // to the parent thread's inline path or sticky question panel.
  const parentApprovals = useMemo(
    () => timelineApprovals.filter((approval) => !approval.subagent_id),
    [timelineApprovals],
  );

  /** The conversation's current todo list, written by its planning tool. */
  const sessionTodos = useMemo(
    () => latestSessionTodos(turns, hotToolsSnapshot),
    [turns, hotToolsSnapshot],
  );

  /** The conversation's markdown deliverables, newest first. */
  const projectRootPath = useMemo(
    () =>
      projectId && projectId !== NO_PROJECT_ID
        ? (projects?.find((project) => project.project_id === projectId)
            ?.root_path ?? null)
        : null,
    [projectId, projects],
  );
  const workspaceRoots = useMemo(() => {
    const roots = [workspace?.worktree_path, projectRootPath].filter(
      (root): root is string => typeof root === "string" && root.trim() !== "",
    );
    return roots;
  }, [workspace?.worktree_path, projectRootPath]);
  const sessionArtifacts = useMemo(
    () =>
      latestSessionArtifacts(
        turns,
        hotToolsSnapshot,
        workspaceRoots,
        subagents,
      ),
    [turns, hotToolsSnapshot, workspaceRoots, subagents],
  );

  /** Pending questions answer from the panel above the composer only. */
  const pendingQuestions = parentApprovals.filter(
    (approval) =>
      approval.kind === "user_input_question" && approval.status === "pending",
  );

  /**
   * Sends one answer on the thread's command channel. A rejected answer stays
   * on the panel with the host's message instead of clearing the question.
   */
  const respondToQuestion = (
    approval: Approval,
    decision: ApprovalDecision,
  ) => {
    void (async () => {
      try {
        const result = await onCommand?.({
          method: "approval_respond",
          thread_id: approval.thread_id,
          approval_id: approval.approval_id,
          decision,
        });
        const message = approvalFailureMessage(result, t);
        setQuestionErrors((current) => {
          if (message === null) {
            if (!(approval.approval_id in current)) {
              return current;
            }
            const next = { ...current };
            delete next[approval.approval_id];
            return next;
          }
          return { ...current, [approval.approval_id]: message };
        });
      } catch (error) {
        const message =
          error instanceof Error && error.message
            ? error.message
            : t("The answer could not be sent.");
        setQuestionErrors((current) => ({
          ...current,
          [approval.approval_id]: message,
        }));
      }
    })();
  };

  // The hidden "No Project" space may hold no thread yet, but its composer
  // project control must stay reachable so the operator can pick a project or
  // start composing before the first thread exists. The draft starts from the
  // last-used posture the host can still offer.
  const resolvedDefaults = resolveComposerDefaults(
    composerDefaults,
    descriptor?.available_providers ?? [],
  );
  const draftThread: Thread = {
    thread_id: "",
    project_id: selectedProjectId ?? "",
    workspace_id: "",
    title: "",
    status: "idle",
    provider: resolvedDefaults.providerId,
    provider_session_id: null,
    model: resolvedDefaults.modelId,
    reasoning_effort: resolvedDefaults.reasoningEffort,
    permission_mode: resolvedDefaults.permissionMode,
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 0,
  };

  const draftWorkspaceRoot = useMemo(
    () =>
      selectedProjectId && selectedProjectId !== NO_PROJECT_ID
        ? (projects?.find((project) => project.project_id === selectedProjectId)
            ?.root_path ?? null)
        : null,
    [projects, selectedProjectId],
  );
  const draftAccessScope = useMemo<SessionAccessScope>(
    () => ({
      thread_id: "",
      workspace_root: draftWorkspaceRoot,
      isolation_mode: "strict",
      ssh_agent_access: draftCapabilities.includes("signing"),
      capabilities: draftCapabilities,
      policy_epoch: draftPathGrants.length,
      grants: draftPathGrants,
    }),
    [draftCapabilities, draftPathGrants, draftWorkspaceRoot],
  );
  /** Attaches the draft's local pre-authorizations to the created thread. */
  const submitDraft = (
    draft: ComposerDraft,
  ): ReturnType<typeof onComposerSubmit> => {
    const hasInheritedDefaults =
      (hostAccessDefaults?.grants.length ?? 0) +
        (hostAccessDefaults?.capabilities.length ?? 0) >
      0;
    const enriched: ComposerDraft = {
      ...draft,
      // Presence is the explicit desired scope even when empty, but only when
      // the host seeded defaults and removals must travel as arrays. Untouched
      // drafts on hosts without defaults keep the old wire shape so older
      // hosts without scope commands still accept the submission.
      ...(hasInheritedDefaults || draftPathGrants.length > 0
        ? {
            draftPathGrants: draftPathGrants.map((grant) => ({
              path: grant.canonical_path,
              access_mode: grant.access_mode,
              source: grant.source,
            })),
          }
        : {}),
      ...(hasInheritedDefaults || draftCapabilities.length > 0
        ? { draftCapabilities: [...draftCapabilities] }
        : {}),
      ...(draftCapabilities.includes("signing")
        ? { draftSshAgentAccess: true }
        : {}),
    };
    const clearLocalDraft = (
      accepted: Awaited<ReturnType<typeof onComposerSubmit>>,
    ) => {
      if (accepted !== false) {
        applyDraftDefaults();
        draftScopeTouchedRef.current = false;
      }
      return accepted;
    };
    const outcome = onComposerSubmit(enriched);
    return outcome instanceof Promise
      ? outcome.then(clearLocalDraft)
      : clearLocalDraft(outcome);
  };

  // A turn is in flight while the thread reports one or carries a live turn.
  // Computed before the draft branch so the stop-notice effects below share it.
  const running = Boolean(
    activeTurn ||
      thread?.status === "working" ||
      thread?.status === "preparing" ||
      thread?.status === "waiting_approval",
  );
  // A provider without in-turn steering turns promotion into an interrupt and restart, so the
  // queue action names that destructive effect instead of advertising a send-into-turn merge.
  const activeProviderSupportsSteering = descriptor?.available_providers.find(
    (provider) => provider.provider_id === thread?.provider,
  )?.capabilities.supports_active_steering;
  const runningSubagents = subagents.filter(
    (run) => run.status === "running",
  ).length;
  const accessThreadId = thread?.thread_id ?? null;
  const accessScopeRef = useRef(accessScope);
  accessScopeRef.current = accessScope;
  const runAccessCommand = (command: Record<string, unknown>) =>
    Promise.resolve(onCommand(command));
  const preflightPath = useCallback(
    async (path: string, provider?: string): Promise<PathPreflightResult> => {
      const currentScope = accessScopeRef.current;
      const localFailureResult = (): PathPreflightResult => {
        const grants =
          accessThreadId === null
            ? draftPathGrants
            : (currentScope?.grants ?? []);
        const workspaceRoot =
          accessThreadId === null
            ? draftWorkspaceRoot
            : (currentScope?.workspace_root ?? null);
        const local = localPathVerdict(path, grants, workspaceRoot);
        if (local.verdict === "already") {
          return {
            requested_path: path,
            canonical_path: local.canonical,
            allowed: true,
            is_directory: false,
            rule: "already_covered",
            reason: null,
          };
        }
        if (local.verdict === "blocked") {
          return {
            requested_path: path,
            canonical_path: local.canonical,
            allowed: false,
            is_directory: false,
            rule: "blocked",
            reason: local.reason,
          };
        }
        return {
          requested_path: path,
          canonical_path: null,
          allowed: false,
          is_directory: false,
          rule: "blocked",
          reason: "Host preflight failed",
        };
      };
      let result: unknown;
      try {
        const selectedProvider = provider?.trim();
        result = await Promise.resolve(
          onCommandRef.current({
            method: "path_preflight_check",
            thread_id: accessThreadId,
            ...(accessThreadId !== null && selectedProvider
              ? { provider: selectedProvider }
              : {}),
            path,
          }),
        );
      } catch {
        return localFailureResult();
      }
      const record =
        typeof result === "object" && result !== null
          ? (result as Record<string, unknown>)
          : null;
      const payload =
        record &&
        "data" in record &&
        record.data !== null &&
        record.data !== undefined
          ? record.data
          : record;
      if (
        record?.ok !== false &&
        payload &&
        typeof payload === "object" &&
        "allowed" in (payload as Record<string, unknown>) &&
        "requested_path" in (payload as Record<string, unknown>)
      ) {
        const preflight = payload as PathPreflightResult;
        return accessThreadId === null
          ? reconcilePreflightWithScope(
              preflight,
              path,
              draftPathGrants,
              draftWorkspaceRoot,
            )
          : preflight;
      }
      return localFailureResult();
    },
    [accessThreadId, draftPathGrants, draftWorkspaceRoot],
  );
  const addPathGrant = async (
    path: string,
    accessMode: PathAccessMode,
    source: PathGrantSource,
  ) => {
    if (accessThreadId === null) {
      const result = await preflightPath(path);
      const verdict = verdictFromPreflight(result, path);
      if (verdict.verdict === "blocked") {
        return;
      }
      const canonical = result.canonical_path ?? null;
      if (canonical === null) {
        return;
      }
      const hasExact = draftPathGrants.some(
        (grant) => grant.canonical_path === canonical,
      );
      if (verdict.verdict === "already" && !hasExact && !result.is_directory) {
        return;
      }
      const now = Math.floor(Date.now() / 1000);
      draftScopeTouchedRef.current = true;
      setDraftPathGrants((current) => {
        const existing = current.find(
          (grant) => grant.canonical_path === canonical,
        );
        if (existing) {
          return current.map((grant) =>
            grant.grant_id === existing.grant_id
              ? {
                  ...grant,
                  access_mode: accessMode,
                  source,
                  updated_at: now,
                }
              : grant,
          );
        }
        return [
          ...current,
          {
            grant_id: `draft:${canonical}`,
            canonical_path: canonical,
            is_directory: result.is_directory,
            access_mode: accessMode,
            scope: "session",
            source,
            source_turn_id: null,
            policy_epoch: 0,
            created_at: now,
            updated_at: now,
          },
        ];
      });
      return;
    }
    return runAccessCommand({
      method: "thread_path_grant_add",
      thread_id: accessThreadId,
      path,
      access_mode: accessMode,
      scope: "session",
      source,
    });
  };
  const updatePathGrantMode = (grantId: string, accessMode: PathAccessMode) => {
    if (accessThreadId === null) {
      const now = Math.floor(Date.now() / 1000);
      draftScopeTouchedRef.current = true;
      setDraftPathGrants((current) =>
        current.map((grant) =>
          grant.grant_id === grantId
            ? { ...grant, access_mode: accessMode, updated_at: now }
            : grant,
        ),
      );
      return Promise.resolve();
    }
    return runAccessCommand({
      method: "thread_path_grant_update_mode",
      thread_id: accessThreadId,
      grant_id: grantId,
      access_mode: accessMode,
    });
  };
  const revokePathGrant = (grantId: string) => {
    if (accessThreadId === null) {
      draftScopeTouchedRef.current = true;
      setDraftPathGrants((current) =>
        current.filter((grant) => grant.grant_id !== grantId),
      );
      return Promise.resolve();
    }
    return runAccessCommand({
      method: "thread_path_grant_revoke",
      thread_id: accessThreadId,
      grant_id: grantId,
    });
  };
  const setCapabilityAccess = (
    capability: SessionCapability,
    enabled: boolean,
  ) => {
    if (accessThreadId === null) {
      draftScopeTouchedRef.current = true;
      setDraftCapabilities((current) =>
        toggleSessionCapability(current, capability, enabled),
      );
      return Promise.resolve();
    }
    const next = toggleSessionCapability(
      scopeSessionCapabilities(accessScope),
      capability,
      enabled,
    );
    return runAccessCommand({
      method: "thread_isolation_update",
      thread_id: accessThreadId,
      capabilities: next,
    });
  };
  const setIsolationMode = (mode: SessionIsolationMode) =>
    runAccessCommand({
      method: "thread_isolation_update",
      thread_id: accessThreadId ?? "",
      isolation_mode: mode,
    });
  const setAccessScopeAsDefault = async (
    input: SetAccessScopeDefaultInput,
  ): Promise<SetAccessScopeDefaultResult> => {
    if (!onUpdateHostAccessDefaults) {
      return { ok: false, error: t("Save failed") };
    }
    try {
      return await onUpdateHostAccessDefaults(input);
    } catch (error) {
      return {
        ok: false,
        error:
          error instanceof Error && error.message
            ? error.message
            : t("Save failed"),
      };
    }
  };
  const resetAccessScopeToDefaults = async () => {
    if (accessThreadId === null) {
      applyDraftDefaults();
      draftScopeTouchedRef.current = false;
      return;
    }
    if (!hostAccessDefaults) {
      return;
    }
    const send = (command: Record<string, unknown>) =>
      Promise.resolve()
        .then(() => onCommand(command))
        .catch(() => undefined);
    const currentGrants = accessScope?.grants ?? [];
    const defaultsByPath = new Map(
      hostAccessDefaults.grants.map((grant) => [grant.canonical_path, grant]),
    );
    for (const grant of currentGrants) {
      const target = defaultsByPath.get(grant.canonical_path);
      if (!target) {
        await send({
          method: "thread_path_grant_revoke",
          thread_id: accessThreadId,
          grant_id: grant.grant_id,
        });
        continue;
      }
      if (target.access_mode !== grant.access_mode) {
        await send({
          method: "thread_path_grant_update_mode",
          thread_id: accessThreadId,
          grant_id: grant.grant_id,
          access_mode: target.access_mode,
        });
      }
    }
    const currentPaths = new Set(
      currentGrants.map((grant) => grant.canonical_path),
    );
    for (const grant of hostAccessDefaults.grants) {
      if (currentPaths.has(grant.canonical_path)) {
        continue;
      }
      await send({
        method: "thread_path_grant_add",
        thread_id: accessThreadId,
        path: grant.canonical_path,
        access_mode: grant.access_mode,
        scope: "session",
        source: "pre_grant_panel",
      });
    }
    await send({
      method: "thread_isolation_update",
      thread_id: accessThreadId,
      capabilities: normalizeSessionCapabilities(
        hostAccessDefaults.capabilities,
      ),
    });
  };
  const capabilities = descriptor?.capabilities;
  const sandboxDegraded =
    capabilities?.workspace_isolation === true &&
    (capabilities.sandbox_backend === "degraded" ||
      capabilities.sandbox_backend === "disabled");
  const isolationDisabled =
    accessScope?.isolation_mode === "unrestricted_override";

  // The primary stop is the reader's own outcome: once the cancelled turn is
  // gone and nothing runs any more, one line above the composer says so until
  // the next accepted send. A hold-queue cancel never records a stop request.
  useEffect(() => {
    if (!stopRequest || stopRequest.threadId !== thread?.thread_id) {
      return;
    }
    // Still stopping the requested turn.
    if (activeTurn && activeTurn.turn_id === stopRequest.turnId) {
      return;
    }
    // The queue already started another turn, so the stop has landed and that
    // turn's own outcome owns whatever comes next.
    if (activeTurn) {
      setStopRequest(null);
      return;
    }
    if (running) {
      return;
    }
    setStopNotice(true);
    setStopRequest(null);
  }, [activeTurn, running, stopRequest, thread?.thread_id]);

  // A notice describes one finished turn, so it never sits above a thread that
  // is running again.
  useEffect(() => {
    if (running) {
      setStopNotice(false);
    }
  }, [running]);

  if (!thread) {
    const showDraftComposer = selectedProjectId !== null;
    const hasProjects = (projects ?? []).length > 0;
    const draftProjectName = resolveWelcomeProjectName(
      selectedProjectId,
      projectName,
      projects,
    );
    // The hidden space must exist before a thread can bind it, and App owns
    // that ensure; the start request follows it because a `thread_create` that
    // reaches the host first is rejected for a project row that does not exist
    // yet. A failed ensure starts nothing, and App already surfaced its error.
    const startInNoProject = async () => {
      let ensured: unknown;
      try {
        ensured = await onSelectNoProject?.();
      } catch {
        return;
      }
      if (ensured === false) {
        return;
      }
      onStartThread?.("auto", NO_PROJECT_ID);
    };
    return (
      <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col">
        <section
          aria-label={t("Thread workspace")}
          className="flex h-full min-h-0 min-w-0 flex-1 flex-col"
        >
          {projectName || macTitlebar ? (
            <div
              className="flex items-center gap-1.5 border-b border-border py-2 pr-4 pl-2"
              data-tauri-drag-region={macTitlebar ? "deep" : undefined}
              style={macTitlebarInset ? { paddingLeft: "88px" } : undefined}
            >
              {projectName ? (
                <HeaderProjectEntry
                  projectId={projectId}
                  projectName={projectName}
                  onNewThreadInProject={onNewThreadInProject}
                />
              ) : null}
              <span className="min-w-0 truncate text-sm font-semibold">
                {t("New thread")}
              </span>
              {selectedProjectId !== null &&
              selectedProjectId !== NO_PROJECT_ID ? (
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label={t("Files")}
                  aria-expanded={filesOpen}
                  title={t("Files")}
                  className="ml-auto shrink-0"
                  onClick={onToggleFiles ?? onToggleReview}
                >
                  <FolderTree aria-hidden="true" className="size-3.5" />
                </Button>
              ) : null}
            </div>
          ) : null}
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-5 px-6 text-center">
            <img
              src="/favicon.svg"
              alt={t("Braid")}
              className="size-20 shrink-0 invert opacity-80 sm:size-24"
            />
            <p className="max-w-2xl text-2xl font-semibold tracking-tight text-foreground sm:text-3xl">
              {draftProjectName
                ? t("What should we build in {project}?", {
                    project: draftProjectName,
                  })
                : t("Hey, what should we build today?")}
            </p>
            <p className="max-w-md text-base text-muted-foreground">
              {draftProjectName
                ? t(
                    "Describe the task below and the agent will work in this project.",
                  )
                : t(
                    "Choose a project, describe the task, and let the agents work.",
                  )}
            </p>
            {draftProjectName ? null : (
              <div className="flex flex-wrap items-center justify-center gap-2">
                {onOpenProjectPicker ? (
                  <Button onClick={() => onOpenProjectPicker()}>
                    <FolderOpen aria-hidden="true" className="size-4" />
                    {t("Choose project")}
                  </Button>
                ) : onNewProject ? (
                  <Button onClick={() => onNewProject()}>
                    {t("Add project")}
                  </Button>
                ) : null}
                {!hasProjects && onSelectNoProject ? (
                  <Button
                    variant="secondary"
                    aria-label={t("No Project")}
                    onClick={() => void startInNoProject()}
                  >
                    <ScratchProjectIcon className="size-4" />
                    {t("No Project")}
                  </Button>
                ) : null}
              </div>
            )}
          </div>
          {showDraftComposer ? (
            <div
              className={cn(
                "isolate shrink-0 px-3 pt-2 pb-3 sm:px-4",
                // The snow cap reaches ~12px above the card, so the effect
                // widens the gap in front of the card instead of letting the
                // cap and the snowfall sit on the conversation above it.
                seasonalEffects !== false && "pt-6",
              )}
            >
              <Composer
                // Re-targeting the draft (the New Thread picker) remounts it, so
                // the new conversation still opens with the caret in the field.
                key={`draft:${draftThread.project_id}`}
                thread={draftThread}
                descriptor={descriptor}
                running={false}
                focusOnMount
                branchName={draftBranch}
                repositoryAvailable={repositoryAvailable}
                projectBranches={projectBranches}
                projectBranchesFetching={projectBranchesFetching}
                projectBranchesError={projectBranchesError}
                onRefreshProjectBranches={onRefreshProjectBranches}
                onSubmit={submitDraft}
                onUploadAttachment={onUploadAttachment}
                onGetAttachment={onGetAttachment}
                hosts={hosts}
                activeHostId={activeHostId}
                onSelectHost={onSelectHost}
                onToggleHosts={onToggleHosts}
                hostsOpen={hostsOpen}
                onCloseHosts={onCloseHosts}
                hostSwitcher={hostSwitcher}
                pendingApprovals={pendingApprovals}
                projects={projects}
                selectedProjectId={selectedProjectId}
                onSelectProject={onSelectProject}
                onSelectNoProject={onSelectNoProject}
                onNewProject={onNewProject}
                onStartThread={startThreadWithDraft}
                favoriteModels={favoriteModels}
                onToggleFavoriteModel={onToggleFavoriteModel}
                onRefreshProviders={onRefreshProviders}
                onLoadAgentExtensions={onLoadAgentExtensions}
                defaults={resolvedDefaults}
                adoptDefaultsOnChange
                restorePosture={false}
                onDefaultsChange={onComposerDefaultsChange}
                initialInput={initialComposerInput}
                onInputChange={rememberComposerInput}
                seasonalEffects={seasonalEffects}
                onDisableSeasonalEffects={onDisableSeasonalEffects}
                accessScope={draftAccessScope}
                quickPresets={quickPresets}
                onQuickPresetsNeeded={requestQuickPresets}
                onAddPathGrant={addPathGrant}
                onUpdatePathGrantMode={updatePathGrantMode}
                onRevokePathGrant={revokePathGrant}
                onSetCapability={setCapabilityAccess}
                hostAccessDefaults={hostAccessDefaults}
                onSetAccessScopeAsDefault={setAccessScopeAsDefault}
                onResetAccessScopeToDefaults={resetAccessScopeToDefaults}
                onPreflightPath={preflightPath}
                onPickExternalPath={onPickExternalPath}
              />
            </div>
          ) : null}
        </section>
      </div>
    );
  }

  const welcomeProjectName = resolveWelcomeProjectName(
    thread.project_id,
    projectName,
    projects,
  );
  // A conversation still at its starting point keeps the composer context bar;
  // any recorded turn, hot snapshot, queued turn, running state, approval or
  // activity means the conversation is underway and the bar steps aside.
  const isFreshThread =
    turns.length === 0 &&
    !hasHot &&
    queuedTurns.length === 0 &&
    !running &&
    approvals.length === 0 &&
    (activities ?? []).length === 0;
  // Every queued turn stays visible, including on an idle unheld thread whose
  // host is about to dispatch it; hiding the bar would strand the row.
  const queueVisible = queuedTurns.length > 0;
  const cleaned = workspace?.status === "cleaned";
  const selectedSubagent = openSubagentId
    ? subagents.find((run) => run.subagent_id === openSubagentId)
    : undefined;
  const selectedItems = openSubagentId
    ? (subagentItemsByRun[openSubagentId] ?? [])
    : [];
  // The timeline's 32px user-message rail renders only alongside committed
  // turns, so the composer reserves that same gutter only then and stays flush
  // with the message column in every other state.
  const hasCommittedTurns = turns.some(
    (turn) => turn.status !== "queued" && turn.rolled_back_at == null,
  );

  const cancelCommand = (holdQueue: boolean) => {
    if (!activeTurn) {
      return;
    }
    onCommand({
      method: "turn_cancel",
      thread_id: thread.thread_id,
      turn_id: activeTurn.turn_id,
      hold_queue: holdQueue,
    });
  };

  /**
   * Re-sends a failed turn's original prompt (text and attachments) as a new
   * turn through the composer's submission path, leaving the failed record
   * untouched.
   */
  const retryTurn = (turn: Turn) => {
    void submitAndRevealLatest({
      text: turn.user_message.text,
      provider: turn.provider,
      model: turn.model,
      reasoningEffort: turn.reasoning_effort ?? null,
      interactionMode: "normal",
      permissionMode: thread.permission_mode,
      dispatchMode: running ? "queue_after_active" : "start_immediately",
      deliveryIntent: running ? "explicit" : "auto",
      attachments: turn.user_message.attachments,
    });
  };

  // The composer's merged send/stop control owns the primary stop; the live
  // bar only keeps the hold-queue option once that stop is in flight.
  const stoppingActiveTurn = Boolean(
    activeTurn && stopRequest?.turnId === activeTurn.turn_id,
  );
  const stopActiveTurn = () => {
    if (!activeTurn) {
      return;
    }
    setStopRequest({ threadId: thread.thread_id, turnId: activeTurn.turn_id });
    cancelCommand(false);
  };

  const commitTitle = () => {
    if (titleDraft === null) {
      return;
    }
    cancellingTitleEdit.current = false;
    const next = titleDraft.trim();
    setTitleDraft(null);
    if (next && next !== thread.title) {
      onRenameThread?.(thread.thread_id, next);
    }
  };

  /** Starts the inline edit from a click on the title itself. */
  const beginTitleEdit = () => {
    if (!onRenameThread) {
      return;
    }
    cancellingTitleEdit.current = false;
    setTitleDraft(thread.title);
  };

  /**
   * Escape abandons the edit without a rename. The flag stops the following
   * blur from committing the draft it is about to clear.
   */
  const cancelTitleEdit = () => {
    cancellingTitleEdit.current = true;
    setTitleDraft(null);
  };

  /** A blur commits, except right after Escape already abandoned the edit. */
  const handleTitleBlur = () => {
    if (cancellingTitleEdit.current) {
      cancellingTitleEdit.current = false;
      return;
    }
    commitTitle();
  };

  // The card names the host the conversation runs on, preferring the managed
  // row's display name and falling back to the host descriptor.
  const contextHostName =
    hostName?.trim() ||
    descriptor?.display_name?.trim() ||
    hosts?.find((row) => row.hostId === activeHostId)?.displayName.trim() ||
    t("This host");
  // Standalone workspaces without a right-pane opener keep the inline child
  // pane, so the panel's rows fall back to the same local selection.
  const openSubagentFromPanel = onOpenSubagent
    ? (subagentId: string, title?: string) => {
        setContextOpen(false);
        onOpenSubagent(subagentId, title);
      }
    : (subagentId: string) => {
        setContextOpen(false);
        setOpenSubagentId(subagentId);
      };
  const openBackgroundTaskFromPanel = (taskId: string) => {
    setContextOpen(false);
    onOpenBackgroundTask?.(taskId);
  };
  /**
   * Stops one background task through the host's own per-task cancel, so the
   * running turn and every other task keep going; the panel only offers it on
   * a task the host marked cancellable.
   */
  const cancelBackgroundTaskFromPanel = (task: BackgroundTaskSummary) => {
    return onCommand({
      method: "background_task_cancel",
      thread_id: thread.thread_id,
      task_id: task.task_id,
    });
  };
  // The card's Changes block opens the same diff tab as the top-bar Review
  // toggle; closing the narrow popup keeps the right-hand panel visible.
  const openChangesFromPanel = () => {
    setContextOpen(false);
    if (onOpenDiff) {
      onOpenDiff();
      return;
    }
    onToggleReview();
  };

  const timelineProps: Omit<VirtualTimelineProps, "hot"> = {
    threadId: thread.thread_id,
    threadTitle: thread.title,
    scrollToBottomRequest: timelineBottomRequest,
    turns,
    hasOlderTurns,
    onLoadOlderTurns,
    approvals: parentApprovals,
    liveWorkFoldExpanded: liveWorkFoldExpanded[thread.thread_id],
    onLiveWorkFoldExpandedChange: (expanded) =>
      setLiveWorkFoldExpanded((current) => ({
        ...current,
        [thread.thread_id]: expanded,
      })),
    onCommand,
    onGetBlob,
    onGetWorkspaceFile,
    attachments,
    onGetAttachment,
    workspace,
    activities,
    subagents,
    subagentItemsByRun,
    projectRootPath,
    onOpenSubagent: openSubagentFromPanel,
    onFocusPendingQuestion: focusPendingQuestionPanel,
    onOpenDiff,
    onOpenFile,
    onOpenToolCall,
    onOpenBlob,
    onOpenAttachment,
    onCloseTerminal,
    onWatchTail: onWatchSetupTail,
    onOpenFork,
    onRetryTurn: retryTurn,
  };
  const timelineContent =
    store && hostId ? (
      <LiveThreadTimeline
        {...timelineProps}
        store={store}
        hostId={hostId}
        hotThreadId={hotThreadId}
      />
    ) : (
      <VirtualTimeline {...timelineProps} />
    );

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col">
      <section
        aria-label={t("Thread workspace")}
        className="@container flex h-full min-h-0 min-w-0 flex-1 flex-col"
      >
        <div
          className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-border py-2 pr-4 pl-2"
          data-tauri-drag-region={macTitlebar ? "deep" : undefined}
          style={macTitlebarInset ? { paddingLeft: "88px" } : undefined}
        >
          <div className="flex min-w-0 flex-1 basis-full items-center gap-1.5 min-[901px]:basis-auto">
            {projectName ? (
              <HeaderProjectEntry
                projectId={projectId}
                projectName={projectName}
                onNewThreadInProject={onNewThreadInProject}
              />
            ) : null}
            {titleDraft === null ? (
              <h1 className="min-w-0 shrink truncate text-sm font-semibold">
                {onRenameThread ? (
                  <button
                    type="button"
                    aria-label={t("Rename thread")}
                    title={t("Click to rename")}
                    onClick={beginTitleEdit}
                    className="block max-w-full truncate rounded-sm text-left transition-colors hover:text-foreground/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    {threadDisplayTitle(thread.title, t)}
                  </button>
                ) : (
                  threadDisplayTitle(thread.title, t)
                )}
              </h1>
            ) : (
              <input
                ref={titleInputRef}
                aria-label={t("Thread title")}
                className="h-7 min-w-0 flex-1 rounded-md border border-border bg-surface px-2 text-sm font-semibold text-foreground transition-colors hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-invalid:border-danger aria-invalid:focus-visible:outline-danger disabled:cursor-not-allowed disabled:opacity-45"
                value={titleDraft}
                onChange={(event) => setTitleDraft(event.target.value)}
                onBlur={handleTitleBlur}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    commitTitle();
                  } else if (event.key === "Escape") {
                    event.preventDefault();
                    cancelTitleEdit();
                  }
                }}
              />
            )}
          </div>
          <div className="ml-auto flex min-w-0 shrink-0 items-center gap-1 text-xs text-muted-foreground">
            <Button
              size="sm"
              variant="ghost"
              aria-label={t("Session context")}
              aria-expanded={contextOpen}
              title={t("Session context")}
              onClick={() => setContextOpen((open) => !open)}
              className="@min-[720px]:hidden"
            >
              <Info aria-hidden="true" className="size-3.5" />
            </Button>
            {hiddenSpace ? null : (
              <>
                {onToggleFiles ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-label={t("Files")}
                    aria-expanded={filesOpen}
                    title={t("Files")}
                    onClick={onToggleFiles}
                  >
                    <FolderTree aria-hidden="true" className="size-3.5" />
                  </Button>
                ) : null}
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label={t("Review")}
                  aria-expanded={reviewOpen}
                  title={t("Review")}
                  onClick={onToggleReview}
                >
                  <PanelRight aria-hidden="true" className="size-3.5" />
                </Button>
              </>
            )}
          </div>
        </div>

        {/*
         * The workspace is a size container: a wide one lays the context card
         * in a fixed right column beside the timeline, and a narrow one hides
         * the card in flow; the top bar's `Session context` button opens that
         * same card as a scrim-backed overlay over the conversation. Only the
         * timeline scrolls, and the composer row sits below this container at
         * the workspace's own width, so the context column can neither cover a
         * row nor shift the centred composer, and the mobile layout keeps its
         * single scroll owner.
         */}
        <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
          <div className="flex min-h-0 min-w-0 flex-1 flex-col @min-[720px]:flex-row">
            <div className="flex min-h-0 min-w-0 flex-1 flex-col">
              {isolationDisabled ? (
                <Card
                  className="mx-4 mt-2 border-danger/60 bg-danger-surface"
                  data-testid="isolation-disabled-banner"
                >
                  <CardHeader>
                    <CardTitle>{t("Workspace isolation disabled")}</CardTitle>
                  </CardHeader>
                  <CardContent className="flex flex-wrap items-center justify-between gap-3">
                    <span className="min-w-0 flex-1">
                      {t(
                        "This session's agent has full host filesystem access, including $HOME and other sessions.",
                      )}
                    </span>
                    <Button
                      size="sm"
                      className="shrink-0 whitespace-nowrap"
                      onClick={() => void setIsolationMode("strict")}
                    >
                      {t("Restore workspace isolation")}
                    </Button>
                  </CardContent>
                </Card>
              ) : sandboxDegraded ? (
                <Card
                  className="mx-4 mt-2 border-warning/60 bg-warning-surface"
                  data-testid="sandbox-degraded-banner"
                >
                  <CardHeader>
                    <CardTitle>{t("Sandbox degraded mode")}</CardTitle>
                  </CardHeader>
                  <CardContent>
                    {t(
                      "No OS sandbox engine is active on this host; only application-level path guards protect the workspace. Set fail_closed = true in config.toml to refuse unsandboxed turns.",
                    )}
                  </CardContent>
                </Card>
              ) : null}
              {thread.status === "interrupted" ? (
                <Card className="mx-4 mt-2 border-warning/60 bg-warning-surface">
                  <CardHeader>
                    <CardTitle>{t("Turn interrupted")}</CardTitle>
                  </CardHeader>
                  <CardContent>
                    {t(
                      "The host restarted while this turn was running. Braid tries to resume it automatically on restart; otherwise, send a new message to continue the thread.",
                    )}
                  </CardContent>
                </Card>
              ) : null}
              {thread.status === "auth_required" ? (
                <Card className="mx-4 mt-2 border-danger/60 bg-danger-surface">
                  <CardHeader>
                    <CardTitle>{t("Provider sign-in required")}</CardTitle>
                  </CardHeader>
                  <CardContent>
                    {t(
                      "Sign in to {provider} on the host, then retry the message.",
                      { provider: thread.provider },
                    )}
                  </CardContent>
                </Card>
              ) : null}
              {cleaned ? (
                <div className="mx-4 mt-2 flex flex-wrap items-center gap-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
                  <p className="min-w-0 flex-1">
                    {descriptor?.capabilities.supports_workspace_reopen === true
                      ? t(
                          "This cleaned workspace reopens on the next message. Its branch and conversation are kept; files left uncommitted when the checkout was removed are not restored.",
                        )
                      : t(
                          "This cleaned workspace is read-only. Its history and conversation-only rollback stay available.",
                        )}
                  </p>
                  {projectId &&
                  workspace &&
                  descriptor?.capabilities.supports_workspace_reopen ===
                    true ? (
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        void onCommand({
                          method: "workspace_reopen",
                          project_id: projectId,
                          workspace_id: workspace.workspace_id,
                        });
                      }}
                    >
                      {t("Reopen worktree")}
                    </Button>
                  ) : null}
                </div>
              ) : null}

              {!onOpenSubagent && openSubagentId ? (
                <SubagentPanel
                  threadId={thread.thread_id}
                  subagentId={openSubagentId}
                  run={selectedSubagent}
                  items={selectedItems}
                  approvals={timelineApprovals}
                  onClose={() => setOpenSubagentId(null)}
                  onCommand={onCommand}
                  onLoadHistory={onLoadSubagentHistory}
                  onGetBlob={onGetBlob}
                  workspace={workspace}
                  projectRootPath={projectRootPath}
                  onGetWorkspaceFile={onGetWorkspaceFile}
                  onOpenFile={onOpenFile}
                  onOpenDiff={onOpenDiff}
                  onOpenBlob={onOpenBlob}
                />
              ) : turns.length === 0 &&
                !hasHot &&
                approvals.length === 0 &&
                (activities ?? []).length === 0 ? (
                <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-4 px-6 text-center">
                  <img
                    src="/favicon.svg"
                    alt={t("Braid")}
                    className="size-20 shrink-0 invert opacity-80 sm:size-24"
                  />
                  <p className="max-w-2xl text-2xl font-medium tracking-tight text-foreground">
                    {welcomeProjectName
                      ? t("What should we build in {project}?", {
                          project: welcomeProjectName,
                        })
                      : t("Hey, what should we build today?")}
                  </p>
                  <p className="max-w-md text-base text-muted-foreground">
                    {welcomeProjectName
                      ? t(
                          "Describe the task below and the agent will work in this project.",
                        )
                      : t(
                          "Choose a project, describe the task, and let the agents work.",
                        )}
                  </p>
                </div>
              ) : (
                timelineContent
              )}
            </div>

            {contextOpen ? (
              <div
                data-session-context-backdrop
                aria-hidden="true"
                onClick={() => setContextOpen(false)}
                className="absolute inset-0 z-20 bg-scrim backdrop-blur-sm @min-[720px]:hidden"
              />
            ) : null}

            <div
              className={cn(
                "shrink-0",
                contextOpen
                  ? "absolute top-2 right-3 z-30 w-72 max-w-[calc(100%-1.5rem)] shadow-2xl"
                  : "hidden",
                // The wide card yields to the dynamic tab drawer so the drawer
                // owns the conversation's right edge; it stays mounted below
                // 720px for the narrow overlay and its disclosure state.
                !drawerOpen &&
                  "@min-[720px]:static @min-[720px]:z-auto @min-[720px]:block @min-[720px]:w-[256px] @min-[720px]:max-w-none @min-[720px]:shadow-none @min-[720px]:pt-3 @min-[720px]:pr-3",
                drawerOpen && "@min-[720px]:hidden",
              )}
            >
              <SessionContextPanel
                key={thread.thread_id}
                hostName={contextHostName}
                hostStatus={hostStatus}
                stepsLoading={stepsLoading}
                stepsStale={stepsStale}
                onRetrySteps={onRetrySteps}
                workspace={hiddenSpace ? null : workspace}
                changes={sessionChanges}
                onOpenChanges={openChangesFromPanel}
                remoteUrl={hiddenSpace ? null : remoteUrl}
                push={hiddenSpace ? null : sessionPush}
                todos={sessionTodos}
                artifacts={hiddenSpace ? undefined : sessionArtifacts}
                onOpenArtifact={(path) => {
                  setContextOpen(false);
                  onOpenFile?.(path);
                }}
                subagents={subagents}
                onOpenSubagent={openSubagentFromPanel}
                backgroundTasks={backgroundTasks}
                onOpenBackgroundTask={openBackgroundTaskFromPanel}
                onCancelBackgroundTask={cancelBackgroundTaskFromPanel}
              />
            </div>
          </div>
        </div>

        {!onOpenSubagent && openSubagentId ? null : (
          <div
            className={cn(
              "isolate shrink-0 px-3 pt-2 pb-3 sm:px-4",
              // The snow cap reaches ~12px above the card, so the effect
              // widens the gap in front of the card instead of letting the
              // cap and the snowfall sit on the last row of the conversation.
              seasonalEffects !== false && "pt-6",
              hasCommittedTurns && "pl-[2.75rem] sm:pl-12",
              // The session context column owns 256px on the right from the
              // 720px container width up, so the composer keeps that space to
              // stay centred on the message column rather than the full row.
              // The column yields to the dynamic tab drawer, so that reservation
              // drops and the composer fills the workspace while it is open.
              !drawerOpen && "@min-[720px]:pr-[17rem]",
            )}
          >
            {pendingQuestions.length > 0 ? (
              <div ref={pendingQuestionContainerRef}>
                {pendingQuestions.map((approval) => (
                  <PendingQuestionPanel
                    key={approval.approval_id}
                    approval={approval}
                    error={questionErrors[approval.approval_id] ?? null}
                    onRespond={(decision) =>
                      respondToQuestion(approval, decision)
                    }
                  />
                ))}
              </div>
            ) : null}
            {/* Queued turns render whenever they exist, including while the host
                dispatches or resumes an idle unheld queue. */}
            {queueVisible ? (
              <QueueBar
                thread={thread}
                queuedTurns={queuedTurns}
                onCommand={onCommand}
                onUploadAttachment={onUploadAttachment}
                onGetAttachment={onGetAttachment}
                onOpenAttachment={onOpenAttachment}
                attachments={attachments}
                supportsActiveSteering={activeProviderSupportsSteering}
                runningSubagents={runningSubagents}
              />
            ) : null}
            {stopNotice ? (
              <div
                role="status"
                className="mx-auto flex w-full max-w-3xl items-center justify-center gap-1.5 pb-2.5 text-xs text-muted-foreground"
              >
                <span className="font-medium text-foreground">
                  {t("Run interrupted")}
                </span>
                <span aria-hidden="true" className="text-border-strong">
                  ·
                </span>
                <span>{t("Stopped by user")}</span>
              </div>
            ) : null}
            <Composer
              key={thread.thread_id}
              thread={thread}
              descriptor={descriptor}
              running={running}
              focusOnMount={isUnstartedThread(thread, turns)}
              onStop={activeTurn ? stopActiveTurn : undefined}
              stopping={stoppingActiveTurn}
              onHoldQueue={activeTurn ? () => cancelCommand(true) : undefined}
              onSubmit={submitAndRevealLatest}
              workspace={workspace}
              hideContextBar={!isFreshThread}
              repositoryAvailable={repositoryAvailable}
              onToggleHosts={onToggleHosts}
              hostsOpen={hostsOpen}
              onCloseHosts={onCloseHosts}
              hostSwitcher={hostSwitcher}
              pendingApprovals={pendingApprovals}
              onUploadAttachment={onUploadAttachment}
              onGetAttachment={onGetAttachment}
              hosts={hosts}
              activeHostId={activeHostId}
              onSelectHost={onSelectHost}
              projects={projects}
              selectedProjectId={selectedProjectId}
              onSelectProject={onSelectProject}
              onSelectNoProject={onSelectNoProject}
              onNewProject={onNewProject}
              onStartThread={startThreadWithDraft}
              favoriteModels={favoriteModels}
              onToggleFavoriteModel={onToggleFavoriteModel}
              onRefreshProviders={onRefreshProviders}
              onLoadAgentExtensions={onLoadAgentExtensions}
              onDefaultsChange={onComposerDefaultsChange}
              initialInput={initialComposerInput}
              onInputChange={rememberComposerInput}
              seasonalEffects={seasonalEffects}
              // The floating dismissal control lives in the same band as the
              // queue bar and the pending-question panels; withholding it while
              // either is present keeps it off their rows. The Settings switch
              // still turns the effect off.
              onDisableSeasonalEffects={
                queueVisible || pendingQuestions.length > 0
                  ? undefined
                  : onDisableSeasonalEffects
              }
              accessScope={accessScope}
              quickPresets={quickPresets}
              onQuickPresetsNeeded={requestQuickPresets}
              onAddPathGrant={addPathGrant}
              onUpdatePathGrantMode={updatePathGrantMode}
              onRevokePathGrant={revokePathGrant}
              onSetCapability={setCapabilityAccess}
              onSetIsolationMode={setIsolationMode}
              hostAccessDefaults={hostAccessDefaults}
              onSetAccessScopeAsDefault={setAccessScopeAsDefault}
              onResetAccessScopeToDefaults={resetAccessScopeToDefaults}
              onPreflightPath={preflightPath}
              onPickExternalPath={onPickExternalPath}
            />
          </div>
        )}
      </section>
    </div>
  );
}
