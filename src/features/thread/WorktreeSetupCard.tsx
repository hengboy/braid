import type {
  Activity,
  WorktreeSetupAction,
  WorktreeSetupPayload,
  WorktreeSetupStatus,
} from "@braid/protocol-ts";
import { GitBranch, Terminal } from "lucide-react";
import { useEffect, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";

export type WorktreeSetupCardProps = {
  activity: Activity;
  /** Opens the running setup action's PTY in the review drawer's Terminal tab. */
  onOpenTerminal?: (sessionId: string) => void;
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
  return {
    branch: record.branch,
    base_branch: text(record.base_branch),
    path: record.path,
    setup_actions: actions,
  };
}

/** Status badge of one setup action; an unknown status stays neutral. */
function SetupStatus({ status }: { status: DisplayStatus }) {
  const descriptor = STATUS[status] ?? STATUS.unknown;
  return <Badge tone={descriptor.tone}>{descriptor.label}</Badge>;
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
  const [tail, setTail] = useState("");
  const [error, setError] = useState<string | null>(null);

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
          ? caught.message
          : "The setup output tail could not be read.",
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
          {error}
        </p>
      ) : (
        <p className="text-muted-foreground">Loading setup tail…</p>
      )}
    </div>
  );
}

/**
 * Identity and setup progress of a newly created isolated worktree. The
 * running action owns the terminal controls, so a failed or already finished
 * action never offers them; a retained terminal streams its bounded tail on
 * request, while a purged or exited one explains why its output is gone
 * instead of pretending it still streams.
 */
export function WorktreeSetupCard({
  activity,
  onOpenTerminal,
  onCloseTerminal,
  onWatchTail,
}: WorktreeSetupCardProps) {
  const [expandedAction, setExpandedAction] = useState<string | null>(null);
  const setup = asWorktreeSetupPayload(activity.payload);
  if (!setup) {
    return (
      <div className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
        Worktree setup details are unavailable.
      </div>
    );
  }

  const running = setup.setup_actions.find(
    (action) =>
      action.status === "running" &&
      Boolean(action.pty_session_id) &&
      action.output_available,
  );
  const canOpen = Boolean(running && onOpenTerminal);
  const canClose = Boolean(running && onCloseTerminal);

  return (
    <div className="rounded-md border border-border bg-surface-muted px-2 py-1.5 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <GitBranch
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="font-semibold text-foreground">Worktree setup</span>
      </div>
      <dl className="mt-1 grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 gap-y-0.5 text-muted-foreground">
        <dt>Branch</dt>
        <dd>
          <span className="font-mono break-all text-foreground">
            {setup.branch}
          </span>
        </dd>
        <dt>Base branch</dt>
        <dd>
          <span className="font-mono break-all text-foreground">
            {setup.base_branch ?? "unknown"}
          </span>
        </dd>
        <dt>Path</dt>
        <dd>
          <span className="font-mono break-all text-foreground">
            {setup.path}
          </span>
        </dd>
      </dl>
      {setup.setup_actions.length > 0 ? (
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
                      {expanded ? "Hide tail" : "Show tail"}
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
                    The setup output tail is unavailable because the terminal is
                    no longer running.
                    {action.reason ? ` ${action.reason}` : ""}
                  </p>
                ) : null}
                {action.status === "running" &&
                !action.output_available &&
                !action.pty_session_id ? (
                  <p className="break-words text-muted-foreground">
                    The setup output tail is unavailable because no terminal was
                    retained.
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
      ) : null}
      {canOpen || canClose ? (
        <div className="mt-2 flex flex-wrap items-center gap-1">
          {canOpen ? (
            <Button
              size="sm"
              variant="outline"
              onClick={() => {
                const sessionId = running?.pty_session_id;
                if (sessionId) {
                  onOpenTerminal?.(sessionId);
                }
              }}
            >
              <Terminal aria-hidden="true" className="size-3.5" />
              Open terminal
            </Button>
          ) : null}
          {canClose ? (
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
              Cancel
            </Button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
