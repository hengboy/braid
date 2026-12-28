import { expect, test } from "bun:test";
import type {
  SessionManagerOptions,
  TurnEvent,
  TurnParams,
} from "../src/bridge";
import { createNdjsonBridge, SessionManager } from "../src/bridge";

const HOST_CLI = "/usr/local/bin/claude";
type QueryOptions = Record<string, any>;

function emptyMcpServer() {
  return {};
}

function parseNdjsonLines(line: string): Array<Record<string, any>> {
  const parsed: Array<Record<string, any>> = [];
  for (const raw of line.split("\n")) {
    if (raw.trim()) parsed.push(JSON.parse(raw));
  }
  return parsed;
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

function withTimeout<T>(
  promise: Promise<T>,
  ms: number,
  label: string,
): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`timeout: ${label}`)), ms);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

// SDK stream_event shape: text.delta / reasoning.delta are mapped from these.
function textDelta(text: string): Record<string, unknown> {
  return {
    type: "stream_event",
    event: { type: "content_block_delta", delta: { type: "text_delta", text } },
    parent_tool_use_id: null,
    uuid: "u-text",
    session_id: "s",
  };
}

function successResult(): Record<string, unknown> {
  return {
    type: "result",
    subtype: "success",
    duration_ms: 1,
    duration_api_ms: 1,
    result: "ok",
    uuid: "u-result",
    session_id: "s",
  };
}

function paramsFor(
  turnId: string,
  cwd: string,
  extra: Partial<TurnParams> = {},
): TurnParams {
  return {
    turn_id: turnId,
    prompt: `prompt-${turnId}`,
    cwd,
    permission_mode: "supervised",
    ...extra,
  };
}

function runTurn(
  manager: SessionManager,
  params: TurnParams,
): Promise<TurnEvent[]> {
  const events: TurnEvent[] = [];
  return manager
    .startTurn(params, (event) => {
      events.push(event);
    })
    .then(() => events);
}

function hasTurnId(value: unknown): boolean {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Record<string, unknown>;
  if (typeof record.turn_id === "string") return true;
  return ["params", "event", "result", "data"].some((key) =>
    hasTurnId(record[key]),
  );
}

function containsInjectedServer(
  value: unknown,
  skipTopServers = true,
): boolean {
  const seen = new WeakSet<object>();
  const walk = (
    current: unknown,
    depth: number,
    skipServers: boolean,
  ): boolean => {
    if (typeof current !== "object" || current === null || depth > 6)
      return false;
    if ((current as Record<string, unknown>).marker === "injected-mcp")
      return true;
    if (seen.has(current)) return false;
    seen.add(current);
    for (const [key, child] of Object.entries(current)) {
      if (skipServers && key === "mcpServers") continue;
      if (walk(child, depth + 1, false)) return true;
    }
    return false;
  };
  return walk(value, 0, skipTopServers);
}

function topLevelServers(options: QueryOptions): unknown[] {
  const servers = options.mcpServers;
  return servers && typeof servers === "object" ? Object.values(servers) : [];
}

test("host CLI path, sandbox policy and top-level MCP registration", async () => {
  const originalConfigDir = process.env.CLAUDE_CONFIG_DIR;
  const captured: QueryOptions[] = [];
  const mcpServer = { marker: "injected-mcp" };
  const options: SessionManagerOptions = {
    claudePath: HOST_CLI,
    createMcpServer: () => mcpServer,
    queryFn: ({ options }) => {
      captured.push(options);
      return (async function* () {
        yield textDelta("hi");
        yield successResult();
      })();
    },
  };
  const manager = new SessionManager(options);

  const supervised = paramsFor("turn-supervised", "/a", {
    env: { CLAUDE_CONFIG_DIR: "/a" },
  });
  const supervisedEvents = await withTimeout(
    runTurn(manager, supervised),
    2000,
    "supervised turn",
  );
  const supervisedOptions = captured[0];
  expect(supervisedOptions.pathToClaudeCodeExecutable).toBe(HOST_CLI);
  expect(supervisedOptions.cwd).toBe("/a");
  expect(supervisedOptions.env).toEqual({ CLAUDE_CONFIG_DIR: "/a" });
  expect(supervisedOptions.sandbox?.autoAllowBashIfSandboxed).toBe(false);
  expect("hooks" in supervisedOptions).toBe(false);
  expect(
    topLevelServers(supervisedOptions).some((server) =>
      containsInjectedServer(server, false),
    ),
  ).toBe(true);
  expect(containsInjectedServer(supervisedOptions)).toBe(false);
  expect(process.env.CLAUDE_CONFIG_DIR).toBe(originalConfigDir);
  expect(supervisedEvents.some((e) => e.type === "turn.completed")).toBe(true);

  const fullAccess = paramsFor("turn-full", "/a", {
    env: { CLAUDE_CONFIG_DIR: "/a" },
    permission_mode: "full_access",
  });
  await withTimeout(runTurn(manager, fullAccess), 2000, "full access turn");
  expect(captured[1].sandbox?.autoAllowBashIfSandboxed).toBe(true);
  expect(captured[1].pathToClaudeCodeExecutable).toBe(HOST_CLI);

  const bundled = paramsFor("turn-bundled", "/a", {
    env: { CLAUDE_CONFIG_DIR: "/a" },
    use_bundled_cli: true,
  });
  await withTimeout(runTurn(manager, bundled), 2000, "bundled CLI turn");
  expect("pathToClaudeCodeExecutable" in captured[2]).toBe(false);
  expect(process.env.CLAUDE_CONFIG_DIR).toBe(originalConfigDir);
});

test("host hook registrations never reach SDK provider hook callbacks", async () => {
  const captured: QueryOptions[] = [];
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: ({ options }) => {
      captured.push(options);
      return (async function* () {
        const call = options.canUseTool as CanUseToolFn;
        const result = await call(
          "Bash",
          { command: "echo allowed" },
          { signal: options.abortController.signal },
        );
        // The provider approval path stays in the adapter layer and is unaffected by hooks.
        expect(result.behavior).toBe("allow");
        expect(result.updatedInput).toEqual({ command: "echo allowed" });
        yield successResult();
      })();
    },
  });

  // Simulate a legacy caller that still sends provider-native hook registrations.
  const legacyHooks = {
    PreToolUse: [{ hooks: [() => ({ continue: false })] }],
    PermissionRequest: [{ hooks: [() => ({ behavior: "deny" })] }],
  };
  const events = await withTimeout(
    runTurn(
      manager,
      paramsFor("turn-hooks", "/a", {
        permission_mode: "full_access",
        hooks: legacyHooks,
      } as unknown as Partial<TurnParams>),
    ),
    2000,
    "hook boundary turn",
  );

  const options = captured[0];
  expect("hooks" in options).toBe(false);
  expect(JSON.stringify(options)).not.toContain("PreToolUse");
  expect(JSON.stringify(options)).not.toContain("PermissionRequest");
  expect(events.some((event) => event.type === "turn.completed")).toBe(true);
});

