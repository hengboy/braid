import type {
  ErrorCode,
  PtyClientMessage,
  PtyServerMessage,
} from "@braid/protocol-ts";
import { bindInstanceMethods } from "./bind-methods";

/** Negotiated subprotocol of the host WebSocket surface. */
const SUBPROTOCOL = "braid.v1";

/** Lifecycle of one PTY socket, independent of the child process state. */
export type PtyClientStatus = "connecting" | "open" | "closed" | "error";

/** The `exit` control frame, emitted once the session's output has drained. */
export type PtyExitMessage = Extract<PtyServerMessage, { type: "exit" }>;

/** The `error` control frame, carrying the host's structured error code. */
export type PtyErrorMessage = Extract<PtyServerMessage, { type: "error" }>;

/** Minimal structural surface of a `WebSocket` the PTY stream depends on. */
export type PtySocket = {
  readonly readyState: number;
  binaryType?: string;
  send(data: string | ArrayBufferLike | Blob | ArrayBufferView): void;
  close(code?: number, reason?: string): void;
  onopen?: () => void;
  onmessage?: (event: { data: unknown }) => void;
  onclose?: () => void;
  onerror?: () => void;
};

export type MakePtySocket = (url: string, protocols: string[]) => PtySocket;

export type PtyClientOptions = {
  /** Host root used to derive `/ws/pty/{session_id}` when no URL is supplied. */
  baseUrl?: string;
  /** Explicit PTY socket URL, already including the session id. */
  url?: string;
  /** Alias of `url` kept for callers that name the endpoint by scheme. */
  wsUrl?: string;
  sessionId?: string;
  /** Device token sent as the `auth.<token>` subprotocol; never persisted. */
  token?: string;
  makeSocket?: MakePtySocket;
  /** Raw terminal output, exactly as the child process wrote it. */
  onBytes?: (bytes: Uint8Array) => void;
  onExit?: (message: PtyExitMessage) => void;
  onError?: (message: PtyErrorMessage) => void;
  onOpen?: () => void;
  onClose?: () => void;
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function defaultMakeSocket(url: string, protocols: string[]): PtySocket {
  const WebSocketCtor = globalThis.WebSocket;
  if (!WebSocketCtor) {
    throw new Error("WebSocket is not available in this environment");
  }
  return new WebSocketCtor(url, protocols) as unknown as PtySocket;
}

/** Turns an HTTP base URL into the websocket base for the same authority. */
function toSocketBase(baseUrl: string): string {
  return baseUrl
    .replace(/^http:/i, "ws:")
    .replace(/^https:/i, "wss:")
    .replace(/\/+$/, "");
}

function resolveUrl(options: PtyClientOptions): string {
  const explicit = options.url ?? options.wsUrl;
  if (explicit) {
    return explicit;
  }
  if (options.baseUrl && options.sessionId) {
    return `${toSocketBase(options.baseUrl)}/ws/pty/${encodeURIComponent(
      options.sessionId,
    )}`;
  }
  throw new Error("PtyClient requires a url or a baseUrl with a sessionId");
}

function toBytes(data: unknown): Uint8Array | null {
  if (data instanceof Uint8Array) {
    return data;
  }
  if (data instanceof ArrayBuffer) {
    return new Uint8Array(data);
  }
  return null;
}

function toMessage(data: string): PtyServerMessage | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(data);
  } catch {
    return null;
  }
  if (!isRecord(parsed) || typeof parsed.type !== "string") {
    return null;
  }
  const { type } = parsed;
  if (type === "exit") {
    const code = parsed.exit_code;
    return { type: "exit", exit_code: typeof code === "number" ? code : null };
  }
  if (type === "error") {
    if (typeof parsed.message !== "string") {
      return null;
    }
    const code = typeof parsed.code === "string" ? parsed.code : "unknown";
    return { type: "error", code: code as ErrorCode, message: parsed.message };
  }
  return { type: "unknown" };
}

