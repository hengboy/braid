import type {
  PluginActionResponse,
  PluginCatalogStatus,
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
  Info,
  RefreshCw,
  Search,
  ShieldAlert,
} from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { DetailView } from "./plugin-marketplace-detail";
import {
  GrowthDialog,
  LocalInstallDialog,
  UninstallDialog,
} from "./plugin-marketplace-dialogs";
import { InstalledView } from "./plugin-marketplace-installed";
import { MarketFilterControl, MarketView } from "./plugin-marketplace-market";
import {
  type PluginCategoryGroup,
  type PluginContentSection,
  type PluginDetailAnchor,
  type PluginGrowthMode,
  type PluginGrowthSubject,
  type PluginInstalledFilter,
  type PluginInstalledMode,
  type PluginSourceFilter,
  pluginInstallSource,
} from "./plugin-marketplace-model";
import { type Feedback, FeedbackBanner } from "./plugin-marketplace-shared";

/** Legacy marketplace filter union retained for import compatibility. */
export type PluginMarketplaceFilter =
  | "all"
  | "installed"
  | "not-installed"
  | "updates";

/** Host API surface consumed by the marketplace page. */
export type PluginMarketplaceClient = {
  listPlugins: () => Promise<PluginListResponse>;
  /** Refreshes the marketplace catalog from its Git source. */
  refreshPlugins?: () => Promise<PluginListResponse>;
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
  /** Catalog snapshot status (source, commit, last refresh error). */
  catalogStatus?: PluginCatalogStatus | null;
  /** Re-read request used by Retry. */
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

type MarketplaceView = "market" | "installed";

type DetailState = {
  key: string;
  anchor: PluginDetailAnchor | null;
  nonce: number;
};

type PendingLocalInstall = {
  path: string;
  validation: PluginValidationReport;
};

type PendingGrowth = {
  mode: PluginGrowthMode;
  pluginKey: string;
  local?: PendingLocalInstall;
  candidate?: PluginGrowthSubject;
};

function localGrowthSubject(
  path: string,
  validation: PluginValidationReport,
  existing: PluginSummary | undefined,
): PluginGrowthSubject {
  const validatedExecution = validation.execution ?? null;
  const fallbackExecution =
    existing?.execution ?? validatedExecution ?? "unknown";
  const version = validation.version ?? existing?.version ?? "";
  return {
    name: existing?.name ?? validation.qualified_key ?? path,
    version,
    latest_version: version,
    execution: existing?.execution ?? fallbackExecution,
    latest_execution:
      validatedExecution ?? existing?.latest_execution ?? fallbackExecution,
    capabilities: [],
    latest_capabilities:
      (existing?.latest_capabilities?.length ?? 0) > 0
        ? (existing?.latest_capabilities ?? [])
        : (existing?.capabilities ?? []),
  };
}

type ActionFallback = {
  key: string;
  remove?: boolean;
  mutate?: (plugin: PluginSummary) => PluginSummary;
};

const ACCESS_GROWTH_PATTERN = /access.?growth|permission|consent/i;

function ListHeader({
  view,
  query,
  onViewChange,
  onQueryChange,
  onBack,
  filterControl,
  refreshAction,
}: {
  view: MarketplaceView;
  query: string;
  onViewChange: (view: MarketplaceView) => void;
  onQueryChange: (query: string) => void;
  onBack?: () => void;
  filterControl?: ReactNode;
  refreshAction?: ReactNode;
}) {
  const t = useT();
  const searchLabel = t("Search plugins, capabilities, Skills, categories");
  const segments: readonly { id: MarketplaceView; label: string }[] = [
    { id: "market", label: t("Market") },
    { id: "installed", label: t("Installed") },
  ];
  const infoText =
    view === "market"
      ? t("Changes apply to this host immediately; no restart needed.")
      : t(
          "Plugin changes apply to this host immediately; Skills, commands, roles and MCP servers follow their plugin's enabled state.",
        );
  return (
    <div className="flex flex-col">
      <div className="mt-2 mb-3.5 flex items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-1.5">
          {onBack ? (
            <Button
              size="sm"
              variant="ghost"
              aria-label={t("Back to workspace")}
              onClick={onBack}
              className="size-7 shrink-0 rounded-lg p-0"
            >
              <ArrowLeft aria-hidden="true" className="size-4" />
            </Button>
          ) : null}
          <h1 className="text-[18px] leading-tight font-semibold tracking-[-0.015em] text-foreground">
            {t("Plugins")}
          </h1>
        </div>
        <div
          role="tablist"
          aria-label={t("Plugin views")}
          className="inline-flex items-center gap-0.5 rounded-[10px] border border-border/80 bg-surface/70 p-[2px]"
        >
          {segments.map((segment) => {
            const active = view === segment.id;
            return (
              <button
                key={segment.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => onViewChange(segment.id)}
                className={cn(
                  "inline-flex h-7 cursor-pointer items-center rounded-[8px] px-3 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  active
                    ? "bg-surface-raised text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.16)]"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {segment.label}
              </button>
            );
          })}
        </div>
      </div>
      <div className="flex items-center gap-1.5">
        <div className="relative min-w-0 flex-1">
          <Search
            aria-hidden="true"
            className="pointer-events-none absolute top-1/2 left-[11px] size-4 -translate-y-1/2 text-muted-foreground/75"
          />
          <Input
            aria-label={searchLabel}
            placeholder={searchLabel}
            value={query}
            onChange={(event) => onQueryChange(event.currentTarget.value)}
            className="h-9 rounded-[10px] border-border/80 bg-surface pr-3 pl-[33px] text-[12.5px] focus-visible:border-accent/60 focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-accent/15"
          />
        </div>
        {filterControl}
        {refreshAction}
      </div>
      <p className="mt-2.5 mb-4 flex items-center gap-1.5 text-[11.5px] leading-snug text-muted-foreground/70">
        <Info aria-hidden="true" className="size-3.5 shrink-0" />
        <span>{infoText}</span>
      </p>
    </div>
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
  catalogStatus,
  onReload,
  onPluginsChanged,
  onBack,
  onOpenPanel,
  onConfigurePlugin,
  className,
}: PluginMarketplacePageProps) {
  const t = useT();
  const scrollRef = useRef<HTMLDivElement>(null);
  const controlled =
    plugins !== undefined || loading !== undefined || error !== undefined;

  const [fetchedPlugins, setFetchedPlugins] = useState<PluginSummary[]>([]);
  const [internalSources, setInternalSources] = useState<string[]>([]);
  const [internalCatalogStatus, setInternalCatalogStatus] =
    useState<PluginCatalogStatus | null>(null);
  const [loadState, setLoadState] = useState<"loading" | "ready" | "error">(
    controlled ? "ready" : "loading",
  );
  const [internalError, setInternalError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const [refreshing, setRefreshing] = useState(false);

  const [view, setView] = useState<MarketplaceView>("market");
  const [query, setQuery] = useState("");
  const [marketCategory, setMarketCategory] = useState<
    "all" | PluginCategoryGroup
  >("all");
  const [marketSource, setMarketSource] = useState<PluginSourceFilter>("all");
  const [installedMode, setInstalledMode] =
    useState<PluginInstalledMode>("plugin");
  const [installedFilter, setInstalledFilter] =
    useState<PluginInstalledFilter>("all");
  const [detail, setDetail] = useState<DetailState | null>(null);
  const detailNonceRef = useRef(0);
  const [busy, setBusy] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  const [growth, setGrowth] = useState<PendingGrowth | null>(null);
  const [uninstallTargetKey, setUninstallTargetKey] = useState<string | null>(
    null,
  );
  const [uninstallPurgeData, setUninstallPurgeData] = useState(false);
  const [localInstallOpen, setLocalInstallOpen] = useState(false);

  const onPluginsChangedRef = useRef(onPluginsChanged);
  onPluginsChangedRef.current = onPluginsChanged;

  const items = plugins ?? fetchedPlugins;
  const effectiveSources = catalogSources ?? internalSources;
  const effectiveCatalogStatus =
    catalogStatus !== undefined ? catalogStatus : internalCatalogStatus;
  const catalogError = effectiveCatalogStatus?.error?.trim() ?? "";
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
        setInternalCatalogStatus(response.catalog_status ?? null);
        setLoadState("ready");
        onPluginsChangedRef.current?.(response);
      })
      .catch((caught: unknown) => {
        if (cancelled) {
          return;
        }
        setInternalError(failureOr(caught, t("Could not load plugins.")));
        setLoadState("error");
      });
    return () => {
      cancelled = true;
    };
  }, [client, controlled, reloadTick, revision, t]);

  const detailPlugin = detail
    ? (items.find((plugin) => plugin.qualified_key === detail.key) ?? null)
    : null;
  const growthPlugin = growth
    ? (items.find((plugin) => plugin.qualified_key === growth.pluginKey) ??
      null)
    : null;
  const growthSubject: PluginGrowthSubject | null = growth
    ? (growth.candidate ?? growthPlugin)
    : null;
  const uninstallTarget = uninstallTargetKey
    ? (items.find((plugin) => plugin.qualified_key === uninstallTargetKey) ??
      null)
    : null;

  const reload = () => {
    if (onReload) {
      onReload();
      return;
    }
    setReloadTick((tick) => tick + 1);
  };

  const refreshCatalog = async () => {
    if (refreshing) {
      return;
    }
    const refreshPlugins = client.refreshPlugins;
    if (!refreshPlugins) {
      reload();
      return;
    }
    setRefreshing(true);
    setFeedback(null);
    try {
      const response = await refreshPlugins();
      if (controlled) {
        onReload?.();
      } else {
        setFetchedPlugins(response.plugins);
        setInternalSources(response.catalog_sources);
        setInternalCatalogStatus(response.catalog_status ?? null);
        setInternalError(null);
        setLoadState("ready");
      }
      onPluginsChangedRef.current?.(response);
    } catch (caught: unknown) {
      setFeedback({
        tone: "danger",
        message: failureOr(caught, t("Could not refresh the plugin catalog.")),
      });
    } finally {
      setRefreshing(false);
    }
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
      catalog_status: effectiveCatalogStatus,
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
        message: failureOr(caught, t("Plugin action failed.")),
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
        t("Plugin disabled."),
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
        t("Plugin enabled."),
      );
    }
  };

  const executeInstall = async (
    plugin: PluginSummary,
    approveAccessGrowth: boolean,
  ) => {
    if (readOnly || busy) {
      return;
    }
    const key = plugin.qualified_key;
    setBusy(`install:${key}`);
    setFeedback(null);
    try {
      const response = await client.installPlugin({
        source: pluginInstallSource(plugin),
        approve_access_growth: approveAccessGrowth,
        ...(plugin.catalog_commit
          ? { expected_catalog_commit: plugin.catalog_commit }
          : {}),
      });
      if (!approveAccessGrowth && response.plugin?.access_growth) {
        applyActionResponse(response);
        setGrowth({ mode: "install", pluginKey: key });
        setFeedback({
          tone: "warning",
          message:
            response.message ||
            t("Permission review is required before enabling this plugin."),
        });
        return;
      }
      setGrowth(null);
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
        message: response.message || t("Plugin installed."),
      });
    } catch (caught: unknown) {
      const message = failureOr(caught, t("Could not install plugin."));
      if (!approveAccessGrowth && ACCESS_GROWTH_PATTERN.test(message)) {
        setGrowth({ mode: "install", pluginKey: key });
        setFeedback({ tone: "warning", message });
      } else {
        setFeedback({ tone: "danger", message });
      }
    } finally {
      setBusy(null);
    }
  };

  const requestInstall = (plugin: PluginSummary) => {
    if (readOnly || busy || plugin.installed) {
      return;
    }
    if (plugin.access_growth) {
      setGrowth({ mode: "install", pluginKey: plugin.qualified_key });
      return;
    }
    void executeInstall(plugin, false);
  };

  const executeUpdate = async (
    plugin: PluginSummary,
    approveAccessGrowth: boolean,
  ) => {
    if (readOnly || busy || !plugin.installed) {
      return;
    }
    const key = plugin.qualified_key;
    setBusy(`update:${key}`);
    setFeedback(null);
    try {
      const response = await client.updatePlugin(key, {
        approve_access_growth: approveAccessGrowth,
        ...(plugin.catalog_commit
          ? { expected_catalog_commit: plugin.catalog_commit }
          : {}),
      });
      if (!approveAccessGrowth && response.plugin?.access_growth) {
        applyActionResponse(response);
        setGrowth({ mode: "update", pluginKey: key });
        setFeedback({
          tone: "warning",
          message:
            response.message ||
            t("Permission review is required before updating this plugin."),
        });
        return;
      }
      setGrowth(null);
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
        message: response.message || t("Plugin updated."),
      });
    } catch (caught: unknown) {
      const message = failureOr(caught, t("Could not update plugin."));
      if (!approveAccessGrowth && ACCESS_GROWTH_PATTERN.test(message)) {
        setGrowth({ mode: "update", pluginKey: key });
        setFeedback({ tone: "warning", message });
      } else {
        setFeedback({ tone: "danger", message });
      }
    } finally {
      setBusy(null);
    }
  };

  const requestUpdate = (plugin: PluginSummary) => {
    if (readOnly || busy || !plugin.installed) {
      return;
    }
    if (plugin.access_growth) {
      setGrowth({ mode: "update", pluginKey: plugin.qualified_key });
      return;
    }
    void executeUpdate(plugin, false);
  };

  const handleRollback = async (plugin: PluginSummary) => {
    if (readOnly || busy || !plugin.installed) {
      return;
    }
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
      t("Plugin rolled back."),
    );
  };

  const openUninstall = (plugin: PluginSummary) => {
    if (readOnly || !plugin.installed) {
      return;
    }
    setUninstallTargetKey(plugin.qualified_key);
    setUninstallPurgeData(false);
  };

  const confirmUninstall = async () => {
    if (!uninstallTarget || readOnly || busy) {
      return;
    }
    const key = uninstallTarget.qualified_key;
    const response = await runSimpleAction(
      `uninstall:${key}`,
      () => client.uninstallPlugin(key, { purgeData: uninstallPurgeData }),
      { key, remove: true },
      t("Plugin uninstalled."),
    );
    if (response) {
      setUninstallTargetKey(null);
      setUninstallPurgeData(false);
      if (detail?.key === key) {
        setDetail(null);
      }
    }
  };

  const openDetail = (
    key: string,
    anchor: PluginDetailAnchor | null = null,
  ) => {
    detailNonceRef.current += 1;
    setDetail({ key, anchor, nonce: detailNonceRef.current });
  };

  const openDetailSection = (
    pluginKey: string,
    anchor: PluginContentSection,
  ) => {
    openDetail(pluginKey, anchor);
  };

  const reviewGrowth = (plugin: PluginSummary, mode: PluginGrowthMode) => {
    if (busy) {
      return;
    }
    setGrowth({ mode, pluginKey: plugin.qualified_key });
  };

  const confirmGrowth = () => {
    if (!growth || readOnly || busy) {
      return;
    }
    if (growth.local) {
      void executeLocalInstall(
        growth.local.path,
        growth.local.validation,
        true,
      );
      return;
    }
    if (!growthPlugin) {
      return;
    }
    if (growth.mode === "update") {
      void executeUpdate(growthPlugin, true);
    } else {
      void executeInstall(growthPlugin, true);
    }
  };

  const executeLocalInstall = async (
    path: string,
    validation: PluginValidationReport,
    approveAccessGrowth: boolean,
  ): Promise<string | null> => {
    if (readOnly || busy) {
      return null;
    }
    const key = validation.qualified_key ?? path;
    setBusy(`install:${key}`);
    setFeedback(null);
    try {
      const response = await client.installPlugin({
        source: { kind: "local-path", location: path },
        approve_access_growth: approveAccessGrowth,
      });
      if (!approveAccessGrowth && response.plugin?.access_growth) {
        applyActionResponse(response);
        setGrowth({
          mode: "install",
          pluginKey: response.plugin.qualified_key,
          local: { path, validation },
          candidate: response.plugin,
        });
        setFeedback({
          tone: "warning",
          message:
            response.message ||
            t("Permission review is required before enabling this plugin."),
        });
        return null;
      }
      setGrowth(null);
      applyActionResponse(response, {
        key,
        mutate: (current) => ({
          ...current,
          installed: true,
          enabled: true,
          status: "active",
        }),
      });
      const detailKey =
        response.plugin?.qualified_key ??
        (items.some((plugin) => plugin.qualified_key === key) ? key : null);
      if (detailKey) {
        openDetail(detailKey);
      }
      setFeedback({
        tone: "success",
        message: response.message || t("Plugin installed."),
      });
      setLocalInstallOpen(false);
      return null;
    } catch (caught: unknown) {
      const message = failureOr(caught, t("Could not install plugin."));
      if (!approveAccessGrowth && ACCESS_GROWTH_PATTERN.test(message)) {
        const existing = validation.qualified_key
          ? items.find(
              (plugin) => plugin.qualified_key === validation.qualified_key,
            )
          : undefined;
        setGrowth({
          mode: "install",
          pluginKey:
            validation.qualified_key ?? existing?.qualified_key ?? path,
          local: { path, validation },
          candidate: localGrowthSubject(path, validation, existing),
        });
        setFeedback({ tone: "warning", message });
        return null;
      }
      if (approveAccessGrowth) {
        setFeedback({ tone: "danger", message });
        return null;
      }
      return message;
    } finally {
      setBusy(null);
    }
  };

  const switchView = (next: MarketplaceView) => {
    setDetail(null);
    setView(next);
  };

  const clearMarketFilters = () => {
    setQuery("");
    setMarketCategory("all");
    setMarketSource("all");
  };

  const clearInstalledFilters = () => {
    setQuery("");
    setInstalledFilter("all");
  };

  const refreshButton = (
    <Button
      size="sm"
      variant="ghost"
      aria-label={t("Refresh plugins")}
      title={t("Refresh plugins")}
      aria-busy={refreshing}
      disabled={readOnly || refreshing}
      onClick={() => void refreshCatalog()}
      className="size-9 shrink-0 rounded-[10px] border border-border bg-surface p-0 text-muted-foreground hover:border-border-strong hover:text-foreground"
    >
      <RefreshCw
        aria-hidden="true"
        className={cn("size-4", refreshing && "animate-spin")}
      />
    </Button>
  );

  const banners =
    readOnly || feedback || catalogError ? (
      <div className="mb-3 flex flex-col gap-2">
        {readOnly ? (
          <div
            role="status"
            className="flex items-start gap-2 rounded-[10px] border border-warning/30 bg-warning-surface px-2.5 py-2 text-xs leading-relaxed text-warning"
          >
            <ShieldAlert
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0"
            />
            <span>
              {t("Read-only: plugin changes are disabled on this host.")}
            </span>
          </div>
        ) : null}
        {catalogError ? (
          <div
            role="alert"
            className="flex items-start gap-2 rounded-[10px] border border-warning/35 bg-warning-surface px-2.5 py-2 text-xs leading-relaxed text-warning"
          >
            <AlertTriangle
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0"
            />
            <div className="min-w-0 flex-1">
              <p className="m-0 font-medium">{t("Catalog refresh failed")}</p>
              <p className="m-0 text-[11.5px] [overflow-wrap:anywhere]">
                {catalogError}
              </p>
            </div>
            {!readOnly ? (
              <Button
                size="sm"
                variant="secondary"
                disabled={refreshing}
                onClick={() => void refreshCatalog()}
                className="h-7 shrink-0 rounded-[8px] px-2 text-[11px]"
              >
                <RefreshCw
                  aria-hidden="true"
                  className={cn("size-3", refreshing && "animate-spin")}
                />
                {t("Refresh")}
              </Button>
            ) : null}
          </div>
        ) : null}
        {feedback ? <FeedbackBanner feedback={feedback} /> : null}
      </div>
    ) : null;

  return (
    <section
      className={cn(
        "flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background text-foreground",
        className,
      )}
      aria-label={t("Plugin marketplace")}
    >
      <div
        ref={scrollRef}
        data-plugin-page-scroll
        className="min-h-0 flex-1 overflow-y-auto overscroll-contain"
      >
        {detailPlugin ? (
          <>
            {banners ? (
              <div className="mx-auto w-full max-w-[840px] px-6 pt-3 min-[1040px]:px-8">
                {banners}
              </div>
            ) : null}
            <DetailView
              key={detailPlugin.qualified_key}
              plugin={detailPlugin}
              initialAnchor={detail?.anchor ?? null}
              anchorNonce={detail?.nonce ?? 0}
              scrollRootRef={scrollRef}
              busy={busy}
              readOnly={readOnly}
              onBack={() => setDetail(null)}
              onConfigurePlugin={onConfigurePlugin}
              onOpenPanel={onOpenPanel}
              onReviewGrowth={reviewGrowth}
              onInstall={requestInstall}
              onUpdate={requestUpdate}
              onToggle={(plugin) => void handleToggle(plugin)}
              onRollback={(plugin) => void handleRollback(plugin)}
              onUninstall={openUninstall}
            />
          </>
        ) : (
          <div className="mx-auto w-full max-w-[840px] px-6 pt-3 pb-16 min-[1040px]:px-8">
            <ListHeader
              view={view}
              query={query}
              onViewChange={switchView}
              onQueryChange={setQuery}
              onBack={onBack}
              filterControl={
                view === "market" ? (
                  <MarketFilterControl
                    items={items}
                    query={query}
                    category={marketCategory}
                    source={marketSource}
                    onCategoryChange={setMarketCategory}
                    onSourceChange={setMarketSource}
                    onClearFilters={clearMarketFilters}
                  />
                ) : null
              }
              refreshAction={refreshButton}
            />
            {banners}
            {isLoading ? (
              <div
                role="status"
                aria-label={t("Loading plugins")}
                className="flex flex-col gap-4"
              >
                <Skeleton className="h-[148px] w-full rounded-2xl" />
                <Skeleton className="h-3.5 w-28" />
                <Skeleton className="h-2.5 w-64" />
                <div className="grid grid-cols-1 gap-x-7 gap-y-1 min-[720px]:grid-cols-2">
                  {[0, 1, 2, 3].map((index) => (
                    <div
                      key={index}
                      className="flex h-[54px] items-center gap-3 px-2.5"
                    >
                      <Skeleton className="size-9 shrink-0 rounded-[10px]" />
                      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                        <Skeleton className="h-3 w-1/2" />
                        <Skeleton className="h-2.5 w-3/4" />
                      </div>
                      <Skeleton className="size-7 shrink-0 rounded-lg" />
                    </div>
                  ))}
                </div>
              </div>
            ) : loadError ? (
              <div
                role="alert"
                className="mt-3 flex flex-col items-center justify-center gap-2 rounded-2xl border border-danger/30 bg-surface px-6 py-10 text-center"
              >
                <span className="flex size-[42px] items-center justify-center rounded-xl border border-transparent bg-danger-surface text-danger">
                  <AlertTriangle aria-hidden="true" className="size-5" />
                </span>
                <p className="text-sm font-semibold text-foreground">
                  {t("Could not load plugins.")}
                </p>
                <p className="max-w-[460px] text-xs leading-relaxed text-muted-foreground [overflow-wrap:anywhere]">
                  {loadError}
                </p>
                <div className="mt-2">
                  <Button
                    size="sm"
                    className="h-8 rounded-[9px] px-3 text-xs font-medium"
                    onClick={reload}
                  >
                    {t("Retry")}
                  </Button>
                </div>
              </div>
            ) : view === "market" ? (
              <MarketView
                items={items}
                query={query}
                category={marketCategory}
                source={marketSource}
                busy={busy}
                readOnly={readOnly}
                onClearFilters={clearMarketFilters}
                onOpenPlugin={(key) => openDetail(key)}
                onOpenLocalInstall={() => setLocalInstallOpen(true)}
                onInstall={requestInstall}
                onUpdate={requestUpdate}
                onToggle={(plugin) => void handleToggle(plugin)}
                onRollback={(plugin) => void handleRollback(plugin)}
                onUninstall={openUninstall}
              />
            ) : (
              <InstalledView
                items={items}
                query={query}
                mode={installedMode}
                filter={installedFilter}
                busy={busy}
                readOnly={readOnly}
                onModeChange={setInstalledMode}
                onFilterChange={setInstalledFilter}
                onClearFilters={clearInstalledFilters}
                onClearQuery={() => setQuery("")}
                onOpenPlugin={(key) => openDetail(key)}
                onOpenPluginSection={openDetailSection}
                onOpenLocalInstall={() => setLocalInstallOpen(true)}
                onConfigurePlugin={onConfigurePlugin}
                onInstall={requestInstall}
                onUpdate={requestUpdate}
                onToggle={(plugin) => void handleToggle(plugin)}
                onRollback={(plugin) => void handleRollback(plugin)}
                onUninstall={openUninstall}
              />
            )}
          </div>
        )}
      </div>

      <LocalInstallDialog
        open={localInstallOpen}
        onOpenChange={setLocalInstallOpen}
        client={client}
        readOnly={readOnly}
        onInstall={(path, validation) =>
          executeLocalInstall(path, validation, false)
        }
      />
      <GrowthDialog
        open={growth !== null}
        plugin={growthSubject}
        mode={growth?.mode ?? null}
        busy={busy !== null}
        readOnly={readOnly}
        onOpenChange={(next) => {
          if (!next) {
            setGrowth(null);
          }
        }}
        onConfirm={confirmGrowth}
      />
      <UninstallDialog
        target={uninstallTarget}
        busy={busy === `uninstall:${uninstallTargetKey ?? ""}`}
        readOnly={readOnly}
        purgeData={uninstallPurgeData}
        onPurgeDataChange={setUninstallPurgeData}
        onOpenChange={(next) => {
          if (!next) {
            setUninstallTargetKey(null);
            setUninstallPurgeData(false);
          }
        }}
        onConfirm={() => void confirmUninstall()}
      />
    </section>
  );
}
