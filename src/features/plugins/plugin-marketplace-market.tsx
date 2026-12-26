import type { PluginSummary } from "@braid/protocol-ts";
import { Download, RefreshCw } from "lucide-react";
import { useMemo } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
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
};

const RAIL_BUTTON_CLASS =
  "flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";
const RAIL_BUTTON_ACTIVE = "bg-accent/15 font-medium text-accent";
const RAIL_BUTTON_IDLE =
  "text-muted-foreground hover:bg-surface-muted hover:text-foreground";
const COUNT_CLASS =
  "shrink-0 rounded-full bg-surface-muted px-1.5 text-2xs tabular-nums text-muted-foreground";
const SOURCE_FILTERS: readonly PluginSourceFilter[] = [
  "all",
  "official",
  "community",
  "self-developed",
];

function buttonBusyKey(action: "install" | "update", key: string): string {
  return `${action}:${key}`;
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
      aria-label={plugin.name}
      data-featured-plugin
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
      className="flex cursor-pointer flex-col gap-4 rounded-card border border-border bg-surface p-4 transition-colors hover:border-border-strong sm:flex-row sm:items-center"
    >
      <PluginTileArt plugin={plugin} size="xl" />
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-2xs font-semibold tracking-[0.08em] text-accent uppercase">
            {t("Recommended")}
          </span>
          <OriginBadge origin={pluginOrigin(plugin)} />
          {updateAvailable && plugin.access_growth ? (
            <Badge tone="warning" className="px-2 py-0 text-2xs">
              {t("Permission review required")}
            </Badge>
          ) : null}
        </div>
        <h2 className="mt-1 text-base font-semibold text-foreground">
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
        <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
          {plugin.description || t("No description.")}
        </p>
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        {!plugin.installed ? (
          <Button
            size="sm"
            disabled={actionsDisabled}
            onClick={(event) => {
              event.stopPropagation();
              handlers.onInstall(plugin);
            }}
          >
            {busyInstall ? (
              <Spinner className="size-3.5" />
            ) : (
              <Download aria-hidden="true" className="size-3.5" />
            )}
            {t("Add")}
          </Button>
        ) : updateAvailable ? (
          <Button
            size="sm"
            disabled={actionsDisabled}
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
            onClick={(event) => {
              event.stopPropagation();
              onOpenPlugin(key);
            }}
          >
            {t("Added · View details")}
          </Button>
        )}
        <Button
          size="sm"
          variant="outline"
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
  const busyInstall = handlers.busy === buttonBusyKey("install", key);
  const busyUpdate = handlers.busy === buttonBusyKey("update", key);
  const actionsDisabled = handlers.readOnly || handlers.busy !== null;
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
      className="flex min-w-0 cursor-pointer items-start gap-3 rounded-card border border-border bg-surface p-3 transition-colors hover:border-border-strong"
    >
      <PluginTileArt plugin={plugin} size="sm" />
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-1.5">
          <h3 className="min-w-0 truncate text-sm font-medium text-foreground">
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
            <Badge tone="warning" className="px-2 py-0 text-2xs">
              {t("Permission review required")}
            </Badge>
          ) : null}
        </div>
        <p className="mt-1 line-clamp-1 text-xs text-muted-foreground">
          {plugin.description || t("No description.")}
        </p>
      </div>
      <div className="flex shrink-0 items-center">
        {!plugin.installed ? (
          <Button
            size="sm"
            disabled={actionsDisabled}
            onClick={(event) => {
              event.stopPropagation();
              handlers.onInstall(plugin);
            }}
          >
            {busyInstall ? (
              <Spinner className="size-3.5" />
            ) : (
              <Download aria-hidden="true" className="size-3.5" />
            )}
            {t("Add")}
          </Button>
        ) : updateAvailable ? (
          <Button
            size="sm"
            variant="secondary"
            disabled={actionsDisabled}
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
            {t("Update")}
          </Button>
        ) : !plugin.enabled ? (
          <Button size="sm" variant="secondary" disabled>
            {t("Disabled")}
          </Button>
        ) : (
          <Button
            size="sm"
            variant="secondary"
            onClick={(event) => {
              event.stopPropagation();
              onOpenPlugin(key);
            }}
          >
            {t("Added")}
          </Button>
        )}
      </div>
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
    (group) => counts[group] > 0 || category === group,
  );
  const hasActiveFilters =
    query.trim().length > 0 || category !== "all" || source !== "all";
  const filteredEmpty = filtered.length === 0;
  const itemsEmpty = items.length === 0;
  return (
    <div className="mx-auto flex w-full max-w-[1240px] min-h-0 flex-col gap-4 p-4 min-[900px]:flex-row min-[900px]:p-5">
      <aside
        aria-label={t("Plugin filters")}
        className="w-full shrink-0 min-[900px]:w-52"
      >
        <div className="flex flex-col gap-4 min-[900px]:sticky min-[900px]:top-4">
          <div className="flex flex-col gap-1">
            <h2 className="px-2 text-2xs font-semibold tracking-[0.08em] text-muted-foreground uppercase">
              {t("Categories")}
            </h2>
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
              <span className={COUNT_CLASS}>{queryFiltered.length}</span>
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
                <span className={COUNT_CLASS}>{counts[group]}</span>
              </button>
            ))}
          </div>
          <div className="flex flex-col gap-1">
            <h2 className="px-2 text-2xs font-semibold tracking-[0.08em] text-muted-foreground uppercase">
              {t("Sources")}
            </h2>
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

      <div className="flex min-w-0 flex-1 flex-col gap-4">
        {recommended ? (
          <RecommendedPlugin
            plugin={recommended}
            handlers={handlers}
            onOpenPlugin={onOpenPlugin}
          />
        ) : null}

        {filteredEmpty && !recommended ? (
          <EmptyPanel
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
                <Button size="sm" variant="secondary" onClick={onClearFilters}>
                  {t("Clear filters")}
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
              className="flex flex-col gap-2"
            >
              <div className="flex items-center gap-2">
                <h2
                  id={headingId}
                  className="text-xs font-semibold tracking-[0.06em] text-muted-foreground uppercase"
                >
                  {t(CATEGORY_GROUP_LABEL_KEYS[group])}
                </h2>
                <span className="text-2xs tabular-nums text-muted-foreground">
                  {plugins.length}
                </span>
              </div>
              <div className="grid gap-3 sm:grid-cols-2">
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
