import type {
  ActionApproval,
  QuickActionRunResult,
  QuickActionSummary,
  TrustWarning,
  Workspace,
} from "@braid/protocol-ts";
import { useEffect, useState, useSyncExternalStore } from "react";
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
  /** Thread a run belongs to; the host links an approval to its thread. */
  threadId: string;
  workspace: Workspace;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /** Opens the Terminal tab, optionally on a session a run just created. */
  onOpenTerminal?: (sessionId?: string | null) => void;
  /** Announces a failed command to the drawer's dismissible alert banner. */
  onError?: (message: string) => void;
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

const noopSubscribe = () => () => {};

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function messageOf(error: unknown): string {
  if (error instanceof Error && error.message) {
    return error.message;
  }
  const message = asRecord(error)?.message;
  return typeof message === "string" && message.length > 0
    ? message
    : String(error);
}

/** Reads the structured failure a command result carries, if any. */
function failureOf(value: unknown): string | null {
  const record = asRecord(value);
  if (!record) {
    return null;
  }
  const nested = asRecord(record.error);
  const code = typeof nested?.code === "string" ? nested.code : null;
  const message = typeof nested?.message === "string" ? nested.message : null;
  const rejected = record.ok === false || record.status === "failed";
  if (!code && !message && !rejected) {
    return null;
  }
  return message ?? code ?? "The host rejected the command.";
}

/**
 * Workspace-scoped Quick Actions. Trust badges and pending approvals follow the
 * shared store, so a resolved approval or a trust change appears without a
 * reload. Running or approving an action opens the Terminal tab only when the
 * host returned the session it started; approval prompts, denials and failures
 * stay here, and a failed command is announced through the drawer banner.
 */
export function QuickActionsPanel({
  client,
  projectId,
  threadId,
  workspace,
  onCommand,
  onOpenTerminal,
  onError,
}: QuickActionsPanelProps) {
  const [data, setData] = useState<PanelData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  // Approvals returned by an action run live here until a store event carries
  // them; local statuses hide a card the operator already answered.
  const [extraApprovals, setExtraApprovals] = useState<ActionApproval[]>([]);
  const [localStatuses, setLocalStatuses] = useState<Record<string, string>>(
    {},
  );
  /** Action whose run request has not settled yet; it cannot be run twice. */
  const [runningActionId, setRunningActionId] = useState<string | null>(null);
  const active = workspace.status === "active";

  const hostId = client.hostId ?? "";
  const store = client.store;
  const liveApprovals = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () =>
      store?.getState().hosts[hostId]?.actionApprovalsByWorkspace[
        workspace.workspace_id
      ],
    () => undefined,
  );
  const quickActionsVersion = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () =>
      store
        ? (store.getState().hosts[hostId]?.quickActionsVersionByWorkspace[
            workspace.workspace_id
          ] ?? 0)
        : 0,
    () => 0,
  );

  // A new workspace must not show the previous target's actions, approvals or
  // failure while its own request is still settling.
  useEffect(() => {
    setData(null);
    setError(null);
    setLoading(true);
    setRunningActionId(null);
    setExtraApprovals([]);
    setLocalStatuses({});
  }, [workspace.workspace_id]);

  useEffect(() => {
    if (!active || !client.http.listQuickActions) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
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
        setError(null);
        client.store?.setQuickActions(
          client.hostId ?? "",
          workspace.workspace_id,
          response,
        );
      })
      .catch((cause: unknown) => {
        if (!cancelled) {
          setError(messageOf(cause));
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
  }, [active, client, projectId, quickActionsVersion, workspace.workspace_id]);

  const mergedApprovals: ActionApproval[] = [
    ...(liveApprovals ?? data?.approvals ?? []),
  ];
  for (const approval of extraApprovals) {
    if (
      !mergedApprovals.some((item) => item.approval_id === approval.approval_id)
    ) {
      mergedApprovals.push(approval);
    }
  }
  const pendingApprovals = mergedApprovals.filter(
    (approval) =>
      (localStatuses[approval.approval_id] ?? approval.status) === "pending",
  );

  const dispatch = async (command: Record<string, unknown>) => {
    if (!onCommand) {
      return null;
    }
    try {
      return await onCommand(command);
    } catch (cause: unknown) {
      onError?.(messageOf(cause));
      return null;
    }
  };

  const rememberApproval = (approval: ActionApproval) => {
    setLocalStatuses((current) => ({
      ...current,
      [approval.approval_id]: approval.status,
    }));
    if (approval.status !== "pending") {
      setExtraApprovals((current) =>
        current.filter((item) => item.approval_id !== approval.approval_id),
      );
      return;
    }
    setExtraApprovals((current) =>
      current.some((item) => item.approval_id === approval.approval_id)
        ? current
        : [approval, ...current],
    );
  };

  const respond = (approval: ActionApproval, outcome: string) => {
    void dispatch({
      method: "action_approval_respond",
      approval_id: approval.approval_id,
      outcome,
    }).then((value) => {
      const failure = failureOf(value);
      if (failure) {
        onError?.(failure);
        return;
      }
      const result = asRecord(value);
      const answered = result?.approval;
      if (asRecord(answered)) {
        rememberApproval(answered as ActionApproval);
      }
      if (outcome === "denied") {
        return;
      }
      const sessionId = result?.pty_session_id;
      if (typeof sessionId === "string" && sessionId.length > 0) {
        onOpenTerminal?.(sessionId);
      }
    });
  };

  const run = async (action: QuickActionSummary) => {
    if (runningActionId !== null) {
      return;
    }
    setRunningActionId(action.action_id);
    try {
      const value = await dispatch({
        method: "quick_action_run",
        project_id: projectId,
        workspace_id: workspace.workspace_id,
        thread_id: threadId,
        action_id: action.action_id,
      });
      const failure = failureOf(value);
      if (failure) {
        onError?.(failure);
        return;
      }
      const record = asRecord(value) as QuickActionRunResult | null;
      if (record?.outcome === "approval_required") {
        rememberApproval(record.approval);
        return;
      }
      if (record?.outcome === "started" && record.pty_session_id) {
        onOpenTerminal?.(record.pty_session_id);
      }
    } finally {
      setRunningActionId(null);
    }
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
          {pendingApprovals.length > 0 ? (
            <div className="flex flex-col gap-2">
              {pendingApprovals.map((approval) => (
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
                    className="flex items-center justify-between gap-2 rounded-lg border border-border bg-surface px-2.5 py-1.5 transition-colors hover:border-border-strong"
                  >
                    <span className="flex min-w-0 flex-col">
                      <span className="truncate text-xs text-foreground">
                        {action.title}
                      </span>
                      {action.description ? (
                        <span
                          className="truncate font-mono text-xs text-muted-foreground"
                          title={action.description}
                        >
                          $ {action.description}
                        </span>
                      ) : null}
                    </span>
                    <span className="flex items-center gap-1">
                      <Badge tone={trust.tone}>{trust.label}</Badge>
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={runningActionId === action.action_id}
                        onClick={() => void run(action)}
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
