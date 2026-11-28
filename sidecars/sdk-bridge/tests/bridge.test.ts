import { expect, test } from "bun:test";
import type {
  SessionManagerOptions,
  TurnEvent,
  TurnParams,
} from "../src/bridge";
import { createNdjsonBridge, SessionManager } from "../src/bridge";

const HOST_CLI = "/usr/local/bin/claude";
type QueryOptions = Record<string, any>;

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
  if (supervisedOptions.hooks) {
    for (const matchers of Object.values(
      supervisedOptions.hooks as Record<string, unknown>,
    )) {
      expect(Array.isArray(matchers)).toBe(true);
    }
  }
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

test("concurrent turns keep per-query cwd and env isolated", async () => {
  const originalConfigDir = process.env.CLAUDE_CONFIG_DIR;
  const captured: QueryOptions[] = [];
  const bothStarted = deferred<void>();
  const options: SessionManagerOptions = {
    createMcpServer: () => ({}),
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
      createMcpServer: () => ({}),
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
    createMcpServer: () => ({}),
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
      for (const raw of line.split("\n")) {
        if (!raw.trim()) continue;
        const parsed = JSON.parse(raw) as Record<string, unknown>;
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
