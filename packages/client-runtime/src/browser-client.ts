import type {
  AllowLocalServerRequest,
  BrowserAction,
  BrowserActionKind,
  BrowserActRequest,
  BrowserActResponse,
  BrowserAppearanceMode,
  BrowserAppearanceRequest,
  BrowserApproval,
  BrowserApprovalRespondRequest,
  BrowserApprovalResponse,
  BrowserApprovalsResponse,
  BrowserAuditResponse,
  BrowserCapabilitiesResponse,
  BrowserClearCookiesRequest,
  BrowserCookieImportRequest,
  BrowserCookieImportResponse,
  BrowserCookieInput,
  BrowserDownload,
  BrowserDownloadResponse,
  BrowserDownloadsResponse,
  BrowserExtensionEntry,
  BrowserExtensionsResponse,
  BrowserFindRequest,
  BrowserFindResponse,
  BrowserGrabHoverRequest,
  BrowserGrabHoverResponse,
  BrowserGrabRequest,
  BrowserGrabResponse,
  BrowserHandoffCancelRequest,
  BrowserHandoffCompleteRequest,
  BrowserHandoffExtendRequest,
  BrowserHandoffResponse,
  BrowserHistoryResponse,
  BrowserIdentityRequest,
  BrowserInputEvent,
  BrowserLeaseResponse,
  BrowserLocalServerEntry,
  BrowserLocalServersResponse,
  BrowserMuteRequest,
  BrowserNavigateResponse,
  BrowserNetworkResponse,
  BrowserPagePrompt,
  BrowserPasswordSummary,
  BrowserPasswordsResponse,
  BrowserPrepareRuntimeRequest,
  BrowserPromptRespondRequest,
  BrowserPromptsResponse,
  BrowserReleaseControlRequest,
  BrowserRuntimeStatusResponse,
  BrowserScreenshotRequest,
  BrowserScreenshotResponse,
  BrowserSession,
  BrowserSessionResponse,
  BrowserSessionsResponse,
  BrowserSnapshotRequest,
  BrowserSnapshotResponse,
  BrowserSpace,
  BrowserSpaceResponse,
  BrowserSpacesResponse,
  BrowserSubagentDetailResponse,
  BrowserSubagentHostFacts,
  BrowserSubagentMessageRequest,
  BrowserSubagentRun,
  BrowserSubagentRunResponse,
  BrowserSubagentRunsResponse,
  BrowserSubagentStep,
  BrowserTakeoverRequest,
  BrowserUploadStageRequest,
  BrowserUploadSubmitRequest,
  BrowserUploadSubmitResponse,
  BrowserUploadsResponse,
  BrowserViewportRequest,
  BrowserVisitEntry,
  BrowserVisitsResponse,
  BrowserZoomRequest,
  BrowserZoomResponse,
  ClearBrowserVisitsRequest,
  ClientToHost,
  ControlLease,
  CreateBrowserSpaceRequest,
  ErrorBody,
  ErrorCode,
  HostToClient,
  LoadBrowserExtensionRequest,
  NavigateBrowserRequest,
  OpenBrowserSessionRequest,
  ReloadBrowserRequest,
  RestoreBrowserVisitsRequest,
  RevealBrowserPasswordResponse,
  SaveBrowserPasswordRequest,
  StartBrowserSubagentRequest,
  ToggleBrowserExtensionRequest,
  TrustLocalCertificateRequest,
  UpdateBrowserPolicyRequest,
} from "@braid/protocol-ts";
import { bindInstanceMethods } from "./bind-methods";
import { type FetchLike, HttpError } from "./http-client";
import { queryString, readErrorBody } from "./http-common";
import { isRecord } from "./record";

/** Fixed byte length of the binary screencast frame header. */
export const SCREENCAST_FRAME_HEADER_LEN = 29;
/** Magic prefix (`BRWF`) of a binary screencast frame. */
export const SCREENCAST_FRAME_MAGIC = [0x42, 0x52, 0x57, 0x46] as const;
export const SCREENCAST_FRAME_VERSION = 1;
export const SCREENCAST_FRAME_FLAG_KEYFRAME = 0x01;
export const SCREENCAST_FRAME_FORMAT_JPEG = 1;
export const SCREENCAST_FRAME_FORMAT_WEBP = 2;
export const SCREENCAST_FRAME_FORMAT_PNG = 3;
const SUBPROTOCOL = "braid.v1";

/** Decoded fixed-size little-endian header of one screencast frame. */
export type ScreencastFrameHeader = {
  version: number;
  flags: number;
  seq: number;
  width: number;
  height: number;
  dprX100: number;
  format: number;
  payloadLen: number;
};

/** One decoded binary screencast frame ready for offscreen decoding. */
export type ScreencastFrame = {
  header: ScreencastFrameHeader;
  seq: number;
  width: number;
  height: number;
  /** Device pixel ratio scaled from the hundredths wire field. */
  dpr: number;
  keyframe: boolean;
  format: "jpeg" | "png" | "webp" | "unknown";
  mime: string;
  payload: Uint8Array;
};

function toBytes(input: ArrayBuffer | ArrayBufferView): Uint8Array {
  if (input instanceof Uint8Array) {
    return input;
  }
  if (ArrayBuffer.isView(input)) {
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  }
  return new Uint8Array(input);
}

/**
 * Parses one `ScreencastFrameHeader` and its payload. Invalid magic, version,
 * short buffers and payload-length mismatches reject instead of producing a
 * half-decoded frame.
 */
