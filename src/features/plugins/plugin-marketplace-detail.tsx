import type {
  PluginPanelContribution,
  PluginSummary,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  ChevronLeft,
  Download,
  Ellipsis,
  Power,
  RefreshCw,
  RotateCcw,
  Settings2,
  Trash2,
} from "lucide-react";
import { type RefObject, useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Menu, MenuItem, MenuSeparator } from "@/components/ui/menu";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  DetailChangelogSection,
  DetailContentsSection,
  DetailOverviewSection,
  DetailPermissionsSection,
} from "./plugin-marketplace-detail-sections";
import {
  DETAIL_SECTION_LABEL_KEYS,
  DETAIL_SECTION_ORDER,
  detailAnchorId,
  detailSectionForAnchor,
  formatPluginDate,
  isPluginConfigurable,
  type PluginActionHandlers,
  type PluginContentSection,
  type PluginDetailAnchor,
  type PluginDetailSection,
  type PluginGrowthMode,
  pluginContentsCounts,
  pluginExecutionMetadata,
  pluginSourceText,
} from "./plugin-marketplace-model";
import { ToggleSwitch } from "./plugin-marketplace-shared";
import { isPluginUpdateAvailable } from "./plugin-registry";

function DetailActionCard({
  plugin,
  handlers,
  onConfigurePlugin,
  onReviewGrowth,
}: {
  plugin: PluginSummary;
  handlers: PluginActionHandlers;
  onConfigurePlugin?: (plugin: PluginSummary) => void;
  onReviewGrowth: (plugin: PluginSummary, mode: PluginGrowthMode) => void;
}) {
  const t = useT();
  const key = plugin.qualified_key;
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const configurable = isPluginConfigurable(plugin);
  const latestVersion = plugin.latest_version ?? plugin.version;
  const actionsDisabled = handlers.readOnly || handlers.busy !== null;
  const busyInstall = handlers.busy === `install:${key}`;
  const busyUpdate = handlers.busy === `update:${key}`;
  const busyToggle =
    handlers.busy === `enable:${key}` || handlers.busy === `disable:${key}`;
  const showMenu = plugin.installed && (!handlers.readOnly || configurable);
  return (
    <div className="flex flex-col gap-3 rounded-card border border-border bg-surface p-3">
      <div className="flex items-center justify-between gap-2 text-xs">
        <span className="text-muted-foreground">
          {plugin.installed ? t("Installed") : t("Not installed")}
        </span>
        <div className="flex items-center gap-1.5">
          <span className="font-mono font-medium text-foreground">
            v{plugin.version}
          </span>
          {showMenu ? (
            <Menu
              trigger={<Ellipsis aria-hidden="true" className="size-4" />}
              triggerLabel={t("More actions for {name}", {
                name: plugin.name,
              })}
              align="end"
            >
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
                      icon={
                        <RefreshCw aria-hidden="true" className="size-3.5" />
                      }
                      onClick={() => handlers.onUpdate(plugin)}
                    >
                      {t("Update")}
                    </MenuItem>
                  ) : null}
                  {plugin.previous_version ? (
                    <MenuItem
                      icon={
                        <RotateCcw aria-hidden="true" className="size-3.5" />
                      }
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
          ) : null}
        </div>
      </div>

      {!plugin.installed ? (
        <>
          <Button
            className="w-full"
            disabled={actionsDisabled}
            onClick={() => handlers.onInstall(plugin)}
          >
            {busyInstall ? (
              <Spinner className="size-3.5" />
            ) : (
              <Download aria-hidden="true" className="size-3.5" />
            )}
            {t("Add")}
          </Button>
          <p className="text-2xs leading-relaxed text-muted-foreground">
            {t("Adds the plugin and enables it on this host immediately.")}
          </p>
        </>
      ) : (
        <>
          {updateAvailable ? (
            <Button
              className="w-full"
              disabled={actionsDisabled}
              onClick={() => handlers.onUpdate(plugin)}
            >
              {busyUpdate ? (
                <Spinner className="size-3.5" />
              ) : (
                <RefreshCw aria-hidden="true" className="size-3.5" />
              )}
              {t("Update to v{version}", { version: latestVersion })}
            </Button>
          ) : configurable ? (
            <Button
              className="w-full"
              disabled={!onConfigurePlugin}
              onClick={() => onConfigurePlugin?.(plugin)}
            >
              <Settings2 aria-hidden="true" className="size-3.5" />
              {t("Configure")}
            </Button>
          ) : plugin.enabled ? (
            <Button
              className="w-full"
              variant="secondary"
              disabled={actionsDisabled}
              onClick={() => handlers.onToggle(plugin)}
            >
              {busyToggle ? (
                <Spinner className="size-3.5" />
              ) : (
                <Power aria-hidden="true" className="size-3.5" />
              )}
              {t("Disable")}
            </Button>
          ) : (
            <Button
              className="w-full"
              disabled={actionsDisabled}
              onClick={() => handlers.onToggle(plugin)}
            >
              {busyToggle ? (
                <Spinner className="size-3.5" />
              ) : (
                <Power aria-hidden="true" className="size-3.5" />
              )}
              {t("Enable")}
            </Button>
          )}

          {updateAvailable && configurable ? (
            <Button
              variant="secondary"
              className="w-full"
              disabled={!onConfigurePlugin}
              onClick={() => onConfigurePlugin?.(plugin)}
            >
              <Settings2 aria-hidden="true" className="size-3.5" />
              {t("Configure")}
            </Button>
          ) : null}

          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">
              {plugin.enabled ? t("Enabled") : t("Disabled")}
            </span>
            <ToggleSwitch
              plugin={plugin}
              disabled={actionsDisabled}
              onToggle={() => handlers.onToggle(plugin)}
            />
          </div>

          {plugin.access_growth && updateAvailable ? (
            <button
              type="button"
              onClick={() => onReviewGrowth(plugin, "update")}
              className="flex cursor-pointer items-start gap-1.5 rounded-md border border-warning/35 bg-warning-surface px-2 py-1.5 text-left text-2xs text-warning transition-colors hover:border-warning/50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <AlertTriangle
                aria-hidden="true"
                className="mt-0.5 size-3 shrink-0"
              />
              <span>{t("Permission review required before updating.")}</span>
            </button>
          ) : null}
        </>
      )}
    </div>
  );
}

