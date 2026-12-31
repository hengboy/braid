import {
  type ComposerDefaultPreferences,
  DEFAULT_COMPOSER_UNDO_SHORTCUT,
  type FavoriteModelPreference,
  NO_PROJECT_ID,
} from "@braid/client-runtime";
import type {
  AgentExtensionEntry,
  AgentExtensionList,
  AgentTeamAgentListResult,
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookListResult,
  AgentTeamWorkerSpawnTarget,
  AgentTeamWorkerSummary,
  AttachmentInfo,
  DeliveryIntent,
  DispatchMode,
  FileSearchResponse,
  HostDescriptor,
  InteractionMode,
  PermissionMode,
  Project,
  ProjectBranchesResponse,
  Thread,
  ThreadArtifact,
  ThreadTeamMode,
  Workspace,
} from "@braid/protocol-ts";
import {
  ArrowUp,
  Check,
  ChevronDown,
  FileText,
  Folder,
  GitBranch,
  Monitor,
  Paperclip,
  Plus,
  Search,
  Sparkles,
  Square,
  SquareSlash,
  Star,
  User,
  Users,
} from "lucide-react";
import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import {
  eventMatchesShortcut,
  resolvedComposerUndoShortcut,
} from "@/app/keyboard-shortcuts";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import {
  type ComposerAnnotation,
  type ComposerContext,
  formatComposerAnnotationsAsMarkdown,
} from "@/lib/composer-annotations";
import { subscribeComposerAnnotationUpdate } from "@/lib/composer-insert";
import { isRejectedCommandResult } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { useMediaQuery } from "@/lib/media";
import { cn } from "@/lib/utils";
import {
  PickerQuotaFooter,
  type ProviderQuotaHttp,
  useProviderQuotas,
} from "../provider-quota";
import {
  type AgentTeamDispatchPlan,
  agentTeamStatusMeta,
  agentTeamWorkerDisplayHandle,
  agentTeamWorkerInFlight,
  findAgentTeamWorker,
  parseAgentTeamMentions,
  resolveAgentTeamDispatch,
  shortAgentTeamModel,
  workerIdForShortId,
  workerShortId,
} from "./agent-team-runs";
import {
  type ComposerMention,
  type ComposerPill,
  claimMentionToken,
  composeExtensionMessage,
  extensionToken,
  filterAgentExtensions,
  insertExtensionToken,
  isExtensionKind,
  isLineStart,
  isValidAgentTeamMentionId,
  matchExtensionTrigger,
  matchSlashTrigger,
  removeExtensionTokens,
  splitExtensionSegments,
} from "./agentExtensions";
import {
  ComposerInput,
  type ComposerInputCaret,
  type ComposerInputChangeKind,
  isComposingKey,
} from "./ComposerInput";
import {
  ComposerPendingAnnotations,
  ComposerPendingContextQuotes,
  ComposerPendingContextTiles,
} from "./ComposerPendingAnnotations";
import {
  ComposerFrostLayer,
  ComposerSeasonalEffect,
} from "./ComposerSeasonalEffect";
import {
  ComposerTaskPacketDrawer,
  type ComposerTaskPacketTarget,
  type ComposerTaskPacketValue,
  defaultComposerTaskPacketValue,
  emptyComposerTaskPacketValue,
} from "./ComposerTaskPacketDrawer";
import {
  beginComposerComposition,
  type ComposerUndoState,
  clearComposerUndo,
  commitComposerComposition,
  createComposerUndoState,
  recordComposerChange,
  undoComposerChange,
} from "./composer-undo";
import type { ResolvedComposerDefaults } from "./composerDefaults";
import { continueListPrefix } from "./composerListContinuation";
import {
  isSupportedPermissionMode,
  normalizePermissionMode,
  PERMISSION_MODE_OPTIONS,
  permissionModeDisabledReason,
  permissionModeOption,
  type SupportedPermissionMode,
  supportedPermissionModes,
} from "./permissionModes";
import { ScratchProjectIcon } from "./thread-card-meta";
import {
  hasThreadDrag,
  readThreadDragIds,
  threadReference,
} from "./thread-drag";

export type ComposerDraft = {
  text: string;
  provider: string;
  model: string;
  reasoningEffort: string | null;
  interactionMode: InteractionMode;
  permissionMode: PermissionMode;
  dispatchMode: DispatchMode;
  deliveryIntent: DeliveryIntent;
  /** Persisted attachment ids carried by this submission. */
  attachments: string[];
  /** Starts the new conversation on an isolated worktree instead of `auto`. */
  worktree?: boolean;
  /** Local branch the new worktree forks from; only sent with `worktree`. */
  worktreeBaseBranch?: string;
  /** Starts the new conversation in the main checkout instead of `auto`. */
  mainCheckout?: boolean;
  /** Agent Team spawn targets extracted from one or more `@<agent>` mentions. */
  agentTeamTargets?: AgentTeamWorkerSpawnTarget[];
  /** Structured quick-dispatch plan for one or more Agent Team target mentions. */
  agentTeamDispatch?: AgentTeamDispatchPlan;
  /** Collaboration mode requested for a new draft thread. */
  teamMode?: ThreadTeamMode;
};

/**
 * Local state of one conversation's composer. The workspace remounts the
 * composer when it switches threads, so unsent input restores the message,
 * attachments, picked agent extensions and posture instead of falling back to
 * the conversation's own creation-time settings.
 */
export type ComposerInputState = {
  text: string;
  attachments: AttachmentInfo[];
  selectedExtensions: AgentExtensionEntry[];
  selectedMentions?: ComposerMention[];
  annotations?: ComposerAnnotation[];
  contexts?: ComposerContext[];
  providerId: string;
  modelId: string;
  reasoningEffort: string;
  permissionMode: PermissionMode;
};

export type ComposerProps = {
  thread: Thread;
  descriptor?: HostDescriptor;
  running: boolean;
  /** Cancels the active turn from the merged send/stop control. */
  onStop?: () => void;
  /** Whether the active turn's stop is already in flight. */
  stopping?: boolean;
  /** Keeps the queue after the in-flight stop. */
  onHoldQueue?: () => void;
  onSubmit: (draft: ComposerDraft) => void | boolean | Promise<void | boolean>;
  /** Workspace of the thread; a cleaned workspace disables sending. */
  workspace?: Workspace | null;
  /**
   * Branch to name while no thread workspace is bound yet, so a draft still
   * shows the target project's current branch instead of "No branch".
   */
  branchName?: string;
  /**
   * Whether the target project is a Git repository this host can isolate.
   * `false` disables the isolated-worktree action and names the reason; an
   * absent value keeps it available for hosts without the repository probe.
   */
  repositoryAvailable?: boolean;
  /**
   * Local branches of the draft's target project, listed by the draft branch
   * picker. A null or absent value leaves the picker loading its own state.
   */
  projectBranches?: ProjectBranchesResponse | null;
  /** Whether the branch read is in flight; the picker disables itself. */
  projectBranchesFetching?: boolean;
  /** Whether the branch read failed; the picker offers a retry. */
  projectBranchesError?: boolean;
  /** Re-reads the branch list when the draft picker opens or a retry is asked. */
  onRefreshProjectBranches?: () => void;
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Known hosts; more than one with `onSelectHost` makes the control interactive. */
  hosts?: { hostId: string; displayName: string }[];
  activeHostId?: string;
  onSelectHost?: (hostId: string) => void;
  /**
   * Desktop management path: turns the Host slot into a dialog trigger that
   * shows the mounted host switcher panel above the composer.
   */
  onToggleHosts?: () => void;
  /** Whether the host switcher panel is open, mirrored into `aria-expanded`. */
  hostsOpen?: boolean;
  /** Closes the host switcher panel on Escape or an outside pointer press. */
  onCloseHosts?: () => void;
  /** Mounted host switcher panel, revealed while `hostsOpen` is true. */
  hostSwitcher?: ReactNode;
  /** Pending approvals across every connected host, shown on the trigger. */
  pendingApprovals?: number;
  /** Known projects offered by the project control. */
  projects?: Project[];
  selectedProjectId?: string | null;
  onSelectProject?: (projectId: string) => void;
  /** Selects the hidden "No Project" scratch space, ensuring it exists. */
  onSelectNoProject?: () => void;
  /** Opens the unified Add Project modal on its Sources view. */
  onNewProject?: () => void;
  /** Creates a thread for the selected project in the requested checkout mode. */
  onStartThread?: (
    mode: "auto" | "worktree" | "main",
    worktreeBaseBranch?: string,
  ) => void;
  /** Persisted favorite model pairs, complete rather than host-filtered. */
  favoriteModels?: FavoriteModelPreference[];
  /** Adds or removes one favorite pair without selecting the model. */
  onToggleFavoriteModel?: (providerId: string, modelId: string) => void;
  /**
   * Asks the host for a current provider catalog whenever the model picker
   * opens. The caller owns the request's failures, so a refresh never blocks
   * or closes the picker.
   */
  onRefreshProviders?: () => void;
  /** Local-only official plan quota HTTP surface for the model picker. */
  providerQuotaHttp?: ProviderQuotaHttp;
  providerQuotaLocalOnly?: boolean;
  /** Host id whose quota cache key the picker reads. */
  quotaHostId?: string;
  /** Opens the Usage page from the picker's full-usage entry. */
  onOpenUsage?: () => void;
  /**
   * Lists the skills and commands the selected agent loads for this thread's
   * project. Absent, or a capability bit of false, keeps the `/` menu hidden.
   */
  onLoadAgentExtensions?: (providerId: string) => Promise<AgentExtensionList>;
  /** Effective Agent Team agent profiles offered by `@<agent_id>` mentions. */
  agentTeamAgents?: readonly AgentTeamAgentProfile[];
  /** Agent Team playbooks offered by `@<playbook_id>` mentions. */
  agentTeamPlaybooks?: readonly AgentTeamPlaybookDefinition[];
  /** Existing Agent Workers offered under Agent Workers in the `@` menu. */
  agentTeamWorkers?: readonly AgentTeamWorkerSummary[];
  /** Persisted thread artifacts; pinned rows appear under Artifacts & Files. */
  threadArtifacts?: readonly ThreadArtifact[];
  /**
   * Bounded workspace/project file search for the Artifacts & Files group in
   * the `@` menu. Absent hides file references.
   */
  onSearchFiles?: (query: string) => Promise<FileSearchResponse>;
  /**
   * Raw `@mention` tokens contributed by active plugins; shown in the `@`
   * menu and inserted verbatim into the draft.
   */
  pluginMentions?: readonly string[];
  /** Loads Agent Team agents when the caller has no ready list. */
  onLoadAgentTeamAgents?: () => Promise<
    readonly AgentTeamAgentProfile[] | AgentTeamAgentListResult
  >;
  /** Loads Agent Team playbooks when the caller has no ready list. */
  onLoadAgentTeamPlaybooks?: () => Promise<
    readonly AgentTeamPlaybookDefinition[] | AgentTeamPlaybookListResult
  >;
  /**
   * Explicit switch for Agent Team mentions; false hides Team Agents,
   * Playbooks and Agent Workers and stops line-start interception.
   */
  /** Omits the top host, project and branch strip in a thread detail view. */
  hideContextBar?: boolean;
  /** Posture a fresh conversation starts from, resolved from the last used one. */
  defaults?: ResolvedComposerDefaults;
  /** Records an explicit selection so the next draft starts from it. */
  onDefaultsChange?: (defaults: ComposerDefaultPreferences) => void;
  /**
   * Adopts a later resolved posture while the operator has not changed it here, so a
   * provider catalog that arrives after mount still reaches a fresh draft.
   */
  adoptDefaultsOnChange?: boolean;
  /**
   * Whether `initialInput` restores the model, effort and permission posture. A threadless
   * New Thread draft keeps its text and attachments but always starts from the remembered
   * posture instead of the one an earlier draft used.
   */
  restorePosture?: boolean;
  /** Restores the local input captured for this conversation. */
  initialInput?: Partial<ComposerInputState>;
  /** Captures local input so an unsent draft survives a remount. */
  onInputChange?: (input: ComposerInputState) => void;
  /** Earlier user prompts, oldest first, recalled with ArrowUp when empty. */
  userInputHistory?: readonly string[];
  /** Chord that undoes the last composer input batch; defaults to Mod+Z. */
  undoShortcut?: string;
  /** Whether turns older than the loaded window remain available. */
  hasOlderTurns?: boolean;
  /** Requests the older turn page when recall reaches the loaded boundary. */
  onLoadOlderTurns?: () => void;
  /** Focuses the message field once on mount for an unstarted conversation. */
  focusOnMount?: boolean;
  /** Whether the seasonal snowfall, snow cap and frost decorate this composer. */
  seasonalEffects?: boolean;
  /** Persists the seasonal effect's dismissal from the corner control. */
  onDisableSeasonalEffects?: () => void;
  /** Opens the built-in browser to edit one pending annotation. */
  onEditAnnotation?: (annotation: ComposerAnnotation) => void;
  /** Collaboration mode of the current thread; falls back to `thread.team_mode`. */
  teamMode?: ThreadTeamMode;
  /** Switches the current thread between standard and orchestrator modes. */
  onTeamModeChange?: (
    mode: ThreadTeamMode,
  ) => Promise<boolean | unknown> | unknown;
  /** Saves one global Agent Team role profile from the picker. */
  onUpsertAgentTeamAgent?: (
    input: AgentTeamAgentUpsertInput,
  ) => Promise<unknown> | unknown;
  /** Opens the Agent Team collaboration policy settings. */
  onOpenAgentTeamSettings?: () => void;
};

/** One selectable model of an agent provider in the composer cascade. */
type AgentModel = {
  id: string;
  label: string;
  /** Upstream route of a qualified id such as `gateway/model`; null otherwise. */
  route: string | null;
  efforts: string[];
  defaultEffort: string | null;
};

/** The segment before the first `/` of a qualified model id, if any. */
function modelRoute(modelId: string): string | null {
  const separator = modelId.indexOf("/");
  return separator > 0 ? modelId.slice(0, separator) : null;
}

