import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { EventEmitter } from "node:events";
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

const STARTUP_TIMEOUT_MS = 30_000;
const REQUEST_TIMEOUT_MS = 15_000;

export type SidecarOptions = {
  binaryPath: string;
  env?: NodeJS.ProcessEnv;
  onLog?: (line: string) => void;
};

/**
 * NDJSON control client for `braid-desktop-host`.
 *
 * stdout carries protocol lines only; stderr and protocol diagnostics go to
 * `onLog`. Any unexpected exit rejects pending requests and emits
 * `unexpected-exit` so the shell can report a recoverable fatal state.
 */
export class SidecarClient extends EventEmitter {
  private readonly options: SidecarOptions;
  private child: ChildProcessWithoutNullStreams | null = null;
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

  start(): Promise<SidecarReady> {
    if (this.child) {
      return Promise.reject(new Error("sidecar already started"));
    }
    if (this.readyInfo) {
      return Promise.resolve(this.readyInfo);
    }
    return new Promise<SidecarReady>((resolve, reject) => {
      this.readyResolve = resolve;
      this.readyReject = reject;
      const child = spawn(this.options.binaryPath, [], {
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
        env: this.options.env ?? process.env,
      });
      this.child = child;
      this.exitPromise = new Promise<void>((resolveExit) => {
        child.on("exit", (code, signal) => {
          this.handleExit(code, signal);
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

  private handleExit(code: number | null, signal: NodeJS.Signals | null): void {
    const error = new Error(
      `desktop host sidecar exited (code ${code ?? "null"}, signal ${signal ?? "none"})`,
    );
    this.child = null;
    this.failReady(error);
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(error);
    }
    this.pending.clear();
    if (!this.stopping) {
      this.emit("unexpected-exit", error);
    }
  }

  request<T>(
    command: string,
    fields: Record<string, unknown> = {},
  ): Promise<T> {
    if (!this.child || this.child.exitCode !== null) {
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
      this.child?.stdin.write(line, (error) => {
        if (error) {
          const pending = this.pending.get(String(id));
          if (pending) {
            this.pending.delete(String(id));
            clearTimeout(pending.timer);
            pending.reject(error);
          }
        }
      });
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

  /** Ask the sidecar to stop, close stdin and wait for exit, then kill. */
  async shutdown(): Promise<void> {
    if (!this.child) {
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
    if (result === "timeout" && this.child) {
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
    }
    this.child = null;
  }
}

export type SidecarHandshake = {
  endpoint: LocalHostEndpointWire;
  descriptor: SidecarReady["descriptor"];
  desktop_environment: DesktopEnvironmentWire;
  desktop_preferences: NotificationPreferences;
};

export type ApprovalOpenPayload = ApprovalOpenTarget;