function QuickFact({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-start justify-between gap-2">
      <dt className="shrink-0 text-muted-foreground">{label}</dt>
      <dd className="min-w-0 text-right text-foreground [overflow-wrap:anywhere]">
        {value}
      </dd>
    </div>
  );
}

function DetailContentsCard({
  plugin,
  onJump,
}: {
  plugin: PluginSummary;
  onJump: (anchor: PluginDetailAnchor) => void;
}) {
  const t = useT();
  const counts = pluginContentsCounts(plugin);
  const rows: {
    key: string;
    anchor: PluginContentSection;
    label: string;
    count: number;
  }[] = [
    {
      key: "commands",
      anchor: "commands",
      label: t("Commands & mentions"),
      count: counts.commands,
    },
    {
      key: "skills",
      anchor: "skills",
      label: t("Skills"),
      count: counts.skills,
    },
    { key: "mcp", anchor: "mcp", label: t("MCP"), count: counts.mcp },
    {
      key: "extensions",
      anchor: "extensions",
      label: t("Extensions"),
      count: counts.extensions,
    },
  ];
  const execution = pluginExecutionMetadata(plugin.execution);
  return (
    <div className="flex flex-col gap-3 rounded-card border border-border bg-surface p-3">
      <div className="flex flex-col gap-1">
        <h2 className="text-xs font-semibold text-foreground">
          {t("Contents")}
        </h2>
        {rows.map((row) => (
          <button
            key={row.key}
            type="button"
            onClick={() => onJump(row.anchor)}
            className="flex cursor-pointer items-center justify-between gap-2 rounded-md px-2 py-1 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <span className="truncate">{row.label}</span>
            <span className="shrink-0 rounded-full bg-surface-muted px-1.5 text-2xs tabular-nums text-muted-foreground">
              {row.count}
            </span>
          </button>
        ))}
      </div>
      <div className="flex flex-col gap-1.5 border-t border-border pt-3">
        <h2 className="text-xs font-semibold text-foreground">
          {t("Quick facts")}
        </h2>
        <dl className="flex flex-col gap-1 text-2xs">
          <QuickFact label={t("Version")} value={`v${plugin.version}`} />
          <QuickFact label={t("Publisher")} value={plugin.publisher} />
          <QuickFact
            label={t("Source")}
            value={pluginSourceText(plugin) ?? t("Catalog")}
          />
          <QuickFact label={t("Execution")} value={t(execution.label)} />
          <QuickFact
            label={t("Updated")}
            value={
              formatPluginDate(plugin.updated_at ?? plugin.installed_at) ??
              t("Unknown")
            }
          />
        </dl>
      </div>
    </div>
  );
}

