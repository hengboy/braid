import type { PluginSummary } from "@braid/protocol-ts";
import {
  AtSign,
  Check,
  ChevronDown,
  Ellipsis,
  FolderPlus,
  Power,
  RefreshCw,
  RotateCcw,
  Server,
  Settings2,
  Sparkles,
  Terminal,
  Trash2,
  User,
} from "lucide-react";
import { useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { Menu, MenuItem, MenuSeparator } from "@/components/ui/menu";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  installedStateCounts,
  isPluginConfigurable,
  type PluginActionHandlers,
  type PluginContentGroupId,
  type PluginContentItem,
  type PluginContentSection,
  type PluginInstalledFilter,
  type PluginInstalledMode,
  pluginContentGroups,
  pluginMatchesInstalledFilter,
  pluginMatchesQuery,
  pluginOrigin,
} from "./plugin-marketplace-model";
import {
  ChangelogPopover,
  EmptyPanel,
  OriginBadge,
  PLUGIN_UPDATE_BUTTON_CLASS,
  PluginTileArt,
  RowStatusBadges,
  ToggleSwitch,
} from "./plugin-marketplace-shared";
import { isPluginUpdateAvailable } from "./plugin-registry";

const FILTER_CHIPS: readonly {
  id: PluginInstalledFilter;
  labelKey: string;
}[] = [
  { id: "all", labelKey: "All" },
  { id: "enabled", labelKey: "Enabled" },
  { id: "disabled", labelKey: "Disabled" },
  { id: "updates", labelKey: "Updates" },
  { id: "errors", labelKey: "Errors" },
];

const SEGMENT_CLASS =
  "inline-flex h-[25px] cursor-pointer items-center gap-1 rounded-[7px] px-2.5 text-[11.5px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";
const SEGMENT_ACTIVE =
  "bg-surface-raised text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.16)]";
const SEGMENT_IDLE =
  "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground";

const CONTENT_ITEM_ICONS: Record<PluginContentItem["kind"], typeof Sparkles> = {
  skill: Sparkles,
  command: Terminal,
  mention: AtSign,
  role: User,
  mcp: Server,
};

function InstalledPluginRow({
  plugin,
  handlers,
  onOpenPlugin,
  onConfigurePlugin,
}: {
  plugin: PluginSummary;
  handlers: PluginActionHandlers;
  onOpenPlugin: (key: string) => void;
  onConfigurePlugin?: (plugin: PluginSummary) => void;
}) {
  const t = useT();
  const key = plugin.qualified_key;
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const updateBusy = handlers.busy === `update:${key}`;
  const actionsDisabled = handlers.readOnly || handlers.busy !== null;
  const configurable = isPluginConfigurable(plugin);
  const latestVersion = plugin.latest_version ?? plugin.version;
  return (
    <article
      aria-label={plugin.name}
      className="flex min-w-0 items-center gap-2.5 border-t border-border px-3 py-2.5 transition-colors first:rounded-t-[11px] first:border-t-0 last:rounded-b-[11px] hover:bg-surface-muted"
    >
      <button
        type="button"
        aria-label={t("View details for {name}", { name: plugin.name })}
        title={t("View details for {name}", { name: plugin.name })}
        onClick={() => onOpenPlugin(key)}
        className="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 rounded-md text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
      >
        <PluginTileArt plugin={plugin} size="sm" />
        <span className="flex min-w-0 flex-1 flex-col gap-px">
          <span className="flex flex-wrap items-center gap-1.5 text-[12.5px] leading-snug font-semibold">
            <span className="truncate text-foreground">{plugin.name}</span>
            <OriginBadge origin={pluginOrigin(plugin)} />
            <RowStatusBadges plugin={plugin} />
          </span>
          <span className="block truncate text-[11.5px] leading-normal text-muted-foreground">
            {plugin.description || t("No description.")}
          </span>
        </span>
      </button>
      <div className="relative flex shrink-0 items-center gap-1">
        <ChangelogPopover plugin={plugin} />
        {updateAvailable ? (
          <Button
            size="sm"
            variant="secondary"
            disabled={actionsDisabled}
            title={t("Update to v{version}", { version: latestVersion })}
            className={cn(
              "h-7 shrink-0 rounded-[7px] px-2 text-[11.5px] font-medium",
              PLUGIN_UPDATE_BUTTON_CLASS,
            )}
            onClick={() => handlers.onUpdate(plugin)}
          >
            {updateBusy ? (
              <Spinner className="size-3.5" />
            ) : (
              <RefreshCw aria-hidden="true" className="size-3.5" />
            )}
            {t("Update")}
          </Button>
        ) : null}
        <ToggleSwitch
          plugin={plugin}
          disabled={actionsDisabled}
          onToggle={() => handlers.onToggle(plugin)}
        />
        <Menu
          trigger={<Ellipsis aria-hidden="true" className="size-4" />}
          triggerLabel={t("More actions for {name}", { name: plugin.name })}
          align="end"
          className="size-7 rounded-[7px] text-muted-foreground hover:bg-surface-raised hover:text-foreground"
        >
          <MenuItem onClick={() => onOpenPlugin(key)}>
            {t("View details")}
          </MenuItem>
          {configurable && onConfigurePlugin ? (
            <MenuItem
              icon={<Settings2 aria-hidden="true" className="size-3.5" />}
              onClick={() => onConfigurePlugin(plugin)}
            >
              {t("Configure")}
            </MenuItem>
          ) : null}
          {!handlers.readOnly ? (
            <>
              <MenuItem
                icon={<Power aria-hidden="true" className="size-3.5" />}
                onClick={() => handlers.onToggle(plugin)}
              >
                {plugin.enabled ? t("Disable") : t("Enable")}
              </MenuItem>
              {updateAvailable ? (
                <MenuItem
                  icon={<RefreshCw aria-hidden="true" className="size-3.5" />}
                  onClick={() => handlers.onUpdate(plugin)}
                >
                  {t("Update")}
                </MenuItem>
              ) : null}
              {plugin.previous_version ? (
                <MenuItem
                  icon={<RotateCcw aria-hidden="true" className="size-3.5" />}
                  onClick={() => handlers.onRollback(plugin)}
                >
                  {t("Rollback")}
                </MenuItem>
              ) : null}
              <MenuSeparator />
              <MenuItem
                icon={<Trash2 aria-hidden="true" className="size-3.5" />}
                onClick={() => handlers.onUninstall(plugin)}
              >
                {t("Uninstall…")}
              </MenuItem>
            </>
          ) : null}
        </Menu>
      </div>
    </article>
  );
}

