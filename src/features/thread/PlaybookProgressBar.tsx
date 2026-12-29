import type {
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamPlaybookStageStatus,
  AgentTeamWorkerSummary,
} from "@braid/protocol-ts";
import { useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  activePlaybookRun,
  playbookAdvanceCommand,
  playbookCancelCommand,
  playbookDefinitionFor,
  playbookGateLabel,
  playbookReviewBudgetExhausted,
  playbookStageDefinitionFor,
  playbookStageDisplayTitle,
  playbookStageStatusLabel,
} from "./playbooks";

/** Workers whose slot is occupied; queued and waiting_decision release it. */
const ACTIVE_WORKER_STATUSES: ReadonlySet<AgentTeamWorkerSummary["status"]> =
  new Set(["preparing", "running", "waiting_approval"]);

const DEFAULT_MAX_CONCURRENCY = 4;

/** Small status mark shared by the single-row stage rail. */
function StageMark({ status }: { status: AgentTeamPlaybookStageStatus }) {
  if (status === "completed") {
    return (
      <span
        aria-hidden="true"
        className="text-[11px] leading-none text-success"
      >
        ✓
      </span>
    );
  }
  if (status === "failed") {
    return (
      <span aria-hidden="true" className="text-[11px] leading-none text-danger">
        ×
      </span>
    );
  }
  const tone =
    status === "active"
      ? "bg-accent"
      : status === "waiting_gate"
        ? "bg-warning"
        : "bg-muted-foreground/45";
  return (
    <span
      aria-hidden="true"
      className={cn("inline-block size-1.5 shrink-0 rounded-full", tone)}
    />
  );
}

const STEP_TEXT_TONE: Record<AgentTeamPlaybookStageStatus, string> = {
  completed: "text-foreground/70",
  active: "font-semibold text-foreground",
  waiting_gate: "font-semibold text-warning",
  failed: "font-medium text-danger",
  skipped: "text-muted-foreground line-through",
  pending: "text-muted-foreground",
  unknown: "text-muted-foreground",
};

export type PlaybookProgressBarProps = {
  /** Persisted playbook runs of the selected thread. */
  runs: readonly AgentTeamPlaybookRun[];
  /** Host playbook definitions, used to resolve stage titles and gate kinds. */
  playbooks?: readonly AgentTeamPlaybookDefinition[];
  /** Agent Workers of the thread, used for the concurrency slot readout. */
  workers?: readonly AgentTeamWorkerSummary[];
  /** Thread concurrency cap; defaults to four slots. */
  maxConcurrency?: number;
  /** Confirms the current human gate or advances one stage. */
  onAdvance?: (run: AgentTeamPlaybookRun, note?: string | null) => unknown;
  /** Requests a plan revision by prefilling the composer; never advances. */
  onRequestPlanRevision?: (run: AgentTeamPlaybookRun) => unknown;
  /** Cancels the active playbook run. */
  onCancel?: (run: AgentTeamPlaybookRun) => unknown;
  /**
   * Fallback RPC command dispatcher used when a specific callback is absent;
   * it receives `agent_team_playbook_run_advance` / `_cancel` commands.
   */
  onCommand?: (command: Record<string, unknown>) => unknown;
  className?: string;
};

type PlaybookAction = "advance" | "cancel";

/**
 * Lightweight fixed stage rail for one active Agent Team playbook run.
 *
 * It renders the persisted stage machine as a single line of semantic steps
 * with the thread's concurrency and rework meta, and exposes human gate
 * actions only while the Agent Team plugin is enabled.
 */
