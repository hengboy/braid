/** @vitest-environment jsdom */

import type {
  BrowserAction,
  BrowserApproval,
  BrowserDownload,
  BrowserDownloadProgress,
  BrowserHostFacts,
  BrowserLocalServerEntry,
  BrowserNetworkResponse,
  BrowserPagePrompt,
  BrowserPolicy,
  BrowserRuntimeStatusResponse,
  BrowserSession,
  BrowserSpace,
  BrowserSubagentDetailResponse,
  BrowserSubagentHostFacts,
  BrowserSubagentRun,
  BrowserSubagentStep,
  BrowserVisitEntry,
  ControlLease,
  EventEnvelope,
  StartBrowserSubagentRequest,
} from "@braid/protocol-ts";
import { describe, expect, it, vi } from "vitest";
import {
  BrowserClient,
  type BrowserSocket,
  encodeScreencastFrame,
  parseBrowserHostMessage,
  parseScreencastFrame,
  SCREENCAST_FRAME_FLAG_KEYFRAME,
  SCREENCAST_FRAME_FORMAT_JPEG,
  SCREENCAST_FRAME_FORMAT_PNG,
  SCREENCAST_FRAME_HEADER_LEN,
} from "../browser-client";
import { HttpError } from "../http-client";
import { createBraidStore } from "../store";

function jsonResponse(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
    text: async () => JSON.stringify(body),
  } as unknown as Response;
}

type RecordedRequest = {
  url: string;
  method: string;
  headers: Record<string, string>;
  body: unknown;
  credentials?: RequestCredentials;
};

function requestRecorder(responder: (request: RecordedRequest) => Response): {
  fetchImpl: (url: string, init?: RequestInit) => Promise<Response>;
  calls: RecordedRequest[];
} {
  const calls: RecordedRequest[] = [];
  const fetchImpl = async (url: string, init?: RequestInit) => {
    const headers = (init?.headers ?? {}) as Record<string, string>;
    const recorded: RecordedRequest = {
      url,
      method: init?.method ?? "GET",
      headers,
      body: typeof init?.body === "string" ? JSON.parse(init.body) : undefined,
      credentials: init?.credentials,
    };
    calls.push(recorded);
    return responder(recorded);
  };
  return { fetchImpl, calls };
}

class FakeSocket implements BrowserSocket {
  readyState = 0;
  binaryType?: string;
  sent: string[] = [];
  closed = false;
  onopen?: () => void;
  onmessage?: (event: { data: unknown }) => void;
  onclose?: () => void;
  onerror?: () => void;

  constructor(
    readonly url: string,
    readonly protocols: string[],
  ) {}

  send(data: string | ArrayBufferLike | Blob | ArrayBufferView): void {
    if (typeof data === "string") {
      this.sent.push(data);
    }
  }