function ByContentView({
  items,
  query,
  onOpenPluginSection,
  onClearQuery,
}: {
  items: readonly PluginSummary[];
  query: string;
  onOpenPluginSection: (
    pluginKey: string,
    anchor: PluginContentSection,
  ) => void;
  onClearQuery: () => void;
}) {
  const t = useT();
  const [collapsed, setCollapsed] = useState<
    Partial<Record<PluginContentGroupId, boolean>>
  >({});
  const [expanded, setExpanded] = useState<
    Partial<Record<PluginContentGroupId, boolean>>
  >({});
  const groups = useMemo(
    () => pluginContentGroups(items, query),
    [items, query],
  );
  const activeCount = useMemo(
    () => items.filter((plugin) => plugin.installed && plugin.enabled).length,
    [items],
  );
  const totalItems = groups.reduce(
    (total, group) => total + group.items.length,
    0,
  );
  if (activeCount === 0) {
    return (
      <EmptyPanel
        icon={<Sparkles aria-hidden="true" className="size-5" />}
        title={t("No active plugins.")}
        description={t(
          "Enable an installed plugin to see its Skills, commands, roles and MCP servers.",
        )}
      />
    );
  }
  if (query.trim().length > 0 && totalItems === 0) {
    return (
      <EmptyPanel
        title={t("No content matches your search.")}
        description={t("Try a different search or clear the search box.")}
        action={
          <Button
            size="sm"
            variant="secondary"
            className="h-8 rounded-[9px] px-3 text-xs"
            onClick={onClearQuery}
          >
            {t("Clear search")}
          </Button>
        }
      />
    );
  }
  return (
    <div className="flex flex-col">
      {groups.map((group, groupIndex) => {
        const isCollapsed = Boolean(collapsed[group.id]);
        const isExpanded = Boolean(expanded[group.id]);
        const limit =
          group.id === "skills" || group.id === "commands"
            ? 6
            : group.items.length;
        const visibleItems = isExpanded
          ? group.items
          : group.items.slice(0, limit);
        const hiddenCount = group.items.length - visibleItems.length;
        return (
          <section
            key={group.id}
            data-testid={`content-group-${group.id}`}
            aria-label={t(group.labelKey)}
            className={cn(
              "border-t border-border pt-3.5",
              groupIndex === 0 ? "mt-0 border-t-0 pt-0" : "mt-[22px]",
            )}
          >
            <button
              type="button"
              aria-expanded={!isCollapsed}
              onClick={() =>
                setCollapsed((current) => ({
                  ...current,
                  [group.id]: !current[group.id],
                }))
              }
              className="flex w-full cursor-pointer items-center gap-1.5 rounded-md py-0.5 text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <ChevronDown
                aria-hidden="true"
                className={cn(
                  "size-3.5 text-muted-foreground/75 transition-transform",
                  isCollapsed && "-rotate-90",
                )}
              />
              <span className="text-[13px] font-semibold text-foreground">
                {t(group.labelKey)}
              </span>
              <span className="text-[11.5px] font-medium text-muted-foreground/75 tabular-nums">
                {group.items.length}
              </span>
              <span className="ml-auto text-[10.5px] font-normal text-muted-foreground/75">
                {t("Follows its plugin")}
              </span>
            </button>
            {!isCollapsed ? (
              <div className="mt-1 flex flex-col">
                {group.items.length === 0 ? (
                  <p className="py-1 pr-0 pl-6 text-[11.5px] text-muted-foreground/75">
                    {t("No active content in this group.")}
                  </p>
                ) : (
                  <>
                    <ul className="flex flex-col gap-0.5">
                      {visibleItems.map((item) => {
                        const Icon = CONTENT_ITEM_ICONS[item.kind];
                        const description =
                          item.description || item.detail || t("Quick mention");
                        return (
                          <li key={item.id}>
                            <button
                              type="button"
                              onClick={() =>
                                onOpenPluginSection(
                                  item.owner.qualified_key,
                                  item.anchor,
                                )
                              }
                              className="-mx-2 flex w-[calc(100%+16px)] min-w-0 cursor-pointer items-center gap-2.5 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-focus"
                            >
                              <span
                                aria-hidden="true"
                                className="inline-flex size-[15px] shrink-0 items-center justify-center rounded-[5px] border border-[#2f6fed] bg-[#2f6fed] text-white"
                              >
                                <Check className="size-2.5" strokeWidth={2.4} />
                              </span>
                              <Icon
                                aria-hidden="true"
                                className="size-3.5 shrink-0 text-muted-foreground/75"
                              />
                              <span
                                className={cn(
                                  "max-w-[42%] shrink-0 truncate text-xs font-medium text-foreground",
                                  (item.kind === "skill" ||
                                    item.kind === "mention") &&
                                    "font-mono",
                                )}
                              >
                                {item.name}
                              </span>
                              <span className="min-w-0 flex-1 truncate text-[11.5px] text-muted-foreground">
                                {description}
                              </span>
                              <span className="shrink-0 text-[10.5px] whitespace-nowrap text-muted-foreground/75">
                                {item.owner.name}
                              </span>
                            </button>
                          </li>
                        );
                      })}
                    </ul>
                    {hiddenCount > 0 ? (
                      <button
                        type="button"
                        onClick={() =>
                          setExpanded((current) => ({
                            ...current,
                            [group.id]: true,
                          }))
                        }
                        className="mt-1 ml-6 cursor-pointer self-start rounded-md px-0.5 py-0.5 text-[11.5px] text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                      >
                        {t("Show {count} more", { count: hiddenCount })}
                      </button>
                    ) : null}
                  </>
                )}
              </div>
            ) : null}
          </section>
        );
      })}
    </div>
  );
}

