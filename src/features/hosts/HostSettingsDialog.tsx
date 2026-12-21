import type {
  AnalysisRunnerPreferences,
  ComposerDefaultPreferences,
  FavoriteModelPreference,
  LanguagePreference,
  UpdateChecksPreferences,
} from "@braid/client-runtime";
import type {
  AuthTokenInfo,
  CliControlStatus,
  HostDescriptor,
  Project,
  ProviderSummary,
  ProviderUpdateCheck,
  UpdateJob,
  UpdateWorktreeConfigRequest,
  WorktreeConfigResponse,
} from "@braid/protocol-ts";
import {
  Bell,
  Check,
  Folder,
  Info,
  Keyboard,
  type LucideIcon,
  Monitor,
  Moon,
  Package,
  Palette,
  Server,
  SlidersHorizontal,
  Snowflake,
  Sun,
  Terminal,
  X,
} from "lucide-react";
import {
  type ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import type { ThemePreference } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { AboutSettingsPanel } from "./AboutSettings";
import { CliControlSettingsPanel } from "./CliControlSettingsPanel";
import { ComposerSettingsPanel } from "./ComposerSettings";
import type { HostSwitcherHost } from "./HostSwitcher";
import { HostsSettingsPanel } from "./HostsSettings";
import { NotificationsSettingsPanel } from "./NotificationsSettings";
import { ProjectWorktreeConfigPanel } from "./ProjectWorktreeConfigPanel";
import { ProviderSettingsPanel } from "./ProviderSettingsPanel";
import { ShortcutSettings } from "./ShortcutSettings";
import type { DesktopUpdateController } from "./useDesktopUpdate";

export type SettingsCategory =
  | "appearance"
  | "composer"
  | "shortcuts"
  | "notifications"
  | "projects"
  | "providers"
  | "hosts"
  | "cli"
  | "devices"
  | "about";

export type HostSettingsDialogProps = {
  open: boolean;
  /** Devices the caller already loaded; ignored while `loadTokens` is set. */
  tokens?: AuthTokenInfo[];
  /** Provider update rows; omitted keeps the Providers group unmounted. */
  checks?: ProviderUpdateCheck[] | null;
  /** Providers the active host currently offers. */
  availableProviders?: ProviderSummary[];
  providerChecking?: boolean;
  providerCheckError?: string | null;
  providerJob?: UpdateJob | null;
  providerStartError?: { providerId: string; message: string } | null;
  providerError?: string | null;
  providerRunningId?: string | null;
  onStartProviderUpdate?: (
    check: ProviderUpdateCheck,
  ) => Promise<unknown> | unknown;
  /** Re-runs the provider update check for the active host on demand. */
  onCheckProviders?: () => Promise<unknown> | unknown;
  /** Opens the first-run agent setup guide, optionally focused on one provider. */
  onOpenFirstRunGuide?: (providerId?: string) => void;
  /** Whether this host can manage agent setup (local embedded only). */
  agentSetupEnabled?: boolean;
  /** Device-local automatic update check schedule. */
  updateChecks?: UpdateChecksPreferences;
  /** Persists a new automatic update check schedule. */
  onUpdateChecksChange?: (next: UpdateChecksPreferences) => void;
  /** Loads the active host's paired devices, also refreshing after a revoke. */
  loadTokens?: () => Promise<AuthTokenInfo[]>;
  /** Revokes one paired device; a rejection renders inside the dialog. */
  onRevoke?: (tokenId: string) => void | Promise<void>;
  /** Fetches the diagnostics bundle, which the dialog saves as a file. */
  downloadDiagnostics?: () => Promise<{ blob: Blob; filename: string }>;
  /** Alternative to `downloadDiagnostics` when the caller owns the download. */
  onExportDiagnostics?: () => void;
  onClose?: () => void;
  /** Active host; switching it drops the previous host's devices and errors. */
  hostId?: string;
  /** Projects of the active host whose auto-worktree policy can be edited. */
  projects?: Project[];
  /** Persists one project's isolated-worktree default. */
  onToggleAutoWorktree?: (
    projectId: string,
    enabled: boolean,
  ) => Promise<void> | void;
  /** Moves focus to this project's card when the dialog opens. */
  focusedProjectId?: string | null;
  /** Reads one project's normalized worktree cold-start config. */
  onLoadWorktreeConfig?: (projectId: string) => Promise<WorktreeConfigResponse>;
  /** Patches one project's `.braid/config.toml` worktree settings. */
  onSaveWorktreeConfig?: (
    projectId: string,
    body: UpdateWorktreeConfigRequest,
  ) => Promise<WorktreeConfigResponse>;
  onLoadCliControl?: () => Promise<CliControlStatus>;
  onSetCliControl?: (enabled: boolean) => Promise<CliControlStatus>;
  onInstallBraidSkill?: () => Promise<CliControlStatus>;
  /** Persisted appearance preference; defaults to following the system. */
  themePreference?: ThemePreference;
  /** Applies a new appearance preference. */
  onThemePreferenceChange?: (preference: ThemePreference) => void;
  /** Persisted device-local language; defaults to English. */
  languagePreference?: LanguagePreference;
  /** Applies a new device-local language preference. */
  onLanguagePreferenceChange?: (language: LanguagePreference) => void;
  /** Persisted New Thread chord; omitted keeps the Shortcuts group unmounted. */
  newThreadShortcut?: string;
  /** Applies a recorded New Thread chord. */
  onChangeNewThreadShortcut?: (shortcut: string) => void;
  /** Persisted seasonal composer effect; omitted hides its Appearance switch. */
  seasonalEffects?: boolean;
  /** Applies the seasonal composer effect switch. */
  onSeasonalEffectsChange?: (enabled: boolean) => void;
  /** Category shown when the dialog first mounts. */
  initialCategory?: SettingsCategory;
  /** Active host descriptor used by Hosts and About panes. */
  descriptor?: HostDescriptor | null;
  composerDefaults?: ComposerDefaultPreferences;
  onComposerDefaultsChange?: (defaults: ComposerDefaultPreferences) => void;
  /** Analysis runner used by pre-review and research tasks. */
  analysisRunner?: AnalysisRunnerPreferences;
  onAnalysisRunnerChange?: (runner: AnalysisRunnerPreferences) => void;
  favoriteModels?: FavoriteModelPreference[];
  onToggleFavoriteModel?: (providerId: string, modelId: string) => void;
  hosts?: HostSwitcherHost[];
  activeHostId?: string;
  onAddHost?: () => void;
  onEditHost?: (hostId: string) => void;
  onToggleHost?: (hostId: string, enabled: boolean) => void;
  onRemoveHost?: (hostId: string) => void;
  desktopUpdate?: DesktopUpdateController;
};

type SettingsCategoryDefinition = {
  id: SettingsCategory;
  label: string;
  description: string;
  icon: LucideIcon;
};

const SETTINGS_CATEGORIES: readonly SettingsCategoryDefinition[] = [
  {
    id: "appearance",
    label: "Appearance",
    description: "Theme and composer effects.",
    icon: Palette,
  },
  {
    id: "composer",
    label: "Composer",
    description: "Defaults for new drafts and favorite models.",
    icon: SlidersHorizontal,
  },
  {
    id: "shortcuts",
    label: "Shortcuts",
    description: "Keyboard chords for the workbench.",
    icon: Keyboard,
  },
  {
    id: "notifications",
    label: "Notifications",
    description: "Desktop banners and sounds for the local host.",
    icon: Bell,
  },
  {
    id: "projects",
    label: "Projects",
    description: "Defaults applied when a thread starts in each project.",
    icon: Folder,
  },
  {
    id: "providers",
    label: "Providers",
    description: "Agent providers installed on this host.",
    icon: Package,
  },
  {
    id: "hosts",
    label: "Hosts",
    description: "This host and the remote hosts registered on this device.",
    icon: Server,
  },
  {
    id: "cli",
    label: "CLI & Skills",
    description: "Local CLI control channel and the Braid agent skill.",
    icon: Terminal,
  },
  {
    id: "devices",
    label: "Devices",
    description:
      "Devices that can open this host. Revoking one forces it to pair again.",
    icon: Monitor,
  },
  {
    id: "about",
    label: "About & Diagnostics",
    description: "Version, desktop updates and a redacted support bundle.",
    icon: Info,
  },
];

const APPEARANCE_OPTIONS: readonly {
  value: ThemePreference;
  label: string;
  icon: LucideIcon;
}[] = [
  { value: "system", label: "System", icon: Monitor },
  { value: "light", label: "Light", icon: Sun },
  { value: "dark", label: "Dark", icon: Moon },
];

const LANGUAGE_OPTIONS: readonly {
  value: LanguagePreference;
  label: string;
  sublabel: string;
}[] = [
  { value: "en", label: "English", sublabel: "Default" },
  { value: "zh", label: "简体中文", sublabel: "Chinese (Simplified)" },
];

const DOWNLOAD_URL_RELEASE_MS = 250;

function saveDownload(blob: Blob, filename: string): void {
  if (typeof URL === "undefined" || typeof URL.createObjectURL !== "function") {
    return;
  }
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  anchor.rel = "noopener";
  anchor.style.display = "none";
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, DOWNLOAD_URL_RELEASE_MS);
}