/**
 * Binary WebSocket client for one `/ws/pty/{session_id}` stream. Terminal bytes
 * flow through `onBytes` untouched while resize requests and exit/error control
 * frames use the single-source `braid.v1` message types. It holds no UI or
 * desktop-shell dependency and never persists the device token.
 */
export class PtyClient {
  readonly sessionId?: string;
  status: PtyClientStatus = "connecting";

  private readonly socket: PtySocket;
  private readonly options: PtyClientOptions;
  private pendingControl?: PtyClientMessage;

  constructor(options: PtyClientOptions) {
    this.options = options;
    this.sessionId = options.sessionId;
    const protocols = options.token
      ? [SUBPROTOCOL, `auth.${options.token}`]
      : [SUBPROTOCOL];
    const makeSocket = options.makeSocket ?? defaultMakeSocket;
    const socket = makeSocket(resolveUrl(options), protocols);
    socket.binaryType = "arraybuffer";
    this.socket = socket;
    socket.onopen = () => {
      this.status = "open";
      this.options.onOpen?.();
      const pending = this.pendingControl;
      if (pending) {
        this.pendingControl = undefined;
        this.socket.send(JSON.stringify(pending));
      }
    };
    socket.onmessage = (event) => {
      this.handleFrame(event.data);
    };
    socket.onclose = () => {
      this.status = "closed";
      this.options.onClose?.();
    };
    socket.onerror = () => {
      this.status = "error";
    };
    bindInstanceMethods(this);
  }

  /** Current lifecycle status, for callers that poll instead of watching. */
  getStatus(): PtyClientStatus {
    return this.status;
  }

  /**
   * Writes terminal input to the child process. Text is encoded to UTF-8 bytes
   * so every keystroke leaves as one Binary frame; empty payloads are dropped
   * because an empty frame carries no keystroke.
   */
  sendInput(data: string | ArrayBufferLike | ArrayBufferView): void {
    if (typeof data === "string") {
      // Copy through this realm's Uint8Array so an encoder supplied by another
      // realm still yields bytes this environment recognizes.
      const bytes = new Uint8Array(new TextEncoder().encode(data));
      if (bytes.byteLength === 0) {
        return;
      }
      this.socket.send(bytes);
      return;
    }
    if (data.byteLength === 0) {
      return;
    }
    this.socket.send(data);
  }

  /** Tells the child process the new terminal dimensions. */
  resize(cols: number, rows: number): void {
    this.control({ type: "resize", cols, rows });
  }

  /**
   * Sends one typed control frame from the shared protocol union. A frame sent
   * before the socket opens is held so an initial terminal fit is not lost.
   */
  control(message: PtyClientMessage): void {
    if (this.status !== "open") {
      this.pendingControl =
        message.type === "resize" ? message : this.pendingControl;
      return;
    }
    this.socket.send(JSON.stringify(message));
  }

  /** Closes the socket; the host keeps any replay buffer it already captured. */
  close(): void {
    this.status = "closed";
    this.socket.close();
  }

  /** Alias of `close` for callers that phrase teardown as disconnecting. */
  disconnect(): void {
    this.close();
  }

  private handleFrame(data: unknown): void {
    if (typeof data === "string") {
      this.handleControl(data);
      return;
    }
    const bytes = toBytes(data);
    if (bytes) {
      this.options.onBytes?.(bytes);
      return;
    }
    if (typeof Blob !== "undefined" && data instanceof Blob) {
      void data.arrayBuffer().then((buffer) => {
        this.options.onBytes?.(new Uint8Array(buffer));
      });
    }
  }

  private handleControl(data: string): void {
    const message = toMessage(data);
    if (!message) {
      return;
    }
    if (message.type === "exit") {
      this.options.onExit?.(message);
      return;
    }
    if (message.type === "error") {
      this.options.onError?.(message);
    }
  }
}