export function PlaybookProgressBar({
  runs,
  playbooks,
  workers,
  maxConcurrency = DEFAULT_MAX_CONCURRENCY,
  onAdvance,
  onRequestPlanRevision,
  onCancel,
  onCommand,
  className,
}: PlaybookProgressBarProps) {
  const t = useT();
  const [busy, setBusy] = useState<PlaybookAction | null>(null);
  const [error, setError] = useState<string | null>(null);
  const inFlight = useRef(false);

  const run = activePlaybookRun(runs);
  if (!run) {
    return null;
  }

  const definition = playbookDefinitionFor(playbooks, run.playbook_id);
  const stage = run.stages[run.current_stage_index] ?? null;
  const reviewBudgetExhausted = playbookReviewBudgetExhausted(run);
  const waitingGate = run.status === "waiting_gate";
  const planGate = waitingGate && stage?.stage_id === "plan_confirm";
  const planArtifactBound =
    !planGate || Boolean(stage?.plan_artifact_id?.trim());
  const activeCount = (workers ?? []).filter((worker) =>
    ACTIVE_WORKER_STATUSES.has(worker.status),
  ).length;
  const concurrencyCap = Math.max(1, maxConcurrency);
  const reviewStageRework =
    run.stages.find((entry) => entry.stage_id === "review")?.rework_count ?? 0;
  const reworkCount =
    reviewStageRework > 0 ? reviewStageRework : run.review_round;

  const runAction = async (action: PlaybookAction, invoke: () => unknown) => {
    if (inFlight.current) {
      return;
    }
    inFlight.current = true;
    setBusy(action);
    setError(null);
    try {
      const result = await invoke();
      const failure = failureOf(result, t);
      if (failure) {
        setError(failure);
      }
    } catch (cause) {
      setError(
        describeError(cause, t("The playbook action could not be sent.")),
      );
    } finally {
      inFlight.current = false;
      setBusy(null);
    }
  };

  const advance = onAdvance
    ? () => runAction("advance", () => onAdvance(run))
    : onCommand
      ? () =>
          runAction("advance", () =>
            onCommand(
              playbookAdvanceCommand(run.thread_id, run.playbook_run_id),
            ),
          )
      : null;
  const cancel = onCancel
    ? () => runAction("cancel", () => onCancel(run))
    : onCommand
      ? () =>
          runAction("cancel", () =>
            onCommand(
              playbookCancelCommand(run.thread_id, run.playbook_run_id),
            ),
          )
      : null;

  const actionsDisabled = busy !== null;

  return (
    <section
      aria-label={t("Playbook progress")}
      data-testid="playbook-progress-bar"
      data-playbook-id={run.playbook_id}
      data-playbook-status={run.status}
      data-playbook-run-status={run.status}
      className={cn(
        "mx-auto flex w-full max-w-3xl flex-wrap items-center justify-between gap-x-3 gap-y-2 rounded-[10px] border border-border bg-surface/85 px-3 py-2",
        className,
      )}
    >
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <span
          title={t(run.playbook_id)}
          className="shrink-0 font-mono text-[10.5px] text-muted-foreground"
        >
          @{run.playbook_id}
        </span>
        {run.stages.length > 0 ? (
          <ol
            aria-label={t("Playbook stages")}
            className="flex flex-wrap items-center gap-x-1.5 gap-y-1"
          >
            {run.stages.map((entry, index) => {
              const stageDefinition = playbookStageDefinitionFor(
                definition,
                entry.stage_id,
              );
              const title = playbookStageDisplayTitle(
                entry.stage_id,
                definition,
                t,
              );
              const statusLabel = playbookStageStatusLabel(entry.status);
              const isCurrent =
                index === run.current_stage_index ||
                (stage?.stage_id === entry.stage_id &&
                  entry.status === "waiting_gate");
              return (
                <li
                  key={`${entry.stage_id}:${index}`}
                  data-playbook-stage={entry.stage_id}
                  data-playbook-stage-status={entry.status}
                  data-playbook-stage-current={isCurrent ? "true" : undefined}
                  className="inline-flex items-center gap-1.5"
                >
                  {index > 0 ? (
                    <span
                      aria-hidden="true"
                      className="h-px w-3.5 bg-border-strong/60"
                    />
                  ) : null}
                  <span
                    title={
                      stageDefinition
                        ? `${t(statusLabel)} · ${t(playbookGateLabel(stageDefinition.gate))}`
                        : t(statusLabel)
                    }
                    className={cn(
                      "inline-flex items-center gap-1.5 text-[11.5px] whitespace-nowrap",
                      STEP_TEXT_TONE[entry.status] ?? STEP_TEXT_TONE.unknown,
                    )}
                  >
                    <StageMark status={entry.status} />
                    <span>{title}</span>
                  </span>
                </li>
              );
            })}
          </ol>
        ) : null}
      </div>

      <div className="ml-auto flex shrink-0 items-center gap-2.5 text-[11px] text-muted-foreground tabular-nums">
        <span data-playbook-concurrency>
          {t("Parallel {active}/{capacity}", {
            active: activeCount,
            capacity: concurrencyCap,
          })}
        </span>
        {run.review_rounds_limit > 0 ? (
          <>
            <span aria-hidden="true" className="text-muted-foreground/60">
              ·
            </span>
            <span
              data-playbook-review-rounds={`${run.review_round}/${run.review_rounds_limit}`}
              data-review-budget-exhausted={
                reviewBudgetExhausted ? "true" : "false"
              }
              className={cn(
                reviewBudgetExhausted && "font-medium text-warning",
              )}
            >
              {t("Rework {current}/{limit}", {
                current: reworkCount,
                limit: run.review_rounds_limit,
              })}
            </span>
          </>
        ) : null}
        {waitingGate ? (
          <>
            {planGate ? (
              <>
                {planArtifactBound ? null : (
                  <span
                    data-playbook-plan-waiting
                    className="font-medium text-warning"
                  >
                    {t("Waiting for Orchestrator to submit a structured plan…")}
                  </span>
                )}
                {advance ? (
                  <Button
                    size="sm"
                    variant="default"
                    disabled={actionsDisabled || !planArtifactBound}
                    onClick={() => void advance()}
                  >
                    {t("Confirm plan and run")}
                  </Button>
                ) : null}
                <Button
                  size="sm"
                  variant="outline"
                  disabled={actionsDisabled || !onRequestPlanRevision}
                  onClick={() => {
                    void onRequestPlanRevision?.(run);
                  }}
                >
                  {t("Request revision")}
                </Button>
              </>
            ) : advance ? (
              <Button
                size="sm"
                variant="default"
                disabled={actionsDisabled}
                onClick={() => void advance()}
              >
                {t("Confirm and continue")}
              </Button>
            ) : null}
            {cancel ? (
              <Button
                size="sm"
                variant="ghost"
                disabled={actionsDisabled}
                onClick={() => void cancel()}
              >
                {t("Cancel")}
              </Button>
            ) : null}
          </>
        ) : cancel ? (
          <Button
            size="sm"
            variant="ghost"
            disabled={actionsDisabled}
            onClick={() => void cancel()}
          >
            {t("Cancel")}
          </Button>
        ) : null}
      </div>

      {error ? (
        <p role="alert" className="basis-full text-[11px] text-danger">
          {error}
        </p>
      ) : null}
    </section>
  );
}
