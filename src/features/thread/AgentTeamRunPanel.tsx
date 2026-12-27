import type {
  AgentTeamPolicy,
  AgentTeamRoleProfile,
  AgentTeamRunItem,
  AgentTeamRunSummary,
  Approval,
  PaginatedDiffResponse,
} from "@braid/protocol-ts";
import { ArrowLeft, ArrowUp, ChevronRight, Square } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { StatusIcon } from "@/components/agentic/status-icon";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  AgentTeamApprovalBars,
  AgentTeamWorktreeActions,
} from "./AgentTeamRunRow";
import {
  agentTeamIsolationLabel,
  agentTeamRunActive,
  agentTeamRunHasActiveWorktree,
  agentTeamRunItemKindLabel,
  agentTeamRunTerminal,
  agentTeamStatusMeta,
  agentTeamWorktreeMergeLabel,
  shortAgentTeamModel,
} from "./agent-team-runs";

export type AgentTeamRunPanelProps = {
  threadId: string;
  runId: string;
  run?: AgentTeamRunSummary;
  items: AgentTeamRunItem[];
  approvals: Approval[];
  roles?: readonly AgentTeamRoleProfile[];
  policy?: AgentTeamPolicy | null;
  embedded?: boolean;
  onClose?: () => void;
  onCommand: (command: Record<string, unknown>) => unknown;
  onLoadHistory?: (threadId: string, runId: string) => Promise<unknown>;
  onOpenDiff?: (runId: string, title?: string) => void;
};

function isHistoryComplete(
  run: AgentTeamRunSummary | undefined,
  items: AgentTeamRunItem[],
): boolean {
  if (!run) {
    return false;
  }
  if (run.last_sequence <= 0) {
    return true;
  }
  if (items.length < run.item_count) {
    return false;
  }
  const highest = items.reduce((max, item) => Math.max(max, item.sequence), 0);
  return highest >= run.last_sequence;
}

