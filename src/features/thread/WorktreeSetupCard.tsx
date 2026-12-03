import type {
  Activity,
  WorktreeSetupAction,
  WorktreeSetupPayload,
  WorktreeSetupStatus,
} from "@braid/protocol-ts";
import { GitBranch, Terminal } from "lucide-react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";

export type WorktreeSetupCardProps = {
  activity: Activity;
  /** Opens the running setup action's PTY in the review drawer's Terminal tab. */
  onOpenTerminal?: (sessionId: string) => void;
  /** Asks the host to terminate the running setup action's PTY. */
  onCloseTerminal?: (sessionId: string) => void;
};

const STATUS: Record<WorktreeSetupStatus, { label: string; tone: BadgeTone }> =
  {
    running: { label: "Running", tone: "info" },
    pending_approval: { label: "Pending approval", tone: "warning" },
    succeeded: { label: "Succeeded", tone: "success" },
    failed: { label: "Failed", tone: "danger" },
    unknown: { label: "Unknown", tone: "neutral" },
  };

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
function SetupStatus({ status }: { status: WorktreeSetupStatus }) {
  const descriptor = STATUS[status] ?? STATUS.unknown;
  return <Badge tone={descriptor.tone}>{descriptor.label}</Badge>;
}

/**
 * Identity and setup progress of a newly created isolated worktree. The
 * running action owns the terminal controls, so a failed or already finished
 * action never offers them; a running action whose retained output was purged
 * explains why its tail is gone instead of pretending it still streams.
 */
export function WorktreeSetupCard({
  activity,
  onOpenTerminal,
  onCloseTerminal,
}: WorktreeSetupCardProps) {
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
            return (
              <li
                key={action.action_id}
                className="flex flex-col gap-0.5 rounded-md border border-border/60 bg-surface px-1.5 py-1"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-mono text-foreground">
                    {action.action_id}
                  </span>
                  <SetupStatus status={action.status} />
                </div>
                {commands ? (
                  <pre className="max-h-24 overflow-auto font-mono text-[0.7rem] break-all whitespace-pre-wrap text-muted-foreground">
                    {commands}
                  </pre>
                ) : null}
                {action.status === "failed" && action.reason ? (
                  <p className="break-words text-danger">{action.reason}</p>
                ) : null}
                {action.status === "running" && !action.output_available ? (
                  <p className="break-words text-muted-foreground">
                    The setup output tail is unavailable because the terminal
                    was purged.
                    {action.reason ? ` ${action.reason}` : ""}
                  </p>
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
