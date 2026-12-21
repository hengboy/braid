import type { AgentSessionProjectCandidate } from "@braid/protocol-ts";

/** A project active within this window is preselected when it has enough threads. */
export const HISTORY_ACTIVE_WINDOW_MS = 30 * 24 * 60 * 60 * 1000;

/** Server-side cap on project paths one import request may carry. */
export const MAX_HISTORY_IMPORT_PROJECTS = 100;

/** Minimum thread count for the recent-activity default selection. */
export const HISTORY_DEFAULT_MIN_THREADS = 3;

/**
 * Default history import selection: recent, sufficiently large projects that
 * have not been imported yet; otherwise every not-yet-imported candidate;
 * otherwise every candidate the scan returned.
 */
export function defaultHistorySelection(
  candidates: readonly AgentSessionProjectCandidate[],
  nowMs: number = Date.now(),
): string[] {
  const recent = candidates.filter(
    (candidate) =>
      !candidate.already_imported &&
      candidate.thread_count >= HISTORY_DEFAULT_MIN_THREADS &&
      typeof candidate.last_active_at === "number" &&
      Number.isFinite(candidate.last_active_at) &&
      nowMs - candidate.last_active_at <= HISTORY_ACTIVE_WINDOW_MS,
  );
  if (recent.length > 0) {
    return recent
      .slice(0, MAX_HISTORY_IMPORT_PROJECTS)
      .map((candidate) => candidate.path);
  }
  const fresh = candidates.filter((candidate) => !candidate.already_imported);
  if (fresh.length > 0) {
    return fresh
      .slice(0, MAX_HISTORY_IMPORT_PROJECTS)
      .map((candidate) => candidate.path);
  }
  return candidates
    .slice(0, MAX_HISTORY_IMPORT_PROJECTS)
    .map((candidate) => candidate.path);
}

export type HistoryRepoGroup = {
  repo: string;
  candidates: AgentSessionProjectCandidate[];
};

/** Groups repository-backed candidates by repo label in first-seen order. */
export function groupHistoryByRepo(
  candidates: readonly AgentSessionProjectCandidate[],
): HistoryRepoGroup[] {
  const groups = new Map<string, AgentSessionProjectCandidate[]>();
  for (const candidate of candidates) {
    const repo = candidate.repo?.trim();
    if (!repo) {
      continue;
    }
    const group = groups.get(repo);
    if (group) {
      group.push(candidate);
    } else {
      groups.set(repo, [candidate]);
    }
  }
  return [...groups.entries()].map(([repo, entries]) => ({
    repo,
    candidates: entries,
  }));
}

export function isOtherFolderCandidate(
  candidate: AgentSessionProjectCandidate,
): boolean {
  return !candidate.repo?.trim();
}

export function selectedThreadCount(
  candidates: readonly AgentSessionProjectCandidate[],
  selectedPaths: ReadonlySet<string>,
): number {
  let total = 0;
  for (const candidate of candidates) {
    if (selectedPaths.has(candidate.path)) {
      total += candidate.thread_count;
    }
  }
  return total;
}