export type InstalledViewProps = PluginActionHandlers & {
  items: readonly PluginSummary[];
  query: string;
  mode: PluginInstalledMode;
  filter: PluginInstalledFilter;
  onModeChange: (mode: PluginInstalledMode) => void;
  onFilterChange: (filter: PluginInstalledFilter) => void;
  onClearFilters: () => void;
  onClearQuery: () => void;
  onOpenPlugin: (key: string) => void;
  onOpenPluginSection: (
    pluginKey: string,
    anchor: PluginContentSection,
  ) => void;
  onOpenLocalInstall: () => void;
  onConfigurePlugin?: (plugin: PluginSummary) => void;
};

export function InstalledView({
  items,
  query,
  mode,
  filter,
  busy,
  readOnly,
  onModeChange,
  onFilterChange,
  onClearFilters,
  onClearQuery,
  onOpenPlugin,
  onOpenPluginSection,
  onOpenLocalInstall,
  onConfigurePlugin,
  onInstall,
  onUpdate,
  onToggle,
  onRollback,
  onUninstall,
}: InstalledViewProps) {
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
  const counts = useMemo(() => installedStateCounts(items), [items]);
  const installed = useMemo(
    () => items.filter((plugin) => plugin.installed),
    [items],
  );
  const visible = useMemo(
    () =>
      installed.filter(
        (plugin) =>
          pluginMatchesInstalledFilter(plugin, filter) &&
          pluginMatchesQuery(plugin, query),
      ),
    [installed, filter, query],
  );
  const filterActive = filter !== "all" || query.trim().length > 0;
  return (
    <div className="flex flex-col gap-0">
      <div className="mt-0.5 mb-2.5 flex flex-wrap items-center gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <div
            role="tablist"
            aria-label={t("Installed view")}
            className="inline-flex rounded-[9px] border border-border bg-surface-muted p-[2px]"
          >
            <button
              type="button"
              role="tab"
              aria-selected={mode === "plugin"}
              onClick={() => onModeChange("plugin")}
              className={cn(
                SEGMENT_CLASS,
                mode === "plugin" ? SEGMENT_ACTIVE : SEGMENT_IDLE,
              )}
            >
              {t("By plugin")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "content"}
              onClick={() => onModeChange("content")}
              className={cn(
                SEGMENT_CLASS,
                mode === "content" ? SEGMENT_ACTIVE : SEGMENT_IDLE,
              )}
            >
              {t("By content")}
            </button>
          </div>
          {mode === "plugin" ? (
            <fieldset className="m-0 flex flex-wrap items-center gap-1 border-0 p-0">
              <legend className="sr-only">
                {t("Filter installed plugins")}
              </legend>
              {FILTER_CHIPS.map((chip) => {
                const active = filter === chip.id;
                return (
                  <button
                    key={chip.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => onFilterChange(chip.id)}
                    className={cn(
                      "inline-flex h-[26px] cursor-pointer items-center gap-1 rounded-full border px-2.5 text-[11px] whitespace-nowrap transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      active
                        ? "border-accent/45 bg-accent/15 text-accent"
                        : "border-border bg-transparent text-muted-foreground hover:border-border-strong hover:text-foreground",
                    )}
                  >
                    {t(chip.labelKey)}
                    <span className="text-2xs tabular-nums opacity-75">
                      {counts[chip.id]}
                    </span>
                  </button>
                );
              })}
            </fieldset>
          ) : (
            <span className="text-[11px] text-muted-foreground/75">
              {t("Viewing active contributions from all enabled plugins.")}
            </span>
          )}
        </div>
        <span className="min-w-1 flex-1" />
        <Button
          size="sm"
          variant="secondary"
          disabled={readOnly}
          className="h-7 rounded-lg px-2.5 text-[11.5px] font-medium"
          onClick={onOpenLocalInstall}
        >
          <FolderPlus aria-hidden="true" className="size-3.5" />
          {t("Local install")}
        </Button>
      </div>

      {mode === "plugin" ? (
        visible.length === 0 ? (
          <EmptyPanel
            icon={<Sparkles aria-hidden="true" className="size-5" />}
            title={
              installed.length === 0
                ? t("No plugins installed yet.")
                : query.trim().length > 0
                  ? t("No installed plugins match your search.")
                  : t("No installed plugins match this filter.")
            }
            description={
              installed.length === 0
                ? t("Add plugins from the Market or install a local package.")
                : t("Try a different search or clear the filters.")
            }
            action={
              filterActive && installed.length > 0 ? (
                <Button
                  size="sm"
                  variant="secondary"
                  className="h-8 rounded-[9px] px-3 text-xs"
                  onClick={onClearFilters}
                >
                  {t("Clear filters")}
                </Button>
              ) : null
            }
          />
        ) : (
          <section
            data-testid="installed-panel"
            aria-label={t("Installed plugins")}
            className="flex flex-col rounded-xl border border-border bg-surface"
          >
            {visible.map((plugin) => (
              <InstalledPluginRow
                key={plugin.qualified_key}
                plugin={plugin}
                handlers={handlers}
                onOpenPlugin={onOpenPlugin}
                onConfigurePlugin={onConfigurePlugin}
              />
            ))}
          </section>
        )
      ) : (
        <ByContentView
          items={items}
          query={query}
          onOpenPluginSection={onOpenPluginSection}
          onClearQuery={onClearQuery}
        />
      )}
    </div>
  );
}
