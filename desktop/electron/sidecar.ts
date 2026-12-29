import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import type {
  ApprovalOpenTarget,
  DesktopEnvironmentWire,
  LocalHostEndpointWire,
  NotificationDraft,
  NotificationPreferences,
  SidecarReady,
  SidecarStatus,
} from "./types";

type Pending = {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
};

type AttachInfo = {
  version: number;
  pid: number;
  port: number;
  attach_token: string;
};

const STARTUP_TIMEOUT_MS = 30_000;
const REQUEST_TIMEOUT_MS = 15_000;
const ATTACH_TIMEOUT_MS = 3_000;
const ATTACH_FILE_NAME = "desktop-host-attach.json";

export type SidecarOptions = {
  binaryPath: string;
  env?: NodeJS.ProcessEnv;
  onLog?: (line: string) => void;
  /** Host data directory containing the detached-update attach record. */
  dataDir?: string;
};

function readAttachInfo(dataDir: string | undefined): AttachInfo | null {
  if (!dataDir) {
    return null;
  }
  try {
    const raw = fs.readFileSync(path.join(dataDir, ATTACH_FILE_NAME), "utf8");
    const value = JSON.parse(raw) as Partial<AttachInfo>;
    if (
      value.version !== 1 ||
      typeof value.pid !== "number" ||
      typeof value.port !== "number" ||
      !Number.isInteger(value.port) ||
      value.port < 1 ||
      value.port > 65535 ||
      typeof value.attach_token !== "string" ||
      value.attach_token.length === 0
    ) {
      return null;
    }
    return value as AttachInfo;
  } catch {
    return null;
  }
}

/**
 * NDJSON control client for `braid-desktop-host`.
 *
 * A freshly spawned sidecar speaks over stdin/stdout. When a desktop update
 * detached the previous sidecar, the shell instead attaches to its authenticated
 * loopback control port so the embedded host and its running turns never stop.
 * Any unexpected transport exit rejects pending requests and emits
 * `unexpected-exit` so the shell can report a recoverable fatal state.
 */
export class SidecarClient extends EventEmitter {
  private readonly options: SidecarOptions;
  private child: ChildProcessWithoutNullStreams | null = null;
  private socket: net.Socket | null = null;
  private transport: "child" | "socket" | null = null;
  private readyInfo: SidecarReady | null = null;
  private buffer = "";
  private pending = new Map<string, Pending>();
  private nextId = 1;
  private stopping = false;
  private readyResolve: ((value: SidecarReady) => void) | null = null;
  private readyReject: ((error: Error) => void) | null = null;
  private readyTimer: ReturnType<typeof setTimeout> | null = null;
  private exitPromise: Promise<void> | null = null;

  constructor(options: SidecarOptions) {
    super();
    this.options = options;
  }

  get ready(): SidecarReady | null {
    return this.readyInfo;
  }

  async start(): Promise<SidecarReady> {
    if (this.child || this.socket) {
      return Promise.reject(new Error("sidecar already started"));
    }
    if (this.readyInfo) {
      return Promise.resolve(this.readyInfo);
    }
    const attached = await this.tryAttach();
    if (attached) {
      return attached;
    }
    return this.spawnChild();
  }

  private clearAttachInfo(): void {
    if (!this.options.dataDir) {
      return;
    }
    try {
      fs.rmSync(path.join(this.options.dataDir, ATTACH_FILE_NAME), {
        force: true,
      });
    } catch {
      // A stale attach record is best-effort cleanup.
    }
  }

  private tryAttach(): Promise<SidecarReady | null> {
    const info = readAttachInfo(this.options.dataDir);
    if (!info) {
      return Promise.resolve(null);
    }
    return new Promise<SidecarReady | null>((resolve) => {
      let settled = false;
      let buffer = "";
      let timer: ReturnType<typeof setTimeout> | null = null;
      const id = this.nextId;
      this.nextId += 1;
      const socket = net.createConnection({
        host: "127.0.0.1",
        port: info.port,
      });
      socket.setEncoding("utf8");
      const finish = (ready: SidecarReady | null) => {
        if (settled) {
          return;
        }
        settled = true;
        if (timer) {
          clearTimeout(timer);
          timer = null;
        }
        socket.removeListener("connect", onConnect);
        socket.removeListener("data", onData);
        socket.removeListener("error", onError);
        socket.removeListener("close", onClose);
        if (!ready) {
          socket.destroy();
          this.clearAttachInfo();
          resolve(null);
          return;
        }
        this.socket = socket;
        this.transport = "socket";
        this.buffer = "";
        this.readyInfo = ready;
        this.exitPromise = new Promise<void>((resolveExit) => {
          socket.once("close", () => resolveExit());
        });
        socket.on("data", (chunk: string | Buffer) => {
          this.consume(
            typeof chunk === "string" ? chunk : chunk.toString("utf8"),
          );
        });
        socket.on("error", (error) => {
          this.options.onLog?.(
            `sidecar control connection error: ${error.message}`,
          );
        });
        socket.on("close", () => this.handleSocketClose());
        const remaining = buffer;
        buffer = "";
        if (remaining.length > 0) {
          this.consume(remaining);
        }
        resolve(ready);
      };
      const onConnect = () => {
        socket.write(
          `${JSON.stringify({
            id,
            command: "attach",
            attach_token: info.attach_token,
          })}\n`,
          (error) => {
            if (error) {
              finish(null);
            }
          },
        );
      };
      const onData = (chunk: string | Buffer) => {
        buffer += typeof chunk === "string" ? chunk : chunk.toString("utf8");
        const newline = buffer.indexOf("\n");
        if (newline === -1) {
          return;
        }
        const line = buffer.slice(0, newline).trim();
        buffer = buffer.slice(newline + 1);
        if (line.length === 0) {
          return;
        }
        let value: Record<string, unknown>;
        try {
          value = JSON.parse(line) as Record<string, unknown>;
        } catch {
          finish(null);
          return;
        }
        if (String(value.id) !== String(id) || value.ok !== true) {
          finish(null);
          return;
        }
        const ready = value.result as unknown as SidecarReady;
        if (
          ready?.type !== "ready" ||
          !ready.endpoint ||
          !ready.descriptor ||
          !ready.desktop_environment ||
          !ready.desktop_preferences
        ) {
          finish(null);
          return;
        }
        finish(ready);
      };
      const onError = () => finish(null);
      const onClose = () => finish(null);
      timer = setTimeout(() => finish(null), ATTACH_TIMEOUT_MS);
      socket.on("connect", onConnect);
      socket.on("data", onData);
      socket.on("error", onError);
      socket.on("close", onClose);
    });
  }

