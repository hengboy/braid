import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread } from "@braid/protocol-ts";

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
  /** Every non-archived, non-snoozed thread of the project, newest first. */
  threads: Thread[];
  /** Number of listed rows, matching `threads.length`. */
  count: number;
  statusDot: StatusDot;
};

/** Project groups plus the global snoozed and archived lists. */
export type ProjectGroups = {
  groups: ProjectGroup[];
  snoozed: Thread[];
  archived: Thread[];
};

function isSnoozed(thread: Thread, nowMs: number): boolean {
  return (
    thread.snoozed_until !== null &&
    thread.snoozed_until !== undefined &&
    thread.snoozed_until > nowMs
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
 * Newest activity first. Every list of persisted rows orders through this one
 * comparator so a group, a snoozed list and an archived projection agree.
 */
export function newestFirst(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => right.updated_at - left.updated_at);
}

/**
 * Groups threads by project id for callers that need the raw map, keeping the
 * order each thread arrived in. The rendered sidebar classification goes
 * through `buildProjectGroups`, which adds archive, snooze and No Project
 * ordering on top of the same project key.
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

function projectName(projectId: string, explicitName?: string): string {
  return (
    explicitName ?? (projectId === NO_PROJECT_ID ? "No Project" : projectId)
  );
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
 * listed conversations. Archived rows win over a snooze; snoozed rows leave
 * their project and join one global list, and No Project sorts last.
 */
export function buildProjectGroups(
  projects: Project[],
  threads: Thread[],
  options: { nowMs: number },
): ProjectGroups {
  const byProject = new Map<string, Thread[]>();
  const snoozed: Thread[] = [];
  const archived: Thread[] = [];

  for (const thread of threads) {
    if (thread.archived_at !== null && thread.archived_at !== undefined) {
      archived.push(thread);
      continue;
    }
    if (isSnoozed(thread, options.nowMs)) {
      snoozed.push(thread);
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
        projectName(project.project_id, project.name || undefined),
        byProject.get(project.project_id) ?? [],
      ),
    );
  }

  const scratchRows = byProject.get(NO_PROJECT_ID);
  if (scratchRows !== undefined && scratchRows.length > 0) {
    groups.push(
      projectGroup(NO_PROJECT_ID, projectName(NO_PROJECT_ID), scratchRows),
    );
  }

  return {
    groups,
    snoozed: newestFirst(snoozed),
    archived: newestFirst(archived),
  };
}
