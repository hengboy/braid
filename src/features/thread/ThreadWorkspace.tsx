import {
  type ComposerDefaultPreferences,
  type FavoriteModelPreference,
  type FollowUpBehavior,
  NO_PROJECT_ID,
} from "@braid/client-runtime";
import type {
  Activity,
  AgentExtensionList,
  Approval,
  ApprovalDecision,
  AttachmentInfo,
  HostDescriptor,
  Project,
  PullRequestRecord,
  PullRequestState,
  SubagentItem,
  SubagentSummary,
  Thread,
  ThreadStatus,
  Turn,
  TurnHotSnapshot,
  Workspace,
} from "@braid/protocol-ts";
import { Folder, GitBranch, GitFork, PanelRight, Pencil } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { approvalFailureMessage } from "@/components/agentic/approval-card";
import { PendingQuestionPanel } from "@/components/agentic/pending-question-panel";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { isHttpUrl } from "@/lib/url";
import { Composer, type ComposerDraft, type ContextChip } from "./Composer";
import { resolveComposerDefaults } from "./composerDefaults";
import { QueueBar } from "./QueueBar";
import { SubagentPanel } from "./SubagentPanel";
import { ThreadNow } from "./ThreadNow";
import { type StatusDot, statusDot } from "./thread-sections";
import { VirtualTimeline } from "./VirtualTimeline";

export type ThreadWorkspaceProps = {
  descriptor?: HostDescriptor;
  thread?: Thread;
  turns: Turn[];
  queuedTurns: Turn[];
  approvals: Approval[];
  hot?: TurnHotSnapshot;
  activeTurn?: Turn;
  followUpBehavior: FollowUpBehavior;
  onFollowUpChange: (behavior: FollowUpBehavior) => void;
  onComposerSubmit: (
    draft: ComposerDraft,
  ) => void | boolean | Promise<void | boolean>;
  onCommand: (command: Record<string, unknown>) => unknown;
  onGetBlob: (sha256: string) => Promise<Blob>;
  /** Reads one file of the selected thread's workspace as raw bytes. */
  onGetWorkspaceFile?: (workspaceId: string, path: string) => Promise<Blob>;
  /** Workspace of the selected thread, when the host reported one. */
  workspace?: Workspace | null;
  /** Current branch of the draft's target project before a thread binds one. */
  draftBranch?: string;
  /** Whether the target project is a Git repository the host can isolate worktrees from. */
  repositoryAvailable?: boolean;
  /** Whether this thread solely owns an active isolated worktree. */
  workspaceExclusive?: boolean;
  /** Committed warning activities of the selected thread. */
  activities?: Activity[];
  /** Child runs the selected thread launched. */
  subagents?: SubagentSummary[];
  /** Ordered child evidence already read for each run. */
  subagentItemsByRun?: Record<string, SubagentItem[]>;
  /** Runs completed while the parent timeline was visible. */
  subagentCompletions?: SubagentSummary[];
  /** Reads one child run's ordered history and applies it to the store. */
  onLoadSubagentHistory?: (
    threadId: string,
    subagentId: string,
  ) => Promise<unknown>;
  attachments?: AttachmentInfo[];
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  contextChips?: ContextChip[];
  /** Lists the skills and commands the selected agent loads for this project. */
  onLoadAgentExtensions?: (providerId: string) => Promise<AgentExtensionList>;
  reviewOpen: boolean;
  onToggleReview: () => void;
  /** Display name of the thread's project, shown in the workspace breadcrumb. */
  projectName?: string;
  /** Known hosts for the composer context control. */
  hosts?: { hostId: string; displayName: string }[];
  activeHostId?: string;
  onSelectHost?: (hostId: string) => void;
  /** Desktop management path: the composer Host trigger opens the panel. */
  onToggleHosts?: () => void;
  /** Whether the composer host switcher panel is open. */
  hostsOpen?: boolean;
  /** Closes the composer host switcher panel. */
  onCloseHosts?: () => void;
  /** Mounted host switcher panel rendered above the composer Host trigger. */
  hostSwitcher?: ReactNode;
  /** Pending approvals across every connected host, shown on the trigger. */
  pendingApprovals?: number;
  /** Reserves the macOS overlay title bar row and drag region on the top bar. */
  macTitlebar?: boolean;
  /** Known projects and the selected one for the composer context control. */
  projects?: Project[];
  selectedProjectId?: string | null;
  onSelectProject?: (projectId: string) => void;
  /**
   * Ensures the hidden "No Project" scratch space exists. It may be async; a
   * caller that starts a thread there awaits it first, and a resolved `false`
   * means the space is not usable, so no thread should be created in it.
   */
  onSelectNoProject?: () => Promise<unknown> | void;
  /** Opens the project registration flow for the composer control. */
  onNewProject?: () => void;
  /**
   * Starts a thread in the pending target. An explicit project id overrides the
   * pending target so the hidden No Project start cannot race a selection
   * update.
   */
  onStartThread?: (
    mode: "auto" | "worktree" | "main",
    projectId?: string,
  ) => void;
  /** Persisted favorite model pairs forwarded to the composer cascade. */
  favoriteModels?: FavoriteModelPreference[];
  onToggleFavoriteModel?: (providerId: string, modelId: string) => void;
  /** Asks the host for a current provider catalog when a picker opens. */
  onRefreshProviders?: () => void;
  /** Known pull request stacks per thread id; absent or empty stays silent. */
  pullRequestsByThread?: Record<string, PullRequestRecord[]>;
  /** Requests a manual PR re-sync for the given thread. */
  onRefreshPullRequests?: (threadId: string) => void;
  /** Renames the thread; the header edits the title inline when supplied. */
  onRenameThread?: (threadId: string, title: string) => void;
  /** Opens the review drawer focused on one changed file path. */
  onOpenDiff?: (path: string) => void;
  /** Opens the review drawer's Terminal tab on one running setup PTY. */
  onOpenTerminal?: (sessionId: string) => void;
  /** Closes the running worktree setup action's PTY session. */
  onCloseTerminal?: (sessionId: string) => void;
  /** Streams a retained setup PTY's tail; returns its cleanup. */
  onWatchSetupTail?: (
    sessionId: string,
    onChunk: (text: string) => void,
  ) => () => void;
  /** Selects the target of a source-side fork divider. */
  onOpenFork?: (threadId: string) => void;
  /** Forks the current conversation into a new thread on the same workspace. */
  onForkThread?: () => void;
  /** Last-used composer posture stored in the device preferences. */
  composerDefaults?: ComposerDefaultPreferences;
  /** Records an explicit composer selection for the next fresh draft. */
  onComposerDefaultsChange?: (defaults: ComposerDefaultPreferences) => void;
};

