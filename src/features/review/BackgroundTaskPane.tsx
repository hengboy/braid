import type { BackgroundTaskSummary } from "@braid/protocol-ts";
import { CheckCircle2 } from "lucide-react";
import { useState } from "react";
import { BackgroundTaskStatusIcon } from "@/components/agentic/background-task-status-icon";
import { BlobOutput } from "@/components/agentic/blob-output";
import { CopyButton } from "@/components/agentic/copy-button";
import { MarkdownText } from "@/components/agentic/markdown-text";
import { formatElapsed } from "@/components/agentic/subagent-row";
import { Badge } from "@/components/ui/badge";
import {
  backgroundTaskCategoryLabel,
  backgroundTaskClassName,
  backgroundTaskSourceLabel,
  backgroundTaskStatusSummary,
  backgroundTaskWakePolicyLabel,
} from "@/lib/background-tasks";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type BackgroundTaskPaneProps = {
  /** Latest projection of the task, or absent when the thread no longer lists it. */
  task?: BackgroundTaskSummary | null;
  /** Reads a spilled output blob by digest. */
  getBlob?: (sha256: string) => Promise<Blob>;
  /** Opens or focuses a dedicated blob viewer tab. */
  onOpenBlob?: (sha256: string, title: string) => void;
};

type OutputView = "raw" | "rendered";

function taskDuration(task: BackgroundTaskSummary, t: Translate): string {
  const end =
    task.status === "running"
      ? task.finished_at
      : (task.finished_at ?? task.updated_at);
  return formatElapsed(task.started_at, end, undefined, t);
}

/**
 * Right-hand workbench pane for one background task: its header, returned
 * status, command, and raw or rendered response output. The pane owns its own
 * bounded scroll container and never claims `data-primary-scroll`.
 */