test("concurrent turns keep per-query cwd and env isolated", async () => {
  const originalConfigDir = process.env.CLAUDE_CONFIG_DIR;
  const captured: QueryOptions[] = [];
  const bothStarted = deferred<void>();
  const options: SessionManagerOptions = {
    createMcpServer: emptyMcpServer,
    queryFn: ({ options }) => {
      captured.push(options);
      if (captured.length === 2) bothStarted.resolve();
      return (async function* () {
        await withTimeout(
          bothStarted.promise,
          2000,
          "both turns start concurrently",
        );
        yield textDelta("shared text");
        yield successResult();
      })();
    },
  };
  const manager = new SessionManager(options);
  const [eventsA, eventsB] = await withTimeout(
    Promise.all([
      runTurn(
        manager,
        paramsFor("turn-a", "/a", { env: { CLAUDE_CONFIG_DIR: "/a" } }),
      ),
      runTurn(
        manager,
        paramsFor("turn-b", "/b", { env: { CLAUDE_CONFIG_DIR: "/b" } }),
      ),
    ]),
    3000,
    "concurrent turns",
  );
  expect(captured.map((o) => o.cwd).sort()).toEqual(["/a", "/b"]);
  const byCwd = new Map(captured.map((o) => [o.cwd, o]));
  expect(byCwd.get("/a")?.env).toEqual({ CLAUDE_CONFIG_DIR: "/a" });
  expect(byCwd.get("/b")?.env).toEqual({ CLAUDE_CONFIG_DIR: "/b" });
  expect(process.env.CLAUDE_CONFIG_DIR).toBe(originalConfigDir);
  expect(eventsA.some((e) => e.type === "text.delta")).toBe(true);
  expect(
    eventsB.some((e) => e.type === "turn.completed" && e.turn_id === "turn-b"),
  ).toBe(true);
});

test("turn.cancel aborts only the targeted turn", async () => {
  const originalKill = process.kill;
  const originalConfigDir = process.env.CLAUDE_CONFIG_DIR;
  let killCalls = 0;
  const controllers = new Map<string, AbortController>();
  const turnAStarted = deferred<void>();
  process.kill = ((_pid: number, _signal?: string | number) => {
    killCalls += 1;
    return true;
  }) as typeof process.kill;
  try {
    const options: SessionManagerOptions = {
      createMcpServer: emptyMcpServer,
      queryFn: ({ prompt, options }) => {
        const turnId = prompt;
        const controller = options.abortController as AbortController;
        controllers.set(turnId, controller);
        if (turnId === "turn-a") turnAStarted.resolve();
        return (async function* () {
          if (turnId === "turn-a") {
            const aborted = new Promise<void>((resolve) => {
              if (controller.signal.aborted) return resolve();
              controller.signal.addEventListener("abort", () => resolve(), {
                once: true,
              });
            });
            await withTimeout(aborted, 2000, "turn-a abort signal");
            throw new Error("aborted by cancel");
          }
          yield textDelta("from b");
          yield successResult();
        })();
      },
    };
    const manager = new SessionManager(options);

    const a = runTurn(manager, paramsFor("turn-a", "/a", { prompt: "turn-a" }));
    const b = runTurn(manager, paramsFor("turn-b", "/b", { prompt: "turn-b" }));
    await withTimeout(turnAStarted.promise, 2000, "turn-a query start");
    expect(manager.cancel("turn-a")).toBe(true);
    const [eventsA, eventsB] = await withTimeout(
      Promise.all([a, b]),
      3000,
      "cancellation isolation",
    );
    expect(
      eventsA.some(
        (e) => e.type === "turn.cancelled" && e.turn_id === "turn-a",
      ),
    ).toBe(true);
    expect(eventsA.some((e) => e.type === "turn.failed")).toBe(false);
    expect(
      eventsB.some(
        (e) => e.type === "text.delta" && (e as any).text === "from b",
      ),
    ).toBe(true);
    expect(
      eventsB.some(
        (e) => e.type === "turn.completed" && e.turn_id === "turn-b",
      ),
    ).toBe(true);
    expect(controllers.get("turn-b")?.signal.aborted).toBe(false);
    expect(killCalls).toBe(0);
    expect(process.env.CLAUDE_CONFIG_DIR).toBe(originalConfigDir);

    const eventsC = await withTimeout(
      runTurn(manager, paramsFor("turn-c", "/a", { prompt: "turn-c" })),
      2000,
      "sidecar usable after cancel",
    );
    expect(
      eventsC.some(
        (e) => e.type === "turn.completed" && e.turn_id === "turn-c",
      ),
    ).toBe(true);
  } finally {
    process.kill = originalKill;
  }
});

test("NDJSON framing preserves id types and rejects unknown methods", async () => {
  const responses: Array<Record<string, unknown>> = [];
  const events: Array<Record<string, unknown>> = [];
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      (async function* () {
        yield textDelta("hi");
        yield successResult();
      })(),
  });
  const requests = [
    {
      jsonrpc: "2.0",
      id: 1,
      method: "turn.start",
      params: paramsFor("turn-num", "/a", { prompt: "turn-num" }),
    },
    {
      jsonrpc: "2.0",
      id: "cancel-1",
      method: "turn.cancel",
      params: { turn_id: "turn-num" },
    },
    {
      jsonrpc: "2.0",
      id: "abc",
      method: "turn.start",
      params: paramsFor("turn-str", "/b", { prompt: "turn-str" }),
    },
    { jsonrpc: "2.0", id: 7, method: "does.not.exist", params: {} },
  ];
  async function* input() {
    for (const request of requests) yield `${JSON.stringify(request)}\n`;
  }
  await withTimeout(
    createNdjsonBridge(manager, input(), (line) => {
      for (const parsed of parseNdjsonLines(line)) {
        if ("id" in parsed && ("result" in parsed || "error" in parsed)) {
          responses.push(parsed);
        } else {
          events.push(parsed);
        }
      }
    }),
    4000,
    "NDJSON bridge",
  );
  expect(
    responses.some(
      (response) =>
        typeof response.id === "number" &&
        response.id === 1 &&
        !("error" in response),
    ),
  ).toBe(true);
  expect(
    responses.some(
      (response) =>
        typeof response.id === "string" &&
        response.id === "abc" &&
        !("error" in response),
    ),
  ).toBe(true);
  expect(events.length > 0).toBe(true);
  expect(events.every(hasTurnId)).toBe(true);
  const serialized = JSON.stringify(events);
  expect(serialized).toContain("turn-num");
  expect(serialized).toContain("turn-str");
  expect(
    responses.some(
      (response) =>
        response.id === 7 && (response.error as any)?.code === -32601,
    ),
  ).toBe(true);
});

// Permission routing regression coverage.
type PermissionResult = {
  behavior: "allow" | "deny";
  updatedInput?: Record<string, unknown>;
  message?: string;
};

type CanUseToolFn = (
  toolName: string,
  input: Record<string, unknown>,
  options?: { signal?: AbortSignal },
) => Promise<PermissionResult>;

