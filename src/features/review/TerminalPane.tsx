import { type MakePtySocket, PtyClient } from "@braid/client-runtime";
import type { Workspace } from "@braid/protocol-ts";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import type { ReviewClient } from "./DiffViewer";

import "@xterm/xterm/css/xterm.css";

export type TerminalPaneProps = {
  client: ReviewClient;
  workspace: Workspace;
  /** Session created by a Quick Action run, otherwise one is opened here. */
  ptySessionId?: string | null;
  makeSocket?: MakePtySocket;
  active: boolean;
};

type TerminalState =
  | { status: "idle" }
  | { status: "connecting"; sessionId: string }
  | { status: "running"; sessionId: string }
  | { status: "exited"; sessionId: string; exitCode: number | null }
  | { status: "error"; message: string };

const FALLBACK_COLS = 80;
const FALLBACK_ROWS = 24;

/**
 * Terminal sockets live beside, never under, the RPC socket: the RPC path is
 * stripped from the advertised URL before the PTY path is appended.
 */
function socketUrl(client: ReviewClient, sessionId: string): string {
  const base = (client.wsUrl ?? client.baseUrl ?? "ws://braid.local")
    .replace(/\/+$/, "")
    .replace(/^http:/i, "ws:")
    .replace(/^https:/i, "wss:")
    .replace(/\/ws\/rpc$/i, "");
  return `${base}/ws/pty/${sessionId}`;
}

/**
 * Terminal of one workspace PTY session. It attaches to the session id a Quick
 * Action already created, opens a session otherwise, renders WebGL when the
 * environment supports it and always falls back to the canvas renderer. Sizes
 * travel as typed `PtyClientMessage` control frames, and exit/error frames are
 * surfaced as text because the child process can end at any time.
 */
export function TerminalPane({
  client,
  workspace,
  ptySessionId = null,
  makeSocket,
  active,
}: TerminalPaneProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [state, setState] = useState<TerminalState>({ status: "idle" });
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!active) {
      return;
    }
    let cancelled = false;
    let terminal: Terminal | null = null;
    let pty: PtyClient | null = null;
    let resizeObserver: ResizeObserver | null = null;

    const sendSize = (cols: number, rows: number) => {
      pty?.resize(cols, rows);
    };

    const attach = (sessionId: string) => {
      const factory: MakePtySocket =
        makeSocket ??
        ((url, protocols) =>
          new WebSocket(
            url,
            protocols,
          ) as unknown as ReturnType<MakePtySocket>);

      const ptyClient = new PtyClient({
        url: socketUrl(client, sessionId),
        sessionId,
        // A factory can hand back an already-open socket; handlers are attached
        // after construction, so replay that open state exactly once.
        makeSocket: (url, protocols) => {
          const socket = factory(url, protocols);
          if (socket.readyState === 1) {
            queueMicrotask(() => socket.onopen?.());
          }
          return socket;
        },
        onBytes: (bytes) => terminal?.write(bytes),
        onOpen: () => setState({ status: "running", sessionId }),
        onExit: (message) =>
          setState({
            status: "exited",
            sessionId,
            exitCode: message.exit_code ?? null,
          }),
        onError: (message) =>
          setState({ status: "error", message: message.message }),
        onClose: () =>
          setState((current) =>
            current.status === "running"
              ? { status: "exited", sessionId, exitCode: null }
              : current,
          ),
      });
      pty = ptyClient;
      setState({ status: "connecting", sessionId });

      const element = containerRef.current;
      if (!element) {
        return;
      }
      try {
        terminal = new Terminal({
          convertEol: true,
          fontSize: 12,
          scrollback: 5_000,
          theme: { background: "#0f1117", foreground: "#e6e8ee" },
        });
        const fit = new FitAddon();
        terminal.loadAddon(fit);
        terminal.open(element);
        terminal.onData((data) => ptyClient.sendInput(data));
        try {
          const webgl = new WebglAddon();
          webgl.onContextLoss(() => webgl.dispose());
          terminal.loadAddon(webgl);
        } catch {
          // Environments without WebGL keep the canvas renderer.
        }
        fit.fit();
        sendSize(
          terminal.cols || FALLBACK_COLS,
          terminal.rows || FALLBACK_ROWS,
        );
        resizeObserver = new ResizeObserver(() => {
          try {
            fit.fit();
          } catch {
            // A detached container cannot be measured.
          }
          sendSize(
            terminal?.cols || FALLBACK_COLS,
            terminal?.rows || FALLBACK_ROWS,
          );
        });
        resizeObserver.observe(element);
      } catch {
        setState({
          status: "error",
          message: "Terminal unavailable in this environment.",
        });
      }
    };

    const start = () => {
      if (ptySessionId) {
        attach(ptySessionId);
        return;
      }
      const create = client.http.createPtySession?.bind(client.http);
      if (!create) {
        setState({
          status: "error",
          message: "Terminal unavailable on this host.",
        });
        return;
      }
      create(workspace.workspace_id)
        .then((session) => {
          if (!cancelled) {
            attach(session.session_id);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setState({
              status: "error",
              message: "Could not open a terminal session.",
            });
          }
        });
    };

    const handleResize = () => {
      sendSize(
        terminal?.cols || FALLBACK_COLS,
        terminal?.rows || FALLBACK_ROWS,
      );
    };
    window.addEventListener("resize", handleResize);

    start();

    return () => {
      cancelled = true;
      window.removeEventListener("resize", handleResize);
      resizeObserver?.disconnect();
      pty?.close();
      terminal?.dispose();
    };
  }, [
    active,
    attempt,
    client,
    makeSocket,
    ptySessionId,
    workspace.workspace_id,
  ]);

  const sessionId =
    state.status === "idle"
      ? null
      : "sessionId" in state
        ? state.sessionId
        : null;

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1 p-2">
      <div className="flex items-center gap-2">
        <span className="text-xs font-semibold text-foreground">Terminal</span>
        {sessionId ? (
          <span className="font-mono text-xs text-muted-foreground">
            {sessionId}
          </span>
        ) : null}
        <Button
          size="sm"
          variant="outline"
          className="ml-auto"
          onClick={() => setAttempt((current) => current + 1)}
        >
          New terminal
        </Button>
      </div>
      {state.status === "exited" ? (
        <p className="text-xs text-muted-foreground">
          {state.exitCode === null
            ? "Terminal exited."
            : `Terminal exited with exit code ${state.exitCode}.`}
        </p>
      ) : null}
      {state.status === "error" ? (
        <p className="text-xs text-danger">{state.message}</p>
      ) : null}
      <div
        ref={containerRef}
        className="min-h-40 flex-1 overflow-hidden rounded-md border border-border bg-[#0f1117] p-1"
      />
    </div>
  );
}
