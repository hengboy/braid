import { type MakePtySocket, PtyClient } from "@braid/client-runtime";
import type { PtySessionInfo, Workspace } from "@braid/protocol-ts";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Button } from "@/components/ui/button";
import type { ReviewClient } from "./DiffViewer";

import "@xterm/xterm/css/xterm.css";

/** Host client surface the terminal needs beyond the shared review client. */
export type TerminalClient = ReviewClient & {
  /** Device token sent as the `auth.<token>` PTY subprotocol. */
  ptyToken?: string;
  http: ReviewClient["http"] & {
    createPtySession?: (workspaceId: string) => Promise<PtySessionInfo>;
    listPtySessions?: (workspaceId: string) => Promise<PtySessionInfo[]>;
    closePtySession?: (sessionId: string) => Promise<void>;
  };
};

export type TerminalPaneProps = {
  client: TerminalClient;
  workspace: Workspace;
  /** Session created by a Quick Action run, otherwise one is opened here. */
  ptySessionId?: string | null;
  makeSocket?: MakePtySocket;
  active: boolean;
  /**
   * Host capability override. `false` renders the unavailable notice and no
   * session controls even before a descriptor with `supports_pty` arrives.
   */
  supportsPty?: boolean;
  /** Lets the drawer forget a Quick Action session when a fresh one starts. */
  onClearSession?: () => void;
};

type TerminalState =
  | { status: "idle" }
  | { status: "connecting"; sessionId: string }
  | { status: "running"; sessionId: string }
  | { status: "exited"; sessionId: string; exitCode: number | null }
  | { status: "closed" }
  | { status: "error"; message: string };

const FALLBACK_COLS = 80;
const FALLBACK_ROWS = 24;

const noopSubscribe = () => () => {};

/**
 * Terminal sockets live beside, never under, the RPC socket: the RPC path is
 * stripped from the advertised URL before the PTY path is appended.
 */
