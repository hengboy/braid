import {
  type ComposerDefaultPreferences,
  type FavoriteModelPreference,
  type FollowUpBehavior,
  NO_PROJECT_ID,
} from "@braid/client-runtime";
import type {
  AgentExtensionEntry,
  AgentExtensionList,
  AttachmentInfo,
  DeliveryIntent,
  DispatchMode,
  HostDescriptor,
  InteractionMode,
  PermissionMode,
  Project,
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
  Sparkles,
  SquareSlash,
  Star,
  User,
  X,
} from "lucide-react";
import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { flushSync } from "react-dom";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import {
  composeExtensionMessage,
  extensionToken,
  filterAgentExtensions,
  matchSlashTrigger,
  removeSlashTrigger,
} from "./agentExtensions";
import type { ResolvedComposerDefaults } from "./composerDefaults";
import {
  isSupportedPermissionMode,
  normalizePermissionMode,
  PERMISSION_MODE_OPTIONS,
  permissionModeDisabledReason,
  permissionModeOption,
  type SupportedPermissionMode,
  supportedPermissionModes,
} from "./permissionModes";
import {
  hasThreadDrag,
  readThreadDragIds,
  threadReference,
} from "./thread-drag";

/** A `[label](braid-ctx://v1/...)` reference offered by the host or a plugin. */
export type ContextChip = { label: string; uri: string };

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
};

