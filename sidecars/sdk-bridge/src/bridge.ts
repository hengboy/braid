import type {
  BackgroundTaskCancelParams,
  JsonRpcId,
  JsonRpcRequest,
  PermissionRespondParams,
  TurnCancelParams,
  TurnParams,
} from "./protocol";
import { JSON_RPC_METHOD_NOT_FOUND, JSON_RPC_PARSE_ERROR } from "./protocol";
import type { TurnEmitter } from "./session-manager";
import { SessionManager } from "./session-manager";

export type {
  BackgroundJobStatus,
  BackgroundJobUpdatedEvent,
  BackgroundTaskCancelParams,
  BackgroundTaskCancelResult,
  JsonRpcErrorObject,
  JsonRpcId,
  JsonRpcRequest,
  JsonRpcResponse,
  PermissionRequestedEvent,
  PermissionRespondParams,
  TurnCancelParams,
  TurnEvent,
  TurnParams,
  TurnUsage,
} from "./protocol";
export type {
  CanUseToolFn,
  PermissionResult,
  QueryFn,
  SessionManagerOptions,
  TurnEmitter,
} from "./session-manager";
export { SessionManager };

export type LineWriter = (line: string) => void;

/**
 * Serves the NDJSON control protocol over `input` until it ends.
 *
 * Each input line is one JSON-RPC request. `turn.start` is acknowledged
 * immediately and its events stream as follow-up lines, `turn.cancel` reports
 * whether the turn was running, `background_task.cancel` reports whether one
 * background task of a turn was stopped, `permission.respond` answers the
 * `permission.requested` event it names, and unknown methods answer `-32601`
 * while echoing the original identifier type. The returned promise settles
 * after the input closes and every dispatched turn has finished.
 */
export async function createNdjsonBridge(
  manager: SessionManager,
  input: AsyncIterable<string | Uint8Array>,
  write: LineWriter,
): Promise<void> {
  const send = (payload: unknown) => {
    write(`${JSON.stringify(payload)}\n`);
  };
  const emit: TurnEmitter = (event) => {
    send(event);
  };
  const pending: Array<Promise<void>> = [];

  const dispatch = async (request: JsonRpcRequest): Promise<void> => {
    const respond = (result: unknown) => {
      if (request.id === undefined) return;
      send({ jsonrpc: "2.0", id: request.id, result });
    };
    if (request.method === "turn.start") {
      const params = request.params as TurnParams;
      const turn = manager.startTurn(params, emit);
      respond({ accepted: true, turn_id: params.turn_id });
      await turn;
      return;
    }
    if (request.method === "turn.cancel") {
      const params = (request.params ?? {}) as TurnCancelParams;
      respond({ cancelled: manager.cancel(params.turn_id) });
      return;
    }
    if (request.method === "background_task.cancel") {
      const params = (request.params ?? {}) as BackgroundTaskCancelParams;
      respond({
        cancelled: await manager.cancelBackgroundTask(
          params.turn_id,
          params.task_id,
        ),
      });
      return;
    }
    if (request.method === "permission.respond") {
      const params = (request.params ?? {}) as PermissionRespondParams;
      respond({
        resolved: manager.respondPermission(
          params.turn_id,
          params.request_id,
          params.behavior,
          params.updated_input,
          params.answers,
        ),
      });
      return;
    }
    if (request.id === undefined) return;
    const id: JsonRpcId = request.id;
    send({
      jsonrpc: "2.0",
      id,
      error: {
        code: JSON_RPC_METHOD_NOT_FOUND,
        message: `unknown method: ${request.method}`,
      },
    });
  };

  const handleLine = (line: string) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    let request: JsonRpcRequest;
    try {
      request = JSON.parse(trimmed) as JsonRpcRequest;
    } catch {
      send({
        jsonrpc: "2.0",
        id: null,
        error: { code: JSON_RPC_PARSE_ERROR, message: "parse error" },
      });
      return;
    }
    pending.push(dispatch(request));
  };

  const decoder = new TextDecoder();
  let buffer = "";
  for await (const chunk of input) {
    buffer +=
      typeof chunk === "string"
        ? chunk
        : decoder.decode(chunk, { stream: true });
    let newline = buffer.indexOf("\n");
    while (newline >= 0) {
      handleLine(buffer.slice(0, newline));
      buffer = buffer.slice(newline + 1);
      newline = buffer.indexOf("\n");
    }
  }
  handleLine(buffer);
  await Promise.allSettled(pending);
}
