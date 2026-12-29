import type {
  PluginPanelContribution,
  PluginSummary,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  Check,
  ChevronLeft,
  Download,
  Ellipsis,
  LayoutGrid,
  Play,
  Power,
  RefreshCw,
  RotateCcw,
  Server,
  Settings2,
  Sparkles,
  Terminal,
  Trash2,
} from "lucide-react";
import {
  type ReactNode,
  type RefObject,
  useEffect,
  useMemo,
  useState,
} from "react";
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
  type PluginDetailAnchor,
  type PluginDetailSection,
  type PluginGrowthMode,
  pluginContentsCounts,
  pluginExamples,
  pluginExecutionMetadata,
  pluginOrigin,
  pluginSourceText,
} from "./plugin-marketplace-model";
import {
  copyTextToClipboard,
  DetailStatusBadges,
  OriginBadge,
  PLUGIN_PRIMARY_BUTTON_CLASS,
  PluginTileArt,
  ToggleSwitch,
} from "./plugin-marketplace-shared";
import { isPluginUpdateAvailable } from "./plugin-registry";

const TINY_BADGE_CLASS =
  "inline-flex items-center gap-1 rounded-full border px-1.5 py-[3px] text-3xs leading-none font-medium whitespace-nowrap";

const ASIDE_CARD_CLASS =
  "flex flex-col gap-2.5 rounded-xl border border-border bg-surface p-3";
const ASIDE_LABEL_CLASS =
  "mb-0.5 text-3xs font-semibold tracking-[0.05em] text-muted-foreground/75 uppercase";

function DetailExampleRow({
  plugin,
  label,
  value,
}: {
  plugin: PluginSummary;
  label: string;
  value: string;
}) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      onClick={() => {
        void copyTextToClipboard(value).then((ok) => {
          if (ok) {
            setCopied(true);
          }
        });
      }}
      className="flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-[7px] text-left text-xs text-foreground transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
    >
      <PluginTileArt plugin={plugin} size="xs" />
      <span className="min-w-0 flex-1 truncate">{label}</span>
      <span className="flex shrink-0 items-center gap-1 text-[10.5px] text-muted-foreground/75">
        {copied ? (
          <Check aria-hidden="true" className="size-3 text-success" />
        ) : null}
        {copied ? t("Copied") : t("Click to copy")}
      </span>
    </button>
  );
}