function ThemePreview({
  preference,
}: {
  preference: ThemePreference;
}): ReactElement {
  const frame =
    preference === "system"
      ? "bg-surface-muted"
      : preference === "light"
        ? "bg-surface-raised"
        : "bg-background";
  const pane = preference === "dark" ? "bg-surface" : "bg-surface-raised";
  return (
    <span
      aria-hidden="true"
      className={cn(
        "flex h-16 w-full overflow-hidden rounded-sm border border-border p-1.5",
        frame,
      )}
    >
      <span
        className={cn(
          "flex flex-1 flex-col gap-1 rounded-sm border border-border p-1",
          pane,
        )}
      >
        <span className="flex items-center gap-1">
          <span className="size-1.5 rounded-full bg-accent" />
          <span className="h-1 w-1/2 rounded-full bg-muted-foreground/40" />
        </span>
        <span className="h-1 w-3/4 rounded-full bg-muted-foreground/25" />
        <span className="h-1 w-2/3 rounded-full bg-muted-foreground/25" />
      </span>
    </span>
  );
}

export function HostSettingsDialog({
  open,
  tokens,
  checks,
  availableProviders,
  providerChecking,
  providerCheckError,
  providerJob,
  providerStartError,
  providerError,
  providerRunningId,
  onStartProviderUpdate,
  onCheckProviders,
  onOpenFirstRunGuide,
  agentSetupEnabled,
  updateChecks,
  onUpdateChecksChange,
  loadTokens,
  onRevoke,
  downloadDiagnostics,
  onExportDiagnostics,
  onClose,
  hostId,
  projects = [],
  onToggleAutoWorktree,
  focusedProjectId,
  onLoadWorktreeConfig,
  onSaveWorktreeConfig,
  onLoadCliControl,
  onSetCliControl,
  onInstallBraidSkill,
  themePreference = "system",
  onThemePreferenceChange,
  languagePreference = "en",
  onLanguagePreferenceChange,
  newThreadShortcut,
  onChangeNewThreadShortcut,
  seasonalEffects = true,
  onSeasonalEffectsChange,
  initialCategory,
  descriptor,
  composerDefaults,
  onComposerDefaultsChange,
  analysisRunner,
  onAnalysisRunnerChange,
  favoriteModels,
  onToggleFavoriteModel,
  hosts,
  activeHostId,
  onAddHost,
  onEditHost,
  onToggleHost,
  onRemoveHost,
  desktopUpdate,
}: HostSettingsDialogProps) {
  const t = useT();
  const [category, setCategory] = useState<SettingsCategory>(
    initialCategory ?? "appearance",
  );
  useEffect(() => {
    if (initialCategory !== undefined) {
      setCategory(initialCategory);
    }
  }, [initialCategory]);
  const [loaded, setLoaded] = useState<AuthTokenInfo[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [revokeError, setRevokeError] = useState<string | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [confirmingTokenId, setConfirmingTokenId] = useState<string | null>(
    null,
  );
  const [exporting, setExporting] = useState(false);
  const [updatingProjects, setUpdatingProjects] = useState<
    Record<string, true>
  >({});
  const [expandedWorktreeProject, setExpandedWorktreeProject] = useState<
    string | null
  >(null);
  const [projectErrors, setProjectErrors] = useState<Record<string, string>>(
    {},
  );
  const sequence = useRef(0);
  const projectCards = useRef(new Map<string, HTMLLIElement>());
  const scrollContainer = useRef<HTMLDivElement | null>(null);
  const latest = useRef({ loadTokens, downloadDiagnostics });
  useEffect(() => {
    latest.current = { loadTokens, downloadDiagnostics };
  }, [loadTokens, downloadDiagnostics]);

  const reload = useCallback(async () => {
    const load = latest.current.loadTokens;
    if (!load) {
      return;
    }
    sequence.current += 1;
    const current = sequence.current;
    setLoading(true);
    setLoadError(null);
    try {
      const next = await load();
      if (sequence.current === current) {
        setLoaded(next);
      }
    } catch (error) {
      if (sequence.current === current) {
        setLoadError(failureOr(error, ""));
      }
    } finally {
      if (sequence.current === current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    // A different host owns a different device list, project list and failures.
    sequence.current += 1;
    setLoaded(null);
    setLoadError(null);
    setRevokeError(null);
    setExportError(null);
    setConfirmingTokenId(null);
    setUpdatingProjects({});
    setProjectErrors({});
  }, [hostId]);

  useEffect(() => {
    if (!open) {
      return;
    }
    void reload();
    return () => {
      sequence.current += 1;
    };
  }, [open, hostId, reload]);

  useEffect(() => {
    if (!open) {
      setConfirmingTokenId(null);
    }
  }, [open]);

  useEffect(() => {
    const element = scrollContainer.current;
    if (element) {
      element.scrollTop = 0;
    }
  }, [category]);

  useEffect(() => {
    if (!open || !focusedProjectId) {
      return;
    }
    // A project-row entry point opens Settings on the Projects pane, so the
    // chosen card exists by the time the next frame runs.
    setCategory("projects");
    // The dialog's own open-focus pass runs in the same commit, so the project
    // card claims focus on the next frame to win over the popup itself.
    const frame = requestAnimationFrame(() => {
      projectCards.current.get(focusedProjectId)?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [open, focusedProjectId]);

  const requestClose = () => {
    setConfirmingTokenId(null);
    onClose?.();
  };

  const revoke = async (tokenId: string) => {
    if (revokingId) {
      return;
    }
    setRevokeError(null);
    setRevokingId(tokenId);
    try {
      await onRevoke?.(tokenId);
    } catch (error) {
      setRevokeError(failureOr(error, ""));
      setRevokingId(null);
      setConfirmingTokenId(null);
      return;
    }
    setRevokingId(null);
    setConfirmingTokenId(null);
    await reload();
  };

  const exportBundle = async () => {
    if (exporting) {
      return;
    }
    const download = latest.current.downloadDiagnostics;
    if (!download) {
      onExportDiagnostics?.();
      return;
    }
    setExportError(null);
    setExporting(true);
    try {
      const { blob, filename } = await download();
      saveDownload(blob, filename);
    } catch (error) {
      setExportError(failureOr(error, ""));
    } finally {
      setExporting(false);
    }
  };

  /**
   * Persists one project's auto-worktree policy. Only the toggled project is
   * marked pending, and a rejection stays inside that project's own card.
   */
  const toggleProject = async (project: Project, enabled: boolean) => {
    const toggle = onToggleAutoWorktree;
    if (!toggle) {
      return;
    }
    const projectId = project.project_id;
    setProjectErrors((current) => {
      const next = { ...current };
      delete next[projectId];
      return next;
    });
    setUpdatingProjects((current) => ({ ...current, [projectId]: true }));
    try {
      await toggle(projectId, enabled);
    } catch (error) {
      setProjectErrors((current) => ({
        ...current,
        [projectId]: failureOr(error, ""),
      }));
    } finally {
      setUpdatingProjects((current) => {
        const next = { ...current };
        delete next[projectId];
        return next;
      });
    }
  };

  const devices = loaded ?? tokens ?? [];
  const activeDevices = devices.filter((token) => token.revoked_at === null);
  const revokedDevices = devices.filter((token) => token.revoked_at !== null);
  const activeCategory =
    SETTINGS_CATEGORIES.find((entry) => entry.id === category) ??
    SETTINGS_CATEGORIES[0];
  const categoryCounts: Partial<Record<SettingsCategory, number>> = {
    projects: projects.length,
    providers: availableProviders?.length ?? 0,
    hosts: hosts?.length ?? 0,
    devices: activeDevices.length,
  };

  // One row shape serves both groups. A revoked row names its removal date so
  // the row stays self-explanatory under the revoked section heading.
  const deviceRow = (token: AuthTokenInfo) => {
    const revokedAt = token.revoked_at;
    const confirming = confirmingTokenId === token.token_id;
    return (
      <li
        key={token.token_id}
        className="flex flex-col gap-2 rounded-md border border-border bg-surface p-2"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 flex-col">
            <span className="truncate text-sm font-medium text-foreground">
              {token.device_name}
            </span>
            <span className="text-xs text-muted-foreground">
              {revokedAt === null
                ? t("Active")
                : t("Revoked {date}", {
                    date: new Date(revokedAt).toLocaleDateString(),
                  })}
            </span>
          </div>
          {confirming ? null : (
            <Button
              size="sm"
              variant="ghost"
              className="text-danger hover:bg-danger-surface hover:text-danger"
              aria-label={t("Revoke {name}", { name: token.device_name })}
              disabled={revokedAt !== null || revokingId === token.token_id}
              onClick={() => setConfirmingTokenId(token.token_id)}
            >
              {t("Revoke")}
            </Button>
          )}
        </div>
        {confirming ? (
          <div className="flex flex-col gap-2 border-t border-border pt-2">
            <p className="text-xs text-muted-foreground">
              {t("Revoke “{name}”? It will need to pair again.", {
                name: token.device_name,
              })}
            </p>
            <div className="flex justify-end gap-2">
              <Button
                size="sm"
                variant="ghost"
                onClick={() => setConfirmingTokenId(null)}
              >
                {t("Cancel")}
              </Button>
              <Button
                size="sm"
                variant="danger"
                disabled={revokingId === token.token_id}
                onClick={() => void revoke(token.token_id)}
              >
                {t("Revoke device")}
              </Button>
            </div>
          </div>
        ) : null}
      </li>
    );
  };

  const renderCategory = () => {
    switch (category) {
      case "appearance":
        return (
          <div className="flex flex-col gap-5">
            <section className="flex flex-col gap-2">
              <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
                {t("Language")}
              </h3>
              <p className="text-[0.65rem] text-muted-foreground">
                {t("Display language for Braid's interface.")}
              </p>
              <fieldset
                aria-label={t("Language")}
                className="m-0 grid grid-cols-2 gap-2 border-0 p-0"
              >
                {LANGUAGE_OPTIONS.map(({ value, label, sublabel }) => {
                  const selected = languagePreference === value;
                  return (
                    <button
                      key={value}
                      type="button"
                      aria-pressed={selected}
                      onClick={() => onLanguagePreferenceChange?.(value)}
                      className={cn(
                        "flex items-center gap-2 rounded-md border p-2 text-left text-xs font-medium transition-colors",
                        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                        selected
                          ? "border-accent bg-surface-raised text-foreground ring-2 ring-accent"
                          : "border-border text-muted-foreground hover:border-border-strong hover:bg-surface-muted hover:text-foreground",
                      )}
                    >
                      <span
                        aria-hidden="true"
                        className={cn(
                          "flex size-4 shrink-0 items-center justify-center rounded-full border",
                          selected
                            ? "border-accent bg-accent text-accent-foreground"
                            : "border-border bg-surface",
                        )}
                      >
                        {selected ? <Check className="size-3" /> : null}
                      </span>
                      <span className="flex min-w-0 flex-col">
                        <span className="truncate text-foreground">
                          {label}
                        </span>
                        <span className="truncate text-[0.65rem] text-muted-foreground">
                          {t(sublabel)}
                        </span>
                      </span>
                    </button>
                  );
                })}
              </fieldset>
              <p className="text-[0.65rem] text-muted-foreground">
                {t("Applies immediately and is saved on this device.")}
              </p>
            </section>
            <section className="flex flex-col gap-2">
              <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
                {t("Theme")}
              </h3>
              <div
                role="toolbar"
                aria-label={t("Appearance")}
                className="grid grid-cols-3 gap-2"
              >
                {APPEARANCE_OPTIONS.map(({ value, label, icon: Icon }) => (
                  <button
                    key={value}
                    type="button"
                    aria-label={t(label)}
                    aria-pressed={themePreference === value}
                    onClick={() => onThemePreferenceChange?.(value)}
                    className={cn(
                      "flex flex-col items-center gap-2 rounded-md border p-2 text-xs font-medium transition-colors",
                      "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      themePreference === value
                        ? "border-accent bg-surface-raised text-foreground ring-2 ring-accent"
                        : "border-border text-muted-foreground hover:border-border-strong hover:bg-surface-muted hover:text-foreground",
                    )}
                  >
                    <ThemePreview preference={value} />
                    <span className="inline-flex items-center gap-1.5">
                      <Icon aria-hidden="true" className="size-3.5" />
                      {t(label)}
                    </span>
                  </button>
                ))}
              </div>
              <p className="text-[0.65rem] text-muted-foreground">
                {t("System follows your computer's appearance setting.")}
              </p>
            </section>
            {onSeasonalEffectsChange ? (
              <section className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface p-3">
                <div className="flex min-w-0 items-start gap-2">
                  <Snowflake
                    aria-hidden="true"
                    className="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
                  />
                  <div className="flex min-w-0 flex-col">
                    <span className="text-sm font-medium text-foreground">
                      {t("Seasonal Effects")}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {t(
                        "Show gentle snowfall, a snow cap and corner frost in the composer.",
                      )}
                    </span>
                  </div>
                </div>
                <button
                  type="button"
                  aria-label={t("Seasonal Effects")}
                  aria-pressed={seasonalEffects}
                  onClick={() => onSeasonalEffectsChange(!seasonalEffects)}
                  className={cn(
                    "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    seasonalEffects
                      ? "border-accent bg-accent"
                      : "border-border bg-surface-muted",
                  )}
                >
                  <span
                    aria-hidden="true"
                    className={cn(
                      "inline-block size-3.5 rounded-full shadow-sm transition-transform",
                      seasonalEffects
                        ? "translate-x-4 bg-accent-foreground"
                        : "translate-x-0.5 bg-surface-raised",
                    )}
                  />
                </button>
              </section>
            ) : null}
          </div>
        );
      case "composer":
        return (
          <ComposerSettingsPanel
            availableProviders={availableProviders}
            composerDefaults={composerDefaults}
            onComposerDefaultsChange={onComposerDefaultsChange}
            analysisRunner={analysisRunner}
            onAnalysisRunnerChange={onAnalysisRunnerChange}
            favoriteModels={favoriteModels}
            onToggleFavoriteModel={onToggleFavoriteModel}
          />
        );
      case "shortcuts":
        return newThreadShortcut !== undefined &&
          onChangeNewThreadShortcut !== undefined ? (
          <ShortcutSettings
            newThreadShortcut={newThreadShortcut}
            onChangeNewThreadShortcut={onChangeNewThreadShortcut}
          />
        ) : (
          <p className="text-xs text-muted-foreground">
            {t("Shortcut settings are not available on this host.")}
          </p>
        );
      case "notifications":
        return <NotificationsSettingsPanel />;
      case "projects":
        return (
          <section className="flex flex-col gap-3">
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
                {t("Projects")}
              </h3>
              <span className="text-xs text-muted-foreground">
                {projects.length}
              </span>
            </div>
            {projects.length === 0 ? (
              <p className="text-xs text-muted-foreground">
                {t("No projects registered on this host.")}
              </p>
            ) : (
              <ul className="flex flex-col gap-2">
                {projects.map((project) => {
                  const projectId = project.project_id;
                  const pending = projectId in updatingProjects;
                  const checked = project.auto_worktree === true;
                  return (
                    <li
                      key={projectId}
                      ref={(element) => {
                        if (element) {
                          projectCards.current.set(projectId, element);
                        } else {
                          projectCards.current.delete(projectId);
                        }
                      }}
                      data-project-card={projectId}
                      tabIndex={-1}
                      className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3 outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="flex min-w-0 flex-col">
                          <span className="truncate text-sm font-medium text-foreground">
                            {project.name}
                          </span>
                          <span
                            className="truncate text-xs text-muted-foreground"
                            title={project.root_path}
                          >
                            {project.root_path}
                          </span>
                        </div>
                        <Badge tone="neutral">{project.default_branch}</Badge>
                      </div>
                      <div className="flex items-center justify-between gap-3 border-t border-border pt-3">
                        <div className="flex min-w-0 flex-col">
                          <span className="text-xs font-medium text-foreground">
                            {t("Auto worktree")}
                          </span>
                          <span className="text-[0.65rem] text-muted-foreground">
                            {t(
                              "Automatically create an isolated Git worktree for new threads.",
                            )}
                          </span>
                        </div>
                        <label
                          htmlFor={`project-auto-worktree-${projectId}`}
                          className="relative inline-flex shrink-0 cursor-pointer items-center"
                        >
                          <input
                            id={`project-auto-worktree-${projectId}`}
                            type="checkbox"
                            aria-label={t("Auto worktree for {name}", {
                              name: project.name,
                            })}
                            className="peer sr-only"
                            checked={checked}
                            disabled={pending}
                            onChange={(event) =>
                              void toggleProject(project, event.target.checked)
                            }
                          />
                          <span
                            aria-hidden="true"
                            className={cn(
                              "relative inline-block h-5 w-9 rounded-full border transition-colors",
                              "peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-focus",
                              checked
                                ? "border-accent bg-accent"
                                : "border-border bg-surface-muted",
                              pending && "opacity-45",
                            )}
                          >
                            <span
                              aria-hidden="true"
                              className={cn(
                                "absolute top-1/2 left-0.5 size-4 -translate-y-1/2 rounded-full shadow-sm transition-transform",
                                checked
                                  ? "translate-x-4 bg-accent-foreground"
                                  : "bg-surface-raised",
                              )}
                            />
                          </span>
                        </label>
                      </div>
                      {onLoadWorktreeConfig && onSaveWorktreeConfig ? (
                        <div className="flex items-center justify-between gap-3 border-t border-border pt-3">
                          <div className="flex min-w-0 flex-col">
                            <span className="text-xs font-medium text-foreground">
                              {t("Worktree cold start")}
                            </span>
                            <span className="text-[0.65rem] text-muted-foreground">
                              {t(
                                "Copy ignored files, share directories and run setup actions for new worktrees.",
                              )}
                            </span>
                          </div>
                          <Button
                            size="sm"
                            variant="outline"
                            data-testid={`worktree-config-toggle-${projectId}`}
                            onClick={() =>
                              setExpandedWorktreeProject((current) =>
                                current === projectId ? null : projectId,
                              )
                            }
                          >
                            {expandedWorktreeProject === projectId
                              ? t("Hide")
                              : t("Configure")}
                          </Button>
                        </div>
                      ) : null}
                      {expandedWorktreeProject === projectId &&
                      onLoadWorktreeConfig &&
                      onSaveWorktreeConfig ? (
                        <ProjectWorktreeConfigPanel
                          project={project}
                          loadConfig={onLoadWorktreeConfig}
                          saveConfig={onSaveWorktreeConfig}
                          editableByHost={
                            descriptor?.capabilities
                              .supports_worktree_bootstrap === true
                          }
                          onClose={() => setExpandedWorktreeProject(null)}
                        />
                      ) : null}
                      {projectErrors[projectId] ? (
                        <p role="alert" className="text-xs text-danger">
                          {projectErrors[projectId]}
                        </p>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        );
      case "providers":
        return checks !== undefined || availableProviders !== undefined ? (
          <ProviderSettingsPanel
            checks={checks ?? null}
            availableProviders={availableProviders}
            checking={providerChecking}
            checkError={providerCheckError}
            job={providerJob}
            startError={providerStartError}
            providerError={providerError}
            runningProviderId={providerRunningId}
            onStart={onStartProviderUpdate}
            onCheck={onCheckProviders}
            onOpenSetup={onOpenFirstRunGuide}
            agentSetupEnabled={agentSetupEnabled}
            updateChecks={updateChecks}
            onUpdateChecksChange={onUpdateChecksChange}
          />
        ) : (
          <p className="text-xs text-muted-foreground">
            {t("Provider updates are not available for this host.")}
          </p>
        );
      case "hosts":
        return (
          <HostsSettingsPanel
            descriptor={descriptor}
            hosts={hosts}
            activeHostId={activeHostId}
            onAddHost={onAddHost}
            onEditHost={onEditHost}
            onToggleHost={onToggleHost}
            onRemoveHost={onRemoveHost}
          />
        );
      case "cli":
        return (
          <CliControlSettingsPanel
            loadStatus={onLoadCliControl}
            setEnabled={onSetCliControl}
            installSkill={onInstallBraidSkill}
          />
        );
      case "devices":
        return (
          <section className="flex flex-col gap-3">
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
                {t("Paired devices")}
              </h3>
              <span className="text-xs text-muted-foreground">
                {t("{count} active", { count: activeDevices.length })}
              </span>
            </div>
            {loading ? (
              <p className="text-xs text-muted-foreground">
                {t("Loading devices…")}
              </p>
            ) : devices.length === 0 ? (
              loadError ? null : (
                <p className="text-xs text-muted-foreground">
                  {t("No paired devices.")}
                </p>
              )
            ) : (
              <div className="flex flex-col gap-3">
                {activeDevices.length > 0 ? (
                  <ul className="flex flex-col gap-2">
                    {activeDevices.map(deviceRow)}
                  </ul>
                ) : null}
                {revokedDevices.length > 0 ? (
                  <section
                    aria-label={t("Revoked devices")}
                    className="flex flex-col gap-2"
                  >
                    <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                      {t("Revoked")}
                    </h3>
                    <ul className="flex flex-col gap-2">
                      {revokedDevices.map(deviceRow)}
                    </ul>
                  </section>
                ) : null}
              </div>
            )}
            {loadError ? (
              <p className="text-xs text-danger" role="alert">
                {loadError}
              </p>
            ) : null}
            {revokeError ? (
              <p className="text-xs text-danger" role="alert">
                {revokeError}
              </p>
            ) : null}
          </section>
        );
      case "about":
        return (
          <AboutSettingsPanel
            descriptor={descriptor}
            exporting={exporting}
            exportError={exportError}
            onExport={() => void exportBundle()}
            desktopUpdate={desktopUpdate}
          />
        );
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) {
          requestClose();
        }
      }}
      title={t("Settings")}
      description={t("Projects, paired devices and host diagnostics.")}
      bare
      className="flex h-[min(690px,86vh)] w-[min(1000px,94vw)] max-h-none max-w-none flex-row overflow-hidden p-0"
    >
      <aside className="flex w-[236px] shrink-0 flex-col border-r border-border bg-surface p-3">
        <div className="flex flex-col gap-2 px-1 pb-3">
          <div className="flex items-center justify-between gap-2">
            <div className="text-base font-semibold text-foreground">
              {t("Settings")}
            </div>
          </div>
          <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
            <span
              aria-hidden="true"
              className="size-1.5 shrink-0 rounded-full bg-success"
            />
            <span
              className="truncate"
              title={descriptor?.display_name ?? t("Active host")}
            >
              {descriptor?.display_name ?? t("Active host")}
            </span>
          </div>
        </div>
        <nav
          aria-label={t("Settings categories")}
          className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto"
        >
          {SETTINGS_CATEGORIES.map((entry) => {
            const Icon = entry.icon;
            const count = categoryCounts[entry.id] ?? 0;
            return (
              <button
                key={entry.id}
                type="button"
                aria-current={category === entry.id ? "page" : undefined}
                onClick={() => setCategory(entry.id)}
                className={cn(
                  "flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-sm transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  category === entry.id
                    ? "bg-surface-raised font-medium text-foreground shadow-sm"
                    : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                )}
              >
                <Icon aria-hidden="true" className="size-4 shrink-0" />
                <span className="min-w-0 flex-1 truncate">
                  {t(entry.label)}
                </span>
                {count > 0 ? (
                  <span
                    aria-hidden="true"
                    className="rounded-full border border-border bg-surface-muted px-1.5 py-0.5 text-[0.6rem] font-medium text-muted-foreground tabular-nums"
                  >
                    {count}
                  </span>
                ) : null}
              </button>
            );
          })}
        </nav>
        <div className="mt-auto flex flex-col gap-2 border-t border-border pt-3">
          <Button size="sm" className="w-full" onClick={requestClose}>
            {t("Done")}
          </Button>
          <p className="text-center text-[0.65rem] text-muted-foreground">
            Braid {descriptor?.server_version ?? t("local")}
          </p>
        </div>
      </aside>
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="flex items-start justify-between gap-3 border-b border-border px-5 py-4">
          <div className="flex min-w-0 flex-col gap-1">
            <h2 className="text-base font-semibold text-foreground">
              {t(activeCategory.label)}
            </h2>
            <p className="text-xs text-muted-foreground">
              {t(activeCategory.description)}
            </p>
          </div>
          <Button
            size="sm"
            variant="ghost"
            aria-label={t("Close settings")}
            title={t("Close")}
            className="size-7 shrink-0 px-0"
            onClick={requestClose}
          >
            <X aria-hidden="true" className="size-4" />
          </Button>
        </header>
        <div
          ref={scrollContainer}
          className="min-h-0 flex-1 overflow-y-auto p-5"
        >
          {renderCategory()}
        </div>
      </div>
    </Dialog>
  );
}
