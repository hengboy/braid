import type { MergeConflict, Thread } from "@braid/protocol-ts";
import {
  Archive,
  ArchiveRestore,
  ArrowLeftRight,
  Brain,
  Check,
  CirclePause,
  Clock,
  GitBranch,
  GitFork,
  GitMerge,
  Laptop,
  ListOrdered,
  PenLine,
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
import { RunningActivity } from "@/components/agentic/running-activity";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { PreviewCard } from "@/components/ui/preview-card";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  ThreadActionsMenu,
  type ThreadCopyTarget,
  threadCopyValue,
} from "./ThreadActionsMenu";
import { type ThreadErrorHint, ThreadErrorPeek } from "./ThreadErrorPeek";
import { ProjectBadge, threadStatusLabel } from "./thread-card-meta";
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

const DOT_CLASS: Record<Exclude<StatusDot, "none">, string> = {
  danger: "bg-danger",
  warning: "bg-warning",
  accent: "bg-accent",
};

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
  conflict: "bg-danger-surface text-danger",
  waiting_approval: "bg-warning-surface text-warning",
  queued: "bg-accent/15 text-accent",
  draft: "bg-surface-raised text-muted-foreground",
  done: "bg-success-surface text-success",
  interrupted: "bg-surface-raised text-muted-foreground",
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
 * Compact card mark: a red merge conflict, an orange clock while the host waits
 * for an approval, an accent queue count, a neutral unsent draft, a green check
 * once a finished run has not been opened yet, and a muted pause mark for a run
 * a host restart ended.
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
  const Icon =
    mark === "conflict"
      ? GitMerge
      : mark === "waiting_approval"
        ? Clock
        : mark === "queued"
          ? ListOrdered
          : mark === "draft"
            ? PenLine
            : mark === "done"
              ? Check
              : CirclePause;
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
        "inline-flex shrink-0 items-center gap-0.5 rounded-sm px-1 py-0.5 text-[10px] font-medium leading-none",
        MARK_TONES[mark],
      )}
    >
      <Icon aria-hidden="true" className="size-3" />
      <span>{cardMarkLabel(mark, queuedCount, t)}</span>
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

export type ThreadRowProps = {
  thread: Thread;
  /** Project the thread belongs to; supplies its badge, label and copy values. */
  projectId: string;
  projectName: string;
  projectPath: string;
  /** Host name displayed in the hover detail card. */
  hostName?: string;
  /** Workspace or project branch shown in the hover detail card. */
  branchName?: string | null;
  /** Human-readable model label shown in the hover detail card. */
  modelLabel?: string;
  /** Human-readable reasoning effort shown on its own row in the hover detail card. */
  reasoningEffortLabel?: string;
  /** Hides the redundant top project row when rendered under a project header. */
  hideProjectBadge?: boolean;
  /** Renders the archived one-row card: title, running mark and agent marks. */
  compact?: boolean;
  /** Previous provider id when a handoff activity has been observed. */
  handedOffFromProvider?: string | null;
  /** Human-readable previous provider name for the hover detail card. */
  handedOffFromLabel?: string | null;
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
  /** Whether the thread still has a running background task after its turn ended. */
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
  onRename?: (threadId: string, title: string) => void;
  onFork?: (threadId: string) => void;
  onDismissMergeConflict?: (threadId: string) => void;
  onDelete?: (threadId: string) => void;
};

/**
 * One sidebar conversation card. Two rows frame the project identity and quick
 * actions, then the conversation subject with provider marks; the compact
 * archived variant keeps only the subject, an in-flight running mark and the
 * agent marks. Hovering reveals a floating detail card to the right with full
 * metadata, including the host.
 */
