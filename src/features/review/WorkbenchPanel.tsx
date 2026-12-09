import type { MakePtySocket } from "@braid/client-runtime";
import type {
  CheckpointRecord,
  CommitMessageResponse,
  HostCapabilities,
  Workspace,
} from "@braid/protocol-ts";
import { Maximize2, Minimize2, X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import {
  DiffViewer,
  type DiffViewSettings,
  type ReviewClient,
} from "./DiffViewer";
import { FilesPanel, type FilesSource } from "./FilesPanel";
import { QuickActionsPanel } from "./QuickActionsPanel";
import { TerminalPane } from "./TerminalPane";

/** One surface the workbench panel can host. */
export type WorkbenchSurface = "files" | "diff" | "terminal" | "quick-actions";

export type WorkbenchPanelProps = {
  open: boolean;
  client: ReviewClient;
  projectId?: string;
  threadId?: string;
  workspace?: Workspace;
  tab: WorkbenchSurface | string;
  checkpointId?: string | null;
  /** Whether this thread solely owns an active isolated worktree. */
  workspaceExclusive?: boolean;
  /** Thread checkpoints, newest last, shared by the diff and restore tabs. */
  checkpoints?: CheckpointRecord[];
  /** Changed file a tool row asked the Diff tab to reveal. */
  focusPath?: string | null;
  /** Retained terminal a timeline row asked the Terminal tab to attach. */
  terminalSessionId?: string | null;
  /** Acknowledges a timeline-requested session so a later request can reapply. */
  onTerminalSessionApplied?: () => void;
  makeSocket?: MakePtySocket;
  onTabChange?: (tab: WorkbenchSurface) => void;
  /** Closes the whole panel; when omitted no close control is rendered. */
  onClose?: () => void;
  /** Whether the panel currently occupies the widened desktop width. */
  expanded?: boolean;
  /** Toggles the widened desktop width; the panel tracks it when omitted. */
  onToggleExpand?: () => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /** Capabilities of the active host; `supports_pty = false` omits Terminal. */
  capabilities?: HostCapabilities;
  /**
   * Generates a commit message from the working-tree diff. Resolving `null`
   * means the diff is empty, which the panel reports instead of an error.
   */
  onGenerateCommitMessage?: (
    workspaceId: string,
    threadId: string,
  ) => Promise<CommitMessageResponse | null>;
  /** Read-only file source; without it the Files surface stays unavailable. */
  files?: FilesSource;
};

const SURFACES: { id: WorkbenchSurface; label: string }[] = [
  { id: "files", label: "Files" },
  { id: "diff", label: "Diff" },
  { id: "terminal", label: "Terminal" },
  { id: "quick-actions", label: "Quick actions" },
];

const SHORTCUTS: Record<string, WorkbenchSurface> = {
  d: "diff",
  t: "terminal",
  q: "quick-actions",
  f: "files",
};

const THREAD_REQUIRED = "Diff and Quick actions need a thread.";

function normalizeSurface(tab: string): WorkbenchSurface {
  return SURFACES.some((candidate) => candidate.id === tab)
    ? (tab as WorkbenchSurface)
    : "diff";
}

/** Commit-message generation progress of the active workspace scope. */
type CommitMessageState =
  | { status: "idle" }
  | { status: "pending" }
  | { status: "ready"; message: string; source: string }
  | { status: "empty" }
  | { status: "error"; message: string };

function commitMessageFailure(error: unknown): string {
  return error instanceof Error && error.message
    ? error.message
    : "Could not generate a commit message.";
}

/** Whether a stored diff view preference applies. */
export function readDiffView(client: ReviewClient): DiffViewSettings {
  const stored = client.store?.getState().preferences.diff?.view;
  return stored === "split" ? "split" : "unified";
}

/**
 * Context-aware right panel of the workbench. It shows every surface the host
 * and the current selection can serve, disables a thread-only surface without
 * a thread with one explanation, omits Terminal on a host without PTY, and
 * keeps exactly one active surface shared by the Diff, Terminal, Quick actions
 * and Files panes.
 */
export function WorkbenchPanel({
  open,
  client,
  projectId,
  threadId,
  workspace,
  tab,
  checkpointId = null,
  workspaceExclusive = true,
  checkpoints = [],
  focusPath = null,
  terminalSessionId = null,
  onTerminalSessionApplied,
  makeSocket,
  onTabChange,
  onClose,
  expanded,
  onToggleExpand,
  onCommand,
  capabilities,
  onGenerateCommitMessage,
  files,
}: WorkbenchPanelProps) {
  const [view, setView] = useState<DiffViewSettings>(() =>
    readDiffView(client),
  );
  // The panel owns its widened width unless the shell supplies it, so the
  // toggle still works when the panel is embedded without a resizable pane.
  const [localExpanded, setLocalExpanded] = useState(false);
  const widthExpanded = expanded ?? localExpanded;
  const toggleWidth = () => {
    if (expanded === undefined) {
      setLocalExpanded((current) => !current);
    }
    onToggleExpand?.();
  };
  const threadScope =
    threadId && workspace ? `${threadId}|${workspace.workspace_id}` : "";
  const [terminalSelection, setTerminalSelection] = useState<{
    scope: string;
    id: string | null;
  }>({ scope: threadScope, id: terminalSessionId });
  // A timeline row names a retained setup PTY, so the panel attaches that
  // session instead of opening a fresh interactive shell. The request is
  // acknowledged once applied, so pressing the same control again re-attaches
  // the retained session after the reader moved the pane to another terminal.
  useEffect(() => {
    if (!terminalSessionId) {
      return;
    }
    setTerminalSelection({ scope: threadScope, id: terminalSessionId });
    onTerminalSessionApplied?.();
  }, [onTerminalSessionApplied, terminalSessionId, threadScope]);
  const selectedTerminalSessionId =
    terminalSelection.scope === threadScope ? terminalSelection.id : null;
  const [banner, setBanner] = useState<{
    scope: string;
    message: string | null;
  }>({ scope: threadScope, message: null });
  const bannerMessage = banner.scope === threadScope ? banner.message : null;
  const reportError = useCallback(
    (message: string) => setBanner({ scope: threadScope, message }),
    [threadScope],
  );
  // A generated message belongs to the workspace and thread that produced it,
  // so a scope switch drops the previous suggestion.
  const [commitMessage, setCommitMessage] = useState<{
    scope: string;
    state: CommitMessageState;
  }>({ scope: threadScope, state: { status: "idle" } });
  const commitState =
    commitMessage.scope === threadScope
      ? commitMessage.state
      : ({ status: "idle" } as CommitMessageState);

  const ptySupported = capabilities?.supports_pty !== false;
  const filesAvailable = Boolean(files);
  const threadSurfaces = Boolean(threadId && workspace);
  const threadsOnly = !threadSurfaces;
  const surfaceEnabled = (surface: WorkbenchSurface): boolean => {
    if (surface === "files") {
      return filesAvailable;
    }
    if (!threadSurfaces) {
      return false;
    }
    return surface !== "terminal" || ptySupported;
  };
  const visibleSurfaces = SURFACES.filter(
    (candidate) => candidate.id !== "terminal" || ptySupported,
  );
  const preferred = normalizeSurface(tab);
  // Without a thread the panel opens on Files whatever the stored surface was;
  // with a thread it honours a still-available stored surface and otherwise
  // falls back to Diff, including a Terminal stored on a host without PTY.
  const activeSurface: WorkbenchSurface = threadsOnly
    ? "files"
    : surfaceEnabled(preferred)
      ? preferred
      : "diff";

  // Report the surface actually shown so the stored preference matches it: a
  // draft forces Files, and a stored surface the current host or selection
  // cannot serve falls back to Diff. The first report settles the preference,
  // so the panel then receives that surface as the requested one.
  useEffect(() => {
    if (open && onTabChange && activeSurface !== preferred) {
      onTabChange(activeSurface);
    }
  }, [activeSurface, onTabChange, open, preferred]);

  const changeView = (next: DiffViewSettings) => {
    setView(next);
    client.store?.setPreferences({ diff: { view: next } });
  };

  const generateCommitMessage = async () => {
    if (!onGenerateCommitMessage || !threadId || !workspace) {
      return;
    }
    setCommitMessage({ scope: threadScope, state: { status: "pending" } });
    try {
      const result = await onGenerateCommitMessage(
        workspace.workspace_id,
        threadId,
      );
      setCommitMessage({
        scope: threadScope,
        state: result
          ? {
              status: "ready",
              message: result.message,
              source: result.source,
            }
          : { status: "empty" },
      });
    } catch (error) {
      setCommitMessage({
        scope: threadScope,
        state: { status: "error", message: commitMessageFailure(error) },
      });
    }
  };

  const openTerminal = (sessionId?: string | null) => {
    if (sessionId) {
      setTerminalSelection({ scope: threadScope, id: sessionId });
    }
    onTabChange?.("terminal");
  };

  // A fresh interactive terminal must not inherit a Quick Action's session.
  const clearTerminalSession = () =>
    setTerminalSelection({ scope: threadScope, id: null });

  // D/T/Q/F switch to an available surface while the panel is open, without a
  // modifier chord and outside an editable field. An absent or disabled
  // surface ignores the key, and only an accepted shortcut prevents default.
  useEffect(() => {
    if (!open || !onTabChange) {
      return;
    }
    let handled: KeyboardEvent | null = null;
    const onKeyDown = (event: KeyboardEvent) => {
      if (handled === event || event.defaultPrevented) {
        return;
      }
      if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) {
        return;
      }
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      const surface = SHORTCUTS[event.key.toLowerCase()];
      if (!surface || !surfaceEnabled(surface)) {
        return;
      }
      handled = event;
      event.preventDefault();
      onTabChange(surface);
    };
    // A key event targeted at `document` bubbles to `window`, while one targeted
    // at `window` never reaches `document`; both listeners feed the same handler
    // and the first accepted event is handled once.
    document.addEventListener("keydown", onKeyDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keydown", onKeyDown);
    };
    // `surfaceEnabled` and `visibleSurfaces` derive from these values each
    // render, so the effect re-subscribes when availability changes.
  }, [open, onTabChange, filesAvailable, threadSurfaces, ptySupported]);

  if (!open) {
    return null;
  }

  return (
    <section
      aria-label="Workbench panel"
      data-width={widthExpanded ? "expanded" : "compact"}
      className="flex h-full min-h-0 flex-col border-l border-border bg-surface/60"
    >
      {bannerMessage ? (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 border-b border-danger/60 bg-danger-surface px-2 py-1 text-xs text-danger"
        >
          <span className="min-w-0 truncate">{bannerMessage}</span>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setBanner({ scope: threadScope, message: null })}
          >
            Dismiss
          </Button>
        </div>
      ) : null}
      <div
        role="toolbar"
        aria-label="Workbench header"
        className="mx-2 mt-2 flex items-center gap-1"
      >
        <div
          role="tablist"
          aria-label="Workbench surfaces"
          className="flex min-w-0 flex-1 items-center gap-0.5 rounded-lg bg-surface-muted p-0.5"
        >
          {visibleSurfaces.map((candidate) => {
            const enabled = surfaceEnabled(candidate.id);
            return (
              <button
                key={candidate.id}
                type="button"
                role="tab"
                aria-selected={activeSurface === candidate.id}
                aria-disabled={enabled ? undefined : "true"}
                className={cn(
                  "flex-1 rounded-md px-2 py-1 text-xs whitespace-nowrap transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                  activeSurface === candidate.id
                    ? "bg-surface-raised font-medium text-foreground shadow-sm"
                    : "text-muted-foreground hover:text-foreground",
                  enabled ? "cursor-pointer" : "cursor-not-allowed opacity-60",
                )}
                onClick={() => {
                  if (enabled) {
                    onTabChange?.(candidate.id);
                  }
                }}
              >
                {candidate.label}
              </button>
            );
          })}
        </div>
        <Button
          size="sm"
          variant="ghost"
          aria-label={widthExpanded ? "Restore panel" : "Expand panel"}
          aria-pressed={widthExpanded}
          className="shrink-0 px-1.5"
          onClick={toggleWidth}
        >
          {widthExpanded ? (
            <Minimize2 aria-hidden="true" className="size-4" />
          ) : (
            <Maximize2 aria-hidden="true" className="size-4" />
          )}
        </Button>
        {onClose ? (
          <Button
            size="sm"
            variant="ghost"
            aria-label="Close panel"
            className="shrink-0 px-1.5"
            onClick={onClose}
          >
            <X aria-hidden="true" className="size-4" />
          </Button>
        ) : null}
      </div>

      {threadsOnly ? (
        <p className="px-3 pt-2 text-xs text-muted-foreground">
          {THREAD_REQUIRED}
        </p>
      ) : null}

      {activeSurface === "diff" && threadId && workspace ? (
        <>
          <div className="mx-2 mt-2 flex flex-col gap-1 rounded-lg border border-border bg-surface px-2 py-1.5">
            {onGenerateCommitMessage ? (
              <div className="flex items-center gap-2">
                <Button
                  size="sm"
                  variant="outline"
                  disabled={commitState.status === "pending"}
                  onClick={() => void generateCommitMessage()}
                >
                  {commitState.status === "pending"
                    ? "Generating commit message…"
                    : "Generate commit message"}
                </Button>
                {commitState.status === "ready" ? (
                  <Badge
                    tone={
                      commitState.source === "local_fallback"
                        ? "warning"
                        : "info"
                    }
                  >
                    {commitState.source}
                  </Badge>
                ) : null}
              </div>
            ) : null}
            {commitState.status === "ready" ? (
              <p className="font-mono text-xs whitespace-pre-wrap text-foreground">
                {commitState.message}
              </p>
            ) : null}
            {commitState.status === "empty" ? (
              <p className="text-xs text-muted-foreground">
                No uncommitted changes to summarize.
              </p>
            ) : null}
            {commitState.status === "error" ? (
              <p role="alert" className="text-xs text-danger">
                {commitState.message}
              </p>
            ) : null}
          </div>
          <DiffViewer
            client={client}
            projectId={projectId ?? ""}
            threadId={threadId}
            workspace={workspace}
            checkpointId={checkpointId}
            view={view}
            onViewChange={changeView}
            onCommand={onCommand}
            checkpoints={checkpoints}
            workspaceExclusive={workspaceExclusive}
            focusPath={focusPath}
            onError={reportError}
          />
        </>
      ) : null}

      {activeSurface === "terminal" && threadId && workspace ? (
        <TerminalPane
          client={client}
          workspace={workspace}
          ptySessionId={selectedTerminalSessionId}
          makeSocket={makeSocket}
          active
          supportsPty={ptySupported}
          onClearSession={clearTerminalSession}
        />
      ) : null}

      {activeSurface === "quick-actions" && threadId && workspace ? (
        <QuickActionsPanel
          client={client}
          projectId={projectId ?? ""}
          threadId={threadId}
          workspace={workspace}
          onCommand={onCommand}
          onOpenTerminal={openTerminal}
          onError={reportError}
        />
      ) : null}

      {activeSurface === "files" ? (
        files ? (
          <FilesPanel files={files} />
        ) : (
          <p className="px-3 pt-2 text-xs text-muted-foreground">
            Files need a project or workspace.
          </p>
        )
      ) : null}
    </section>
  );
}
