import type {
  AgentTeamWorkerSummary,
  MergeConflict,
  Thread,
} from "@braid/protocol-ts";
import {
  Archive,
  ArchiveRestore,
  ArrowLeftRight,
  Brain,
  Copy,
  GitBranch,
  GitFork,
  Laptop,
  Pin,
} from "lucide-react";
import {
  type DragEvent,
  type FormEvent,
  type MouseEvent,
  useEffect,
  useRef,
  useState,
} from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import {
  StatusIcon,
  type StatusIconKind,
} from "@/components/agentic/status-icon";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { PreviewCard } from "@/components/ui/preview-card";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { ActivePluginCommand } from "../plugins";
import {
  workerCompactStatus,
  workerDisplayHandle,
  workerWaitingDecision,
} from "./AgentTeamWorkerRow";
import { agentTeamStatusMeta, shortAgentTeamModel } from "./agent-team-runs";
import {
  ThreadActionsMenu,
  type ThreadCopyTarget,
  threadCopyValue,
} from "./ThreadActionsMenu";
import { type ThreadErrorHint, ThreadErrorPeek } from "./ThreadErrorPeek";
import { providerDisplayName, threadStatusLabel } from "./thread-card-meta";
import { type StatusDot, threadDisplayTitle } from "./thread-sections";

const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;

const MINUTE_MS = 60_000;
const HOUR_MS = 3_600_000;
const DAY_MS = 86_400_000;

/** Persisted activity timestamps before this are fixture sentinels, not dates. */
const MIN_ACTIVITY_MS = 946_684_800_000;

type CardMark =
  | "conflict"
  | "waiting_approval"
  | "queued"
  | "draft"
  | "done"
  | "interrupted";

const MARK_LABELS: Record<CardMark, string> = {
  conflict: "Conflict",
  waiting_approval: "Waiting approval",
  queued: "Queued",
  draft: "Draft",
  done: "Done",
  interrupted: "Interrupted",
};

const MARK_TONES: Record<CardMark, string> = {
  conflict: "text-danger",
  waiting_approval: "text-warning",
  queued: "text-muted-foreground",
  draft: "text-muted-foreground",
  done: "text-success",
  interrupted: "text-warning",
};

const MARK_ICON_KIND: Record<CardMark, StatusIconKind> = {
  conflict: "conflict",
  waiting_approval: "waiting",
  queued: "queued",
  draft: "draft",
  done: "done",
  interrupted: "interrupted",
};

/** The chip label of one mark; only a queue carries a count. */
function cardMarkLabel(
  mark: CardMark,
  queuedCount: number,
  t?: Translate,
): string {
  if (mark !== "queued") {
    const label = MARK_LABELS[mark];
    return t ? t(label) : label;
  }
  return t
    ? t("Queued {count}", { count: queuedCount })
    : `Queued ${queuedCount}`;
}

/**
 * Compact card mark drawn with the shared circular status glyph language: a
 * dashed ring for a draft, a neutral spinner for queued turns, an amber ring
 * for waiting approval, a green check ring for finished runs, ringed alert
 * glyphs for conflicts, and a paused amber ring for restart interruptions. The
 * label stays available to assistive tech and the hover title.
 */
function CardMarkChip({
  mark,
  queuedCount,
  targetBranch,
}: {
  mark: CardMark;
  queuedCount: number;
  targetBranch: string;
}) {
  const t = useT();
  const title =
    mark === "conflict"
      ? t("Merge conflict on {branch}", { branch: targetBranch })
      : mark === "waiting_approval"
        ? t("Waiting for approval")
        : mark === "queued"
          ? queuedCount === 1
            ? t("{count} queued turn", { count: queuedCount })
            : t("{count} queued turns", { count: queuedCount })
          : mark === "draft"
            ? t("Unsent draft")
            : mark === "done"
              ? t("Run finished")
              : t("Host restarted during this run");
  return (
    <span
      data-thread-run-state={mark}
      title={title}
      className={cn(
        "inline-flex shrink-0 items-center justify-center leading-none",
        MARK_TONES[mark],
      )}
    >
      <StatusIcon kind={MARK_ICON_KIND[mark]} />
      <span className="sr-only">{cardMarkLabel(mark, queuedCount, t)}</span>
    </span>
  );
}

/**
 * Formats a thread's last activity as a compact age. A missing timestamp
 * renders nothing, a future or sub-minute one renders `now`, and anything older
 * than a week renders its local calendar date.
 */
export function formatRelativeActivity(
  updatedAt: number,
  nowMs: number,
  t?: Translate,
): string {
  if (!Number.isFinite(updatedAt) || updatedAt <= 0) {
    return "";
  }
  const diff = nowMs - updatedAt;
  if (diff < MINUTE_MS) {
    return t ? t("now") : "now";
  }
  if (diff < HOUR_MS) {
    const minutes = Math.floor(diff / MINUTE_MS);
    return t ? t("{minutes}m", { minutes }) : `${minutes}m`;
  }
  if (diff < DAY_MS) {
    const hours = Math.floor(diff / HOUR_MS);
    return t ? t("{hours}h", { hours }) : `${hours}h`;
  }
  if (diff < 7 * DAY_MS) {
    const days = Math.floor(diff / DAY_MS);
    return t ? t("{days}d", { days }) : `${days}d`;
  }
  const updated = new Date(updatedAt);
  const now = new Date(nowMs);
  const month = MONTHS[updated.getMonth()];
  const label = `${t ? t(month) : month} ${updated.getDate()}`;
  return updated.getFullYear() === now.getFullYear()
    ? label
    : `${label}, ${updated.getFullYear()}`;
}

