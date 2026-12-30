import type {
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AttachmentInfo,
  AuthTokenInfo,
  CheckpointRecord,
  FileSearchResponse,
  FsListResponse,
  PaginatedDiffResponse,
  PluginAuditResponse,
  PluginListResponse,
  PluginSettingsResponse,
  Project,
  ProjectBranchesResponse,
  ProjectDefaultsResponse,
  ProjectIssues,
  ProjectPullRequests,
  PullRequestRecord,
  QuickActionsResponse,
  RemoteHostSummary,
  Thread,
  ThreadArtifact,
  ThreadSearchResponse,
  Turn,
  UsageSummary,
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
  /** The hidden "No Project" scratch space, absent until the host registers it. */
  noProject: (
    hostId: HostId,
    client?: HttpClient,
  ): QueryDescriptor<Project | null> =>
    descriptor([hostId, "project", "no-project"], async () =>
      requireClient(client).getNoProject(),
    ),
  /**
   * The host's default projects directory. The key sits in its own
   * `project_defaults` domain so it never collides with a project list.
   */
  defaults: (
    hostId: HostId,
    client?: HttpClient,
  ): QueryDescriptor<ProjectDefaultsResponse> =>
    descriptor([hostId, "project_defaults"], async () =>
      requireClient(client).getProjectDefaults(),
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
  recent: (
    hostId: HostId,
    limit: number,
    client?: HttpClient,
  ): QueryDescriptor<Thread[]> =>
    descriptor([hostId, "thread", "recent", limit], async () =>
      requireClient(client).listRecentThreads(limit),
    ),
  archived: (hostId: HostId, client?: HttpClient): QueryDescriptor<Thread[]> =>
    descriptor([hostId, "thread", "archived"], async () =>
      requireClient(client).listArchivedThreads(),
    ),
  /** Bounded search keyed by the trimmed query, project scope and limit. */
  search: (
    hostId: HostId,
    query: string,
    projectIds?: string[],
    limit?: number,
    client?: HttpClient,
  ): QueryDescriptor<ThreadSearchResponse> =>
    descriptor(
      [hostId, "thread", "search", query, projectIds, limit],
      async () => requireClient(client).searchThreads(query, projectIds, limit),
    ),
};

/** Agent Team agent, playbook and worker queries for one host. */
export const agentTeamKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "agent_team"],
  agents: (
    hostId: HostId,
    client?: HttpClient,
  ): QueryDescriptor<AgentTeamAgentProfile[]> =>
    descriptor([hostId, "agent_team", "agents"], async () =>
      requireClient(client).listAgentTeamAgents(),
    ),
  playbooks: (
    hostId: HostId,
    client?: HttpClient,
  ): QueryDescriptor<AgentTeamPlaybookDefinition[]> =>
    descriptor([hostId, "agent_team", "playbooks"], async () =>
      requireClient(client).listAgentTeamPlaybooks(),
    ),
  workerDiff: (
    hostId: HostId,
    threadId: string,
    workerId: string,
    client?: HttpClient,
  ): QueryDescriptor<PaginatedDiffResponse> =>
    descriptor(
      [hostId, "agent_team", "worker-diff", threadId, workerId],
      async () =>
        requireClient(client).getAgentTeamWorkerDiff(threadId, workerId),
    ),
  /** Descriptor-only key for one worker's event slices, or a thread-wide prefix. */
  workerEvents: (
    hostId: HostId,
    threadId: string,
    workerId?: string,
  ): BraidQueryKey => [
    hostId,
    "agent_team",
    "worker-events",
    threadId,
    workerId ?? "*",
  ],
};

