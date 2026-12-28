import type { PluginSummary } from "@braid/protocol-ts";
import {
  Check,
  FolderInput,
  ListFilter,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Sparkles,
} from "lucide-react";
import {
  type CSSProperties,
  type ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  CATEGORY_GROUP_DESCRIPTION_KEYS,
  CATEGORY_GROUP_LABEL_KEYS,
  CATEGORY_GROUP_ORDER,
  marketCategoryCounts,
  type PluginActionHandlers,
  type PluginCategoryGroup,
  type PluginSourceFilter,
  pluginCategoryGroup,
  pluginMatchesQuery,
  pluginOrigin,
  recommendedPluginCycle,
  SOURCE_FILTER_LABEL_KEYS,
} from "./plugin-marketplace-model";
import {
  EmptyPanel,
  OriginBadge,
  PLUGIN_PRIMARY_BUTTON_CLASS,
  PLUGIN_UPDATE_BUTTON_CLASS,
  PluginTileArt,
} from "./plugin-marketplace-shared";
import { isPluginUpdateAvailable } from "./plugin-registry";

type MarketViewProps = PluginActionHandlers & {
  items: readonly PluginSummary[];
  query: string;
  category: "all" | PluginCategoryGroup;
  source: PluginSourceFilter;
  onClearFilters: () => void;
  onOpenPlugin: (key: string) => void;
  onOpenLocalInstall?: () => void;
};

export type MarketFilterControlProps = {
  items: readonly PluginSummary[];
  query: string;
  category: "all" | PluginCategoryGroup;
  source: PluginSourceFilter;
  onCategoryChange: (category: "all" | PluginCategoryGroup) => void;
  onSourceChange: (source: PluginSourceFilter) => void;
  onClearFilters: () => void;
};

const SOURCE_FILTERS: readonly PluginSourceFilter[] = [
  "all",
  "official",
  "community",
  "self-developed",
];

const RECOMMENDED_CYCLE_MS = 5000;

const FILTER_TITLE_CLASS =
  "px-2.5 pt-1.5 pb-1 text-3xs font-semibold tracking-[0.05em] text-muted-foreground/75 uppercase";

function buttonBusyKey(action: "install" | "update", key: string): string {
  return `${action}:${key}`;
}

function FilterRow({
  active,
  label,
  count,
  onClick,
}: {
  active: boolean;
  label: string;
  count?: number;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      aria-pressed={active}
      onClick={onClick}
      className={cn(
        "flex h-10 w-full cursor-pointer items-center justify-between gap-2 rounded-xl px-2.5 text-left text-[12.5px] whitespace-nowrap transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        active
          ? "bg-accent/15 font-semibold text-accent"
          : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
      )}
    >
      <span className="min-w-0 truncate">{label}</span>
      {count !== undefined ? (
        <span className="shrink-0 text-[10.5px] font-normal tabular-nums opacity-70">
          {count}
        </span>
      ) : null}
    </button>
  );
}

/**
 * Search-row filter trigger: category and source filters live in a compact
 * popover so the market keeps the reference's single, focused content column.
 */
