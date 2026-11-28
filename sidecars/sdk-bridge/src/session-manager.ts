import type { TurnEvent, TurnParams } from "./protocol";

/**
 * Options handed to one SDK query. Kept structural so the sidecar does not
 * mirror the SDK declaration set; `index.ts` narrows it once at the SDK
 * boundary.
 */
export type QueryOptions = Record<string, unknown>;

export interface QueryParams {
  prompt: string;
  options: QueryOptions;
}

/** Starts one SDK query and returns its message stream. */
export type QueryFn = (params: QueryParams) => AsyncIterable<unknown>;

export type TurnEmitter = (event: TurnEvent) => void;

export interface SessionManagerOptions {
  /** Host Claude Code executable, used unless a turn opts into the bundled CLI. */
  claudePath?: string;
  /** Builds the in-process MCP server registered with every query. */
  createMcpServer: () => unknown;
  queryFn: QueryFn;
  /** Registry key of the injected MCP server; defaults to `braid`. */
  mcpServerName?: string;
}

const DEFAULT_MCP_SERVER_NAME = "braid";

/**
 * Runs individual turns against the Claude Agent SDK.
 *
 * The sidecar is shared by concurrent turns, so isolation is per turn: each
 * turn owns one `AbortController`, each query receives its own option object
 * with its own `cwd`, `env` copy and MCP server registration, and cancellation
 * only aborts that controller. The process group is never signalled, because
 * every turn shares this process.
 */
export class SessionManager {
  private readonly options: SessionManagerOptions;
  private readonly activeTurns = new Map<string, AbortController>();

  constructor(options: SessionManagerOptions) {
    this.options = options;
  }

  /** Runs one turn to completion, reporting its outcome through `emit`. */
  async startTurn(params: TurnParams, emit: TurnEmitter): Promise<void> {
    if (this.activeTurns.has(params.turn_id)) {
      throw new Error(`turn ${params.turn_id} is already running`);
    }
    const controller = new AbortController();
    this.activeTurns.set(params.turn_id, controller);
    try {
      const stream = this.options.queryFn({
        prompt: params.prompt,
        options: this.buildQueryOptions(params, controller),
      });
      for await (const message of stream) {
        if (controller.signal.aborted) break;
        for (const event of mapSdkMessage(message, params.turn_id)) {
          if (controller.signal.aborted) break;
          emit(event);
          if (event.type === "turn.completed" || event.type === "turn.failed")
            return;
        }
      }
    } catch (error) {
      emit(
        controller.signal.aborted
          ? { type: "turn.cancelled", turn_id: params.turn_id }
          : {
              type: "turn.failed",
              turn_id: params.turn_id,
              message: errorMessage(error),
            },
      );
      return;
    } finally {
      if (this.activeTurns.get(params.turn_id) === controller) {
        this.activeTurns.delete(params.turn_id);
      }
    }
    if (controller.signal.aborted) {
      emit({ type: "turn.cancelled", turn_id: params.turn_id });
    }
  }

  /** Aborts one running turn; returns false when no such turn is active. */
  cancel(turnId: string): boolean {
    const controller = this.activeTurns.get(turnId);
    if (!controller) return false;
    controller.abort();
    return true;
  }

  private buildQueryOptions(
    params: TurnParams,
    controller: AbortController,
  ): QueryOptions {
    const options: QueryOptions = {
      cwd: params.cwd,
      env: { ...params.env },
      abortController: controller,
      includePartialMessages: true,
      sandbox: {
        autoAllowBashIfSandboxed: params.permission_mode === "full_access",
      },
      mcpServers: {
        [this.options.mcpServerName ?? DEFAULT_MCP_SERVER_NAME]:
          this.options.createMcpServer(),
      },
    };
    if (params.hooks) options.hooks = normalizeHooks(params.hooks);
    const claudePath = params.claude_path ?? this.options.claudePath;
    if (params.use_bundled_cli !== true && claudePath) {
      options.pathToClaudeCodeExecutable = claudePath;
    }
    return options;
  }
}

/** The SDK expects an array of callback matchers per hook event. */
function normalizeHooks(
  hooks: Record<string, unknown>,
): Record<string, unknown[]> {
  const normalized: Record<string, unknown[]> = {};
  for (const [event, matchers] of Object.entries(hooks)) {
    normalized[event] = Array.isArray(matchers) ? matchers : [matchers];
  }
  return normalized;
}

function mapSdkMessage(message: unknown, turnId: string): TurnEvent[] {
  const record = asRecord(message);
  if (!record) return [];

  if (record.type === "stream_event") {
    const event = mapStreamEvent(record.event, turnId);
    return event ? [event] : [];
  }

  if (record.type === "assistant") {
    return mapAssistantMessage(record.message, turnId);
  }

  if (record.type === "result") {
    const succeeded = record.subtype === "success" && record.is_error !== true;
    if (succeeded) return [{ type: "turn.completed", turn_id: turnId }];
    return [
      { type: "turn.failed", turn_id: turnId, message: resultFailure(record) },
    ];
  }

  return [];
}

function mapStreamEvent(event: unknown, turnId: string): TurnEvent | null {
  const record = asRecord(event);
  if (record?.type !== "content_block_delta") return null;
  const delta = asRecord(record.delta);
  if (!delta) return null;
  if (delta.type === "text_delta" && typeof delta.text === "string") {
    return { type: "text.delta", turn_id: turnId, text: delta.text };
  }
  if (delta.type === "thinking_delta" && typeof delta.thinking === "string") {
    return { type: "reasoning.delta", turn_id: turnId, text: delta.thinking };
  }
  return null;
}

/** Maps every text and thinking block of a complete assistant message. */
function mapAssistantMessage(message: unknown, turnId: string): TurnEvent[] {
  const record = asRecord(message);
  const content = record?.content;
  if (!Array.isArray(content)) return [];
  const events: TurnEvent[] = [];
  for (const block of content) {
    const entry = asRecord(block);
    if (!entry) continue;
    if (entry.type === "text" && typeof entry.text === "string") {
      events.push({ type: "text.delta", turn_id: turnId, text: entry.text });
    } else if (
      entry.type === "thinking" &&
      typeof entry.thinking === "string"
    ) {
      events.push({
        type: "reasoning.delta",
        turn_id: turnId,
        text: entry.thinking,
      });
    }
  }
  return events;
}

function resultFailure(record: Record<string, unknown>): string {
  const errors = record.errors;
  if (Array.isArray(errors) && errors.length > 0) {
    return errors.filter((entry) => typeof entry === "string").join("; ");
  }
  if (typeof record.subtype === "string") return record.subtype;
  return "sdk query failed";
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== "object" || value === null) return null;
  return value as Record<string, unknown>;
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  return "sdk query failed";
}