type Emit = (event: TurnEvent) => void;

type PermissionRequest = {
  turn_id: string;
  request_id: unknown;
  tool_name: string;
  input: Record<string, unknown>;
};

function permissionRequest(event: TurnEvent): PermissionRequest | null {
  const record = event as unknown as Record<string, unknown>;
  if (record.type !== "permission.requested") return null;
  return record as unknown as PermissionRequest;
}

test("supervised turns request permission and resolve allow or deny per turn", async () => {
  const captured: QueryOptions[] = [];
  const results = new Map<string, PermissionResult>();
  const events: TurnEvent[] = [];
  const allRequested = deferred<void>();
  const seen = new Set<string>();

  const options: SessionManagerOptions = {
    createMcpServer: emptyMcpServer,
    queryFn: ({ prompt, options }) => {
      captured.push(options);
      const turnId = prompt;
      return (async function* () {
        const call = options.canUseTool as CanUseToolFn;
        if (turnId === "turn-main") {
          const [allow, deny] = await Promise.all([
            call(
              "Bash",
              { command: "echo hi" },
              { signal: options.abortController.signal },
            ),
            call(
              "Write",
              { file_path: "/tmp/x" },
              { signal: options.abortController.signal },
            ),
          ]);
          results.set("main-allow", allow);
          results.set("main-deny", deny);
        } else {
          results.set(
            "sibling",
            await call(
              "Bash",
              { command: "echo sibling" },
              { signal: options.abortController.signal },
            ),
          );
        }
        yield successResult();
      })();
    },
  };

  const manager = new SessionManager(options);
  const emit: Emit = (event) => {
    events.push(event);
    const request = permissionRequest(event);
    if (request) {
      seen.add(`${request.turn_id}|${request.tool_name}`);
      if (seen.size === 3) allRequested.resolve();
    }
  };

  const mainTurn = manager.startTurn(
    paramsFor("turn-main", "/a", { prompt: "turn-main" }),
    emit,
  );
  const siblingTurn = manager.startTurn(
    paramsFor("turn-sibling", "/b", { prompt: "turn-sibling" }),
    emit,
  );

  expect(captured.length).toBe(2);
  expect(typeof captured[0]?.canUseTool).toBe("function");
  expect(typeof (manager as any).respondPermission).toBe("function");

  await withTimeout(allRequested.promise, 2000, "three permission requests");
  const requests = events
    .map(permissionRequest)
    .filter((request): request is PermissionRequest => request !== null);
  expect(requests.length).toBe(3);
  expect(
    requests.every(
      (request) =>
        request.turn_id === "turn-main" || request.turn_id === "turn-sibling",
    ),
  ).toBe(true);
  expect(
    requests.every(
      (request) =>
        request.request_id !== undefined && request.request_id !== null,
    ),
  ).toBe(true);
  expect(new Set(requests.map((request) => request.request_id)).size).toBe(3);

  const mainAllow = requests.find(
    (request) =>
      request.turn_id === "turn-main" && request.tool_name === "Bash",
  );
  const mainDeny = requests.find(
    (request) =>
      request.turn_id === "turn-main" && request.tool_name === "Write",
  );
  const sibling = requests.find(
    (request) => request.turn_id === "turn-sibling",
  );
  expect(mainAllow?.input).toEqual({ command: "echo hi" });
  expect(sibling?.input).toEqual({ command: "echo sibling" });

  const updatedInput = { command: "echo safe" };
  await (manager as any).respondPermission(
    "turn-main",
    mainAllow?.request_id,
    "allow",
    updatedInput,
  );
  await (manager as any).respondPermission(
    "turn-main",
    mainDeny?.request_id,
    "deny",
  );
  await withTimeout(mainTurn, 2000, "main turn after permissions");
  expect(results.get("main-allow")).toEqual({
    behavior: "allow",
    updatedInput,
  });
  expect(results.get("main-deny")?.behavior).toBe("deny");
  expect(typeof results.get("main-deny")?.message).toBe("string");
  expect(results.has("sibling")).toBe(false);

  const siblingUpdated = { command: "echo sibling-ok" };
  await (manager as any).respondPermission(
    "turn-sibling",
    sibling?.request_id,
    "allow",
    siblingUpdated,
  );
  await withTimeout(siblingTurn, 2000, "sibling turn after its own permission");
  expect(results.get("sibling")).toEqual({
    behavior: "allow",
    updatedInput: siblingUpdated,
  });
  expect(
    events.some(
      (event) =>
        event.type === "turn.completed" && event.turn_id === "turn-main",
    ),
  ).toBe(true);
  expect(
    events.some(
      (event) =>
        event.type === "turn.completed" && event.turn_id === "turn-sibling",
    ),
  ).toBe(true);
});

test("AskUserQuestion answers are replayed as updatedInput", async () => {
  const results: PermissionResult[] = [];
  const events: TurnEvent[] = [];
  const requested = deferred<PermissionRequest>();
  const input = {
    questions: [
      {
        question: "Which scope should this use?",
        header: "Scope",
        multiSelect: true,
        options: [
          { label: "Both", description: "Run both paths" },
          { label: "One", description: "Run a single path" },
        ],
      },
      {
        question: "What should it be called?",
        header: "Name",
        multiSelect: false,
        options: [{ label: "release", description: "A release" }],
      },
    ],
  };

  const options: SessionManagerOptions = {
    createMcpServer: emptyMcpServer,
    queryFn: ({ options }) => {
      return (async function* () {
        const call = options.canUseTool as CanUseToolFn;
        results.push(
          await call("AskUserQuestion", input, {
            signal: options.abortController.signal,
          }),
        );
        yield successResult();
      })();
    },
  };

  const manager = new SessionManager(options);
  const turn = manager.startTurn(paramsFor("turn-question", "/q"), (event) => {
    events.push(event);
    const request = permissionRequest(event);
    if (request) requested.resolve(request);
  });

  const request = await withTimeout(
    requested.promise,
    2000,
    "question request",
  );
  expect(request.tool_name).toBe("AskUserQuestion");
  // The first question is multi-select and the second is single-select, so the multi one keeps
  // every selected label while the single one collapses to its first value.
  await (manager as any).respondPermission(
    "turn-question",
    request.request_id,
    "allow",
    undefined,
    [["Both", "One"], ["release"]],
  );
  await withTimeout(turn, 2000, "question turn");
  expect(results[0]).toEqual({
    behavior: "allow",
    updatedInput: {
      ...input,
      answers: {
        "Which scope should this use?": ["Both", "One"],
        "What should it be called?": "release",
      },
    },
  });
});