export function MarketFilterControl({
  items,
  query,
  category,
  source,
  onCategoryChange,
  onSourceChange,
  onClearFilters,
}: MarketFilterControlProps) {
  const t = useT();
  const rootRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const sourceFiltered = useMemo(
    () =>
      items.filter(
        (plugin) => source === "all" || pluginOrigin(plugin) === source,
      ),
    [items, source],
  );
  const queryFiltered = useMemo(
    () => sourceFiltered.filter((plugin) => pluginMatchesQuery(plugin, query)),
    [sourceFiltered, query],
  );
  const counts = useMemo(
    () => marketCategoryCounts(queryFiltered),
    [queryFiltered],
  );
  const visibleCategoryGroups = CATEGORY_GROUP_ORDER.filter(
    (group) => group !== "other" || counts[group] > 0 || category === group,
  );
  const activeFilterCount =
    (category === "all" ? 0 : 1) + (source === "all" ? 0 : 1);
  const hasActiveFilters = activeFilterCount > 0;

  useEscapeDismiss(open, () => setOpen(false));

  useEffect(() => {
    if (!open) {
      return;
    }
    const handlePointerDown = (event: PointerEvent) => {
      const root = rootRef.current;
      if (root && !root.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", handlePointerDown);
    return () => document.removeEventListener("pointerdown", handlePointerDown);
  }, [open]);

  const triggerLabel = t("Filter plugins");
  return (
    <div ref={rootRef} className="relative shrink-0">
      <button
        type="button"
        aria-label={triggerLabel}
        title={triggerLabel}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        className={cn(
          "relative inline-flex size-9 cursor-pointer items-center justify-center rounded-[10px] border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          hasActiveFilters
            ? "border-accent/40 bg-accent/12 text-accent"
            : "border-border bg-surface text-muted-foreground hover:border-border-strong hover:text-foreground",
        )}
      >
        <ListFilter aria-hidden="true" className="size-4" />
        {activeFilterCount > 0 ? (
          <span className="absolute -top-1 -right-1 flex size-4 items-center justify-center rounded-full bg-[#2f6fed] text-[9px] leading-none font-semibold text-white">
            {activeFilterCount}
          </span>
        ) : null}
      </button>
      {open ? (
        <div
          role="dialog"
          aria-label={t("Plugin filters")}
          className="absolute top-full right-0 z-40 mt-1.5 w-[288px] max-w-[calc(100vw-2rem)] rounded-xl border border-border-strong bg-surface-raised p-2.5 text-xs text-foreground shadow-2xl"
        >
          <div className="flex items-center justify-between gap-2 px-1.5 pt-0.5 pb-1">
            <span className="text-xs font-semibold text-foreground">
              {t("Filters")}
            </span>
            {hasActiveFilters ? (
              <button
                type="button"
                onClick={onClearFilters}
                className="cursor-pointer rounded-md px-1 py-0.5 text-[11px] text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              >
                {t("Clear filters")}
              </button>
            ) : null}
          </div>
          <div>
            <h3 className={FILTER_TITLE_CLASS}>{t("Categories")}</h3>
            <div className="flex flex-col">
              <FilterRow
                active={category === "all"}
                label={t("All plugins")}
                count={queryFiltered.length}
                onClick={() => onCategoryChange("all")}
              />
              {visibleCategoryGroups.map((group) => (
                <FilterRow
                  key={group}
                  active={category === group}
                  label={t(CATEGORY_GROUP_LABEL_KEYS[group])}
                  count={counts[group]}
                  onClick={() => onCategoryChange(group)}
                />
              ))}
            </div>
          </div>
          <div className="mt-1.5 border-t border-border pt-1.5">
            <h3 className={FILTER_TITLE_CLASS}>{t("Sources")}</h3>
            <div className="flex flex-col">
              {SOURCE_FILTERS.map((option) => (
                <FilterRow
                  key={option}
                  active={source === option}
                  label={t(SOURCE_FILTER_LABEL_KEYS[option])}
                  onClick={() => onSourceChange(option)}
                />
              ))}
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function FeaturedArt({
  plugins,
  activeIndex,
  progressKey,
  durationMs,
  onSelect,
}: {
  plugins: readonly PluginSummary[];
  activeIndex: number;
  progressKey: number;
  durationMs: number;
  onSelect: (index: number) => void;
}) {
  const t = useT();
  return (
    <span
      className="relative flex h-[148px] w-full shrink-0 items-center justify-center overflow-hidden sm:h-auto sm:w-[232px] sm:self-stretch"
      style={{
        background:
          "radial-gradient(120% 140% at 18% 12%, #35518f 0%, #1b2f5b 42%, #0b1120 100%)",
      }}
    >
      <span
        aria-hidden="true"
        className="absolute inset-0 opacity-75"
        style={{
          background:
            "radial-gradient(58% 58% at 72% 18%, rgba(124,58,237,0.42), transparent 72%), radial-gradient(52% 52% at 12% 86%, rgba(14,165,233,0.34), transparent 72%)",
        }}
      />
      <span className="relative flex max-w-[196px] flex-wrap items-center justify-center gap-2.5">
        {plugins.map((plugin, index) => {
          const active = index === activeIndex;
          return (
            <button
              key={plugin.qualified_key}
              type="button"
              aria-label={t("Show {name}", { name: plugin.name })}
              aria-pressed={active}
              title={plugin.name}
              onClick={(event) => {
                event.stopPropagation();
                onSelect(index);
              }}
              style={{
                transform: active
                  ? "scale(1.05)"
                  : `translateY(${index % 2 === 0 ? -3 : 3}px)`,
              }}
              className={cn(
                "relative flex size-12 shrink-0 cursor-pointer items-center justify-center rounded-[14px] border transition-all duration-300 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                active
                  ? "border-transparent bg-white/12 shadow-[0_10px_24px_rgba(0,0,0,0.35),inset_0_1px_0_rgba(255,255,255,0.16)]"
                  : "border-white/15 bg-[rgba(12,18,36,0.5)] opacity-80 shadow-[0_8px_18px_rgba(0,0,0,0.24),inset_0_1px_0_rgba(255,255,255,0.06)] backdrop-blur-sm hover:opacity-100",
              )}
            >
              <PluginTileArt plugin={plugin} size="sm" />
              {active ? (
                <svg
                  aria-hidden="true"
                  viewBox="0 0 48 48"
                  className="pointer-events-none absolute inset-0 size-12"
                >
                  <rect
                    x="1.25"
                    y="1.25"
                    width="45.5"
                    height="45.5"
                    rx="12.75"
                    ry="12.75"
                    fill="none"
                    stroke="rgba(255,255,255,0.24)"
                    strokeWidth="2.5"
                  />
                  <rect
                    key={progressKey}
                    x="1.25"
                    y="1.25"
                    width="45.5"
                    height="45.5"
                    rx="12.75"
                    ry="12.75"
                    fill="none"
                    pathLength={1}
                    stroke="white"
                    strokeWidth="2.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    style={
                      {
                        "--braid-recommended-duration": `${durationMs}ms`,
                      } as CSSProperties
                    }
                    className="braid-recommended-progress"
                  />
                </svg>
              ) : null}
            </button>
          );
        })}
      </span>
    </span>
  );
}

function RecommendedPlugin({
  plugins,
  handlers,
  onOpenPlugin,
}: {
  plugins: readonly PluginSummary[];
  handlers: PluginActionHandlers;
  onOpenPlugin: (key: string) => void;
}) {
  const t = useT();
  const count = plugins.length;
  const [cycle, setCycle] = useState({ index: 0, nonce: 0 });
  const activeIndex = count > 0 ? cycle.index % count : 0;
  const plugin = plugins[activeIndex];

  useEffect(() => {
    if (count <= 1) {
      return;
    }
    const timer = window.setTimeout(() => {
      setCycle((current) => ({
        index: (current.index + 1) % count,
        nonce: current.nonce + 1,
      }));
    }, RECOMMENDED_CYCLE_MS);
    return () => window.clearTimeout(timer);
  }, [count, cycle.index, cycle.nonce]);

  if (!plugin) {
    return null;
  }
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const key = plugin.qualified_key;
  const latestVersion = plugin.latest_version ?? plugin.version;
  const busyInstall = handlers.busy === buttonBusyKey("install", key);
  const busyUpdate = handlers.busy === buttonBusyKey("update", key);
  const actionsDisabled = handlers.readOnly || handlers.busy !== null;
  return (
    <article
      data-featured-plugin
      aria-label={plugin.name}
      onClick={() => onOpenPlugin(key)}
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) {
          return;
        }
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onOpenPlugin(key);
        }
      }}
      style={{
        background:
          "linear-gradient(110deg, color-mix(in oklab, var(--color-accent) 8%, var(--color-surface)), var(--color-surface) 58%)",
      }}
      className="mb-6 flex cursor-pointer flex-col overflow-hidden rounded-2xl border border-border/80 transition-colors hover:border-border-strong sm:flex-row"
    >
      <FeaturedArt
        plugins={plugins}
        activeIndex={activeIndex}
        progressKey={cycle.nonce}
        durationMs={RECOMMENDED_CYCLE_MS}
        onSelect={(index) =>
          setCycle((current) => ({
            index,
            nonce: current.nonce + 1,
          }))
        }
      />
      <div
        key={plugin.qualified_key}
        className="flex min-w-0 flex-1 flex-col justify-center gap-1 px-5 py-4"
      >
        <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
          <Sparkles aria-hidden="true" className="size-3 text-accent" />
          <span>{t("Recommended")}</span>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <h2 className="text-[18px] leading-tight font-semibold tracking-[-0.01em] text-foreground">
            <button
              type="button"
              onClick={(event) => {
                event.stopPropagation();
                onOpenPlugin(key);
              }}
              className="cursor-pointer rounded-sm text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              {plugin.name}
            </button>
          </h2>
          <OriginBadge origin={pluginOrigin(plugin)} />
          {updateAvailable && plugin.access_growth ? (
            <span className="rounded-full border border-warning/30 bg-warning-surface px-1.5 py-[3px] text-3xs leading-none font-medium text-warning">
              {t("Permission review required")}
            </span>
          ) : null}
        </div>
        <p className="line-clamp-2 text-[12px] leading-relaxed text-muted-foreground">
          {plugin.description || t("No description.")}
        </p>
        <div className="mt-2.5 flex flex-wrap items-center gap-2">
          {!plugin.installed ? (
            <Button
              size="sm"
              disabled={actionsDisabled}
              className={cn(
                "h-7 rounded-full px-3 text-[11.5px] font-medium",
                PLUGIN_PRIMARY_BUTTON_CLASS,
              )}
              onClick={(event) => {
                event.stopPropagation();
                handlers.onInstall(plugin);
              }}
            >
              {busyInstall ? (
                <Spinner className="size-3.5" />
              ) : (
                <Plus aria-hidden="true" className="size-3.5" />
              )}
              {t("Add")}
            </Button>
          ) : updateAvailable ? (
            <Button
              size="sm"
              variant="secondary"
              disabled={actionsDisabled}
              className={cn(
                "h-7 rounded-full px-3 text-[11.5px] font-medium",
                PLUGIN_UPDATE_BUTTON_CLASS,
              )}
              onClick={(event) => {
                event.stopPropagation();
                handlers.onUpdate(plugin);
              }}
            >
              {busyUpdate ? (
                <Spinner className="size-3.5" />
              ) : (
                <RefreshCw aria-hidden="true" className="size-3.5" />
              )}
              {t("Update to v{version}", { version: latestVersion })}
            </Button>
          ) : (
            <Button
              size="sm"
              variant="secondary"
              className="h-7 rounded-full px-3 text-[11.5px] font-medium"
              onClick={(event) => {
                event.stopPropagation();
                onOpenPlugin(key);
              }}
            >
              <Check aria-hidden="true" className="size-3.5" />
              {t("Added")}
            </Button>
          )}
          <Button
            size="sm"
            variant="ghost"
            className="h-7 rounded-full px-2.5 text-[11.5px] font-medium text-muted-foreground hover:bg-surface-muted hover:text-foreground"
            onClick={(event) => {
              event.stopPropagation();
              onOpenPlugin(key);
            }}
          >
            {t("Details")}
          </Button>
        </div>
      </div>
    </article>
  );
}

function PluginMarketCard({
  plugin,
  handlers,
  onOpenPlugin,
}: {
  plugin: PluginSummary;
  handlers: PluginActionHandlers;
  onOpenPlugin: (key: string) => void;
}) {
  const t = useT();
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const key = plugin.qualified_key;
  const latestVersion = plugin.latest_version ?? plugin.version;
  const busyInstall = handlers.busy === buttonBusyKey("install", key);
  const busyUpdate = handlers.busy === buttonBusyKey("update", key);
  const actionsDisabled = handlers.readOnly || handlers.busy !== null;
  let action: ReactNode;
  if (!plugin.installed) {
    action = (
      <Button
        size="sm"
        variant="ghost"
        disabled={actionsDisabled}
        aria-label={t("Add")}
        title={t("Add")}
        className="size-7 rounded-lg p-0 text-muted-foreground hover:bg-surface-raised hover:text-foreground"
        onClick={(event) => {
          event.stopPropagation();
          handlers.onInstall(plugin);
        }}
      >
        {busyInstall ? (
          <Spinner className="size-3.5" />
        ) : (
          <Plus aria-hidden="true" className="size-4" />
        )}
      </Button>
    );
  } else if (updateAvailable) {
    action = (
      <Button
        size="sm"
        variant="secondary"
        disabled={actionsDisabled}
        title={t("Update to v{version}", { version: latestVersion })}
        className={cn(
          "h-7 rounded-full px-2.5 text-[11px] font-medium",
          PLUGIN_UPDATE_BUTTON_CLASS,
        )}
        onClick={(event) => {
          event.stopPropagation();
          handlers.onUpdate(plugin);
        }}
      >
        {busyUpdate ? (
          <Spinner className="size-3" />
        ) : (
          <RefreshCw aria-hidden="true" className="size-3" />
        )}
        {t("Update")}
      </Button>
    );
  } else if (!plugin.enabled) {
    action = (
      <span className="inline-flex items-center gap-1 text-[10.5px] whitespace-nowrap text-muted-foreground/75">
        {t("Disabled")}
      </span>
    );
  } else {
    action = (
      <span className="inline-flex items-center gap-1 text-[10.5px] font-medium whitespace-nowrap text-success">
        <Check aria-hidden="true" className="size-3" />
        {t("Added")}
      </span>
    );
  }
  return (
    <article
      aria-label={plugin.name}
      onClick={() => onOpenPlugin(key)}
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) {
          return;
        }
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onOpenPlugin(key);
        }
      }}
      className="-mx-2.5 flex min-h-[54px] min-w-0 cursor-pointer items-center gap-3 rounded-xl px-2.5 py-2 transition-colors hover:bg-surface-muted"
    >
      <PluginTileArt plugin={plugin} size="sm" />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex min-w-0 flex-nowrap items-center gap-1.5">
          <h3 className="min-w-0 truncate text-[12.5px] leading-snug font-semibold text-foreground">
            <button
              type="button"
              onClick={(event) => {
                event.stopPropagation();
                onOpenPlugin(key);
              }}
              className="max-w-full cursor-pointer truncate rounded-sm text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              {plugin.name}
            </button>
          </h3>
          <OriginBadge origin={pluginOrigin(plugin)} />
          {updateAvailable && plugin.access_growth ? (
            <span className="shrink-0 rounded-full border border-warning/30 bg-warning-surface px-1.5 py-[3px] text-3xs leading-none font-medium whitespace-nowrap text-warning">
              {t("Permission review required")}
            </span>
          ) : null}
        </div>
        <p className="truncate text-[11.5px] leading-normal text-muted-foreground">
          {plugin.description || t("No description.")}
        </p>
      </div>
      <div className="flex shrink-0 items-center">{action}</div>
    </article>
  );
}