function socketUrl(client: TerminalClient, sessionId: string): string {
  const base = (client.wsUrl ?? client.baseUrl ?? "ws://braid.local")
    .replace(/\/+$/, "")
    .replace(/^http:/i, "ws:")
    .replace(/^https:/i, "wss:")
    .replace(/\/ws\/rpc$/i, "");
  return `${base}/ws/pty/${sessionId}`;
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

/**
 * Terminal of one workspace PTY session. It attaches to the session id a Quick
 * Action already created, otherwise reuses a running session the host still
 * retains and only then opens a new one. A session switcher moves between
 * retained shells, `New terminal` starts a fresh interactive shell and `Close
 * terminal` asks the host to terminate the attached one. Read-only workspaces
 * and a host or caller reporting `supports_pty = false` never open a session.
 */
export function TerminalPane({
  client,
  workspace,
  ptySessionId = null,
  makeSocket,
  active,
  supportsPty = true,
  onClearSession,
}: TerminalPaneProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [state, setState] = useState<TerminalState>({ status: "idle" });
  const [sessions, setSessions] = useState<PtySessionInfo[]>(() =>
    ptySessionId
      ? [{ session_id: ptySessionId, status: "running" as const }]
      : [],
  );
  // A session belongs to one workspace, so switching workspaces must never
  // attach the previous workspace's session to the new pane.
  const [selection, setSelection] = useState<{
    scope: string;
    id: string | null;
  }>(() => ({ scope: workspace.workspace_id, id: ptySessionId }));
  const selectedId =
    selection.scope === workspace.workspace_id ? selection.id : null;

  const hostId = client.hostId ?? "";
  const store = client.store;
  const descriptor = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () => store?.getState().hosts[hostId]?.descriptor,
    () => undefined,
  );
  const hostSupportsPty = descriptor?.capabilities.supports_pty !== false;
  const ptySupported = supportsPty && hostSupportsPty;
  const inactive =
    workspace.status === "cleaned" || workspace.status === "archived";
  const gated = !ptySupported || inactive;

  const explicitRef = useRef(ptySessionId);
  explicitRef.current = ptySessionId;

  useEffect(() => {
    if (!ptySessionId) {
      return;
    }
    setSelection({ scope: workspace.workspace_id, id: ptySessionId });
    setSessions((current) =>
      current.some((session) => session.session_id === ptySessionId)
        ? current
        : [{ session_id: ptySessionId, status: "running" }, ...current],
    );
  }, [ptySessionId, workspace.workspace_id]);

  useEffect(() => {
    if (!active || gated) {
      setState({ status: "idle" });
      return;
    }
    let cancelled = false;

    const openSession = () => {
      const create = client.http.createPtySession?.bind(client.http);
      if (!create) {
        setState({
          status: "error",
          message: "Terminal unavailable on this host.",
        });
        return;
      }
      setState({ status: "idle" });
      create(workspace.workspace_id)
        .then((session) => {
          if (cancelled) {
            return;
          }
          setSessions((current) => [
            ...current.filter((item) => item.session_id !== session.session_id),
            session,
          ]);
          setSelection({
            scope: workspace.workspace_id,
            id: session.session_id,
          });
        })
        .catch((error: unknown) => {
          if (!cancelled) {
            setState({
              status: "error",
              message: errorMessage(
                error,
                "Could not open a terminal session.",
              ),
            });
          }
        });
    };

    // A Quick Action already named its session, so the pane attaches to it
    // instead of listing or creating another PTY.
    if (explicitRef.current) {
      return () => {
        cancelled = true;
      };
    }

    const list = client.http.listPtySessions?.bind(client.http);
    if (!list) {
      openSession();
      return () => {
        cancelled = true;
      };
    }

    setState({ status: "idle" });
    list(workspace.workspace_id)
      .then((existing) => {
        if (cancelled) {
          return;
        }
        setSessions(existing);
        const running = existing.find((session) => session.status !== "exited");
        if (running) {
          setSelection({
            scope: workspace.workspace_id,
            id: running.session_id,
          });
          return;
        }
        openSession();
      })
      .catch((error: unknown) => {
        if (cancelled) {
          return;
        }
        setState({
          status: "error",
          message: errorMessage(error, "Could not list terminal sessions."),
        });
      });

    return () => {
      cancelled = true;
    };
  }, [active, client, gated, workspace.workspace_id]);

  useEffect(() => {
    if (!active || gated || !selectedId) {
      return;
    }
    let cancelled = false;
    let terminal: Terminal | null = null;
    let pty: PtyClient | null = null;
    let resizeObserver: ResizeObserver | null = null;

    const sendSize = (cols: number, rows: number) => {
      pty?.resize(cols, rows);
    };

    setState({ status: "connecting", sessionId: selectedId });

    const factory: MakePtySocket =
      makeSocket ??
      ((url, protocols) =>
        new WebSocket(url, protocols) as unknown as ReturnType<MakePtySocket>);

    const ptyClient = new PtyClient({
      url: socketUrl(client, selectedId),
      sessionId: selectedId,
      token: client.ptyToken,
      // A factory can hand back an already-open socket; handlers are attached
      // after construction, so replay that open state exactly once.
      makeSocket: (url, protocols) => {
        const socket = factory(url, protocols);
        if (socket.readyState === 1) {
          queueMicrotask(() => socket.onopen?.());
        }
        return socket;
      },
      onBytes: (bytes) => {
        if (!cancelled) {
          terminal?.write(bytes);
        }
      },
      onOpen: () => {
        if (!cancelled) {
          setState({ status: "running", sessionId: selectedId });
        }
      },
      onExit: (message) => {
        if (!cancelled) {
          setState({
            status: "exited",
            sessionId: selectedId,
            exitCode: message.exit_code ?? null,
          });
        }
      },
      onError: (message) => {
        if (!cancelled) {
          setState({ status: "error", message: message.message });
        }
      },
      onClose: () => {
        if (!cancelled) {
          setState((current) =>
            current.status === "running"
              ? { status: "exited", sessionId: selectedId, exitCode: null }
              : current,
          );
        }
      },
    });
    pty = ptyClient;

    const element = containerRef.current;
    if (!element) {
      return () => {
        cancelled = true;
        pty?.close();
      };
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
      sendSize(terminal.cols || FALLBACK_COLS, terminal.rows || FALLBACK_ROWS);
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

    const handleResize = () => {
      sendSize(
        terminal?.cols || FALLBACK_COLS,
        terminal?.rows || FALLBACK_ROWS,
      );
    };
    window.addEventListener("resize", handleResize);

    return () => {
      cancelled = true;
      window.removeEventListener("resize", handleResize);
      resizeObserver?.disconnect();
      pty?.close();
      terminal?.dispose();
    };
  }, [active, client, gated, makeSocket, selectedId, workspace.workspace_id]);

  const newTerminal = () => {
    if (gated) {
      return;
    }
    onClearSession?.();
    const create = client.http.createPtySession?.bind(client.http);
    if (!create) {
      setState({
        status: "error",
        message: "Terminal unavailable on this host.",
      });
      return;
    }
    setState({ status: "idle" });
    create(workspace.workspace_id)
      .then((session) => {
        setSessions((current) => [
          ...current.filter((item) => item.session_id !== session.session_id),
          session,
        ]);
        setSelection({
          scope: workspace.workspace_id,
          id: session.session_id,
        });
      })
      .catch((error: unknown) => {
        setState({
          status: "error",
          message: errorMessage(error, "Could not open a terminal session."),
        });
      });
  };

  const closeTerminal = () => {
    const sessionId = selectedId;
    if (!sessionId) {
      return;
    }
    setSessions((current) =>
      current.filter((session) => session.session_id !== sessionId),
    );
    setSelection({ scope: workspace.workspace_id, id: null });
    setState({ status: "closed" });
    onClearSession?.();
    const close = client.http.closePtySession?.bind(client.http);
    if (!close) {
      return;
    }
    void close(sessionId).catch((error: unknown) => {
      setState({
        status: "error",
        message: errorMessage(error, "Could not close the terminal session."),
      });
    });
  };

  const sessionId =
    state.status === "idle" || state.status === "closed"
      ? null
      : "sessionId" in state
        ? state.sessionId
        : null;

  if (gated) {
    return (
      <div className="flex min-h-0 flex-1 flex-col gap-1 p-2">
        <span className="text-xs font-semibold text-foreground">Terminal</span>
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          {inactive
            ? "This workspace is read-only, so the terminal is unavailable."
            : "Terminal unavailable on this host because it does not support PTY sessions."}
        </p>
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1 p-2">
      <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-surface px-2 py-1.5">
        <span className="text-xs font-semibold text-foreground">Terminal</span>
        {sessions.length > 0 ? (
          <label className="flex items-center gap-1 text-xs text-muted-foreground">
            Session
            <select
              aria-label="Terminal session"
              className="rounded-md border border-border bg-surface px-1 py-0.5 text-xs text-foreground"
              value={selectedId ?? ""}
              onChange={(event) =>
                setSelection({
                  scope: workspace.workspace_id,
                  id: event.target.value || null,
                })
              }
            >
              {sessions.map((session) => (
                <option key={session.session_id} value={session.session_id}>
                  {session.session_id}
                </option>
              ))}
            </select>
          </label>
        ) : sessionId ? (
          <span className="font-mono text-xs text-muted-foreground">
            {sessionId}
          </span>
        ) : null}
        <span className="ml-auto flex items-center gap-1">
          <Button size="sm" variant="outline" onClick={newTerminal}>
            New terminal
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={!selectedId}
            onClick={closeTerminal}
          >
            Close terminal
          </Button>
        </span>
      </div>
      {state.status === "exited" ? (
        <p className="text-xs text-muted-foreground">
          {state.exitCode === null
            ? "Terminal exited."
            : `Terminal exited with exit code ${state.exitCode}.`}
        </p>
      ) : null}
      {state.status === "closed" ? (
        <p className="text-xs text-muted-foreground">Terminal closed.</p>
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
