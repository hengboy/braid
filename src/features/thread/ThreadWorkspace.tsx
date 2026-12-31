import {
  type BraidStoreApi,
  type BrowserClient,
  type ComposerDefaultPreferences,
  type ContextPanelItem,
  type FavoriteModelPreference,
  NO_PROJECT_ID,
} from "@braid/client-runtime";
import type {
  Activity,
  AgentExtensionList,
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamPolicy,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerHotSnapshot,
  AgentTeamWorkerReplyDecisionParams,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  Approval,
  ApprovalDecision,
  AttachmentInfo,
  BackgroundTaskSummary,
  FileSearchResponse,
  HostDescriptor,
  PluginSummary,
  Project,
  ProjectBranchesResponse,
  SubagentItem,
  SubagentSummary,
  Thread,
  ThreadArtifact,
  ThreadTeamMode,
  ToolCallProgress,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { FolderOpen, Info, Lock } from "lucide-react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useBraidSlice } from "@/app/use-braid-slice";
import type { OpenFileHandler } from "@/components/agentic/open-file";
import { PendingQuestionPanel } from "@/components/agentic/pending-question-panel";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog } from "@/components/ui/dialog";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import {
  type ComposerAnnotation,
  mergeComposerAnnotations,
  mergeComposerContexts,
} from "@/lib/composer-annotations";
import {
  mergeComposerAttachments,
  requestComposerInsert,
  subscribeComposerInsert,
} from "@/lib/composer-insert";
import { failureOf, isRejectedCommandResult } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { AgentSetupSummary } from "../agent-setup";
import type { BrowserTimelineNotice } from "../browser";
import type { HostConnectionStatus } from "../hosts";
import type { ActivePluginCommand } from "../plugins";
import type { ProviderQuotaHttp } from "../provider-quota";
import { AgentTeamWorkerPanel } from "./AgentTeamWorkerPanel";
import type { AgentTeamWorkerRelayRequest } from "./AgentTeamWorkerRow";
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
import { composerUserInputHistory } from "./composer-history";
import { resolveComposerDefaults } from "./composerDefaults";
import { PlaybookProgressBar } from "./PlaybookProgressBar";
import { activePlaybookRun } from "./playbooks";
import { QueueBar } from "./QueueBar";
import { SessionContextPanel } from "./SessionContextPanel";
import { SubagentPanel } from "./SubagentPanel";
import {
  artifactBaseName,
  cardDocumentSessionArtifacts,
  classifySessionArtifact,
  collectCardDocuments,
  latestWorkerArtifacts,
  type SessionArtifact,
  sameSessionArtifactPath,
} from "./session-artifacts";
import { latestSessionTodos } from "./session-todos";
import {
  ThreadActionsMenu,
  type ThreadCopyTarget,
  threadCopyValue,
} from "./ThreadActionsMenu";
import { ScratchProjectIcon } from "./thread-card-meta";
import { isUnstartedThread, threadDisplayTitle } from "./thread-sections";
import { useApprovalResponder } from "./use-approval-responder";
import { type PushPreviewSource, usePushPreview } from "./usePushPreview";
import {
  type SessionChangesSource,
  useSessionChanges,
} from "./useSessionChanges";
import { VirtualTimeline, type VirtualTimelineProps } from "./VirtualTimeline";

/** Maximum remembered unsent composer inputs across conversations. */
const MAX_COMPOSER_INPUTS = 24;
/** Maximum retained resolved approvals for the active thread's timeline. */
const MAX_RESOLVED_APPROVALS = 200;
const EMPTY_BROWSER_NOTICES: readonly BrowserTimelineNotice[] = [];

type WorkerEventState = {
  events: Record<string, AgentTeamWorkerEvent[]>;
  decisions: Record<string, AgentTeamWorkerDecision[]>;
};

const EMPTY_WORKER_EVENT_STATE: WorkerEventState = {
  events: {},
  decisions: {},
};

/** Groups one worker-event listing result by worker id. */
function partitionWorkerEventResult(result: unknown): WorkerEventState | null {
  if (!result || typeof result !== "object") {
    return null;
  }
  const record = result as { events?: unknown; decisions?: unknown };
  if (!Array.isArray(record.events) && !Array.isArray(record.decisions)) {
    return null;
  }
  const events: Record<string, AgentTeamWorkerEvent[]> = {};
  const decisions: Record<string, AgentTeamWorkerDecision[]> = {};
  for (const value of Array.isArray(record.events) ? record.events : []) {
    const event = value as AgentTeamWorkerEvent | null;
    if (
      !event ||
      typeof event !== "object" ||
      typeof event.worker_id !== "string"
    ) {
      continue;
    }
    let list = events[event.worker_id];
    if (!list) {
      list = [];
      events[event.worker_id] = list;
    }
    list.push(event);
  }
  for (const value of Array.isArray(record.decisions) ? record.decisions : []) {
    const decision = value as AgentTeamWorkerDecision | null;
    if (
      !decision ||
      typeof decision !== "object" ||
      typeof decision.worker_id !== "string"
    ) {
      continue;
    }
    let list = decisions[decision.worker_id];
    if (!list) {
      list = [];
      decisions[decision.worker_id] = list;
    }
    list.push(decision);
  }
  return { events, decisions };
}

/** Stores one composer input and evicts the least recently written thread. */
function rememberComposerInputEntry(
  map: Map<string, ComposerInputState>,
  threadId: string,
  input: ComposerInputState,
): void {
  map.delete(threadId);
  map.set(threadId, input);
  while (map.size > MAX_COMPOSER_INPUTS) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) {
      break;
    }
    map.delete(oldest);
  }
}