export function parseScreencastFrame(
  input: ArrayBuffer | ArrayBufferView,
): ScreencastFrame | null {
  let bytes: Uint8Array;
  try {
    bytes = toBytes(input);
  } catch {
    return null;
  }
  if (bytes.byteLength < SCREENCAST_FRAME_HEADER_LEN) {
    return null;
  }
  for (let index = 0; index < SCREENCAST_FRAME_MAGIC.length; index += 1) {
    if (bytes[index] !== SCREENCAST_FRAME_MAGIC[index]) {
      return null;
    }
  }
  const version = bytes[4];
  if (version !== SCREENCAST_FRAME_VERSION) {
    return null;
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const flags = bytes[5];
  const seqLow = view.getUint32(6, true);
  const seqHigh = view.getUint32(10, true);
  const seq = seqHigh * 4294967296 + seqLow;
  const width = view.getUint32(14, true);
  const height = view.getUint32(18, true);
  const dprX100 = view.getUint16(22, true);
  const formatCode = bytes[24];
  const payloadLen = view.getUint32(25, true);
  const available = bytes.byteLength - SCREENCAST_FRAME_HEADER_LEN;
  if (payloadLen > available) {
    return null;
  }
  let format: ScreencastFrame["format"] = "unknown";
  let mime = "";
  if (formatCode === SCREENCAST_FRAME_FORMAT_JPEG) {
    format = "jpeg";
    mime = "image/jpeg";
  } else if (formatCode === SCREENCAST_FRAME_FORMAT_WEBP) {
    format = "webp";
    mime = "image/webp";
  } else if (formatCode === SCREENCAST_FRAME_FORMAT_PNG) {
    format = "png";
    mime = "image/png";
  }
  return {
    header: {
      version,
      flags,
      seq,
      width,
      height,
      dprX100,
      format: formatCode,
      payloadLen,
    },
    seq,
    width,
    height,
    dpr: dprX100 > 0 ? dprX100 / 100 : 1,
    keyframe: (flags & SCREENCAST_FRAME_FLAG_KEYFRAME) !== 0,
    format,
    mime,
    payload: bytes.subarray(
      SCREENCAST_FRAME_HEADER_LEN,
      SCREENCAST_FRAME_HEADER_LEN + payloadLen,
    ),
  };
}

/** Encodes one frame header; exported so tests and tooling build valid frames. */
export function encodeScreencastFrame(
  header: ScreencastFrameHeader,
  payload: Uint8Array,
): Uint8Array {
  const out = new Uint8Array(SCREENCAST_FRAME_HEADER_LEN + payload.byteLength);
  out.set(SCREENCAST_FRAME_MAGIC, 0);
  out[4] = header.version;
  out[5] = header.flags;
  const view = new DataView(out.buffer);
  const low = header.seq % 4294967296;
  const high = Math.floor(header.seq / 4294967296);
  view.setUint32(6, low >>> 0, true);
  view.setUint32(10, high >>> 0, true);
  view.setUint32(14, header.width >>> 0, true);
  view.setUint32(18, header.height >>> 0, true);
  view.setUint16(22, header.dprX100 >>> 0, true);
  out[24] = header.format;
  view.setUint32(25, payload.byteLength >>> 0, true);
  out.set(payload, SCREENCAST_FRAME_HEADER_LEN);
  return out;
}

/** Minimal structural surface of a browser control WebSocket. */
export type BrowserSocket = {
  readonly readyState: number;
  binaryType?: string;
  send(data: string | ArrayBufferLike | Blob | ArrayBufferView): void;
  close(code?: number, reason?: string): void;
  onopen?: () => void;
  onmessage?: (event: { data: unknown }) => void;
  onclose?: () => void;
  onerror?: () => void;
};

export type MakeBrowserSocket = (
  url: string,
  protocols: string[],
) => BrowserSocket;

export type BrowserStreamStatus = "connecting" | "open" | "closed" | "error";

export type BrowserSessionStreamHandlers = {
  onFrame?: (frame: ScreencastFrame) => void;
  onMessage?: (message: HostToClient) => void;
  onStatus?: (status: BrowserStreamStatus) => void;
  onError?: (message: Extract<HostToClient, { type: "error" }>) => void;
};

/** Callbacks accepted when subscribing to one active browser stream. */
export type BrowserStreamListenerOptions = {
  onFrame?: (frame: ScreencastFrame) => void;
  onMessage?: (message: HostToClient) => void;
  onStatus?: (status: BrowserStreamStatus) => void;
};

export type BrowserScreencastOptions = {
  maxWidth?: number;
  maxHeight?: number;
  maxFps?: number;
  dprX100?: number;
};

/** Coordinates of the desktop workbench window in logical DIPs. */
export type BrowserWindowBounds = {
  x: number;
  y: number;
  width: number;
  height: number;
};

function defaultMakeSocket(url: string, protocols: string[]): BrowserSocket {
  const WebSocketCtor = globalThis.WebSocket;
  if (!WebSocketCtor) {
    throw new Error("WebSocket is not available in this environment");
  }
  return new WebSocketCtor(url, protocols) as unknown as BrowserSocket;
}

function isStringArray(value: unknown): value is string[] {
  return (
    Array.isArray(value) && value.every((item) => typeof item === "string")
  );
}

function isBrowserSubagentHostFacts(
  value: unknown,
): value is BrowserSubagentHostFacts {
  return (
    isRecord(value) &&
    isStringArray(value.visited_origins) &&
    isStringArray(value.blocked_origins) &&
    typeof value.masked_pages === "number" &&
    typeof value.action_count === "number"
  );
}

function isBrowserSubagentRun(value: unknown): value is BrowserSubagentRun {
  return (
    isRecord(value) &&
    typeof value.run_id === "string" &&
    typeof value.space_id === "string" &&
    typeof value.session_id === "string" &&
    typeof value.task === "string" &&
    typeof value.status === "string" &&
    typeof value.isolated_tools_only === "boolean" &&
    typeof value.step_count === "number" &&
    isBrowserSubagentHostFacts(value.host_facts) &&
    typeof value.created_at === "number" &&
    typeof value.updated_at === "number"
  );
}

function isBrowserSubagentStep(value: unknown): value is BrowserSubagentStep {
  return (
    isRecord(value) &&
    typeof value.step_id === "string" &&
    typeof value.run_id === "string" &&
    typeof value.tool === "string" &&
    typeof value.origin === "string" &&
    typeof value.status === "string" &&
    typeof value.summary === "string" &&
    typeof value.seq === "number" &&
    typeof value.duration_ms === "number" &&
    typeof value.created_at === "number" &&
    isRecord(value.host_facts) &&
    typeof value.host_facts.masked === "boolean"
  );
}

/** Parses a host-to-client control frame, degrading unknown tags to `unknown`. */
export function parseBrowserHostMessage(raw: string): HostToClient | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isRecord(parsed) || typeof parsed.type !== "string") {
    return null;
  }
  switch (parsed.type) {
    case "pong":
      return typeof parsed.server_time === "number"
        ? { type: "pong", server_time: parsed.server_time }
        : null;
    case "subscribed":
      if (!isRecord(parsed.session)) {
        return null;
      }
      return {
        type: "subscribed",
        session: parsed.session as BrowserSession,
        lease: isRecord(parsed.lease) ? (parsed.lease as ControlLease) : null,
      };
    case "session_updated":
      if (!isRecord(parsed.session)) {
        return null;
      }
      return {
        type: "session_updated",
        session: parsed.session as BrowserSession,
      };
    case "lease_changed":
      if (typeof parsed.session_id !== "string") {
        return null;
      }
      return {
        type: "lease_changed",
        session_id: parsed.session_id,
        lease: isRecord(parsed.lease) ? (parsed.lease as ControlLease) : null,
      };
    case "approval_requested":
      if (!isRecord(parsed.approval)) {
        return null;
      }
      return {
        type: "approval_requested",
        approval: parsed.approval as BrowserApproval,
      };
    case "approval_resolved":
      if (!isRecord(parsed.approval)) {
        return null;
      }
      return {
        type: "approval_resolved",
        approval: parsed.approval as BrowserApproval,
      };
    case "download_updated":
      if (!isRecord(parsed.download)) {
        return null;
      }
      return {
        type: "download_updated",
        download: parsed.download as BrowserDownload,
      };
    case "runtime_download_progress":
      if (!isRecord(parsed.progress)) {
        return null;
      }
      return {
        type: "runtime_download_progress",
        progress: parsed.progress as Extract<
          HostToClient,
          { type: "runtime_download_progress" }
        >["progress"],
      };
    case "screencast_state":
      if (
        typeof parsed.session_id !== "string" ||
        typeof parsed.active !== "boolean"
      ) {
        return null;
      }
      return {
        type: "screencast_state",
        session_id: parsed.session_id,
        active: parsed.active,
        max_width:
          typeof parsed.max_width === "number" ? parsed.max_width : null,
        max_height:
          typeof parsed.max_height === "number" ? parsed.max_height : null,
      };
    case "page_prompt":
      if (!isRecord(parsed.prompt)) {
        return null;
      }
      return {
        type: "page_prompt",
        prompt: parsed.prompt as BrowserPagePrompt,
      };
    case "page_prompt_resolved":
      if (
        typeof parsed.session_id !== "string" ||
        typeof parsed.prompt_id !== "string"
      ) {
        return null;
      }
      return {
        type: "page_prompt_resolved",
        session_id: parsed.session_id,
        prompt_id: parsed.prompt_id,
      };
    case "error":
      if (
        typeof parsed.code !== "string" ||
        typeof parsed.message !== "string"
      ) {
        return null;
      }
      return { type: "error", code: parsed.code, message: parsed.message };
    case "subagent_updated":
      if (!isBrowserSubagentRun(parsed.run)) {
        return null;
      }
      return {
        type: "subagent_updated",
        run: parsed.run,
      };
    case "subagent_step_recorded":
      if (
        typeof parsed.run_id !== "string" ||
        !isBrowserSubagentStep(parsed.step)
      ) {
        return null;
      }
      return {
        type: "subagent_step_recorded",
        run_id: parsed.run_id,
        step: parsed.step,
      };
    case "agent_cursor":
      if (
        typeof parsed.session_id !== "string" ||
        typeof parsed.x !== "number" ||
        !Number.isFinite(parsed.x) ||
        typeof parsed.y !== "number" ||
        !Number.isFinite(parsed.y) ||
        typeof parsed.timestamp_ms !== "number" ||
        !Number.isFinite(parsed.timestamp_ms)
      ) {
        return null;
      }
      return {
        type: "agent_cursor",
        session_id: parsed.session_id,
        x: parsed.x,
        y: parsed.y,
        action_kind:
          typeof parsed.action_kind === "string"
            ? (parsed.action_kind as BrowserActionKind)
            : null,
        label: typeof parsed.label === "string" ? parsed.label : null,
        timestamp_ms: parsed.timestamp_ms,
      };
    default:
      return { type: "unknown" };
  }
}