  close(): void {
    this.closed = true;
    this.readyState = 3;
    this.onclose?.();
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  pushJson(value: unknown): void {
    this.onmessage?.({ data: JSON.stringify(value) });
  }

  pushBinary(bytes: Uint8Array): void {
    this.onmessage?.({ data: bytes });
  }
}

const EMPTY_POLICY: BrowserPolicy = {
  default_read: "allow",
  default_execute: "ask",
  default_download: "ask",
  default_upload: "ask",
  allow_script_evaluation: false,
  trusted_dev_origins: [],
  allowed_origins: [],
  blocked_origins: [],
  allowed_localhost_ports: [],
  rules: [],
  updated_at: 1,
};

function spaceFixture(overrides: Partial<BrowserSpace> = {}): BrowserSpace {
  return {
    space_id: "space-1",
    project_id: "project-1",
    name: "Braid",
    profile_dir_name: "project-project-1",
    display_mode: "headful",
    policy: EMPTY_POLICY,
    status: "active",
    browser_version: "131.0",
    pid: 42,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function sessionFixture(
  overrides: Partial<BrowserSession> = {},
): BrowserSession {
  return {
    session_id: "session-1",
    space_id: "space-1",
    thread_id: null,
    target_id: "target-1",
    url: "https://example.com",
    title: "Example",
    favicon_url: null,
    muted: false,
    loading: false,
    status: "active",
    last_snapshot_id: null,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function promptFixture(
  overrides: Partial<BrowserPagePrompt> = {},
): BrowserPagePrompt {
  return {
    prompt_id: "prompt-1",
    session_id: "session-1",
    kind: "confirm",
    message: "Leave site?",
    default_value: null,
    origin: "https://example.com",
    permission: null,
    created_at: 1,
    ...overrides,
  };
}

function leaseFixture(overrides: Partial<ControlLease> = {}): ControlLease {
  return {
    session_id: "session-1",
    lease_id: "lease-1",
    owner_kind: "agent",
    owner_id: "agent-1",
    fencing_token: 7,
    status: "active",
    acquired_at: 1,
    expires_at: 10,
    updated_at: 1,
    ...overrides,
  };
}

function approvalFixture(
  overrides: Partial<BrowserApproval> = {},
): BrowserApproval {
  return {
    approval_id: "approval-1",
    session_id: "session-1",
    thread_id: null,
    turn_id: null,
    action_kind: "upload_file",
    target_origin: "https://example.com",
    payload_summary: {},
    status: "pending",
    decided_by: null,
    created_at: 1,
    decided_at: null,
    ...overrides,
  };
}

function downloadFixture(
  overrides: Partial<BrowserDownload> = {},
): BrowserDownload {
  return {
    download_id: "download-1",
    session_id: "session-1",
    url: "https://example.com/file.pdf",
    redirect_origin: null,
    filename: "file.pdf",
    mime: "application/pdf",
    size_bytes: 128,
    sandbox_path: "/sandbox/session-1/downloads/file.pdf",
    status: "completed",
    approval_id: null,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function progressFixture(
  overrides: Partial<BrowserDownloadProgress> = {},
): BrowserDownloadProgress {
  return {
    runtime: "downloading",
    source: "chrome-for-testing",
    version: "131.0",
    bytes_downloaded: 50,
    total_bytes: 100,
    percent: 50,
    message: null,
    error: null,
    install_path: null,
    updated_at: 1,
    ...overrides,
  };
}

function actionHostFactsFixture(
  overrides: Partial<BrowserHostFacts> = {},
): BrowserHostFacts {
  return {
    facts: [],
    final_url: "https://example.com",
    origin: "https://example.com",
    navigation_hops: [],
    blocked_redirect_count: 0,
    uploads_cleared: false,
    masked: false,
    download_path: null,
    screenshot_blob_sha256: null,
    ...overrides,
  };
}

function subagentHostFactsFixture(
  overrides: Partial<BrowserSubagentHostFacts> = {},
): BrowserSubagentHostFacts {
  return {
    visited_origins: ["https://example.com"],
    blocked_origins: [],
    denied_approvals: 0,
    masked_pages: 0,
    uploads_cleared: 0,
    action_count: 1,
    final_url: "https://example.com",
    screenshot_blob_sha256s: [],
    ...overrides,
  };
}

function subagentRunFixture(
  overrides: Partial<BrowserSubagentRun> = {},
): BrowserSubagentRun {
  return {
    run_id: "run-1",
    space_id: "space-1",
    session_id: "session-1",
    project_id: "project-1",
    thread_id: "thread-1",
    parent_turn_id: null,
    actor: "agent-1",
    task: "Summarize the docs",
    status: "running",
    fencing_token: 7,
    isolated_tools_only: true,
    step_count: 1,
    final_url: "https://example.com",
    untrusted_summary: null,
    host_facts: subagentHostFactsFixture(),
    screenshot_blob_sha256s: [],
    error: null,
    created_at: 1,
    updated_at: 1,
    finished_at: null,
    ...overrides,
  };
}

function subagentStepFixture(
  overrides: Partial<BrowserSubagentStep> = {},
): BrowserSubagentStep {
  return {
    step_id: "step-1",
    run_id: "run-1",
    seq: 1,
    tool: "browser_navigate",
    origin: "https://example.com",
    status: "ok",
    summary: "Opened the docs",
    screenshot_blob_sha256: null,
    host_facts: actionHostFactsFixture(),
    created_at: 1,
    duration_ms: 12,
    ...overrides,
  };
}

function subagentDetailFixture(
  overrides: Partial<BrowserSubagentDetailResponse> = {},
): BrowserSubagentDetailResponse {
  return {
    run: subagentRunFixture(),
    steps: [subagentStepFixture()],
    ...overrides,
  };
}

describe("parseScreencastFrame", () => {
  it("decodes the little-endian header and payload slice", () => {
    const payload = new Uint8Array([0xff, 0xd8, 0x11, 0x22, 0x33]);
    const encoded = encodeScreencastFrame(
      {
        version: 1,
        flags: SCREENCAST_FRAME_FLAG_KEYFRAME,
        seq: 0x1_0000_0002,
        width: 1280,
        height: 720,
        dprX100: 200,
        format: SCREENCAST_FRAME_FORMAT_JPEG,
        payloadLen: payload.byteLength,
      },
      payload,
    );
    expect(encoded.byteLength).toBe(
      SCREENCAST_FRAME_HEADER_LEN + payload.byteLength,
    );

    const parsed = parseScreencastFrame(encoded);
    expect(parsed).not.toBeNull();
    expect(parsed?.header.seq).toBe(0x1_0000_0002);
    expect(parsed?.seq).toBe(0x1_0000_0002);
    expect(parsed?.width).toBe(1280);
    expect(parsed?.height).toBe(720);
    expect(parsed?.dpr).toBe(2);
    expect(parsed?.keyframe).toBe(true);
    expect(parsed?.format).toBe("jpeg");
    expect(parsed?.mime).toBe("image/jpeg");
    expect(Array.from(parsed?.payload ?? [])).toEqual(Array.from(payload));

    const fromArrayBuffer = parseScreencastFrame(
      encoded.buffer.slice(
        encoded.byteOffset,
        encoded.byteOffset + encoded.byteLength,
      ) as ArrayBuffer,
    );
    expect(fromArrayBuffer?.seq).toBe(parsed?.seq);
  });

  it("decodes a PNG frame with the image/png mime", () => {
    const payload = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a]);
    const encoded = encodeScreencastFrame(
      {
        version: 1,
        flags: SCREENCAST_FRAME_FLAG_KEYFRAME,
        seq: 9,
        width: 640,
        height: 480,
        dprX100: 100,
        format: SCREENCAST_FRAME_FORMAT_PNG,
        payloadLen: payload.byteLength,
      },
      payload,
    );
    const parsed = parseScreencastFrame(encoded);
    expect(parsed).not.toBeNull();
    expect(parsed?.format).toBe("png");
    expect(parsed?.mime).toBe("image/png");
    expect(Array.from(parsed?.payload ?? [])).toEqual(Array.from(payload));
  });

  it("rejects short buffers, bad magic, bad version and payload-length mismatch", () => {
    const encoded = encodeScreencastFrame(
      {
        version: 1,
        flags: 0,
        seq: 1,
        width: 10,
        height: 10,
        dprX100: 100,
        format: SCREENCAST_FRAME_FORMAT_JPEG,
        payloadLen: 2,
      },
      new Uint8Array([1, 2]),
    );
    expect(parseScreencastFrame(encoded.subarray(0, 28))).toBeNull();

    const badMagic = encoded.slice();
    badMagic[0] = 0x58;
    expect(parseScreencastFrame(badMagic)).toBeNull();

    const badVersion = encoded.slice();
    badVersion[4] = 2;
    expect(parseScreencastFrame(badVersion)).toBeNull();

    const badPayload = encoded.slice();
    new DataView(badPayload.buffer).setUint32(25, 9, true);
    expect(parseScreencastFrame(badPayload)).toBeNull();
  });
});

describe("BrowserSessionStream", () => {
  it("derives the browser socket URL, negotiates auth and flushes queued controls", () => {
    const sockets: FakeSocket[] = [];
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000/",
      token: "secret-token",
      makeSocket: (url, protocols) => {
        const socket = new FakeSocket(url, protocols);
        sockets.push(socket);
        return socket;
      },
    });
    const clientWithoutBasePath = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      wsUrl: "ws://127.0.0.1:9000/ws/rpc",
      token: "secret-token",
      makeSocket: (url, protocols) => {
        const socket = new FakeSocket(url, protocols);
        sockets.push(socket);
        return socket;
      },
    });
    expect(sockets).toHaveLength(0);

    const stream = client.connectSession("session-1");
    const secondStream = clientWithoutBasePath.connectSession("session 2");
    const socket = sockets[0];
    expect(socket).toBeDefined();
    expect(socket?.url).toBe("ws://127.0.0.1:9000/ws/browser/session-1");
    expect(socket?.protocols).toEqual(["braid.v1", "auth.secret-token"]);
    expect(socket?.binaryType).toBe("arraybuffer");
    expect(sockets[1]?.url).toBe("ws://127.0.0.1:9000/ws/browser/session%202");
    expect(stream.getStatus()).toBe("connecting");

    stream.startScreencast({
      maxWidth: 1600,
      maxHeight: 1000,
      maxFps: 30,
      dprX100: 200,
    });
    stream.sendInput({ kind: "click", x: 10, y: 20, button: "left" });
    stream.openNativeWindow({ x: 100, y: 50, width: 900, height: 700 });
    stream.resize(800, 600, 200);
    expect(socket?.sent).toEqual([]);

    socket?.open();
    expect(stream.getStatus()).toBe("open");
    const frames = (socket?.sent ?? []).map(
      (raw) => JSON.parse(raw) as Record<string, unknown>,
    );
    expect(frames[0]).toEqual({
      type: "subscribe",
      session_id: "session-1",
    });
    expect(frames[1]).toMatchObject({
      type: "start_screencast",
      session_id: "session-1",
      max_width: 1600,
      max_height: 1000,
      max_fps: 30,
      dpr_x100: 200,
    });
    expect(frames[2]).toMatchObject({
      type: "input",
      session_id: "session-1",
      event: { kind: "click", x: 10, y: 20, button: "left" },
    });
    expect(frames[3]).toMatchObject({
      type: "open_native_window",
      session_id: "session-1",
      main_window_bounds: { x: 100, y: 50, width: 900, height: 700 },
    });
    expect(frames[4]).toMatchObject({
      type: "input",
      session_id: "session-1",
      event: {
        kind: "resize",
        width: 800,
        height: 600,
        dpr_x100: 200,
      },
    });

    stream.close();
    secondStream.close();
    expect(socket?.closed).toBe(true);
  });

  it("dispatches decoded binary frames and typed host messages to listeners", () => {
    let socket: FakeSocket | null = null;
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      makeSocket: (url, protocols) => {
        socket = new FakeSocket(url, protocols);
        return socket;
      },
    });
    const onFrame = vi.fn();
    const onMessage = vi.fn();
    const onError = vi.fn();
    const stream = client.connectSession("session-1", {
      onFrame,
      onMessage,
      onError,
    });
    const detachedListener = vi.fn();
    const unsubscribe = stream.subscribe({ onMessage: detachedListener });
    expect(socket).not.toBeNull();
    const activeSocket = socket as unknown as FakeSocket;
    expect(activeSocket.protocols).toEqual(["braid.v1"]);

    const encoded = encodeScreencastFrame(
      {
        version: 1,
        flags: 0,
        seq: 4,
        width: 800,
        height: 600,
        dprX100: 100,
        format: SCREENCAST_FRAME_FORMAT_JPEG,
        payloadLen: 1,
      },
      new Uint8Array([7]),
    );
    activeSocket.pushBinary(encoded);
    expect(onFrame).toHaveBeenCalledTimes(1);
    expect(onFrame.mock.calls[0]?.[0]).toMatchObject({
      seq: 4,
      width: 800,
      height: 600,
      mime: "image/jpeg",
    });

    activeSocket.pushJson({ type: "lease_changed", session_id: "session-1" });
    expect(onMessage).toHaveBeenCalledWith({
      type: "lease_changed",
      session_id: "session-1",
      lease: null,
    });
    expect(detachedListener).toHaveBeenCalledTimes(1);

    activeSocket.pushJson({ type: "future_frame", value: 1 });
    expect(onMessage).toHaveBeenLastCalledWith({ type: "unknown" });

    activeSocket.pushJson({
      type: "error",
      code: "policy_denied",
      message: "no",
    });
    expect(onError).toHaveBeenCalledWith({
      type: "error",
      code: "policy_denied",
      message: "no",
    });

    activeSocket.pushJson({ type: "pong", server_time: 99 });
    expect(onMessage).toHaveBeenLastCalledWith({
      type: "pong",
      server_time: 99,
    });

    const listenerCallsBeforeUnsubscribe = detachedListener.mock.calls.length;
    expect(listenerCallsBeforeUnsubscribe).toBe(4);
    unsubscribe();
    activeSocket.pushJson({
      type: "session_updated",
      session: sessionFixture(),
    });
    expect(detachedListener).toHaveBeenCalledTimes(
      listenerCallsBeforeUnsubscribe,
    );
    expect(parseBrowserHostMessage("not json")).toBeNull();
  });
});

describe("parseBrowserHostMessage subagent frames", () => {
  it("parses subagent_updated and subagent_step_recorded frames", () => {
    const run = subagentRunFixture();
    const step = subagentStepFixture();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({ type: "subagent_updated", run }),
      ),
    ).toEqual({ type: "subagent_updated", run });
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "subagent_step_recorded",
          run_id: "run-1",
          step,
        }),
      ),
    ).toEqual({
      type: "subagent_step_recorded",
      run_id: "run-1",
      step,
    });
  });

  it("rejects malformed subagent frames", () => {
    expect(
      parseBrowserHostMessage(JSON.stringify({ type: "subagent_updated" })),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({ type: "subagent_updated", run: "nope" }),
      ),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "subagent_step_recorded",
          step: subagentStepFixture(),
        }),
      ),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "subagent_step_recorded",
          run_id: 7,
          step: subagentStepFixture(),
        }),
      ),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "subagent_step_recorded",
          run_id: "run-1",
          step: null,
        }),
      ),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({ type: "subagent_updated", run: {} }),
      ),
    ).toBeNull();
    for (const field of ["host_facts", "run_id", "session_id", "status"]) {
      const partialRun: Record<string, unknown> = {
        ...subagentRunFixture(),
      };
      delete partialRun[field];
      expect(
        parseBrowserHostMessage(
          JSON.stringify({ type: "subagent_updated", run: partialRun }),
        ),
      ).toBeNull();
    }
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "subagent_step_recorded",
          run_id: "run-1",
          step: {},
        }),
      ),
    ).toBeNull();
    const stepWithoutHostFacts: Record<string, unknown> = {
      ...subagentStepFixture(),
    };
    delete stepWithoutHostFacts.host_facts;
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "subagent_step_recorded",
          run_id: "run-1",
          step: stepWithoutHostFacts,
        }),
      ),
    ).toBeNull();
    const stepWithoutMasked: Record<string, unknown> = {
      ...subagentStepFixture(),
      host_facts: { ...actionHostFactsFixture() },
    };
    delete (stepWithoutMasked.host_facts as Record<string, unknown>).masked;
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "subagent_step_recorded",
          run_id: "run-1",
          step: stepWithoutMasked,
        }),
      ),
    ).toBeNull();
  });

  it("dispatches subagent frames on a browser stream", () => {
    let socket: FakeSocket | null = null;
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      makeSocket: (url, protocols) => {
        socket = new FakeSocket(url, protocols);
        return socket;
      },
    });
    const onMessage = vi.fn();
    client.connectSession("session-1", { onMessage });
    const activeSocket = socket as unknown as FakeSocket;
    const run = subagentRunFixture();
    const step = subagentStepFixture();
    activeSocket.pushJson({ type: "subagent_updated", run });
    activeSocket.pushJson({
      type: "subagent_step_recorded",
      run_id: "run-1",
      step,
    });
    expect(onMessage).toHaveBeenNthCalledWith(1, {
      type: "subagent_updated",
      run,
    });
    expect(onMessage).toHaveBeenNthCalledWith(2, {
      type: "subagent_step_recorded",
      run_id: "run-1",
      step,
    });
  });

  it("parses agent_cursor frames and rejects malformed payloads", () => {
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "agent_cursor",
          session_id: "session-1",
          x: 120.5,
          y: 240.25,
          action_kind: "click",
          label: "Click e1",
          timestamp_ms: 1700000000000,
        }),
      ),
    ).toEqual({
      type: "agent_cursor",
      session_id: "session-1",
      x: 120.5,
      y: 240.25,
      action_kind: "click",
      label: "Click e1",
      timestamp_ms: 1700000000000,
    });

    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "agent_cursor",
          session_id: "session-1",
          x: 10,
          y: 20,
          timestamp_ms: 42,
        }),
      ),
    ).toEqual({
      type: "agent_cursor",
      session_id: "session-1",
      x: 10,
      y: 20,
      action_kind: null,
      label: null,
      timestamp_ms: 42,
    });

    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "agent_cursor",
          x: 10,
          y: 20,
          timestamp_ms: 42,
        }),
      ),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "agent_cursor",
          session_id: "session-1",
          x: "bad",
          y: 20,
          timestamp_ms: 42,
        }),
      ),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "agent_cursor",
          session_id: "session-1",
          x: 10,
          y: 20,
        }),
      ),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(JSON.stringify({ type: "future_cursor_v2" })),
    ).toEqual({ type: "unknown" });
  });
});