function DetailTrustCard({
  plugin,
  onJump,
  onReviewGrowth,
}: {
  plugin: PluginSummary;
  onJump: (anchor: PluginDetailAnchor) => void;
  onReviewGrowth: (plugin: PluginSummary, mode: PluginGrowthMode) => void;
}) {
  const t = useT();
  const execution = pluginExecutionMetadata(plugin.execution);
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const capabilities = plugin.capabilities ?? [];
  const showGrowth =
    plugin.access_growth && (!plugin.installed || updateAvailable);
  return (
    <div className="flex flex-col gap-3 rounded-card border border-border bg-surface p-3">
      <h2 className="text-xs font-semibold text-foreground">
        {t("Permissions & trust")}
      </h2>
      <div className="flex items-center justify-between gap-2">
        <span className="text-xs font-medium text-foreground">
          {t(execution.label)}
        </span>
        <Badge tone={execution.tone} className="px-2 py-0 text-2xs">
          {t(execution.risk)}
        </Badge>
      </div>
      <p className="text-2xs leading-relaxed text-muted-foreground">
        {t(execution.description)}
      </p>
      {showGrowth ? (
        <div
          role="alert"
          className="flex flex-col gap-1.5 rounded-md border border-warning/35 bg-warning-surface px-2 py-1.5 text-2xs text-warning"
        >
          <span className="flex items-start gap-1.5">
            <AlertTriangle
              aria-hidden="true"
              className="mt-0.5 size-3 shrink-0"
            />
            <span>
              {plugin.installed
                ? t("Permission review required before updating.")
                : t("Permission review required before installing.")}
            </span>
          </span>
          <button
            type="button"
            onClick={() =>
              onReviewGrowth(plugin, plugin.installed ? "update" : "install")
            }
            className="cursor-pointer self-start font-medium underline underline-offset-2 transition-opacity hover:opacity-80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            {t("Review changes")}
          </button>
        </div>
      ) : null}
      {capabilities.length === 0 ? (
        <p className="text-2xs text-muted-foreground">
          {t("No host capabilities requested.")}
        </p>
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-1">
            {capabilities.slice(0, 3).map((capability) => (
              <code
                key={capability}
                className="rounded bg-surface-muted px-1.5 py-0.5 font-mono text-2xs text-foreground"
              >
                {capability}
              </code>
            ))}
            {capabilities.length > 3 ? (
              <span className="rounded bg-surface-muted px-1.5 py-0.5 font-mono text-2xs text-muted-foreground">
                +{capabilities.length - 3}
              </span>
            ) : null}
          </div>
          <button
            type="button"
            onClick={() => onJump("permissions")}
            className="cursor-pointer self-start text-2xs font-medium text-accent underline underline-offset-2 transition-opacity hover:opacity-80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            {t("View all {count} permissions…", {
              count: capabilities.length,
            })}
          </button>
        </>
      )}
    </div>
  );
}

export type DetailViewProps = PluginActionHandlers & {
  plugin: PluginSummary;
  initialAnchor: PluginDetailAnchor | null;
  anchorNonce: number;
  scrollRootRef: RefObject<HTMLDivElement | null>;
  onBack: () => void;
  onConfigurePlugin?: (plugin: PluginSummary) => void;
  onOpenPanel?: (plugin: PluginSummary, panel: PluginPanelContribution) => void;
  onReviewGrowth: (plugin: PluginSummary, mode: PluginGrowthMode) => void;
};

