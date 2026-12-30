import type {
  ActionApproval,
  Activity,
  AgentTeamPlaybookRun,
  AgentTeamPolicy,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerHistoryResult,
  AgentTeamWorkerHotSnapshot,
  AgentTeamWorkerItem,
  AgentTeamWorkerListEventsResult,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  AgentTeamWorkerTurnDelta,
  AgentTeamWorkerTurnsResult,
  Approval,
  ApprovalDecision,
  AttachmentInfo,
  BackgroundTaskSummary,
  BrowserAction,
  BrowserActionKind,
  BrowserApproval,
  BrowserDownload,
  BrowserDownloadProgress,
  BrowserNetworkResponse,
  BrowserPagePrompt,
  BrowserRuntimeStatusResponse,
  BrowserSession,
  BrowserSpace,
  BrowserSubagentRun,
  BrowserSubagentStep,
  CheckpointRecord,
  ControlLease,
  EventEnvelope,
  HostDescriptor,
  HostToClient,
  PermissionMode,
  PluginCatalogStatus,
  PluginListResponse,
  PluginSummary,
  Project,
  PullRequestRecord,
  QueueReorderResult,
  QuickActionsResponse,
  RestoreMode,
  ServerEvent,
  SubagentHistoryResult,
  SubagentItem,
  SubagentRun,
  SubagentSummary,
  Thread,
  ThreadArtifact,
  ThreadSubscribeResult,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
  TurnItem,
  TurnItemKind,
  Workspace,
} from "@braid/protocol-ts";
import { createStore, type StoreApi } from "zustand/vanilla";
import { upsertById } from "./collections";
import { isRecord } from "./record";
import { parseShortcut, serializeShortcut } from "./shortcuts";

/** Stable identifier of one connected host. */
export type HostId = string;

/**
 * Fixed identifier of the hidden "No Project" scratch space. The host stores it
 * as an ordinary project row but the workbench keeps it out of the visible
 * project list and the settings/action surfaces.
 */
export const NO_PROJECT_ID = "no-project";

/** How a message submitted during an active turn is dispatched by default. */
export type FollowUpBehavior = "steer" | "queue";

/** Most recent checkpoint the host reported for a thread's active turn. */
export type ThreadCheckpoint = {
  turn_id: string;
  checkpoint_id: string;
  progress_summary: string | null;
};

/** Restorable checkpoints of one thread plus its latest restore outcome. */
export type ThreadCheckpointList = {
  checkpoints: CheckpointRecord[];
  last_restore?: {
    mode: RestoreMode;
    rolled_back_turn_ids: string[];
    restored_turn_ids: string[];
    checkpoint_id: string | null;
  };
};

/**
 * Persisted pane sizes and desktop collapsed state. The sidebar is stored in
 * pixels so it keeps its width when the window resizes; the percent fields are
 * the older relative format and stay readable for migration.
 */
export type LayoutPreferences = {
  sidebarWidth?: number;
  sidebarPercent?: number;
  threadPercent?: number;
  /** Desktop sidebar collapse; browser mode keeps the overlay instead. */
  sidebarCollapsed?: boolean;
};

/** Persisted state of the collapsible review drawer. */
export type DrawerPreferences = {
  open?: boolean;
  tab?: string;
};

/** Persisted diff presentation choices of the review drawer. */
export type DiffPreferences = {
  view?: "unified" | "split";
  wrap?: boolean;
  /**
   * Persisted "Agent Edit Files" rail width. A finite positive number is a
   * stored pixel width; `null` is meaningful and resets to the responsive
   * default (never collapsed into `undefined`); `undefined` means never chosen.
   */
  railWidth?: number | null;
};

/** One saved model choice, identified by its provider and model ids. */
export type FavoriteModelPreference = {
  providerId: string;
  modelId: string;
};

/**
 * Last-used composer posture, replayed into a fresh draft. A `null` reasoning
 * effort is meaningful: it records that the model's own default was chosen.
 */
export type ComposerDefaultPreferences = {
  providerId?: string;
  modelId?: string;
  reasoningEffort?: string | null;
  permissionMode?: PermissionMode;
};

/**
 * Runner for the independent analysis tasks (pull-request pre-review and
 * issue research). `follow` reuses the new-draft composer defaults; `custom`
 * pins a provider/model/effort pair. Non-sensitive like composer defaults.
 */
export type AnalysisRunnerPreferences = {
  mode: "follow" | "custom";
  providerId?: string;
  modelId?: string;
  reasoningEffort?: string | null;
};

/** Persisted sidebar project-group collapse state. */
export type SidebarPreferences = {
  collapsedProjects?: string[];
};

/**
 * Persisted keyboard chords. Only canonical `Mod`/`Alt` chords survive a read,
 * so an unrepresentable stored value never becomes a binding that cannot fire.
 */
export type ShortcutPreferences = {
  /** New Thread chord, serialized by `serializeShortcut`. */
  newThread?: string;
  /** Composer undo chord, serialized by `serializeShortcut`. */
  composerUndo?: string;
};

/**
 * Seasonal decoration of the composer. `undefined` means never chosen and
 * renders as enabled, so a first launch shows the effect without a stored write.
 */
export type AppearancePreferences = {
  seasonalEffects?: boolean;
};

/** Identifier of one toggleable panel in the context panel. */
export const CONTEXT_PANEL_ITEMS = [
  "files",
  "browser",
  "reviewChanges",
  "steps",
  "artifacts",
  "subagents",
  "backgroundTasks",
  "plugins",
] as const;
export type ContextPanelItem = (typeof CONTEXT_PANEL_ITEMS)[number];

/** Persisted context panel visibility; an empty `hidden` means all default. */
export type ContextPanelPreferences = { hidden?: ContextPanelItem[] };

/**
 * Device-local first-run agent setup record. `completedAt` marks the device as
 * finished with the guide, so a reopened guide keeps the original timestamp.
 */
export type AgentSetupPreferences = {
  completedAt?: number;
};

/** Device-local automatic provider update check cadence presets, in hours. */
export type UpdateCheckIntervalHours = 1 | 6 | 12 | 24;

/**
 * Device-local automatic update check schedule. `undefined` fields take their
 * defaults: checks are enabled unless explicitly `false`, every 6 hours.
 */
export type UpdateChecksPreferences = {
  enabled?: boolean;
  intervalHours?: UpdateCheckIntervalHours;
};

const DEFAULT_UPDATE_CHECK_INTERVAL_HOURS: UpdateCheckIntervalHours = 6;

function isUpdateCheckIntervalHours(
  value: unknown,
): value is UpdateCheckIntervalHours {
  return value === 1 || value === 6 || value === 12 || value === 24;
}

/**
 * Resolves stored or supplied update check preferences into concrete
 * scheduling values shared by the settings UI and the update center hook.
 * Only `enabled: false` disables checks; any unrecognized interval falls back
 * to the 6 hour default.
 */
export function resolveUpdateChecksPreferences(value: unknown): {
  enabled: boolean;
  intervalHours: UpdateCheckIntervalHours;
} {
  const group = isRecord(value) ? value : {};
  return {
    enabled: group.enabled !== false,
    intervalHours: isUpdateCheckIntervalHours(group.intervalHours)
      ? group.intervalHours
      : DEFAULT_UPDATE_CHECK_INTERVAL_HOURS,
  };
}

/** Device-local interface language; English is the default fallback. */
export type LanguagePreference = "en" | "zh";

/** Normalizes any stored or supplied value into a supported language. */
export function normalizeLanguagePreference(
  value: unknown,
): LanguagePreference {
  return value === "zh" ? "zh" : "en";
}

/**
 * Non-sensitive display preferences. They never contain credentials, and the
 * store drops any field it does not recognize before persisting.
 */
export type UiPreferences = {
  layout?: LayoutPreferences;
  sidebar?: SidebarPreferences;
  drawer?: DrawerPreferences;
  diff?: DiffPreferences;
  shortcuts?: ShortcutPreferences;
  favoriteModels?: FavoriteModelPreference[];
  composerDefaults?: ComposerDefaultPreferences;
  analysisRunner?: AnalysisRunnerPreferences;
  appearance?: AppearancePreferences;
  contextPanel?: ContextPanelPreferences;
  language?: LanguagePreference;
  updateChecks?: UpdateChecksPreferences;
  agentSetup?: AgentSetupPreferences;
};

const DEFAULT_SIDEBAR_COLLAPSED = false;

/** One agent-opened or agent-navigated browser session awaiting the workbench's open decision. */
export type PendingBrowserAgentOpen = {
  sessionId: string;
  projectId: string | null;
};

/** Last reported viewport cursor position of an agent browser action. */
export type BrowserAgentCursorState = {
  x: number;
  y: number;
  action_kind: BrowserActionKind | null;
  label: string | null;
  timestamp_ms: number;
};

/**
 * Browser control-plane projection of one host: isolated spaces, live
 * sessions, fencing-token leases, pending approvals, isolated downloads,
 * redacted network/audit caches and managed runtime status.
 */
export type BrowserState = {
  spaces: BrowserSpace[];
  sessions: BrowserSession[];
  /** Agent-opened sessions in arrival order until the workbench consumes them. */
  pendingAgentOpens: PendingBrowserAgentOpen[];
  leasesBySessionId: Record<string, ControlLease | null>;
  agentCursorBySessionId: Record<string, BrowserAgentCursorState | null>;
  promptsBySessionId: Record<string, BrowserPagePrompt[]>;
  approvalsById: Record<string, BrowserApproval>;
  downloadsBySessionId: Record<string, BrowserDownload[]>;
  auditBySessionId: Record<string, BrowserAction[]>;
  networkBySessionId: Record<string, BrowserNetworkResponse>;
  subagentsById: Record<string, BrowserSubagentRun>;
  subagentStepsByRunId: Record<string, BrowserSubagentStep[]>;
  runtimeStatus: BrowserRuntimeStatusResponse | null;
  runtimeProgress: BrowserDownloadProgress | null;
};

function emptyBrowserState(): BrowserState {
  return {
    spaces: [],
    sessions: [],
    pendingAgentOpens: [],
    leasesBySessionId: {},
    agentCursorBySessionId: {},
    promptsBySessionId: {},
    approvalsById: {},
    downloadsBySessionId: {},
    auditBySessionId: {},
    networkBySessionId: {},
    subagentsById: {},
    subagentStepsByRunId: {},
    runtimeStatus: null,
    runtimeProgress: null,
  };
}

/** Shared immutable empty browser slice for unconnected hosts and UI fallbacks. */
export const EMPTY_BROWSER_STATE: BrowserState = emptyBrowserState();

/** Plugin marketplace snapshot of one host, refreshed whenever `plugins_changed` bumps its revision. */
export type PluginState = {
  revision: number;
  loaded: boolean;
  items: PluginSummary[];
  catalogSources: string[];
  catalogStatus: PluginCatalogStatus | null;
};

function emptyPluginState(): PluginState {
  return {
    revision: 0,
    loaded: false,
    items: [],
    catalogSources: [],
    catalogStatus: null,
  };
}

/** Shared immutable empty plugin slice for unconnected hosts and UI fallbacks. */
export const EMPTY_PLUGIN_STATE: PluginState = emptyPluginState();

/**
 * All persisted and streamed state of one host. Slices are keyed by their
 * domain identifier so a host with many threads never mixes with another host.
 */
export type HostState = {
  descriptor?: HostDescriptor;
  projects: Project[];
  browser: BrowserState;
  /** Latest plugin list snapshot plus the host revision that produced it. */
  plugins: PluginState;
  /** Visible threads; an archived row lives only in `archivedThreads`. */
  threads: Thread[];
  /** Archived threads keyed by id, kept out of the visible project lists. */
  archivedThreads: Record<string, Thread>;
  turnsByThread: Record<string, Turn[]>;
  /** Whether un-loaded turns precede the loaded window, keyed by thread id. */
  hasOlderTurnsByThread: Record<string, boolean>;
  /** Recently visited thread ids on this host, least recently used first. */
  recentThreadIds: string[];
  queuedTurns: Record<string, Turn[]>;
  activeTurns: Record<string, Turn[]>;
  approvalsByThread: Record<string, Approval[]>;
  /** Child runs the host projected for each thread, newest last. */
  subagentRunsByThread: Record<string, SubagentSummary[]>;
  /** Background tasks the host projected for each thread. */
  backgroundTasksByThread: Record<string, BackgroundTaskSummary[]>;
  /** Ordered child evidence items, keyed by subagent id. */
  subagentItemsByRun: Record<string, SubagentItem[]>;
  /** Runs whose authoritative history read established completeness. */
  subagentHistoryCompleteByRun: Record<string, true>;
  /** Agent Workers attached to a thread, keyed by thread id, newest last. */
  agentTeamWorkers: Record<string, AgentTeamWorkerSummary[]>;
  /** Ordered legacy trace items of each Agent Worker, keyed by worker id. */
  workerItems: Record<string, AgentTeamWorkerItem[]>;
  /** Structured turns of each Agent Worker, keyed by worker id. */
  workerTurns: Record<string, AgentTeamWorkerTurn[]>;
  /** Latest merged hot snapshot of each streaming Agent Worker, keyed by worker id. */
  workerHotSnapshots: Record<string, AgentTeamWorkerHotSnapshot>;
  /** Progress and decision events of each Agent Worker, keyed by worker id. */
  agentTeamWorkerEvents?: Record<string, AgentTeamWorkerEvent[]>;
  /** Escalation decisions of each Agent Worker, keyed by worker id. */
  agentTeamWorkerDecisions?: Record<string, AgentTeamWorkerDecision[]>;
  /** Latest global Agent Team policy reported by the host, when known. */
  agentTeamPolicy: AgentTeamPolicy | null;
  /** Effective Agent Team policy of a thread, when configured. */
  agentTeamPolicyByThread: Record<string, AgentTeamPolicy>;
  /** Playbook runs attached to a thread, keyed by thread id. */
  playbookRuns: Record<string, AgentTeamPlaybookRun[]>;
  /** Persisted artifacts of a thread, keyed by thread id. */
  threadArtifacts: Record<string, ThreadArtifact[]>;
  /** Timeline activities, appended in committed sequence order per thread. */
  activitiesByThread: Record<string, Activity[]>;
  checkpointByThread: Record<string, ThreadCheckpoint>;
  hotByThread: Record<string, TurnHotSnapshot>;
  /** Highest committed `seq` observed per bare thread id. */
  lastSeqByThread: Record<string, number>;
  workspacesByProject: Record<string, Workspace[]>;
  checkpointsByThread: Record<string, ThreadCheckpointList>;
  attachmentsByThread: Record<string, AttachmentInfo[]>;
  /** Pull requests the host reported for a thread, in stack order. */
  pullRequestsByThread: Record<string, PullRequestRecord[]>;
  quickActionsByWorkspace: Record<string, QuickActionsResponse>;
  /** Bumped whenever the host reports that a workspace's actions changed. */
  quickActionsVersionByWorkspace: Record<string, number>;
  actionApprovalsByWorkspace: Record<string, ActionApproval[]>;
  /** Bumped whenever the host reports file changes for a workspace. */
  fileChangesVersionByWorkspace: Record<string, number>;
  /** Turns whose cancel command was sent but not yet confirmed by the host. */
  optimisticCancels?: Record<string, Record<string, true>>;
};

/** Notification/attention event kinds derived from the unified hook observation vocabulary. */
export type AttentionEventKind =
  | "approval.waiting"
  | "approval.resolved"
  | "question.waiting"
  | "question.resolved"
  | "action_approval.waiting"
  | "action_approval.resolved"
  | "browser_approval.waiting"
  | "browser_approval.resolved"
  | "auth.required"
  | "turn.ended"
  | "background_task.started"
  | "background_task.finished"
  | "agent_team.guardrail_blocked";

/** Bounded, credential-free observation fields carried by one attention event. */
export type AttentionEventData = Readonly<
  Record<string, string | number | boolean | null>
>;

/** One deduplicated attention/notification event in the cross-host stream. */
export type AttentionEvent = {
  hostId: HostId;
  /** Stable observation id from `host_id:hook_event_id`; synthesized for legacy peers. */
  hookEventId: string;
  kind: AttentionEventKind;
  threadId: string | null;
  turnId: string | null;
  data: AttentionEventData;
};

/** Bounded in-memory attention stream shared by local and remote hosts. */
export type AttentionState = {
  /** Newest events last; capped to `MAX_ATTENTION_EVENTS`. */
  events: AttentionEvent[];
};

/** Listener invoked once for every newly accepted attention event. */
export type AttentionHandler = (event: AttentionEvent) => void;

/** Maximum events retained in the in-memory attention stream. */
export const MAX_ATTENTION_EVENTS = 200;
/** Maximum deduplication keys retained before the oldest are forgotten. */
export const MAX_ATTENTION_KEYS = 1024;

/** Root client state: per-host namespaces plus device-local preferences. */
export type BraidState = {
  hosts: Record<HostId, HostState>;
  attention: AttentionState;
  followUpBehavior: FollowUpBehavior;
  preferences: UiPreferences;
};

/** Listener invoked when a host asks the client to re-subscribe a thread. */
export type ResyncHandler = (hostId: HostId, threadId: string) => void;

export type BraidStoreApi = StoreApi<BraidState> & {
  setHostDescriptor(hostId: HostId, descriptor: HostDescriptor): void;
  setProjects(hostId: HostId, projects: Project[]): void;
  /** Replaces the plugin marketplace snapshot and marks it loaded. */
  setPlugins(hostId: HostId, response: PluginListResponse): void;
  /**
   * Merges an HTTP thread list without regressing newer live state: shared ids
   * keep the row with the higher `last_event_seq` (then `updated_at`), and
   * store-only rows survive only when a live `thread_created` event created them
   * in this session or they already carry a committed sequence watermark.
   */
  setThreads(hostId: HostId, projectId: string, threads: Thread[]): void;
  /** Appends or replaces one uploaded attachment in its thread slice. */
  addAttachment(
    hostId: HostId,
    threadId: string,
    attachment: AttachmentInfo,
  ): void;
  /** Replaces a thread's pull request stack with a freshly fetched list. */
  setPullRequests(
    hostId: HostId,
    threadId: string,
    pullRequests: PullRequestRecord[],
  ): void;
  applyEvent(hostId: HostId, envelope: EventEnvelope): void;
  /**
   * Folds a batch of envelopes sequentially in one store commit, notifying
   * subscribers at most once and firing resync handlers after state commits.
   */
  applyEvents(hostId: HostId, envelopes: readonly EventEnvelope[]): void;
  /**
   * Shows a submitted message immediately as a local optimistic turn. The
   * returned rollback removes it when the host rejects the command.
   */
  beginOptimisticMessage(
    hostId: HostId,
    threadId: string,
    message: { text: string; attachments: string[] },
  ): () => void;
  /** Marks a turn cancelled locally until the host confirms or rejects it. */
  beginOptimisticCancel(
    hostId: HostId,
    threadId: string,
    turnId: string,
  ): () => void;
  /** Shows an approval decision resolved locally until the host answers. */
  beginOptimisticApproval(
    hostId: HostId,
    threadId: string,
    approvalId: string,
    decision: ApprovalDecision,
  ): () => void;
  applySnapshot(
    hostId: HostId,
    threadId: string,
    snapshot: ThreadSubscribeResult,
    options?: {
      /** Rebuild the loaded window from this snapshot instead of merging older pages. */
      reset?: boolean;
    },
  ): void;
  /**
   * Marks a thread as recently visited, keeping a bounded LRU of per-thread
   * cached slices so switching back renders immediately while background
   * subscription repairs it. Least recently visited threads lose their cached
   * slices once the limit is exceeded.
   */
  touchThread(hostId: HostId, threadId: string): void;
  /**
   * Requests the page of turns older than the loaded window through the
   * supplied host reader and prepends it, updating `hasOlderTurnsByThread`.
   */
  loadOlderTurns(
    hostId: HostId,
    threadId: string,
    fetchPage: (query: {
      before_ordinal: number;
      limit: number;
    }) => Promise<Turn[]>,
    limit?: number,
  ): Promise<void>;
  /** Applies a committed reorder result, keeping queue positions dense. */
  applyQueueReorder(hostId: HostId, result: QueueReorderResult): void;
  /**
   * Merges one authoritative child history read into its thread slice. A full
   * read marks the run's history complete unless `complete` is false.
   */
  applySubagentHistory(
    hostId: HostId,
    threadId: string,
    result: SubagentHistoryResult,
    options?: { complete?: boolean },
  ): void;
  /** Merges one paginated Agent Worker trace-item read into its worker slice. */
  applyAgentTeamWorkerHistory(
    hostId: HostId,
    result: AgentTeamWorkerHistoryResult,
  ): void;
  /** Replaces one Agent Worker's structured turns and live hot snapshot. */
  applyAgentTeamWorkerTurns(
    hostId: HostId,
    result: AgentTeamWorkerTurnsResult,
  ): void;
  /** Merges one Agent Worker event/decision read into its per-worker slices. */
  applyAgentTeamWorkerEvents(
    hostId: HostId,
    result: AgentTeamWorkerListEventsResult,
  ): void;
  /** Replaces one thread's persisted artifact list with a fetched snapshot. */
  setThreadArtifacts(
    hostId: HostId,
    threadId: string,
    artifacts: ThreadArtifact[],
  ): void;
  /** Caches one workspace's Quick Actions answer and pending approvals. */
  setQuickActions(
    hostId: HostId,
    workspaceId: string,
    value: QuickActionsResponse,
  ): void;
  /** Replaces the browser spaces slice of one host. */
  setBrowserSpaces(hostId: HostId, spaces: BrowserSpace[]): void;
  /** Replaces the browser sessions slice of one host. */
  setBrowserSessions(hostId: HostId, sessions: BrowserSession[]): void;
  /** Inserts or replaces one browser session row. */
  upsertBrowserSession(hostId: HostId, session: BrowserSession): void;
  /** Drops one browser session row after the host closed it. */
  removeBrowserSession(hostId: HostId, sessionId: string): void;
  /** Records the current control lease of one session, or clears it. */
  setBrowserLease(
    hostId: HostId,
    sessionId: string,
    lease: ControlLease | null,
  ): void;
  /** Records the latest agent cursor position of one session, or clears it. */
  setBrowserAgentCursor(
    hostId: HostId,
    sessionId: string,
    cursor: BrowserAgentCursorState | null,
  ): void;
  /** Drops the named sessions from the pending agent-open queue. */
  consumeBrowserAgentOpens(hostId: HostId, sessionIds: readonly string[]): void;
  /** Replaces the pending page-level prompts of one session. */
  setBrowserPrompts(
    hostId: HostId,
    sessionId: string,
    prompts: BrowserPagePrompt[],
  ): void;
  /** Inserts or replaces one pending page-level prompt. */
  upsertBrowserPrompt(hostId: HostId, prompt: BrowserPagePrompt): void;
  /** Removes one resolved page-level prompt from its session queue. */
  resolveBrowserPrompt(
    hostId: HostId,
    sessionId: string,
    promptId: string,
  ): void;
  /** Applies one `/ws/browser` host frame, including page prompt frames. */
  applyBrowserHostMessage(hostId: HostId, message: HostToClient): void;
  /** Alias for applying one `/ws/browser` host frame. */
  handleBrowserHostMessage(hostId: HostId, message: HostToClient): void;
  /** Inserts or replaces one browser approval request. */
  setBrowserApproval(hostId: HostId, approval: BrowserApproval): void;
  /** Replaces the isolated download list of one session. */
  setBrowserDownloads(
    hostId: HostId,
    sessionId: string,
    downloads: BrowserDownload[],
  ): void;
  /** Inserts or replaces one tracked download. */
  upsertBrowserDownload(hostId: HostId, download: BrowserDownload): void;
  /** Caches the redacted network and console entries of one session. */
  setBrowserNetwork(
    hostId: HostId,
    sessionId: string,
    network: BrowserNetworkResponse,
  ): void;
  /** Caches the audited action timeline of one session. */
  setBrowserAudit(
    hostId: HostId,
    sessionId: string,
    actions: BrowserAction[],
  ): void;
  /** Replaces the cached browser runtime status of one host. */
  setBrowserRuntimeStatus(
    hostId: HostId,
    status: BrowserRuntimeStatusResponse | null,
  ): void;
  /** Records the latest managed runtime download progress. */
  setBrowserRuntimeProgress(
    hostId: HostId,
    progress: BrowserDownloadProgress,
  ): void;
  /** Replaces the browser subagent run map of one host without touching steps. */
  setBrowserSubagents(hostId: HostId, runs: BrowserSubagentRun[]): void;
  /** Inserts or replaces one browser subagent run row. */
  upsertBrowserSubagent(hostId: HostId, run: BrowserSubagentRun): void;
  /** Upserts a subagent run and replaces its ordered step list. */
  setBrowserSubagentDetail(
    hostId: HostId,
    run: BrowserSubagentRun,
    steps: BrowserSubagentStep[],
  ): void;
  /** Inserts or replaces one recorded step of a subagent run. */
  upsertBrowserSubagentStep(
    hostId: HostId,
    runId: string,
    step: BrowserSubagentStep,
  ): void;
  /** Merges non-sensitive layout, drawer and diff preferences. */
  setPreferences(patch: UiPreferences): void;
  setFollowUpBehavior(behavior: FollowUpBehavior): void;
  onResync(handler: ResyncHandler): () => void;
  /**
   * Subscribes to newly accepted attention/notification events across every host.
   * Events are deduplicated by `host_id:hook_event_id` across reconnects, replay and
   * duplicate thread/global deliveries; returns an unsubscribe function.
   */
  onAttention(handler: AttentionHandler): () => void;
};

