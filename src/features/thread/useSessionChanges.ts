import {
  type BraidStoreApi,
  type DiffQueryParams,
  diffKeys,
  iterateDiffPages,
} from "@braid/client-runtime";
import type { PaginatedDiffResponse, Workspace } from "@braid/protocol-ts";
import {
  QueryClient,
  QueryClientContext,
  useQuery,
} from "@tanstack/react-query";
import {
  useCallback,
  useContext,
  useEffect,
  useRef,
  useSyncExternalStore,
} from "react";

/** Host client pieces the session card reads its live diff totals from. */
export type SessionChangesSource = {
  /** Host whose checkout diff is read; it also scopes the query key. */
  hostId?: string;
  /** Store whose per-workspace file-change counter refreshes the totals. */
  store?: BraidStoreApi;
  /** Paginated diff reader of the same host client. */
  getDiff?: (
    projectId: string,
    params?: DiffQueryParams,
  ) => Promise<PaginatedDiffResponse>;
};

/** Uncommitted line totals of one checkout, as the session card shows them. */
export type SessionChangeTotals = {
  files: number;
  additions: number;
  deletions: number;
};

/** Read state of the checkout's live diff totals. */
export type SessionChangesStatus = "loading" | "error" | "ready";

/** Live diff totals of the session card and how the latest read went. */
export type SessionChangesResult = {
  status: SessionChangesStatus;
  totals: SessionChangeTotals | null;
  retry: () => void;
};

/** Files requested per diff page. */
const PAGE_LIMIT = 100;
/** Bound on followed pages so a misbehaving host cannot loop forever. */
const MAX_PAGES = 20;
/** Delay that folds a burst of file-change events into one diff read.
 *
 * Longer than the host watcher's 300 ms debounce window, so sustained writes
 * collapse into one trailing read instead of draining the diff rate limit. */
const REFRESH_DELAY_MS = 500;

function noopSubscribe() {
  return () => {};
}

/**
 * A standalone card rendered without `AppProviders` has no shared client. This
 * keeps the hook legal there instead of throwing; the gate keeps it unqueried.
 */
export const sessionStandaloneClient = new QueryClient();

/**
 * Refetch `refetch` shortly after the host reports a file change in one
 * workspace; a short delay coalesces a burst into one request.
 */
export function useWorkspaceChangeRefetch(
  source: { hostId?: string; store?: BraidStoreApi } | undefined,
  workspaceId: string,
  active: boolean,
  refetch: () => void,
): void {
  const hostId = source?.hostId ?? "";
  const store = source?.store;
  const fileChangeVersion = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () =>
      store
        ? (store.getState().hosts[hostId]?.fileChangesVersionByWorkspace[
            workspaceId
          ] ?? 0)
        : 0,
    () => 0,
  );

  // The store bumps one counter per workspace on every file-change event; a
  // short delay coalesces a burst into one read. The counter is scoped to the
  // workspace so switching checkouts cannot compare two unrelated counts.
  const lastVersion = useRef({ workspaceId, version: fileChangeVersion });
  useEffect(() => {
    const previous = lastVersion.current;
    if (previous.workspaceId !== workspaceId) {
      lastVersion.current = { workspaceId, version: fileChangeVersion };
      return;
    }
    if (previous.version === fileChangeVersion) {
      return;
    }
    lastVersion.current = { workspaceId, version: fileChangeVersion };
    if (!active) {
      return;
    }
    const timer = setTimeout(() => {
      // A clean/reopen transition can arrive during the debounce window; read
      // the latest store row so an active-only query does not refetch after
      // the workspace has become inactive and answer 409 InvalidState.
      const host = store?.getState().hosts[hostId];
      const latest = host
        ? Object.values(host.workspacesByProject)
            .flat()
            .find((item) => item.workspace_id === workspaceId)
        : undefined;
      if (latest && latest.status !== "active") {
        return;
      }
      refetch();
    }, REFRESH_DELAY_MS);
    return () => clearTimeout(timer);
  }, [active, fileChangeVersion, refetch, workspaceId]);
}