/** Whether the composer holds something the operator would notice losing. */
function hasComposerContent(input: ComposerInputState): boolean {
  return (
    input.text.trim() !== "" ||
    input.attachments.length > 0 ||
    input.selectedExtensions.length > 0 ||
    (input.annotations?.length ?? 0) > 0 ||
    (input.contexts?.length ?? 0) > 0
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
    ...(draft.selectedMentions
      ? { selectedMentions: draft.selectedMentions }
      : {}),
    ...(draft.annotations ? { annotations: draft.annotations } : {}),
    ...(draft.contexts ? { contexts: draft.contexts } : {}),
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

/** Non-interactive composer replacement shown while the active host is offline. */
function OfflineReadOnlyNotice() {
  const t = useT();
  return (
    <div
      role="status"
      data-testid="offline-readonly-notice"
      className="mx-auto flex w-full max-w-3xl items-center gap-2 rounded-card border border-border bg-surface-muted px-3 py-2 text-sm text-muted-foreground"
    >
      <Lock aria-hidden="true" className="size-4 shrink-0" />
      <span>
        {t(
          "Host is offline. This conversation is read-only; reconnect to continue.",
        )}
      </span>
    </div>
  );
}

/** Banner shown above the workspace body while the active host is offline. */
function OfflineReadOnlyBanner() {
  const t = useT();
  return (
    <div
      role="status"
      data-testid="offline-readonly-banner"
      className="mx-4 mt-2 flex items-center gap-2 rounded-md border border-warning/60 bg-warning-surface px-3 py-2 text-xs text-foreground"
    >
      <Lock aria-hidden="true" className="size-3.5 shrink-0 text-warning" />
      <p className="min-w-0 flex-1">
        {t("Host is offline. You are viewing cached conversations read-only.")}
      </p>
    </div>
  );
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
  /** Project origin remote URL; enables the session card's push preview read. */
  remoteUrl?: string | null;
  /**
   * Read-only source of the checkout's commits to push for the session card;
   * omitted keeps the Changes row from reading a Pushed state.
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
  /** Runs whose authoritative child history read already completed. */
  subagentHistoryCompleteByRun?: Record<string, true>;
  /** Agent Workers attached to this thread. */
  agentTeamWorkers?: AgentTeamWorkerSummary[];
  /** Structured worker turns keyed by worker id. */
  agentTeamWorkerTurns?: Record<string, AgentTeamWorkerTurn[]>;
  /** Live merged worker hot snapshots keyed by worker id. */
  agentTeamWorkerHotSnapshots?: Record<string, AgentTeamWorkerHotSnapshot>;
  /** Persisted thread artifacts of this thread. */
  threadArtifacts?: ThreadArtifact[];
  /** Reads one persisted thread artifact's Markdown body for inline preview. */
  onReadThreadArtifact?: (
    threadId: string,
    artifactId: string,
  ) => Promise<string>;
  /** Persisted Agent Team playbook runs of this thread. */
  playbookRuns?: AgentTeamPlaybookRun[];
  /** Effective Agent Team agent profiles offered by the composer. */
  agentTeamAgents?: readonly AgentTeamAgentProfile[];
  /** Agent Team playbooks offered by the composer and progress bar. */
  agentTeamPlaybooks?: readonly AgentTeamPlaybookDefinition[];
  /** Loads Agent Team agents when the caller has no ready list. */
  onLoadAgentTeamAgents?: () => Promise<readonly AgentTeamAgentProfile[]>;
  /** Loads Agent Team playbooks when the caller has no ready list. */
  onLoadAgentTeamPlaybooks?: () => Promise<
    readonly AgentTeamPlaybookDefinition[]
  >;
  /** Effective Agent Team policy of this thread. */
  agentTeamPolicy?: AgentTeamPolicy | null;
  /** Reads one Agent Worker's structured turns and live hot snapshot. */
  onLoadAgentTeamWorkerTurns?: (
    threadId: string,
    workerId: string,
  ) => Promise<unknown>;
  /** Reads one thread's Agent Worker progress and decision events. */
  onLoadAgentTeamWorkerEvents?: (
    threadId: string,
    workerId?: string,
  ) => Promise<unknown>;
  /** Answers one pending Worker escalation decision and resumes it. */
  onReplyWorkerDecision?: (
    params: AgentTeamWorkerReplyDecisionParams,
  ) => Promise<unknown> | unknown;
  /** Updates one built-in Agent Team role route from the composer. */
  onUpsertAgentTeamAgent?: (
    input: AgentTeamAgentUpsertInput,
  ) => Promise<unknown> | unknown;
  /** Opens Settings on the Agent Team category. */
  onOpenAgentTeamSettings?: () => void;
  /** Opens one Agent Worker conversation tab without replacing the timeline. */
  onOpenAgentTeamWorker?: (workerId: string, title?: string) => void;
  /** Opens one Agent Worker worktree diff tab. */
  onOpenAgentTeamDiff?: (
    threadId: string,
    workerId: string,
    title?: string,
  ) => void;
  /** Plugin summaries installed on the host; non-installed entries are ignored. */
  plugins?: readonly PluginSummary[];
  /** Plugin commands contributed to the thread actions surface. */
  pluginThreadActionCommands?: readonly ActivePluginCommand[];
  /** Invokes one thread-actions plugin command for the selected thread. */
  onPluginThreadAction?: (pluginKey: string, commandId: string) => void;
  /** Plugin commands contributed to the session context surface. */
  pluginSessionContextCommands?: readonly ActivePluginCommand[];
  /** Invokes one session-context plugin command for the selected thread. */
  onPluginSessionContextCommand?: (
    pluginKey: string,
    commandId: string,
  ) => void;
  /** Opens the Settings page of one installed plugin. */
  onOpenPluginSettings?: (plugin: PluginSummary) => void;
  /** Raw `@mention` tokens contributed by active plugins for the composer. */
  pluginComposerMentions?: readonly string[];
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
  /** Bounded file search for composer `@` file references. */
  onSearchFiles?: (query: string) => Promise<FileSearchResponse>;
  reviewOpen: boolean;
  onToggleReview: () => void;
  /**
   * Whether the right-hand dynamic tab drawer holds at least one tab. The
   * wide context column and the composer gutter yield to it; standalone
   * renders without a drawer keep the card.
   */
  drawerOpen?: boolean;
  /** Opens or toggles the Files dynamic tab. */
  onToggleFiles?: () => void;
  /** Whether the closed-panel workbench menu can offer the browser tab. */
  canOpenBrowser?: boolean;
  /** Whether the closed-panel workbench menu can offer the Files tab. */
  canOpenFiles?: boolean;
  /** Opens or focuses the browser tab from the closed-panel workbench menu. */
  onOpenBrowser?: () => void;
  /** Opens or focuses the Files tab from the closed-panel workbench menu. */
  onOpenFiles?: () => void;
  /** Active browser notices for this thread, rendered inline in the timeline. */
  browserNotices?: readonly BrowserTimelineNotice[];
  /** Browser client used by inline timeline browser notices. */
  browserClient?: BrowserClient | null;
  /** Opens the built-in browser focused on one browser session. */
  onOpenBrowserSession?: (sessionId: string, agent?: boolean) => void;
  /** Display name of the thread's project, shown in the workspace breadcrumb. */
  projectName?: string;
  /**
   * Id of the project the breadcrumb names, including the hidden No Project
   * space. The breadcrumb renders only when an id and a name are present.
   */
  projectId?: string | null;
  /** Root path of the project the breadcrumb names, shown in the copy values. */
  projectPath?: string;
  /** Context panel items the user hid; absent shows every section. */
  contextPanelHidden?: readonly ContextPanelItem[];
  /** Reports the next hidden set when the context panel customize popover changes it. */
  onContextPanelHiddenChange?: (hidden: ContextPanelItem[]) => void;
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
  /**
   * Whether the active host is offline; both composer regions become a
   * non-interactive read-only notice while the timeline stays visible.
   */
  offlineReadOnly?: boolean;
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
  /** Local-only official plan quota HTTP surface for the composer picker. */
  providerQuotaHttp?: ProviderQuotaHttp;
  providerQuotaLocalOnly?: boolean;
  /** Opens the Usage page from the picker's full-usage entry. */
  onOpenUsage?: () => void;
  /** Renames the thread; the header edits the title inline when supplied. */
  onRenameThread?: (threadId: string, title: string) => void;
  /** Pins the selected thread. */
  onPinThread?: (threadId: string) => void;
  /** Unpins the selected thread. */
  onUnpinThread?: (threadId: string) => void;
  /** Archives the selected thread. */
  onArchiveThread?: (threadId: string) => void;
  /** Unarchives the selected thread. */
  onUnarchiveThread?: (threadId: string) => void;
  /** Forks the selected thread into a new conversation. */
  onForkThread?: (threadId: string) => void;
  /** Deletes the selected thread after confirmation. */
  onDeleteThread?: (threadId: string) => void;
  /** Clears the selected thread's recorded merge conflict. */
  onDismissMergeConflict?: (threadId: string) => void;
  /** Opens the review tab, optionally focused on one changed file path. */
  onOpenDiff?: (path?: string | null) => void;
  /** Opens a workspace file in a dedicated right-pane file tab. */
  onOpenFile?: OpenFileHandler;
  /** Opens a child subagent run in a right-pane tab without replacing the timeline. */
  onOpenSubagent?: (subagentId: string, title?: string) => void;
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
  /** Persisted chord that undoes the last composer input batch. */
  composerUndoShortcut?: string;
  /** Whether the composer shows its seasonal snowfall, snow cap and frost. */
  seasonalEffects?: boolean;
  /** Persists the seasonal effect's dismissal from the composer corner control. */
  onDisableSeasonalEffects?: () => void;
  /** Opens the built-in browser to edit one pending annotation. */
  onEditAnnotation?: (annotation: ComposerAnnotation) => void;
  /** Whether the host's provider catalog has finished its initial probe. */
  providersSettled?: boolean;
  /** Workbench summary of the just-finished first-run agent setup. */
  agentSetupSummary?: AgentSetupSummary | null;
  /** Dismisses the first-run setup summary banner. */
  onDismissAgentSetupSummary?: () => void;
  /** Opens Settings on the Providers category for agent setup actions. */
  onOpenAgentSettings?: () => void;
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

/**
 * Project identity of the workspace top bar as a text breadcrumb: the project
 * name alone (no directory badge). A project with a known id and a click handler
 * becomes the sidebar `New Thread` entry point for that project.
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
            "inline-flex min-w-0 max-w-40 items-center rounded-sm transition-colors",
            "hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            label,
          )}
        >
          <span className="min-w-0 truncate">{projectName}</span>
        </button>
      ) : (
        <span
          className={cn("inline-flex min-w-0 max-w-40 items-center", label)}
        >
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
  subagentHistoryCompleteByRun = {},
  onLoadSubagentHistory,
  agentTeamWorkers = [],
  agentTeamWorkerTurns = {},
  agentTeamWorkerHotSnapshots = {},
  threadArtifacts = [],
  onReadThreadArtifact,
  playbookRuns = [],
  agentTeamAgents = [],
  agentTeamPlaybooks = [],
  onLoadAgentTeamAgents,
  onLoadAgentTeamPlaybooks,
  agentTeamPolicy = null,
  onLoadAgentTeamWorkerTurns,
  onLoadAgentTeamWorkerEvents,
  onReplyWorkerDecision,
  onUpsertAgentTeamAgent,
  onOpenAgentTeamSettings,
  onOpenAgentTeamWorker,
  onOpenAgentTeamDiff,
  plugins = [],
  pluginThreadActionCommands,
  onPluginThreadAction,
  pluginSessionContextCommands,
  onPluginSessionContextCommand,
  onOpenPluginSettings,
  pluginComposerMentions,
  backgroundTasks = [],
  onOpenBackgroundTask,
  attachments,
  onUploadAttachment,
  onGetAttachment,
  repositoryAvailable,
  onLoadAgentExtensions,
  onSearchFiles,
  onToggleReview,
  drawerOpen = false,
  onToggleFiles,
  canOpenBrowser,
  canOpenFiles,
  onOpenBrowser,
  onOpenFiles,
  browserNotices = EMPTY_BROWSER_NOTICES,
  browserClient = null,
  onOpenBrowserSession,
  projectName,
  projectId,
  projectPath,
  contextPanelHidden,
  onContextPanelHiddenChange,
  onNewThreadInProject,
  hosts,
  activeHostId,
  hostName,
  hostStatus,
  offlineReadOnly = false,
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
  providerQuotaHttp,
  providerQuotaLocalOnly,
  onOpenUsage,
  onRenameThread,
  onPinThread,
  onUnpinThread,
  onArchiveThread,
  onUnarchiveThread,
  onForkThread,
  onDeleteThread,
  onDismissMergeConflict,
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
  composerUndoShortcut,
  seasonalEffects,
  onDisableSeasonalEffects,
  onEditAnnotation,
  providersSettled = true,
  agentSetupSummary,
  onDismissAgentSetupSummary,
  onOpenAgentSettings,
}: ThreadWorkspaceProps) {
  const t = useT();
  const visibleAgentTeamWorkers = agentTeamWorkers;
  const visibleAgentTeamAgents = agentTeamAgents;
  const visibleAgentTeamPlaybooks = agentTeamPlaybooks;
  const visibleAgentTeamPolicy = agentTeamPolicy;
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
  /** Whether the delete confirmation dialog is open for the selected thread. */
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  /** Failure of the last thread-details copy, shown under the title bar. */
  const [copyError, setCopyError] = useState<string | null>(null);
  /** Child run whose pane replaces the parent timeline. */
  const [openSubagentId, setOpenSubagentId] = useState<string | null>(null);
  /** Agent Worker whose pane replaces the parent timeline in standalone mode. */
  const [openAgentTeamWorkerId, setOpenAgentTeamWorkerId] = useState<
    string | null
  >(null);
  /**
   * Resolutions already seen for this thread. A later snapshot that carries
   * only pending approvals must not erase an outcome the reader already saw.
   */
  const [resolvedApprovals, setResolvedApprovals] = useState<Approval[]>([]);
  /** Whether the narrow-window context overlay is open over the conversation. */
  const [contextOpen, setContextOpen] = useState(false);
  const [composerEpoch, setComposerEpoch] = useState(0);
  /** Requests the remounted composer take focus once after an insert request. */
  const [focusComposerOnMount, setFocusComposerOnMount] = useState(false);
  // The new composer instance takes focus from `focusOnMount` during its mount;
  // reset the flag right after so later remounts (thread switches) do not.
  useEffect(() => {
    setFocusComposerOnMount(false);
  }, [composerEpoch]);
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
  const focusPendingQuestionPanel = useCallback(() => {
    const container = pendingQuestionContainerRef.current;
    if (!container) {
      return;
    }
    container.scrollIntoView?.({ behavior: "smooth", block: "nearest" });
    const focusable =
      Array.from(
        container.querySelectorAll<HTMLElement>(
          "[data-questionnaire] textarea, [data-questionnaire] input, [data-questionnaire] button:not([disabled])",
        ),
      ).find((candidate) => !candidate.closest("[hidden]")) ??
      container.querySelector<HTMLElement>(
        '[data-question-panel-toggle][aria-expanded="false"]',
      ) ??
      container.querySelector<HTMLElement>(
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
  /** Host error reported for a question answer that was rejected. */
  const { errors: questionErrors, respond: respondToQuestion } =
    useApprovalResponder(onCommand, {
      fallback: "The answer could not be sent.",
      resetKey: threadId,
    });
  // The hidden "No Project" space binds no checkout, so the card names neither
  // a workspace nor live diff totals there.
  const hiddenSpace = thread?.project_id === NO_PROJECT_ID;
  const {
    status: changesStatus,
    totals: sessionChanges,
    retry: retrySessionChanges,
  } = useSessionChanges({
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
    if (offlineReadOnly) {
      return false;
    }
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
  /** Draft-composer submit path; offline hosts reject before reaching the host. */
  const submitComposer = (
    draft: ComposerDraft,
  ): ReturnType<typeof onComposerSubmit> =>
    offlineReadOnly ? false : onComposerSubmit(draft);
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
      rememberComposerInputEntry(composerInputsRef.current, threadId, input);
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
    rememberComposerInputEntry(
      composerInputsRef.current,
      threadId,
      transfer.input,
    );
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
    setConfirmingDelete(false);
    setCopyError(null);
    setOpenSubagentId(null);
    setOpenAgentTeamWorkerId(null);
    setResolvedApprovals([]);
    setContextOpen(false);
  }, [threadId]);

  const contextOverlayOpen = contextOpen && !drawerOpen;
  // Opening the dynamic workbench drawer hands it the conversation's right
  // edge, so it also dismisses and suppresses the narrow context overlay.
  useEffect(() => {
    if (drawerOpen) {
      setContextOpen(false);
    }
  }, [drawerOpen]);

  // The narrow context overlay joins the shared non-modal Escape stack.
  useEscapeDismiss(contextOverlayOpen, () => setContextOpen(false));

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
        byId.delete(approval.approval_id);
        byId.set(approval.approval_id, approval);
      }
      const merged = [...byId.values()];
      return merged.length > MAX_RESOLVED_APPROVALS
        ? merged.slice(merged.length - MAX_RESOLVED_APPROVALS)
        : merged;
    });
  }, [approvals]);

  const timelineApprovals = useMemo(() => {
    const liveIds = new Set(approvals.map((approval) => approval.approval_id));
    const cached = resolvedApprovals.filter(
      (approval) => !liveIds.has(approval.approval_id),
    );
    return cached.length > 0 ? [...approvals, ...cached] : approvals;
  }, [approvals, resolvedApprovals]);

  // A child-run or Agent Worker approval belongs to its run's pane, worker
  // card/panel and the global inbox, never to the parent thread's inline turn
  // path or sticky question panel.
  const parentApprovals = useMemo(
    () =>
      timelineApprovals.filter(
        (approval) => !approval.subagent_id && !approval.agent_team_worker_id,
      ),
    [timelineApprovals],
  );
  const workerApprovals = useMemo(
    () =>
      timelineApprovals.filter(
        (approval) => !approval.subagent_id && approval.agent_team_worker_id,
      ),
    [timelineApprovals],
  );

  /** The conversation's current todo list, written by its planning tool. */
  const sessionTodos = useMemo(
    () => latestSessionTodos(turns, hotToolsSnapshot),
    [turns, hotToolsSnapshot],
  );

  /** Prompts recalled with ArrowUp in the composer, oldest first. */
  const userInputHistory = useMemo(
    () => composerUserInputHistory(turns, queuedTurns),
    [turns, queuedTurns],
  );

  /** Project root path used to resolve worker changed-file documents. */
  const projectRootPath = useMemo(
    () =>
      projectId && projectId !== NO_PROJECT_ID
        ? (projects?.find((project) => project.project_id === projectId)
            ?.root_path ?? null)
        : null,
    [projectId, projects],
  );
  const sessionWorkingRoot = useMemo(() => {
    const root = workspace?.worktree_path?.trim() || projectRootPath?.trim();
    return root || null;
  }, [workspace?.worktree_path, projectRootPath]);
  const cardDocuments = useMemo(
    () => collectCardDocuments(turns, subagents),
    [turns, subagents],
  );
  /** Card document content already dispatched from this thread's turns. */
  const savedCardDocumentsRef = useRef<Record<string, Record<string, string>>>(
    {},
  );
  // Card-formatted replies are auto-temp-saved through the host; the host emits
  // `thread_artifact_updated` so there is no optimistic row. Unchanged content
  // is never re-sent, a failed send retries, and changed content sends again.
  useEffect(() => {
    if (!threadId || hiddenSpace || cardDocuments.length === 0) {
      return;
    }
    const savedByThread = savedCardDocumentsRef.current;
    const sentForThread = savedByThread[threadId] ?? {};
    savedByThread[threadId] = sentForThread;
    for (const document of cardDocuments) {
      if (sentForThread[document.turnId] === document.markdown) {
        continue;
      }
      sentForThread[document.turnId] = document.markdown;
      const forget = () => {
        const sent = savedByThread[threadId];
        if (sent && sent[document.turnId] === document.markdown) {
          delete sent[document.turnId];
        }
      };
      void (async () => {
        try {
          const result = await onCommand({
            method: "thread_artifact_save_document",
            thread_id: threadId,
            turn_id: document.turnId,
            title: document.title,
            kind: document.kind,
            markdown: document.markdown,
          });
          if (isRejectedCommandResult(result)) {
            forget();
          }
        } catch {
          forget();
        }
      })();
    }
  }, [cardDocuments, hiddenSpace, onCommand, threadId]);
  const sessionArtifacts = useMemo(
    () => cardDocumentSessionArtifacts(threadArtifacts),
    [threadArtifacts],
  );
  const workerDocumentArtifacts = useMemo(
    () => latestWorkerArtifacts(agentTeamWorkers, sessionWorkingRoot),
    [agentTeamWorkers, sessionWorkingRoot],
  );
  const workerArtifacts = useMemo(() => {
    const byWorker: Record<string, SessionArtifact | undefined> = {};
    for (const worker of agentTeamWorkers) {
      const match = workerDocumentArtifacts.find(
        (artifact) =>
          artifact.sourceWorkerId === worker.worker_id ||
          (worker.changed_files ?? []).some(
            (file) =>
              file.is_new === true &&
              sameSessionArtifactPath(file.path, artifact.path),
          ),
      );
      if (!match) {
        continue;
      }
      // Overlay the matching persisted row so the worker row Pin reflects the
      // stored pin and toggles it through `thread_artifact_set_pinned`.
      const persistedMatches = threadArtifacts.filter((artifact) =>
        sameSessionArtifactPath(artifact.path, match.path),
      );
      const persisted =
        persistedMatches.find(
          (artifact) => artifact.source === "agent_worker",
        ) ?? persistedMatches[0];
      byWorker[worker.worker_id] = persisted
        ? {
            ...match,
            id: persisted.artifact_id,
            title: persisted.title.trim() || match.title,
            kind: persisted.kind,
            source: persisted.source,
            sourceWorkerId: persisted.source_worker_id ?? match.sourceWorkerId,
            pinned: persisted.pinned === true,
            updatedAt: Math.max(
              persisted.updated_at ?? 0,
              persisted.created_at ?? 0,
            ),
            artifact: persisted,
            derived: false,
          }
        : match;
    }
    return byWorker;
  }, [agentTeamWorkers, threadArtifacts, workerDocumentArtifacts]);

  /** Pending questions answer from the panel above the composer only. */
  const pendingQuestions = parentApprovals.filter(
    (approval) =>
      approval.kind === "user_input_question" && approval.status === "pending",
  );

  // The hidden "No Project" space may hold no thread yet, but its composer
  // project control must stay reachable so the operator can pick a project or
  // start composing before the first thread exists. The draft starts from the
  // last-used posture the host can still offer.
  const resolvedDefaults = resolveComposerDefaults(
    composerDefaults,
    descriptor?.available_providers ?? [],
  );
  // Review notes can append a generated batch to this thread's composer
  // without remounting the workspace or losing attachments and posture.
  useEffect(() => {
    if (threadId === null) {
      return;
    }
    return subscribeComposerInsert((request) => {
      if (request.threadId !== threadId) {
        return;
      }
      const base =
        latestComposerInputRef.current ??
        composerInputsRef.current.get(threadId) ??
        initialComposerInput;
      const hasIncomingText = request.text.trim().length > 0;
      const current = base?.text?.trimEnd() ?? "";
      const nextText = hasIncomingText
        ? current
          ? `${current}\n\n${request.text}`
          : request.text
        : (base?.text ?? "");
      const baseAttachments = base?.attachments ?? [];
      const nextAttachments = request.attachments?.length
        ? mergeComposerAttachments(baseAttachments, request.attachments)
        : baseAttachments;
      const baseAnnotations = base?.annotations ?? [];
      const nextAnnotations = request.annotations?.length
        ? mergeComposerAnnotations(baseAnnotations, request.annotations)
        : baseAnnotations;
      const baseContexts = base?.contexts ?? [];
      const nextContexts = request.contexts?.length
        ? mergeComposerContexts(baseContexts, request.contexts)
        : baseContexts;
      const next: ComposerInputState = {
        text: nextText,
        attachments: nextAttachments,
        selectedExtensions: base?.selectedExtensions ?? [],
        selectedMentions: base?.selectedMentions ?? [],
        annotations: nextAnnotations,
        contexts: nextContexts,
        providerId: base?.providerId ?? resolvedDefaults.providerId,
        modelId: base?.modelId ?? resolvedDefaults.modelId,
        reasoningEffort:
          base?.reasoningEffort ?? resolvedDefaults.reasoningEffort ?? "",
        permissionMode: base?.permissionMode ?? resolvedDefaults.permissionMode,
      };
      latestComposerInputRef.current = next;
      rememberComposerInputEntry(composerInputsRef.current, threadId, next);
      writeThreadInput(threadId, next);
      if (request.focus === true) {
        setFocusComposerOnMount(true);
      }
      setComposerEpoch((value) => value + 1);
    });
  }, [initialComposerInput, resolvedDefaults, threadId]);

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

  const [workerEventState, setWorkerEventState] = useState<WorkerEventState>(
    EMPTY_WORKER_EVENT_STATE,
  );
  const workerEventSignature = agentTeamWorkers
    .map(
      (worker) =>
        `${worker.worker_id}:${worker.status}:${worker.progress_updated_at ?? ""}:${worker.pending_decision?.decision_id ?? ""}`,
    )
    .join("|");
  useEffect(() => {
    setWorkerEventState(EMPTY_WORKER_EVENT_STATE);
  }, [thread?.thread_id]);
  useEffect(() => {
    if (
      !onLoadAgentTeamWorkerEvents ||
      !thread?.thread_id ||
      agentTeamWorkers.length === 0
    ) {
      setWorkerEventState((current) =>
        current === EMPTY_WORKER_EVENT_STATE
          ? current
          : EMPTY_WORKER_EVENT_STATE,
      );
      return;
    }
    let active = true;
    void onLoadAgentTeamWorkerEvents(thread.thread_id)
      .then((result) => {
        if (!active) {
          return;
        }
        const next = partitionWorkerEventResult(result);
        if (next) {
          setWorkerEventState(next);
        }
      })
      .catch(() => {
        // Events stay optional; the timeline renders without them.
      });
    return () => {
      active = false;
    };
  }, [
    agentTeamWorkers.length,
    onLoadAgentTeamWorkerEvents,
    thread?.thread_id,
    workerEventSignature,
  ]);
  const orchestratorHandoff = useMemo(() => {
    if (thread?.team_mode !== "orchestrator") {
      return null;
    }
    const afterTurnId = thread.promoted_to_orchestrator_after_turn_id ?? "";
    const rounds = thread.promoted_discussion_rounds ?? 0;
    if (!afterTurnId || rounds <= 0) {
      return null;
    }
    return { rounds, afterTurnId };
  }, [
    thread?.team_mode,
    thread?.promoted_to_orchestrator_after_turn_id,
    thread?.promoted_discussion_rounds,
  ]);
  const planArtifact = useMemo(() => {
    const run =
      activePlaybookRun(playbookRuns) ??
      [...playbookRuns].sort(
        (left, right) =>
          right.updated_at - left.updated_at ||
          right.playbook_run_id.localeCompare(left.playbook_run_id),
      )[0] ??
      null;
    if (!run) {
      return null;
    }
    const stage = run.stages.find((entry) => entry.stage_id === "plan_confirm");
    const artifactId = stage?.plan_artifact_id?.trim();
    if (!artifactId) {
      return null;
    }
    const artifact = threadArtifacts.find(
      (entry) => entry.artifact_id === artifactId,
    );
    return {
      name: artifact ? artifactBaseName(artifact.path) : artifactId,
      path: artifact?.path ?? null,
    };
  }, [playbookRuns, threadArtifacts]);
  const planArtifactName = planArtifact?.name ?? null;
  const planArtifactPath = planArtifact?.path ?? null;

  const orchestratorAgent =
    visibleAgentTeamAgents.find((agent) => agent.agent_id === "orchestrator") ??
    null;
  /**
   * Switching a real thread to Orchestrator promotes it in place, starting the
   * workflow on the existing discussion when there is one, and switching back
   * to standard clears the team mode. Drafts have no thread id yet, so the
   * composer owns their selection.
   */
  const changeAgentTeamMode = async (
    mode: ThreadTeamMode,
  ): Promise<boolean> => {
    if (!thread?.thread_id) {
      return true;
    }
    try {
      let result: unknown;
      if (mode === "orchestrator") {
        const hasDiscussion = turns.some(
          (turn) => turn.status !== "queued" && turn.rolled_back_at == null,
        );
        result = await onCommand({
          method: "thread_promote_to_orchestrator",
          thread_id: thread.thread_id,
          provider: orchestratorAgent?.provider ?? null,
          model: orchestratorAgent?.model ?? null,
          reasoning_effort: orchestratorAgent?.reasoning_effort ?? null,
          message: null,
          start_workflow: hasDiscussion,
        });
      } else if (mode === "standard") {
        result = await onCommand({
          method: "thread_set_team_mode",
          thread_id: thread.thread_id,
          mode: "standard",
        });
      } else {
        return true;
      }
      return !(
        isRejectedCommandResult(result) || failureOf(result, t) !== null
      );
    } catch {
      return false;
    }
  };

  const availableProviders = descriptor?.available_providers ?? [];
  const noAgentReady =
    providersSettled !== false &&
    availableProviders.length > 0 &&
    !availableProviders.some(
      (provider) => provider.health.status === "ready",
    ) &&
    !availableProviders.some(
      (provider) => provider.health.status === "unknown",
    );
  const agentSetupBanners = (
    <>
      {noAgentReady ? (
        <div
          role="status"
          className="mx-4 mt-2 flex flex-wrap items-center justify-between gap-2 rounded-md border border-warning/60 bg-warning-surface px-3 py-2 text-xs text-foreground"
        >
          <span className="min-w-0 flex-1">
            {t("No agent is ready. Set one up in Settings → Providers.")}
          </span>
          {onOpenAgentSettings ? (
            <Button size="sm" variant="outline" onClick={onOpenAgentSettings}>
              {t("Open settings")}
            </Button>
          ) : null}
        </div>
      ) : null}
      {agentSetupSummary ? (
        <div
          role="status"
          className="mx-4 mt-2 flex items-start justify-between gap-3 rounded-md border border-success/60 bg-success-surface px-3 py-2 text-xs text-foreground"
        >
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <p className="font-medium text-success">
              {agentSetupSummary.providerName
                ? t(
                    "Setup complete — {agent} is ready and set as the default agent.",
                    { agent: agentSetupSummary.providerName },
                  )
                : t("Setup complete.")}
            </p>
            {agentSetupSummary.importedProjects > 0 ? (
              <p className="text-success">
                {t("Imported {projects} · {threads}", {
                  projects:
                    agentSetupSummary.importedProjects === 1
                      ? t("1 project")
                      : t("{count} projects", {
                          count: agentSetupSummary.importedProjects,
                        }),
                  threads:
                    agentSetupSummary.importedThreads === 1
                      ? t("1 thread")
                      : t("{count} threads", {
                          count: agentSetupSummary.importedThreads,
                        }),
                })}
              </p>
            ) : null}
          </div>
          {onDismissAgentSetupSummary ? (
            <Button
              size="sm"
              variant="ghost"
              onClick={onDismissAgentSetupSummary}
            >
              {t("Dismiss")}
            </Button>
          ) : null}
        </div>
      ) : null}
    </>
  );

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
              data-drag-region={macTitlebar ? "deep" : undefined}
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
            </div>
          ) : null}
          {offlineReadOnly ? <OfflineReadOnlyBanner /> : null}
          {agentSetupBanners}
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
                seasonalEffects !== false && !offlineReadOnly && "pt-6",
              )}
            >
              {offlineReadOnly ? (
                <OfflineReadOnlyNotice />
              ) : (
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
                  onSubmit={submitComposer}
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
                  providerQuotaHttp={providerQuotaHttp}
                  providerQuotaLocalOnly={providerQuotaLocalOnly}
                  quotaHostId={hostId}
                  onOpenUsage={onOpenUsage}
                  onLoadAgentExtensions={onLoadAgentExtensions}
                  agentTeamAgents={visibleAgentTeamAgents}
                  agentTeamPlaybooks={visibleAgentTeamPlaybooks}
                  agentTeamWorkers={visibleAgentTeamWorkers}
                  threadArtifacts={threadArtifacts}
                  onLoadAgentTeamAgents={onLoadAgentTeamAgents}
                  onLoadAgentTeamPlaybooks={onLoadAgentTeamPlaybooks}
                  teamMode={draftThread.team_mode ?? "standard"}
                  onTeamModeChange={changeAgentTeamMode}
                  onUpsertAgentTeamAgent={onUpsertAgentTeamAgent}
                  onOpenAgentTeamSettings={onOpenAgentTeamSettings}
                  onSearchFiles={onSearchFiles}
                  pluginMentions={pluginComposerMentions}
                  defaults={resolvedDefaults}
                  adoptDefaultsOnChange
                  restorePosture={false}
                  onDefaultsChange={onComposerDefaultsChange}
                  undoShortcut={composerUndoShortcut}
                  initialInput={initialComposerInput}
                  onInputChange={rememberComposerInput}
                  onEditAnnotation={onEditAnnotation}
                  seasonalEffects={seasonalEffects}
                  onDisableSeasonalEffects={onDisableSeasonalEffects}
                />
              )}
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
  const selectedAgentTeamWorker = openAgentTeamWorkerId
    ? agentTeamWorkers.find(
        (worker) => worker.worker_id === openAgentTeamWorkerId,
      )
    : undefined;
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
    if (offlineReadOnly) {
      return;
    }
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

  const archived =
    thread.archived_at !== null && thread.archived_at !== undefined;
  const pinned = thread.pinned_at !== null && thread.pinned_at !== undefined;
  const effectiveBranchName =
    workspace?.branch_name?.trim() || draftBranch?.trim() || null;
  const copyThreadValue = async (target: ThreadCopyTarget) => {
    const value = threadCopyValue({
      target,
      title: threadDisplayTitle(thread.title, t),
      threadId: thread.thread_id,
      branchName: effectiveBranchName,
      projectName: projectName ?? "",
      projectPath: projectPath ?? "",
    });
    try {
      await navigator.clipboard.writeText(value);
      setCopyError(null);
    } catch {
      setCopyError(t("Could not copy the thread details to the clipboard."));
    }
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
  const openAgentTeamWorkerFromPanel = onOpenAgentTeamWorker
    ? (workerId: string, title?: string) => {
        setContextOpen(false);
        onOpenAgentTeamWorker(workerId, title);
      }
    : (workerId: string) => {
        setContextOpen(false);
        setOpenAgentTeamWorkerId(workerId);
      };
  const prefillComposerFromRelay = (request: AgentTeamWorkerRelayRequest) => {
    setContextOpen(false);
    requestComposerInsert(
      thread.thread_id,
      request.text,
      undefined,
      undefined,
      undefined,
      { focus: true },
    );
  };
  const requestPlanRevision = () => {
    setContextOpen(false);
    requestComposerInsert(
      thread.thread_id,
      t("Please revise the current plan: "),
      undefined,
      undefined,
      undefined,
      { focus: true },
    );
  };
  const setArtifactPinned = (artifact: SessionArtifact, pinned: boolean) => {
    if (artifact.artifact?.artifact_id) {
      return onCommand({
        method: "thread_artifact_set_pinned",
        thread_id: thread.thread_id,
        artifact_id: artifact.artifact.artifact_id,
        pinned,
      });
    }
    return onCommand({
      method: "thread_artifact_upsert",
      thread_id: thread.thread_id,
      artifact_id: null,
      path: artifact.path,
      title: artifact.title ?? artifactBaseName(artifact.path),
      kind: artifact.kind ?? classifySessionArtifact(artifact.path),
      source: artifact.source ?? "card_document",
      source_worker_id: artifact.sourceWorkerId ?? null,
      pinned,
    });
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
    workerApprovals,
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
    agentTeamWorkers: visibleAgentTeamWorkers,
    projectRootPath,
    onOpenSubagent: openSubagentFromPanel,
    onOpenAgentTeamWorker: openAgentTeamWorkerFromPanel,
    onOpenAgentTeamDiff: onOpenAgentTeamDiff
      ? (workerId, title) =>
          onOpenAgentTeamDiff(thread.thread_id, workerId, title)
      : undefined,
    onPrefillComposer: prefillComposerFromRelay,
    onSetWorkerArtifactPinned: setArtifactPinned,
    workerArtifacts,
    workerEvents: workerEventState.events,
    workerDecisions: workerEventState.decisions,
    onReplyWorkerDecision,
    playbookRuns,
    playbooks: visibleAgentTeamPlaybooks,
    agentTeamPolicy: visibleAgentTeamPolicy,
    planArtifactName,
    planArtifactPath,
    onReadThreadArtifact,
    orchestratorHandoff,
    onRequestPlanRevision: requestPlanRevision,
    onFocusPendingQuestion: focusPendingQuestionPanel,
    onOpenDiff,
    onOpenFile,
    onOpenToolCall,
    onOpenBlob,
    onOpenAttachment,
    onCloseTerminal,
    onWatchTail: onWatchSetupTail,
    onOpenFork,
    onRetryTurn: offlineReadOnly ? undefined : retryTurn,
    browserNotices,
    browserClient,
    browserStore: store,
    browserHostId: hostId,
    onOpenBrowserSession,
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
          data-drag-region={macTitlebar ? "deep" : undefined}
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
              aria-expanded={contextOverlayOpen}
              title={t("Session context")}
              onClick={() => {
                if (!drawerOpen) {
                  setContextOpen((open) => !open);
                }
              }}
              className={cn("@min-[720px]:hidden", drawerOpen && "hidden")}
            >
              <Info aria-hidden="true" className="size-3.5" />
            </Button>
            <ThreadActionsMenu
              archived={archived}
              pinned={pinned}
              branchName={effectiveBranchName}
              mergeConflict={Boolean(workspace?.merge_conflict ?? null)}
              onPin={
                onPinThread ? () => onPinThread(thread.thread_id) : undefined
              }
              onUnpin={
                onUnpinThread
                  ? () => onUnpinThread(thread.thread_id)
                  : undefined
              }
              onRename={beginTitleEdit}
              onFork={
                onForkThread ? () => onForkThread(thread.thread_id) : undefined
              }
              pluginCommands={pluginThreadActionCommands}
              onPluginCommand={
                onPluginThreadAction
                  ? (entry) =>
                      onPluginThreadAction(
                        entry.plugin.qualified_key,
                        entry.command.id,
                      )
                  : undefined
              }
              onDismissMergeConflict={
                workspace?.merge_conflict && onDismissMergeConflict
                  ? () => onDismissMergeConflict(thread.thread_id)
                  : undefined
              }
              onCopy={(target) => void copyThreadValue(target)}
              onArchive={() => onArchiveThread?.(thread.thread_id)}
              onUnarchive={() => onUnarchiveThread?.(thread.thread_id)}
              onDelete={() => setConfirmingDelete(true)}
            />
          </div>
        </div>

        {copyError ? (
          <p
            role="alert"
            className="border-b border-border px-4 py-1.5 text-xs text-danger"
          >
            {copyError}
          </p>
        ) : null}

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
              {offlineReadOnly ? <OfflineReadOnlyBanner /> : null}
              {playbookRuns.length > 0 ? (
                <div className="shrink-0 px-3 pt-2 sm:px-4">
                  <PlaybookProgressBar
                    runs={playbookRuns}
                    playbooks={visibleAgentTeamPlaybooks}
                    workers={visibleAgentTeamWorkers}
                    maxConcurrency={visibleAgentTeamPolicy?.max_concurrency}
                    onCommand={onCommand}
                    onRequestPlanRevision={requestPlanRevision}
                  />
                </div>
              ) : null}
              {agentSetupBanners}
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

              {!onOpenAgentTeamWorker && openAgentTeamWorkerId ? (
                <AgentTeamWorkerPanel
                  threadId={thread.thread_id}
                  workerId={openAgentTeamWorkerId}
                  worker={selectedAgentTeamWorker}
                  turns={agentTeamWorkerTurns[openAgentTeamWorkerId] ?? []}
                  hot={
                    agentTeamWorkerHotSnapshots[openAgentTeamWorkerId] ?? null
                  }
                  approvals={timelineApprovals}
                  embedded={false}
                  onClose={() => setOpenAgentTeamWorkerId(null)}
                  onCommand={onCommand}
                  onLoadTurns={onLoadAgentTeamWorkerTurns}
                  events={workerEventState.events[openAgentTeamWorkerId] ?? []}
                  decisions={
                    workerEventState.decisions[openAgentTeamWorkerId] ?? []
                  }
                  onReplyDecision={onReplyWorkerDecision}
                  onOpenWorkerDiff={
                    onOpenAgentTeamDiff
                      ? (threadId, workerId, title) =>
                          onOpenAgentTeamDiff(threadId, workerId, title)
                      : undefined
                  }
                  getBlob={onGetBlob}
                  workspaceFileFetcher={
                    onGetWorkspaceFile && workspace?.workspace_id
                      ? (path) =>
                          onGetWorkspaceFile(workspace.workspace_id, path)
                      : undefined
                  }
                  workspaceRoot={workspace?.worktree_path ?? projectRootPath}
                  onOpenFile={onOpenFile}
                  onOpenDiff={onOpenDiff}
                  onOpenToolCall={onOpenToolCall}
                  onOpenBlob={onOpenBlob}
                />
              ) : !onOpenSubagent && openSubagentId ? (
                <SubagentPanel
                  threadId={thread.thread_id}
                  subagentId={openSubagentId}
                  run={selectedSubagent}
                  items={selectedItems}
                  approvals={timelineApprovals}
                  onClose={() => setOpenSubagentId(null)}
                  onCommand={onCommand}
                  onLoadHistory={onLoadSubagentHistory}
                  historyComplete={
                    subagentHistoryCompleteByRun[openSubagentId] === true
                  }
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
                (activities ?? []).length === 0 &&
                visibleAgentTeamWorkers.length === 0 &&
                browserNotices.length === 0 ? (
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

            {contextOverlayOpen ? (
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
                contextOverlayOpen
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
                contextUsage={thread.context_usage ?? null}
                contextUsageLive={running}
                workspace={hiddenSpace ? null : workspace}
                changes={sessionChanges}
                changesStatus={changesStatus}
                onRetryChanges={retrySessionChanges}
                onOpenChanges={openChangesFromPanel}
                push={hiddenSpace ? null : sessionPush}
                todos={sessionTodos}
                artifacts={hiddenSpace ? undefined : sessionArtifacts}
                onOpenArtifact={(path) => {
                  setContextOpen(false);
                  onOpenFile?.(path);
                }}
                onSetArtifactPinned={setArtifactPinned}
                subagents={subagents}
                onOpenSubagent={openSubagentFromPanel}
                agentTeamWorkers={visibleAgentTeamWorkers}
                turns={turns}
                agentTeamPolicy={visibleAgentTeamPolicy}
                threadMode={thread.team_mode ?? null}
                onOpenAgentTeamWorker={openAgentTeamWorkerFromPanel}
                plugins={plugins}
                pluginCommands={pluginSessionContextCommands}
                onPluginCommand={
                  onPluginSessionContextCommand
                    ? (entry) =>
                        onPluginSessionContextCommand(
                          entry.plugin.qualified_key,
                          entry.command.id,
                        )
                    : undefined
                }
                onOpenPluginSettings={
                  onOpenPluginSettings
                    ? (plugin) => {
                        setContextOpen(false);
                        onOpenPluginSettings(plugin);
                      }
                    : undefined
                }
                backgroundTasks={backgroundTasks}
                onOpenBackgroundTask={openBackgroundTaskFromPanel}
                onCancelBackgroundTask={cancelBackgroundTaskFromPanel}
                onOpenFiles={
                  hiddenSpace
                    ? undefined
                    : (() => {
                        const open = onOpenFiles ?? onToggleFiles;
                        return open
                          ? () => {
                              setContextOpen(false);
                              open();
                            }
                          : undefined;
                      })()
                }
                canOpenFiles={
                  hiddenSpace
                    ? undefined
                    : (canOpenFiles ?? Boolean(onOpenFiles || onToggleFiles))
                }
                onOpenBrowser={
                  hiddenSpace
                    ? undefined
                    : onOpenBrowser
                      ? () => {
                          setContextOpen(false);
                          onOpenBrowser();
                        }
                      : undefined
                }
                canOpenBrowser={hiddenSpace ? undefined : canOpenBrowser}
                hiddenItems={contextPanelHidden}
                onHiddenItemsChange={onContextPanelHiddenChange}
              />
            </div>
          </div>
        </div>

        {(!onOpenSubagent && openSubagentId) ||
        (!onOpenAgentTeamWorker && openAgentTeamWorkerId) ? null : (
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
            {offlineReadOnly ? (
              <OfflineReadOnlyNotice />
            ) : (
              <Composer
                key={`${thread.thread_id}:${composerEpoch}`}
                thread={thread}
                descriptor={descriptor}
                running={running}
                focusOnMount={
                  isUnstartedThread(thread, turns) || focusComposerOnMount
                }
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
                providerQuotaHttp={providerQuotaHttp}
                providerQuotaLocalOnly={providerQuotaLocalOnly}
                quotaHostId={hostId}
                onOpenUsage={onOpenUsage}
                onLoadAgentExtensions={onLoadAgentExtensions}
                agentTeamAgents={visibleAgentTeamAgents}
                agentTeamPlaybooks={visibleAgentTeamPlaybooks}
                agentTeamWorkers={visibleAgentTeamWorkers}
                threadArtifacts={threadArtifacts}
                onLoadAgentTeamAgents={onLoadAgentTeamAgents}
                onLoadAgentTeamPlaybooks={onLoadAgentTeamPlaybooks}
                teamMode={thread.team_mode ?? "standard"}
                onTeamModeChange={changeAgentTeamMode}
                onUpsertAgentTeamAgent={onUpsertAgentTeamAgent}
                onOpenAgentTeamSettings={onOpenAgentTeamSettings}
                onSearchFiles={onSearchFiles}
                pluginMentions={pluginComposerMentions}
                onDefaultsChange={onComposerDefaultsChange}
                undoShortcut={composerUndoShortcut}
                initialInput={initialComposerInput}
                onInputChange={rememberComposerInput}
                userInputHistory={userInputHistory}
                hasOlderTurns={hasOlderTurns}
                onLoadOlderTurns={onLoadOlderTurns}
                onEditAnnotation={onEditAnnotation}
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
              />
            )}
          </div>
        )}
      </section>
      <Dialog
        open={confirmingDelete}
        onOpenChange={(open) => {
          if (!open) {
            setConfirmingDelete(false);
          }
        }}
        title={t("Delete thread")}
        description={t(
          'Delete "{title}" and its turns? This cannot be undone.',
          { title: threadDisplayTitle(thread.title, t) },
        )}
      >
        <div className="flex justify-end gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => setConfirmingDelete(false)}
          >
            {t("Cancel")}
          </Button>
          <Button
            variant="danger"
            size="sm"
            onClick={() => {
              setConfirmingDelete(false);
              onDeleteThread?.(thread.thread_id);
            }}
          >
            {t("Delete thread")}
          </Button>
        </div>
      </Dialog>
    </div>
  );
}
