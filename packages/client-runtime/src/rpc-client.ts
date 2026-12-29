import type {
  ActionApprovalOutcome,
  ActionApprovalRespondResult,
  AgentTeamAgentDeleteParams,
  AgentTeamAgentDeleteResult,
  AgentTeamAgentListParams,
  AgentTeamAgentListResult,
  AgentTeamAgentPreviewPromptParams,
  AgentTeamAgentPreviewPromptResult,
  AgentTeamAgentResetParams,
  AgentTeamAgentResetResult,
  AgentTeamAgentUpsertParams,
  AgentTeamAgentUpsertResult,
  AgentTeamPlaybookListParams,
  AgentTeamPlaybookListResult,
  AgentTeamPlaybookRunAdvanceParams,
  AgentTeamPlaybookRunAdvanceResult,
  AgentTeamPlaybookRunCancelParams,
  AgentTeamPlaybookRunCancelResult,
  AgentTeamPlaybookRunListParams,
  AgentTeamPlaybookRunListResult,
  AgentTeamPlaybookRunStartParams,
  AgentTeamPlaybookRunStartResult,
  AgentTeamPolicy,
  AgentTeamPolicyUpdateParams,
  AgentTeamWorkerCancelParams,
  AgentTeamWorkerFollowupParams,
  AgentTeamWorkerHandoffParams,
  AgentTeamWorkerHistoryParams,
  AgentTeamWorkerHistoryResult,
  AgentTeamWorkerListEventsParams,
  AgentTeamWorkerListEventsResult,
  AgentTeamWorkerReplyDecisionParams,
  AgentTeamWorkerReplyDecisionResult,
  AgentTeamWorkerRetryParams,
  AgentTeamWorkerSpawnParams,
  AgentTeamWorkerSpawnResult,
  AgentTeamWorkerSteerParams,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurnsParams,
  AgentTeamWorkerTurnsResult,
  AgentTeamWorktreeDiscardParams,
  AgentTeamWorktreeMergeParams,
  AgentTeamWorktreeMergeResult,
  ApprovalDecision,
  CheckpointRestoreResult,
  CheckpointUndoResult,
  GlobalSubscribeResult,
  HelloParams,
  HelloResult,
  HostDescriptor,
  PongResult,
  PromoteToSteerResult,
  QueueReorderResult,
  QuickActionRunResult,
  RestoreMode,
  RpcErrorObject,
  RpcId,
  ServerEvent,
  SubagentHistoryResult,
  Thread,
  ThreadArtifactDeleteParams,
  ThreadArtifactDeleteResult,
  ThreadArtifactListParams,
  ThreadArtifactListResult,
  ThreadArtifactSetPinnedParams,
  ThreadArtifactSetPinnedResult,
  ThreadArtifactUpsertParams,
  ThreadArtifactUpsertResult,
  ThreadPromoteToOrchestratorParams,
  ThreadPromoteToOrchestratorResult,
  ThreadSetTeamModeParams,
  ThreadSetTeamModeResult,
  ThreadSubscribeParams,
  ThreadSubscribeResult,
  Turn,
  UserMessage,
  Workspace,
  WorkspaceCleanResult,
  WorkspaceMergeResult,
  WorkspaceReopenResult,
} from "@braid/protocol-ts";
import { bindInstanceMethods } from "./bind-methods";
import { isRecord } from "./record";

/** Explicit lifecycle state of one host connection. */
export type RpcConnectionStatus =
  | "idle"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "incompatible"
  | "closed";

/** Protocol version this client speaks. */
const PROTOCOL_VERSION = 5;
/** Oldest host protocol this client can still interoperate with. */
const MIN_COMPATIBLE_PROTOCOL = 5;
const CLIENT_NAME = "braid-client-runtime";
const SUBPROTOCOL = "braid.v1";
const SOCKET_OPEN = 1;
const BASE_RECONNECT_DELAY_MS = 1_000;
const MAX_RECONNECT_DELAY_MS = 30_000;
/** Newest turns requested by a fresh thread subscription (the host own page cap). */
export const DEFAULT_THREAD_SUBSCRIBE_LIMIT = 80;

/** Minimal structural surface of a `WebSocket` the runtime depends on. */
export type RpcSocket = {
  readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen?: () => void;
  /**
   * Receives a raw text frame or a native `MessageEvent` whose `data` holds it;
   * binary and other non-text payloads are ignored.
   */
  onmessage?(frame: unknown): void;
  onclose?: () => void;
  onerror?: () => void;
};

export type MakeSocket = (url: string, protocols: string[]) => RpcSocket;

