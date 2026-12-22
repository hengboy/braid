import { HttpError } from "@braid/client-runtime";
import type {
  Project,
  Thread,
  ThreadSearchResponse,
  ThreadSearchResult,
} from "@braid/protocol-ts";
import { useCallback, useEffect, useRef, useState } from "react";

/** How the visible search surface currently resolves. */
export type ThreadSearchMode =
  | "idle"
  | "searching"
  | "results"
  | "fallback"
  | "error";

/** One search row tagged with the host source that produced it. */
export type HostThreadSearchResult = ThreadSearchResult & {
  hostId?: string;
  hostLabel?: string;
};

/** One host the dialog searches in parallel with its loaded rows and projects. */
export type ThreadSearchHostSource = {
  hostId: string;
  hostLabel: string;
  http: ThreadSearchHttp;
  loadedThreads: Thread[];
  projects: Project[];
  projectIds?: string[];
};

export type ThreadSearchHttp = {
  searchThreads?: (
    query: string,
    projectIds?: string[],
    limit?: number,
  ) => Promise<ThreadSearchResponse>;
};

export type UseThreadSearchOptions = {
  /** Active host HTTP surface; a missing search method falls back to loaded rows. */
  http: ThreadSearchHttp;
  /** Every thread row the client already holds, archived included. */
  loadedThreads: Thread[];
  /** Restricts the host query; an empty list searches every project. */
  projectIds?: string[];
  /** Maximum rows the list renders. */
  limit?: number;
  /** Delay that collapses rapid keystrokes into one host query. */
  debounceMs?: number;
  /** When supplied, searches every source in parallel and tags rows by host. */
  hostSources?: readonly ThreadSearchHostSource[];
};

const DEFAULT_LIMIT = 50;
const DEFAULT_DEBOUNCE_MS = 220;

function localMatches(
  threads: Thread[],
  query: string,
  projectIds: string[] | undefined,
): ThreadSearchResult[] {
  const needle = query.trim().toLocaleLowerCase();
  if (!needle) {
    return [];
  }
  return threads
    .filter(
      (thread) =>
        (!projectIds || projectIds.includes(thread.project_id)) &&
        thread.title.toLocaleLowerCase().includes(needle),
    )
    .sort((left, right) => right.updated_at - left.updated_at)
    .map((thread) => ({
      thread_id: thread.thread_id,
      project_id: thread.project_id,
      title: thread.title,
      match_kind: "title",
      archived_at: thread.archived_at ?? null,
      updated_at: thread.updated_at,
    }));
}

/** Tags one search row with the host source that produced it. */
function tagResult(
  source: ThreadSearchHostSource,
  row: ThreadSearchResult,
): HostThreadSearchResult {
  return { ...row, hostId: source.hostId, hostLabel: source.hostLabel };
}

/**
 * One debounced, race-safe host search. The trimmed query alone decides whether
 * a request exists, a bracketed sequence drops an older answer, and a host
 * without the search route filters the rows the client already loaded.
 */