describe("BrowserClient HTTP surface", () => {
  it("binds every prototype method so detached references stay callable", async () => {
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.includes("/spaces")) {
        return jsonResponse({ spaces: [spaceFixture()] });
      }
      if (request.url.includes("/respond")) {
        return jsonResponse({
          approval: approvalFixture({ status: "approved" }),
        });
      }
      return jsonResponse({ sessions: [] });
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      token: "tok",
      fetchImpl,
    });
    const prototypeMethods = Object.getOwnPropertyNames(
      BrowserClient.prototype,
    ).filter((name) => name !== "constructor");
    expect(prototypeMethods.length).toBeGreaterThan(20);
    for (const name of prototypeMethods) {
      expect(
        Object.hasOwn(client, name),
        `BrowserClient.${name} must be bound as an own property`,
      ).toBe(true);
    }

    const detachedSpaceList = client.listSpaces;
    const spaces = await detachedSpaceList("project-1");
    expect(spaces).toHaveLength(1);
    expect(calls[0]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/spaces?project_id=project-1",
    );
    expect(calls[0]?.headers.authorization).toBe("Bearer tok");
    expect(calls[0]?.credentials).toBe("omit");

    const detachedRespond = client.respondApproval;
    const approval = await detachedRespond("approval-1", { approved: true });
    expect(approval.status).toBe("approved");
    expect(calls[1]?.method).toBe("POST");
    expect(calls[1]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/approvals/approval-1/respond",
    );
    expect(calls[1]?.body).toEqual({ approved: true });
  });

  it("serializes navigate, takeover, downloads and runtime requests", async () => {
    const navigateResponse = {
      session: sessionFixture({ url: "https://braid.dev/docs" }),
      snapshot: null,
    };
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/navigate")) {
        return jsonResponse(navigateResponse);
      }
      if (request.url.endsWith("/takeover")) {
        return jsonResponse({
          session_id: "session-1",
          lease: leaseFixture({ owner_kind: "human", fencing_token: 8 }),
        });
      }
      if (request.url.includes("/downloads")) {
        return jsonResponse({ downloads: [downloadFixture()] });
      }
      if (request.url.endsWith("/runtime/prepare")) {
        const status: BrowserRuntimeStatusResponse = {
          status: "downloading",
          capabilities: {
            supports_browser: true,
            browser_engine: "chromium",
            supports_native_browser_window: true,
            supports_browser_screencast: true,
            supports_browser_downloads: true,
            supports_browser_devtools: false,
            supports_cft_download: true,
          },
          progress: progressFixture(),
        };
        return jsonResponse(status);
      }
      if (request.url.endsWith("/runtime")) {
        return jsonResponse({
          status: "not_installed",
          capabilities: {
            supports_browser: true,
            browser_engine: "chromium",
            supports_native_browser_window: true,
            supports_browser_screencast: true,
            supports_browser_downloads: true,
            supports_browser_devtools: false,
            supports_cft_download: true,
          },
          progress: null,
        });
      }
      return jsonResponse({}, 404);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });

    const navigated = await client.navigate("session-1", "https://braid.dev");
    expect(navigated.session.url).toBe("https://braid.dev/docs");
    expect(calls[0]?.body).toEqual({ url: "https://braid.dev" });
    expect(calls[0]?.credentials).toBe("include");
    expect(calls[0]?.headers.authorization).toBeUndefined();
    expect(calls[0]?.headers["content-type"]).toBe("application/json");

    const lease = await client.takeover("session-1");
    expect(lease.lease?.owner_kind).toBe("human");
    expect(calls[1]?.body).toEqual({});

    const downloads = await client.listDownloads("session-1", 20);
    expect(downloads).toHaveLength(1);
    expect(calls[2]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session-1/downloads?limit=20",
    );

    const prepared = await client.prepareRuntime();
    expect(prepared.status).toBe("downloading");
    expect(calls[3]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/runtime/prepare",
    );
    expect(calls[3]?.body).toEqual({ force: false });

    const runtime = await client.getRuntimeStatus();
    expect(runtime.status).toBe("not_installed");
  });

  it("serializes browser handoff endpoints and returns the handoff snapshot", async () => {
    const handoff = {
      handoff_id: "handoff-1",
      session_id: "session-1",
      thread_id: null,
      turn_id: null,
      reason: "Sign in",
      next_step: "Continue",
      status: "waiting" as const,
      requested_by: "agent-1",
      created_at: 1,
      updated_at: 1,
      expires_at: 100,
      completed_at: null,
      completed_by: null,
    };
    const snapshot = {
      session: sessionFixture({ status: "waiting_human", handoff }),
      handoff,
      lease: leaseFixture(),
    };
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/handoff/complete")) {
        return jsonResponse({
          ...snapshot,
          handoff: { ...handoff, status: "completed" },
          session: sessionFixture({
            status: "active",
            handoff: { ...handoff, status: "completed" },
          }),
        });
      }
      if (request.url.endsWith("/handoff/cancel")) {
        return jsonResponse({
          ...snapshot,
          handoff: { ...handoff, status: "cancelled" },
        });
      }
      if (request.url.endsWith("/handoff/extend")) {
        return jsonResponse({
          ...snapshot,
          handoff: { ...handoff, expires_at: 200 },
        });
      }
      if (request.url.endsWith("/handoff")) {
        return jsonResponse(snapshot);
      }
      return jsonResponse({}, 404);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });

    const fetched = await client.getHandoff("session-1");
    expect(fetched.handoff?.handoff_id).toBe("handoff-1");
    expect(calls[0]?.method).toBe("GET");
    expect(calls[0]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session-1/handoff",
    );

    const completed = await client.completeHandoff("session-1", {
      by: "human",
    });
    expect(completed.handoff?.status).toBe("completed");
    expect(calls[1]?.method).toBe("POST");
    expect(calls[1]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session-1/handoff/complete",
    );
    expect(calls[1]?.body).toEqual({ by: "human" });

    const cancelled = await client.cancelHandoff("session-1");
    expect(cancelled.handoff?.status).toBe("cancelled");
    expect(calls[2]?.method).toBe("POST");
    expect(calls[2]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session-1/handoff/cancel",
    );
    expect(calls[2]?.body).toEqual({});

    const extended = await client.extendHandoff("session-1", {
      extend_ms: 5000,
    });
    expect(extended.handoff?.expires_at).toBe(200);
    expect(calls[3]?.method).toBe("POST");
    expect(calls[3]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session-1/handoff/extend",
    );
    expect(calls[3]?.body).toEqual({ extend_ms: 5000 });
  });

  it("serializes browser subagent requests and unwraps results", async () => {
    const run = subagentRunFixture();
    const detail = subagentDetailFixture();
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/message")) {
        return jsonResponse({
          run: subagentRunFixture({ updated_at: 2 }),
        });
      }
      if (request.url.endsWith("/stop")) {
        return jsonResponse({
          run: subagentRunFixture({ status: "cancelled", updated_at: 3 }),
        });
      }
      if (request.url.includes("/api/browser/subagents/")) {
        return jsonResponse(detail);
      }
      if (
        request.url.endsWith("/api/browser/subagents") &&
        request.method === "POST"
      ) {
        return jsonResponse({ run });
      }
      if (
        request.url.includes("/api/browser/subagents") &&
        request.method === "GET"
      ) {
        return jsonResponse({ runs: [run] });
      }
      return jsonResponse({}, 404);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });

    const all = await client.listSubagents();
    expect(all).toEqual([run]);
    expect(calls[0]?.method).toBe("GET");
    expect(calls[0]?.url).toBe("http://127.0.0.1:9000/api/browser/subagents");

    const filtered = await client.listSubagents({
      projectId: "project-1",
      sessionId: "session-1",
      threadId: "thread-1",
    });
    expect(filtered.map((item) => item.run_id)).toEqual(["run-1"]);
    expect(calls[1]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/subagents?project_id=project-1&session_id=session-1&thread_id=thread-1",
    );

    await client.listSubagents({
      projectId: null,
      sessionId: null,
      threadId: null,
    });
    expect(calls[2]?.url).toBe("http://127.0.0.1:9000/api/browser/subagents");

    const startRequest: StartBrowserSubagentRequest = {
      project_id: "project-1",
      space_id: "space-1",
      thread_id: "thread-1",
      parent_turn_id: "turn-1",
      task: "Summarize the docs",
      url: "https://example.com",
      max_steps: 4,
    };
    const started = await client.startSubagent(startRequest);
    expect(started.run_id).toBe("run-1");
    expect(calls[3]?.method).toBe("POST");
    expect(calls[3]?.url).toBe("http://127.0.0.1:9000/api/browser/subagents");
    expect(calls[3]?.body).toEqual(startRequest);
    expect(calls[3]?.headers["content-type"]).toBe("application/json");

    const detachedDetail = client.getSubagentDetail;
    const fetchedDetail = await detachedDetail("run/1 2");
    expect(fetchedDetail).toEqual(detail);
    expect(calls[4]?.method).toBe("GET");
    expect(calls[4]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/subagents/run%2F1%202",
    );

    const messaged = await client.messageSubagent("run/1 2", "keep going");
    expect(messaged.updated_at).toBe(2);
    expect(calls[5]?.method).toBe("POST");
    expect(calls[5]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/subagents/run%2F1%202/message",
    );
    expect(calls[5]?.body).toEqual({ message: "keep going" });

    await client.messageSubagent("run-1", {
      message: "next",
      url: "https://example.com/next",
      max_steps: 3,
    });
    expect(calls[6]?.body).toEqual({
      message: "next",
      url: "https://example.com/next",
      max_steps: 3,
    });

    const stopped = await client.stopSubagent("run/1 2");
    expect(stopped.status).toBe("cancelled");
    expect(calls[7]?.method).toBe("POST");
    expect(calls[7]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/subagents/run%2F1%202/stop",
    );
    expect(calls[7]?.body).toBeUndefined();
    expect(calls[7]?.headers["content-type"]).toBeUndefined();
  });

  it("serializes find, zoom and history requests", async () => {
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/find")) {
        return jsonResponse({ matches_count: 4, active_match_ordinal: 2 });
      }
      if (request.url.endsWith("/zoom")) {
        return jsonResponse({ percent: 126 });
      }
      if (request.url.endsWith("/history")) {
        return jsonResponse({
          can_go_back: true,
          can_go_forward: false,
          zoom_percent: 126,
        });
      }
      return jsonResponse({}, 404);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });

    const found = await client.findInPage("session/1 2", {
      text: "needle",
      forward: true,
      find_next: true,
    });
    expect(found).toEqual({ matches_count: 4, active_match_ordinal: 2 });
    expect(calls[0]?.method).toBe("POST");
    expect(calls[0]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session%2F1%202/find",
    );
    expect(calls[0]?.body).toEqual({
      text: "needle",
      forward: true,
      find_next: true,
    });
    expect(calls[0]?.headers["content-type"]).toBe("application/json");

    const zoomed = await client.setZoom("session-1", 125.6);
    expect(zoomed).toEqual({ percent: 126 });
    expect(calls[1]?.method).toBe("POST");
    expect(calls[1]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session-1/zoom",
    );
    expect(calls[1]?.body).toEqual({ percent: 126 });
    expect(calls[1]?.headers["content-type"]).toBe("application/json");

    const history = await client.getHistory("session/1 2");
    expect(history).toEqual({
      can_go_back: true,
      can_go_forward: false,
      zoom_percent: 126,
    });
    expect(calls[2]?.method).toBe("GET");
    expect(calls[2]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session%2F1%202/history",
    );
    expect(calls[2]?.body).toBeUndefined();
    expect(calls[2]?.headers["content-type"]).toBeUndefined();
  });

  it("serializes reload options, mute and visit history endpoints", async () => {
    const visit: BrowserVisitEntry = {
      visit_id: "visit-1",
      space_id: "space/1",
      url: "https://example.com/docs",
      title: "Docs",
      favicon_url: "https://example.com/favicon.ico",
      visit_count: 3,
      last_visited_at: 2000,
      created_at: 1000,
    };
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/reload")) {
        return jsonResponse({ session: sessionFixture(), snapshot: null });
      }
      if (request.url.endsWith("/mute")) {
        return jsonResponse({
          session: sessionFixture({ muted: true }),
        });
      }
      if (request.url.endsWith("/visits/clear")) {
        return jsonResponse({ visits: [visit] });
      }
      if (request.url.endsWith("/visits/restore")) {
        return jsonResponse({ visits: [visit] });
      }
      if (request.method === "DELETE" && request.url.includes("/visits/")) {
        return jsonResponse(visit);
      }
      if (request.method === "GET" && request.url.includes("/visits")) {
        return jsonResponse({ visits: [visit] });
      }
      return jsonResponse({}, 404);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });

    await client.reload("session-1");
    expect(calls[0]?.method).toBe("POST");
    expect(calls[0]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session-1/reload",
    );
    expect(calls[0]?.body).toBeUndefined();

    await client.reload("session-1", { ignoreCache: true });
    expect(calls[1]?.body).toEqual({ ignore_cache: true });

    const muted = await client.setMuted("session/1", true);
    expect(muted.muted).toBe(true);
    expect(calls[2]?.method).toBe("POST");
    expect(calls[2]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session%2F1/mute",
    );
    expect(calls[2]?.body).toEqual({ muted: true });

    const visits = await client.listVisits("space/1", {
      query: "docs",
      limit: 25,
    });
    expect(visits).toEqual([visit]);
    expect(calls[3]?.method).toBe("GET");
    expect(calls[3]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/spaces/space%2F1/visits?q=docs&limit=25",
    );

    const deleted = await client.deleteVisit("space/1", "visit/1");
    expect(deleted).toEqual(visit);
    expect(calls[4]?.method).toBe("DELETE");
    expect(calls[4]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/spaces/space%2F1/visits/visit%2F1",
    );

    const cleared = await client.clearVisits("space/1", 1500);
    expect(cleared).toEqual([visit]);
    expect(calls[5]?.method).toBe("POST");
    expect(calls[5]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/spaces/space%2F1/visits/clear",
    );
    expect(calls[5]?.body).toEqual({ since_ms: 1500 });

    const restored = await client.restoreVisits("space/1", [visit]);
    expect(restored).toEqual([visit]);
    expect(calls[6]?.method).toBe("POST");
    expect(calls[6]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/spaces/space%2F1/visits/restore",
    );
    expect(calls[6]?.body).toEqual({ visits: [visit] });
  });

  it("serializes local servers discovery, allow and trustLocalCertificate endpoints", async () => {
    const entry: BrowserLocalServerEntry = {
      port: 5173,
      url: "http://localhost:5173",
      origin: "http://localhost:5173",
      title: "Vite App",
      allowed: false,
    };
    const updatedSpace = spaceFixture({
      policy: {
        ...EMPTY_POLICY,
        allowed_localhost_ports: [5173],
        trusted_dev_origins: ["http://localhost:5173", "http://127.0.0.1:5173"],
      },
    });
    const navResponse = {
      session: sessionFixture({ url: "https://localhost:8443/app" }),
      snapshot: null,
    };
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/local-servers/allow")) {
        return jsonResponse({ space: updatedSpace });
      }
      if (request.url.endsWith("/local-servers")) {
        return jsonResponse({ servers: [entry] });
      }
      if (request.url.endsWith("/trust-certificate")) {
        return jsonResponse(navResponse);
      }
      return jsonResponse({}, 404);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      token: "tok",
      fetchImpl,
    });

    const detachedList = client.listLocalServers;
    const servers = await detachedList("space/1");
    expect(servers).toEqual([entry]);
    expect(calls[0]?.method).toBe("GET");
    expect(calls[0]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/spaces/space%2F1/local-servers",
    );

    const detachedAllow = client.allowLocalServer;
    const space = await detachedAllow("space/1", {
      port: 5173,
      origin: "http://localhost:5173",
    });
    expect(space.policy.allowed_localhost_ports).toEqual([5173]);
    expect(calls[1]?.method).toBe("POST");
    expect(calls[1]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/spaces/space%2F1/local-servers/allow",
    );
    expect(calls[1]?.body).toEqual({
      port: 5173,
      origin: "http://localhost:5173",
    });

    const detachedTrust = client.trustLocalCertificate;
    const trusted = await detachedTrust("session/1", "cert-123");
    expect(trusted.session.url).toBe("https://localhost:8443/app");
    expect(calls[2]?.method).toBe("POST");
    expect(calls[2]?.url).toBe(
      "http://127.0.0.1:9000/api/browser/sessions/session%2F1/trust-certificate",
    );
    expect(calls[2]?.body).toEqual({ challenge_id: "cert-123" });
  });

  it("rejects non-2xx responses with an HttpError carrying the host body", async () => {
    const { fetchImpl } = requestRecorder(() =>
      jsonResponse(
        { code: "policy_denied", message: "origin blocked", detail: "rule-1" },
        403,
      ),
    );
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });
    await expect(
      client.navigate("session-1", { url: "http://169.254.169.254" }),
    ).rejects.toMatchObject({
      name: "HttpError",
      status: 403,
      message: "origin blocked",
    });
    try {
      await client.navigate("session-1", { url: "http://169.254.169.254" });
    } catch (error) {
      expect(error).toBeInstanceOf(HttpError);
      expect((error as HttpError).body?.detail).toBe("rule-1");
    }
  });
});

