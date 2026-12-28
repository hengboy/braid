import type {
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamPlaybookStageStatus,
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
  playbookDisplayName,
  playbookGateLabel,
  playbookReviewBudgetExhausted,
  playbookRunStatusLabel,
  playbookRunWaitingGate,
  playbookSkipCommand,
  playbookStageDefinitionFor,
  playbookStageStatusLabel,
  playbookStageTitle,
} from "./playbooks";

const STAGE_TONE: Record<AgentTeamPlaybookStageStatus, string> = {
  pending: "border-border bg-surface-muted text-muted-foreground",
  active: "border-accent/45 bg-accent/15 text-accent",
  waiting_gate: "border-warning/45 bg-warning-surface text-warning",
  completed: "border-success/35 bg-success-surface text-success",
  failed: "border-danger/40 bg-danger-surface text-danger",
  skipped: "border-border bg-surface-muted text-muted-foreground line-through",
  unknown: "border-border bg-surface-muted text-muted-foreground",
};

const STAGE_MARK: Record<AgentTeamPlaybookStageStatus, string> = {
  pending: "·",
  active: "▸",
  waiting_gate: "!",
  completed: "✓",
  failed: "×",
  skipped: "–",
  unknown: "?",
};

const RUN_TONE: Record<AgentTeamPlaybookRun["status"], string> = {
  running: "text-accent",
  waiting_gate: "text-warning",
  paused: "text-muted-foreground",
  completed: "text-success",
  failed: "text-danger",
  cancelled: "text-muted-foreground",
  unknown: "text-muted-foreground",
};

export type PlaybookProgressBarProps = {
  /** Persisted playbook runs of the selected thread. */
  runs: readonly AgentTeamPlaybookRun[];
  /** Host playbook definitions, used to resolve stage titles and gate kinds. */
  playbooks?: readonly AgentTeamPlaybookDefinition[];
  /** Whether the `braid.agent-team` plugin is active; false is read-only. */
  pluginEnabled: boolean;
  /** Confirms the current human gate or advances one stage. */
  onAdvance?: (run: AgentTeamPlaybookRun, note?: string | null) => unknown;
  /** Skips the current gated stage. */
  onSkip?: (run: AgentTeamPlaybookRun) => unknown;
  /** Cancels the active playbook run. */
  onCancel?: (run: AgentTeamPlaybookRun) => unknown;
  /**
   * Fallback RPC command dispatcher used when a specific callback is absent;
   * it receives `agent_team_playbook_run_advance` / `_cancel` commands.
   */
  onCommand?: (command: Record<string, unknown>) => unknown;
  className?: string;
};

type PlaybookAction = "advance" | "skip" | "cancel";

/**
 * Compact Main Session progress bar for one active Agent Team playbook run.
 *
 * It renders the persisted stage machine and review round budget, and exposes
 * human gate actions only while the Agent Team plugin is enabled. With the
 * plugin disabled the same progress stays visible read-only.
 */
export function PlaybookProgressBar({
  runs,
  playbooks,
  pluginEnabled,
  onAdvance,
  onSkip,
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
  const waitingGate = playbookRunWaitingGate(run);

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
  const skip = onSkip
    ? () => runAction("skip", () => onSkip(run))
    : onCommand
      ? () =>
          runAction("skip", () =>
            onCommand(playbookSkipCommand(run.thread_id, run.playbook_run_id)),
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
      data-plugin-enabled={pluginEnabled ? "true" : "false"}
      className={cn(
        "mx-auto flex w-full max-w-3xl flex-col gap-1.5 rounded-card border border-border bg-surface px-3 py-2",
        className,
      )}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="inline-flex items-center gap-1.5 rounded-full border border-warning/40 bg-warning-surface px-2 py-0.5 text-[11px] font-medium text-foreground">
          @{run.playbook_id}
        </span>
        <span
          className="min-w-0 truncate text-[11.5px] font-medium text-foreground"
          title={playbookDisplayName(run.playbook_id, definition)}
        >
          {t(playbookDisplayName(run.playbook_id, definition))}
        </span>
        <span
          data-playbook-run-status={run.status}
          className={cn(
            "text-[11px] font-medium",
            RUN_TONE[run.status] ?? RUN_TONE.unknown,
          )}
        >
          {t(playbookRunStatusLabel(run.status))}
        </span>
        {run.review_rounds_limit > 0 ? (
          <span
            data-playbook-review-rounds={`${run.review_round}/${run.review_rounds_limit}`}
            data-review-budget-exhausted={
              reviewBudgetExhausted ? "true" : "false"
            }
            className={cn(
              "text-[11px] tabular-nums",
              reviewBudgetExhausted
                ? "font-medium text-warning"
                : "text-muted-foreground",
            )}
          >
            {t("Review rounds {current}/{limit}", {
              current: run.review_round,
              limit: run.review_rounds_limit,
            })}
          </span>
        ) : null}

        <div className="ml-auto flex flex-wrap items-center gap-1">
          {pluginEnabled ? (
            waitingGate ? (
              <>
                {advance ? (
                  <Button
                    size="sm"
                    variant="default"
                    disabled={actionsDisabled}
                    onClick={() => void advance()}
                  >
                    {t("Advance")}
                  </Button>
                ) : null}
                {skip ? (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={actionsDisabled}
                    onClick={() => void skip()}
                  >
                    {t("Skip")}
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
            ) : null
          ) : (
            <span className="text-[10.5px] text-muted-foreground">
              {t("Read-only while the Agent Team plugin is disabled.")}
            </span>
          )}
        </div>
      </div>

      {run.stages.length > 0 ? (
        <ol
          aria-label={t("Playbook stages")}
          className="flex flex-wrap items-center gap-1"
        >
          {run.stages.map((entry, index) => {
            const stageDefinition = playbookStageDefinitionFor(
              definition,
              entry.stage_id,
            );
            const title = playbookStageTitle(entry.stage_id, definition);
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
                className="inline-flex items-center gap-1"
              >
                {index > 0 ? (
                  <span
                    aria-hidden="true"
                    className="text-[11px] text-muted-foreground/60"
                  >
                    →
                  </span>
                ) : null}
                <span
                  title={
                    stageDefinition
                      ? `${t(statusLabel)} · ${t(playbookGateLabel(stageDefinition.gate))}`
                      : t(statusLabel)
                  }
                  className={cn(
                    "inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[11px] font-medium",
                    STAGE_TONE[entry.status] ?? STAGE_TONE.unknown,
                  )}
                >
                  <span aria-hidden="true">
                    {STAGE_MARK[entry.status] ?? STAGE_MARK.unknown}
                  </span>
                  <span>{t(title)}</span>
                </span>
              </li>
            );
          })}
        </ol>
      ) : null}

      {error ? (
        <p role="alert" className="text-[11px] text-danger">
          {error}
        </p>
      ) : null}
    </section>
  );
}
