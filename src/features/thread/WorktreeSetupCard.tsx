import type {
  Activity,
  WorktreeSetupAction,
  WorktreeSetupPayload,
  WorktreeSetupStatus,
} from "@braid/protocol-ts";
import { GitBranch } from "lucide-react";
import { useEffect, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";

export type WorktreeSetupCardProps = {
  activity: Activity;
  /** Project and workspace identifiers used by setup gate skip/retry commands. */
  projectId?: string | null;
  workspaceId?: string | null;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /** Asks the host to terminate the running setup action's PTY. */
  onCloseTerminal?: (sessionId: string) => void;
  /**
   * Streams one retained setup PTY's replay and live output. The opener returns
   * its cleanup, so a collapsed row or an unmounted card closes the socket.
   */
  onWatchTail?: (
    sessionId: string,
    onChunk: (text: string) => void,
  ) => () => void;
};

type DisplayStatus = WorktreeSetupStatus | "unavailable";

type SetupTailError =
  | { kind: "source"; source: string }
  | { kind: "raw"; text: string };

const STATUS: Record<DisplayStatus, { label: string; tone: BadgeTone }> = {
  running: { label: "In progress", tone: "info" },
  pending_approval: { label: "Pending approval", tone: "warning" },
  succeeded: { label: "Succeeded", tone: "success" },
  failed: { label: "Failed", tone: "danger" },
  unavailable: { label: "Unavailable", tone: "neutral" },
  unknown: { label: "Unknown", tone: "neutral" },
};

/**
 * A retained PTY that no longer reports output cannot prove the action is still
 * running, so the card reports it as unavailable instead of a stale running or
 * succeeded state. A failed action keeps its failure and reason.
 */
function displayStatus(action: WorktreeSetupAction): DisplayStatus {
  if (
    action.pty_session_id &&
    !action.output_available &&
    (action.status === "running" || action.status === "succeeded")
  ) {
    return "unavailable";
  }
  return action.status;
}

/**
 * Reads a worktree setup payload without trusting its shape. The host persists
 * it as an opaque JSON value, so missing fields stay absent instead of failing
 * the whole card.
 */
function asWorktreeSetupPayload(payload: unknown): WorktreeSetupPayload | null {
  if (typeof payload !== "object" || payload === null) {
    return null;
  }
  const record = payload as Record<string, unknown>;
  if (typeof record.branch !== "string" || typeof record.path !== "string") {
    return null;
  }
  const text = (value: unknown): string | null =>
    typeof value === "string" && value.trim() ? value : null;
  const actions = Array.isArray(record.setup_actions)
    ? record.setup_actions.filter(
        (entry): entry is WorktreeSetupAction =>
          typeof entry === "object" && entry !== null,
      )
    : [];
  const strings = (value: unknown): string[] =>
    Array.isArray(value)
      ? value.filter((entry): entry is string => typeof entry === "string")
      : [];
  const skipped = Array.isArray(record.bootstrap_skipped)
    ? record.bootstrap_skipped
        .map((entry) => {
          if (typeof entry !== "object" || entry === null) {
            return null;
          }
          const row = entry as Record<string, unknown>;
          const path = text(row.path);
          const reason = text(row.reason);
          return path ? { path, reason } : null;
        })
        .filter(
          (entry): entry is { path: string; reason: string } => entry !== null,
        )
    : [];
  return {
    branch: record.branch,
    base_branch: text(record.base_branch),
    path: record.path,
    setup_actions: actions,
    bootstrap_copied: strings(record.bootstrap_copied),
    bootstrap_linked: strings(record.bootstrap_linked),
    bootstrap_skipped: skipped,
    setup_startup: record.setup_startup === "immediate" ? "immediate" : "wait",
  };
}

/** Status badge of one setup action; an unknown status stays neutral. */
function SetupStatus({ status }: { status: DisplayStatus }) {
  const t = useT();
  const descriptor = STATUS[status] ?? STATUS.unknown;
  return <Badge tone={descriptor.tone}>{t(descriptor.label)}</Badge>;
}

/** Bounded tail of one retained setup PTY, streamed while expanded. */
function SetupTail({
  sessionId,
  onWatchTail,
}: {
  sessionId: string;
  onWatchTail: (
    sessionId: string,
    onChunk: (text: string) => void,
  ) => () => void;
}) {
  const t = useT();
  const [tail, setTail] = useState("");
  const [error, setError] = useState<SetupTailError | null>(null);

  useEffect(() => {
    let active = true;
    let stop: (() => void) | undefined;
    try {
      stop = onWatchTail(sessionId, (chunk) => {
        if (active) {
          setTail((current) => current + chunk);
        }
      });
    } catch (caught) {
      setError(
        caught instanceof Error && caught.message
          ? { kind: "raw", text: caught.message }
          : {
              kind: "source",
              source: "The setup output tail could not be read.",
            },
      );
    }
    return () => {
      active = false;
      stop?.();
    };
  }, [onWatchTail, sessionId]);

  return (
    <div className="flex flex-col gap-1">
      {tail ? (
        <pre className="max-h-40 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-[0.7rem] break-all whitespace-pre-wrap text-foreground">
          {tail}
        </pre>
      ) : error ? (
        <p role="alert" className="break-words text-danger">
          {error.kind === "raw" ? error.text : t(error.source)}
        </p>
      ) : (
        <p className="text-muted-foreground">{t("Loading setup tail…")}</p>
      )}
    </div>
  );
}

/**
 * Setup progress of a newly created isolated worktree. The checkout's branch,
 * base and path stay out of the timeline because the session context panel
 * already names them, so a setup with no actions renders nothing. The running
 * action owns the terminal controls, so a failed or already finished action
 * never offers them; a retained terminal streams its bounded tail on request,
 * while a purged or exited one explains why its output is gone instead of
 * pretending it still streams.
 */
export function WorktreeSetupCard({
  activity,
  projectId,
  workspaceId,
  onCommand,
  onCloseTerminal,
  onWatchTail,
}: WorktreeSetupCardProps) {
  const t = useT();
  const [expandedAction, setExpandedAction] = useState<string | null>(null);
  const setup = asWorktreeSetupPayload(activity.payload);
  if (!setup) {
    return (
      <div className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
        {t("Worktree setup details are unavailable.")}
      </div>
    );
  }

  const running = setup.setup_actions.find(
    (action) =>
      action.status === "running" &&
      Boolean(action.pty_session_id) &&
      action.output_available,
  );
  const canClose = Boolean(running && onCloseTerminal);

  const hasBootstrap =
    (setup.bootstrap_copied?.length ?? 0) > 0 ||
    (setup.bootstrap_linked?.length ?? 0) > 0 ||
    (setup.bootstrap_skipped?.length ?? 0) > 0;
  if (setup.setup_actions.length === 0 && !hasBootstrap) {
    return null;
  }
  const canGate = Boolean(projectId && workspaceId && onCommand);
  const needsGateAction =
    setup.setup_startup === "wait" &&
    setup.setup_actions.some(
      (action) =>
        action.status === "pending_approval" || action.status === "failed",
    );

  return (
    <div className="rounded-md border border-border bg-surface-muted px-2 py-1.5 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <GitBranch
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="font-semibold text-foreground">
          {t("Worktree setup")}
        </span>
      </div>
      {hasBootstrap ? (
        <div className="mt-2 flex flex-col gap-0.5 text-[0.7rem] text-muted-foreground">
          {setup.bootstrap_copied?.length ? (
            <span>
              {t("Copied: {paths}", {
                paths: setup.bootstrap_copied.join(", "),
              })}
            </span>
          ) : null}
          {setup.bootstrap_linked?.length ? (
            <span>
              {t("Shared: {paths}", {
                paths: setup.bootstrap_linked.join(", "),
              })}
            </span>
          ) : null}
          {(setup.bootstrap_skipped ?? []).map((entry) => (
            <span key={entry.path} className="text-warning">
              {t("Skipped {path}: {reason}", {
                path: entry.path,
                reason: entry.reason,
              })}
            </span>
          ))}
        </div>
      ) : null}
      <ol className="mt-2 flex flex-col gap-1">
        {setup.setup_actions.map((action) => {
          const commands = action.commands
            .map((command) => command.command)
            .filter(Boolean)
            .join("\n");
          const status = displayStatus(action);
          const retainedTail = Boolean(
            action.pty_session_id && action.output_available,
          );
          const expanded = expandedAction === action.action_id;
          return (
            <li
              key={action.action_id}
              className="flex flex-col gap-0.5 rounded-md border border-border/60 bg-surface px-1.5 py-1"
            >
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-mono text-foreground">
                  {action.action_id}
                </span>
                <SetupStatus status={status} />
                {retainedTail && onWatchTail ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-5 px-1 text-[0.7rem]"
                    aria-expanded={expanded}
                    onClick={() =>
                      setExpandedAction(expanded ? null : action.action_id)
                    }
                  >
                    {t(expanded ? "Hide tail" : "Show tail")}
                  </Button>
                ) : null}
              </div>
              {commands ? (
                <pre className="max-h-24 overflow-auto font-mono text-[0.7rem] break-all whitespace-pre-wrap text-muted-foreground">
                  {commands}
                </pre>
              ) : null}
              {action.status === "failed" && action.reason ? (
                <p className="break-words text-danger">{action.reason}</p>
              ) : null}
              {status === "unavailable" ? (
                <p className="break-words text-muted-foreground">
                  {t(
                    "The setup output tail is unavailable because the terminal is no longer running.",
                  )}
                  {action.reason ? ` ${action.reason}` : ""}
                </p>
              ) : null}
              {action.status === "running" &&
              !action.output_available &&
              !action.pty_session_id ? (
                <p className="break-words text-muted-foreground">
                  {t(
                    "The setup output tail is unavailable because no terminal was retained.",
                  )}
                </p>
              ) : null}
              {expanded &&
              retainedTail &&
              action.pty_session_id &&
              onWatchTail ? (
                <SetupTail
                  sessionId={action.pty_session_id}
                  onWatchTail={onWatchTail}
                />
              ) : null}
            </li>
          );
        })}
      </ol>
      {canGate && needsGateAction ? (
        <div className="mt-2 flex flex-wrap items-center gap-1">
          <Button
            size="sm"
            variant="ghost"
            data-testid="worktree-setup-skip"
            onClick={() => {
              void onCommand?.({
                method: "workspace_setup_skip",
                project_id: projectId,
                workspace_id: workspaceId,
              });
            }}
          >
            {t("Skip setup and run")}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            data-testid="worktree-setup-retry"
            onClick={() => {
              void onCommand?.({
                method: "workspace_setup_retry",
                project_id: projectId,
                workspace_id: workspaceId,
              });
            }}
          >
            {t("Retry setup")}
          </Button>
        </div>
      ) : null}
      {canClose ? (
        <div className="mt-2 flex flex-wrap items-center gap-1">
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              const sessionId = running?.pty_session_id;
              if (sessionId) {
                onCloseTerminal?.(sessionId);
              }
            }}
          >
            {t("Cancel")}
          </Button>
        </div>
      ) : null}
    </div>
  );
}
