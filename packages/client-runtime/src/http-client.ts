import type {
  AgentExtensionList,
  AgentTeamAgentListResult,
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookListResult,
  AgentTeamWorkerSummary,
  AgentTeamWorkersResponse,
  ArchivedSessionCleanupResponse,
  ArchivedSessionCleanupRules,
  AttachmentInfo,
  AttachmentsResponse,
  AuthTokenInfo,
  BackgroundTaskSummary,
  CheckpointRecord,
  CheckpointsResponse,
  CliControlStatus,
  CommitMessageRequest,
  CommitMessageResponse,
  CreateProjectRequest,
  CreateRemoteHostRequest,
  ErrorBody,
  ErrorCode,
  FileSearchResponse,
  ForgeAnalysisRunner,
  FsListResponse,
  HealthResponse,
  InitProjectRequest,
  LogoutResponse,
  MergePullRequestResponse,
  NetworkProxyStatus,
  OpenPreviewRequest,
  OpenPreviewResponse,
  PaginatedDiffResponse,
  PairRequest,
  PairResponse,
  PluginActionResponse,
  PluginAuditResponse,
  PluginCommandInvokeRequest,
  PluginCommandInvokeResponse,
  PluginInstallRequest,
  PluginListResponse,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginPanelRenderResponse,
  PluginSettingsResponse,
  PluginSettingsUpdateRequest,
  PluginUpdateRequest,
  PluginValidateRequest,
  PluginValidationReport,
  PrereviewResponse,
  Project,
  ProjectBranchesResponse,
  ProjectDefaultsResponse,
  ProjectIssues,
  ProjectPullRequests,
  ProjectRepositoryResponse,
  ProviderQuotasResponse,
  PtyCreateRequest,
  PtySessionInfo,
  PtySessionsResponse,
  PullRequestRecord,
  PullRequestsResponse,
  PushPreviewResponse,
  QuickActionsResponse,
  RemoteHostCredentialsResponse,
  RemoteHostSummary,
  RemoteHostsResponse,
  ResearchResponse,
  ReviewNotesResponse,
  SetThreadArtifactPinnedRequest,
  Thread,
  ThreadArtifact,
  ThreadArtifactContentResponse,
  ThreadArtifactsResponse,
  ThreadSearchResponse,
  Turn,
  UpdateArchivedSessionCleanupRulesRequest,
  UpdateNetworkProxyRequest,
  UpdateProjectRequest,
  UpdateRemoteHostRequest,
  UpdateWorktreeConfigRequest,
  UpsertThreadArtifactRequest,
  UsageSummary,
  Workspace,
  WorkspacesResponse,
  WorktreeCleanupRules,
  WorktreeConfigResponse,
  WorktreeResourcesResponse,
} from "@braid/protocol-ts";
import { bindInstanceMethods } from "./bind-methods";
import { queryString, readErrorBody } from "./http-common";
import { isRecord } from "./record";

export type FetchLike = (url: string, init?: RequestInit) => Promise<Response>;

/** Optional pagination of one thread's turn listing. */
export type TurnsQuery = {
  /** Only turns with an ordinal strictly older than this value. */
  before_ordinal?: number;
  /** Maximum number of newest turns in the page. */
  limit?: number;
};

/** Query parameters accepted by the paginated diff endpoint. */
export type DiffQueryParams = {
  workspace_id?: string;
  thread_id?: string;
  base_ref?: string;
  checkpoint_id?: string;
  file_path?: string;
  limit?: number;
  cursor?: string;
  /** Set `false` to read only totals and file summaries, without per-file patches. */
  include_patches?: boolean;
};

/** Terminal dimensions requested when opening a PTY session. */
export type PtySize = { cols?: number; rows?: number };

/** One active hook entry returned by `GET /api/hooks`. */
export type HookConfigEntry = {
  id: string;
  event: string;
  when: string;
  command: string;
  args: string[];
  cwd: string;
  timeout_secs: number;
  enabled: boolean;
};

/** Active hook configuration and whether this host allows editing it. */
export type HooksConfigResponse = {
  editable: boolean;
  hooks: HookConfigEntry[];
};

export type HttpClientOptions = {
  baseUrl: string;
  /** Device token for `Authorization: Bearer`; omit to use the session cookie. */
  token?: string;
  fetchImpl?: FetchLike;
};

/** HTTP failure carrying the structured `ErrorBody` returned by the host. */
export class HttpError extends Error {
  readonly status: number;
  readonly code?: ErrorCode;
  readonly body?: ErrorBody;

