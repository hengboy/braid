import type { PluginSummary } from "@braid/protocol-ts";
import {
  BookOpen,
  Check,
  Code,
  FileText,
  FolderInput,
  Globe,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Sparkles,
  Terminal,
} from "lucide-react";
import { type ReactNode, useMemo } from "react";
import { Button } from "@/components/ui/button";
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
  pickRecommendedPlugin,
  pluginCategoryGroup,
  pluginMatchesQuery,
  pluginOrigin,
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
  onCategoryChange: (category: "all" | PluginCategoryGroup) => void;
  onSourceChange: (source: PluginSourceFilter) => void;
  onClearFilters: () => void;
  onOpenPlugin: (key: string) => void;
  onOpenLocalInstall?: () => void;
};

const RAIL_BUTTON_CLASS =
  "flex h-[30px] w-full cursor-pointer items-center justify-between gap-2 rounded-lg px-2.5 text-left text-xs whitespace-nowrap transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";
const RAIL_BUTTON_ACTIVE = "bg-surface-raised font-semibold text-foreground";
const RAIL_BUTTON_IDLE =
  "text-muted-foreground hover:bg-surface-muted hover:text-foreground";
const RAIL_TITLE_CLASS =
  "px-2 mb-1 mt-2.5 first:mt-0 text-3xs font-semibold tracking-[0.05em] text-muted-foreground/75 uppercase";
const SOURCE_FILTERS: readonly PluginSourceFilter[] = [
  "all",
  "official",
  "community",
  "self-developed",
];

const FEATURED_ART_ICONS = [
  { icon: FileText, color: "#93c5fd" },
  { icon: Code, color: "#6ee7b7" },
  { icon: Globe, color: "#fcd34d" },
  { icon: BookOpen, color: "#c4b5fd" },
  { icon: Sparkles, color: "#f0abfc" },
  { icon: Terminal, color: "#67e8f9" },
] as const;

function buttonBusyKey(action: "install" | "update", key: string): string {
  return `${action}:${key}`;
}

function FeaturedArt() {
  return (
    <span
      aria-hidden="true"
      className="relative grid h-[108px] w-[136px] shrink-0 grid-cols-2 content-center justify-center gap-[7px] overflow-hidden rounded-[14px]"
      style={{
        background:
          "radial-gradient(120% 140% at 20% 15%, #314b86 0%, #182b55 45%, #0d1324 100%)",
      }}
    >
      {FEATURED_ART_ICONS.map(({ icon: Icon, color }, index) => (
        <span
          key={index}
          style={{ color }}
          className="flex size-[30px] items-center justify-center rounded-[9px] border border-white/15 bg-[rgba(15,22,42,0.6)] shadow-[0_6px_14px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.08)]"
        >
          <Icon className="size-[15px]" strokeWidth={1.8} />
        </span>
      ))}
    </span>
  );
}