const STATUS_DOT_CLASS: Record<Exclude<StatusDot, "none">, string> = {
  danger: "bg-danger",
  warning: "bg-warning",
  accent: "bg-accent",
};

const THREAD_STATUS: Record<
  ThreadStatus,
  { label: string; tone: "neutral" | "info" | "success" | "warning" | "danger" }
> = {
  idle: { label: "Idle", tone: "neutral" },
  preparing: { label: "Preparing", tone: "info" },
  working: { label: "Working", tone: "info" },
  waiting_approval: { label: "Waiting approval", tone: "warning" },
  auth_required: { label: "Authentication required", tone: "danger" },
  interrupted: { label: "Interrupted", tone: "warning" },
  error: { label: "Error", tone: "danger" },
  unknown: { label: "Unknown", tone: "neutral" },
};

/** Thread status label shared by the thread column and the workspace header. */
export function ThreadStatusBadge({ status }: { status: ThreadStatus }) {
  const descriptor = THREAD_STATUS[status] ?? THREAD_STATUS.unknown;
  return <Badge tone={descriptor.tone}>{descriptor.label}</Badge>;
}

/** Final path segment of a checkout, used as the worktree's display name. */
function checkoutName(path: string): string {
  return (
    path
      .replace(/[\\/]+$/, "")
      .split(/[\\/]/)
      .filter(Boolean)
      .pop() ?? ""
  );
}

/** Badge tone for a pull request state. */
function pullRequestTone(
  state: PullRequestState,
): "neutral" | "info" | "success" | "warning" | "danger" {
  switch (state) {
    case "open":
    case "merged":
      return "success";
    case "draft":
      return "info";
    default:
      return "neutral";
  }
}