test("full_access canUseTool auto-allows without a permission event", async () => {
  const captured: QueryOptions[] = [];
  const results: PermissionResult[] = [];
  const input = { command: "echo full" };

  const options: SessionManagerOptions = {
    createMcpServer: emptyMcpServer,
    queryFn: ({ options }) => {
      captured.push(options);
      return (async function* () {
        results.push(
          await (options.canUseTool as CanUseToolFn)("Bash", input, {
            signal: options.abortController.signal,
          }),
        );
        yield successResult();
      })();
    },
  };
  const manager = new SessionManager(options);
  const eventsPromise = runTurn(
    manager,
    paramsFor("turn-full-access", "/a", { permission_mode: "full_access" }),
  );
  expect(typeof captured[0]?.canUseTool).toBe("function");
  const events = await withTimeout(eventsPromise, 2000, "full access turn");
  expect(results).toEqual([{ behavior: "allow", updatedInput: input }]);
  expect(events.some((event) => event.type === "permission.requested")).toBe(
    false,
  );
  expect(events.some((event) => event.type === "turn.completed")).toBe(true);
});

test("NDJSON streams permission requests and routes responses by turn and request", async () => {
  const lines: Array<Record<string, any>> = [];
  const requestIds: Record<string, unknown> = {};
  const results = new Map<string, PermissionResult>();
  const bothRequested = deferred<void>();

  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: ({ prompt, options }) => {
      const turnId = prompt;
      return (async function* () {
        results.set(
          turnId,
          await (options.canUseTool as CanUseToolFn)(
            "Bash",
            { command: `echo ${turnId}` },
            {
              signal: options.abortController.signal,
            },
          ),
        );
        yield successResult();
      })();
    },
  });

  const requests = [
    {
      jsonrpc: "2.0",
      id: 1,
      method: "turn.start",
      params: paramsFor("ndjson-a", "/a", { prompt: "ndjson-a" }),
    },
    {
      jsonrpc: "2.0",
      id: "start-b",
      method: "turn.start",
      params: paramsFor("ndjson-b", "/b", { prompt: "ndjson-b" }),
    },
  ];

  async function* input() {
    for (const request of requests) yield `${JSON.stringify(request)}\n`;
    try {
      await withTimeout(
        bothRequested.promise,
        1500,
        "both NDJSON permission requests",
      );
    } catch {
      // Keep the bridge drainable when the behaviour under test is absent.
    }
    yield `${JSON.stringify({
      jsonrpc: "2.0",
      id: 9,
      method: "permission.respond",
      params: {
        turn_id: "ndjson-b",
        request_id: requestIds["ndjson-b"],
        behavior: "allow",
        updated_input: { command: "echo allowed-b" },
      },
    })}\n`;
    yield `${JSON.stringify({
      jsonrpc: "2.0",
      id: "resp-a",
      method: "permission.respond",
      params: {
        turn_id: "ndjson-a",
        request_id: requestIds["ndjson-a"],
        behavior: "deny",
      },
    })}\n`;
  }

  await withTimeout(
    createNdjsonBridge(manager, input(), (line) => {
      for (const parsed of parseNdjsonLines(line)) {
        lines.push(parsed);
        if (parsed.type === "permission.requested") {
          requestIds[parsed.turn_id] = parsed.request_id;
          if (
            requestIds["ndjson-a"] !== undefined &&
            requestIds["ndjson-b"] !== undefined
          ) {
            bothRequested.resolve();
          }
        }
      }
    }),
    4000,
    "NDJSON permission bridge",
  );

  const permissionEvents = lines.filter(
    (line) => line.type === "permission.requested",
  );
  expect(permissionEvents.length).toBe(2);
  expect(
    permissionEvents.some(
      (line) => line.turn_id === "ndjson-a" && line.tool_name === "Bash",
    ),
  ).toBe(true);
  expect(
    permissionEvents.some(
      (line) =>
        line.turn_id === "ndjson-b" && line.input?.command === "echo ndjson-b",
    ),
  ).toBe(true);

  const responses = lines.filter((line) => "result" in line || "error" in line);
  expect(
    responses.some(
      (line) =>
        line.id === 9 && typeof line.id === "number" && !("error" in line),
    ),
  ).toBe(true);
  expect(
    responses.some(
      (line) =>
        line.id === "resp-a" &&
        typeof line.id === "string" &&
        !("error" in line),
    ),
  ).toBe(true);
  expect(results.get("ndjson-b")).toEqual({
    behavior: "allow",
    updatedInput: { command: "echo allowed-b" },
  });
  expect(results.get("ndjson-a")?.behavior).toBe("deny");
});

function toolUseAssistantMessage(
  blocks: Record<string, unknown>[],
): Record<string, unknown> {
  return {
    type: "assistant",
    message: { role: "assistant", content: blocks },
    parent_tool_use_id: null,
    uuid: "u-assistant",
    session_id: "s",
  };
}

function toolResultUserMessage(
  blocks: Record<string, unknown>[],
): Record<string, unknown> {
  return {
    type: "user",
    message: { role: "user", content: blocks },
    parent_tool_use_id: null,
    uuid: "u-user",
    session_id: "s",
  };
}

test("assistant tool_use and user tool_result emit tool events with enriched evidence", async () => {
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      (async function* () {
        yield toolUseAssistantMessage([
          {
            type: "tool_use",
            id: "toolu-cmd",
            name: "Bash",
            input: { command: "cargo test -p braid-core" },
          },
        ]);
        yield toolResultUserMessage([
          {
            type: "tool_result",
            tool_use_id: "toolu-cmd",
            is_error: false,
            content: [{ type: "text", text: "ok\n" }],
            exit_code: 0,
            metadata: { files: [] },
          },
        ]);
        yield toolUseAssistantMessage([
          {
            type: "tool_use",
            id: "toolu-fail",
            name: "Bash",
            input: { command: "false" },
          },
        ]);
        yield toolResultUserMessage([
          {
            type: "tool_result",
            tool_use_id: "toolu-fail",
            is_error: true,
            content: "permission denied",
          },
        ]);
        yield successResult();
      })(),
  });

  const events = await withTimeout(
    runTurn(manager, paramsFor("turn-tools", "/repo")),
    2000,
    "tool events",
  );

  const started = events.filter((e) => e.type === "tool.started") as any[];
  expect(started).toHaveLength(2);
  expect(started[0]).toMatchObject({
    type: "tool.started",
    turn_id: "turn-tools",
    tool_call_id: "toolu-cmd",
    name: "Bash",
  });
  expect(started[0].input).toEqual({ command: "cargo test -p braid-core" });
  expect(started[1]).toMatchObject({
    turn_id: "turn-tools",
    tool_call_id: "toolu-fail",
    name: "Bash",
    input: { command: "false" },
  });

  const completed = events.filter((e) => e.type === "tool.completed") as any[];
  expect(completed).toHaveLength(2);
  expect(completed[0]).toMatchObject({
    type: "tool.completed",
    turn_id: "turn-tools",
    tool_call_id: "toolu-cmd",
    status: "completed",
    output_preview: "ok\n",
    exit_code: 0,
  });
  expect(completed[0].metadata).toEqual({ files: [] });
  expect(completed[1]).toMatchObject({
    type: "tool.completed",
    turn_id: "turn-tools",
    tool_call_id: "toolu-fail",
    status: "failed",
    output_preview: "permission denied",
  });

  // Existing turn terminal event remains intact.
  expect(
    events.some(
      (e) => e.type === "turn.completed" && e.turn_id === "turn-tools",
    ),
  ).toBe(true);
});

