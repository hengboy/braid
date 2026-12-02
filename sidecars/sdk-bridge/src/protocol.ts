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
}

export interface TextDeltaEvent {
  type: "text.delta";
  turn_id: string;
  text: string;
}

export interface ReasoningDeltaEvent {
  type: "reasoning.delta";
  turn_id: string;
  text: string;
}

export interface TurnCompletedEvent {
  type: "turn.completed";
  turn_id: string;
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

/** Every event a turn can stream back to the host. */
export type TurnEvent =
  | TextDeltaEvent
  | ReasoningDeltaEvent
  | ToolStartedEvent
  | ToolCompletedEvent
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

/** Host answer to one `permission.requested` notification. */
export interface PermissionRespondParams {
  turn_id: string;
  request_id: JsonRpcId;
  behavior: "allow" | "deny";
  /** Replacement tool input used when the host approves with edits. */
  updated_input?: Record<string, unknown>;
}

export interface TurnStartResult {
  accepted: true;
  turn_id: string;
}

export interface TurnCancelResult {
  cancelled: boolean;
}

export const JSON_RPC_PARSE_ERROR = -32700;
export const JSON_RPC_INVALID_REQUEST = -32600;
export const JSON_RPC_METHOD_NOT_FOUND = -32601;