/** One agent participating in a conversation, derived from real host data. */
export type ThreadRowAgent = {
  providerId: string;
  /** Model label shown on this agent's line. */
  modelLabel: string;
  /** Human-readable agent name for multi-agent rows and the preview. */
  displayName: string;
  /** Whether this agent is the conversation's current provider. */
  current: boolean;
};

export type ThreadRowProps = {
  thread: Thread;
  /** Project the thread belongs to; supplies its badge, label and copy values. */
  projectId: string;
  projectName: string;
  projectPath: string;
  /** Host name displayed in the hover detail card. */
  hostName?: string;
  /** Workspace or project branch shown on the card and in the hover detail card. */
  branchName?: string | null;
  /** Source branch the checkout grew from, shown in the hover detail card. */
  sourceBranchName?: string | null;
  /** Human-readable model label shown on the card and in the hover detail card. */
  modelLabel?: string;
  /** Human-readable reasoning effort shown on its own row in the hover detail card. */
  reasoningEffortLabel?: string;
  /** Hides the redundant top project row when rendered under a project header. */
  hideProjectBadge?: boolean;
  /**
   * Renders the archived compact card: a title line with status, capped agent
   * stack and activity time, followed by a project and branch summary line.
   * Model and per-agent detail stay in the hover preview.
   */
  compact?: boolean;
  /** Previous provider id when a handoff activity has been observed. */
  handedOffFromProvider?: string | null;
  /** Human-readable previous provider name for the hover detail card. */
  handedOffFromLabel?: string | null;
  /** Agents involved in this conversation, current provider last. */
  involvedAgents?: readonly ThreadRowAgent[];
  /** Agent Team child runs attached to this conversation. */
  agentTeamWorkers?: readonly AgentTeamWorkerSummary[];
  /** Opens the dynamic trace tab of one Agent Team child run. */
  onOpenAgentTeamRun?: (
    threadId: string,
    runId: string,
    title?: string,
  ) => void;
  /** Title of the source thread when this thread was forked. */
  forkSourceTitle?: string | null;
  /** Suppresses the hover detail card while another overlay owns the row. */
  previewDisabled?: boolean;
  /** Whether the workspace currently shows this thread. */
  selected: boolean;
  /** Whether the row belongs to the sidebar's multi-selection. */
  multiSelected?: boolean;
  nowMs: number;
  statusDot?: StatusDot;
  /** Latest failed turn of an error-state thread; absent hides the peek affordance. */
  errorHint?: ThreadErrorHint | null;
  /** Whether the thread's finished run has not been opened yet. */
  done?: boolean;
  /** Whether the thread still has a running background task or Agent Team Worker after its turn ended. */
  backgroundRunning?: boolean;
  /** Whether the conversation holds browser-local unsent text. */
  hasDraft?: boolean;
  /** Recorded merge conflict of the workspace the thread binds, if any. */
  mergeConflict?: MergeConflict | null;
  /** A changing number asks the row to open its inline title editor. */
  renameRequest?: number;
  onSelect?: (threadId: string, projectId: string) => void;
  onRowClick?: (
    thread: Thread,
    event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean },
  ) => void;
  onContextMenu?: (thread: Thread, event: MouseEvent) => void;
  onDragStart?: (thread: Thread, event: DragEvent) => void;
  onPin?: (threadId: string) => void;
  onUnpin?: (threadId: string) => void;
  onArchive?: (threadId: string) => void;
  onUnarchive?: (threadId: string) => void;
  onCleanupArchived?: (threadId: string) => void;
  onRename?: (threadId: string, title: string) => void;
  onFork?: (threadId: string) => void;
  onDismissMergeConflict?: (threadId: string) => void;
  onDelete?: (threadId: string) => void;
  /** Plugin commands contributed to the thread actions surface. */
  pluginCommands?: readonly ActivePluginCommand[];
  /** Invoked with the command's plugin key and id for this thread. */
  onPluginCommand?: (pluginKey: string, commandId: string) => void;
};

/**
 * One sidebar conversation card in the Orca workspace style: a status icon and
 * title row, a branch row with a copy control, then one agent line per
 * participating provider (current provider last) with the activity time.
 * Hovering reveals a floating detail card with full metadata, including the
 * host.
 */