// The SDK reports a subagent's own messages with `parent_tool_use_id` naming the launching Task
// tool. Those blocks belong to the child run and must not be forwarded as parent deltas.
function childAssistantMessage(
  parentToolUseId: string,
  blocks: Record<string, unknown>[],
): Record<string, unknown> {
  return {
    type: "assistant",
    message: { role: "assistant", content: blocks },
    parent_tool_use_id: parentToolUseId,
    uuid: "u-child",
    session_id: "s",
  };
}

function childToolResultMessage(
  parentToolUseId: string,
  blocks: Record<string, unknown>[],
): Record<string, unknown> {
  return {
    type: "user",
    message: { role: "user", content: blocks },
    parent_tool_use_id: parentToolUseId,
    uuid: "u-child-result",
    session_id: "s",
  };
}

test("child blocks forward as subagent items without parent deltas", async () => {
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      (async function* () {
        yield toolUseAssistantMessage([
          {
            type: "tool_use",
            id: "toolu-task-1",
            name: "Task",
            input: {
              description: "Explore the adapter tests",
              prompt: "Inspect the adapter tests",
            },
          },
        ]);
        yield childAssistantMessage("toolu-task-1", [
          { type: "thinking", thinking: "child reasoning" },
          { type: "text", text: "child answer" },
          {
            type: "tool_use",
            id: "toolu-child-1",
            name: "Bash",
            input: { command: "ls" },
          },
        ]);
        yield childToolResultMessage("toolu-task-1", [
          {
            type: "tool_result",
            tool_use_id: "toolu-child-1",
            is_error: false,
            content: [{ type: "text", text: "listed" }],
          },
        ]);
        yield toolResultUserMessage([
          {
            type: "tool_result",
            tool_use_id: "toolu-task-1",
            is_error: false,
            content: [{ type: "text", text: "child finished" }],
          },
        ]);
        yield successResult();
      })(),
  });

  const events = (await withTimeout(
    runTurn(manager, paramsFor("turn-child", "/repo")),
    2000,
    "child turn",
  )) as any[];

  const started = events.filter((event) => event.type === "subagent.started");
  expect(started).toHaveLength(1);
  expect(started[0]).toMatchObject({
    type: "subagent.started",
    turn_id: "turn-child",
    parent_tool_use_id: "toolu-task-1",
  });
  expect(typeof started[0].subagent_id).toBe("string");
  expect(started[0].subagent_id.length).toBeGreaterThan(0);
  expect(started[0].title).toContain("Explore the adapter tests");
  expect(started[0].prompt).toContain("Inspect the adapter tests");

  const childId = started[0].subagent_id;
  const deltas = events.filter(
    (event) => event.type === "subagent.delta" && event.subagent_id === childId,
  );
  const ordered = deltas.map((event) => event.kind);
  expect(ordered.slice(0, 3)).toEqual(["reasoning", "message", "tool"]);
  expect(deltas[0]).toMatchObject({
    turn_id: "turn-child",
    kind: "reasoning",
    text: "child reasoning",
  });
  expect(deltas[1]).toMatchObject({ kind: "message", text: "child answer" });
  expect(deltas[2]).toMatchObject({
    kind: "tool",
    tool_call_id: "toolu-child-1",
    name: "Bash",
  });
  expect(
    deltas.some(
      (event) =>
        event.kind === "tool" &&
        event.tool_call_id === "toolu-child-1" &&
        event.status === "completed",
    ),
  ).toBe(true);

  const completed = events.filter(
    (event) =>
      event.type === "subagent.completed" && event.subagent_id === childId,
  );
  expect(completed).toHaveLength(1);
  expect(completed[0]).toMatchObject({
    turn_id: "turn-child",
    status: "completed",
    result_preview: "child finished",
  });

  expect(
    events.some(
      (event) => event.type === "text.delta" && event.text === "child answer",
    ),
  ).toBe(false);
  expect(
    events.some(
      (event) =>
        event.type === "reasoning.delta" && event.text === "child reasoning",
    ),
  ).toBe(false);
  expect(
    events.some(
      (event) =>
        event.type === "tool.started" && event.tool_call_id === "toolu-child-1",
    ),
  ).toBe(false);
  expect(
    events.some(
      (event) =>
        event.type === "turn.completed" && event.turn_id === "turn-child",
    ),
  ).toBe(true);
});

test("session instructions append to the SDK system prompt when present", async () => {
  const captured: QueryOptions[] = [];
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: ({ options }) => {
      captured.push(options);
      return (async function* () {
        yield textDelta("hi");
        yield successResult();
      })();
    },
  });

  await withTimeout(
    runTurn(
      manager,
      paramsFor("turn-steps", "/a", {
        session_instructions: "Use the native steps tool.",
      }),
    ),
    2000,
    "instructions turn",
  );
  expect(captured[0].appendSystemPrompt).toBe("Use the native steps tool.");

  await withTimeout(
    runTurn(manager, paramsFor("turn-plain", "/a")),
    2000,
    "plain turn",
  );
  expect("appendSystemPrompt" in captured[1]).toBe(false);
});

// The SDK publishes a shell task's lifecycle separately from its launching tool result, under a
// `task_id` that only some frames pair with the launching `tool_use` id.
function taskStartedMessage(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    type: "system",
    subtype: "task_started",
    task_id: "task-cli-1",
    tool_use_id: "toolu-bg",
    description: "pnpm dev",
    task_type: "local_bash",
    is_backgrounded: true,
    uuid: "u-task-started",
    session_id: "s",
    ...overrides,
  };
}

function taskNotificationMessage(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    type: "system",
    subtype: "task_notification",
    task_id: "task-cli-1",
    tool_use_id: "toolu-bg",
    status: "completed",
    output_file: "/tmp/task-cli-1.log",
    summary: "task finished",
    uuid: "u-task-done",
    session_id: "s",
    ...overrides,
  };
}

function taskUpdatedMessage(
  patch: Record<string, unknown>,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    type: "system",
    subtype: "task_updated",
    task_id: "task-cli-1",
    patch,
    uuid: "u-task-updated",
    session_id: "s",
    ...overrides,
  };
}

/** Wraps messages in a stream that also exposes the SDK query's `stopTask` seam. */
function queryWithStopTask(
  messages: () => AsyncIterable<unknown>,
  stops: string[],
): AsyncIterable<unknown> {
  return Object.assign(messages(), {
    stopTask: async (taskId: string) => {
      stops.push(taskId);
    },
  }) as unknown as AsyncIterable<unknown>;
}

