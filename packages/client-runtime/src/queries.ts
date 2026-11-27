import type {
  AttachmentInfo,
  CheckpointRecord,
  PaginatedDiffResponse,
  Project,
  QuickActionsResponse,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import type { QueryKey } from "@tanstack/react-query";
import type { DiffQueryParams, HttpClient } from "./http-client";
import type { HostId } from "./store";

/**
 * A query key that TanStack Query accepts while keeping the `[hostId, domain,
 * ...]` namespace contract.
 */
export type BraidQueryKey = readonly [HostId, string, ...unknown[]] & QueryKey;

/** A ready-to-use `useQuery` descriptor for one host-scoped REST resource. */
export type QueryDescriptor<TData> = {
  queryKey: BraidQueryKey;
  queryFn: () => Promise<TData>;
};

function descriptor<TData>(
  queryKey: BraidQueryKey,
  queryFn: () => Promise<TData>,
): QueryDescriptor<TData> {
  return { queryKey, queryFn };
}

function requireClient(client: HttpClient | undefined): HttpClient {
  if (!client) {
    throw new Error("host-scoped queries require an HttpClient");
  }
  return client;
}

/** Appends optional scope segments so a narrower key never collides. */
function scoped(
  key: BraidQueryKey,
  scope: Array<string | undefined>,
): BraidQueryKey {
  const segments = scope.filter(
    (segment): segment is string => segment !== undefined,
  );
  return [key[0], key[1], ...key.slice(2), ...segments] as BraidQueryKey;
}

/** Prefix key of one host's list queries, narrowed by any supplied scope. */
function listPrefix(
  hostId: HostId,
  domain: string,
  ...scope: Array<string | undefined>
): BraidQueryKey {
  const segments = scope.filter(
    (segment): segment is string => segment !== undefined,
  );
  const base: BraidQueryKey = [hostId, domain];
  return segments.length === 0 ? base : scoped(base, ["list", ...segments]);
}

/** Project list queries for one host. */
export const projectKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "project"],
  list: (hostId: HostId, client?: HttpClient): QueryDescriptor<Project[]> =>
    descriptor([hostId, "project", "list"], async () =>
      requireClient(client).listProjects(),
    ),
};

/** Thread list queries for one project on one host. */
export const threadKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "thread"],
  list: (
    hostId: HostId,
    projectId: string,
    client?: HttpClient,
  ): QueryDescriptor<Thread[]> =>
    descriptor([hostId, "thread", "list", projectId], async () =>
      requireClient(client).listThreads(projectId),
    ),
};

/** Turn list queries for one thread on one host. */
export const turnKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "turn"],
  list: (
    hostId: HostId,
    threadId: string,
    client?: HttpClient,
  ): QueryDescriptor<Turn[]> =>
    descriptor([hostId, "turn", "list", threadId], async () =>
      requireClient(client).listTurns(threadId),
    ),
};

/**
 * Workspace queries of one host. Keys are scope prefixes so a project or a
 * single workspace can be invalidated without touching its siblings.
 */
export const workspaceKeys = {
  all: (
    hostId: HostId,
    projectId?: string,
    workspaceId?: string,
  ): BraidQueryKey => listPrefix(hostId, "workspace", projectId, workspaceId),
  byProject: (
    hostId: HostId,
    projectId: string,
    client?: HttpClient,
  ): QueryDescriptor<Workspace[]> =>
    descriptor([hostId, "workspace", "list", projectId], async () =>
      requireClient(client).listWorkspaces(projectId),
    ),
};

/**
 * Parameters that narrow one paginated diff page, appended after the workspace
 * scope in a stable order. Each segment is tagged with its field so two fields
 * holding the same text still produce distinct keys, and an absent parameter
 * contributes no segment.
 */
function diffParamSegments(params: DiffQueryParams): string[] {
  const segments: string[] = [];
  if (params.checkpoint_id !== undefined) {
    segments.push(`checkpoint:${params.checkpoint_id}`);
  }
  if (params.base_ref !== undefined) {
    segments.push(`base:${params.base_ref}`);
  }
  if (params.file_path !== undefined) {
    segments.push(`file:${params.file_path}`);
  }
  if (params.limit !== undefined) {
    segments.push(`limit:${params.limit}`);
  }
  if (params.cursor !== undefined) {
    segments.push(`cursor:${params.cursor}`);
  }
  return segments;
}

/** Paginated diff queries keyed by `(hostId, projectId, workspaceId)`. */
export const diffKeys = {
  all: (
    hostId: HostId,
    projectId?: string,
    workspaceId?: string,
  ): BraidQueryKey => listPrefix(hostId, "diff", projectId, workspaceId),
  list: (
    hostId: HostId,
    projectId: string,
    workspaceId?: string,
    params: DiffQueryParams = {},
    client?: HttpClient,
  ): QueryDescriptor<PaginatedDiffResponse> =>
    descriptor(
      scoped(
        [hostId, "diff", "list", projectId],
        [workspaceId, ...diffParamSegments(params)],
      ),
      async () =>
        requireClient(client).getDiff(projectId, {
          ...params,
          workspace_id: workspaceId ?? params.workspace_id,
        }),
    ),
};

/** Checkpoint list queries of one thread. */
export const checkpointKeys = {
  all: (hostId: HostId, threadId?: string): BraidQueryKey =>
    listPrefix(hostId, "checkpoint", threadId),
  list: (
    hostId: HostId,
    threadId: string,
    client?: HttpClient,
  ): QueryDescriptor<CheckpointRecord[]> =>
    descriptor([hostId, "checkpoint", "list", threadId], async () =>
      requireClient(client).listCheckpoints(threadId),
    ),
};

/** Quick Actions of `(hostId, projectId, workspaceId)`. */
export const quickActionKeys = {
  all: (
    hostId: HostId,
    projectId?: string,
    workspaceId?: string,
  ): BraidQueryKey => listPrefix(hostId, "quick", projectId, workspaceId),
  list: (
    hostId: HostId,
    projectId: string,
    workspaceId?: string,
    client?: HttpClient,
  ): QueryDescriptor<QuickActionsResponse> =>
    descriptor(
      scoped([hostId, "quick", "list", projectId], [workspaceId]),
      async () =>
        requireClient(client).listQuickActions(projectId, workspaceId),
    ),
};

/** Attachment list queries of one thread. */
export const attachmentKeys = {
  all: (hostId: HostId, threadId?: string): BraidQueryKey =>
    listPrefix(hostId, "attachment", threadId),
  list: (
    hostId: HostId,
    threadId: string,
    client?: HttpClient,
  ): QueryDescriptor<AttachmentInfo[]> =>
    descriptor([hostId, "attachment", "list", threadId], async () =>
      requireClient(client).listAttachments(threadId),
    ),
};