/**
 * One `/ws/browser/{session_id}` control stream with binary screencast frames.
 *
 * Control frames sent before the socket opens are queued and flushed in order
 * right after the initial `subscribe`; binary frames are decoded into
 * `ScreencastFrame` values so the rendering surface owns backpressure.
 */
export class BrowserSessionStream {
  readonly sessionId: string;
  status: BrowserStreamStatus = "connecting";

  private readonly socket: BrowserSocket;
  private readonly pendingControls: ClientToHost[] = [];
  private readonly frameListeners = new Set<(frame: ScreencastFrame) => void>();
  private readonly messageListeners = new Set<
    (message: HostToClient) => void
  >();
  private readonly statusListeners = new Set<
    (status: BrowserStreamStatus) => void
  >();
  private readonly handlers: BrowserSessionStreamHandlers;
  private readonly makeSocket: MakeBrowserSocket;
  private readonly url: string;
  private readonly protocols: string[];

  constructor(options: {
    sessionId: string;
    url: string;
    protocols: string[];
    makeSocket?: MakeBrowserSocket;
    handlers?: BrowserSessionStreamHandlers;
  }) {
    this.sessionId = options.sessionId;
    this.url = options.url;
    this.protocols = options.protocols;
    this.makeSocket = options.makeSocket ?? defaultMakeSocket;
    this.handlers = options.handlers ?? {};
    const socket = this.makeSocket(this.url, this.protocols);
    socket.binaryType = "arraybuffer";
    this.socket = socket;
    if (this.handlers.onFrame) {
      this.frameListeners.add(this.handlers.onFrame);
    }
    if (this.handlers.onMessage) {
      this.messageListeners.add(this.handlers.onMessage);
    }
    if (this.handlers.onStatus) {
      this.statusListeners.add(this.handlers.onStatus);
    }
    socket.onopen = () => {
      this.setStatus("open");
      this.sendRaw({ type: "subscribe", session_id: this.sessionId });
      const queued = this.pendingControls.splice(0);
      for (const message of queued) {
        this.sendRaw(message);
      }
    };
    socket.onmessage = (event) => {
      this.handleMessageData(event.data);
    };
    socket.onclose = () => {
      this.setStatus("closed");
    };
    socket.onerror = () => {
      this.setStatus("error");
    };
    bindInstanceMethods(this);
  }