describe("browser store event projection", () => {
  it("projects space, session, lease, approval, download and runtime events into the host slice", () => {
    const store = createBraidStore();
    const hostId = "host-1";
    const apply = (event: EventEnvelope["event"], seq = 0) => {
      store.applyEvent(hostId, { seq, stream_id: "host", event });
    };

    const space = spaceFixture();
    apply({ type: "browser_space_updated", space });
    let browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.spaces).toEqual([space]);

    const session = sessionFixture();
    apply({ type: "browser_session_updated", session });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.sessions.map((item) => item.session_id)).toEqual([
      "session-1",
    ]);

    const waitingSession = sessionFixture({ status: "waiting_human" });
    apply({ type: "browser_session_updated", session: waitingSession });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.sessions[0]?.status).toBe("waiting_human");

    const lease = leaseFixture();
    apply({ type: "browser_lease_changed", session_id: "session-1", lease });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.leasesBySessionId["session-1"]).toEqual(lease);

    apply({
      type: "browser_lease_changed",
      session_id: "session-1",
      lease: null,
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.leasesBySessionId["session-1"]).toBeNull();

    const approval = approvalFixture();
    apply({ type: "browser_approval_requested", approval });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.approvalsById["approval-1"]?.status).toBe("pending");

    const approved = approvalFixture({
      status: "approved",
      decided_by: "human",
    });
    apply({ type: "browser_approval_resolved", approval: approved });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.approvalsById["approval-1"]?.status).toBe("approved");

    const download = downloadFixture();
    apply({ type: "browser_download_updated", download });
    const updatedDownload = downloadFixture({
      status: "downloading",
      updated_at: 2,
    });
    apply({ type: "browser_download_updated", download: updatedDownload });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.downloadsBySessionId["session-1"]).toHaveLength(1);
    expect(browser?.downloadsBySessionId["session-1"]?.[0]?.status).toBe(
      "downloading",
    );

    const runtimeStatus: BrowserRuntimeStatusResponse = {
      status: "not_installed",
      capabilities: {
        supports_browser: true,
        browser_engine: "chromium",
        supports_native_browser_window: true,
        supports_browser_screencast: true,
        supports_browser_downloads: true,
        supports_browser_devtools: false,
        supports_cft_download: true,
      },
      progress: null,
    };
    store.setBrowserRuntimeStatus(hostId, runtimeStatus);
    const progress = progressFixture({ percent: 75 });
    apply({ type: "browser_runtime_download_progress", progress });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.runtimeProgress).toEqual(progress);
    expect(browser?.runtimeStatus?.status).toBe("downloading");
    expect(browser?.runtimeStatus?.progress).toEqual(progress);
  });

  it("projects browser subagent runs and steps with dedupe and ordering", () => {
    const store = createBraidStore();
    const hostId = "host-3";
    const apply = (event: EventEnvelope["event"], seq = 0) => {
      store.applyEvent(hostId, { seq, stream_id: "host", event });
    };

    const run = subagentRunFixture();
    apply({ type: "browser_subagent_updated", run });
    let browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.subagentsById["run-1"]).toEqual(run);
    const firstRunState = browser;

    const completed = subagentRunFixture({
      status: "completed",
      updated_at: 2,
      finished_at: 2,
    });
    apply({ type: "browser_subagent_updated", run: completed });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.subagentsById["run-1"]?.status).toBe("completed");
    expect(firstRunState?.subagentsById["run-1"]?.status).toBe("running");
    expect(firstRunState?.subagentsById).not.toBe(browser?.subagentsById);

    const stepTwo = subagentStepFixture({ step_id: "step-2", seq: 2 });
    const stepOne = subagentStepFixture({ step_id: "step-1", seq: 1 });
    apply({
      type: "browser_subagent_step_recorded",
      run_id: "run-1",
      step: stepTwo,
    });
    const beforeReplay = store.getState().hosts[hostId]?.browser;
    apply({
      type: "browser_subagent_step_recorded",
      run_id: "run-1",
      step: stepOne,
    });
    apply({
      type: "browser_subagent_step_recorded",
      run_id: "run-1",
      step: stepTwo,
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(
      browser?.subagentStepsByRunId["run-1"]?.map((step) => step.step_id),
    ).toEqual(["step-1", "step-2"]);
    expect(browser?.subagentStepsByRunId["run-1"]).toHaveLength(2);
    expect(
      beforeReplay?.subagentStepsByRunId["run-1"]?.map((step) => step.step_id),
    ).toEqual(["step-2"]);
    expect(beforeReplay?.subagentStepsByRunId).not.toBe(
      browser?.subagentStepsByRunId,
    );

    const stepUpdated = subagentStepFixture({
      step_id: "step-1",
      seq: 1,
      status: "failed",
      summary: "retried",
    });
    apply({
      type: "browser_subagent_step_recorded",
      run_id: "run-1",
      step: stepUpdated,
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.subagentStepsByRunId["run-1"]).toHaveLength(2);
    expect(browser?.subagentStepsByRunId["run-1"]?.[0]).toEqual(stepUpdated);
  });

  it("supports direct browser subagent actions with immutable updates", () => {
    const store = createBraidStore();
    const hostId = "host-4";
    const runA = subagentRunFixture({ run_id: "run-a" });
    const runB = subagentRunFixture({ run_id: "run-b", task: "Second" });
    store.setBrowserSubagents(hostId, [runA, runB]);
    let browser = store.getState().hosts[hostId]?.browser;
    expect(Object.keys(browser?.subagentsById ?? {})).toEqual([
      "run-a",
      "run-b",
    ]);
    const afterSet = browser;

    const stepA = subagentStepFixture({ run_id: "run-a" });
    store.upsertBrowserSubagentStep(hostId, "run-a", stepA);
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.subagentStepsByRunId["run-a"]).toEqual([stepA]);
    expect(afterSet?.subagentStepsByRunId).toEqual({});

    store.upsertBrowserSubagent(
      hostId,
      subagentRunFixture({ run_id: "run-a", status: "completed" }),
    );
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.subagentsById["run-a"]?.status).toBe("completed");
    expect(afterSet?.subagentsById["run-a"]?.status).toBe("running");
    expect(Object.keys(browser?.subagentsById ?? {})).toEqual([
      "run-a",
      "run-b",
    ]);

    const sortedSteps = [
      subagentStepFixture({ run_id: "run-a", step_id: "step-3", seq: 3 }),
      subagentStepFixture({ run_id: "run-a", step_id: "step-2", seq: 2 }),
    ];
    store.setBrowserSubagentDetail(
      hostId,
      subagentRunFixture({
        run_id: "run-a",
        status: "completed",
        step_count: 2,
      }),
      sortedSteps,
    );
    browser = store.getState().hosts[hostId]?.browser;
    expect(
      browser?.subagentStepsByRunId["run-a"]?.map((step) => step.step_id),
    ).toEqual(["step-2", "step-3"]);
    expect(browser?.subagentsById["run-b"]?.run_id).toBe("run-b");
    expect(sortedSteps.map((step) => step.step_id)).toEqual([
      "step-3",
      "step-2",
    ]);

    store.upsertBrowserSubagentStep(
      hostId,
      "run-tie",
      subagentStepFixture({ run_id: "run-tie", step_id: "b", seq: 1 }),
    );
    store.upsertBrowserSubagentStep(
      hostId,
      "run-tie",
      subagentStepFixture({ run_id: "run-tie", step_id: "a", seq: 1 }),
    );
    browser = store.getState().hosts[hostId]?.browser;
    expect(
      browser?.subagentStepsByRunId["run-tie"]?.map((step) => step.step_id),
    ).toEqual(["a", "b"]);

    store.setBrowserSubagents(hostId, [runB]);
    browser = store.getState().hosts[hostId]?.browser;
    expect(Object.keys(browser?.subagentsById ?? {})).toEqual(["run-b"]);
    expect(
      browser?.subagentStepsByRunId["run-a"]?.map((step) => step.step_id),
    ).toEqual(["step-2", "step-3"]);
  });

  it("ignores stale browser subagent runs and preserves newer steps on detail load", () => {
    const store = createBraidStore();
    const hostId = "host-5";
    const apply = (event: EventEnvelope["event"], seq = 0) => {
      store.applyEvent(hostId, { seq, stream_id: "host", event });
    };

    const newer = subagentRunFixture({
      status: "completed",
      updated_at: 5,
    });
    store.upsertBrowserSubagent(hostId, newer);
    const beforeStaleUpsert = store.getState().hosts[hostId]?.browser;
    store.upsertBrowserSubagent(
      hostId,
      subagentRunFixture({ status: "running", updated_at: 4 }),
    );
    const afterStaleUpsert = store.getState().hosts[hostId]?.browser;
    expect(afterStaleUpsert?.subagentsById["run-1"]?.status).toBe("completed");
    expect(afterStaleUpsert?.subagentsById).toBe(
      beforeStaleUpsert?.subagentsById,
    );

    store.upsertBrowserSubagent(
      hostId,
      subagentRunFixture({
        status: "failed",
        updated_at: 6,
        finished_at: 6,
      }),
    );
    expect(
      store.getState().hosts[hostId]?.browser.subagentsById["run-1"]?.status,
    ).toBe("failed");

    // A listed run with an older updated_at must not regress a newer run.
    store.upsertBrowserSubagent(
      hostId,
      subagentRunFixture({ status: "running", updated_at: 2 }),
    );
    expect(
      store.getState().hosts[hostId]?.browser.subagentsById["run-1"]?.status,
    ).toBe("failed");

    apply(
      {
        type: "browser_subagent_updated",
        run: subagentRunFixture({
          status: "completed",
          updated_at: 7,
          finished_at: 7,
        }),
      },
      1,
    );
    const beforeStaleEvent = store.getState().hosts[hostId]?.browser;
    apply(
      {
        type: "browser_subagent_updated",
        run: subagentRunFixture({ status: "running", updated_at: 6 }),
      },
      2,
    );
    const afterStaleEvent = store.getState().hosts[hostId]?.browser;
    expect(afterStaleEvent?.subagentsById["run-1"]?.status).toBe("completed");
    expect(afterStaleEvent?.subagentsById).toBe(
      beforeStaleEvent?.subagentsById,
    );

    store.upsertBrowserSubagentStep(
      hostId,
      "run-1",
      subagentStepFixture({ step_id: "step-1", seq: 1 }),
    );
    store.upsertBrowserSubagentStep(
      hostId,
      "run-1",
      subagentStepFixture({ step_id: "step-old", seq: 2 }),
    );
    store.upsertBrowserSubagentStep(
      hostId,
      "run-1",
      subagentStepFixture({ step_id: "step-3", seq: 4 }),
    );
    const refreshedStepOne = subagentStepFixture({
      step_id: "step-1",
      seq: 1,
      summary: "refreshed",
    });
    store.setBrowserSubagentDetail(
      hostId,
      subagentRunFixture({ status: "running", updated_at: 4 }),
      [subagentStepFixture({ step_id: "step-4", seq: 3 }), refreshedStepOne],
    );
    const browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.subagentsById["run-1"]?.status).toBe("completed");
    expect(browser?.subagentsById["run-1"]?.updated_at).toBe(7);
    expect(
      browser?.subagentStepsByRunId["run-1"]?.map((step) => step.step_id),
    ).toEqual(["step-1", "step-4", "step-3"]);
    expect(browser?.subagentStepsByRunId["run-1"]?.[0]).toEqual(
      refreshedStepOne,
    );
  });

  it("supports direct browser slice setters and removal helpers", () => {
    const store = createBraidStore();
    const hostId = "host-2";
    const session = sessionFixture();
    store.setBrowserSessions(hostId, [session]);
    store.setBrowserLease(hostId, "session-1", leaseFixture());
    const actions: BrowserAction[] = [];
    const network: BrowserNetworkResponse = { entries: [], console: [] };
    store.setBrowserAudit(hostId, "session-1", actions);
    store.setBrowserNetwork(hostId, "session-1", network);
    store.upsertBrowserDownload(hostId, downloadFixture());
    let browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.leasesBySessionId["session-1"]?.fencing_token).toBe(7);
    expect(browser?.auditBySessionId["session-1"]).toEqual([]);
    expect(browser?.networkBySessionId["session-1"]).toEqual(network);
    expect(browser?.downloadsBySessionId["session-1"]).toHaveLength(1);

    store.removeBrowserSession(hostId, "session-1");
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.sessions).toEqual([]);
    expect(browser?.leasesBySessionId["session-1"]).toBeUndefined();
  });

  it("queues agent-opened browser sessions and consumes them without touching other pending entries", () => {
    const store = createBraidStore();
    const hostId = "host-agent";
    let seq = 1;
    const apply = (event: EventEnvelope["event"]) => {
      store.applyEvent(hostId, { seq: seq++, stream_id: "host", event });
    };

    apply({
      type: "browser_session_updated",
      session: sessionFixture({ session_id: "session-human" }),
    });
    let browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.sessions.map((item) => item.session_id)).toEqual([
      "session-human",
    ]);
    expect(browser?.pendingAgentOpens).toEqual([]);

    apply({
      type: "browser_session_opened_by_agent",
      session: sessionFixture({ session_id: "session-agent-1" }),
      project_id: "project-1",
    });
    apply({
      type: "browser_session_opened_by_agent",
      session: sessionFixture({ session_id: "session-agent-2" }),
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.sessions.map((item) => item.session_id)).toEqual([
      "session-human",
      "session-agent-1",
      "session-agent-2",
    ]);
    expect(browser?.pendingAgentOpens).toEqual([
      { sessionId: "session-agent-1", projectId: "project-1" },
      { sessionId: "session-agent-2", projectId: null },
    ]);

    // A replayed agent-open refreshes the row but never duplicates the queue entry.
    apply({
      type: "browser_session_opened_by_agent",
      session: sessionFixture({
        session_id: "session-agent-1",
        title: "Updated",
      }),
      project_id: "project-1",
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.pendingAgentOpens).toEqual([
      { sessionId: "session-agent-1", projectId: "project-1" },
      { sessionId: "session-agent-2", projectId: null },
    ]);
    expect(
      browser?.sessions.find((item) => item.session_id === "session-agent-1")
        ?.title,
    ).toBe("Updated");

    store.consumeBrowserAgentOpens(hostId, ["session-agent-1"]);
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.pendingAgentOpens).toEqual([
      { sessionId: "session-agent-2", projectId: null },
    ]);

    // Consuming an id that is not queued leaves the slice untouched.
    const beforeNoop = store.getState().hosts[hostId]?.browser;
    store.consumeBrowserAgentOpens(hostId, ["session-missing"]);
    expect(store.getState().hosts[hostId]?.browser).toBe(beforeNoop);

    // A later human/manual update never queues an agent-open.
    apply({
      type: "browser_session_updated",
      session: sessionFixture({
        session_id: "session-agent-2",
        status: "active",
      }),
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.pendingAgentOpens).toEqual([
      { sessionId: "session-agent-2", projectId: null },
    ]);

    store.consumeBrowserAgentOpens(hostId, ["session-agent-2"]);
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.pendingAgentOpens).toEqual([]);
  });

  it("projects browser_agent_cursor and clears it when lease hands off to human, releases, or session closes", () => {
    const store = createBraidStore();
    const hostId = "host-cursor";
    const apply = (event: EventEnvelope["event"], seq = 0) => {
      store.applyEvent(hostId, { seq, stream_id: "browser", event });
    };

    store.setBrowserSessions(hostId, [
      sessionFixture({ session_id: "session-1" }),
      sessionFixture({ session_id: "session-2" }),
    ]);

    apply({
      type: "browser_agent_cursor",
      session_id: "session-1",
      x: 150,
      y: 260,
      action_kind: "click",
      label: "Click e3",
      timestamp_ms: 1001,
    });
    apply({
      type: "browser_agent_cursor",
      session_id: "session-2",
      x: 400,
      y: 500,
      action_kind: "hover",
      label: "Hover e9",
      timestamp_ms: 1002,
    });

    let browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.agentCursorBySessionId["session-1"]).toEqual({
      x: 150,
      y: 260,
      action_kind: "click",
      label: "Click e3",
      timestamp_ms: 1001,
    });
    expect(browser?.agentCursorBySessionId["session-2"]).toEqual({
      x: 400,
      y: 500,
      action_kind: "hover",
      label: "Hover e9",
      timestamp_ms: 1002,
    });

    // Active agent lease keeps the cursor intact.
    apply({
      type: "browser_lease_changed",
      session_id: "session-1",
      lease: leaseFixture({
        session_id: "session-1",
        owner_kind: "agent",
        status: "active",
      }),
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.agentCursorBySessionId["session-1"]?.x).toBe(150);

    // Human takeover clears session-1 cursor without affecting session-2.
    apply({
      type: "browser_lease_changed",
      session_id: "session-1",
      lease: leaseFixture({
        session_id: "session-1",
        owner_kind: "human",
        owner_id: "human",
        status: "active",
      }),
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.agentCursorBySessionId["session-1"]).toBeNull();
    expect(browser?.agentCursorBySessionId["session-2"]?.x).toBe(400);

    // Direct setter populates cursor, and released lease clears it.
    store.setBrowserAgentCursor(hostId, "session-1", {
      x: 20,
      y: 30,
      action_kind: "scroll",
      label: "Scroll",
      timestamp_ms: 2000,
    });
    expect(
      store.getState().hosts[hostId]?.browser.agentCursorBySessionId[
        "session-1"
      ],
    ).toEqual({
      x: 20,
      y: 30,
      action_kind: "scroll",
      label: "Scroll",
      timestamp_ms: 2000,
    });

    apply({
      type: "browser_lease_changed",
      session_id: "session-1",
      lease: leaseFixture({
        session_id: "session-1",
        owner_kind: "agent",
        status: "released",
      }),
    });
    expect(
      store.getState().hosts[hostId]?.browser.agentCursorBySessionId[
        "session-1"
      ],
    ).toBeNull();

    // Null lease also clears cursor.
    store.setBrowserAgentCursor(hostId, "session-1", {
      x: 25,
      y: 35,
      action_kind: "type",
      label: "Type e1",
      timestamp_ms: 2005,
    });
    apply({
      type: "browser_lease_changed",
      session_id: "session-1",
      lease: null,
    });
    expect(
      store.getState().hosts[hostId]?.browser.agentCursorBySessionId[
        "session-1"
      ],
    ).toBeNull();

    // Removing a session deletes its cursor entry.
    store.removeBrowserSession(hostId, "session-2");
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.agentCursorBySessionId["session-2"]).toBeUndefined();
  });
});