export type ComposerProps = {
  thread: Thread;
  descriptor?: HostDescriptor;
  running: boolean;
  followUpBehavior: FollowUpBehavior;
  onFollowUpChange: (behavior: FollowUpBehavior) => void;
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
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Candidate context references that can be inserted into the message. */
  contextChips?: ContextChip[];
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
  onStartThread?: (mode: "auto" | "worktree" | "main") => void;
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
   * project. Absent, or a capability bit of false, keeps the slash menu hidden.
   */
  onLoadAgentExtensions?: (providerId: string) => Promise<AgentExtensionList>;
  /** Omits the top host, project and branch strip in a thread detail view. */
  hideContextBar?: boolean;
  /** Posture a fresh conversation starts from, resolved from the last used one. */
  defaults?: ResolvedComposerDefaults;
  /** Records an explicit selection so the next draft starts from it. */
  onDefaultsChange?: (defaults: ComposerDefaultPreferences) => void;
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
function formatReasoningEffortLabel(value: string): string {
  return value === ""
    ? "Default"
    : value.charAt(0).toUpperCase() + value.slice(1);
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

/** Whether the selected provider can accept a message into a running turn. */
function canSteer(
  descriptor: HostDescriptor | undefined,
  providerId: string,
): boolean {
  const provider = descriptor?.available_providers.find(
    (candidate) => candidate.provider_id === providerId,
  );
  // An unprobed provider is assumed capable; the host still enforces its own
  // dispatch policy when the message arrives.
  return provider?.capabilities.supports_active_steering ?? true;
}

/** Capabilities of the selected provider, absent when the host did not probe. */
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

const CONTEXT_OPTION =
  "flex w-full cursor-pointer items-center gap-1.5 rounded-sm px-2 py-1 text-left text-xs text-foreground hover:bg-surface-muted focus-visible:bg-surface-muted focus-visible:outline-none";

// The desktop host panel is anchored upward, keeps its node mounted so the
// switcher retains local dialog state, and hides while closed.
const HOST_PANEL =
  "absolute bottom-full left-0 z-30 mb-1 w-[22rem] max-w-[calc(100vw-2rem)] max-h-[70vh] overflow-y-auto rounded-card border border-border-strong bg-surface-raised shadow-2xl";

/**
 * Composer for a thread: context chips, a borderless message field and one
 * grouped model list, effort, permission and follow-up controls. A workspace
 * that is not active turns the composer read-only instead of silently
 * accepting a message the host would reject.
 */
export function Composer({
  thread,
  descriptor,
  running,
  followUpBehavior,
  onFollowUpChange,
  onSubmit,
  workspace,
  branchName,
  repositoryAvailable,
  onUploadAttachment,
  onGetAttachment,
  contextChips = [],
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
}: ComposerProps) {
  const [providerId, setProviderId] = useState(
    defaults?.providerId ?? thread.provider,
  );
  const [modelId, setModelId] = useState(defaults?.modelId ?? thread.model);
  const [reasoning, setReasoning] = useState(
    defaults
      ? (defaults.reasoningEffort ?? "")
      : (thread.reasoning_effort ?? ""),
  );
  const [permissionMode, setPermissionMode] = useState<PermissionMode>(
    defaults?.permissionMode ??
      (isSupportedPermissionMode(thread.permission_mode)
        ? thread.permission_mode
        : "supervised"),
  );
  const [text, setText] = useState("");
  const [caret, setCaret] = useState(0);
  const [attachments, setAttachments] = useState<AttachmentInfo[]>([]);
  const [extensionOpen, setExtensionOpen] = useState(false);
  const [extensionQuery, setExtensionQuery] = useState("");
  const [extensionEntries, setExtensionEntries] = useState<
    AgentExtensionEntry[] | null
  >(null);
  const [extensionActive, setExtensionActive] = useState(0);
  const [extensionLoading, setExtensionLoading] = useState(false);
  // Skills and commands picked for this draft; each contributes its agent-native
  // invocation when the message is sent.
  const [selectedExtensions, setSelectedExtensions] = useState<
    AgentExtensionEntry[]
  >([]);
  // Caret position to restore after a selection rewrites the controlled value.
  const [pendingCaret, setPendingCaret] = useState<number | null>(null);
  const [contextOpen, setContextOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [permissionsOpen, setPermissionsOpen] = useState(false);
  // The slot whose name and description the popover's detail block shows;
  // `null` falls back to the effective mode.
  const [permissionDetailMode, setPermissionDetailMode] =
    useState<SupportedPermissionMode | null>(null);
  const [menu, setMenu] = useState<ContextMenu>(null);
  const [pathInput, setPathInput] = useState("");
  const [pathError, setPathError] = useState<string | null>(null);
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
  const contextMenuRef = useRef<HTMLDivElement | null>(null);
  const permissionsMenuRef = useRef<HTMLDivElement | null>(null);
  const agentsRef = useRef<HTMLDivElement | null>(null);
  const modelsRef = useRef<HTMLDivElement | null>(null);
  const effortsRef = useRef<HTMLDivElement | null>(null);
  const extensionMenuRef = useRef<HTMLDivElement | null>(null);
  const extensionListRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  // The provider whose extension list is already requested or loaded.
  const extensionRequestRef = useRef<string | null>(null);
  const providerIdRef = useRef(providerId);
  providerIdRef.current = providerId;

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
      if (!contextMenuRef.current?.contains(target)) {
        setContextOpen(false);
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
  const capabilities = providerCapabilities(descriptor, providerId);
  const steerable = canSteer(descriptor, providerId);
  const reasoningSupported = capabilities?.supports_reasoning_effort !== false;
  const showEffort =
    reasoningSupported && (activeModel?.efforts.length ?? 0) > 0;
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
  const detailMode = permissionDetailMode ?? effectivePermissionMode;
  const readOnly =
    workspace !== undefined &&
    workspace !== null &&
    workspace.status !== "active";
  const attachmentsSupported =
    descriptor?.capabilities.supports_attachments !== false;
  const maxAttachmentBytes = descriptor?.capabilities.max_attachment_bytes;
  const canAttach = Boolean(onUploadAttachment) && attachmentsSupported;
  // The slash menu needs both a host that lists extensions and the provider
  // capability bit, so an older peer never issues the request.
  const extensionsSupported =
    Boolean(onLoadAgentExtensions) &&
    capabilities?.supports_agent_extensions === true;
  const visibleExtensions = extensionEntries
    ? filterAgentExtensions(extensionEntries, extensionQuery)
    : [];
  const activeExtensionIndex = Math.min(
    extensionActive,
    Math.max(visibleExtensions.length - 1, 0),
  );
  // The first commit can only see the placeholder workspace; the context
  // picker therefore appears from the next commit, by which point a loaded
  // inactive workspace is already reflected as disabled.
  const commits = useRef(0);
  commits.current += 1;
  const showContext =
    workspace == null
      ? contextChips.length > 0
      : workspace.kind !== "unknown" || commits.current > 1;

  // A different agent loads a different catalog, and its invocation syntax
  // differs too, so the draft never keeps a selection across a switch.
  useEffect(() => {
    setSelectedExtensions([]);
    setExtensionEntries(null);
    setExtensionOpen(false);
    setExtensionQuery("");
    setExtensionLoading(false);
    extensionRequestRef.current = null;
  }, [providerId]);

  // A slash token at the caret opens the menu and asks the host once per
  // provider; later opens reuse the loaded list.
  useEffect(() => {
    if (!extensionsSupported || readOnly) {
      setExtensionOpen(false);
      return;
    }
    const trigger = matchSlashTrigger(text, caret);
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

  // Restore the caret once the controlled textarea has rendered the rewritten
  // draft that removed the typed `/query`.
  useLayoutEffect(() => {
    if (pendingCaret === null) {
      return;
    }
    const textarea = textareaRef.current;
    textarea?.focus();
    textarea?.setSelectionRange(pendingCaret, pendingCaret);
    setCaret(pendingCaret);
    setPendingCaret(null);
  }, [pendingCaret]);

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
    "This host";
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
      ? "No Project"
      : (projectRows.find((row) => row.project_id === selectedProjectId)
          ?.name ?? "Project");
  const branchLabel =
    workspace?.branch_name?.trim() ||
    branchName?.trim() ||
    (workspace?.kind && workspace.kind !== "unknown"
      ? workspace.kind
      : "No branch");
  // An isolated worktree names its checkout beside the branch it was cut from,
  // so the trigger keeps both readable without hiding the branch itself.
  const branchTriggerLabel =
    workspace?.kind === "worktree" && workspace.branch_name?.trim()
      ? `worktree · ${branchLabel}`
      : branchLabel;
  // The host can only cut a worktree from a Git repository; a probe that says
  // otherwise disables the start entry instead of letting the click fail later.
  const worktreeDisabled = repositoryAvailable === false;
  const fileContextCount =
    attachments.length +
    contextChips.filter((chip) => chip.uri.includes("braid-ctx://v1/file/"))
      .length;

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

  const upload = (files: FileList | null) => {
    const file = files?.[0];
    if (!file || !onUploadAttachment) {
      return;
    }
    if (!attachmentsSupported) {
      setUploadError("This host does not accept attachments.");
      return;
    }
    if (
      typeof maxAttachmentBytes === "number" &&
      file.size > maxAttachmentBytes
    ) {
      setUploadError(
        `This file is ${file.size} bytes, above the host limit of ${maxAttachmentBytes} bytes.`,
      );
      return;
    }
    setUploadError(null);
    void onUploadAttachment(file)
      .then((uploaded) => {
        setAttachments((current) => [...current, uploaded]);
      })
      .catch(() => {
        setUploadError("Could not upload the attachment.");
      });
  };

  const addContext = (chip: ContextChip) => {
    const reference = `[${chip.label}](${chip.uri})`;
    setText((current) =>
      current.trim().length === 0
        ? reference
        : `${current.trimEnd()} ${reference}`,
    );
    setContextOpen(false);
  };

  /** Inserts a typed relative path, rejecting anything outside the checkout. */
  const addManualPath = () => {
    const value = pathInput.trim();
    if (value.length === 0) {
      setPathError("Enter a relative path.");
      return;
    }
    if (value.startsWith("/") || /^[A-Za-z]:[\\/]/.test(value)) {
      setPathError("Absolute paths are not allowed; enter a relative path.");
      return;
    }
    if (value.split(/[\\/]/).includes("..")) {
      setPathError(
        "Paths containing '..' are not allowed; enter a relative path.",
      );
      return;
    }
    setPathError(null);
    setPathInput("");
    addContext({ label: value, uri: `braid-ctx://v1/file/${value}` });
  };

  /** Turns one menu row into a draft chip, removing the typed `/query`. */
  const chooseExtension = (entry: AgentExtensionEntry) => {
    const trigger = matchSlashTrigger(
      text,
      textareaRef.current?.selectionStart ?? caret,
    );
    if (trigger) {
      const next = removeSlashTrigger(text, trigger);
      setText(next.text);
      setPendingCaret(next.caret);
    } else {
      setPendingCaret(text.length);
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

  const removeExtension = (entry: AgentExtensionEntry) => {
    setSelectedExtensions((current) =>
      current.filter(
        (candidate) =>
          candidate.kind !== entry.kind || candidate.name !== entry.name,
      ),
    );
  };

  const send = (shortcut: boolean) => {
    const message = composeExtensionMessage(text, selectedExtensions);
    if (!message || readOnly) {
      return;
    }
    // The shortcut inverts the configured behavior for this one submission,
    // so a steering default can still queue a single message.
    const behavior: FollowUpBehavior = shortcut
      ? followUpBehavior === "steer"
        ? "queue"
        : "steer"
      : followUpBehavior;
    const queueDispatch =
      running && (behavior === "queue" || !canSteer(descriptor, providerId));
    const dispatchMode: DispatchMode = running
      ? queueDispatch
        ? "queue_after_active"
        : "steer_active"
      : "start_immediately";
    const deliveryIntent: DeliveryIntent =
      running && queueDispatch ? "explicit" : "auto";
    const clearDraft = () => {
      setText("");
      setAttachments([]);
      setSelectedExtensions([]);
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

  const submitLabel = running
    ? followUpBehavior === "queue" || !steerable
      ? "Queue"
      : "Steer"
    : "Send";

  const toggleMenu = (next: Exclude<ContextMenu, null>) => {
    setMenu((current) => (current === next ? null : next));
  };

  const selectPermissions = (next: SupportedPermissionMode) => {
    setPermissionMode(next);
    setPermissionDetailMode(next);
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
    // Every open starts on the active mode; hover and focus then preview a slot.
    setPermissionDetailMode(null);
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
          <Star
            aria-hidden="true"
            className="size-3 shrink-0 text-amber-400"
            fill="currentColor"
          />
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
            title="This agent needs attention"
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
        aria-label="Thinking effort"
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
                {formatReasoningEffortLabel(value)}
              </span>
              {isDefault ? (
                <span
                  aria-hidden="true"
                  className="ml-auto shrink-0 text-[10px] text-muted-foreground"
                >
                  Default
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
            aria-label={`${saved ? "Unfavorite" : "Favorite"} ${agent.label} ${model.label}${model.route ? ` (${model.route})` : ""}`}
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
    <div className="mx-auto flex w-full max-w-3xl flex-col gap-1">
      <form
        className="flex w-full flex-col gap-2 rounded-xl border border-border bg-surface-raised/95 px-3 py-2.5 shadow-2xl backdrop-blur"
        onSubmit={(event) => {
          event.preventDefault();
          send(false);
        }}
        onKeyDown={(event) => {
          if (event.key !== "Escape") {
            return;
          }
          const menuWasOpen =
            menu !== null ||
            modelOpen ||
            contextOpen ||
            permissionsOpen ||
            extensionOpen;
          setMenu(null);
          setModelOpen(false);
          setEffortModel(null);
          setContextOpen(false);
          setPermissionsOpen(false);
          setExtensionOpen(false);
          // Consume the key only when a menu actually closed, so an Escape
          // with nothing open still reaches the surface behind the composer.
          if (menuWasOpen) {
            event.preventDefault();
          }
        }}
      >
        {readOnly ? (
          <p
            role="status"
            className="rounded-md border border-warning/60 bg-warning-surface px-2 py-1 text-xs text-warning"
          >
            This workspace is read-only, so new messages are disabled.
          </p>
        ) : null}

        {hideContextBar ? null : (
          <div className="flex flex-wrap items-center gap-0.5 text-xs text-muted-foreground">
            <div className="relative" ref={hostMenuRef}>
              {hostManaged ? (
                <button
                  type="button"
                  aria-label={`Switch host: ${activeHostName}`}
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
                  aria-label="Host"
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
                  <div role="listbox" aria-label="Hosts">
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
                aria-label="Project"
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
                <Folder aria-hidden="true" className="size-3.5" />
                <span className="max-w-40 truncate">{selectedProjectName}</span>
                {projectInteractive ? (
                  <ChevronDown aria-hidden="true" className="size-3" />
                ) : null}
              </button>
              {projectInteractive && menu === "project" ? (
                <div className={CONTEXT_POPUP}>
                  <div role="listbox" aria-label="Projects">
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
                      <span className="truncate">New Project</span>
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
                      <Folder aria-hidden="true" className="size-3" />
                      <span className="truncate">No Project</span>
                    </div>
                  </div>
                </div>
              ) : null}
            </div>

            {hiddenSpace ? null : (
              <div className="relative" ref={branchMenuRef}>
                <button
                  type="button"
                  aria-label="Branch"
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
                    {branchTriggerLabel}
                  </span>
                  <ChevronDown aria-hidden="true" className="size-3" />
                </button>
                {menu === "branch" ? (
                  <div
                    className={cn(
                      CONTEXT_POPUP,
                      "w-max max-w-[calc(100vw-2rem)] whitespace-nowrap",
                    )}
                  >
                    <div role="menu" aria-label="Branch actions">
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
                        <span className="flex-1 truncate">Current branch</span>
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
                              if (event.key === "Enter" || event.key === " ") {
                                event.preventDefault();
                                setMenu(null);
                                onStartThread("auto");
                              }
                            }}
                          >
                            Start new thread in project default
                          </div>
                          <div
                            role="menuitem"
                            aria-disabled={
                              worktreeDisabled ? "true" : undefined
                            }
                            tabIndex={worktreeDisabled ? -1 : 0}
                            title={
                              worktreeDisabled
                                ? "This project is not a Git repository"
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
                              if (event.key === "Enter" || event.key === " ") {
                                event.preventDefault();
                                setMenu(null);
                                onStartThread("worktree");
                              }
                            }}
                          >
                            <span className="flex-1">
                              Start new thread in isolated worktree
                            </span>
                            {worktreeDisabled ? (
                              <span className="text-[0.65rem] text-muted-foreground">
                                Requires Git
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
                              if (event.key === "Enter" || event.key === " ") {
                                event.preventDefault();
                                setMenu(null);
                                onStartThread("main");
                              }
                            }}
                          >
                            Start new thread in main checkout
                          </div>
                        </>
                      ) : null}
                    </div>
                  </div>
                ) : null}
              </div>
            )}
          </div>
        )}

        {attachments.length > 0 ? (
          <div className="flex flex-wrap items-center gap-2">
            {attachments.map((attachment) => (
              <span
                key={attachment.attachment_id}
                className="flex items-center gap-1"
              >
                {onGetAttachment ? (
                  <AttachmentChip
                    attachment={attachment}
                    getBlob={onGetAttachment}
                  />
                ) : (
                  <span className="text-xs text-foreground">
                    {attachment.name}
                  </span>
                )}
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label={`Remove ${attachment.name}`}
                  onClick={() =>
                    setAttachments((current) =>
                      current.filter(
                        (candidate) =>
                          candidate.attachment_id !== attachment.attachment_id,
                      ),
                    )
                  }
                >
                  Remove
                </Button>
              </span>
            ))}
          </div>
        ) : null}
        {uploadError ? (
          <p className="text-xs text-danger" role="alert">
            {uploadError}
          </p>
        ) : null}

        {selectedExtensions.length > 0 ? (
          <div className="flex flex-wrap items-center gap-1.5">
            {selectedExtensions.map((entry) => (
              <span
                key={`${entry.kind}:${entry.name}`}
                className="inline-flex max-w-full items-center gap-1 rounded-md border border-border bg-surface-muted px-1.5 py-0.5 text-xs text-foreground"
              >
                {entry.kind === "command" ? (
                  <SquareSlash
                    aria-hidden="true"
                    className="size-3 shrink-0 text-muted-foreground"
                  />
                ) : (
                  <Sparkles
                    aria-hidden="true"
                    className="size-3 shrink-0 text-muted-foreground"
                  />
                )}
                <span className="max-w-48 truncate" title={entry.name}>
                  {entry.name}
                </span>
                <button
                  type="button"
                  aria-label={`Remove ${entry.name}`}
                  className="rounded-sm text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
                  onClick={() => removeExtension(entry)}
                >
                  <X aria-hidden="true" className="size-3" />
                </button>
              </span>
            ))}
          </div>
        ) : null}

        <div className="relative" ref={extensionMenuRef}>
          {extensionOpen && extensionsSupported ? (
            <div className="absolute bottom-full left-0 z-30 mb-1.5 max-h-72 w-full min-w-64 overflow-y-auto rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl">
              <div
                role="listbox"
                aria-label="Skills and commands"
                ref={extensionListRef}
              >
                {visibleExtensions.length === 0 ? (
                  <p className="px-2 py-1.5 text-xs text-muted-foreground">
                    {extensionLoading
                      ? "Loading skills and commands…"
                      : "No matching skills or commands."}
                  </p>
                ) : null}
                {visibleExtensions.map((entry, index) => {
                  const sourceLabel =
                    entry.source === "project" ? "Project" : "User";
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
                          ? "bg-surface-muted"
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
                        <span className="text-muted-foreground">{`/${entry.kind}:`}</span>
                        <span className="font-semibold text-foreground">
                          {entry.name}
                        </span>
                      </span>
                      <span
                        className="min-w-0 flex-1 truncate text-xs text-muted-foreground"
                        title={entry.description}
                      >
                        {entry.description || "No description"}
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

          <textarea
            ref={textareaRef}
            className={cn(
              "field-sizing-content max-h-48 min-h-12 w-full resize-none border-0 bg-transparent px-1 py-2 text-sm text-foreground",
              "placeholder:text-muted-foreground",
              "focus-visible:outline-none",
            )}
            placeholder="Ask anything, @ to mention, / for actions"
            value={text}
            aria-label="Message"
            disabled={readOnly}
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
              setText((current) =>
                current.trim().length === 0
                  ? references
                  : `${current.trimEnd()} ${references}`,
              );
            }}
            onChange={(event) => {
              setText(event.target.value);
              setCaret(
                event.target.selectionStart ?? event.target.value.length,
              );
            }}
            onSelect={(event) =>
              setCaret(
                event.currentTarget.selectionStart ??
                  event.currentTarget.value.length,
              )
            }
            onClick={(event) =>
              setCaret(
                event.currentTarget.selectionStart ??
                  event.currentTarget.value.length,
              )
            }
            onKeyDown={(event) => {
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
              if (event.ctrlKey || event.metaKey) {
                event.preventDefault();
                send(true);
                return;
              }
              if (!event.shiftKey) {
                event.preventDefault();
                send(false);
              }
            }}
          />
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <div className="flex items-center gap-0.5">
            {canAttach ? (
              <>
                <label
                  htmlFor="composer-attach"
                  className={cn(
                    CONTEXT_BUTTON,
                    "w-6 justify-center px-0",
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
                  <span className="sr-only">Attach</span>
                </label>
                <input
                  id="composer-attach"
                  type="file"
                  aria-label="Attach file to message"
                  className="sr-only"
                  disabled={readOnly}
                  onChange={(event) => {
                    upload(event.target.files);
                    event.target.value = "";
                  }}
                />
              </>
            ) : null}
            {showContext ? (
              <div className="relative" ref={contextMenuRef}>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={readOnly}
                  aria-label="Add context"
                  className="size-6 justify-center px-0"
                  aria-haspopup="listbox"
                  aria-expanded={contextOpen}
                  onClick={() => setContextOpen((current) => !current)}
                >
                  <Plus aria-hidden="true" className="size-3.5" />
                  <span className="sr-only">Add context</span>
                </Button>
                {contextOpen ? (
                  <div className={CONTEXT_POPUP}>
                    <div role="listbox" aria-label="Context references">
                      {contextChips.map((chip) => (
                        <div
                          key={chip.uri}
                          role="option"
                          aria-selected={false}
                          tabIndex={0}
                          className={CONTEXT_OPTION}
                          onClick={() => addContext(chip)}
                          onKeyDown={(event) => {
                            if (event.key === "Enter" || event.key === " ") {
                              event.preventDefault();
                              addContext(chip);
                            }
                          }}
                        >
                          {chip.label}
                        </div>
                      ))}
                    </div>
                    <div className="mt-1 flex items-center gap-1 border-t border-border pt-1">
                      <input
                        aria-label="Relative path"
                        placeholder="src/file.ts"
                        className={cn(
                          "h-7 min-w-0 flex-1 rounded-sm border border-border bg-surface px-1 text-xs text-foreground",
                          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                        )}
                        value={pathInput}
                        disabled={readOnly}
                        onChange={(event) => {
                          setPathInput(event.target.value);
                          setPathError(null);
                        }}
                        onKeyDown={(event) => {
                          if (event.key !== "Enter") {
                            return;
                          }
                          // The picker lives inside the composer form, so a bare
                          // Enter must add the path instead of sending a message.
                          event.preventDefault();
                          addManualPath();
                        }}
                      />
                    </div>
                    {pathError ? (
                      <p role="alert" className="px-2 py-1 text-xs text-danger">
                        {pathError}
                      </p>
                    ) : null}
                  </div>
                ) : null}
              </div>
            ) : null}
          </div>

          <div className="relative" ref={modelMenuRef}>
            <button
              type="button"
              id="composer-model"
              aria-label="Models"
              title="Models"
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
                  · {formatReasoningEffortLabel(reasoning)}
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
                  <div className={CASCADE_HEADING}>Agents</div>
                  <div
                    ref={agentsRef}
                    role="listbox"
                    aria-label="Agents"
                    className={CASCADE_SCROLL}
                  >
                    {renderAgentOption({
                      id: "favorites",
                      label: "Favorites",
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
                    {modelGroup === "favorites" ? "Favorite Models" : "Models"}
                  </div>
                  <div
                    ref={modelsRef}
                    role="listbox"
                    aria-label="Models"
                    className={CASCADE_SCROLL}
                  >
                    {groupRows.length === 0 && modelGroup === "favorites" ? (
                      <p className="px-2 py-1 text-[11px] leading-snug text-muted-foreground">
                        No favorite models yet. Click the star next to any model
                        to pin it here.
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
                    <div className={CASCADE_HEADING}>Thinking effort</div>
                    {effortAgent &&
                    effortModelRow &&
                    effortValues.length > 0 ? (
                      renderEffortList(effortAgent, effortModelRow)
                    ) : (
                      <p className="min-h-0 flex-1 overflow-y-auto px-2 py-1 text-[11px] leading-snug text-muted-foreground">
                        Click a model to choose its thinking effort.
                      </p>
                    )}
                  </fieldset>
                )}
              </div>
            ) : null}
          </div>

          <div className="relative" ref={permissionsMenuRef}>
            <button
              type="button"
              aria-label="Local Permissions"
              title="Local Permissions"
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
                {permissionOption.label}
              </span>
              <ChevronDown aria-hidden="true" className="size-3" />
            </button>
            {permissionsOpen ? (
              <div
                role="dialog"
                aria-label="Permissions"
                className={cn(CONTEXT_POPUP, "w-72")}
              >
                <div className={CASCADE_HEADING}>Permissions</div>
                <fieldset
                  aria-label="Permission modes"
                  className="m-0 mt-1.5 flex items-stretch gap-1 rounded-md border border-border p-1"
                >
                  {PERMISSION_MODE_OPTIONS.map((option) => {
                    const disabled = !supportedModes.includes(option.value);
                    const selected = effectivePermissionMode === option.value;
                    return (
                      <button
                        key={option.value}
                        type="button"
                        aria-label={option.label}
                        aria-pressed={selected}
                        aria-disabled={disabled ? "true" : undefined}
                        tabIndex={0}
                        className={cn(
                          "flex min-w-0 flex-1 items-center justify-center rounded-sm p-1.5 text-muted-foreground transition-colors",
                          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                          selected && "bg-surface-muted text-foreground",
                          disabled
                            ? "cursor-not-allowed opacity-45"
                            : "cursor-pointer hover:bg-surface-muted hover:text-foreground",
                        )}
                        onMouseEnter={() =>
                          setPermissionDetailMode(option.value)
                        }
                        onFocus={() =>
                          // Focus is a discrete keyboard boundary; render the
                          // focused slot's detail before the next key repeats.
                          flushSync(() => setPermissionDetailMode(option.value))
                        }
                        onMouseLeave={() => setPermissionDetailMode(null)}
                        onClick={() => {
                          if (!disabled) {
                            selectPermissions(option.value);
                          }
                        }}
                        onKeyDown={(event) => {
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
                          className="size-3.5 shrink-0"
                        />
                      </button>
                    );
                  })}
                </fieldset>
                {permissionFallback && requestedOption ? (
                  <p className="mt-1.5 px-1 text-[11px] leading-snug text-muted-foreground">
                    This agent does not support {requestedOption.label}. Using{" "}
                    {permissionOption.label} instead.
                  </p>
                ) : null}
                {/* Every mode's copy shares one grid cell, so the popover
                    keeps the tallest height while only the hovered, focused
                    or selected one is visible. A wrapping description can
                    then never resize the upward-anchored panel and shift the
                    slots out from under the pointer. */}
                <div className="mt-1.5 grid px-1">
                  {PERMISSION_MODE_OPTIONS.map((option) => {
                    const detail = option.value === detailMode;
                    return (
                      <div
                        key={option.value}
                        aria-hidden={detail ? undefined : true}
                        className={cn(
                          "col-start-1 row-start-1",
                          !detail && "invisible",
                        )}
                      >
                        <p className="text-xs font-medium text-foreground">
                          {option.label}
                        </p>
                        <p className="text-[11px] leading-snug text-muted-foreground">
                          {permissionModeDisabledReason(
                            option.value,
                            supportedModes,
                          ) ?? option.description}
                        </p>
                      </div>
                    );
                  })}
                </div>
              </div>
            ) : null}
          </div>

          <div className="ml-auto flex items-center gap-1">
            <div className="flex items-center gap-1 text-xs text-muted-foreground">
              {steerable ? (
                <Button
                  variant="ghost"
                  size="sm"
                  aria-pressed={followUpBehavior === "queue"}
                  title="Toggle between steering a running turn and queuing the message. Ctrl/Cmd+Enter inverts for one submission."
                  onClick={() =>
                    onFollowUpChange(
                      followUpBehavior === "steer" ? "queue" : "steer",
                    )
                  }
                >
                  {followUpBehavior === "steer" ? "Steer" : "Queue"}
                </Button>
              ) : (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled
                  aria-pressed
                  title="This agent cannot steer a running turn, so follow-ups are queued."
                >
                  Queue
                </Button>
              )}
            </div>
            <Button
              type="submit"
              size="sm"
              aria-label={submitLabel}
              disabled={readOnly}
              className="size-8 shrink-0 rounded-full bg-foreground px-0 text-background hover:bg-foreground/90 active:bg-foreground/80"
            >
              <ArrowUp aria-hidden="true" className="size-4" />
              <span className="sr-only">{submitLabel}</span>
            </Button>
          </div>
        </div>
      </form>
      <div className="flex items-center justify-end px-1 text-[0.65rem] text-muted-foreground">
        {fileContextCount > 0 ? (
          <span>{fileContextCount} files in context</span>
        ) : null}
      </div>
    </div>
  );
}