  private spawnChild(): Promise<SidecarReady> {
    this.stopping = false;
    return new Promise<SidecarReady>((resolve, reject) => {
      this.readyResolve = resolve;
      this.readyReject = reject;
      const child = spawn(this.options.binaryPath, [], {
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
        env: this.options.env ?? process.env,
      });
      this.child = child;
      this.transport = "child";
      this.exitPromise = new Promise<void>((resolveExit) => {
        child.on("exit", (code, signal) => {
          this.handleExit(
            new Error(
              `desktop host sidecar exited (code ${code ?? "null"}, signal ${signal ?? "none"})`,
            ),
          );
          resolveExit();
        });
      });
      this.readyTimer = setTimeout(() => {
        this.failReady(
          new Error(
            `desktop host sidecar did not complete handshake within ${STARTUP_TIMEOUT_MS}ms`,
          ),
        );
        child.kill();
      }, STARTUP_TIMEOUT_MS);
      child.on("error", (error) => {
        this.failReady(
          new Error(`desktop host sidecar failed to start: ${error.message}`),
        );
      });
      child.stdout.setEncoding("utf8");
      child.stdout.on("data", (chunk: string) => this.consume(chunk));
      child.stderr.setEncoding("utf8");
      child.stderr.on("data", (chunk: string) => {
        for (const line of chunk.split(/\r?\n/)) {
          if (line.length > 0) {
            this.options.onLog?.(line);
          }
        }
      });
      if (this.readyInfo) {
        const info = this.readyInfo;
        this.finishReady(info);
      }
    });
  }

  private finishReady(info: SidecarReady): void {
    if (this.readyTimer) {
      clearTimeout(this.readyTimer);
      this.readyTimer = null;
    }
    const resolve = this.readyResolve;
    this.readyResolve = null;
    this.readyReject = null;
    resolve?.(info);
  }

  private failReady(error: Error): void {
    if (this.readyTimer) {
      clearTimeout(this.readyTimer);
      this.readyTimer = null;
    }
    const reject = this.readyReject;
    this.readyResolve = null;
    this.readyReject = null;
    reject?.(error);
  }

  private consume(chunk: string): void {
    this.buffer += chunk;
    for (;;) {
      const newline = this.buffer.indexOf("\n");
      if (newline === -1) {
        return;
      }
      const line = this.buffer.slice(0, newline).trim();
      this.buffer = this.buffer.slice(newline + 1);
      if (line.length === 0) {
        continue;
      }
      let value: Record<string, unknown>;
      try {
        value = JSON.parse(line) as Record<string, unknown>;
      } catch {
        this.options.onLog?.(`malformed sidecar protocol line: ${line}`);
        continue;
      }
      this.handleLine(value);
    }
  }

  private handleLine(value: Record<string, unknown>): void {
    if (value.type === "ready") {
      const info = value as unknown as SidecarReady;
      this.readyInfo = info;
      if (this.readyResolve) {
        this.finishReady(info);
      }
      return;
    }
    if (value.type === "event" && value.event === "notification") {
      this.emit("notification", value.payload as NotificationDraft);
      return;
    }
    const id = value.id;
    if (id === undefined || id === null) {
      this.options.onLog?.(
        `sidecar protocol line without id: ${JSON.stringify(value)}`,
      );
      return;
    }
    const pending = this.pending.get(String(id));
    if (!pending) {
      return;
    }
    this.pending.delete(String(id));
    clearTimeout(pending.timer);
    if (value.ok === true) {
      pending.resolve(value.result);
    } else {
      pending.reject(
        new Error(String(value.error ?? "sidecar command failed")),
      );
    }
  }

