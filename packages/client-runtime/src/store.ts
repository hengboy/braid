import type {
  ActionApproval,
  Activity,
  Approval,
  AttachmentInfo,
  BackgroundTaskSummary,
  CheckpointRecord,
  EventEnvelope,
  HostDescriptor,
  PermissionMode,
  Project,
  PullRequestRecord,
  QueueReorderResult,
  QuickActionsResponse,
  RestoreMode,
  SubagentHistoryResult,
  SubagentItem,
  SubagentRun,
  SubagentSummary,
  Thread,
  ThreadSubscribeResult,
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
};

/**
 * Seasonal decoration of the composer. `undefined` means never chosen and
 * renders as enabled, so a first launch shows the effect without a stored write.
 */
export type AppearancePreferences = {
  seasonalEffects?: boolean;
};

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
  appearance?: AppearancePreferences;
};

const DEFAULT_SIDEBAR_COLLAPSED = false;

/**
 * All persisted and streamed state of one host. Slices are keyed by their
 * domain identifier so a host with many threads never mixes with another host.
 */
export type HostState = {
  descriptor?: HostDescriptor;
  projects: Project[];
  /** Visible threads; an archived row lives only in `archivedThreads`. */
  threads: Thread[];
  /** Archived threads keyed by id, kept out of the visible project lists. */
  archivedThreads: Record<string, Thread>;
  turnsByThread: Record<string, Turn[]>;
  queuedTurns: Record<string, Turn[]>;
  activeTurns: Record<string, Turn[]>;
  approvalsByThread: Record<string, Approval[]>;
  /** Child runs the host projected for each thread, newest last. */
  subagentRunsByThread: Record<string, SubagentSummary[]>;
  /** Background tasks the host projected for each thread. */
  backgroundTasksByThread: Record<string, BackgroundTaskSummary[]>;
  /** Ordered child evidence items, keyed by subagent id. */
  subagentItemsByRun: Record<string, SubagentItem[]>;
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
};

/** Root client state: per-host namespaces plus device-local preferences. */
export type BraidState = {
  hosts: Record<HostId, HostState>;
  followUpBehavior: FollowUpBehavior;
  preferences: UiPreferences;
};

/** Listener invoked when a host asks the client to re-subscribe a thread. */
export type ResyncHandler = (hostId: HostId, threadId: string) => void;

