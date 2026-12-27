import type {
  AgentTeamRunSummary,
  Approval,
  ApprovalDecision,
  ApprovalOutcome,
} from "@braid/protocol-ts";
import { ChevronRight } from "lucide-react";
import { useEffect, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { ApprovalCard } from "@/components/agentic/approval-card";
import { StatusIcon } from "@/components/agentic/status-icon";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  agentTeamIsolationLabel,
  agentTeamRunActive,
  agentTeamRunHasActiveWorktree,
  agentTeamRunTerminal,
  agentTeamStatusMeta,
  agentTeamWorktreeMergeLabel,
  shortAgentTeamModel,
} from "./agent-team-runs";
import { useApprovalResponder } from "./use-approval-responder";

export type AgentTeamWorktreeActionsProps = {
  run: AgentTeamRunSummary;
  onCommand: (command: Record<string, unknown>) => unknown;
  onOpenDiff?: () => void;
  compact?: boolean;
};

/** Shared isolated-worktree actions for the timeline row and detail panel. */
export function AgentTeamWorktreeActions({
  run,
  onCommand,
  onOpenDiff,
  compact = false,
}: AgentTeamWorktreeActionsProps) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!agentTeamRunHasActiveWorktree(run)) {
    return null;
  }
  const runCommand = async (method: string) => {
    if (busy) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const result = await onCommand({
        method,
        thread_id: run.parent_thread_id,
        run_id: run.run_id,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setError(failure);
      }
    } catch (cause) {
      setError(describeError(cause, t("The command could not be sent.")));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="flex flex-col gap-1">
      <div
        className={cn(
          "flex flex-wrap items-center gap-1.5",
          compact ? "pt-0.5" : "",
        )}
      >
        {onOpenDiff ? (
          <Button
            size="sm"
            variant="outline"
            disabled={busy}
            onClick={onOpenDiff}
          >
            {t("View diff")}
          </Button>
        ) : null}
        <Button
          size="sm"
          variant="secondary"
          disabled={busy}
          onClick={() => void runCommand("agent_team_worktree_merge")}
        >
          {t("Merge to workspace")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy}
          onClick={() => void runCommand("agent_team_worktree_discard")}
        >
          {t("Discard")}
        </Button>
        {run.worktree_branch ? (
          <span className="min-w-0 truncate font-mono text-[10px] text-muted-foreground">
            {run.worktree_branch}
          </span>
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export type AgentTeamApprovalBarsProps = {
  approvals: Approval[];
  onCommand: (command: Record<string, unknown>) => unknown;
};

/** Pending and resolved approvals raised by one Agent Team child run. */
export function AgentTeamApprovalBars({
  approvals,
  onCommand,
}: AgentTeamApprovalBarsProps) {
  const { errors, respond } = useApprovalResponder(onCommand, {
    fallback: "The decision could not be sent.",
    includePayload: true,
  });
  if (approvals.length === 0) {
    return null;
  }
  return (
    <div className="flex flex-col gap-1.5">
      {approvals.map((approval) =>
        approval.status === "pending" ? (
          <ApprovalCard
            key={approval.approval_id}
            approval={approval}
            error={errors[approval.approval_id] ?? null}
            onRespond={(outcome: ApprovalOutcome) =>
              respond(approval, {
                outcome,
                modified_input: null,
                answer: null,
              })
            }
          />
        ) : (
          <p
            key={approval.approval_id}
            className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground"
          >
            {approval.approval_id} · {approval.status}
          </p>
        ),
      )}
    </div>
  );
}

export type AgentTeamRunRowProps = {
  run: AgentTeamRunSummary;
  approvals?: Approval[];
  onOpenTrace?: (runId: string, title?: string) => void;
  onOpenDiff?: (runId: string, title?: string) => void;
  onCommand: (command: Record<string, unknown>) => unknown;
};

/** Compact delegation row on the main timeline's 30px working axis. */
export function AgentTeamRunRow({
  run,
  approvals = [],
  onOpenTrace,
  onOpenDiff,
  onCommand,
}: AgentTeamRunRowProps) {
  const t = useT();
  const runApprovals = approvals.filter(
    (approval) => approval.agent_team_run_id === run.run_id,
  );
  const pendingApprovals = runApprovals.filter(
    (approval) => approval.status === "pending",
  );
  const [expanded, setExpanded] = useState(
    pendingApprovals.length > 0 || run.status === "waiting_approval",
  );
  const [handoffBusy, setHandoffBusy] = useState(false);
  const [handoffError, setHandoffError] = useState<string | null>(null);
  useEffect(() => {
    if (pendingApprovals.length > 0) {
      setExpanded(true);
    }
  }, [pendingApprovals.length]);

  const status = agentTeamStatusMeta(run.status);
  const active = agentTeamRunActive(run);
  const terminal = agentTeamRunTerminal(run);
  const title = run.title.trim() || run.role_id || run.run_id;
  const modelLabel = [
    shortAgentTeamModel(run.model),
    run.reasoning_effort?.trim(),
  ]
    .filter(Boolean)
    .join(" · ");
  const sendSummary = async () => {
    if (handoffBusy) {
      return;
    }
    setHandoffBusy(true);
    setHandoffError(null);
    try {
      const result = await onCommand({
        method: "agent_team_run_handoff",
        thread_id: run.parent_thread_id,
        run_id: run.run_id,
        note: null,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setHandoffError(failure);
      }
    } catch (cause) {
      setHandoffError(
        describeError(cause, t("The handoff could not be sent.")),
      );
    } finally {
      setHandoffBusy(false);
    }
  };
  const packet = run.task_packet;
  const hasScopes =
    packet.read_scope.length > 0 ||
    packet.write_scope.length > 0 ||
    packet.anchor_refs.length > 0 ||
    packet.verify_commands.length > 0;

  return (
    <div
      data-agent-team-run={run.run_id}
      data-testid={`agent-team-run-${run.run_id}`}
      className="group/timeline-row min-w-0 px-0.5 py-0.5"
    >
      <div className="flex min-h-6 w-full items-center gap-1.5">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-h-6 min-w-0 flex-1 items-center gap-1.5 rounded-md text-left text-sm leading-relaxed select-none focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-focus/70"
        >
          <span className="flex w-6 shrink-0 items-center justify-center">
            <StatusIcon
              kind={status.kind}
              label={t(status.label)}
              data-running-marker={active ? "" : undefined}
            />
          </span>
          <AgentLogo
            providerId={run.provider}
            className="size-4 shrink-0 text-muted-foreground"
          />
          <span className="shrink-0 text-xs font-medium text-muted-foreground">
            {run.role_id || t("Agent")}
          </span>
          {run.depth > 0 ? (
            <Badge
              tone="warning"
              data-agent-team-child-delegation={run.depth}
              title={
                run.parent_run_id
                  ? t("Parent run: {id}", { id: run.parent_run_id })
                  : undefined
              }
              className="shrink-0 px-1.5 py-0 text-[10px]"
            >
              {`${t("Child delegation")} · L${run.depth}`}
            </Badge>
          ) : null}
          {run.summarized_to_lead && run.auto_feedback ? (
            <Badge
              tone="success"
              data-agent-team-auto-feedback="true"
              className="shrink-0 px-1.5 py-0 text-[10px]"
            >
              {t("Auto-returned to lead")}
            </Badge>
          ) : null}
          <span className="min-w-0 flex-1 truncate text-[13px] text-foreground/90">
            {title}
          </span>
          {modelLabel ? (
            <span
              title={run.model}
              className="hidden shrink-0 font-mono text-[10px] text-muted-foreground sm:inline"
            >
              {modelLabel}
            </span>
          ) : null}
          {run.isolation_mode === "isolated_worktree" ? (
            <Badge tone="info" className="shrink-0 px-1.5 py-0 text-[10px]">
              {t(agentTeamIsolationLabel(run))}
            </Badge>
          ) : null}
          {run.worktree_merge_state !== "none" &&
          run.worktree_merge_state !== "unknown" ? (
            <span className="shrink-0 text-[10px] text-muted-foreground">
              {t(agentTeamWorktreeMergeLabel(run.worktree_merge_state))}
            </span>
          ) : null}
        </button>
        <div className="flex shrink-0 items-center gap-2 pl-2">
          <span className="text-2xs font-medium text-muted-foreground">
            {t(status.label)}
          </span>
          {onOpenTrace ? (
            <button
              type="button"
              data-testid={`agent-team-open-trace-${run.run_id}`}
              onClick={() => onOpenTrace(run.run_id, title)}
              className="rounded border border-border bg-surface px-1.5 py-0.5 text-2xs text-muted-foreground transition-colors hover:border-accent/50 hover:text-accent"
            >
              {t("Open trace")}
            </button>
          ) : null}
          <button
            type="button"
            aria-label={
              expanded
                ? t("Collapse Agent Team details")
                : t("Expand Agent Team details")
            }
            aria-expanded={expanded}
            onClick={() => setExpanded((current) => !current)}
            className="flex size-5 items-center justify-center text-muted-foreground/55 transition-colors hover:text-foreground"
          >
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3 transition-transform duration-200",
                expanded && "rotate-90 text-muted-foreground",
              )}
            />
          </button>
        </div>
      </div>

      {expanded ? (
        <div className="ms-7.5 mt-1.5 mb-2 flex flex-col gap-2.5 rounded-lg border border-border/75 bg-surface/80 px-3 py-2.5 text-xs select-text">
          <div data-agent-team-task-packet className="flex flex-col gap-1">
            <span className="text-3xs font-semibold tracking-wide text-muted-foreground uppercase">
              {t("Task Packet")}
            </span>
            <p className="leading-relaxed whitespace-pre-wrap text-foreground/90">
              {packet.goal || t("No task goal was recorded.")}
            </p>
            {hasScopes ? (
              <dl className="flex flex-col gap-0.5 text-[11px] text-muted-foreground">
                {packet.read_scope.length > 0 ? (
                  <div data-agent-team-read-scope>
                    <dt className="inline font-medium">{t("Read scope")}: </dt>
                    <dd className="inline">{packet.read_scope.join(", ")}</dd>
                  </div>
                ) : null}
                {packet.write_scope.length > 0 ? (
                  <div data-agent-team-write-scope>
                    <dt className="inline font-medium">{t("Write scope")}: </dt>
                    <dd className="inline">{packet.write_scope.join(", ")}</dd>
                  </div>
                ) : null}
                {packet.anchor_refs.length > 0 ? (
                  <div data-agent-team-anchor-refs>
                    <dt className="inline font-medium">{t("Anchors")}: </dt>
                    <dd className="inline">{packet.anchor_refs.join(", ")}</dd>
                  </div>
                ) : null}
                {packet.verify_commands.length > 0 ? (
                  <div data-agent-team-verify-commands>
                    <dt className="inline font-medium">{t("Verify")}: </dt>
                    <dd className="inline font-mono">
                      {packet.verify_commands.join(" · ")}
                    </dd>
                  </div>
                ) : null}
              </dl>
            ) : null}
          </div>

          {run.result_summary?.trim() || run.error_message?.trim() ? (
            <div data-agent-team-result-summary className="flex flex-col gap-1">
              <span className="text-3xs font-semibold tracking-wide text-muted-foreground uppercase">
                {t("Result")}
              </span>
              <p className="max-h-44 overflow-auto leading-relaxed whitespace-pre-wrap text-foreground/90">
                {run.result_summary?.trim() || run.error_message?.trim()}
              </p>
            </div>
          ) : null}

          <AgentTeamApprovalBars
            approvals={runApprovals}
            onCommand={onCommand}
          />

          {terminal && agentTeamRunHasActiveWorktree(run) ? (
            <AgentTeamWorktreeActions
              run={run}
              onCommand={onCommand}
              onOpenDiff={
                onOpenDiff ? () => onOpenDiff(run.run_id, title) : undefined
              }
              compact
            />
          ) : null}

          {run.trigger_source === "user_mention" &&
          run.status === "completed" &&
          !run.summarized_to_lead ? (
            <div className="flex items-center gap-2">
              <Button
                size="sm"
                variant="secondary"
                disabled={handoffBusy}
                onClick={() => void sendSummary()}
              >
                {t("Send summary to lead")}
              </Button>
              {handoffError ? (
                <span role="alert" className="text-xs text-danger">
                  {handoffError}
                </span>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