/** Case-insensitive, numeric-aware label order with the id as a tiebreaker. */
function compareModelLabels(a: AgentModel, b: AgentModel): number {
  const byLabel = a.label.localeCompare(b.label, undefined, {
    numeric: true,
    sensitivity: "base",
  });
  if (byLabel !== 0) {
    return byLabel;
  }
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/** Keeps the first model of each id while preserving the host's order. */
function uniqueModels(models: AgentModel[]): AgentModel[] {
  const seen = new Set<string>();
  return models.filter((model) => {
    if (seen.has(model.id)) {
      return false;
    }
    seen.add(model.id);
    return true;
  });
}

/** Capitalizes one word's first character while preserving the rest. */
function capitalizeAgentWord(word: string): string {
  const lower = word.toLowerCase();
  if (lower === "opencode") {
    return "OpenCode";
  }
  if (lower.startsWith("opencode-")) {
    return `OpenCode-${capitalizeAgentWord(word.slice("opencode-".length))}`;
  }
  return word.charAt(0).toUpperCase() + word.slice(1);
}

/** Brand-aware title case for the agent labels in the cascade. */
function formatAgentLabel(label: string): string {
  return label
    .trim()
    .split(/\s+/)
    .filter((word) => word.length > 0)
    .map(capitalizeAgentWord)
    .join(" ");
}

/** One agent provider column entry; `health` is the probe status words. */
type AgentGroup = {
  id: string;
  label: string;
  health: string;
  models: AgentModel[];
};

type ContextMenu = "host" | "project" | "branch" | null;

/**
 * Providers and their models as the cascade renders them. A host that never
 * probed its providers still offers the thread's own provider and model, so
 * model selection keeps working on such a host.
 */
function agentGroups(
  thread: Thread,
  descriptor?: HostDescriptor,
): AgentGroup[] {
  const providers = descriptor?.available_providers ?? [];
  const fallbackModel = (supportsReasoning = true): AgentModel => {
    const effort = supportsReasoning ? thread.reasoning_effort : null;
    return {
      id: thread.model,
      label: thread.model,
      route: modelRoute(thread.model),
      efforts: effort ? [effort] : [],
      defaultEffort: effort,
    };
  };
  if (providers.length === 0) {
    return [
      {
        id: thread.provider,
        label: formatAgentLabel(thread.provider),
        health: "unknown",
        models: [fallbackModel()],
      },
    ];
  }
  return providers.map((provider) => {
    const reasoningSupported =
      provider.capabilities.supports_reasoning_effort !== false;
    const models =
      provider.models.length > 0
        ? uniqueModels(
            provider.models.map((model) => ({
              id: model.model_id,
              label: model.display_name,
              route: modelRoute(model.model_id),
              efforts: reasoningSupported ? model.reasoning_efforts : [],
              defaultEffort: reasoningSupported
                ? model.default_reasoning_effort
                : null,
            })),
          ).sort(compareModelLabels)
        : [fallbackModel(reasoningSupported)];
    return {
      id: provider.provider_id,
      label: formatAgentLabel(provider.display_name),
      health: provider.health.status,
      models,
    };
  });
}

/** Capitalizes an effort label for display without changing its wire value. */
function formatReasoningEffortLabel(value: string, t?: Translate): string {
  if (value === "") {
    return t ? t("Default") : "Default";
  }
  const label = value.charAt(0).toUpperCase() + value.slice(1);
  return t ? t(label) : label;
}

/**
 * Canonical strength order of the reasoning levels the providers report, from
 * weakest to strongest. A level outside this list keeps the provider's own
 * order after the known ones, so a new vocabulary still renders deterministically.
 */
const REASONING_EFFORT_ORDER = [
  "none",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
];

/** Weakest-first rank of one reported level; unknown levels rank last. */
function reasoningEffortRank(value: string): number {
  const index = REASONING_EFFORT_ORDER.indexOf(value.trim().toLowerCase());
  return index === -1 ? REASONING_EFFORT_ORDER.length : index;
}

/** Sorts reported efforts weakest first, keeping ties in provider order. */
function sortReasoningEfforts(efforts: string[]): string[] {
  return efforts
    .map((value, index) => ({ value, index }))
    .sort((a, b) => {
      const byRank =
        reasoningEffortRank(a.value) - reasoningEffortRank(b.value);
      return byRank !== 0 ? byRank : a.index - b.index;
    })
    .map((entry) => entry.value);
}

/** Non-empty reasoning efforts of one model, sorted weakest first. */
function modelReasoningEfforts(model: AgentModel): string[] {
  return sortReasoningEfforts(model.efforts.filter((effort) => effort !== ""));
}

/**
 * Picks the effort a role should keep on a target model: its current effort
 * when supported, else the model default when supported, else the weakest
 * supported effort, else none.
 */
function resolveRoleEffort(
  model: AgentModel,
  currentEffort: string | null | undefined,
): string | null {
  const efforts = modelReasoningEfforts(model);
  const normalized = (currentEffort ?? "").trim().toLowerCase();
  if (normalized !== "") {
    const match = efforts.find(
      (effort) => effort.trim().toLowerCase() === normalized,
    );
    if (match !== undefined) {
      return match;
    }
  }
  const defaultEffort = model.defaultEffort ?? "";
  const normalizedDefault = defaultEffort.trim().toLowerCase();
  if (normalizedDefault !== "") {
    const match = efforts.find(
      (effort) => effort.trim().toLowerCase() === normalizedDefault,
    );
    if (match !== undefined) {
      return match;
    }
  }
  return efforts[0] ?? null;
}

/**
 * Capabilities of the selected provider, absent when the host did not probe.
 */
function providerCapabilities(
  descriptor: HostDescriptor | undefined,
  providerId: string,
) {
  return descriptor?.available_providers.find(
    (candidate) => candidate.provider_id === providerId,
  )?.capabilities;
}

/**
 * Reads `(max-width: 639px)`, the width where the cascade stops rendering a
 * third column and inlines the effort list under the clicked model instead.
 */
function useCompactViewport(): boolean {
  return useMediaQuery("(max-width: 639px)");
}

// One fixed-height list area keeps the picker steady while a click loads the
// effort column; each column scrolls inside that height.
const PICKER_PANEL =
  "absolute right-0 bottom-full z-30 mb-1.5 flex w-[640px] max-w-[calc(100vw-4.5rem)] flex-col overflow-hidden rounded-[14px] border border-border-strong bg-surface-raised shadow-2xl";

const PICKER_RAIL =
  "flex w-[54px] shrink-0 flex-col items-center gap-1 border-r border-border bg-surface-muted/40 px-0 py-2";

const PICKER_RAIL_OPTION =
  "relative flex size-[34px] shrink-0 cursor-pointer items-center justify-center rounded-[9px] transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";

/** Built-in Agent Team roles in the picker overview order. */
const BUILTIN_AGENT_TEAM_ROLE_IDS = [
  "orchestrator",
  "scout",
  "implementer",
  "reviewer",
] as const;

const AGENT_TEAM_ROLE_DESCRIPTIONS: Record<string, string> = {
  orchestrator: "Leader · plan & delegate",
  scout: "Research · read-only",
  implementer: "Build · isolated worktree",
  reviewer: "Review · heterogeneous",
};

const PICKER_HEADING =
  "flex shrink-0 items-center gap-1.5 px-3 pb-1.5 min-h-[26px]";

const PICKER_COLUMNS = "flex h-[252px] min-h-0 border-t border-border";

const PICKER_MODEL_LIST =
  "flex min-h-0 min-w-0 flex-1 flex-col gap-px overflow-y-auto px-1.5 py-1.5";

const PICKER_MODEL_OPTION =
  "flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 rounded-lg px-2 py-1.5 text-left transition-colors focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus";

const FORCE_SCROLL = "min-h-0 flex-1 overflow-y-auto";

const CASCADE_OPTION =
  "flex w-full cursor-pointer items-center gap-1.5 rounded-lg px-2 py-1.5 text-left text-xs text-foreground hover:bg-surface-muted focus-visible:bg-surface-muted focus-visible:outline-none";

const CONTEXT_BUTTON =
  "inline-flex h-6 items-center gap-1 rounded-md px-1.5 text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";

const CONTEXT_POPUP =
  "absolute bottom-full left-0 z-30 mb-1 min-w-48 rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl";

// The permission trigger sits at the composer's left edge, so its panel is
// anchored to that edge and opens upward within the composer bounds.
const PERMISSIONS_POPUP =
  "absolute bottom-full left-0 z-30 mb-1 w-[22.5rem] max-w-[calc(100vw-2rem)] rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl";

const CONTEXT_OPTION =
  "flex w-full cursor-pointer items-center gap-1.5 rounded-sm px-2 py-1 text-left text-xs text-foreground hover:bg-surface-muted focus-visible:bg-surface-muted focus-visible:outline-none";

// The desktop host panel is anchored upward, keeps its node mounted so the
// switcher retains local dialog state, and hides while closed.
const HOST_PANEL =
  "absolute bottom-full left-0 z-30 mb-1 w-[22rem] max-w-[calc(100vw-2rem)] max-h-[70vh] overflow-y-auto rounded-card border border-border-strong bg-surface-raised shadow-2xl";

/** Compact relative age of a branch's last checkout, in whole seconds. */
function formatBranchAge(
  lastUsedAt: number | null | undefined,
  t?: Translate,
): string | null {
  if (lastUsedAt === null || lastUsedAt === undefined) {
    return null;
  }
  const say = (source: string, vars?: Record<string, string | number>) =>
    t ? t(source, vars) : interpolateSource(source, vars);
  const seconds = Math.max(0, Math.floor(Date.now() / 1000) - lastUsedAt);
  if (seconds < 60) {
    return say("just now");
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return say("{minutes} min ago", { minutes });
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return say("{hours} h ago", { hours });
  }
  const days = Math.floor(hours / 24);
  if (days < 30) {
    return say("{days} d ago", { days });
  }
  return say("{months} mo ago", { months: Math.floor(days / 30) });
}

function interpolateSource(
  source: string,
  vars?: Record<string, string | number>,
): string {
  if (!vars) {
    return source;
  }
  return source.replace(/\{([^{}]+)\}/g, (match, name: string) =>
    Object.hasOwn(vars, name) ? String(vars[name]) : match,
  );
}

/**
 * Composer for a thread: context chips, a borderless message field and one
 * grouped model list, effort and permission controls; its circular send
 * control becomes a stop control while a turn runs. A workspace
 * that is not active turns the composer read-only instead of silently
 * accepting a message the host would reject.
 */
export function Composer({
  thread,
  descriptor,
  running,
  onStop,
  stopping = false,
  onHoldQueue,
  onSubmit,
  workspace,
  branchName,
  repositoryAvailable,
  projectBranches = null,
  projectBranchesFetching = false,
  projectBranchesError = false,
  onRefreshProjectBranches,
  onUploadAttachment,
  onGetAttachment,
  hosts,
  activeHostId,
  onSelectHost,
  onToggleHosts,
  hostsOpen = false,
  onCloseHosts,
  hostSwitcher,
  pendingApprovals = 0,
  projects,
  selectedProjectId,
  onSelectProject,
  onStartThread,
  onSelectNoProject,
  onNewProject,
  favoriteModels = [],
  onToggleFavoriteModel,
  onRefreshProviders,
  providerQuotaHttp,
  providerQuotaLocalOnly,
  quotaHostId,
  onOpenUsage,
  onLoadAgentExtensions,
  agentTeamAgents,
  agentTeamPlaybooks,
  agentTeamWorkers = [],
  threadArtifacts = [],
  onSearchFiles,
  pluginMentions = [],
  onLoadAgentTeamAgents,
  onLoadAgentTeamPlaybooks,
  hideContextBar = false,
  defaults,
  onDefaultsChange,
  adoptDefaultsOnChange = false,
  restorePosture = true,
  initialInput,
  onInputChange,
  userInputHistory = [],
  undoShortcut,
  hasOlderTurns = false,
  onLoadOlderTurns,
  focusOnMount = false,
  seasonalEffects = true,
  onDisableSeasonalEffects,
  onEditAnnotation,
  teamMode,
  onTeamModeChange,
  onUpsertAgentTeamAgent,
  onOpenAgentTeamSettings,
}: ComposerProps) {
  const t = useT();
  const [providerId, setProviderId] = useState(
    (restorePosture ? initialInput?.providerId : undefined) ??
      defaults?.providerId ??
      thread.provider,
  );
  const [modelId, setModelId] = useState(
    (restorePosture ? initialInput?.modelId : undefined) ??
      defaults?.modelId ??
      thread.model,
  );
  const [reasoning, setReasoning] = useState(
    (restorePosture ? initialInput?.reasoningEffort : undefined) ??
      (defaults
        ? (defaults.reasoningEffort ?? "")
        : (thread.reasoning_effort ?? "")),
  );
  const [permissionMode, setPermissionMode] = useState<PermissionMode>(
    (restorePosture ? initialInput?.permissionMode : undefined) ??
      defaults?.permissionMode ??
      (isSupportedPermissionMode(thread.permission_mode)
        ? thread.permission_mode
        : "supervised"),
  );
  const [text, setText] = useState(initialInput?.text ?? "");
  const [caret, setCaret] = useState(0);
  // Every programmatic rewrite of the draft bumps `revision`, which is the only
  // time the rich field rebuilds its DOM; `caret` places the caret after it.
  const [sync, setSync] = useState<{
    revision: number;
    caret: ComposerInputCaret | null;
  }>({ revision: 0, caret: null });
  const [attachments, setAttachments] = useState<AttachmentInfo[]>(
    initialInput?.attachments ?? [],
  );
  const [annotations, setAnnotations] = useState<ComposerAnnotation[]>(
    initialInput?.annotations ?? [],
  );
  const [contexts, setContexts] = useState<ComposerContext[]>(
    initialInput?.contexts ?? [],
  );
  const [extensionOpen, setExtensionOpen] = useState(false);
  const [extensionMode, setExtensionMode] = useState<
    "mention" | "slash" | null
  >(null);
  const [extensionQuery, setExtensionQuery] = useState("");
  const [extensionEntries, setExtensionEntries] = useState<
    AgentExtensionEntry[] | null
  >(null);
  const [extensionLineStart, setExtensionLineStart] = useState(false);
  const [extensionActive, setExtensionActive] = useState(0);
  const [extensionLoading, setExtensionLoading] = useState(false);
  const [fileEntries, setFileEntries] = useState<FileSearchResponse["entries"]>(
    [],
  );
  const [fileSearchFailed, setFileSearchFailed] = useState(false);
  // Skills and commands picked for this draft; each contributes its agent-native
  // invocation when the message is sent. A snapshot captured under a different
  // provider is dropped, because its invocations belong to that provider.
  const [selectedExtensions, setSelectedExtensions] = useState<
    AgentExtensionEntry[]
  >(
    initialInput?.selectedExtensions && initialInput.providerId === providerId
      ? initialInput.selectedExtensions
      : [],
  );
  const [selectedMentions, setSelectedMentions] = useState<ComposerMention[]>(
    initialInput?.selectedMentions ?? [],
  );
  const [loadedAgentTeamAgents, setLoadedAgentTeamAgents] = useState<
    AgentTeamAgentProfile[] | null
  >(null);
  const [loadedAgentTeamPlaybooks, setLoadedAgentTeamPlaybooks] = useState<
    AgentTeamPlaybookDefinition[] | null
  >(null);
  const [agentTeamAgentsLoading, setAgentTeamAgentsLoading] = useState(false);
  const [agentTeamPlaybooksLoading, setAgentTeamPlaybooksLoading] =
    useState(false);
  const [taskPacketOpen, setTaskPacketOpen] = useState(false);
  const [taskPacketValue, setTaskPacketValue] =
    useState<ComposerTaskPacketValue>(emptyComposerTaskPacketValue);
  const [modelOpen, setModelOpen] = useState(false);
  const [permissionsOpen, setPermissionsOpen] = useState(false);
  const [menu, setMenu] = useState<ContextMenu>(null);
  const [teamEditingRole, setTeamEditingRole] = useState<string | null>(null);
  const [agentTeamRoleOverrides, setAgentTeamRoleOverrides] = useState<
    Record<string, Partial<AgentTeamAgentProfile>>
  >({});
  const [localTeamMode, setLocalTeamMode] = useState<ThreadTeamMode>(
    (teamMode ?? thread.team_mode) === "orchestrator"
      ? "orchestrator"
      : "standard",
  );
  const isOrchestrator = localTeamMode === "orchestrator";

  // The server's collaboration mode is authoritative: a thread switch or a
  // later store refresh reconciles the local optimistic selection.
  const propTeamMode: ThreadTeamMode | undefined = teamMode ?? thread.team_mode;
  useEffect(() => {
    setLocalTeamMode(
      propTeamMode === "orchestrator" ? "orchestrator" : "standard",
    );
  }, [propTeamMode]);
  // Draft-only worktree posture: the selected local branch is the fork point,
  // never a switch of the project's main checkout. `null` follows the project's
  // Auto worktree default; a toggle records the operator's choice for this draft.
  const [worktreeChoice, setWorktreeChoice] = useState<boolean | null>(null);
  const [selectedBase, setSelectedBase] = useState("");
  const [branchQuery, setBranchQuery] = useState("");
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [modelGroup, setModelGroup] = useState(thread.provider);
  const [modelQuery, setModelQuery] = useState("");
  // The model whose effort list the docked column shows. Only a click (or a
  // keyboard selection) sets it; pointer hover never changes it.
  const [effortModel, setEffortModel] = useState<{
    providerId: string;
    modelId: string;
  } | null>(null);
  const [focusRequest, setFocusRequest] = useState<{
    column: "agent" | "model" | "effort";
    nonce: number;
  } | null>(null);
  const compact = useCompactViewport();
  // Desktop management path; derived here because the dismissal effects below
  // need it before the render-time host rows are computed.
  const hostManaged = Boolean(onToggleHosts);

  // Each popup tracks its own trigger and panel so a pointer press anywhere
  // outside that region dismisses it without disturbing option clicks.
  const hostMenuRef = useRef<HTMLDivElement | null>(null);
  const taskPacketDrawerRef = useRef<HTMLDivElement | null>(null);
  const projectMenuRef = useRef<HTMLDivElement | null>(null);
  const branchMenuRef = useRef<HTMLDivElement | null>(null);
  const modelMenuRef = useRef<HTMLDivElement | null>(null);
  const permissionsMenuRef = useRef<HTMLDivElement | null>(null);
  const agentsRef = useRef<HTMLDivElement | null>(null);
  const modelsRef = useRef<HTMLDivElement | null>(null);
  const effortsRef = useRef<HTMLDivElement | null>(null);
  const modelSearchRef = useRef<HTMLInputElement | null>(null);
  const modelTriggerRef = useRef<HTMLButtonElement | null>(null);
  const extensionMenuRef = useRef<HTMLDivElement | null>(null);
  const extensionListRef = useRef<HTMLDivElement | null>(null);
  const permissionsListRef = useRef<HTMLDivElement | null>(null);
  // The provider whose extension list is already requested or loaded.
  const extensionRequestRef = useRef<string | null>(null);
  // Monotonic request id so a stale rebuild never overwrites a newer catalog.
  const extensionFetchRef = useRef(0);
  const fileSearchRequestRef = useRef(0);
  const agentTeamAgentsRequestedRef = useRef(false);
  const agentTeamPlaybooksRequestedRef = useRef(false);
  const providerIdRef = useRef(providerId);
  providerIdRef.current = providerId;
  // Whether the operator changed the posture in this composer, so a later resolved
  // default never overrides a choice made here.
  const postureTouched = useRef(false);
  // Last recalled user prompt while ArrowUp/ArrowDown step through history;
  // any edit clears it so the next Up only recalls again from a completely
  // empty field.
  const historyBrowsingRef = useRef<{
    offsetFromNewest: number;
    text: string;
  } | null>(null);
  // Mirror of the draft text and caret plus the batch undo stack. They live in
  // refs so recording a keystroke costs no render and no extra DOM walk.
  const draftRef = useRef({ text: initialInput?.text ?? "", caret: 0 });
  const undoStateRef = useRef<ComposerUndoState>(createComposerUndoState());
  const resolvedUndoShortcut = resolvedComposerUndoShortcut(undoShortcut);
  // The provider of the previous render, so a restored draft is not cleared by
  // the mount-time run of the provider-change effect below.
  const extensionProviderRef = useRef(providerId);
  const quotaActive =
    providerQuotaLocalOnly === true &&
    typeof providerQuotaHttp?.getProviderQuotas === "function";
  const quota = useProviderQuotas({
    hostId: quotaHostId ?? "local",
    http: providerQuotaHttp,
    enabled: modelOpen && quotaActive,
  });

  useEffect(() => {
    const dismissOutside = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) {
        return;
      }
      if (!hostMenuRef.current?.contains(target)) {
        setMenu((current) => (current === "host" ? null : current));
      }
      if (!projectMenuRef.current?.contains(target)) {
        setMenu((current) => (current === "project" ? null : current));
      }
      if (!branchMenuRef.current?.contains(target)) {
        setMenu((current) => (current === "branch" ? null : current));
      }
      if (
        !modelMenuRef.current?.contains(target) &&
        !(
          target instanceof Element &&
          target.closest("[data-picker-quota-tooltip]")
        )
      ) {
        setModelOpen(false);
        setEffortModel(null);
      }
      if (!permissionsMenuRef.current?.contains(target)) {
        setPermissionsOpen(false);
      }
      if (!extensionMenuRef.current?.contains(target)) {
        setExtensionOpen(false);
      }
    };
    document.addEventListener("pointerdown", dismissOutside);
    return () => document.removeEventListener("pointerdown", dismissOutside);
  }, []);

  // The managed host panel closes on an outside pointer press and stays open
  // for presses inside its own wrapper, so a switcher option still resolves.
  useEffect(() => {
    if (!hostManaged || !hostsOpen) {
      return;
    }
    const dismissHosts = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (target && hostMenuRef.current?.contains(target)) {
        return;
      }
      onCloseHosts?.();
    };
    document.addEventListener("pointerdown", dismissHosts);
    return () => document.removeEventListener("pointerdown", dismissHosts);
  }, [hostManaged, hostsOpen, onCloseHosts]);

  // A thread detail hides the context bar, so an open host panel closes with it.
  useEffect(() => {
    if (hideContextBar && hostsOpen) {
      onCloseHosts?.();
    }
  }, [hideContextBar, hostsOpen, onCloseHosts]);

  const capabilities = providerCapabilities(descriptor, providerId);
  // The `/` menu needs both a host that lists extensions and the provider
  // capability bit, so an older peer never issues the request.
  const extensionsSupported =
    Boolean(onLoadAgentExtensions) &&
    capabilities?.supports_agent_extensions === true;
  const agentTeamMenuEnabled = true;
  const effectiveAgentTeamAgents = agentTeamMenuEnabled
    ? (agentTeamAgents ?? loadedAgentTeamAgents ?? [])
    : [];
  const effectiveAgentTeamPlaybooks = agentTeamMenuEnabled
    ? (agentTeamPlaybooks ?? loadedAgentTeamPlaybooks ?? [])
    : [];
  const effectiveAgentTeamWorkers = agentTeamMenuEnabled
    ? agentTeamWorkers
    : [];
  const builtinAgentTeamAgents = effectiveAgentTeamAgents.filter(
    (agent) =>
      agent.builtin === true &&
      (BUILTIN_AGENT_TEAM_ROLE_IDS as readonly string[]).includes(
        agent.agent_id,
      ),
  );
  const activeMentionWorkers = effectiveAgentTeamWorkers.filter(
    agentTeamWorkerInFlight,
  );
  const mergedAgentTeamAgents = effectiveAgentTeamAgents.map((agent) => {
    const override = agentTeamRoleOverrides[agent.agent_id];
    return override ? { ...agent, ...override } : agent;
  });
  const pickerTeamRoles = BUILTIN_AGENT_TEAM_ROLE_IDS.map((roleId) => {
    const found = mergedAgentTeamAgents.find(
      (agent) => agent.agent_id === roleId,
    );
    const profile: AgentTeamAgentProfile = found ?? {
      agent_id: roleId,
      display_name: roleId.charAt(0).toUpperCase() + roleId.slice(1),
      builtin: true,
      provider: providerId,
      model: modelId,
      reasoning_effort: reasoning ? reasoning : null,
      permission_policy:
        roleId === "implementer" || roleId === "orchestrator"
          ? "isolated_write"
          : "read_only",
      prefer_heterogeneous: roleId === "reviewer",
      system_prompt: "",
      updated_at: 0,
      can_delegate: roleId === "orchestrator",
      max_child_depth: roleId === "orchestrator" ? 2 : 0,
    };
    return { id: roleId, profile };
  });
  const orchestratorRole = pickerTeamRoles[0];
  const pinnedArtifacts = threadArtifacts.filter((artifact) => artifact.pinned);
  const hasPluginMentions = pluginMentions.some((raw) => {
    const token = raw.trim();
    return (
      token.startsWith("@") &&
      token.length > 1 &&
      isValidAgentTeamMentionId(token.slice(1))
    );
  });
  const hasFileSearch = Boolean(onSearchFiles);
  const hasPinnedArtifacts = pinnedArtifacts.length > 0;
  const hasAgentTeamMentions =
    builtinAgentTeamAgents.length > 0 || activeMentionWorkers.length > 0;
  const hasNonExtensionMentions =
    hasAgentTeamMentions ||
    hasPluginMentions ||
    hasFileSearch ||
    hasPinnedArtifacts;
  const mentionMenuAvailable = hasNonExtensionMentions;
  const extensionMenuAvailable =
    extensionMode === "slash" ? extensionsSupported : mentionMenuAvailable;
  const agentPriority = (agentId: string): number => {
    switch (agentId) {
      case "scout":
        return 0;
      case "implementer":
        return 1;
      case "reviewer":
        return 2;
      case "orchestrator":
        return 3;
      default:
        return 4;
    }
  };
  const orderedAgentTeamAgents = builtinAgentTeamAgents
    .map((agent, index) => ({ agent, index }))
    .sort(
      (left, right) =>
        agentPriority(left.agent.agent_id) -
          agentPriority(right.agent.agent_id) || left.index - right.index,
    )
    .map((entry) => entry.agent);

  useEffect(() => {
    if (
      !agentTeamMenuEnabled ||
      agentTeamAgents !== undefined ||
      !onLoadAgentTeamAgents ||
      agentTeamAgentsRequestedRef.current
    ) {
      return;
    }
    agentTeamAgentsRequestedRef.current = true;
    setAgentTeamAgentsLoading(true);
    void onLoadAgentTeamAgents()
      .then((result) => {
        setLoadedAgentTeamAgents(
          Array.isArray(result)
            ? [...result]
            : [...(result as AgentTeamAgentListResult).agents],
        );
      })
      .catch(() => {
        agentTeamAgentsRequestedRef.current = false;
        setLoadedAgentTeamAgents([]);
      })
      .finally(() => {
        setAgentTeamAgentsLoading(false);
      });
  }, [agentTeamAgents, agentTeamMenuEnabled, onLoadAgentTeamAgents]);

  useEffect(() => {
    if (
      !agentTeamMenuEnabled ||
      agentTeamPlaybooks !== undefined ||
      !onLoadAgentTeamPlaybooks ||
      agentTeamPlaybooksRequestedRef.current
    ) {
      return;
    }
    agentTeamPlaybooksRequestedRef.current = true;
    setAgentTeamPlaybooksLoading(true);
    void onLoadAgentTeamPlaybooks()
      .then((result) => {
        setLoadedAgentTeamPlaybooks(
          Array.isArray(result)
            ? [...result]
            : [...(result as AgentTeamPlaybookListResult).playbooks],
        );
      })
      .catch(() => {
        agentTeamPlaybooksRequestedRef.current = false;
        setLoadedAgentTeamPlaybooks([]);
      })
      .finally(() => {
        setAgentTeamPlaybooksLoading(false);
      });
  }, [agentTeamMenuEnabled, agentTeamPlaybooks, onLoadAgentTeamPlaybooks]);

  // Column traversal focuses the first option of the requested column after the
  // state update has rendered that column.
  useEffect(() => {
    if (!focusRequest) {
      return;
    }
    const container =
      focusRequest.column === "agent"
        ? agentsRef.current
        : focusRequest.column === "model"
          ? modelsRef.current
          : effortsRef.current;
    container?.querySelector<HTMLElement>('[role="option"]')?.focus();
  }, [focusRequest]);

  // Switching agent swaps the model rows synchronously; reset the same list
  // node before paint so the new agent's models always start from the top.
  useLayoutEffect(() => {
    if (modelsRef.current) {
      modelsRef.current.scrollTop = 0;
    }
  }, [modelGroup]);

  // Opening the picker puts the cursor in its search field so a model can be
  // filtered straight away.
  useEffect(() => {
    if (modelOpen) {
      modelSearchRef.current?.focus();
    }
  }, [modelOpen]);

  const agents = agentGroups(thread, descriptor);
  const selectedModelLabel =
    agents
      .find((agent) => agent.id === providerId)
      ?.models.find((model) => model.id === modelId)?.label ??
    agents
      .flatMap((agent) => agent.models)
      .find((model) => model.id === modelId)?.label ??
    modelId;
  const favoriteRows = favoriteModels
    .map((favorite) => {
      const agent = agents.find((item) => item.id === favorite.providerId);
      const model = agent?.models.find((item) => item.id === favorite.modelId);
      return agent && model ? { agent, model } : null;
    })
    .filter(
      (row): row is { agent: AgentGroup; model: AgentModel } => row !== null,
    )
    .sort((a, b) => compareModelLabels(a.model, b.model));
  const activeAgent = agents.find((agent) => agent.id === modelGroup);
  const quotaFooterAgent =
    modelGroup === "favorites"
      ? (agents.find((agent) => agent.id === providerId) ?? activeAgent)
      : (activeAgent ?? agents.find((agent) => agent.id === providerId));
  const groupRows: { agent: AgentGroup; model: AgentModel }[] =
    modelGroup === "favorites"
      ? favoriteRows
      : (activeAgent?.models ?? []).map((model) => ({
          agent: activeAgent as AgentGroup,
          model,
        }));
  const normalizedQuery = modelQuery.trim().toLowerCase();
  const visibleRows = normalizedQuery
    ? groupRows.filter(({ agent, model }) =>
        `${model.label} ${model.id} ${agent.label}`
          .toLowerCase()
          .includes(normalizedQuery),
      )
    : groupRows;
  const groupLabel =
    modelGroup === "favorites"
      ? t("Favorite Models")
      : (activeAgent?.label ?? t("Models"));
  const effortAgent = agents.find(
    (agent) => agent.id === effortModel?.providerId,
  );
  const effortModelRow = effortAgent?.models.find(
    (model) => model.id === effortModel?.modelId,
  );
  const effortValues = effortModelRow?.efforts ?? [];
  const activeModel = agents
    .find((agent) => agent.id === providerId)
    ?.models.find((model) => model.id === modelId);
  const reasoningSupported = capabilities?.supports_reasoning_effort !== false;
  // A remembered effort stays visible even while the catalog cannot resolve the active
  // model, so a degraded provider list never hides the posture the draft will submit.
  const showEffort =
    reasoningSupported &&
    (reasoning !== "" || (activeModel?.efforts.length ?? 0) > 0);
  // The provider re-derives its modes whenever the selected agent changes, so a
  // stored mode that the new provider does not honour never reaches the draft.
  const supportedModes = supportedPermissionModes(
    capabilities?.permission_modes,
  );
  const effectivePermissionMode = normalizePermissionMode(
    permissionMode,
    supportedModes,
  );
  const permissionOption = permissionModeOption(effectivePermissionMode);
  const requestedOption = isSupportedPermissionMode(permissionMode)
    ? permissionModeOption(permissionMode)
    : null;
  const permissionFallback =
    requestedOption !== null && permissionMode !== effectivePermissionMode;
  const canReopen =
    descriptor === undefined ||
    descriptor.capabilities.supports_workspace_reopen === true;
  const readOnly =
    workspace !== undefined &&
    workspace !== null &&
    (workspace.status === "archived" ||
      workspace.status === "unknown" ||
      (workspace.status === "cleaned" && !canReopen));
  const attachmentsSupported =
    descriptor?.capabilities.supports_attachments !== false;
  const maxAttachmentBytes = descriptor?.capabilities.max_attachment_bytes;
  const canAttach = Boolean(onUploadAttachment) && attachmentsSupported;
  const visibleExtensions = extensionEntries
    ? filterAgentExtensions(extensionEntries, extensionQuery)
    : [];
  const normalizedPillQuery = extensionQuery.trim().toLowerCase();
  const kindSearchTerms = (kind: ComposerPill["kind"]): string => {
    switch (kind) {
      case "team_agent":
        return "team agent team agents";
      case "playbook":
        return "playbook playbooks";
      case "worker":
        return "agent worker agent workers worker";
      case "artifact":
        return "artifact artifacts";
      case "file":
        return "file files";
      case "mention":
        return "mention mentions";
      default:
        return kind;
    }
  };
  const matchesPill = (pill: ComposerPill): boolean =>
    normalizedPillQuery.length === 0 ||
    `${kindSearchTerms(pill.kind)} ${pill.kind}:${pill.name} ${pill.label ?? ""} ${pill.name} ${pill.token ?? ""} ${pill.description ?? ""}`
      .toLowerCase()
      .includes(normalizedPillQuery);

  const claimedMentionTokens = new Set<string>();
  const agentIdSet = new Set<string>();
  const teamAgentPills: ComposerPill[] = [];
  for (const agent of orderedAgentTeamAgents) {
    const id = agent.agent_id.trim();
    if (!isValidAgentTeamMentionId(id) || agentIdSet.has(id)) {
      continue;
    }
    const token = `@${id}`;
    if (!claimMentionToken(claimedMentionTokens, token)) {
      continue;
    }
    agentIdSet.add(id);
    const detail =
      id === "orchestrator"
        ? `${t("Workflow orchestrator")} · ${agent.display_name} · ${agent.provider}/${agent.model}`
        : `${agent.display_name} · ${agent.provider}/${agent.model}`;
    teamAgentPills.push({
      kind: "team_agent",
      name: id,
      label: token,
      token,
      provider: agent.provider,
      description: detail,
    });
  }

  const playbookIdSet = new Set<string>();
  for (const playbook of effectiveAgentTeamPlaybooks) {
    const id = playbook.playbook_id.trim();
    if (isValidAgentTeamMentionId(id)) {
      playbookIdSet.add(id);
    }
  }

  const seenWorkerShortIds = new Set<string>();
  const workerPills: ComposerPill[] = [];
  for (const worker of activeMentionWorkers) {
    const shortId = workerShortId(worker);
    if (shortId.length === 0 || seenWorkerShortIds.has(shortId)) {
      continue;
    }
    const hasDirection = (worker.direction?.trim() ?? "").length > 0;
    const token = hasDirection
      ? agentTeamWorkerDisplayHandle(worker)
      : `@worker:${shortId}`;
    if (!claimMentionToken(claimedMentionTokens, token)) {
      continue;
    }
    seenWorkerShortIds.add(shortId);
    const agentLabel = `@${worker.agent_id?.trim() || "worker"}`;
    const status = t(agentTeamStatusMeta(worker.status).label);
    const label = hasDirection ? token : `${agentLabel} #${shortId}`;
    workerPills.push({
      kind: "worker",
      name: hasDirection
        ? `${worker.agent_id?.trim() || "worker"}/${worker.direction?.trim()}`
        : shortId,
      label,
      token,
      provider: worker.provider,
      description: `${label} · ${status} · ${worker.provider}/${worker.model}${worker.title ? ` · ${worker.title}` : ""}`,
    });
  }

  const artifactPills: ComposerPill[] = [];
  for (const artifact of pinnedArtifacts) {
    const rawPath = artifact.path.trim();
    if (!rawPath || !isValidAgentTeamMentionId(rawPath)) {
      continue;
    }
    const token = rawPath.startsWith("@") ? rawPath : `@${rawPath}`;
    if (!claimMentionToken(claimedMentionTokens, token)) {
      continue;
    }
    const kindLabel = t(
      artifact.kind === "unknown"
        ? "Doc"
        : `${artifact.kind.charAt(0).toUpperCase()}${artifact.kind.slice(1)}`,
    );
    artifactPills.push({
      kind: "artifact",
      name: artifact.path,
      label: token,
      token,
      description: `${kindLabel} · ${artifact.title || artifact.path} · ${t("Pinned")}`,
    });
  }

  const filePills: ComposerPill[] = [];
  if (onSearchFiles) {
    for (const entry of fileEntries) {
      if (!isValidAgentTeamMentionId(entry.path)) {
        continue;
      }
      const token = `@${entry.path}`;
      if (!claimMentionToken(claimedMentionTokens, token)) {
        continue;
      }
      filePills.push({
        kind: "file",
        name: entry.name,
        token,
      });
    }
  }

  const seenPluginMentions = new Set<string>();
  const pluginMentionPills: ComposerPill[] = [];
  for (const raw of pluginMentions) {
    const token = raw.trim();
    if (
      !token.startsWith("@") ||
      token.length <= 1 ||
      !isValidAgentTeamMentionId(token.slice(1)) ||
      claimedMentionTokens.has(token) ||
      seenPluginMentions.has(token)
    ) {
      continue;
    }
    seenPluginMentions.add(token);
    claimedMentionTokens.add(token);
    pluginMentionPills.push({
      kind: "mention",
      name: token.slice(1),
      token,
    });
  }

  const visibleTeamAgents = teamAgentPills.filter(matchesPill);
  const visibleWorkers = workerPills.filter(matchesPill);
  const visibleArtifacts = artifactPills.filter(matchesPill);
  const visiblePluginMentions = pluginMentionPills.filter(matchesPill);
  const visibleSkills =
    extensionMode === "slash"
      ? visibleExtensions.filter((entry) => entry.kind === "skill")
      : [];
  // Commands are only offered at line start, where selecting one is legal.
  const visibleCommands =
    extensionMode === "slash" && extensionLineStart
      ? visibleExtensions.filter((entry) => entry.kind !== "skill")
      : [];
  const visibleFiles = filePills.filter(matchesPill);
  const visibleOptions: ComposerPill[] =
    extensionMode === "slash"
      ? [...visibleSkills, ...visibleCommands]
      : [
          ...visibleTeamAgents,
          ...visibleWorkers,
          ...visibleArtifacts,
          ...visibleFiles,
          ...visiblePluginMentions,
        ];
  const teamAgentsOffset = 0;
  const workersOffset = visibleTeamAgents.length;
  const artifactsOffset = workersOffset + visibleWorkers.length;
  const filesOffset = artifactsOffset + visibleArtifacts.length;
  const mentionsOffset = filesOffset + visibleFiles.length;
  const skillsOffset = 0;
  const commandsOffset = visibleSkills.length;
  // Catalog entries render as `/name` pills too; selected entries come first in
  // the ComposerInput token list so a chosen kind wins a same-name collision.
  // Skills sort ahead of commands so an unselected manual token shows the
  // default skill entry.
  const catalogExtensionPills: AgentExtensionEntry[] = [
    ...(extensionEntries ?? []),
  ].sort(
    (left, right) =>
      Number(right.kind === "skill") - Number(left.kind === "skill"),
  );
  const activeExtensionIndex = Math.min(
    extensionActive,
    Math.max(visibleOptions.length - 1, 0),
  );

  const draftAttachmentInfos: AttachmentInfo[] = [];
  const seenDraftAttachments = new Set<string>();
  const appendDraftAttachment = (
    attachment: AttachmentInfo | null | undefined,
  ) => {
    if (!attachment || seenDraftAttachments.has(attachment.attachment_id)) {
      return;
    }
    seenDraftAttachments.add(attachment.attachment_id);
    draftAttachmentInfos.push(attachment);
  };
  for (const annotation of annotations) {
    appendDraftAttachment(annotation.attachment);
  }
  for (const context of contexts) {
    appendDraftAttachment(context.attachment);
  }
  for (const attachment of attachments) {
    appendDraftAttachment(attachment);
  }
  const draftAttachmentIds = draftAttachmentInfos.map(
    (attachment) => attachment.attachment_id,
  );

  const parsedAgentTeamMentions = agentTeamMenuEnabled
    ? parseAgentTeamMentions(text, {
        agentIds: agentIdSet,
        playbookIds: playbookIdSet,
        workers: effectiveAgentTeamWorkers,
      })
    : [];
  const inlineWorkerIds = parsedAgentTeamMentions.some(
    (mention) => mention.kind === "worker" && mention.lineStart,
  )
    ? []
    : Array.from(
        new Set(
          parsedAgentTeamMentions
            .filter((mention) => mention.kind === "worker")
            .map((mention) =>
              workerIdForShortId(mention.id, effectiveAgentTeamWorkers),
            ),
        ),
      );
  const dispatchResolution = agentTeamMenuEnabled
    ? resolveAgentTeamDispatch({
        text,
        permissionMode: effectivePermissionMode,
        agentIds: agentIdSet,
        playbookIds: playbookIdSet,
        agents: effectiveAgentTeamAgents,
        playbooks: effectiveAgentTeamPlaybooks,
        workers: effectiveAgentTeamWorkers,
        taskPacketOptions: taskPacketValue,
        inlineWorkerIds,
      })
    : ({ status: "none", inlineHint: null } as const);
  const taskPacketTargets: ComposerTaskPacketTarget[] =
    dispatchResolution.status === "dispatch"
      ? dispatchResolution.targets.map((mention) =>
          mention.kind === "agent"
            ? {
                kind: "agent",
                id: mention.id,
                token: mention.token,
                agent: effectiveAgentTeamAgents.find(
                  (agent) => agent.agent_id === mention.id,
                ),
              }
            : mention.kind === "playbook"
              ? {
                  kind: "playbook",
                  id: mention.id,
                  token: mention.token,
                  playbook: effectiveAgentTeamPlaybooks.find(
                    (playbook) => playbook.playbook_id === mention.id,
                  ),
                }
              : {
                  kind: "worker",
                  id: mention.id,
                  shortId: mention.id,
                  token: mention.token,
                  worker: findAgentTeamWorker(
                    mention.id,
                    effectiveAgentTeamWorkers,
                  ),
                },
        )
      : [];
  const taskPacketTarget = taskPacketTargets[0] ?? null;

  const taskPacketTargetKey =
    taskPacketTargets.length > 0
      ? `${taskPacketTargets
          .map((target) => `${target.kind}:${target.id}:${target.token}`)
          .join("|")}:${effectivePermissionMode}`
      : "";
  const pinnedArtifactKey = pinnedArtifacts
    .map((artifact) => artifact.artifact_id)
    .join("|");
  const draftAttachmentKey = draftAttachmentIds.join("|");
  const inlineWorkerKey = inlineWorkerIds.join("|");
  useEffect(() => {
    const firstTarget = taskPacketTargets[0];
    if (!firstTarget) {
      setTaskPacketOpen(false);
      return;
    }
    setTaskPacketOpen(false);
    setTaskPacketValue(
      defaultComposerTaskPacketValue({
        target: firstTarget,
        multiTarget: taskPacketTargets.length > 1,
        permissionMode: effectivePermissionMode,
        pinnedArtifactIds: pinnedArtifacts.map(
          (artifact) => artifact.artifact_id,
        ),
        draftAttachmentIds,
        inlineWorkerIds,
        workers: effectiveAgentTeamWorkers,
      }),
    );
    // The effect re-seeds only when the target list, posture or selectable
    // context set changes, not when the operator edits a drawer field.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    taskPacketTargetKey,
    pinnedArtifactKey,
    draftAttachmentKey,
    inlineWorkerKey,
  ]);
  // A different agent loads a different catalog, and its invocation syntax
  // differs too, so the draft never keeps a selection across a switch. The
  // previous provider's visible tokens are stripped so one cannot outlive its
  // map entry and reach a provider whose syntax differs.
  useEffect(() => {
    if (extensionProviderRef.current === providerId) {
      return;
    }
    extensionProviderRef.current = providerId;
    if (selectedExtensions.length > 0) {
      historyBrowsingRef.current = null;
      const nextText = removeExtensionTokens(
        draftRef.current.text,
        selectedExtensions,
      );
      clearComposerUndo(undoStateRef.current);
      draftRef.current = {
        text: nextText,
        caret: Math.min(draftRef.current.caret, nextText.length),
      };
      setText(nextText);
      // The visible pills live in the same DOM, so the field must rebuild from
      // the stripped text even though the tokens are also dropped below.
      setSync((current) => ({
        revision: current.revision + 1,
        caret: null,
      }));
    }
    setSelectedExtensions([]);
    setExtensionEntries(null);
    setExtensionOpen(false);
    setExtensionMode(null);
    setExtensionQuery("");
    setExtensionLineStart(false);
    setExtensionLoading(false);
    extensionRequestRef.current = null;
    extensionFetchRef.current += 1;
  }, [providerId, selectedExtensions]);

  // Prefetch the provider catalog so restored `/name` tokens resolve to pills
  // and send-time expansion without first opening the slash menu.
  useEffect(() => {
    if (!extensionsSupported || !onLoadAgentExtensions) {
      return;
    }
    if (extensionRequestRef.current === providerId) {
      return;
    }
    extensionRequestRef.current = providerId;
    const requested = providerId;
    const request = extensionFetchRef.current + 1;
    extensionFetchRef.current = request;
    setExtensionLoading(true);
    void onLoadAgentExtensions(requested)
      .then((list) => {
        if (
          providerIdRef.current !== requested ||
          extensionFetchRef.current !== request
        ) {
          return;
        }
        setExtensionEntries(list.extensions);
      })
      .catch(() => {
        if (
          providerIdRef.current !== requested ||
          extensionFetchRef.current !== request
        ) {
          return;
        }
        extensionRequestRef.current = null;
        setExtensionEntries([]);
      })
      .finally(() => {
        if (
          providerIdRef.current === requested &&
          extensionFetchRef.current === request
        ) {
          setExtensionLoading(false);
        }
      });
  }, [extensionsSupported, onLoadAgentExtensions, providerId]);

  // Rebuild the rich field whenever the set of catalog `/name` tokens in the
  // draft changes, so a restored or typed slash token renders as a pill and a
  // changed catalog kind wins on a same-name collision.
  const pillSignatureRef = useRef<string | null>(null);
  useEffect(() => {
    const signature = splitExtensionSegments(text, [
      ...selectedExtensions,
      ...catalogExtensionPills,
    ])
      .map((segment) =>
        segment.kind === "extension" && isExtensionKind(segment.entry.kind)
          ? `${segment.entry.kind}:${segment.entry.name}:${extensionToken(segment.entry)}`
          : "",
      )
      .filter((part) => part.length > 0)
      .join("|");
    if (pillSignatureRef.current === null) {
      pillSignatureRef.current = signature;
      return;
    }
    if (pillSignatureRef.current === signature) {
      return;
    }
    pillSignatureRef.current = signature;
    setSync((current) => ({
      revision: current.revision + 1,
      caret: {
        offset: draftRef.current.caret,
        nonce: current.revision + 1,
      },
    }));
  }, [catalogExtensionPills, selectedExtensions, text]);

  // The workspace remounts this composer when it switches conversations, so
  // unsent local input hands itself back to the owner after every edit.
  useEffect(() => {
    onInputChange?.({
      text,
      attachments,
      selectedExtensions,
      selectedMentions,
      annotations,
      contexts,
      providerId,
      modelId,
      reasoningEffort: reasoning,
      permissionMode,
    });
  }, [
    annotations,
    attachments,
    contexts,
    modelId,
    onInputChange,
    permissionMode,
    providerId,
    reasoning,
    selectedExtensions,
    selectedMentions,
    text,
  ]);

  // An open annotation editor can revise a pending comment in place without
  // remounting the composer or disturbing the rest of the draft.
  useEffect(() => {
    const threadKey = thread.thread_id;
    if (!threadKey) {
      return;
    }
    return subscribeComposerAnnotationUpdate((request) => {
      if (request.threadId !== threadKey) {
        return;
      }
      setAnnotations((current) => {
        let changed = false;
        const next = current.map((annotation) => {
          if (
            annotation.id !== request.annotationId ||
            annotation.comment === request.comment
          ) {
            return annotation;
          }
          changed = true;
          return { ...annotation, comment: request.comment };
        });
        return changed ? next : current;
      });
    });
  }, [thread.thread_id]);

  // A provider catalog can arrive after this composer mounted, so a fresh draft adopts
  // the repaired posture unless the operator already chose one here.
  const defaultProviderId = defaults?.providerId;
  const defaultModelId = defaults?.modelId;
  const defaultReasoningEffort = defaults?.reasoningEffort;
  const defaultPermissionMode = defaults?.permissionMode;
  useEffect(() => {
    if (
      !adoptDefaultsOnChange ||
      defaultProviderId === undefined ||
      postureTouched.current
    ) {
      return;
    }
    setProviderId(defaultProviderId);
    setModelId(defaultModelId ?? "");
    setReasoning(defaultReasoningEffort ?? "");
    if (defaultPermissionMode !== undefined) {
      setPermissionMode(defaultPermissionMode);
    }
  }, [
    adoptDefaultsOnChange,
    defaultModelId,
    defaultPermissionMode,
    defaultProviderId,
    defaultReasoningEffort,
  ]);

  // An `@` token opens the mention menu; a `/` token opens the slash menu.
  useEffect(() => {
    if (readOnly) {
      setExtensionOpen(false);
      setExtensionMode(null);
      return;
    }
    if (mentionMenuAvailable) {
      const mentionTrigger = matchExtensionTrigger(text, caret);
      if (mentionTrigger) {
        setExtensionOpen(true);
        setExtensionMode("mention");
        setExtensionQuery(mentionTrigger.query);
        setExtensionActive(0);
        setExtensionLineStart(false);
        return;
      }
    }
    if (extensionsSupported) {
      const knownNames = (extensionEntries ?? []).map((entry) => entry.name);
      const slashTrigger = matchSlashTrigger(text, caret, knownNames);
      if (slashTrigger) {
        setExtensionOpen(true);
        setExtensionMode("slash");
        setExtensionQuery(slashTrigger.query);
        setExtensionActive(0);
        setExtensionLineStart(isLineStart(text, slashTrigger.start));
        return;
      }
    }
    setExtensionOpen(false);
    setExtensionMode(null);
  }, [
    caret,
    extensionEntries,
    extensionsSupported,
    mentionMenuAvailable,
    readOnly,
    text,
  ]);

  // Each time the slash menu opens, refresh the catalog so dynamically
  // discovered protocol commands appear after the session advertises them.
  const slashMenuOpen = extensionOpen && extensionMode === "slash";
  useEffect(() => {
    if (!slashMenuOpen || !extensionsSupported || !onLoadAgentExtensions) {
      return;
    }
    const requested = providerId;
    const request = extensionFetchRef.current + 1;
    extensionFetchRef.current = request;
    extensionRequestRef.current = providerId;
    setExtensionLoading(true);
    void onLoadAgentExtensions(requested)
      .then((list) => {
        if (
          providerIdRef.current !== requested ||
          extensionFetchRef.current !== request
        ) {
          return;
        }
        setExtensionEntries(list.extensions);
        if (!list.supported) {
          setExtensionOpen(false);
          setExtensionMode(null);
        }
      })
      .catch(() => {
        if (
          providerIdRef.current !== requested ||
          extensionFetchRef.current !== request
        ) {
          return;
        }
        setExtensionEntries([]);
      })
      .finally(() => {
        if (
          providerIdRef.current === requested &&
          extensionFetchRef.current === request
        ) {
          setExtensionLoading(false);
        }
      });
  }, [slashMenuOpen, extensionsSupported, onLoadAgentExtensions, providerId]);

  // File references search the bound workspace or project as the `@query`
  // changes, debounced and guarded so an earlier answer never replaces a newer
  // query's results.
  useEffect(() => {
    const query = extensionQuery.trim();
    if (
      !extensionOpen ||
      extensionMode !== "mention" ||
      !onSearchFiles ||
      query.length === 0
    ) {
      fileSearchRequestRef.current += 1;
      setFileEntries([]);
      setFileSearchFailed(false);
      return;
    }
    const request = fileSearchRequestRef.current + 1;
    fileSearchRequestRef.current = request;
    let cancelled = false;
    setFileSearchFailed(false);
    const timer = setTimeout(() => {
      void onSearchFiles(query)
        .then((response) => {
          if (cancelled || fileSearchRequestRef.current !== request) {
            return;
          }
          setFileEntries(response.entries);
        })
        .catch(() => {
          if (cancelled || fileSearchRequestRef.current !== request) {
            return;
          }
          setFileEntries([]);
          setFileSearchFailed(true);
        });
    }, 150);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [extensionMode, extensionOpen, extensionQuery, onSearchFiles]);

  // Keep the keyboard-selected row inside the scrollable menu.
  useEffect(() => {
    if (!extensionOpen) {
      return;
    }
    const row = extensionListRef.current?.querySelector<HTMLElement>(
      `[data-extension-row="${activeExtensionIndex}"]`,
    );
    row?.scrollIntoView?.({ block: "nearest" });
  }, [activeExtensionIndex, extensionOpen]);

  const hostRows = hosts ?? [];
  const activeHostName =
    hostRows.find((row) => row.hostId === activeHostId)?.displayName ??
    descriptor?.display_name ??
    t("This host");
  const hostInteractive =
    !hostManaged && hostRows.length > 1 && Boolean(onSelectHost); // An unprobed host still renders the readiness dot in the muted tone; a
  // probed host is ready only when every provider reports ready.
  const allProvidersReady = (descriptor?.available_providers ?? []).every(
    (provider) => provider.health.status === "ready",
  );
  const readinessTone = descriptor
    ? allProvidersReady
      ? "bg-success"
      : "bg-warning"
    : "bg-muted-foreground";
  const projectRows = projects ?? [];
  const projectInteractive = projectRows.length > 0 && Boolean(onSelectProject);
  const hiddenSpace = thread.project_id === NO_PROJECT_ID;
  const selectedProjectName =
    selectedProjectId === NO_PROJECT_ID
      ? t("No Project")
      : (projectRows.find((row) => row.project_id === selectedProjectId)
          ?.name ?? t("Project"));
  const branchLabel =
    workspace?.branch_name?.trim() ||
    branchName?.trim() ||
    (workspace?.kind && workspace.kind !== "unknown"
      ? workspace.kind
      : t("No branch"));
  // The host can only cut a worktree from a Git repository; a probe that says
  // otherwise disables the start entry instead of letting the click fail later.
  const worktreeDisabled = repositoryAvailable === false;
  // `auto_worktree` makes the project default resolve to an isolated worktree,
  // so a fresh draft checks the worktree box and the bound-thread menu marks the
  // isolated entry as the effective default instead of leaving it implicit.
  const projectAutoWorktree =
    projectRows.find((row) => row.project_id === selectedProjectId)
      ?.auto_worktree === true;
  const autoWorktreeDefault = !worktreeDisabled && projectAutoWorktree;
  // A threadless draft with a visible project replaces the branch menu with a
  // selector: the chosen branch only seeds a worktree, and sending the first
  // message is the create entry. A bound thread keeps the existing menu.
  const draftBranchPicker =
    !workspace && Boolean(onStartThread) && !hiddenSpace;
  // A fresh draft starts on the project's Auto worktree default until the
  // operator toggles the box; the choice lasts only for this draft.
  const worktreeOn = draftBranchPicker
    ? (worktreeChoice ?? autoWorktreeDefault)
    : false;
  const fetchedBranches = projectBranches?.branches ?? [];
  const projectDefaultBranch = projectBranches
    ? (fetchedBranches.find((branch) => branch.is_default)?.name ??
      fetchedBranches.find(
        (branch) => branch.name === projectBranches.default_branch?.trim(),
      )?.name ??
      fetchedBranches[0]?.name ??
      "")
    : (projectRows
        .find((row) => row.project_id === selectedProjectId)
        ?.default_branch?.trim() ?? "");
  // The hint only matters when the pick names neither the main checkout's
  // current branch nor the project's default branch.
  const mainCheckoutBranch = branchName?.trim() || "";
  const orderedBranches = [...(projectBranches?.branches ?? [])].sort(
    (left, right) => {
      if (left.is_default !== right.is_default) {
        return left.is_default ? -1 : 1;
      }
      const leftUsed = left.last_used_at ?? null;
      const rightUsed = right.last_used_at ?? null;
      if (leftUsed !== rightUsed) {
        if (leftUsed === null) {
          return 1;
        }
        if (rightUsed === null) {
          return -1;
        }
        return rightUsed - leftUsed;
      }
      return left.name.localeCompare(right.name);
    },
  );
  const visibleBranches = branchQuery.trim()
    ? orderedBranches.filter((branch) =>
        branch.name.toLowerCase().includes(branchQuery.trim().toLowerCase()),
      )
    : orderedBranches;
  // A disabled check names the one reason the operator can act on, preferring
  // a non-repository over a transient load state.
  const branchPickerDisabledReason =
    repositoryAvailable === false || projectBranches?.is_repository === false
      ? t("Requires Git")
      : projectBranchesFetching ||
          (projectBranches === null && !projectBranchesError)
        ? t("Loading…")
        : projectBranchesError
          ? t("Branch list unavailable")
          : orderedBranches.length === 0
            ? t("No branches yet")
            : null;
  const branchPickerDisabled = branchPickerDisabledReason !== null;
  const showWorktreeTag = draftBranchPicker && worktreeOn;
  const showMainCheckoutHint =
    draftBranchPicker &&
    !worktreeOn &&
    selectedBase !== "" &&
    selectedBase !== mainCheckoutBranch &&
    selectedBase !== projectDefaultBranch;

  // The base starts on a real branch from the fetched list (or the project row
  // while that list is still loading), a later refresh never overwrites a valid
  // pick, and a selection absent from the list is replaced. Switching target
  // projects resets the draft base so one project's branch cannot leak into another.
  const previousProjectRef = useRef(selectedProjectId);
  useEffect(() => {
    if (!draftBranchPicker) {
      return;
    }
    const projectChanged = previousProjectRef.current !== selectedProjectId;
    previousProjectRef.current = selectedProjectId;
    const branchNames = (projectBranches?.branches ?? []).map(
      (branch) => branch.name,
    );
    setSelectedBase((current) => {
      if (projectChanged) {
        return projectDefaultBranch;
      }
      if (
        branchNames.length > 0 &&
        current !== "" &&
        !branchNames.includes(current)
      ) {
        return projectDefaultBranch || branchNames[0] || "";
      }
      return current || projectDefaultBranch;
    });
  }, [
    draftBranchPicker,
    projectBranches,
    projectDefaultBranch,
    selectedProjectId,
  ]);

  // Opening the draft selector re-reads the local branches so a branch created
  // after mount is selectable.
  useEffect(() => {
    if (draftBranchPicker && menu === "branch") {
      onRefreshProjectBranches?.();
    }
  }, [draftBranchPicker, menu, onRefreshProjectBranches]);

  const requestFocus = (column: "agent" | "model" | "effort") => {
    setFocusRequest({ column, nonce: Date.now() });
  };

  const closeModelPicker = () => {
    setModelOpen(false);
    setEffortModel(null);
    setTeamEditingRole(null);
    modelTriggerRef.current?.focus();
  };

  // Shared Escape-layer dismissal for the two upward picker popovers, so a
  // focused popover still closes when its keydown is not handled by the form.
  useEscapeDismiss(modelOpen, closeModelPicker);
  useEscapeDismiss(permissionsOpen, () => setPermissionsOpen(false));

  const selectModelGroup = (
    group: string,
    options?: { focusSearch?: boolean },
  ) => {
    setModelGroup(group);
    setTeamEditingRole(null);
    setEffortModel(null);
    setModelQuery("");
    if (options?.focusSearch) {
      modelSearchRef.current?.focus();
    }
  };

  const applyModel = async (
    nextProviderId: string,
    model: AgentModel,
    effort?: string,
    keepOpen = false,
  ) => {
    const nextReasoning =
      effort !== undefined ? effort : (model.defaultEffort ?? "");
    const previous = {
      teamMode: localTeamMode,
      providerId,
      modelId,
      reasoning,
    };
    postureTouched.current = true;
    setProviderId(nextProviderId);
    setModelId(model.id);
    setReasoning(nextReasoning);
    if (isOrchestrator) {
      setLocalTeamMode("standard");
      let result: unknown;
      try {
        result = await onTeamModeChange?.("standard");
      } catch {
        result = false;
      }
      if (result === false || isRejectedCommandResult(result)) {
        setLocalTeamMode(previous.teamMode);
        setProviderId(previous.providerId);
        setModelId(previous.modelId);
        setReasoning(previous.reasoning);
        return;
      }
    }
    if (!keepOpen) {
      closeModelPicker();
    }
    // An explicit model or effort pick becomes the posture the next draft
    // starts from, clamped to the modes the chosen provider advertises.
    const nextCapabilities = providerCapabilities(descriptor, nextProviderId);
    onDefaultsChange?.({
      providerId: nextProviderId,
      modelId: model.id,
      reasoningEffort:
        nextCapabilities?.supports_reasoning_effort !== false &&
        nextReasoning !== ""
          ? nextReasoning
          : null,
      permissionMode: normalizePermissionMode(
        permissionMode,
        supportedPermissionModes(nextCapabilities?.permission_modes),
      ),
    });
  };

  const isSelectedModel = (agent: AgentGroup, model: AgentModel) =>
    agent.id === providerId && model.id === modelId;

  // A model click selects it and loads its effort list in place; the picker
  // stays open so the effort can be chosen next. A model without efforts has
  // no further choice, so that click closes the picker instead.
  const pickModel = (agent: AgentGroup, model: AgentModel) => {
    setEffortModel({ providerId: agent.id, modelId: model.id });
    void applyModel(
      agent.id,
      model,
      model.defaultEffort ?? "",
      model.efforts.length > 0,
    );
  };

  /** Saves one role profile patch optimistically and rolls back on failure. */
  const saveAgentTeamRole = (
    agentId: string,
    input: Omit<AgentTeamAgentUpsertInput, "agent_id">,
  ) => {
    const previous = agentTeamRoleOverrides[agentId];
    setAgentTeamRoleOverrides((current) => {
      const nextEntry = { ...(current[agentId] ?? {}) };
      if (input.provider !== undefined && input.provider !== null) {
        nextEntry.provider = input.provider;
      }
      if (input.model !== undefined && input.model !== null) {
        nextEntry.model = input.model;
      }
      if (input.reasoning_effort !== undefined) {
        nextEntry.reasoning_effort = input.reasoning_effort;
      }
      return { ...current, [agentId]: nextEntry };
    });
    if (!onUpsertAgentTeamAgent) {
      return;
    }
    const rollback = () => {
      setAgentTeamRoleOverrides((current) => {
        const next = { ...current };
        if (previous) {
          next[agentId] = previous;
        } else {
          delete next[agentId];
        }
        return next;
      });
    };
    try {
      const outcome = onUpsertAgentTeamAgent({ agent_id: agentId, ...input });
      if (
        outcome &&
        typeof (outcome as PromiseLike<unknown>).then === "function"
      ) {
        Promise.resolve(outcome).catch(rollback);
      }
    } catch {
      rollback();
    }
  };

  const activateOrchestratorMode = async () => {
    postureTouched.current = true;
    const previous = {
      teamMode: localTeamMode,
      providerId,
      modelId,
      reasoning,
    };
    setLocalTeamMode("orchestrator");
    let result: unknown;
    try {
      result = await onTeamModeChange?.("orchestrator");
    } catch {
      result = false;
    }
    if (result === false || isRejectedCommandResult(result)) {
      setLocalTeamMode(previous.teamMode);
      setProviderId(previous.providerId);
      setModelId(previous.modelId);
      setReasoning(previous.reasoning);
      return;
    }
    closeModelPicker();
  };

  const isFavorite = (agent: AgentGroup, model: AgentModel) =>
    favoriteModels.some(
      (favorite) =>
        favorite.providerId === agent.id && favorite.modelId === model.id,
    );

  const openModels = () => {
    const next = !modelOpen;
    setModelOpen(next);
    setPermissionsOpen(false);
    if (next) {
      if (isOrchestrator) {
        setModelGroup("team");
        setTeamEditingRole(null);
        setEffortModel(null);
        setModelQuery("");
      } else {
        selectModelGroup(providerId);
        // The active model's efforts are already visible when the cascade opens.
        setEffortModel({ providerId, modelId });
      }
      // Opening requests one refresh; a failed request leaves the current
      // catalog in place, and closing never asks again.
      onRefreshProviders?.();
    } else {
      setEffortModel(null);
      setTeamEditingRole(null);
    }
  };

  /**
   * Uploads the clipboard or picker files one at a time. A rejected file keeps
   * the files that already landed and never aborts the rest of the batch.
   */
  const uploadFiles = (files: File[]) => {
    if (files.length === 0 || !onUploadAttachment) {
      return;
    }
    if (!attachmentsSupported) {
      setUploadError(t("This host does not accept attachments."));
      return;
    }
    setUploadError(null);
    void files.reduce(
      (chain, file) =>
        chain.then(async () => {
          if (
            typeof maxAttachmentBytes === "number" &&
            file.size > maxAttachmentBytes
          ) {
            setUploadError(
              t(
                "This file is {size} bytes, above the host limit of {limit} bytes.",
                { size: file.size, limit: maxAttachmentBytes },
              ),
            );
            return;
          }
          try {
            const uploaded = await onUploadAttachment(file);
            setAttachments((current) => [...current, uploaded]);
          } catch {
            setUploadError(t("Could not upload the attachment."));
          }
        }),
      Promise.resolve(),
    );
  };

  const applyDraftText = (
    next: string,
    caretOffset: number | null,
    undo: "batch" | "clear" = "batch",
  ) => {
    const nextCaret =
      caretOffset === null ? draftRef.current.caret : caretOffset;
    if (undo === "clear") {
      clearComposerUndo(undoStateRef.current);
    } else {
      recordComposerChange(
        undoStateRef.current,
        draftRef.current,
        next,
        "programmatic",
        Date.now(),
      );
    }
    draftRef.current = { text: next, caret: nextCaret };
    setText(next);
    if (caretOffset !== null) {
      setCaret(caretOffset);
    }
    setSync((current) => ({
      revision: current.revision + 1,
      caret:
        caretOffset === null
          ? null
          : { offset: caretOffset, nonce: current.revision + 1 },
    }));
  };

  /**
   * Rewrites the draft from plain text and lets the rich field rebuild its DOM,
   * placing the caret when an offset is given.
   */
  const rewrite = (
    next: string,
    caretOffset: number | null,
    undo: "batch" | "clear" = "batch",
  ) => {
    historyBrowsingRef.current = null;
    applyDraftText(next, caretOffset, undo);
  };

  const handleDraftChange = (
    next: string,
    nextCaret: number,
    kind: ComposerInputChangeKind = "typing",
  ) => {
    historyBrowsingRef.current = null;
    const before = draftRef.current;
    setText(next);
    setCaret(nextCaret);
    if (kind === "composition") {
      draftRef.current = { text: next, caret: nextCaret };
      return;
    }
    recordComposerChange(undoStateRef.current, before, next, kind, Date.now());
    draftRef.current = { text: next, caret: nextCaret };
  };

  const handleCompositionStart = () => {
    beginComposerComposition(undoStateRef.current, draftRef.current);
  };

  const handleCompositionEnd = (next: string, nextCaret: number) => {
    draftRef.current = { text: next, caret: nextCaret };
    setText(next);
    setCaret(nextCaret);
    commitComposerComposition(undoStateRef.current, next);
  };

  const performUndo = () => {
    const snapshot = undoComposerChange(undoStateRef.current);
    if (!snapshot) {
      return;
    }
    historyBrowsingRef.current = null;
    draftRef.current = { text: snapshot.text, caret: snapshot.caret };
    setText(snapshot.text);
    setCaret(snapshot.caret);
    // A restored draft without the pill token no longer selects that pill.
    setSelectedExtensions((current) =>
      current.filter(
        (entry) =>
          removeExtensionTokens(snapshot.text, [entry]) !== snapshot.text,
      ),
    );
    setSelectedMentions((current) =>
      current.filter((mention) => snapshot.text.includes(mention.token)),
    );
    setSync((current) => ({
      revision: current.revision + 1,
      caret: { offset: snapshot.caret, nonce: current.revision + 1 },
    }));
  };

  const recalledHistory = userInputHistory.filter(
    (entry) => entry.trim().length > 0,
  );

  /**
   * Fills the field with the history entry at `offsetFromNewest` (0 is the
   * newest prompt) with the caret at the end. Returns false past the oldest
   * loaded entry.
   */
  const recallHistoryEntry = (offsetFromNewest: number): boolean => {
    const entry =
      recalledHistory[recalledHistory.length - 1 - offsetFromNewest];
    if (entry === undefined) {
      return false;
    }
    historyBrowsingRef.current = { offsetFromNewest, text: entry };
    applyDraftText(entry, entry.length, "clear");
    return true;
  };

  /** Replaces the typed `@query` or `/query` with the visible token. */
  const insertComposerPill = (
    entry: Pick<ComposerPill, "kind" | "name" | "token" | "label" | "provider">,
  ) => {
    const trigger =
      extensionMode === "slash"
        ? matchSlashTrigger(
            text,
            caret,
            (extensionEntries ?? []).map((candidate) => candidate.name),
          )
        : matchExtensionTrigger(text, caret);
    if (trigger) {
      const next = insertExtensionToken(text, trigger, entry);
      rewrite(next.text, next.caret);
    } else {
      setSync((current) => ({
        revision: current.revision + 1,
        caret: { offset: text.length, nonce: current.revision + 1 },
      }));
    }
    setExtensionOpen(false);
    setExtensionMode(null);
    setExtensionQuery("");
  };

  const chooseExtension = (entry: AgentExtensionEntry) => {
    insertComposerPill(entry);
    setSelectedExtensions((current) => {
      if (
        current.some(
          (candidate) =>
            candidate.kind === entry.kind && candidate.name === entry.name,
        )
      ) {
        return current;
      }
      // One `/name` token maps to one chosen kind, so picking the other kind
      // with the same name replaces the previous selection deterministically.
      return [
        ...current.filter(
          (candidate) => extensionToken(candidate) !== extensionToken(entry),
        ),
        entry,
      ];
    });
  };

  const chooseMention = (pill: ComposerPill) => {
    if (
      pill.kind !== "team_agent" &&
      pill.kind !== "playbook" &&
      pill.kind !== "worker"
    ) {
      return;
    }
    const mention: ComposerMention = {
      kind:
        pill.kind === "team_agent"
          ? "agent"
          : pill.kind === "playbook"
            ? "playbook"
            : "worker",
      name: pill.name,
      token: extensionToken(pill),
      ...(pill.label ? { label: pill.label } : {}),
      ...(pill.provider ? { provider: pill.provider } : {}),
    };
    insertComposerPill(pill);
    setSelectedMentions((current) =>
      current.some(
        (candidate) =>
          candidate.kind === mention.kind && candidate.token === mention.token,
      )
        ? current
        : [...current, mention],
    );
  };

  const chooseOption = (option: ComposerPill) => {
    if (
      option.kind === "team_agent" ||
      option.kind === "playbook" ||
      option.kind === "worker"
    ) {
      chooseMention(option);
      return;
    }
    if (
      option.kind === "mention" ||
      option.kind === "file" ||
      option.kind === "artifact"
    ) {
      insertComposerPill(option);
      return;
    }
    const entry = extensionEntries?.find(
      (candidate) =>
        candidate.kind === option.kind && candidate.name === option.name,
    );
    if (entry) {
      chooseExtension(entry);
    }
  };

  const removeContext = (contextId: string) => {
    setContexts((current) =>
      current.filter((context) => context.id !== contextId),
    );
  };

  const send = () => {
    const typedMessage = composeExtensionMessage(
      text,
      selectedExtensions,
      extensionEntries ?? [],
    );
    const annotationsMarkdown =
      formatComposerAnnotationsAsMarkdown(annotations);
    const contextText = contexts.map((context) => context.formatted).join("\n");
    const message = [annotationsMarkdown, contextText, typedMessage]
      .filter((part) => part.trim().length > 0)
      .join("\n\n");
    if (!message || readOnly) {
      return;
    }
    // Attachment ids keep annotations first, then page contexts, then normal
    // uploads, deduplicated so a shared screenshot is sent once.
    const attachmentIds: string[] = [];
    const seenAttachmentIds = new Set<string>();
    const appendAttachmentId = (attachmentId: string | undefined) => {
      if (!attachmentId || seenAttachmentIds.has(attachmentId)) {
        return;
      }
      seenAttachmentIds.add(attachmentId);
      attachmentIds.push(attachmentId);
    };
    for (const annotation of annotations) {
      appendAttachmentId(annotation.attachment?.attachment_id);
    }
    for (const context of contexts) {
      appendAttachmentId(context.attachment?.attachment_id);
    }
    for (const attachment of attachments) {
      appendAttachmentId(attachment.attachment_id);
    }
    // A running turn always queues this follow-up behind the active one; the
    // send control itself becomes the stop control while it runs.
    const dispatchMode: DispatchMode = running
      ? "queue_after_active"
      : "start_immediately";
    const deliveryIntent: DeliveryIntent = running ? "explicit" : "auto";
    const clearDraft = () => {
      rewrite("", 0, "clear");
      setAttachments([]);
      setAnnotations([]);
      setContexts([]);
      setSelectedExtensions([]);
      setSelectedMentions([]);
      setTaskPacketOpen(false);
      // The accepted submission clears the owner's copy too, even when the
      // composer unmounted while the host acknowledged it.
      onInputChange?.({
        text: "",
        attachments: [],
        selectedExtensions: [],
        selectedMentions: [],
        annotations: [],
        contexts: [],
        providerId,
        modelId,
        reasoningEffort: reasoning,
        permissionMode,
      });
    };
    const submittedReasoning =
      reasoningSupported && reasoning !== "" ? reasoning : null;
    // A submission records the settings it sends, from a draft or a thread.
    onDefaultsChange?.({
      providerId,
      modelId,
      reasoningEffort: submittedReasoning,
      permissionMode: effectivePermissionMode,
    });
    // Orchestrator mode routes through the built-in orchestrator profile, so
    // its own posture travels with the draft without being clamped against the
    // standard provider's capabilities.
    const orchestratorProfile = orchestratorRole?.profile;
    const submitProviderId = isOrchestrator
      ? orchestratorProfile?.provider || providerId
      : providerId;
    const submitModelId = isOrchestrator
      ? orchestratorProfile?.model || modelId
      : modelId;
    const submitReasoningEffort = isOrchestrator
      ? (orchestratorProfile?.reasoning_effort ?? null)
      : submittedReasoning;
    const goalPrefix = [annotationsMarkdown, contextText]
      .filter((part) => part.trim().length > 0)
      .join("\n\n");
    const sendResolution = agentTeamMenuEnabled
      ? resolveAgentTeamDispatch({
          text: typedMessage,
          permissionMode: effectivePermissionMode,
          agentIds: agentIdSet,
          playbookIds: playbookIdSet,
          agents: effectiveAgentTeamAgents,
          playbooks: effectiveAgentTeamPlaybooks,
          workers: effectiveAgentTeamWorkers,
          taskPacketOptions: taskPacketValue,
          inlineWorkerIds,
          goalPrefix,
        })
      : ({ status: "none", inlineHint: null } as const);
    if (sendResolution.status === "invalid") {
      return;
    }
    const agentTeamDispatch =
      sendResolution.status === "dispatch" ? sendResolution.plan : null;
    const agentTeamTargets =
      agentTeamDispatch?.kind === "spawn"
        ? agentTeamDispatch.targets
        : undefined;
    let outcome: void | boolean | Promise<void | boolean>;
    try {
      outcome = onSubmit({
        text: message,
        ...(agentTeamDispatch ? { agentTeamDispatch } : {}),
        ...(agentTeamTargets ? { agentTeamTargets } : {}),
        ...(thread.thread_id === "" && isOrchestrator
          ? { teamMode: "orchestrator" as const }
          : {}),
        provider: submitProviderId,
        model: submitModelId,
        reasoningEffort: submitReasoningEffort,
        interactionMode: "normal",
        permissionMode: effectivePermissionMode,
        dispatchMode,
        deliveryIntent,
        attachments: attachmentIds,
        // Only a draft selector pick carries a worktree posture; every other
        // composer keeps the plain draft shape the host already accepts. An
        // Auto worktree project the operator unchecks asks for `main` explicitly
        // instead of letting `auto` resolve back to a worktree.
        ...(draftBranchPicker
          ? worktreeOn
            ? { worktree: true, worktreeBaseBranch: selectedBase || undefined }
            : projectAutoWorktree
              ? { mainCheckout: true }
              : {}
          : {}),
      });
    } catch {
      // A synchronous rejection leaves the draft intact for a retry.
      return;
    }
    // A blank draft may create the thread first; a refusal keeps the text so
    // the operator can retry after the reported failure is dismissed.
    if (outcome instanceof Promise) {
      void outcome.then(
        (accepted) => {
          if (accepted !== false) {
            clearDraft();
          }
        },
        () => undefined,
      );
      return;
    }
    if (outcome === false) {
      return;
    }
    clearDraft();
  };

  const submitLabel =
    draftBranchPicker && worktreeOn ? t("Start in New Worktree") : t("Send");

  const toggleMenu = (next: Exclude<ContextMenu, null>) => {
    setMenu((current) => (current === next ? null : next));
  };

  const selectPermissions = (next: SupportedPermissionMode) => {
    postureTouched.current = true;
    setPermissionMode(next);
    setPermissionsOpen(false);
    onDefaultsChange?.({
      providerId,
      modelId,
      reasoningEffort:
        reasoningSupported && reasoning !== "" ? reasoning : null,
      permissionMode: next,
    });
  };

  const togglePermissions = () => {
    const next = !permissionsOpen;
    setPermissionsOpen(next);
    if (next) {
      setModelOpen(false);
      setEffortModel(null);
    }
  };

  const renderAgentOption = (options: {
    id: string;
    label: string;
    health?: string;
    favorites?: boolean;
    team?: boolean;
  }) => {
    const selected = options.team
      ? modelGroup === "team"
      : options.id === modelGroup;
    const needsAttention =
      !options.favorites &&
      !options.team &&
      (options.health === "unauthenticated" || options.health === "error");
    const chooseRail = (focusSearch: boolean) => {
      if (options.team) {
        setModelGroup("team");
        setTeamEditingRole(null);
        setEffortModel(null);
        setModelQuery("");
        return;
      }
      selectModelGroup(options.id, { focusSearch });
    };
    return (
      <div
        key={options.id}
        role="option"
        aria-label={options.label}
        aria-selected={selected}
        tabIndex={0}
        title={options.label}
        className={cn(
          PICKER_RAIL_OPTION,
          selected &&
            (options.team
              ? "bg-accent/15 text-accent ring-1 ring-inset ring-accent/40"
              : "bg-surface-muted ring-1 ring-inset ring-border-strong/60"),
        )}
        onClick={() => chooseRail(true)}
        onKeyDown={(event) => {
          if (event.key === "ArrowRight") {
            event.preventDefault();
            chooseRail(false);
            if (!options.team) {
              requestFocus("model");
            }
          } else if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            chooseRail(true);
          }
        }}
      >
        {options.favorites ? (
          // The star keeps the brand mark's 20px leading slot so the icon
          // column stays centred and every agent tab shares one alignment.
          <span className="flex size-5 shrink-0 items-center justify-center">
            <Star
              aria-hidden="true"
              className="size-4 text-amber-400"
              fill="currentColor"
            />
          </span>
        ) : options.team ? (
          <Users aria-hidden="true" className="size-4 shrink-0" />
        ) : (
          // The brand mark occupies the leading slot; the tint stays as a
          // secondary cue while the dedicated dot carries the health state.
          <AgentLogo
            providerId={options.id}
            className={cn(
              "size-5 shrink-0",
              options.health === "ready"
                ? "text-foreground"
                : needsAttention
                  ? "text-danger"
                  : "text-muted-foreground",
            )}
          />
        )}
        <span className="sr-only">{options.label}</span>
        {needsAttention ? (
          <span
            data-agent-health="error"
            aria-hidden="true"
            title={t("This agent needs attention")}
            className="absolute right-0.5 bottom-0.5 size-1.5 rounded-full bg-danger"
          />
        ) : null}
        {options.favorites ? (
          <span className="sr-only">{favoriteRows.length}</span>
        ) : null}
      </div>
    );
  };

  const renderEffortList = (agent: AgentGroup, model: AgentModel) => {
    const modelSelected = isSelectedModel(agent, model);
    // Weakest first, with the provider's own default annotated on its level
    // instead of a separate Default entry; every row still selects the level
    // it names.
    const efforts = modelReasoningEfforts(model);
    const defaultEffort = model.defaultEffort;
    return (
      <div
        ref={effortsRef}
        role="listbox"
        aria-label={t("Thinking effort")}
        className={cn(FORCE_SCROLL, "flex flex-col gap-px px-1.5 pt-0.5 pb-2")}
      >
        {efforts.map((value) => {
          const isDefault = value === defaultEffort;
          const active =
            modelSelected &&
            (reasoning === value || (reasoning === "" && isDefault));
          return (
            <div
              key={value}
              role="option"
              aria-selected={active}
              tabIndex={0}
              className={cn(
                "flex min-h-[33px] w-full cursor-pointer items-center gap-1.5 rounded-lg px-2 py-1 text-left text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                active
                  ? "bg-surface-muted text-foreground ring-1 ring-inset ring-border-strong/50"
                  : "text-foreground/85 hover:bg-surface-muted hover:text-foreground",
              )}
              onClick={() => {
                void applyModel(agent.id, model, value);
              }}
              onKeyDown={(event) => {
                if (event.key === "ArrowLeft") {
                  event.preventDefault();
                  setEffortModel({ providerId: agent.id, modelId: model.id });
                  requestFocus("model");
                } else if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  void applyModel(agent.id, model, value);
                }
              }}
            >
              <span className="min-w-0 flex-1 truncate font-medium">
                {formatReasoningEffortLabel(value, t)}
              </span>
              {isDefault ? (
                <span
                  aria-hidden="true"
                  className="shrink-0 text-[10px] text-muted-foreground"
                >
                  {t("Default")}
                </span>
              ) : null}
              <span
                aria-hidden="true"
                className="flex size-3.5 shrink-0 items-center justify-center text-muted-foreground"
              >
                {active ? (
                  <Check aria-hidden="true" className="size-3 text-accent" />
                ) : null}
              </span>
            </div>
          );
        })}
      </div>
    );
  };

  const renderModelRow = (
    agent: AgentGroup,
    model: AgentModel,
    showProvider: boolean,
  ) => {
    const selected = isSelectedModel(agent, model);
    const saved = isFavorite(agent, model);
    const pair = { providerId: agent.id, modelId: model.id };
    const secondary = showProvider
      ? model.route
        ? `${agent.label} · ${model.route}`
        : agent.label
      : model.route;
    const inlineEfforts =
      compact &&
      effortModel?.providerId === agent.id &&
      effortModel.modelId === model.id &&
      model.efforts.length > 0;
    return (
      <div key={`${agent.id}|${model.id}`} className="flex flex-col">
        <div
          className={cn(
            "flex items-center gap-0.5 rounded-lg pr-1 transition-colors",
            selected
              ? "bg-surface-muted ring-1 ring-inset ring-border-strong/45"
              : "hover:bg-surface-muted/60",
          )}
        >
          <div
            role="option"
            aria-selected={selected}
            tabIndex={0}
            title={model.label}
            className={cn(
              PICKER_MODEL_OPTION,
              selected ? "text-foreground" : "text-foreground/85",
            )}
            onClick={() => pickModel(agent, model)}
            onKeyDown={(event) => {
              if (event.key === "ArrowRight" && model.efforts.length > 0) {
                event.preventDefault();
                setEffortModel(pair);
                requestFocus("effort");
              } else if (event.key === "ArrowLeft") {
                event.preventDefault();
                requestFocus("agent");
              } else if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                pickModel(agent, model);
              }
            }}
          >
            <span className="flex min-w-0 flex-1 flex-col">
              <span
                className={cn(
                  "truncate text-xs",
                  selected ? "font-semibold" : "font-medium",
                )}
              >
                {model.label}
              </span>
              {secondary ? (
                <span className="truncate font-mono text-[10px] text-muted-foreground">
                  {secondary}
                </span>
              ) : null}
            </span>
          </div>
          <button
            type="button"
            aria-label={t(
              saved ? "Unfavorite {agent} {model}" : "Favorite {agent} {model}",
              {
                agent: agent.label,
                model: `${model.label}${model.route ? ` (${model.route})` : ""}`,
              },
            )}
            aria-pressed={saved}
            disabled={!onToggleFavoriteModel}
            className="flex size-[22px] shrink-0 items-center justify-center rounded-[5px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
            onClick={(event) => {
              event.stopPropagation();
              onToggleFavoriteModel?.(agent.id, model.id);
            }}
          >
            <Star
              aria-hidden="true"
              className={cn("size-3", saved && "text-amber-400")}
              fill={saved ? "currentColor" : "none"}
            />
          </button>
          <span
            aria-hidden="true"
            className="flex size-3.5 shrink-0 items-center justify-center text-muted-foreground"
          >
            {selected ? (
              <Check aria-hidden="true" className="size-3 text-accent" />
            ) : null}
          </span>
        </div>
        {inlineEfforts ? renderEffortList(agent, model) : null}
      </div>
    );
  };

  const renderExtensionMenuOption = (option: ComposerPill, index: number) => {
    const isExtensionToken = isExtensionKind(option.kind);
    const isMentionToken =
      option.kind === "team_agent" ||
      option.kind === "playbook" ||
      option.kind === "worker" ||
      option.kind === "mention";
    const isFile = option.kind === "file";
    const isArtifact = option.kind === "artifact";
    const hideSource =
      isMentionToken ||
      isFile ||
      isArtifact ||
      (isExtensionToken &&
        option.source !== "project" &&
        option.source !== "user");
    const sourceLabel =
      !hideSource && option.source === "project" ? t("Project") : t("User");
    const description = option.description ?? "";
    const kindLabel = isExtensionToken
      ? option.kind === "skill"
        ? t("Skill")
        : option.kind === "command"
          ? t("Command")
          : t("Unknown")
      : "";
    const headLabel = isExtensionToken
      ? `${extensionToken(option)} · ${kindLabel}`
      : extensionToken(option);
    const accessibleLabel = description
      ? `${headLabel} — ${description}`
      : headLabel;
    const isAgentIdentity =
      option.kind === "team_agent" || option.kind === "worker";
    return (
      <div
        key={`${option.kind}:${hideSource ? "" : `${option.source ?? ""}:`}${option.token ?? option.name}`}
        role="option"
        data-extension-row={index}
        data-extension-option-kind={option.kind}
        aria-label={accessibleLabel}
        aria-selected={index === activeExtensionIndex}
        tabIndex={0}
        title={accessibleLabel}
        className={cn(
          CASCADE_OPTION,
          "py-1.5",
          index === activeExtensionIndex
            ? "bg-surface-muted ring-1 ring-border-strong"
            : null,
        )}
        onMouseEnter={() => setExtensionActive(index)}
        onClick={() => chooseOption(option)}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            chooseOption(option);
          }
        }}
      >
        {option.kind === "command" ? (
          <SquareSlash
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        ) : isFile || isArtifact ? (
          <FileText
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        ) : isAgentIdentity && option.provider ? (
          <AgentLogo
            providerId={option.provider}
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        ) : isAgentIdentity ? (
          <Users
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        ) : (
          <Sparkles
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        )}
        {isFile ? (
          <span className="min-w-0 flex-1 truncate font-mono text-xs text-foreground">
            {extensionToken(option)}
          </span>
        ) : (
          <>
            {isExtensionToken ? (
              <>
                <span className="shrink-0 font-mono text-xs font-semibold text-foreground">
                  {extensionToken(option)}
                </span>
                <span className="shrink-0 text-[10px] text-muted-foreground">
                  {kindLabel}
                </span>
              </>
            ) : (
              <span className="min-w-0 shrink truncate font-mono text-xs">
                <span className="font-semibold text-foreground">
                  {extensionToken(option)}
                </span>
              </span>
            )}
            <span
              className="min-w-0 flex-1 truncate text-xs text-muted-foreground"
              title={description}
            >
              {description || t("No description")}
            </span>
          </>
        )}
        {hideSource ? null : (
          <span className="shrink-0" title={sourceLabel}>
            {option.source === "project" ? (
              <Folder
                aria-hidden="true"
                className="size-3.5 text-muted-foreground"
              />
            ) : (
              <User
                aria-hidden="true"
                className="size-3.5 text-muted-foreground"
              />
            )}
            <span className="sr-only">{sourceLabel}</span>
          </span>
        )}
      </div>
    );
  };

  const renderTeamPane = () => {
    if (teamEditingRole !== null) {
      const role =
        pickerTeamRoles.find((candidate) => candidate.id === teamEditingRole) ??
        pickerTeamRoles[0];
      if (!role) {
        return null;
      }
      const profile = role.profile;
      const providerGroup =
        agents.find((agent) => agent.id === profile.provider) ??
        agents.find((agent) => agent.id === providerId) ??
        agents[0];
      const editingProvider = providerGroup?.id ?? profile.provider;
      const models = providerGroup?.models ?? [];
      const selectedModel = models.find((model) => model.id === profile.model);
      const supportedEfforts = selectedModel
        ? modelReasoningEfforts(selectedModel)
        : [];
      const activeEffort = (profile.reasoning_effort ?? "")
        .trim()
        .toLowerCase();
      return (
        <div
          data-testid="agent-team-role-editor"
          className="flex h-[252px] min-h-0 min-w-0 flex-1 flex-col"
        >
          <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border px-2.5 py-1.5">
            <button
              type="button"
              onClick={() => setTeamEditingRole(null)}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-1.5 text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <span>‹ {t("Back")} ·</span>{" "}
              <span className="font-mono font-semibold text-foreground">
                @{role.id}
              </span>
            </button>
            <fieldset
              aria-label={t("Provider")}
              className="m-0 inline-flex min-w-0 flex-wrap items-center justify-end gap-0.5 rounded-md border border-border bg-surface-muted p-0.5"
            >
              {agents.map((agent) => {
                const active = agent.id === editingProvider;
                return (
                  <button
                    key={agent.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => {
                      const firstModel = agent.models[0];
                      if (!firstModel) {
                        return;
                      }
                      const corrected = resolveRoleEffort(
                        firstModel,
                        profile.reasoning_effort,
                      );
                      saveAgentTeamRole(role.id, {
                        provider: agent.id,
                        model: firstModel.id,
                        ...(corrected !== (profile.reasoning_effort ?? null)
                          ? { reasoning_effort: corrected }
                          : {}),
                      });
                    }}
                    className={cn(
                      "inline-flex h-6 items-center gap-1 rounded-[5px] px-2 text-[11px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      active
                        ? "bg-surface-raised text-foreground shadow-sm"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <AgentLogo
                      providerId={agent.id}
                      className="size-3 shrink-0"
                    />
                    <span>{agent.label}</span>
                  </button>
                );
              })}
            </fieldset>
          </div>
          <div className="flex min-h-0 flex-1">
            <div
              role="listbox"
              aria-label={t("Models")}
              className="flex min-h-0 min-w-0 flex-1 flex-col gap-0.5 overflow-y-auto p-1.5"
            >
              {models.length === 0 ? (
                <p className="px-3 py-4 text-center text-[11px] leading-relaxed text-muted-foreground">
                  {t("This agent has no models yet.")}
                </p>
              ) : (
                models.map((model) => {
                  const active = model.id === profile.model;
                  return (
                    <button
                      key={model.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => {
                        const corrected = resolveRoleEffort(
                          model,
                          profile.reasoning_effort,
                        );
                        saveAgentTeamRole(role.id, {
                          model: model.id,
                          ...(corrected !== (profile.reasoning_effort ?? null)
                            ? { reasoning_effort: corrected }
                            : {}),
                        });
                      }}
                      className={cn(
                        "flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left transition-colors focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                        active
                          ? "bg-accent/10 text-foreground"
                          : "hover:bg-surface-muted",
                      )}
                    >
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span className="truncate text-xs font-medium">
                          {model.label}
                        </span>
                        {model.route ? (
                          <span className="truncate font-mono text-[10px] text-muted-foreground">
                            {model.route}
                          </span>
                        ) : null}
                      </span>
                      {active ? (
                        <Check
                          aria-hidden="true"
                          className="size-3 shrink-0 text-accent"
                        />
                      ) : null}
                    </button>
                  );
                })
              )}
            </div>
            <div className="flex w-[156px] shrink-0 flex-col gap-0.5 border-l border-border bg-surface-muted/30 p-2">
              <div className="px-2 pt-1 pb-1.5 text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                {t("Thinking effort")}
              </div>
              {supportedEfforts.length === 0 ? (
                <p className="px-2 py-1.5 text-[11px] leading-relaxed text-muted-foreground">
                  {t("Only the provider default thinking effort is supported.")}
                </p>
              ) : (
                supportedEfforts.map((effort) => {
                  const active = effort.trim().toLowerCase() === activeEffort;
                  return (
                    <button
                      key={effort}
                      type="button"
                      aria-pressed={active}
                      onClick={() =>
                        saveAgentTeamRole(role.id, { reasoning_effort: effort })
                      }
                      className={cn(
                        "flex w-full items-center justify-between rounded-[7px] px-2 py-1.5 text-left text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                        active
                          ? "bg-surface-muted font-medium text-foreground"
                          : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                      )}
                    >
                      <span>{formatReasoningEffortLabel(effort, t)}</span>
                      {active ? (
                        <Check
                          aria-hidden="true"
                          className="size-3 shrink-0 text-accent"
                        />
                      ) : null}
                    </button>
                  );
                })
              )}
            </div>
          </div>
        </div>
      );
    }
    return (
      <div
        data-testid="agent-team-overview"
        className="flex h-[252px] min-h-0 min-w-0 flex-1 flex-col"
      >
        <div className="flex shrink-0 items-start justify-between gap-3 border-b border-border px-3.5 pt-3 pb-2.5">
          <div className="min-w-0">
            <div className="flex items-center gap-1.5">
              <span className="text-[13.5px] font-semibold text-foreground">
                Orchestrator
              </span>
              {isOrchestrator ? (
                <span
                  data-testid="agent-team-mode-tag"
                  className="rounded border border-info/40 bg-info/10 px-1.5 py-0.5 text-[10px] font-medium text-info"
                >
                  {t("Current mode")}
                </span>
              ) : null}
            </div>
            <p className="mt-0.5 truncate text-[11.5px] text-muted-foreground">
              {t(
                "Full-auto team orchestration · click any role to tune its model",
              )}
            </p>
          </div>
          <button
            type="button"
            disabled={isOrchestrator}
            aria-pressed={isOrchestrator}
            onClick={activateOrchestratorMode}
            className={cn(
              "inline-flex h-7 shrink-0 items-center rounded-md px-2.5 text-[11px] font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
              isOrchestrator
                ? "bg-surface-muted text-muted-foreground"
                : "bg-foreground text-background hover:bg-foreground/90",
            )}
          >
            {isOrchestrator ? `✓ ${t("In use")}` : t("Enable mode")}
          </button>
        </div>
        <div className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto px-2 py-1.5">
          {pickerTeamRoles.map(({ id, profile }) => (
            <button
              key={id}
              type="button"
              data-testid={`agent-team-role-${id}`}
              onClick={() => setTeamEditingRole(id)}
              className="flex w-full items-center justify-between gap-3 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
            >
              <span className="flex min-w-0 items-baseline gap-2">
                <span className="shrink-0 font-mono text-xs font-semibold text-foreground">
                  @{id}
                </span>
                <span className="truncate text-[11.5px] text-muted-foreground">
                  {t(AGENT_TEAM_ROLE_DESCRIPTIONS[id] ?? id)}
                </span>
              </span>
              <span className="flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
                <AgentLogo
                  providerId={profile.provider || providerId}
                  className="size-3.5 shrink-0"
                />
                <span className="font-medium text-foreground/85">
                  {shortAgentTeamModel(profile.model || modelId) || "—"}
                </span>
                <span>
                  {formatReasoningEffortLabel(
                    (profile.reasoning_effort ?? "").toLowerCase(),
                    t,
                  )}
                </span>
                <span aria-hidden="true" className="opacity-45">
                  ›
                </span>
              </span>
            </button>
          ))}
        </div>
        <div className="flex shrink-0 items-center justify-between border-t border-border px-3.5 py-2 text-[11px] text-muted-foreground">
          <span>
            {t(
              "Changes save automatically to the global Agent Team configuration",
            )}
          </span>
          <button
            type="button"
            onClick={() => {
              closeModelPicker();
              onOpenAgentTeamSettings?.();
            }}
            className="text-[11px] font-medium text-accent hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            {t("Collaboration policy")} ↗
          </button>
        </div>
      </div>
    );
  };

  return (
    <div className="composer-seasonal relative mx-auto flex w-full max-w-3xl flex-col gap-1">
      <ComposerSeasonalEffect
        enabled={seasonalEffects}
        onDisable={onDisableSeasonalEffects}
      />
      <form
        className="relative flex w-full flex-col gap-2 rounded-xl border border-border bg-surface-raised/95 px-3 py-2.5 shadow-2xl"
        onSubmit={(event) => {
          event.preventDefault();
          const active = document.activeElement;
          if (active && taskPacketDrawerRef.current?.contains(active)) {
            return;
          }
          send();
        }}
        onKeyDown={(event) => {
          if (event.key !== "Escape") {
            return;
          }
          const menuWasOpen =
            menu !== null || modelOpen || permissionsOpen || extensionOpen;
          setMenu(null);
          if (modelOpen) {
            closeModelPicker();
          } else {
            setEffortModel(null);
          }
          setPermissionsOpen(false);
          setExtensionOpen(false);
          // Consume the key only when a menu actually closed, so an Escape
          // with nothing open still reaches the surface behind the composer.
          if (menuWasOpen) {
            event.preventDefault();
          }
        }}
      >
        {/* The only clipped box is this frost layer, so the z-30 menus that
            open upward from the form are never cut off by the card. The whole
            seasonal decoration paints below the composer column's content, so
            the rows stay `relative` without a z-index of their own and those
            menus still rise above the snow. */}
        <ComposerFrostLayer enabled={seasonalEffects} />
        {taskPacketTarget && agentTeamMenuEnabled ? (
          <div className="relative">
            <ComposerTaskPacketDrawer
              target={taskPacketTarget}
              targetTokens={taskPacketTargets.map((target) => target.token)}
              open={taskPacketOpen}
              onOpenChange={setTaskPacketOpen}
              containerRef={taskPacketDrawerRef}
              value={taskPacketValue}
              onChange={setTaskPacketValue}
              pinnedArtifacts={pinnedArtifacts}
              workers={effectiveAgentTeamWorkers}
              attachments={draftAttachmentInfos}
              providers={descriptor?.available_providers ?? []}
              inlineWorkerIds={inlineWorkerIds}
            />
          </div>
        ) : null}
        {agentTeamMenuEnabled && dispatchResolution.status === "invalid" ? (
          <p
            role="alert"
            data-testid="composer-agent-team-dispatch-error"
            className="relative rounded-md border border-danger/50 bg-danger/10 px-2 py-1 text-xs text-danger"
          >
            {t(dispatchResolution.reason)}
          </p>
        ) : null}
        {agentTeamMenuEnabled &&
        dispatchResolution.status === "none" &&
        dispatchResolution.inlineHint ? (
          <p
            data-testid="composer-agent-team-inline-hint"
            className="relative text-[11px] leading-snug text-muted-foreground"
          >
            {t(dispatchResolution.inlineHint)}
          </p>
        ) : null}
        {readOnly ? (
          <p
            role="status"
            className="relative rounded-md border border-warning/60 bg-warning-surface px-2 py-1 text-xs text-warning"
          >
            {t("This workspace is read-only, so new messages are disabled.")}
          </p>
        ) : null}

        {annotations.length > 0 ? (
          <ComposerPendingAnnotations
            annotations={annotations}
            onEditAnnotation={onEditAnnotation}
            onDeleteAnnotation={(annotationId) =>
              setAnnotations((current) =>
                current.filter((annotation) => annotation.id !== annotationId),
              )
            }
          />
        ) : null}

        {hideContextBar ? null : (
          <div className="relative flex flex-wrap items-center gap-0.5 text-xs text-muted-foreground">
            <div className="relative" ref={hostMenuRef}>
              {hostManaged ? (
                <button
                  type="button"
                  aria-label={t("Switch host: {host}", {
                    host: activeHostName,
                  })}
                  aria-haspopup="dialog"
                  aria-expanded={hostsOpen}
                  className={CONTEXT_BUTTON}
                  onClick={() => onToggleHosts?.()}
                >
                  <Monitor aria-hidden="true" className="size-3.5" />
                  <span className="max-w-40 truncate">{activeHostName}</span>
                  <span
                    aria-hidden="true"
                    data-testid="host-readiness-dot"
                    className={cn(
                      "size-1.5 shrink-0 rounded-full",
                      readinessTone,
                    )}
                  />
                  {pendingApprovals > 0 ? (
                    <Badge
                      tone="warning"
                      aria-hidden="true"
                      className="px-1.5 py-0 text-[0.6rem]"
                    >
                      {pendingApprovals}
                    </Badge>
                  ) : null}
                  <ChevronDown
                    aria-hidden="true"
                    className={cn(
                      "size-3 shrink-0 transition-transform",
                      hostsOpen && "rotate-180",
                    )}
                  />
                </button>
              ) : hostInteractive ? (
                <button
                  type="button"
                  aria-label={t("Host")}
                  aria-haspopup="listbox"
                  aria-expanded={menu === "host"}
                  className={CONTEXT_BUTTON}
                  onClick={() => toggleMenu("host")}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      toggleMenu("host");
                    }
                  }}
                >
                  <Monitor aria-hidden="true" className="size-3.5" />
                  <span className="max-w-40 truncate">{activeHostName}</span>
                  <ChevronDown aria-hidden="true" className="size-3" />
                </button>
              ) : (
                <span className={cn(CONTEXT_BUTTON, "cursor-default")}>
                  <Monitor aria-hidden="true" className="size-3.5" />
                  <span className="max-w-40 truncate">{activeHostName}</span>
                  <span
                    aria-hidden="true"
                    data-testid="host-readiness-dot"
                    className={cn(
                      "size-1.5 shrink-0 rounded-full",
                      readinessTone,
                    )}
                  />
                </span>
              )}
              {hostManaged ? (
                hostSwitcher ? (
                  <div className={HOST_PANEL} hidden={!hostsOpen}>
                    {hostSwitcher}
                  </div>
                ) : null
              ) : menu === "host" ? (
                <div className={CONTEXT_POPUP}>
                  <div role="listbox" aria-label={t("Hosts")}>
                    {hostRows.map((row) => (
                      <div
                        key={row.hostId}
                        role="option"
                        aria-selected={row.hostId === activeHostId}
                        tabIndex={0}
                        className={CONTEXT_OPTION}
                        onClick={() => {
                          setMenu(null);
                          onSelectHost?.(row.hostId);
                        }}
                        onKeyDown={(event) => {
                          if (event.key === "Enter" || event.key === " ") {
                            event.preventDefault();
                            setMenu(null);
                            onSelectHost?.(row.hostId);
                          }
                        }}
                      >
                        <span className="truncate">{row.displayName}</span>
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}
            </div>

            <div className="relative" ref={projectMenuRef}>
              <button
                type="button"
                aria-label={t("Project")}
                aria-haspopup={projectInteractive ? "listbox" : undefined}
                aria-expanded={projectInteractive && menu === "project"}
                className={CONTEXT_BUTTON}
                disabled={!projectInteractive}
                onClick={() => toggleMenu("project")}
                onKeyDown={(event) => {
                  if (event.key === "Enter" && projectInteractive) {
                    event.preventDefault();
                    toggleMenu("project");
                  }
                }}
              >
                {selectedProjectId === NO_PROJECT_ID ? (
                  <ScratchProjectIcon className="size-3.5" />
                ) : (
                  <Folder aria-hidden="true" className="size-3.5" />
                )}
                <span className="max-w-40 truncate">{selectedProjectName}</span>
                {projectInteractive ? (
                  <ChevronDown aria-hidden="true" className="size-3" />
                ) : null}
              </button>
              {projectInteractive && menu === "project" ? (
                <div className={CONTEXT_POPUP}>
                  <div role="listbox" aria-label={t("Projects")}>
                    {projectRows.map((row) => (
                      <div
                        key={row.project_id}
                        role="option"
                        aria-selected={row.project_id === selectedProjectId}
                        tabIndex={0}
                        className={CONTEXT_OPTION}
                        onClick={() => {
                          setMenu(null);
                          onSelectProject?.(row.project_id);
                        }}
                        onKeyDown={(event) => {
                          if (event.key === "Enter" || event.key === " ") {
                            event.preventDefault();
                            setMenu(null);
                            onSelectProject?.(row.project_id);
                          }
                        }}
                      >
                        <Folder aria-hidden="true" className="size-3" />
                        <span className="truncate">{row.name}</span>
                      </div>
                    ))}
                    <div
                      className="my-1 border-t border-border"
                      aria-hidden="true"
                    />
                    <div
                      role="option"
                      aria-selected={false}
                      tabIndex={0}
                      className={CONTEXT_OPTION}
                      onClick={() => {
                        setMenu(null);
                        onNewProject?.();
                      }}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          setMenu(null);
                          onNewProject?.();
                        }
                      }}
                    >
                      <Plus aria-hidden="true" className="size-3" />
                      <span className="truncate">{t("New Project")}</span>
                    </div>
                    <div
                      role="option"
                      aria-selected={selectedProjectId === NO_PROJECT_ID}
                      tabIndex={0}
                      className={CONTEXT_OPTION}
                      onClick={() => {
                        setMenu(null);
                        onSelectNoProject?.();
                      }}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          setMenu(null);
                          onSelectNoProject?.();
                        }
                      }}
                    >
                      <ScratchProjectIcon className="size-3" />
                      <span className="truncate">{t("No Project")}</span>
                    </div>
                  </div>
                </div>
              ) : null}
            </div>

            {hiddenSpace ? null : (
              <div className="relative" ref={branchMenuRef}>
                <button
                  type="button"
                  aria-label={t("Branch")}
                  aria-haspopup="menu"
                  aria-expanded={menu === "branch"}
                  className={CONTEXT_BUTTON}
                  onClick={() => toggleMenu("branch")}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      toggleMenu("branch");
                    }
                  }}
                >
                  <GitBranch aria-hidden="true" className="size-3.5" />
                  <span className="max-w-48 truncate font-mono">
                    {branchLabel}
                  </span>
                  {showWorktreeTag ? (
                    <span
                      data-testid="draft-worktree-tag"
                      className="shrink-0 text-[0.65rem] text-muted-foreground"
                    >
                      {t("new worktree")}
                    </span>
                  ) : null}
                  <ChevronDown aria-hidden="true" className="size-3" />
                </button>
                {menu === "branch" ? (
                  draftBranchPicker ? (
                    <div
                      className={cn(
                        CONTEXT_POPUP,
                        "w-[19rem] max-w-[calc(100vw-2rem)] p-1",
                      )}
                    >
                      <div
                        role="dialog"
                        aria-label={t("Branch picker")}
                        className="flex flex-col gap-1"
                      >
                        <input
                          type="search"
                          aria-label={t("Search branches")}
                          placeholder={t("Search branches")}
                          value={branchQuery}
                          onChange={(event) =>
                            setBranchQuery(event.target.value)
                          }
                          onKeyDown={(event) => {
                            // Enter inside the filter must not submit the
                            // composer's first message.
                            if (event.key === "Enter") {
                              event.preventDefault();
                              event.stopPropagation();
                            }
                          }}
                          className="w-full rounded-sm border border-border bg-surface-raised px-2 py-1 text-xs text-foreground placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
                        />
                        {projectBranchesFetching &&
                        orderedBranches.length === 0 ? (
                          <p className="px-2 py-1 text-[11px] text-muted-foreground">
                            {t("Loading branches…")}
                          </p>
                        ) : null}
                        <div
                          role="listbox"
                          aria-label={t("Branches")}
                          className="max-h-60 overflow-y-auto overscroll-y-none"
                        >
                          {visibleBranches.map((branch) => {
                            const age = formatBranchAge(branch.last_used_at, t);
                            const active = selectedBase === branch.name;
                            return (
                              <div
                                key={branch.name}
                                role="option"
                                aria-selected={active}
                                tabIndex={0}
                                className={CONTEXT_OPTION}
                                onClick={() => {
                                  setSelectedBase(branch.name);
                                  setMenu(null);
                                }}
                                onKeyDown={(event) => {
                                  if (
                                    event.key === "Enter" ||
                                    event.key === " "
                                  ) {
                                    event.preventDefault();
                                    setSelectedBase(branch.name);
                                    setMenu(null);
                                  }
                                }}
                              >
                                <span className="min-w-0 flex-1 truncate font-mono">
                                  {branch.name}
                                </span>
                                {branch.is_default ? (
                                  <span className="shrink-0 text-[0.65rem] text-muted-foreground">
                                    {t("default")}
                                  </span>
                                ) : null}
                                {age ? (
                                  <span className="shrink-0 text-[0.65rem] text-muted-foreground">
                                    {age}
                                  </span>
                                ) : null}
                                {active ? (
                                  <Check
                                    aria-hidden="true"
                                    className="size-3 shrink-0 text-accent"
                                  />
                                ) : null}
                              </div>
                            );
                          })}
                        </div>
                        {orderedBranches.length === 0 &&
                        !projectBranchesError &&
                        !projectBranchesFetching &&
                        repositoryAvailable !== false &&
                        projectBranches?.is_repository !== false ? (
                          <p className="px-2 py-1 text-[11px] text-muted-foreground">
                            {t("No branches yet")}
                          </p>
                        ) : null}
                        {projectBranchesError ? (
                          <div className="flex items-center gap-2 px-2 py-1 text-[11px] text-muted-foreground">
                            <span className="flex-1">
                              {t("Could not load branches.")}
                            </span>
                            <button
                              type="button"
                              className="rounded-sm border border-border px-1.5 py-0.5 text-[11px] text-foreground hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                              onClick={() => onRefreshProjectBranches?.()}
                            >
                              {t("Retry")}
                            </button>
                          </div>
                        ) : null}
                        <div
                          role="menuitemcheckbox"
                          aria-checked={worktreeOn}
                          aria-disabled={
                            branchPickerDisabled ? "true" : undefined
                          }
                          tabIndex={branchPickerDisabled ? -1 : 0}
                          className={cn(
                            CONTEXT_OPTION,
                            branchPickerDisabled &&
                              "cursor-not-allowed opacity-45 hover:bg-transparent",
                          )}
                          onClick={() => {
                            if (branchPickerDisabled) {
                              return;
                            }
                            setWorktreeChoice(!worktreeOn);
                            setSelectedBase(
                              (current) =>
                                current ||
                                projectDefaultBranch ||
                                orderedBranches[0]?.name ||
                                "",
                            );
                            setMenu(null);
                          }}
                          onKeyDown={(event) => {
                            if (branchPickerDisabled) {
                              return;
                            }
                            if (event.key === "Enter" || event.key === " ") {
                              event.preventDefault();
                              setWorktreeChoice(!worktreeOn);
                              setSelectedBase(
                                (current) =>
                                  current ||
                                  projectDefaultBranch ||
                                  orderedBranches[0]?.name ||
                                  "",
                              );
                              setMenu(null);
                            }
                          }}
                        >
                          <span
                            aria-hidden="true"
                            className={cn(
                              "flex size-3.5 shrink-0 items-center justify-center rounded-sm border border-border-strong",
                              worktreeOn && "bg-foreground text-background",
                            )}
                          >
                            {worktreeOn ? <Check className="size-2.5" /> : null}
                          </span>
                          <span className="flex-1">
                            {t("Start in a New Isolated Worktree")}
                          </span>
                          {branchPickerDisabledReason ? (
                            <span className="text-[0.65rem] text-muted-foreground">
                              {branchPickerDisabledReason}
                            </span>
                          ) : null}
                        </div>
                      </div>
                    </div>
                  ) : (
                    <div
                      className={cn(
                        CONTEXT_POPUP,
                        "w-max max-w-[calc(100vw-2rem)] whitespace-nowrap",
                      )}
                    >
                      <div role="menu" aria-label={t("Branch actions")}>
                        <div
                          role="menuitemradio"
                          aria-checked="true"
                          tabIndex={0}
                          className={CONTEXT_OPTION}
                          onClick={() => setMenu(null)}
                          onKeyDown={(event) => {
                            if (event.key === "Enter" || event.key === " ") {
                              event.preventDefault();
                              setMenu(null);
                            }
                          }}
                        >
                          <span className="flex-1 truncate">
                            {t("Current branch")}
                          </span>
                          <span className="max-w-60 truncate font-mono text-[0.65rem] text-muted-foreground">
                            {branchLabel}
                          </span>
                        </div>
                        {onStartThread ? (
                          <>
                            <div
                              role="menuitem"
                              tabIndex={0}
                              className={CONTEXT_OPTION}
                              onClick={() => {
                                setMenu(null);
                                onStartThread("auto");
                              }}
                              onKeyDown={(event) => {
                                if (
                                  event.key === "Enter" ||
                                  event.key === " "
                                ) {
                                  event.preventDefault();
                                  setMenu(null);
                                  onStartThread("auto");
                                }
                              }}
                            >
                              {t("Start new thread in project default")}
                            </div>
                            <div
                              role="menuitem"
                              aria-current={
                                autoWorktreeDefault ? "true" : undefined
                              }
                              aria-disabled={
                                worktreeDisabled ? "true" : undefined
                              }
                              tabIndex={worktreeDisabled ? -1 : 0}
                              title={
                                worktreeDisabled
                                  ? t("This project is not a Git repository")
                                  : undefined
                              }
                              className={cn(
                                CONTEXT_OPTION,
                                worktreeDisabled &&
                                  "cursor-not-allowed opacity-45 hover:bg-transparent",
                              )}
                              onClick={() => {
                                if (worktreeDisabled) {
                                  return;
                                }
                                setMenu(null);
                                onStartThread("worktree");
                              }}
                              onKeyDown={(event) => {
                                if (worktreeDisabled) {
                                  return;
                                }
                                if (
                                  event.key === "Enter" ||
                                  event.key === " "
                                ) {
                                  event.preventDefault();
                                  setMenu(null);
                                  onStartThread("worktree");
                                }
                              }}
                            >
                              <span className="flex-1">
                                {t("Start new thread in isolated worktree")}
                              </span>
                              {worktreeDisabled ? (
                                <span className="text-[0.65rem] text-muted-foreground">
                                  {t("Requires Git")}
                                </span>
                              ) : autoWorktreeDefault ? (
                                <span
                                  aria-hidden="true"
                                  className="text-[0.65rem] text-muted-foreground"
                                >
                                  {t("Default")}
                                </span>
                              ) : null}
                            </div>
                            <div
                              role="menuitem"
                              tabIndex={0}
                              className={CONTEXT_OPTION}
                              onClick={() => {
                                setMenu(null);
                                onStartThread("main");
                              }}
                              onKeyDown={(event) => {
                                if (
                                  event.key === "Enter" ||
                                  event.key === " "
                                ) {
                                  event.preventDefault();
                                  setMenu(null);
                                  onStartThread("main");
                                }
                              }}
                            >
                              {t("Start new thread in main checkout")}
                            </div>
                          </>
                        ) : null}
                      </div>
                    </div>
                  )
                ) : null}
              </div>
            )}
          </div>
        )}

        {showMainCheckoutHint ? (
          <p
            data-testid="draft-branch-hint"
            className="relative text-[11px] leading-snug text-muted-foreground"
          >
            <span className="font-mono">{selectedBase}</span>{" "}
            {t(
              "is only the base for a new worktree; the conversation still starts in the main workspace.",
            )}
          </p>
        ) : null}
        {attachments.length > 0 || contexts.length > 0 ? (
          <div className="relative flex flex-wrap items-center gap-2">
            {contexts.length > 0 ? (
              <ComposerPendingContextTiles
                contexts={contexts}
                onRemoveContext={removeContext}
              />
            ) : null}
            {attachments.map((attachment) => (
              <AttachmentChip
                key={attachment.attachment_id}
                attachment={attachment}
                getBlob={onGetAttachment}
                onRemove={(target) =>
                  setAttachments((current) =>
                    current.filter(
                      (candidate) =>
                        candidate.attachment_id !== target.attachment_id,
                    ),
                  )
                }
              />
            ))}
          </div>
        ) : null}
        {uploadError ? (
          <p className="relative text-xs text-danger" role="alert">
            {uploadError}
          </p>
        ) : null}

        {contexts.length > 0 ? (
          <ComposerPendingContextQuotes
            contexts={contexts}
            onRemoveContext={removeContext}
          />
        ) : null}

        <div className="relative" ref={extensionMenuRef}>
          {extensionOpen && extensionMenuAvailable ? (
            <div className="absolute bottom-full left-0 z-30 mb-1.5 max-h-72 w-full min-w-64 overflow-y-auto rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl">
              <div
                role="listbox"
                aria-label={t("Skills and commands")}
                ref={extensionListRef}
              >
                {visibleOptions.length === 0 ? (
                  <p className="px-2 py-1.5 text-xs text-muted-foreground">
                    {extensionLoading ||
                    agentTeamAgentsLoading ||
                    agentTeamPlaybooksLoading
                      ? t("Loading skills and commands…")
                      : t("No matching skills or commands.")}
                  </p>
                ) : null}
                {extensionMode === "slash" ? (
                  visibleSkills.length > 0 || visibleCommands.length > 0 ? (
                    <fieldset
                      aria-label={t("Skills & Commands")}
                      data-mention-group="skills-commands"
                      className="m-0 min-w-0 border-0 p-0"
                    >
                      <div className="px-2 py-1 text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                        {t("Skills & Commands")}
                      </div>
                      {visibleSkills.map((entry, index) =>
                        renderExtensionMenuOption(entry, skillsOffset + index),
                      )}
                      {visibleCommands.map((entry, index) =>
                        renderExtensionMenuOption(
                          entry,
                          commandsOffset + index,
                        ),
                      )}
                    </fieldset>
                  ) : null
                ) : (
                  <>
                    {visibleTeamAgents.length > 0 ? (
                      <fieldset
                        aria-label={t("Team Agents")}
                        data-mention-group="team-agents"
                        className="m-0 min-w-0 border-0 p-0"
                      >
                        <div className="flex items-center justify-between px-2 py-1 text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                          <span>{t("Team Agents")}</span>
                          <span className="font-normal normal-case">
                            {t("Line-start direct · inline orchestrates")}
                          </span>
                        </div>
                        {visibleTeamAgents.map((pill, index) =>
                          renderExtensionMenuOption(
                            pill,
                            teamAgentsOffset + index,
                          ),
                        )}
                      </fieldset>
                    ) : null}
                    {visibleWorkers.length > 0 ? (
                      <fieldset
                        aria-label={t("Agent Workers")}
                        data-mention-group="agent-workers"
                        className="m-0 min-w-0 border-0 p-0"
                      >
                        <div className="flex items-center justify-between px-2 py-1 text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                          <span>{t("Agent Workers")}</span>
                          <span className="font-normal normal-case">
                            {t("Line-start follow-up · inline upstream")}
                          </span>
                        </div>
                        {visibleWorkers.map((pill, index) =>
                          renderExtensionMenuOption(
                            pill,
                            workersOffset + index,
                          ),
                        )}
                      </fieldset>
                    ) : null}
                    {visibleArtifacts.length > 0 || visibleFiles.length > 0 ? (
                      <fieldset
                        aria-label={t("Artifacts & Files")}
                        data-mention-group="artifacts-files"
                        className="m-0 min-w-0 border-0 p-0"
                      >
                        <div className="px-2 py-1 text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                          {t("Artifacts & Files")}
                        </div>
                        {visibleArtifacts.map((pill, index) =>
                          renderExtensionMenuOption(
                            pill,
                            artifactsOffset + index,
                          ),
                        )}
                        {visibleFiles.map((entry, index) =>
                          renderExtensionMenuOption(entry, filesOffset + index),
                        )}
                      </fieldset>
                    ) : null}
                    {visiblePluginMentions.length > 0 ? (
                      <fieldset
                        aria-label={t("Plugin Mentions")}
                        data-mention-group="plugin-mentions"
                        className="m-0 min-w-0 border-0 p-0"
                      >
                        <div className="px-2 py-1 text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                          {t("Plugin Mentions")}
                        </div>
                        {visiblePluginMentions.map((pill, index) =>
                          renderExtensionMenuOption(
                            pill,
                            mentionsOffset + index,
                          ),
                        )}
                      </fieldset>
                    ) : null}
                    {visibleFiles.length === 0 &&
                    fileSearchFailed &&
                    extensionQuery.trim().length > 0 ? (
                      <p
                        role="status"
                        className="px-2 py-1.5 text-xs text-muted-foreground"
                      >
                        {t("Could not search files.")}
                      </p>
                    ) : null}
                  </>
                )}
              </div>
            </div>
          ) : null}

          <div className="flex items-start gap-1.5">
            <ComposerInput
              value={text}
              tokens={[
                ...selectedExtensions,
                ...catalogExtensionPills,
                ...selectedMentions.map((mention): ComposerPill => {
                  const provider =
                    mention.provider ??
                    (mention.kind === "agent"
                      ? teamAgentPills.find(
                          (pill) => pill.token === mention.token,
                        )?.provider
                      : mention.kind === "worker"
                        ? workerPills.find(
                            (pill) => pill.token === mention.token,
                          )?.provider
                        : undefined);
                  return {
                    kind:
                      mention.kind === "agent" ? "team_agent" : mention.kind,
                    name: mention.name,
                    label: mention.label,
                    token: mention.token,
                    ...(provider ? { provider } : {}),
                  };
                }),
              ]}
              revision={sync.revision}
              caret={sync.caret}
              placeholder={t(
                "Ask anything, @ to mention, / for skills and commands",
              )}
              disabled={readOnly}
              focusOnMount={focusOnMount}
              onChange={(next, nextCaret, kind) =>
                handleDraftChange(next, nextCaret, kind)
              }
              onCaretChange={(nextCaret) => {
                draftRef.current = { ...draftRef.current, caret: nextCaret };
                setCaret(nextCaret);
              }}
              onCompositionStart={handleCompositionStart}
              onCompositionEnd={handleCompositionEnd}
              onPasteFiles={canAttach ? uploadFiles : undefined}
              onDragOver={(event) => {
                if (!readOnly && hasThreadDrag(event.dataTransfer)) {
                  event.preventDefault();
                  event.dataTransfer.dropEffect = "move";
                }
              }}
              onDrop={(event) => {
                if (readOnly) {
                  return;
                }
                const ids = readThreadDragIds(event.dataTransfer);
                if (ids.length === 0) {
                  return;
                }
                event.preventDefault();
                const references = ids.map(threadReference).join(" ");
                const next =
                  text.trim().length === 0
                    ? references
                    : `${text.trimEnd()} ${references}`;
                rewrite(next, next.length);
              }}
              onKeyDown={(event) => {
                if (isComposingKey(event.nativeEvent)) {
                  return;
                }
                if (!readOnly) {
                  const undoes = eventMatchesShortcut(
                    event.nativeEvent,
                    resolvedUndoShortcut,
                  );
                  // Keep the browser's own edit history out of the field: an
                  // unbound default chord is inert, not a character-level undo.
                  const nativeHistoryChord =
                    eventMatchesShortcut(
                      event.nativeEvent,
                      DEFAULT_COMPOSER_UNDO_SHORTCUT,
                    ) || eventMatchesShortcut(event.nativeEvent, "Mod+Shift+Z");
                  if (undoes || nativeHistoryChord) {
                    event.preventDefault();
                    event.stopPropagation();
                    if (undoes) {
                      performUndo();
                    }
                    return;
                  }
                }
                if (extensionOpen && extensionMenuAvailable) {
                  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                    event.preventDefault();
                    const count = visibleOptions.length;
                    if (count > 0) {
                      const delta = event.key === "ArrowDown" ? 1 : -1;
                      setExtensionActive(
                        (activeExtensionIndex + delta + count) % count,
                      );
                    }
                    return;
                  }
                  if (event.key === "Enter" || event.key === "Tab") {
                    const option = visibleOptions[activeExtensionIndex];
                    if (option) {
                      event.preventDefault();
                      chooseOption(option);
                      return;
                    }
                  }
                  if (event.key === "Escape") {
                    event.preventDefault();
                    setExtensionOpen(false);
                    return;
                  }
                }
                if (
                  event.key === "ArrowUp" &&
                  !event.shiftKey &&
                  !event.altKey &&
                  !event.ctrlKey &&
                  !event.metaKey
                ) {
                  if (readOnly) {
                    return;
                  }
                  const browsing = historyBrowsingRef.current;
                  if (browsing && text === browsing.text) {
                    event.preventDefault();
                    if (
                      !recallHistoryEntry(browsing.offsetFromNewest + 1) &&
                      hasOlderTurns
                    ) {
                      onLoadOlderTurns?.();
                    }
                    return;
                  }
                  historyBrowsingRef.current = null;
                  if (text.length > 0) {
                    return;
                  }
                  if (recalledHistory.length === 0) {
                    if (hasOlderTurns) {
                      event.preventDefault();
                      onLoadOlderTurns?.();
                    }
                    return;
                  }
                  event.preventDefault();
                  recallHistoryEntry(0);
                  return;
                }
                if (
                  event.key === "ArrowDown" &&
                  !event.shiftKey &&
                  !event.altKey &&
                  !event.ctrlKey &&
                  !event.metaKey
                ) {
                  if (readOnly) {
                    return;
                  }
                  const browsing = historyBrowsingRef.current;
                  if (!browsing) {
                    return;
                  }
                  if (text !== browsing.text) {
                    historyBrowsingRef.current = null;
                    return;
                  }
                  event.preventDefault();
                  if (browsing.offsetFromNewest > 0) {
                    recallHistoryEntry(browsing.offsetFromNewest - 1);
                  }
                  return;
                }
                if (event.key !== "Enter") {
                  return;
                }
                if (!event.shiftKey) {
                  event.preventDefault();
                  send();
                  return;
                }
                // A selected range keeps the browser's replace-with-newline
                // gesture; only a collapsed caret takes over the list rule.
                const selection =
                  event.currentTarget.ownerDocument.getSelection();
                if (selection && !selection.isCollapsed) {
                  return;
                }
                const continuation = continueListPrefix(text, caret);
                if (continuation) {
                  event.preventDefault();
                  rewrite(continuation.text, continuation.caret);
                }
              }}
            />
          </div>
        </div>

        <div className="relative flex flex-wrap items-center gap-1.5">
          <div className="flex items-center gap-0.5">
            {canAttach ? (
              <>
                <label
                  htmlFor="composer-attach"
                  className={cn(
                    CONTEXT_BUTTON,
                    "size-7 justify-center px-0",
                    readOnly
                      ? "cursor-not-allowed opacity-45"
                      : "cursor-pointer",
                  )}
                  onClick={(event) => {
                    if (readOnly) {
                      event.preventDefault();
                    }
                  }}
                  onKeyDown={(event) => {
                    if (
                      readOnly &&
                      (event.key === "Enter" || event.key === " ")
                    ) {
                      event.preventDefault();
                    }
                  }}
                >
                  <Paperclip aria-hidden="true" className="size-3.5" />
                  <span className="sr-only">{t("Attach")}</span>
                </label>
                <input
                  id="composer-attach"
                  type="file"
                  multiple
                  aria-label={t("Attach file to message")}
                  className="sr-only"
                  disabled={readOnly}
                  onChange={(event) => {
                    uploadFiles(Array.from(event.target.files ?? []));
                    event.target.value = "";
                  }}
                />
              </>
            ) : null}
            <div className="relative" ref={permissionsMenuRef}>
              <button
                type="button"
                aria-label={t("Local Permissions")}
                title={t("Local Permissions")}
                aria-haspopup="dialog"
                aria-expanded={permissionsOpen}
                className={cn(CONTEXT_BUTTON, "cursor-pointer")}
                onClick={togglePermissions}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    togglePermissions();
                  }
                }}
              >
                <permissionOption.icon
                  aria-hidden="true"
                  className="size-3.5 shrink-0"
                />
                <span className="max-w-40 truncate">
                  {t(permissionOption.label)}
                </span>
                <ChevronDown aria-hidden="true" className="size-3" />
              </button>
              {permissionsOpen ? (
                <div
                  role="dialog"
                  aria-label={t("Permissions")}
                  className={PERMISSIONS_POPUP}
                >
                  <div className="mb-1 border-b border-border px-2 pt-1 pb-1.5 text-[11px] text-muted-foreground">
                    {t("Local Permissions")}
                  </div>
                  <div
                    ref={permissionsListRef}
                    className="flex flex-col gap-0.5"
                  >
                    {PERMISSION_MODE_OPTIONS.map((option) => {
                      const disabled = !supportedModes.includes(option.value);
                      const selected = effectivePermissionMode === option.value;
                      return (
                        <button
                          key={option.value}
                          type="button"
                          aria-label={t(option.label)}
                          aria-pressed={selected}
                          aria-disabled={disabled ? "true" : undefined}
                          tabIndex={0}
                          className={cn(
                            "flex w-full items-start gap-2 rounded-sm px-2 py-1.5 text-left transition-colors",
                            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                            selected && "bg-surface-muted",
                            disabled
                              ? "cursor-not-allowed opacity-45"
                              : "cursor-pointer hover:bg-surface-muted",
                          )}
                          onClick={() => {
                            if (!disabled) {
                              selectPermissions(option.value);
                            }
                          }}
                          onKeyDown={(event) => {
                            if (
                              event.key === "ArrowDown" ||
                              event.key === "ArrowUp"
                            ) {
                              event.preventDefault();
                              const rows = Array.from(
                                permissionsListRef.current?.querySelectorAll<HTMLButtonElement>(
                                  "button:not([aria-disabled='true'])",
                                ) ?? [],
                              );
                              if (rows.length === 0) {
                                return;
                              }
                              const step = event.key === "ArrowDown" ? 1 : -1;
                              const index = rows.indexOf(event.currentTarget);
                              // A disabled row is not in `rows`, so start above
                              // the head for ArrowUp and before it for
                              // ArrowDown instead of landing on the wrong end.
                              const start =
                                index === -1 ? (step > 0 ? -1 : 0) : index;
                              const next =
                                rows[
                                  (start + step + rows.length) % rows.length
                                ];
                              next?.focus();
                              return;
                            }
                            if (event.key !== "Enter" && event.key !== " ") {
                              return;
                            }
                            event.preventDefault();
                            if (!disabled) {
                              selectPermissions(option.value);
                            }
                          }}
                        >
                          <option.icon
                            aria-hidden="true"
                            className="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
                          />
                          <span className="flex min-w-0 flex-1 flex-col">
                            <span className="text-xs font-medium text-foreground">
                              {t(option.label)}
                            </span>
                            <span className="text-[11px] leading-snug text-muted-foreground">
                              {permissionModeDisabledReason(
                                option.value,
                                supportedModes,
                                t,
                              ) ?? t(option.description)}
                            </span>
                          </span>
                          {selected ? (
                            <Check
                              aria-hidden="true"
                              className="mt-0.5 size-3.5 shrink-0 text-foreground"
                            />
                          ) : null}
                        </button>
                      );
                    })}
                  </div>
                  {permissionFallback && requestedOption ? (
                    <p className="mt-1.5 px-2 text-[11px] leading-snug text-muted-foreground">
                      {t(
                        "This agent does not support {requested}. Using {active} instead.",
                        {
                          requested: t(requestedOption.label),
                          active: t(permissionOption.label),
                        },
                      )}
                    </p>
                  ) : null}
                </div>
              ) : null}
            </div>
          </div>

          <div className="ml-auto flex items-center gap-1">
            {running && stopping && onHoldQueue ? (
              <Button
                type="button"
                size="sm"
                variant="ghost"
                className="h-6 px-1.5 text-xs font-normal text-muted-foreground hover:text-foreground"
                onClick={onHoldQueue}
              >
                {t("Stop & hold queue")}
              </Button>
            ) : null}
            <div className="relative" ref={modelMenuRef}>
              <button
                ref={modelTriggerRef}
                type="button"
                id="composer-model"
                aria-label={t("Models")}
                title={t("Models")}
                aria-haspopup="listbox"
                aria-expanded={modelOpen}
                className={cn(
                  CONTEXT_BUTTON,
                  "h-7 max-w-80 gap-1.5 px-1.5 font-medium",
                  isOrchestrator
                    ? "bg-accent/10 text-accent hover:bg-accent/15"
                    : "text-foreground",
                  modelOpen && !isOrchestrator && "bg-surface-muted",
                )}
                onClick={openModels}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    openModels();
                  }
                }}
              >
                {isOrchestrator ? (
                  <>
                    <AgentLogo
                      providerId={
                        orchestratorRole?.profile.provider || providerId
                      }
                      labeled
                      className="size-4 shrink-0"
                    />
                    <span className="truncate">Orchestrator</span>
                    <span className="shrink-0 font-normal text-muted-foreground">
                      ·{" "}
                      {shortAgentTeamModel(
                        orchestratorRole?.profile.model || modelId,
                      ) || "—"}{" "}
                      ▾
                    </span>
                  </>
                ) : (
                  <>
                    <AgentLogo
                      providerId={providerId}
                      labeled
                      className="size-4 shrink-0"
                    />
                    <span className="truncate">{selectedModelLabel}</span>
                    {showEffort ? (
                      <span
                        data-composer-effort
                        className="shrink-0 text-muted-foreground"
                      >
                        · {formatReasoningEffortLabel(reasoning, t)}
                      </span>
                    ) : null}
                    <ChevronDown aria-hidden="true" className="size-3" />
                  </>
                )}
              </button>
              {modelOpen ? (
                <div className={PICKER_PANEL}>
                  <div className="flex min-h-0">
                    <div
                      ref={agentsRef}
                      role="listbox"
                      aria-label={t("Agents")}
                      className={PICKER_RAIL}
                    >
                      {renderAgentOption({
                        id: "team",
                        label: t("Agent Team (Orchestrator)"),
                        team: true,
                      })}
                      <span
                        aria-hidden="true"
                        className="my-0.5 h-px w-6 shrink-0 bg-border"
                      />
                      {renderAgentOption({
                        id: "favorites",
                        label: t("Favorites"),
                        favorites: true,
                      })}
                      <span
                        aria-hidden="true"
                        className="my-0.5 h-px w-6 shrink-0 bg-border"
                      />
                      {agents.map((agent) =>
                        renderAgentOption({
                          id: agent.id,
                          label: agent.label,
                          health: agent.health,
                        }),
                      )}
                    </div>
                    {modelGroup === "team" ? (
                      renderTeamPane()
                    ) : (
                      <div className="flex min-w-0 flex-1 flex-col">
                        <div className="flex shrink-0 items-center gap-1.5 px-2.5 pt-2.5 pb-1.5">
                          <label className="flex h-[34px] min-w-0 flex-1 items-center gap-1.5 rounded-lg border border-border bg-surface-muted/40 px-2 text-muted-foreground focus-within:border-accent focus-within:ring-2 focus-within:ring-accent/20">
                            <Search
                              aria-hidden="true"
                              className="size-3.5 shrink-0"
                            />
                            <input
                              ref={modelSearchRef}
                              type="search"
                              value={modelQuery}
                              aria-label={t("Search models…")}
                              placeholder={t("Search models…")}
                              autoComplete="off"
                              spellCheck={false}
                              onChange={(event) =>
                                setModelQuery(event.target.value)
                              }
                              onKeyDown={(event) => {
                                if (event.key === "Enter") {
                                  event.preventDefault();
                                  const first = visibleRows[0];
                                  if (first) {
                                    pickModel(first.agent, first.model);
                                  }
                                }
                              }}
                              className="min-w-0 flex-1 bg-transparent text-xs text-foreground outline-none placeholder:text-muted-foreground/70"
                            />
                          </label>
                          <button
                            type="button"
                            aria-label={t("Close")}
                            title={t("Close")}
                            onClick={closeModelPicker}
                            className="flex h-[34px] w-[30px] shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                          >
                            <kbd className="rounded border border-border px-1 py-0.5 font-mono text-[9px] leading-none">
                              Esc
                            </kbd>
                          </button>
                        </div>
                        <div className={PICKER_HEADING}>
                          {modelGroup === "favorites" ? (
                            <Star
                              aria-hidden="true"
                              className="size-3.5 shrink-0 text-amber-400"
                              fill="currentColor"
                            />
                          ) : (
                            <AgentLogo
                              providerId={modelGroup}
                              className="size-4 shrink-0 text-foreground"
                            />
                          )}
                          <span className="truncate text-[11.5px] font-semibold text-foreground">
                            {groupLabel}
                          </span>
                          <span className="shrink-0 text-[10px] text-muted-foreground">
                            {groupRows.length === 1
                              ? t("{count} model", { count: groupRows.length })
                              : t("{count} models", {
                                  count: groupRows.length,
                                })}
                            {normalizedQuery
                              ? ` · ${t("Matching {count}", { count: visibleRows.length })}`
                              : ""}
                          </span>
                          <span className="ml-auto min-w-0 truncate text-[10px] text-muted-foreground">
                            {t("Current: {model}", {
                              model: selectedModelLabel,
                            })}
                          </span>
                        </div>
                        <div className={PICKER_COLUMNS}>
                          <div
                            ref={modelsRef}
                            role="listbox"
                            aria-label={t("Models")}
                            className={PICKER_MODEL_LIST}
                          >
                            {visibleRows.length === 0 ? (
                              <p className="px-3 py-4 text-center text-[11px] leading-relaxed text-muted-foreground">
                                {normalizedQuery
                                  ? t("No models match “{query}”.", {
                                      query: modelQuery.trim(),
                                    })
                                  : modelGroup === "favorites"
                                    ? t(
                                        "No favorite models yet. Click the star next to any model to pin it here.",
                                      )
                                    : t("This agent has no models yet.")}
                              </p>
                            ) : (
                              visibleRows.map((row) =>
                                renderModelRow(
                                  row.agent,
                                  row.model,
                                  modelGroup === "favorites",
                                ),
                              )
                            )}
                          </div>
                          {compact ? null : (
                            <div className="flex min-h-0 w-[164px] shrink-0 flex-col border-l border-border bg-surface-muted/30">
                              <div className="flex shrink-0 items-baseline justify-between gap-1.5 px-2.5 pt-2.5 pb-1.5 text-[10.5px] font-semibold text-muted-foreground">
                                <span>{t("Thinking effort")}</span>
                                {effortModelRow ? (
                                  <span className="max-w-[88px] truncate text-[9.5px] font-normal text-muted-foreground/70">
                                    {effortModelRow.label}
                                  </span>
                                ) : null}
                              </div>
                              {effortAgent &&
                              effortModelRow &&
                              effortValues.length > 0 ? (
                                renderEffortList(effortAgent, effortModelRow)
                              ) : (
                                <p className="min-h-0 flex-1 overflow-y-auto px-2.5 py-3 text-center text-[10.5px] leading-relaxed text-muted-foreground">
                                  {t(
                                    "Click a model to choose its thinking effort.",
                                  )}
                                </p>
                              )}
                            </div>
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                  {quotaActive && modelGroup !== "team" ? (
                    <PickerQuotaFooter
                      quota={quota}
                      agent={
                        quotaFooterAgent
                          ? {
                              providerId: quotaFooterAgent.id,
                              label: quotaFooterAgent.label,
                            }
                          : null
                      }
                      onOpenUsage={
                        onOpenUsage
                          ? () => {
                              closeModelPicker();
                              onOpenUsage();
                            }
                          : undefined
                      }
                    />
                  ) : null}
                </div>
              ) : null}
            </div>
            <Button
              type={running ? "button" : "submit"}
              size="sm"
              aria-label={
                running ? (stopping ? t("Stopping") : t("Stop")) : submitLabel
              }
              disabled={readOnly || (running && (stopping || !onStop))}
              className={cn(
                "size-8 shrink-0 rounded-full px-0",
                running
                  ? "bg-danger text-white hover:bg-danger/90 active:bg-danger/80"
                  : "bg-foreground text-background hover:bg-foreground/90 active:bg-foreground/80",
              )}
              onClick={running ? () => onStop?.() : undefined}
            >
              {running ? (
                <Square
                  aria-hidden="true"
                  className="size-3.5"
                  fill="currentColor"
                />
              ) : (
                <ArrowUp aria-hidden="true" className="size-4" />
              )}
              <span className="sr-only">
                {running ? (stopping ? t("Stopping") : t("Stop")) : submitLabel}
              </span>
            </Button>
          </div>
        </div>
      </form>
    </div>
  );
}
