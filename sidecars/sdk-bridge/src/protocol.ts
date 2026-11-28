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

/** Every event a turn can stream back to the host. */
export type TurnEvent =
  | TextDeltaEvent
  | ReasoningDeltaEvent
  | TurnCompletedEvent
  | TurnFailedEvent
  | TurnCancelledEvent;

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
