import type { SubagentSummary } from "@braid/protocol-ts";
import { Bot, ChevronRight } from "lucide-react";
import { useState } from "react";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { MarkdownText } from "./markdown-text";
import { SubagentStatusDot, subagentStatusMeta } from "./subagent-row";

function inferDelegationRole(
  title: string,
  prompt: string,
  explicitRole?: string | null,
): string {
  const normalized = explicitRole?.trim().toLowerCase();
  if (normalized) {
    return normalized;
  }
  const combo = `${title} ${prompt}`.toLowerCase();
  if (
    combo.includes("review") ||
    combo.includes("adversarial") ||
    combo.includes("audit")
  ) {
    return "reviewer";
  }
  if (
    combo.includes("scout") ||
    combo.includes("research") ||
    combo.includes("explore") ||
    combo.includes("investigate")
  ) {
    return "scout";
  }
  if (combo.includes("test") || combo.includes("verify")) {
    return "test";
  }
  return "implementer";
}

function delegationVerb(role: string, running: boolean, t: Translate): string {
  switch (role) {
    case "scout":
    case "researcher":
    case "research":
      return running ? t("Delegating research") : t("Delegated research");
    case "reviewer":
    case "spec-review":
    case "standards-review":
      return running ? t("Delegating review") : t("Delegated review");
    case "test":
      return running
        ? t("Delegating verification")
        : t("Delegated verification");
    default:
      return running
        ? t("Delegating implementation")
        : t("Delegated implementation");
  }
}

function formatRunDuration(
  startedAt: number,
  finishedAt: number | null | undefined,
  t: Translate,
): string | null {
  if (!finishedAt || finishedAt < startedAt) {
    return null;
  }
  const ms = finishedAt - startedAt;
  if (ms < 1000) {
    return t("{ms}ms", { ms });
  }
  return t("{seconds}s", { seconds: (ms / 1000).toFixed(1) });
}

/**
 * Compact process delegation row rendered in the main timeline when the parent
 * agent delegates research, implementation, review, or verification to a
 * subagent. All Braid-owned copy stays English while agent content renders
 * verbatim.
 */
export function SubagentDelegationRow({
  run,
  roleHint,
  promptFallback,
  implementationChanges,
  onOpenSubagent,
}: {
  run: SubagentSummary;
  roleHint?: string | null;
  promptFallback?: string | null;
  /**
   * Whether the parent attributed implementation changes to this run (its
   * projection or the live child items fallback). Omitted falls back to the
   * run's own `changed_files`.
   */
  implementationChanges?: boolean;
  onOpenSubagent?: (subagentId: string) => void;
}) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  const running = run.status === "running";
  const failed = run.status === "failed";
  const cancelled = run.status === "cancelled";
  const prompt = (run.prompt || promptFallback || "").trim();
  const role = inferDelegationRole(run.title, prompt, roleHint);
  const verb = delegationVerb(role, running, t);
  const duration = formatRunDuration(run.started_at, run.finished_at, t);

  const status = subagentStatusMeta(run.status);
  const statusText =
    run.status === "completed"
      ? duration
        ? t("Done · {duration}", { duration })
        : t("Done")
      : t(status.label);
  const statusClassName =
    run.status === "running"
      ? "rounded-full border border-warning/35 bg-warning-surface px-2 py-0.5 text-warning"
      : run.status === "completed"
        ? "tabular-nums text-success"
        : run.status === "failed"
          ? "text-danger"
          : run.status === "cancelled"
            ? "text-warning"
            : "text-muted-foreground";

  const promptPreview =
    prompt.length > 420 ? `${prompt.slice(0, 420)}…` : prompt;
  const resultPreview = run.result_preview?.trim() ?? "";
  const hasChangedFiles =
    implementationChanges ?? (run.changed_files?.length ?? 0) > 0;

  return (
    <div
      data-subagent-delegation={run.subagent_id}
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
            <Bot
              aria-hidden="true"
              className={cn(
                "size-4",
                running
                  ? "text-accent"
                  : failed
                    ? "text-danger"
                    : cancelled
                      ? "text-warning"
                      : "text-muted-foreground/75",
              )}
            />
          </span>
          <span
            className={cn(
              "shrink-0 font-medium",
              running
                ? "braid-thinking-shimmer text-accent"
                : "text-muted-foreground",
            )}
          >
            {verb}
          </span>
          <span className="min-w-0 flex-1 truncate text-foreground/90">
            {run.title || t("Subagent task")}
          </span>
        </button>

        <div className="flex shrink-0 items-center gap-2 pl-2">
          <span
            className={cn(
              "inline-flex items-center gap-1.5 text-2xs font-medium",
              statusClassName,
            )}
          >
            <SubagentStatusDot run={run} decorative />
            <span>{statusText}</span>
          </span>
          {onOpenSubagent ? (
            <button
              type="button"
              onClick={() => onOpenSubagent(run.subagent_id)}
              className={cn(
                "rounded border border-border bg-surface px-1.5 py-0.5 text-2xs text-muted-foreground transition-colors hover:border-accent/50 hover:text-accent",
                expanded
                  ? "inline-flex"
                  : "hidden group-hover/timeline-row:inline-flex focus-visible:inline-flex",
              )}
            >
              {t("Open trace")}
            </button>
          ) : null}
          <button
            type="button"
            aria-label={
              expanded
                ? t("Collapse delegation details")
                : t("Expand delegation details")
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
          {promptPreview ? (
            <div className="flex flex-col gap-1">
              <span className="text-3xs font-semibold tracking-wide text-muted-foreground uppercase">
                {t("Task")}
              </span>
              <p className="max-h-36 overflow-auto leading-relaxed whitespace-pre-wrap text-muted-foreground">
                {promptPreview}
              </p>
            </div>
          ) : null}
          {running ? (
            <div className="flex flex-col gap-1">
              <span className="text-3xs font-semibold tracking-wide text-muted-foreground uppercase">
                {t("Progress")}
              </span>
              <p className="leading-relaxed text-foreground/90">
                {run.progress?.trim() || t("Subagent is running…")}
              </p>
            </div>
          ) : resultPreview ? (
            <div className="flex flex-col gap-1">
              <span className="text-3xs font-semibold tracking-wide text-muted-foreground uppercase">
                {t("Result")}
              </span>
              <div className="max-h-44 overflow-auto">
                <MarkdownText
                  text={resultPreview}
                  enhanceCompletionReport={hasChangedFiles}
                  summarizeChangedFiles={hasChangedFiles}
                  className="text-xs leading-relaxed"
                />
              </div>
            </div>
          ) : (
            <p className="text-muted-foreground">
              {cancelled
                ? t("Cancelled before producing a final result.")
                : failed
                  ? run.error_code
                    ? t("Failed ({code}).", { code: run.error_code })
                    : t("Failed before producing a final result.")
                  : t('Completed. Click "Open trace" to inspect the full run.')}
            </p>
          )}
        </div>
      ) : null}
    </div>
  );
}
