import type {
  PluginActionResponse,
  PluginExecutionProfile,
  PluginInstallRequest,
  PluginListResponse,
  PluginPanelContribution,
  PluginSettingsResponse,
  PluginSettingsUpdateRequest,
  PluginSummary,
  PluginUpdateRequest,
  PluginValidateRequest,
  PluginValidationReport,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  ArrowLeft,
  CheckCircle2,
  Download,
  FolderInput,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldAlert,
  Trash2,
  XCircle,
} from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { failureOr } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { PluginSettingsForm } from "./PluginSettingsForm";
import {
  countAvailablePluginUpdates,
  countInstalledPlugins,
  isPluginUpdateAvailable,
  pluginHasSettingsPage,
} from "./plugin-registry";

/** Marketplace filter tabs. */
export type PluginMarketplaceFilter =
  | "all"
  | "installed"
  | "not-installed"
  | "updates";

/** Host API surface consumed by the marketplace page. */
export type PluginMarketplaceClient = {
  listPlugins: () => Promise<PluginListResponse>;
  validatePlugin: (
    request: PluginValidateRequest,
  ) => Promise<PluginValidationReport>;
  installPlugin: (
    request: PluginInstallRequest,
  ) => Promise<PluginActionResponse>;
  enablePlugin: (key: string) => Promise<PluginActionResponse>;
  disablePlugin: (key: string) => Promise<PluginActionResponse>;
  updatePlugin: (
    key: string,
    request?: PluginUpdateRequest,
  ) => Promise<PluginActionResponse>;
  rollbackPlugin: (key: string) => Promise<PluginActionResponse>;
  uninstallPlugin: (
    key: string,
    options?: { purgeData?: boolean },
  ) => Promise<PluginActionResponse>;
  getPluginSettings: (key: string) => Promise<PluginSettingsResponse>;
  updatePluginSettings: (
    key: string,
    request: PluginSettingsUpdateRequest,
  ) => Promise<PluginSettingsResponse>;
};

export type PluginMarketplacePageProps = {
  client: PluginMarketplaceClient;
  /** External plugin list from the host store; when omitted the page loads it. */
  plugins?: readonly PluginSummary[];
  /** Controlled loading flag from the host store. */
  loading?: boolean;
  /** Controlled load error from the host store. */
  error?: string | null;
  /** Host plugin revision; a change re-fetches the list when uncontrolled. */
  revision?: number;
  /** True when this connection cannot manage plugins (for example offline). */
  readOnly?: boolean;
  /** Configured marketplace catalog sources; defaults to the fetched list. */
  catalogSources?: readonly string[];
  /** Re-read request used by Refresh / Retry. */
  onReload?: () => void;
  /** Receives every refreshed or mutated plugin list snapshot. */
  onPluginsChanged?: (response: PluginListResponse) => void;
  /** Returns to the main workspace. */
  onBack?: () => void;
  /** Opens a plugin-contributed panel in the right-hand workbench. */
  onOpenPanel?: (plugin: PluginSummary, panel: PluginPanelContribution) => void;
  /** Opens Settings at the plugin's primary settings section. */
  onConfigurePlugin?: (plugin: PluginSummary) => void;
  className?: string;
};

type Feedback = {
  tone: "success" | "warning" | "danger";
  message: string;
};

type PendingGrowth = {
  mode: "install" | "update";
  pluginKey: string;
};

type ActionFallback = {
  key: string;
  remove?: boolean;
  mutate?: (plugin: PluginSummary) => PluginSummary;
};

const TABS: readonly { id: PluginMarketplaceFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "installed", label: "Installed" },
  { id: "not-installed", label: "Not installed" },
  { id: "updates", label: "Updates" },
];

function executionTone(execution: PluginExecutionProfile): BadgeTone {
  switch (execution) {
    case "data":
      return "neutral";
    case "declarative":
      return "info";
    case "sandboxed-ui":
      return "info";
    case "sidecar":
      return "warning";
    default:
      return "neutral";
  }
}

function executionLabel(execution: PluginExecutionProfile): string {
  switch (execution) {
    case "data":
      return "data";
    case "declarative":
      return "declarative";
    case "sandboxed-ui":
      return "sandboxed-ui";
    case "sidecar":
      return "sidecar";
    default:
      return "unknown";
  }
}

function statusTone(plugin: PluginSummary): BadgeTone {
  if (plugin.status === "error") return "danger";
  if (plugin.status === "active") return "success";
  if (plugin.status === "disabled") return "neutral";
  if (plugin.status === "installed") return "info";
  return "neutral";
}

function statusLabel(plugin: PluginSummary): string {
  switch (plugin.status) {
    case "available":
      return "Available";
    case "installed":
      return "Installed";
    case "active":
      return "Active";
    case "disabled":
      return "Disabled";
    case "error":
      return "Error";
    default:
      return "Unknown";
  }
}

function matchesFilter(
  plugin: PluginSummary,
  filter: PluginMarketplaceFilter,
): boolean {
  switch (filter) {
    case "installed":
      return plugin.installed;
    case "not-installed":
      return !plugin.installed;
    case "updates":
      return isPluginUpdateAvailable(plugin);
    default:
      return true;
  }
}

function matchesQuery(plugin: PluginSummary, query: string): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) {
    return true;
  }
  return [
    plugin.name,
    plugin.qualified_key,
    plugin.description,
    plugin.publisher,
    plugin.categories.join(" "),
  ]
    .join(" ")
    .toLowerCase()
    .includes(needle);
}