/** Persisted thread artifact queries of one thread. */
export const threadArtifactKeys = {
  all: (hostId: HostId, threadId?: string): BraidQueryKey =>
    listPrefix(hostId, "thread_artifact", threadId),
  list: (
    hostId: HostId,
    threadId: string,
    client?: HttpClient,
  ): QueryDescriptor<ThreadArtifact[]> =>
    descriptor([hostId, "thread_artifact", "list", threadId], async () =>
      requireClient(client).listThreadArtifacts(threadId),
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
  /** Sidebar-wide workspace read across a set of project ids. */
  sidebar: (hostId: HostId, projectIdsKey: string): BraidQueryKey => [
    hostId,
    "workspace",
    "sidebar",
    projectIdsKey,
  ],
};

/** Local branch list queries of one project on one host. */
export const projectBranchesKeys = {
  all: (hostId: HostId, projectId?: string): BraidQueryKey =>
    listPrefix(hostId, "project_branches", projectId),
  byProject: (
    hostId: HostId,
    projectId: string,
    client?: HttpClient,
  ): QueryDescriptor<ProjectBranchesResponse> =>
    descriptor([hostId, "project_branches", "list", projectId], async () =>
      requireClient(client).getProjectBranches(projectId),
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

/**
 * Bounded recursive file-search reads, keyed by the searched root and the
 * query, so two roots or two queries never share a cache entry.
 */
export const fileSearchKeys = {
  workspace: (
    hostId: HostId,
    workspaceId: string,
    query: string,
    limit?: number,
    client?: HttpClient,
  ): QueryDescriptor<FileSearchResponse> =>
    descriptor(
      [hostId, "file_search", "workspace", workspaceId, query, limit],
      async () =>
        requireClient(client).searchWorkspaceFiles(workspaceId, query, limit),
    ),
  project: (
    hostId: HostId,
    projectId: string,
    query: string,
    limit?: number,
    client?: HttpClient,
  ): QueryDescriptor<FileSearchResponse> =>
    descriptor(
      [hostId, "file_search", "project", projectId, query, limit],
      async () =>
        requireClient(client).searchProjectFiles(projectId, query, limit),
    ),
};

/** Remote host registry queries served by the local host. */
export const hostKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "host"],
  list: (
    hostId: HostId,
    client?: HttpClient,
  ): QueryDescriptor<RemoteHostSummary[]> =>
    descriptor([hostId, "host", "list"], async () =>
      requireClient(client).listHosts(),
    ),
};

/** Directory listings of one host, scoped by path. */
export const fsKeys = {
  all: (hostId: HostId, path?: string): BraidQueryKey =>
    listPrefix(hostId, "fs", path),
  list: (
    hostId: HostId,
    path?: string,
    client?: HttpClient,
  ): QueryDescriptor<FsListResponse> =>
    descriptor(scoped([hostId, "fs", "list"], [path]), async () =>
      requireClient(client).listFs(path),
    ),
};

/** Pull request list queries of one thread. */
export const pullRequestKeys = {
  all: (hostId: HostId, threadId?: string): BraidQueryKey =>
    listPrefix(hostId, "pull_request", threadId),
  list: (
    hostId: HostId,
    threadId: string,
    client?: HttpClient,
  ): QueryDescriptor<PullRequestRecord[]> =>
    descriptor([hostId, "pull_request", "list", threadId], async () =>
      requireClient(client).listThreadPullRequests(threadId),
    ),
};

/** Host-wide usage totals, scoped by the selected trailing period. */
export const usageKeys = {
  all: (hostId: HostId, client?: HttpClient): QueryDescriptor<UsageSummary> =>
    descriptor([hostId, "usage"], async () => requireClient(client).getUsage()),
  list: (
    hostId: HostId,
    days: number,
    client?: HttpClient,
  ): QueryDescriptor<UsageSummary> =>
    descriptor([hostId, "usage", "list", days], async () =>
      requireClient(client).getUsage(days),
    ),
};

/** Live open pull requests per project, with an optional project prefix. */
export const projectPullRequestKeys = {
  all: (
    hostId: HostId,
    projectId?: string,
    client?: HttpClient,
  ): QueryDescriptor<ProjectPullRequests> =>
    descriptor(
      projectId === undefined
        ? [hostId, "project_pull_request"]
        : ([hostId, "project_pull_request", projectId] as BraidQueryKey),
      async () => {
        if (projectId === undefined) {
          throw new Error("per-project pull requests require a project id");
        }
        return requireClient(client).getProjectPullRequests(projectId);
      },
    ),
  list: (
    hostId: HostId,
    projectId: string,
    client?: HttpClient,
  ): QueryDescriptor<ProjectPullRequests> =>
    descriptor([hostId, "project_pull_request", "list", projectId], async () =>
      requireClient(client).getProjectPullRequests(projectId),
    ),
};

/** Live open issues per project, with an optional project prefix. */
export const projectIssueKeys = {
  all: (
    hostId: HostId,
    projectId?: string,
    client?: HttpClient,
  ): QueryDescriptor<ProjectIssues> =>
    descriptor(
      projectId === undefined
        ? [hostId, "project_issue"]
        : ([hostId, "project_issue", projectId] as BraidQueryKey),
      async () => {
        if (projectId === undefined) {
          throw new Error("per-project issues require a project id");
        }
        return requireClient(client).getProjectIssues(projectId);
      },
    ),
  list: (
    hostId: HostId,
    projectId: string,
    client?: HttpClient,
  ): QueryDescriptor<ProjectIssues> =>
    descriptor([hostId, "project_issue", "list", projectId], async () =>
      requireClient(client).getProjectIssues(projectId),
    ),
};

/** Plugin marketplace, settings and audit queries of one host. */
export const pluginKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "plugin"],
  list: (
    hostId: HostId,
    client?: HttpClient,
  ): QueryDescriptor<PluginListResponse> =>
    descriptor([hostId, "plugin", "list"], async () =>
      requireClient(client).listPlugins(),
    ),
  audit: (
    hostId: HostId,
    limit?: number,
    client?: HttpClient,
  ): QueryDescriptor<PluginAuditResponse> =>
    descriptor(
      scoped(
        [hostId, "plugin", "audit"],
        [limit === undefined ? undefined : String(limit)],
      ),
      async () => requireClient(client).listPluginAudit(limit),
    ),
  settings: (
    hostId: HostId,
    key: string,
    client?: HttpClient,
  ): QueryDescriptor<PluginSettingsResponse> =>
    descriptor([hostId, "plugin", "settings", key], async () =>
      requireClient(client).getPluginSettings(key),
    ),
};

/** Device token list queries of one host. */
export const authTokenKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "auth_token"],
  list: (
    hostId: HostId,
    client?: HttpClient,
  ): QueryDescriptor<AuthTokenInfo[]> =>
    descriptor([hostId, "auth_token", "list"], async () =>
      requireClient(client).listTokens(),
    ),
};