  /** Current stream lifecycle state. */
  getStatus(): BrowserStreamStatus {
    return this.status;
  }

  /** Registers frame, control-message and status observers; returns cleanup. */
  subscribe(listeners: BrowserStreamListenerOptions): () => void {
    const { onFrame, onMessage, onStatus } = listeners;
    if (onFrame) this.frameListeners.add(onFrame);
    if (onMessage) this.messageListeners.add(onMessage);
    if (onStatus) this.statusListeners.add(onStatus);
    return () => {
      if (onFrame) this.frameListeners.delete(onFrame);
      if (onMessage) this.messageListeners.delete(onMessage);
      if (onStatus) this.statusListeners.delete(onStatus);
    };
  }

  /** Sends a typed control frame, or queues it until the socket opens. */
  control(message: ClientToHost): void {
    if (this.status === "open") {
      this.sendRaw(message);
      return;
    }
    if (this.pendingControls.length < 64) {
      this.pendingControls.push(message);
    }
  }

  subscribeSession(): void {
    this.control({ type: "subscribe", session_id: this.sessionId });
  }

  unsubscribeSession(): void {
    this.control({ type: "unsubscribe", session_id: this.sessionId });
  }

  ping(): void {
    this.control({ type: "ping" });
  }

  takeControl(actorId?: string | null): void {
    this.control({
      type: "take_control",
      session_id: this.sessionId,
      actor_id: actorId ?? null,
    });
  }

  returnControl(): void {
    this.control({ type: "return_control", session_id: this.sessionId });
  }

  /** Raises the native window; optional bounds accompany the control frame. */
  openNativeWindow(bounds?: BrowserWindowBounds | null): void {
    const frame = {
      type: "open_native_window",
      session_id: this.sessionId,
      ...(bounds ? { main_window_bounds: bounds } : {}),
    };
    this.control(frame as ClientToHost);
  }

  startScreencast(options: BrowserScreencastOptions = {}): void {
    this.control({
      type: "start_screencast",
      session_id: this.sessionId,
      max_width: options.maxWidth ?? null,
      max_height: options.maxHeight ?? null,
      max_fps: options.maxFps ?? null,
      dpr_x100: options.dprX100 ?? null,
    });
  }

  stopScreencast(): void {
    this.control({ type: "stop_screencast", session_id: this.sessionId });
  }

  /** Sends one typed input event to the hosted page. */
  sendInput(event: BrowserInputEvent): void {
    this.control({ type: "input", session_id: this.sessionId, event });
  }

  /** Reports the viewport CSS dimensions and device pixel ratio to the host. */
  resize(width: number, height: number, dprX100?: number): void {
    this.sendInput({
      kind: "resize",
      width: Math.max(1, Math.round(width)),
      height: Math.max(1, Math.round(height)),
      dpr_x100: dprX100 ?? null,
    });
  }

  /** Closes the socket; listeners stay detached by the caller. */
  close(): void {
    if (this.status !== "closed") {
      this.setStatus("closed");
    }
    this.socket.close();
  }

  disconnect(): void {
    this.close();
  }

  private sendRaw(message: ClientToHost): void {
    try {
      this.socket.send(JSON.stringify(message));
    } catch {
      // A socket closing between the status check and send drops the frame.
    }
  }

  private setStatus(status: BrowserStreamStatus): void {
    if (this.status === status) {
      return;
    }
    this.status = status;
    for (const listener of this.statusListeners) {
      listener(status);
    }
  }