describe("BrowserClient viewport, appearance, download cancel and upload staging", () => {
  it("calls setViewport, setAppearance, cancelDownload, stageUpload, listUploads and submitUpload", async () => {
    const stagedFile = {
      staged_file_id: "upload-1",
      session_id: "session-1",
      filename: "notes.txt",
      mime: "text/plain",
      size_bytes: 12,
      sandbox_path: "/sandbox/session-1/uploads/upload-1-notes.txt",
      sha256: "abc",
      staged_at: 100,
    };
    const cancelledDownload = downloadFixture({
      download_id: "dl-1",
      status: "cancelled",
      total_bytes: 2048,
      received_bytes: 512,
      guid: "guid-1",
    });
    const { fetchImpl, calls } = requestRecorder((req) => {
      if (req.url.endsWith("/viewport") || req.url.endsWith("/appearance")) {
        return {
          ok: true,
          status: 204,
          json: async () => undefined,
          text: async () => "",
        } as unknown as Response;
      }
      if (req.url.endsWith("/downloads/dl-1/cancel")) {
        return jsonResponse({ download: cancelledDownload });
      }
      if (req.url.endsWith("/uploads/stage") || req.url.endsWith("/uploads")) {
        return jsonResponse({ files: [stagedFile] });
      }
      if (req.url.endsWith("/uploads/submit")) {
        return jsonResponse({
          action: {
            action_id: "act-1",
            session_id: "session-1",
            actor: "agent",
            tool: "mcp.browser_upload",
            origin: "https://example.com",
            action_kind: "upload",
            input_digest: "sha256:1",
            result_status: "ok",
            host_facts: actionHostFactsFixture(),
            trace_id: "trace-1",
            started_at: 100,
          },
          approval_id: "approval-1",
        });
      }
      return jsonResponse({}, 404);
    });

    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:7420",
      token: "dev-token",
      fetchImpl,
    });

    await client.setViewport("session-1", {
      width: 390,
      height: 844,
      dpr_x100: 300,
      mobile: true,
      touch: true,
      reset: false,
    });
    await client.setAppearance("session-1", "dark");
    const cancelled = await client.cancelDownload("session-1", "dl-1");
    expect(cancelled.status).toBe("cancelled");
    expect(cancelled.total_bytes).toBe(2048);
    expect(cancelled.received_bytes).toBe(512);
    expect(cancelled.guid).toBe("guid-1");

    const stagedFromPath = await client.stageUpload(
      "session-1",
      "/tmp/notes.txt",
    );
    expect(stagedFromPath.files).toEqual([stagedFile]);

    const listed = await client.listUploads("session-1");
    expect(listed.files).toEqual([stagedFile]);

    const submitted = await client.submitUpload("session-1", {
      staged_file_ids: ["upload-1"],
      fencing_token: 7,
    });
    expect(submitted.approval_id).toBe("approval-1");

    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "POST http://127.0.0.1:7420/api/browser/sessions/session-1/viewport",
      "POST http://127.0.0.1:7420/api/browser/sessions/session-1/appearance",
      "POST http://127.0.0.1:7420/api/browser/sessions/session-1/downloads/dl-1/cancel",
      "POST http://127.0.0.1:7420/api/browser/sessions/session-1/uploads/stage",
      "GET http://127.0.0.1:7420/api/browser/sessions/session-1/uploads",
      "POST http://127.0.0.1:7420/api/browser/sessions/session-1/uploads/submit",
    ]);
    expect(calls[0]?.body).toEqual({
      width: 390,
      height: 844,
      dpr_x100: 300,
      mobile: true,
      touch: true,
      reset: false,
    });
    expect(calls[1]?.body).toEqual({ mode: "dark" });
    expect(calls[3]?.body).toEqual({
      filename: "",
      mime: "",
      source_path: "/tmp/notes.txt",
    });
    expect(calls[5]?.body).toEqual({
      staged_file_ids: ["upload-1"],
      fencing_token: 7,
    });
  });
});

