import type { Thread } from "@braid/protocol-ts";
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
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { PreviewCard } from "@/components/ui/preview-card";
import { cn } from "@/lib/utils";
import { RunningPulse } from "./RunningPulse";
import { ThreadActionsMenu, type ThreadCopyTarget } from "./ThreadActionsMenu";
import { ProjectBadge, threadStatusLabel } from "./thread-card-meta";
import type { StatusDot } from "./thread-sections";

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

type RunState = "waiting_approval" | "interrupted" | "done";

const RUN_STATE_LABELS: Record<RunState, string> = {
  waiting_approval: "Waiting approval",
  interrupted: "Interrupted",
  done: "Done",
};

/**
 * Compact run-state chip: an orange clock while the host waits for an approval
 * answer, a muted pause mark for a run a host restart ended, and a green check
 * once a finished run has not been opened yet.
 */
function RunStateChip({ state }: { state: RunState }) {
  const done = state === "done";
  const interrupted = state === "interrupted";
  const Icon = done ? Check : interrupted ? CirclePause : Clock;
  return (
    <span
      data-thread-run-state={state}
      title={
        done
          ? "Run finished"
          : interrupted
            ? "Host restarted during this run"
            : "Waiting for approval"
      }
      className={cn(
        "inline-flex shrink-0 items-center gap-0.5 rounded-sm px-1 py-0.5 text-[10px] font-medium leading-none",
        done
          ? "bg-success-surface text-success"
          : interrupted
            ? "bg-surface-raised text-muted-foreground"
            : "bg-warning-surface text-warning",
      )}
    >
      <Icon aria-hidden="true" className="size-3" />
      <span>{RUN_STATE_LABELS[state]}</span>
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
): string {
  if (!Number.isFinite(updatedAt) || updatedAt <= 0) {
    return "";
  }
  const diff = nowMs - updatedAt;
  if (diff < MINUTE_MS) {
    return "now";
  }
  if (diff < HOUR_MS) {
    return `${Math.floor(diff / MINUTE_MS)}m`;
  }
  if (diff < DAY_MS) {
    return `${Math.floor(diff / HOUR_MS)}h`;
  }
  if (diff < 7 * DAY_MS) {
    return `${Math.floor(diff / DAY_MS)}d`;
  }
  const updated = new Date(updatedAt);
  const now = new Date(nowMs);
  const label = `${MONTHS[updated.getMonth()]} ${updated.getDate()}`;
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
  /** Host name displayed in the card footer and hover detail card. */
  hostName?: string;
  /** Workspace or project branch shown in the hover detail card. */
  branchName?: string | null;
  /** Human-readable model label shown in the hover detail card. */
  modelLabel?: string;
  /** Human-readable reasoning effort shown on its own row in the hover detail card. */
  reasoningEffortLabel?: string;
  /** Hides the redundant top project row when rendered under a project header. */
  hideProjectBadge?: boolean;
  /** Renders the archived one-row card: title and agent marks only. */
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
  /** Whether the sidebar classifies the row as snoozed right now. */
  snoozed?: boolean;
  statusDot?: StatusDot;
  /** Whether the thread's finished run has not been opened yet. */
  done?: boolean;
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
  onSnooze?: (threadId: string) => void;
  onArchive?: (threadId: string) => void;
  onUnarchive?: (threadId: string) => void;
  onRename?: (threadId: string, title: string) => void;
  onDelete?: (threadId: string) => void;
};

/**
 * One sidebar conversation card. Three rows frame the project identity and
 * quick actions, the conversation subject, and the host with provider marks;
 * the compact archived variant keeps only the subject and agent marks. Hovering
 * reveals a floating detail card to the right with full metadata.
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
  snoozed: snoozedOverride,
  statusDot = "none",
  done = false,
  renameRequest,
  onSelect,
  onRowClick,
  onContextMenu,
  onDragStart,
  onPin,
  onUnpin,
  onSnooze,
  onArchive,
  onUnarchive,
  onRename,
  onDelete,
}: ThreadRowProps) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [copyError, setCopyError] = useState<string | null>(null);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const seenRenameRequest = useRef(renameRequest);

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
    setDraft(thread.title.trim() || "New thread");
    setEditing(true);
  }, [renameRequest, thread.title]);

  const title = thread.title.trim() || "New thread";
  const archived =
    thread.archived_at !== null && thread.archived_at !== undefined;
  const snoozed =
    snoozedOverride ??
    (thread.snoozed_until !== null &&
      thread.snoozed_until !== undefined &&
      thread.snoozed_until > nowMs);
  const pinned = thread.pinned_at !== null && thread.pinned_at !== undefined;
  const activity =
    thread.updated_at < MIN_ACTIVITY_MS
      ? ""
      : formatRelativeActivity(thread.updated_at, nowMs);
  const hostLabel = hostName?.trim() || "This host";
  const effectiveBranch = branchName?.trim() || null;
  const effectiveReasoningEffort = reasoningEffortLabel?.trim() || null;
  const showHandoffMark =
    Boolean(handedOffFromProvider) && handedOffFromProvider !== thread.provider;
  const runState: RunState | null =
    thread.status === "waiting_approval"
      ? "waiting_approval"
      : thread.status === "interrupted"
        ? "interrupted"
        : done && thread.status === "idle"
          ? "done"
          : null;
  const showStatusInPreview = thread.status !== "idle" || runState === "done";
  // A running row pulses instead of painting a static accent dot.
  const statusSignal =
    statusDot === "none" ? null : statusDot === "accent" ? (
      <RunningPulse />
    ) : (
      <span
        aria-hidden="true"
        data-status-signal={statusDot}
        className={cn("size-1.5 shrink-0 rounded-full", DOT_CLASS[statusDot])}
      />
    );

  const beginRename = () => {
    setDraft(title);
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
    const value =
      target === "thread_name"
        ? title
        : target === "thread_id"
          ? thread.thread_id
          : target === "project_name"
            ? projectName
            : projectPath;
    try {
      await navigator.clipboard.writeText(value);
      setCopyError(null);
    } catch {
      setCopyError("Could not copy the thread details to the clipboard.");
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
          <dt className="sr-only">Project</dt>
          <ProjectBadge projectId={projectId} projectName={projectName} />
          <dd className="min-w-0 truncate">{projectName}</dd>
        </div>
        <div className="flex items-center gap-2">
          <dt className="sr-only">Host</dt>
          <Laptop aria-hidden="true" className="size-3.5 shrink-0" />
          <dd className="min-w-0 truncate">{hostLabel}</dd>
        </div>
        {effectiveBranch ? (
          <div data-preview-field="branch" className="flex items-center gap-2">
            <dt className="sr-only">Branch</dt>
            <GitBranch aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">{effectiveBranch}</dd>
          </div>
        ) : null}
        {modelLabel ? (
          <div data-preview-field="model" className="flex items-center gap-2">
            <dt className="sr-only">Model</dt>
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
            <dt className="sr-only">Reasoning effort</dt>
            <Brain aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">{effectiveReasoningEffort}</dd>
          </div>
        ) : null}
        {handedOffFromLabel ? (
          <div className="flex items-center gap-2">
            <dt className="sr-only">Handoff</dt>
            <ArrowLeftRight aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">
              Handed off from {handedOffFromLabel}
            </dd>
          </div>
        ) : null}
        {thread.forked_from_thread_id ? (
          <div className="flex items-center gap-2">
            <dt className="sr-only">Fork</dt>
            <GitFork aria-hidden="true" className="size-3.5 shrink-0" />
            <dd className="min-w-0 truncate">
              Forked from {forkSourceTitle?.trim() || "previous thread"}
            </dd>
          </div>
        ) : null}
        {showStatusInPreview ? (
          <div className="flex items-center gap-2">
            <dt className="sr-only">Status</dt>
            {statusDot === "accent" ? (
              <RunningPulse className="mx-1" />
            ) : (
              <span
                aria-hidden="true"
                className={cn(
                  "mx-1 size-1.5 shrink-0 rounded-full",
                  statusDot === "none"
                    ? "bg-muted-foreground"
                    : DOT_CLASS[statusDot],
                )}
              />
            )}
            <dd className="min-w-0 truncate">
              {runState === "done" ? "Done" : threadStatusLabel(thread.status)}
            </dd>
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
      {snoozed ? (
        <span
          data-thread-marker="snoozed"
          className="shrink-0 rounded-sm bg-surface-raised px-1 py-0.5 text-[10px] leading-none text-muted-foreground"
        >
          Snoozed
        </span>
      ) : null}
      {runState === null ? null : <RunStateChip state={runState} />}
      {runState === null && activity ? (
        <span
          className="shrink-0 text-[11px] leading-none tabular-nums text-muted-foreground/80"
          title={new Date(thread.updated_at).toLocaleString()}
        >
          {activity}
        </span>
      ) : null}
    </div>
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
    <span className="flex shrink-0 items-center gap-1 text-foreground/70">
      {showHandoffMark && handedOffFromProvider ? (
        <AgentLogo providerId={handedOffFromProvider} className="size-3.5" />
      ) : null}
      <AgentLogo providerId={thread.provider} className="size-3.5" />
    </span>
  );

  const footerRow = (
    <div className="flex w-full items-center justify-between gap-2">
      <span
        data-thread-host
        className="flex min-w-0 items-center gap-1.5 text-[11px] leading-none text-muted-foreground/80"
      >
        <Laptop aria-hidden="true" className="size-3 shrink-0 opacity-80" />
        <span className="min-w-0 truncate">{hostLabel}</span>
      </span>
      {agentMarks}
    </div>
  );

  return (
    <PreviewCard
      content={previewContent}
      disabled={editing || confirmingDelete || menuOpen || previewDisabled}
    >
      <article
        data-thread-card
        data-thread-id={thread.thread_id}
        data-project-id={projectId}
        data-status-dot={statusDot}
        data-archived={archived ? "true" : undefined}
        data-snoozed={snoozed ? "true" : undefined}
        data-pinned={pinned ? "true" : undefined}
        data-selected={multiSelected ? "true" : undefined}
        aria-label={title}
        aria-current={selected ? "true" : undefined}
        draggable
        onDragStart={(event) => onDragStart?.(thread, event)}
        onClick={(event) => {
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
            ? "bg-accent/15 ring-1 ring-accent/40"
            : selected
              ? "bg-surface-muted/90"
              : "hover:bg-surface-muted/55",
        )}
      >
        {editing ? (
          <div className="flex flex-col gap-1.5 px-2.5 py-2">
            {compact ? null : headerMetaRow}
            <form onSubmit={submitRename}>
              <input
                ref={renameInputRef}
                aria-label="Thread title"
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
            {compact ? null : footerRow}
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
                <span
                  className={cn(
                    "shrink-0 transition-opacity",
                    menuOpen
                      ? "opacity-0"
                      : "group-hover:opacity-0 group-focus-within:opacity-0",
                  )}
                >
                  {agentMarks}
                </span>
              </>
            ) : (
              <>
                {headerMetaRow}
                <div className="flex w-full items-center gap-1.5">
                  {runState === null ? statusSignal : null}
                  <span
                    className={cn(
                      "min-w-0 flex-1 truncate text-[13px] font-medium leading-snug",
                      selected ? "text-foreground" : "text-foreground/90",
                    )}
                  >
                    {title}
                  </span>
                  {hideProjectBadge ? trailingMeta : null}
                </div>
                {footerRow}
              </>
            )}
          </button>
        )}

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
                aria-label="Unarchive thread"
                title="Unarchive thread"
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
              <>
                <button
                  type="button"
                  aria-label="Snooze thread"
                  title="Snooze thread"
                  onClick={(event) => {
                    event.stopPropagation();
                    onSnooze?.(thread.thread_id);
                  }}
                  className={cn(
                    "inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                    "hover:bg-surface-raised hover:text-foreground",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  )}
                >
                  <Clock aria-hidden="true" className="size-3.5" />
                </button>
                <button
                  type="button"
                  aria-label="Archive thread"
                  title="Archive thread"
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
              </>
            )}
            <ThreadActionsMenu
              archived={archived}
              pinned={pinned}
              onPin={() => onPin?.(thread.thread_id)}
              onUnpin={() => onUnpin?.(thread.thread_id)}
              onRename={beginRename}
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
          title="Delete thread"
          description={`Delete "${title}" and its turns? This cannot be undone.`}
        >
          <div className="flex justify-end gap-2">
            <Button
              variant="outline"
              size="sm"
              onClick={() => setConfirmingDelete(false)}
            >
              Cancel
            </Button>
            <Button
              variant="danger"
              size="sm"
              onClick={() => {
                setConfirmingDelete(false);
                onDelete?.(thread.thread_id);
              }}
            >
              Delete thread
            </Button>
          </div>
        </Dialog>
      </article>
    </PreviewCard>
  );
}
