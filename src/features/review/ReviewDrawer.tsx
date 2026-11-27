import type { MakePtySocket } from "@braid/client-runtime";
import type { Workspace } from "@braid/protocol-ts";
import { useState } from "react";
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
  makeSocket,
  onTabChange,
  onCommand,
}: ReviewDrawerProps) {
  const [view, setView] = useState<DiffViewSettings>(() =>
    readDiffView(client),
  );
  const [terminalSessionId, setTerminalSessionId] = useState<string | null>(
    null,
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
      setTerminalSessionId(sessionId);
    }
    onTabChange?.("terminal");
  };

  return (
    <section
      aria-label="Review drawer"
      className="flex h-full min-h-0 flex-col border-l border-border bg-surface/60"
    >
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
        />
      ) : null}

      {activeTab === "terminal" ? (
        <TerminalPane
          client={client}
          workspace={workspace}
          ptySessionId={terminalSessionId}
          makeSocket={makeSocket}
          active
        />
      ) : null}

      {activeTab === "quick-actions" ? (
        <QuickActionsPanel
          client={client}
          projectId={projectId}
          workspace={workspace}
          onCommand={onCommand}
          onOpenTerminal={openTerminal}
        />
      ) : null}
    </section>
  );
}
