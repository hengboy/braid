import type {
  JsonRpcId,
  PermissionRequestedEvent,
  ToolCompletedEvent,
  ToolStartedEvent,
  TurnEvent,
  TurnParams,
} from "./protocol";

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

/** Outcome of one `canUseTool` callback, shaped like the SDK permission result. */
export type PermissionResult =
  | { behavior: "allow"; updatedInput: Record<string, unknown> }
  | { behavior: "deny"; message: string };

/** Callback handed to the SDK so a tool call can be approved per turn. */
export type CanUseToolFn = (
  toolName: string,
  input: Record<string, unknown>,
  options: { signal?: AbortSignal },
) => Promise<PermissionResult>;

interface PendingPermission {
  turnId: string;
  /** Original tool input, replayed when the host allows without edits. */
  input: Record<string, unknown>;
  resolve: (result: PermissionResult) => void;
}

const UNANSWERED_DENY_MESSAGE = "Turn ended before the permission was answered";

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
 * with its own `cwd`, `env` copy, MCP server registration and `canUseTool`
 * callback, and cancellation only aborts that controller. A supervised turn
 * parks tool calls as `permission.requested` events until the host answers
 * through `respondPermission`; an unattended request is denied when its turn
 * ends. The process group is never signalled, because every turn shares this
 * process.
 */
export class SessionManager {
  private readonly options: SessionManagerOptions;
  private readonly activeTurns = new Map<string, AbortController>();
  private readonly pendingPermissions = new Map<string, PendingPermission>();
  private permissionCounter = 0;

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
        options: this.buildQueryOptions(params, controller, emit),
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
      this.denyPendingPermissions(params.turn_id);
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

  /**
   * Answers one `permission.requested` notification.
   *
   * The request must belong to `turnId`; an unknown, foreign or already
   * answered request is left alone and reports `false`. An allow without
   * `updatedInput` replays the original tool input.
   */
  respondPermission(
    turnId: string,
    requestId: JsonRpcId,
    behavior: "allow" | "deny",
    updatedInput?: Record<string, unknown>,
  ): boolean {
    const key = String(requestId);
    const pending = this.pendingPermissions.get(key);
    if (!pending || pending.turnId !== turnId) return false;
    this.pendingPermissions.delete(key);
    pending.resolve(
      behavior === "allow"
        ? { behavior: "allow", updatedInput: updatedInput ?? pending.input }
        : deniedPermission("Permission denied by the host"),
    );
    return true;
  }

  private buildQueryOptions(
    params: TurnParams,
    controller: AbortController,
    emit: TurnEmitter,
  ): QueryOptions {
    const canUseTool: CanUseToolFn = (toolName, input, opts) =>
      params.permission_mode === "full_access"
        ? Promise.resolve({ behavior: "allow", updatedInput: input })
        : this.requestPermission(params.turn_id, toolName, input, opts, emit);
    const options: QueryOptions = {
      cwd: params.cwd,
      env: { ...params.env },
      abortController: controller,
      includePartialMessages: true,
      sandbox: {
        autoAllowBashIfSandboxed: params.permission_mode === "full_access",
      },
      canUseTool,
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

  /** Publishes one tool call and waits for the host to answer it. */
  private requestPermission(
    turnId: string,
    toolName: string,
    input: Record<string, unknown>,
    options: { signal?: AbortSignal },
    emit: TurnEmitter,
  ): Promise<PermissionResult> {
    if (options.signal?.aborted) {
      return Promise.resolve(deniedPermission(UNANSWERED_DENY_MESSAGE));
    }
    this.permissionCounter += 1;
    const requestId = `perm-${this.permissionCounter}`;
    return new Promise<PermissionResult>((resolve) => {
      this.pendingPermissions.set(requestId, { turnId, input, resolve });
      const event: PermissionRequestedEvent = {
        type: "permission.requested",
        turn_id: turnId,
        request_id: requestId,
        tool_name: toolName,
        input,
      };
      emit(event);
    });
  }

  /** Denies every request left unanswered by a finished turn. */
  private denyPendingPermissions(turnId: string): void {
    for (const [key, pending] of this.pendingPermissions) {
      if (pending.turnId !== turnId) continue;
      this.pendingPermissions.delete(key);
      pending.resolve(deniedPermission(UNANSWERED_DENY_MESSAGE));
    }
  }
}

function deniedPermission(message: string): PermissionResult {
  return { behavior: "deny", message };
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

  if (record.type === "user") {
    return mapUserMessage(record.message, turnId);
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
    } else if (entry.type === "tool_use") {
      const started: ToolStartedEvent = {
        type: "tool.started",
        turn_id: turnId,
        tool_call_id: typeof entry.id === "string" ? entry.id : "",
        name: typeof entry.name === "string" ? entry.name : "tool",
        input: asRecord(entry.input) ?? {},
      };
      events.push(started);
    }
  }
  return events;
}

/** Maps every tool result of a complete user message. */
function mapUserMessage(message: unknown, turnId: string): TurnEvent[] {
  const record = asRecord(message);
  const content = record?.content;
  if (!Array.isArray(content)) return [];
  const events: TurnEvent[] = [];
  for (const block of content) {
    const entry = asRecord(block);
    if (entry?.type !== "tool_result") continue;
    const completed: ToolCompletedEvent = {
      type: "tool.completed",
      turn_id: turnId,
      tool_call_id:
        typeof entry.tool_use_id === "string" ? entry.tool_use_id : "",
      status: entry.is_error === true ? "failed" : "completed",
    };
    const preview = toolResultPreview(entry.content);
    if (preview !== undefined) completed.output_preview = preview;
    if (typeof entry.exit_code === "number")
      completed.exit_code = entry.exit_code;
    const metadata = asRecord(entry.metadata);
    if (metadata) completed.metadata = metadata;
    events.push(completed);
  }
  return events;
}

/** Extracts selectable text from a tool result's string or text-block content. */
function toolResultPreview(content: unknown): string | undefined {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return undefined;
  const text = content
    .map((item) => {
      const entry = asRecord(item);
      return entry?.type === "text" && typeof entry.text === "string"
        ? entry.text
        : "";
    })
    .join("");
  return text.length > 0 ? text : undefined;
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
