import type { MakePtySocket } from "@braid/client-runtime";
import type { CheckpointRecord, Workspace } from "@braid/protocol-ts";
import { useCallback, useState } from "react";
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
  makeSocket?: MakePtySocket;
  onTabChange?: (tab: ReviewTab) => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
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
  makeSocket,
  onTabChange,
  onCommand,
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
  }>({ scope: sessionScope, id: null });
  const terminalSessionId =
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
  const activeTab = normalizeTab(tab);

  if (!open) {
    return null;
  }

  const changeView = (next: DiffViewSettings) => {
    setView(next);
    client.store?.setPreferences({ diff: { view: next } });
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
      <div
        role="tablist"
        aria-label="Review tabs"
        className="flex items-center gap-1 border-b border-border px-2 py-1"
      >
        {TABS.map((candidate) => (
          <button
            key={candidate.id}
            type="button"
            role="tab"
            aria-selected={activeTab === candidate.id}
            className={cn(
              "rounded-md px-2 py-1 text-xs",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
              activeTab === candidate.id
                ? "bg-accent/10 font-medium text-foreground"
                : "text-muted-foreground hover:bg-surface-muted",
            )}
            onClick={() => onTabChange?.(candidate.id)}
          >
            {candidate.label}
          </button>
        ))}
      </div>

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
          onError={reportError}
        />
      ) : null}

      {activeTab === "terminal" ? (
        <TerminalPane
          client={client}
          workspace={workspace}
          ptySessionId={terminalSessionId}
          makeSocket={makeSocket}
          active
          onClearSession={clearTerminalSession}
        />
      ) : null}

      {activeTab === "quick-actions" ? (
        <QuickActionsPanel
          client={client}
          projectId={projectId}
          workspace={workspace}
          onCommand={onCommand}
          onOpenTerminal={openTerminal}
          onError={reportError}
        />
      ) : null}
    </section>
  );
}