function RecommendedPlugin({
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
          "linear-gradient(110deg, color-mix(in oklab, var(--color-accent) 13%, var(--color-surface)), var(--color-surface) 62%)",
      }}
      className="mb-[22px] flex min-h-[132px] cursor-pointer flex-wrap items-center gap-[18px] rounded-2xl border border-border px-5 py-[18px] transition-colors hover:border-border-strong"
    >
      <FeaturedArt />
      <div className="min-w-0 flex-1 basis-[220px]">
        <div className="mb-0.5 flex items-center gap-1.5 text-[11.5px] font-semibold text-accent">
          <Sparkles aria-hidden="true" className="size-3" />
          <span>{t("Recommended")}</span>
        </div>
        <div className="mb-1 flex flex-wrap items-center gap-1.5">
          <h2 className="text-[19px] leading-tight font-semibold tracking-[-0.01em] text-foreground">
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
        <p className="line-clamp-2 text-[12.5px] leading-relaxed text-muted-foreground">
          {plugin.description || t("No description.")}
        </p>
      </div>
      <div className="ml-auto flex shrink-0 flex-wrap items-center gap-2">
        {!plugin.installed ? (
          <Button
            size="sm"
            disabled={actionsDisabled}
            className={cn(
              "h-8 rounded-[9px] px-3 text-xs font-medium",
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
              "h-8 rounded-[9px] px-3 text-xs font-medium",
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
            className="h-8 rounded-[9px] px-3 text-xs font-medium"
            onClick={(event) => {
              event.stopPropagation();
              onOpenPlugin(key);
            }}
          >
            <Check aria-hidden="true" className="size-3.5" />
            {t("Added · View details")}
          </Button>
        )}
        <Button
          size="sm"
          variant="ghost"
          className="h-8 rounded-[9px] border border-border px-3 text-xs font-medium text-foreground hover:border-border-strong hover:bg-surface-muted"
          onClick={(event) => {
            event.stopPropagation();
            onOpenPlugin(key);
          }}
        >
          {t("Details")}
        </Button>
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
        disabled={actionsDisabled}
        className={cn(
          "h-7 rounded-[7px] px-2.5 text-[11.5px] font-medium",
          PLUGIN_PRIMARY_BUTTON_CLASS,
        )}
        onClick={(event) => {
          event.stopPropagation();
          handlers.onInstall(plugin);
        }}
      >
        {busyInstall ? (
          <Spinner className="size-3" />
        ) : (
          <Plus aria-hidden="true" className="size-3" />
        )}
        {t("Add")}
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
          "h-7 rounded-[7px] px-2 text-[11.5px] font-medium",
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
      className="flex min-h-[64px] min-w-0 cursor-pointer items-center gap-[11px] rounded-xl border border-border bg-surface px-[13px] py-3 transition-colors hover:border-border-strong hover:bg-surface-muted"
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
  onCategoryChange,
  onSourceChange,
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
  const counts = useMemo(
    () => marketCategoryCounts(queryFiltered),
    [queryFiltered],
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
  const recommended = useMemo(
    () => (showRecommended ? pickRecommendedPlugin(items) : null),
    [items, showRecommended],
  );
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
  const visibleCategoryGroups = CATEGORY_GROUP_ORDER.filter(
    (group) => group !== "other" || counts[group] > 0 || category === group,
  );
  const hasActiveFilters =
    query.trim().length > 0 || category !== "all" || source !== "all";
  const filteredEmpty = filtered.length === 0;
  const itemsEmpty = items.length === 0;
  return (
    <div className="grid grid-cols-1 items-start gap-4 min-[860px]:grid-cols-[162px_minmax(0,1fr)] min-[860px]:gap-[22px]">
      <aside aria-label={t("Plugin filters")} className="min-w-0">
        <div className="flex flex-col gap-0.5 min-[860px]:sticky min-[860px]:top-2">
          <div className="flex flex-col gap-0.5">
            <h2 className={RAIL_TITLE_CLASS}>{t("Categories")}</h2>
            <button
              type="button"
              aria-pressed={category === "all"}
              onClick={() => onCategoryChange("all")}
              className={cn(
                RAIL_BUTTON_CLASS,
                category === "all" ? RAIL_BUTTON_ACTIVE : RAIL_BUTTON_IDLE,
              )}
            >
              <span className="truncate">{t("All plugins")}</span>
              <span className="shrink-0 text-[10.5px] font-normal tabular-nums text-muted-foreground/75">
                {queryFiltered.length}
              </span>
            </button>
            {visibleCategoryGroups.map((group) => (
              <button
                key={group}
                type="button"
                aria-pressed={category === group}
                onClick={() => onCategoryChange(group)}
                className={cn(
                  RAIL_BUTTON_CLASS,
                  category === group ? RAIL_BUTTON_ACTIVE : RAIL_BUTTON_IDLE,
                )}
              >
                <span className="min-w-0 truncate">
                  {t(CATEGORY_GROUP_LABEL_KEYS[group])}
                </span>
                <span className="shrink-0 text-[10.5px] font-normal tabular-nums text-muted-foreground/75">
                  {counts[group]}
                </span>
              </button>
            ))}
          </div>
          <div className="mt-2 flex flex-col gap-0.5">
            <h2 className={RAIL_TITLE_CLASS}>{t("Sources")}</h2>
            {SOURCE_FILTERS.map((option) => (
              <button
                key={option}
                type="button"
                aria-pressed={source === option}
                onClick={() => onSourceChange(option)}
                className={cn(
                  RAIL_BUTTON_CLASS,
                  source === option ? RAIL_BUTTON_ACTIVE : RAIL_BUTTON_IDLE,
                )}
              >
                <span className="min-w-0 truncate">
                  {t(SOURCE_FILTER_LABEL_KEYS[option])}
                </span>
              </button>
            ))}
          </div>
        </div>
      </aside>

      <div className="flex min-w-0 flex-col">
        {recommended ? (
          <RecommendedPlugin
            plugin={recommended}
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
              className="mb-[22px] last:mb-0"
            >
              <div className="mb-0.5 flex items-baseline gap-2">
                <h2
                  id={headingId}
                  className="text-[13px] leading-snug font-semibold text-foreground"
                >
                  {t(CATEGORY_GROUP_LABEL_KEYS[group])}
                </h2>
                <span className="text-2xs text-muted-foreground/75 tabular-nums">
                  {plugins.length}
                </span>
              </div>
              <p className="mb-2.5 text-[11.5px] leading-normal text-muted-foreground">
                {t(CATEGORY_GROUP_DESCRIPTION_KEYS[group])}
              </p>
              <div className="grid grid-cols-1 gap-2.5 min-[860px]:grid-cols-2">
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
    </div>
  );
}
