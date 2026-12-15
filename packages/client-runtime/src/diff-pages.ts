import type {
  DiffFilePatch,
  DiffFileSummary,
  PaginatedDiffResponse,
} from "@braid/protocol-ts";
import type { DiffQueryParams } from "./http-client";

/** Reads one diff response for a project; the params narrow or continue it. */
export type DiffPageReader = (
  projectId: string,
  params?: DiffQueryParams,
) => Promise<PaginatedDiffResponse>;

/** How a page walk asks for, bounds and abandons its requests. */
export type DiffPageWalkOptions = {
  /** Files per request; omitted reads every remaining file in one response. */
  limit?: number;
  /** Set `false` to skip per-file patches, as the session card does. */
  include_patches?: boolean;
  /** Hard bound on requests, so a host that always claims more cannot loop. */
  maxPages?: number;
  /** Abandons the walk between requests when the caller cancels. */
  signal?: AbortSignal;
};

/** Every file and patch of a diff, merged across the pages that carried them. */
export type CollectedDiffPages = {
  files: DiffFileSummary[];
  patches: DiffFilePatch[];
  totalFiles: number | null;
  totalAdditions: number | null;
  totalDeletions: number | null;
  /** Requests that produced the merge. */
  pages: number;
  /** Whether the page bound ended the walk while the host still had more. */
  truncated: boolean;
};

/** Requests a whole diff may take when the caller names no bound. */
export const DEFAULT_MAX_DIFF_PAGES = 100;

/**
 * Walks a diff one response at a time.
 *
 * A host that answers the whole diff in one response yields once; an older or
 * explicitly paged host yields every page in order, and the caller decides when
 * to stop. The walk never re-requests a cursor and stops at `maxPages`, so a
 * host that keeps claiming `has_more` cannot spin.
 */
export async function* iterateDiffPages(
  getDiff: DiffPageReader,
  projectId: string,
  params: DiffQueryParams = {},
  options: DiffPageWalkOptions = {},
): AsyncGenerator<PaginatedDiffResponse, void, void> {
  const maxPages = Math.max(1, options.maxPages ?? DEFAULT_MAX_DIFF_PAGES);
  let cursor = params.cursor;
  for (let page = 0; page < maxPages; page += 1) {
    if (options.signal?.aborted) {
      return;
    }
    const request: DiffQueryParams = { ...params };
    delete request.cursor;
    if (options.limit !== undefined) {
      request.limit = options.limit;
    }
    if (options.include_patches !== undefined) {
      request.include_patches = options.include_patches;
    }
    if (cursor !== undefined) {
      request.cursor = cursor;
    }
    const response = await getDiff(projectId, request);
    yield response;
    const next = response.next_cursor ?? null;
    if (!response.has_more || !next) {
      return;
    }
    cursor = next;
  }
}

/**
 * Reads every page a diff needs and merges the result.
 *
 * Files and patches are deduplicated by path in arrival order, so a paged host
 * that repeats a path across pages cannot duplicate a section in the review
 * list. Whole-diff totals come from the first response that reports them.
 */
export async function collectAllDiffPages(
  getDiff: DiffPageReader,
  projectId: string,
  params: DiffQueryParams = {},
  options: DiffPageWalkOptions = {},
): Promise<CollectedDiffPages> {
  const files: DiffFileSummary[] = [];
  const patches: DiffFilePatch[] = [];
  const seenFiles = new Set<string>();
  const seenPatches = new Set<string>();
  let totalFiles: number | null = null;
  let totalAdditions: number | null = null;
  let totalDeletions: number | null = null;
  let pages = 0;
  let truncated = false;
  for await (const page of iterateDiffPages(
    getDiff,
    projectId,
    params,
    options,
  )) {
    pages += 1;
    if (totalFiles === null && typeof page.total_files === "number") {
      totalFiles = page.total_files;
    }
    if (totalAdditions === null && typeof page.total_additions === "number") {
      totalAdditions = page.total_additions;
    }
    if (totalDeletions === null && typeof page.total_deletions === "number") {
      totalDeletions = page.total_deletions;
    }
    for (const file of page.files) {
      if (seenFiles.has(file.path)) {
        continue;
      }
      seenFiles.add(file.path);
      files.push(file);
    }
    for (const patch of page.patches) {
      if (seenPatches.has(patch.path)) {
        continue;
      }
      seenPatches.add(patch.path);
      patches.push(patch);
    }
    truncated = page.has_more;
  }
  return {
    files,
    patches,
    totalFiles,
    totalAdditions,
    totalDeletions,
    pages,
    truncated,
  };
}
