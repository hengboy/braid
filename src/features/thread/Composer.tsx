import {
  type ComposerDefaultPreferences,
  type FavoriteModelPreference,
  NO_PROJECT_ID,
} from "@braid/client-runtime";
import type {
  AgentExtensionEntry,
  AgentExtensionList,
  AttachmentInfo,
  DeliveryIntent,
  DispatchMode,
  HostAccessScopeDefaults,
  HostDescriptor,
  InteractionMode,
  PathAccessMode,
  PathGrantScope,
  PathGrantSource,
  PathPreflightResult,
  PermissionMode,
  Project,
  ProjectBranchesResponse,
  QuickPresetDir,
  SessionAccessScope,
  SessionCapability,
  SessionIsolationMode,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import {
  ArrowUp,
  Check,
  ChevronDown,
  ChevronRight,
  Folder,
  GitBranch,
  Monitor,
  Paperclip,
  Plus,
  Shield,
  ShieldAlert,
  Sparkles,
  Square,
  SquareSlash,
  Star,
  User,
} from "lucide-react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  AccessScopeSection,
  type SetAccessScopeDefaultInput,
  type SetAccessScopeDefaultResult,
} from "./AccessScopeSection";
import {
  composeExtensionMessage,
  extensionToken,
  filterAgentExtensions,
  insertExtensionToken,
  matchExtensionTrigger,
  removeExtensionTokens,
} from "./agentExtensions";
import {
  type DetectedPath,
  detectAbsolutePaths,
  localPathVerdict,
  shortenHome,
  verdictFromPreflight,
} from "./authorized-paths";
import { AuthorizedPathsModal } from "./authorized-paths-modal";
import {
  ComposerInput,
  type ComposerInputCaret,
  isComposingKey,
} from "./ComposerInput";
import {
  ComposerFrostLayer,
  ComposerSeasonalEffect,
} from "./ComposerSeasonalEffect";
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
import { scopeSessionCapabilities } from "./sessionCapabilities";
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
  /**
   * Read-only grants the composer confirmed for this submission. Omitted when
   * the message names no grantable path.
   */
  confirmedPathGrants?: {
    path: string;
    access_mode: PathAccessMode;
    scope: PathGrantScope;
  }[];
  /** Draft-only RO/RW grants to attach to the created thread before its first message. */
  draftPathGrants?: {
    path: string;
    access_mode: PathAccessMode;
    source: PathGrantSource;
  }[];
  /** Draft-only SSH agent capability to enable on the created thread. */
  draftSshAgentAccess?: boolean;
  /** Draft-only host capabilities to enable on the created thread. */
  draftCapabilities?: SessionCapability[];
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
  /**
   * Lists the skills and commands the selected agent loads for this thread's
   * project. Absent, or a capability bit of false, keeps the `@` menu hidden.
   */
  onLoadAgentExtensions?: (providerId: string) => Promise<AgentExtensionList>;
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
  /** Focuses the message field once on mount for an unstarted conversation. */
  focusOnMount?: boolean;
  /** Whether the seasonal snowfall, snow cap and frost decorate this composer. */
  seasonalEffects?: boolean;
  /** Persists the seasonal effect's dismissal from the corner control. */
  onDisableSeasonalEffects?: () => void;
  /** Effective sandbox grants and capabilities of this thread's session. */
  accessScope?: SessionAccessScope | null;
  /** One-click directories the authorized-paths panel offers. */
  quickPresets?: QuickPresetDir[];
  /** Asked when the authorized-paths panel opens, so a draft can backfill presets. */
  onQuickPresetsNeeded?: () => void;
  onAddPathGrant?: (
    path: string,
    accessMode: PathAccessMode,
    source: PathGrantSource,
  ) => void | Promise<unknown>;
  onUpdatePathGrantMode?: (
    grantId: string,
    accessMode: PathAccessMode,
  ) => void | Promise<unknown>;
  onRevokePathGrant?: (grantId: string) => void | Promise<unknown>;
  onSetCapability?: (
    capability: SessionCapability,
    enabled: boolean,
  ) => void | Promise<unknown>;
  onSetSshAgentAccess?: (enabled: boolean) => void | Promise<unknown>;
  onSetIsolationMode?: (mode: SessionIsolationMode) => void | Promise<unknown>;
  /** Persisted host defaults inherited by new sessions. */
  hostAccessDefaults?: HostAccessScopeDefaults | null;
  /** Saves this session's paths and capabilities as the host defaults. */
  onSetAccessScopeAsDefault?: (
    input: SetAccessScopeDefaultInput,
  ) => SetAccessScopeDefaultResult | Promise<SetAccessScopeDefaultResult>;
  /** Restores this session to the current host defaults. */
  onResetAccessScopeToDefaults?: () => void | Promise<unknown>;
  /** Host-authoritative check of one pasted or typed path against the selected provider. */
  onPreflightPath?: (
    path: string,
    provider?: string,
  ) => Promise<PathPreflightResult>;
  /** Opens the host's native picker for a custom pre-authorized path. */
  onPickExternalPath?: (kind: "file" | "directory") => Promise<string | null>;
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
  const query = "(max-width: 639px)";
  const [compact, setCompact] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia(query).matches
      : false,
  );
  useEffect(() => {
    if (
      typeof window === "undefined" ||
      typeof window.matchMedia !== "function"
    ) {
      return;
    }
    const list = window.matchMedia(query);
    setCompact(list.matches);
    const onChange = (event: MediaQueryListEvent) => setCompact(event.matches);
    list.addEventListener("change", onChange);
    return () => list.removeEventListener("change", onChange);
  }, []);
  return compact;
}