function FeedbackBanner({ feedback }: { feedback: Feedback }) {
  const danger = feedback.tone === "danger";
  const warning = feedback.tone === "warning";
  return (
    <div
      role={danger ? "alert" : "status"}
      className={cn(
        "flex items-start gap-2 rounded-lg border px-3 py-2 text-xs leading-relaxed",
        danger
          ? "border-danger/35 bg-danger-surface text-danger"
          : warning
            ? "border-warning/35 bg-warning-surface text-warning"
            : "border-success/35 bg-success-surface text-success",
      )}
    >
      {danger || warning ? (
        <AlertTriangle
          aria-hidden="true"
          className="mt-0.5 size-3.5 shrink-0"
        />
      ) : (
        <CheckCircle2 aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
      )}
      <span className="min-w-0 [overflow-wrap:anywhere]">
        {feedback.message}
      </span>
    </div>
  );
}

function PluginCard({
  plugin,
  selected,
  readOnly,
  busy,
  onSelect,
  onToggle,
  onInstall,
  onUpdate,
}: {
  plugin: PluginSummary;
  selected: boolean;
  readOnly: boolean;
  busy: boolean;
  onSelect: () => void;
  onToggle: () => void;
  onInstall: () => void;
  onUpdate: () => void;
}) {
  const updateAvailable = isPluginUpdateAvailable(plugin);
  return (
    <article
      aria-label={plugin.name}
      data-selected={selected || undefined}
      onClick={onSelect}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onSelect();
        }
      }}
      className={cn(
        "flex min-w-0 cursor-pointer flex-col gap-2 rounded-card border bg-surface-raised p-3 transition-colors",
        selected
          ? "border-accent ring-1 ring-accent/30"
          : "border-border hover:border-border-strong",
      )}
    >
      <div className="flex items-start justify-between gap-2">
        <div className="flex min-w-0 flex-col gap-0.5">
          <button
            type="button"
            className="truncate text-left text-sm font-semibold text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            onClick={(event) => {
              event.stopPropagation();
              onSelect();
            }}
          >
            {plugin.name}
          </button>
          <span className="truncate font-mono text-2xs text-muted-foreground">
            {plugin.qualified_key}
          </span>
        </div>
        {plugin.installed ? (
          <button
            type="button"
            role="switch"
            aria-checked={plugin.enabled}
            aria-label={`Toggle ${plugin.name}`}
            disabled={readOnly || busy}
            onClick={(event) => {
              event.stopPropagation();
              onToggle();
            }}
            className={cn(
              "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45",
              plugin.enabled
                ? "border-accent bg-accent"
                : "border-border-strong bg-surface-muted",
            )}
          >
            <span
              aria-hidden="true"
              className={cn(
                "block size-3.5 rounded-full bg-background transition-transform",
                plugin.enabled ? "translate-x-[18px]" : "translate-x-[3px]",
              )}
            />
          </button>
        ) : null}
      </div>

      <div className="flex flex-wrap items-center gap-1.5">
        <Badge tone={plugin.official ? "info" : "neutral"}>
          {plugin.official ? "Official" : "Community"}
        </Badge>
        <Badge tone={executionTone(plugin.execution)}>
          {executionLabel(plugin.execution)}
        </Badge>
        <Badge tone="neutral">Version {plugin.version}</Badge>
        {updateAvailable ? (
          <Badge tone="warning">
            Update available · {plugin.latest_version}
          </Badge>
        ) : null}
        {plugin.installed ? (
          <Badge tone={statusTone(plugin)}>{statusLabel(plugin)}</Badge>
        ) : null}
      </div>

      {plugin.description ? (
        <p className="line-clamp-2 text-xs leading-relaxed text-muted-foreground">
          {plugin.description}
        </p>
      ) : null}

      {plugin.categories.length > 0 ? (
        <div className="flex flex-wrap gap-1">
          {plugin.categories.map((category) => (
            <span
              key={category}
              className="rounded-full bg-surface-muted px-2 py-0.5 text-2xs text-muted-foreground"
            >
              {category}
            </span>
          ))}
        </div>
      ) : null}

      <div className="mt-auto flex items-center justify-end gap-2 pt-1">
        {!plugin.installed ? (
          <Button
            size="sm"
            disabled={readOnly || busy}
            onClick={(event) => {
              event.stopPropagation();
              onInstall();
            }}
          >
            <Download aria-hidden="true" className="size-3.5" />
            Install
          </Button>
        ) : updateAvailable ? (
          <Button
            size="sm"
            variant="secondary"
            disabled={readOnly || busy}
            onClick={(event) => {
              event.stopPropagation();
              onUpdate();
            }}
          >
            <RefreshCw aria-hidden="true" className="size-3.5" />
            Update
          </Button>
        ) : null}
      </div>
    </article>
  );
}