export function DetailView({
  plugin,
  initialAnchor,
  anchorNonce,
  scrollRootRef,
  onBack,
  onConfigurePlugin,
  onOpenPanel,
  onReviewGrowth,
  busy,
  readOnly,
  onInstall,
  onUpdate,
  onToggle,
  onRollback,
  onUninstall,
}: DetailViewProps) {
  const t = useT();
  const [activeSection, setActiveSection] = useState<PluginDetailSection>(() =>
    initialAnchor ? detailSectionForAnchor(initialAnchor) : "overview",
  );
  const handlers: PluginActionHandlers = {
    busy,
    readOnly,
    onInstall,
    onUpdate,
    onToggle,
    onRollback,
    onUninstall,
  };

  useEffect(() => {
    const root = scrollRootRef.current;
    if (initialAnchor) {
      setActiveSection(detailSectionForAnchor(initialAnchor));
      const target = document.getElementById(detailAnchorId(initialAnchor));
      if (target) {
        if (typeof target.scrollIntoView === "function") {
          target.scrollIntoView({ behavior: "smooth", block: "start" });
        } else if (root) {
          root.scrollTop = target.offsetTop;
        }
      }
      return;
    }
    setActiveSection("overview");
    if (root) {
      if (typeof root.scrollTo === "function") {
        root.scrollTo({ top: 0 });
      } else {
        root.scrollTop = 0;
      }
    }
  }, [plugin.qualified_key, initialAnchor, anchorNonce, scrollRootRef]);

  useEffect(() => {
    const root = scrollRootRef.current;
    if (!root) {
      return;
    }
    const handleScroll = () => {
      const rootTop = root.getBoundingClientRect().top;
      let current: PluginDetailSection = "overview";
      for (const section of DETAIL_SECTION_ORDER) {
        const element = document.getElementById(detailAnchorId(section));
        if (!element) {
          continue;
        }
        if (element.getBoundingClientRect().top - rootTop <= 120) {
          current = section;
        }
      }
      setActiveSection(current);
    };
    root.addEventListener("scroll", handleScroll, { passive: true });
    return () => root.removeEventListener("scroll", handleScroll);
  }, [scrollRootRef]);

  const scrollToAnchor = (anchor: PluginDetailAnchor) => {
    setActiveSection(detailSectionForAnchor(anchor));
    const target = document.getElementById(detailAnchorId(anchor));
    if (!target) {
      return;
    }
    if (typeof target.scrollIntoView === "function") {
      target.scrollIntoView({ behavior: "smooth", block: "start" });
    } else {
      const root = scrollRootRef.current;
      if (root) {
        root.scrollTop = target.offsetTop;
      }
    }
  };

  return (
    <div className="min-h-full">
      <div className="sticky top-0 z-20 border-b border-border bg-background/95 backdrop-blur">
        <div className="flex min-w-0 items-center gap-1.5 px-4 pt-2 pb-1 text-xs">
          <button
            type="button"
            aria-label={t("Back to Plugins")}
            onClick={onBack}
            className="inline-flex cursor-pointer items-center gap-1 rounded-md px-1.5 py-1 text-xs font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <ChevronLeft aria-hidden="true" className="size-3.5" />
            {t("Plugins")}
          </button>
          <span aria-hidden="true" className="text-muted-foreground/60">
            /
          </span>
          <span className="truncate font-medium text-foreground">
            {plugin.name}
          </span>
        </div>
        <nav
          aria-label={t("Plugin detail sections")}
          className="flex items-center gap-1 overflow-x-auto px-4 pb-2"
        >
          {DETAIL_SECTION_ORDER.map((section) => {
            const active = activeSection === section;
            return (
              <button
                key={section}
                type="button"
                aria-current={active ? "location" : undefined}
                onClick={() => scrollToAnchor(section)}
                className={cn(
                  "shrink-0 cursor-pointer rounded-md px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  active
                    ? "bg-accent/15 text-accent"
                    : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                )}
              >
                {t(DETAIL_SECTION_LABEL_KEYS[section])}
              </button>
            );
          })}
        </nav>
      </div>

      <div className="mx-auto grid w-full max-w-[1240px] gap-5 p-4 pb-10 min-[1040px]:grid-cols-[minmax(0,1fr)_252px] min-[1040px]:p-5">
        <main className="order-last flex min-w-0 flex-col gap-4 min-[1040px]:order-first">
          <DetailOverviewSection plugin={plugin} />
          <DetailContentsSection
            plugin={plugin}
            onConfigurePlugin={onConfigurePlugin}
            onOpenPanel={onOpenPanel}
          />
          <DetailPermissionsSection
            plugin={plugin}
            onReviewGrowth={onReviewGrowth}
          />
          <DetailChangelogSection plugin={plugin} />
        </main>
        <aside className="order-first flex min-w-0 flex-col gap-3 min-[1040px]:sticky min-[1040px]:top-24 min-[1040px]:order-none min-[1040px]:self-start">
          <DetailActionCard
            plugin={plugin}
            handlers={handlers}
            onConfigurePlugin={onConfigurePlugin}
            onReviewGrowth={onReviewGrowth}
          />
          <DetailContentsCard plugin={plugin} onJump={scrollToAnchor} />
          <DetailTrustCard
            plugin={plugin}
            onJump={scrollToAnchor}
            onReviewGrowth={onReviewGrowth}
          />
        </aside>
      </div>
    </div>
  );
}