// One fixed panel height keeps the cascade steady while a click loads the
// effort column; each column scrolls inside that height.
const CASCADE_PANEL =
  "absolute bottom-full left-0 z-30 mb-1.5 flex h-72 max-w-[calc(100vw-2rem)] overflow-hidden rounded-md border border-border-strong bg-surface-raised shadow-2xl";

const CASCADE_HEADING =
  "shrink-0 px-2 pt-1 pb-1.5 mb-1 border-b border-border text-[10px] font-semibold tracking-wider text-muted-foreground uppercase";

const CASCADE_COLUMN = "flex min-h-0 min-w-0 flex-col";

// The trailing padding keeps a row's star, count or chevron clear of the
// column's overlay scrollbar, which otherwise paints over the last pixels.
const CASCADE_SCROLL = "min-h-0 flex-1 overflow-y-auto py-1 pr-2.5";

const CASCADE_OPTION =
  "flex w-full cursor-pointer items-center gap-1.5 rounded-sm px-2 py-1 text-left text-xs text-foreground hover:bg-surface-muted focus-visible:bg-surface-muted focus-visible:outline-none";

const CONTEXT_BUTTON =
  "inline-flex h-6 items-center gap-1 rounded-md px-1.5 text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";

const CONTEXT_POPUP =
  "absolute bottom-full left-0 z-30 mb-1 min-w-48 rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl";

