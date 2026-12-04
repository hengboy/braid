import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread, ThreadStatus } from "@braid/protocol-ts";

/** Sidebar arrangement: one merged inbox or project folders. */
export type InboxViewMode = "inbox" | "folders";

/** Every group a thread can be assigned to, in precedence order. */
export type ThreadSectionId =
  | "pinned"
  | "active"
  | "working"
  | "snoozed"
  | "archived";

/** Highest-signal status color shared by rows and folder headers. */
export type StatusDot = "danger" | "warning" | "accent" | "none";

/** Initial Archived rows before Show more is activated. */
export const ARCHIVED_INITIAL_COUNT = 10;

/** Additional Archived rows revealed by each Show more activation. */
export const ARCHIVED_PAGE_SIZE = 25;

const WORKING_STATUSES: ReadonlySet<ThreadStatus> = new Set<ThreadStatus>([
  "preparing",
  "working",
  "waiting_approval",
  "auth_required",
]);

const SECTION_TITLES: Record<ThreadSectionId, string> = {
  pinned: "Pinned",
  active: "Active",
  working: "Working",
  snoozed: "Snoozed",
  archived: "Archived",
};

export type ClassificationOptions = {
  mode: InboxViewMode;
  workingShelf: boolean;
  nowMs: number;
};

export type InboxSection = {
  id: ThreadSectionId;
  title: string;
  threads: Thread[];
};

export type InboxFolder = {
  projectId: string;
  name: string;
  /** Every non-archived, non-snoozed thread of the project, newest first. */
  threads: Thread[];
  /** Number of listed rows, matching `threads.length`. */
  count: number;
  statusDot: StatusDot;
};

export type BuildInboxOptions = ClassificationOptions & {
  /** Display names keyed by project id; their key order leads the folder order. */
  projectNames?: Record<string, string>;
};

export type InboxSections = {
  bySection: Record<ThreadSectionId, Thread[]>;
  sections: InboxSection[];
  folders: InboxFolder[];
};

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

/**
 * Assigns one thread to exactly one section. Archived wins over a snooze and a
 * pin, a snooze wins over a pin, a pin wins over a Working-shelf slot, and
 * Working exists only in the inbox with the shelf enabled.
 */
export function classifyThread(
  thread: Thread,
  options: ClassificationOptions,
): ThreadSectionId {
  if (thread.archived_at !== null && thread.archived_at !== undefined) {
    return "archived";
  }
  if (isSnoozed(thread, options.nowMs)) {
    return "snoozed";
  }
  if (thread.pinned_at !== null && thread.pinned_at !== undefined) {
    return "pinned";
  }
  if (
    options.mode === "inbox" &&
    options.workingShelf &&
    WORKING_STATUSES.has(thread.status)
  ) {
    return "working";
  }
  return "active";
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

function newestFirst(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => right.updated_at - left.updated_at);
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
 * Builds every section assignment plus the folder groups for the given
 * arrangement. A thread appears in exactly one section; folder mode lists every
 * non-archived, non-snoozed thread of a project in that project's folder,
 * leaving snoozed and archived as their own sections.
 */
export function buildInboxSections(
  threads: Thread[],
  options: BuildInboxOptions,
): InboxSections {
  const bySection: Record<ThreadSectionId, Thread[]> = {
    pinned: [],
    active: [],
    working: [],
    snoozed: [],
    archived: [],
  };
  for (const thread of threads) {
    bySection[classifyThread(thread, options)].push(thread);
  }

  const sectionIds: ThreadSectionId[] =
    options.mode === "inbox"
      ? ["pinned", "active", "working", "snoozed", "archived"]
      : ["snoozed", "archived"];
  const sections: InboxSection[] = sectionIds.map((id) => ({
    id,
    title: SECTION_TITLES[id],
    threads: bySection[id],
  }));

  const byProject = new Map<string, Thread[]>();
  for (const thread of threads) {
    if (thread.archived_at !== null && thread.archived_at !== undefined) {
      continue;
    }
    if (isSnoozed(thread, options.nowMs)) {
      continue;
    }
    const rows = byProject.get(thread.project_id) ?? [];
    rows.push(thread);
    byProject.set(thread.project_id, rows);
  }

  const orderedProjectIds: string[] = [];
  for (const projectId of Object.keys(options.projectNames ?? {})) {
    if (byProject.has(projectId)) {
      orderedProjectIds.push(projectId);
    }
  }
  for (const thread of threads) {
    const projectId = thread.project_id;
    if (
      projectId !== NO_PROJECT_ID &&
      byProject.has(projectId) &&
      !orderedProjectIds.includes(projectId)
    ) {
      orderedProjectIds.push(projectId);
    }
  }
  if (byProject.has(NO_PROJECT_ID)) {
    orderedProjectIds.push(NO_PROJECT_ID);
  }

  const folders: InboxFolder[] = orderedProjectIds.map((projectId) =>
    projectGroup(
      projectId,
      projectName(projectId, options.projectNames?.[projectId]),
      byProject.get(projectId) ?? [],
    ),
  );

  return { bySection, sections, folders };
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
