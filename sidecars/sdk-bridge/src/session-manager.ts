import type {
  JsonRpcId,
  PermissionRequestedEvent,
  SubagentCompletedEvent,
  SubagentDeltaEvent,
  SubagentStartedEvent,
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

/** One native child run launched by a parent tool call. */
interface ChildRunState {
  id: string;
  parentToolUseId: string;
  completed: boolean;
}

/**
 * Tracks the native child runs of one turn.
 *
 * A child run is identified by the parent tool call that launched it, so its notifications map to a
 * stable id and its terminal state is published exactly once. A notification whose parent tool was
 * never seen on the stream is dropped rather than turned into a fabricated run.
 */
class SubagentTracker {
  private readonly runs = new Map<string, ChildRunState>();

  start(
    turnId: string,
    parentToolUseId: string,
    title: string,
    prompt: string,
  ): SubagentStartedEvent | null {
    if (!parentToolUseId || this.runs.has(parentToolUseId)) return null;
    const run: ChildRunState = {
      id: `task:${parentToolUseId}`,
      parentToolUseId,
      completed: false,
    };
    this.runs.set(parentToolUseId, run);
    return {
      type: "subagent.started",
      turn_id: turnId,
      subagent_id: run.id,
      parent_tool_use_id: parentToolUseId,
      title,
      prompt,
      capabilities: { native_child_events: true },
    };
  }

  get(parentToolUseId: string): ChildRunState | undefined {
    return this.runs.get(parentToolUseId);
  }

  /** Completes the run whose launching tool result just arrived, if still open. */
  completeForTool(
    turnId: string,
    toolUseId: string,
    resultPreview: string | undefined,
    failed: boolean,
  ): SubagentCompletedEvent | null {
    for (const run of this.runs.values()) {
      if (run.parentToolUseId !== toolUseId || run.completed) continue;
      run.completed = true;
      const event: SubagentCompletedEvent = {
        type: "subagent.completed",
        turn_id: turnId,
        subagent_id: run.id,
        status: failed ? "failed" : "completed",
      };
      if (resultPreview !== undefined) event.result_preview = resultPreview;
      return event;
    }
    return null;
  }

  /** Completes every still-open run when the turn ends without a tool result. */
  completeOpen(
    turnId: string,
    status: "completed" | "failed",
  ): SubagentCompletedEvent[] {
    const events: SubagentCompletedEvent[] = [];
    for (const run of this.runs.values()) {
      if (run.completed) continue;
      run.completed = true;
      events.push({
        type: "subagent.completed",
        turn_id: turnId,
        subagent_id: run.id,
        status,
      });
    }
    return events;
  }
}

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
    const tracker = new SubagentTracker();
    try {
      const stream = this.options.queryFn({
        prompt: params.prompt,
        options: this.buildQueryOptions(params, controller, emit),
      });
      for await (const message of stream) {
        if (controller.signal.aborted) break;
        for (const event of mapSdkMessage(message, params.turn_id, tracker)) {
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
   * `updatedInput` replays the original tool input. When `answers` is present
   * for an `AskUserQuestion` request, the original questions are replayed with
   * the ordered answers in the SDK's `updatedInput.answers` shape.
   */
  respondPermission(
    turnId: string,
    requestId: JsonRpcId,
    behavior: "allow" | "deny",
    updatedInput?: Record<string, unknown>,
    answers?: string[][],
  ): boolean {
    const key = String(requestId);
    const pending = this.pendingPermissions.get(key);
    if (!pending || pending.turnId !== turnId) return false;
    this.pendingPermissions.delete(key);
    if (behavior === "allow") {
      pending.resolve({
        behavior: "allow",
        updatedInput:
          updatedInput ??
          (answers
            ? questionUpdatedInput(pending.input, answers)
            : pending.input),
      });
    } else {
      pending.resolve(deniedPermission("Permission denied by the host"));
    }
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
    if (params.session_instructions?.trim()) {
      options.appendSystemPrompt = params.session_instructions;
    }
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

/**
 * Builds the SDK `updatedInput` for a clarifying-question answer.
 *
 * The SDK keys the map by each question's own text and accepts one label or,
 * for a multi-select question, an array. An answer that was not submitted
 * contributes no key instead of an invented one.
 */
function questionUpdatedInput(
  input: Record<string, unknown>,
  answers: string[][],
): Record<string, unknown> {
  const questions = Array.isArray(input.questions) ? input.questions : [];
  const mapped: Record<string, string | string[]> = {};
  questions.forEach((question, index) => {
    const group = answers[index];
    const selected = Array.isArray(group)
      ? group.filter(
          (value) => typeof value === "string" && value.trim() !== "",
        )
      : [];
    if (selected.length === 0) return;
    const record =
      question && typeof question === "object"
        ? (question as Record<string, unknown>)
        : {};
    const key = String(record.question ?? record.header ?? index);
    mapped[key] = record.multiSelect === true ? selected : selected[0];
  });
  return { ...input, answers: mapped };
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

function mapSdkMessage(
  message: unknown,
  turnId: string,
  tracker: SubagentTracker,
): TurnEvent[] {
  const record = asRecord(message);
  if (!record) return [];

  if (record.type === "stream_event") {
    return mapStreamEventRecord(record, turnId, tracker);
  }

  if (record.type === "assistant") {
    return mapAssistantMessage(record, turnId, tracker);
  }

  if (record.type === "user") {
    return mapUserMessage(record, turnId, tracker);
  }

  if (record.type === "result") {
    const succeeded = record.subtype === "success" && record.is_error !== true;
    if (succeeded) {
      return [
        ...tracker.completeOpen(turnId, "completed"),
        { type: "turn.completed", turn_id: turnId },
      ];
    }
    return [
      ...tracker.completeOpen(turnId, "failed"),
      { type: "turn.failed", turn_id: turnId, message: resultFailure(record) },
    ];
  }

  return [];
}

/** Reads the launching tool id of a message that belongs to a child run. */
function parentToolUseId(record: Record<string, unknown>): string | undefined {
  const value = record.parent_tool_use_id;
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

/** Maps a partial delta, routing a child message's delta onto its subagent run. */
function mapStreamEventRecord(
  record: Record<string, unknown>,
  turnId: string,
  tracker: SubagentTracker,
): TurnEvent[] {
  const event = mapStreamEvent(record.event, turnId);
  if (!event) return [];
  const parent = parentToolUseId(record);
  if (!parent) return [event];
  const run = tracker.get(parent);
  if (!run) return [];
  if (event.type === "text.delta") {
    return [
      {
        type: "subagent.delta",
        turn_id: turnId,
        subagent_id: run.id,
        kind: "message",
        text: event.text,
      },
    ];
  }
  if (event.type === "reasoning.delta") {
    return [
      {
        type: "subagent.delta",
        turn_id: turnId,
        subagent_id: run.id,
        kind: "reasoning",
        text: event.text,
      },
    ];
  }
  return [];
}

function mapStreamEvent(event: unknown, turnId: string): TurnEvent | null {
  const record = asRecord(event);
  if (record?.type !== "content_block_delta") return null;
  const delta = asRecord(record.delta);
  if (!delta) return null;
  const segmentId =
    typeof record.index === "number" ? `block:${record.index}` : undefined;
  if (delta.type === "text_delta" && typeof delta.text === "string") {
    return {
      type: "text.delta",
      turn_id: turnId,
      text: delta.text,
      ...(segmentId ? { segment_id: segmentId } : {}),
    };
  }
  if (delta.type === "thinking_delta" && typeof delta.thinking === "string") {
    return {
      type: "reasoning.delta",
      turn_id: turnId,
      text: delta.thinking,
      ...(segmentId ? { segment_id: segmentId } : {}),
    };
  }
  return null;
}

/** Maps every text and thinking block of a complete assistant message. */
function mapAssistantMessage(
  record: Record<string, unknown>,
  turnId: string,
  tracker: SubagentTracker,
): TurnEvent[] {
  const message = asRecord(record.message);
  const content = message?.content;
  if (!Array.isArray(content)) return [];
  const msgId = typeof message?.id === "string" ? message.id : "msg";
  const parent = parentToolUseId(record);
  const run = parent ? tracker.get(parent) : undefined;
  if (parent && !run) return [];
  const events: TurnEvent[] = [];
  for (let index = 0; index < content.length; index++) {
    const block = content[index];
    const entry = asRecord(block);
    if (!entry) continue;
    if (run) {
      pushChildBlock(events, run, entry, turnId);
      continue;
    }
    const segmentId = `${msgId}:${index}`;
    if (entry.type === "text" && typeof entry.text === "string") {
      events.push({
        type: "text.delta",
        turn_id: turnId,
        text: entry.text,
        segment_id: segmentId,
      });
    } else if (
      entry.type === "thinking" &&
      typeof entry.thinking === "string"
    ) {
      events.push({
        type: "reasoning.delta",
        turn_id: turnId,
        text: entry.thinking,
        segment_id: segmentId,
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
      const launch = taskLaunch(entry);
      if (launch) {
        const child = tracker.start(
          turnId,
          launch.toolCallId,
          launch.title,
          launch.prompt,
        );
        if (child) events.push(child);
      }
    }
  }
  return events;
}

/** Appends one child assistant block as a subagent item. */
function pushChildBlock(
  events: TurnEvent[],
  run: ChildRunState,
  entry: Record<string, unknown>,
  turnId: string,
): void {
  if (entry.type === "text" && typeof entry.text === "string") {
    events.push({
      type: "subagent.delta",
      turn_id: turnId,
      subagent_id: run.id,
      kind: "message",
      text: entry.text,
    });
    return;
  }
  if (entry.type === "thinking" && typeof entry.thinking === "string") {
    events.push({
      type: "subagent.delta",
      turn_id: turnId,
      subagent_id: run.id,
      kind: "reasoning",
      text: entry.thinking,
    });
    return;
  }
  if (entry.type === "tool_use") {
    const toolCallId = typeof entry.id === "string" ? entry.id : "";
    const name = typeof entry.name === "string" ? entry.name : "tool";
    const delta: SubagentDeltaEvent = {
      type: "subagent.delta",
      turn_id: turnId,
      subagent_id: run.id,
      kind: "tool",
      text: toolText(name, entry.input),
      tool_call_id: toolCallId,
      name,
    };
    events.push(delta);
  }
}

/** Renders a child tool call as one bounded evidence line. */
function toolText(name: string, input: unknown): string {
  if (input === undefined || input === null) return name;
  if (typeof input === "object") return `${name} ${JSON.stringify(input)}`;
  return `${name} ${String(input)}`;
}

/** Reads a `Task` tool_use block as a native child launch. */
function taskLaunch(
  entry: Record<string, unknown>,
): { toolCallId: string; title: string; prompt: string } | null {
  if (entry.type !== "tool_use") return null;
  const name = entry.name;
  if (typeof name !== "string" || name.toLowerCase() !== "task") {
    return null;
  }
  const toolCallId = typeof entry.id === "string" ? entry.id : "";
  if (!toolCallId) return null;
  const input = asRecord(entry.input);
  const prompt = typeof input?.prompt === "string" ? input.prompt : "";
  const title =
    typeof input?.description === "string" && input.description.length > 0
      ? input.description
      : name;
  return { toolCallId, title, prompt };
}

/** Maps every tool result of a complete user message. */
function mapUserMessage(
  record: Record<string, unknown>,
  turnId: string,
  tracker: SubagentTracker,
): TurnEvent[] {
  const message = asRecord(record.message);
  const content = message?.content;
  if (!Array.isArray(content)) return [];
  const parent = parentToolUseId(record);
  const run = parent ? tracker.get(parent) : undefined;
  if (parent && !run) return [];
  const events: TurnEvent[] = [];
  for (const block of content) {
    const entry = asRecord(block);
    if (entry?.type !== "tool_result") continue;
    const toolUseId =
      typeof entry.tool_use_id === "string" ? entry.tool_use_id : "";
    const failed = entry.is_error === true;
    const preview = toolResultPreview(entry.content);
    if (run) {
      const delta: SubagentDeltaEvent = {
        type: "subagent.delta",
        turn_id: turnId,
        subagent_id: run.id,
        kind: "tool",
        text: preview ?? "",
        tool_call_id: toolUseId,
        status: failed ? "failed" : "completed",
      };
      if (preview !== undefined) delta.output_preview = preview;
      events.push(delta);
      continue;
    }
    const completed: ToolCompletedEvent = {
      type: "tool.completed",
      turn_id: turnId,
      tool_call_id: toolUseId,
      status: failed ? "failed" : "completed",
    };
    if (preview !== undefined) completed.output_preview = preview;
    if (typeof entry.exit_code === "number")
      completed.exit_code = entry.exit_code;
    const metadata = asRecord(entry.metadata);
    if (metadata) completed.metadata = metadata;
    events.push(completed);
    const childCompleted = tracker.completeForTool(
      turnId,
      toolUseId,
      preview,
      failed,
    );
    if (childCompleted) events.push(childCompleted);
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
