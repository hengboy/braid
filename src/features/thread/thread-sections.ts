import { isOptimisticTurn, NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  Activity,
  AgentTeamWorkerSummary,
  Project,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import type { Translate } from "@/lib/i18n";

/** Highest-signal status color shared by rows and project headers. */
export type StatusDot = "danger" | "warning" | "accent" | "none";

/** Initial Archived rows before Show more is activated. */
export const ARCHIVED_INITIAL_COUNT = 10;

/** Additional Archived rows revealed by each Show more activation. */
export const ARCHIVED_PAGE_SIZE = 25;

/** One project header and the listed conversations beneath it. */
export type ProjectGroup = {
  projectId: string;
  name: string;
  /**
   * Every listed non-archived, non-pinned thread of the project: in-flight,
   * idle background- or Agent Team Worker-running and interrupted rows by newest
   * creation first, then rows without a completion time by newest creation
   * first, then completed rows by newest completion first.
   */
  threads: Thread[];
  /** Number of listed rows, matching `threads.length`. */
  count: number;
  statusDot: StatusDot;
};

/** Connection state of one host in the grouped sidebar. */
export type SidebarHostStatus =
  | "connected"
  | "connecting"
  | "reconnecting"
  | "incompatible"
  | "offline";

/** One host section rendered by the grouped multi-host sidebar. */
export type SidebarHostGroup = {
  hostId: string;
  displayName: string;
  /** Already localized "Local"/"Remote" label shown beside the host name. */
  kindLabel: string;
  /** Optional host kind; when omitted the icon is derived from `kindLabel`. */
  kind?: "local" | "remote";
  status: SidebarHostStatus;
  /** Already localized status label shown beside the status dot. */
  statusLabel: string;
  projects: Project[];
  /** Active (non-archived) threads including pinned and No Project rows. */
  threads: Thread[];
  /**
   * Host archive projection; undefined lets `buildProjectGroups` classify
   * archived rows from `threads`.
   */
  archivedThreads?: Thread[];
  noProjectProject?: Project | null;
  workspacesById?: Readonly<Record<string, Workspace>>;
  activitiesByThread?: Readonly<Record<string, readonly Activity[]>>;
  turnsByThread?: Readonly<Record<string, readonly Turn[]>>;
  agentTeamWorkersByThread?: Readonly<
    Record<string, readonly AgentTeamWorkerSummary[]>
  >;
  doneThreadTimes?: Readonly<Record<string, number>>;
  backgroundRunningThreadIds?: ReadonlySet<string>;
  draftThreadIds?: ReadonlySet<string>;
  /**
   * Present for a host that cannot be read (credential-failed/disabled/
   * unavailable): renders the reason in place of rows.
   */
  unavailableReason?: string | null;
};

/** Composite key for a host-scoped sidebar item in grouped mode. */
export function hostScopedKey(hostId: string, id: string): string {
  return `${hostId}:${id}`;
}

/** Project groups plus the global pinned and archived lists. */
export type ProjectGroups = {
  groups: ProjectGroup[];
  /**
   * Pinned conversations that left their project group for the one global
   * Pinned section, newest pin first.
   */
  pinned: Thread[];
  archived: Thread[];
};

const IN_FLIGHT_STATUSES: ReadonlySet<Thread["status"]> = new Set([
  "preparing",
  "working",
  "waiting_approval",
]);

/** Whether one thread status means a run is still in flight. */
export function isRunInFlight(status: Thread["status"]): boolean {
  return IN_FLIGHT_STATUSES.has(status);
}

/** Thread ids with an Agent Worker still queued, preparing, running or waiting approval. */
const ACTIVE_AGENT_TEAM_WORKER_STATUSES: ReadonlySet<
  AgentTeamWorkerSummary["status"]
> = new Set(["queued", "preparing", "running", "waiting_approval"]);

/**
 * Thread ids whose attached Agent Team Workers still have active work. Mirrors
 * `agentTeamWorkerActive` locally to keep this module free of UI imports.
 */
export function runningAgentTeamThreadIds(
  workersByThread?: Readonly<Record<string, readonly AgentTeamWorkerSummary[]>>,
): ReadonlySet<string> {
  const ids = new Set<string>();
  if (!workersByThread) {
    return ids;
  }
  for (const [threadId, workers] of Object.entries(workersByThread)) {
    if (
      workers.some((worker) =>
        ACTIVE_AGENT_TEAM_WORKER_STATUSES.has(worker.status),
      )
    ) {
      ids.add(threadId);
    }
  }
  return ids;
}

/**
 * Whether the host restarted under this thread's run. Startup reconciliation is
 * the only writer of a thread-level `interrupted` status, so such a row is a
 * conversation whose work the host abandoned, never one the user cancelled.
 */
export function isRestartInterrupted(status: Thread["status"]): boolean {
  return status === "interrupted";
}

/**
 * Title the host stores until a native or derived one arrives. It is a
 * placeholder, never an operator choice, so a row that still carries it has not
 * started.
 */
export const NEW_THREAD_PLACEHOLDER = "New Thread";

/**
 * Title a row or header shows for a thread. The host's placeholder is storage
 * state rather than operator-facing copy, so it renders as the localized
 * untitled label alongside empty titles.
 */
export function threadDisplayTitle(title: string, t: Translate): string {
  const trimmed = title.trim();
  return trimmed.length === 0 || trimmed === NEW_THREAD_PLACEHOLDER
    ? t("New thread")
    : trimmed;
}

/**
 * Whether a thread is still waiting for its first message. Until a native or
 * derived title arrives the host keeps the `New Thread` placeholder, so an idle
 * row that still carries it is a draft that New Thread can resume instead of
 * stacking another empty conversation beside it. Known host-confirmed turns
 * always win over the title, while client-local `optimistic:` turns do not count
 * as a started conversation; a row that left idle (error, interruption or
 * another attention state) is never treated as untouched.
 */
export function isUnstartedThread(
  thread: Thread,
  turns?: readonly Turn[],
): boolean {
  if (turns?.some((turn) => !isOptimisticTurn(turn))) {
    return false;
  }
  const title = thread.title.trim();
  return (
    (title.length === 0 || title === NEW_THREAD_PLACEHOLDER) &&
    (thread.status === "idle" || thread.status === "unknown")
  );
}

/** Color for one thread's status signal. */
export function statusDot(thread: Thread): StatusDot {
  switch (thread.status) {
    case "auth_required":
    case "error":
      return "danger";
    case "waiting_approval":
    case "interrupted":
      return "warning";
    case "preparing":
    case "working":
      return "accent";
    default:
      return "none";
  }
}

const DOT_RANK: Record<StatusDot, number> = {
  none: 0,
  accent: 1,
  warning: 2,
  danger: 3,
};

/** Highest-priority dot among a group of threads. */
export function highestPriorityDot(threads: Thread[]): StatusDot {
  let winner: StatusDot = "none";
  for (const thread of threads) {
    const dot = statusDot(thread);
    if (DOT_RANK[dot] > DOT_RANK[winner]) {
      winner = dot;
    }
  }
  return winner;
}

/** The next Archived row count after Show more, starting at ten. */
export function nextArchivedCount(shown: number): number {
  return shown <= 0 ? ARCHIVED_INITIAL_COUNT : shown + ARCHIVED_PAGE_SIZE;
}

/**
 * Newest activity first. The archived projection orders through this comparator
 * so the global list stays chronological.
 */
export function newestFirst(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => right.updated_at - left.updated_at);
}