  private handleMessageData(data: unknown): void {
    if (typeof data === "string") {
      this.dispatchMessageText(data);
      return;
    }
    if (data instanceof ArrayBuffer || ArrayBuffer.isView(data)) {
      this.dispatchFrame(parseScreencastFrame(data));
      return;
    }
    if (typeof Blob !== "undefined" && data instanceof Blob) {
      void data
        .arrayBuffer()
        .then((buffer) => {
          this.dispatchFrame(parseScreencastFrame(buffer));
        })
        .catch(() => {});
      return;
    }
    if (
      typeof data === "object" &&
      data !== null &&
      "byteLength" in data &&
      typeof (data as { byteLength: unknown }).byteLength === "number"
    ) {
      this.dispatchFrame(parseScreencastFrame(data as ArrayBuffer));
    }
  }

  private dispatchMessageText(raw: string): void {
    const message = parseBrowserHostMessage(raw);
    if (!message) {
      return;
    }
    if (message.type === "error") {
      this.handlers.onError?.(message);
    }
    for (const listener of this.messageListeners) {
      listener(message);
    }
  }

  private dispatchFrame(frame: ScreencastFrame | null): void {
    if (!frame) {
      return;
    }
    for (const listener of this.frameListeners) {
      listener(frame);
    }
  }
}

export type BrowserClientOptions = {
  baseUrl: string;
  /** Device token for `Authorization: Bearer` and `auth.<token>`; never persisted. */
  token?: string;
  fetchImpl?: FetchLike;
  makeSocket?: MakeBrowserSocket;
  /** Optional explicit websocket root or `/ws/rpc` URL. */
  wsUrl?: string;
};

/** Converts an HTTP base URL or RPC socket URL into the host websocket root. */
function resolveWebSocketRoot(baseUrl: string, wsUrl?: string): string {
  const source = (wsUrl ?? baseUrl)
    .replace(/^http:/i, "ws:")
    .replace(/^https:/i, "wss:")
    .replace(/\/+$/, "");
  return source.replace(/\/ws\/rpc$/i, "").replace(/\/+$/, "");
}

/**
 * REST and WebSocket client for the browser automation surface of one host.
 *
 * It never imports React or Tauri and never stores the device token. Every
 * prototype method is bound at construction so stored callbacks keep working.
 */
export class BrowserClient {
  readonly baseUrl: string;

  private readonly token?: string;
  private readonly fetchImpl: FetchLike;
  private readonly makeSocket?: MakeBrowserSocket;
  private readonly wsRoot: string;

  constructor(options: BrowserClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.token = options.token;
    this.fetchImpl = options.fetchImpl ?? ((url, init) => fetch(url, init));
    this.makeSocket = options.makeSocket;
    this.wsRoot = resolveWebSocketRoot(this.baseUrl, options.wsUrl);
    bindInstanceMethods(this);
  }

  getCapabilities(): Promise<BrowserCapabilitiesResponse> {
    return this.send<BrowserCapabilitiesResponse>(
      "GET",
      "/api/browser/capabilities",
    );
  }

  getRuntimeStatus(): Promise<BrowserRuntimeStatusResponse> {
    return this.send<BrowserRuntimeStatusResponse>(
      "GET",
      "/api/browser/runtime",
    );
  }

  prepareRuntime(
    request: BrowserPrepareRuntimeRequest = { force: false },
  ): Promise<BrowserRuntimeStatusResponse> {
    return this.send<BrowserRuntimeStatusResponse>(
      "POST",
      "/api/browser/runtime/prepare",
      request,
    );
  }

  async listSpaces(projectId?: string | null): Promise<BrowserSpace[]> {
    const response = await this.send<BrowserSpacesResponse>(
      "GET",
      `/api/browser/spaces${queryString({
        project_id: projectId ?? undefined,
      })}`,
    );
    return response.spaces;
  }

  async createSpace(request: CreateBrowserSpaceRequest): Promise<BrowserSpace> {
    const response = await this.send<BrowserSpaceResponse>(
      "POST",
      "/api/browser/spaces",
      request,
    );
    return response.space;
  }

  async ensureProjectSpace(
    request: CreateBrowserSpaceRequest,
  ): Promise<BrowserSpace> {
    const response = await this.send<BrowserSpaceResponse>(
      "POST",
      "/api/browser/spaces/ensure",
      request,
    );
    return response.space;
  }