describe("BrowserClient element grab, console clear and screenshot blob", () => {
  it("calls grabHover, grabElement, clearConsole and fetchScreenshotBlob", async () => {
    const pngBlob = new Blob(["png-bytes"], { type: "image/png" });
    const hash = "a".repeat(64);
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/grab/hover")) {
        return jsonResponse({
          found: true,
          rect: { x: 12.5, y: 24, width: 120, height: 32 },
          tag_name: "button",
          role: "button",
          label: "Save",
          component_name: "SaveButton",
          source_file: "src/SaveButton.tsx:18",
        });
      }
      if (request.url.endsWith("/console/clear")) {
        return {
          ok: true,
          status: 204,
          json: async () => undefined,
          text: async () => "",
        } as unknown as Response;
      }
      if (request.url.endsWith("/grab")) {
        return jsonResponse({
          payload: {
            url: "https://example.com",
            title: "Example",
            tag_name: "button",
            selector: "#save",
            element_path: "main > button#save",
            role: "button",
            accessible_name: "Save",
            text_snippet: "Save",
            html_snippet: '<button id="save">Save</button>',
            css_classes: ["btn"],
            react_components: ["SaveButton"],
            source_file: "src/SaveButton.tsx:18",
            computed_styles: { display: "inline-flex" },
            nearby_text: "Cancel | Save",
            rect: { x: 10, y: 20, width: 120, height: 32 },
            screenshot_blob_sha256: hash,
            captured_at: 1700000000000,
          },
        });
      }
      if (request.url.endsWith(`/api/browser/screenshots/${hash}`)) {
        return {
          ok: true,
          status: 200,
          blob: async () => pngBlob,
        } as unknown as Response;
      }
      return jsonResponse({}, 404);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      token: "tok",
      fetchImpl,
    });

    const hover = await client.grabHover("session/1", { x: 12.5, y: 24 });
    expect(hover.found).toBe(true);
    expect(hover.tag_name).toBe("button");
    expect(hover.component_name).toBe("SaveButton");
    expect(hover.rect?.width).toBe(120);

    const grabbed = await client.grabElement("session/1", {
      x: 12.5,
      y: 24,
      include_screenshot: true,
    });
    expect(grabbed.payload.selector).toBe("#save");
    expect(grabbed.payload.screenshot_blob_sha256).toBe(hash);

    await client.clearConsole("session/1");

    const blob = await client.fetchScreenshotBlob(hash);
    expect(blob).toBe(pngBlob);

    expect(calls.map((call) => `${call.method} ${call.url}`)).toEqual([
      "POST http://127.0.0.1:9000/api/browser/sessions/session%2F1/grab/hover",
      "POST http://127.0.0.1:9000/api/browser/sessions/session%2F1/grab",
      "POST http://127.0.0.1:9000/api/browser/sessions/session%2F1/console/clear",
      `GET http://127.0.0.1:9000/api/browser/screenshots/${hash}`,
    ]);
    expect(calls[0]?.body).toEqual({ x: 12.5, y: 24 });
    expect(calls[0]?.headers["content-type"]).toBe("application/json");
    expect(calls[1]?.body).toEqual({
      x: 12.5,
      y: 24,
      include_screenshot: true,
    });
    expect(calls[2]?.body).toBeUndefined();
    expect(calls[2]?.headers["content-type"]).toBeUndefined();
    expect(calls[3]?.method).toBe("GET");
    expect(calls[3]?.headers.accept).toBe("image/png");
    expect(calls[3]?.headers.authorization).toBe("Bearer tok");
  });

  it("maps non-2xx screenshot blob responses to HttpError", async () => {
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl: async () =>
        ({
          ok: false,
          status: 404,
          json: async () => ({
            code: "not_found",
            message: "screenshot not found",
          }),
        }) as unknown as Response,
    });
    await expect(
      client.fetchScreenshotBlob("b".repeat(64)),
    ).rejects.toMatchObject({
      name: "HttpError",
      status: 404,
      code: "not_found",
    });
  });
});