  private handleExit(error: Error): void {
    const wasReady = this.readyInfo !== null;
    this.child = null;
    this.socket = null;
    this.transport = null;
    this.failReady(error);
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(error);
    }
    this.pending.clear();
    if (!this.stopping && wasReady) {
      this.emit("unexpected-exit", error);
    }
  }

  private handleSocketClose(): void {
    this.handleExit(new Error("desktop host sidecar connection closed"));
  }

  private rejectPending(id: string, error: Error): void {
    const pending = this.pending.get(id);
    if (!pending) {
      return;
    }
    this.pending.delete(id);
    clearTimeout(pending.timer);
    pending.reject(error);
  }

  private isRunning(): boolean {
    if (this.transport === "socket") {
      return this.socket !== null && !this.socket.destroyed;
    }
    if (this.transport === "child") {
      return this.child !== null && this.child.exitCode === null;
    }
    return false;
  }

  request<T>(
    command: string,
    fields: Record<string, unknown> = {},
  ): Promise<T> {
    if (!this.isRunning()) {
      return Promise.reject(new Error("desktop host sidecar is not running"));
    }
    const id = this.nextId;
    this.nextId += 1;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(String(id));
        reject(new Error(`sidecar command \`${command}\` timed out`));
      }, REQUEST_TIMEOUT_MS);
      this.pending.set(String(id), {
        resolve: resolve as (value: unknown) => void,
        reject,
        timer,
      });
      const line = `${JSON.stringify({ id, command, ...fields })}\n`;
      const onWriteError = (error: Error) =>
        this.rejectPending(String(id), error);
      if (this.socket && !this.socket.destroyed) {
        this.socket.write(line, (error) => {
          if (error) {
            onWriteError(error);
          }
        });
      } else if (this.child && this.child.exitCode === null) {
        this.child.stdin.write(line, (error) => {
          if (error) {
            onWriteError(error);
          }
        });
      } else {
        this.rejectPending(
          String(id),
          new Error("desktop host sidecar is not running"),
        );
      }
    });
  }

  status(): Promise<SidecarStatus> {
    return this.request<SidecarStatus>("status");
  }

  logWebview(level: string, message: string, detail?: string): Promise<void> {
    return this.request<void>("log_webview", { level, message, detail });
  }

  openInExternalEditor(path: string, editor?: string | null): Promise<void> {
    return this.request<void>("open_in_external_editor", { path, editor });
  }

  revealInFileManager(path: string): Promise<void> {
    return this.request<void>("reveal_in_file_manager", { path });
  }

  openExternalUrl(url: string): Promise<void> {
    return this.request<void>("open_external_url", { url });
  }

  getDesktopPreferences(): Promise<NotificationPreferences> {
    return this.request<NotificationPreferences>("get_desktop_preferences");
  }

  setDesktopPreferences(
    preferences: NotificationPreferences,
  ): Promise<NotificationPreferences> {
    return this.request<NotificationPreferences>("set_desktop_preferences", {
      preferences,
    });
  }

  setWindowFocused(focused: boolean): Promise<void> {
    return this.request<void>("set_window_focused", { focused });
  }

  /** Keep the sidecar alive across the desktop restart that installs an update. */
  detachForUpdate(): Promise<void> {
    return this.request<void>("detach_for_update");
  }

  /** Ask the sidecar to stop, close stdin and wait for exit, then kill. */
  async shutdown(): Promise<void> {
    if (!this.child && !this.socket) {
      return;
    }
    this.stopping = true;
    try {
      await Promise.race([
        this.request<void>("shutdown"),
        new Promise<void>((resolve) => setTimeout(resolve, 2_000)),
      ]);
    } catch {
      // Fall through to stdin EOF and termination.
    }
    try {
      this.child?.stdin.end();
    } catch {
      // Already closed.
    }
    const exited = this.exitPromise ?? Promise.resolve();
    const timeout = new Promise<"timeout">((resolve) =>
      setTimeout(() => resolve("timeout"), 3_000),
    );
    const result = await Promise.race([
      exited.then(() => "exited" as const),
      timeout,
    ]);
    if (result === "timeout") {
      if (this.child) {
        this.child.kill("SIGTERM");
        const afterTerm = await Promise.race([
          this.exitPromise ?? Promise.resolve(),
          new Promise<"timeout">((resolve) =>
            setTimeout(() => resolve("timeout"), 1_500),
          ),
        ]);
        if (afterTerm === "timeout") {
          this.child?.kill("SIGKILL");
        }
      } else if (this.socket) {
        this.socket.destroy();
        await Promise.race([
          this.exitPromise ?? Promise.resolve(),
          new Promise<void>((resolve) => setTimeout(resolve, 1_000)),
        ]);
      }
    }
    this.child = null;
    this.socket = null;
    this.transport = null;
  }
}

export type SidecarHandshake = {
  endpoint: LocalHostEndpointWire;
  descriptor: SidecarReady["descriptor"];
  desktop_environment: DesktopEnvironmentWire;
  desktop_preferences: NotificationPreferences;
};

export type ApprovalOpenPayload = ApprovalOpenTarget;