/**
 * UUIDv7 epoch-millisecond timestamp carried by the identifier's first 48
 * bits, or 0 for identifiers that do not encode a creation time.
 */
function threadCreatedAtMillis(threadId: string): number {
  const match = /^([0-9a-f]{8})-([0-9a-f]{4})-7/i.exec(threadId);
  if (!match) {
    return 0;
  }
  return Number.parseInt(`${match[1]}${match[2]}`, 16) || 0;
}

/**
 * Newest creation first, independent of activity, so opening or refreshing a
 * conversation never reshuffles its project's rows. Non-UUIDv7 identifiers
 * carry no creation time and keep their arrival order.
 */
export function newestCreatedFirst(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => {
    const leftCreated = threadCreatedAtMillis(left.thread_id);
    const rightCreated = threadCreatedAtMillis(right.thread_id);
    if (leftCreated !== rightCreated) {
      return rightCreated - leftCreated;
    }
    if (leftCreated === 0 || left.thread_id === right.thread_id) {
      return 0;
    }
    return left.thread_id < right.thread_id ? 1 : -1;
  });
}

function completionTime(
  thread: Thread,
  doneThreadTimes?: Readonly<Record<string, number>>,
): number | null {
  const hostCompletedAt = thread.completed_at;
  if (
    typeof hostCompletedAt === "number" &&
    Number.isFinite(hostCompletedAt) &&
    hostCompletedAt > 0
  ) {
    return hostCompletedAt;
  }
  const mark = doneThreadTimes?.[thread.thread_id];
  return typeof mark === "number" && Number.isFinite(mark) && mark > 0
    ? mark
    : null;
}

