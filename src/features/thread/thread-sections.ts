import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread, Turn } from "@braid/protocol-ts";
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
  /** Every non-archived, non-pinned, non-working thread of the project, newest first. */
  threads: Thread[];
  /** Number of listed rows, matching `threads.length`. */
  count: number;
  statusDot: StatusDot;
};

/** Project groups plus the global pinned, working and archived lists. */
export type ProjectGroups = {
  groups: ProjectGroup[];
  /**
   * Pinned conversations that left their project group for the one global
   * Pinned section, newest pin first.
   */
  pinned: Thread[];
  /**
   * Conversations that left their project group for the Working section, newest
   * creation first: in-flight runs and restart-interrupted runs.
   */
  working: Thread[];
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

/**
 * Whether the host restarted under this thread's run. Startup reconciliation is
 * the only writer of a thread-level `interrupted` status, so such a row is a
 * conversation whose work the host abandoned, never one the user cancelled.
 */
export function isRestartInterrupted(status: Thread["status"]): boolean {
  return status === "interrupted";
}

/**
 * Whether one thread keeps its card in the Working section. A run still in
 * flight belongs there by definition, and a restart-interrupted run stays beside
 * it so the work that was underway before a restart is still in the list the
 * reader was watching instead of silently dropping into its project group.
 */
export function isWorkingSectionStatus(status: Thread["status"]): boolean {
  return isRunInFlight(status) || isRestartInterrupted(status);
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
 * stacking another empty conversation beside it. Known turns always win over
 * the title, and a row that left idle (error, interruption or another attention
 * state) is never treated as untouched.
 */
export function isUnstartedThread(
  thread: Thread,
  turns?: readonly Turn[],
): boolean {
  if (turns !== undefined && turns.length > 0) {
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
 * Newest creation first, independent of activity.
 *
 * Thread identifiers are UUIDv7 (a recorded runtime invariant), so descending
 * identifier order is creation order. Unlike `updated_at`, which advances with
 * every committed run event, that order never changes when a row is refreshed,
 * so the Working section keeps its arrangement while runs keep producing
 * activity.
 */
export function newestCreatedFirst(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => {
    if (left.thread_id === right.thread_id) {
      return 0;
    }
    return left.thread_id < right.thread_id ? 1 : -1;
  });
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
): ProjectGroup {
  return {
    projectId,
    name,
    threads: newestFirst(rows),
    count: rows.length,
    statusDot: highestPriorityDot(rows),
  };
}

/**
 * Groups every visible project in display order, including projects with no
 * listed conversations. Archived rows leave their project for one global
 * archived list, pinned rows leave their project for one top-most pinned list,
 * an in-flight row and a restart-interrupted row leave their project for one
 * global working list, and No Project sorts last.
 */
export function buildProjectGroups(
  projects: Project[],
  threads: Thread[],
  t?: Translate,
): ProjectGroups {
  const byProject = new Map<string, Thread[]>();
  const pinned: Thread[] = [];
  const working: Thread[] = [];
  const archived: Thread[] = [];

  for (const thread of threads) {
    if (thread.archived_at !== null && thread.archived_at !== undefined) {
      archived.push(thread);
      continue;
    }
    if (thread.pinned_at !== null && thread.pinned_at !== undefined) {
      pinned.push(thread);
      continue;
    }
    if (isWorkingSectionStatus(thread.status)) {
      working.push(thread);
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
    groups.push(
      projectGroup(
        project.project_id,
        projectName(project.project_id, project.name || undefined, t),
        byProject.get(project.project_id) ?? [],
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
      ),
    );
  }

  return {
    groups,
    pinned: orderPinnedThreads(pinned),
    working: newestCreatedFirst(working),
    archived: newestFirst(archived),
  };
}
