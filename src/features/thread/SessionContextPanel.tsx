import { Tooltip as BaseTooltip } from "@base-ui/react/tooltip";
import {
  CONTEXT_PANEL_ITEMS,
  type ContextPanelItem,
} from "@braid/client-runtime";
import type {
  AgentTeamPolicy,
  AgentTeamWorkerSummary,
  BackgroundTaskSummary,
  ContextUsage,
  PluginSummary,
  SubagentSummary,
  ThreadTeamMode,
  ToolTodoItem,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import {
  ChevronDown,
  ChevronRight,
  CloudUpload,
  FileDiff,
  FileText,
  FolderTree,
  Gauge,
  GitCommitHorizontal,
  Globe,
  Laptop,
  ListTodo,
  type LucideIcon,
  Pencil,
  Puzzle,
  SlidersHorizontal,
  Square,
  TriangleAlert,
} from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { BackgroundTaskStatusIcon } from "@/components/agentic/background-task-status-icon";
import { StatusIcon } from "@/components/agentic/status-icon";
import {
  backgroundTaskDuration,
  formatElapsed,
  SubagentStatusDot,
} from "@/components/agentic/subagent-row";
import { Badge } from "@/components/ui/badge";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import {
  backgroundTaskCategoryLabel,
  isHostServiceTask,
} from "@/lib/background-tasks";
import { isRejectedCommandResult } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { HostConnectionStatus } from "../hosts";
import {
  type ActivePluginCommand,
  getPluginPrimarySettingsCategory,
  getPluginSectionIcon,
  getPluginSettingsCategoryEntries,
} from "../plugins";
import { WorkerStatusMark } from "./AgentTeamBatchCard";
import {
  agentWorkerActive,
  agentWorkerStatusMeta,
  agentWorkerTitle,
  formatCompactTokens,
  formatUsd,
  summarizeSessionCost,
  workerAtHandle,
  workerCompactStatus,
  workerDisplayHandle,
  workerProgressPercent,
  workerStageBucket,
  workerStageBucketTitle,
  workerWaitingDecision,
} from "./AgentTeamWorkerRow";
import {
  formatContextTokens,
  formatContextWindowTokens,
  formatExactTokenCount,
  getContextRemainingTokens,
  getContextUsagePercent,
} from "./context-usage";
import {
  artifactKindLabel,
  artifactPathParts,
  classifySessionArtifact,
  type SessionArtifact,
} from "./session-artifacts";
import { formatRelativeActivity } from "./ThreadRow";
import type { SessionPushPreview } from "./usePushPreview";
import type {
  SessionChangesStatus,
  SessionChangeTotals,
} from "./useSessionChanges";

export type SessionContextPanelProps = {
  /** Display name of the host this conversation runs on. */
  hostName: string;
  /** Connection state of that host; absent keeps the neutral tone. */
  hostStatus?: HostConnectionStatus;
  /** Checkout the selected thread bound; absent hides the Workspace section. */
  workspace?: Workspace | null;
  /**
   * Live uncommitted totals of that checkout; absent or `null` renders zero
   * totals. The row itself stays visible for any reported Git checkout so the
   * card's layout does not jump when a session has no changes.
   */
  changes?: SessionChangeTotals | null;
  /** Read state of the live diff totals; loading and error replace the totals. */
  changesStatus?: SessionChangesStatus;
  /** Retries the failed diff read; offered only on the error row. */
  onRetryChanges?: () => void;
  /** Opens or focuses the checkout's diff tab in the right-hand workbench. */
  onOpenChanges?: () => void;
  /**
   * Commits the checkout would push to its origin; a ready preview with nothing
   * ahead marks a clean checkout as Pushed on the Changes row.
   */
  push?: SessionPushPreview | null;
  /**
   * Todo steps the conversation's planning tool last wrote; absent or empty
   * hides the Steps section, and a non-empty one keeps it for the rest of the
   * session even after every step completed.
   */
  todos?: ToolTodoItem[] | null;
  /**
   * Latest main-conversation context occupancy; absent, `null` or an empty
   * window hides the Context section entirely.
   */
  contextUsage?: ContextUsage | null;
  /** Whether the main conversation is running, so the tooltip footnote is live. */
  contextUsageLive?: boolean;
  /**
   * Whether the conversation's step list is still being read from the host;
   * renders a bounded skeleton and placeholder count in place of the rows.
   */
  stepsLoading?: boolean;
  /**
   * Whether the step list may lag the host's latest state; in-progress rows
   * render as unknown and a warning strip offers a retry.
   */
  stepsStale?: boolean;
  /** Re-reads the step list from the host; offered only on the stale strip. */
  onRetrySteps?: () => void;
  /**
   * Auto-derived and persisted artifacts of this conversation, newest/pinned
   * first; absent or empty hides the Artifacts section.
   */
  artifacts?: SessionArtifact[];
  /** Opens or focuses one artifact in the right-hand workbench file tab. */
  onOpenArtifact?: (path: string) => void;
  /** Toggles whether one artifact is pinned as default handoff context. */
  onSetArtifactPinned?: (artifact: SessionArtifact, pinned: boolean) => void;
  /** Native child runs the selected thread launched. */
  subagents: SubagentSummary[];
  /** Opens or focuses one child run in the right-hand workbench panel. */
  onOpenSubagent: (subagentId: string, title?: string) => void;
  /** Agent Workers attached to this thread. */
  agentTeamWorkers?: readonly AgentTeamWorkerSummary[];
  /** Main Session turns, used for the conversation-wide cost rollup. */
  turns?: readonly Turn[];
  /** Effective Agent Team policy supplying the concurrency slot cap. */
  agentTeamPolicy?: AgentTeamPolicy | null;
  /** Collaboration mode of the selected thread, shown beside the host row. */
  threadMode?: ThreadTeamMode | null;
  /** Opens or focuses one Agent Worker conversation in the workbench. */
  onOpenAgentTeamWorker?: (workerId: string, title?: string) => void;
  /** Legacy alias for `onOpenAgentTeamWorker`. */
  onOpenAgentTeamRun?: (workerId: string, title?: string) => void;
  /** Installed plugins listed in the panel; non-installed entries are ignored. */
  plugins?: readonly PluginSummary[];
  /** Plugin commands contributed to the session context surface. */
  pluginCommands?: readonly ActivePluginCommand[];
  /** Invoked with the selected plugin command entry. */
  onPluginCommand?: (command: ActivePluginCommand) => void;
  /** Opens the Settings page of one installed plugin. */
  onOpenPluginSettings?: (plugin: PluginSummary) => void;
  /** Background tasks the selected thread projected. */
  backgroundTasks?: BackgroundTaskSummary[];
  /** Opens or focuses one background task in the right-hand workbench panel. */
  onOpenBackgroundTask?: (taskId: string) => void;
  /**
   * Stops one background task through the host's `background_task_cancel`; only
   * offered on a running task the host marked cancellable. The returned command
   * result (or promise) is observed so a refusal re-enables the control.
   */
  onCancelBackgroundTask?: (
    task: BackgroundTaskSummary,
  ) => Promise<unknown> | unknown;
  /** Opens the project's file tree in the right-hand workbench. */
  onOpenFiles?: () => void;
  /** Whether the Files shortcut is usable; absent means usable. */
  canOpenFiles?: boolean;
  /** Opens or focuses the browser panel. */
  onOpenBrowser?: () => void;
  /** Whether the Browser shortcut is usable; absent means usable. */
  canOpenBrowser?: boolean;
  /**
   * Context panel items the user chose to hide; absent falls back to the
   * component's own local visibility state.
   */
  hiddenItems?: readonly ContextPanelItem[];
  /** Reports the next hidden set when the customize popover changes it. */
  onHiddenItemsChange?: (hidden: ContextPanelItem[]) => void;
};

/** Human label of one toggleable context panel item. */
const CONTEXT_PANEL_ITEM_LABELS: Record<ContextPanelItem, string> = {
  files: "Files",
  browser: "Browser",
  reviewChanges: "Review and changes summary",
  steps: "Steps",
  artifacts: "Artifacts",
  subagents: "Subagents",
  backgroundTasks: "Background Tasks",
  plugins: "Plugins",
};

/** Tone of the read-only host status dot. */
const HOST_STATUS_TONE: Record<HostConnectionStatus, string> = {
  connected: "bg-success",
  connecting: "bg-warning",
  reconnecting: "bg-warning",
  incompatible: "bg-danger",
  offline: "bg-muted-foreground",
};

const HOST_STATUS_LABEL: Record<HostConnectionStatus, string> = {
  connected: "Connected",
  connecting: "Connecting",
  reconnecting: "Reconnecting",
  incompatible: "Incompatible",
  offline: "Offline",
};

/** Semantics of the checkout's change state icon. */
type ChangeState = "conflict" | "uncommitted" | "pushed" | "committed";

/** Icon, label source key and tone of the compact Changes row status icon. */
const CHANGE_STATUS: Record<
  ChangeState,
  { label: string; icon: LucideIcon; tone: string }
> = {
  conflict: { label: "Conflict", icon: TriangleAlert, tone: "text-danger" },
  uncommitted: { label: "Uncommitted", icon: Pencil, tone: "text-warning" },
  pushed: { label: "Pushed", icon: CloudUpload, tone: "text-success" },
  committed: {
    label: "Committed",
    icon: GitCommitHorizontal,
    tone: "text-accent",
  },
};

/** Optional trimmed progress note of a running child. */
function runningProgress(run: SubagentSummary): string | null {
  const progress = run.progress?.trim();
  return progress ? progress : null;
}

function historyTime(run: SubagentSummary): number {
  return run.finished_at ?? run.started_at;
}

function backgroundTaskCommandPreview(
  task: BackgroundTaskSummary,
): string | null {
  const command = task.command?.replace(/\s+/g, " ").trim();
  return command ? command : null;
}

function BackgroundTaskRow({
  task,
  running,
  onOpen,
  onCancel,
  cancelling,
}: {
  task: BackgroundTaskSummary;
  running: boolean;
  onOpen: (taskId: string) => void;
  onCancel?: (task: BackgroundTaskSummary) => void;
  /** This task's stop was already sent and the host has not answered yet. */
  cancelling: boolean;
}) {
  const t = useT();
  const title = task.title.trim() || task.task_id;
  const commandPreview = backgroundTaskCommandPreview(task);
  // The host marks the tasks its provider can stop individually; the row only
  // offers the control while that task still runs, and never falls back to
  // interrupting the whole turn.
  const canStop = running && task.can_cancel === true;
  return (
    <div className="flex min-w-0 items-start gap-0.5">
      <button
        type="button"
        data-session-context-running-bg-task={
          running ? task.task_id : undefined
        }
        data-session-context-history-bg-task={
          running ? undefined : task.task_id
        }
        title={title}
        onClick={() => onOpen(task.task_id)}
        className="flex min-w-0 flex-1 cursor-pointer items-start gap-1.5 rounded-sm px-2.5 py-1.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
      >
        <span className="mt-0.5 flex shrink-0">
          <BackgroundTaskStatusIcon status={task.status} size="sm" />
        </span>
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex min-w-0 items-center gap-1.5">
            <span className="min-w-0 flex-1 truncate text-xs font-medium text-foreground">
              {title}
            </span>
            <span className="shrink-0 text-[0.7rem] text-muted-foreground tabular-nums">
              {backgroundTaskDuration(task, t)}
            </span>
          </span>
          <span className="flex min-w-0 items-center gap-1.5">
            <Badge
              tone={running ? "info" : "neutral"}
              className="shrink-0 px-1 text-[0.575rem] leading-[13px]"
            >
              {backgroundTaskCategoryLabel(task, t)}
            </Badge>
            {commandPreview ? (
              <span className="min-w-0 flex-1 truncate font-mono text-[0.65rem] text-muted-foreground">
                {commandPreview}
              </span>
            ) : null}
          </span>
        </span>
      </button>
      {canStop ? (
        <button
          type="button"
          data-session-context-bg-task-stop={task.task_id}
          aria-label={t("Stop {title}", { title })}
          title={t(
            "Stop {title} — stops only this background task; the turn and other work keep running.",
            { title },
          )}
          disabled={cancelling}
          onClick={() => onCancel?.(task)}
          className="mt-1 mr-1 flex shrink-0 cursor-pointer items-center justify-center rounded-sm p-1 text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
        >
          <Square aria-hidden="true" className="size-3" />
        </button>
      ) : null}
    </div>
  );
}

/** Basename and directory prefix of one artifact path. */
function artifactKindTone(
  kind: SessionArtifact["kind"],
): "info" | "success" | "neutral" {
  if (kind === "spec" || kind === "plan") {
    return "info";
  }
  if (kind === "report") {
    return "success";
  }
  return "neutral";
}

/**
 * Read-only main-conversation context occupancy: one compact `used / limit`
 * line over a 3px progress bar. Hovering or focusing the row portals the full
 * breakdown so the panel's `overflow-hidden` cannot clip it; the row itself
 * triggers no workbench or business action. Callers hide it entirely when the
 * usage or its window is missing.
 */
function ContextUsageSection({
  usage,
  live,
}: {
  usage: ContextUsage;
  live: boolean;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const tooltipId = useId();
  const percent = getContextUsagePercent(usage);
  const remaining = getContextRemainingTokens(usage);
  const usedLabel = formatContextTokens(usage.used_tokens);
  const limitLabel = formatContextWindowTokens(usage.window_tokens);
  const exactUsage = `${formatExactTokenCount(usage.used_tokens)} / ${formatExactTokenCount(usage.window_tokens)}`;
  const ariaLabel = t("Context: {used} / {limit} ({percent}%)", {
    used: usedLabel,
    limit: limitLabel,
    percent,
  });
  return (
    <div
      className="border-t border-border"
      data-testid="session-context-context"
    >
      <BaseTooltip.Root open={open} onOpenChange={setOpen}>
        <BaseTooltip.Trigger
          delay={120}
          closeOnClick={false}
          render={
            <button
              type="button"
              aria-label={ariaLabel}
              aria-describedby={open ? tooltipId : undefined}
              data-testid="session-context-context-row"
              className="flex w-full min-w-0 cursor-default items-center gap-1.5 px-2.5 pt-2 pb-1.5 text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            />
          }
        >
          <Gauge
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
          <span className="shrink-0 text-xs font-semibold text-foreground">
            {t("Context")}
          </span>
          <span
            data-testid="session-context-context-value"
            className="ml-auto shrink-0 text-[11px] text-muted-foreground tabular-nums whitespace-nowrap"
          >
            {`${usedLabel} / ${limitLabel}`}
          </span>
        </BaseTooltip.Trigger>
        <BaseTooltip.Portal>
          <BaseTooltip.Positioner
            side="bottom"
            align="start"
            sideOffset={6}
            className="pointer-events-none z-50"
          >
            <BaseTooltip.Popup
              id={tooltipId}
              role="tooltip"
              data-testid="session-context-context-tooltip"
              className="w-56 max-w-64 rounded-card border border-border-strong/80 bg-surface-raised p-2 text-[10.5px] text-foreground shadow-2xl outline-none"
            >
              <div className="mb-1.5 text-[11px] font-semibold">
                {t("Context")}
              </div>
              <dl className="flex flex-col gap-1">
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="text-muted-foreground">{t("Usage")}</dt>
                  <dd className="shrink-0 font-semibold tabular-nums">
                    {`${exactUsage} ${t("tokens")}`}
                  </dd>
                </div>
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="text-muted-foreground">{t("Percentage")}</dt>
                  <dd className="shrink-0 font-semibold tabular-nums">
                    {`${percent}%`}
                  </dd>
                </div>
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="text-muted-foreground">
                    {t("Model context limit")}
                  </dt>
                  <dd className="shrink-0 font-semibold tabular-nums">
                    {`${limitLabel} ${t("tokens")}`}
                  </dd>
                </div>
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="text-muted-foreground">{t("Remaining")}</dt>
                  <dd className="shrink-0 font-semibold tabular-nums">
                    {`${formatContextTokens(remaining)} ${t("tokens")}`}
                  </dd>
                </div>
              </dl>
              <div className="mt-1.5 border-t border-border pt-1 text-[9.5px] text-muted-foreground">
                {live ? t("Live · updating") : t("Updated just now")}
              </div>
            </BaseTooltip.Popup>
          </BaseTooltip.Positioner>
        </BaseTooltip.Portal>
      </BaseTooltip.Root>
      <div className="mx-2.5 mb-1.5 h-[3px] overflow-hidden rounded-full bg-surface-muted">
        <div
          data-testid="session-context-context-progress"
          className="h-full rounded-full bg-accent transition-[width] duration-200"
          style={{ width: `${percent}%` }}
        />
      </div>
    </div>
  );
}

/**
 * Read-only session context card pinned above the conversation. Every row is
 * one line: it names the host and its status, shows the checkout's live
 * uncommitted `Changes` file count and totals for every reported Git checkout,
 * with a compact status icon that reads `Conflict` once a merge on that
 * checkout was rejected, `Uncommitted` while the worktree has changes,
 * `Committed` once they are in but still ahead of the origin, and `Pushed`
 * when nothing is left to push, keeps the conversation's current todo list in
 * a read-only `Tasks` section (confirmed steps, a progress count and bar,
 * hidden until the planning tool first writes one, bounded in height once
 * long), lists the markdown files its write tools produced behind a collapsed
 * `Artifacts (N)` disclosure that opens one in the right-hand file tab, and
 * surfaces the child runs: running ones stay listed while every finished run
 * folds into a collapsed `History (N)` disclosure. The card never scrolls the
 * conversation and never owns `data-primary-scroll`; only its expanded
 * history, task list and artifact list are bounded.
 */
export function SessionContextPanel({
  hostName,
  hostStatus,
  workspace,
  changes,
  changesStatus = "ready",
  onRetryChanges,
  onOpenChanges,
  push,
  todos,
  contextUsage = null,
  contextUsageLive = false,
  stepsLoading = false,
  stepsStale = false,
  onRetrySteps,
  artifacts,
  onOpenArtifact,
  onSetArtifactPinned,
  subagents,
  onOpenSubagent,
  agentTeamWorkers = [],
  turns = [],
  agentTeamPolicy = null,
  threadMode = null,
  onOpenAgentTeamWorker,
  onOpenAgentTeamRun,
  plugins = [],
  pluginCommands = [],
  onPluginCommand,
  onOpenPluginSettings,
  backgroundTasks = [],
  onOpenBackgroundTask,
  onCancelBackgroundTask,
  onOpenFiles,
  canOpenFiles,
  onOpenBrowser,
  canOpenBrowser,
  hiddenItems,
  onHiddenItemsChange,
}: SessionContextPanelProps) {
  const t = useT();
  const [historyOpen, setHistoryOpen] = useState(false);
  const [localHiddenItems, setLocalHiddenItems] = useState<ContextPanelItem[]>(
    [],
  );
  const [customizeOpen, setCustomizeOpen] = useState(false);
  const [customizePosition, setCustomizePosition] = useState({
    top: 0,
    right: 8,
  });
  const customizeTriggerRef = useRef<HTMLButtonElement | null>(null);
  const customizePopoverRef = useRef<HTMLDivElement | null>(null);
  const [pluginsOpen, setPluginsOpen] = useState(false);
  const [pluginsPosition, setPluginsPosition] = useState({
    top: 0,
    right: 8,
  });
  const pluginsSectionRef = useRef<HTMLFieldSetElement | null>(null);
  const pluginsPopoverRef = useRef<HTMLDivElement | null>(null);
  const pluginsCloseTimerRef = useRef<number | null>(null);
  const [backgroundTasksOpen, setBackgroundTasksOpen] = useState(true);
  const [backgroundHistoryOpen, setBackgroundHistoryOpen] = useState(false);
  const [hostServicesOpen, setHostServicesOpen] = useState(false);
  const [artifactsOpen, setArtifactsOpen] = useState(false);
  const [costBreakdownOpen, setCostBreakdownOpen] = useState(false);
  /** Tasks whose stop was sent and whose status the host has not updated yet. */
  const [cancellingTasks, setCancellingTasks] = useState<string[]>([]);
  const running = subagents.filter((run) => run.status === "running");
  const openWorker = onOpenAgentTeamWorker ?? onOpenAgentTeamRun;
  const workerRows = agentTeamWorkers ?? [];
  const agentTeamActiveCount = workerRows.filter(agentWorkerActive).length;
  const agentTeamMaxConcurrency = agentTeamPolicy?.max_concurrency ?? 4;
  const workerReviewLimit = agentTeamPolicy?.review_rounds_limit ?? 2;
  const workerGroups = useMemo(() => {
    const groups = new Map<string, AgentTeamWorkerSummary[]>();
    for (const worker of workerRows) {
      const bucket = workerStageBucket(worker);
      const existing = groups.get(bucket);
      if (existing) {
        existing.push(worker);
      } else {
        groups.set(bucket, [worker]);
      }
    }
    return [...groups.entries()].map(([bucket, workers]) => {
      const allDone =
        workers.length > 0 &&
        workers.every((worker) => worker.status === "completed");
      return {
        bucket,
        title: workerStageBucketTitle(bucket, t),
        workers,
        allDone,
      };
    });
  }, [workerRows, t]);
  const showsAgentWorkersSection = true;
  const costSummary = useMemo(
    () => summarizeSessionCost(turns, workerRows),
    [turns, workerRows],
  );
  const costItemsWithWeight = costSummary.items.map((item) => ({
    item,
    weight:
      item.costUsd !== null && item.costUsd > 0
        ? item.costUsd
        : item.tokens > 0
          ? item.tokens
          : 0,
  }));
  const costTotalWeight = costItemsWithWeight.reduce(
    (total, entry) => total + entry.weight,
    0,
  );
  const costHasReportedCost = costSummary.items.some(
    (item) => item.costUsd !== null,
  );
  const costTotalLabel = costHasReportedCost
    ? formatUsd(costSummary.costUsd)
    : costSummary.missingCostCount > 0
      ? "—"
      : "$0.00";
  const history = subagents
    .filter((run) => run.status !== "running")
    .sort((a, b) => historyTime(b) - historyTime(a));
  const sessionBackgroundTasks = backgroundTasks.filter(
    (task) => !isHostServiceTask(task),
  );
  const runningBackgroundTasks = sessionBackgroundTasks
    .filter((task) => task.status === "running")
    .sort(
      (a, b) =>
        a.started_at - b.started_at || a.task_id.localeCompare(b.task_id),
    );
  const historyBackgroundTasks = sessionBackgroundTasks
    .filter((task) => task.status !== "running")
    .sort(
      (a, b) =>
        (b.finished_at ?? b.updated_at) - (a.finished_at ?? a.updated_at) ||
        b.started_at - a.started_at ||
        a.task_id.localeCompare(b.task_id),
    );
  const hostServiceBackgroundTasks = backgroundTasks
    .filter(isHostServiceTask)
    .sort((a, b) => {
      const aRunning = a.status === "running";
      const bRunning = b.status === "running";
      if (aRunning !== bRunning) {
        return aRunning ? -1 : 1;
      }
      return (
        b.updated_at - a.updated_at ||
        b.started_at - a.started_at ||
        a.task_id.localeCompare(b.task_id)
      );
    });
  const showsBackgroundTasks = backgroundTasks.length > 0;
  const installedPlugins: PluginSummary[] = [];
  const listedPluginKeys = new Set<string>();
  for (const plugin of plugins) {
    if (!plugin.installed || listedPluginKeys.has(plugin.qualified_key)) {
      continue;
    }
    listedPluginKeys.add(plugin.qualified_key);
    installedPlugins.push(plugin);
  }
  const commandsByPlugin = new Map<string, ActivePluginCommand[]>();
  for (const entry of pluginCommands) {
    const key = entry.plugin.qualified_key;
    if (!listedPluginKeys.has(key)) {
      listedPluginKeys.add(key);
      installedPlugins.push(entry.plugin);
    }
    const entries = commandsByPlugin.get(key) ?? [];
    entries.push(entry);
    commandsByPlugin.set(key, entries);
  }
  // A task keeps its stop disabled until the projected list reports the same
  // task in another state; the signature strings stay cheap to compare so the
  // panel's own array identity cannot clear the marks every render.
  const backgroundTaskSignature = backgroundTasks
    .map((task) => `${task.task_id}:${task.status}`)
    .join("|");
  useEffect(() => {
    setCancellingTasks([]);
  }, [backgroundTaskSignature]);
  /**
   * Sends one task's stop and blocks its own repeat clicks until the projected
   * list reports another state or the host refuses the command.
   */
  const cancelBackgroundTask = (task: BackgroundTaskSummary) => {
    const handler = onCancelBackgroundTask;
    if (!handler) {
      return;
    }
    setCancellingTasks((tasks) =>
      tasks.includes(task.task_id) ? tasks : [...tasks, task.task_id],
    );
    const release = () => {
      setCancellingTasks((tasks) => tasks.filter((id) => id !== task.task_id));
    };
    const settle = (result: unknown) => {
      // An accepted command stays disabled until the task row itself changes;
      // a refusal, thrown or settled, hands the control back for a retry.
      if (isRejectedCommandResult(result)) {
        release();
      }
    };
    try {
      const pending = handler(task);
      if (
        typeof pending === "object" &&
        pending !== null &&
        typeof (pending as PromiseLike<unknown>).then === "function"
      ) {
        void Promise.resolve(pending).then(settle, release);
      } else {
        settle(pending);
      }
    } catch {
      release();
    }
  };
  const statusLabel = t(hostStatus ? HOST_STATUS_LABEL[hostStatus] : "Unknown");
  const statusTone = hostStatus
    ? HOST_STATUS_TONE[hostStatus]
    : "bg-muted-foreground";
  // A reported Git checkout keeps the row even with nothing uncommitted, so a
  // clean session and a just-merged one do not change the card's height.
  const showsChanges =
    workspace?.kind === "worktree" || workspace?.kind === "main";
  const changeTotals = changes ?? { files: 0, additions: 0, deletions: 0 };
  const mergeConflict = workspace?.merge_conflict ?? null;
  // One icon tracks where the checkout's work sits: a rejected merge marks the
  // workspace until it is retried or ignored, otherwise still in the worktree,
  // committed but ahead of the origin, or already pushed.
  const changeState: ChangeState = mergeConflict
    ? "conflict"
    : changeTotals.files > 0
      ? "uncommitted"
      : // A pending or failed diff read is not proof that the checkout is clean.
        changes != null && push?.state === "ready" && push.ahead === 0
        ? "pushed"
        : "committed";
  const changeStatus = CHANGE_STATUS[changeState];
  const ChangeStatusIcon = changeStatus.icon;
  const fileCountLabel =
    changeTotals.files === 1
      ? t("1 file")
      : t("{count} files", { count: changeTotals.files });
  const statusDetail = mergeConflict
    ? t("Merge conflict on {branch}", { branch: mergeConflict.target_branch })
    : `${t(changeStatus.label)} · ${fileCountLabel}`;
  const taskSteps = useMemo<ToolTodoItem[]>(
    () =>
      stepsStale
        ? (todos ?? []).map((step) =>
            step.status === "in_progress"
              ? { ...step, status: "unknown" }
              : step,
          )
        : (todos ?? []),
    [todos, stepsStale],
  );
  const completedSteps = taskSteps.filter(
    (step) => step.status === "completed",
  ).length;
  const tasksDone = taskSteps.length > 0 && completedSteps === taskSteps.length;
  const stepsPlaceholder = stepsLoading || taskSteps.length === 0;
  const taskPercent = taskSteps.length
    ? Math.round((completedSteps / taskSteps.length) * 100)
    : 0;
  const showsSteps = taskSteps.length > 0 || stepsLoading || stepsStale;
  const stepsListRef = useRef<HTMLUListElement | null>(null);
  useEffect(() => {
    if (stepsLoading) {
      return;
    }
    const list = stepsListRef.current;
    if (!list || taskSteps.length === 0) {
      return;
    }
    const behavior = window.matchMedia("(prefers-reduced-motion: reduce)")
      .matches
      ? "auto"
      : "smooth";
    const maxScroll = Math.max(0, list.scrollHeight - list.clientHeight);
    if (maxScroll === 0) {
      return;
    }
    if (taskSteps.every((step) => step.status === "completed")) {
      list.scrollTo?.({ top: maxScroll, behavior });
      return;
    }
    const active = list.querySelector<HTMLElement>(
      '[data-session-context-step-status="in_progress"]',
    );
    if (!active) {
      return;
    }
    const previous = active.previousElementSibling as HTMLElement | null;
    const maxPeek = Math.max(0, list.clientHeight - active.offsetHeight - 4);
    const peek = previous ? Math.min(previous.offsetHeight + 2, maxPeek) : 0;
    const top = Math.max(0, Math.min(maxScroll, active.offsetTop - peek));
    if (Math.abs(list.scrollTop - top) >= 0.5) {
      list.scrollTo?.({ top, behavior });
    }
  }, [stepsLoading, taskSteps]);
  // The conversation's markdown deliverables, newest first; the section stays
  // absent until a write tool produced one.
  const artifactRows = artifacts ?? [];
  const hiddenSet = new Set<ContextPanelItem>(hiddenItems ?? localHiddenItems);
  const showsSubagentsSection = subagents.length > 0;
  const showsPluginsSection =
    installedPlugins.length > 0 && !hiddenSet.has("plugins");
  const clearPluginsCloseTimer = () => {
    if (pluginsCloseTimerRef.current !== null) {
      window.clearTimeout(pluginsCloseTimerRef.current);
      pluginsCloseTimerRef.current = null;
    }
  };
  const closePluginsPopover = () => {
    clearPluginsCloseTimer();
    setPluginsOpen(false);
  };
  const schedulePluginsClose = () => {
    clearPluginsCloseTimer();
    pluginsCloseTimerRef.current = window.setTimeout(() => {
      pluginsCloseTimerRef.current = null;
      setPluginsOpen(false);
    }, 120);
  };
  const openPluginsPopover = () => {
    clearPluginsCloseTimer();
    const rect = pluginsSectionRef.current?.getBoundingClientRect();
    if (rect) {
      const viewport = window.innerWidth || 0;
      setPluginsPosition({
        top: rect.bottom + 4,
        right: Math.max(8, viewport - rect.right),
      });
    }
    setPluginsOpen(true);
  };
  const handlePluginsBlur = (event: { relatedTarget: EventTarget | null }) => {
    const next = event.relatedTarget as Node | null;
    if (
      next &&
      (pluginsSectionRef.current?.contains(next) ||
        pluginsPopoverRef.current?.contains(next))
    ) {
      return;
    }
    schedulePluginsClose();
  };
  useEscapeDismiss(pluginsOpen, closePluginsPopover);
  useEffect(() => {
    if (showsPluginsSection) {
      return;
    }
    closePluginsPopover();
  }, [showsPluginsSection]);
  useEffect(
    () => () => {
      clearPluginsCloseTimer();
    },
    [],
  );
  useEffect(() => {
    if (!pluginsOpen) {
      return;
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (
        target &&
        (pluginsSectionRef.current?.contains(target) ||
          pluginsPopoverRef.current?.contains(target))
      ) {
        return;
      }
      setPluginsOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [pluginsOpen]);
  useEscapeDismiss(customizeOpen, () => setCustomizeOpen(false));
  useEffect(() => {
    if (!customizeOpen) {
      return;
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (
        target &&
        (customizeTriggerRef.current?.contains(target) ||
          customizePopoverRef.current?.contains(target))
      ) {
        return;
      }
      setCustomizeOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [customizeOpen]);
  const toggleCustomize = () => {
    if (customizeOpen) {
      setCustomizeOpen(false);
      return;
    }
    const rect = customizeTriggerRef.current?.getBoundingClientRect();
    const viewport = window.innerWidth || 0;
    setCustomizePosition({
      top: (rect?.bottom ?? 0) + 6,
      right: Math.max(8, viewport - (rect?.right ?? viewport)),
    });
    setCustomizeOpen(true);
  };
  const setContextItemVisible = (item: ContextPanelItem, visible: boolean) => {
    const nextHidden = new Set<ContextPanelItem>(
      hiddenItems ?? localHiddenItems,
    );
    if (visible) {
      nextHidden.delete(item);
    } else {
      nextHidden.add(item);
    }
    const next = CONTEXT_PANEL_ITEMS.filter((entry) => nextHidden.has(entry));
    onHiddenItemsChange?.(next);
    setLocalHiddenItems(next);
  };
  const resetContextItems = () => {
    onHiddenItemsChange?.([]);
    setLocalHiddenItems([]);
  };
  const contextShortcuts: {
    item: "files" | "browser";
    label: string;
    unavailable: string;
    icon: LucideIcon;
    canOpen: boolean;
    onOpen: () => void;
  }[] = [];
  if (onOpenFiles && !hiddenSet.has("files")) {
    contextShortcuts.push({
      item: "files",
      label: "Files",
      unavailable: "Files need a project workspace.",
      icon: FolderTree,
      canOpen: canOpenFiles !== false,
      onOpen: onOpenFiles,
    });
  }
  if (onOpenBrowser && !hiddenSet.has("browser")) {
    contextShortcuts.push({
      item: "browser",
      label: "Browser",
      unavailable: "Browser is unavailable on this host.",
      icon: Globe,
      canOpen: canOpenBrowser !== false,
      onOpen: onOpenBrowser,
    });
  }

  return (
    <div
      data-testid="session-context-panel"
      className="flex w-full flex-col overflow-hidden rounded-card border border-border bg-surface-raised"
    >
      <div className="flex min-w-0 items-center gap-1.5 px-2.5 py-2">
        <Laptop
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span
          title={hostName}
          className="min-w-0 flex-1 truncate text-xs font-medium text-foreground"
        >
          {hostName}
        </span>
        {threadMode === "orchestrator" || threadMode === "standard" ? (
          <span
            data-session-context-thread-mode={threadMode}
            className="shrink-0 text-[11px] text-muted-foreground"
          >
            {threadMode === "orchestrator" ? t("Orchestrator") : t("Standard")}
          </span>
        ) : null}
        <span
          role="img"
          aria-label={statusLabel}
          title={statusLabel}
          data-testid="session-context-host-status"
          className={cn("size-1.5 shrink-0 rounded-full", statusTone)}
        />
        <button
          ref={customizeTriggerRef}
          type="button"
          data-testid="session-context-customize"
          aria-label={t("Customize session context")}
          title={t("Customize session context")}
          aria-haspopup="dialog"
          aria-expanded={customizeOpen}
          onClick={toggleCustomize}
          className="inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <SlidersHorizontal aria-hidden="true" className="size-3.5" />
        </button>
      </div>

      {contextShortcuts.length > 0 ? (
        <div
          className="border-t border-border"
          data-testid="session-context-shortcuts"
        >
          {contextShortcuts.map((shortcut) => {
            const Icon = shortcut.icon;
            const reason = shortcut.canOpen ? null : t(shortcut.unavailable);
            return (
              <button
                key={shortcut.item}
                type="button"
                data-testid={`session-context-shortcut-${shortcut.item}`}
                aria-label={t(shortcut.label)}
                title={reason ?? t(shortcut.label)}
                disabled={!shortcut.canOpen}
                onClick={() => {
                  if (shortcut.canOpen) {
                    shortcut.onOpen();
                  }
                }}
                className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-2 text-left text-xs transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-55 disabled:hover:bg-transparent"
              >
                <Icon
                  aria-hidden="true"
                  className="size-3.5 shrink-0 text-muted-foreground"
                />
                <span className="shrink-0 text-xs text-foreground">
                  {t(shortcut.label)}
                </span>
                {reason ? (
                  <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
                    {reason}
                  </span>
                ) : (
                  <ChevronRight
                    aria-hidden="true"
                    className="ml-auto size-3 shrink-0 text-muted-foreground"
                  />
                )}
              </button>
            );
          })}
        </div>
      ) : null}

      {showsChanges && !hiddenSet.has("reviewChanges") ? (
        <div
          className="border-t border-border"
          data-testid="session-context-changes"
        >
          <div className="flex min-w-0 items-center">
            <button
              type="button"
              data-testid="session-context-changes-open"
              title={
                changesStatus === "ready"
                  ? `${statusDetail} · ${t("Open in Review")}`
                  : t("Open in Review")
              }
              onClick={onOpenChanges}
              className="flex min-w-0 flex-1 cursor-pointer items-center gap-1 px-2.5 py-2 text-left text-xs transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <FileDiff
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
              <span className="shrink-0 text-muted-foreground">
                {t("Changes")}
              </span>
              {changesStatus === "loading" ? (
                <>
                  <span
                    data-testid="session-context-changes-loading"
                    className="inline-flex shrink-0"
                  >
                    <Spinner size="md" className="shrink-0" />
                  </span>
                  <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
                    {t("Reading changes…")}
                  </span>
                  <ChevronRight
                    aria-hidden="true"
                    className="size-3 shrink-0 text-muted-foreground"
                  />
                </>
              ) : changesStatus === "error" ? (
                <>
                  <TriangleAlert
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-warning"
                  />
                  <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
                    {t("Could not read changes.")}
                  </span>
                </>
              ) : (
                <>
                  <span
                    role="img"
                    aria-label={t(changeStatus.label)}
                    title={statusDetail}
                    data-testid="session-context-changes-status"
                    className={cn(
                      "inline-grid size-3.5 shrink-0 place-items-center",
                      changeStatus.tone,
                    )}
                  >
                    <ChangeStatusIcon aria-hidden="true" className="size-3.5" />
                  </span>
                  <span className="shrink-0 whitespace-nowrap text-[11px] text-muted-foreground">
                    {fileCountLabel}
                  </span>
                  <span className="ml-auto flex shrink-0 items-center gap-1.5 tabular-nums">
                    <span
                      data-testid="session-context-changes-additions"
                      className="text-success"
                    >
                      +{changeTotals.additions}
                    </span>
                    <span
                      data-testid="session-context-changes-deletions"
                      className="text-danger"
                    >
                      -{changeTotals.deletions}
                    </span>
                  </span>
                  <ChevronRight
                    aria-hidden="true"
                    className="size-3 shrink-0 text-muted-foreground"
                  />
                </>
              )}
            </button>
            {changesStatus === "error" ? (
              <button
                type="button"
                data-testid="session-context-changes-retry"
                onClick={onRetryChanges}
                className="mr-2 shrink-0 cursor-pointer text-[11px] text-muted-foreground underline underline-offset-2 hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
              >
                {t("Retry")}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}

      {contextUsage && contextUsage.window_tokens > 0 ? (
        <ContextUsageSection usage={contextUsage} live={contextUsageLive} />
      ) : null}

      {showsSteps && !hiddenSet.has("steps") ? (
        <div
          className="border-t border-border"
          data-testid="session-context-tasks"
        >
          <div className="flex min-w-0 items-center gap-1.5 px-2.5 pt-2 pb-1.5">
            <ListTodo
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <span className="text-xs font-semibold text-foreground">
              {t("Steps")}
            </span>
            <span
              data-testid="session-context-tasks-count"
              className="ml-auto shrink-0 text-[0.7rem] text-muted-foreground tabular-nums"
            >
              {stepsPlaceholder
                ? "—/—"
                : `${completedSteps}/${taskSteps.length}`}
            </span>
          </div>
          <div className="mx-2.5 mb-1.5 h-[3px] overflow-hidden rounded-full bg-surface-muted">
            <div
              data-testid="session-context-tasks-progress"
              className={cn(
                "h-full rounded-full transition-[width] duration-200",
                !stepsPlaceholder && tasksDone ? "bg-success" : "bg-accent",
              )}
              style={{ width: `${stepsPlaceholder ? 0 : taskPercent}%` }}
            />
          </div>
          {stepsLoading ? (
            <>
              <ul
                aria-label={t("Steps")}
                aria-busy="true"
                data-testid="session-context-tasks-loading"
                className="flex max-h-[176px] flex-col gap-1.5 overflow-hidden px-2.5 pb-1.5"
              >
                {[84, 66, 73].map((width) => (
                  <li key={width} className="flex items-center gap-1.5">
                    <Skeleton className="size-3.5 shrink-0 rounded-full" />
                    <Skeleton
                      className="h-3 rounded"
                      style={{ width: `${width}%` }}
                    />
                  </li>
                ))}
              </ul>
              <p
                role="status"
                className="flex items-center gap-1.5 px-2.5 pb-2 text-[0.7rem] text-muted-foreground"
              >
                <Spinner size="md" className="shrink-0" />
                {t("Reading steps…")}
              </p>
            </>
          ) : (
            <>
              {stepsStale ? (
                <div
                  role="alert"
                  data-testid="session-context-tasks-stale"
                  className="mx-2.5 mb-1.5 flex items-center gap-1.5 rounded-md border border-warning/30 bg-warning-surface px-2 py-1 text-[0.65rem] leading-snug text-warning"
                >
                  <TriangleAlert
                    aria-hidden="true"
                    className="size-3.5 shrink-0"
                  />
                  <span className="min-w-0 flex-1">
                    {t("Steps may be out of date.")}
                  </span>
                  {onRetrySteps ? (
                    <button
                      type="button"
                      data-testid="session-context-tasks-retry"
                      onClick={onRetrySteps}
                      className="shrink-0 cursor-pointer underline underline-offset-2 hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
                    >
                      {t("Retry")}
                    </button>
                  ) : null}
                </div>
              ) : null}
              {taskSteps.length > 0 ? (
                <ul
                  ref={stepsListRef}
                  aria-label={t("Steps")}
                  data-testid="session-context-tasks-list"
                  className="relative max-h-[176px] overflow-y-auto overscroll-y-none px-1.5 pb-2"
                >
                  {taskSteps.map((step, index) => {
                    const statusLabel =
                      step.status === "in_progress"
                        ? "in progress"
                        : step.status;
                    return (
                      <li
                        key={`${index}-${step.text}`}
                        data-session-context-step={index}
                        data-session-context-step-status={step.status}
                        className="flex min-w-0 items-start gap-1.5 rounded-sm px-1 py-1"
                      >
                        <StatusIcon
                          kind={
                            step.status === "completed"
                              ? "done"
                              : step.status === "in_progress"
                                ? "running"
                                : step.status === "unknown"
                                  ? "unknown"
                                  : "draft"
                          }
                          size="sm"
                          label={t(statusLabel)}
                          className="mt-px"
                        />
                        <span
                          className={cn(
                            "min-w-0 flex-1 text-xs font-medium break-words",
                            step.status === "completed"
                              ? "text-muted-foreground line-through"
                              : step.status === "in_progress"
                                ? "text-foreground"
                                : step.status === "unknown"
                                  ? "text-warning"
                                  : "text-foreground/85",
                          )}
                        >
                          {step.text}
                        </span>
                      </li>
                    );
                  })}
                </ul>
              ) : null}
            </>
          )}
        </div>
      ) : null}

      {artifactRows.length > 0 && !hiddenSet.has("artifacts") ? (
        <div
          className="border-t border-border"
          data-testid="session-context-artifacts"
        >
          <button
            type="button"
            aria-expanded={artifactsOpen}
            data-testid="session-context-artifacts-toggle"
            onClick={() => setArtifactsOpen((open) => !open)}
            className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-2 text-left text-xs transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <FileText
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <span className="text-xs font-semibold text-foreground">
              {t("Artifacts")}
            </span>
            <span
              data-testid="session-context-artifacts-count"
              className="ml-auto shrink-0 text-[11px] text-muted-foreground tabular-nums"
            >
              {`(${artifactRows.length})`}
            </span>
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3 shrink-0 text-muted-foreground transition-transform",
                artifactsOpen && "rotate-90",
              )}
            />
          </button>
          {artifactsOpen ? (
            <ul
              aria-label={t("Artifacts")}
              data-testid="session-context-artifacts-list"
              className="max-h-[176px] overflow-y-auto overscroll-y-none px-1.5 pb-2"
            >
              {artifactRows.map((artifact) => {
                const { name, directory } = artifactPathParts(artifact.path);
                const kind =
                  artifact.kind ?? classifySessionArtifact(artifact.path);
                const badgeLabel = artifactKindLabel(kind);
                const pinned = artifact.pinned === true;
                return (
                  <li
                    key={artifact.id ?? artifact.path}
                    className="flex items-start gap-1"
                  >
                    <button
                      type="button"
                      data-session-context-artifact={artifact.path}
                      data-artifact-kind={kind}
                      data-artifact-pinned={pinned ? "true" : undefined}
                      title={artifact.path}
                      onClick={() => onOpenArtifact?.(artifact.path)}
                      className="flex min-w-0 flex-1 cursor-pointer items-start gap-1.5 rounded-sm px-1 py-1 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                    >
                      <FileText
                        aria-hidden="true"
                        className="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
                      />
                      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <span className="flex min-w-0 items-center gap-1">
                          <Badge
                            tone={artifactKindTone(kind)}
                            data-testid="session-context-artifact-kind"
                            className="shrink-0 px-1 py-0 text-[9.5px] leading-[14px]"
                          >
                            {t(badgeLabel)}
                          </Badge>
                          <span className="min-w-0 truncate text-xs font-medium text-foreground">
                            {name}
                          </span>
                        </span>
                        <span className="min-w-0 truncate font-mono text-[0.65rem] text-muted-foreground">
                          {directory}
                        </span>
                      </span>
                      <span className="shrink-0 text-[0.7rem] text-muted-foreground tabular-nums">
                        {formatRelativeActivity(
                          artifact.updatedAt,
                          Date.now(),
                          t,
                        )}
                      </span>
                    </button>
                    <button
                      type="button"
                      aria-pressed={pinned}
                      aria-label={
                        pinned
                          ? t("Unpin {name}", { name })
                          : t("Pin {name}", { name })
                      }
                      title={t("Pin as default handoff context")}
                      disabled={!onSetArtifactPinned}
                      data-testid="session-context-artifact-pin"
                      data-session-context-artifact-pin={artifact.path}
                      onClick={() => onSetArtifactPinned?.(artifact, !pinned)}
                      className={cn(
                        "mt-1 shrink-0 cursor-pointer rounded-sm border px-1.5 py-0.5 text-[10px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45",
                        pinned
                          ? "border-accent/40 bg-accent/15 text-accent"
                          : "border-border bg-surface text-muted-foreground hover:border-border-strong hover:text-foreground",
                      )}
                    >
                      {pinned ? t("Pinned") : t("Pin")}
                    </button>
                  </li>
                );
              })}
            </ul>
          ) : null}
        </div>
      ) : null}

      {showsAgentWorkersSection && !hiddenSet.has("subagents") ? (
        <div
          className="border-t border-border"
          data-testid="session-context-agent-workers"
        >
          <div className="flex items-center gap-1.5 px-2.5 py-2">
            <span className="text-xs font-semibold text-foreground">
              {t("Agent Workers")}
            </span>
            <Badge
              tone="neutral"
              data-testid="session-context-agent-team-slots"
              title={t("Agent Team concurrency slots")}
              className="shrink-0 px-1.5 py-0 text-[10px] leading-[15px] tabular-nums"
            >
              {`${agentTeamActiveCount}/${agentTeamMaxConcurrency}`}
            </Badge>
          </div>
          <button
            type="button"
            aria-expanded={costBreakdownOpen}
            data-testid="session-context-cost-rollup"
            onClick={() => setCostBreakdownOpen((open) => !open)}
            className="mx-2.5 mb-1.5 flex w-[calc(100%-1.25rem)] cursor-pointer flex-col gap-1.5 rounded-md border border-border bg-surface-muted px-2 py-1.5 text-left transition-colors hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <span className="flex items-center justify-between gap-2 text-xs">
              <span className="text-muted-foreground">
                {t("Session-wide cost")}
              </span>
              <span
                data-testid="session-context-cost-total"
                className="flex items-center gap-1.5 font-semibold text-foreground tabular-nums"
              >
                <span>
                  {`${costTotalLabel} · ${formatCompactTokens(costSummary.tokens)} tok`}
                </span>
                {costSummary.partial ? (
                  <Badge
                    tone="warning"
                    data-testid="session-context-cost-partial"
                    title={t(
                      "Some turns or workers did not report a finite cost",
                    )}
                    className="px-1 py-0 text-[9.5px] leading-[13px]"
                  >
                    {t("Partial cost")}
                  </Badge>
                ) : null}
              </span>
            </span>
            <span className="flex items-center justify-between gap-2 text-[10px] text-muted-foreground tabular-nums">
              <span
                data-testid="session-context-cost-duration"
                title={t("Total elapsed time across Main Session and workers")}
              >
                {`${t("Duration")} ${formatElapsed(0, costSummary.durationMs, undefined, t)}`}
              </span>
              <span
                data-testid="session-context-cost-item-count"
                title={t("Main Session plus {count} workers", {
                  count: Math.max(0, costSummary.items.length - 1),
                })}
              >
                {`${costSummary.items.length} ${t("agents")}`}
              </span>
            </span>
            {costTotalWeight > 0 ? (
              <span className="flex h-1.5 overflow-hidden rounded-full bg-border">
                {costItemsWithWeight.map(({ item, weight }, index) =>
                  weight > 0 ? (
                    <span
                      key={item.key}
                      aria-hidden="true"
                      className={cn(
                        ["bg-accent", "bg-success", "bg-warning", "bg-danger"][
                          index % 4
                        ],
                      )}
                      style={{ width: `${(weight / costTotalWeight) * 100}%` }}
                    />
                  ) : null,
                )}
              </span>
            ) : null}
          </button>
          {costBreakdownOpen ? (
            <ul
              aria-label={t("Cost breakdown")}
              data-testid="session-context-cost-breakdown"
              className="flex flex-col gap-0.5 px-3 pb-1.5 text-[10px] text-muted-foreground tabular-nums"
            >
              {costSummary.items.map((item) => (
                <li
                  key={item.key}
                  data-cost-item={item.key}
                  className="flex items-center justify-between gap-2"
                >
                  <span className="min-w-0 truncate">
                    {item.key === "main_session"
                      ? t("Main Session")
                      : item.label}
                  </span>
                  <span className="shrink-0">
                    {`${
                      item.costUsd === null ? "—" : formatUsd(item.costUsd)
                    } · ${formatCompactTokens(item.tokens)}${
                      item.missingCost ? ` · ${t("Partial")}` : ""
                    }`}
                  </span>
                </li>
              ))}
            </ul>
          ) : null}
          {workerRows.length > 0 ? (
            <div className="flex flex-col pb-1">
              {workerGroups.map((group) => (
                <div
                  key={group.bucket}
                  data-session-context-agent-group={group.bucket}
                  className="flex flex-col"
                >
                  <div className="flex items-center justify-between gap-2 px-2.5 pt-1.5 pb-0.5 text-[10px] font-semibold text-muted-foreground">
                    <span className="min-w-0 truncate">{group.title}</span>
                    <span
                      className={cn(
                        "shrink-0 tabular-nums",
                        group.allDone && "text-success",
                      )}
                    >
                      {group.allDone
                        ? `${group.workers.length} ✓`
                        : group.workers.length}
                    </span>
                  </div>
                  <ul className="flex flex-col">
                    {group.workers.map((worker) => {
                      const waiting = workerWaitingDecision(worker);
                      const title = agentWorkerTitle(worker);
                      const statusText = workerCompactStatus(
                        worker,
                        t,
                        workerReviewLimit,
                      );
                      const statusLabel = t(
                        agentWorkerStatusMeta(worker.status).label,
                      );
                      const accessibleStatus =
                        statusText === statusLabel || statusText === "✓"
                          ? statusLabel
                          : `${statusLabel} · ${statusText}`;
                      return (
                        <li key={worker.worker_id}>
                          <button
                            type="button"
                            aria-label={`${workerAtHandle(worker)} · ${accessibleStatus}`}
                            data-session-context-agent-worker={worker.worker_id}
                            data-session-context-agent-worker-status={
                              worker.status
                            }
                            data-session-context-agent-worker-progress={
                              workerProgressPercent(worker) ?? undefined
                            }
                            title={title}
                            onClick={() =>
                              openWorker?.(worker.worker_id, title)
                            }
                            className={cn(
                              "flex w-full cursor-pointer items-center gap-1.5 border-l-2 py-1.5 pr-2.5 pl-2.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                              waiting
                                ? "border-l-warning bg-warning-surface/25"
                                : "border-l-transparent",
                            )}
                          >
                            <WorkerStatusMark worker={worker} />
                            <AgentLogo
                              providerId={worker.provider}
                              className="size-3.5 shrink-0 text-foreground/75"
                            />
                            <span
                              className={cn(
                                "min-w-0 flex-1 truncate font-mono text-[11.5px]",
                                waiting ? "text-warning" : "text-foreground",
                              )}
                            >
                              {workerDisplayHandle(worker)}
                            </span>
                            <span
                              className={cn(
                                "shrink-0 text-[10.5px] tabular-nums",
                                waiting
                                  ? "font-medium text-warning"
                                  : "text-muted-foreground",
                              )}
                            >
                              {statusText}
                            </span>
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                </div>
              ))}
            </div>
          ) : (
            <p className="px-2.5 pb-2 text-[11px] text-muted-foreground">
              {t("No Agent Workers yet.")}
            </p>
          )}
        </div>
      ) : null}

      {showsSubagentsSection && !hiddenSet.has("subagents") ? (
        <div
          className="border-t border-border"
          data-testid="session-context-subagents"
        >
          <div className="flex items-center gap-1.5 px-2.5 py-2">
            <span className="text-xs font-semibold text-foreground">
              {t("Native Subagents")}
            </span>
            {running.length > 0 ? (
              <span className="text-2xs text-muted-foreground">
                {t("{count} running", { count: running.length })}
              </span>
            ) : null}
          </div>
          {running.length > 0 ? (
            <ul aria-label={t("Running subagents")} className="flex flex-col">
              {running.map((run) => {
                const progress = runningProgress(run);
                return (
                  <li key={run.subagent_id}>
                    <button
                      type="button"
                      data-session-context-running-run={run.subagent_id}
                      title={run.title.trim() || run.subagent_id}
                      onClick={() => onOpenSubagent(run.subagent_id, run.title)}
                      className={cn(
                        "flex w-full cursor-pointer gap-1.5 rounded-sm px-2.5 py-1.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                        progress ? "items-start" : "items-center",
                      )}
                    >
                      <span className={progress ? "mt-1 flex" : "flex"}>
                        <SubagentStatusDot run={run} />
                      </span>
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span className="min-w-0 truncate text-xs font-medium text-foreground">
                          {run.title.trim() || run.subagent_id}
                        </span>
                        {progress ? (
                          <span className="min-w-0 truncate text-[0.7rem] text-muted-foreground">
                            {progress}
                          </span>
                        ) : null}
                      </span>
                      <span className="shrink-0 text-[0.7rem] text-muted-foreground tabular-nums">
                        {formatElapsed(
                          run.started_at,
                          run.finished_at,
                          undefined,
                          t,
                        )}
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
          ) : null}
          {history.length > 0 ? (
            <div className="border-t border-border">
              <button
                type="button"
                aria-expanded={historyOpen}
                data-session-context-history-toggle
                onClick={() => setHistoryOpen((open) => !open)}
                className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              >
                {t("History ({count})", { count: history.length })}
                {historyOpen ? (
                  <ChevronDown
                    aria-hidden="true"
                    className="ml-auto size-3 shrink-0"
                  />
                ) : (
                  <ChevronRight
                    aria-hidden="true"
                    className="ml-auto size-3 shrink-0"
                  />
                )}
              </button>
              {historyOpen ? (
                <ul
                  aria-label={t("Subagent history")}
                  data-session-context-history
                  className="max-h-60 overflow-y-auto overscroll-y-none border-t border-border"
                >
                  {history.map((run) => (
                    <li key={run.subagent_id}>
                      <button
                        type="button"
                        data-session-context-history-run={run.subagent_id}
                        title={run.title.trim() || run.subagent_id}
                        onClick={() =>
                          onOpenSubagent(run.subagent_id, run.title)
                        }
                        className="flex w-full cursor-pointer items-center gap-1.5 rounded-sm px-2.5 py-1.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                      >
                        <SubagentStatusDot run={run} />
                        <span className="min-w-0 flex-1 truncate text-xs text-foreground">
                          {run.title.trim() || run.subagent_id}
                        </span>
                        <span className="shrink-0 text-[0.7rem] text-muted-foreground tabular-nums">
                          {formatElapsed(
                            run.started_at,
                            run.finished_at,
                            undefined,
                            t,
                          )}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      {showsBackgroundTasks && !hiddenSet.has("backgroundTasks") ? (
        <div
          className="border-t border-border"
          data-testid="session-context-background-tasks"
        >
          <button
            type="button"
            aria-expanded={backgroundTasksOpen}
            data-testid="session-context-background-tasks-toggle"
            onClick={() => setBackgroundTasksOpen((open) => !open)}
            className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-2 text-left text-xs transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <span className="min-w-0 flex-1 truncate text-xs font-semibold text-foreground">
              {t("Background Tasks")}
            </span>
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3 shrink-0 text-muted-foreground transition-transform",
                backgroundTasksOpen && "rotate-90",
              )}
            />
          </button>
          {backgroundTasksOpen ? (
            <div
              data-testid="session-context-background-tasks-body"
              className="max-h-[240px] overflow-y-auto overscroll-y-none pb-1.5"
            >
              {runningBackgroundTasks.length > 0 ? (
                <ul
                  aria-label={t("Running background tasks")}
                  className="flex flex-col"
                >
                  {runningBackgroundTasks.map((task) => (
                    <li key={task.task_id}>
                      <BackgroundTaskRow
                        task={task}
                        running
                        onOpen={(taskId) => onOpenBackgroundTask?.(taskId)}
                        onCancel={cancelBackgroundTask}
                        cancelling={cancellingTasks.includes(task.task_id)}
                      />
                    </li>
                  ))}
                </ul>
              ) : null}
              {historyBackgroundTasks.length > 0 ? (
                <div
                  className={cn(
                    runningBackgroundTasks.length > 0 &&
                      "border-t border-border",
                  )}
                >
                  <button
                    type="button"
                    aria-expanded={backgroundHistoryOpen}
                    data-session-context-bg-history-toggle
                    onClick={() => setBackgroundHistoryOpen((open) => !open)}
                    className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    <span className="min-w-0 flex-1 truncate">
                      {t("History ({count})", {
                        count: historyBackgroundTasks.length,
                      })}
                    </span>
                    <ChevronRight
                      aria-hidden="true"
                      className={cn(
                        "size-3 shrink-0 transition-transform",
                        backgroundHistoryOpen && "rotate-90",
                      )}
                    />
                  </button>
                  {backgroundHistoryOpen ? (
                    <ul
                      aria-label={t("Background task history")}
                      data-session-context-bg-history
                      className="flex flex-col border-t border-border"
                    >
                      {historyBackgroundTasks.map((task) => (
                        <li key={task.task_id}>
                          <BackgroundTaskRow
                            task={task}
                            running={false}
                            onOpen={(taskId) => onOpenBackgroundTask?.(taskId)}
                            onCancel={cancelBackgroundTask}
                            cancelling={false}
                          />
                        </li>
                      ))}
                    </ul>
                  ) : null}
                </div>
              ) : null}
              {hostServiceBackgroundTasks.length > 0 ? (
                <div
                  data-testid="session-context-host-services"
                  className="border-t border-border"
                >
                  <button
                    type="button"
                    aria-expanded={hostServicesOpen}
                    data-testid="session-context-host-services-toggle"
                    onClick={() => setHostServicesOpen((open) => !open)}
                    className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    <span
                      data-testid="session-context-host-services-summary"
                      className="min-w-0 flex-1 truncate"
                    >
                      {t("Host services ({count})", {
                        count: hostServiceBackgroundTasks.length,
                      })}
                    </span>
                    <ChevronRight
                      aria-hidden="true"
                      className={cn(
                        "size-3 shrink-0 transition-transform",
                        hostServicesOpen && "rotate-90",
                      )}
                    />
                  </button>
                  {hostServicesOpen ? (
                    <ul
                      aria-label={t("Host services")}
                      data-testid="session-context-host-services-list"
                      className="flex flex-col border-t border-border"
                    >
                      {hostServiceBackgroundTasks.map((task) => (
                        <li key={task.task_id}>
                          <BackgroundTaskRow
                            task={task}
                            running={task.status === "running"}
                            onOpen={(taskId) => onOpenBackgroundTask?.(taskId)}
                            onCancel={cancelBackgroundTask}
                            cancelling={cancellingTasks.includes(task.task_id)}
                          />
                        </li>
                      ))}
                    </ul>
                  ) : null}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      {showsPluginsSection ? (
        <fieldset
          ref={pluginsSectionRef}
          aria-label={t("Plugins")}
          className="m-0 min-w-0 border-0 border-t border-border p-0"
          data-testid="session-context-plugins"
          onMouseEnter={openPluginsPopover}
          onMouseLeave={schedulePluginsClose}
          onFocusCapture={openPluginsPopover}
          onBlurCapture={handlePluginsBlur}
        >
          <div
            data-testid="session-context-plugins-row"
            className="flex min-w-0 items-center gap-1.5 px-2.5 py-2 text-xs"
          >
            <Puzzle
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <span className="shrink-0 text-xs text-foreground">
              {t("Plugins")}
            </span>
            <span className="ml-auto flex min-w-0 items-center gap-0.5 overflow-hidden">
              {installedPlugins.map((plugin) => {
                const pluginName = plugin.name || plugin.qualified_key;
                const settingsCategory =
                  plugin.enabled !== false
                    ? getPluginPrimarySettingsCategory(plugin)
                    : null;
                const Icon = getPluginSectionIcon(
                  getPluginSettingsCategoryEntries(plugin)[0]?.icon,
                );
                if (!settingsCategory || !onOpenPluginSettings) {
                  return (
                    <span
                      key={plugin.qualified_key}
                      data-testid="session-context-plugin"
                      data-plugin-key={plugin.qualified_key}
                      title={
                        plugin.enabled === false
                          ? `${pluginName} · ${t("Disabled")}`
                          : pluginName
                      }
                      className="inline-flex size-5 shrink-0 items-center justify-center text-muted-foreground"
                    >
                      <Icon aria-hidden="true" className="size-3.5" />
                    </span>
                  );
                }
                const label = t("Open {name} settings", {
                  name: pluginName,
                });
                return (
                  <button
                    key={plugin.qualified_key}
                    type="button"
                    data-testid="session-context-plugin"
                    data-plugin-key={plugin.qualified_key}
                    aria-label={label}
                    title={label}
                    onClick={() => {
                      closePluginsPopover();
                      onOpenPluginSettings(plugin);
                    }}
                    className="inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    <Icon aria-hidden="true" className="size-3.5" />
                  </button>
                );
              })}
            </span>
          </div>
          {pluginsOpen
            ? createPortal(
                <div
                  ref={pluginsPopoverRef}
                  role="dialog"
                  aria-label={t("Installed plugins")}
                  data-testid="session-context-plugins-popover"
                  style={{
                    top: pluginsPosition.top,
                    right: pluginsPosition.right,
                  }}
                  onMouseEnter={clearPluginsCloseTimer}
                  onMouseLeave={schedulePluginsClose}
                  className="fixed z-50 flex max-h-[240px] w-[224px] flex-col overflow-y-auto overscroll-y-none rounded-card border border-border-strong bg-surface-raised p-1 text-xs shadow-2xl"
                >
                  <ul
                    aria-label={t("Installed plugins")}
                    className="flex flex-col"
                  >
                    {installedPlugins.map((plugin) => {
                      const commands =
                        commandsByPlugin.get(plugin.qualified_key) ?? [];
                      const pluginName = plugin.name || plugin.qualified_key;
                      const PluginIcon = getPluginSectionIcon(
                        getPluginSettingsCategoryEntries(plugin)[0]?.icon,
                      );
                      return (
                        <li
                          key={plugin.qualified_key}
                          data-plugin-key={plugin.qualified_key}
                        >
                          <div
                            data-testid="session-context-plugin-item"
                            title={plugin.description || undefined}
                            className="flex items-center gap-1.5 px-1.5 py-1.5 text-xs"
                          >
                            <PluginIcon
                              aria-hidden="true"
                              className="size-3.5 shrink-0 text-muted-foreground"
                            />
                            <span
                              className={cn(
                                "min-w-0 flex-1 truncate text-foreground",
                                plugin.enabled === false &&
                                  "text-muted-foreground",
                              )}
                            >
                              {pluginName}
                            </span>
                            {plugin.enabled === false ? (
                              <span className="shrink-0 text-2xs text-muted-foreground">
                                {t("Disabled")}
                              </span>
                            ) : null}
                          </div>
                          {commands.length > 0 && onPluginCommand ? (
                            <div
                              data-testid="session-context-plugin-commands"
                              className="flex flex-col"
                            >
                              {commands.map((entry) => {
                                const CommandIcon = entry.command.icon
                                  ? getPluginSectionIcon(entry.command.icon)
                                  : null;
                                return (
                                  <button
                                    key={`${entry.plugin.qualified_key}:${entry.command.id}`}
                                    type="button"
                                    data-plugin-command={`${entry.plugin.qualified_key}:${entry.command.id}`}
                                    title={
                                      entry.command.description
                                        ? t(entry.command.description)
                                        : undefined
                                    }
                                    onClick={() => {
                                      closePluginsPopover();
                                      onPluginCommand(entry);
                                    }}
                                    className="flex w-full cursor-pointer items-center gap-1.5 rounded-sm px-1.5 py-1.5 text-left text-xs transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                                  >
                                    {CommandIcon ? (
                                      <CommandIcon
                                        aria-hidden="true"
                                        className="size-3.5 shrink-0 text-muted-foreground"
                                      />
                                    ) : null}
                                    <span className="min-w-0 flex-1 truncate text-foreground">
                                      {t(entry.command.title)}
                                    </span>
                                    <ChevronRight
                                      aria-hidden="true"
                                      className="size-3 shrink-0 text-muted-foreground"
                                    />
                                  </button>
                                );
                              })}
                            </div>
                          ) : null}
                        </li>
                      );
                    })}
                  </ul>
                </div>,
                document.body,
              )
            : null}
        </fieldset>
      ) : null}

      {customizeOpen
        ? createPortal(
            <div
              ref={customizePopoverRef}
              role="dialog"
              aria-label={t("Customize session context")}
              data-testid="session-context-customize-popover"
              style={{
                top: customizePosition.top,
                right: customizePosition.right,
              }}
              className="fixed z-50 flex w-[216px] flex-col gap-1 rounded-card border border-border-strong bg-surface-raised p-2 shadow-2xl"
            >
              <label className="flex cursor-not-allowed items-center gap-1.5 rounded-sm px-1 py-1 text-xs text-muted-foreground">
                <input
                  type="checkbox"
                  checked
                  readOnly
                  disabled
                  className="size-3.5 shrink-0 accent-accent"
                />
                <span>{t("Host and connection status")}</span>
              </label>
              <div className="border-t border-border/60" />
              {CONTEXT_PANEL_ITEMS.map((item) => (
                <label
                  key={item}
                  className="flex cursor-pointer items-center gap-1.5 rounded-sm px-1 py-1 text-xs text-foreground hover:bg-surface-muted"
                >
                  <input
                    type="checkbox"
                    checked={!hiddenSet.has(item)}
                    onChange={(event) =>
                      setContextItemVisible(item, event.target.checked)
                    }
                    className="size-3.5 shrink-0 accent-accent"
                  />
                  <span>{t(CONTEXT_PANEL_ITEM_LABELS[item])}</span>
                </label>
              ))}
              <div className="mt-0.5 flex flex-col gap-1 border-t border-border/60 pt-1.5">
                <button
                  type="button"
                  data-testid="session-context-customize-reset"
                  onClick={resetContextItems}
                  className="w-full cursor-pointer rounded-sm px-1 py-1 text-left text-xs font-medium text-accent transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                >
                  {t("Reset to defaults")}
                </button>
                <p className="px-1 text-[10px] leading-snug text-muted-foreground">
                  {t("Display preferences are saved on this device.")}
                </p>
              </div>
            </div>,
            document.body,
          )
        : null}
    </div>
  );
}