export function BackgroundTaskPane({
  task,
  getBlob,
  onOpenBlob,
}: BackgroundTaskPaneProps) {
  const t = useT();
  const [selectedView, setSelectedView] = useState<OutputView | null>(null);

  if (!task) {
    return (
      <div
        data-testid="background-task-tab-scroll"
        className="min-h-0 flex-1 overflow-y-auto overscroll-y-none p-3"
      >
        <p className="text-xs text-muted-foreground">
          {t("Background task is no longer available in this thread.")}
        </p>
      </div>
    );
  }

  const title = task.title.trim() || task.task_id;
  const status = backgroundTaskStatusSummary(task, t);
  const category = backgroundTaskCategoryLabel(task, t);
  const source = backgroundTaskSourceLabel(task.source, t);
  const taskClass = backgroundTaskClassName(task.class, t);
  const wakePolicy = backgroundTaskWakePolicyLabel(task.wake_policy, t);
  const command = task.command?.trim() ?? "";
  const cwd = task.cwd?.trim() ?? "";
  const serviceUrl = task.service_url?.trim() ?? "";
  const outputText = task.output_preview ?? "";
  const hasOutput = outputText.trim().length > 0;
  const defaultView: OutputView =
    task.kind === "cli_delegation" && task.status === "completed" && hasOutput
      ? "rendered"
      : "raw";
  const view = selectedView ?? defaultView;

  return (
    <div
      data-testid="background-task-tab-scroll"
      className="min-h-0 flex-1 overflow-y-auto overscroll-y-none p-3"
    >
      <div className="flex min-w-0 flex-col gap-3">
        <div className="flex min-w-0 items-start gap-2">
          <BackgroundTaskStatusIcon
            status={task.status}
            size="md"
            className="mt-0.5 shrink-0"
          />
          <div className="min-w-0 flex-1">
            <h2
              data-testid="background-task-title"
              className="min-w-0 text-sm font-semibold break-words text-foreground"
            >
              {title}
            </h2>
            <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
              <Badge
                tone={status.tone}
                data-testid="background-task-status"
                className="px-1.5 py-0 text-[0.6rem]"
              >
                {status.label}
              </Badge>
              <Badge
                tone="neutral"
                data-testid="background-task-category"
                className="px-1.5 py-0 text-[0.6rem]"
              >
                {category}
              </Badge>
              <Badge
                tone="neutral"
                data-testid="background-task-class"
                className="px-1.5 py-0 text-[0.6rem]"
              >
                {taskClass}
              </Badge>
              <span
                data-testid="background-task-wake-policy"
                className="text-[0.7rem] text-muted-foreground"
              >
                {wakePolicy}
              </span>
              <span
                data-testid="background-task-elapsed"
                className="text-[0.7rem] text-muted-foreground tabular-nums"
              >
                {taskDuration(task, t)}
              </span>
              <span
                data-testid="background-task-source"
                className="text-[0.7rem] text-muted-foreground"
              >
                {source}
              </span>
            </div>
            {serviceUrl ? (
              <p
                data-testid="background-task-service-url"
                title={serviceUrl}
                className="mt-1 min-w-0 truncate font-mono text-[0.7rem] text-muted-foreground"
              >
                {serviceUrl}
              </p>
            ) : null}
          </div>
        </div>

        {task.returned_to_session ? (
          <div
            role="status"
            data-testid="background-task-returned"
            className="flex items-center gap-1.5 rounded-md border border-success/40 bg-success-surface px-2.5 py-2 text-xs text-success"
          >
            <CheckCircle2 aria-hidden="true" className="size-3.5 shrink-0" />
            <span>
              {task.turn_ordinal != null
                ? t("Returned to session · turn #{turn}", {
                    turn: task.turn_ordinal,
                  })
                : t("Returned to session")}
            </span>
          </div>
        ) : null}

        <section
          data-testid="background-task-command"
          className="flex flex-col gap-1.5 rounded-md border border-border bg-surface p-2.5"
        >
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-xs font-semibold text-foreground">
              {t("Command")}
            </h3>
            {command ? (
              <CopyButton
                text={command}
                label={t("Copy command")}
                className="shrink-0"
              />
            ) : null}
          </div>
          {cwd ? (
            <p
              data-testid="background-task-cwd"
              title={cwd}
              className="min-w-0 font-mono text-[0.7rem] break-all text-muted-foreground"
            >
              {cwd}
            </p>
          ) : null}
          {command ? (
            <pre className="min-w-0 font-mono text-xs whitespace-pre-wrap break-all text-foreground">
              {`$ ${command}`}
            </pre>
          ) : (
            <p className="text-xs text-muted-foreground">
              {t("No command recorded.")}
            </p>
          )}
        </section>

        <section
          data-testid="background-task-output-section"
          className="flex min-w-0 flex-col gap-2"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-xs font-semibold text-foreground">
              {t("Response / Output")}
            </h3>
            <fieldset
              aria-label={t("Output view")}
              className="m-0 inline-flex min-w-0 items-center rounded-md border border-border p-0.5"
            >
              <button
                type="button"
                aria-pressed={view === "raw"}
                onClick={() => setSelectedView("raw")}
                className={cn(
                  "cursor-pointer rounded-sm px-2 py-1 text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  view === "raw"
                    ? "bg-surface-muted text-foreground"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {t("Raw Output")}
              </button>
              <button
                type="button"
                aria-pressed={view === "rendered"}
                onClick={() => setSelectedView("rendered")}
                className={cn(
                  "cursor-pointer rounded-sm px-2 py-1 text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  view === "rendered"
                    ? "bg-surface-muted text-foreground"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {t("Rendered")}
              </button>
            </fieldset>
          </div>

          {view === "rendered" ? (
            <div
              data-testid="background-task-rendered"
              className="min-w-0 rounded-md border border-border bg-surface p-3"
            >
              {hasOutput ? (
                <MarkdownText text={outputText} />
              ) : (
                <p className="text-xs text-muted-foreground">
                  {t("No output recorded.")}
                </p>
              )}
            </div>
          ) : (
            <div className="flex min-w-0 flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[0.7rem] font-medium text-muted-foreground">
                  {t("Raw Output")}
                </span>
                {hasOutput ? (
                  <CopyButton
                    text={outputText}
                    label={t("Copy output")}
                    className="shrink-0"
                  />
                ) : null}
              </div>
              <pre
                data-testid="background-task-output"
                className="min-w-0 overflow-x-auto rounded-md border border-border bg-background p-3 font-mono text-xs whitespace-pre-wrap break-words text-foreground"
              >
                {hasOutput ? outputText : t("No output recorded.")}
              </pre>
              {task.output_blob_sha256 && task.output_truncated ? (
                <BlobOutput
                  sha256={task.output_blob_sha256}
                  label={t("Load full output")}
                  getBlob={
                    getBlob ??
                    (() =>
                      Promise.reject(
                        new Error(t("Blob loader is unavailable")),
                      ))
                  }
                  onOpenBlob={onOpenBlob}
                />
              ) : null}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