export function PluginMarketplacePage({
  client,
  plugins,
  loading,
  error,
  revision,
  readOnly = false,
  catalogSources,
  onReload,
  onPluginsChanged,
  onBack,
  onOpenPanel,
  onConfigurePlugin,
  className,
}: PluginMarketplacePageProps) {
  const pathInputId = useId();
  const purgeCheckboxId = useId();
  const controlled =
    plugins !== undefined || loading !== undefined || error !== undefined;

  const [fetchedPlugins, setFetchedPlugins] = useState<PluginSummary[]>([]);
  const [internalSources, setInternalSources] = useState<string[]>([]);
  const [loadState, setLoadState] = useState<"loading" | "ready" | "error">(
    controlled ? "ready" : "loading",
  );
  const [internalError, setInternalError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  const [filter, setFilter] = useState<PluginMarketplaceFilter>("all");
  const [query, setQuery] = useState("");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  const [pendingGrowth, setPendingGrowth] = useState<PendingGrowth | null>(
    null,
  );
  const [purgeData, setPurgeData] = useState(false);

  const [validateOpen, setValidateOpen] = useState(false);
  const [validatePath, setValidatePath] = useState("");
  const [validating, setValidating] = useState(false);
  const [validation, setValidation] = useState<PluginValidationReport | null>(
    null,
  );
  const [validationError, setValidationError] = useState<string | null>(null);
  const [installingValidated, setInstallingValidated] = useState(false);

  const onPluginsChangedRef = useRef(onPluginsChanged);
  onPluginsChangedRef.current = onPluginsChanged;

  const items = plugins ?? fetchedPlugins;
  const effectiveSources = catalogSources ?? internalSources;
  const isLoading =
    loading !== undefined
      ? loading
      : controlled
        ? false
        : loadState === "loading";
  const loadError =
    error !== undefined
      ? error
      : controlled
        ? null
        : loadState === "error"
          ? internalError
          : null;

  useEffect(() => {
    if (controlled) {
      return;
    }
    let cancelled = false;
    setLoadState("loading");
    setInternalError(null);
    void client
      .listPlugins()
      .then((response) => {
        if (cancelled) {
          return;
        }
        setFetchedPlugins(response.plugins);
        setInternalSources(response.catalog_sources);
        setLoadState("ready");
        onPluginsChangedRef.current?.(response);
      })
      .catch((caught: unknown) => {
        if (cancelled) {
          return;
        }
        setInternalError(failureOr(caught, "Could not load plugins."));
        setLoadState("error");
      });
    return () => {
      cancelled = true;
    };
  }, [client, controlled, reloadTick, revision]);

  useEffect(() => {
    if (
      selectedKey &&
      items.some((item) => item.qualified_key === selectedKey)
    ) {
      return;
    }
    setSelectedKey(items[0]?.qualified_key ?? null);
  }, [items, selectedKey]);

  const counts = useMemo(
    () => ({
      all: items.length,
      installed: countInstalledPlugins(items),
      "not-installed": items.filter((item) => !item.installed).length,
      updates: countAvailablePluginUpdates(items),
    }),
    [items],
  );

  const filtered = useMemo(
    () =>
      items.filter(
        (plugin) =>
          matchesFilter(plugin, filter) && matchesQuery(plugin, query),
      ),
    [filter, items, query],
  );

  const selectedPlugin = useMemo(
    () =>
      (selectedKey
        ? items.find((plugin) => plugin.qualified_key === selectedKey)
        : undefined) ??
      items[0] ??
      null,
    [items, selectedKey],
  );

  useEffect(() => {
    setPurgeData(false);
    setPendingGrowth(null);
  }, [selectedKey]);

  const refresh = () => {
    if (onReload) {
      onReload();
      return;
    }
    setReloadTick((tick) => tick + 1);
  };

  const applyActionResponse = (
    response: PluginActionResponse,
    fallback?: ActionFallback,
  ) => {
    const byKey = new Map(
      items.map((plugin) => [plugin.qualified_key, plugin]),
    );
    if (response.plugin) {
      byKey.set(response.plugin.qualified_key, response.plugin);
    } else if (fallback) {
      if (fallback.remove) {
        byKey.delete(fallback.key);
      } else {
        const existing = byKey.get(fallback.key);
        if (existing && fallback.mutate) {
          byKey.set(fallback.key, fallback.mutate(existing));
        }
      }
    }
    const nextItems = [...byKey.values()];
    setFetchedPlugins(nextItems);
    const sources = [...effectiveSources];
    setInternalSources(sources);
    onPluginsChangedRef.current?.({
      revision: response.revision,
      plugins: nextItems,
      catalog_sources: sources,
    });
  };

  const runSimpleAction = async (
    actionKey: string,
    action: () => Promise<PluginActionResponse>,
    fallback: ActionFallback,
    fallbackMessage: string,
  ): Promise<PluginActionResponse | null> => {
    if (readOnly || busy) {
      return null;
    }
    setBusy(actionKey);
    setFeedback(null);
    try {
      const response = await action();
      applyActionResponse(response, fallback);
      setFeedback({
        tone: "success",
        message: response.message || fallbackMessage,
      });
      return response;
    } catch (caught: unknown) {
      setFeedback({
        tone: "danger",
        message: failureOr(caught, "Plugin action failed."),
      });
      return null;
    } finally {
      setBusy(null);
    }
  };

  const handleToggle = async (plugin: PluginSummary) => {
    if (readOnly || busy || !plugin.installed) {
      return;
    }
    const key = plugin.qualified_key;
    if (plugin.enabled) {
      await runSimpleAction(
        `disable:${key}`,
        () => client.disablePlugin(key),
        {
          key,
          mutate: (current) => ({
            ...current,
            enabled: false,
            status: "disabled",
          }),
        },
        "Plugin disabled.",
      );
    } else {
      await runSimpleAction(
        `enable:${key}`,
        () => client.enablePlugin(key),
        {
          key,
          mutate: (current) => ({
            ...current,
            enabled: true,
            status: "active",
          }),
        },
        "Plugin enabled.",
      );
    }
  };

  const handleInstall = async (
    plugin: PluginSummary,
    approveAccessGrowth = false,
  ) => {
    if (readOnly || busy) {
      return;
    }
    const key = plugin.qualified_key;
    if (!approveAccessGrowth && plugin.access_growth) {
      setPendingGrowth({ mode: "install", pluginKey: key });
      return;
    }
    setBusy(`install:${key}`);
    setFeedback(null);
    try {
      const response = await client.installPlugin({
        source: plugin.source ?? { kind: "catalog", location: key },
        approve_access_growth: approveAccessGrowth,
      });
      if (!approveAccessGrowth && response.plugin?.access_growth) {
        applyActionResponse(response);
        setPendingGrowth({ mode: "install", pluginKey: key });
        setFeedback({
          tone: "warning",
          message:
            response.message ||
            "Permission growth requires explicit confirmation before install.",
        });
        return;
      }
      setPendingGrowth(null);
      applyActionResponse(response, {
        key,
        mutate: (current) => ({
          ...current,
          installed: true,
          enabled: true,
          status: "active",
        }),
      });
      setFeedback({
        tone: "success",
        message: response.message || "Plugin installed.",
      });
    } catch (caught: unknown) {
      const message = failureOr(caught, "Could not install plugin.");
      if (
        !approveAccessGrowth &&
        /access.?growth|permission|consent/i.test(message)
      ) {
        setPendingGrowth({ mode: "install", pluginKey: key });
        setFeedback({ tone: "warning", message });
      } else {
        setFeedback({ tone: "danger", message });
      }
    } finally {
      setBusy(null);
    }
  };

  const handleUpdate = async (
    plugin: PluginSummary,
    approveAccessGrowth = false,
  ) => {
    if (readOnly || busy) {
      return;
    }
    const key = plugin.qualified_key;
    if (!approveAccessGrowth && plugin.access_growth) {
      setPendingGrowth({ mode: "update", pluginKey: key });
      return;
    }
    setBusy(`update:${key}`);
    setFeedback(null);
    try {
      const response = await client.updatePlugin(key, {
        approve_access_growth: approveAccessGrowth,
      });
      if (!approveAccessGrowth && response.plugin?.access_growth) {
        applyActionResponse(response);
        setPendingGrowth({ mode: "update", pluginKey: key });
        setFeedback({
          tone: "warning",
          message:
            response.message ||
            "Permission growth requires explicit confirmation before update.",
        });
        return;
      }
      setPendingGrowth(null);
      applyActionResponse(response, {
        key,
        mutate: (current) => ({
          ...current,
          version: current.latest_version ?? current.version,
          latest_version: null,
          access_growth: false,
        }),
      });
      setFeedback({
        tone: "success",
        message: response.message || "Plugin updated.",
      });
    } catch (caught: unknown) {
      const message = failureOr(caught, "Could not update plugin.");
      if (
        !approveAccessGrowth &&
        /access.?growth|permission|consent/i.test(message)
      ) {
        setPendingGrowth({ mode: "update", pluginKey: key });
        setFeedback({ tone: "warning", message });
      } else {
        setFeedback({ tone: "danger", message });
      }
    } finally {
      setBusy(null);
    }
  };

  const handleRollback = async (plugin: PluginSummary) => {
    const key = plugin.qualified_key;
    await runSimpleAction(
      `rollback:${key}`,
      () => client.rollbackPlugin(key),
      {
        key,
        mutate: (current) => ({
          ...current,
          version: current.previous_version ?? current.version,
          previous_version: null,
        }),
      },
      "Plugin rolled back.",
    );
  };

  const handleUninstall = async (plugin: PluginSummary) => {
    const key = plugin.qualified_key;
    const response = await runSimpleAction(
      `uninstall:${key}`,
      () => client.uninstallPlugin(key, { purgeData }),
      { key, remove: true },
      "Plugin uninstalled.",
    );
    if (response) {
      setPurgeData(false);
    }
  };

  const handleValidate = async () => {
    const path = validatePath.trim();
    if (!path || validating || readOnly) {
      return;
    }
    setValidating(true);
    setValidation(null);
    setValidationError(null);
    try {
      const report = await client.validatePlugin({ path });
      setValidation(report);
    } catch (caught: unknown) {
      setValidationError(
        failureOr(caught, "Could not validate plugin package."),
      );
    } finally {
      setValidating(false);
    }
  };

  const handleInstallValidated = async () => {
    const path = validatePath.trim();
    if (!path || !validation?.valid || installingValidated || readOnly) {
      return;
    }
    setInstallingValidated(true);
    setValidationError(null);
    try {
      const response = await client.installPlugin({
        source: { kind: "local-path", location: path },
        approve_access_growth: false,
      });
      applyActionResponse(response);
      if (response.plugin) {
        setSelectedKey(response.plugin.qualified_key);
      }
      setFeedback({
        tone: "success",
        message: response.message || "Plugin installed.",
      });
      setValidateOpen(false);
    } catch (caught: unknown) {
      setValidationError(failureOr(caught, "Could not install plugin."));
    } finally {
      setInstallingValidated(false);
    }
  };

  const openValidateDialog = () => {
    setValidateOpen(true);
    setValidatePath("");
    setValidation(null);
    setValidationError(null);
  };

  const growthForSelected =
    selectedPlugin &&
    pendingGrowth &&
    pendingGrowth.pluginKey === selectedPlugin.qualified_key
      ? pendingGrowth
      : null;

  return (
    <section
      className={cn(
        "flex min-h-0 min-w-0 flex-1 flex-col bg-background text-foreground",
        className,
      )}
      aria-label="Plugin marketplace"
    >
      <header className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-surface px-4 py-3">
        <div className="flex min-w-0 items-center gap-2">
          {onBack ? (
            <Button
              size="sm"
              variant="ghost"
              aria-label="Back to workspace"
              onClick={onBack}
            >
              <ArrowLeft aria-hidden="true" className="size-4" />
            </Button>
          ) : null}
          <div className="min-w-0">
            <h1 className="text-sm font-semibold text-foreground">
              Plugin Marketplace
            </h1>
            <p className="text-2xs text-muted-foreground">
              {countInstalledPlugins(items)} installed ·{" "}
              {countAvailablePluginUpdates(items)} updates available
            </p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant="secondary"
            disabled={readOnly}
            onClick={openValidateDialog}
          >
            <FolderInput aria-hidden="true" className="size-3.5" />
            Install / Validate Local Path
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={isLoading}
            onClick={refresh}
          >
            <RefreshCw aria-hidden="true" className="size-3.5" />
            Refresh
          </Button>
        </div>
      </header>

      {readOnly ? (
        <div
          role="status"
          className="mx-4 mt-3 flex items-center gap-2 rounded-lg border border-warning/35 bg-warning-surface px-3 py-2 text-xs text-warning"
        >
          <ShieldAlert aria-hidden="true" className="size-4 shrink-0" />
          Read-only: plugin changes are disabled on this host.
        </div>
      ) : null}

      <div className="flex flex-wrap items-center justify-between gap-2 px-4 pt-3">
        <div
          role="tablist"
          aria-label="Plugin filters"
          className="flex flex-wrap items-center gap-1"
        >
          {TABS.map((tab) => {
            const active = filter === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setFilter(tab.id)}
                className={cn(
                  "inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  active
                    ? "bg-accent/15 text-accent"
                    : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                )}
              >
                {tab.label}
                <span className="rounded-full bg-surface-muted px-1.5 text-2xs text-muted-foreground">
                  {counts[tab.id]}
                </span>
              </button>
            );
          })}
        </div>
        <div className="relative min-w-[180px] flex-1 sm:max-w-xs">
          <Search
            aria-hidden="true"
            className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            aria-label="Search plugins"
            placeholder="Search plugins…"
            value={query}
            onChange={(event) => setQuery(event.currentTarget.value)}
            className="h-8 pl-7 text-xs"
          />
        </div>
      </div>

      {feedback ? (
        <div className="px-4 pt-3">
          <FeedbackBanner feedback={feedback} />
        </div>
      ) : null}

      {loadError ? (
        <div
          role="alert"
          className="mx-4 mt-3 flex items-center justify-between gap-2 rounded-lg border border-danger/35 bg-danger-surface px-3 py-2 text-xs text-danger"
        >
          <span className="min-w-0 [overflow-wrap:anywhere]">{loadError}</span>
          <Button size="sm" variant="secondary" onClick={refresh}>
            Retry
          </Button>
        </div>
      ) : null}

      {isLoading ? (
        <div
          role="status"
          aria-label="Loading plugins"
          className="grid gap-3 p-4 sm:grid-cols-2 xl:grid-cols-3"
        >
          {[0, 1, 2, 3, 4, 5].map((index) => (
            <div
              key={index}
              className="flex flex-col gap-2 rounded-card border border-border bg-surface-raised p-3"
            >
              <Skeleton className="h-4 w-1/2 rounded-md" />
              <Skeleton className="h-3 w-3/4 rounded-md" />
              <Skeleton className="h-12 w-full rounded-md" />
              <Skeleton className="h-7 w-20 self-end rounded-md" />
            </div>
          ))}
        </div>
      ) : (
        <div className="grid min-h-0 flex-1 gap-4 p-4 lg:grid-cols-[minmax(0,1fr)_minmax(320px,420px)]">
          <div className="min-w-0">
            {filtered.length === 0 ? (
              <div className="flex flex-col items-center justify-center gap-2 rounded-card border border-dashed border-border bg-surface p-8 text-center">
                <p className="text-sm font-medium text-foreground">
                  {query.trim()
                    ? "No plugins match your search."
                    : filter === "updates"
                      ? "No plugin updates available."
                      : filter === "installed"
                        ? "No plugins installed yet."
                        : filter === "not-installed"
                          ? "Every available plugin is installed."
                          : "No plugins available."}
                </p>
                <p className="text-xs text-muted-foreground">
                  Install a local package or adjust the filters to browse
                  plugins.
                </p>
                {query.trim() || filter !== "all" ? (
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => {
                      setQuery("");
                      setFilter("all");
                    }}
                  >
                    Clear filters
                  </Button>
                ) : null}
              </div>
            ) : (
              <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
                {filtered.map((plugin) => (
                  <PluginCard
                    key={plugin.qualified_key}
                    plugin={plugin}
                    selected={
                      plugin.qualified_key === selectedPlugin?.qualified_key
                    }
                    readOnly={readOnly}
                    busy={busy !== null}
                    onSelect={() => setSelectedKey(plugin.qualified_key)}
                    onToggle={() => void handleToggle(plugin)}
                    onInstall={() => void handleInstall(plugin)}
                    onUpdate={() => void handleUpdate(plugin)}
                  />
                ))}
              </div>
            )}
            {effectiveSources.length > 0 ? (
              <p className="mt-3 text-2xs text-muted-foreground">
                Catalog sources: {effectiveSources.join(", ")}
              </p>
            ) : null}
          </div>

          <aside className="flex min-w-0 flex-col gap-3 rounded-card border border-border bg-surface p-3">
            {selectedPlugin ? (
              <>
                <div className="flex items-start justify-between gap-2">
                  <div className="flex min-w-0 flex-col gap-1">
                    <h2 className="truncate text-base font-semibold text-foreground">
                      {selectedPlugin.name}
                    </h2>
                    <code className="font-mono text-2xs text-muted-foreground [overflow-wrap:anywhere]">
                      {selectedPlugin.qualified_key}
                    </code>
                  </div>
                  <Badge tone={selectedPlugin.official ? "info" : "neutral"}>
                    {selectedPlugin.official ? "Official" : "Community"}
                  </Badge>
                </div>

                {selectedPlugin.description ? (
                  <p className="text-xs leading-relaxed text-muted-foreground">
                    {selectedPlugin.description}
                  </p>
                ) : null}

                {selectedPlugin.error_message ? (
                  <div
                    role="alert"
                    className="rounded-lg border border-danger/35 bg-danger-surface px-3 py-2 text-xs text-danger"
                  >
                    {selectedPlugin.error_message}
                  </div>
                ) : null}

                <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 rounded-lg border border-border bg-surface-raised p-3 text-xs">
                  <dt className="text-muted-foreground">Execution</dt>
                  <dd>
                    <Badge tone={executionTone(selectedPlugin.execution)}>
                      {executionLabel(selectedPlugin.execution)}
                    </Badge>
                  </dd>
                  <dt className="text-muted-foreground">Version</dt>
                  <dd className="text-foreground">
                    {selectedPlugin.version}
                    {selectedPlugin.latest_version &&
                    isPluginUpdateAvailable(selectedPlugin) ? (
                      <span className="ml-1 text-warning">
                        → {selectedPlugin.latest_version}
                      </span>
                    ) : null}
                  </dd>
                  <dt className="text-muted-foreground">Status</dt>
                  <dd>
                    <Badge tone={statusTone(selectedPlugin)}>
                      {statusLabel(selectedPlugin)}
                    </Badge>
                  </dd>
                  <dt className="text-muted-foreground">Content hash</dt>
                  <dd className="min-w-0 font-mono text-2xs text-foreground [overflow-wrap:anywhere]">
                    {selectedPlugin.content_hash ?? "Not installed"}
                  </dd>
                  <dt className="text-muted-foreground">Engine</dt>
                  <dd className="font-mono text-2xs text-foreground">
                    {selectedPlugin.manifest?.engines.braid ?? "Not declared"}
                  </dd>
                  <dt className="text-muted-foreground">Source</dt>
                  <dd className="min-w-0 text-foreground [overflow-wrap:anywhere]">
                    {selectedPlugin.source
                      ? `${selectedPlugin.source.kind}: ${selectedPlugin.source.location}`
                      : "Catalog"}
                  </dd>
                </dl>

                {selectedPlugin.access_growth ? (
                  <div
                    role="alert"
                    className="flex items-start gap-2 rounded-lg border border-warning/35 bg-warning-surface px-3 py-2 text-xs text-warning"
                  >
                    <AlertTriangle
                      aria-hidden="true"
                      className="mt-0.5 size-3.5 shrink-0"
                    />
                    <span>
                      Access growth: this plugin's next version expands its
                      execution profile or capabilities and needs explicit
                      confirmation.
                    </span>
                  </div>
                ) : null}

                {growthForSelected ? (
                  <div
                    role="alert"
                    className="flex flex-col gap-2 rounded-lg border border-warning/35 bg-warning-surface p-3 text-xs text-warning"
                  >
                    <span className="font-semibold">
                      Permission growth requires confirmation
                    </span>
                    <span>
                      {growthForSelected.mode === "update"
                        ? "Confirm the expanded capabilities or execution tier before hot-updating this plugin."
                        : "Confirm the requested host capabilities before installing this plugin."}
                    </span>
                    <div className="flex items-center gap-2">
                      <Button
                        size="sm"
                        disabled={readOnly || busy !== null}
                        onClick={() => {
                          if (growthForSelected.mode === "update") {
                            void handleUpdate(selectedPlugin, true);
                          } else {
                            void handleInstall(selectedPlugin, true);
                          }
                        }}
                      >
                        Confirm {growthForSelected.mode}
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={busy !== null}
                        onClick={() => setPendingGrowth(null)}
                      >
                        Cancel
                      </Button>
                    </div>
                  </div>
                ) : null}

                <div className="flex flex-wrap items-center gap-2">
                  {!selectedPlugin.installed ? (
                    <Button
                      size="sm"
                      disabled={readOnly || busy !== null}
                      onClick={() => void handleInstall(selectedPlugin)}
                    >
                      <Download aria-hidden="true" className="size-3.5" />
                      Install
                    </Button>
                  ) : (
                    <>
                      {selectedPlugin.enabled &&
                      pluginHasSettingsPage(selectedPlugin) ? (
                        <Button
                          size="sm"
                          variant="secondary"
                          disabled={!onConfigurePlugin}
                          onClick={() => onConfigurePlugin?.(selectedPlugin)}
                        >
                          Configure
                        </Button>
                      ) : null}
                      <Button
                        size="sm"
                        variant="secondary"
                        disabled={readOnly || busy !== null}
                        onClick={() => void handleToggle(selectedPlugin)}
                      >
                        {selectedPlugin.enabled ? "Disable" : "Enable"}
                      </Button>
                      {isPluginUpdateAvailable(selectedPlugin) ? (
                        <Button
                          size="sm"
                          disabled={readOnly || busy !== null}
                          onClick={() => void handleUpdate(selectedPlugin)}
                        >
                          <RefreshCw aria-hidden="true" className="size-3.5" />
                          Update
                        </Button>
                      ) : null}
                      {selectedPlugin.previous_version ? (
                        <Button
                          size="sm"
                          variant="secondary"
                          disabled={readOnly || busy !== null}
                          onClick={() => void handleRollback(selectedPlugin)}
                        >
                          <RotateCcw aria-hidden="true" className="size-3.5" />
                          Rollback
                        </Button>
                      ) : null}
                    </>
                  )}
                </div>

                {selectedPlugin.installed ? (
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-surface-raised px-3 py-2">
                    <label
                      htmlFor={purgeCheckboxId}
                      className="flex items-center gap-2 text-xs text-muted-foreground"
                    >
                      <Checkbox
                        id={purgeCheckboxId}
                        checked={purgeData}
                        disabled={readOnly || busy !== null}
                        aria-label="Purge plugin data on uninstall"
                        onCheckedChange={(checked) => setPurgeData(checked)}
                      />
                      Purge plugin data
                    </label>
                    <Button
                      size="sm"
                      variant="danger"
                      disabled={readOnly || busy !== null}
                      onClick={() => void handleUninstall(selectedPlugin)}
                    >
                      <Trash2 aria-hidden="true" className="size-3.5" />
                      Uninstall
                    </Button>
                  </div>
                ) : null}

                {selectedPlugin.changelog ? (
                  <div className="flex flex-col gap-1">
                    <h3 className="text-xs font-semibold text-foreground">
                      Changelog
                    </h3>
                    <p className="text-xs leading-relaxed text-muted-foreground">
                      {selectedPlugin.changelog}
                    </p>
                  </div>
                ) : null}

                <div className="flex flex-col gap-2 border-t border-border pt-3">
                  <h3 className="text-xs font-semibold text-foreground">
                    Capabilities
                  </h3>
                  {selectedPlugin.capabilities.length > 0 ? (
                    <div className="flex flex-wrap gap-1.5">
                      {selectedPlugin.capabilities.map((capability) => (
                        <Badge key={capability} tone="neutral">
                          {capability}
                        </Badge>
                      ))}
                    </div>
                  ) : (
                    <p className="text-xs text-muted-foreground">
                      No host capabilities requested.
                    </p>
                  )}
                </div>

                <div className="flex flex-col gap-2 border-t border-border pt-3">
                  <h3 className="text-xs font-semibold text-foreground">
                    Mounted extension points
                  </h3>
                  {selectedPlugin.contributes.panels.length > 0 ? (
                    <div className="flex flex-col gap-1.5">
                      {selectedPlugin.contributes.panels.map((panel) => (
                        <div
                          key={panel.id}
                          className="flex items-center justify-between gap-2 rounded-md border border-border bg-surface-raised px-2.5 py-1.5 text-xs"
                        >
                          <div className="flex min-w-0 flex-col">
                            <span className="truncate font-medium text-foreground">
                              {panel.title}
                            </span>
                            <span className="truncate font-mono text-2xs text-muted-foreground">
                              {panel.id} · {panel.ui}
                            </span>
                          </div>
                          <Button
                            size="sm"
                            variant="secondary"
                            disabled={readOnly || !onOpenPanel}
                            onClick={() => onOpenPanel?.(selectedPlugin, panel)}
                          >
                            Open panel
                          </Button>
                        </div>
                      ))}
                    </div>
                  ) : null}
                  {selectedPlugin.contributes.composer_mentions.length > 0 ? (
                    <div className="flex flex-wrap gap-1.5">
                      {selectedPlugin.contributes.composer_mentions.map(
                        (mention) => (
                          <code
                            key={mention}
                            className="rounded bg-surface-muted px-1.5 py-0.5 font-mono text-2xs text-foreground"
                          >
                            {mention}
                          </code>
                        ),
                      )}
                    </div>
                  ) : null}
                  {selectedPlugin.contributes.commands.length > 0 ? (
                    <ul className="flex flex-col gap-1 text-xs text-muted-foreground">
                      {selectedPlugin.contributes.commands.map((command) => (
                        <li key={command.id}>
                          <span className="text-foreground">
                            {command.title}
                          </span>{" "}
                          · <code>{command.id}</code>
                        </li>
                      ))}
                    </ul>
                  ) : null}
                  {selectedPlugin.contributes.mcp_servers.length > 0 ? (
                    <ul className="flex flex-col gap-1 text-xs text-muted-foreground">
                      {selectedPlugin.contributes.mcp_servers.map((server) => (
                        <li key={server.name}>
                          <span className="text-foreground">{server.name}</span>{" "}
                          · {server.transport}
                        </li>
                      ))}
                    </ul>
                  ) : null}
                  {selectedPlugin.contributes.roles.length > 0 ? (
                    <ul className="flex flex-col gap-1 text-xs text-muted-foreground">
                      {selectedPlugin.contributes.roles.map((role) => (
                        <li key={role.role_id}>
                          <span className="text-foreground">
                            {role.display_name}
                          </span>{" "}
                          · <code>{role.role_id}</code>
                        </li>
                      ))}
                    </ul>
                  ) : null}
                  {selectedPlugin.contributes.panels.length === 0 &&
                  selectedPlugin.contributes.composer_mentions.length === 0 &&
                  selectedPlugin.contributes.commands.length === 0 &&
                  selectedPlugin.contributes.mcp_servers.length === 0 &&
                  selectedPlugin.contributes.roles.length === 0 &&
                  selectedPlugin.contributes.settings.length === 0 &&
                  (selectedPlugin.contributes.settings_sections?.length ??
                    0) === 0 ? (
                    <p className="text-xs text-muted-foreground">
                      No extension points declared.
                    </p>
                  ) : null}
                </div>

                {selectedPlugin.installed &&
                selectedPlugin.contributes.settings.length > 0 ? (
                  <div className="flex flex-col gap-2 border-t border-border pt-3">
                    <h3 className="text-xs font-semibold text-foreground">
                      Declarative settings
                    </h3>
                    <PluginSettingsForm
                      client={client}
                      pluginKey={selectedPlugin.qualified_key}
                      settings={selectedPlugin.contributes.settings}
                      readOnly={readOnly}
                    />
                  </div>
                ) : null}

                <details className="rounded-lg border border-border bg-surface-raised p-2 text-xs">
                  <summary className="cursor-pointer font-medium text-foreground">
                    Manifest JSON
                  </summary>
                  <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-2xs text-foreground">
                    <code>
                      {JSON.stringify(
                        selectedPlugin.manifest ?? {
                          schema: "braid-plugin",
                          id: selectedPlugin.id,
                          publisher: selectedPlugin.publisher,
                          name: selectedPlugin.name,
                          version: selectedPlugin.version,
                          execution: selectedPlugin.execution,
                          capabilities: selectedPlugin.capabilities,
                          contributes: selectedPlugin.contributes,
                        },
                        null,
                        2,
                      )}
                    </code>
                  </pre>
                </details>
              </>
            ) : (
              <p className="p-4 text-center text-xs text-muted-foreground">
                Select a plugin to inspect its capabilities and settings.
              </p>
            )}
          </aside>
        </div>
      )}

      <Dialog
        open={validateOpen}
        onOpenChange={setValidateOpen}
        title="Install / Validate Local Path"
        description="Validate a local plugin directory against the Braid plugin standard before hot-installing it."
        className="w-[min(600px,calc(100vw-2rem))]"
      >
        <div className="flex flex-col gap-3">
          <label
            htmlFor={pathInputId}
            className="flex flex-col gap-1 text-xs text-muted-foreground"
          >
            <span>Local plugin directory path</span>
            <Input
              id={pathInputId}
              placeholder="/path/to/my-plugin"
              value={validatePath}
              disabled={installingValidated}
              onChange={(event) => {
                setValidatePath(event.currentTarget.value);
                setValidation(null);
                setValidationError(null);
              }}
            />
          </label>

          <div className="flex items-center justify-end gap-2">
            <Button
              size="sm"
              variant="ghost"
              disabled={installingValidated}
              onClick={() => setValidateOpen(false)}
            >
              Close
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={
                readOnly ||
                validating ||
                installingValidated ||
                validatePath.trim().length === 0
              }
              onClick={() => void handleValidate()}
            >
              {validating ? "Validating…" : "Validate"}
            </Button>
          </div>

          {validationError ? (
            <div
              role="alert"
              className="rounded-lg border border-danger/35 bg-danger-surface px-3 py-2 text-xs text-danger"
            >
              {validationError}
            </div>
          ) : null}

          {validation ? (
            <div className="flex flex-col gap-2 rounded-lg border border-border bg-surface-raised p-3">
              <div
                className={cn(
                  "flex items-center gap-2 text-xs font-semibold",
                  validation.valid ? "text-success" : "text-danger",
                )}
              >
                {validation.valid ? (
                  <CheckCircle2 aria-hidden="true" className="size-4" />
                ) : (
                  <XCircle aria-hidden="true" className="size-4" />
                )}
                <span>
                  {validation.valid
                    ? "Validation passed"
                    : "Validation failed — install blocked"}
                </span>
              </div>
              {validation.qualified_key ||
              validation.version ||
              validation.content_hash ||
              validation.execution ? (
                <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-2xs">
                  {validation.qualified_key ? (
                    <>
                      <dt className="text-muted-foreground">Qualified key</dt>
                      <dd className="font-mono text-foreground">
                        {validation.qualified_key}
                      </dd>
                    </>
                  ) : null}
                  {validation.version ? (
                    <>
                      <dt className="text-muted-foreground">Version</dt>
                      <dd className="text-foreground">{validation.version}</dd>
                    </>
                  ) : null}
                  {validation.execution ? (
                    <>
                      <dt className="text-muted-foreground">Execution</dt>
                      <dd className="text-foreground">
                        {executionLabel(validation.execution)}
                      </dd>
                    </>
                  ) : null}
                  {validation.content_hash ? (
                    <>
                      <dt className="text-muted-foreground">Content hash</dt>
                      <dd className="font-mono text-foreground [overflow-wrap:anywhere]">
                        {validation.content_hash}
                      </dd>
                    </>
                  ) : null}
                </dl>
              ) : null}
              <ul className="flex flex-col gap-1.5">
                {validation.checks.map((check, index) => (
                  <li
                    key={`${check.code}-${index}`}
                    className={cn(
                      "flex items-start gap-2 rounded-md border px-2.5 py-1.5 text-xs",
                      check.passed
                        ? "border-success/30 bg-success-surface/40 text-foreground"
                        : "border-danger/35 bg-danger-surface text-danger",
                    )}
                  >
                    {check.passed ? (
                      <CheckCircle2
                        aria-label="Passed"
                        className="mt-0.5 size-3.5 shrink-0 text-success"
                      />
                    ) : (
                      <XCircle
                        aria-label="Failed"
                        className="mt-0.5 size-3.5 shrink-0 text-danger"
                      />
                    )}
                    <div className="min-w-0">
                      <code className="font-mono text-2xs">{check.code}</code>
                      <p className="text-xs [overflow-wrap:anywhere]">
                        {check.message}
                      </p>
                    </div>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
            <Button
              size="sm"
              disabled={
                readOnly ||
                installingValidated ||
                !validation?.valid ||
                validatePath.trim().length === 0
              }
              onClick={() => void handleInstallValidated()}
            >
              {installingValidated ? "Installing…" : "Install"}
            </Button>
          </div>
        </div>
      </Dialog>
    </section>
  );
}