/**
 * Keys persisted preferences. Only non-sensitive display behavior is stored;
 * authentication tokens never reach `localStorage`.
 */
const PREFERENCES_KEY = "braid.preferences";

const ACTIVE_TURN_STATUSES: ReadonlySet<Turn["status"]> = new Set([
  "preparing",
  "running",
  "waiting_approval",
]);

/** Turn statuses that end a turn and therefore invalidate its hot buffer. */
const TERMINAL_TURN_STATUSES: ReadonlySet<Turn["status"]> = new Set([
  "completed",
  "interrupted",
  "failed",
  "cancelled",
]);

const ATTENTION_TEXT_LIMIT = 240;
const ATTENTION_DETAIL_LIMIT = 512;

/** Bounds one observation text so the in-memory attention stream stays credential-free and small. */
function boundedAttentionText(
  value: unknown,
  limit = ATTENTION_TEXT_LIMIT,
): string | null {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  if (trimmed.length === 0) {
    return null;
  }
  return trimmed.length > limit ? trimmed.slice(0, limit) : trimmed;
}

type DerivedAttention = {
  kind: AttentionEventKind;
  hookEventId: string;
  threadId: string | null;
  turnId: string | null;
  data: AttentionEventData;
};

/**
 * Mirrors the host's notifiable observation rule. The returned identity is used verbatim
 * when the server supplies `hook_event_id` and synthesized for legacy peers that omit it, so
 * duplicate thread/global deliveries and replayed frames collapse to one key.
 */
export function deriveAttentionEvent(
  event: ServerEvent,
  seq: number,
): DerivedAttention | null {
  switch (event.type) {
    case "approval_requested":
    case "approval_resolved": {
      const approval = event.approval;
      const resolved = event.type === "approval_resolved";
      const kind: AttentionEventKind =
        approval.kind === "user_input_question"
          ? resolved
            ? "question.resolved"
            : "question.waiting"
          : resolved
            ? "approval.resolved"
            : "approval.waiting";
      return {
        kind,
        hookEventId: `${kind}:${approval.approval_id}:${approval.status}`,
        threadId: approval.thread_id ?? null,
        turnId: approval.turn_id ?? null,
        data: {
          approval_id: approval.approval_id,
          status: approval.status,
          approval_kind: approval.kind,
          tool_name: boundedAttentionText(approval.request?.tool_name),
          subagent_id: approval.subagent_id ?? null,
          agent_team_worker_id: approval.agent_team_worker_id ?? null,
        },
      };
    }
    case "action_approval_requested":
    case "action_approval_resolved": {
      const approval = event.approval;
      const kind: AttentionEventKind =
        event.type === "action_approval_requested"
          ? "action_approval.waiting"
          : "action_approval.resolved";
      return {
        kind,
        hookEventId: `${kind}:${approval.approval_id}:${approval.status}`,
        threadId: approval.thread_id ?? null,
        turnId: null,
        data: {
          approval_id: approval.approval_id,
          status: approval.status,
          action_id: approval.action_id,
          workspace_id: approval.workspace_id,
        },
      };
    }
    case "browser_approval_requested":
    case "browser_approval_resolved": {
      const approval = event.approval;
      const kind: AttentionEventKind =
        event.type === "browser_approval_requested"
          ? "browser_approval.waiting"
          : "browser_approval.resolved";
      return {
        kind,
        hookEventId: `${kind}:${approval.session_id}:${approval.approval_id}:${approval.status}`,
        threadId: approval.thread_id ?? null,
        turnId: approval.turn_id ?? null,
        data: {
          approval_id: approval.approval_id,
          session_id: approval.session_id,
          status: approval.status,
          action_kind: approval.action_kind,
          target_origin: boundedAttentionText(approval.target_origin),
        },
      };
    }
    case "auth_required":
      return {
        kind: "auth.required",
        hookEventId: `auth.required:${event.thread_id}:${event.provider}:${seq}`,
        threadId: event.thread_id,
        turnId: null,
        data: {
          provider: event.provider,
          message: boundedAttentionText(event.message),
        },
      };
    case "turn_completed":
    case "turn_updated": {
      const turn = event.turn;
      // A synthetic delegation record summarizes the dispatch itself; it never
      // represents a run ending on this thread.
      if (turn.origin === "delegation_record") {
        return null;
      }
      if (
        event.type === "turn_updated" &&
        !TERMINAL_TURN_STATUSES.has(turn.status)
      ) {
        return null;
      }
      return {
        kind: "turn.ended",
        hookEventId: `turn.ended:${turn.thread_id}:${turn.turn_id}:${turn.status}`,
        threadId: turn.thread_id,
        turnId: turn.turn_id,
        data: {
          status: turn.status,
          error_code: boundedAttentionText(turn.error_code),
        },
      };
    }
    case "turn_interrupted":
      return {
        kind: "turn.ended",
        hookEventId: `turn.ended:${event.thread_id}:${event.turn_id}:interrupted`,
        threadId: event.thread_id,
        turnId: event.turn_id,
        data: { status: "interrupted", error_code: null },
      };
    case "background_task_updated": {
      const task = event.task;
      if (task.status === "running") {
        return {
          kind: "background_task.started",
          hookEventId: `background_task.started:${task.task_id}`,
          threadId: task.thread_id,
          turnId: task.turn_id,
          data: {
            task_id: task.task_id,
            status: task.status,
            title: boundedAttentionText(task.title),
            kind: task.kind,
            source: task.source,
          },
        };
      }
      if (
        task.status === "completed" ||
        task.status === "failed" ||
        task.status === "cancelled"
      ) {
        return {
          kind: "background_task.finished",
          hookEventId: `background_task.finished:${task.task_id}:${task.status}`,
          threadId: task.thread_id,
          turnId: task.turn_id,
          data: {
            task_id: task.task_id,
            status: task.status,
            title: boundedAttentionText(task.title),
            kind: task.kind,
            source: task.source,
            exit_code: task.exit_code ?? null,
          },
        };
      }
      return null;
    }
    case "agent_team_guardrail_blocked":
      return {
        kind: "agent_team.guardrail_blocked",
        hookEventId: `agent_team.guardrail_blocked:${event.worker_id}:${event.reason}:${seq}`,
        threadId: null,
        turnId: null,
        data: {
          worker_id: event.worker_id,
          reason: boundedAttentionText(event.reason),
          detail: boundedAttentionText(event.detail, ATTENTION_DETAIL_LIMIT),
        },
      };
    default:
      return null;
  }
}

/** Derives one attention event for an accepted envelope, preferring the host's stable id. */
export function attentionEventFor(
  hostId: HostId,
  envelope: EventEnvelope,
): AttentionEvent | null {
  const derived = deriveAttentionEvent(envelope.event, envelope.seq);
  if (!derived) {
    return null;
  }
  const hookEventId =
    typeof envelope.hook_event_id === "string" &&
    envelope.hook_event_id.length > 0
      ? envelope.hook_event_id
      : derived.hookEventId;
  return {
    hostId,
    hookEventId,
    kind: derived.kind,
    threadId: derived.threadId,
    turnId: derived.turnId,
    data: derived.data,
  };
}

/**
 * Client-side memory bounds aligned with the host hot buffer: one live turn
 * may keep at most 4 MiB of text/reasoning, and an overflowed stream retains
 * only its newest 64 KiB tail window.
 */
export const MAX_HOT_SNAPSHOT_BYTES = 4 * 1024 * 1024;
export const HOT_TAIL_WINDOW_BYTES = 64 * 1024;
/** Maximum number of visited threads whose slices remain cached per host. */
export const RECENT_THREAD_CACHE_LIMIT = 12;
/** Turns requested per older-history page. */
export const OLDER_TURNS_PAGE_SIZE = 80;
/** Maximum child evidence items retained per subagent run, keeping the newest tail. */
export const MAX_SUBAGENT_ITEMS_PER_RUN = 2000;
/** Maximum live-created thread ids remembered per host for HTTP list merges. */
export const MAX_LIVE_CREATED_THREADS = 500;

/** Keeps the newest `limit` UTF-16 code units, never splitting a surrogate pair. */
function tailWindow(value: string, limit: number): string {
  if (value.length <= limit) {
    return value;
  }
  let start = value.length - limit;
  const code = value.charCodeAt(start);
  if (code >= 0xdc00 && code <= 0xdfff) {
    start += 1;
  }
  return value.slice(start);
}

/** Applies the shared 4 MiB cap and 64 KiB tail window to a hot snapshot. */
function capHotSnapshot(snapshot: TurnHotSnapshot): TurnHotSnapshot {
  const itemsBytes = snapshot.items
    ? snapshot.items.reduce(
        (total, item) => total + (item.text ? item.text.length : 0),
        0,
      )
    : 0;
  const total = snapshot.text.length + snapshot.reasoning.length + itemsBytes;
  if (total <= MAX_HOT_SNAPSHOT_BYTES) {
    return snapshot;
  }
  const text = tailWindow(snapshot.text, HOT_TAIL_WINDOW_BYTES);
  const reasoning = tailWindow(snapshot.reasoning, HOT_TAIL_WINDOW_BYTES);
  let items = snapshot.items ?? null;
  if (items && itemsBytes > MAX_HOT_SNAPSHOT_BYTES) {
    // Keep the item structure but bound oversized text payloads to the tail.
    items = items.map((item) =>
      item.text && item.text.length > HOT_TAIL_WINDOW_BYTES
        ? { ...item, text: tailWindow(item.text, HOT_TAIL_WINDOW_BYTES) }
        : item,
    );
  }
  return {
    ...snapshot,
    text,
    reasoning,
    items,
    approx_bytes: text.length + reasoning.length,
    overflow_truncated: true,
  };
}

/** Host streams name threads as `thread:<id>`; state keys use the bare id. */
const THREAD_STREAM_PREFIX = "thread:";

function normalizeThreadKey(threadId: string): string {
  return threadId.startsWith(THREAD_STREAM_PREFIX)
    ? threadId.slice(THREAD_STREAM_PREFIX.length)
    : threadId;
}

type StoredPreferences = UiPreferences & {
  followUpBehavior?: FollowUpBehavior;
};

function isFollowUpBehavior(value: unknown): value is FollowUpBehavior {
  return value === "steer" || value === "queue";
}

function isPercent(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function isPixelWidth(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
}

function readLayout(value: unknown): LayoutPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const layout: LayoutPreferences = {};
  if (isPixelWidth(value.sidebarWidth)) {
    layout.sidebarWidth = value.sidebarWidth;
  }
  if (isPercent(value.sidebarPercent)) {
    layout.sidebarPercent = value.sidebarPercent;
  }
  if (isPercent(value.threadPercent)) {
    layout.threadPercent = value.threadPercent;
  }
  if (typeof value.sidebarCollapsed === "boolean") {
    layout.sidebarCollapsed = value.sidebarCollapsed;
  }
  return Object.keys(layout).length > 0 ? layout : undefined;
}

function readDrawer(value: unknown): DrawerPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const drawer: DrawerPreferences = {};
  if (typeof value.open === "boolean") {
    drawer.open = value.open;
  }
  if (typeof value.tab === "string") {
    drawer.tab = value.tab;
  }
  return Object.keys(drawer).length > 0 ? drawer : undefined;
}

function readDiff(value: unknown): DiffPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const diff: DiffPreferences = {};
  if (value.view === "unified" || value.view === "split") {
    diff.view = value.view;
  }
  if (typeof value.wrap === "boolean") {
    diff.wrap = value.wrap;
  }
  if (value.railWidth === null) {
    diff.railWidth = null;
  } else if (
    typeof value.railWidth === "number" &&
    Number.isFinite(value.railWidth) &&
    value.railWidth > 0
  ) {
    diff.railWidth = value.railWidth;
  }
  return Object.keys(diff).length > 0 ? diff : undefined;
}

/** Upper bound on persisted collapsed project ids, keeping the first seen. */
const COLLAPSED_PROJECTS_LIMIT = 200;

/**
 * Reads persisted sidebar collapse state, keeping only deduplicated non-empty
 * project ids up to {@link COLLAPSED_PROJECTS_LIMIT}. Obsolete sidebar fields
 * (such as old view-mode flags) are dropped, and an empty list omits the group.
 */
function readSidebar(value: unknown): SidebarPreferences | undefined {
  if (!isRecord(value) || !Array.isArray(value.collapsedProjects)) {
    return undefined;
  }
  const collapsedProjects: string[] = [];
  const seen = new Set<string>();
  for (const entry of value.collapsedProjects) {
    if (collapsedProjects.length >= COLLAPSED_PROJECTS_LIMIT) {
      break;
    }
    if (typeof entry !== "string") {
      continue;
    }
    const id = entry.trim();
    if (!id || seen.has(id)) {
      continue;
    }
    seen.add(id);
    collapsedProjects.push(id);
  }
  return collapsedProjects.length > 0 ? { collapsedProjects } : undefined;
}

/**
 * Reads the stored keyboard chords, keeping only entries whose text parses back
 * into the same canonical chord. An unrecognised or unrepresentable value is
 * dropped so the documented default binding stays live; an empty group yields
 * no value.
 */
function readShortcuts(value: unknown): ShortcutPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const shortcuts: ShortcutPreferences = {};
  for (const field of ["newThread", "composerUndo"] as const) {
    const raw = value[field];
    if (typeof raw === "string") {
      const chord = parseShortcut(raw);
      if (chord) {
        shortcuts[field] = serializeShortcut(chord);
      }
    }
  }
  return Object.keys(shortcuts).length > 0 ? shortcuts : undefined;
}

/**
 * Reads the stored appearance group, keeping only a boolean seasonal switch.
 * A non-boolean or unknown field is dropped, and an empty group yields no value.
 */
function readAppearance(value: unknown): AppearancePreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const appearance: AppearancePreferences = {};
  if (typeof value.seasonalEffects === "boolean") {
    appearance.seasonalEffects = value.seasonalEffects;
  }
  return Object.keys(appearance).length > 0 ? appearance : undefined;
}

/**
 * Reads the stored context panel visibility group, keeping only known items,
 * deduplicated and normalized to the fixed {@link CONTEXT_PANEL_ITEMS} order.
 * Legacy separate `review` and `changes` entries migrate to the merged
 * `reviewChanges` item only when both were hidden; hiding just one leaves the
 * merged row visible. Unknown fields and non-string entries are dropped; an
 * empty list yields no value so the default (all visible) stays live.
 */
function readContextPanel(value: unknown): ContextPanelPreferences | undefined {
  if (!isRecord(value) || !Array.isArray(value.hidden)) {
    return undefined;
  }
  const kept = new Set<ContextPanelItem>();
  let legacyReview = false;
  let legacyChanges = false;
  for (const entry of value.hidden) {
    if (entry === "review") {
      legacyReview = true;
      continue;
    }
    if (entry === "changes") {
      legacyChanges = true;
      continue;
    }
    if (
      typeof entry === "string" &&
      (CONTEXT_PANEL_ITEMS as readonly string[]).includes(entry)
    ) {
      kept.add(entry as ContextPanelItem);
    }
  }
  if (legacyReview && legacyChanges) {
    kept.add("reviewChanges");
  }
  const hidden = CONTEXT_PANEL_ITEMS.filter((item) => kept.has(item));
  return hidden.length > 0 ? { hidden } : undefined;
}

/**
 * Reads the stored update check schedule, keeping only a boolean switch and a
 * whitelisted interval preset. Unknown fields and invalid values are dropped,
 * and an empty group yields no value.
 */
function readUpdateChecks(value: unknown): UpdateChecksPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const updateChecks: UpdateChecksPreferences = {};
  if (typeof value.enabled === "boolean") {
    updateChecks.enabled = value.enabled;
  }
  if (isUpdateCheckIntervalHours(value.intervalHours)) {
    updateChecks.intervalHours = value.intervalHours;
  }
  return Object.keys(updateChecks).length > 0 ? updateChecks : undefined;
}

/**
 * Reads the stored first-run agent setup record, keeping only a finite
 * positive completion timestamp. Any other shape yields no value.
 */
function readAgentSetup(value: unknown): AgentSetupPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  if (
    typeof value.completedAt === "number" &&
    Number.isFinite(value.completedAt) &&
    value.completedAt > 0
  ) {
    return { completedAt: value.completedAt };
  }
  return undefined;
}

/** Upper bound on persisted favorite models, keeping the first seen. */
const FAVORITE_MODELS_LIMIT = 100;

function isModelId(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

/** The four selectable permission modes; protocol `unknown` is not persisted. */
const PERMISSION_MODES: readonly PermissionMode[] = [
  "supervised",
  "auto_accept_edits",
  "auto",
  "full_access",
];

function isPermissionMode(value: unknown): value is PermissionMode {
  return (
    typeof value === "string" &&
    (PERMISSION_MODES as readonly string[]).includes(value)
  );
}

/**
 * Reads the stored composer posture, keeping only recognized fields: non-empty
 * identifiers, a reasoning effort that is `null` or a non-empty string, and one
 * of the four selectable permission modes. An empty group yields no value.
 */
function readComposerDefaults(
  value: unknown,
): ComposerDefaultPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const composerDefaults: ComposerDefaultPreferences = {};
  if (isModelId(value.providerId)) {
    composerDefaults.providerId = value.providerId;
  }
  if (isModelId(value.modelId)) {
    composerDefaults.modelId = value.modelId;
  }
  if (value.reasoningEffort === null) {
    composerDefaults.reasoningEffort = null;
  } else if (
    typeof value.reasoningEffort === "string" &&
    value.reasoningEffort.length > 0
  ) {
    composerDefaults.reasoningEffort = value.reasoningEffort;
  }
  if (isPermissionMode(value.permissionMode)) {
    composerDefaults.permissionMode = value.permissionMode;
  }
  return Object.keys(composerDefaults).length > 0
    ? composerDefaults
    : undefined;
}

/**
 * Reads the stored analysis runner, keeping only a recognized mode and
 * non-empty identifiers, a reasoning effort that is `null` or a non-empty
 * string. Any other shape yields no value.
 */
