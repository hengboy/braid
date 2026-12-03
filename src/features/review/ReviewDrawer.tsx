import type { MakePtySocket } from "@braid/client-runtime";
import type {
  CheckpointRecord,
  CommitMessageResponse,
  HostCapabilities,
  Workspace,
} from "@braid/protocol-ts";
import { X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import {
  DiffViewer,
  type DiffViewSettings,
  type ReviewClient,
} from "./DiffViewer";
import { QuickActionsPanel } from "./QuickActionsPanel";
import { TerminalPane } from "./TerminalPane";

export type ReviewTab = "diff" | "terminal" | "quick-actions";

export type ReviewDrawerProps = {
  open: boolean;
  client: ReviewClient;
  projectId: string;
  threadId: string;
  workspace: Workspace;
  tab: ReviewTab | string;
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
  onTabChange?: (tab: ReviewTab) => void;
  /** Closes the whole drawer; when omitted no close control is rendered. */
  onClose?: () => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /** Capabilities of the active host; `supports_pty = false` hides Terminal. */
  capabilities?: HostCapabilities;
  /**
   * Generates a commit message from the working-tree diff. Resolving `null`
   * means the diff is empty, which the drawer reports instead of an error.
   */
  onGenerateCommitMessage?: (
    workspaceId: string,
    threadId: string,
  ) => Promise<CommitMessageResponse | null>;
};

const TABS: { id: ReviewTab; label: string }[] = [
  { id: "diff", label: "Diff" },
  { id: "terminal", label: "Terminal" },
  { id: "quick-actions", label: "Quick actions" },
];

function normalizeTab(tab: string): ReviewTab {
  return TABS.some((candidate) => candidate.id === tab)
    ? (tab as ReviewTab)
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
 * Collapsible review pane of the workbench. The three tabs share one client and
 * one workspace, so a Quick Action that starts a terminal can hand its session
 * to the Terminal tab without leaving the drawer.
 */
export function ReviewDrawer({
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
  onCommand,
  capabilities,
  onGenerateCommitMessage,
}: ReviewDrawerProps) {
  const [view, setView] = useState<DiffViewSettings>(() =>
    readDiffView(client),
  );
  // A session belongs to one workspace and thread, so a switch must not carry
  // the previous target id into the new pane.
  const sessionScope = `${threadId}|${workspace.workspace_id}`;
  const [terminalSelection, setTerminalSelection] = useState<{
    scope: string;
    id: string | null;
  }>({ scope: sessionScope, id: terminalSessionId });
  // A timeline row names a retained setup PTY, so the drawer attaches that
  // session instead of opening a fresh interactive shell. The request is
  // acknowledged once applied, so pressing the same control again re-attaches
  // the retained session after the reader moved the pane to another terminal.
  useEffect(() => {
    if (!terminalSessionId) {
      return;
    }
    setTerminalSelection({ scope: sessionScope, id: terminalSessionId });
    onTerminalSessionApplied?.();
  }, [onTerminalSessionApplied, sessionScope, terminalSessionId]);
  const selectedTerminalSessionId =
    terminalSelection.scope === sessionScope ? terminalSelection.id : null;
  const [banner, setBanner] = useState<{
    scope: string;
    message: string | null;
  }>({ scope: sessionScope, message: null });
  const bannerMessage = banner.scope === sessionScope ? banner.message : null;
  const reportError = useCallback(
    (message: string) => setBanner({ scope: sessionScope, message }),
    [sessionScope],
  );
  // A generated message belongs to the workspace and thread that produced it,
  // so a scope switch drops the previous suggestion.
  const [commitMessage, setCommitMessage] = useState<{
    scope: string;
    state: CommitMessageState;
  }>({ scope: sessionScope, state: { status: "idle" } });
  const commitState =
    commitMessage.scope === sessionScope
      ? commitMessage.state
      : ({ status: "idle" } as CommitMessageState);
  // The Terminal tab only exists on hosts that expose PTY sessions; everywhere
  // else the drawer falls back to the Diff tab instead of an unusable pane.
  const tabs =
    capabilities?.supports_pty === false
      ? TABS.filter((candidate) => candidate.id !== "terminal")
      : TABS;
  const requestedTab = normalizeTab(tab);
  const activeTab = tabs.some((candidate) => candidate.id === requestedTab)
    ? requestedTab
    : "diff";

  if (!open) {
    return null;
  }

  const changeView = (next: DiffViewSettings) => {
    setView(next);
    client.store?.setPreferences({ diff: { view: next } });
  };

  const generateCommitMessage = async () => {
    if (!onGenerateCommitMessage) {
      return;
    }
    setCommitMessage({ scope: sessionScope, state: { status: "pending" } });
    try {
      const result = await onGenerateCommitMessage(
        workspace.workspace_id,
        threadId,
      );
      setCommitMessage({
        scope: sessionScope,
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
        scope: sessionScope,
        state: { status: "error", message: commitMessageFailure(error) },
      });
    }
  };

  const openTerminal = (sessionId?: string | null) => {
    if (sessionId) {
      setTerminalSelection({ scope: sessionScope, id: sessionId });
    }
    onTabChange?.("terminal");
  };

  // A fresh interactive terminal must not inherit a Quick Action's session.
  const clearTerminalSession = () =>
    setTerminalSelection({ scope: sessionScope, id: null });

  return (
    <section
      aria-label="Review drawer"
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
            onClick={() => setBanner({ scope: sessionScope, message: null })}
          >
            Dismiss
          </Button>
        </div>
      ) : null}
      <div className="mx-2 mt-2 flex items-center gap-1">
        <div
          role="tablist"
          aria-label="Review tabs"
          className="flex min-w-0 flex-1 items-center gap-0.5 rounded-lg bg-surface-muted p-0.5"
        >
          {tabs.map((candidate) => (
            <button
              key={candidate.id}
              type="button"
              role="tab"
              aria-selected={activeTab === candidate.id}
              className={cn(
                "flex-1 rounded-md px-2 py-1 text-xs whitespace-nowrap transition-colors",
                "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                activeTab === candidate.id
                  ? "bg-surface-raised font-medium text-foreground shadow-sm"
                  : "text-muted-foreground hover:text-foreground",
              )}
              onClick={() => onTabChange?.(candidate.id)}
            >
              {candidate.label}
            </button>
          ))}
        </div>
        {onClose ? (
          <Button
            size="sm"
            variant="ghost"
            aria-label="Close review"
            className="shrink-0 px-1.5"
            onClick={onClose}
          >
            <X aria-hidden="true" className="size-4" />
          </Button>
        ) : null}
      </div>

      {activeTab === "diff" ? (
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
                    commitState.source === "local_fallback" ? "warning" : "info"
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
      ) : null}

      {activeTab === "diff" ? (
        <DiffViewer
          client={client}
          projectId={projectId}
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
      ) : null}

      {activeTab === "terminal" ? (
        <TerminalPane
          client={client}
          workspace={workspace}
          ptySessionId={selectedTerminalSessionId}
          makeSocket={makeSocket}
          active
          supportsPty={capabilities?.supports_pty !== false}
          onClearSession={clearTerminalSession}
        />
      ) : null}

      {activeTab === "quick-actions" ? (
        <QuickActionsPanel
          client={client}
          projectId={projectId}
          threadId={threadId}
          workspace={workspace}
          onCommand={onCommand}
          onOpenTerminal={openTerminal}
          onError={reportError}
        />
      ) : null}
    </section>
  );
}