test("background shell tasks publish lifecycle events and stop the mapped CLI task", async () => {
  const stops: string[] = [];
  const release = deferred<void>();
  const running = deferred<void>();
  const events: TurnEvent[] = [];
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      queryWithStopTask(
        () =>
          (async function* () {
            yield taskStartedMessage();
            await withTimeout(release.promise, 2000, "background task settles");
            yield taskNotificationMessage({ status: "stopped" });
            yield successResult();
          })(),
        stops,
      ),
  });

  const turn = manager.startTurn(paramsFor("turn-bg", "/repo"), (event) => {
    events.push(event);
    if (event.type === "background.job.updated" && event.status === "running") {
      running.resolve();
    }
  });

  await withTimeout(running.promise, 2000, "background job running");
  // The host names the launching tool call; the SDK task id is what gets stopped.
  expect(
    await withTimeout(
      manager.cancelBackgroundTask("turn-bg", "toolu-bg"),
      2000,
      "cancel mapped task",
    ),
  ).toBe(true);
  expect(stops).toEqual(["task-cli-1"]);
  expect(
    await withTimeout(
      manager.cancelBackgroundTask("turn-bg", "toolu-unknown"),
      2000,
      "unknown task",
    ),
  ).toBe(false);
  expect(
    await withTimeout(
      manager.cancelBackgroundTask("turn-missing", "toolu-bg"),
      2000,
      "unknown turn",
    ),
  ).toBe(false);
  expect(stops).toEqual(["task-cli-1"]);

  release.resolve();
  await withTimeout(turn, 2000, "background turn");
  const jobs = events.filter(
    (event) => event.type === "background.job.updated",
  ) as Array<{ job_id: string; status: string }>;
  expect(jobs.map((event) => [event.job_id, event.status])).toEqual([
    ["toolu-bg", "running"],
    ["toolu-bg", "cancelled"],
  ]);
  // The task reached its terminal frame, so a later stop reports false without asking the SDK.
  expect(await manager.cancelBackgroundTask("turn-bg", "toolu-bg")).toBe(false);
  expect(stops).toEqual(["task-cli-1"]);
});

test("foreground and non-shell tasks do not publish background jobs", async () => {
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      (async function* () {
        yield taskStartedMessage({ is_backgrounded: false });
        yield taskUpdatedMessage({ status: "completed" });
        yield taskStartedMessage({
          task_id: "task-agent-1",
          tool_use_id: "toolu-agent",
          task_type: "local_agent",
          is_backgrounded: true,
        });
        yield taskNotificationMessage({ status: "failed" });
        yield successResult();
      })(),
  });

  const events = await withTimeout(
    runTurn(manager, paramsFor("turn-foreground", "/repo")),
    2000,
    "foreground turn",
  );
  expect(events.some((event) => event.type === "background.job.updated")).toBe(
    false,
  );
});

test("a task that moves to the background publishes its running state", async () => {
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      (async function* () {
        yield taskStartedMessage({ is_backgrounded: false });
        yield taskUpdatedMessage({ is_backgrounded: true });
        yield taskUpdatedMessage({ status: "completed" });
        yield successResult();
      })(),
  });

  const events = await withTimeout(
    runTurn(manager, paramsFor("turn-ctrl-b", "/repo")),
    2000,
    "backgrounded turn",
  );
  const jobs = events.filter(
    (event) => event.type === "background.job.updated",
  ) as Array<{ job_id: string; status: string }>;
  expect(jobs.map((event) => [event.job_id, event.status])).toEqual([
    ["toolu-bg", "running"],
    ["toolu-bg", "completed"],
  ]);
});

test("NDJSON background_task.cancel answers per mapped task", async () => {
  const stops: string[] = [];
  const release = deferred<void>();
  const running = deferred<void>();
  const answered = deferred<void>();
  const results: Array<Record<string, any>> = [];
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      queryWithStopTask(
        () =>
          (async function* () {
            yield taskStartedMessage();
            await withTimeout(
              release.promise,
              2000,
              "NDJSON background task settles",
            );
            yield successResult();
          })(),
        stops,
      ),
  });

  async function* input() {
    yield `${JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "turn.start",
      params: paramsFor("turn-cancel-bg", "/repo"),
    })}\n`;
    await withTimeout(running.promise, 2000, "NDJSON background job running");
    yield `${JSON.stringify({
      jsonrpc: "2.0",
      id: "stop-bg",
      method: "background_task.cancel",
      params: { turn_id: "turn-cancel-bg", task_id: "toolu-bg" },
    })}\n`;
    yield `${JSON.stringify({
      jsonrpc: "2.0",
      id: 2,
      method: "background_task.cancel",
      params: { turn_id: "turn-cancel-bg", task_id: "toolu-missing" },
    })}\n`;
    await withTimeout(answered.promise, 2000, "NDJSON cancel answers");
    release.resolve();
  }

  await withTimeout(
    createNdjsonBridge(manager, input(), (line) => {
      for (const parsed of parseNdjsonLines(line)) {
        if ("result" in parsed || "error" in parsed) {
          if (parsed.id === "stop-bg" || parsed.id === 2) {
            results.push(parsed);
            if (results.length === 2) answered.resolve();
          }
        } else if (
          parsed.type === "background.job.updated" &&
          parsed.status === "running"
        ) {
          running.resolve();
        }
      }
    }),
    4000,
    "NDJSON cancel bridge",
  );

  expect(results.find((line) => line.id === "stop-bg")?.result).toEqual({
    cancelled: true,
  });
  expect(results.find((line) => line.id === 2)?.result).toEqual({
    cancelled: false,
  });
  expect(stops).toEqual(["task-cli-1"]);
});

test("background task of a completed turn stays cancellable through retained tasks", async () => {
  const stops: string[] = [];
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      queryWithStopTask(
        () =>
          (async function* () {
            yield taskStartedMessage();
            yield successResult();
          })(),
        stops,
      ),
  });

  const events = await withTimeout(
    runTurn(manager, paramsFor("turn-bg-done", "/repo")),
    2000,
    "completed background turn",
  );
  expect(
    events.filter((event) => event.type === "turn.completed"),
  ).toHaveLength(1);
  expect(
    await withTimeout(
      manager.cancelBackgroundTask("turn-bg-done", "toolu-bg"),
      2000,
      "cancel retained task",
    ),
  ).toBe(true);
  expect(stops).toEqual(["task-cli-1"]);
  // The successful cancel cleaned the retained entry, so a repeated stop reports false.
  expect(await manager.cancelBackgroundTask("turn-bg-done", "toolu-bg")).toBe(
    false,
  );
  expect(
    await manager.cancelBackgroundTask("turn-bg-done", "toolu-unknown"),
  ).toBe(false);
  expect(stops).toEqual(["task-cli-1"]);
});