/**
 * Pull request stack of one thread. Every entry links to its host and reports
 * number, state and stack position. A caller that has no PR data passes
 * nothing, and the component then renders nothing at all instead of an empty
 * or error banner.
 */
export function PullRequestBadges({
  pullRequests,
  onRefresh,
}: {
  pullRequests: PullRequestRecord[] | undefined;
  onRefresh?: () => void;
}) {
  const entries = [...(pullRequests ?? [])].sort(
    (left, right) => left.stack_order - right.stack_order,
  );
  if (entries.length === 0) {
    return null;
  }
  return (
    <span className="flex flex-wrap items-center gap-1">
      {entries.map((pullRequest) => (
        <span
          key={pullRequest.number}
          className="inline-flex items-center gap-1"
        >
          <Badge tone={pullRequestTone(pullRequest.state)}>
            {isHttpUrl(pullRequest.url) ? (
              <a
                href={pullRequest.url}
                target="_blank"
                rel="noopener noreferrer"
                title={pullRequest.title}
                aria-label={`#${pullRequest.number} ${pullRequest.state}`}
                className="underline-offset-2 hover:underline"
              >
                #{pullRequest.number}
              </a>
            ) : (
              <span title={pullRequest.url}>#{pullRequest.number}</span>
            )}
            <span className="ml-1">{pullRequest.state}</span>
          </Badge>
          <Badge tone="neutral">Stack order {pullRequest.stack_order}</Badge>
        </span>
      ))}
      {onRefresh ? (
        <Button size="sm" variant="ghost" onClick={onRefresh}>
          Refresh pull requests
        </Button>
      ) : null}
    </span>
  );
}

/**
 * Right-hand workbench pane for one thread: header controls, the virtualized
 * timeline, the queue bar and the composer. The review drawer is a sibling
 * pane, so this component only offers its toggle and stays the scroll owner of
 * exactly one scroll container.
 */