/** Detail panel of one Agent Team child run, hosted in a dynamic tab. */
export function AgentTeamRunPanel({
  threadId,
  runId,
  run,
  items,
  approvals,
  roles = [],
  policy,
  embedded = true,
  onClose,
  onCommand,
  onLoadHistory,
  onOpenDiff,
}: AgentTeamRunPanelProps) {
  const t = useT();
  const [loadedFor, setLoadedFor] = useState<string | null>(
    isHistoryComplete(run, items) ? runId : null,
  );
  const [loadError, setLoadError] = useState<string | null>(null);
  const [packetOpen, setPacketOpen] = useState(false);
  const [steerText, setSteerText] = useState("");
  const [followupText, setFollowupText] = useState("");
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [switchOpen, setSwitchOpen] = useState(false);
  const steerRef = useRef<HTMLTextAreaElement | null>(null);
  const followupRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    if (loadedFor === runId) {
      return;
    }
    if (isHistoryComplete(run, items)) {
      setLoadedFor(runId);
      return;
    }
    if (!onLoadHistory) {
      setLoadedFor(runId);
      return;
    }
    let active = true;
    void onLoadHistory(threadId, runId)
      .catch((cause: unknown) => {
        if (active) {
          setLoadError(
            describeError(cause, t("The child history could not be read.")),
          );
        }
      })
      .finally(() => {
        if (active) {
          setLoadedFor(runId);
        }
      });
    return () => {
      active = false;
    };
  }, [loadedFor, onLoadHistory, run, runId, t, threadId]);

  const orderedItems = useMemo(
    () => [...items].sort((left, right) => left.sequence - right.sequence),
    [items],
  );
  const runApprovals = approvals.filter(
    (approval) => approval.agent_team_run_id === runId,
  );
  const status = run ? agentTeamStatusMeta(run.status) : null;
  const active = run ? agentTeamRunActive(run) : false;
  const terminal = run ? agentTeamRunTerminal(run) : false;
  const title = run?.title.trim() || runId;
  const modelLabel = run
    ? [shortAgentTeamModel(run.model), run.reasoning_effort?.trim()]
        .filter(Boolean)
        .join(" · ")
    : "";
  const packet = run?.task_packet;
  const hasScopes = Boolean(
    packet &&
      (packet.read_scope.length > 0 ||
        packet.write_scope.length > 0 ||
        packet.anchor_refs.length > 0 ||
        packet.verify_commands.length > 0),
  );

  const sendCommand = async (
    command: Record<string, unknown>,
    fallback: string,
  ): Promise<boolean> => {
    if (busy) {
      return false;
    }
    setBusy(true);
    setActionError(null);
    try {
      const result = await onCommand(command);
      const failure = failureOf(result, t);
      if (failure) {
        setActionError(failure);
        return false;
      }
      return true;
    } catch (cause) {
      setActionError(describeError(cause, fallback));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const sendSteer = async () => {
    const text = steerText.trim();
    if (!run || !active || !text) {
      return;
    }
    const ok = await sendCommand(
      {
        method: "agent_team_run_steer",
        thread_id: threadId,
        run_id: runId,
        text,
      },
      t("The steer could not be sent."),
    );
    if (ok) {
      setSteerText("");
      if (steerRef.current) {
        steerRef.current.style.height = "auto";
      }
    }
  };

  const sendFollowup = async () => {
    const text = followupText.trim();
    if (!run || !terminal || !text) {
      return;
    }
    const ok = await sendCommand(
      {
        method: "agent_team_run_followup",
        thread_id: threadId,
        run_id: runId,
        text,
      },
      t("The follow-up could not be sent."),
    );
    if (ok) {
      setFollowupText("");
      if (followupRef.current) {
        followupRef.current.style.height = "auto";
      }
    }
  };

  return (
    <div
      data-agent-team-view={runId}
      data-testid="agent-team-run-panel"
      className="flex min-h-0 min-w-0 flex-1 flex-col"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-border px-4 py-2">
        {!embedded && onClose ? (
          <Button
            size="sm"
            variant="ghost"
            aria-label={t("Back to thread")}
            onClick={onClose}
          >
            <ArrowLeft aria-hidden="true" className="size-3.5" />
            {t("Back")}
          </Button>
        ) : null}
        {run ? (
          <AgentLogo
            providerId={run.provider}
            className="size-4 shrink-0 text-foreground/80"
          />
        ) : null}
        <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
          {title}
        </h2>
        {run?.role_id ? (
          <Badge tone="neutral" className="shrink-0">
            {run.role_id}
          </Badge>
        ) : null}
        {run && run.depth > 0 ? (
          <Badge
            tone="warning"
            data-agent-team-child-delegation={run.depth}
            title={
              run.parent_run_id
                ? t("Parent run: {id}", { id: run.parent_run_id })
                : undefined
            }
            className="shrink-0"
          >
            {`${t("Child delegation")} · L${run.depth}`}
          </Badge>
        ) : null}
        {run?.parent_run_id ? (
          <span
            data-agent-team-parent-run={run.parent_run_id}
            title={t("Parent run: {id}", { id: run.parent_run_id })}
            className="max-w-48 shrink-0 truncate font-mono text-[10px] text-muted-foreground"
          >
            {`parent: ${run.parent_run_id}`}
          </span>
        ) : null}
        {run?.summarized_to_lead && run.auto_feedback ? (
          <Badge
            tone="success"
            data-agent-team-auto-feedback="true"
            className="shrink-0"
          >
            {t("Auto-returned to lead")}
          </Badge>
        ) : null}
        {modelLabel ? (
          <span
            data-agent-team-model
            title={run?.model}
            className="max-w-full min-w-0 shrink-0 font-mono text-2xs break-all text-muted-foreground"
          >
            {modelLabel}
          </span>
        ) : null}
        {status ? (
          <>
            <StatusIcon
              kind={status.kind}
              label={t(status.label)}
              data-running-marker={active ? "" : undefined}
            />
            <Badge tone={status.tone}>{t(status.label)}</Badge>
          </>
        ) : null}
        {run ? (
          <Badge tone="info" className="shrink-0">
            {t(agentTeamIsolationLabel(run))}
          </Badge>
        ) : null}
        {run?.worktree_branch ? (
          <span className="max-w-48 shrink-0 truncate font-mono text-[10px] text-muted-foreground">
            {run.worktree_branch}
          </span>
        ) : null}
        {run && run.worktree_merge_state !== "none" ? (
          <span className="shrink-0 text-2xs text-muted-foreground">
            {t(agentTeamWorktreeMergeLabel(run.worktree_merge_state))}
          </span>
        ) : null}
        {policy ? (
          <span className="shrink-0 text-2xs text-muted-foreground tabular-nums">
            {run?.status === "queued" || active
              ? t("Slots {limit}", { limit: policy.max_concurrency })
              : null}
          </span>
        ) : null}
      </div>

      {loadError ? (
        <p role="alert" className="mx-4 mt-2 text-xs text-danger">
          {loadError}
        </p>
      ) : null}

      {packet ? (
        <div className="border-b border-border px-4 py-2">
          <button
            type="button"
            aria-expanded={packetOpen}
            data-testid="agent-team-task-packet-toggle"
            onClick={() => setPacketOpen((open) => !open)}
            className="flex w-full cursor-pointer items-center gap-1.5 text-left text-xs font-semibold text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3 shrink-0 text-muted-foreground transition-transform",
                packetOpen && "rotate-90",
              )}
            />
            {t("Task Packet")}
          </button>
          {packetOpen ? (
            <div
              data-testid="agent-team-task-packet"
              className="mt-1.5 flex flex-col gap-1 rounded-md border border-border bg-surface-muted/60 px-2.5 py-2 text-xs"
            >
              <p className="whitespace-pre-wrap text-foreground/90">
                {packet.goal || t("No task goal was recorded.")}
              </p>
              {hasScopes ? (
                <dl className="flex flex-col gap-0.5 text-[11px] text-muted-foreground">
                  {packet.read_scope.length > 0 ? (
                    <div>
                      <dt className="inline font-medium">
                        {t("Read scope")}:{" "}
                      </dt>
                      <dd className="inline">{packet.read_scope.join(", ")}</dd>
                    </div>
                  ) : null}
                  {packet.write_scope.length > 0 ? (
                    <div>
                      <dt className="inline font-medium">
                        {t("Write scope")}:{" "}
                      </dt>
                      <dd className="inline">
                        {packet.write_scope.join(", ")}
                      </dd>
                    </div>
                  ) : null}
                  {packet.anchor_refs.length > 0 ? (
                    <div>
                      <dt className="inline font-medium">{t("Anchors")}: </dt>
                      <dd className="inline">
                        {packet.anchor_refs.join(", ")}
                      </dd>
                    </div>
                  ) : null}
                  {packet.verify_commands.length > 0 ? (
                    <div>
                      <dt className="inline font-medium">{t("Verify")}: </dt>
                      <dd className="inline font-mono">
                        {packet.verify_commands.join(" · ")}
                      </dd>
                    </div>
                  ) : null}
                </dl>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      <div
        data-testid="agent-team-run-tab-scroll"
        className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-3 py-3 sm:px-4"
      >
        <div className="mx-auto flex w-full max-w-3xl flex-col gap-2">
          {run?.result_summary?.trim() ? (
            <div
              data-testid="agent-team-result-summary"
              className="rounded-lg border border-border bg-surface-raised px-3 py-2 text-xs"
            >
              <span className="text-3xs font-semibold tracking-wide text-muted-foreground uppercase">
                {t("Result")}
              </span>
              <p className="mt-1 leading-relaxed whitespace-pre-wrap text-foreground/90">
                {run.result_summary.trim()}
              </p>
            </div>
          ) : null}
          {run?.error_message?.trim() ? (
            <p role="alert" className="text-xs text-danger">
              {run.error_message.trim()}
            </p>
          ) : null}

          {orderedItems.length === 0 ? (
            <p className="py-4 text-xs text-muted-foreground">
              {t("No child evidence yet.")}
            </p>
          ) : (
            <ol className="flex flex-col gap-1.5">
              {orderedItems.map((item) => (
                <li
                  key={`${item.run_id}:${item.sequence}`}
                  data-agent-team-item={item.sequence}
                  data-agent-team-item-kind={item.kind}
                  className={cn(
                    "rounded-md border px-2.5 py-1.5 text-xs",
                    item.kind === "guardrail_blocked"
                      ? "border-danger/40 bg-danger-surface text-danger"
                      : item.kind === "user_steer" ||
                          item.kind === "user_followup"
                        ? "border-accent/30 bg-accent/10"
                        : item.kind === "system_note"
                          ? "border-border bg-surface-muted text-muted-foreground"
                          : "border-border bg-surface/70",
                  )}
                >
                  <div className="flex items-center gap-1.5">
                    <span className="text-[0.65rem] font-semibold tracking-wide text-muted-foreground uppercase">
                      {t(agentTeamRunItemKindLabel(item.kind))}
                    </span>
                    {item.tool_name ? (
                      <span className="font-mono text-[10px] text-muted-foreground">
                        {item.tool_name}
                      </span>
                    ) : null}
                  </div>
                  <p className="mt-0.5 leading-relaxed whitespace-pre-wrap break-words text-foreground">
                    {item.text}
                  </p>
                </li>
              ))}
            </ol>
          )}

          <AgentTeamApprovalBars
            approvals={runApprovals}
            onCommand={onCommand}
          />

          {run && terminal && agentTeamRunHasActiveWorktree(run) ? (
            <AgentTeamWorktreeActions
              run={run}
              onCommand={onCommand}
              onOpenDiff={
                onOpenDiff ? () => onOpenDiff(runId, title) : undefined
              }
            />
          ) : null}

          {run?.status === "failed" ? (
            <div className="flex flex-col gap-1.5 rounded-lg border border-danger/40 bg-danger-surface/60 px-3 py-2">
              <div className="flex flex-wrap items-center gap-1.5">
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={busy}
                  onClick={() =>
                    void sendCommand(
                      {
                        method: "agent_team_run_retry",
                        thread_id: threadId,
                        run_id: runId,
                      },
                      t("The retry could not be sent."),
                    )
                  }
                >
                  {t("Retry")}
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={busy}
                  aria-expanded={switchOpen}
                  onClick={() => setSwitchOpen((open) => !open)}
                >
                  {t("Switch agent")}
                </Button>
              </div>
              {switchOpen ? (
                <div className="flex flex-wrap items-center gap-1.5">
                  {roles.length === 0 ? (
                    <span className="text-xs text-muted-foreground">
                      {t("No alternative agents are available.")}
                    </span>
                  ) : (
                    roles.map((role) => (
                      <Button
                        key={role.role_id}
                        size="sm"
                        variant="outline"
                        disabled={busy}
                        onClick={() =>
                          void sendCommand(
                            {
                              method: "agent_team_run_retry",
                              thread_id: threadId,
                              run_id: runId,
                              provider: role.provider,
                              model: role.model,
                              reasoning_effort: role.reasoning_effort ?? null,
                            },
                            t("The retry could not be sent."),
                          )
                        }
                      >
                        <AgentLogo
                          providerId={role.provider}
                          className="size-3.5 shrink-0"
                        />
                        {role.display_name}
                      </Button>
                    ))
                  )}
                </div>
              ) : null}
            </div>
          ) : null}

          {actionError ? (
            <p role="alert" className="text-xs text-danger">
              {actionError}
            </p>
          ) : null}
        </div>
      </div>

      {run && active ? (
        <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
          <form
            className="mx-auto flex w-full max-w-3xl flex-col rounded-2xl border border-border/80 bg-surface-raised/95 px-3 py-2 shadow-sm focus-within:border-border-strong"
            onSubmit={(event) => {
              event.preventDefault();
              void sendSteer();
            }}
          >
            <textarea
              ref={steerRef}
              rows={1}
              aria-label={t("Steer Agent Team run")}
              placeholder={t("Add guidance to this running agent…")}
              value={steerText}
              disabled={busy}
              onChange={(event) => {
                setSteerText(event.target.value);
                event.currentTarget.style.height = "auto";
                event.currentTarget.style.height = `${Math.min(
                  event.currentTarget.scrollHeight,
                  160,
                )}px`;
              }}
              onKeyDown={(event) => {
                if (
                  event.key === "Enter" &&
                  !event.shiftKey &&
                  !event.nativeEvent.isComposing
                ) {
                  event.preventDefault();
                  void sendSteer();
                }
              }}
              className="max-h-40 min-h-7 w-full resize-none bg-transparent py-1 text-sm leading-relaxed text-foreground placeholder:text-muted-foreground/75 focus:outline-none disabled:opacity-60"
            />
            <div className="flex items-center justify-between gap-2 pt-1">
              <span className="truncate text-2xs text-muted-foreground/75">
                {t(
                  "Current run only · Enter to steer · Shift+Enter for newline",
                )}
              </span>
              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  aria-label={t("Cancel Agent Team run")}
                  title={t("Cancel run")}
                  disabled={busy}
                  onClick={() =>
                    void sendCommand(
                      {
                        method: "agent_team_run_cancel",
                        thread_id: threadId,
                        run_id: runId,
                      },
                      t("The cancel request could not be sent."),
                    )
                  }
                  className="inline-flex size-7 items-center justify-center rounded-full bg-danger/90 text-white transition-colors hover:bg-danger focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <Square aria-hidden="true" className="size-3 fill-current" />
                </button>
                <button
                  type="submit"
                  aria-label={t("Send steer")}
                  title={t("Send steer")}
                  disabled={!steerText.trim() || busy}
                  className={cn(
                    "inline-flex size-7 items-center justify-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    steerText.trim() && !busy
                      ? "bg-foreground text-background hover:bg-foreground/90"
                      : "bg-surface-muted text-muted-foreground/60",
                  )}
                >
                  <ArrowUp aria-hidden="true" className="size-3.5" />
                </button>
              </div>
            </div>
          </form>
        </div>
      ) : null}

      {run && terminal ? (
        <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
          <form
            className="mx-auto flex w-full max-w-3xl flex-col rounded-2xl border border-border/80 bg-surface-raised/95 px-3 py-2 shadow-sm transition-colors focus-within:border-border-strong"
            onSubmit={(event) => {
              event.preventDefault();
              void sendFollowup();
            }}
          >
            <textarea
              ref={followupRef}
              rows={1}
              aria-label={t("Follow up with Agent Team run")}
              placeholder={t("Send a follow-up to this agent…")}
              value={followupText}
              disabled={busy}
              onChange={(event) => {
                setFollowupText(event.target.value);
                event.currentTarget.style.height = "auto";
                event.currentTarget.style.height = `${Math.min(
                  event.currentTarget.scrollHeight,
                  160,
                )}px`;
              }}
              onKeyDown={(event) => {
                if (
                  event.key === "Enter" &&
                  !event.shiftKey &&
                  !event.nativeEvent.isComposing
                ) {
                  event.preventDefault();
                  void sendFollowup();
                }
              }}
              className="max-h-40 min-h-7 w-full resize-none bg-transparent py-1 text-sm leading-relaxed text-foreground placeholder:text-muted-foreground/75 focus:outline-none disabled:opacity-60"
            />
            <div className="flex items-center justify-between gap-2 pt-1">
              <span className="truncate text-2xs text-muted-foreground/75">
                {t("Follow up on this finished run")}
              </span>
              <button
                type="submit"
                aria-label={t("Send follow-up")}
                title={t("Send follow-up")}
                disabled={!followupText.trim() || busy}
                className={cn(
                  "inline-flex size-7 shrink-0 items-center justify-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  followupText.trim() && !busy
                    ? "bg-foreground text-background hover:bg-foreground/90"
                    : "bg-surface-muted text-muted-foreground/60",
                )}
              >
                <ArrowUp aria-hidden="true" className="size-3.5" />
              </button>
            </div>
          </form>
        </div>
      ) : null}
    </div>
  );
}

export type AgentTeamDiffPanelProps = {
  threadId: string;
  runId: string;
  title: string;
  client: {
    http: {
      getAgentTeamRunDiff?: (
        threadId: string,
        runId: string,
      ) => Promise<PaginatedDiffResponse>;
    };
  };
  onCommand: (command: Record<string, unknown>) => unknown;
};

/** Worktree diff and merge confirmation panel for one isolated Agent Team run. */
export function AgentTeamDiffPanel({
  threadId,
  runId,
  title,
  client,
  onCommand,
}: AgentTeamDiffPanelProps) {
  const t = useT();
  const [data, setData] = useState<PaginatedDiffResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const fetchDiff = client.http.getAgentTeamRunDiff;

  useEffect(() => {
    if (!fetchDiff) {
      setLoading(false);
      setError(t("This host cannot read an Agent Team worktree diff."));
      return;
    }
    let active = true;
    setLoading(true);
    setError(null);
    void fetchDiff(threadId, runId)
      .then((response) => {
        if (active) {
          setData(response);
        }
      })
      .catch((cause: unknown) => {
        if (active) {
          setError(
            describeError(cause, t("The worktree diff could not be read.")),
          );
        }
      })
      .finally(() => {
        if (active) {
          setLoading(false);
        }
      });
    return () => {
      active = false;
    };
  }, [fetchDiff, runId, t, threadId]);

  const runAction = async (method: string) => {
    if (busy) {
      return;
    }
    setBusy(true);
    setActionError(null);
    try {
      const result = await onCommand({
        method,
        thread_id: threadId,
        run_id: runId,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setActionError(failure);
      }
    } catch (cause) {
      setActionError(describeError(cause, t("The command could not be sent.")));
    } finally {
      setBusy(false);
    }
  };

  const patchesByPath = new Map(
    (data?.patches ?? []).map((patch) => [patch.path, patch.patch] as const),
  );
  const files =
    data && data.files.length > 0
      ? data.files
      : (data?.patches ?? []).map((patch) => ({
          path: patch.path,
          additions: 0,
          deletions: 0,
        }));

  return (
    <div
      data-testid="agent-team-diff-panel"
      className="flex min-h-0 min-w-0 flex-1 flex-col"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-border px-4 py-2">
        <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
          {title}
        </h2>
        <Button
          size="sm"
          variant="default"
          disabled={busy || loading}
          onClick={() => void runAction("agent_team_worktree_merge")}
        >
          {t("Confirm & Merge (with Checkpoint)")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy || loading}
          onClick={() => void runAction("agent_team_worktree_discard")}
        >
          {t("Discard")}
        </Button>
      </div>
      {actionError ? (
        <p role="alert" className="mx-4 mt-2 text-xs text-danger">
          {actionError}
        </p>
      ) : null}
      <div className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-3 py-3">
        {loading ? (
          <p className="text-xs text-muted-foreground">{t("Reading diff…")}</p>
        ) : error ? (
          <p role="alert" className="text-xs text-danger">
            {error}
          </p>
        ) : files.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("This worktree has no changes.")}
          </p>
        ) : (
          <div className="flex flex-col gap-3">
            <ul
              aria-label={t("Changed files")}
              className="flex flex-col gap-1 rounded-md border border-border bg-surface/70 p-1.5"
            >
              {files.map((file) => (
                <li
                  key={file.path}
                  data-agent-team-diff-file={file.path}
                  className="flex items-center gap-2 text-xs"
                >
                  <span className="min-w-0 flex-1 truncate font-mono text-foreground">
                    {file.path}
                  </span>
                  <span className="shrink-0 font-mono text-2xs text-success tabular-nums">
                    +{file.additions}
                  </span>
                  <span className="shrink-0 font-mono text-2xs text-danger tabular-nums">
                    -{file.deletions}
                  </span>
                </li>
              ))}
            </ul>
            {files.map((file) => {
              const patch = patchesByPath.get(file.path);
              if (!patch) {
                return null;
              }
              return (
                <div
                  key={`patch:${file.path}`}
                  data-agent-team-diff-patch={file.path}
                  className="overflow-hidden rounded-md border border-border bg-surface/70"
                >
                  <div className="border-b border-border px-2.5 py-1 font-mono text-[11px] text-muted-foreground">
                    {file.path}
                  </div>
                  <pre className="max-h-96 overflow-auto p-2.5 font-mono text-[11px] leading-relaxed text-foreground">
                    {patch}
                  </pre>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