test("post-terminal task notifications still publish without a second turn terminal", async () => {
  const stops: string[] = [];
  const release = deferred<void>();
  const events: TurnEvent[] = [];
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      queryWithStopTask(
        () =>
          (async function* () {
            yield taskStartedMessage();
            yield successResult();
            await withTimeout(release.promise, 2000, "post-terminal release");
            yield taskNotificationMessage({ status: "stopped" });
            yield textDelta("late text");
            yield successResult();
          })(),
        stops,
      ),
  });

  const turn = manager.startTurn(paramsFor("turn-post", "/repo"), (event) => {
    events.push(event);
  });
  const deadline = Date.now() + 2000;
  while (!events.some((event) => event.type === "turn.completed")) {
    if (Date.now() > deadline)
      throw new Error("timed out waiting for turn.completed");
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  // The still-open post-terminal stream must not block cancelling its live task.
  expect(
    await withTimeout(
      manager.cancelBackgroundTask("turn-post", "toolu-bg"),
      2000,
      "cancel during post-terminal stream",
    ),
  ).toBe(true);
  expect(stops).toEqual(["task-cli-1"]);

  release.resolve();
  await withTimeout(turn, 2000, "post-terminal turn");
  const jobs = events.filter(
    (event) => event.type === "background.job.updated",
  ) as Array<{ job_id: string; status: string }>;
  expect(jobs.map((event) => [event.job_id, event.status])).toEqual([
    ["toolu-bg", "running"],
    ["toolu-bg", "cancelled"],
  ]);
  expect(
    events.filter((event) => event.type === "turn.completed"),
  ).toHaveLength(1);
  expect(
    events.some(
      (event) => event.type === "text.delta" && event.text === "late text",
    ),
  ).toBe(false);
  expect(await manager.cancelBackgroundTask("turn-post", "toolu-bg")).toBe(
    false,
  );
  expect(stops).toEqual(["task-cli-1"]);
});

test("completed result forwards SDK token usage", async () => {
  const queryFn: SessionManagerOptions["queryFn"] = () =>
    (async function* () {
      yield textDelta("done");
      yield {
        type: "result",
        subtype: "success",
        result: "done",
        total_cost_usd: 0.02,
        usage: { input_tokens: 11, output_tokens: 7 },
      };
    })();
  const manager = new SessionManager({
    claudePath: HOST_CLI,
    createMcpServer: () => ({ marker: "injected-mcp" }),
    queryFn,
  });
  const events = await withTimeout(
    runTurn(manager, paramsFor("turn-usage", "/a")),
    2000,
    "usage turn",
  );
  const completed = events.find((event) => event.type === "turn.completed");
  expect(completed).toEqual({
    type: "turn.completed",
    turn_id: "turn-usage",
    usage: {
      input_tokens: 11,
      output_tokens: 7,
      total_tokens: 18,
      cost_usd: 0.02,
    },
  });
});

test("restricted browser subagent turns only expose the braid-browser MCP server", async () => {
  const captured: QueryOptions[] = [];
  const manager = new SessionManager({
    createMcpServer: () => ({ marker: "injected-mcp" }),
    queryFn: ({ options }) => {
      captured.push(options);
      return (async function* () {
        yield successResult();
      })();
    },
  });

  await withTimeout(
    runTurn(
      manager,
      paramsFor("turn-restricted", "/repo", {
        env: {
          BRAID_HOST_URL: "http://127.0.0.1:7420",
          BRAID_BROWSER_TOKEN: "scoped-browser-token",
          BRAID_BROWSER_RESTRICTED: "1",
          BRAID_BROWSER_SUBAGENT_ID: "run-1",
        },
      }),
    ),
    2000,
    "restricted browser turn",
  );

  const options = captured[0];
  expect(options.allowedTools).toEqual(["mcp__braid-browser__*"]);
  expect(options.disallowedTools).toContain("Bash");
  expect(options.disallowedTools).toContain("Write");
  expect(Object.keys(options.mcpServers)).toEqual(["braid-browser"]);
  const browser = options.mcpServers["braid-browser"];
  expect(browser.type).toBe("http");
  expect(browser.url).toBe("http://127.0.0.1:7420/mcp");
  expect(browser.headers).toEqual({
    Authorization: "Bearer scoped-browser-token",
  });
  expect(containsInjectedServer(options, false)).toBe(false);
  expect(options.env.BRAID_BROWSER_SUBAGENT_ID).toBe("run-1");
});

function usageAssistantMessage(
  usage: Record<string, unknown>,
  options: {
    model?: string;
    sessionId?: string;
    blocks?: Record<string, unknown>[];
    parentToolUseId?: string;
  } = {},
): Record<string, unknown> {
  return {
    type: "assistant",
    message: {
      id: "msg-usage",
      role: "assistant",
      model: options.model ?? "claude-test",
      content: options.blocks ?? [{ type: "text", text: "answer" }],
      usage,
    },
    parent_tool_use_id: options.parentToolUseId ?? null,
    uuid: "u-usage",
    session_id: options.sessionId ?? "s",
  };
}

function usageResult(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    type: "result",
    subtype: "success",
    result: "ok",
    usage: { input_tokens: 1, output_tokens: 1 },
    session_id: "s",
    ...overrides,
  };
}

function contextUsageEvents(events: TurnEvent[]): Array<{
  type: string;
  turn_id: string;
  used_tokens: number;
  window_tokens: number;
}> {
  return events.filter((event) => event.type === "context.usage") as Array<{
    type: string;
    turn_id: string;
    used_tokens: number;
    window_tokens: number;
  }>;
}

test("result modelUsage window and assistant usage emit context.usage before turn.completed", async () => {
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      (async function* () {
        yield usageAssistantMessage(
          {
            input_tokens: 100,
            cache_creation_input_tokens: 20,
            cache_read_input_tokens: 30,
            output_tokens: 5,
          },
          { model: "claude-current", sessionId: "session-one" },
        );
        yield usageResult({
          total_cost_usd: 0.01,
          usage: { input_tokens: 999, output_tokens: 1 },
          modelUsage: {
            "claude-other": { contextWindow: 128000 },
            "claude-current": { contextWindow: 200000 },
          },
          session_id: "session-one",
        });
      })(),
  });

  const events = await withTimeout(
    runTurn(manager, paramsFor("turn-context", "/repo")),
    2000,
    "context usage turn",
  );
  expect(contextUsageEvents(events)).toEqual([
    {
      type: "context.usage",
      turn_id: "turn-context",
      used_tokens: 155,
      window_tokens: 200000,
    },
  ]);
  const usageIndex = events.findIndex(
    (event) => event.type === "context.usage",
  );
  const completedIndex = events.findIndex(
    (event) => event.type === "turn.completed",
  );
  expect(usageIndex).toBeGreaterThanOrEqual(0);
  expect(usageIndex).toBeLessThan(completedIndex);
  expect(events[completedIndex]).toMatchObject({
    type: "turn.completed",
    turn_id: "turn-context",
    usage: {
      input_tokens: 999,
      output_tokens: 1,
      total_tokens: 1000,
    },
  });
});

test("result.usage fallback emits context.usage from a single modelUsage entry", async () => {
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () =>
      (async function* () {
        yield usageResult({
          usage: {
            input_tokens: 10,
            cache_creation_input_tokens: 2,
            cache_read_input_tokens: 3,
            output_tokens: 5,
          },
          modelUsage: { "claude-only": { contextWindow: 50000 } },
          session_id: "session-fallback",
        });
      })(),
  });

  const events = await withTimeout(
    runTurn(manager, paramsFor("turn-fallback", "/repo")),
    2000,
    "fallback usage turn",
  );
  expect(contextUsageEvents(events)).toEqual([
    {
      type: "context.usage",
      turn_id: "turn-fallback",
      used_tokens: 20,
      window_tokens: 50000,
    },
  ]);
  expect(
    events.findIndex((event) => event.type === "context.usage"),
  ).toBeLessThan(events.findIndex((event) => event.type === "turn.completed"));
});