export type RpcClientOptions = {
  hostId: string;
  url: string;
  /** Device token sent as the `auth.<token>` subprotocol; never persisted. */
  token?: string;
  makeSocket?: MakeSocket;
  baseReconnectDelayMs?: number;
  maxReconnectDelayMs?: number;
  /**
   * Invoked after an automatic reconnect completes `session.hello`, so callers
   * can re-subscribe threads. Never invoked for the initial `connect()`.
   */
  onReconnect?: () => void;
  /** Optional listener receiving every connection status transition. */
  onStatus?: (status: RpcConnectionStatus) => void;
};

/** A committed server event frame; the envelope fields are flat on the frame. */
export type BraidEventFrame = {
  jsonrpc: string;
  method: "braid.event";
  seq: number;
  stream_id: string;
  event: ServerEvent;
  /** Stable observation-event id for notifiable frames; absent on legacy peers. */
  hook_event_id?: string | null;
};

type JsonRpcFrame = {
  jsonrpc: "2.0";
  id?: RpcId;
  method: string;
  params?: unknown;
};

type Handshake = {
  resolve: (descriptor: HostDescriptor) => void;
  reject: (error: Error) => void;
};

type PendingRequest = {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
};

/** Error frame returned by the host for a failed JSON-RPC command. */
export class RpcCommandError extends Error {
  readonly code: number;
  readonly data: unknown;

  constructor(error: RpcErrorObject) {
    super(error.message);
    this.name = "RpcCommandError";
    this.code = error.code;
    this.data = error.data;
  }
}

/**
 * Extracts the text payload of a socket message. Browsers deliver a
 * `MessageEvent` here, while Node and test fakes deliver the frame directly.
 */
function framePayload(frame: unknown): unknown {
  if (typeof frame === "object" && frame !== null && "data" in frame) {
    return (frame as { data: unknown }).data;
  }
  return frame;
}

function defaultMakeSocket(url: string, protocols: string[]): RpcSocket {
  const WebSocketCtor = globalThis.WebSocket;
  if (!WebSocketCtor) {
    throw new Error("WebSocket is not available in this environment");
  }
  return new WebSocketCtor(url, protocols) as unknown as RpcSocket;
}

function toHelloResult(value: unknown): HelloResult | null {
  if (!isRecord(value) || !isRecord(value.host)) {
    return null;
  }
  const { host, session_id: sessionId } = value;
  if (
    typeof host.host_id !== "string" ||
    typeof host.min_compatible_protocol !== "number"
  ) {
    return null;
  }
  if (typeof sessionId !== "string") {
    return null;
  }
  return { host: host as unknown as HostDescriptor, session_id: sessionId };
}

function toRpcError(raw: Record<string, unknown>): RpcErrorObject {
  return {
    code: typeof raw.code === "number" ? raw.code : 0,
    message:
      typeof raw.message === "string" ? raw.message : "unknown JSON-RPC error",
    data: raw.data ?? null,
  };
}

function errorOf(cause: unknown): Error {
  return cause instanceof Error ? cause : new Error(String(cause));
}

/**
 * One JSON-RPC 2.0 client for a host's `/ws/rpc` endpoint. It negotiates the
 * `braid.v1` subprotocol, verifies `session.hello` compatibility, correlates
 * request ids, dispatches committed event frames, and reconnects with
 * exponential backoff after an unexpected close.
 */
export class RpcClient {
  readonly hostId: string;
  descriptor?: HostDescriptor;
  sessionId?: string;

  private readonly url: string;
  private readonly token?: string;
  private readonly makeSocket: MakeSocket;
  private readonly baseReconnectDelayMs: number;
  private readonly maxReconnectDelayMs: number;
  private readonly onReconnectCallback?: () => void;
  private readonly pending = new Map<number, PendingRequest>();
  private readonly eventListeners = new Set<(frame: BraidEventFrame) => void>();
  private readonly resyncListeners = new Set<(threadId: string) => void>();
  private readonly statusListeners = new Set<
    (status: RpcConnectionStatus) => void
  >();

  private socket?: RpcSocket;
  private connecting?: Promise<HostDescriptor>;
  private handshake?: Handshake;
  private helloId?: number;
  private nextRequestId = 1;
  private reconnectAttempt = 0;
  private reconnectTimer?: ReturnType<typeof setTimeout>;
  private closed = false;
  private suppressReconnect = false;
  private reconnecting = false;
  private connectionStatus: RpcConnectionStatus = "idle";

  constructor(options: RpcClientOptions) {
    this.hostId = options.hostId;
    this.url = options.url;
    this.token = options.token;
    this.makeSocket = options.makeSocket ?? defaultMakeSocket;
    this.baseReconnectDelayMs =
      options.baseReconnectDelayMs ?? BASE_RECONNECT_DELAY_MS;
    this.maxReconnectDelayMs =
      options.maxReconnectDelayMs ?? MAX_RECONNECT_DELAY_MS;
    this.onReconnectCallback = options.onReconnect;
    if (options.onStatus) {
      this.statusListeners.add(options.onStatus);
    }
    bindInstanceMethods(this);
  }