describe("page prompts, memory saver and restore client surface", () => {
  it("parses page_prompt and page_prompt_resolved host frames", () => {
    const prompt = promptFixture();
    expect(
      parseBrowserHostMessage(JSON.stringify({ type: "page_prompt", prompt })),
    ).toEqual({ type: "page_prompt", prompt });
    expect(
      parseBrowserHostMessage(
        JSON.stringify({
          type: "page_prompt_resolved",
          session_id: "session-1",
          prompt_id: "prompt-1",
        }),
      ),
    ).toEqual({
      type: "page_prompt_resolved",
      session_id: "session-1",
      prompt_id: "prompt-1",
    });
    expect(
      parseBrowserHostMessage(JSON.stringify({ type: "page_prompt" })),
    ).toBeNull();
    expect(
      parseBrowserHostMessage(
        JSON.stringify({ type: "page_prompt_resolved", session_id: "s" }),
      ),
    ).toBeNull();
  });

  it("calls listPrompts, respondPrompt, sweepMemorySaver and restoreSession", async () => {
    const prompt = promptFixture();
    const restored = sessionFixture({
      session_id: "session/1",
      url: "https://example.com/restored",
    });
    const { fetchImpl, calls } = requestRecorder((req) => {
      if (req.url.endsWith("/prompts")) {
        return jsonResponse({ prompts: [prompt] });
      }
      if (req.url.endsWith("/prompts/prompt%2F1/respond")) {
        return jsonResponse({
          session_id: "session/1",
          prompt_id: "prompt/1",
          resolved: true,
        });
      }
      if (req.url.endsWith("/memory-saver/sweep")) {
        return jsonResponse({
          discarded_session_ids: ["session/1"],
          discarded: ["session/1"],
        });
      }
      if (req.url.endsWith("/restore")) {
        return jsonResponse({ session: restored });
      }
      throw new Error(`unexpected request ${req.method} ${req.url}`);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      token: "tok",
      fetchImpl,
    });

    const prompts = await client.listPrompts("session/1");
    expect(prompts).toEqual([prompt]);
    await client.respondPrompt("session/1", "prompt/1", {
      accept: true,
      prompt_text: "Grace",
      remember_site: true,
    });
    const discarded = await client.sweepMemorySaver("space/1");
    expect(discarded).toEqual(["session/1"]);
    const session = await client.restoreSession("session/1");
    expect(session.session_id).toBe("session/1");

    expect(calls.map((call) => `${call.method} ${call.url}`)).toEqual([
      "GET http://127.0.0.1:9000/api/browser/sessions/session%2F1/prompts",
      "POST http://127.0.0.1:9000/api/browser/sessions/session%2F1/prompts/prompt%2F1/respond",
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/memory-saver/sweep",
      "POST http://127.0.0.1:9000/api/browser/sessions/session%2F1/restore",
    ]);
    expect(calls[1]?.body).toEqual({
      accept: true,
      prompt_text: "Grace",
      remember_site: true,
    });
    expect(calls[2]?.body).toBeUndefined();
    expect(calls[3]?.body).toBeUndefined();
  });

  it("projects page prompts into promptsBySessionId and resolves them", () => {
    const store = createBraidStore();
    const hostId = "host-prompts";
    const prompt = promptFixture();
    store.applyBrowserHostMessage(hostId, {
      type: "page_prompt",
      prompt,
    });
    let browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.promptsBySessionId["session-1"]).toEqual([prompt]);

    const updated = promptFixture({ message: "Updated dialog" });
    store.upsertBrowserPrompt(hostId, updated);
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.promptsBySessionId["session-1"]).toEqual([updated]);

    store.handleBrowserHostMessage(hostId, {
      type: "page_prompt_resolved",
      session_id: "session-1",
      prompt_id: prompt.prompt_id,
    });
    browser = store.getState().hosts[hostId]?.browser;
    expect(browser?.promptsBySessionId["session-1"]).toBeUndefined();

    store.setBrowserPrompts(hostId, "session-2", [
      promptFixture({ session_id: "session-2" }),
    ]);
    expect(
      store.getState().hosts[hostId]?.browser.promptsBySessionId["session-2"],
    ).toHaveLength(1);
    store.resolveBrowserPrompt(hostId, "session-2", "prompt-1");
    expect(
      store.getState().hosts[hostId]?.browser.promptsBySessionId["session-2"],
    ).toBeUndefined();

    // Raw page_prompt events also project through applyEvent for compatibility.
    store.applyEvent(hostId, {
      seq: 0,
      stream_id: "browser",
      event: {
        type: "page_prompt",
        prompt,
      } as unknown as EventEnvelope["event"],
    });
    expect(
      store.getState().hosts[hostId]?.browser.promptsBySessionId["session-1"],
    ).toEqual([prompt]);
  });
});

