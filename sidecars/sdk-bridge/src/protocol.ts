/**
 * Wire types shared by the NDJSON bridge and the turn session manager.
 *
 * The bridge speaks newline-delimited JSON-RPC 2.0 with the host, and streams
 * turn events as notification-shaped objects that carry `turn_id`.
 */

/** Permission posture the host requests for a turn. */
export type TurnPermissionMode = "supervised" | "full_access";

/** One turn request: a prompt plus everything needed to run it in isolation. */
export interface TurnParams {
  turn_id: string;
  prompt: string;
  /** Working directory for the SDK query; never inherited from the sidecar. */
  cwd: string;
  permission_mode?: TurnPermissionMode;
  /** Environment overlay for the spawned CLI; never merged into `process.env`. */
  env?: Record<string, string | undefined>;
  /** Host Claude Code executable; overrides the manager default. */
  claude_path?: string;
  /** Run the CLI bundled with the sidecar instead of a host binary. */
  use_bundled_cli?: boolean;
  /** Hook registrations keyed by SDK hook event name. */
  hooks?: Record<string, unknown>;
  /** Host instruction appended to the SDK system prompt for a fresh provider session. */
  session_instructions?: string;
}

export interface TextDeltaEvent {
  type: "text.delta";
  turn_id: string;
  text: string;
  segment_id?: string;
}

export interface ReasoningDeltaEvent {
  type: "reasoning.delta";
  turn_id: string;
  text: string;
  segment_id?: string;
}

/** Token and cost accounting for a completed SDK turn. */
export interface TurnUsage {
  input_tokens: number;
  output_tokens: number;
  total_tokens: number;
  cost_usd: number | null;
}

export interface TurnCompletedEvent {
  type: "turn.completed";
  turn_id: string;
  usage?: TurnUsage;
}

export interface TurnFailedEvent {
  type: "turn.failed";
  turn_id: string;
  message: string;
}

export interface TurnCancelledEvent {
  type: "turn.cancelled";
  turn_id: string;
}

/** A tool call the SDK wants to run and the host has to approve first. */
export interface PermissionRequestedEvent {
  type: "permission.requested";
  turn_id: string;
  /** Identifier the host echoes back in `permission.respond`. */
  request_id: JsonRpcId;
  tool_name: string;
  input: Record<string, unknown>;
}

/** A tool call the SDK reports as started. */
export interface ToolStartedEvent {
  type: "tool.started";
  turn_id: string;
  tool_call_id: string;
  name: string;
  input: Record<string, unknown>;
}

/** A tool call the SDK reports as finished with its provider evidence. */
export interface ToolCompletedEvent {
  type: "tool.completed";
  turn_id: string;
  tool_call_id: string;
  status: "completed" | "failed" | "cancelled";
  output_preview?: string;
  exit_code?: number;
  metadata?: Record<string, unknown>;
}

/** Interaction capabilities a native child run reports to the host. */
export interface SubagentCapabilities {
  native_child_events?: boolean;
  steer?: boolean;
  cancel?: boolean;
  child_approval?: boolean;
  session_fork?: boolean;
}

/** A provider-native child run launched by a parent tool call. */
export interface SubagentStartedEvent {
  type: "subagent.started";
  turn_id: string;
  subagent_id: string;
  /** Identifier of the parent tool call that launched the child. */
  parent_tool_use_id: string;
  title: string;
  prompt: string;
  capabilities?: SubagentCapabilities;
}

/** A newer short progress line of one child run. */
export interface SubagentProgressEvent {
  type: "subagent.progress";
  turn_id: string;
  subagent_id: string;
  progress: string;
}

/** One bounded evidence item streamed by a child run. */
export interface SubagentDeltaEvent {
  type: "subagent.delta";
  turn_id: string;
  subagent_id: string;
  kind: "reasoning" | "message" | "tool";
  text: string;
  /** Present for a tool item: the child tool call it describes. */
  tool_call_id?: string;
  /** Present for a tool item: the tool name. */
  name?: string;
  /** Present for a completed child tool item. */
  status?: "completed" | "failed" | "cancelled";
  output_preview?: string;
}

/** Braid status of one provider-native background task. */
export type BackgroundJobStatus =
  | "running"
  | "completed"
  | "failed"
  | "cancelled";

/**
 * A shell task the SDK runs on its own, keyed by the tool call that launched it.
 *
 * The SDK publishes the task lifecycle separately from the launching tool result, so a backgrounded
 * shell keeps its host task open until the frame that reports the task's terminal status.
 */
export interface BackgroundJobUpdatedEvent {
  type: "background.job.updated";
  turn_id: string;
  /** Braid task id: the `tool_use` id of the launching shell tool call. */
  job_id: string;
  status: BackgroundJobStatus;
}

/** A child run that reached its terminal state. */
export interface SubagentCompletedEvent {
  type: "subagent.completed";
  turn_id: string;
  subagent_id: string;
  status: "completed" | "failed" | "cancelled";
  result_preview?: string;
  error_code?: string;
}

/** Every event a turn can stream back to the host. */
export type TurnEvent =
  | TextDeltaEvent
  | ReasoningDeltaEvent
  | ToolStartedEvent
  | ToolCompletedEvent
  | SubagentStartedEvent
  | SubagentProgressEvent
  | SubagentDeltaEvent
  | SubagentCompletedEvent
  | BackgroundJobUpdatedEvent
  | TurnCompletedEvent
  | TurnFailedEvent
  | TurnCancelledEvent
  | PermissionRequestedEvent;

/** JSON-RPC allows numeric and string request identifiers. */
export type JsonRpcId = number | string;

export interface JsonRpcRequest {
  jsonrpc: "2.0";
  id?: JsonRpcId;
  method: string;
  params?: unknown;
}

export interface JsonRpcErrorObject {
  code: number;
  message: string;
}

export interface JsonRpcResponse {
  jsonrpc: "2.0";
  id: JsonRpcId | null;
  result?: unknown;
  error?: JsonRpcErrorObject;
}

export interface TurnCancelParams {
  turn_id: string;
}

/** Host request to stop one background task of a turn. */
export interface BackgroundTaskCancelParams {
  turn_id: string;
  /** Braid task id of the background task. */
  task_id: string;
}

/** Host answer to one `permission.requested` notification. */
export interface PermissionRespondParams {
  turn_id: string;
  request_id: JsonRpcId;
  behavior: "allow" | "deny";
  /** Replacement tool input used when the host approves with edits. */
  updated_input?: Record<string, unknown>;
  /** Ordered selected values per question, in question order. */
  answers?: string[][];
}

export interface TurnStartResult {
  accepted: true;
  turn_id: string;
}

export interface TurnCancelResult {
  cancelled: boolean;
}

/** Outcome of one `background_task.cancel` request. */
export interface BackgroundTaskCancelResult {
  cancelled: boolean;
}

export const JSON_RPC_PARSE_ERROR = -32700;
export const JSON_RPC_INVALID_REQUEST = -32600;
export const JSON_RPC_METHOD_NOT_FOUND = -32601;
