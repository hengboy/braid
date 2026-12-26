import type { PluginSummary } from "@braid/protocol-ts";
import {
  Check,
  ChevronDown,
  Ellipsis,
  FolderInput,
  Power,
  RefreshCw,
  RotateCcw,
  Settings2,
  Trash2,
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
  "inline-flex cursor-pointer items-center gap-1 rounded-md px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";
const SEGMENT_ACTIVE = "bg-surface-raised text-foreground shadow-sm";
const SEGMENT_IDLE =
  "text-muted-foreground hover:text-foreground hover:bg-surface-muted/60";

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
  return (
    <article
      aria-label={plugin.name}
      className="flex min-w-0 items-center gap-2 px-3 py-2.5"
    >
      <button
        type="button"
        aria-label={t("View details for {name}", { name: plugin.name })}
        onClick={() => onOpenPlugin(key)}
        className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 rounded-md text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
      >
        <PluginTileArt plugin={plugin} size="sm" />
        <span className="min-w-0 flex-1">
          <span className="flex flex-wrap items-center gap-1.5">
            <span className="truncate text-sm font-medium text-foreground">
              {plugin.name}
            </span>
            <OriginBadge origin={pluginOrigin(plugin)} />
            <RowStatusBadges plugin={plugin} />
          </span>
          <span className="mt-0.5 block truncate text-xs text-muted-foreground">
            {plugin.description || t("No description.")}
          </span>
        </span>
      </button>
      <div className="flex shrink-0 items-center gap-1">
        <ChangelogPopover plugin={plugin} />
        {updateAvailable ? (
          <Button
            size="sm"
            variant="secondary"
            disabled={actionsDisabled}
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
          <Button size="sm" variant="secondary" onClick={onClearQuery}>
            {t("Clear search")}
          </Button>
        }
      />
    );
  }
  return (
    <div className="flex flex-col gap-3">
      {groups.map((group) => {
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
            className="overflow-hidden rounded-card border border-border bg-surface"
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
              className="flex w-full cursor-pointer items-center justify-between gap-2 px-3 py-2 text-left transition-colors hover:bg-surface-muted/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <span className="flex items-center gap-2">
                <ChevronDown
                  aria-hidden="true"
                  className={cn(
                    "size-3.5 text-muted-foreground transition-transform",
                    isCollapsed && "-rotate-90",
                  )}
                />
                <span className="text-xs font-semibold text-foreground">
                  {t(group.labelKey)}
                </span>
                <span className="rounded-full bg-surface-muted px-1.5 text-2xs tabular-nums text-muted-foreground">
                  {group.items.length}
                </span>
              </span>
            </button>
            {!isCollapsed ? (
              <div className="border-t border-border">
                {group.items.length === 0 ? (
                  <p className="px-3 py-2 text-xs text-muted-foreground">
                    {t("No active content in this group.")}
                  </p>
                ) : (
                  <ul className="flex flex-col divide-y divide-border">
                    {visibleItems.map((item) => (
                      <li key={item.id}>
                        <button
                          type="button"
                          onClick={() =>
                            onOpenPluginSection(
                              item.owner.qualified_key,
                              item.anchor,
                            )
                          }
                          className="flex w-full cursor-pointer items-start gap-2 px-3 py-2 text-left transition-colors hover:bg-surface-muted/60 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-focus"
                        >
                          <span
                            role="img"
                            aria-label={t("Active")}
                            className="mt-0.5 inline-flex size-4 shrink-0 items-center justify-center rounded-full border border-success/30 bg-success-surface text-success"
                          >
                            <Check aria-hidden="true" className="size-2.5" />
                          </span>
                          <span className="min-w-0 flex-1">
                            <span className="flex flex-wrap items-center gap-1.5">
                              <span
                                className={cn(
                                  "truncate text-xs font-medium text-foreground",
                                  (item.kind === "skill" ||
                                    item.kind === "mention") &&
                                    "font-mono",
                                )}
                              >
                                {item.name}
                              </span>
                              {item.detail ? (
                                <code className="truncate font-mono text-2xs text-muted-foreground">
                                  {item.detail}
                                </code>
                              ) : null}
                            </span>
                            {item.description ? (
                              <span className="mt-0.5 block truncate text-xs text-muted-foreground">
                                {item.description}
                              </span>
                            ) : null}
                          </span>
                          <span className="shrink-0 rounded-full border border-border bg-surface-muted px-2 py-0.5 text-2xs text-muted-foreground">
                            {item.owner.name}
                          </span>
                        </button>
                      </li>
                    ))}
                    {hiddenCount > 0 ? (
                      <li>
                        <button
                          type="button"
                          onClick={() =>
                            setExpanded((current) => ({
                              ...current,
                              [group.id]: true,
                            }))
                          }
                          className="flex w-full cursor-pointer items-center justify-center px-3 py-2 text-xs font-medium text-accent transition-colors hover:bg-surface-muted/60 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-focus"
                        >
                          {t("Show {count} more", { count: hiddenCount })}
                        </button>
                      </li>
                    ) : null}
                  </ul>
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
    <div className="mx-auto flex w-full max-w-[1240px] flex-col gap-3 p-4 min-[900px]:p-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <div
            role="tablist"
            aria-label={t("Installed view")}
            className="inline-flex rounded-md border border-border bg-surface-muted p-0.5"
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
                      "inline-flex cursor-pointer items-center gap-1 rounded-full border px-2 py-1 text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      active
                        ? "border-accent/40 bg-accent/15 text-accent"
                        : "border-border bg-surface text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                    )}
                  >
                    {t(chip.labelKey)}
                    <span className="rounded-full bg-surface-muted px-1.5 text-2xs tabular-nums text-muted-foreground">
                      {counts[chip.id]}
                    </span>
                  </button>
                );
              })}
            </fieldset>
          ) : null}
        </div>
        <Button
          size="sm"
          variant="secondary"
          disabled={readOnly}
          onClick={onOpenLocalInstall}
        >
          <FolderInput aria-hidden="true" className="size-3.5" />
          {t("Local install")}
        </Button>
      </div>

      {mode === "plugin" ? (
        visible.length === 0 ? (
          <EmptyPanel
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
                <Button size="sm" variant="secondary" onClick={onClearFilters}>
                  {t("Clear filters")}
                </Button>
              ) : null
            }
          />
        ) : (
          <section
            data-testid="installed-panel"
            aria-label={t("Installed plugins")}
            className="flex flex-col divide-y divide-border overflow-hidden rounded-card border border-border bg-surface"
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