describe("BrowserClient identity, cookies, extensions and passwords surface", () => {
  it("serializes identity, cookie, extension and password endpoints", async () => {
    const updatedSpace = spaceFixture({
      profile_scope: "per_project",
      user_agent_mode: "clean",
    });
    const extension = {
      extension_id: "ext/1",
      name: "Demo MV3",
      version: "1.0.0",
      path: "/tmp/extensions/demo",
      enabled: true,
    };
    const passwordSummary = {
      entry_id: "entry/1",
      origin: "https://example.com",
      username: "alice",
      note: "work",
      updated_at: 1700000000000,
    };
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/identity")) {
        return jsonResponse({ space: updatedSpace });
      }
      if (request.url.endsWith("/cookies/import")) {
        return jsonResponse({
          imported_count: 1,
          skipped_count: 1,
          warnings: ["device-bound cookie skipped"],
        });
      }
      if (request.url.endsWith("/cookies/clear")) {
        return jsonResponse(null, 204);
      }
      if (request.url.endsWith("/extensions")) {
        if (request.method === "POST") {
          return jsonResponse(extension);
        }
        return jsonResponse({ extensions: [extension] });
      }
      if (request.url.includes("/extensions/")) {
        if (request.method === "DELETE") {
          return jsonResponse(null, 204);
        }
        return jsonResponse({ ...extension, enabled: false });
      }
      if (request.url.endsWith("/reveal")) {
        return jsonResponse({
          entry_id: "entry/1",
          origin: "https://example.com",
          username: "alice",
          password: "s3cret",
        });
      }
      if (request.url.endsWith("/passwords")) {
        if (request.method === "POST") {
          return jsonResponse(passwordSummary);
        }
        return jsonResponse({ entries: [passwordSummary] });
      }
      if (request.url.includes("/passwords/")) {
        return jsonResponse(null, 204);
      }
      throw new Error(`unexpected request ${request.method} ${request.url}`);
    });
    const client = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      token: "tok",
      fetchImpl,
    });

    const space = await client.updateSpaceIdentity("space/1", {
      user_agent_mode: "clean",
      profile_scope: "per_project",
    });
    expect(space.profile_scope).toBe("per_project");
    expect(space.user_agent_mode).toBe("clean");

    const imported = await client.importCookies("space/1", [
      { name: "SID", value: "value", domain: ".example.com" },
    ]);
    expect(imported.imported_count).toBe(1);
    expect(imported.skipped_count).toBe(1);

    await client.clearCookies("space/1", ".example.com");
    await client.clearCookies("space/1");

    expect(await client.listExtensions("space/1")).toEqual([extension]);
    expect(
      await client.loadExtension("space/1", "/tmp/extensions/demo"),
    ).toEqual(extension);
    expect(
      await client.toggleExtension("space/1", "ext/1", false),
    ).toMatchObject({ extension_id: "ext/1", enabled: false });
    await client.removeExtension("space/1", "ext/1");

    expect(await client.listPasswords("space/1")).toEqual([passwordSummary]);
    const saved = await client.savePassword("space/1", {
      origin: "https://example.com",
      username: "alice",
      password: "s3cret",
      note: "work",
    });
    expect(saved).toEqual(passwordSummary);
    const revealed = await client.revealPassword("space/1", "entry/1");
    expect(revealed.password).toBe("s3cret");
    await client.deletePassword("space/1", "entry/1");

    expect(calls.map((call) => `${call.method} ${call.url}`)).toEqual([
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/identity",
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/cookies/import",
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/cookies/clear",
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/cookies/clear",
      "GET http://127.0.0.1:9000/api/browser/spaces/space%2F1/extensions",
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/extensions",
      "PATCH http://127.0.0.1:9000/api/browser/spaces/space%2F1/extensions/ext%2F1",
      "DELETE http://127.0.0.1:9000/api/browser/spaces/space%2F1/extensions/ext%2F1",
      "GET http://127.0.0.1:9000/api/browser/spaces/space%2F1/passwords",
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/passwords",
      "POST http://127.0.0.1:9000/api/browser/spaces/space%2F1/passwords/entry%2F1/reveal",
      "DELETE http://127.0.0.1:9000/api/browser/spaces/space%2F1/passwords/entry%2F1",
    ]);
    expect(calls[0]?.body).toEqual({
      user_agent_mode: "clean",
      profile_scope: "per_project",
    });
    expect(calls[1]?.body).toEqual({
      cookies: [{ name: "SID", value: "value", domain: ".example.com" }],
    });
    expect(calls[2]?.body).toEqual({ domain: ".example.com" });
    expect(calls[3]?.body).toEqual({});
    expect(calls[5]?.body).toEqual({ path: "/tmp/extensions/demo" });
    expect(calls[6]?.body).toEqual({ enabled: false });
    expect(calls[9]?.body).toEqual({
      origin: "https://example.com",
      username: "alice",
      password: "s3cret",
      note: "work",
    });
    expect(calls[10]?.body).toBeUndefined();
  });

  it("connects a remote multi-host client over /ws/browser and proxies REST with its own token", async () => {
    const remoteSockets: FakeSocket[] = [];
    const localSockets: FakeSocket[] = [];
    const { fetchImpl, calls } = requestRecorder((request) => {
      if (request.url.endsWith("/identity")) {
        return jsonResponse({
          space: spaceFixture({
            profile_scope: "shared",
            user_agent_mode: "clean",
          }),
        });
      }
      if (request.url.endsWith("/passwords")) {
        return jsonResponse({
          entries: [
            {
              entry_id: "entry-1",
              origin: "https://example.com",
              username: "alice",
              note: null,
              updated_at: 1,
            },
          ],
        });
      }
      throw new Error(`unexpected request ${request.method} ${request.url}`);
    });
    const remote = new BrowserClient({
      baseUrl: "https://remote-host.example:9443/",
      wsUrl: "wss://remote-host.example:9443/ws/rpc",
      token: "remote-device-token",
      fetchImpl,
      makeSocket: (url, protocols) => {
        const socket = new FakeSocket(url, protocols);
        remoteSockets.push(socket);
        return socket;
      },
    });
    const local = new BrowserClient({
      baseUrl: "http://127.0.0.1:9000",
      token: "local-device-token",
      makeSocket: (url, protocols) => {
        const socket = new FakeSocket(url, protocols);
        localSockets.push(socket);
        return socket;
      },
    });

    const entries = await remote.listPasswords("space 1");
    expect(entries).toHaveLength(1);
    expect(calls[0]?.url).toBe(
      "https://remote-host.example:9443/api/browser/spaces/space%201/passwords",
    );
    expect(calls[0]?.headers.authorization).toBe("Bearer remote-device-token");
    expect(calls[0]?.credentials).toBe("omit");

    const updated = await remote.updateSpaceIdentity("space 1", {
      user_agent_mode: "clean",
      profile_scope: "shared",
    });
    expect(updated.profile_scope).toBe("shared");
    expect(calls[1]?.url).toBe(
      "https://remote-host.example:9443/api/browser/spaces/space%201/identity",
    );
    expect(calls[1]?.headers.authorization).toBe("Bearer remote-device-token");

    const frames: number[] = [];
    const messages: unknown[] = [];
    const remoteStream = remote.connectSession("session 7", {
      onFrame: (frame) => frames.push(frame.seq),
      onMessage: (message) => messages.push(message),
    });
    local.connectSession("session-local");
    expect(localSockets[0]?.url).toBe(
      "ws://127.0.0.1:9000/ws/browser/session-local",
    );
    expect(localSockets[0]?.protocols).toEqual([
      "braid.v1",
      "auth.local-device-token",
    ]);

    const socket = remoteSockets[0];
    expect(socket?.url).toBe(
      "wss://remote-host.example:9443/ws/browser/session%207",
    );
    expect(socket?.protocols).toEqual(["braid.v1", "auth.remote-device-token"]);
    socket?.open();
    expect(remoteStream.getStatus()).toBe("open");
    expect(JSON.parse(socket?.sent[0] ?? "{}")).toEqual({
      type: "subscribe",
      session_id: "session 7",
    });

    socket?.pushJson({ type: "pong", server_time: 4242 });
    socket?.pushJson({
      type: "lease_changed",
      session_id: "session 7",
      lease: leaseFixture({ session_id: "session 7", fencing_token: 9 }),
    });
    const frame = encodeScreencastFrame(
      {
        version: 1,
        flags: SCREENCAST_FRAME_FLAG_KEYFRAME,
        seq: 7,
        width: 1280,
        height: 720,
        dprX100: 200,
        format: SCREENCAST_FRAME_FORMAT_JPEG,
        payloadLen: 3,
      },
      new Uint8Array([1, 2, 3]),
    );
    socket?.pushBinary(frame);
    expect(messages).toEqual([
      { type: "pong", server_time: 4242 },
      {
        type: "lease_changed",
        session_id: "session 7",
        lease: leaseFixture({ session_id: "session 7", fencing_token: 9 }),
      },
    ]);
    expect(frames).toEqual([7]);
    remoteStream.close();
    expect(socket?.closed).toBe(true);
  });
});