function DetailActionCard({
  plugin,
  handlers,
  onConfigurePlugin,
}: {
  plugin: PluginSummary;
  handlers: PluginActionHandlers;
  onConfigurePlugin?: (plugin: PluginSummary) => void;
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

  const statusBadge = !plugin.installed ? (
    <span
      className={cn(
        TINY_BADGE_CLASS,
        "border-border bg-surface-muted text-muted-foreground",
      )}
    >
      {t("Not installed")}
    </span>
  ) : plugin.enabled ? (
    <span
      className={cn(
        TINY_BADGE_CLASS,
        "border-success/30 bg-success-surface text-success",
      )}
    >
      <span aria-hidden="true" className="size-1.5 rounded-full bg-success" />
      {t("Enabled")}
    </span>
  ) : (
    <span
      className={cn(
        TINY_BADGE_CLASS,
        "border-border bg-surface-muted text-muted-foreground",
      )}
    >
      <span
        aria-hidden="true"
        className="size-1.5 rounded-full bg-muted-foreground/60"
      />
      {t("Disabled")}
    </span>
  );

  let primary: ReactNode = null;
  if (!plugin.installed) {
    primary = (
      <Button
        className={cn(
          "h-8 w-full rounded-[9px] text-xs font-medium",
          PLUGIN_PRIMARY_BUTTON_CLASS,
        )}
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
    );
  } else if (updateAvailable) {
    primary = (
      <Button
        className={cn(
          "h-8 w-full rounded-[9px] text-xs font-medium",
          PLUGIN_PRIMARY_BUTTON_CLASS,
        )}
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
    );
  } else if (configurable) {
    primary = (
      <Button
        className={cn(
          "h-8 w-full rounded-[9px] text-xs font-medium",
          PLUGIN_PRIMARY_BUTTON_CLASS,
        )}
        disabled={!onConfigurePlugin || actionsDisabled}
        onClick={() => onConfigurePlugin?.(plugin)}
      >
        <Settings2 aria-hidden="true" className="size-3.5" />
        {t("Configure")}
      </Button>
    );
  } else if (!plugin.enabled) {
    primary = (
      <Button
        className={cn(
          "h-8 w-full rounded-[9px] text-xs font-medium",
          PLUGIN_PRIMARY_BUTTON_CLASS,
        )}
        disabled={actionsDisabled}
        onClick={() => handlers.onToggle(plugin)}
      >
        {busyToggle ? (
          <Spinner className="size-3.5" />
        ) : (
          <Play aria-hidden="true" className="size-3.5" />
        )}
        {t("Enable")}
      </Button>
    );
  }

  const secondaryButtons: ReactNode[] = [];
  if (plugin.installed) {
    if (updateAvailable && configurable && plugin.enabled) {
      secondaryButtons.push(
        <Button
          key="configure"
          size="sm"
          variant="secondary"
          className="h-7 flex-1 rounded-lg px-2.5 text-[11.5px]"
          disabled={!onConfigurePlugin || actionsDisabled}
          onClick={() => onConfigurePlugin?.(plugin)}
        >
          <Settings2 aria-hidden="true" className="size-3.5" />
          {t("Configure")}
        </Button>,
      );
    }
    if (updateAvailable || configurable || plugin.enabled) {
      secondaryButtons.push(
        <Button
          key="toggle"
          size="sm"
          variant="secondary"
          className="h-7 flex-1 rounded-lg px-2.5 text-[11.5px]"
          disabled={actionsDisabled}
          onClick={() => handlers.onToggle(plugin)}
        >
          {busyToggle ? (
            <Spinner className="size-3.5" />
          ) : plugin.enabled ? (
            <Power aria-hidden="true" className="size-3.5" />
          ) : (
            <Play aria-hidden="true" className="size-3.5" />
          )}
          {plugin.enabled ? t("Disable") : t("Enable")}
        </Button>,
      );
    }
  }

  return (
    <div className={ASIDE_CARD_CLASS}>
      <div className="mb-1 flex flex-wrap items-center gap-1.5">
        {statusBadge}
        {updateAvailable && plugin.latest_version ? (
          <span
            className={cn(
              TINY_BADGE_CLASS,
              "border-warning/30 bg-warning-surface text-warning",
            )}
          >
            {t("Update available v{version}", {
              version: plugin.latest_version,
            })}
          </span>
        ) : null}
        {plugin.installed ? (
          <ToggleSwitch
            plugin={plugin}
            disabled={actionsDisabled}
            onToggle={() => handlers.onToggle(plugin)}
            className="ml-auto"
          />
        ) : null}
        <span
          className={cn(
            "font-mono text-[10.5px] font-medium text-muted-foreground/75",
            !plugin.installed && "ml-auto",
          )}
        >
          v{plugin.version}
        </span>
      </div>

      <div className="relative flex flex-col gap-1.5">
        {primary}
        {plugin.installed || secondaryButtons.length > 0 || showMenu ? (
          <div className="flex items-center gap-1.5">
            {secondaryButtons}
            {showMenu ? (
              <Menu
                trigger={<Ellipsis aria-hidden="true" className="size-4" />}
                triggerLabel={t("More actions for {name}", {
                  name: plugin.name,
                })}
                align="end"
                className={cn(
                  "size-7 shrink-0 rounded-lg border border-border bg-surface-muted text-muted-foreground hover:border-border-strong hover:bg-surface-raised hover:text-foreground",
                  secondaryButtons.length === 0 && "ml-auto",
                )}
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
                      icon={
                        plugin.enabled ? (
                          <Power aria-hidden="true" className="size-3.5" />
                        ) : (
                          <Play aria-hidden="true" className="size-3.5" />
                        )
                      }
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
        ) : null}
        {!plugin.installed ? (
          <p className="text-[10.5px] leading-relaxed text-muted-foreground/75">
            {t("Adds the plugin and enables it on this host immediately.")}
          </p>
        ) : null}
      </div>
    </div>
  );
}

function QuickFact({ label, value }: { label: string; value: ReactNode }) {
  return (
    <>
      <dt className="whitespace-nowrap text-muted-foreground/75">{label}</dt>
      <dd className="m-0 min-w-0 text-foreground [overflow-wrap:anywhere]">
        {value}
      </dd>
    </>
  );
}

function safeExternalUrl(value: string): string | null {
  const trimmed = value.trim();
  if (!trimmed) {
    return null;
  }
  try {
    const url = new URL(trimmed);
    return url.protocol === "http:" || url.protocol === "https:"
      ? url.href
      : null;
  } catch {
    return null;
  }
}

function MetadataLink({ value }: { value: string }) {
  const href = safeExternalUrl(value);
  const text = value.trim();
  if (!href) {
    return <>{text}</>;
  }
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className="cursor-pointer text-accent underline-offset-2 hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
    >
      {text}
    </a>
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
    anchor: PluginDetailAnchor;
    label: string;
    count: number;
    Icon: typeof Terminal;
  }[] = [
    {
      key: "commands",
      anchor: "commands",
      label: t("Commands & mentions"),
      count: counts.commands,
      Icon: Terminal,
    },
    {
      key: "skills",
      anchor: "skills",
      label: t("Skills"),
      count: counts.skills,
      Icon: Sparkles,
    },
    {
      key: "mcp",
      anchor: "mcp",
      label: t("MCP"),
      count: counts.mcp,
      Icon: Server,
    },
    {
      key: "extensions",
      anchor: "extensions",
      label: t("Extensions"),
      count: counts.extensions,
      Icon: LayoutGrid,
    },
  ];
  const execution = pluginExecutionMetadata(plugin.execution);
  return (
    <div className={ASIDE_CARD_CLASS}>
      <div>
        <div className={ASIDE_LABEL_CLASS}>{t("Contents")}</div>
        <div className="grid grid-cols-2 gap-1.5">
          {rows.map(({ key, anchor, label, count, Icon }) => (
            <button
              key={key}
              type="button"
              onClick={() => onJump(anchor)}
              className="flex min-w-0 cursor-pointer items-center justify-between gap-1.5 rounded-lg border border-border bg-surface-muted px-1.5 py-1.5 text-left text-[10.5px] text-foreground transition-colors hover:border-border-strong hover:bg-surface-raised focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <span className="inline-flex min-w-0 items-center gap-1 text-muted-foreground">
                <Icon aria-hidden="true" className="size-3 shrink-0" />
                <span className="truncate">{label}</span>
              </span>
              <b className="text-[11.5px] font-semibold tabular-nums">
                {count}
              </b>
            </button>
          ))}
        </div>
      </div>
      <div className="my-0.5 h-px bg-border" />
      <div>
        <div className={ASIDE_LABEL_CLASS}>{t("Quick facts")}</div>
        <dl className="m-0 grid grid-cols-[auto_minmax(0,1fr)] gap-x-2.5 gap-y-1 text-[10.5px] leading-snug">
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
          {plugin.license?.trim() ? (
            <QuickFact label={t("License")} value={plugin.license.trim()} />
          ) : null}
          {plugin.repository?.trim() ? (
            <QuickFact
              label={t("Repository")}
              value={<MetadataLink value={plugin.repository} />}
            />
          ) : null}
          {plugin.homepage?.trim() ? (
            <QuickFact
              label={t("Homepage")}
              value={<MetadataLink value={plugin.homepage} />}
            />
          ) : null}
        </dl>
      </div>
    </div>
  );
}

const RISK_TONE_CLASSES = {
  neutral: "border-border bg-surface-muted text-muted-foreground",
  info: "border-accent/30 bg-accent/15 text-accent",
  warning: "border-warning/32 bg-warning-surface text-warning",
} as const;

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
    <div className={ASIDE_CARD_CLASS}>
      <div className={ASIDE_LABEL_CLASS}>{t("Permissions & trust")}</div>
      <div className="flex items-start gap-2">
        <span className="flex size-7 shrink-0 items-center justify-center rounded-lg border border-border bg-surface-muted text-accent">
          <span
            aria-hidden="true"
            className="inline-flex size-3.5 items-center justify-center"
          >
            <ShieldCheckIcon />
          </span>
        </span>
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-1.5 text-[11.5px] font-semibold text-foreground">
            <span>{t(execution.label)}</span>
            <span
              className={cn(
                "rounded-full border px-1.5 py-[3px] text-3xs leading-none font-semibold whitespace-nowrap",
                RISK_TONE_CLASSES[execution.tone],
              )}
            >
              {t(execution.risk)}
            </span>
          </div>
          <p className="mt-0.5 text-[10.5px] leading-snug text-muted-foreground">
            {t(execution.description)}
          </p>
        </div>
      </div>
      {showGrowth ? (
        <div
          role="alert"
          className="mt-2 flex items-start gap-1.5 rounded-lg border border-warning/30 bg-warning-surface px-2 py-1.5 text-[10.5px] leading-snug text-warning"
        >
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3 shrink-0"
          />
          <div className="min-w-0">
            <b className="font-semibold">
              {plugin.installed
                ? t("Permission review required before updating.")
                : t("Permission review required before installing.")}
            </b>{" "}
            <button
              type="button"
              onClick={() =>
                onReviewGrowth(plugin, plugin.installed ? "update" : "install")
              }
              className="cursor-pointer underline underline-offset-2 hover:opacity-80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              {t("Review changes")}
            </button>
          </div>
        </div>
      ) : null}
      {capabilities.length === 0 ? (
        <p className="text-[10.5px] text-muted-foreground">
          {t("No host capabilities requested.")}
        </p>
      ) : (
        <>
          <div className="flex flex-wrap gap-1">
            {capabilities.slice(0, 3).map((capability) => (
              <code
                key={capability}
                className="rounded-[5px] border border-border bg-surface-muted px-1.5 py-0.5 font-mono text-[9.5px] text-muted-foreground"
              >
                {capability}
              </code>
            ))}
            {capabilities.length > 3 ? (
              <span className="rounded-[5px] border border-border bg-surface-muted px-1.5 py-0.5 font-mono text-[9.5px] text-muted-foreground">
                +{capabilities.length - 3}
              </span>
            ) : null}
          </div>
          <button
            type="button"
            onClick={() => onJump("permissions")}
            className="cursor-pointer self-start text-left text-[11px] font-medium text-accent underline-offset-2 hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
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

function ShieldCheckIcon() {
  return (
    <svg
      viewBox="0 0 24 24"
      width="14"
      height="14"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M12 3 19 6v5.5c0 4.5-2.8 7.5-7 9.5-4.2-2-7-5-7-9.5V6l7-3Z" />
      <path d="m9 12 2 2 4-4" />
    </svg>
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
  const examples = useMemo(() => pluginExamples(plugin), [plugin]);
  const executionMeta = pluginExecutionMetadata(plugin.execution);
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
      <div className="mx-auto w-full max-w-[840px] px-6 pt-3 pb-16 min-[1040px]:px-8">
        <div className="flex min-h-11 items-center gap-1.5 py-2 text-xs text-muted-foreground">
          <button
            type="button"
            aria-label={t("Back to Plugins")}
            onClick={onBack}
            className="inline-flex cursor-pointer items-center gap-1 rounded-md px-1 py-0.5 transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <ChevronLeft aria-hidden="true" className="size-3.5" />
            <span>{t("Plugins")}</span>
          </button>
          <span aria-hidden="true" className="text-muted-foreground/60">
            /
          </span>
          <span className="truncate font-medium text-foreground">
            {plugin.name}
          </span>
        </div>

        <div className="mt-1 mb-2.5 flex items-start gap-3.5">
          <PluginTileArt plugin={plugin} size="lg" />
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-1.5">
              <h1 className="text-[20px] leading-tight font-semibold tracking-[-0.015em] text-foreground">
                {plugin.name}
              </h1>
              <OriginBadge origin={pluginOrigin(plugin)} />
              <DetailStatusBadges plugin={plugin} />
            </div>
            <p className="mt-1 font-mono text-[11px] text-muted-foreground/75 [overflow-wrap:anywhere]">
              {plugin.qualified_key} · {plugin.publisher} ·{" "}
              {t(executionMeta.label)} · v{plugin.version}
            </p>
          </div>
        </div>

        <p className="mt-2 max-w-[730px] text-[12.5px] leading-[1.7] text-muted-foreground">
          {plugin.description}
        </p>
        {plugin.error_message ? (
          <div
            role="alert"
            className="mt-2 rounded-[10px] border border-danger/35 bg-danger-surface px-3 py-2 text-xs text-danger"
          >
            {plugin.error_message}
          </div>
        ) : null}

        {examples.length > 0 ? (
          <div className="mt-3.5 mb-3.5 flex flex-col gap-0.5 rounded-xl border border-border bg-surface p-1.5">
            {examples.map((example) => (
              <DetailExampleRow
                key={example.id}
                plugin={plugin}
                label={example.label}
                value={example.copyValue}
              />
            ))}
          </div>
        ) : null}

        <nav
          aria-label={t("Plugin detail sections")}
          style={{
            background:
              "linear-gradient(var(--color-background) 82%, transparent)",
          }}
          className="sticky top-0 z-20 -mx-1 mt-2.5 flex items-center gap-0.5 overflow-x-auto px-1 pt-1.5 pb-2 [scrollbar-width:none]"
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
                  "h-7 shrink-0 cursor-pointer rounded-lg border px-2.5 text-xs font-medium whitespace-nowrap transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  active
                    ? "border-accent/30 bg-accent/15 text-accent"
                    : "border-transparent text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                )}
              >
                {t(DETAIL_SECTION_LABEL_KEYS[section])}
              </button>
            );
          })}
        </nav>

        <div className="mt-1 grid grid-cols-1 items-start gap-3.5 min-[1040px]:grid-cols-[minmax(0,1fr)_252px] min-[1040px]:gap-6">
          <main className="order-2 min-w-0 min-[1040px]:order-1">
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
          <aside className="order-1 flex min-w-0 flex-col gap-2.5 self-start min-[1040px]:sticky min-[1040px]:top-[46px] min-[1040px]:order-2">
            <DetailActionCard
              plugin={plugin}
              handlers={handlers}
              onConfigurePlugin={onConfigurePlugin}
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
    </div>
  );
}