export function ThreadRow({
  thread,
  projectId,
  projectName,
  projectPath,
  hostName,
  branchName,
  modelLabel,
  reasoningEffortLabel,
  hideProjectBadge = false,
  compact = false,
  handedOffFromProvider,
  handedOffFromLabel,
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
  onRename,
  onFork,
  onDismissMergeConflict,
  onDelete,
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
  const effectiveBranch = branchName?.trim() || null;
  const effectiveReasoningEffort = reasoningEffortLabel?.trim() || null;
  const showHandoffMark =
    Boolean(handedOffFromProvider) && handedOffFromProvider !== thread.provider;
  const queuedCount = thread.queued_count ?? 0;
  // A turn that went idle while its background tasks keep running stays
  // presented as working on the card, without changing its host status or
  // sidebar group, until the last task ends.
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
  // A queued or drafted conversation may still be working, so those marks keep
  // the breathing dot beside them; every other mark replaces it.
  const showsLeadingStatusDot =
    mark === null || mark === "queued" || mark === "draft";
  // A running row breathes instead of painting a static accent dot.
  const statusSignal =
    effectiveStatusDot === "none" ? null : effectiveStatusDot === "accent" ? (
      <RunningActivity />
    ) : (
      <span
        aria-hidden="true"
        data-status-signal={effectiveStatusDot}
        className={cn(
          "size-1.5 shrink-0 rounded-full",
          DOT_CLASS[effectiveStatusDot],
        )}
      />
    );
  // The error peek renders its dot as a sibling button instead of nesting it
  // inside the card's select button.
  const inlineStatusSignal = canPeekError ? null : statusSignal;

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
      branchName: effectiveBranch,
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
          <ProjectBadge projectId={projectId} projectName={projectName} />
          <dd className="min-w-0 truncate">{projectName}</dd>
        </div>
        <div className="flex items-center gap-2">
          <dt className="sr-only">{t("Host")}</dt>
          <Laptop aria-hidden="true" className="size-3.5 shrink-0" />
          <dd className="min-w-0 truncate">{hostLabel}</dd>
        </div>
        {effectiveBranch ? (
          <div data-preview-field="branch" className="flex items-center gap-2">
            <dt className="sr-only">{t("Branch")}</dt>
            <GitBranch aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">{effectiveBranch}</dd>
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
        {showStatusInPreview ? (
          <div className="flex items-center gap-2">
            <dt className="sr-only">{t("Status")}</dt>
            {effectiveStatusDot === "accent" ? (
              <RunningActivity className="mx-1" />
            ) : (
              <span
                aria-hidden="true"
                className={cn(
                  "mx-1 size-1.5 shrink-0 rounded-full",
                  effectiveStatusDot === "none"
                    ? "bg-muted-foreground"
                    : DOT_CLASS[effectiveStatusDot],
                )}
              />
            )}
            <dd className="min-w-0 truncate">{previewStatusLabel}</dd>
          </div>
        ) : null}
      </dl>
    </div>
  );

  const trailingMeta = (
    <div
      className={cn(
        "flex shrink-0 items-center gap-1.5 transition-opacity",
        menuOpen
          ? "opacity-0"
          : "group-hover:opacity-0 group-focus-within:opacity-0",
      )}
    >
      {pinned ? (
        <Pin
          aria-hidden="true"
          data-thread-marker="pinned"
          className="size-3 shrink-0 text-muted-foreground/75"
        />
      ) : null}
      {mark === null ? null : (
        <CardMarkChip
          mark={mark}
          queuedCount={queuedCount}
          targetBranch={mergeConflict?.target_branch ?? ""}
        />
      )}
      {mark === null && activity ? (
        <span
          className="shrink-0 text-[11px] leading-none tabular-nums text-muted-foreground/80"
          title={new Date(thread.updated_at).toLocaleString()}
        >
          {activity}
        </span>
      ) : null}
    </div>
  );

  // Cards that show a project row keep a leading status slot so the marker
  // aligns with the project badge and titles never shift between run states.
  const leadingStatusSlot = hideProjectBadge ? null : (
    <span
      aria-hidden="true"
      className="flex w-2 shrink-0 items-center justify-center"
    >
      {showsLeadingStatusDot ? inlineStatusSignal : null}
    </span>
  );

  const headerMetaRow = hideProjectBadge ? null : (
    <div className="flex h-5 w-full items-center justify-between gap-2">
      <div className="flex min-w-0 items-center gap-1.5">
        <ProjectBadge projectId={projectId} projectName={projectName} />
        <span className="min-w-0 truncate text-[11px] leading-none text-muted-foreground">
          {projectName}
        </span>
      </div>
      {trailingMeta}
    </div>
  );

  const agentMarks = (
    <span
      className={cn(
        "flex shrink-0 items-center gap-1 text-foreground/70 transition-opacity",
        menuOpen
          ? "opacity-0"
          : "group-hover:opacity-0 group-focus-within:opacity-0",
      )}
    >
      {showHandoffMark && handedOffFromProvider ? (
        <AgentLogo providerId={handedOffFromProvider} className="size-3.5" />
      ) : null}
      <AgentLogo providerId={thread.provider} className="size-3.5" />
    </span>
  );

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
          "group relative rounded-lg transition-colors",
          multiSelected
            ? "bg-accent/15 ring-1 ring-inset ring-accent/40"
            : selected
              ? "bg-surface-raised ring-1 ring-inset ring-border-strong"
              : "hover:bg-surface-muted/55",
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
        ) : (
          <button
            type="button"
            aria-label={title}
            onClick={() => onSelect?.(thread.thread_id, projectId)}
            className={cn(
              "flex w-full rounded-lg text-left",
              compact
                ? "items-center gap-2 px-2.5 py-1.5"
                : "flex-col gap-1.5 px-2.5 py-2",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          >
            {compact ? (
              <>
                <span
                  className={cn(
                    "min-w-0 flex-1 truncate text-[13px] font-medium leading-snug",
                    selected ? "text-foreground" : "text-foreground/90",
                  )}
                >
                  {title}
                </span>
                {/* An archived conversation keeps running, so its compact card
                    still marks the in-flight run instead of hiding it. */}
                {effectiveStatusDot === "accent" ? <RunningActivity /> : null}
                {agentMarks}
              </>
            ) : (
              <>
                {headerMetaRow}
                <div className="relative flex w-full items-center gap-1.5">
                  {hideProjectBadge &&
                  showsLeadingStatusDot &&
                  inlineStatusSignal ? (
                    <span className="absolute top-1/2 -left-2.5 flex w-2 -translate-y-1/2 justify-center">
                      {inlineStatusSignal}
                    </span>
                  ) : null}
                  {leadingStatusSlot}
                  <span
                    className={cn(
                      "min-w-0 flex-1 truncate text-[13px] font-medium leading-snug",
                      selected ? "text-foreground" : "text-foreground/90",
                    )}
                  >
                    {title}
                  </span>
                  {hideProjectBadge ? trailingMeta : null}
                  {agentMarks}
                </div>
              </>
            )}
          </button>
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
              "absolute z-10 flex size-2 items-center justify-center rounded-full",
              hideProjectBadge
                ? "top-1/2 left-0 -translate-y-1/2"
                : "bottom-[13px] left-2.5",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          >
            <span
              aria-hidden="true"
              className="size-1.5 rounded-full bg-danger"
            />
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
              branchName={effectiveBranch}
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
              onDelete={() => setConfirmingDelete(true)}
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