  constructor(status: number, body?: ErrorBody) {
    super(body?.message ?? `HTTP ${status}`);
    this.name = "HttpError";
    this.status = status;
    this.code = body?.code;
    this.body = body;
  }
}

/** Extracts the suggested download name from a `Content-Disposition` value. */
function attachmentFilename(
  disposition: string | null,
  fallback: string,
): string {
  if (!disposition) {
    return fallback;
  }
  const match = /filename="?([^";]+)"?/i.exec(disposition);
  return match?.[1] ?? fallback;
}

/**
 * REST client for one host. It never stores the token: with a token it sends
 * `Authorization: Bearer`, otherwise it relies on the same-origin session
 * cookie via `credentials: "include"`.
 */
export class HttpClient {
  readonly baseUrl: string;

  private readonly token?: string;
  private readonly fetchImpl: FetchLike;

  constructor(options: HttpClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.token = options.token;
    this.fetchImpl = options.fetchImpl ?? ((url, init) => fetch(url, init));
    bindInstanceMethods(this);
  }

  health(): Promise<HealthResponse> {
    return this.send<HealthResponse>("GET", "/api/health");
  }

  /** Redeems a pairing code; the returned token must stay in memory only. */
  async pair(request: PairRequest): Promise<PairResponse> {
    return this.send<PairResponse>("POST", "/api/auth/pair", request);
  }

  logout(): Promise<LogoutResponse> {
    return this.send<LogoutResponse>("POST", "/api/auth/logout");
  }

  async listTokens(): Promise<AuthTokenInfo[]> {
    const response = await this.send<{ tokens: AuthTokenInfo[] }>(
      "GET",
      "/api/auth/tokens",
    );
    return response.tokens;
  }