  /** Current lifecycle state of this connection. */
  get status(): RpcConnectionStatus {
    return this.connectionStatus;
  }

  /** Subscribes to connection status transitions; returns an unsubscribe. */
  onStatus(listener: (status: RpcConnectionStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => {
      this.statusListeners.delete(listener);
    };
  }

  /** Connects and resolves with the host descriptor from `session.hello`. */
  connect(): Promise<HostDescriptor> {
    if (
      this.socket &&
      this.socket.readyState === SOCKET_OPEN &&
      this.descriptor
    ) {
      return Promise.resolve(this.descriptor);
    }
    if (this.connecting) {
      return this.connecting;
    }
    this.cancelReconnect();
    this.closed = false;
    this.suppressReconnect = false;
    this.reconnecting = false;
    this.reconnectAttempt = 0;
    this.setStatus("connecting");
    const connecting = this.open();
    this.connecting = connecting;
    const clearConnecting = () => {
      if (this.connecting === connecting) {
        this.connecting = undefined;
      }
    };
    connecting.then(clearConnecting, clearConnecting);
    return connecting;
  }

  /** Closes the connection and stops reconnecting. */
  close(): void {
    this.closed = true;
    this.cancelReconnect();
    this.connecting = undefined;
    this.rejectHandshake(new Error("rpc client closed"));
    this.rejectPending(new Error("rpc client closed"));
    this.closeSocket();
    this.setStatus("closed");
  }

  onEvent(listener: (frame: BraidEventFrame) => void): () => void {
    this.eventListeners.add(listener);
    return () => {
      this.eventListeners.delete(listener);
    };
  }

  /** Called with the thread id when the host asks for a fresh subscription. */
  onResync(listener: (threadId: string) => void): () => void {
    this.resyncListeners.add(listener);
    return () => {
      this.resyncListeners.delete(listener);
    };
  }

  /** Sends a command envelope and resolves with its JSON-RPC result. */
  request<T = unknown>(
    method: string,
    params?: Record<string, unknown>,
    commandId?: string,
  ): Promise<T> {
    const socket = this.socket;
    if (!socket || socket.readyState !== SOCKET_OPEN) {
      return Promise.reject(new Error("rpc client is not connected"));
    }
    const id = this.takeRequestId();
    const frame: JsonRpcFrame = {
      jsonrpc: "2.0",
      id,
      method,
      params:
        commandId === undefined ? params : { ...params, command_id: commandId },
    };
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, {
        resolve: (value) => {
          resolve(value as T);
        },
        reject,
      });
      try {
        socket.send(JSON.stringify(frame));
      } catch (cause) {
        this.pending.delete(id);
        reject(errorOf(cause));
      }
    });
  }

  /**
   * Subscribes a thread from the last committed sequence it observed. The
   * newest 80 turns are requested by default; pass `null` to omit `limit` and
   * keep the legacy full-history answer.
   */
  subscribeThread(
    threadId: string,
    lastSeq: number,
    limit: number | null = DEFAULT_THREAD_SUBSCRIBE_LIMIT,
  ): Promise<ThreadSubscribeResult> {
    const params: ThreadSubscribeParams =
      limit === null
        ? { thread_id: threadId, last_seq: lastSeq }
        : { thread_id: threadId, last_seq: lastSeq, limit };
    return this.request<ThreadSubscribeResult>("thread_subscribe", params);
  }

  /**
   * Subscribes to the host-wide global summary stream and returns the pending
   * snapshot, independently of any thread subscription on the same socket.
   */
  globalSubscribe(): Promise<GlobalSubscribeResult> {
    return this.request<GlobalSubscribeResult>("global_subscribe");
  }

  /** Sends a `session.ping` heartbeat and resolves with the host clock. */
  ping(): Promise<PongResult> {
    return this.request<PongResult>("session_ping");
  }

  /**
   * Reads one child run's ordered history, optionally after an already seen
   * item sequence. The parent thread subscription stays open.
   */
  subagentHistory(
    threadId: string,
    subagentId: string,
    afterSequence?: number,
  ): Promise<SubagentHistoryResult> {
    return this.request<SubagentHistoryResult>("subagent_history", {
      thread_id: threadId,
      subagent_id: subagentId,
      after_sequence: afterSequence ?? null,
    });
  }

  /** Lists the effective global Agent Team agent profiles. */
  agentTeamAgentList(
    _params: AgentTeamAgentListParams = {},
  ): Promise<AgentTeamAgentListResult> {
    return this.request("agent_team_agent_list", {});
  }

  /** Creates or updates one Agent Team agent profile override. */
  agentTeamAgentUpsert(
    params: AgentTeamAgentUpsertParams,
  ): Promise<AgentTeamAgentUpsertResult> {
    return this.request("agent_team_agent_upsert", { input: params.input });
  }

  /** Resets global Agent Team agent overrides. */
  agentTeamAgentReset(
    params: AgentTeamAgentResetParams,
  ): Promise<AgentTeamAgentResetResult> {
    return this.request("agent_team_agent_reset", {
      agent_id: params.agent_id ?? null,
    });
  }

  /** Deletes one custom Agent Team agent profile. */
  agentTeamAgentDelete(
    params: AgentTeamAgentDeleteParams,
  ): Promise<AgentTeamAgentDeleteResult> {
    return this.request("agent_team_agent_delete", {
      agent_id: params.agent_id,
    });
  }

  /** Previews the composed prompt and host guardrails of one agent. */
  agentTeamAgentPreviewPrompt(
    params: AgentTeamAgentPreviewPromptParams,
  ): Promise<AgentTeamAgentPreviewPromptResult> {
    return this.request("agent_team_agent_preview_prompt", {
      agent_id: params.agent_id,
      system_prompt_override: params.system_prompt_override ?? null,
      permission_policy_override: params.permission_policy_override ?? null,
    });
  }

  /** Spawns one or more Agent Workers attached to a thread. */
  agentTeamWorkerSpawn(
    params: AgentTeamWorkerSpawnParams,
  ): Promise<AgentTeamWorkerSpawnResult> {
    return this.request("agent_team_worker_spawn", {
      thread_id: params.thread_id,
      parent_turn_id: params.parent_turn_id ?? null,
      trigger_source: params.trigger_source,
      permission_mode: params.permission_mode ?? null,
      targets: params.targets,
    });
  }

  /** Reads one page of legacy trace items for an Agent Worker. */
  agentTeamWorkerHistory(
    params: AgentTeamWorkerHistoryParams,
  ): Promise<AgentTeamWorkerHistoryResult> {
    return this.request("agent_team_worker_history", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
      after_sequence: params.after_sequence,
      limit: params.limit ?? null,
    });
  }

  /** Reads the structured turns and hot snapshot of one Agent Worker. */
  agentTeamWorkerTurns(
    params: AgentTeamWorkerTurnsParams,
  ): Promise<AgentTeamWorkerTurnsResult> {
    return this.request("agent_team_worker_turns", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
    });
  }

  /** Sends a steering instruction to an active Agent Worker. */
  agentTeamWorkerSteer(
    params: AgentTeamWorkerSteerParams,
  ): Promise<AgentTeamWorkerSummary> {
    return this.request("agent_team_worker_steer", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
      text: params.text,
    });
  }

  /** Sends a follow-up prompt to a finished Agent Worker. */
  agentTeamWorkerFollowup(
    params: AgentTeamWorkerFollowupParams,
  ): Promise<AgentTeamWorkerSummary> {
    return this.request("agent_team_worker_followup", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
      text: params.text,
    });
  }

  /** Cancels an active or queued Agent Worker. */
  agentTeamWorkerCancel(
    params: AgentTeamWorkerCancelParams,
  ): Promise<AgentTeamWorkerSummary> {
    return this.request("agent_team_worker_cancel", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
    });
  }

  /** Retries a finished Agent Worker with optional overrides. */
  agentTeamWorkerRetry(
    params: AgentTeamWorkerRetryParams,
  ): Promise<AgentTeamWorkerSummary> {
    return this.request("agent_team_worker_retry", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
      provider: params.provider ?? null,
      model: params.model ?? null,
      reasoning_effort: params.reasoning_effort ?? null,
    });
  }

  /** Hands an Agent Worker's result back to the Main Session. */
  agentTeamWorkerHandoff(
    params: AgentTeamWorkerHandoffParams,
  ): Promise<AgentTeamWorkerSummary> {
    return this.request("agent_team_worker_handoff", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
      note: params.note ?? null,
    });
  }

  /** Merges an isolated Agent Worker worktree back into the workspace. */
  agentTeamWorktreeMerge(
    params: AgentTeamWorktreeMergeParams,
  ): Promise<AgentTeamWorktreeMergeResult> {
    return this.request("agent_team_worktree_merge", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
    });
  }

  /** Discards an isolated Agent Worker worktree. */
  agentTeamWorktreeDiscard(
    params: AgentTeamWorktreeDiscardParams,
  ): Promise<AgentTeamWorkerSummary> {
    return this.request("agent_team_worktree_discard", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
    });
  }

  /** Answers one pending escalation decision of an Agent Worker. */
  agentTeamWorkerReplyDecision(
    params: AgentTeamWorkerReplyDecisionParams,
  ): Promise<AgentTeamWorkerReplyDecisionResult> {
    return this.request("agent_team_worker_reply_decision", {
      thread_id: params.thread_id,
      worker_id: params.worker_id,
      decision_id: params.decision_id ?? null,
      text: params.text,
    });
  }

  /** Lists the progress and decision events of one thread's Agent Workers. */
  agentTeamWorkerListEvents(
    params: AgentTeamWorkerListEventsParams,
  ): Promise<AgentTeamWorkerListEventsResult> {
    return this.request("agent_team_worker_list_events", {
      thread_id: params.thread_id,
      worker_id: params.worker_id ?? null,
      after_created_at: params.after_created_at ?? null,
      limit: params.limit ?? null,
    });
  }

  /** Updates the global Agent Team scheduling and review policy. */
  agentTeamPolicyUpdate(
    params: AgentTeamPolicyUpdateParams,
  ): Promise<{ policy: AgentTeamPolicy }> {
    return this.request("agent_team_policy_update", {
      max_concurrency: params.max_concurrency ?? null,
      auto_merge_if_clean: params.auto_merge_if_clean ?? null,
      review_rounds_limit: params.review_rounds_limit ?? null,
      auto_feedback_to_lead: params.auto_feedback_to_lead ?? null,
    });
  }

  /** Lists the built-in and custom Agent Team playbooks. */
  agentTeamPlaybookList(
    _params: AgentTeamPlaybookListParams = {},
  ): Promise<AgentTeamPlaybookListResult> {
    return this.request("agent_team_playbook_list", {});
  }

  /** Lists the playbook runs attached to one thread. */
  agentTeamPlaybookRunList(
    params: AgentTeamPlaybookRunListParams,
  ): Promise<AgentTeamPlaybookRunListResult> {
    return this.request("agent_team_playbook_run_list", {
      thread_id: params.thread_id,
    });
  }

  /** Starts one Agent Team playbook run on a thread. */
  agentTeamPlaybookRunStart(
    params: AgentTeamPlaybookRunStartParams,
  ): Promise<AgentTeamPlaybookRunStartResult> {
    return this.request("agent_team_playbook_run_start", {
      thread_id: params.thread_id,
      playbook_id: params.playbook_id,
      parent_turn_id: params.parent_turn_id ?? null,
      goal: params.goal ?? null,
      permission_mode: params.permission_mode ?? null,
    });
  }

  /** Advances one playbook stage or confirms its current human gate. */
  agentTeamPlaybookRunAdvance(
    params: AgentTeamPlaybookRunAdvanceParams,
  ): Promise<AgentTeamPlaybookRunAdvanceResult> {
    return this.request("agent_team_playbook_run_advance", {
      thread_id: params.thread_id,
      playbook_run_id: params.playbook_run_id,
      note: params.note ?? null,
    });
  }

  /** Cancels one Agent Team playbook run. */
  agentTeamPlaybookRunCancel(
    params: AgentTeamPlaybookRunCancelParams,
  ): Promise<AgentTeamPlaybookRunCancelResult> {
    return this.request("agent_team_playbook_run_cancel", {
      thread_id: params.thread_id,
      playbook_run_id: params.playbook_run_id,
    });
  }

  /** Promotes a standard thread into orchestrator mode. */
  threadPromoteToOrchestrator(
    params: ThreadPromoteToOrchestratorParams,
  ): Promise<ThreadPromoteToOrchestratorResult> {
    return this.request("thread_promote_to_orchestrator", {
      thread_id: params.thread_id,
      provider: params.provider ?? null,
      model: params.model ?? null,
      reasoning_effort: params.reasoning_effort ?? null,
      message: params.message ?? null,
      start_workflow: params.start_workflow ?? null,
    });
  }

  /** Switches one thread between collaboration modes. */
  threadSetTeamMode(
    params: ThreadSetTeamModeParams,
  ): Promise<ThreadSetTeamModeResult> {
    return this.request("thread_set_team_mode", {
      thread_id: params.thread_id,
      mode: params.mode,
    });
  }

  /** Lists the persisted artifacts of one generic thread. */
  threadArtifactList(threadId: string): Promise<ThreadArtifactListResult> {
    return this.request("thread_artifact_list", { thread_id: threadId });
  }

  /** Creates or updates one persisted artifact of a generic thread. */
  threadArtifactUpsert(
    params: ThreadArtifactUpsertParams,
  ): Promise<ThreadArtifactUpsertResult> {
    return this.request("thread_artifact_upsert", {
      thread_id: params.thread_id,
      artifact_id: params.artifact_id ?? null,
      path: params.path,
      title: params.title,
      kind: params.kind,
      source: params.source,
      source_worker_id: params.source_worker_id ?? null,
      pinned: params.pinned,
    });
  }

  /** Changes the pinned flag of one persisted thread artifact. */
  threadArtifactSetPinned(
    params: ThreadArtifactSetPinnedParams,
  ): Promise<ThreadArtifactSetPinnedResult> {
    return this.request("thread_artifact_set_pinned", {
      thread_id: params.thread_id,
      artifact_id: params.artifact_id,
      pinned: params.pinned,
    });
  }

  /** Deletes one persisted thread artifact. */
  threadArtifactDelete(
    params: ThreadArtifactDeleteParams,
  ): Promise<ThreadArtifactDeleteResult> {
    return this.request("thread_artifact_delete", {
      thread_id: params.thread_id,
      artifact_id: params.artifact_id,
    });
  }

  /** Renames a thread and locks the new title against automatic generation. */
  renameThread(threadId: string, title: string): Promise<Thread> {
    return this.request<Thread>("thread_rename", {
      thread_id: threadId,
      title,
    });
  }

  /** Rewrites the text and attachments of one still-queued turn. */
  editQueuedTurn(
    threadId: string,
    turnId: string,
    message: UserMessage,
  ): Promise<Turn> {
    return this.request("queued_turn_edit", {
      thread_id: threadId,
      turn_id: turnId,
      message,
    });
  }

  /** Reorders a thread's queue and returns the densified queue. */
  reorderQueuedTurns(
    threadId: string,
    orderedTurnIds: string[],
    commandId?: string,
  ): Promise<QueueReorderResult> {
    return this.request(
      "queued_turn_reorder",
      { thread_id: threadId, ordered_turn_ids: orderedTurnIds },
      commandId,
    );
  }

  /** Promotes a queued turn into the active turn or the steer slot. */
  promoteQueuedTurn(
    threadId: string,
    turnId: string,
  ): Promise<PromoteToSteerResult> {
    return this.request("queued_turn_promote_to_steer", {
      thread_id: threadId,
      turn_id: turnId,
    });
  }

  /** Merges a workspace branch back into its target branch. */
  mergeWorkspace(
    projectId: string,
    workspaceId: string,
    mergeTargetBranch?: string | null,
  ): Promise<WorkspaceMergeResult> {
    return this.request("workspace_merge", {
      project_id: projectId,
      workspace_id: workspaceId,
      merge_target_branch: mergeTargetBranch ?? null,
    });
  }

  /** Removes a workspace and cancels the approvals it still held. */
  cleanWorkspace(
    projectId: string,
    workspaceId: string,
    force = false,
  ): Promise<WorkspaceCleanResult> {
    return this.request("workspace_clean", {
      project_id: projectId,
      workspace_id: workspaceId,
      force,
    });
  }

  /** Clears a recorded merge conflict mark from a workspace. */
  dismissMergeConflict(
    projectId: string,
    workspaceId: string,
  ): Promise<Workspace> {
    return this.request<Workspace>("workspace_dismiss_merge_conflict", {
      project_id: projectId,
      workspace_id: workspaceId,
    });
  }

  /** Restores a cleaned workspace's checkout so the thread can continue. */
  reopenWorkspace(
    projectId: string,
    workspaceId: string,
  ): Promise<WorkspaceReopenResult> {
    return this.request("workspace_reopen", {
      project_id: projectId,
      workspace_id: workspaceId,
    });
  }

  /** Restores files and/or conversation up to a checkpoint. */
  restoreCheckpoint(params: {
    threadId: string;
    targetTurnId: string;
    restoreMode: RestoreMode;
    checkpointId?: string | null;
    confirmSkippedFiles?: boolean;
  }): Promise<CheckpointRestoreResult> {
    return this.request("checkpoint_restore", {
      thread_id: params.threadId,
      target_turn_id: params.targetTurnId,
      restore_mode: params.restoreMode,
      checkpoint_id: params.checkpointId ?? null,
      confirm_skipped_files: params.confirmSkippedFiles ?? false,
    });
  }

  /** Undoes the latest rollback of a thread. */
  undoCheckpointRestore(threadId: string): Promise<CheckpointUndoResult> {
    return this.request("checkpoint_undo_restore", { thread_id: threadId });
  }

  /** Runs a workspace Quick Action, possibly returning an approval request. */
  runQuickAction(params: {
    projectId: string;
    workspaceId: string;
    actionId: string;
    threadId?: string | null;
  }): Promise<QuickActionRunResult> {
    return this.request("quick_action_run", {
      project_id: params.projectId,
      workspace_id: params.workspaceId,
      action_id: params.actionId,
      thread_id: params.threadId ?? null,
    });
  }

  /**
   * Answers a pending tool approval for a thread. A full decision is forwarded
   * to the wire unchanged, while the `approve`/`reject` shorthand maps to an
   * approved or denied decision that modifies nothing and returns no answer.
   */
  respondApproval(
    threadId: string,
    approvalId: string,
    decision: "approve" | "reject" | ApprovalDecision,
  ): Promise<unknown> {
    return this.request("approval_respond", {
      thread_id: threadId,
      approval_id: approvalId,
      decision:
        typeof decision === "string"
          ? {
              outcome: decision === "approve" ? "approved" : "denied",
              modified_input: null,
              answer: null,
            }
          : decision,
    });
  }

  /** Answers a persisted Quick Action approval request. */
  respondActionApproval(
    approvalId: string,
    outcome: ActionApprovalOutcome,
  ): Promise<ActionApprovalRespondResult> {
    return this.request("action_approval_respond", {
      approval_id: approvalId,
      outcome,
    });
  }

  private protocols(): string[] {
    return this.token ? [SUBPROTOCOL, `auth.${this.token}`] : [SUBPROTOCOL];
  }

  private takeRequestId(): number {
    const id = this.nextRequestId;
    this.nextRequestId += 1;
    return id;
  }

  private open(): Promise<HostDescriptor> {
    let socket: RpcSocket;
    try {
      socket = this.makeSocket(this.url, this.protocols());
    } catch (cause) {
      return Promise.reject(errorOf(cause));
    }
    // Keep one socket authoritative: retire the previous socket, including its
    // in-flight handshake and requests, before installing the replacement.
    if (this.socket) {
      this.rejectHandshake(new Error("connection replaced"));
      this.rejectPending(new Error("connection replaced"));
    }
    this.closeSocket();
    this.socket = socket;
    return new Promise<HostDescriptor>((resolve, reject) => {
      this.handshake = { resolve, reject };
      socket.onopen = () => {
        this.sendHello(socket);
      };
      socket.onmessage = (frame) => {
        this.handleMessage(socket, frame);
      };
      socket.onclose = () => {
        this.handleClose(socket);
      };
      socket.onerror = () => {
        // A failing socket always emits `close` afterwards; reconnect there.
      };
    });
  }

  private sendHello(socket: RpcSocket): void {
    if (socket !== this.socket || !this.handshake) {
      return;
    }
    const id = this.takeRequestId();
    this.helloId = id;
    const params: HelloParams = {
      client_name: CLIENT_NAME,
      protocol_version: PROTOCOL_VERSION,
      min_compatible_protocol: MIN_COMPATIBLE_PROTOCOL,
    };
    try {
      socket.send(
        JSON.stringify({ jsonrpc: "2.0", id, method: "session.hello", params }),
      );
    } catch (cause) {
      this.failHandshake(errorOf(cause));
    }
  }

  private handleMessage(socket: RpcSocket, frame: unknown): void {
    if (socket !== this.socket) {
      return;
    }
    const data = framePayload(frame);
    if (typeof data !== "string") {
      // Binary frames carry no JSON-RPC payload and must not break the loop.
      return;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(data);
    } catch {
      return;
    }
    if (!isRecord(parsed)) {
      return;
    }
    if (parsed.method === "braid.event") {
      this.handleEventFrame(parsed);
      return;
    }
    const { id } = parsed;
    if (typeof id !== "number" && typeof id !== "string") {
      return;
    }
    if (isRecord(parsed.error)) {
      this.handleErrorFrame(id, parsed.error);
      return;
    }
    if ("result" in parsed) {
      this.handleResultFrame(id, parsed.result);
    }
  }

  private handleEventFrame(raw: Record<string, unknown>): void {
    const { seq, stream_id: streamId, event } = raw;
    if (
      typeof seq !== "number" ||
      typeof streamId !== "string" ||
      !isRecord(event)
    ) {
      return;
    }
    if (typeof event.type !== "string") {
      return;
    }
    const hookEventId =
      typeof raw.hook_event_id === "string" && raw.hook_event_id.length > 0
        ? raw.hook_event_id
        : null;
    const frame: BraidEventFrame = {
      jsonrpc: typeof raw.jsonrpc === "string" ? raw.jsonrpc : "2.0",
      method: "braid.event",
      seq,
      stream_id: streamId,
      event: event as ServerEvent,
      ...(hookEventId === null ? {} : { hook_event_id: hookEventId }),
    };
    for (const listener of this.eventListeners) {
      try {
        listener(frame);
      } catch {
        // A failing event listener must not break the socket loop or starve resync.
      }
    }
    if (frame.event.type === "thread_resync_required") {
      for (const listener of this.resyncListeners) {
        try {
          listener(frame.event.thread_id);
        } catch {
          // A failing resync listener must not block sibling listeners.
        }
      }
    }
  }

  private handleResultFrame(id: RpcId, result: unknown): void {
    if (this.helloId === id) {
      this.completeHello(result);
      return;
    }
    const key = typeof id === "number" ? id : Number(id);
    const pending = this.pending.get(key);
    if (!pending) {
      return;
    }
    this.pending.delete(key);
    pending.resolve(result);
  }

  private handleErrorFrame(id: RpcId, rawError: Record<string, unknown>): void {
    const error = new RpcCommandError(toRpcError(rawError));
    if (this.helloId === id) {
      this.failHandshake(error);
      return;
    }
    const key = typeof id === "number" ? id : Number(id);
    const pending = this.pending.get(key);
    if (!pending) {
      return;
    }
    this.pending.delete(key);
    pending.reject(error);
  }

  private completeHello(result: unknown): void {
    const handshake = this.handshake;
    if (!handshake) {
      return;
    }
    const hello = toHelloResult(result);
    if (!hello) {
      this.failHandshake(
        new Error("host returned an invalid session.hello result"),
      );
      return;
    }
    if (
      hello.host.min_compatible_protocol > PROTOCOL_VERSION ||
      hello.host.protocol_version < MIN_COMPATIBLE_PROTOCOL
    ) {
      // Version skew is fatal for this host: block the connection, do not retry.
      this.suppressReconnect = true;
      this.setStatus("incompatible");
      this.failHandshake(
        new Error(
          `host ${hello.host.host_id} speaks protocol ${hello.host.protocol_version} (minimum ${hello.host.min_compatible_protocol}); client speaks protocol ${PROTOCOL_VERSION} (minimum ${MIN_COMPATIBLE_PROTOCOL})`,
        ),
      );
      return;
    }
    const reconnected = this.reconnecting;
    this.reconnecting = false;
    this.handshake = undefined;
    this.helloId = undefined;
    this.descriptor = hello.host;
    this.sessionId = hello.session_id;
    this.setStatus("connected");
    handshake.resolve(hello.host);
    if (reconnected) {
      try {
        this.onReconnectCallback?.();
      } catch {
        // A failing listener must not break the socket loop.
      }
    }
  }

  private failHandshake(error: Error): void {
    this.rejectHandshake(error);
    this.closeSocket();
    if (!this.closed && !this.suppressReconnect) {
      this.setStatus("reconnecting");
      this.scheduleReconnect();
    }
  }

  private rejectHandshake(error: Error): void {
    const handshake = this.handshake;
    this.handshake = undefined;
    this.helloId = undefined;
    handshake?.reject(error);
  }

  private handleClose(socket: RpcSocket): void {
    if (this.socket !== socket) {
      return;
    }
    this.socket = undefined;
    this.rejectHandshake(new Error("connection closed during session.hello"));
    this.rejectPending(new Error("connection closed"));
    if (this.closed) {
      this.setStatus("closed");
      return;
    }
    if (this.suppressReconnect) {
      return;
    }
    this.setStatus("reconnecting");
    this.scheduleReconnect();
  }

  private scheduleReconnect(): void {
    if (this.reconnectTimer !== undefined) {
      return;
    }
    const attempt = this.reconnectAttempt;
    this.reconnectAttempt += 1;
    const delay = Math.min(
      this.baseReconnectDelayMs * 2 ** attempt,
      this.maxReconnectDelayMs,
    );
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = undefined;
      if (this.closed) {
        return;
      }
      // A live connection already owns the socket; reconnecting would tear down
      // a healthy connection that the app has subscribed to.
      if (this.socket?.readyState === SOCKET_OPEN && this.descriptor) {
        return;
      }
      // A manual connect owns the connection while it is in flight; keep checking
      // back instead of opening a second socket, so a hung attempt cannot stall
      // reconnect forever.
      if (this.connecting) {
        this.scheduleReconnect();
        return;
      }
      this.reconnecting = true;
      this.open().catch(() => {
        if (!this.closed && !this.suppressReconnect) {
          this.scheduleReconnect();
        }
      });
    }, delay);
  }

  private cancelReconnect(): void {
    if (this.reconnectTimer !== undefined) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = undefined;
    }
  }

  private setStatus(status: RpcConnectionStatus): void {
    if (this.connectionStatus === status) {
      return;
    }
    this.connectionStatus = status;
    for (const listener of this.statusListeners) {
      try {
        listener(status);
      } catch {
        // A failing listener must not break the socket loop.
      }
    }
  }

  private closeSocket(): void {
    const socket = this.socket;
    this.socket = undefined;
    socket?.close();
  }

  private rejectPending(error: Error): void {
    for (const pending of this.pending.values()) {
      pending.reject(error);
    }
    this.pending.clear();
  }
}