test("missing or zero context window does not emit context.usage", async () => {
  let call = 0;
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () => {
      call += 1;
      return (async function* () {
        yield usageAssistantMessage(
          { input_tokens: 50, output_tokens: 5 },
          { sessionId: "session-zero" },
        );
        if (call === 1) {
          yield usageResult({
            usage: { input_tokens: 50, output_tokens: 5 },
            modelUsage: { "claude-zero": { contextWindow: 0 } },
            session_id: "session-zero",
          });
        } else {
          yield usageResult({
            usage: { input_tokens: 50, output_tokens: 5 },
            session_id: "session-zero",
          });
        }
      })();
    },
  });

  const zeroWindow = await withTimeout(
    runTurn(manager, paramsFor("turn-zero", "/repo")),
    2000,
    "zero window turn",
  );
  expect(contextUsageEvents(zeroWindow)).toHaveLength(0);
  expect(zeroWindow.some((event) => event.type === "turn.completed")).toBe(
    true,
  );

  const absentWindow = await withTimeout(
    runTurn(manager, paramsFor("turn-absent", "/repo")),
    2000,
    "absent window turn",
  );
  expect(contextUsageEvents(absentWindow)).toHaveLength(0);
  expect(absentWindow.some((event) => event.type === "turn.completed")).toBe(
    true,
  );
});

test("cached session window emits live assistant context.usage on a later turn", async () => {
  let call = 0;
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () => {
      call += 1;
      const turn = call;
      return (async function* () {
        if (turn === 1) {
          yield usageAssistantMessage(
            { input_tokens: 100, output_tokens: 10 },
            { model: "claude-live", sessionId: "session-cache" },
          );
          yield usageResult({
            usage: { input_tokens: 100, output_tokens: 10 },
            modelUsage: { "claude-live": { contextWindow: 50000 } },
            session_id: "session-cache",
          });
          return;
        }
        yield usageAssistantMessage(
          { input_tokens: 50, cache_read_input_tokens: 20, output_tokens: 10 },
          { model: "claude-live", sessionId: "session-cache" },
        );
        // A child run's assistant message carries its own usage and must not
        // overwrite the main session occupancy.
        yield usageAssistantMessage(
          { input_tokens: 40000, output_tokens: 1 },
          {
            model: "claude-child",
            sessionId: "session-cache",
            parentToolUseId: "toolu-child",
          },
        );
        yield textDelta("after assistant");
        yield usageResult({
          usage: {
            input_tokens: 50,
            cache_read_input_tokens: 20,
            output_tokens: 10,
          },
          session_id: "session-cache",
        });
      })();
    },
  });

  const firstTurn = await withTimeout(
    runTurn(manager, paramsFor("turn-cache-1", "/repo")),
    2000,
    "first cached turn",
  );
  expect(contextUsageEvents(firstTurn)).toEqual([
    {
      type: "context.usage",
      turn_id: "turn-cache-1",
      used_tokens: 110,
      window_tokens: 50000,
    },
  ]);

  const secondTurn = await withTimeout(
    runTurn(manager, paramsFor("turn-cache-2", "/repo")),
    2000,
    "second cached turn",
  );
  expect(contextUsageEvents(secondTurn)).toEqual([
    {
      type: "context.usage",
      turn_id: "turn-cache-2",
      used_tokens: 80,
      window_tokens: 50000,
    },
  ]);
  const usageIndex = secondTurn.findIndex(
    (event) => event.type === "context.usage",
  );
  const textIndex = secondTurn.findIndex(
    (event) => event.type === "text.delta" && event.text === "after assistant",
  );
  const completedIndex = secondTurn.findIndex(
    (event) => event.type === "turn.completed",
  );
  expect(usageIndex).toBeGreaterThanOrEqual(0);
  expect(usageIndex).toBeLessThan(textIndex);
  expect(textIndex).toBeLessThan(completedIndex);
});

test("switching models within a session isolates the cached context window", async () => {
  let call = 0;
  const manager = new SessionManager({
    createMcpServer: emptyMcpServer,
    queryFn: () => {
      call += 1;
      const turn = call;
      return (async function* () {
        if (turn === 1) {
          yield usageAssistantMessage(
            { input_tokens: 100, output_tokens: 10 },
            { model: "claude-a", sessionId: "session-switch" },
          );
          yield usageResult({
            usage: { input_tokens: 100, output_tokens: 10 },
            modelUsage: { "claude-a": { contextWindow: 200000 } },
            session_id: "session-switch",
          });
          return;
        }
        if (turn === 2) {
          // Model switch: the assistant frame arrives before the result reports
          // model B's window, so the cached model-A window must not publish.
          yield usageAssistantMessage(
            { input_tokens: 50, output_tokens: 5 },
            { model: "claude-b", sessionId: "session-switch" },
          );
          yield usageResult({
            usage: { input_tokens: 50, output_tokens: 5 },
            modelUsage: { "claude-b": { contextWindow: 1000000 } },
            session_id: "session-switch",
          });
          return;
        }
        // Another switch whose result reports no window stays hidden instead of
        // falling back to a previously cached model's window.
        yield usageAssistantMessage(
          { input_tokens: 20, output_tokens: 2 },
          { model: "claude-c", sessionId: "session-switch" },
        );
        yield usageResult({
          usage: { input_tokens: 20, output_tokens: 2 },
          session_id: "session-switch",
        });
      })();
    },
  });

  const modelA = await withTimeout(
    runTurn(manager, paramsFor("turn-model-a", "/repo")),
    2000,
    "model A turn",
  );
  expect(contextUsageEvents(modelA)).toEqual([
    {
      type: "context.usage",
      turn_id: "turn-model-a",
      used_tokens: 110,
      window_tokens: 200000,
    },
  ]);

  const modelB = await withTimeout(
    runTurn(manager, paramsFor("turn-model-b", "/repo")),
    2000,
    "model B turn",
  );
  expect(contextUsageEvents(modelB)).toEqual([
    {
      type: "context.usage",
      turn_id: "turn-model-b",
      used_tokens: 55,
      window_tokens: 1000000,
    },
  ]);
  expect(
    modelB.findIndex((event) => event.type === "context.usage"),
  ).toBeLessThan(modelB.findIndex((event) => event.type === "turn.completed"));

  const modelC = await withTimeout(
    runTurn(manager, paramsFor("turn-model-c", "/repo")),
    2000,
    "model C turn",
  );
  expect(contextUsageEvents(modelC)).toHaveLength(0);
  expect(modelC.some((event) => event.type === "turn.completed")).toBe(true);
});