export type BraidStoreApi = StoreApi<BraidState> & {
  setHostDescriptor(hostId: HostId, descriptor: HostDescriptor): void;
  setProjects(hostId: HostId, projects: Project[]): void;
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
  applySnapshot(
    hostId: HostId,
    threadId: string,
    snapshot: ThreadSubscribeResult,
  ): void;
  /** Applies a committed reorder result, keeping queue positions dense. */
  applyQueueReorder(hostId: HostId, result: QueueReorderResult): void;
  /** Merges one authoritative child history read into its thread slice. */
  applySubagentHistory(
    hostId: HostId,
    threadId: string,
    result: SubagentHistoryResult,
  ): void;
  /** Caches one workspace's Quick Actions answer and pending approvals. */
  setQuickActions(
    hostId: HostId,
    workspaceId: string,
    value: QuickActionsResponse,
  ): void;
  /** Merges non-sensitive layout, drawer and diff preferences. */
  setPreferences(patch: UiPreferences): void;
  setFollowUpBehavior(behavior: FollowUpBehavior): void;
  onResync(handler: ResyncHandler): () => void;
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
  if (typeof value.newThread === "string") {
    const chord = parseShortcut(value.newThread);
    if (chord) {
      shortcuts.newThread = serializeShortcut(chord);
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
  const shortcuts = readShortcuts(parsed.shortcuts);
  if (shortcuts) {
    preferences.shortcuts = shortcuts;
  }
  const appearance = readAppearance(parsed.appearance);
  if (appearance) {
    preferences.appearance = appearance;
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
  storage.setItem(PREFERENCES_KEY, JSON.stringify(serialized));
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
    shortcuts: patch.shortcuts
      ? readShortcuts({ ...current.shortcuts, ...patch.shortcuts })
      : current.shortcuts,
    appearance: patch.appearance
      ? readAppearance({ ...current.appearance, ...patch.appearance })
      : current.appearance,
  };
}

function emptyHostState(): HostState {
  return {
    projects: [],
    threads: [],
    archivedThreads: {},
    turnsByThread: {},
    queuedTurns: {},
    activeTurns: {},
    approvalsByThread: {},
    activitiesByThread: {},
    subagentRunsByThread: {},
    backgroundTasksByThread: {},
    subagentItemsByRun: {},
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
 * Upserts one thread row. An archived row leaves the visible project lists and
 * is retained separately; clearing its archive marker moves it back.
 */
function withThread(host: HostState, thread: Thread): HostState {
  const archivedThreads = { ...host.archivedThreads };
  const index = host.threads.findIndex(
    (item) => item.thread_id === thread.thread_id,
  );
  const threads =
    index === -1
      ? [...host.threads, thread]
      : host.threads.map((item) =>
          item.thread_id === thread.thread_id ? thread : item,
        );
  if (thread.archived_at !== null && thread.archived_at !== undefined) {
    archivedThreads[thread.thread_id] = thread;
    return {
      ...host,
      threads: threads.filter((item) => item.thread_id !== thread.thread_id),
      archivedThreads,
    };
  }
  delete archivedThreads[thread.thread_id];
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
  for (const run of host.subagentRunsByThread[threadId] ?? []) {
    delete items[run.subagent_id];
  }
  return {
    ...host,
    threads: host.threads.filter((thread) => thread.thread_id !== threadId),
    archivedThreads,
    turnsByThread: omit(host.turnsByThread),
    queuedTurns: omit(host.queuedTurns),
    activeTurns: omit(host.activeTurns),
    approvalsByThread: omit(host.approvalsByThread),
    activitiesByThread: omit(host.activitiesByThread),
    subagentRunsByThread: omit(host.subagentRunsByThread),
    backgroundTasksByThread: omit(host.backgroundTasksByThread),
    subagentItemsByRun: items,
    checkpointByThread: omit(host.checkpointByThread),
    checkpointsByThread: omit(host.checkpointsByThread),
    hotByThread: omit(host.hotByThread),
    attachmentsByThread: omit(host.attachmentsByThread),
    pullRequestsByThread: omit(host.pullRequestsByThread),
    lastSeqByThread: omit(host.lastSeqByThread),
  };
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
  for (const existing of host.threads) {
    const next = pending.get(existing.thread_id);
    if (next) {
      pending.delete(existing.thread_id);
      threads.push(preferNewerThread(existing, next));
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
  threads.push(...pending.values());
  const archivedThreads = { ...host.archivedThreads };
  for (const thread of incoming) {
    delete archivedThreads[thread.thread_id];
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
      [subagentId]: nextItems,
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
): HostState {
  const key = normalizeThreadKey(threadId);
  const previous = host.subagentRunsByThread[key] ?? [];
  const keep = new Set(runs.map((run) => run.subagent_id));
  const items = { ...host.subagentItemsByRun };
  for (const run of previous) {
    if (!keep.has(run.subagent_id)) {
      delete items[run.subagent_id];
    }
  }
  return {
    ...host,
    subagentRunsByThread: { ...host.subagentRunsByThread, [key]: runs },
    subagentItemsByRun: items,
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
      [threadId]: mergeTurns(host, threadId, queued),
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

function appendHotToolItem(
  existing: TurnItem[] | null | undefined,
  turnId: string,
  toolCallId: string,
  startedAt: number,
): TurnItem[] {
  const items = existing ? [...existing] : [];
  if (
    items.some(
      (item) => item.kind === "tool_call" && item.tool_call_id === toolCallId,
    )
  ) {
    return items;
  }
  const ordinal = items.length;
  items.push({
    item_id: `${turnId}:item:${ordinal}`,
    ordinal,
    kind: "tool_call",
    segment_id: null,
    text: null,
    tool_call_id: toolCallId,
    approval_id: null,
    subagent_id: null,
    payload: null,
    created_at: startedAt,
    finished_at: null,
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

function applyHotDelta(
  host: HostState,
  threadId: string,
  turnId: string,
  deltaSeq: number,
  text: string,
  kind: "text" | "reasoning",
  segmentId?: string | null,
): HostState | null {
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
  const next: TurnHotSnapshot =
    kind === "text"
      ? {
          ...base,
          delta_seq: deltaSeq,
          text: joinFlat(base.text, text),
          items,
          approx_bytes: base.approx_bytes + text.length,
        }
      : {
          ...base,
          delta_seq: deltaSeq,
          reasoning: joinFlat(base.reasoning, text),
          items,
          approx_bytes: base.approx_bytes + text.length,
        };
  return { ...host, hotByThread: { ...host.hotByThread, [threadId]: next } };
}

function reduceEvent(
  host: HostState,
  envelope: EventEnvelope,
): HostState | null {
  const { event, seq, stream_id: streamId } = envelope;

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
    return appendHotSubagentItem(withSummary, event.run);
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
      return withThread(applied, event.thread);
    case "thread_deleted":
      return withoutThread(applied, normalizeThreadKey(event.thread_id));
    case "project_deleted":
      return withoutProject(applied, event.project_id);
    case "background_task_updated":
      return withBackgroundTask(applied, event.task);
    case "turn_queued":
    case "turn_started":
      return syncTurnCollections(applied, event.turn.thread_id, event.turn);
    case "turn_updated":
    case "turn_completed": {
      const threadId = normalizeThreadKey(event.turn.thread_id);
      const next = syncTurnCollections(applied, threadId, event.turn);
      const terminalStatus = threadStatusForTurn(event.turn.status);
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
          [normalizeThreadKey(event.thread_id)]: event.snapshot,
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
            items: appendHotToolItem(
              base.items,
              event.turn_id,
              event.progress.tool_call_id,
              event.progress.started_at ?? Date.now(),
            ),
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

function reduceSnapshot(
  host: HostState,
  rawThreadId: string,
  snapshot: ThreadSubscribeResult,
): HostState {
  const threadId = normalizeThreadKey(rawThreadId);
  const next = withThread(host, snapshot.thread);
  const previousHot = host.hotByThread[threadId];
  const snapshotHot = snapshot.hot;
  const hot =
    snapshotHot &&
    previousHot &&
    previousHot.turn_id === snapshotHot.turn_id &&
    previousHot.delta_seq > snapshotHot.delta_seq
      ? previousHot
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
  );
  // The snapshot's activity list is the authoritative history, so a bounded event replay can never
  // drop a timeline card the client already missed. Merging by id keeps cards a live frame already
  // delivered and orders the result chronologically.
  const snapshotActivities = snapshot.activities ?? [];
  const activitiesByThread =
    snapshotActivities.length > 0
      ? {
          ...withSubagents.activitiesByThread,
          [threadId]: mergeActivities(
            withSubagents.activitiesByThread[threadId] ?? [],
            snapshotActivities,
          ),
        }
      : withSubagents.activitiesByThread;
  return {
    ...withSubagents,
    activitiesByThread,
    turnsByThread: { ...next.turnsByThread, [threadId]: snapshot.turns },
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

/**
 * Creates the multi-host client store. Every mutation takes an explicit
 * `hostId`, so state can never leak between hosts, and preferences are the only
 * persisted values; authentication tokens stay in memory on the clients.
 */
export function createBraidStore(): BraidStoreApi {
  const resyncHandlers = new Set<ResyncHandler>();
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
      followUpBehavior: followUpBehavior ?? "queue",
      preferences,
    };
  });

  const updateHost = (
    hostId: HostId,
    updater: (host: HostState) => HostState | null,
  ): boolean => {
    let changed = false;
    store.setState((state) => {
      const current = Object.hasOwn(state.hosts, hostId)
        ? state.hosts[hostId]
        : undefined;
      const next = updater(current ?? emptyHostState());
      if (!next) {
        return state;
      }
      changed = true;
      return { hosts: withHostLookup({ ...state.hosts, [hostId]: next }) };
    });
    return changed;
  };

  const applyEvents = (
    hostId: HostId,
    envelopes: readonly EventEnvelope[],
  ): void => {
    if (envelopes.length === 0) {
      return;
    }
    const liveCreated: string[] = [];
    const resyncThreads: string[] = [];
    const seenResync = new Set<string>();
    const changed = updateHost(hostId, (initialHost) => {
      liveCreated.length = 0;
      resyncThreads.length = 0;
      seenResync.clear();
      let current = initialHost;
      let anyChanged = false;
      for (const envelope of envelopes) {
        const next = reduceEvent(current, envelope);
        if (!next) {
          continue;
        }
        current = next;
        anyChanged = true;
        const { event } = envelope;
        if (event.type === "thread_created") {
          liveCreated.push(normalizeThreadKey(event.thread.thread_id));
        } else if (event.type === "thread_resync_required") {
          const threadId = event.thread_id;
          if (!seenResync.has(threadId)) {
            seenResync.add(threadId);
            resyncThreads.push(threadId);
          }
        }
      }
      return anyChanged ? current : null;
    });
    if (!changed) {
      return;
    }
    if (liveCreated.length > 0) {
      const created = createdLive(hostId);
      for (const threadId of liveCreated) {
        created.add(threadId);
      }
    }
    for (const threadId of resyncThreads) {
      for (const handler of resyncHandlers) {
        handler(hostId, threadId);
      }
    }
  };

  return {
    ...store,
    setHostDescriptor(hostId, descriptor) {
      updateHost(hostId, (host) => ({ ...host, descriptor }));
    },
    setProjects(hostId, projects) {
      updateHost(hostId, (host) => ({ ...host, projects }));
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
    applySnapshot(hostId, threadId, snapshot) {
      updateHost(hostId, (host) => reduceSnapshot(host, threadId, snapshot));
    },
    applyQueueReorder(hostId, result) {
      const threadId = normalizeThreadKey(result.thread_id);
      updateHost(hostId, (host) =>
        withQueueOrder(host, threadId, result.queued_turns),
      );
    },
    applySubagentHistory(hostId, threadId, result) {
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
        return {
          ...withRun,
          subagentItemsByRun: {
            ...withRun.subagentItemsByRun,
            [result.run.subagent_id]: mergeSubagentItems(
              withRun.subagentItemsByRun[result.run.subagent_id] ?? [],
              result.items,
            ),
          },
        };
      });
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
  };
}