function readAnalysisRunner(
  value: unknown,
): AnalysisRunnerPreferences | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  if (value.mode !== "follow" && value.mode !== "custom") {
    return undefined;
  }
  const analysisRunner: AnalysisRunnerPreferences = { mode: value.mode };
  if (isModelId(value.providerId)) {
    analysisRunner.providerId = value.providerId;
  }
  if (isModelId(value.modelId)) {
    analysisRunner.modelId = value.modelId;
  }
  if (value.reasoningEffort === null) {
    analysisRunner.reasoningEffort = null;
  } else if (
    typeof value.reasoningEffort === "string" &&
    value.reasoningEffort.length > 0
  ) {
    analysisRunner.reasoningEffort = value.reasoningEffort;
  }
  return analysisRunner;
}

/**
 * Reads a stored favorites list, keeping only entries with non-empty string
 * identifiers, deduplicating by the composite provider/model pair in
 * first-seen order and keeping at most {@link FAVORITE_MODELS_LIMIT}. A
 * non-array value yields no list; an array yields a list even when empty.
 */
function readFavoriteModels(
  value: unknown,
): FavoriteModelPreference[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const favorites: FavoriteModelPreference[] = [];
  const seen = new Set<string>();
  for (const entry of value) {
    if (favorites.length >= FAVORITE_MODELS_LIMIT) {
      break;
    }
    if (!isRecord(entry) || !isModelId(entry.providerId)) {
      continue;
    }
    if (!isModelId(entry.modelId)) {
      continue;
    }
    const composite = `${entry.providerId}\u0000${entry.modelId}`;
    if (seen.has(composite)) {
      continue;
    }
    seen.add(composite);
    favorites.push({ providerId: entry.providerId, modelId: entry.modelId });
  }
  return favorites;
}

function getPreferencesStorage(): Storage | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

/**
 * Reads persisted preferences. Only recognized display fields survive, so a
 * tampered or stale entry can never reintroduce credentials into the store.
 */
