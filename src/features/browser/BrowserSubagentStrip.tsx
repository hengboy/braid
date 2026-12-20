import type {
  BrowserSubagentRun,
  BrowserSubagentStep,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  Bot,
  ChevronDown,
  Hand,
  LoaderCircle,
  Send,
  ShieldCheck,
  Square,
} from "lucide-react";
import { type FormEvent, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { cn } from "@/lib/utils";

type SubagentStatus = BrowserSubagentRun["status"];

const STATUS_META: Record<
  SubagentStatus,
  {
    label: string;
    tone: BadgeTone;
    dot: string;
    ping: boolean;
    pulse?: boolean;
  }
> = {
  running: {
    label: "运行中",
    tone: "warning",
    dot: "bg-warning",
    ping: true,
    pulse: true,
  },
  waiting_human: {
    label: "等待人工",
    tone: "danger",
    dot: "bg-danger",
    ping: true,
    pulse: true,
  },
  idle: {
    label: "空闲可续跑",
    tone: "success",
    dot: "bg-success",
    ping: false,
  },
  completed: {
    label: "已完成",
    tone: "success",
    dot: "bg-success",
    ping: false,
  },
  failed: {
    label: "失败",
    tone: "danger",
    dot: "bg-danger",
    ping: false,
  },
  cancelled: {
    label: "已停止",
    tone: "neutral",
    dot: "bg-muted-foreground",
    ping: false,
  },
  unknown: {
    label: "未知",
    tone: "neutral",
    dot: "bg-muted-foreground",
    ping: false,
  },
};

function stepStatusTone(status: string): BadgeTone {
  const normalized = status.toLowerCase();
  if (
    normalized === "ok" ||
    normalized === "success" ||
    normalized === "completed" ||
    normalized === "done"
  ) {
    return "success";
  }
  if (
    normalized === "failed" ||
    normalized === "error" ||
    normalized === "denied" ||
    normalized === "blocked"
  ) {
    return "danger";
  }
  if (
    normalized === "waiting_approval" ||
    normalized === "pending" ||
    normalized === "running"
  ) {
    return "warning";
  }
  return "neutral";
}

export type BrowserSubagentStripProps = {
  run: BrowserSubagentRun;
  steps: BrowserSubagentStep[];
  stepsOpen: boolean;
  stepsLoading?: boolean;
  busy?: boolean;
  onToggleSteps: () => void;
  onTakeover: () => void;
  onStop: () => void;
  onSendFollowup: (message: string) => void | Promise<void>;
};

/**
 * Compact status strip for the isolated Browser Subagent run bound to the
 * active tab: isolation boundary, host-verified facts, the model-written
 * (untrusted) summary, takeover/stop/steps controls and an inline follow-up.
 */
export function BrowserSubagentStrip({
  run,
  steps,
  stepsOpen,
  stepsLoading = false,
  busy = false,
  onToggleSteps,
  onTakeover,
  onStop,
  onSendFollowup,
}: BrowserSubagentStripProps) {
  const [followup, setFollowup] = useState("");
  const [followupBusy, setFollowupBusy] = useState(false);

  const meta = STATUS_META[run.status] ?? STATUS_META.unknown;
  const facts = run.host_facts;
  const untrustedSummary = run.untrusted_summary?.trim() ?? "";
  const canFollowup = run.status === "idle" || run.status === "waiting_human";
  const stopDisabled =
    run.status === "cancelled" ||
    run.status === "completed" ||
    run.status === "failed";

  const submitFollowup = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const message = followup.trim();
    if (!message || followupBusy) {
      return;
    }
    setFollowupBusy(true);
    try {
      await onSendFollowup(message);
      setFollowup("");
    } catch {
      // Errors surface through the panel action banner; keep the draft.
    } finally {
      setFollowupBusy(false);
    }
  };

  return (
    <section
      aria-label="隔离浏览器子代理"
      data-testid="browser-subagent-strip"
      className="flex shrink-0 flex-col gap-2 border-b border-border bg-surface-raised/85 px-3 py-2 backdrop-blur"
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="inline-flex items-center gap-1 text-xs font-semibold text-foreground">
          <Bot aria-hidden="true" className="size-3.5 text-accent" />
          浏览器子代理
        </span>
        {run.isolated_tools_only ? (
          <Badge
            data-testid="browser-subagent-isolation-badge"
            tone="success"
            className="gap-1 px-1.5 py-0 text-[10px]"
          >
            <ShieldCheck aria-hidden="true" className="size-3" />
            隔离沙箱 · 仅浏览器权限
          </Badge>
        ) : null}
        <Badge
          data-testid="browser-subagent-status"
          data-status={run.status}
          tone={meta.tone}
          className="gap-1 px-1.5 py-0 text-[10px] transition-colors"
          aria-live="polite"
        >
          <span aria-hidden="true" className="relative flex size-1.5">
            {meta.ping ? (
              <span
                className={cn(
                  "absolute inline-flex h-full w-full animate-ping rounded-full opacity-70",
                  meta.dot,
                )}
              />
            ) : null}
            <span
              className={cn(
                "relative inline-flex size-1.5 rounded-full transition-colors",
                meta.dot,
                meta.pulse && "animate-pulse",
              )}
            />
          </span>
          {meta.label}
        </Badge>
        <span
          className="min-w-24 flex-1 truncate text-[11px] text-muted-foreground"
          title={run.task}
        >
          {run.task}
        </span>
        <div className="flex shrink-0 flex-wrap items-center gap-1">
          <Button
            size="sm"
            variant="danger"
            data-testid="browser-subagent-takeover-btn"
            aria-label="接管并暂停"
            title="接管当前浏览器会话并暂停子代理"
            disabled={busy}
            className="h-6 px-2 text-[11px]"
            onClick={onTakeover}
          >
            <Hand aria-hidden="true" className="size-3" />
            接管并暂停
          </Button>
          <Button
            size="sm"
            variant="secondary"
            data-testid="browser-subagent-stop-btn"
            aria-label="停止子代理"
            title="停止子代理"
            disabled={busy || stopDisabled}
            className="h-6 px-2 text-[11px]"
            onClick={onStop}
          >
            <Square aria-hidden="true" className="size-3 fill-current" />
            停止
          </Button>
          <Button
            size="sm"
            variant="secondary"
            data-testid="browser-subagent-steps-toggle"
            aria-label={stepsOpen ? "收起步骤记录" : "展开步骤记录"}
            aria-expanded={stepsOpen}
            className="h-6 px-2 text-[11px]"
            onClick={onToggleSteps}
          >
            {stepsLoading ? (
              <LoaderCircle
                aria-hidden="true"
                className="size-3 animate-spin"
              />
            ) : (
              <ChevronDown
                aria-hidden="true"
                className={cn(
                  "size-3 transition-transform duration-150",
                  stepsOpen && "rotate-180",
                )}
              />
            )}
            步骤 {run.step_count}
          </Button>
        </div>
      </div>

      <section
        data-testid="browser-subagent-host-facts"
        aria-label="宿主核验事实"
        className="flex min-w-0 flex-col gap-1 rounded-md border border-success/25 bg-success-surface/40 px-2 py-1.5 text-[11px]"
      >
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="inline-flex items-center gap-1 font-medium text-foreground">
            <ShieldCheck
              aria-hidden="true"
              className="size-3.5 shrink-0 text-success"
            />
            宿主核验事实
          </span>
          <span className="text-muted-foreground">
            操作{" "}
            <span className="font-mono text-foreground">
              {facts.action_count}
            </span>
          </span>
          <span className="text-muted-foreground">
            脱敏页面{" "}
            <span className="font-mono text-foreground">
              {facts.masked_pages}
            </span>
          </span>
          {facts.denied_approvals > 0 ? (
            <span className="text-danger">
              拒绝审批{" "}
              <span className="font-mono">{facts.denied_approvals}</span>
            </span>
          ) : null}
        </div>
        <div className="flex flex-wrap items-center gap-1">
          <span className="shrink-0 text-muted-foreground">访问源</span>
          {facts.visited_origins.length > 0 ? (
            facts.visited_origins.map((origin) => (
              <span
                key={`visited-${origin}`}
                className="max-w-64 truncate rounded bg-surface/80 px-1.5 py-0.5 font-mono text-[10px] text-foreground"
                title={origin}
              >
                {origin}
              </span>
            ))
          ) : (
            <span className="text-muted-foreground">无</span>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-1">
          <span className="shrink-0 text-muted-foreground">拦截源</span>
          {facts.blocked_origins.length > 0 ? (
            facts.blocked_origins.map((origin) => (
              <span
                key={`blocked-${origin}`}
                className="max-w-64 truncate rounded bg-danger-surface px-1.5 py-0.5 font-mono text-[10px] text-danger"
                title={origin}
              >
                {origin}
              </span>
            ))
          ) : (
            <span className="text-muted-foreground">无</span>
          )}
        </div>
      </section>

      {untrustedSummary ? (
        <div
          data-testid="browser-subagent-untrusted-summary"
          role="note"
          aria-label="模型摘要（不可信）"
          className="flex min-w-0 items-start gap-1.5 rounded-md border border-warning/35 bg-warning-surface/50 px-2 py-1.5 text-[11px]"
        >
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0 text-warning"
          />
          <div className="min-w-0 flex-1">
            <span className="font-medium text-warning">模型摘要 · 不可信</span>
            <p className="mt-0.5 break-words whitespace-pre-wrap text-foreground/80">
              {untrustedSummary}
            </p>
          </div>
        </div>
      ) : null}

      {stepsOpen ? (
        <section
          data-testid="browser-subagent-steps"
          aria-label="子代理步骤记录"
          className="chat-code-scroll flex max-h-64 min-h-0 flex-col gap-1 overflow-y-auto rounded-md border border-border bg-surface/70 p-1.5"
        >
          {stepsLoading && steps.length === 0 ? (
            <p className="flex items-center gap-1.5 px-1 py-1 text-[11px] text-muted-foreground">
              <LoaderCircle
                aria-hidden="true"
                className="size-3 animate-spin"
              />
              正在加载步骤…
            </p>
          ) : steps.length === 0 ? (
            <p className="px-1 py-1 text-[11px] text-muted-foreground">
              暂无步骤记录
            </p>
          ) : (
            <ol className="flex flex-col gap-1">
              {steps.map((step) => {
                const masked = Boolean(step.host_facts?.masked);
                return (
                  <li
                    key={step.step_id}
                    data-masked={masked ? "true" : "false"}
                    className="flex flex-col gap-0.5 rounded border border-border/70 bg-surface-raised/60 px-2 py-1 text-[11px]"
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono text-[10px] text-muted-foreground">
                        #{step.seq}
                      </span>
                      <Badge
                        tone="info"
                        className="px-1.5 py-0 font-mono text-[10px]"
                      >
                        {step.tool}
                      </Badge>
                      <Badge
                        tone={stepStatusTone(step.status)}
                        className="px-1.5 py-0 text-[10px]"
                      >
                        {step.status}
                      </Badge>
                      <span className="font-mono text-[10px] text-muted-foreground">
                        {step.duration_ms} ms
                      </span>
                      <span
                        className={cn(
                          "ml-auto rounded px-1.5 py-0 text-[10px]",
                          masked
                            ? "bg-warning-surface text-warning"
                            : "bg-surface-muted text-muted-foreground",
                        )}
                      >
                        {masked ? "已脱敏" : "未脱敏"}
                      </span>
                    </div>
                    <div
                      className="truncate font-mono text-[10px] text-muted-foreground"
                      title={step.origin}
                    >
                      {step.origin}
                    </div>
                    <p className="break-words text-foreground/85">
                      {step.summary}
                    </p>
                  </li>
                );
              })}
            </ol>
          )}
        </section>
      ) : null}

      {canFollowup ? (
        <form
          onSubmit={submitFollowup}
          className="flex items-center gap-1.5"
          aria-label="发送后续指令"
        >
          <input
            data-testid="browser-subagent-followup-input"
            aria-label="续跑指令"
            placeholder="向此子代理发送后续指令…"
            value={followup}
            disabled={followupBusy}
            onChange={(event) => setFollowup(event.target.value)}
            className="h-7 min-w-0 flex-1 rounded-md border border-border bg-surface px-2 text-xs text-foreground outline-none transition-colors placeholder:text-muted-foreground focus-visible:border-accent/70 focus-visible:ring-2 focus-visible:ring-accent/15"
          />
          <Button
            type="submit"
            size="sm"
            data-testid="browser-subagent-followup-send"
            aria-label="发送续跑指令"
            disabled={!followup.trim() || followupBusy}
            className="h-7 shrink-0"
          >
            {followupBusy ? (
              <LoaderCircle
                aria-hidden="true"
                className="size-3.5 animate-spin"
              />
            ) : (
              <Send aria-hidden="true" className="size-3.5" />
            )}
            发送
          </Button>
        </form>
      ) : null}
    </section>
  );
}

export type BrowserDelegateFormProps = {
  open: boolean;
  busy?: boolean;
  error?: string | null;
  onSubmit: (input: {
    task: string;
    url: string | null;
  }) => void | Promise<void>;
  onCancel: () => void;
};

/**
 * Lightweight non-modal form that starts an isolated browser subagent run
 * bound to the current project/space/thread.
 */
export function BrowserDelegateForm({
  open,
  busy = false,
  error = null,
  onSubmit,
  onCancel,
}: BrowserDelegateFormProps) {
  useEscapeDismiss(open, onCancel);
  const [task, setTask] = useState("");
  const [url, setUrl] = useState("");

  if (!open) {
    return null;
  }

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const trimmedTask = task.trim();
    if (!trimmedTask || busy) {
      return;
    }
    const trimmedUrl = url.trim();
    try {
      await onSubmit({
        task: trimmedTask,
        url: trimmedUrl ? trimmedUrl : null,
      });
      setTask("");
      setUrl("");
    } catch {
      // The panel surfaces the failure through the error prop; keep fields.
    }
  };

  return (
    <form
      onSubmit={submit}
      aria-label="隔离委派"
      className="flex shrink-0 flex-col gap-2 border-b border-border bg-surface-raised/85 px-3 py-2 backdrop-blur"
    >
      <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
        <ShieldCheck aria-hidden="true" className="size-3.5 text-success" />
        隔离委派浏览器子代理
        <span className="font-normal text-muted-foreground">
          独立沙箱 · 仅浏览器权限
        </span>
      </div>
      <textarea
        data-testid="browser-delegate-task"
        aria-label="任务描述"
        placeholder="描述要在隔离浏览器中完成的任务…"
        rows={2}
        value={task}
        disabled={busy}
        onChange={(event) => setTask(event.target.value)}
        className="min-h-14 w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 text-xs text-foreground outline-none transition-colors placeholder:text-muted-foreground focus-visible:border-accent/70 focus-visible:ring-2 focus-visible:ring-accent/15 disabled:opacity-60"
      />
      <div className="flex flex-wrap items-center gap-1.5">
        <input
          data-testid="browser-delegate-url"
          aria-label="起始 URL（可选）"
          placeholder="起始 URL（可选）"
          value={url}
          disabled={busy}
          spellCheck={false}
          autoComplete="off"
          onChange={(event) => setUrl(event.target.value)}
          className="h-7 min-w-40 flex-1 rounded-md border border-border bg-surface px-2 font-mono text-xs text-foreground outline-none transition-colors placeholder:text-muted-foreground focus-visible:border-accent/70 focus-visible:ring-2 focus-visible:ring-accent/15 disabled:opacity-60"
        />
        <Button
          type="submit"
          size="sm"
          data-testid="browser-delegate-submit"
          aria-label="启动隔离委派"
          disabled={!task.trim() || busy}
          className="h-7 shrink-0"
        >
          {busy ? (
            <LoaderCircle
              aria-hidden="true"
              className="size-3.5 animate-spin"
            />
          ) : (
            <Bot aria-hidden="true" className="size-3.5" />
          )}
          启动隔离委派
        </Button>
        <Button
          size="sm"
          variant="ghost"
          aria-label="取消委派"
          className="h-7 shrink-0"
          onClick={onCancel}
        >
          取消
        </Button>
      </div>
      {error ? (
        <p
          role="alert"
          className="flex items-start gap-1 rounded-md border border-danger/40 bg-danger-surface px-2 py-1 text-[11px] text-danger"
        >
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3 shrink-0"
          />
          <span className="min-w-0 flex-1 break-words">{error}</span>
        </p>
      ) : null}
    </form>
  );
}