export function useThreadSearch({
  http,
  loadedThreads,
  projectIds,
  limit = DEFAULT_LIMIT,
  debounceMs = DEFAULT_DEBOUNCE_MS,
  hostSources,
}: UseThreadSearchOptions) {
  const [query, setQuery] = useState("");
  const [mode, setMode] = useState<ThreadSearchMode>("idle");
  const [results, setResults] = useState<HostThreadSearchResult[]>([]);
  const [highlightedIndex, setHighlightedIndex] = useState(0);
  const requestRef = useRef(0);
  const httpRef = useRef(http);
  const threadsRef = useRef(loadedThreads);
  const projectRef = useRef(projectIds);
  const hostSourcesRef = useRef(hostSources);

  useEffect(() => {
    httpRef.current = http;
    threadsRef.current = loadedThreads;
    projectRef.current = projectIds;
    hostSourcesRef.current = hostSources;
  });

  const projectKey = projectIds?.join(",") ?? "";
  const hostKey = (hostSources ?? [])
    .map((source) => `${source.hostId}:${source.projectIds?.join(",") ?? ""}`)
    .join("|");
  // An empty source list still means multi-host mode with zero connected hosts;
  // only an omitted prop opts into the legacy active-host search.
  const multiHost = hostSources !== undefined;
  const trimmed = query.trim();

  useEffect(() => {
    const requestId = requestRef.current + 1;
    requestRef.current = requestId;
    if (!trimmed) {
      setMode("idle");
      setResults([]);
      setHighlightedIndex(0);
      return;
    }

    setMode("searching");
    setResults([]);
    setHighlightedIndex(0);

    const finish = (
      rows: HostThreadSearchResult[],
      nextMode: ThreadSearchMode,
    ) => {
      if (requestRef.current !== requestId) {
        return;
      }
      setResults(rows);
      setMode(nextMode);
      setHighlightedIndex(rows.length > 0 ? 0 : -1);
    };

    const timer = setTimeout(() => {
      if (multiHost) {
        const sources = hostSourcesRef.current ?? [];
        const localRowsFor = (source: ThreadSearchHostSource) =>
          localMatches(source.loadedThreads, trimmed, source.projectIds)
            .slice(0, limit)
            .map((row) => tagResult(source, row));
        const runSource = async (source: ThreadSearchHostSource) => {
          const searchHttp = source.http;
          if (!searchHttp.searchThreads) {
            return {
              rows: localRowsFor(source),
              outcome: "fallback" as const,
            };
          }
          try {
            const response = await searchHttp.searchThreads(
              trimmed,
              source.projectIds,
              limit,
            );
            const rows = Array.isArray(response?.results)
              ? response.results
              : [];
            return {
              rows: rows.slice(0, limit).map((row) => tagResult(source, row)),
              outcome: "results" as const,
            };
          } catch (error: unknown) {
            if (error instanceof HttpError && error.status === 404) {
              return {
                rows: localRowsFor(source),
                outcome: "fallback" as const,
              };
            }
            return {
              rows: [] as HostThreadSearchResult[],
              outcome: "error" as const,
            };
          }
        };
        void Promise.all(sources.map(runSource)).then((outcomes) => {
          if (requestRef.current !== requestId) {
            return;
          }
          const merged: HostThreadSearchResult[] = [];
          let anyRoute = false;
          let anyFallback = false;
          for (const outcome of outcomes) {
            if (outcome.outcome === "results") {
              anyRoute = true;
            } else if (outcome.outcome === "fallback") {
              anyFallback = true;
            }
            for (const row of outcome.rows) {
              if (merged.length >= limit) {
                break;
              }
              merged.push(row);
            }
          }
          const nextMode: ThreadSearchMode =
            outcomes.length === 0
              ? "fallback"
              : anyRoute
                ? "results"
                : anyFallback
                  ? "fallback"
                  : "error";
          finish(merged, nextMode);
        });
        return;
      }

      const settleLocally = () => {
        if (requestRef.current !== requestId) {
          return;
        }
        const rows = localMatches(
          threadsRef.current,
          trimmed,
          projectRef.current,
        ).slice(0, limit);
        finish(rows, "fallback");
      };

      const searchHttp = httpRef.current;
      if (!searchHttp.searchThreads) {
        settleLocally();
        return;
      }
      void searchHttp
        .searchThreads(trimmed, projectRef.current, limit)
        .then((response) => {
          if (requestRef.current !== requestId) {
            return;
          }
          const rows = Array.isArray(response?.results)
            ? response.results.slice(0, limit)
            : [];
          finish(rows, "results");
        })
        .catch((error: unknown) => {
          if (requestRef.current !== requestId) {
            return;
          }
          if (error instanceof HttpError && error.status === 404) {
            settleLocally();
            return;
          }
          // A rejected search leaves the regular list in charge rather than
          // rendering an earlier query's rows.
          finish([], "error");
        });
    }, debounceMs);

    return () => clearTimeout(timer);
  }, [debounceMs, hostKey, limit, multiHost, projectKey, trimmed]);

  const clear = useCallback(() => {
    setQuery("");
    setMode("idle");
    setResults([]);
    setHighlightedIndex(0);
  }, []);

  const moveHighlight = useCallback((delta: number) => {
    setHighlightedIndex((current) => {
      if (current < 0) {
        return 0;
      }
      return Math.max(
        0,
        Math.min(current + delta, resultsLengthRef.current - 1),
      );
    });
  }, []);
  // The callback above lives across renders, so it reads the current length.
  const resultsLengthRef = useRef(0);
  resultsLengthRef.current = results.length;

  const active = mode === "results" || mode === "fallback";

  return {
    query,
    setQuery,
    clear,
    mode,
    results,
    highlightedIndex,
    setHighlightedIndex,
    moveHighlight,
    active,
  };
}