function readPreferences(): StoredPreferences {
  const storage = getPreferencesStorage();
  if (!storage) {
    return {};
  }
  const raw = storage.getItem(PREFERENCES_KEY);
  if (!raw) {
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
  const preferences: StoredPreferences = {};
  if (isFollowUpBehavior(parsed.followUpBehavior)) {
    preferences.followUpBehavior = parsed.followUpBehavior;
  }
  const layout = readLayout(parsed.layout);
  if (layout) {
    preferences.layout = layout;
  }
  const sidebar = readSidebar(parsed.sidebar);
  if (sidebar) {
    preferences.sidebar = sidebar;
  }
  const drawer = readDrawer(parsed.drawer);
  if (drawer) {
    preferences.drawer = drawer;
  }
  const diff = readDiff(parsed.diff);
  if (diff) {
    preferences.diff = diff;
  }
  const favoriteModels = readFavoriteModels(parsed.favoriteModels);
  if (favoriteModels) {
    preferences.favoriteModels = favoriteModels;
  }
  const composerDefaults = readComposerDefaults(parsed.composerDefaults);
  if (composerDefaults) {
    preferences.composerDefaults = composerDefaults;
  }
  const analysisRunner = readAnalysisRunner(parsed.analysisRunner);
  if (analysisRunner) {
    preferences.analysisRunner = analysisRunner;
  }
  const shortcuts = readShortcuts(parsed.shortcuts);
  if (shortcuts) {
    preferences.shortcuts = shortcuts;
  }
  const appearance = readAppearance(parsed.appearance);
  if (appearance) {
    preferences.appearance = appearance;
  }
  const contextPanel = readContextPanel(parsed.contextPanel);
  if (contextPanel) {
    preferences.contextPanel = contextPanel;
  }
  if (parsed.language === "en" || parsed.language === "zh") {
    preferences.language = parsed.language;
  }
  const updateChecks = readUpdateChecks(parsed.updateChecks);
  if (updateChecks) {
    preferences.updateChecks = updateChecks;
  }
  const agentSetup = readAgentSetup(parsed.agentSetup);
  if (agentSetup) {
    preferences.agentSetup = agentSetup;
  }
  return preferences;
}

function writePreferences(preferences: StoredPreferences): void {
  const storage = getPreferencesStorage();
  if (!storage) {
    return;
  }
  const serialized: StoredPreferences = {};
  const layout = preferences.layout;
  if (
    layout &&
    (layout.sidebarWidth !== undefined ||
      layout.sidebarPercent !== undefined ||
      layout.threadPercent !== undefined ||
      layout.sidebarCollapsed === true)
  ) {
    serialized.layout = layout;
  }
  if (preferences.followUpBehavior) {
    serialized.followUpBehavior = preferences.followUpBehavior;
  }
  const sidebar = readSidebar(preferences.sidebar);
  if (sidebar) {
    serialized.sidebar = sidebar;
  }
  if (preferences.drawer) {
    serialized.drawer = preferences.drawer;
  }
  if (preferences.diff) {
    serialized.diff = preferences.diff;
  }
  // Revalidate so duplicates, invalid ids and overflow never reach storage.
  const favoriteModels = readFavoriteModels(preferences.favoriteModels);
  if (favoriteModels) {
    serialized.favoriteModels = favoriteModels;
  }
  // Revalidate so empty identifiers, blank efforts and unknown modes are
  // dropped, and an empty group is omitted entirely.
  const composerDefaults = readComposerDefaults(preferences.composerDefaults);
  if (composerDefaults) {
    serialized.composerDefaults = composerDefaults;
  }
  // Revalidate so an unknown mode, empty id or blank effort never reaches storage.
  const analysisRunner = readAnalysisRunner(preferences.analysisRunner);
  if (analysisRunner) {
    serialized.analysisRunner = analysisRunner;
  }
  // Revalidate so a chord the matcher cannot rebuild never reaches storage.
  const shortcuts = readShortcuts(preferences.shortcuts);
  if (shortcuts) {
    serialized.shortcuts = shortcuts;
  }
  // Revalidate so a non-boolean or unknown appearance field never reaches storage.
  const appearance = readAppearance(preferences.appearance);
  if (appearance) {
    serialized.appearance = appearance;
  }
  // Revalidate so unknown items and an empty hidden list never reach storage.
  const contextPanel = readContextPanel(preferences.contextPanel);
  if (contextPanel) {
    serialized.contextPanel = contextPanel;
  }
  if (preferences.language !== undefined) {
    serialized.language = normalizeLanguagePreference(preferences.language);
  }
  // Revalidate so an invalid interval or unknown schedule field never reaches storage.
  const updateChecks = readUpdateChecks(preferences.updateChecks);
  if (updateChecks) {
    serialized.updateChecks = updateChecks;
  }
  // Revalidate so a non-finite or non-positive timestamp never reaches storage.
  const agentSetup = readAgentSetup(preferences.agentSetup);
  if (agentSetup) {
    serialized.agentSetup = agentSetup;
  }
  try {
    storage.setItem(PREFERENCES_KEY, JSON.stringify(serialized));
  } catch {
    // Blocked or full storage keeps the choice session-only, never a failure.
  }
}

/** Merges a preference patch group by group, keeping untouched groups intact. */
function mergePreferences(
  current: UiPreferences,
  patch: UiPreferences,
): UiPreferences {
  return {
    layout: patch.layout
      ? { ...current.layout, ...patch.layout }
      : current.layout,
    sidebar: patch.sidebar
      ? readSidebar({ ...current.sidebar, ...patch.sidebar })
      : current.sidebar,
    drawer: patch.drawer
      ? { ...current.drawer, ...patch.drawer }
      : current.drawer,
    diff: patch.diff ? { ...current.diff, ...patch.diff } : current.diff,
    favoriteModels:
      patch.favoriteModels !== undefined
        ? (readFavoriteModels(patch.favoriteModels) ?? [])
        : current.favoriteModels,
    // A stored `reasoningEffort: null` is meaningful, so a field-wise spread
    // keeps it instead of a nullish fallback restoring a default.
    composerDefaults: patch.composerDefaults
      ? { ...current.composerDefaults, ...patch.composerDefaults }
      : current.composerDefaults,
    analysisRunner: patch.analysisRunner
      ? readAnalysisRunner({
          ...current.analysisRunner,
          ...patch.analysisRunner,
        })
      : current.analysisRunner,
    shortcuts: patch.shortcuts
      ? readShortcuts({ ...current.shortcuts, ...patch.shortcuts })
      : current.shortcuts,
    appearance: patch.appearance
      ? readAppearance({ ...current.appearance, ...patch.appearance })
      : current.appearance,
    contextPanel: patch.contextPanel
      ? readContextPanel({
          hidden: patch.contextPanel.hidden ?? current.contextPanel?.hidden,
        })
      : current.contextPanel,
    language:
      patch.language !== undefined
        ? normalizeLanguagePreference(patch.language)
        : current.language,
    updateChecks: patch.updateChecks
      ? readUpdateChecks({ ...current.updateChecks, ...patch.updateChecks })
      : current.updateChecks,
    agentSetup: patch.agentSetup
      ? readAgentSetup({ ...current.agentSetup, ...patch.agentSetup })
      : current.agentSetup,
  };
}

function emptyHostState(): HostState {
  return {
    projects: [],
    browser: emptyBrowserState(),
    plugins: emptyPluginState(),
    threads: [],
    archivedThreads: {},
    turnsByThread: {},
    hasOlderTurnsByThread: {},
    recentThreadIds: [],
    queuedTurns: {},
    activeTurns: {},
    approvalsByThread: {},
    activitiesByThread: {},
    subagentRunsByThread: {},
    backgroundTasksByThread: {},
    subagentItemsByRun: {},
    subagentHistoryCompleteByRun: {},
    agentTeamWorkers: {},
    workerItems: {},
    workerTurns: {},
    workerHotSnapshots: {},
    agentTeamWorkerEvents: {},
    agentTeamWorkerDecisions: {},
    agentTeamPolicy: null,
    agentTeamPolicyByThread: {},
    playbookRuns: {},
    threadArtifacts: {},
    checkpointByThread: {},
    hotByThread: {},
    lastSeqByThread: {},
    workspacesByProject: {},
    checkpointsByThread: {},
    attachmentsByThread: {},
    pullRequestsByThread: {},
    quickActionsByWorkspace: {},
    quickActionsVersionByWorkspace: {},
    actionApprovalsByWorkspace: {},
    fileChangesVersionByWorkspace: {},
  };
}

/**
 * Slice an unconnected host reads as. The child-run projections stay absent
 * until the host actually reports one, while the parent collections remain
 * empty rather than throwing on a read of a host that has not connected yet.
 */
const UNKNOWN_HOST_STATE: HostState = (() => {
  const legacy: Partial<HostState> = { ...emptyHostState() };
  delete legacy.subagentRunsByThread;
  delete legacy.backgroundTasksByThread;
  delete legacy.subagentItemsByRun;
  delete legacy.subagentHistoryCompleteByRun;
  return legacy as HostState;
})();

/**
 * Wraps the host record so reading an id that never connected yields the
 * empty slice above. Writes and enumeration keep touching only real hosts.
 */
function withHostLookup(
  hosts: Record<HostId, HostState>,
): Record<HostId, HostState> {
  return new Proxy(hosts, {
    get(target, property, receiver) {
      if (typeof property === "string" && !(property in target)) {
        return UNKNOWN_HOST_STATE;
      }
      return Reflect.get(target, property, receiver);
    },
  });
}

function emptyHotSnapshot(turnId: string): TurnHotSnapshot {
  return {
    turn_id: turnId,
    delta_seq: 0,
    base_seq: 0,
    first_token_at: null,
    text: "",
    reasoning: "",
    active_tools: [],
    approx_bytes: 0,
    overflow_blob_sha256: null,
    overflow_truncated: false,
  };
}

function withoutHotSnapshot(host: HostState, threadId: string): HostState {
  if (!(threadId in host.hotByThread)) {
    return host;
  }
  const hotByThread = { ...host.hotByThread };
  delete hotByThread[threadId];
  return { ...host, hotByThread };
}

/**
 * Collects every Agent Worker id whose cached slices belong to one thread,
 * including workers only known through their event or decision records.
 */
function workerEventSliceKeys(host: HostState, threadId: string): Set<string> {
  const key = normalizeThreadKey(threadId);
  const ids = new Set<string>();
  for (const worker of host.agentTeamWorkers?.[key] ?? []) {
    ids.add(worker.worker_id);
  }
  for (const [workerId, events] of Object.entries(
    host.agentTeamWorkerEvents ?? {},
  )) {
    if (
      events.some((entry) => normalizeThreadKey(entry.parent_thread_id) === key)
    ) {
      ids.add(workerId);
    }
  }
  for (const [workerId, decisions] of Object.entries(
    host.agentTeamWorkerDecisions ?? {},
  )) {
    if (
      decisions.some(
        (entry) => normalizeThreadKey(entry.parent_thread_id) === key,
      )
    ) {
      ids.add(workerId);
    }
  }
  return ids;
}

/** Drops the event/decision slices of the supplied Agent Worker ids. */
function omitWorkerEventSlices(
  host: HostState,
  workerIds: ReadonlySet<string>,
): Pick<HostState, "agentTeamWorkerEvents" | "agentTeamWorkerDecisions"> {
  const prune = <T>(
    record: Record<string, T[]> | undefined,
  ): Record<string, T[]> | undefined => {
    if (!record) {
      return record;
    }
    let changed = false;
    const next: Record<string, T[]> = {};
    for (const [workerId, entries] of Object.entries(record)) {
      if (workerIds.has(workerId)) {
        changed = true;
        continue;
      }
      next[workerId] = entries;
    }
    return changed ? next : record;
  };
  return {
    agentTeamWorkerEvents: prune(host.agentTeamWorkerEvents),
    agentTeamWorkerDecisions: prune(host.agentTeamWorkerDecisions),
  };
}

/**
 * Upserts one thread row. A live event carries its envelope's committed seq:
 * when present, it wins unless the known row is already past that seq, so an
 * older fixture timestamp cannot reject a fresh event while a stale replay or
 * global-summary copy still cannot regress live state. Without an event seq
 * (snapshot and HTTP merges) the newer row by `last_event_seq` then `updated_at`
 * wins. An archived chosen row leaves the visible project lists and is retained
 * separately; clearing its archive marker moves it back.
 */
function withThread(
  host: HostState,
  incoming: Thread,
  eventSeq?: number,
): HostState {
  const id = incoming.thread_id;
  const current =
    host.threads.find((item) => item.thread_id === id) ??
    host.archivedThreads[id];
  let thread: Thread;
  if (eventSeq !== undefined && eventSeq > 0) {
    thread =
      current !== undefined && current.last_event_seq > eventSeq
        ? current
        : incoming;
  } else {
    thread = current ? preferNewerThread(current, incoming) : incoming;
  }
  const archivedThreads = { ...host.archivedThreads };
  if (thread.archived_at !== null && thread.archived_at !== undefined) {
    archivedThreads[id] = thread;
    return {
      ...host,
      threads: host.threads.filter((item) => item.thread_id !== id),
      archivedThreads,
    };
  }
  delete archivedThreads[id];
  const index = host.threads.findIndex((item) => item.thread_id === id);
  const threads =
    index === -1
      ? [...host.threads, thread]
      : host.threads.map((item) => (item.thread_id === id ? thread : item));
  return { ...host, threads, archivedThreads };
}

/** Drops a deleted thread row and every per-thread slice it owned. */
function withoutThread(host: HostState, threadId: string): HostState {
  const omit = <T>(record: Record<string, T>): Record<string, T> => {
    if (!(threadId in record)) {
      return record;
    }
    const next = { ...record };
    delete next[threadId];
    return next;
  };
  const archivedThreads = { ...host.archivedThreads };
  delete archivedThreads[threadId];
  const items = { ...host.subagentItemsByRun };
  const historyComplete = {
    ...(host.subagentHistoryCompleteByRun ?? {}),
  };
  for (const run of host.subagentRunsByThread[threadId] ?? []) {
    delete items[run.subagent_id];
    delete historyComplete[run.subagent_id];
  }
  const workerItems = { ...host.workerItems };
  const workerTurns = { ...host.workerTurns };
  const workerHotSnapshots = { ...host.workerHotSnapshots };
  const workerIds = workerEventSliceKeys(host, threadId);
  for (const workerId of workerIds) {
    delete workerItems[workerId];
    delete workerTurns[workerId];
    delete workerHotSnapshots[workerId];
  }
  const eventSlices = omitWorkerEventSlices(host, workerIds);
  return {
    ...host,
    threads: host.threads.filter((thread) => thread.thread_id !== threadId),
    archivedThreads,
    turnsByThread: omit(host.turnsByThread),
    hasOlderTurnsByThread: omit(host.hasOlderTurnsByThread ?? {}),
    recentThreadIds: (host.recentThreadIds ?? []).filter(
      (id) => id !== threadId,
    ),
    queuedTurns: omit(host.queuedTurns),
    activeTurns: omit(host.activeTurns),
    approvalsByThread: omit(host.approvalsByThread),
    activitiesByThread: omit(host.activitiesByThread),
    subagentRunsByThread: omit(host.subagentRunsByThread),
    backgroundTasksByThread: omit(host.backgroundTasksByThread),
    subagentItemsByRun: items,
    subagentHistoryCompleteByRun: historyComplete,
    agentTeamWorkers: omit(host.agentTeamWorkers ?? {}),
    workerItems,
    workerTurns,
    workerHotSnapshots,
    agentTeamWorkerEvents: eventSlices.agentTeamWorkerEvents,
    agentTeamWorkerDecisions: eventSlices.agentTeamWorkerDecisions,
    agentTeamPolicyByThread: omit(host.agentTeamPolicyByThread ?? {}),
    playbookRuns: omit(host.playbookRuns ?? {}),
    threadArtifacts: omit(host.threadArtifacts ?? {}),
    checkpointByThread: omit(host.checkpointByThread),
    checkpointsByThread: omit(host.checkpointsByThread),
    hotByThread: omit(host.hotByThread),
    attachmentsByThread: omit(host.attachmentsByThread),
    pullRequestsByThread: omit(host.pullRequestsByThread),
    lastSeqByThread: omit(host.lastSeqByThread),
  };
}

/**
 * Drops the cached per-thread slices of a thread without touching its thread
 * row or committed sequence watermark, so an LRU eviction preserves discovery
 * and reconnect cursors while releasing history memory.
 */
function withoutThreadCache(host: HostState, threadId: string): HostState {
  const omit = <T>(
    record: Record<string, T> | undefined,
  ): Record<string, T> => {
    if (!record || !(threadId in record)) {
      return record ?? {};
    }
    const next = { ...record };
    delete next[threadId];
    return next;
  };
  const workerIds = workerEventSliceKeys(host, threadId);
  const hasKey =
    threadId in host.turnsByThread ||
    threadId in host.queuedTurns ||
    threadId in host.activeTurns ||
    threadId in host.approvalsByThread ||
    threadId in host.activitiesByThread ||
    threadId in host.subagentRunsByThread ||
    threadId in host.backgroundTasksByThread ||
    threadId in host.checkpointByThread ||
    threadId in host.checkpointsByThread ||
    threadId in host.hotByThread ||
    threadId in host.attachmentsByThread ||
    threadId in host.pullRequestsByThread ||
    threadId in (host.agentTeamWorkers ?? {}) ||
    threadId in (host.agentTeamPolicyByThread ?? {}) ||
    threadId in (host.playbookRuns ?? {}) ||
    threadId in (host.threadArtifacts ?? {}) ||
    threadId in (host.hasOlderTurnsByThread ?? {}) ||
    workerIds.size > 0;
  if (!hasKey) {
    return host;
  }
  const items = { ...host.subagentItemsByRun };
  const historyComplete = {
    ...(host.subagentHistoryCompleteByRun ?? {}),
  };
  for (const run of host.subagentRunsByThread[threadId] ?? []) {
    delete items[run.subagent_id];
    delete historyComplete[run.subagent_id];
  }
  const workerItems = { ...host.workerItems };
  const workerTurns = { ...host.workerTurns };
  const workerHotSnapshots = { ...host.workerHotSnapshots };
  for (const workerId of workerIds) {
    delete workerItems[workerId];
    delete workerTurns[workerId];
    delete workerHotSnapshots[workerId];
  }
  const eventSlices = omitWorkerEventSlices(host, workerIds);
  const optimisticCancels = host.optimisticCancels
    ? { ...host.optimisticCancels }
    : undefined;
  if (optimisticCancels) {
    delete optimisticCancels[threadId];
  }
  return {
    ...host,
    turnsByThread: omit(host.turnsByThread),
    hasOlderTurnsByThread: omit(host.hasOlderTurnsByThread),
    queuedTurns: omit(host.queuedTurns),
    activeTurns: omit(host.activeTurns),
    approvalsByThread: omit(host.approvalsByThread),
    activitiesByThread: omit(host.activitiesByThread),
    subagentRunsByThread: omit(host.subagentRunsByThread),
    backgroundTasksByThread: omit(host.backgroundTasksByThread),
    subagentItemsByRun: items,
    subagentHistoryCompleteByRun: historyComplete,
    agentTeamWorkers: omit(host.agentTeamWorkers ?? {}),
    workerItems,
    workerTurns,
    workerHotSnapshots,
    agentTeamWorkerEvents: eventSlices.agentTeamWorkerEvents,
    agentTeamWorkerDecisions: eventSlices.agentTeamWorkerDecisions,
    agentTeamPolicyByThread: omit(host.agentTeamPolicyByThread ?? {}),
    playbookRuns: omit(host.playbookRuns ?? {}),
    threadArtifacts: omit(host.threadArtifacts ?? {}),
    checkpointByThread: omit(host.checkpointByThread),
    checkpointsByThread: omit(host.checkpointsByThread),
    hotByThread: omit(host.hotByThread),
    attachmentsByThread: omit(host.attachmentsByThread),
    pullRequestsByThread: omit(host.pullRequestsByThread),
    optimisticCancels,
  };
}

/**
 * Moves a thread to the most-recent end of the visited LRU and evicts the
 * cached slices of threads beyond {@link RECENT_THREAD_CACHE_LIMIT}.
 */
function withTouchedThread(host: HostState, threadId: string): HostState {
  const order = host.recentThreadIds ?? [];
  if (order[order.length - 1] === threadId) {
    return host;
  }
  const next = [...order.filter((id) => id !== threadId), threadId];
  const evicted = next.splice(
    0,
    Math.max(0, next.length - RECENT_THREAD_CACHE_LIMIT),
  );
  let touched: HostState = { ...host, recentThreadIds: next };
  for (const id of evicted) {
    touched = withoutThreadCache(touched, id);
  }
  return touched;
}

/**
 * Drops a deleted project row and every thread it owned. Each thread leaves
 * with its turns, queued turns, approvals and hot snapshot through the same
 * pruning a single thread deletion uses.
 */
function withoutProject(host: HostState, projectId: string): HostState {
  const threadIds = [...host.threads, ...Object.values(host.archivedThreads)]
    .filter((thread) => thread.project_id === projectId)
    .map((thread) => thread.thread_id);
  let next = host;
  for (const threadId of threadIds) {
    next = withoutThread(next, threadId);
  }
  const workspacesByProject = { ...next.workspacesByProject };
  delete workspacesByProject[projectId];
  return {
    ...next,
    projects: next.projects.filter(
      (project) => project.project_id !== projectId,
    ),
    workspacesByProject,
  };
}

/**
 * Updates only the thread row's status, leaving its committed sequence
 * watermark and every other field intact.
 */
function withThreadStatus(
  host: HostState,
  threadId: string,
  status: Thread["status"],
): HostState {
  if (!host.threads.some((thread) => thread.thread_id === threadId)) {
    return host;
  }
  return {
    ...host,
    threads: host.threads.map((thread) =>
      thread.thread_id === threadId ? { ...thread, status } : thread,
    ),
  };
}

/** Thread status a finished turn leaves behind, or `null` while it still runs. */
function threadStatusForTurn(
  turnStatus: Turn["status"],
): Thread["status"] | null {
  switch (turnStatus) {
    case "completed":
      return "idle";
    case "failed":
      return "error";
    case "cancelled":
    case "interrupted":
      return "interrupted";
    default:
      return null;
  }
}

/** Picks the surviving row for a thread id present in the store and a snapshot. */
function preferNewerThread(current: Thread, incoming: Thread): Thread {
  if (incoming.last_event_seq !== current.last_event_seq) {
    return incoming.last_event_seq > current.last_event_seq
      ? incoming
      : current;
  }
  return incoming.updated_at >= current.updated_at ? incoming : current;
}

/**
 * Applies an HTTP thread list for one project on top of live state. Rows of
 * other projects are untouched, shared ids never regress, and a store-only row
 * survives while a live `thread_created` event created it in this session or it
 * already holds a committed sequence watermark; other absent rows are stale.
 */
function mergeThreadSnapshot(
  host: HostState,
  projectId: string,
  incoming: Thread[],
  createdLive: (threadId: string) => boolean,
): HostState {
  const pending = new Map(
    incoming.map((thread) => [thread.thread_id, thread] as const),
  );
  const threads: Thread[] = [];
  const archivedThreads = { ...host.archivedThreads };
  for (const existing of host.threads) {
    const next = pending.get(existing.thread_id);
    if (next) {
      pending.delete(existing.thread_id);
      const chosen = preferNewerThread(existing, next);
      if (chosen.archived_at !== null && chosen.archived_at !== undefined) {
        archivedThreads[chosen.thread_id] = chosen;
      } else {
        delete archivedThreads[chosen.thread_id];
        threads.push(chosen);
      }
      continue;
    }
    if (existing.project_id === "") {
      // A queue placeholder carries no project; an authoritative listing wins.
      continue;
    }
    if (existing.project_id !== projectId) {
      threads.push(existing);
      continue;
    }
    const hasWatermark = (host.lastSeqByThread[existing.thread_id] ?? 0) > 0;
    if (hasWatermark || createdLive(existing.thread_id)) {
      threads.push(existing);
    }
  }
  for (const [threadId, next] of pending) {
    const archived = host.archivedThreads[threadId];
    const chosen = archived ? preferNewerThread(archived, next) : next;
    if (chosen.archived_at !== null && chosen.archived_at !== undefined) {
      archivedThreads[threadId] = chosen;
    } else {
      delete archivedThreads[threadId];
      threads.push(chosen);
    }
  }
  return { ...host, threads, archivedThreads };
}

function withApproval(host: HostState, approval: Approval): HostState {
  const threadId = approval.thread_id;
  return {
    ...host,
    approvalsByThread: {
      ...host.approvalsByThread,
      [threadId]: upsertById(
        host.approvalsByThread[threadId] ?? [],
        approval,
        (item) => item.approval_id,
      ),
    },
  };
}

/** Converts a live run into its summary projection, keeping a bounded launch prompt. */
function subagentSummaryOf(run: SubagentRun): SubagentSummary {
  const prompt = run.prompt?.trim() ? run.prompt.trim() : null;
  return {
    ...run,
    prompt,
  };
}

/**
 * Merges a newer child-run projection without losing parent links or launch
 * prompt the older summary already supplied. A completion frame may omit them.
 */
function mergeSubagentSummary(
  existing: SubagentSummary | undefined,
  incoming: SubagentSummary,
): SubagentSummary {
  if (!existing) {
    return incoming;
  }
  return {
    ...existing,
    ...incoming,
    prompt: incoming.prompt ?? existing.prompt ?? null,
    parent_turn_id: incoming.parent_turn_id ?? existing.parent_turn_id,
    parent_tool_call_id:
      incoming.parent_tool_call_id ?? existing.parent_tool_call_id,
  };
}

/**
 * Upserts one background task by id, keeping a deterministic started-at order
 * so streamed updates never reshuffle existing rows.
 */
function withBackgroundTask(
  host: HostState,
  task: BackgroundTaskSummary,
): HostState {
  const key = normalizeThreadKey(task.thread_id);
  const existing = host.backgroundTasksByThread[key] ?? [];
  const incoming = existing.some((item) => item.task_id === task.task_id)
    ? existing.map((item) => (item.task_id === task.task_id ? task : item))
    : [...existing, task];
  const next = [...incoming].sort(
    (left, right) =>
      left.started_at - right.started_at ||
      left.task_id.localeCompare(right.task_id),
  );
  return {
    ...host,
    backgroundTasksByThread: { ...host.backgroundTasksByThread, [key]: next },
  };
}

function withSubagentSummary(
  host: HostState,
  threadId: string,
  summary: SubagentSummary,
): HostState {
  const key = normalizeThreadKey(threadId);
  const runs = host.subagentRunsByThread[key] ?? [];
  const index = runs.findIndex(
    (run) => run.subagent_id === summary.subagent_id,
  );
  const next =
    index === -1
      ? [...runs, summary]
      : runs.map((run) =>
          run.subagent_id === summary.subagent_id
            ? mergeSubagentSummary(run, summary)
            : run,
        );
  return {
    ...host,
    subagentRunsByThread: { ...host.subagentRunsByThread, [key]: next },
  };
}

/**
 * Merges child evidence items by their per-run sequence and orders them by
 * ordinal. A replayed delta that the snapshot already carried stays a single
 * row.
 */
function mergeSubagentItems(
  existing: SubagentItem[],
  incoming: SubagentItem[],
): SubagentItem[] {
  const bySequence = new Map<number, SubagentItem>();
  for (const item of existing) {
    bySequence.set(item.sequence, item);
  }
  for (const item of incoming) {
    if (!bySequence.has(item.sequence)) {
      bySequence.set(item.sequence, item);
    }
  }
  return [...bySequence.values()].sort(
    (left, right) =>
      left.ordinal - right.ordinal || left.sequence - right.sequence,
  );
}

function capSubagentItems(items: SubagentItem[]): SubagentItem[] {
  return items.length > MAX_SUBAGENT_ITEMS_PER_RUN
    ? items.slice(items.length - MAX_SUBAGENT_ITEMS_PER_RUN)
    : items;
}

function withoutSubagentHistoryComplete(
  host: HostState,
  subagentId: string,
): HostState {
  const current = host.subagentHistoryCompleteByRun ?? {};
  if (!(subagentId in current)) {
    return host;
  }
  const next = { ...current };
  delete next[subagentId];
  return { ...host, subagentHistoryCompleteByRun: next };
}

function withSubagentItem(
  host: HostState,
  subagentId: string,
  item: SubagentItem,
): HostState {
  const existing = host.subagentItemsByRun[subagentId];
  let nextItems: SubagentItem[];
  if (!existing || existing.length === 0) {
    nextItems = [item];
  } else {
    const last = existing[existing.length - 1];
    if (item.sequence === last.sequence) {
      return host;
    }
    if (
      item.sequence > last.sequence &&
      (item.ordinal > last.ordinal ||
        (item.ordinal === last.ordinal && item.sequence > last.sequence))
    ) {
      nextItems = [...existing, item];
    } else {
      nextItems = mergeSubagentItems(existing, [item]);
    }
  }
  return {
    ...host,
    subagentItemsByRun: {
      ...host.subagentItemsByRun,
      [subagentId]: capSubagentItems(nextItems),
    },
  };
}

/**
 * Replaces one thread's run list from a snapshot and drops evidence for runs
 * the authoritative snapshot no longer lists.
 */
function withSubagentSnapshot(
  host: HostState,
  threadId: string,
  runs: SubagentSummary[],
  reset = false,
): HostState {
  const key = normalizeThreadKey(threadId);
  const previous = host.subagentRunsByThread[key] ?? [];
  const previousById = new Map(previous.map((run) => [run.subagent_id, run]));
  const keep = new Set(runs.map((run) => run.subagent_id));
  const items = { ...host.subagentItemsByRun };
  const historyComplete = {
    ...(host.subagentHistoryCompleteByRun ?? {}),
  };
  for (const run of previous) {
    if (!keep.has(run.subagent_id)) {
      delete items[run.subagent_id];
      delete historyComplete[run.subagent_id];
    }
  }
  for (const run of runs) {
    const before = previousById.get(run.subagent_id);
    if (
      reset ||
      !before ||
      before.last_sequence !== run.last_sequence ||
      before.item_count !== run.item_count
    ) {
      delete historyComplete[run.subagent_id];
    }
  }
  return {
    ...host,
    subagentRunsByThread: { ...host.subagentRunsByThread, [key]: runs },
    subagentItemsByRun: items,
    subagentHistoryCompleteByRun: historyComplete,
  };
}

/** Orders Agent Workers by creation time while keeping stable ties. */
function compareAgentTeamWorkers(
  left: AgentTeamWorkerSummary,
  right: AgentTeamWorkerSummary,
): number {
  return (
    left.created_at - right.created_at ||
    left.worker_id.localeCompare(right.worker_id)
  );
}

/**
 * Keeps the optional orchestration projections of an older worker row when a
 * live update omits them; an explicit `null` from the host still clears them.
 */
function mergeAgentTeamWorkerProjection(
  existing: AgentTeamWorkerSummary | undefined,
  incoming: AgentTeamWorkerSummary,
): AgentTeamWorkerSummary {
  if (!existing) {
    return incoming;
  }
  return {
    ...incoming,
    direction:
      incoming.direction !== undefined
        ? incoming.direction
        : existing.direction,
    stage_id:
      incoming.stage_id !== undefined ? incoming.stage_id : existing.stage_id,
    latest_progress:
      incoming.latest_progress !== undefined
        ? incoming.latest_progress
        : existing.latest_progress,
    progress_updated_at:
      incoming.progress_updated_at !== undefined
        ? incoming.progress_updated_at
        : existing.progress_updated_at,
    pending_decision:
      incoming.pending_decision !== undefined
        ? incoming.pending_decision
        : existing.pending_decision,
  };
}

/** Upserts one Agent Worker projection into its parent thread slice. */
function withAgentTeamWorker(
  host: HostState,
  worker: AgentTeamWorkerSummary,
): HostState {
  const key = normalizeThreadKey(worker.parent_thread_id);
  const existing = host.agentTeamWorkers?.[key] ?? [];
  const previous = existing.find((item) => item.worker_id === worker.worker_id);
  const next = upsertById(
    existing,
    mergeAgentTeamWorkerProjection(previous, worker),
    (item) => item.worker_id,
  ).sort(compareAgentTeamWorkers);
  return {
    ...host,
    agentTeamWorkers: {
      ...(host.agentTeamWorkers ?? {}),
      [key]: next,
    },
  };
}

/** Authoritatively replaces a thread's Agent Workers with a server snapshot. */
function withAgentTeamWorkerSnapshot(
  host: HostState,
  threadId: string,
  workers: AgentTeamWorkerSummary[],
): HostState {
  const key = normalizeThreadKey(threadId);
  const previous = host.agentTeamWorkers?.[key] ?? [];
  let next: AgentTeamWorkerSummary[] = [];
  for (const worker of workers) {
    next = upsertById(next, worker, (item) => item.worker_id);
  }
  next.sort(compareAgentTeamWorkers);
  const keep = new Set(next.map((worker) => worker.worker_id));
  const workerItems = { ...(host.workerItems ?? {}) };
  const workerTurns = { ...(host.workerTurns ?? {}) };
  const workerHotSnapshots = { ...(host.workerHotSnapshots ?? {}) };
  const dropped = new Set<string>();
  for (const worker of previous) {
    if (!keep.has(worker.worker_id)) {
      delete workerItems[worker.worker_id];
      delete workerTurns[worker.worker_id];
      delete workerHotSnapshots[worker.worker_id];
      dropped.add(worker.worker_id);
    }
  }
  const eventSlices = omitWorkerEventSlices(host, dropped);
  return {
    ...host,
    agentTeamWorkers: {
      ...(host.agentTeamWorkers ?? {}),
      [key]: next,
    },
    workerItems,
    workerTurns,
    workerHotSnapshots,
    agentTeamWorkerEvents: eventSlices.agentTeamWorkerEvents,
    agentTeamWorkerDecisions: eventSlices.agentTeamWorkerDecisions,
  };
}

/** Merges Agent Worker trace items deduplicated by their per-worker sequence. */
function mergeWorkerItems(
  existing: readonly AgentTeamWorkerItem[],
  incoming: readonly AgentTeamWorkerItem[],
): AgentTeamWorkerItem[] {
  const bySequence = new Map<number, AgentTeamWorkerItem>();
  for (const item of existing) {
    bySequence.set(item.sequence, item);
  }
  for (const item of incoming) {
    if (!bySequence.has(item.sequence)) {
      bySequence.set(item.sequence, item);
    }
  }
  return [...bySequence.values()].sort(
    (left, right) => left.sequence - right.sequence,
  );
}

/** Orders Agent Worker events by host time with stable id ties. */
function compareWorkerEvents(
  left: AgentTeamWorkerEvent,
  right: AgentTeamWorkerEvent,
): number {
  return (
    left.created_at - right.created_at ||
    left.event_id.localeCompare(right.event_id)
  );
}

/** Merges worker events deduplicated by `event_id` and ordered by time. */
function mergeWorkerEvents(
  existing: readonly AgentTeamWorkerEvent[],
  incoming: readonly AgentTeamWorkerEvent[],
): AgentTeamWorkerEvent[] {
  let merged = existing.slice();
  for (const event of incoming) {
    merged = upsertById(merged, event, (item) => item.event_id);
  }
  return merged.sort(compareWorkerEvents);
}

/** Orders Agent Worker decisions by creation time with stable id ties. */
function compareWorkerDecisions(
  left: AgentTeamWorkerDecision,
  right: AgentTeamWorkerDecision,
): number {
  return (
    left.created_at - right.created_at ||
    left.decision_id.localeCompare(right.decision_id)
  );
}

/** Merges worker decisions deduplicated by `decision_id` and ordered by time. */
function mergeWorkerDecisions(
  existing: readonly AgentTeamWorkerDecision[],
  incoming: readonly AgentTeamWorkerDecision[],
): AgentTeamWorkerDecision[] {
  let merged = existing.slice();
  for (const decision of incoming) {
    merged = upsertById(merged, decision, (item) => item.decision_id);
  }
  return merged.sort(compareWorkerDecisions);
}

function withWorkerItem(host: HostState, item: AgentTeamWorkerItem): HostState {
  const existing = host.workerItems?.[item.worker_id] ?? [];
  return {
    ...host,
    workerItems: {
      ...(host.workerItems ?? {}),
      [item.worker_id]: mergeWorkerItems(existing, [item]),
    },
  };
}

/** Orders structured Agent Worker turns by ordinal and stable ties. */
function compareWorkerTurns(
  left: AgentTeamWorkerTurn,
  right: AgentTeamWorkerTurn,
): number {
  return (
    left.ordinal - right.ordinal ||
    left.created_at - right.created_at ||
    left.turn_id.localeCompare(right.turn_id)
  );
}

function sortWorkerTurns(
  turns: readonly AgentTeamWorkerTurn[],
): AgentTeamWorkerTurn[] {
  return [...turns].sort(compareWorkerTurns);
}

function withoutWorkerHotSnapshot(
  host: HostState,
  workerId: string,
  turnId?: string,
): HostState {
  const existing = host.workerHotSnapshots?.[workerId];
  if (!existing) {
    return host;
  }
  if (turnId !== undefined && existing.turn_id !== turnId) {
    return host;
  }
  const workerHotSnapshots = { ...(host.workerHotSnapshots ?? {}) };
  delete workerHotSnapshots[workerId];
  return { ...host, workerHotSnapshots };
}

/** Upserts one structured Agent Worker turn, clearing its hot snapshot once terminal. */
function withWorkerTurn(host: HostState, turn: AgentTeamWorkerTurn): HostState {
  const workerId = turn.worker_id;
  const existing = host.workerTurns?.[workerId] ?? [];
  const turns = sortWorkerTurns(
    upsertById(existing, turn, (item) => item.turn_id),
  );
  const updated: HostState = {
    ...host,
    workerTurns: {
      ...(host.workerTurns ?? {}),
      [workerId]: turns,
    },
  };
  return TERMINAL_TURN_STATUSES.has(turn.status)
    ? withoutWorkerHotSnapshot(updated, workerId, turn.turn_id)
    : updated;
}

function emptyWorkerHotSnapshot(
  workerId: string,
  turnId: string,
): AgentTeamWorkerHotSnapshot {
  return {
    worker_id: workerId,
    turn_id: turnId,
    delta_seq: 0,
    base_seq: 0,
    first_token_at: null,
    text: "",
    reasoning: "",
    active_tools: [],
    items: null,
    approx_bytes: 0,
    overflow_blob_sha256: null,
    overflow_truncated: false,
  };
}

/** Applies the shared 4 MiB cap and 64 KiB tail window to a worker hot snapshot. */
function capWorkerHotSnapshot(
  snapshot: AgentTeamWorkerHotSnapshot,
): AgentTeamWorkerHotSnapshot {
  const itemsBytes = snapshot.items
    ? snapshot.items.reduce(
        (total, item) => total + (item.text ? item.text.length : 0),
        0,
      )
    : 0;
  const total = snapshot.text.length + snapshot.reasoning.length + itemsBytes;
  if (total <= MAX_HOT_SNAPSHOT_BYTES) {
    return snapshot;
  }
  const text = tailWindow(snapshot.text, HOT_TAIL_WINDOW_BYTES);
  const reasoning = tailWindow(snapshot.reasoning, HOT_TAIL_WINDOW_BYTES);
  let items = snapshot.items ?? null;
  if (items && itemsBytes > MAX_HOT_SNAPSHOT_BYTES) {
    items = items.map((item) =>
      item.text && item.text.length > HOT_TAIL_WINDOW_BYTES
        ? { ...item, text: tailWindow(item.text, HOT_TAIL_WINDOW_BYTES) }
        : item,
    );
  }
  return {
    ...snapshot,
    text,
    reasoning,
    items,
    approx_bytes: text.length + reasoning.length,
    overflow_truncated: true,
  };
}

function withWorkerHotSnapshot(
  host: HostState,
  snapshot: AgentTeamWorkerHotSnapshot,
): HostState {
  const existing = host.workerHotSnapshots?.[snapshot.worker_id];
  if (
    existing &&
    existing.turn_id === snapshot.turn_id &&
    existing.delta_seq > snapshot.delta_seq
  ) {
    return host;
  }
  return {
    ...host,
    workerHotSnapshots: {
      ...(host.workerHotSnapshots ?? {}),
      [snapshot.worker_id]: capWorkerHotSnapshot(snapshot),
    },
  };
}

function upsertWorkerHotItem(
  items: TurnItem[] | null | undefined,
  incoming: TurnItem,
): TurnItem[] {
  const next = items ? [...items] : [];
  const index = next.findIndex((item) => item.item_id === incoming.item_id);
  if (index >= 0) {
    next[index] = incoming;
  } else {
    next.push(incoming);
  }
  return next.sort(
    (left, right) =>
      left.ordinal - right.ordinal || left.item_id.localeCompare(right.item_id),
  );
}

/** Merges one live worker turn delta into the worker's in-memory hot snapshot. */
function applyWorkerHotDelta(
  host: HostState,
  delta: AgentTeamWorkerTurnDelta,
): HostState {
  const existing = host.workerHotSnapshots?.[delta.worker_id];
  const base =
    existing && existing.turn_id === delta.turn_id
      ? existing
      : emptyWorkerHotSnapshot(delta.worker_id, delta.turn_id);
  const terminalStatus =
    delta.status !== null && TERMINAL_TURN_STATUSES.has(delta.status);
  if (delta.delta_seq <= base.delta_seq) {
    return terminalStatus
      ? withoutWorkerHotSnapshot(host, delta.worker_id, delta.turn_id)
      : host;
  }
  const now = Date.now();
  let next: AgentTeamWorkerHotSnapshot = {
    ...base,
    delta_seq: delta.delta_seq,
    first_token_at: base.first_token_at ?? now,
  };
  const joinFlat = (
    current: string,
    incoming: string,
    startedNew: boolean,
  ): string =>
    startedNew &&
    current.length > 0 &&
    !current.endsWith("\n") &&
    !incoming.startsWith("\n")
      ? `${current}\n\n${incoming}`
      : current + incoming;
  if (delta.kind === "text" && delta.text_delta) {
    const text = delta.text_delta;
    const seedItems: TurnItem[] =
      base.items && base.items.length > 0
        ? base.items
        : base.text.length > 0
          ? [
              {
                item_id: `${delta.turn_id}:item:0`,
                ordinal: 0,
                kind: "assistant_text",
                segment_id: delta.segment_id ?? null,
                text: base.text,
                tool_call_id: null,
                approval_id: null,
                subagent_id: null,
                payload: null,
                created_at: now,
                finished_at: now,
              },
            ]
          : [];
    const { items, startedNew } = appendHotTextItem(
      seedItems,
      delta.turn_id,
      "assistant_text",
      text,
      delta.segment_id,
      now,
    );
    next = {
      ...next,
      text: joinFlat(base.text, text, startedNew),
      items,
      approx_bytes: base.approx_bytes + text.length,
    };
  } else if (delta.kind === "reasoning" && delta.reasoning_delta) {
    const reasoning = delta.reasoning_delta;
    const seedItems: TurnItem[] =
      base.items && base.items.length > 0
        ? base.items
        : base.reasoning.length > 0
          ? [
              {
                item_id: `${delta.turn_id}:item:0`,
                ordinal: 0,
                kind: "reasoning",
                segment_id: delta.segment_id ?? null,
                text: base.reasoning,
                tool_call_id: null,
                approval_id: null,
                subagent_id: null,
                payload: null,
                created_at: now,
                finished_at: now,
              },
            ]
          : [];
    const { items, startedNew } = appendHotTextItem(
      seedItems,
      delta.turn_id,
      "reasoning",
      reasoning,
      delta.segment_id,
      now,
    );
    next = {
      ...next,
      reasoning: joinFlat(base.reasoning, reasoning, startedNew),
      items,
      approx_bytes: base.approx_bytes + reasoning.length,
    };
  } else if (delta.kind === "item" && delta.item) {
    next = {
      ...next,
      items: upsertWorkerHotItem(base.items, delta.item),
    };
  } else if (delta.kind === "tool" && delta.tool) {
    next = {
      ...next,
      active_tools: upsertById(
        base.active_tools,
        delta.tool,
        (item) => item.tool_call_id,
      ),
      items: upsertHotToolItem(base.items, delta.turn_id, delta.tool),
    };
  }
  if (terminalStatus) {
    return withoutWorkerHotSnapshot(host, delta.worker_id, delta.turn_id);
  }
  return {
    ...host,
    workerHotSnapshots: {
      ...(host.workerHotSnapshots ?? {}),
      [delta.worker_id]: capWorkerHotSnapshot(next),
    },
  };
}

/** Orders playbook runs by start time while keeping stable ties. */
function comparePlaybookRuns(
  left: AgentTeamPlaybookRun,
  right: AgentTeamPlaybookRun,
): number {
  return (
    left.started_at - right.started_at ||
    left.playbook_run_id.localeCompare(right.playbook_run_id)
  );
}

function withPlaybookRun(
  host: HostState,
  run: AgentTeamPlaybookRun,
): HostState {
  const key = normalizeThreadKey(run.thread_id);
  const existing = host.playbookRuns?.[key] ?? [];
  const next = upsertById(existing, run, (item) => item.playbook_run_id).sort(
    comparePlaybookRuns,
  );
  return {
    ...host,
    playbookRuns: {
      ...(host.playbookRuns ?? {}),
      [key]: next,
    },
  };
}

function withPlaybookRunSnapshot(
  host: HostState,
  threadId: string,
  runs: AgentTeamPlaybookRun[],
): HostState {
  const key = normalizeThreadKey(threadId);
  let next: AgentTeamPlaybookRun[] = [];
  for (const run of runs) {
    next = upsertById(next, run, (item) => item.playbook_run_id);
  }
  next.sort(comparePlaybookRuns);
  return {
    ...host,
    playbookRuns: {
      ...(host.playbookRuns ?? {}),
      [key]: next,
    },
  };
}

/** Orders persisted thread artifacts by creation time with stable ties. */
function compareThreadArtifacts(
  left: ThreadArtifact,
  right: ThreadArtifact,
): number {
  return (
    left.created_at - right.created_at ||
    left.artifact_id.localeCompare(right.artifact_id)
  );
}

function withThreadArtifact(
  host: HostState,
  artifact: ThreadArtifact,
): HostState {
  const key = normalizeThreadKey(artifact.thread_id);
  const existing = host.threadArtifacts?.[key] ?? [];
  const next = upsertById(existing, artifact, (item) => item.artifact_id).sort(
    compareThreadArtifacts,
  );
  return {
    ...host,
    threadArtifacts: {
      ...(host.threadArtifacts ?? {}),
      [key]: next,
    },
  };
}

function withoutThreadArtifact(
  host: HostState,
  threadId: string,
  artifactId: string,
): HostState {
  const key = normalizeThreadKey(threadId);
  const existing = host.threadArtifacts?.[key] ?? [];
  const next = existing.filter((item) => item.artifact_id !== artifactId);
  if (next.length === existing.length) {
    return host;
  }
  const threadArtifacts = { ...(host.threadArtifacts ?? {}) };
  if (next.length === 0) {
    delete threadArtifacts[key];
  } else {
    threadArtifacts[key] = next;
  }
  return { ...host, threadArtifacts };
}

function withThreadArtifactSnapshot(
  host: HostState,
  threadId: string,
  artifacts: ThreadArtifact[],
): HostState {
  const key = normalizeThreadKey(threadId);
  let next: ThreadArtifact[] = [];
  for (const artifact of artifacts) {
    next = upsertById(next, artifact, (item) => item.artifact_id);
  }
  next.sort(compareThreadArtifacts);
  return {
    ...host,
    threadArtifacts: {
      ...(host.threadArtifacts ?? {}),
      [key]: next,
    },
  };
}

function withAgentTeamPolicy(
  host: HostState,
  threadId: string,
  policy: AgentTeamPolicy | null,
): HostState {
  const key = normalizeThreadKey(threadId);
  const policyByThread = { ...(host.agentTeamPolicyByThread ?? {}) };
  if (policy === null) {
    delete policyByThread[key];
  } else {
    policyByThread[key] = policy;
  }
  return { ...host, agentTeamPolicyByThread: policyByThread };
}

/** Applies the global policy and syncs every cached per-thread entry. */
function withGlobalAgentTeamPolicy(
  host: HostState,
  policy: AgentTeamPolicy,
): HostState {
  const policyByThread: Record<string, AgentTeamPolicy> = {};
  for (const key of Object.keys(host.agentTeamPolicyByThread ?? {})) {
    policyByThread[key] = policy;
  }
  return {
    ...host,
    agentTeamPolicy: policy,
    agentTeamPolicyByThread: policyByThread,
  };
}

function syncTurnCollections(
  host: HostState,
  threadId: string,
  turn: Turn,
): HostState {
  const queued = host.queuedTurns[threadId] ?? [];
  const active = host.activeTurns[threadId] ?? [];
  return {
    ...host,
    turnsByThread: {
      ...host.turnsByThread,
      [threadId]: upsertById(
        host.turnsByThread[threadId] ?? [],
        turn,
        (item) => item.turn_id,
      ),
    },
    queuedTurns: {
      ...host.queuedTurns,
      [threadId]:
        turn.status === "queued"
          ? upsertById(queued, turn, (item) => item.turn_id)
          : queued.filter((item) => item.turn_id !== turn.turn_id),
    },
    activeTurns: {
      ...host.activeTurns,
      [threadId]: ACTIVE_TURN_STATUSES.has(turn.status)
        ? upsertById(active, turn, (item) => item.turn_id)
        : active.filter((item) => item.turn_id !== turn.turn_id),
    },
  };
}

function findTurn(
  host: HostState,
  threadId: string,
  turnId: string,
): Turn | undefined {
  return (host.turnsByThread[threadId] ?? []).find(
    (turn) => turn.turn_id === turnId,
  );
}

function withQueueState(
  host: HostState,
  threadId: string,
  queueHeld: boolean,
  queuedTurnIds: string[],
): HostState {
  const known = new Map<string, Turn>();
  for (const turn of host.queuedTurns[threadId] ?? []) {
    known.set(turn.turn_id, turn);
  }
  for (const turn of host.turnsByThread[threadId] ?? []) {
    known.set(turn.turn_id, turn);
  }
  const queued: Turn[] = [];
  for (const turnId of queuedTurnIds) {
    const turn = known.get(turnId);
    if (turn) {
      queued.push({ ...turn, queue_position: queued.length + 1 });
    }
  }
  const knownThread = host.threads.find((item) => item.thread_id === threadId);
  const queuedCount = queuedTurnIds.length;
  const queuedIdSet = new Set(queuedTurnIds);
  const queuedById = new Map(
    queued.map((turn) => [turn.turn_id, turn] as const),
  );
  // `queue_changed` is authoritative for queued ids, so a queued row dropped
  // by the host (a deleted message) leaves no turn record behind in the store.
  const turns = (host.turnsByThread[threadId] ?? [])
    .filter((turn) => turn.status !== "queued" || queuedIdSet.has(turn.turn_id))
    .map((turn) => queuedById.get(turn.turn_id) ?? turn);
  const knownTurnIds = new Set(turns.map((turn) => turn.turn_id));
  for (const turn of queued) {
    if (!knownTurnIds.has(turn.turn_id)) {
      turns.push(turn);
    }
  }
  return {
    ...host,
    threads: knownThread
      ? host.threads.map((thread) =>
          thread.thread_id === threadId
            ? { ...thread, queue_held: queueHeld, queued_count: queuedCount }
            : thread,
        )
      : [
          ...host.threads,
          queuePlaceholder(threadId, queueHeld, queued[0], queuedCount),
        ],
    queuedTurns: { ...host.queuedTurns, [threadId]: queued },
    turnsByThread: {
      ...host.turnsByThread,
      [threadId]: turns,
    },
  };
}

/**
 * Carries queue state for a thread whose own row has not arrived yet. A project
 * id is never guessed, so the placeholder is recognizable and every thread
 * listing replaces or drops it.
 */
function queuePlaceholder(
  threadId: string,
  queueHeld: boolean,
  turn: Turn | undefined,
  queuedCount: number,
): Thread {
  return {
    thread_id: threadId,
    project_id: "",
    workspace_id: "",
    title: "",
    status: "idle",
    provider: turn?.provider ?? "",
    provider_session_id: null,
    model: turn?.model ?? "",
    reasoning_effort: turn?.reasoning_effort ?? null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: queueHeld,
    queued_count: queuedCount,
    last_event_seq: 0,
    updated_at: 0,
  };
}

/** Overlays freshly ordered queue rows onto the thread's known turn rows. */
function mergeTurns(
  host: HostState,
  threadId: string,
  ordered: Turn[],
): Turn[] {
  const existing = host.turnsByThread[threadId] ?? [];
  const byId = new Map(ordered.map((turn) => [turn.turn_id, turn] as const));
  const merged = existing.map((turn) => byId.get(turn.turn_id) ?? turn);
  const known = new Set(existing.map((turn) => turn.turn_id));
  for (const turn of ordered) {
    if (!known.has(turn.turn_id)) {
      merged.push(turn);
    }
  }
  return merged;
}

function withQueueOrder(
  host: HostState,
  threadId: string,
  ordered: Turn[],
): HostState {
  const known = new Map<string, Turn>();
  for (const turn of host.turnsByThread[threadId] ?? []) {
    known.set(turn.turn_id, turn);
  }
  for (const turn of host.queuedTurns[threadId] ?? []) {
    known.set(turn.turn_id, turn);
  }
  // A reorder fixes ordering only, so concurrent content edits survive it.
  const queued = ordered.map((incoming, index) => ({
    ...(known.get(incoming.turn_id) ?? incoming),
    queue_position: index + 1,
  }));
  return {
    ...host,
    queuedTurns: { ...host.queuedTurns, [threadId]: queued },
    turnsByThread: {
      ...host.turnsByThread,
      [threadId]: mergeTurns(host, threadId, queued),
    },
  };
}

function withWorkspace(host: HostState, workspace: Workspace): HostState {
  const projectId = workspace.project_id;
  const previous = (host.workspacesByProject[projectId] ?? []).find(
    (item) => item.workspace_id === workspace.workspace_id,
  );
  const checkoutChanged =
    previous === undefined ||
    previous.branch_name !== workspace.branch_name ||
    previous.worktree_path !== workspace.worktree_path ||
    previous.status !== workspace.status;
  return {
    ...host,
    workspacesByProject: {
      ...host.workspacesByProject,
      [projectId]: upsertById(
        host.workspacesByProject[projectId] ?? [],
        workspace,
        (item) => item.workspace_id,
      ),
    },
    // A branch or directory change moves the diff's Git checkout, so any
    // cached live totals or file list must be read again.
    ...(checkoutChanged
      ? {
          fileChangesVersionByWorkspace: bumpVersion(
            host.fileChangesVersionByWorkspace,
            workspace.workspace_id,
          ),
        }
      : {}),
  };
}

function latestCheckpointId(host: HostState, threadId: string): string | null {
  const checkpoints = host.checkpointsByThread[threadId]?.checkpoints ?? [];
  return checkpoints.length > 0
    ? (checkpoints[checkpoints.length - 1]?.checkpoint_id ?? null)
    : null;
}

function withCheckpoint(
  host: HostState,
  checkpoint: CheckpointRecord,
): HostState {
  const threadId = normalizeThreadKey(checkpoint.thread_id);
  const current = host.checkpointsByThread[threadId];
  const turns = host.turnsByThread[threadId] ?? [];
  const turnsByThread = turns.some(
    (turn) => turn.turn_id === checkpoint.turn_id,
  )
    ? {
        ...host.turnsByThread,
        [threadId]: turns.map((turn) =>
          turn.turn_id === checkpoint.turn_id
            ? { ...turn, checkpoint_id: checkpoint.checkpoint_id }
            : turn,
        ),
      }
    : host.turnsByThread;
  return {
    ...host,
    turnsByThread,
    checkpointsByThread: {
      ...host.checkpointsByThread,
      [threadId]: {
        checkpoints: upsertById(
          current?.checkpoints ?? [],
          checkpoint,
          (item) => item.checkpoint_id,
        ),
        last_restore: current?.last_restore,
      },
    },
  };
}

/**
 * Applies a committed restore: rolled-back turns are timestamped with the
 * checkpoint they fell back to, restored turns lose their rollback marker, and
 * the thread slice keeps the latest restore outcome for the timeline.
 */
function withRestore(
  host: HostState,
  threadId: string,
  mode: RestoreMode,
  rolledBackTurnIds: string[],
  restoredTurnIds: string[],
): HostState {
  const checkpointId = latestCheckpointId(host, threadId);
  const now = Date.now();
  const rolledBack = new Set(rolledBackTurnIds);
  const restored = new Set(restoredTurnIds);
  const apply = (turn: Turn): Turn => {
    if (rolledBack.has(turn.turn_id)) {
      return {
        ...turn,
        rolled_back_at: now,
        rolled_back_by_checkpoint_id: checkpointId,
      };
    }
    if (restored.has(turn.turn_id)) {
      return {
        ...turn,
        rolled_back_at: null,
        rolled_back_by_checkpoint_id: null,
      };
    }
    return turn;
  };
  const current = host.checkpointsByThread[threadId];
  return {
    ...host,
    turnsByThread: {
      ...host.turnsByThread,
      [threadId]: (host.turnsByThread[threadId] ?? []).map(apply),
    },
    queuedTurns: {
      ...host.queuedTurns,
      [threadId]: (host.queuedTurns[threadId] ?? []).map(apply),
    },
    checkpointsByThread: {
      ...host.checkpointsByThread,
      [threadId]: {
        checkpoints: current?.checkpoints ?? [],
        last_restore: {
          mode,
          rolled_back_turn_ids: rolledBackTurnIds,
          restored_turn_ids: restoredTurnIds,
          checkpoint_id: checkpointId,
        },
      },
    },
  };
}

function withActionApproval(
  host: HostState,
  workspaceId: string,
  approval: ActionApproval,
): HostState {
  return {
    ...host,
    actionApprovalsByWorkspace: {
      ...host.actionApprovalsByWorkspace,
      [workspaceId]: upsertById(
        host.actionApprovalsByWorkspace[workspaceId] ?? [],
        approval,
        (item) => item.approval_id,
      ),
    },
  };
}

function bumpVersion(
  versions: Record<string, number>,
  key: string,
): Record<string, number> {
  return { ...versions, [key]: (versions[key] ?? 0) + 1 };
}

function groupActionApprovals(
  current: Record<string, ActionApproval[]>,
  approvals: ActionApproval[],
): Record<string, ActionApproval[]> {
  const grouped: Record<string, ActionApproval[]> = { ...current };
  for (const approval of approvals) {
    grouped[approval.workspace_id] = upsertById(
      grouped[approval.workspace_id] ?? [],
      approval,
      (item) => item.approval_id,
    );
  }
  return grouped;
}

function appendHotTextItem(
  existing: TurnItem[] | null | undefined,
  turnId: string,
  kind: Extract<TurnItemKind, "assistant_text" | "reasoning">,
  text: string,
  segmentId: string | null | undefined,
  now: number,
): { items: TurnItem[]; startedNew: boolean } {
  const items = existing ? [...existing] : [];
  const last = items[items.length - 1];
  const normalizedSegment = segmentId ?? null;
  if (
    last &&
    last.kind === kind &&
    (normalizedSegment === null ||
      (last.segment_id ?? null) === normalizedSegment)
  ) {
    items[items.length - 1] = {
      ...last,
      text: (last.text ?? "") + text,
      finished_at: now,
    };
    return { items, startedNew: false };
  }
  const ordinal = items.length;
  items.push({
    item_id: `${turnId}:item:${ordinal}`,
    ordinal,
    kind,
    segment_id: normalizedSegment,
    text,
    tool_call_id: null,
    approval_id: null,
    subagent_id: null,
    payload: null,
    created_at: now,
    finished_at: now,
  });
  return { items, startedNew: true };
}

/**
 * Upserts one timeline item per tool call, carrying the terminal timestamp of
 * the latest progress frame so a consumer of the ordered items sees a finished
 * call finish.
 */
function upsertHotToolItem(
  existing: TurnItem[] | null | undefined,
  turnId: string,
  progress: ToolCallProgress,
): TurnItem[] {
  const items = existing ? [...existing] : [];
  const index = items.findIndex(
    (item) =>
      item.kind === "tool_call" && item.tool_call_id === progress.tool_call_id,
  );
  if (index >= 0) {
    items[index] = {
      ...items[index],
      finished_at: progress.finished_at ?? items[index].finished_at ?? null,
    };
    return items;
  }
  const ordinal = items.length;
  items.push({
    item_id: `${turnId}:item:${ordinal}`,
    ordinal,
    kind: "tool_call",
    segment_id: null,
    text: null,
    tool_call_id: progress.tool_call_id,
    approval_id: null,
    subagent_id: null,
    payload: null,
    created_at: progress.started_at ?? Date.now(),
    finished_at: progress.finished_at ?? null,
  });
  return items;
}

function upsertHotQuestionItem(host: HostState, approval: Approval): HostState {
  if (approval.kind !== "user_input_question" || !approval.turn_id) {
    return host;
  }
  const threadId = normalizeThreadKey(approval.thread_id);
  const existing = host.hotByThread[threadId];
  if (!existing || existing.turn_id !== approval.turn_id) {
    return host;
  }
  const items = existing.items ? [...existing.items] : [];
  const index = items.findIndex(
    (item) =>
      item.kind === "user_question" &&
      item.approval_id === approval.approval_id,
  );
  if (approval.status === "pending") {
    if (index >= 0) {
      return host;
    }
    const ordinal = items.length;
    items.push({
      item_id: `${existing.turn_id}:item:${ordinal}`,
      ordinal,
      kind: "user_question",
      segment_id: null,
      text: null,
      tool_call_id: null,
      approval_id: approval.approval_id,
      subagent_id: null,
      payload: {
        status: "pending",
        request: approval.request?.payload ?? null,
      },
      created_at: approval.created_at,
      finished_at: null,
    });
  } else if (index >= 0) {
    items[index] = {
      ...items[index],
      finished_at: approval.resolved_at ?? Date.now(),
    };
  }
  return {
    ...host,
    hotByThread: {
      ...host.hotByThread,
      [threadId]: { ...existing, items },
    },
  };
}

function resolveHotQuestionFromActivity(
  host: HostState,
  activity: Activity,
): HostState {
  if (activity.kind !== "user_question" || !activity.turn_id) {
    return host;
  }
  const threadId = normalizeThreadKey(activity.thread_id);
  const existing = host.hotByThread[threadId];
  if (!existing || existing.turn_id !== activity.turn_id) {
    return host;
  }
  const items = existing.items ? [...existing.items] : [];
  // Match the earliest unresolved user_question item in this turn, or append a new one.
  const payloadRecord = isRecord(activity.payload) ? activity.payload : null;
  const pendingIdx = items.findIndex(
    (item) =>
      item.kind === "user_question" &&
      (item.payload === null ||
        item.payload === undefined ||
        (isRecord(item.payload) && item.payload.status === "pending")),
  );
  if (pendingIdx >= 0) {
    items[pendingIdx] = {
      ...items[pendingIdx],
      payload: payloadRecord,
      finished_at: activity.created_at,
    };
  } else {
    const ordinal = items.length;
    items.push({
      item_id: `${existing.turn_id}:item:${ordinal}`,
      ordinal,
      kind: "user_question",
      segment_id: null,
      text: null,
      tool_call_id: null,
      approval_id: null,
      subagent_id: null,
      payload: payloadRecord,
      created_at: activity.created_at,
      finished_at: activity.created_at,
    });
  }
  return {
    ...host,
    hotByThread: {
      ...host.hotByThread,
      [threadId]: { ...existing, items },
    },
  };
}

function appendHotSubagentItem(host: HostState, run: SubagentRun): HostState {
  if (!run.parent_turn_id) {
    return host;
  }
  const threadId = normalizeThreadKey(run.thread_id);
  const existing = host.hotByThread[threadId];
  if (!existing || existing.turn_id !== run.parent_turn_id) {
    return host;
  }
  const items = existing.items ? [...existing.items] : [];
  if (
    items.some(
      (item) =>
        item.kind === "subagent" && item.subagent_id === run.subagent_id,
    )
  ) {
    return host;
  }
  const ordinal = items.length;
  items.push({
    item_id: `${existing.turn_id}:item:${ordinal}`,
    ordinal,
    kind: "subagent",
    segment_id: null,
    text: null,
    tool_call_id: null,
    approval_id: null,
    subagent_id: run.subagent_id,
    payload: null,
    created_at: run.started_at,
    finished_at: run.finished_at ?? null,
  });
  return {
    ...host,
    hotByThread: {
      ...host.hotByThread,
      [threadId]: { ...existing, items },
    },
  };
}

function isTerminalTurn(
  host: HostState,
  threadId: string,
  turnId: string,
): boolean {
  const turn = (host.turnsByThread[normalizeThreadKey(threadId)] ?? []).find(
    (item) => item.turn_id === turnId,
  );
  return Boolean(turn && TERMINAL_TURN_STATUSES.has(turn.status));
}

function applyHotDelta(
  host: HostState,
  threadId: string,
  turnId: string,
  deltaSeq: number,
  text: string,
  kind: "text" | "reasoning",
  segmentId?: string | null,
): HostState | null {
  if (isTerminalTurn(host, threadId, turnId)) {
    return null;
  }
  const existing = host.hotByThread[threadId];
  const base: TurnHotSnapshot =
    existing && existing.turn_id === turnId
      ? existing
      : emptyHotSnapshot(turnId);
  if (deltaSeq <= base.delta_seq) {
    return null;
  }
  const itemKind = kind === "text" ? "assistant_text" : "reasoning";
  const seedText = kind === "text" ? base.text : base.reasoning;
  const seedItems: TurnItem[] =
    base.items && base.items.length > 0
      ? base.items
      : seedText.length > 0
        ? [
            {
              item_id: `${turnId}:item:0`,
              ordinal: 0,
              kind: itemKind,
              segment_id: segmentId ?? null,
              text: seedText,
              tool_call_id: null,
              approval_id: null,
              subagent_id: null,
              payload: null,
              created_at: Date.now(),
              finished_at: Date.now(),
            },
          ]
        : [];
  const { items, startedNew } = appendHotTextItem(
    seedItems,
    turnId,
    itemKind,
    text,
    segmentId,
    Date.now(),
  );
  const joinFlat = (current: string, delta: string) =>
    startedNew &&
    current.length > 0 &&
    !current.endsWith("\n") &&
    !delta.startsWith("\n")
      ? `${current}\n\n${delta}`
      : current + delta;
  const now = Date.now();
  const firstTokenAt = base.first_token_at ?? now;
  const next: TurnHotSnapshot =
    kind === "text"
      ? {
          ...base,
          delta_seq: deltaSeq,
          first_token_at: firstTokenAt,
          text: joinFlat(base.text, text),
          items,
          approx_bytes: base.approx_bytes + text.length,
        }
      : {
          ...base,
          delta_seq: deltaSeq,
          first_token_at: firstTokenAt,
          reasoning: joinFlat(base.reasoning, text),
          items,
          approx_bytes: base.approx_bytes + text.length,
        };
  return {
    ...host,
    hotByThread: { ...host.hotByThread, [threadId]: capHotSnapshot(next) },
  };
}

/**
 * Mutable accumulator for hot text/reasoning deltas inside one event batch.
 * Text chunks and item text chunks append in O(1), and the joined snapshot is
 * produced once when the batch commits.
 */
type HotAccumulator = {
  threadId: string;
  snapshot: TurnHotSnapshot;
  textParts: string[];
  reasoningParts: string[];
  textLength: number;
  textLastChar: string;
  reasoningLength: number;
  reasoningLastChar: string;
  items: TurnItem[];
  itemTargetIndex: number;
  itemParts: string[];
  finishedAt: number;
  deltaSeq: number;
  approxBytes: number;
  dirty: boolean;
};

function createHotAccumulator(
  base: TurnHotSnapshot,
  now: number,
): HotAccumulator {
  const items = base.items ? base.items.slice() : [];
  return {
    threadId: "",
    snapshot: { ...base },
    textParts: base.text.length > 0 ? [base.text] : [],
    reasoningParts: base.reasoning.length > 0 ? [base.reasoning] : [],
    textLength: base.text.length,
    textLastChar: base.text.slice(-1),
    reasoningLength: base.reasoning.length,
    reasoningLastChar: base.reasoning.slice(-1),
    items,
    itemTargetIndex: -1,
    itemParts: [],
    finishedAt: now,
    deltaSeq: base.delta_seq,
    approxBytes: base.approx_bytes,
    dirty: false,
  };
}

function finalizeHotAccumulatorItem(acc: HotAccumulator): void {
  if (acc.itemTargetIndex < 0) {
    return;
  }
  const item = acc.items[acc.itemTargetIndex];
  if (item) {
    acc.items[acc.itemTargetIndex] = {
      ...item,
      text: (item.text ?? "") + acc.itemParts.join(""),
      finished_at: acc.finishedAt,
    };
  }
  acc.itemTargetIndex = -1;
  acc.itemParts = [];
}

function appendHotDeltaToAccumulator(
  acc: HotAccumulator,
  turnId: string,
  deltaSeq: number,
  text: string,
  kind: "text" | "reasoning",
  segmentId: string | null | undefined,
  now: number,
): void {
  if (deltaSeq <= acc.deltaSeq) {
    return;
  }
  if (acc.snapshot.first_token_at == null) {
    acc.snapshot.first_token_at = now;
  }
  const itemKind = kind === "text" ? "assistant_text" : "reasoning";
  const seedText = kind === "text" ? acc.snapshot.text : acc.snapshot.reasoning;
  if (
    acc.items.length === 0 &&
    acc.itemTargetIndex < 0 &&
    seedText.length > 0
  ) {
    const baseText = acc.snapshot.text;
    const baseReasoning = acc.snapshot.reasoning;
    acc.items.push({
      item_id: `${turnId}:item:0`,
      ordinal: 0,
      kind: itemKind,
      segment_id: segmentId ?? null,
      text: seedText,
      tool_call_id: null,
      approval_id: null,
      subagent_id: null,
      payload: null,
      created_at: now,
      finished_at: now,
    });
    // Seeded item text is the base text; avoid appending it twice when the
    // accumulator already held it as a flat seed.
    if (kind === "text") {
      acc.snapshot.text = baseText;
    } else {
      acc.snapshot.reasoning = baseReasoning;
    }
  }
  const normalizedSegment = segmentId ?? null;
  const lastIndex = acc.items.length - 1;
  const last = lastIndex >= 0 ? acc.items[lastIndex] : undefined;
  const canAppend =
    last !== undefined &&
    last.kind === itemKind &&
    (normalizedSegment === null ||
      (last.segment_id ?? null) === normalizedSegment);
  let startedNew = false;
  if (canAppend && lastIndex >= 0) {
    if (acc.itemTargetIndex !== lastIndex) {
      finalizeHotAccumulatorItem(acc);
      acc.items[lastIndex] = { ...last };
      acc.itemTargetIndex = lastIndex;
      acc.itemParts = [];
    }
  } else {
    finalizeHotAccumulatorItem(acc);
    const ordinal = acc.items.length;
    acc.items.push({
      item_id: `${turnId}:item:${ordinal}`,
      ordinal,
      kind: itemKind,
      segment_id: normalizedSegment,
      text: "",
      tool_call_id: null,
      approval_id: null,
      subagent_id: null,
      payload: null,
      created_at: now,
      finished_at: now,
    });
    acc.itemTargetIndex = ordinal;
    acc.itemParts = [];
    startedNew = true;
  }
  acc.itemParts.push(text);
  acc.finishedAt = now;
  acc.dirty = true;
  acc.deltaSeq = deltaSeq;
  acc.approxBytes += text.length;
  if (kind === "text") {
    if (
      startedNew &&
      acc.textLength > 0 &&
      acc.textLastChar !== "\n" &&
      !text.startsWith("\n")
    ) {
      acc.textParts.push("\n\n");
      acc.textLength += 2;
      acc.textLastChar = "\n";
    }
    acc.textParts.push(text);
    acc.textLength += text.length;
    if (text.length > 0) {
      acc.textLastChar = text.slice(-1);
    }
  } else {
    if (
      startedNew &&
      acc.reasoningLength > 0 &&
      acc.reasoningLastChar !== "\n" &&
      !text.startsWith("\n")
    ) {
      acc.reasoningParts.push("\n\n");
      acc.reasoningLength += 2;
      acc.reasoningLastChar = "\n";
    }
    acc.reasoningParts.push(text);
    acc.reasoningLength += text.length;
    if (text.length > 0) {
      acc.reasoningLastChar = text.slice(-1);
    }
  }
}

function flushHotAccumulator(acc: HotAccumulator): TurnHotSnapshot {
  finalizeHotAccumulatorItem(acc);
  const snapshot = acc.snapshot;
  snapshot.text = acc.textParts.join("");
  snapshot.reasoning = acc.reasoningParts.join("");
  if (acc.items.length > 0) {
    snapshot.items = acc.items;
  }
  snapshot.delta_seq = acc.deltaSeq;
  snapshot.approx_bytes = acc.approxBytes;
  return capHotSnapshot(snapshot);
}

function upsertBrowserSpace(
  state: BrowserState,
  space: BrowserSpace,
): BrowserState {
  return {
    ...state,
    spaces: upsertById(state.spaces, space, (item) => item.space_id),
  };
}

function upsertBrowserSession(
  state: BrowserState,
  session: BrowserSession,
): BrowserState {
  return {
    ...state,
    sessions: upsertById(state.sessions, session, (item) => item.session_id),
  };
}

function shouldClearAgentCursorForLease(lease: ControlLease | null): boolean {
  return (
    lease === null || lease.owner_kind === "human" || lease.status !== "active"
  );
}

function withBrowserAgentCursor(
  state: BrowserState,
  sessionId: string,
  cursor: BrowserAgentCursorState | null,
): BrowserState {
  return {
    ...state,
    agentCursorBySessionId: {
      ...state.agentCursorBySessionId,
      [sessionId]: cursor,
    },
  };
}

function withBrowserLease(
  state: BrowserState,
  sessionId: string,
  lease: ControlLease | null,
): BrowserState {
  const clearCursor =
    shouldClearAgentCursorForLease(lease) &&
    state.agentCursorBySessionId[sessionId] != null;
  return {
    ...state,
    leasesBySessionId: { ...state.leasesBySessionId, [sessionId]: lease },
    agentCursorBySessionId: clearCursor
      ? { ...state.agentCursorBySessionId, [sessionId]: null }
      : state.agentCursorBySessionId,
  };
}

function upsertBrowserPrompt(
  state: BrowserState,
  prompt: BrowserPagePrompt,
): BrowserState {
  const existing = state.promptsBySessionId[prompt.session_id] ?? [];
  const index = existing.findIndex(
    (item) => item.prompt_id === prompt.prompt_id,
  );
  const next =
    index === -1
      ? [...existing, prompt]
      : existing.map((item) =>
          item.prompt_id === prompt.prompt_id ? prompt : item,
        );
  return {
    ...state,
    promptsBySessionId: {
      ...state.promptsBySessionId,
      [prompt.session_id]: next,
    },
  };
}

function resolveBrowserPrompt(
  state: BrowserState,
  sessionId: string,
  promptId: string,
): BrowserState {
  const existing = state.promptsBySessionId[sessionId] ?? [];
  const next = existing.filter((item) => item.prompt_id !== promptId);
  if (next.length === existing.length) {
    return state;
  }
  const promptsBySessionId = { ...state.promptsBySessionId };
  if (next.length === 0) {
    delete promptsBySessionId[sessionId];
  } else {
    promptsBySessionId[sessionId] = next;
  }
  return { ...state, promptsBySessionId };
}

function applyBrowserHostMessageToState(
  state: BrowserState,
  message: HostToClient,
): BrowserState {
  switch (message.type) {
    case "page_prompt":
      return upsertBrowserPrompt(state, message.prompt);
    case "page_prompt_resolved":
      return resolveBrowserPrompt(state, message.session_id, message.prompt_id);
    case "session_updated":
      return upsertBrowserSession(state, message.session);
    case "lease_changed":
      return withBrowserLease(state, message.session_id, message.lease ?? null);
    case "approval_requested":
    case "approval_resolved":
      return upsertBrowserApproval(state, message.approval);
    case "download_updated":
      return upsertBrowserDownload(state, message.download);
    default:
      return state;
  }
}

function upsertBrowserApproval(
  state: BrowserState,
  approval: BrowserApproval,
): BrowserState {
  return {
    ...state,
    approvalsById: {
      ...state.approvalsById,
      [approval.approval_id]: approval,
    },
  };
}

function upsertBrowserDownload(
  state: BrowserState,
  download: BrowserDownload,
): BrowserState {
  const sessionId = download.session_id;
  return {
    ...state,
    downloadsBySessionId: {
      ...state.downloadsBySessionId,
      [sessionId]: upsertById(
        state.downloadsBySessionId[sessionId] ?? [],
        download,
        (item) => item.download_id,
      ),
    },
  };
}

function compareBrowserSubagentSteps(
  left: BrowserSubagentStep,
  right: BrowserSubagentStep,
): number {
  return left.seq - right.seq || left.step_id.localeCompare(right.step_id);
}

function upsertBrowserSubagent(
  state: BrowserState,
  run: BrowserSubagentRun,
): BrowserState {
  const existing = state.subagentsById[run.run_id];
  if (existing && existing.updated_at > run.updated_at) {
    return state;
  }
  return {
    ...state,
    subagentsById: { ...state.subagentsById, [run.run_id]: run },
  };
}

function mergeBrowserSubagentDetailSteps(
  existing: BrowserSubagentStep[] | undefined,
  incoming: BrowserSubagentStep[],
): BrowserSubagentStep[] {
  const sortedIncoming = [...incoming].sort(compareBrowserSubagentSteps);
  if (!existing || existing.length === 0) {
    return sortedIncoming;
  }
  const incomingIds = new Set(incoming.map((step) => step.step_id));
  const maxIncomingSeq = incoming.reduce(
    (max, step) => Math.max(max, step.seq),
    Number.NEGATIVE_INFINITY,
  );
  const preserved = existing.filter(
    (step) => !incomingIds.has(step.step_id) && step.seq > maxIncomingSeq,
  );
  return [...sortedIncoming, ...preserved].sort(compareBrowserSubagentSteps);
}

function upsertBrowserSubagentStep(
  state: BrowserState,
  runId: string,
  step: BrowserSubagentStep,
): BrowserState {
  const existing = state.subagentStepsByRunId[runId] ?? [];
  const index = existing.findIndex((item) => item.step_id === step.step_id);
  const updated =
    index === -1
      ? [...existing, step]
      : existing.map((item) => (item.step_id === step.step_id ? step : item));
  return {
    ...state,
    subagentStepsByRunId: {
      ...state.subagentStepsByRunId,
      [runId]: updated.sort(compareBrowserSubagentSteps),
    },
  };
}

function withBrowserRuntimeProgress(
  state: BrowserState,
  progress: BrowserDownloadProgress,
): BrowserState {
  return {
    ...state,
    runtimeProgress: progress,
    runtimeStatus: state.runtimeStatus
      ? {
          ...state.runtimeStatus,
          status: progress.runtime,
          progress,
        }
      : state.runtimeStatus,
  };
}

function reduceEvent(
  host: HostState,
  envelope: EventEnvelope,
): HostState | null {
  const { event, seq, stream_id: streamId } = envelope;
  const rawBrowserFrame = event as unknown as {
    type?: string;
    prompt?: BrowserPagePrompt;
    session_id?: string;
    prompt_id?: string;
  };
  if (
    rawBrowserFrame.type === "page_prompt" &&
    isRecord(rawBrowserFrame.prompt) &&
    typeof rawBrowserFrame.prompt.session_id === "string"
  ) {
    return {
      ...host,
      browser: upsertBrowserPrompt(host.browser, rawBrowserFrame.prompt),
    };
  }
  if (
    rawBrowserFrame.type === "page_prompt_resolved" &&
    typeof rawBrowserFrame.session_id === "string" &&
    typeof rawBrowserFrame.prompt_id === "string"
  ) {
    return {
      ...host,
      browser: resolveBrowserPrompt(
        host.browser,
        rawBrowserFrame.session_id,
        rawBrowserFrame.prompt_id,
      ),
    };
  }

  // A catalog push travels on the host stream, so it replaces the descriptor's
  // provider list without touching any thread slice or committed watermark.
  // Without a descriptor there is no catalog to replace, so the frame is a
  // no-op that must not create an empty host row.
  if (event.type === "providers_updated") {
    const descriptor = host.descriptor;
    if (!descriptor) {
      return null;
    }
    return {
      ...host,
      descriptor: { ...descriptor, available_providers: event.providers },
    };
  }

  // A plugin lifecycle change only bumps the host revision; React views watch
  // `plugins.revision` to re-fetch `/api/plugins` without a restart.
  if (event.type === "plugins_changed") {
    const current = host.plugins;
    const revision = Math.max(current.revision, event.revision);
    if (revision === current.revision) {
      return null;
    }
    return { ...host, plugins: { ...current, revision } };
  }

  if (event.type === "text_delta") {
    return applyHotDelta(
      host,
      event.thread_id,
      event.turn_id,
      event.delta_seq,
      event.text,
      "text",
      event.segment_id,
    );
  }
  if (event.type === "reasoning_delta") {
    return applyHotDelta(
      host,
      event.thread_id,
      event.turn_id,
      event.delta_seq,
      event.text,
      "reasoning",
      event.segment_id,
    );
  }
  const streamThreadId = normalizeThreadKey(streamId);
  const lastSeq = host.lastSeqByThread[streamThreadId] ?? 0;
  // Child evidence lives in its own sequence space, so these frames never
  // advance the parent thread's committed watermark. Item sequence dedupe
  // makes a replayed child delta harmless. A lifecycle frame is not harmless:
  // a subscription replays committed frames after the authoritative snapshot,
  // so an old `subagent_started` below the watermark must not resurrect a run
  // the snapshot already finished, and an old completion must not close a run
  // the snapshot reopened. A live frame always carries a sequence past the
  // watermark, so a genuine follow-up round still applies.
  if (
    (event.type === "subagent_started" ||
      event.type === "subagent_completed") &&
    seq > 0 &&
    seq <= lastSeq
  ) {
    return null;
  }
  if (event.type === "subagent_started") {
    const withSummary = withSubagentSummary(
      host,
      event.run.thread_id,
      subagentSummaryOf(event.run),
    );
    // A reopened run or a new round needs a fresh authoritative history read,
    // so the completion marker does not carry over.
    const withCleared = withoutSubagentHistoryComplete(
      withSummary,
      event.run.subagent_id,
    );
    return appendHotSubagentItem(withCleared, event.run);
  }
  if (event.type === "subagent_delta") {
    return withSubagentItem(host, event.subagent_id, event.item);
  }
  if (event.type === "subagent_completed") {
    return withSubagentSummary(
      host,
      event.run.thread_id,
      subagentSummaryOf(event.run),
    );
  }

  if (seq > 0 && seq <= lastSeq) {
    return null;
  }
  const applied: HostState =
    seq > 0
      ? {
          ...host,
          lastSeqByThread: { ...host.lastSeqByThread, [streamThreadId]: seq },
        }
      : host;

  switch (event.type) {
    case "thread_created":
    case "thread_updated":
    case "thread_renamed":
      return withThread(applied, event.thread, seq);
    case "thread_deleted":
      return withoutThread(applied, normalizeThreadKey(event.thread_id));
    case "project_deleted":
      return withoutProject(applied, event.project_id);
    case "background_task_updated":
      return withBackgroundTask(applied, event.task);
    case "turn_queued":
    case "turn_started":
      return syncTurnCollections(
        withoutOptimisticTurns(applied, event.turn.thread_id),
        event.turn.thread_id,
        event.turn,
      );
    case "turn_updated":
    case "turn_completed": {
      const threadId = normalizeThreadKey(event.turn.thread_id);
      const previous = findTurn(applied, threadId, event.turn.turn_id);
      const next = syncTurnCollections(applied, threadId, event.turn);
      // A synthetic delegation record is stored as a turn only; it must never
      // overwrite the thread status or clear the live hot snapshot.
      if (event.turn.origin === "delegation_record") {
        return next;
      }
      // A queued turn is a future message, so ending it (a queue delete) says
      // nothing about the run the thread is actually on; only the host's own
      // thread_updated may change that status.
      const terminalStatus =
        previous?.status === "queued"
          ? null
          : threadStatusForTurn(event.turn.status);
      const synced = terminalStatus
        ? withThreadStatus(next, threadId, terminalStatus)
        : next;
      return TERMINAL_TURN_STATUSES.has(event.turn.status)
        ? withoutHotSnapshot(synced, threadId)
        : synced;
    }
    case "turn_interrupted": {
      const threadId = normalizeThreadKey(event.thread_id);
      const turn = findTurn(applied, threadId, event.turn_id);
      const next = turn
        ? syncTurnCollections(applied, threadId, {
            ...turn,
            status: "interrupted",
          })
        : applied;
      return withoutHotSnapshot(
        withThreadStatus(next, threadId, "interrupted"),
        threadId,
      );
    }
    case "turn_hot_snapshot":
      return {
        ...applied,
        hotByThread: {
          ...applied.hotByThread,
          [normalizeThreadKey(event.thread_id)]: capHotSnapshot(event.snapshot),
        },
      };
    case "tool_progress": {
      const threadId = normalizeThreadKey(event.thread_id);
      const existing = applied.hotByThread[threadId];
      const base =
        existing && existing.turn_id === event.turn_id
          ? existing
          : emptyHotSnapshot(event.turn_id);
      return {
        ...applied,
        hotByThread: {
          ...applied.hotByThread,
          [threadId]: {
            ...base,
            active_tools: upsertById(
              base.active_tools,
              event.progress,
              (item) => item.tool_call_id,
            ),
            items: upsertHotToolItem(base.items, event.turn_id, event.progress),
          },
        },
      };
    }
    case "activity": {
      const threadId = normalizeThreadKey(event.activity.thread_id);
      const withAct: HostState = {
        ...applied,
        activitiesByThread: {
          ...applied.activitiesByThread,
          [threadId]: upsertById(
            applied.activitiesByThread[threadId] ?? [],
            event.activity,
            (item) => item.activity_id,
          ),
        },
      };
      return resolveHotQuestionFromActivity(withAct, event.activity);
    }
    case "pull_requests_updated": {
      const threadId = normalizeThreadKey(event.thread_id);
      return {
        ...applied,
        pullRequestsByThread: {
          ...applied.pullRequestsByThread,
          [threadId]: event.pull_requests,
        },
      };
    }
    case "checkpoint": {
      const threadId = normalizeThreadKey(event.thread_id);
      return {
        ...applied,
        checkpointByThread: {
          ...applied.checkpointByThread,
          [threadId]: {
            turn_id: event.turn_id,
            checkpoint_id: event.checkpoint_id,
            progress_summary: event.progress_summary ?? null,
          },
        },
      };
    }
    case "approval_requested":
    case "approval_resolved":
      return upsertHotQuestionItem(
        withApproval(applied, event.approval),
        event.approval,
      );
    case "queue_changed":
      return withQueueState(
        applied,
        event.thread_id,
        event.queue_held,
        event.queued_turn_ids,
      );
    case "auth_required": {
      const thread = applied.threads.find(
        (item) => item.thread_id === event.thread_id,
      );
      return thread
        ? withThread(applied, { ...thread, status: "auth_required" })
        : applied;
    }
    case "workspace_updated":
      return withWorkspace(applied, event.workspace);
    case "workspace_files_changed":
      return {
        ...applied,
        fileChangesVersionByWorkspace: bumpVersion(
          applied.fileChangesVersionByWorkspace,
          event.workspace_id,
        ),
      };
    case "checkpoint_created":
      return withCheckpoint(applied, event.checkpoint);
    case "checkpoint_restored":
      return withRestore(
        applied,
        normalizeThreadKey(event.thread_id),
        event.restore_mode,
        event.rolled_back_turn_ids,
        event.restored_turn_ids,
      );
    case "action_approval_requested":
    case "action_approval_resolved":
      return withActionApproval(applied, event.workspace_id, event.approval);
    case "quick_actions_updated":
      // The cached answer stays readable while its version marks it stale.
      return {
        ...applied,
        quickActionsVersionByWorkspace: bumpVersion(
          applied.quickActionsVersionByWorkspace,
          event.workspace_id,
        ),
      };
    case "browser_space_updated":
      return {
        ...applied,
        browser: upsertBrowserSpace(applied.browser, event.space),
      };
    case "browser_session_updated":
      return {
        ...applied,
        browser: upsertBrowserSession(applied.browser, event.session),
      };
    case "browser_session_opened_by_agent": {
      const browser = upsertBrowserSession(applied.browser, event.session);
      const sessionId = event.session.session_id;
      if (
        browser.pendingAgentOpens.some((entry) => entry.sessionId === sessionId)
      ) {
        return { ...applied, browser };
      }
      return {
        ...applied,
        browser: {
          ...browser,
          pendingAgentOpens: [
            ...browser.pendingAgentOpens,
            { sessionId, projectId: event.project_id ?? null },
          ],
        },
      };
    }
    case "browser_lease_changed":
      return {
        ...applied,
        browser: withBrowserLease(
          applied.browser,
          event.session_id,
          event.lease ?? null,
        ),
      };
    case "browser_approval_requested":
    case "browser_approval_resolved":
      return {
        ...applied,
        browser: upsertBrowserApproval(applied.browser, event.approval),
      };
    case "browser_download_updated":
      return {
        ...applied,
        browser: upsertBrowserDownload(applied.browser, event.download),
      };
    case "browser_runtime_download_progress":
      return {
        ...applied,
        browser: withBrowserRuntimeProgress(applied.browser, event.progress),
      };
    case "browser_subagent_updated":
      return {
        ...applied,
        browser: upsertBrowserSubagent(applied.browser, event.run),
      };
    case "browser_subagent_step_recorded":
      return {
        ...applied,
        browser: upsertBrowserSubagentStep(
          applied.browser,
          event.run_id,
          event.step,
        ),
      };
    case "browser_agent_cursor":
      return {
        ...applied,
        browser: withBrowserAgentCursor(applied.browser, event.session_id, {
          x: event.x,
          y: event.y,
          action_kind: event.action_kind ?? null,
          label: event.label ?? null,
          timestamp_ms: event.timestamp_ms,
        }),
      };
    case "agent_team_worker_updated":
      return withAgentTeamWorker(applied, event.worker);
    case "agent_team_worker_item_appended":
      return withWorkerItem(applied, event.item);
    case "agent_team_guardrail_blocked":
      // The server appends the authoritative guardrail trace item through
      // `agent_team_worker_item_appended`; this event only announces the refusal.
      return applied;
    case "agent_team_policy_updated":
      return withGlobalAgentTeamPolicy(applied, event.policy);
    case "agent_team_worker_turn_updated":
      return withWorkerTurn(applied, event.turn);
    case "agent_team_worker_turn_delta":
      return applyWorkerHotDelta(applied, event.delta);
    case "agent_team_worker_hot_snapshot":
      return withWorkerHotSnapshot(applied, event.snapshot);
    case "agent_team_playbook_run_updated":
      return withPlaybookRun(applied, event.run);
    case "thread_artifact_updated":
      return withThreadArtifact(applied, event.artifact);
    case "thread_artifact_deleted":
      return withoutThreadArtifact(applied, event.thread_id, event.artifact_id);
    default:
      return applied;
  }
}

/** Merges snapshot activities by id and returns the timeline in chronological order. */
function mergeActivities(
  existing: readonly Activity[],
  incoming: readonly Activity[],
): Activity[] {
  let merged = existing.slice();
  for (const activity of incoming) {
    merged = upsertById(merged, activity, (item) => item.activity_id);
  }
  return merged.sort((left, right) => left.created_at - right.created_at);
}

/** Orders turns by their committed ordinal, then creation time. */
function compareTurns(left: Turn, right: Turn): number {
  return left.ordinal - right.ordinal || left.created_at - right.created_at;
}

/** Lowest non-optimistic ordinal of a loaded turn list, if any. */
function oldestTurnOrdinal(turns: readonly Turn[]): number | null {
  let oldest: number | null = null;
  for (const turn of turns) {
    if (isOptimisticTurn(turn)) {
      continue;
    }
    if (oldest === null || turn.ordinal < oldest) {
      oldest = turn.ordinal;
    }
  }
  return oldest;
}

/**
 * Merges a subscription snapshot's newest turn window with the turn state the
 * client already holds. By default already-loaded older pages stay in front of
 * the window and live turns newer than the snapshot survive, so a background
 * repair after switching back to a cached thread never discards history. A
 * replay-truncated snapshot or an explicit reset replaces the window instead.
 */
function mergeSnapshotTurns(
  existing: readonly Turn[],
  snapshot: ThreadSubscribeResult,
  reset: boolean,
  previousHasOlder: boolean,
): { turns: Turn[]; hasOlderTurns: boolean } {
  const snapshotTurns = snapshot.turns;
  if (reset) {
    return {
      turns: snapshotTurns,
      hasOlderTurns: snapshot.turns_truncated === true,
    };
  }
  if (snapshotTurns.length === 0) {
    return { turns: [], hasOlderTurns: false };
  }
  const snapshotIds = new Set(snapshotTurns.map((turn) => turn.turn_id));
  const boundary =
    snapshot.oldest_turn_ordinal ??
    snapshotTurns.reduce(
      (oldest, turn) => Math.min(oldest, turn.ordinal),
      snapshotTurns[0]?.ordinal ?? 0,
    );
  const snapshotNewest = snapshotTurns.reduce(
    (newest, turn) => Math.max(newest, turn.ordinal),
    snapshotTurns[0]?.ordinal ?? 0,
  );
  const older = existing.filter(
    (turn) => !snapshotIds.has(turn.turn_id) && turn.ordinal < boundary,
  );
  const newer = existing.filter(
    (turn) => !snapshotIds.has(turn.turn_id) && turn.ordinal > snapshotNewest,
  );
  const turns = [...older, ...snapshotTurns, ...newer].sort(compareTurns);
  if (snapshot.turns_truncated !== true) {
    return { turns, hasOlderTurns: false };
  }
  // Older pages connect to the snapshot window only when they reach right up
  // to its oldest ordinal; otherwise an unloaded gap remains above the window.
  const olderNewest = older.reduce(
    (newest, turn) => Math.max(newest, turn.ordinal),
    Number.NEGATIVE_INFINITY,
  );
  const connectedOlder = older.length > 0 && olderNewest === boundary - 1;
  return {
    turns,
    hasOlderTurns: connectedOlder ? previousHasOlder : true,
  };
}

function reduceSnapshot(
  host: HostState,
  rawThreadId: string,
  snapshot: ThreadSubscribeResult,
  options?: { reset?: boolean },
): HostState {
  const threadId = normalizeThreadKey(rawThreadId);
  const reset = options?.reset === true || snapshot.replay_truncated === true;
  const next = withThread(host, snapshot.thread);
  const previousHot = host.hotByThread[threadId];
  const snapshotHot = snapshot.hot;
  const hot =
    !reset &&
    snapshotHot &&
    previousHot &&
    previousHot.turn_id === snapshotHot.turn_id &&
    previousHot.delta_seq > snapshotHot.delta_seq
      ? previousHot
      : snapshotHot
        ? capHotSnapshot(snapshotHot)
        : snapshotHot;
  const hotByThread = { ...next.hotByThread };
  if (hot) {
    hotByThread[threadId] = hot;
  } else {
    delete hotByThread[threadId];
  }
  const withSubagents = withSubagentSnapshot(
    next,
    threadId,
    snapshot.subagents ?? [],
    reset,
  );
  const withAgentTeamWorkers = withAgentTeamWorkerSnapshot(
    withSubagents,
    threadId,
    snapshot.agent_team_workers ?? [],
  );
  const withPlaybooks = withPlaybookRunSnapshot(
    withAgentTeamWorkers,
    threadId,
    snapshot.agent_team_playbook_runs ?? [],
  );
  const withArtifacts = withThreadArtifactSnapshot(
    withPlaybooks,
    threadId,
    snapshot.thread_artifacts ?? [],
  );
  const withAgentTeam =
    snapshot.agent_team_policy === undefined
      ? withArtifacts
      : withAgentTeamPolicy(
          withArtifacts,
          threadId,
          snapshot.agent_team_policy,
        );
  // The snapshot's activity list is the authoritative history, so a bounded event replay can never
  // drop a timeline card the client already missed. Merging by id keeps cards a live frame already
  // delivered and orders the result chronologically.
  const snapshotActivities = snapshot.activities ?? [];
  const activitiesByThread =
    snapshotActivities.length > 0
      ? {
          ...withAgentTeam.activitiesByThread,
          [threadId]: mergeActivities(
            withAgentTeam.activitiesByThread[threadId] ?? [],
            snapshotActivities,
          ),
        }
      : withAgentTeam.activitiesByThread;
  const previousTurns = host.turnsByThread[threadId] ?? [];
  const previousHasOlder = host.hasOlderTurnsByThread?.[threadId] ?? false;
  const mergedTurns = mergeSnapshotTurns(
    previousTurns,
    snapshot,
    reset,
    previousHasOlder,
  );
  return {
    ...withAgentTeam,
    activitiesByThread,
    turnsByThread: {
      ...next.turnsByThread,
      [threadId]: mergedTurns.turns,
    },
    hasOlderTurnsByThread: {
      ...next.hasOlderTurnsByThread,
      [threadId]: mergedTurns.hasOlderTurns,
    },
    queuedTurns: { ...next.queuedTurns, [threadId]: snapshot.queued_turns },
    activeTurns: {
      ...next.activeTurns,
      [threadId]: snapshot.turns.filter((turn) =>
        ACTIVE_TURN_STATUSES.has(turn.status),
      ),
    },
    approvalsByThread: {
      ...next.approvalsByThread,
      [threadId]: snapshot.approvals,
    },
    attachmentsByThread: {
      ...next.attachmentsByThread,
      [threadId]: snapshot.attachments ?? [],
    },
    actionApprovalsByWorkspace: groupActionApprovals(
      next.actionApprovalsByWorkspace,
      snapshot.action_approvals ?? [],
    ),
    backgroundTasksByThread: {
      ...next.backgroundTasksByThread,
      [threadId]: snapshot.background_tasks ?? [],
    },
    hotByThread,
    lastSeqByThread: {
      ...next.lastSeqByThread,
      [threadId]: Math.max(
        next.lastSeqByThread[threadId] ?? 0,
        snapshot.committed_seq,
      ),
    },
  };
}

const OPTIMISTIC_TURN_PREFIX = "optimistic:";
let optimisticTurnCounter = 0;

/** Whether a turn is a client-local optimistic prompt not yet confirmed by the host. */
export function isOptimisticTurn(turn: Pick<Turn, "turn_id">): boolean {
  return turn.turn_id.startsWith(OPTIMISTIC_TURN_PREFIX);
}

/** Drops local optimistic prompt placeholders once a real turn arrives. */
function withoutOptimisticTurns(host: HostState, threadId: string): HostState {
  const key = normalizeThreadKey(threadId);
  const turns = host.turnsByThread[key];
  if (!turns?.some(isOptimisticTurn)) {
    return host;
  }
  return {
    ...host,
    turnsByThread: {
      ...host.turnsByThread,
      [key]: turns.filter((turn) => !isOptimisticTurn(turn)),
    },
  };
}

function optimisticTurnStatus(
  outcome: ApprovalDecision["outcome"],
): Approval["status"] {
  switch (outcome) {
    case "approved":
    case "denied":
    case "answered":
    case "cancelled":
      return outcome;
    default:
      return "pending";
  }
}

/**
 * Creates the multi-host client store. Every mutation takes an explicit
 * `hostId`, so state can never leak between hosts, and preferences are the only
 * persisted values; authentication tokens stay in memory on the clients.
 */
export function createBraidStore(): BraidStoreApi {
  const resyncHandlers = new Set<ResyncHandler>();
  const attentionHandlers = new Set<AttentionHandler>();
  /** Bounded in-memory set of accepted `host_id:hook_event_id` deduplication keys. */
  const seenAttentionKeys = new Map<string, true>();
  /** Threads with an older-turn page request already in flight, keyed by host. */
  const olderTurnLoads = new Set<string>();
  /** Threads announced by a live `thread_created` frame, keyed by host. */
  const liveCreatedThreads = new Map<HostId, Set<string>>();
  const createdLive = (hostId: HostId): Set<string> => {
    let threads = liveCreatedThreads.get(hostId);
    if (!threads) {
      threads = new Set();
      liveCreatedThreads.set(hostId, threads);
    }
    return threads;
  };
  const store = createStore<BraidState>()(() => {
    const stored = readPreferences();
    const { followUpBehavior, ...storedPreferences } = stored;
    const preferences: UiPreferences = {
      ...storedPreferences,
      layout: {
        sidebarCollapsed: DEFAULT_SIDEBAR_COLLAPSED,
        ...storedPreferences.layout,
      },
    };
    return {
      hosts: withHostLookup({}),
      attention: { events: [] },
      followUpBehavior: followUpBehavior ?? "queue",
      preferences,
    };
  });

  const updateHost = (
    hostId: HostId,
    updater: (host: HostState) => HostState | null,
    attention: readonly AttentionEvent[] = [],
  ): boolean => {
    let changed = false;
    store.setState((state) => {
      const current = Object.hasOwn(state.hosts, hostId)
        ? state.hosts[hostId]
        : undefined;
      const next = updater(current ?? emptyHostState());
      const hasAttention = attention.length > 0;
      if (!next && !hasAttention) {
        return state;
      }
      changed = next !== null;
      const hosts = next
        ? withHostLookup({ ...state.hosts, [hostId]: next })
        : state.hosts;
      const nextAttention = hasAttention
        ? {
            events: [...state.attention.events, ...attention].slice(
              -MAX_ATTENTION_EVENTS,
            ),
          }
        : state.attention;
      return { ...state, hosts, attention: nextAttention };
    });
    return changed;
  };

  const announceAttention = (events: readonly AttentionEvent[]): void => {
    for (const event of events) {
      for (const handler of attentionHandlers) {
        try {
          handler(event);
        } catch {
          // A failing attention listener must not break the store or sibling listeners.
        }
      }
    }
  };

  const applyEvents = (
    hostId: HostId,
    envelopes: readonly EventEnvelope[],
  ): void => {
    if (envelopes.length === 0) {
      return;
    }
    const newAttention: AttentionEvent[] = [];
    for (const envelope of envelopes) {
      const event = attentionEventFor(hostId, envelope);
      if (!event) {
        continue;
      }
      const key = `${event.hostId}:${event.hookEventId}`;
      if (seenAttentionKeys.has(key)) {
        continue;
      }
      seenAttentionKeys.set(key, true);
      while (seenAttentionKeys.size > MAX_ATTENTION_KEYS) {
        const oldest = seenAttentionKeys.keys().next().value;
        if (oldest === undefined) {
          break;
        }
        seenAttentionKeys.delete(oldest);
      }
      newAttention.push(event);
    }
    const liveCreated: string[] = [];
    const deletedThreads: string[] = [];
    const resyncThreads: string[] = [];
    const seenResync = new Set<string>();
    const changed = updateHost(
      hostId,
      (initialHost) => {
        liveCreated.length = 0;
        deletedThreads.length = 0;
        resyncThreads.length = 0;
        seenResync.clear();
        let draft: HostState | null = null;
        let ownedHotMap: Record<string, TurnHotSnapshot> | null = null;
        let anyChanged = false;
        const hotAccumulators = new Map<string, HotAccumulator>();
        const now = Date.now();
        const ensureDraft = (): HostState => {
          if (!draft) {
            draft = { ...initialHost };
          }
          return draft;
        };
        const writeHot = (
          threadId: string,
          snapshot: TurnHotSnapshot | null,
        ): void => {
          const host = ensureDraft();
          if (host.hotByThread !== ownedHotMap) {
            host.hotByThread = { ...host.hotByThread };
            ownedHotMap = host.hotByThread;
          }
          if (snapshot === null) {
            delete host.hotByThread[threadId];
          } else {
            host.hotByThread[threadId] = snapshot;
          }
        };
        const flushAccumulators = (): void => {
          if (hotAccumulators.size === 0) {
            return;
          }
          for (const [threadId, acc] of hotAccumulators) {
            if (!acc.dirty) {
              continue;
            }
            writeHot(threadId, flushHotAccumulator(acc));
            anyChanged = true;
          }
          hotAccumulators.clear();
        };
        const recordMeta = (envelope: EventEnvelope): void => {
          const { event } = envelope;
          if (event.type === "thread_created") {
            liveCreated.push(normalizeThreadKey(event.thread.thread_id));
          } else if (event.type === "thread_deleted") {
            deletedThreads.push(normalizeThreadKey(event.thread_id));
          } else if (event.type === "thread_resync_required") {
            const threadId = event.thread_id;
            if (!seenResync.has(threadId)) {
              seenResync.add(threadId);
              resyncThreads.push(threadId);
            }
          }
        };
        for (const envelope of envelopes) {
          const { event } = envelope;
          if (event.type === "text_delta" || event.type === "reasoning_delta") {
            const threadId = normalizeThreadKey(event.thread_id);
            const currentHost = ensureDraft();
            if (isTerminalTurn(currentHost, threadId, event.turn_id)) {
              continue;
            }
            let acc = hotAccumulators.get(threadId);
            if (!acc || acc.snapshot.turn_id !== event.turn_id) {
              if (acc && acc.dirty) {
                writeHot(threadId, flushHotAccumulator(acc));
              }
              const existing = currentHost.hotByThread[threadId];
              const base =
                existing && existing.turn_id === event.turn_id
                  ? existing
                  : emptyHotSnapshot(event.turn_id);
              acc = createHotAccumulator(base, now);
              acc.threadId = threadId;
              hotAccumulators.set(threadId, acc);
            }
            const beforeSeq = acc.deltaSeq;
            const kind = event.type === "text_delta" ? "text" : "reasoning";
            appendHotDeltaToAccumulator(
              acc,
              event.turn_id,
              event.delta_seq,
              event.text,
              kind,
              event.segment_id,
              now,
            );
            if (acc.deltaSeq !== beforeSeq) {
              anyChanged = true;
            }
            continue;
          }
          flushAccumulators();
          const host = ensureDraft();
          const next = reduceEvent(host, envelope);
          if (!next) {
            continue;
          }
          Object.assign(host, next);
          ownedHotMap = null;
          anyChanged = true;
          recordMeta(envelope);
        }
        flushAccumulators();
        return anyChanged ? draft : null;
      },
      newAttention,
    );
    if (!changed) {
      announceAttention(newAttention);
      return;
    }
    if (liveCreated.length > 0) {
      const created = createdLive(hostId);
      for (const threadId of liveCreated) {
        // Re-insert so the Set order tracks recency and eviction drops the oldest.
        created.delete(threadId);
        created.add(threadId);
      }
      while (created.size > MAX_LIVE_CREATED_THREADS) {
        const oldest = created.values().next().value;
        if (oldest === undefined) {
          break;
        }
        created.delete(oldest);
      }
    }
    if (deletedThreads.length > 0) {
      const created = liveCreatedThreads.get(hostId);
      if (created) {
        for (const threadId of deletedThreads) {
          created.delete(threadId);
        }
      }
    }
    for (const threadId of resyncThreads) {
      for (const handler of resyncHandlers) {
        handler(hostId, threadId);
      }
    }
    announceAttention(newAttention);
  };

  return {
    ...store,
    setHostDescriptor(hostId, descriptor) {
      updateHost(hostId, (host) => ({ ...host, descriptor }));
    },
    setProjects(hostId, projects) {
      updateHost(hostId, (host) => ({ ...host, projects }));
    },
    setPlugins(hostId, response) {
      updateHost(hostId, (host) => ({
        ...host,
        plugins: {
          revision: Math.max(host.plugins.revision, response.revision),
          loaded: true,
          items: response.plugins,
          catalogSources: response.catalog_sources,
          catalogStatus: response.catalog_status ?? null,
        },
      }));
    },
    setThreads(hostId, projectId, threads) {
      const created = liveCreatedThreads.get(hostId);
      updateHost(hostId, (host) =>
        mergeThreadSnapshot(
          host,
          projectId,
          threads,
          (threadId) => created?.has(threadId) ?? false,
        ),
      );
    },
    addAttachment(hostId, threadId, attachment) {
      const key = normalizeThreadKey(threadId);
      updateHost(hostId, (host) => ({
        ...host,
        attachmentsByThread: {
          ...host.attachmentsByThread,
          [key]: upsertById(
            host.attachmentsByThread[key] ?? [],
            attachment,
            (item) => item.attachment_id,
          ),
        },
      }));
    },
    setPullRequests(hostId, threadId, pullRequests) {
      const key = normalizeThreadKey(threadId);
      updateHost(hostId, (host) => ({
        ...host,
        pullRequestsByThread: {
          ...host.pullRequestsByThread,
          [key]: pullRequests,
        },
      }));
    },
    applyEvents,
    applyEvent(hostId, envelope) {
      applyEvents(hostId, [envelope]);
    },
    beginOptimisticMessage(hostId, threadId, message) {
      const key = normalizeThreadKey(threadId);
      optimisticTurnCounter += 1;
      const turnId = `${OPTIMISTIC_TURN_PREFIX}${optimisticTurnCounter}`;
      const now = Date.now();
      updateHost(hostId, (host) => {
        const thread = host.threads.find((item) => item.thread_id === key);
        const existing = host.turnsByThread[key] ?? [];
        const optimistic: Turn = {
          turn_id: turnId,
          thread_id: key,
          ordinal:
            existing.reduce((max, turn) => Math.max(max, turn.ordinal), 0) + 1,
          status: "unknown",
          queue_position: null,
          steer_when_ready_turn_id: null,
          provider: thread?.provider ?? "",
          model: thread?.model ?? "",
          reasoning_effort: thread?.reasoning_effort ?? null,
          user_message: {
            text: message.text,
            attachments: message.attachments,
          },
          usage: null,
          error_code: null,
          created_at: now,
          started_at: null,
          finished_at: null,
          tool_calls: [],
        };
        return {
          ...host,
          turnsByThread: {
            ...host.turnsByThread,
            [key]: [...existing, optimistic],
          },
        };
      });
      return () => {
        updateHost(hostId, (host) => {
          const turns = host.turnsByThread[key];
          if (!turns?.some((turn) => turn.turn_id === turnId)) {
            return null;
          }
          return {
            ...host,
            turnsByThread: {
              ...host.turnsByThread,
              [key]: turns.filter((turn) => turn.turn_id !== turnId),
            },
          };
        });
      };
    },
    beginOptimisticCancel(hostId, threadId, turnId) {
      const key = normalizeThreadKey(threadId);
      updateHost(hostId, (host) => {
        const turns = host.turnsByThread[key];
        const turn = turns?.find((item) => item.turn_id === turnId);
        if (
          !turn ||
          TERMINAL_TURN_STATUSES.has(turn.status) ||
          turn.status === "queued"
        ) {
          return null;
        }
        const current = host.optimisticCancels?.[key] ?? {};
        if (current[turnId]) {
          return null;
        }
        return {
          ...host,
          optimisticCancels: {
            ...host.optimisticCancels,
            [key]: { ...current, [turnId]: true },
          },
        };
      });
      return () => {
        updateHost(hostId, (host) => {
          const current = host.optimisticCancels?.[key];
          if (!current?.[turnId]) {
            return null;
          }
          const next = { ...current };
          delete next[turnId];
          const optimisticCancels = { ...host.optimisticCancels };
          if (Object.keys(next).length === 0) {
            delete optimisticCancels[key];
          } else {
            optimisticCancels[key] = next;
          }
          return { ...host, optimisticCancels };
        });
      };
    },
    beginOptimisticApproval(hostId, threadId, approvalId, decision) {
      const key = normalizeThreadKey(threadId);
      const status = optimisticTurnStatus(decision.outcome);
      let previous: Approval | undefined;
      let resolvedAt = 0;
      updateHost(hostId, (host) => {
        const list = host.approvalsByThread[key] ?? [];
        const index = list.findIndex(
          (approval) => approval.approval_id === approvalId,
        );
        if (index < 0) {
          return null;
        }
        const approval = list[index];
        if (!approval || approval.status !== "pending") {
          return null;
        }
        previous = approval;
        resolvedAt = Date.now();
        const nextList = list.slice();
        nextList[index] = {
          ...approval,
          status,
          decision,
          resolved_at: resolvedAt,
        };
        return {
          ...host,
          approvalsByThread: {
            ...host.approvalsByThread,
            [key]: nextList,
          },
        };
      });
      return () => {
        if (!previous) {
          return;
        }
        const restore = previous;
        updateHost(hostId, (host) => {
          const list = host.approvalsByThread[key] ?? [];
          const index = list.findIndex(
            (approval) =>
              approval.approval_id === approvalId &&
              approval.resolved_at === resolvedAt,
          );
          if (index < 0) {
            return null;
          }
          const nextList = list.slice();
          nextList[index] = restore;
          return {
            ...host,
            approvalsByThread: {
              ...host.approvalsByThread,
              [key]: nextList,
            },
          };
        });
      };
    },
    applySnapshot(hostId, threadId, snapshot, options) {
      const key = normalizeThreadKey(threadId);
      updateHost(hostId, (host) =>
        reduceSnapshot(
          withTouchedThread(host, key),
          threadId,
          snapshot,
          options,
        ),
      );
    },
    touchThread(hostId, threadId) {
      const key = normalizeThreadKey(threadId);
      updateHost(hostId, (host) => {
        const touched = withTouchedThread(host, key);
        return touched === host ? null : touched;
      });
    },
    loadOlderTurns(hostId, threadId, fetchPage, limit = OLDER_TURNS_PAGE_SIZE) {
      const key = normalizeThreadKey(threadId);
      const flightKey = `${hostId}\u0000${key}`;
      if (olderTurnLoads.has(flightKey)) {
        return Promise.resolve();
      }
      const current = store.getState().hosts[hostId];
      if (!current) {
        return Promise.resolve();
      }
      if (current.hasOlderTurnsByThread?.[key] !== true) {
        return Promise.resolve();
      }
      const oldest = oldestTurnOrdinal(current.turnsByThread[key] ?? []);
      if (oldest === null) {
        return Promise.resolve();
      }
      olderTurnLoads.add(flightKey);
      return (async () => {
        try {
          const page = await fetchPage({
            before_ordinal: oldest,
            limit,
          });
          updateHost(hostId, (host) => {
            const existing = host.turnsByThread[key] ?? [];
            const existingIds = new Set(existing.map((turn) => turn.turn_id));
            const boundary = oldestTurnOrdinal(existing) ?? oldest;
            const older = page
              .filter(
                (turn) =>
                  !existingIds.has(turn.turn_id) && turn.ordinal < boundary,
              )
              .sort(compareTurns);
            const hasMore = page.length >= limit && older.length > 0;
            return {
              ...host,
              turnsByThread: {
                ...host.turnsByThread,
                [key]: [...older, ...existing].sort(compareTurns),
              },
              hasOlderTurnsByThread: {
                ...host.hasOlderTurnsByThread,
                [key]: hasMore,
              },
            };
          });
        } finally {
          olderTurnLoads.delete(flightKey);
        }
      })();
    },
    applyQueueReorder(hostId, result) {
      const threadId = normalizeThreadKey(result.thread_id);
      updateHost(hostId, (host) =>
        withQueueOrder(host, threadId, result.queued_turns),
      );
    },
    applySubagentHistory(hostId, threadId, result, options) {
      const complete = options?.complete !== false;
      updateHost(hostId, (host) => {
        const key = normalizeThreadKey(threadId);
        const existing = (host.subagentRunsByThread[key] ?? []).find(
          (run) => run.subagent_id === result.run.subagent_id,
        );
        const incoming = subagentSummaryOf(result.run);
        // A snapshot or live event already owns the run projection. A history
        // read contributes evidence only and never rewrites that metadata.
        const summary = existing ?? incoming;
        const withRun = withSubagentSummary(host, threadId, summary);
        const withItems: HostState = {
          ...withRun,
          subagentItemsByRun: {
            ...withRun.subagentItemsByRun,
            [result.run.subagent_id]: capSubagentItems(
              mergeSubagentItems(
                withRun.subagentItemsByRun[result.run.subagent_id] ?? [],
                result.items,
              ),
            ),
          },
        };
        if (!complete) {
          return withItems;
        }
        return {
          ...withItems,
          subagentHistoryCompleteByRun: {
            ...(withItems.subagentHistoryCompleteByRun ?? {}),
            [result.run.subagent_id]: true,
          },
        };
      });
    },
    applyAgentTeamWorkerHistory(hostId, result) {
      updateHost(hostId, (host) => ({
        ...host,
        workerItems: {
          ...(host.workerItems ?? {}),
          [result.worker_id]: mergeWorkerItems(
            host.workerItems?.[result.worker_id] ?? [],
            result.items,
          ),
        },
      }));
    },
    applyAgentTeamWorkerTurns(hostId, result) {
      updateHost(hostId, (host) => {
        const workerId = result.worker_id;
        const workerHotSnapshots = { ...(host.workerHotSnapshots ?? {}) };
        if (result.hot) {
          workerHotSnapshots[workerId] = capWorkerHotSnapshot(result.hot);
        } else {
          delete workerHotSnapshots[workerId];
        }
        return {
          ...host,
          workerTurns: {
            ...(host.workerTurns ?? {}),
            [workerId]: sortWorkerTurns(result.turns),
          },
          workerHotSnapshots,
        };
      });
    },
    applyAgentTeamWorkerEvents(hostId, result) {
      updateHost(hostId, (host) => {
        const events = result.events ?? [];
        const decisions = result.decisions ?? [];
        if (events.length === 0 && decisions.length === 0) {
          return null;
        }
        const agentTeamWorkerEvents = {
          ...(host.agentTeamWorkerEvents ?? {}),
        };
        const eventsByWorker = new Map<string, AgentTeamWorkerEvent[]>();
        for (const event of events) {
          const list = eventsByWorker.get(event.worker_id) ?? [];
          list.push(event);
          eventsByWorker.set(event.worker_id, list);
        }
        for (const [workerId, incoming] of eventsByWorker) {
          agentTeamWorkerEvents[workerId] = mergeWorkerEvents(
            agentTeamWorkerEvents[workerId] ?? [],
            incoming,
          );
        }
        const agentTeamWorkerDecisions = {
          ...(host.agentTeamWorkerDecisions ?? {}),
        };
        const decisionsByWorker = new Map<string, AgentTeamWorkerDecision[]>();
        for (const decision of decisions) {
          const list = decisionsByWorker.get(decision.worker_id) ?? [];
          list.push(decision);
          decisionsByWorker.set(decision.worker_id, list);
        }
        for (const [workerId, incoming] of decisionsByWorker) {
          agentTeamWorkerDecisions[workerId] = mergeWorkerDecisions(
            agentTeamWorkerDecisions[workerId] ?? [],
            incoming,
          );
        }
        return {
          ...host,
          agentTeamWorkerEvents,
          agentTeamWorkerDecisions,
        };
      });
    },
    setThreadArtifacts(hostId, threadId, artifacts) {
      const key = normalizeThreadKey(threadId);
      updateHost(hostId, (host) =>
        withThreadArtifactSnapshot(host, key, artifacts),
      );
    },
    setQuickActions(hostId, workspaceId, value) {
      updateHost(hostId, (host) => ({
        ...host,
        quickActionsByWorkspace: {
          ...host.quickActionsByWorkspace,
          [workspaceId]: value,
        },
        actionApprovalsByWorkspace: {
          ...host.actionApprovalsByWorkspace,
          [workspaceId]: value.pending_approvals,
        },
      }));
    },
    setBrowserSpaces(hostId, spaces) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: { ...host.browser, spaces },
      }));
    },
    setBrowserSessions(hostId, sessions) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: { ...host.browser, sessions },
      }));
    },
    upsertBrowserSession(hostId, session) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: upsertBrowserSession(host.browser, session),
      }));
    },
    removeBrowserSession(hostId, sessionId) {
      updateHost(hostId, (host) => {
        const browser = host.browser;
        const hasSession = browser.sessions.some(
          (item) => item.session_id === sessionId,
        );
        const hasMapEntry =
          sessionId in browser.leasesBySessionId ||
          sessionId in browser.agentCursorBySessionId ||
          sessionId in browser.promptsBySessionId ||
          sessionId in browser.downloadsBySessionId ||
          sessionId in browser.auditBySessionId ||
          sessionId in browser.networkBySessionId;
        const hasSubagent = Object.values(browser.subagentsById).some(
          (run) => run.session_id === sessionId,
        );
        const hasApproval = Object.values(browser.approvalsById).some(
          (approval) => approval.session_id === sessionId,
        );
        if (!hasSession && !hasMapEntry && !hasSubagent && !hasApproval) {
          return null;
        }
        const omitSession = <T>(
          record: Record<string, T>,
        ): Record<string, T> => {
          if (!(sessionId in record)) {
            return record;
          }
          const next = { ...record };
          delete next[sessionId];
          return next;
        };
        const subagentsById = { ...browser.subagentsById };
        const subagentStepsByRunId = { ...browser.subagentStepsByRunId };
        for (const run of Object.values(browser.subagentsById)) {
          if (run.session_id !== sessionId) {
            continue;
          }
          delete subagentsById[run.run_id];
          delete subagentStepsByRunId[run.run_id];
        }
        const approvals = Object.entries(browser.approvalsById);
        const keptApprovals = approvals.filter(
          ([, approval]) => approval.session_id !== sessionId,
        );
        const approvalsById =
          keptApprovals.length === approvals.length
            ? browser.approvalsById
            : Object.fromEntries(keptApprovals);
        return {
          ...host,
          browser: {
            ...browser,
            sessions: browser.sessions.filter(
              (item) => item.session_id !== sessionId,
            ),
            leasesBySessionId: omitSession(browser.leasesBySessionId),
            agentCursorBySessionId: omitSession(browser.agentCursorBySessionId),
            promptsBySessionId: omitSession(browser.promptsBySessionId),
            downloadsBySessionId: omitSession(browser.downloadsBySessionId),
            auditBySessionId: omitSession(browser.auditBySessionId),
            networkBySessionId: omitSession(browser.networkBySessionId),
            subagentsById,
            subagentStepsByRunId,
            approvalsById,
          },
        };
      });
    },
    setBrowserLease(hostId, sessionId, lease) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: withBrowserLease(host.browser, sessionId, lease),
      }));
    },
    setBrowserAgentCursor(hostId, sessionId, cursor) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: withBrowserAgentCursor(host.browser, sessionId, cursor),
      }));
    },
    consumeBrowserAgentOpens(hostId, sessionIds) {
      if (sessionIds.length === 0) {
        return;
      }
      const consumed = new Set(sessionIds);
      updateHost(hostId, (host) => {
        const pending = host.browser.pendingAgentOpens;
        const next = pending.filter((entry) => !consumed.has(entry.sessionId));
        if (next.length === pending.length) {
          return null;
        }
        return {
          ...host,
          browser: { ...host.browser, pendingAgentOpens: next },
        };
      });
    },
    setBrowserPrompts(hostId, sessionId, prompts) {
      updateHost(hostId, (host) => {
        const promptsBySessionId = { ...host.browser.promptsBySessionId };
        if (prompts.length === 0) {
          delete promptsBySessionId[sessionId];
        } else {
          promptsBySessionId[sessionId] = prompts;
        }
        return {
          ...host,
          browser: { ...host.browser, promptsBySessionId },
        };
      });
    },
    upsertBrowserPrompt(hostId, prompt) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: upsertBrowserPrompt(host.browser, prompt),
      }));
    },
    resolveBrowserPrompt(hostId, sessionId, promptId) {
      updateHost(hostId, (host) => {
        const browser = resolveBrowserPrompt(host.browser, sessionId, promptId);
        return browser === host.browser ? null : { ...host, browser };
      });
    },
    applyBrowserHostMessage(hostId, message) {
      updateHost(hostId, (host) => {
        const browser = applyBrowserHostMessageToState(host.browser, message);
        return browser === host.browser ? null : { ...host, browser };
      });
    },
    handleBrowserHostMessage(hostId, message) {
      this.applyBrowserHostMessage(hostId, message);
    },
    setBrowserApproval(hostId, approval) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: upsertBrowserApproval(host.browser, approval),
      }));
    },
    setBrowserDownloads(hostId, sessionId, downloads) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: {
          ...host.browser,
          downloadsBySessionId: {
            ...host.browser.downloadsBySessionId,
            [sessionId]: downloads,
          },
        },
      }));
    },
    upsertBrowserDownload(hostId, download) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: upsertBrowserDownload(host.browser, download),
      }));
    },
    setBrowserNetwork(hostId, sessionId, network) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: {
          ...host.browser,
          networkBySessionId: {
            ...host.browser.networkBySessionId,
            [sessionId]: network,
          },
        },
      }));
    },
    setBrowserAudit(hostId, sessionId, actions) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: {
          ...host.browser,
          auditBySessionId: {
            ...host.browser.auditBySessionId,
            [sessionId]: actions,
          },
        },
      }));
    },
    setBrowserRuntimeStatus(hostId, status) {
      updateHost(hostId, (host) => {
        const runtimeProgress =
          status?.progress ?? host.browser.runtimeProgress;
        return {
          ...host,
          browser: { ...host.browser, runtimeStatus: status, runtimeProgress },
        };
      });
    },
    setBrowserRuntimeProgress(hostId, progress) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: withBrowserRuntimeProgress(host.browser, progress),
      }));
    },
    setBrowserSubagents(hostId, runs) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: {
          ...host.browser,
          subagentsById: Object.fromEntries(
            runs.map((run) => [run.run_id, run] as const),
          ),
        },
      }));
    },
    upsertBrowserSubagent(hostId, run) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: upsertBrowserSubagent(host.browser, run),
      }));
    },
    setBrowserSubagentDetail(hostId, run, steps) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: {
          ...upsertBrowserSubagent(host.browser, run),
          subagentStepsByRunId: {
            ...host.browser.subagentStepsByRunId,
            [run.run_id]: mergeBrowserSubagentDetailSteps(
              host.browser.subagentStepsByRunId[run.run_id],
              steps,
            ),
          },
        },
      }));
    },
    upsertBrowserSubagentStep(hostId, runId, step) {
      updateHost(hostId, (host) => ({
        ...host,
        browser: upsertBrowserSubagentStep(host.browser, runId, step),
      }));
    },
    setPreferences(patch) {
      const current = store.getState().preferences;
      const preferences = mergePreferences(current, patch);
      // A submission or picker often re-applies the posture already stored; skipping the
      // unchanged write avoids a full workbench re-render right after the submit keystroke.
      if (JSON.stringify(preferences) === JSON.stringify(current)) {
        return;
      }
      store.setState({ preferences });
      const { followUpBehavior } = store.getState();
      writePreferences({ ...preferences, followUpBehavior });
    },
    setFollowUpBehavior(behavior) {
      store.setState({ followUpBehavior: behavior });
      writePreferences({
        ...store.getState().preferences,
        followUpBehavior: behavior,
      });
    },
    onResync(handler) {
      resyncHandlers.add(handler);
      return () => {
        resyncHandlers.delete(handler);
      };
    },
    onAttention(handler) {
      attentionHandlers.add(handler);
      return () => {
        attentionHandlers.delete(handler);
      };
    },
  };
}