export function ThreadRow({
  thread,
  projectId,
  projectName,
  projectPath,
  hostName,
  branchName,
  sourceBranchName,
  modelLabel,
  reasoningEffortLabel,
  hideProjectBadge = false,
  compact = false,
  handedOffFromProvider,
  handedOffFromLabel,
  involvedAgents,
  agentTeamWorkers,
  onOpenAgentTeamRun,
  forkSourceTitle,
  previewDisabled = false,
  selected,
  multiSelected = false,
  nowMs,
  statusDot = "none",
  errorHint = null,
  done = false,
  backgroundRunning = false,
  hasDraft = false,
  mergeConflict = null,
  renameRequest,
  onSelect,
  onRowClick,
  onContextMenu,
  onDragStart,
  onPin,
  onUnpin,
  onArchive,
  onUnarchive,
  onCleanupArchived,
  onRename,
  onFork,
  onDismissMergeConflict,
  onDelete,
  pluginCommands,
  onPluginCommand,
}: ThreadRowProps) {
  const t = useT();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [copyError, setCopyError] = useState<string | null>(null);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [peekOpen, setPeekOpen] = useState(false);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const errorDotRef = useRef<HTMLButtonElement>(null);
  const seenRenameRequest = useRef(renameRequest);
  const canPeekError =
    !compact &&
    !editing &&
    thread.status === "error" &&
    statusDot === "danger" &&
    errorHint !== null;

  useEffect(() => {
    if (!canPeekError) {
      setPeekOpen(false);
    }
  }, [canPeekError]);

  useEffect(() => {
    if (editing) {
      renameInputRef.current?.focus();
    }
  }, [editing]);

  useEffect(() => {
    if (
      renameRequest === undefined ||
      renameRequest === seenRenameRequest.current
    ) {
      return;
    }
    seenRenameRequest.current = renameRequest;
    setDraft(thread.title.trim() || t("New thread"));
    setEditing(true);
  }, [renameRequest, thread.title, t]);

  const title = threadDisplayTitle(thread.title, t);
  const archived =
    thread.archived_at !== null && thread.archived_at !== undefined;
  const pinned = thread.pinned_at !== null && thread.pinned_at !== undefined;
  const activity =
    thread.updated_at < MIN_ACTIVITY_MS
      ? ""
      : formatRelativeActivity(thread.updated_at, nowMs, t);
  const hostLabel = hostName?.trim() || t("This host");
  const effectiveBranchRaw = branchName?.trim() || null;
  const effectiveSourceBranch = sourceBranchName?.trim() || null;
  const effectiveReasoningEffort = reasoningEffortLabel?.trim() || null;
  const queuedCount = thread.queued_count ?? 0;
  // A turn that went idle while its background tasks or Agent Team Workers keep
  // running stays presented as working on the card, without changing its host
  // status or sidebar group, until the last task or active Worker ends.
  const runningBackground = backgroundRunning && thread.status === "idle";
  const displayStatus: Thread["status"] = runningBackground
    ? "working"
    : thread.status;
  const effectiveStatusDot: StatusDot = runningBackground
    ? "accent"
    : statusDot;
  // One mark per card, highest priority first: a workspace conflict suppresses
  // the Done mark of the run that left it, and a queued follow-up outranks an
  // unsent draft the reader can still edit.
  const mark: CardMark | null = mergeConflict
    ? "conflict"
    : thread.status === "waiting_approval"
      ? "waiting_approval"
      : queuedCount > 0
        ? "queued"
        : hasDraft
          ? "draft"
          : done && thread.status === "idle" && !runningBackground
            ? "done"
            : thread.status === "interrupted"
              ? "interrupted"
              : null;
  const showStatusInPreview = mark !== null || displayStatus !== "idle";
  const previewStatusLabel =
    mark === null
      ? threadStatusLabel(displayStatus, t)
      : mark === "conflict"
        ? t("Merge conflict")
        : cardMarkLabel(mark, queuedCount, t);
  const previewStatusIcon: StatusIconKind =
    mark !== null
      ? MARK_ICON_KIND[mark]
      : displayStatus === "preparing" || displayStatus === "working"
        ? "running"
        : displayStatus === "waiting_approval"
          ? "waiting"
          : displayStatus === "interrupted"
            ? "interrupted"
            : displayStatus === "error" || displayStatus === "auth_required"
              ? "failed"
              : displayStatus === "unknown"
                ? "unknown"
                : "idle";
  // A queued or drafted conversation may still be working, so those marks keep
  // the leading status signal beside them; every other mark replaces it.
  const showsLeadingStatusDot =
    mark === null || mark === "queued" || mark === "draft";
  // Running rows spin the same amber ring used everywhere else; stale warning
  // and failed rows keep the shared ring glyphs with their data-status-signal.
  const statusSignal =
    effectiveStatusDot === "none" ? null : effectiveStatusDot === "accent" ? (
      <StatusIcon
        kind="running"
        data-status-signal="accent"
        data-running-marker=""
      />
    ) : (
      <StatusIcon
        kind={effectiveStatusDot === "danger" ? "failed" : "waiting"}
        data-status-signal={effectiveStatusDot}
      />
    );
  // The error peek renders its dot as a sibling button instead of nesting it
  // inside the card's select button.
  const inlineStatusSignal = canPeekError ? null : statusSignal;

  const agents: readonly ThreadRowAgent[] =
    involvedAgents && involvedAgents.length > 0
      ? involvedAgents
      : [
          ...(handedOffFromProvider && handedOffFromProvider !== thread.provider
            ? [handedOffFromProvider]
            : []),
          thread.provider,
        ].map((providerId) => ({
          providerId,
          modelLabel:
            providerId === thread.provider
              ? (modelLabel?.trim() ?? "")
              : providerDisplayName(providerId),
          displayName: providerDisplayName(providerId),
          current: providerId === thread.provider,
        }));
  const multiAgent = agents.length > 1;
  // Agent Team child runs can involve providers beyond the parent turns;
  // include them in the archived card's icon stack and hover detail so no
  // participating tool disappears when the per-run rows are folded away.
  const agentTeamOnlyAgents: ThreadRowAgent[] = [];
  for (const run of agentTeamWorkers ?? []) {
    if (
      agents.some((agent) => agent.providerId === run.provider) ||
      agentTeamOnlyAgents.some((agent) => agent.providerId === run.provider)
    ) {
      continue;
    }
    const displayName = providerDisplayName(run.provider);
    agentTeamOnlyAgents.push({
      providerId: run.provider,
      modelLabel: shortAgentTeamModel(run.model) || displayName,
      displayName,
      current: false,
    });
  }
  const detailAgents: readonly ThreadRowAgent[] = [
    ...agents,
    ...agentTeamOnlyAgents,
  ];
  const detailMultiAgent = detailAgents.length > 1;
  // Archived cards lead with the current agent, then fold the rest to three
  // visible marks plus an overflow count in the hover detail.
  const currentDetailAgent = detailAgents.find(
    (agent) => agent.providerId === thread.provider,
  );
  const compactAgents = currentDetailAgent
    ? [
        currentDetailAgent,
        ...detailAgents.filter((agent) => agent.providerId !== thread.provider),
      ]
    : detailAgents;
  const compactVisibleAgents = compactAgents.slice(0, 3);
  const compactAgentOverflow =
    compactAgents.length - compactVisibleAgents.length;

  const beginRename = () => {
    setDraft(thread.title.trim() || t("New thread"));
    setEditing(true);
  };

  const submitRename = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const next = draft.trim();
    setEditing(false);
    if (!next) {
      return;
    }
    onRename?.(thread.thread_id, next);
  };

  const copyValue = async (target: ThreadCopyTarget) => {
    const value = threadCopyValue({
      target,
      title,
      threadId: thread.thread_id,
      branchName: effectiveBranchRaw,
      projectName,
      projectPath,
    });
    try {
      await navigator.clipboard.writeText(value);
      setCopyError(null);
    } catch {
      setCopyError(t("Could not copy the thread details to the clipboard."));
    }
  };

  const previewContent = (
    <div
      data-thread-preview-card={thread.thread_id}
      className="flex flex-col gap-2.5"
    >
      <p className="break-words text-[13px] font-medium leading-snug text-foreground">
        {title}
      </p>
      <dl className="flex flex-col gap-1.5 text-xs text-muted-foreground">
        <div className="flex items-center gap-2">
          <dt className="sr-only">{t("Project")}</dt>
          <dd className="min-w-0 truncate">{projectName}</dd>
        </div>
        <div className="flex items-center gap-2">
          <dt className="sr-only">{t("Host")}</dt>
          <Laptop aria-hidden="true" className="size-3.5 shrink-0" />
          <dd className="min-w-0 truncate">{hostLabel}</dd>
        </div>
        {effectiveBranchRaw ? (
          <div data-preview-field="branch" className="flex items-center gap-2">
            <dt className="sr-only">{t("Branch")}</dt>
            <GitBranch aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">{effectiveBranchRaw}</dd>
          </div>
        ) : null}
        {effectiveSourceBranch &&
        effectiveSourceBranch !== effectiveBranchRaw ? (
          <div
            data-preview-field="base-branch"
            className="flex items-center gap-2"
          >
            <dt className="sr-only">{t("Source branch")}</dt>
            <GitBranch aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">
              {t("From {branch}", { branch: effectiveSourceBranch })}
            </dd>
          </div>
        ) : null}
        {modelLabel ? (
          <div data-preview-field="model" className="flex items-center gap-2">
            <dt className="sr-only">{t("Model")}</dt>
            <AgentLogo
              providerId={thread.provider}
              className="size-3.5 shrink-0"
            />
            <dd className="min-w-0 truncate">{modelLabel}</dd>
          </div>
        ) : null}
        {detailMultiAgent ? (
          <div data-preview-field="agents" className="flex flex-col gap-1">
            <dt className="sr-only">{t("Agents")}</dt>
            {detailAgents.map((agent) => (
              <div
                key={agent.providerId}
                data-preview-agent={agent.providerId}
                className="flex items-center gap-2"
              >
                <AgentLogo
                  providerId={agent.providerId}
                  className="size-3.5 shrink-0"
                />
                <dd className="flex min-w-0 flex-1 items-center gap-1.5">
                  <span className="min-w-0 truncate">{agent.displayName}</span>
                  {agent.modelLabel &&
                  agent.modelLabel !== agent.displayName ? (
                    <span
                      data-preview-agent-model
                      className="min-w-0 truncate text-[10.5px] text-muted-foreground/70"
                    >
                      {agent.modelLabel}
                    </span>
                  ) : null}
                  {agent.current ? (
                    <span
                      data-preview-current
                      className="ml-auto shrink-0 rounded bg-accent/15 px-1 py-px text-[9px] font-semibold text-accent"
                    >
                      {t("Current")}
                    </span>
                  ) : null}
                </dd>
              </div>
            ))}
          </div>
        ) : null}
        {effectiveReasoningEffort ? (
          <div
            data-preview-field="reasoning-effort"
            className="flex items-center gap-2"
          >
            <dt className="sr-only">{t("Reasoning effort")}</dt>
            <Brain aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">{effectiveReasoningEffort}</dd>
          </div>
        ) : null}
        {handedOffFromLabel ? (
          <div className="flex items-center gap-2">
            <dt className="sr-only">{t("Handoff")}</dt>
            <ArrowLeftRight aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">
              {t("Handed off from {provider}", {
                provider: handedOffFromLabel,
              })}
            </dd>
          </div>
        ) : null}
        {thread.forked_from_thread_id ? (
          <div className="flex items-center gap-2">
            <dt className="sr-only">{t("Fork")}</dt>
            <GitFork aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">
              {t("Forked from {title}", {
                title: forkSourceTitle?.trim() || t("previous thread"),
              })}
            </dd>
          </div>
        ) : null}
        {archived &&
        typeof thread.archived_at === "number" &&
        thread.archived_at >= MIN_ACTIVITY_MS ? (
          <div
            data-preview-field="archived-at"
            className="flex items-center gap-2"
          >
            <dt className="sr-only">{t("Archived")}</dt>
            <Archive aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">
              {t("Archived")} · {new Date(thread.archived_at).toLocaleString()}
            </dd>
          </div>
        ) : null}
        {showStatusInPreview ? (
          <div className="flex items-center gap-2">
            <dt className="sr-only">{t("Status")}</dt>
            <StatusIcon kind={previewStatusIcon} />
            <dd className="min-w-0 truncate">{previewStatusLabel}</dd>
          </div>
        ) : null}
      </dl>
    </div>
  );

  // The leading status slot keeps the same width in every run state so titles
  // align, and holds the mark icon (conflict/waiting/done/interrupted), the
  // run signal, or a quiet check for idle rows.
  const leadingStatus = canPeekError ? null : mark !== null &&
    !showsLeadingStatusDot ? (
    <CardMarkChip
      mark={mark}
      queuedCount={queuedCount}
      targetBranch={mergeConflict?.target_branch ?? ""}
    />
  ) : showsLeadingStatusDot ? (
    (inlineStatusSignal ??
    (effectiveStatusDot === "none" ? (
      <StatusIcon kind="idle" data-idle-mark="" />
    ) : null))
  ) : null;
  // A finished run that has not been opened keeps its Done ring in the leading
  // slot and gains a small orange-yellow unread dot right after the title.
  // Higher-priority marks suppress it together with the Done mark, and opening
  // the conversation clears both through the existing completion lifecycle.
  const unreadDot =
    mark === "done" ? (
      <span
        data-thread-unread-dot=""
        aria-hidden="true"
        title={t("Completed, unread")}
        className="inline-block size-1.5 shrink-0 rounded-full bg-unread"
      />
    ) : null;

  const headerMetaRow =
    hideProjectBadge || compact ? null : (
      <span className="flex h-5 w-full items-center justify-between gap-2">
        <span className="flex min-w-0 items-center gap-1.5">
          <span className="min-w-0 truncate text-[11px] leading-none text-muted-foreground">
            {projectName}
          </span>
        </span>
      </span>
    );

  const multiAvatars = multiAgent ? (
    <span
      data-multi-avatars
      className="inline-flex shrink-0 items-center"
      title={t("Involves {count} agents: {agents}", {
        count: agents.length,
        agents: agents.map((agent) => agent.displayName).join(" + "),
      })}
    >
      {agents.map((agent) => (
        <span
          key={agent.providerId}
          data-multi-avatar={agent.providerId}
          className="-ml-1.5 inline-flex size-4 shrink-0 items-center justify-center rounded-full border border-border-strong bg-surface-raised ring-2 ring-surface first:ml-0"
        >
          <AgentLogo providerId={agent.providerId} className="size-3" />
        </span>
      ))}
    </span>
  ) : null;

  const compactAgentsLabel = t("Involves {count} agents: {agents}", {
    count: compactAgents.length,
    agents: compactAgents.map((agent) => agent.displayName).join(" + "),
  });
  const compactAgentStack =
    compactAgents.length > 0 ? (
      <span
        data-compact-agents
        role="img"
        aria-label={compactAgentsLabel}
        title={compactAgentsLabel}
        className="inline-flex shrink-0 items-center"
      >
        {compactVisibleAgents.map((agent) => (
          <span
            key={agent.providerId}
            data-compact-agent={agent.providerId}
            className="-ml-1 inline-flex size-4 shrink-0 items-center justify-center rounded-full border border-border-strong bg-surface-raised ring-2 ring-surface first:ml-0"
          >
            <AgentLogo providerId={agent.providerId} className="size-3" />
          </span>
        ))}
        {compactAgentOverflow > 0 ? (
          <span
            data-compact-agent-overflow
            className="-ml-1 inline-flex h-4 min-w-[17px] shrink-0 items-center justify-center rounded-full border border-border-strong bg-surface-raised px-1 text-[8.5px] font-semibold leading-none tabular-nums text-muted-foreground ring-2 ring-surface"
          >
            +{compactAgentOverflow}
          </span>
        ) : null}
      </span>
    ) : null;

  const compactMetaRow = compact ? (
    <span
      data-compact-meta
      className="flex min-w-0 items-center gap-1 pr-1 pl-3.5 text-[10px] leading-[14px] text-muted-foreground"
    >
      <span
        data-compact-project
        className="max-w-[46%] shrink-0 truncate text-muted-foreground/70"
        title={projectName}
      >
        {projectName}
      </span>
      <span aria-hidden="true" className="shrink-0 text-muted-foreground/45">
        ·
      </span>
      {effectiveBranchRaw ? (
        <span
          data-compact-branch
          className="min-w-0 flex-1 truncate font-mono text-[9.5px]"
          title={effectiveBranchRaw}
        >
          {effectiveBranchRaw}
        </span>
      ) : (
        <span
          data-compact-branch
          className="min-w-0 flex-1 truncate italic text-muted-foreground/55"
        >
          {t("No branch")}
        </span>
      )}
    </span>
  ) : null;

  return (
    <PreviewCard
      content={previewContent}
      disabled={
        editing || confirmingDelete || menuOpen || peekOpen || previewDisabled
      }
    >
      <article
        data-thread-card
        data-thread-id={thread.thread_id}
        data-project-id={projectId}
        data-status-dot={effectiveStatusDot}
        data-archived={archived ? "true" : undefined}
        data-pinned={pinned ? "true" : undefined}
        data-selected={multiSelected ? "true" : undefined}
        aria-label={title}
        aria-current={selected ? "true" : undefined}
        draggable
        onDragStart={(event) => onDragStart?.(thread, event)}
        onClick={(event) => {
          // A modified click inside the peek popover belongs to the popover.
          if (
            event.target instanceof Element &&
            event.target.closest('[data-testid="thread-error-peek"]')
          ) {
            return;
          }
          if (event.metaKey || event.ctrlKey || event.shiftKey) {
            onRowClick?.(thread, event);
            return;
          }
          // Secondary rows of the card keep the whole surface selectable while
          // leaving the copy and overlay controls to their own handlers.
          if (
            event.target instanceof Element &&
            !event.target.closest("button, a, input, [role='menuitem']")
          ) {
            onSelect?.(thread.thread_id, projectId);
          }
        }}
        onKeyDown={(event) => {
          if (event.key !== "Enter" && event.key !== " ") {
            return;
          }
          if (event.metaKey || event.ctrlKey || event.shiftKey) {
            event.preventDefault();
            onRowClick?.(thread, event);
          }
        }}
        onContextMenu={(event) => onContextMenu?.(thread, event)}
        className={cn(
          "group relative mx-1 rounded-xl border border-transparent transition-colors",
          editing ? "cursor-text" : "cursor-pointer",
          multiSelected
            ? "bg-accent/15 ring-1 ring-inset ring-accent/40"
            : selected
              ? "border-foreground/10 bg-foreground/[0.075]"
              : "hover:bg-foreground/[0.035]",
        )}
      >
        {editing ? (
          <div className="flex flex-col gap-1.5 px-2.5 py-2">
            {compact ? null : headerMetaRow}
            <form onSubmit={submitRename}>
              <input
                ref={renameInputRef}
                aria-label={t("Thread title")}
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Escape") {
                    event.preventDefault();
                    setEditing(false);
                  }
                }}
                className={cn(
                  "w-full rounded-sm border border-border bg-surface-raised px-1.5 py-0.5 text-[13px] font-medium text-foreground",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                )}
              />
            </form>
          </div>
        ) : compact ? (
          <button
            type="button"
            aria-label={title}
            onClick={() => onSelect?.(thread.thread_id, projectId)}
            className={cn(
              "flex w-full flex-col rounded-xl px-2.5 pt-1.5 pb-1.5 text-left",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          >
            <span className="flex w-full items-center gap-1.5">
              <span className="flex w-2 shrink-0 items-center justify-center">
                {leadingStatus}
              </span>
              <span className="flex min-w-0 flex-1 items-center gap-1.5">
                <span
                  className={cn(
                    "min-w-0 truncate text-[12px] font-medium leading-[18px]",
                    selected
                      ? "font-semibold text-foreground"
                      : "text-foreground/90",
                  )}
                >
                  {title}
                </span>
                {unreadDot}
              </span>
              {mark !== null && showsLeadingStatusDot ? (
                <CardMarkChip
                  mark={mark}
                  queuedCount={queuedCount}
                  targetBranch={mergeConflict?.target_branch ?? ""}
                />
              ) : null}
              {compactAgentStack}
              {pinned ? (
                <Pin
                  aria-hidden="true"
                  data-thread-marker="pinned"
                  className="size-3 shrink-0 text-muted-foreground/75"
                />
              ) : null}
              {activity ? (
                <span
                  data-compact-time
                  className="shrink-0 text-[9.5px] font-medium leading-none tabular-nums text-muted-foreground/70"
                  title={new Date(thread.updated_at).toLocaleString()}
                >
                  {activity}
                </span>
              ) : null}
            </span>
            {compactMetaRow}
          </button>
        ) : (
          <>
            <button
              type="button"
              aria-label={title}
              onClick={() => onSelect?.(thread.thread_id, projectId)}
              className={cn(
                "flex w-full flex-col rounded-xl px-2.5 pt-2 text-left",
                "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
              )}
            >
              {headerMetaRow}
              <span className="flex w-full items-center gap-1.5">
                <span className="flex w-2 shrink-0 items-center justify-center">
                  {leadingStatus}
                </span>
                <span className="flex min-w-0 flex-1 items-center gap-1.5">
                  <span
                    className={cn(
                      "min-w-0 truncate text-[12.5px] font-medium leading-snug",
                      selected
                        ? "font-semibold text-foreground"
                        : "text-foreground/90",
                    )}
                  >
                    {title}
                  </span>
                  {unreadDot}
                </span>
                {mark !== null && showsLeadingStatusDot ? (
                  <CardMarkChip
                    mark={mark}
                    queuedCount={queuedCount}
                    targetBranch={mergeConflict?.target_branch ?? ""}
                  />
                ) : null}
                {multiAvatars}
                {pinned ? (
                  <Pin
                    aria-hidden="true"
                    data-thread-marker="pinned"
                    className="size-3 shrink-0 text-muted-foreground/75"
                  />
                ) : null}
              </span>
            </button>
            <div className="flex items-center gap-1 pr-2.5 pl-[31px] text-[11px] leading-snug text-muted-foreground">
              {effectiveBranchRaw ? (
                <>
                  <span
                    className="min-w-0 flex-1 truncate"
                    title={effectiveBranchRaw}
                  >
                    {effectiveBranchRaw}
                  </span>
                  <button
                    type="button"
                    aria-label={t("Copy branch name")}
                    title={t("Copy branch name")}
                    onClick={(event) => {
                      event.stopPropagation();
                      void copyValue("branch_name");
                    }}
                    className="inline-flex size-[18px] shrink-0 items-center justify-center rounded text-muted-foreground/60 opacity-0 transition-opacity group-hover:opacity-90 focus-visible:opacity-100 group-focus-within:opacity-90 hover:bg-foreground/10 hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    <Copy aria-hidden="true" className="size-3" />
                  </button>
                </>
              ) : (
                <span className="min-w-0 flex-1 truncate italic text-muted-foreground/60">
                  {t("No branch")}
                </span>
              )}
            </div>
            <div
              data-agent-lines
              className="flex flex-col gap-1 px-2.5 pt-1 pb-2 pl-[31px]"
            >
              {agentTeamWorkers && agentTeamWorkers.length > 0 ? (
                <div
                  data-agent-team-agent-lines
                  className="flex flex-col gap-1"
                >
                  <span
                    data-agent-team-agent-line="main"
                    data-agent-line={thread.provider}
                    className="flex min-h-[18px] w-full items-center gap-1.5 text-[10.5px] leading-snug text-muted-foreground"
                  >
                    <StatusIcon
                      kind={previewStatusIcon}
                      size="xs"
                      label={previewStatusLabel}
                    />
                    <AgentLogo
                      providerId={thread.provider}
                      className="size-3.5 shrink-0 text-foreground/75"
                    />
                    <span className="min-w-0 flex-1 truncate text-[11px] font-medium text-foreground/85">
                      {title}
                    </span>
                    <span className="shrink-0 text-[10px] font-medium text-muted-foreground/70 tabular-nums">
                      {[
                        thread.team_mode === "orchestrator"
                          ? "Orchestrator"
                          : modelLabel?.trim() ||
                            providerDisplayName(thread.provider),
                        activity,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  </span>
                  {agentTeamWorkers.map((run) => {
                    const runStatus = agentTeamStatusMeta(run.status);
                    const waiting = workerWaitingDecision(run);
                    const runTitle =
                      run.title.trim() ||
                      run.agent_id ||
                      providerDisplayName(run.provider);
                    const handle = workerDisplayHandle(run);
                    const meta = workerCompactStatus(run, t);
                    return (
                      <button
                        key={run.worker_id}
                        type="button"
                        data-agent-team-agent-line={run.worker_id}
                        data-agent-team-worker-id={run.worker_id}
                        data-agent-team-worker-status={run.status}
                        title={runTitle}
                        onClick={(event) => {
                          event.stopPropagation();
                          onOpenAgentTeamRun?.(
                            thread.thread_id,
                            run.worker_id,
                            runTitle,
                          );
                        }}
                        className={cn(
                          "flex min-h-[18px] w-full cursor-pointer items-center gap-1.5 rounded-sm text-left text-[10.5px] leading-snug text-muted-foreground transition-colors hover:bg-foreground/[0.045] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                          waiting && "text-warning",
                        )}
                      >
                        <StatusIcon
                          kind={runStatus.kind}
                          size="xs"
                          label={t(runStatus.label)}
                          data-running-marker={
                            run.status === "queued" ||
                            run.status === "preparing" ||
                            run.status === "running"
                              ? ""
                              : undefined
                          }
                        />
                        <AgentLogo
                          providerId={run.provider}
                          className="size-3.5 shrink-0 text-foreground/75"
                        />
                        <span
                          className={cn(
                            "min-w-0 flex-1 truncate font-mono text-[11px] font-medium",
                            waiting ? "text-warning" : "text-foreground/85",
                          )}
                        >
                          {handle}
                        </span>
                        <span
                          className={cn(
                            "shrink-0 text-[10px] font-medium tabular-nums",
                            waiting
                              ? "text-warning"
                              : "text-muted-foreground/70",
                          )}
                          title={run.model}
                        >
                          {meta}
                        </span>
                      </button>
                    );
                  })}
                </div>
              ) : (
                agents.map((agent, index) => {
                  const last = index === agents.length - 1;
                  const showTime = last && activity;
                  return (
                    <span
                      key={agent.providerId}
                      data-agent-line={agent.providerId}
                      className="flex min-h-[18px] w-full items-center gap-1.5 text-[10.5px] leading-snug text-muted-foreground"
                    >
                      <AgentLogo
                        providerId={agent.providerId}
                        className="size-3.5 shrink-0 text-foreground/75"
                      />
                      <span className="min-w-0 flex-1 truncate">
                        {agent.modelLabel || agent.displayName}
                      </span>
                      {multiAgent ? (
                        <span className="shrink-0 text-[9.5px] font-medium text-muted-foreground/70">
                          {agent.displayName}
                          {showTime ? (
                            <span
                              title={new Date(
                                thread.updated_at,
                              ).toLocaleString()}
                            >
                              {" · "}
                              {activity}
                            </span>
                          ) : null}
                        </span>
                      ) : showTime ? (
                        <span
                          className="shrink-0 text-[10px] font-medium text-muted-foreground/70 tabular-nums"
                          title={new Date(thread.updated_at).toLocaleString()}
                        >
                          {activity}
                        </span>
                      ) : null}
                    </span>
                  );
                })
              )}
            </div>
          </>
        )}

        {canPeekError && errorHint ? (
          <button
            ref={errorDotRef}
            type="button"
            aria-label={t("View failure reason")}
            title={t("View failure reason")}
            data-testid="thread-error-dot"
            data-status-signal={effectiveStatusDot}
            aria-expanded={peekOpen}
            onClick={(event) => {
              event.stopPropagation();
              setPeekOpen((open) => !open);
            }}
            className={cn(
              "absolute z-10 inline-flex items-center justify-center rounded-full",
              "left-[7px]",
              hideProjectBadge || compact ? "top-[9px]" : "top-[29px]",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          >
            <StatusIcon kind="failed" />
          </button>
        ) : null}

        {canPeekError && errorHint ? (
          <ThreadErrorPeek
            open={peekOpen}
            threadTitle={title}
            hint={errorHint}
            triggerRef={errorDotRef}
            onClose={() => setPeekOpen(false)}
            onEnter={() => {
              setPeekOpen(false);
              onSelect?.(thread.thread_id, projectId);
            }}
          />
        ) : null}

        {editing ? null : (
          <div
            className={cn(
              "pointer-events-none absolute top-1.5 right-2 flex items-center gap-1 rounded-md px-1 py-0.5 opacity-0 transition-opacity",
              selected
                ? "bg-surface-muted/95"
                : "bg-surface-muted/90 group-hover:bg-surface-muted/95",
              menuOpen
                ? "pointer-events-auto opacity-100"
                : "group-hover:pointer-events-auto group-hover:opacity-100 group-focus-within:pointer-events-auto group-focus-within:opacity-100",
            )}
          >
            {archived ? (
              <button
                type="button"
                aria-label={t("Unarchive thread")}
                title={t("Unarchive thread")}
                onClick={(event) => {
                  event.stopPropagation();
                  onUnarchive?.(thread.thread_id);
                }}
                className={cn(
                  "inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                  "hover:bg-surface-raised hover:text-foreground",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                )}
              >
                <ArchiveRestore aria-hidden="true" className="size-3.5" />
              </button>
            ) : (
              <button
                type="button"
                aria-label={t("Archive thread")}
                title={t("Archive thread")}
                onClick={(event) => {
                  event.stopPropagation();
                  onArchive?.(thread.thread_id);
                }}
                className={cn(
                  "inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                  "hover:bg-surface-raised hover:text-foreground",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                )}
              >
                <Archive aria-hidden="true" className="size-3.5" />
              </button>
            )}
            <ThreadActionsMenu
              archived={archived}
              pinned={pinned}
              branchName={effectiveBranchRaw}
              mergeConflict={mergeConflict !== null}
              onPin={() => onPin?.(thread.thread_id)}
              onUnpin={() => onUnpin?.(thread.thread_id)}
              onRename={beginRename}
              onFork={onFork ? () => onFork(thread.thread_id) : undefined}
              onDismissMergeConflict={
                onDismissMergeConflict
                  ? () => onDismissMergeConflict(thread.thread_id)
                  : undefined
              }
              onCopy={(target) => void copyValue(target)}
              onArchive={() => onArchive?.(thread.thread_id)}
              onUnarchive={() => onUnarchive?.(thread.thread_id)}
              onCleanupArchived={
                onCleanupArchived
                  ? () => onCleanupArchived(thread.thread_id)
                  : undefined
              }
              onDelete={() => setConfirmingDelete(true)}
              pluginCommands={pluginCommands}
              onPluginCommand={
                onPluginCommand
                  ? (entry) =>
                      onPluginCommand(
                        entry.plugin.qualified_key,
                        entry.command.id,
                      )
                  : undefined
              }
              onOpenChange={setMenuOpen}
            />
          </div>
        )}

        {copyError ? (
          <p role="alert" className="px-2.5 pb-1.5 text-[11px] text-danger">
            {copyError}
          </p>
        ) : null}

        <Dialog
          open={confirmingDelete}
          onOpenChange={(open) => {
            if (!open) {
              setConfirmingDelete(false);
            }
          }}
          title={t("Delete thread")}
          description={t(
            'Delete "{title}" and its turns? This cannot be undone.',
            { title },
          )}
        >
          <div className="flex justify-end gap-2">
            <Button
              variant="outline"
              size="sm"
              onClick={() => setConfirmingDelete(false)}
            >
              {t("Cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              onClick={() => {
                setConfirmingDelete(false);
                onDelete?.(thread.thread_id);
              }}
            >
              {t("Delete thread")}
            </Button>
          </div>
        </Dialog>
      </article>
    </PreviewCard>
  );
}