export function ThreadWorkspace({
  descriptor,
  thread,
  turns,
  queuedTurns,
  approvals,
  hot,
  activeTurn,
  followUpBehavior,
  onFollowUpChange,
  onComposerSubmit,
  onCommand,
  onGetBlob,
  onGetWorkspaceFile,
  workspace,
  draftBranch,
  workspaceExclusive,
  activities,
  subagents = [],
  subagentItemsByRun = {},
  subagentCompletions = [],
  onLoadSubagentHistory,
  attachments,
  onUploadAttachment,
  onGetAttachment,
  contextChips,
  repositoryAvailable,
  onLoadAgentExtensions,
  reviewOpen,
  onToggleReview,
  projectName,
  hosts,
  activeHostId,
  onSelectHost,
  onToggleHosts,
  hostsOpen,
  onCloseHosts,
  hostSwitcher,
  pendingApprovals,
  macTitlebar = false,
  projects,
  selectedProjectId,
  onSelectProject,
  onSelectNoProject,
  onNewProject,
  onStartThread,
  favoriteModels,
  onToggleFavoriteModel,
  onRefreshProviders,
  pullRequestsByThread,
  onRefreshPullRequests,
  onRenameThread,
  onOpenDiff,
  onOpenTerminal,
  onCloseTerminal,
  onWatchSetupTail,
  onOpenFork,
  onForkThread,
  composerDefaults,
  onComposerDefaultsChange,
}: ThreadWorkspaceProps) {
  /** Turn whose stop was already requested from the primary cancel action. */
  const [stoppingTurnId, setStoppingTurnId] = useState<string | null>(null);
  /** In-progress inline title edit; `null` keeps the title as a heading. */
  const [titleDraft, setTitleDraft] = useState<string | null>(null);
  /** Child run whose pane replaces the parent timeline. */
  const [openSubagentId, setOpenSubagentId] = useState<string | null>(null);
  /**
   * Resolutions already seen for this thread. A later snapshot that carries
   * only pending approvals must not erase an outcome the reader already saw.
   */
  const [resolvedApprovals, setResolvedApprovals] = useState<Approval[]>([]);
  /** Host error reported for a question answer that was rejected. */
  const [questionErrors, setQuestionErrors] = useState<Record<string, string>>(
    {},
  );

  const threadId = thread?.thread_id ?? null;
  // The workspace stays mounted across a host's thread switch, so the inline
  // title edit, the in-flight stop and the resolution history reset with the
  // selected thread.
  useEffect(() => {
    setStoppingTurnId(null);
    setTitleDraft(null);
    setOpenSubagentId(null);
    setResolvedApprovals([]);
    setQuestionErrors({});
  }, [threadId]);

  useEffect(() => {
    const resolutions = approvals.filter(
      (approval) => approval.status !== "pending",
    );
    if (resolutions.length === 0) {
      return;
    }
    setResolvedApprovals((current) => {
      const byId = new Map(
        current.map((approval) => [approval.approval_id, approval] as const),
      );
      for (const approval of resolutions) {
        byId.set(approval.approval_id, approval);
      }
      return [...byId.values()];
    });
  }, [approvals]);

  const timelineApprovals = useMemo(() => {
    const liveIds = new Set(approvals.map((approval) => approval.approval_id));
    const cached = resolvedApprovals.filter(
      (approval) => !liveIds.has(approval.approval_id),
    );
    return cached.length > 0 ? [...approvals, ...cached] : approvals;
  }, [approvals, resolvedApprovals]);

  // A child-run approval belongs to its run's pane and the global inbox, never
  // to the parent thread's inline path or sticky question panel.
  const parentApprovals = useMemo(
    () => timelineApprovals.filter((approval) => !approval.subagent_id),
    [timelineApprovals],
  );

  /** Pending questions answer from the panel above the composer only. */
  const pendingQuestions = parentApprovals.filter(
    (approval) =>
      approval.kind === "user_input_question" && approval.status === "pending",
  );

  /** Child runs blocked on an approval or input the operator must answer. */
  const waitingSubagents = useMemo(() => {
    const ids = new Set(
      timelineApprovals
        .filter(
          (approval) => approval.subagent_id && approval.status === "pending",
        )
        .map((approval) => approval.subagent_id as string),
    );
    if (ids.size === 0) {
      return [] as SubagentSummary[];
    }
    return subagents.filter((run) => ids.has(run.subagent_id));
  }, [timelineApprovals, subagents]);

  /**
   * Sends one answer on the thread's command channel. A rejected answer stays
   * on the panel with the host's message instead of clearing the question.
   */
  const respondToQuestion = (
    approval: Approval,
    decision: ApprovalDecision,
  ) => {
    void (async () => {
      try {
        const result = await onCommand?.({
          method: "approval_respond",
          thread_id: approval.thread_id,
          approval_id: approval.approval_id,
          decision,
        });
        const message = approvalFailureMessage(result);
        setQuestionErrors((current) => {
          if (message === null) {
            if (!(approval.approval_id in current)) {
              return current;
            }
            const next = { ...current };
            delete next[approval.approval_id];
            return next;
          }
          return { ...current, [approval.approval_id]: message };
        });
      } catch (error) {
        const message =
          error instanceof Error && error.message
            ? error.message
            : "The answer could not be sent.";
        setQuestionErrors((current) => ({
          ...current,
          [approval.approval_id]: message,
        }));
      }
    })();
  };

  // The hidden "No Project" space may hold no thread yet, but its composer
  // project control must stay reachable so the operator can pick a project or
  // start composing before the first thread exists. The draft starts from the
  // last-used posture the host can still offer.
  const resolvedDefaults = resolveComposerDefaults(
    composerDefaults,
    descriptor?.available_providers ?? [],
  );
  const draftThread: Thread = {
    thread_id: "",
    project_id: selectedProjectId ?? "",
    workspace_id: "",
    title: "",
    status: "idle",
    provider: resolvedDefaults.providerId,
    provider_session_id: null,
    model: resolvedDefaults.modelId,
    reasoning_effort: resolvedDefaults.reasoningEffort,
    permission_mode: resolvedDefaults.permissionMode,
    interaction_mode: "normal",
    queue_held: false,
    last_event_seq: 0,
    updated_at: 0,
  };

  if (!thread) {
    const showDraftComposer = selectedProjectId !== null;
    const hasProjects = (projects ?? []).length > 0;
    // The hidden space must exist before a thread can bind it, and App owns
    // that ensure; the start request follows it because a `thread_create` that
    // reaches the host first is rejected for a project row that does not exist
    // yet. A failed ensure starts nothing, and App already surfaced its error.
    const startInNoProject = async () => {
      let ensured: unknown;
      try {
        ensured = await onSelectNoProject?.();
      } catch {
        return;
      }
      if (ensured === false) {
        return;
      }
      onStartThread?.("auto", NO_PROJECT_ID);
    };
    return (
      <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col">
        <section
          aria-label="Thread workspace"
          className="flex h-full min-h-0 min-w-0 flex-1 flex-col"
        >
          {projectName || macTitlebar ? (
            <div
              className="flex items-center gap-1.5 border-b border-border px-4 py-2"
              data-tauri-drag-region={macTitlebar ? "deep" : undefined}
            >
              {projectName ? (
                <>
                  <Folder
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-muted-foreground"
                  />
                  <span className="max-w-40 truncate text-xs text-muted-foreground">
                    {projectName}
                  </span>
                  <span
                    aria-hidden="true"
                    className="text-xs text-muted-foreground"
                  >
                    /
                  </span>
                </>
              ) : null}
              <span className="min-w-0 truncate text-sm font-semibold">
                New thread
              </span>
              {selectedProjectId !== null &&
              selectedProjectId !== NO_PROJECT_ID ? (
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label="Review"
                  aria-expanded={reviewOpen}
                  className="ml-auto shrink-0"
                  onClick={onToggleReview}
                >
                  <PanelRight aria-hidden="true" className="size-3.5" />
                </Button>
              ) : null}
            </div>
          ) : null}
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-4 px-6 text-center">
            <img
              src="/favicon.svg"
              alt="Braid"
              className="size-14 shrink-0 invert opacity-80"
            />
            <p className="text-lg font-medium tracking-tight text-foreground">
              Hey, what should we build today?
            </p>
            <p className="text-sm text-muted-foreground">
              Pick a project, describe the task, and let the agents work.
            </p>
            {hasProjects ? (
              <div className="flex flex-wrap items-center justify-center gap-2">
                {onNewProject ? (
                  <Button variant="secondary" onClick={() => onNewProject()}>
                    Add project
                  </Button>
                ) : null}
              </div>
            ) : (
              <div className="flex flex-wrap items-center justify-center gap-2">
                {onNewProject ? (
                  <Button onClick={() => onNewProject()}>Add project</Button>
                ) : null}
                {onSelectNoProject ? (
                  <Button
                    variant="secondary"
                    aria-label="No Project"
                    onClick={() => void startInNoProject()}
                  >
                    No Project
                  </Button>
                ) : null}
              </div>
            )}
          </div>
          {showDraftComposer ? (
            <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
              <Composer
                key="no-project-draft"
                thread={draftThread}
                descriptor={descriptor}
                running={false}
                branchName={draftBranch}
                repositoryAvailable={repositoryAvailable}
                followUpBehavior={followUpBehavior}
                onFollowUpChange={onFollowUpChange}
                onSubmit={onComposerSubmit}
                onUploadAttachment={onUploadAttachment}
                onGetAttachment={onGetAttachment}
                contextChips={contextChips}
                hosts={hosts}
                activeHostId={activeHostId}
                onSelectHost={onSelectHost}
                onToggleHosts={onToggleHosts}
                hostsOpen={hostsOpen}
                onCloseHosts={onCloseHosts}
                hostSwitcher={hostSwitcher}
                pendingApprovals={pendingApprovals}
                projects={projects}
                selectedProjectId={selectedProjectId}
                onSelectProject={onSelectProject}
                onSelectNoProject={onSelectNoProject}
                onNewProject={onNewProject}
                onStartThread={onStartThread}
                favoriteModels={favoriteModels}
                onToggleFavoriteModel={onToggleFavoriteModel}
                onRefreshProviders={onRefreshProviders}
                onLoadAgentExtensions={onLoadAgentExtensions}
                defaults={resolvedDefaults}
                onDefaultsChange={onComposerDefaultsChange}
              />
            </div>
          ) : null}
        </section>
      </div>
    );
  }

  const running = Boolean(
    activeTurn ||
      thread.status === "working" ||
      thread.status === "preparing" ||
      thread.status === "waiting_approval",
  );
  // A conversation still at its starting point keeps the composer context bar;
  // any recorded turn, hot snapshot, queued turn, running state, approval or
  // activity means the conversation is underway and the bar steps aside.
  const isFreshThread =
    turns.length === 0 &&
    !hot &&
    queuedTurns.length === 0 &&
    !running &&
    approvals.length === 0 &&
    (activities ?? []).length === 0;
  const cleaned = workspace?.status === "cleaned";
  const hiddenSpace = thread.project_id === NO_PROJECT_ID;
  // A bound workspace names the checkout that carries this conversation: its
  // branch always, and the managed worktree directory when isolation applies.
  const workspaceBranch = workspace?.branch_name?.trim() ?? "";
  const worktreeName =
    workspace?.kind === "worktree" && workspace.worktree_path
      ? checkoutName(workspace.worktree_path)
      : "";
  const dot = statusDot(thread);
  // Only a provider that advertises session forking can fork this thread; an
  // absent bit from an older host keeps the action disabled.
  const forkSupported = Boolean(
    descriptor?.available_providers.find(
      (provider) => provider.provider_id === thread.provider,
    )?.capabilities.supports_session_fork,
  );
  const selectedSubagent = openSubagentId
    ? subagents.find((run) => run.subagent_id === openSubagentId)
    : undefined;
  const selectedItems = openSubagentId
    ? (subagentItemsByRun[openSubagentId] ?? [])
    : [];

  const cancelCommand = (holdQueue: boolean) => {
    if (!activeTurn) {
      return;
    }
    onCommand({
      method: "turn_cancel",
      thread_id: thread.thread_id,
      turn_id: activeTurn.turn_id,
      hold_queue: holdQueue,
    });
  };

  const commitTitle = () => {
    if (titleDraft === null) {
      return;
    }
    const next = titleDraft.trim();
    setTitleDraft(null);
    if (next && next !== thread.title) {
      onRenameThread?.(thread.thread_id, next);
    }
  };

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col">
      <section
        aria-label="Thread workspace"
        className="flex h-full min-h-0 min-w-0 flex-1 flex-col"
      >
        <div
          className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-border px-4 py-2"
          data-tauri-drag-region={macTitlebar ? "deep" : undefined}
          style={macTitlebar ? { paddingLeft: "88px" } : undefined}
        >
          <div className="flex min-w-0 flex-1 basis-full items-center gap-1.5 min-[901px]:basis-auto">
            {projectName ? (
              <>
                <Folder
                  aria-hidden="true"
                  className="hidden size-3.5 shrink-0 text-muted-foreground min-[901px]:block"
                />
                <span className="hidden max-w-40 truncate text-xs text-muted-foreground min-[901px]:block">
                  {projectName}
                </span>
                <span
                  aria-hidden="true"
                  className="hidden text-xs text-muted-foreground min-[901px]:inline"
                >
                  /
                </span>
              </>
            ) : null}
            {titleDraft === null ? (
              <>
                <h1 className="min-w-0 truncate text-sm font-semibold">
                  {thread.title.trim() || "New thread"}
                </h1>
                {dot === "none" ? (
                  <span
                    aria-hidden="true"
                    data-testid="thread-status-dot"
                    className="size-1.5 shrink-0"
                  />
                ) : (
                  <span
                    aria-hidden="true"
                    data-testid="thread-status-dot"
                    className={`size-1.5 shrink-0 rounded-full ${STATUS_DOT_CLASS[dot]}`}
                  />
                )}
                <span className="shrink-0 text-xs text-muted-foreground">
                  {THREAD_STATUS[thread.status]?.label ?? "Unknown"}
                </span>
                {!hiddenSpace && workspaceBranch ? (
                  <span
                    data-testid="thread-branch"
                    title={workspaceBranch}
                    className="inline-flex min-w-0 shrink-0 items-center gap-1 rounded border border-border px-1.5 py-0.5 font-mono text-[0.65rem] text-muted-foreground"
                  >
                    <GitBranch aria-hidden="true" className="size-3 shrink-0" />
                    <span className="max-w-48 truncate">{workspaceBranch}</span>
                  </span>
                ) : null}
                {worktreeName ? (
                  <span
                    data-testid="thread-worktree"
                    title={workspace?.worktree_path}
                    className="inline-flex min-w-0 shrink-0 items-center gap-1 rounded border border-border px-1.5 py-0.5 font-mono text-[0.65rem] text-muted-foreground"
                  >
                    <GitFork aria-hidden="true" className="size-3 shrink-0" />
                    <span className="max-w-40 truncate">{worktreeName}</span>
                  </span>
                ) : null}
              </>
            ) : (
              <form
                className="flex min-w-0 items-center gap-1"
                onSubmit={(event) => {
                  event.preventDefault();
                  commitTitle();
                }}
              >
                <input
                  aria-label="Thread title"
                  className="h-7 min-w-0 rounded-md border border-border bg-surface px-2 text-sm text-foreground transition-colors hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-invalid:border-danger aria-invalid:focus-visible:outline-danger disabled:cursor-not-allowed disabled:opacity-45"
                  value={titleDraft}
                  onChange={(event) => setTitleDraft(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      commitTitle();
                    } else if (event.key === "Escape") {
                      event.preventDefault();
                      setTitleDraft(null);
                    }
                  }}
                />
                <Button size="sm" type="submit">
                  Save
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  type="button"
                  onClick={() => setTitleDraft(null)}
                >
                  Cancel
                </Button>
              </form>
            )}
          </div>
          <div className="ml-auto flex min-w-0 shrink-0 items-center gap-1 text-xs text-muted-foreground">
            {hiddenSpace || !onForkThread ? null : (
              <Button
                size="sm"
                variant="ghost"
                aria-label="Fork conversation"
                disabled={!forkSupported}
                title={
                  forkSupported
                    ? undefined
                    : `The ${thread.provider} provider does not support forking this conversation.`
                }
                onClick={onForkThread}
              >
                <GitFork aria-hidden="true" className="size-3.5" />
                <span className="hidden min-[1200px]:inline">
                  Fork conversation
                </span>
                {forkSupported ? null : (
                  <span className="sr-only">
                    unsupported: this provider does not support forking
                  </span>
                )}
              </Button>
            )}
            {hiddenSpace ? null : (
              <Button
                size="sm"
                variant="ghost"
                aria-label="Review"
                aria-expanded={reviewOpen}
                onClick={onToggleReview}
              >
                <PanelRight aria-hidden="true" className="size-3.5" />
              </Button>
            )}
            {titleDraft === null && onRenameThread ? (
              <Button
                size="sm"
                variant="ghost"
                aria-label="Rename thread"
                onClick={() => setTitleDraft(thread.title)}
              >
                <Pencil aria-hidden="true" className="size-3.5" />
              </Button>
            ) : null}
            {/* Holding the queue is offered once a stop is in flight. */}
            {activeTurn ? (
              stoppingTurnId === activeTurn.turn_id ? (
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => cancelCommand(true)}
                >
                  Stop &amp; hold queue
                </Button>
              ) : (
                <Button
                  size="sm"
                  variant="danger"
                  className="h-6 px-2 text-[0.7rem]"
                  onClick={() => {
                    setStoppingTurnId(activeTurn.turn_id);
                    cancelCommand(false);
                  }}
                >
                  Cancel
                </Button>
              )
            ) : null}
          </div>
        </div>

        {pullRequestsByThread?.[thread.thread_id]?.length ? (
          <div className="px-4 pb-1">
            <PullRequestBadges
              pullRequests={pullRequestsByThread[thread.thread_id]}
              onRefresh={
                onRefreshPullRequests
                  ? () => onRefreshPullRequests(thread.thread_id)
                  : undefined
              }
            />
          </div>
        ) : null}

        {thread.status === "interrupted" ? (
          <Card className="mx-4 mt-2 border-warning/60 bg-warning-surface">
            <CardHeader>
              <CardTitle>Turn interrupted</CardTitle>
            </CardHeader>
            <CardContent>
              The host restarted while this turn was running. Send a new message
              to continue the thread.
            </CardContent>
          </Card>
        ) : null}
        {thread.status === "auth_required" ? (
          <Card className="mx-4 mt-2 border-danger/60 bg-danger-surface">
            <CardHeader>
              <CardTitle>Provider sign-in required</CardTitle>
            </CardHeader>
            <CardContent>
              Sign in to {thread.provider} on the host, then retry the message.
            </CardContent>
          </Card>
        ) : null}
        {cleaned ? (
          <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
            This cleaned workspace is read-only. Its history and
            conversation-only rollback stay available.
          </p>
        ) : null}

        {openSubagentId ? (
          <SubagentPanel
            threadId={thread.thread_id}
            subagentId={openSubagentId}
            run={selectedSubagent}
            items={selectedItems}
            approvals={timelineApprovals}
            onClose={() => setOpenSubagentId(null)}
            onCommand={onCommand}
            onLoadHistory={onLoadSubagentHistory}
            onGetBlob={onGetBlob}
          />
        ) : turns.length === 0 &&
          !hot &&
          approvals.length === 0 &&
          (activities ?? []).length === 0 ? (
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 px-6 text-center">
            <img
              src="/favicon.svg"
              alt="Braid"
              className="size-14 shrink-0 invert opacity-80"
            />
            <p className="text-base font-medium tracking-tight text-foreground">
              Hey, what should we build today?
            </p>
            <p className="text-sm text-muted-foreground">
              Pick a project, describe the task, and let the agents work.
            </p>
          </div>
        ) : (
          <VirtualTimeline
            turns={turns}
            approvals={parentApprovals}
            hot={hot}
            onCommand={onCommand}
            onGetBlob={onGetBlob}
            onGetWorkspaceFile={onGetWorkspaceFile}
            attachments={attachments}
            onGetAttachment={onGetAttachment}
            workspace={workspace}
            workspaceExclusive={workspaceExclusive}
            activities={activities}
            subagents={subagents}
            subagentCompletions={subagentCompletions}
            onOpenSubagent={setOpenSubagentId}
            onOpenDiff={onOpenDiff}
            onOpenTerminal={onOpenTerminal}
            onCloseTerminal={onCloseTerminal}
            onWatchTail={onWatchSetupTail}
            onOpenFork={onOpenFork}
          />
        )}

        {openSubagentId ? null : (
          <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
            {running ? (
              <ThreadNow
                thread={thread}
                activeTurn={activeTurn}
                hot={hot}
                queuedCount={queuedTurns.length}
                pendingApprovals={
                  parentApprovals.filter(
                    (approval) => approval.status === "pending",
                  ).length
                }
                waitingSubagents={waitingSubagents}
                onOpenSubagent={setOpenSubagentId}
                onCancel={cancelCommand}
              />
            ) : null}
            {pendingQuestions.map((approval) => (
              <PendingQuestionPanel
                key={approval.approval_id}
                approval={approval}
                error={questionErrors[approval.approval_id] ?? null}
                onRespond={(decision) => respondToQuestion(approval, decision)}
              />
            ))}
            {/* A queue only exists behind a running turn or a held queue; once the
            thread is idle and unheld the host dispatches queued rows at once. */}
            {queuedTurns.length > 0 && (thread.queue_held || running) ? (
              <QueueBar
                thread={thread}
                queuedTurns={queuedTurns}
                onCommand={onCommand}
                onUploadAttachment={onUploadAttachment}
                onGetAttachment={onGetAttachment}
                attachments={attachments}
              />
            ) : null}
            <Composer
              key={thread.thread_id}
              thread={thread}
              descriptor={descriptor}
              running={running}
              followUpBehavior={followUpBehavior}
              onFollowUpChange={onFollowUpChange}
              onSubmit={onComposerSubmit}
              workspace={workspace}
              hideContextBar={!isFreshThread}
              repositoryAvailable={repositoryAvailable}
              onToggleHosts={onToggleHosts}
              hostsOpen={hostsOpen}
              onCloseHosts={onCloseHosts}
              hostSwitcher={hostSwitcher}
              pendingApprovals={pendingApprovals}
              onUploadAttachment={onUploadAttachment}
              onGetAttachment={onGetAttachment}
              contextChips={contextChips}
              hosts={hosts}
              activeHostId={activeHostId}
              onSelectHost={onSelectHost}
              projects={projects}
              selectedProjectId={selectedProjectId}
              onSelectProject={onSelectProject}
              onSelectNoProject={onSelectNoProject}
              onNewProject={onNewProject}
              onStartThread={onStartThread}
              favoriteModels={favoriteModels}
              onToggleFavoriteModel={onToggleFavoriteModel}
              onRefreshProviders={onRefreshProviders}
              onLoadAgentExtensions={onLoadAgentExtensions}
              onDefaultsChange={onComposerDefaultsChange}
            />
          </div>
        )}
      </section>
    </div>
  );
}