/**
 * Orders one project group: in-flight (`preparing`, `working`,
 * `waiting_approval`), idle rows whose background task or Agent Team Worker is
 * still running, and restart-interrupted conversations first, then the
 * remaining conversations without a completion time in newest-creation order,
 * followed by completed conversations ordered by newest completion time. Host
 * `completed_at` stays authoritative after a completion is opened, so clearing
 * the Done mark never regresses the row to creation order.
 */
export function orderProjectThreads(
  threads: Thread[],
  doneThreadTimes?: Readonly<Record<string, number>>,
  backgroundRunningThreadIds?: ReadonlySet<string>,
): Thread[] {
  const live: Thread[] = [];
  const active: Thread[] = [];
  const done: Array<{ thread: Thread; completedAt: number }> = [];
  for (const thread of threads) {
    const runningBackground =
      thread.status === "idle" &&
      backgroundRunningThreadIds?.has(thread.thread_id) === true;
    if (
      isRunInFlight(thread.status) ||
      isRestartInterrupted(thread.status) ||
      runningBackground
    ) {
      live.push(thread);
      continue;
    }
    const completedAt =
      thread.status === "idle" || thread.status === "unknown"
        ? completionTime(thread, doneThreadTimes)
        : null;
    if (completedAt !== null) {
      done.push({ thread, completedAt });
    } else {
      active.push(thread);
    }
  }
  done.sort((left, right) => right.completedAt - left.completedAt);
  return [
    ...newestCreatedFirst(live),
    ...newestCreatedFirst(active),
    ...done.map((entry) => entry.thread),
  ];
}

/**
 * Orders the one global Pinned list with the newest pin first, then newest
 * activity for rows that share a pin timestamp.
 */
export function orderPinnedThreads(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => {
    const pinDiff = (right.pinned_at ?? 0) - (left.pinned_at ?? 0);
    return pinDiff !== 0 ? pinDiff : right.updated_at - left.updated_at;
  });
}

function splitPathSegments(rootPath: string): string[] {
  return rootPath
    .trim()
    .replace(/[\\/]+$/, "")
    .split(/[\\/]+/)
    .filter(Boolean);
}

/**
 * Computes the shortest parent-path suffix that disambiguates projects sharing
 * the same display name. Unique names receive no entry.
 */
export function disambiguateProjectPaths(
  projects: readonly Project[],
): Record<string, string> {
  const byName = new Map<string, Project[]>();
  for (const project of projects) {
    if (project.project_id === NO_PROJECT_ID) {
      continue;
    }
    const key = project.name.trim().toLowerCase();
    if (!key) {
      continue;
    }
    const bucket = byName.get(key) ?? [];
    bucket.push(project);
    byName.set(key, bucket);
  }

  const labels: Record<string, string> = {};
  for (const bucket of byName.values()) {
    if (bucket.length < 2) {
      continue;
    }
    const parentsByProject = bucket.map((project) => {
      const segments = splitPathSegments(project.root_path);
      return {
        projectId: project.project_id,
        // Drop the final segment (usually the project directory name itself)
        // when parent segments exist so the hint stays compact.
        parents: segments.length > 1 ? segments.slice(0, -1) : segments,
      };
    });
    const maxDepth = Math.max(
      ...parentsByProject.map((item) => item.parents.length),
      0,
    );
    if (maxDepth === 0) {
      continue;
    }

    let chosen: Map<string, string> | null = null;
    for (let depth = 1; depth <= maxDepth; depth += 1) {
      const candidate = new Map<string, string>();
      const seen = new Set<string>();
      let unique = true;
      for (const item of parentsByProject) {
        const suffix = item.parents.slice(-depth).join("/");
        if (!suffix) {
          unique = false;
          continue;
        }
        if (seen.has(suffix)) {
          unique = false;
        }
        seen.add(suffix);
        candidate.set(item.projectId, suffix);
      }
      chosen = candidate;
      if (unique) {
        break;
      }
    }

    if (chosen) {
      for (const [projectId, suffix] of chosen.entries()) {
        labels[projectId] = suffix;
      }
    }
  }

  return labels;
}