// The permission trigger sits at the composer's right edge, so its panel is
// anchored to that edge instead of to `left-0`, which would over-constrain it
// and let the listed rows overflow the window.
const PERMISSIONS_POPUP =
  "absolute bottom-full right-0 z-30 mb-1 w-[22.5rem] max-w-[calc(100vw-2rem)] rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl";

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
  onLoadAgentExtensions,
  hideContextBar = false,
  defaults,
  onDefaultsChange,
  adoptDefaultsOnChange = false,
  restorePosture = true,
  initialInput,
  onInputChange,
  focusOnMount = false,
  seasonalEffects = true,
  onDisableSeasonalEffects,
  accessScope = null,
  quickPresets = [],
  onQuickPresetsNeeded,
  onAddPathGrant,
  onUpdatePathGrantMode,
  onRevokePathGrant,
  onSetCapability,
  onSetSshAgentAccess,
  onSetIsolationMode,
  hostAccessDefaults = null,
  onSetAccessScopeAsDefault,
  onResetAccessScopeToDefaults,
  onPreflightPath,
  onPickExternalPath,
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
  const [extensionOpen, setExtensionOpen] = useState(false);
  const [extensionQuery, setExtensionQuery] = useState("");
  const [extensionEntries, setExtensionEntries] = useState<
    AgentExtensionEntry[] | null
  >(null);
  const [extensionActive, setExtensionActive] = useState(0);
  const [extensionLoading, setExtensionLoading] = useState(false);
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
  const [modelOpen, setModelOpen] = useState(false);
  const [permissionsOpen, setPermissionsOpen] = useState(false);
  const [menu, setMenu] = useState<ContextMenu>(null);
  // Draft-only worktree posture: the selected local branch is the fork point,
  // never a switch of the project's main checkout.
  const [worktreeOn, setWorktreeOn] = useState(false);
  const [selectedBase, setSelectedBase] = useState("");
  const [branchQuery, setBranchQuery] = useState("");
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [modelGroup, setModelGroup] = useState(thread.provider);
  // The model whose effort list the third column shows. Only a click (or a
  // keyboard selection) sets it; pointer hover never changes it.
  const [effortModel, setEffortModel] = useState<{
    providerId: string;
    modelId: string;
  } | null>(null);
  const [focusRequest, setFocusRequest] = useState<{
    column: "agent" | "model" | "effort";
    nonce: number;
  } | null>(null);
  // Authorized-paths state: the panel's visibility, the lexical detections of
  // the current draft, the host's authoritative overrides and the tokens the
  // operator chose to send as text only.
  const [scopeOpen, setScopeOpen] = useState(false);
  const [grantsOpen, setGrantsOpen] = useState(false);
  const openGrants = () => {
    onQuickPresetsNeeded?.();
    setGrantsOpen(true);
  };
  const [detected, setDetected] = useState<DetectedPath[]>([]);
  const [hostVerdicts, setHostVerdicts] = useState<{
    provider: string;
    verdicts: Record<string, Omit<DetectedPath, "raw">>;
  } | null>(null);
  const [dismissedPaths, setDismissedPaths] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const [confirmedPaths, setConfirmedPaths] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const compact = useCompactViewport();
  // Desktop management path; derived here because the dismissal effects below
  // need it before the render-time host rows are computed.
  const hostManaged = Boolean(onToggleHosts);

  // Each popup tracks its own trigger and panel so a pointer press anywhere
  // outside that region dismisses it without disturbing option clicks.
  const hostMenuRef = useRef<HTMLDivElement | null>(null);
  const projectMenuRef = useRef<HTMLDivElement | null>(null);
  const branchMenuRef = useRef<HTMLDivElement | null>(null);
  const modelMenuRef = useRef<HTMLDivElement | null>(null);
  const permissionsMenuRef = useRef<HTMLDivElement | null>(null);
  const agentsRef = useRef<HTMLDivElement | null>(null);
  const modelsRef = useRef<HTMLDivElement | null>(null);
  const effortsRef = useRef<HTMLDivElement | null>(null);
  const extensionMenuRef = useRef<HTMLDivElement | null>(null);
  const scopeMenuRef = useRef<HTMLDivElement | null>(null);
  const extensionListRef = useRef<HTMLDivElement | null>(null);
  const permissionsListRef = useRef<HTMLDivElement | null>(null);
  // The provider whose extension list is already requested or loaded.
  const extensionRequestRef = useRef<string | null>(null);
  const providerIdRef = useRef(providerId);
  providerIdRef.current = providerId;
  // Whether the operator changed the posture in this composer, so a later resolved
  // default never overrides a choice made here.
  const postureTouched = useRef(false);
  // The provider of the previous render, so a restored draft is not cleared by
  // the mount-time run of the provider-change effect below.
  const extensionProviderRef = useRef(providerId);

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
      if (!modelMenuRef.current?.contains(target)) {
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

  // The Access Scope popover is click-toggled: an outside mouse press closes
  // it, and Escape dismisses it through the shared escape stack.
  useEffect(() => {
    if (!scopeOpen) {
      return;
    }
    const dismissOutside = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (target && scopeMenuRef.current?.contains(target)) {
        return;
      }
      setScopeOpen(false);
    };
    document.addEventListener("mousedown", dismissOutside);
    return () => document.removeEventListener("mousedown", dismissOutside);
  }, [scopeOpen]);
  useEscapeDismiss(scopeOpen, () => setScopeOpen(false));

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
  // The `@` menu needs both a host that lists extensions and the provider
  // capability bit, so an older peer never issues the request.
  const extensionsSupported =
    Boolean(onLoadAgentExtensions) &&
    capabilities?.supports_agent_extensions === true;

  const modalPreflightPath = useCallback(
    (path: string): Promise<PathPreflightResult> =>
      onPreflightPath
        ? onPreflightPath.length === 1
          ? onPreflightPath(path)
          : onPreflightPath(path, providerId)
        : Promise.reject(new Error("path preflight unavailable")),
    [onPreflightPath, providerId],
  );

  // Lexical path detection follows the draft text and the session grants, so a
  // newly granted directory immediately renders as "already in scope".
  useEffect(() => {
    const scopeGrants = accessScope?.grants ?? [];
    const workspaceRoot = accessScope?.workspace_root ?? null;
    const knownPaths = [
      ...scopeGrants.map((grant) => grant.canonical_path),
      ...(workspaceRoot !== null ? [workspaceRoot] : []),
    ];
    let scanText = text;
    if (extensionOpen && extensionsSupported) {
      const trigger = matchExtensionTrigger(text, caret);
      if (trigger) {
        // Mask the whole whitespace-delimited token: a caret inside `@/tmp/foo`
        // matches only `@/tmp`, and leaving `/foo` behind would preflight a
        // bogus root path. Later whitespace-separated paths stay untouched.
        let end = trigger.start + 1 + trigger.query.length;
        while (end < text.length && !/\s/u.test(text[end] ?? "")) {
          end += 1;
        }
        scanText =
          text.slice(0, trigger.start) +
          " ".repeat(end - trigger.start) +
          text.slice(end);
      }
    }
    setDetected(
      detectAbsolutePaths(scanText, knownPaths).map((raw) => ({
        raw,
        ...localPathVerdict(raw, scopeGrants, workspaceRoot),
      })),
    );
  }, [text, accessScope, caret, extensionOpen, extensionsSupported]);

  const removeConfirmedPath = (raw: string) => {
    setConfirmedPaths((current) => {
      if (!current.has(raw)) {
        return current;
      }
      const next = new Set(current);
      next.delete(raw);
      return next;
    });
  };

  // The host preflight is authoritative; while the debounced answer is in
  // flight the path stays pending and cannot be confirmed or submitted.
  useEffect(() => {
    if (!onPreflightPath) {
      setHostVerdicts(null);
      return;
    }
    if (detected.length === 0) {
      setHostVerdicts(null);
      return;
    }
    let cancelled = false;
    // Callbacks declared with only the path parameter keep their original call
    // shape; callbacks that accept the provider parameter receive the currently
    // selected provider so a switched posture re-runs with the new profile.
    const preflight = (raw: string) =>
      onPreflightPath.length === 1
        ? onPreflightPath(raw)
        : onPreflightPath(raw, providerId);
    // A verdict is stored with the provider that produced it, and a provider
    // change starts a fresh map so the previous provider's answers can never
    // surface for this one, even before the new answer arrives.
    const writeVerdicts = (
      update: (
        current: Record<string, Omit<DetectedPath, "raw">>,
      ) => Record<string, Omit<DetectedPath, "raw">>,
    ) => {
      setHostVerdicts((state) => ({
        provider: providerId,
        verdicts: update(state?.provider === providerId ? state.verdicts : {}),
      }));
    };
    const timer = window.setTimeout(() => {
      for (const item of detected) {
        const raw = item.raw;
        void preflight(raw)
          .then((result) => {
            if (cancelled) {
              return;
            }
            const verdict = verdictFromPreflight(result, raw);
            if (verdict.verdict !== "grantable") {
              setConfirmedPaths((current) => {
                if (!current.has(raw)) {
                  return current;
                }
                const next = new Set(current);
                next.delete(raw);
                return next;
              });
            }
            writeVerdicts((current) =>
              current[raw]?.verdict === verdict.verdict &&
              current[raw]?.canonical === verdict.canonical &&
              current[raw]?.reason === verdict.reason
                ? current
                : { ...current, [raw]: verdict },
            );
          })
          .catch(() => {
            if (cancelled) {
              return;
            }
            setConfirmedPaths((current) => {
              if (!current.has(raw)) {
                return current;
              }
              const next = new Set(current);
              next.delete(raw);
              return next;
            });
            if (item.verdict === "already") {
              writeVerdicts((current) => {
                if (!(raw in current)) {
                  return current;
                }
                const next = { ...current };
                delete next[raw];
                return next;
              });
              return;
            }
            writeVerdicts((current) => ({
              ...current,
              [raw]: {
                canonical: item.canonical,
                verdict: "blocked",
                reason: "Host preflight failed",
              },
            }));
          });
      }
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [detected, onPreflightPath, providerId]);

  // A confirmation or dismissal belongs to one raw token; when the detected
  // tokens change, keep only the ones still present in the draft.
  useEffect(() => {
    const raws = new Set(detected.map((item) => item.raw));
    setConfirmedPaths((current) => {
      let changed = false;
      const next = new Set<string>();
      for (const raw of current) {
        if (raws.has(raw)) {
          next.add(raw);
        } else {
          changed = true;
        }
      }
      return changed ? next : current;
    });
    setDismissedPaths((current) => {
      let changed = false;
      const next = new Set<string>();
      for (const raw of current) {
        if (raws.has(raw)) {
          next.add(raw);
        } else {
          changed = true;
        }
      }
      return changed ? next : current;
    });
  }, [detected]);

  const sessionGrants = accessScope?.grants ?? [];
  const sessionWorkspaceRoot = accessScope?.workspace_root ?? null;
  // Host verdicts belong to the provider that classified them; a switch ignores
  // the previous provider's answers immediately until its own answer arrives.
  const activeHostVerdicts =
    hostVerdicts?.provider === providerId ? hostVerdicts.verdicts : {};
  const effectiveAccessScope: SessionAccessScope = accessScope ?? {
    thread_id: thread.thread_id,
    workspace_root: null,
    isolation_mode: "strict",
    ssh_agent_access: false,
    capabilities: [],
    policy_epoch: 0,
    grants: [],
  };
  const effectiveDetected = detected.map((item) => {
    const host = activeHostVerdicts[item.raw];
    if (!host) {
      return item;
    }
    if (host.verdict === "grantable" && item.verdict === "already") {
      const canonical = host.canonical || item.canonical;
      if (
        localPathVerdict(canonical, sessionGrants, sessionWorkspaceRoot)
          .verdict === "already"
      ) {
        return { ...item, canonical, verdict: "already", reason: item.reason };
      }
    }
    if (
      host.verdict === "blocked" &&
      host.reason === "path does not exist" &&
      item.verdict === "already"
    ) {
      const canonical = host.canonical || item.canonical;
      if (
        localPathVerdict(canonical, sessionGrants, sessionWorkspaceRoot)
          .verdict === "already"
      ) {
        return { ...item, canonical, verdict: "already", reason: item.reason };
      }
    }
    return { ...item, ...host };
  });
  const visibleDetected = effectiveDetected.filter(
    (item) => !dismissedPaths.has(item.raw),
  );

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
  const groupRows: { agent: AgentGroup; model: AgentModel }[] =
    modelGroup === "favorites"
      ? favoriteRows
      : (activeAgent?.models ?? []).map((model) => ({
          agent: activeAgent as AgentGroup,
          model,
        }));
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
  const activeExtensionIndex = Math.min(
    extensionActive,
    Math.max(visibleExtensions.length - 1, 0),
  );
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
      setText((current) => removeExtensionTokens(current, selectedExtensions));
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
    setExtensionQuery("");
    setExtensionLoading(false);
    extensionRequestRef.current = null;
  }, [providerId, selectedExtensions]);

  // The workspace remounts this composer when it switches conversations, so
  // unsent local input hands itself back to the owner after every edit.
  useEffect(() => {
    onInputChange?.({
      text,
      attachments,
      selectedExtensions,
      providerId,
      modelId,
      reasoningEffort: reasoning,
      permissionMode,
    });
  }, [
    attachments,
    modelId,
    onInputChange,
    permissionMode,
    providerId,
    reasoning,
    selectedExtensions,
    text,
  ]);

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

  // An `@` token at the caret opens the menu and asks the host once per
  // provider; later opens reuse the loaded list.
  useEffect(() => {
    if (!extensionsSupported || readOnly) {
      setExtensionOpen(false);
      return;
    }
    const trigger = matchExtensionTrigger(text, caret);
    if (!trigger) {
      setExtensionOpen(false);
      return;
    }
    setExtensionOpen(true);
    setExtensionQuery(trigger.query);
    setExtensionActive(0);
    if (extensionRequestRef.current === providerId || !onLoadAgentExtensions) {
      return;
    }
    extensionRequestRef.current = providerId;
    const requested = providerId;
    setExtensionLoading(true);
    void onLoadAgentExtensions(requested)
      .then((list) => {
        if (providerIdRef.current !== requested) {
          return;
        }
        setExtensionEntries(list.extensions);
        if (!list.supported) {
          setExtensionOpen(false);
        }
      })
      .catch(() => {
        if (providerIdRef.current !== requested) {
          return;
        }
        extensionRequestRef.current = null;
        setExtensionEntries([]);
        setExtensionOpen(false);
      })
      .finally(() => {
        if (providerIdRef.current === requested) {
          setExtensionLoading(false);
        }
      });
  }, [
    caret,
    extensionsSupported,
    onLoadAgentExtensions,
    providerId,
    readOnly,
    text,
  ]);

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
  // so the worktree entry is what a plain New Thread lands on and the menu names
  // it instead of leaving the effective default implicit.
  const autoWorktreeDefault =
    !worktreeDisabled &&
    projectRows.find((row) => row.project_id === selectedProjectId)
      ?.auto_worktree === true;
  // A threadless draft with a visible project replaces the branch menu with a
  // selector: the chosen branch only seeds a worktree, and sending the first
  // message is the create entry. A bound thread keeps the existing menu.
  const draftBranchPicker =
    !workspace && Boolean(onStartThread) && !hiddenSpace;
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
  };

  const selectModelGroup = (group: string) => {
    setModelGroup(group);
    setEffortModel(null);
  };

  const applyModel = (
    nextProviderId: string,
    model: AgentModel,
    effort?: string,
    keepOpen = false,
  ) => {
    const nextReasoning =
      effort !== undefined ? effort : (model.defaultEffort ?? "");
    postureTouched.current = true;
    setProviderId(nextProviderId);
    setModelId(model.id);
    setReasoning(nextReasoning);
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
    applyModel(
      agent.id,
      model,
      model.defaultEffort ?? "",
      model.efforts.length > 0,
    );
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
      selectModelGroup(providerId);
      // The active model's efforts are already visible when the cascade opens.
      setEffortModel({ providerId, modelId });
      // Opening requests one refresh; a failed request leaves the current
      // catalog in place, and closing never asks again.
      onRefreshProviders?.();
    } else {
      setEffortModel(null);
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

  /**
   * Rewrites the draft from plain text and lets the rich field rebuild its DOM,
   * placing the caret when an offset is given.
   */
  const rewrite = (next: string, caretOffset: number | null) => {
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

  /** Replaces the typed `@query` with the visible token at that position. */
  const chooseExtension = (entry: AgentExtensionEntry) => {
    const trigger = matchExtensionTrigger(text, caret);
    if (trigger) {
      const next = insertExtensionToken(text, trigger, entry);
      rewrite(next.text, next.caret);
    } else {
      setSync((current) => ({
        revision: current.revision + 1,
        caret: { offset: text.length, nonce: current.revision + 1 },
      }));
    }
    setSelectedExtensions((current) =>
      current.some(
        (candidate) =>
          candidate.kind === entry.kind && candidate.name === entry.name,
      )
        ? current
        : [...current, entry],
    );
    setExtensionOpen(false);
    setExtensionQuery("");
  };

  const send = () => {
    const message = composeExtensionMessage(text, selectedExtensions);
    if (!message || readOnly) {
      return;
    }
    // Every confirmed, host-approved grantable path becomes a read-only session
    // grant; a pending, dismissed, blocked or unconfirmed token never reaches
    // the host, so typing a path alone can never grant access.
    const confirmedPathGrants = effectiveDetected
      .filter((item) => {
        const host = activeHostVerdicts[item.raw];
        return (
          confirmedPaths.has(item.raw) &&
          host !== undefined &&
          host.verdict === "grantable" &&
          item.verdict === "grantable"
        );
      })
      .map((item) => ({
        path: item.canonical,
        access_mode: "read_only" as const,
        scope: "session" as const,
      }));
    // A running turn always queues this follow-up behind the active one; the
    // send control itself becomes the stop control while it runs.
    const dispatchMode: DispatchMode = running
      ? "queue_after_active"
      : "start_immediately";
    const deliveryIntent: DeliveryIntent = running ? "explicit" : "auto";
    const clearDraft = () => {
      rewrite("", 0);
      setAttachments([]);
      setSelectedExtensions([]);
      setDismissedPaths(new Set());
      setConfirmedPaths(new Set());
      // The accepted submission clears the owner's copy too, even when the
      // composer unmounted while the host acknowledged it.
      onInputChange?.({
        text: "",
        attachments: [],
        selectedExtensions: [],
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
    let outcome: void | boolean | Promise<void | boolean>;
    try {
      outcome = onSubmit({
        text: message,
        provider: providerId,
        model: modelId,
        reasoningEffort: submittedReasoning,
        interactionMode: "normal",
        permissionMode: effectivePermissionMode,
        dispatchMode,
        deliveryIntent,
        attachments: attachments.map((attachment) => attachment.attachment_id),
        // Only a draft selector pick carries a worktree posture; every other
        // composer keeps the plain draft shape the host already accepts.
        ...(draftBranchPicker && worktreeOn
          ? { worktree: true, worktreeBaseBranch: selectedBase || undefined }
          : {}),
        ...(confirmedPathGrants.length > 0 ? { confirmedPathGrants } : {}),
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
  }) => {
    const selected = options.id === modelGroup;
    return (
      <div
        key={options.id}
        role="option"
        aria-selected={selected}
        tabIndex={0}
        title={options.label}
        className={cn(CASCADE_OPTION, "py-1.5")}
        onClick={() => selectModelGroup(options.id)}
        onKeyDown={(event) => {
          if (event.key === "ArrowRight") {
            event.preventDefault();
            selectModelGroup(options.id);
            requestFocus("model");
          } else if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            selectModelGroup(options.id);
          }
        }}
      >
        {options.favorites ? (
          // The star keeps the brand mark's 20px leading slot so the icon
          // column stays centred and every agent row shares one label edge.
          <span className="flex size-5 shrink-0 items-center justify-center">
            <Star
              aria-hidden="true"
              className="size-4 text-amber-400"
              fill="currentColor"
            />
          </span>
        ) : (
          // The brand mark occupies the leading slot; the tint stays as a
          // secondary cue while the dedicated dot below carries the health
          // state on its own.
          <AgentLogo
            providerId={options.id}
            className={cn(
              "size-5 shrink-0",
              options.health === "ready"
                ? "text-foreground"
                : options.health === "unauthenticated" ||
                    options.health === "error"
                  ? "text-danger"
                  : "text-muted-foreground",
            )}
          />
        )}
        <span className="min-w-0 flex-1 truncate text-sm font-medium">
          {options.label}
        </span>
        {!options.favorites &&
        (options.health === "unauthenticated" || options.health === "error") ? (
          <span
            data-agent-health="error"
            aria-hidden="true"
            title={t("This agent needs attention")}
            className="size-1.5 shrink-0 rounded-full bg-danger"
          />
        ) : null}
        {options.favorites ? (
          <span className="shrink-0 text-[10px] text-muted-foreground">
            {favoriteRows.length}
          </span>
        ) : null}
      </div>
    );
  };

  const renderEffortList = (agent: AgentGroup, model: AgentModel) => {
    const modelSelected = isSelectedModel(agent, model);
    // Weakest first, with the provider's own default annotated on its level
    // instead of a separate Default entry; every row still selects the level
    // it names.
    const efforts = sortReasoningEfforts(
      model.efforts.filter((effort) => effort !== ""),
    );
    const defaultEffort = model.defaultEffort;
    return (
      <div
        ref={effortsRef}
        role="listbox"
        aria-label={t("Thinking effort")}
        className={CASCADE_SCROLL}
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
              className={CASCADE_OPTION}
              onClick={() => applyModel(agent.id, model, value)}
              onKeyDown={(event) => {
                if (event.key === "ArrowLeft") {
                  event.preventDefault();
                  setEffortModel({ providerId: agent.id, modelId: model.id });
                  requestFocus("model");
                } else if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  applyModel(agent.id, model, value);
                }
              }}
            >
              <span className="w-3 shrink-0">
                {active ? (
                  <Check aria-hidden="true" className="size-3 text-accent" />
                ) : null}
              </span>
              <span className="truncate">
                {formatReasoningEffortLabel(value, t)}
              </span>
              {isDefault ? (
                <span
                  aria-hidden="true"
                  className="ml-auto shrink-0 text-[10px] text-muted-foreground"
                >
                  {t("Default")}
                </span>
              ) : null}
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
      <fieldset
        key={`${agent.id}|${model.id}`}
        className="m-0 flex flex-col border-0 p-0"
      >
        <div className="flex items-center">
          <div
            role="option"
            aria-selected={selected}
            tabIndex={0}
            title={model.label}
            className={cn(CASCADE_OPTION, "min-w-0 flex-1")}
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
            <span className="w-3 shrink-0">
              {selected ? (
                <Check aria-hidden="true" className="size-3 text-accent" />
              ) : null}
            </span>
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="line-clamp-2 break-words">{model.label}</span>
              {secondary ? (
                <span className="line-clamp-2 break-words text-[10px] text-muted-foreground">
                  {secondary}
                </span>
              ) : null}
            </span>
            {model.efforts.length > 0 ? (
              <ChevronRight
                aria-hidden="true"
                className="size-3 shrink-0 text-muted-foreground"
              />
            ) : null}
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
            className="shrink-0 rounded-sm p-1 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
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
        </div>
        {inlineEfforts ? renderEffortList(agent, model) : null}
      </fieldset>
    );
  };

  return (
    <div className="composer-seasonal relative mx-auto flex w-full max-w-3xl flex-col gap-1">
      <ComposerSeasonalEffect
        enabled={seasonalEffects}
        onDisable={onDisableSeasonalEffects}
      />
      {visibleDetected.length > 0 ? (
        <div className="mb-1.5 flex flex-wrap items-center gap-1.5">
          {visibleDetected.map((item) => {
            const host = activeHostVerdicts[item.raw];
            if (item.verdict === "blocked") {
              return (
                <Badge
                  key={item.raw}
                  tone="danger"
                  className="gap-1.5 px-2.5 py-1"
                >
                  <span>{t("Blocked by host policy")}</span>
                  <code className="font-mono">
                    {shortenHome(item.canonical)}
                  </code>
                  {item.reason ? (
                    <span className="opacity-90">· {t(item.reason)}</span>
                  ) : null}
                </Badge>
              );
            }
            if (item.verdict === "already") {
              return (
                <Badge
                  key={item.raw}
                  tone="neutral"
                  className="gap-1.5 px-2.5 py-1"
                >
                  <span>{t("Already in scope")}</span>
                  <code className="font-mono">
                    {shortenHome(item.canonical)}
                  </code>
                </Badge>
              );
            }
            if (onPreflightPath && !host) {
              return (
                <Badge
                  key={item.raw}
                  tone="neutral"
                  className="gap-1.5 px-2.5 py-1"
                >
                  <code className="font-mono">
                    {shortenHome(item.canonical)}
                  </code>
                  <span>{t("Checking host policy…")}</span>
                </Badge>
              );
            }
            if (confirmedPaths.has(item.raw)) {
              return (
                <Badge
                  key={item.raw}
                  tone="success"
                  className="gap-1.5 px-2.5 py-1"
                >
                  <span>{t("Read-only access for this session")}</span>
                  <code className="font-mono font-medium">
                    {shortenHome(item.canonical)}
                  </code>
                  <button
                    type="button"
                    className="ml-1 cursor-pointer underline opacity-80 hover:opacity-100"
                    onClick={() => {
                      removeConfirmedPath(item.raw);
                      setDismissedPaths((current) =>
                        new Set(current).add(item.raw),
                      );
                    }}
                  >
                    {t("Dismiss")}
                  </button>
                </Badge>
              );
            }
            return (
              <Badge
                key={item.raw}
                tone="neutral"
                className="gap-1.5 px-2.5 py-1"
              >
                <span>{t("Unauthorized path")}</span>
                <code className="font-mono">{shortenHome(item.canonical)}</code>
                <button
                  type="button"
                  className="ml-1 cursor-pointer underline opacity-90 hover:opacity-100"
                  onClick={() =>
                    setConfirmedPaths((current) =>
                      new Set(current).add(item.raw),
                    )
                  }
                >
                  {t("Allow RO")}
                </button>
                <button
                  type="button"
                  className="ml-1 cursor-pointer underline opacity-80 hover:opacity-100"
                  onClick={() =>
                    setDismissedPaths((current) =>
                      new Set(current).add(item.raw),
                    )
                  }
                >
                  {t("Dismiss")}
                </button>
              </Badge>
            );
          })}
        </div>
      ) : null}
      <form
        className="relative flex w-full flex-col gap-2 rounded-xl border border-border bg-surface-raised/95 px-3 py-2.5 shadow-2xl"
        onSubmit={(event) => {
          event.preventDefault();
          send();
        }}
        onKeyDown={(event) => {
          if (event.key !== "Escape") {
            return;
          }
          const menuWasOpen =
            menu !== null ||
            modelOpen ||
            permissionsOpen ||
            extensionOpen ||
            scopeOpen;
          setMenu(null);
          setModelOpen(false);
          setEffortModel(null);
          setPermissionsOpen(false);
          setExtensionOpen(false);
          setScopeOpen(false);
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
        {readOnly ? (
          <p
            role="status"
            className="relative rounded-md border border-warning/60 bg-warning-surface px-2 py-1 text-xs text-warning"
          >
            {t("This workspace is read-only, so new messages are disabled.")}
          </p>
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
                            setWorktreeOn((current) => !current);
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
                              setWorktreeOn((current) => !current);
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
        {attachments.length > 0 ? (
          <div className="relative flex flex-wrap items-center gap-2">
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

        <div className="relative" ref={extensionMenuRef}>
          {extensionOpen && extensionsSupported ? (
            <div className="absolute bottom-full left-0 z-30 mb-1.5 max-h-72 w-full min-w-64 overflow-y-auto rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl">
              <div
                role="listbox"
                aria-label={t("Skills and commands")}
                ref={extensionListRef}
              >
                {visibleExtensions.length === 0 ? (
                  <p className="px-2 py-1.5 text-xs text-muted-foreground">
                    {extensionLoading
                      ? t("Loading skills and commands…")
                      : t("No matching skills or commands.")}
                  </p>
                ) : null}
                {visibleExtensions.map((entry, index) => {
                  const sourceLabel =
                    entry.source === "project" ? t("Project") : t("User");
                  return (
                    <div
                      key={`${entry.kind}:${entry.source}:${entry.name}`}
                      role="option"
                      data-extension-row={index}
                      aria-selected={index === activeExtensionIndex}
                      tabIndex={0}
                      title={`${extensionToken(entry)} — ${entry.description}`}
                      className={cn(
                        CASCADE_OPTION,
                        "py-1.5",
                        index === activeExtensionIndex
                          ? "bg-surface-muted ring-1 ring-border-strong"
                          : null,
                      )}
                      onMouseEnter={() => setExtensionActive(index)}
                      onClick={() => chooseExtension(entry)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          chooseExtension(entry);
                        }
                      }}
                    >
                      {entry.kind === "command" ? (
                        <SquareSlash
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-muted-foreground"
                        />
                      ) : (
                        <Sparkles
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-muted-foreground"
                        />
                      )}
                      <span className="shrink-0 font-mono text-xs">
                        <span className="text-muted-foreground">{`@${entry.kind}:`}</span>
                        <span className="font-semibold text-foreground">
                          {entry.name}
                        </span>
                      </span>
                      <span
                        className="min-w-0 flex-1 truncate text-xs text-muted-foreground"
                        title={entry.description}
                      >
                        {entry.description || t("No description")}
                      </span>
                      <span className="shrink-0" title={sourceLabel}>
                        {entry.source === "project" ? (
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
                    </div>
                  );
                })}
              </div>
            </div>
          ) : null}

          <div className="flex items-start gap-1.5">
            <ComposerInput
              value={text}
              tokens={selectedExtensions}
              revision={sync.revision}
              caret={sync.caret}
              placeholder={t("Ask anything, @ for skills and commands")}
              disabled={readOnly}
              focusOnMount={focusOnMount}
              onChange={(next, nextCaret) => {
                setText(next);
                setCaret(nextCaret);
              }}
              onCaretChange={setCaret}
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
                if (extensionOpen && extensionsSupported) {
                  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                    event.preventDefault();
                    const count = visibleExtensions.length;
                    if (count > 0) {
                      const delta = event.key === "ArrowDown" ? 1 : -1;
                      setExtensionActive(
                        (activeExtensionIndex + delta + count) % count,
                      );
                    }
                    return;
                  }
                  if (event.key === "Enter" || event.key === "Tab") {
                    const entry = visibleExtensions[activeExtensionIndex];
                    if (entry) {
                      event.preventDefault();
                      chooseExtension(entry);
                      return;
                    }
                  }
                  if (event.key === "Escape") {
                    event.preventDefault();
                    setExtensionOpen(false);
                    return;
                  }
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
            <div className="relative" ref={scopeMenuRef}>
              <button
                type="button"
                aria-label={t("Access Scope")}
                aria-haspopup="dialog"
                aria-expanded={scopeOpen}
                data-testid="composer-access-scope-button"
                onClick={() => setScopeOpen((open) => !open)}
                className="inline-flex h-7 min-w-7 cursor-pointer items-center justify-center gap-1 rounded-md px-1 text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              >
                {effectiveAccessScope.isolation_mode ===
                "unrestricted_override" ? (
                  <ShieldAlert
                    aria-hidden="true"
                    data-icon="shield-alert"
                    className="size-3.5 shrink-0 text-danger"
                  />
                ) : (
                  <Shield
                    aria-hidden="true"
                    data-icon="shield"
                    className="size-3.5 shrink-0"
                  />
                )}
                {sessionGrants.length > 0 ? (
                  <span className="font-mono text-[11px] leading-none tabular-nums">
                    {sessionGrants.length}
                  </span>
                ) : null}
              </button>
              {scopeOpen ? (
                <div
                  role="dialog"
                  aria-label={t("Access Scope")}
                  data-testid="composer-access-scope-popover"
                  className="absolute bottom-full left-0 z-30 mb-2 w-[360px] max-w-[calc(100vw-2rem)] rounded-xl border border-border-strong bg-surface-raised text-xs shadow-2xl"
                >
                  <AccessScopeSection
                    scope={effectiveAccessScope}
                    onUpdatePathGrantMode={onUpdatePathGrantMode}
                    onRevokePathGrant={onRevokePathGrant}
                    onSetCapability={onSetCapability}
                    onSetSshAgentAccess={onSetSshAgentAccess}
                    onSetIsolationMode={onSetIsolationMode}
                    onOpenAuthorizedPaths={openGrants}
                    hostDefaults={hostAccessDefaults}
                    onSetAsDefault={onSetAccessScopeAsDefault}
                    onResetToDefaults={onResetAccessScopeToDefaults}
                  />
                </div>
              ) : null}
            </div>
          </div>

          <div className="relative" ref={modelMenuRef}>
            <button
              type="button"
              id="composer-model"
              aria-label={t("Models")}
              title={t("Models")}
              aria-haspopup="listbox"
              aria-expanded={modelOpen}
              className={cn(CONTEXT_BUTTON, "max-w-80 text-foreground")}
              onClick={openModels}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  openModels();
                }
              }}
            >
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
            </button>
            {modelOpen ? (
              <div className={CASCADE_PANEL}>
                <div
                  className={cn(
                    "w-32 shrink-0 border-r border-border sm:w-44",
                    CASCADE_COLUMN,
                  )}
                >
                  <div className={CASCADE_HEADING}>{t("Agents")}</div>
                  <div
                    ref={agentsRef}
                    role="listbox"
                    aria-label={t("Agents")}
                    className={CASCADE_SCROLL}
                  >
                    {renderAgentOption({
                      id: "favorites",
                      label: t("Favorites"),
                      favorites: true,
                    })}
                    {agents.map((agent) =>
                      renderAgentOption({
                        id: agent.id,
                        label: agent.label,
                        health: agent.health,
                      }),
                    )}
                  </div>
                </div>
                <div className={cn("w-60 shrink-0 sm:w-72", CASCADE_COLUMN)}>
                  <div className={CASCADE_HEADING}>
                    {modelGroup === "favorites"
                      ? t("Favorite Models")
                      : t("Models")}
                  </div>
                  <div
                    ref={modelsRef}
                    role="listbox"
                    aria-label={t("Models")}
                    className={CASCADE_SCROLL}
                  >
                    {groupRows.length === 0 && modelGroup === "favorites" ? (
                      <p className="px-2 py-1 text-[11px] leading-snug text-muted-foreground">
                        {t(
                          "No favorite models yet. Click the star next to any model to pin it here.",
                        )}
                      </p>
                    ) : (
                      groupRows.map((row) =>
                        renderModelRow(
                          row.agent,
                          row.model,
                          modelGroup === "favorites",
                        ),
                      )
                    )}
                  </div>
                </div>
                {compact ? null : (
                  <fieldset
                    className={cn(
                      "m-0 w-44 shrink-0 border-0 border-l border-border p-0",
                      CASCADE_COLUMN,
                    )}
                  >
                    <div className={CASCADE_HEADING}>
                      {t("Thinking effort")}
                    </div>
                    {effortAgent &&
                    effortModelRow &&
                    effortValues.length > 0 ? (
                      renderEffortList(effortAgent, effortModelRow)
                    ) : (
                      <p className="min-h-0 flex-1 overflow-y-auto px-2 py-1 text-[11px] leading-snug text-muted-foreground">
                        {t("Click a model to choose its thinking effort.")}
                      </p>
                    )}
                  </fieldset>
                )}
              </div>
            ) : null}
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
      <AuthorizedPathsModal
        open={grantsOpen}
        onOpenChange={setGrantsOpen}
        grants={sessionGrants}
        quickPresets={quickPresets}
        projects={projects}
        currentProjectId={thread.project_id}
        sshAgentAccess={effectiveAccessScope.ssh_agent_access}
        capabilities={scopeSessionCapabilities(effectiveAccessScope)}
        workspaceRoot={accessScope?.workspace_root ?? null}
        onAddPathGrant={onAddPathGrant}
        onRevokePathGrant={onRevokePathGrant}
        onSetCapability={onSetCapability}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onPreflightPath={onPreflightPath ? modalPreflightPath : undefined}
        onPickExternalPath={onPickExternalPath}
      />
    </div>
  );
}