  async revokeToken(tokenId: string): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/auth/tokens/${encodeURIComponent(tokenId)}`,
    );
  }

  async listHosts(): Promise<RemoteHostSummary[]> {
    const response = await this.send<RemoteHostsResponse>("GET", "/api/hosts");
    return response.hosts;
  }

  createHost(request: CreateRemoteHostRequest): Promise<RemoteHostSummary> {
    return this.send<RemoteHostSummary>("POST", "/api/hosts", request);
  }

  updateHost(
    hostId: string,
    request: UpdateRemoteHostRequest,
  ): Promise<RemoteHostSummary> {
    return this.send<RemoteHostSummary>(
      "PATCH",
      `/api/hosts/${encodeURIComponent(hostId)}`,
      request,
    );
  }

  async deleteHost(hostId: string): Promise<void> {
    await this.send<void>("DELETE", `/api/hosts/${encodeURIComponent(hostId)}`);
  }

  /**
   * Fetches an in-memory runtime token for one registered remote host. The
   * exchange is a Bearer-authenticated `POST` on the local host, so a
   * cookie-capable read can never be replayed for a peer credential.
   */
  getHostCredentials(hostId: string): Promise<RemoteHostCredentialsResponse> {
    return this.send<RemoteHostCredentialsResponse>(
      "POST",
      `/api/hosts/${encodeURIComponent(hostId)}/credentials`,
    );
  }

  /** Lists one directory; an absent path lists the host roots. */
  listFs(path?: string): Promise<FsListResponse> {
    return this.send<FsListResponse>(
      "GET",
      `/api/fs/list${queryString(path === undefined ? {} : { path })}`,
    );
  }

  /**
   * Reads one regular file by absolute path, used for session artifacts created
   * outside the conversation's workspace. The host applies the same safe
   * preview and attachment typing as workspace and project file reads.
   */
  getFsFile(path: string): Promise<Blob> {
    return this.download(`/api/fs/file${queryString({ path })}`);
  }

  async listProjects(): Promise<Project[]> {
    const response = await this.send<{ projects: Project[] }>(
      "GET",
      "/api/projects",
    );
    return response.projects;
  }

  createProject(request: CreateProjectRequest): Promise<Project> {
    return this.send<Project>("POST", "/api/projects", request);
  }

  /** The host's default directory for newly created projects, when derivable. */
  getProjectDefaults(): Promise<ProjectDefaultsResponse> {
    return this.send<ProjectDefaultsResponse>("GET", "/api/projects/defaults");
  }

  /**
   * Creates, initializes and registers one local Git project. Only supplied
   * fields are serialized, so the host applies its own parent and branch
   * defaults for an omitted `parent_dir` or `default_branch`.
   */
  initProject(request: InitProjectRequest): Promise<Project> {
    const body: InitProjectRequest = { name: request.name };
    if (request.parent_dir !== undefined) {
      body.parent_dir = request.parent_dir;
    }
    if (request.default_branch !== undefined) {
      body.default_branch = request.default_branch;
    }
    return this.send<Project>("POST", "/api/projects/init", body);
  }

  /**
   * Reads the hidden "No Project" scratch space. A host may answer with the
   * bare project, a `{ project }` envelope with a `null` project, or a `404`
   * when the scratch space has not been created; the latter two report `null`
   * instead of an error. Every other failure still rejects so an unavailable
   * host stays visible.
   */
  async getNoProject(): Promise<Project | null> {
    try {
      const body = await this.send<unknown>("GET", "/api/no-project");
      if (isRecord(body) && "project" in body) {
        const project = body.project;
        return project === null || project === undefined
          ? null
          : (project as Project);
      }
      return body as Project;
    } catch (error) {
      if (error instanceof HttpError && error.status === 404) {
        return null;
      }
      throw error;
    }
  }

  /** Ensures the hidden "No Project" scratch space and returns it. */
  ensureNoProject(): Promise<Project> {
    return this.send<Project>("POST", "/api/no-project");
  }

  updateProject(
    projectId: string,
    request: UpdateProjectRequest,
  ): Promise<Project> {
    return this.send<Project>(
      "PATCH",
      `/api/projects/${encodeURIComponent(projectId)}`,
      request,
    );
  }

  async listWorkspaces(projectId: string): Promise<Workspace[]> {
    const response = await this.send<WorkspacesResponse>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/workspaces`,
    );
    return response.workspaces;
  }

  /**
   * Whether one project's root is a Git repository the host can isolate worktrees from.
   *
   * The host reads the working tree on every call, so a repository initialized after the
   * project was registered starts answering `true`.
   */
  async getProjectRepository(
    projectId: string,
  ): Promise<ProjectRepositoryResponse> {
    return this.send<ProjectRepositoryResponse>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/repository`,
    );
  }

  /**
   * Local branches of one project with their last usage hints.
   *
   * The host reads local refs and the `HEAD` reflog only, so the answer never waits
   * on the network; a non-Git project reports an empty branch list.
   */
  async getProjectBranches(
    projectId: string,
  ): Promise<ProjectBranchesResponse> {
    return this.send<ProjectBranchesResponse>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/branches`,
    );
  }

  /** Commits `HEAD` would push to the workspace's origin, read from local refs only. */
  async getPushPreview(workspaceId: string): Promise<PushPreviewResponse> {
    return this.send<PushPreviewResponse>(
      "GET",
      `/api/workspaces/${encodeURIComponent(workspaceId)}/push`,
    );
  }

  /** Paginated diff of one project, optionally scoped to a workspace or turn. */
  getDiff(
    projectId: string,
    params: DiffQueryParams = {},
  ): Promise<PaginatedDiffResponse> {
    return this.send<PaginatedDiffResponse>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/diff${queryString(params)}`,
    );
  }

  async listCheckpoints(threadId: string): Promise<CheckpointRecord[]> {
    const response = await this.send<CheckpointsResponse>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/checkpoints`,
    );
    return response.checkpoints;
  }

  /** Host-persisted line-anchored review notes of one workspace. */
  async listReviewNotes(workspaceId: string): Promise<ReviewNotesResponse> {
    return this.send<ReviewNotesResponse>(
      "GET",
      `/api/workspaces/${encodeURIComponent(workspaceId)}/review-notes`,
    );
  }

  /** Normalized worktree cold-start settings of one project. */
  getWorktreeConfig(projectId: string): Promise<WorktreeConfigResponse> {
    return this.send<WorktreeConfigResponse>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/worktree-config`,
    );
  }

  /** Patch a project's `.braid/config.toml` worktree settings. */
  updateWorktreeConfig(
    projectId: string,
    body: UpdateWorktreeConfigRequest,
  ): Promise<WorktreeConfigResponse> {
    return this.send<WorktreeConfigResponse>(
      "PATCH",
      `/api/projects/${encodeURIComponent(projectId)}/worktree-config`,
      body,
    );
  }

  /** Whether the local CLI control channel is enabled and where the Braid skill is installed. */
  getCliControl(): Promise<CliControlStatus> {
    return this.send<CliControlStatus>("GET", "/api/cli-control");
  }

  /** Enable or disable the local CLI control channel. */
  updateCliControl(enabled: boolean): Promise<CliControlStatus> {
    return this.send<CliControlStatus>("PATCH", "/api/cli-control", {
      enabled,
    });
  }

  /** Outbound network proxy mode and effective upstream of this host. */
  getNetworkProxy(): Promise<NetworkProxyStatus> {
    return this.send<NetworkProxyStatus>("GET", "/api/network-proxy");
  }

  /** Change the host's outbound network proxy setting. */
  updateNetworkProxy(
    body: UpdateNetworkProxyRequest,
  ): Promise<NetworkProxyStatus> {
    return this.send<NetworkProxyStatus>("PATCH", "/api/network-proxy", body);
  }

  /** Re-read CLI control and Braid skill status. */
  getBraidSkill(): Promise<CliControlStatus> {
    return this.send<CliControlStatus>("GET", "/api/braid-skill");
  }

  /** Install the Braid skill into the known agent skill directories. */
  installBraidSkill(): Promise<CliControlStatus> {
    return this.send<CliControlStatus>("POST", "/api/braid-skill");
  }

  /** Disk and Git risk rows plus active cleanup rules for all worktrees. */
  getWorktreeResources(): Promise<WorktreeResourcesResponse> {
    return this.send<WorktreeResourcesResponse>(
      "GET",
      "/api/worktree-resources",
    );
  }

  /** Update the host-wide worktree cleanup rules. */
  updateWorktreeCleanupRules(rules: {
    enabled: boolean;
    idle_days: number;
  }): Promise<WorktreeCleanupRules> {
    return this.send<WorktreeCleanupRules>(
      "PATCH",
      "/api/worktree-cleanup-rules",
      rules,
    );
  }

  /**
   * Quick Actions of one project. A workspace id scopes the answer to that
   * workspace's checkout, which is how approvals and trust status are resolved.
   */
  listQuickActions(
    projectId: string,
    workspaceId?: string,
  ): Promise<QuickActionsResponse> {
    return this.send<QuickActionsResponse>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/quick-actions${queryString(
        workspaceId === undefined ? {} : { workspace_id: workspaceId },
      )}`,
    );
  }

  async listAttachments(threadId: string): Promise<AttachmentInfo[]> {
    const response = await this.send<AttachmentsResponse>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/attachments`,
    );
    return response.attachments;
  }

  async uploadAttachment(
    threadId: string,
    file: File,
  ): Promise<AttachmentInfo> {
    const form = new FormData();
    form.append("thread_id", threadId);
    form.append("file", file);
    // The browser sets the multipart boundary, so no content type is declared.
    const response = await this.fetchImpl(`${this.baseUrl}/api/attachments`, {
      method: "POST",
      headers: this.authHeaders(),
      credentials: this.credentials(),
      body: form,
    });
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    return (await response.json()) as AttachmentInfo;
  }

  /** Downloads attachment bytes with host credentials, so previews can render. */
  getAttachment(attachmentId: string): Promise<Blob> {
    return this.download(
      `/api/attachments/${encodeURIComponent(attachmentId)}`,
    );
  }

  async listPtySessions(workspaceId: string): Promise<PtySessionInfo[]> {
    const response = await this.send<PtySessionsResponse>(
      "GET",
      `/api/workspaces/${encodeURIComponent(workspaceId)}/pty`,
    );
    return response.sessions;
  }

  createPtySession(
    workspaceId: string,
    size: PtySize = {},
  ): Promise<PtySessionInfo> {
    const request: PtyCreateRequest = {
      workspace_id: workspaceId,
      cols: size.cols ?? null,
      rows: size.rows ?? null,
    };
    return this.send<PtySessionInfo>(
      "POST",
      `/api/workspaces/${encodeURIComponent(workspaceId)}/pty`,
      request,
    );
  }

  async closePtySession(sessionId: string): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/pty/${encodeURIComponent(sessionId)}`,
    );
  }

  /** Effective global Agent Team agent profiles. */
  async listAgentTeamAgents(): Promise<AgentTeamAgentProfile[]> {
    const response = await this.send<AgentTeamAgentListResult>(
      "GET",
      "/api/agent_team/agents",
    );
    return response.agents;
  }

  /** Built-in and custom Agent Team playbooks. */
  async listAgentTeamPlaybooks(): Promise<AgentTeamPlaybookDefinition[]> {
    const response = await this.send<AgentTeamPlaybookListResult>(
      "GET",
      "/api/agent_team/playbooks",
    );
    return response.playbooks;
  }

  /** Changed files and patches of one Agent Worker's isolated worktree. */
  getAgentTeamWorkerDiff(
    threadId: string,
    workerId: string,
  ): Promise<PaginatedDiffResponse> {
    return this.send<PaginatedDiffResponse>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/agent-team-workers/${encodeURIComponent(workerId)}/diff`,
    );
  }

  /** Persisted artifacts of one generic thread. */
  async listThreadArtifacts(threadId: string): Promise<ThreadArtifact[]> {
    const response = await this.send<ThreadArtifactsResponse>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/artifacts`,
    );
    return response.artifacts;
  }

  /** Creates or updates one persisted artifact of a generic thread. */
  upsertThreadArtifact(
    threadId: string,
    request: UpsertThreadArtifactRequest,
  ): Promise<ThreadArtifact> {
    return this.send<ThreadArtifact>(
      "POST",
      `/api/threads/${encodeURIComponent(threadId)}/artifacts`,
      request,
    );
  }

  /** Changes the pinned flag of one persisted thread artifact. */
  setThreadArtifactPinned(
    threadId: string,
    artifactId: string,
    pinned: boolean,
  ): Promise<ThreadArtifact> {
    const request: SetThreadArtifactPinnedRequest = { pinned };
    return this.send<ThreadArtifact>(
      "PATCH",
      `/api/threads/${encodeURIComponent(threadId)}/artifacts/${encodeURIComponent(artifactId)}`,
      request,
    );
  }

  /**
   * Reads one persisted thread artifact's Markdown body wrapped with its
   * artifact record.
   */
  async readThreadArtifact(
    threadId: string,
    artifactId: string,
  ): Promise<string> {
    const response = await this.send<ThreadArtifactContentResponse>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/artifacts/${encodeURIComponent(artifactId)}`,
    );
    return response.content;
  }

  /** Deletes one persisted thread artifact. */
  async deleteThreadArtifact(
    threadId: string,
    artifactId: string,
  ): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/threads/${encodeURIComponent(threadId)}/artifacts/${encodeURIComponent(artifactId)}`,
    );
  }

  async listThreads(projectId: string): Promise<Thread[]> {
    const response = await this.send<{ threads: Thread[] }>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/threads`,
    );
    return response.threads;
  }

  /** Archived threads across every project, including the hidden scratch space. */
  async listArchivedThreads(): Promise<Thread[]> {
    const response = await this.send<{ threads: Thread[] }>(
      "GET",
      "/api/archived-threads",
    );
    return response.threads;
  }

  /** Host-wide automatic archived-session cleanup rule state. */
  getArchivedSessionCleanupRules(): Promise<ArchivedSessionCleanupRules> {
    return this.send<ArchivedSessionCleanupRules>(
      "GET",
      "/api/archived-session-cleanup-rules",
    );
  }

  /** Updates the automatic archived-session cleanup settings. */
  updateArchivedSessionCleanupRules(
    rules: UpdateArchivedSessionCleanupRulesRequest,
  ): Promise<ArchivedSessionCleanupRules> {
    return this.send<ArchivedSessionCleanupRules>(
      "PATCH",
      "/api/archived-session-cleanup-rules",
      rules,
    );
  }

  /** Reads the host's active hook configuration and edit capability. */
  getHooks(): Promise<HooksConfigResponse> {
    return this.send<HooksConfigResponse>("GET", "/api/hooks");
  }

  /** Validates, writes and activates a candidate hooks.toml on the local embedded host. */
  updateHooks(contents: string): Promise<HooksConfigResponse> {
    return this.send<HooksConfigResponse>("PUT", "/api/hooks", { contents });
  }

  /** Re-reads hooks.toml from disk and activates it on the local embedded host. */
  reloadHooks(): Promise<HooksConfigResponse> {
    return this.send<HooksConfigResponse>("POST", "/api/hooks/reload");
  }

  /** Deletes every archived session past the retention period. */
  cleanupExpiredArchivedSessions(): Promise<ArchivedSessionCleanupResponse> {
    return this.send<ArchivedSessionCleanupResponse>(
      "POST",
      "/api/archived-sessions/cleanup-expired",
    );
  }

  /** Deletes one archived session with its agent state and worktree. */
  cleanupArchivedSession(
    threadId: string,
  ): Promise<ArchivedSessionCleanupResponse> {
    return this.send<ArchivedSessionCleanupResponse>(
      "POST",
      `/api/archived-sessions/${encodeURIComponent(threadId)}/cleanup`,
    );
  }

  /** Background tasks still running across every thread of the host. */
  async listRunningBackgroundTasks(): Promise<BackgroundTaskSummary[]> {
    const response = await this.send<{
      background_tasks: BackgroundTaskSummary[];
    }>("GET", "/api/background-tasks/running");
    return response.background_tasks;
  }

  /** Agent Team workers across every thread of the host, including finished ones. */
  async listAgentTeamWorkers(): Promise<AgentTeamWorkerSummary[]> {
    const response = await this.send<AgentTeamWorkersResponse>(
      "GET",
      "/api/agent-team-workers",
    );
    return response.workers;
  }

  /**
   * Bounded title and message search across the host. Only supplied filters are
   * serialized: an absent project list or limit leaves the host's defaults.
   */
  searchThreads(
    query: string,
    projectIds?: string[],
    limit?: number,
  ): Promise<ThreadSearchResponse> {
    const params: Record<string, string | number | undefined> = {
      q: query.trim(),
    };
    if (projectIds !== undefined) {
      params.project_ids = projectIds.join(",");
    }
    if (limit !== undefined) {
      params.limit = limit;
    }
    return this.send<ThreadSearchResponse>(
      "GET",
      `/api/threads/search${queryString(params)}`,
    );
  }

  /** Aggregated token and cost usage over the host's optional trailing period. */
  getUsage(days?: number): Promise<UsageSummary> {
    return this.send<UsageSummary>(
      "GET",
      `/api/usage${queryString(days === undefined ? {} : { days })}`,
    );
  }

  /** Official-plan quota snapshots, available on the local embedded host only. */
  getProviderQuotas(): Promise<ProviderQuotasResponse> {
    return this.send<ProviderQuotasResponse>("GET", "/api/provider-quotas");
  }

  /** Manually refreshes one provider's quota, or every provider when omitted. */
  refreshProviderQuotas(providerId?: string): Promise<ProviderQuotasResponse> {
    const body = providerId === undefined ? {} : { provider_id: providerId };
    return this.send<ProviderQuotasResponse>(
      "POST",
      "/api/provider-quotas/refresh",
      body,
    );
  }

  /** Live open pull requests of one project, or its unavailable state. */
  getProjectPullRequests(projectId: string): Promise<ProjectPullRequests> {
    return this.send<ProjectPullRequests>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/pull-requests`,
    );
  }

  /** Live open issues of one project, or its unavailable state. */
  getProjectIssues(projectId: string): Promise<ProjectIssues> {
    return this.send<ProjectIssues>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/issues`,
    );
  }

  /** Runs or reuses the cached pre-review analysis of one pull request. */
  prereviewPullRequest(
    projectId: string,
    number: number,
    runner?: ForgeAnalysisRunner,
  ): Promise<PrereviewResponse> {
    return this.send<PrereviewResponse>(
      "POST",
      `/api/projects/${encodeURIComponent(projectId)}/pull-requests/${number}/prereview`,
      runner === undefined ? {} : { runner },
    );
  }

  /** Runs or reuses the cached research analysis of one issue. */
  researchIssue(
    projectId: string,
    number: number,
    runner?: ForgeAnalysisRunner,
  ): Promise<ResearchResponse> {
    return this.send<ResearchResponse>(
      "POST",
      `/api/projects/${encodeURIComponent(projectId)}/issues/${number}/research`,
      runner === undefined ? {} : { runner },
    );
  }

  /** Merges one pull request through the host forge client. */
  mergePullRequest(
    projectId: string,
    number: number,
  ): Promise<MergePullRequestResponse> {
    return this.send<MergePullRequestResponse>(
      "POST",
      `/api/projects/${encodeURIComponent(projectId)}/pull-requests/${number}/merge`,
    );
  }

  /**
   * Recent threads across every project, newest first. The host clamps the
   * limit to its own bound; omitting it lets the host apply its default.
   */
  async listRecentThreads(limit?: number): Promise<Thread[]> {
    const response = await this.send<{ threads: Thread[] }>(
      "GET",
      `/api/recent-threads${queryString(limit === undefined ? {} : { limit })}`,
    );
    return response.threads;
  }

  async listTurns(threadId: string, query: TurnsQuery = {}): Promise<Turn[]> {
    const params = {
      before_ordinal: query.before_ordinal,
      limit: query.limit,
    };
    const response = await this.send<{ turns: Turn[] }>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/turns${queryString(params)}`,
    );
    return response.turns;
  }

  async listThreadPullRequests(threadId: string): Promise<PullRequestRecord[]> {
    const response = await this.send<PullRequestsResponse>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/pull-requests`,
    );
    return response.pull_requests;
  }

  /**
   * Enqueues a pull-request re-read from the host `gh` CLI. The host only
   * acknowledges the accepted effect (`202 accepted`); the refreshed stack
   * arrives later as a `pull_requests_updated` event or a fresh list read.
   */
  async syncThreadPullRequests(threadId: string): Promise<void> {
    await this.send<unknown>(
      "POST",
      `/api/threads/${encodeURIComponent(threadId)}/pull-requests/sync`,
    );
  }

  /** Asks the host for a commit message suggestion from the current diff. */
  generateCommitMessage(
    projectId: string,
    request: CommitMessageRequest,
  ): Promise<CommitMessageResponse> {
    return this.send<CommitMessageResponse>(
      "POST",
      `/api/projects/${encodeURIComponent(projectId)}/commit-message`,
      request,
    );
  }

  /** Downloads the redacted diagnostics export without JSON parsing. */
  async downloadDiagnostics(): Promise<{ blob: Blob; filename: string }> {
    const response = await this.fetchImpl(
      `${this.baseUrl}/api/diagnostics`,
      this.init("GET"),
    );
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    const blob = await response.blob();
    return {
      blob,
      filename: attachmentFilename(
        response.headers.get("content-disposition"),
        "braid-diagnostics.txt",
      ),
    };
  }

  getBlob(sha256: string): Promise<Blob> {
    return this.download(`/api/blobs/${encodeURIComponent(sha256)}`);
  }

  /**
   * Reads one file of a workspace as raw bytes. The host serves images and
   * UTF-8 text as previews and everything else as an opaque attachment, so the
   * caller decides from the blob type whether a preview is safe.
   */
  getWorkspaceFile(workspaceId: string, path: string): Promise<Blob> {
    return this.download(
      `/api/workspaces/${encodeURIComponent(workspaceId)}/file${queryString({ path })}`,
    );
  }

  /**
   * Reads one file of a registered project as raw bytes, confined to the
   * project root. The host applies the same preview and attachment typing as a
   * workspace file read, so the caller decides from the blob type whether a
   * preview is safe.
   */
  getProjectFile(projectId: string, path: string): Promise<Blob> {
    return this.download(
      `/api/projects/${encodeURIComponent(projectId)}/file${queryString({ path })}`,
    );
  }

  /**
   * Opens one local HTML/SVG preview in the built-in browser. The host answers
   * the capability URL of its loopback preview listener.
   */
  openFilePreview(request: OpenPreviewRequest): Promise<OpenPreviewResponse> {
    return this.send<OpenPreviewResponse>("POST", "/api/previews", request);
  }

  /** Bounded recursive search of one workspace's regular files. */
  searchWorkspaceFiles(
    workspaceId: string,
    query: string,
    limit?: number,
  ): Promise<FileSearchResponse> {
    return this.send<FileSearchResponse>(
      "GET",
      `/api/workspaces/${encodeURIComponent(workspaceId)}/files/search${queryString(
        { q: query, limit },
      )}`,
    );
  }

  /** Bounded recursive search of one registered project's regular files. */
  searchProjectFiles(
    projectId: string,
    query: string,
    limit?: number,
  ): Promise<FileSearchResponse> {
    return this.send<FileSearchResponse>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/files/search${queryString(
        { q: query, limit },
      )}`,
    );
  }

  /** Lists the skills and commands the selected agent loads for one project. */
  listAgentExtensions(
    provider: string,
    projectId: string,
  ): Promise<AgentExtensionList> {
    return this.send<AgentExtensionList>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/agent-extensions${queryString(
        { provider },
      )}`,
    );
  }

  /** Lists the plugins installed on the host plus marketplace catalog entries. */
  listPlugins(): Promise<PluginListResponse> {
    return this.send<PluginListResponse>("GET", "/api/plugins");
  }

  /** Refreshes the marketplace catalog from its Git source and returns the new snapshot. */
  refreshPlugins(): Promise<PluginListResponse> {
    return this.send<PluginListResponse>("POST", "/api/plugins/refresh");
  }

  /** Validates a local plugin directory or archive without installing it. */
  validatePlugin(
    request: PluginValidateRequest,
  ): Promise<PluginValidationReport> {
    return this.send<PluginValidationReport>(
      "POST",
      "/api/plugins/validate",
      request,
    );
  }

  /** Installs and hot-activates a plugin from a catalog, path or archive. */
  installPlugin(request: PluginInstallRequest): Promise<PluginActionResponse> {
    return this.send<PluginActionResponse>(
      "POST",
      "/api/plugins/install",
      request,
    );
  }

  /** Hot-enables an installed plugin without restarting the host. */
  enablePlugin(key: string): Promise<PluginActionResponse> {
    return this.send<PluginActionResponse>(
      "POST",
      `/api/plugins/${encodeURIComponent(key)}/enable`,
    );
  }

  /** Hot-disables an installed plugin without restarting the host. */
  disablePlugin(key: string): Promise<PluginActionResponse> {
    return this.send<PluginActionResponse>(
      "POST",
      `/api/plugins/${encodeURIComponent(key)}/disable`,
    );
  }

  /** Hot-upgrades an installed plugin; access growth needs explicit consent. */
  updatePlugin(
    key: string,
    request?: PluginUpdateRequest,
  ): Promise<PluginActionResponse> {
    return this.send<PluginActionResponse>(
      "POST",
      `/api/plugins/${encodeURIComponent(key)}/update`,
      request ?? { approve_access_growth: false },
    );
  }

  /** Atomically rolls an installed plugin back to its retained version. */
  rollbackPlugin(key: string): Promise<PluginActionResponse> {
    return this.send<PluginActionResponse>(
      "POST",
      `/api/plugins/${encodeURIComponent(key)}/rollback`,
    );
  }

  /** Hot-uninstalls a plugin, preserving its data unless `purgeData` is set. */
  uninstallPlugin(
    key: string,
    options?: { purgeData?: boolean },
  ): Promise<PluginActionResponse> {
    return this.send<PluginActionResponse>(
      "DELETE",
      `/api/plugins/${encodeURIComponent(key)}${queryString({
        purge_data: options?.purgeData ?? false,
      })}`,
    );
  }

  /** Reads the persisted declarative settings values of one plugin. */
  getPluginSettings(key: string): Promise<PluginSettingsResponse> {
    return this.send<PluginSettingsResponse>(
      "GET",
      `/api/plugins/${encodeURIComponent(key)}/settings`,
    );
  }

  /** Persists declarative settings values of one plugin. */
  updatePluginSettings(
    key: string,
    request: PluginSettingsUpdateRequest,
  ): Promise<PluginSettingsResponse> {
    return this.send<PluginSettingsResponse>(
      "PUT",
      `/api/plugins/${encodeURIComponent(key)}/settings`,
      request,
    );
  }

  /** Renders one declarative sandboxed-UI plugin panel tree. */
  renderPluginPanel(
    key: string,
    panelId: string,
    request?: PluginPanelRenderRequest,
  ): Promise<PluginPanelRenderResponse> {
    return this.send<PluginPanelRenderResponse>(
      "POST",
      `/api/plugins/${encodeURIComponent(key)}/panels/${encodeURIComponent(panelId)}/render`,
      request ?? {},
    );
  }

  /** Invokes one action from a rendered plugin panel. */
  invokePluginPanelAction(
    key: string,
    panelId: string,
    request: PluginPanelActionRequest,
  ): Promise<PluginPanelActionResponse> {
    return this.send<PluginPanelActionResponse>(
      "POST",
      `/api/plugins/${encodeURIComponent(key)}/panels/${encodeURIComponent(panelId)}/action`,
      request,
    );
  }

  /** Invokes one command a plugin contributes to the host command surfaces. */
  invokePluginCommand(
    key: string,
    commandId: string,
    request?: PluginCommandInvokeRequest,
  ): Promise<PluginCommandInvokeResponse> {
    return this.send<PluginCommandInvokeResponse>(
      "POST",
      `/api/plugins/${encodeURIComponent(key)}/commands/${encodeURIComponent(commandId)}`,
      request ?? {},
    );
  }

  /** Lists the most recent plugin lifecycle and consent audit entries. */
  listPluginAudit(limit?: number): Promise<PluginAuditResponse> {
    return this.send<PluginAuditResponse>(
      "GET",
      `/api/plugins/audit${queryString({ limit })}`,
    );
  }

  private authHeaders(): Record<string, string> {
    const headers: Record<string, string> = { accept: "application/json" };
    if (this.token) {
      headers.authorization = `Bearer ${this.token}`;
    }
    return headers;
  }

  private credentials(): RequestCredentials {
    return this.token ? "omit" : "include";
  }

  private async download(path: string): Promise<Blob> {
    const response = await this.fetchImpl(`${this.baseUrl}${path}`, {
      method: "GET",
      headers: this.authHeaders(),
      credentials: this.credentials(),
    });
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    return response.blob();
  }

  private init(method: string, body?: unknown): RequestInit {
    const headers = this.authHeaders();
    if (body !== undefined) {
      headers["content-type"] = "application/json";
    }
    const init: RequestInit = {
      method,
      headers,
      credentials: this.credentials(),
    };
    if (body !== undefined) {
      init.body = JSON.stringify(body);
    }
    return init;
  }

  private async send<T>(
    method: string,
    path: string,
    body?: unknown,
  ): Promise<T> {
    const response = await this.fetchImpl(
      `${this.baseUrl}${path}`,
      this.init(method, body),
    );
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    if (response.status === 204) {
      return undefined as T;
    }
    return (await response.json()) as T;
  }
}