/**
 * Groups threads by project id for callers that need the raw map, keeping the
 * order each thread arrived in. The rendered sidebar classification goes
 * through `buildProjectGroups`, which adds archive and No Project ordering on
 * top of the same project key.
 */
export function groupThreadsByProject(
  threads: Thread[],
): Record<string, Thread[]> {
  const grouped: Record<string, Thread[]> = {};
  for (const thread of threads) {
    const rows = grouped[thread.project_id] ?? [];
    rows.push(thread);
    grouped[thread.project_id] = rows;
  }
  return grouped;
}

function projectName(
  projectId: string,
  explicitName?: string,
  t?: Translate,
): string {
  const noProject = t ? t("No Project") : "No Project";
  return explicitName ?? (projectId === NO_PROJECT_ID ? noProject : projectId);
}

function projectGroup(
  projectId: string,
  name: string,
  rows: Thread[],
  doneThreadTimes?: Readonly<Record<string, number>>,
  backgroundRunningThreadIds?: ReadonlySet<string>,
): ProjectGroup {
  return {
    projectId,
    name,
    threads: orderProjectThreads(
      rows,
      doneThreadTimes,
      backgroundRunningThreadIds,
    ),
    count: rows.length,
    statusDot: highestPriorityDot(rows),
  };
}

/**
 * Groups visible projects in display order, omitting projects with no
 * unarchived conversations. Archived rows leave their project for one global
 * archived list, pinned rows leave their project for one top-most pinned list
 * (but still keep their project visible), in-flight, idle background- or
 * Agent Team Worker-running and restart-interrupted rows stay under their own
 * project, and No Project sorts last. Unstarted draft rows stay out of the
 * listed sections so a fresh empty conversation appears only while composing.
 * Each project keeps its active threads newest-creation first and its completed
 * threads newest-completion first.
 */
export function buildProjectGroups(
  projects: Project[],
  threads: Thread[],
  t?: Translate,
  doneThreadTimes?: Readonly<Record<string, number>>,
  backgroundRunningThreadIds?: ReadonlySet<string>,
  turnsByThread?: Readonly<Record<string, readonly Turn[]>>,
): ProjectGroups {
  const byProject = new Map<string, Thread[]>();
  const unarchivedProjectIds = new Set<string>();
  const pinned: Thread[] = [];
  const archived: Thread[] = [];

  for (const thread of threads) {
    if (thread.archived_at !== null && thread.archived_at !== undefined) {
      archived.push(thread);
      continue;
    }
    if (isUnstartedThread(thread, turnsByThread?.[thread.thread_id])) {
      continue;
    }
    unarchivedProjectIds.add(thread.project_id);
    if (thread.pinned_at !== null && thread.pinned_at !== undefined) {
      pinned.push(thread);
      continue;
    }
    const rows = byProject.get(thread.project_id) ?? [];
    rows.push(thread);
    byProject.set(thread.project_id, rows);
  }

  const groups: ProjectGroup[] = [];
  for (const project of projects) {
    if (project.project_id === NO_PROJECT_ID) {
      continue;
    }
    if (!unarchivedProjectIds.has(project.project_id)) {
      continue;
    }
    groups.push(
      projectGroup(
        project.project_id,
        projectName(project.project_id, project.name || undefined, t),
        byProject.get(project.project_id) ?? [],
        doneThreadTimes,
        backgroundRunningThreadIds,
      ),
    );
  }

  const scratchRows = byProject.get(NO_PROJECT_ID);
  if (scratchRows !== undefined && scratchRows.length > 0) {
    groups.push(
      projectGroup(
        NO_PROJECT_ID,
        projectName(NO_PROJECT_ID, undefined, t),
        scratchRows,
        doneThreadTimes,
        backgroundRunningThreadIds,
      ),
    );
  }

  return {
    groups,
    pinned: orderPinnedThreads(pinned),
    archived: newestFirst(archived),
  };
}
