import type {
  ActionApproval,
  QuickActionSummary,
  TrustWarning,
  Workspace,
} from "@braid/protocol-ts";
import { useEffect, useState } from "react";
import {
  QuickActionApprovalCard,
  TrustWarningList,
} from "@/components/agentic/approval-card";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import type { ReviewClient } from "./DiffViewer";

export type QuickActionsPanelProps = {
  client: ReviewClient;
  projectId: string;
  workspace: Workspace;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /** Opens the Terminal tab, optionally on a session a run just created. */
  onOpenTerminal?: (sessionId?: string | null) => void;
};

const TRUST_LABEL: Record<
  QuickActionSummary["trust"],
  { label: string; tone: "success" | "warning" | "danger" | "neutral" }
> = {
  trusted: { label: "trusted", tone: "success" },
  untrusted: { label: "untrusted", tone: "warning" },
  hash_changed: { label: "hash changed", tone: "danger" },
  unknown: { label: "unknown", tone: "neutral" },
};

type PanelData = {
  actions: QuickActionSummary[];
  warnings: TrustWarning[];
  approvals: ActionApproval[];
};

/**
 * Workspace-scoped Quick Actions. The answer is read from the workspace-scoped
 * endpoint so trust status and pending approvals belong to this checkout; a
 * cleaned workspace keeps the read-only notice instead of offering runs.
 */
export function QuickActionsPanel({
  client,
  projectId,
  workspace,
  onCommand,
  onOpenTerminal,
}: QuickActionsPanelProps) {
  const [data, setData] = useState<PanelData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const active = workspace.status === "active";

  useEffect(() => {
    if (!active || !client.http.listQuickActions) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    client.http
      .listQuickActions(projectId, workspace.workspace_id)
      .then((response) => {
        if (cancelled) {
          return;
        }
        setData({
          actions: response.actions,
          warnings: response.warnings,
          approvals: response.pending_approvals,
        });
        client.store?.setQuickActions(
          client.hostId ?? "",
          workspace.workspace_id,
          response,
        );
      })
      .catch(() => {
        if (!cancelled) {
          setError("Could not load Quick Actions.");
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [active, client, projectId, workspace.workspace_id]);

  const respond = (approval: ActionApproval, outcome: string) => {
    if (!onCommand) {
      return;
    }
    const result = onCommand({
      method: "action_approval_respond",
      approval_id: approval.approval_id,
      workspace_id: workspace.workspace_id,
      thread_id: approval.thread_id ?? null,
      outcome,
    });
    void Promise.resolve(result)
      .then((value) => {
        const sessionId = (
          value as
            | { data?: { pty_session_id?: string | null } | null }
            | null
            | undefined
        )?.data?.pty_session_id;
        if (outcome !== "denied") {
          if (sessionId) {
            onOpenTerminal?.(sessionId);
          } else {
            onOpenTerminal?.();
          }
        }
      })
      .catch(() => {
        // The host reports failures as events; the panel stays usable.
      });
  };

  const run = (action: QuickActionSummary) => {
    if (!onCommand) {
      return;
    }
    const result = onCommand({
      method: "quick_action_run",
      project_id: projectId,
      workspace_id: workspace.workspace_id,
      action_id: action.action_id,
    });
    void Promise.resolve(result)
      .then((value) => {
        const record = value as
          | {
              data?: {
                outcome?: string;
                pty_session_id?: string | null;
              } | null;
            }
          | null
          | undefined;
        const sessionId = record?.data?.pty_session_id;
        if (sessionId) {
          onOpenTerminal?.(sessionId);
        } else {
          onOpenTerminal?.();
        }
      })
      .catch(() => {
        // Approval requirements arrive as events and render as cards.
      });
  };

  if (!active) {
    return (
      <div className="p-2">
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          This cleaned workspace is read-only, so Quick Actions are disabled.
          Conversation-only restore stays available in the diff tab.
        </p>
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-2">
      {loading ? (
        <p className="text-xs text-muted-foreground">Loading Quick Actions…</p>
      ) : null}
      {error ? <p className="text-xs text-danger">{error}</p> : null}

      {data ? (
        <>
          <TrustWarningList warnings={data.warnings} />
          {data.approvals.length > 0 ? (
            <div className="flex flex-col gap-2">
              {data.approvals.map((approval) => (
                <QuickActionApprovalCard
                  key={approval.approval_id}
                  approval={approval}
                  onRespond={(outcome) => respond(approval, outcome)}
                />
              ))}
            </div>
          ) : null}
          {data.actions.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              This workspace declares no Quick Actions.
            </p>
          ) : (
            <ul className="flex flex-col gap-1">
              {data.actions.map((action) => {
                const trust = TRUST_LABEL[action.trust] ?? TRUST_LABEL.unknown;
                return (
                  <li
                    key={action.action_id}
                    className="flex items-center justify-between gap-2 rounded-md border border-border bg-surface px-2 py-1"
                  >
                    <span className="flex min-w-0 flex-col">
                      <span className="truncate text-xs text-foreground">
                        {action.description || action.title}
                      </span>
                    </span>
                    <span className="flex items-center gap-1">
                      <Badge tone={trust.tone}>{trust.label}</Badge>
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={() => run(action)}
                      >
                        {action.title}
                      </Button>
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
        </>
      ) : null}
    </div>
  );
}