/**
 * Read-only uncommitted totals of the conversation's checkout. The live diff
 * compares the worktree with `HEAD`, untracked files included, so a parent and
 * its subagents both count with no per-agent attribution. The card only needs
 * the whole-diff totals, so every read asks for no patches: the host then skips
 * one Git invocation per page file and the response stays a few kilobytes. One
 * diff page carries the host-reported whole-diff totals, so the card reads a
 * single page; only when an older host omits them does it fall back to
 * following pages. It stays disabled unless the workspace is an active Git
 * checkout with a diff reader, and refreshes on the host's file-change signal
 * so a burst of writes costs one request. A failed read keeps any prior totals
 * and surfaces `error` only when no totals were ever read; an inactive
 * workspace reports `ready` with no totals so the card shows zero.
 */
export function useSessionChanges({
  source,
  workspace,
  enabled = true,
}: {
  source?: SessionChangesSource;
  workspace?: Workspace | null;
  enabled?: boolean;
}): SessionChangesResult {
  const hostId = source?.hostId ?? "";
  const getDiff = source?.getDiff;
  const projectId = workspace?.project_id ?? "";
  const workspaceId = workspace?.workspace_id ?? "";

  const active =
    enabled &&
    workspace?.status === "active" &&
    (workspace.kind === "worktree" || workspace.kind === "main") &&
    Boolean(getDiff) &&
    Boolean(workspace.project_id) &&
    Boolean(workspace.workspace_id);

  const queryClient = useContext(QueryClientContext) ?? sessionStandaloneClient;
  const totalsQuery = useQuery(
    {
      queryKey: diffKeys.list(hostId, projectId, workspaceId, {
        limit: PAGE_LIMIT,
      }).queryKey,
      queryFn: async (): Promise<SessionChangeTotals> => {
        if (!getDiff) {
          throw new Error("This host does not expose diffs.");
        }
        let files = 0;
        let additions = 0;
        let deletions = 0;
        let first = true;
        const pages = iterateDiffPages(
          getDiff,
          projectId,
          { workspace_id: workspaceId },
          {
            limit: PAGE_LIMIT,
            include_patches: false,
            maxPages: MAX_PAGES,
          },
        );
        for await (const page of pages) {
          // The host totals the whole diff on every page, so one page suffices
          // even past the page-following bound. An older host omits them, so
          // only that host spends the remaining page budget.
          if (first) {
            first = false;
            if (typeof page.total_files === "number") {
              return {
                files: page.total_files,
                additions: page.total_additions ?? 0,
                deletions: page.total_deletions ?? 0,
              };
            }
          }
          files += page.files.length;
          for (const file of page.files) {
            additions += file.additions;
            deletions += file.deletions;
          }
        }
        return { files, additions, deletions };
      },
      enabled: active,
    },
    queryClient,
  );

  // A file-change event for this checkout refreshes the totals; the helper
  // folds a burst into one diff read.
  const retry = useCallback(() => {
    void totalsQuery.refetch();
  }, [totalsQuery.refetch]);
  useWorkspaceChangeRefetch(source, workspaceId, active, retry);

  // A disabled query keeps its last successful page in the cache, so the gate
  // also has to drop the display: a checkout cleaned after its totals loaded
  // must not keep stale uncommitted totals.
  if (!active) {
    return { status: "ready", totals: null, retry };
  }
  // React Query keeps the last successful page when a background refetch fails,
  // so existing totals stay ready instead of flashing an error or zero. A
  // retry after an initial error shows the loading row until it settles.
  const totals = totalsQuery.data ?? null;
  const status: SessionChangesStatus =
    totals !== null
      ? "ready"
      : totalsQuery.isError && !totalsQuery.isFetching
        ? "error"
        : "loading";
  return { status, totals, retry };
}