export function MarketView({
  items,
  query,
  category,
  source,
  busy,
  readOnly,
  onClearFilters,
  onOpenPlugin,
  onOpenLocalInstall,
  onInstall,
  onUpdate,
  onToggle,
  onRollback,
  onUninstall,
}: MarketViewProps) {
  const t = useT();
  const handlers: PluginActionHandlers = {
    busy,
    readOnly,
    onInstall,
    onUpdate,
    onToggle,
    onRollback,
    onUninstall,
  };
  const sourceFiltered = useMemo(
    () =>
      items.filter(
        (plugin) => source === "all" || pluginOrigin(plugin) === source,
      ),
    [items, source],
  );
  const queryFiltered = useMemo(
    () => sourceFiltered.filter((plugin) => pluginMatchesQuery(plugin, query)),
    [sourceFiltered, query],
  );
  const filtered = useMemo(
    () =>
      queryFiltered.filter(
        (plugin) =>
          category === "all" || pluginCategoryGroup(plugin) === category,
      ),
    [queryFiltered, category],
  );
  const showRecommended =
    query.trim().length === 0 && category === "all" && source === "all";
  const recommendedPlugins = useMemo(
    () => (showRecommended ? recommendedPluginCycle(items) : []),
    [items, showRecommended],
  );
  const recommended = recommendedPlugins[0] ?? null;
  const featuredKey = recommended?.qualified_key ?? null;
  const gridPlugins = useMemo(
    () =>
      featuredKey
        ? filtered.filter((plugin) => plugin.qualified_key !== featuredKey)
        : filtered,
    [featuredKey, filtered],
  );
  const sections = useMemo(() => {
    const byGroup = new Map<PluginCategoryGroup, PluginSummary[]>();
    for (const plugin of gridPlugins) {
      const group = pluginCategoryGroup(plugin);
      const bucket = byGroup.get(group);
      if (bucket) {
        bucket.push(plugin);
      } else {
        byGroup.set(group, [plugin]);
      }
    }
    return CATEGORY_GROUP_ORDER.map((group) => ({
      group,
      plugins: byGroup.get(group) ?? [],
    })).filter((section) => section.plugins.length > 0);
  }, [gridPlugins]);
  const hasActiveFilters =
    query.trim().length > 0 || category !== "all" || source !== "all";
  const filteredEmpty = filtered.length === 0;
  const itemsEmpty = items.length === 0;
  return (
    <div className="flex min-w-0 flex-col">
      {recommended ? (
        <RecommendedPlugin
          plugins={recommendedPlugins}
          handlers={handlers}
          onOpenPlugin={onOpenPlugin}
        />
      ) : null}

      {filteredEmpty && !recommended ? (
        <EmptyPanel
          icon={
            itemsEmpty ? (
              <Puzzle aria-hidden="true" className="size-5" />
            ) : (
              <Search aria-hidden="true" className="size-5" />
            )
          }
          title={
            itemsEmpty
              ? t("No plugins available.")
              : t("No plugins match your filters.")
          }
          description={
            itemsEmpty
              ? t(
                  "Install a local package from Installed or configure a marketplace source.",
                )
              : t("Try a different search, category or source.")
          }
          action={
            hasActiveFilters && !itemsEmpty ? (
              <Button
                size="sm"
                variant="secondary"
                className="h-8 rounded-[9px] px-3 text-xs"
                onClick={onClearFilters}
              >
                {t("Clear filters")}
              </Button>
            ) : !readOnly && onOpenLocalInstall ? (
              <Button
                size="sm"
                variant="secondary"
                className="h-8 rounded-[9px] px-3 text-xs"
                onClick={onOpenLocalInstall}
              >
                <FolderInput aria-hidden="true" className="size-3.5" />
                {t("Local install")}
              </Button>
            ) : null
          }
        />
      ) : null}

      {sections.map(({ group, plugins }) => {
        const headingId = `market-category-${group}`;
        return (
          <section
            key={group}
            aria-labelledby={headingId}
            className="mb-7 last:mb-0"
          >
            <div className="mb-0.5 flex items-baseline gap-2">
              <h2
                id={headingId}
                className="text-sm leading-snug font-semibold text-foreground"
              >
                {t(CATEGORY_GROUP_LABEL_KEYS[group])}
              </h2>
              <span className="text-[11px] text-muted-foreground/70 tabular-nums">
                {plugins.length}
              </span>
            </div>
            <p className="mb-2.5 text-[11.5px] leading-normal text-muted-foreground/85">
              {t(CATEGORY_GROUP_DESCRIPTION_KEYS[group])}
            </p>
            <div className="grid grid-cols-1 gap-x-7 gap-y-1 min-[720px]:grid-cols-2">
              {plugins.map((plugin) => (
                <PluginMarketCard
                  key={plugin.qualified_key}
                  plugin={plugin}
                  handlers={handlers}
                  onOpenPlugin={onOpenPlugin}
                />
              ))}
            </div>
          </section>
        );
      })}
    </div>
  );
}
