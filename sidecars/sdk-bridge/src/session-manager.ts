import type {
  BackgroundJobStatus,
  ContextUsageEvent,
  JsonRpcId,
  PermissionRequestedEvent,
  SubagentCompletedEvent,
  SubagentDeltaEvent,
  SubagentStartedEvent,
  ToolCompletedEvent,
  ToolStartedEvent,
  TurnEvent,
  TurnParams,
  TurnUsage,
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

/**
 * Tracks the current context-window occupancy of one turn's main session.
 *
 * The SDK reports the window limit on a turn's `result` frame and the current
 * occupancy on each main `assistant` message. The window is cached per SDK
 * session and model in the shared map so a later turn can publish live
 * occupancy updates from its assistant frames before its own result arrives,
 * while switching models never reuses the previous model's limit. Values
 * missing a complete occupancy or a positive window are never published.
 */
class ContextUsageTracker {
  private sessionKey = "";
  private model: string | undefined;
  private lastUsed: number | undefined;
  private lastEmitted: { used: number; window: number } | undefined;

  constructor(private readonly windows: Map<string, number>) {}

  /** Records one main assistant message's occupancy and publishes it when its model's window is known. */
  observeAssistant(
    record: Record<string, unknown>,
    message: Record<string, unknown> | null,
    turnId: string,
  ): ContextUsageEvent | null {
    this.noteSession(record);
    if (typeof message?.model === "string" && message.model.length > 0) {
      this.model = message.model;
    }
    const used = contextUsedTokens(message?.usage);
    if (used === undefined) return null;
    this.lastUsed = used;
    return this.publish(turnId, used, this.cachedWindow(this.model));
  }

  /** Caches the result's window limit and publishes the turn's final occupancy. */
  observeResult(
    record: Record<string, unknown>,
    turnId: string,
  ): ContextUsageEvent | null {
    this.noteSession(record);
    const reported = resultContextWindow(record, this.model);
    if (reported !== undefined) {
      this.windows.set(
        windowCacheKey(this.sessionKey, reported.model),
        reported.window,
      );
    }
    const window = reported?.window ?? this.cachedWindow(this.model);
    const used = this.lastUsed ?? contextUsedTokens(record.usage);
    return this.publish(turnId, used, window);
  }

  private noteSession(record: Record<string, unknown>): void {
    const sessionId = record.session_id;
    if (typeof sessionId === "string" && sessionId.length > 0) {
      this.sessionKey = sessionId;
    }
  }

  private cachedWindow(model: string | undefined): number | undefined {
    if (!model) return undefined;
    return this.windows.get(windowCacheKey(this.sessionKey, model));
  }

  private publish(
    turnId: string,
    used: number | undefined,
    window: number | undefined,
  ): ContextUsageEvent | null {
    if (used === undefined || window === undefined || window <= 0) return null;
    if (this.lastEmitted?.used === used && this.lastEmitted.window === window) {
      return null;
    }
    this.lastEmitted = { used, window };
    return {
      type: "context.usage",
      turn_id: turnId,
      used_tokens: used,
      window_tokens: window,
    };
  }
}

/** The SDK `Query.stopTask` seam, kept structural for the injected query. */
export type StopTaskFn = (taskId: string) => Promise<void>;

/** SDK task type of a shell task; other task types are not background jobs. */
const SHELL_TASK_TYPE = "local_bash";

/** One shell task the SDK reported for a turn. */
interface TrackedTask {
  /** Braid-visible job id: the launching `tool_use` id, else the SDK task id. */
  jobId: string;
  /** SDK task id used by `stopTask`. */
  taskId: string;
  /** Whether the task runs in the background, where its lifecycle is provider-owned. */
  backgrounded: boolean;
  /** Last status published to the host. */
  status: BackgroundJobStatus;
  /** Whether any status was published, so a repeated start frame stays quiet. */
  published: boolean;
  /** Set once a terminal status was published; later frames are ignored. */
  terminal: boolean;
  /** Set once the host stop was handed to the SDK; it is no longer stoppable. */
  stopped: boolean;
}

/**
 * Tracks the shell tasks of one turn.
 *
 * The SDK names a task by `task_id` while Braid names the tool call that launched it by
 * `tool_use_id`, and only some frames carry both. The tracker keeps the pair, so a
 * `task_updated`/`task_notification` frame still maps onto the host tool task the operator already
 * sees, and a host Stop request (a `tool_use_id`) resolves the CLI task id to stop.
 */
class BackgroundTaskTracker {
  private readonly tasks = new Map<string, TrackedTask>();

  /** Registers one shell task and publishes it when it started in the background. */
  started(turnId: string, record: Record<string, unknown>): TurnEvent[] {
    const task = this.register(record);
    if (!task || task.published || !task.backgrounded) return [];
    return [this.publish(turnId, task, "running")];
  }

  /**
   * Applies a newer status or backgrounding change of a tracked shell task.
   *
   * A task that is still in the foreground publishes nothing: its launching tool call owns the host
   * task until the SDK moves it to the background.
   */
  updated(turnId: string, record: Record<string, unknown>): TurnEvent[] {
    const taskId = typeof record.task_id === "string" ? record.task_id : "";
    const task = this.tasks.get(taskId);
    if (!task || task.terminal) return [];
    const patch = asRecord(record.patch) ?? {};
    if (typeof patch.is_backgrounded === "boolean") {
      task.backgrounded = patch.is_backgrounded;
    }
    if (!task.backgrounded) return [];
    const raw =
      typeof record.status === "string" ? record.status : patch.status;
    const status = typeof raw === "string" ? taskStatus(raw) : task.status;
    if (!status || (task.published && status === task.status)) return [];
    return [this.publish(turnId, task, status)];
  }

  /** SDK task id of a still-running task, keyed by the Braid job id the host used. */
  stoppableTaskId(jobId: string): string | undefined {
    const task = this.tasks.get(jobId);
    if (!task || task.terminal || task.stopped) return undefined;
    return task.taskId;
  }

  /** Still-running, not-yet-stopped tasks deduplicated by their Braid job id. */
  runningTasks(): Array<{ jobId: string; taskId: string }> {
    const seen = new Set<string>();
    const running: Array<{ jobId: string; taskId: string }> = [];
    for (const task of this.tasks.values()) {
      if (task.terminal || task.stopped || seen.has(task.jobId)) continue;
      seen.add(task.jobId);
      running.push({ jobId: task.jobId, taskId: task.taskId });
    }
    return running;
  }

  /** Marks one task as handed to `stopTask` so repeated stops report it gone. */
  markStopped(jobId: string): void {
    const task = this.tasks.get(jobId);
    if (task) task.stopped = true;
  }

  private register(record: Record<string, unknown>): TrackedTask | null {
    if (record.task_type !== SHELL_TASK_TYPE) return null;
    const taskId = typeof record.task_id === "string" ? record.task_id : "";
    if (!taskId) return null;
    const toolUseId =
      typeof record.tool_use_id === "string" && record.tool_use_id.length > 0
        ? record.tool_use_id
        : undefined;
    const jobId = toolUseId ?? taskId;
    const existing = this.tasks.get(jobId);
    if (existing) return existing;
    const task: TrackedTask = {
      jobId,
      taskId,
      backgrounded: record.is_backgrounded === true,
      status: "running",
      published: false,
      terminal: false,
      stopped: false,
    };
    this.tasks.set(jobId, task);
    // Status frames carry only `task_id`, so the task stays reachable under both names.
    this.tasks.set(taskId, task);
    return task;
  }

  private publish(
    turnId: string,
    task: TrackedTask,
    status: BackgroundJobStatus,
  ): TurnEvent {
    task.published = true;
    task.status = status;
    task.terminal = status !== "running";
    return {
      type: "background.job.updated",
      turn_id: turnId,
      job_id: task.jobId,
      status,
    };
  }
}

/** Live control surface of one running turn. */
interface TurnRuntime {
  tasks: BackgroundTaskTracker;
  /** SDK `Query.stopTask`, absent when the injected stream is a plain generator. */
  stopTask: StopTaskFn | null;
}

/** One task kept stoppable after its turn's runtime was removed. */
interface RetainedTask {
  taskId: string;
  stopTask: StopTaskFn;
}

export interface SessionManagerOptions {
  /** Host Claude Code executable, used unless a turn opts into the bundled CLI. */
  claudePath?: string;
  /** Optional legacy in-process MCP server builder kept for embedders and tests. */
  createMcpServer?: () => unknown;
  queryFn: QueryFn;
  /** Registry key of the injected MCP server; defaults to `braid`. */
  mcpServerName?: string;
}

const DEFAULT_MCP_SERVER_NAME = "braid";
const BROWSER_MCP_SERVER_NAME = "braid-browser";
const RESTRICTED_DISALLOWED_TOOLS = [
  "Bash",
  "Edit",
  "Write",
  "Read",
  "Glob",
  "Grep",
  "NotebookEdit",
  "WebFetch",
  "WebSearch",
];

/**
 * Builds the host-forwarding `braid-browser` MCP server declaration for one
 * turn from its host environment overlay, or null when no scoped token was
 * injected. The host's loopback Streamable HTTP endpoint is preferred and the
 * `braid mcp` stdio proxy is the fallback; no browser tool is implemented in
 * this sidecar.
 */
export function browserMcpServer(
  env: Record<string, string | undefined>,
): Record<string, unknown> | null {
  const token = env.BRAID_BROWSER_TOKEN;
  if (!token) return null;
  const rawUrl = env.BRAID_HOST_URL;
  if (rawUrl) {
    const base = rawUrl.replace(/\/+$/u, "");
    return {
      type: "http",
      url: base.endsWith("/mcp") ? base : `${base}/mcp`,
      headers: { Authorization: `Bearer ${token}` },
    };
  }
  const serverEnv: Record<string, string> = {};
  for (const key of [
    "BRAID_HOST_URL",
    "BRAID_BROWSER_TOKEN",
    "BRAID_BROWSER_ACTOR",
    "BRAID_PROJECT_ID",
    "BRAID_BROWSER_SUBAGENT_ID",
    "BRAID_BROWSER_RESTRICTED",
    "BRAID_BROWSER_SESSION_IDS",
  ]) {
    const value = env[key];
    if (value !== undefined) serverEnv[key] = value;
  }
  return {
    type: "stdio",
    command: env.BRAID_BIN || "braid",
    args: ["mcp"],
    env: serverEnv,
  };
}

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
 *
 * Provider-native SDK hook callbacks (`options.hooks`) are provider
 * interception/decision callbacks (`PreToolUse`, `PermissionRequest`, ...).
 * They stay in the provider adapter layer and are never configured from the
 * host `hooks.toml`, which is observation-only, so the sidecar accepts no hook
 * registrations from the host. Host observation events come from the SDK's
 * normalized stream messages mapped below.
 */
export class SessionManager {
  private readonly options: SessionManagerOptions;
  private readonly activeTurns = new Map<string, AbortController>();
  private readonly runtimes = new Map<string, TurnRuntime>();
  /** Still-running background tasks of turns that already ended, keyed by turn then job id. */
  private readonly retainedTasks = new Map<string, Map<string, RetainedTask>>();
  private readonly pendingPermissions = new Map<string, PendingPermission>();
  /** Last reported context-window limit per SDK session id. */
  private readonly contextWindows = new Map<string, number>();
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
    const contextUsage = new ContextUsageTracker(this.contextWindows);
    const runtime: TurnRuntime = {
      tasks: new BackgroundTaskTracker(),
      stopTask: null,
    };
    this.runtimes.set(params.turn_id, runtime);
    let terminalEmitted = false;
    const handleEvent = (event: TurnEvent) => {
      if (terminalEmitted) {
        // A stream that outlives its terminal turn event may only publish the remaining
        // background task lifecycle; a second terminal or any other late event is ignored.
        if (event.type !== "background.job.updated") return;
        emit(event);
        if (event.status !== "running") {
          this.dropRetainedTask(params.turn_id, event.job_id);
        }
        return;
      }
      emit(event);
      if (
        event.type === "background.job.updated" &&
        event.status !== "running"
      ) {
        this.dropRetainedTask(params.turn_id, event.job_id);
      }
      if (event.type === "turn.completed" || event.type === "turn.failed") {
        terminalEmitted = true;
        this.retainRunningTasks(params.turn_id, runtime);
      }
    };
    try {
      const stream = this.options.queryFn({
        prompt: params.prompt,
        options: this.buildQueryOptions(params, controller, emit),
      });
      runtime.stopTask = queryStopTask(stream);
      for await (const message of stream) {
        if (controller.signal.aborted) break;
        for (const event of mapSdkMessage(
          message,
          params.turn_id,
          tracker,
          runtime.tasks,
          contextUsage,
        )) {
          if (controller.signal.aborted) break;
          handleEvent(event);
        }
      }
    } catch (error) {
      if (!terminalEmitted) {
        terminalEmitted = true;
        this.retainRunningTasks(params.turn_id, runtime);
        emit(
          controller.signal.aborted
            ? { type: "turn.cancelled", turn_id: params.turn_id }
            : {
                type: "turn.failed",
                turn_id: params.turn_id,
                message: errorMessage(error),
              },
        );
      }
      return;
    } finally {
      this.retainRunningTasks(params.turn_id, runtime);
      this.denyPendingPermissions(params.turn_id);
      if (this.runtimes.get(params.turn_id) === runtime) {
        this.runtimes.delete(params.turn_id);
      }
      if (this.activeTurns.get(params.turn_id) === controller) {
        this.activeTurns.delete(params.turn_id);
      }
    }
    if (!terminalEmitted && controller.signal.aborted) {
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
   * Stops one background task of a running or completed turn.
   *
   * `taskId` is the Braid task id (the launching `tool_use` id); its SDK task id is what the query
   * stops. A completed turn keeps its still-running tasks stoppable through the retained map, so
   * the host can cancel a task that outlived the turn. An unknown turn, an unknown task or an
   * already finished task reports `false` without raising, so the host can treat the task as no
   * longer stoppable.
   */
  async cancelBackgroundTask(turnId: string, taskId: string): Promise<boolean> {
    const runtime = this.runtimes.get(turnId);
    let target: { taskId: string; stopTask: StopTaskFn; live: boolean } | null =
      null;
    if (runtime?.stopTask) {
      const cliTaskId = runtime.tasks.stoppableTaskId(taskId);
      if (cliTaskId) {
        target = { taskId: cliTaskId, stopTask: runtime.stopTask, live: true };
      }
    }
    if (!target) {
      const retained = this.retainedTasks.get(turnId)?.get(taskId);
      if (!retained) return false;
      target = {
        taskId: retained.taskId,
        stopTask: retained.stopTask,
        live: false,
      };
    }
    try {
      await target.stopTask(target.taskId);
    } catch {
      return false;
    }
    if (target.live) runtime?.tasks.markStopped(taskId);
    this.dropRetainedTask(turnId, taskId);
    return true;
  }

  /** Keeps the still-running tasks of a turn stoppable after its turn runtime ends. */
  private retainRunningTasks(turnId: string, runtime: TurnRuntime): void {
    const stopTask = runtime.stopTask;
    if (!stopTask) return;
    const running = runtime.tasks.runningTasks();
    if (running.length === 0) return;
    let retained = this.retainedTasks.get(turnId);
    if (!retained) {
      retained = new Map<string, RetainedTask>();
      this.retainedTasks.set(turnId, retained);
    }
    for (const task of running) {
      if (!retained.has(task.jobId)) {
        retained.set(task.jobId, { taskId: task.taskId, stopTask });
      }
    }
  }

  /** Drops one retained task entry, and its turn bucket once empty. */
  private dropRetainedTask(turnId: string, jobId: string): void {
    const retained = this.retainedTasks.get(turnId);
    if (!retained) return;
    retained.delete(jobId);
    if (retained.size === 0) this.retainedTasks.delete(turnId);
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
    const env = params.env ?? {};
    const restricted = env.BRAID_BROWSER_RESTRICTED === "1";
    const canUseTool: CanUseToolFn = (toolName, input, opts) => {
      if (
        restricted &&
        !toolName.startsWith(`mcp__${BROWSER_MCP_SERVER_NAME}__`)
      ) {
        return Promise.resolve(
          deniedPermission(
            "restricted browser subagent may only use braid-browser tools",
          ),
        );
      }
      return params.permission_mode === "full_access"
        ? Promise.resolve({ behavior: "allow", updatedInput: input })
        : this.requestPermission(params.turn_id, toolName, input, opts, emit);
    };
    const mcpServers: Record<string, unknown> = {};
    const browserServer = browserMcpServer(env);
    if (browserServer) mcpServers[BROWSER_MCP_SERVER_NAME] = browserServer;
    if (!restricted && this.options.createMcpServer) {
      mcpServers[this.options.mcpServerName ?? DEFAULT_MCP_SERVER_NAME] =
        this.options.createMcpServer();
    }
    const options: QueryOptions = {
      cwd: params.cwd,
      env: { ...params.env },
      abortController: controller,
      includePartialMessages: true,
      sandbox: {
        autoAllowBashIfSandboxed: params.permission_mode === "full_access",
      },
      canUseTool,
    };
    if (Object.keys(mcpServers).length > 0) options.mcpServers = mcpServers;
    if (restricted) {
      options.allowedTools = [`mcp__${BROWSER_MCP_SERVER_NAME}__*`];
      options.disallowedTools = RESTRICTED_DISALLOWED_TOOLS;
    }
    // `options.hooks` is intentionally never set: SDK hook callbacks are
    // provider interception/decision callbacks, not host observation hooks.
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

function mapSdkMessage(
  message: unknown,
  turnId: string,
  tracker: SubagentTracker,
  tasks: BackgroundTaskTracker,
  contextUsage: ContextUsageTracker,
): TurnEvent[] {
  const record = asRecord(message);
  if (!record) return [];

  if (record.type === "stream_event") {
    return mapStreamEventRecord(record, turnId, tracker);
  }

  if (record.type === "assistant") {
    return mapAssistantMessage(record, turnId, tracker, contextUsage);
  }

  if (record.type === "user") {
    return mapUserMessage(record, turnId, tracker);
  }

  if (record.type === "system") {
    return mapSystemMessage(record, turnId, tasks);
  }

  if (record.type === "result") {
    const succeeded = record.subtype === "success" && record.is_error !== true;
    const usageEvent = contextUsage.observeResult(record, turnId);
    const contextEvents: TurnEvent[] = usageEvent ? [usageEvent] : [];
    if (succeeded) {
      const usage = resultTurnUsage(record);
      return [
        ...tracker.completeOpen(turnId, "completed"),
        ...contextEvents,
        {
          type: "turn.completed",
          turn_id: turnId,
          ...(usage ? { usage } : {}),
        },
      ];
    }
    return [
      ...tracker.completeOpen(turnId, "failed"),
      ...contextEvents,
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
  contextUsage: ContextUsageTracker,
): TurnEvent[] {
  const message = asRecord(record.message);
  const parent = parentToolUseId(record);
  const run = parent ? tracker.get(parent) : undefined;
  if (parent && !run) return [];
  const events: TurnEvent[] = [];
  const content = message?.content;
  if (Array.isArray(content)) {
    const msgId = typeof message?.id === "string" ? message.id : "msg";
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
  }
  if (!parent) {
    const usage = contextUsage.observeAssistant(record, message, turnId);
    if (usage) events.push(usage);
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

/** Maps the SDK task lifecycle frames of one shell task onto the host background task. */
function mapSystemMessage(
  record: Record<string, unknown>,
  turnId: string,
  tasks: BackgroundTaskTracker,
): TurnEvent[] {
  if (record.subtype === "task_started") return tasks.started(turnId, record);
  if (
    record.subtype === "task_updated" ||
    record.subtype === "task_notification"
  ) {
    return tasks.updated(turnId, record);
  }
  return [];
}

/** Maps one SDK task status onto the Braid background-task status vocabulary. */
function taskStatus(status: string): BackgroundJobStatus | undefined {
  switch (status) {
    case "pending":
    case "running":
    case "paused":
      return "running";
    case "completed":
      return "completed";
    case "failed":
      return "failed";
    case "killed":
    case "stopped":
    case "cancelled":
    case "canceled":
      return "cancelled";
    default:
      return undefined;
  }
}

/** Reads the SDK query's per-task stop seam off an injected message stream. */
function queryStopTask(stream: AsyncIterable<unknown>): StopTaskFn | null {
  const candidate = (stream as { stopTask?: unknown }).stopTask;
  if (typeof candidate !== "function") return null;
  return (candidate as StopTaskFn).bind(stream);
}

function resultFailure(record: Record<string, unknown>): string {
  const errors = record.errors;
  if (Array.isArray(errors) && errors.length > 0) {
    return errors.filter((entry) => typeof entry === "string").join("; ");
  }
  if (typeof record.subtype === "string") return record.subtype;
  return "sdk query failed";
}

/** Maps the SDK result's token usage into the bridge wire shape, when both counts are present. */
function resultTurnUsage(
  record: Record<string, unknown>,
): TurnUsage | undefined {
  const usage = asRecord(record.usage);
  if (!usage) return undefined;
  const input = nonNegativeInteger(usage.input_tokens);
  const output = nonNegativeInteger(usage.output_tokens);
  if (input === undefined || output === undefined) return undefined;
  const cost = record.total_cost_usd;
  return {
    input_tokens: input,
    output_tokens: output,
    total_tokens: input + output,
    cost_usd:
      typeof cost === "number" && Number.isFinite(cost) && cost >= 0
        ? cost
        : null,
  };
}

function nonNegativeInteger(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.trunc(value)
    : undefined;
}

/** Usage counters that add up to the current context-window occupancy of one report. */
const CONTEXT_USAGE_FIELDS = [
  "input_tokens",
  "cache_creation_input_tokens",
  "cache_read_input_tokens",
  "output_tokens",
] as const;

/**
 * Current context-window occupancy of one SDK usage report.
 *
 * `input_tokens` must be present so an unrelated partial usage object is not
 * reported as an empty context; missing cache and output counters count as 0.
 * Any present counter that is not a non-negative integer makes the report
 * incomplete, so no estimate is published.
 */
function contextUsedTokens(usageValue: unknown): number | undefined {
  const usage = asRecord(usageValue);
  if (!usage) return undefined;
  let used = 0;
  let sawInput = false;
  for (const field of CONTEXT_USAGE_FIELDS) {
    const raw = usage[field];
    if (raw === undefined || raw === null) continue;
    const value = nonNegativeInteger(raw);
    if (value === undefined) return undefined;
    if (field === "input_tokens") sawInput = true;
    used += value;
  }
  return sawInput ? used : undefined;
}

/**
 * Context window of the turn's model in a `modelUsage` map, else the first
 * positive entry when the turn never reported a model. A known turn model
 * never borrows another model's window.
 */
function resultContextWindow(
  record: Record<string, unknown>,
  preferredModel: string | undefined,
): { model: string; window: number } | undefined {
  const modelUsage = asRecord(record.modelUsage);
  if (!modelUsage) return undefined;
  const entries = Object.entries(modelUsage).flatMap(([model, value]) => {
    const window = contextWindowOf(asRecord(value));
    return window === undefined ? [] : [{ model, window }];
  });
  if (preferredModel) {
    return entries.find((entry) => entry.model === preferredModel);
  }
  return entries[0];
}

/** Stable cache key that isolates one session's model window from its siblings. */
function windowCacheKey(sessionKey: string, model: string): string {
  return `${sessionKey}\u0000${model}`;
}

function contextWindowOf(
  modelUsage: Record<string, unknown> | null,
): number | undefined {
  if (!modelUsage) return undefined;
  const window = nonNegativeInteger(modelUsage.contextWindow);
  return window !== undefined && window > 0 ? window : undefined;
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