  async getSpace(spaceId: string): Promise<BrowserSpace> {
    const response = await this.send<BrowserSpaceResponse>(
      "GET",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}`,
    );
    return response.space;
  }

  async updatePolicy(
    spaceId: string,
    policy: UpdateBrowserPolicyRequest["policy"],
  ): Promise<BrowserSpace> {
    const request: UpdateBrowserPolicyRequest = { policy };
    const response = await this.send<BrowserSpaceResponse>(
      "PATCH",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/policy`,
      request,
    );
    return response.space;
  }

  async deleteSpace(spaceId: string): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}`,
    );
  }

  async listLocalServers(spaceId: string): Promise<BrowserLocalServerEntry[]> {
    const response = await this.send<BrowserLocalServersResponse>(
      "GET",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/local-servers`,
    );
    return response.servers;
  }

  async allowLocalServer(
    spaceId: string,
    request: AllowLocalServerRequest,
  ): Promise<BrowserSpace> {
    const response = await this.send<BrowserSpaceResponse>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/local-servers/allow`,
      request,
    );
    return response.space;
  }

  async updateSpaceIdentity(
    spaceId: string,
    request: BrowserIdentityRequest,
  ): Promise<BrowserSpace> {
    const response = await this.send<BrowserSpaceResponse>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/identity`,
      request,
    );
    return response.space;
  }

  importCookies(
    spaceId: string,
    request: BrowserCookieImportRequest | BrowserCookieInput[],
  ): Promise<BrowserCookieImportResponse> {
    const body: BrowserCookieImportRequest = Array.isArray(request)
      ? { cookies: request }
      : request;
    return this.send<BrowserCookieImportResponse>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/cookies/import`,
      body,
    );
  }

  async clearCookies(spaceId: string, domain?: string | null): Promise<void> {
    const body: BrowserClearCookiesRequest = domain ? { domain } : {};
    await this.send<void>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/cookies/clear`,
      body,
    );
  }

  async listExtensions(spaceId: string): Promise<BrowserExtensionEntry[]> {
    const response = await this.send<BrowserExtensionsResponse>(
      "GET",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/extensions`,
    );
    return response.extensions;
  }

  loadExtension(
    spaceId: string,
    request: LoadBrowserExtensionRequest | string,
  ): Promise<BrowserExtensionEntry> {
    const body: LoadBrowserExtensionRequest =
      typeof request === "string" ? { path: request } : request;
    return this.send<BrowserExtensionEntry>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/extensions`,
      body,
    );
  }

  toggleExtension(
    spaceId: string,
    extensionId: string,
    request: ToggleBrowserExtensionRequest | boolean,
  ): Promise<BrowserExtensionEntry> {
    const body: ToggleBrowserExtensionRequest =
      typeof request === "boolean" ? { enabled: request } : request;
    return this.send<BrowserExtensionEntry>(
      "PATCH",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/extensions/${encodeURIComponent(extensionId)}`,
      body,
    );
  }

  async removeExtension(spaceId: string, extensionId: string): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/extensions/${encodeURIComponent(extensionId)}`,
    );
  }

  async listPasswords(spaceId: string): Promise<BrowserPasswordSummary[]> {
    const response = await this.send<BrowserPasswordsResponse>(
      "GET",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/passwords`,
    );
    return response.entries;
  }

  savePassword(
    spaceId: string,
    request: SaveBrowserPasswordRequest,
  ): Promise<BrowserPasswordSummary> {
    return this.send<BrowserPasswordSummary>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/passwords`,
      request,
    );
  }

  revealPassword(
    spaceId: string,
    entryId: string,
  ): Promise<RevealBrowserPasswordResponse> {
    return this.send<RevealBrowserPasswordResponse>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/passwords/${encodeURIComponent(entryId)}/reveal`,
    );
  }

  async deletePassword(spaceId: string, entryId: string): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/passwords/${encodeURIComponent(entryId)}`,
    );
  }

  async listSessions(spaceId?: string | null): Promise<BrowserSession[]> {
    const response = await this.send<BrowserSessionsResponse>(
      "GET",
      `/api/browser/sessions${queryString({
        space_id: spaceId ?? undefined,
      })}`,
    );
    return response.sessions;
  }

  async openSession(
    request: OpenBrowserSessionRequest,
  ): Promise<BrowserSession> {
    const response = await this.send<BrowserSessionResponse>(
      "POST",
      "/api/browser/sessions",
      request,
    );
    return response.session;
  }

  async closeSession(sessionId: string): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}`,
    );
  }

  navigate(
    sessionId: string,
    request: NavigateBrowserRequest | string,
  ): Promise<BrowserNavigateResponse> {
    const body: NavigateBrowserRequest =
      typeof request === "string" ? { url: request } : request;
    return this.send<BrowserNavigateResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/navigate`,
      body,
    );
  }

  trustLocalCertificate(
    sessionId: string,
    challengeId: string,
  ): Promise<BrowserNavigateResponse> {
    const body: TrustLocalCertificateRequest = { challenge_id: challengeId };
    return this.send<BrowserNavigateResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/trust-certificate`,
      body,
    );
  }

  back(sessionId: string): Promise<BrowserNavigateResponse> {
    return this.send<BrowserNavigateResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/back`,
    );
  }

  forward(sessionId: string): Promise<BrowserNavigateResponse> {
    return this.send<BrowserNavigateResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/forward`,
    );
  }

  reload(
    sessionId: string,
    options?: { ignoreCache?: boolean },
  ): Promise<BrowserNavigateResponse> {
    const body: ReloadBrowserRequest | undefined =
      options?.ignoreCache !== undefined
        ? { ignore_cache: Boolean(options.ignoreCache) }
        : undefined;
    return this.send<BrowserNavigateResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/reload`,
      body,
    );
  }

  async setMuted(sessionId: string, muted: boolean): Promise<BrowserSession> {
    const body: BrowserMuteRequest = { muted: Boolean(muted) };
    const response = await this.send<BrowserSessionResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/mute`,
      body,
    );
    return response.session;
  }

  async listVisits(
    spaceId: string,
    options?: { query?: string; limit?: number },
  ): Promise<BrowserVisitEntry[]> {
    const response = await this.send<BrowserVisitsResponse>(
      "GET",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/visits${queryString({
        q: options?.query,
        limit: options?.limit,
      })}`,
    );
    return response.visits;
  }

  deleteVisit(spaceId: string, visitId: string): Promise<BrowserVisitEntry> {
    return this.send<BrowserVisitEntry>(
      "DELETE",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/visits/${encodeURIComponent(visitId)}`,
    );
  }

  async clearVisits(
    spaceId: string,
    sinceMs?: number | null,
  ): Promise<BrowserVisitEntry[]> {
    const body: ClearBrowserVisitsRequest =
      sinceMs !== undefined ? { since_ms: sinceMs } : {};
    const response = await this.send<BrowserVisitsResponse>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/visits/clear`,
      body,
    );
    return response.visits;
  }

  async restoreVisits(
    spaceId: string,
    visits: BrowserVisitEntry[],
  ): Promise<BrowserVisitEntry[]> {
    const body: RestoreBrowserVisitsRequest = { visits };
    const response = await this.send<BrowserVisitsResponse>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/visits/restore`,
      body,
    );
    return response.visits;
  }

  async stop(sessionId: string): Promise<void> {
    await this.send<void>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/stop`,
    );
  }

  findInPage(
    sessionId: string,
    request: BrowserFindRequest,
  ): Promise<BrowserFindResponse> {
    return this.send<BrowserFindResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/find`,
      request,
    );
  }

  setZoom(sessionId: string, percent: number): Promise<BrowserZoomResponse> {
    const request: BrowserZoomRequest = { percent: Math.round(percent) };
    return this.send<BrowserZoomResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/zoom`,
      request,
    );
  }

  async setViewport(
    sessionId: string,
    request: BrowserViewportRequest,
  ): Promise<void> {
    await this.send<void>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/viewport`,
      request,
    );
  }

  async setAppearance(
    sessionId: string,
    mode: BrowserAppearanceMode,
  ): Promise<void> {
    const body: BrowserAppearanceRequest = { mode };
    await this.send<void>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/appearance`,
      body,
    );
  }

  getHistory(sessionId: string): Promise<BrowserHistoryResponse> {
    return this.send<BrowserHistoryResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/history`,
    );
  }

  snapshot(
    sessionId: string,
    request: BrowserSnapshotRequest = { include_diff: false },
  ): Promise<BrowserSnapshotResponse> {
    return this.send<BrowserSnapshotResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/snapshot`,
      request,
    );
  }

  act(
    sessionId: string,
    request: BrowserActRequest,
  ): Promise<BrowserActResponse> {
    return this.send<BrowserActResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/act`,
      request,
    );
  }

  screenshot(
    sessionId: string,
    request: BrowserScreenshotRequest,
  ): Promise<BrowserScreenshotResponse> {
    return this.send<BrowserScreenshotResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/screenshot`,
      request,
    );
  }

  grabHover(
    sessionId: string,
    request: BrowserGrabHoverRequest,
  ): Promise<BrowserGrabHoverResponse> {
    return this.send<BrowserGrabHoverResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/grab/hover`,
      request,
    );
  }

  grabElement(
    sessionId: string,
    request: BrowserGrabRequest,
  ): Promise<BrowserGrabResponse> {
    return this.send<BrowserGrabResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/grab`,
      request,
    );
  }

  network(sessionId: string): Promise<BrowserNetworkResponse> {
    return this.send<BrowserNetworkResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/network`,
    );
  }

  async clearConsole(sessionId: string): Promise<void> {
    await this.send<void>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/console/clear`,
    );
  }

  async fetchScreenshotBlob(sha256: string): Promise<Blob> {
    const headers: Record<string, string> = { accept: "image/png" };
    if (this.token) {
      headers.authorization = `Bearer ${this.token}`;
    }
    const response = await this.fetchImpl(
      `${this.baseUrl}/api/browser/screenshots/${encodeURIComponent(sha256)}`,
      {
        method: "GET",
        headers,
        credentials: this.credentials(),
      },
    );
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    return await response.blob();
  }

  lease(sessionId: string): Promise<BrowserLeaseResponse> {
    return this.send<BrowserLeaseResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/lease`,
    );
  }

  takeover(
    sessionId: string,
    request: BrowserTakeoverRequest = {},
  ): Promise<BrowserLeaseResponse> {
    return this.send<BrowserLeaseResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/takeover`,
      request,
    );
  }

  releaseControl(
    sessionId: string,
    request: BrowserReleaseControlRequest = {},
  ): Promise<BrowserLeaseResponse> {
    return this.send<BrowserLeaseResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/release-control`,
      request,
    );
  }

  getHandoff(sessionId: string): Promise<BrowserHandoffResponse> {
    return this.send<BrowserHandoffResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/handoff`,
    );
  }

  completeHandoff(
    sessionId: string,
    request: BrowserHandoffCompleteRequest = {},
  ): Promise<BrowserHandoffResponse> {
    return this.send<BrowserHandoffResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/handoff/complete`,
      request,
    );
  }

  cancelHandoff(
    sessionId: string,
    request: BrowserHandoffCancelRequest = {},
  ): Promise<BrowserHandoffResponse> {
    return this.send<BrowserHandoffResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/handoff/cancel`,
      request,
    );
  }

  extendHandoff(
    sessionId: string,
    request: BrowserHandoffExtendRequest = {},
  ): Promise<BrowserHandoffResponse> {
    return this.send<BrowserHandoffResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/handoff/extend`,
      request,
    );
  }

  async getApprovals(): Promise<BrowserApproval[]> {
    const response = await this.send<BrowserApprovalsResponse>(
      "GET",
      "/api/browser/approvals",
    );
    return response.approvals;
  }

  async respondApproval(
    approvalId: string,
    request: BrowserApprovalRespondRequest,
  ): Promise<BrowserApproval> {
    const response = await this.send<BrowserApprovalResponse>(
      "POST",
      `/api/browser/approvals/${encodeURIComponent(approvalId)}/respond`,
      request,
    );
    return response.approval;
  }

  async listPrompts(sessionId: string): Promise<BrowserPagePrompt[]> {
    const response = await this.send<BrowserPromptsResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/prompts`,
    );
    return response.prompts;
  }

  async respondPrompt(
    sessionId: string,
    promptId: string,
    request: BrowserPromptRespondRequest,
  ): Promise<void> {
    await this.send<unknown>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/prompts/${encodeURIComponent(promptId)}/respond`,
      request,
    );
  }

  async sweepMemorySaver(spaceId: string): Promise<string[]> {
    const response = await this.send<{
      discarded_session_ids?: string[];
      discarded?: string[];
    }>(
      "POST",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}/memory-saver/sweep`,
    );
    return response.discarded_session_ids ?? response.discarded ?? [];
  }

  async restoreSession(sessionId: string): Promise<BrowserSession> {
    const response = await this.send<BrowserSessionResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/restore`,
    );
    return response.session;
  }

  async stageUpload(
    sessionId: string,
    request: BrowserUploadStageRequest | string,
  ): Promise<BrowserUploadsResponse> {
    const body: BrowserUploadStageRequest =
      typeof request === "string"
        ? { filename: "", mime: "", source_path: request }
        : request;
    return this.send<BrowserUploadsResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/uploads/stage`,
      body,
    );
  }

  listUploads(sessionId: string): Promise<BrowserUploadsResponse> {
    return this.send<BrowserUploadsResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/uploads`,
    );
  }

  submitUpload(
    sessionId: string,
    request: BrowserUploadSubmitRequest,
  ): Promise<BrowserUploadSubmitResponse> {
    return this.send<BrowserUploadSubmitResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/uploads/submit`,
      request,
    );
  }

  async listDownloads(
    sessionId: string,
    limit?: number,
  ): Promise<BrowserDownload[]> {
    const response = await this.send<BrowserDownloadsResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/downloads${queryString(
        { limit },
      )}`,
    );
    return response.downloads;
  }

  async getDownload(downloadId: string): Promise<BrowserDownload> {
    const response = await this.send<BrowserDownloadResponse>(
      "GET",
      `/api/browser/downloads/${encodeURIComponent(downloadId)}`,
    );
    return response.download;
  }

  async cancelDownload(
    sessionId: string,
    downloadId: string,
  ): Promise<BrowserDownload> {
    const response = await this.send<BrowserDownloadResponse>(
      "POST",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/downloads/${encodeURIComponent(downloadId)}/cancel`,
    );
    return response.download;
  }

  async listAudit(sessionId: string, limit?: number): Promise<BrowserAction[]> {
    const response = await this.send<BrowserAuditResponse>(
      "GET",
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/audit${queryString(
        { limit },
      )}`,
    );
    return response.actions;
  }

  async listSubagents(
    filters: {
      projectId?: string | null;
      sessionId?: string | null;
      threadId?: string | null;
    } = {},
  ): Promise<BrowserSubagentRun[]> {
    const response = await this.send<BrowserSubagentRunsResponse>(
      "GET",
      `/api/browser/subagents${queryString({
        project_id: filters.projectId ?? undefined,
        session_id: filters.sessionId ?? undefined,
        thread_id: filters.threadId ?? undefined,
      })}`,
    );
    return response.runs;
  }

  async startSubagent(
    request: StartBrowserSubagentRequest,
  ): Promise<BrowserSubagentRun> {
    const response = await this.send<BrowserSubagentRunResponse>(
      "POST",
      "/api/browser/subagents",
      request,
    );
    return response.run;
  }

  getSubagentDetail(runId: string): Promise<BrowserSubagentDetailResponse> {
    return this.send<BrowserSubagentDetailResponse>(
      "GET",
      `/api/browser/subagents/${encodeURIComponent(runId)}`,
    );
  }

  async messageSubagent(
    runId: string,
    request: BrowserSubagentMessageRequest | string,
  ): Promise<BrowserSubagentRun> {
    const body: BrowserSubagentMessageRequest =
      typeof request === "string" ? { message: request } : request;
    const response = await this.send<BrowserSubagentRunResponse>(
      "POST",
      `/api/browser/subagents/${encodeURIComponent(runId)}/message`,
      body,
    );
    return response.run;
  }

  async stopSubagent(runId: string): Promise<BrowserSubagentRun> {
    const response = await this.send<BrowserSubagentRunResponse>(
      "POST",
      `/api/browser/subagents/${encodeURIComponent(runId)}/stop`,
    );
    return response.run;
  }

  /**
   * Opens the isolated control stream for one browser session. The socket
   * carries `braid.v1` plus an optional `auth.<token>` subprotocol.
   */
  connectSession(
    sessionId: string,
    handlers?: BrowserSessionStreamHandlers,
  ): BrowserSessionStream {
    const url = `${this.wsRoot}/ws/browser/${encodeURIComponent(sessionId)}`;
    const protocols = this.token
      ? [SUBPROTOCOL, `auth.${this.token}`]
      : [SUBPROTOCOL];
    return new BrowserSessionStream({
      sessionId,
      url,
      protocols,
      makeSocket: this.makeSocket,
      handlers,
    });
  }

  private headers(hasBody: boolean): Record<string, string> {
    const headers: Record<string, string> = { accept: "application/json" };
    if (hasBody) {
      headers["content-type"] = "application/json";
    }
    if (this.token) {
      headers.authorization = `Bearer ${this.token}`;
    }
    return headers;
  }

  private credentials(): RequestCredentials {
    return this.token ? "omit" : "include";
  }

  private async send<T>(
    method: string,
    path: string,
    body?: unknown,
  ): Promise<T> {
    const init: RequestInit = {
      method,
      headers: this.headers(body !== undefined),
      credentials: this.credentials(),
    };
    if (body !== undefined) {
      init.body = JSON.stringify(body);
    }
    const response = await this.fetchImpl(`${this.baseUrl}${path}`, init);
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    if (response.status === 204) {
      return undefined as T;
    }
    return (await response.json()) as T;
  }
}
