import type {
  PluginPanelContribution,
  PluginSummary,
} from "@braid/protocol-ts";
import { AlertTriangle, Check, Server, ShieldCheck } from "lucide-react";
import { type ReactNode, useMemo } from "react";
import { MarkdownText } from "@/components/agentic/markdown-text";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  detailAnchorId,
  formatPluginDate,
  type PluginGrowthMode,
  pluginCapabilityDescription,
  pluginExecutionMetadata,
  pluginReadme,
  pluginReleaseNotes,
  pluginSettingsPages,
  pluginSourceText,
} from "./plugin-marketplace-model";
import { CopyButton } from "./plugin-marketplace-shared";
import { isPluginUpdateAvailable } from "./plugin-registry";

function DocSectionHead({ title, sub }: { title: string; sub?: string }) {
  return (
    <div className="mb-2 flex items-baseline justify-between gap-2.5">
      <h2 className="text-[15px] leading-snug font-semibold tracking-[-0.01em] text-foreground">
        {title}
      </h2>
      {sub ? (
        <span className="text-[10.5px] whitespace-nowrap text-muted-foreground/75">
          {sub}
        </span>
      ) : null}
    </div>
  );
}

function DetailGroupHead({ title, count }: { title: string; count?: number }) {
  return (
    <div className="mb-1.5 flex items-center gap-1.5">
      <h3 className="text-[12.5px] leading-snug font-semibold text-foreground">
        {title}
      </h3>
      {count !== undefined ? (
        <span className="text-[11px] font-medium text-muted-foreground/75 tabular-nums">
          {count}
        </span>
      ) : null}
    </div>
  );
}

function GroupEmpty({ children }: { children: ReactNode }) {
  return (
    <p className="rounded-[9px] border border-dashed border-border px-2.5 py-2.5 text-[11.5px] text-muted-foreground/75">
      {children}
    </p>
  );
}

function SubgroupTitle({ title, count }: { title: string; count: number }) {
  return (
    <div className="mb-1.5 flex items-center gap-1.5 text-[10.5px] font-semibold tracking-[0.02em] text-muted-foreground/75">
      <span>{title}</span>
      <span className="font-medium tabular-nums">{count}</span>
    </div>
  );
}

const CARD_CLASS =
  "overflow-hidden rounded-[11px] border border-border bg-surface";
const CARD_ROW_CLASS =
  "flex min-w-0 items-center gap-2.5 border-t border-border px-2.5 py-2 first:border-t-0";
const CARD_META_CLASS =
  "mt-0.5 text-[11px] leading-normal text-muted-foreground [overflow-wrap:anywhere]";

function MetaSep() {
  return (
    <span aria-hidden="true" className="mx-1 text-muted-foreground/60">
      ·
    </span>
  );
}

export function DetailOverviewSection({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  const readme = pluginReadme(plugin);
  return (
    <section
      id={detailAnchorId("overview")}
      className="mb-6 scroll-mt-14 last:mb-1"
    >
      <DocSectionHead title={t("Overview")} sub="README.md" />
      {readme ? (
        <div className="px-0.5">
          <MarkdownText
            text={readme}
            summarizeChangedFiles={false}
            className="text-[12.5px] leading-[1.75]"
          />
        </div>
      ) : (
        <div className="flex flex-col gap-2">
          {plugin.description ? (
            <p className="text-[12.5px] leading-[1.75] text-foreground/90">
              {t(plugin.description)}
            </p>
          ) : null}
          <p className="text-[11.5px] text-muted-foreground/75">
            {t("No README provided.")}
          </p>
        </div>
      )}
    </section>
  );
}

export function DetailContentsSection({
  plugin,
  onConfigurePlugin,
  onOpenPanel,
}: {
  plugin: PluginSummary;
  onConfigurePlugin?: (plugin: PluginSummary) => void;
  onOpenPanel?: (plugin: PluginSummary, panel: PluginPanelContribution) => void;
}) {
  const t = useT();
  const contributions = plugin.contributes;
  const commands = contributions?.commands ?? [];
  const mentions = contributions?.composer_mentions ?? [];
  const skills = contributions?.skills ?? [];
  const mcpServers = contributions?.mcp_servers ?? [];
  const panels = contributions?.panels ?? [];
  const agents = contributions?.agents ?? [];
  const settingsPages = pluginSettingsPages(plugin);
  const active = plugin.installed && plugin.enabled;
  const inactiveLabel = !plugin.installed
    ? t("Active after install")
    : t("Enable plugin to use");
  return (
    <section id={detailAnchorId("contents")} className="mb-6 scroll-mt-14">
      <DocSectionHead title={t("Contents")} sub={t("Follows plugin state")} />
      <p className="mb-2.5 text-[11.5px] leading-relaxed text-muted-foreground/75">
        {t(
          "Declared by the plugin package; mounted immediately when enabled and removed together on disable or uninstall.",
        )}
      </p>

      <div
        id={detailAnchorId("commands")}
        className="mt-[17px] scroll-mt-14 first:mt-1"
      >
        <DetailGroupHead
          title={t("Commands & quick mentions")}
          count={commands.length + mentions.length}
        />
        {commands.length === 0 && mentions.length === 0 ? (
          <GroupEmpty>{t("No commands or mentions.")}</GroupEmpty>
        ) : (
          <>
            {commands.length > 0 ? (
              <div className={CARD_CLASS}>
                {commands.map((command) => (
                  <div key={command.id} className={CARD_ROW_CLASS}>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5 text-[12.5px] font-semibold text-foreground">
                        <span className="font-mono">
                          /<span>{t(command.title)}</span>
                        </span>
                      </div>
                      <div className={CARD_META_CLASS}>
                        {command.description ? (
                          <>
                            <span>{t(command.description)}</span>
                            <MetaSep />
                          </>
                        ) : null}
                        <span className="font-mono">{command.id}</span>
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <CopyButton
                        value={command.id}
                        ariaLabel={t("Copy {value}", { value: command.id })}
                      />
                    </div>
                  </div>
                ))}
              </div>
            ) : null}
            {mentions.length > 0 ? (
              <div className={cn(CARD_CLASS, commands.length > 0 && "mt-1.5")}>
                <div className={cn(CARD_ROW_CLASS, "items-start")}>
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap gap-1.5">
                      {mentions.map((mention) => (
                        <span
                          key={mention}
                          className="inline-flex h-[25px] items-center rounded-[7px] border border-border bg-surface px-2 font-mono text-[11.5px] text-foreground"
                        >
                          {mention}
                        </span>
                      ))}
                    </div>
                    <div className={CARD_META_CLASS}>
                      {t(
                        "Type @ or the full token in the composer; only visible while the plugin is enabled.",
                      )}
                    </div>
                  </div>
                </div>
              </div>
            ) : null}
          </>
        )}
      </div>

      <div id={detailAnchorId("skills")} className="mt-[17px] scroll-mt-14">
        <DetailGroupHead title={t("Skills")} count={skills.length} />
        {skills.length === 0 ? (
          <GroupEmpty>{t("No skills declared.")}</GroupEmpty>
        ) : (
          <>
            <div className={CARD_CLASS}>
              {skills.map((skill) => (
                <div key={skill.name} className={CARD_ROW_CLASS}>
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5 text-[12.5px] font-semibold text-foreground">
                      <span className="font-mono">{skill.name}</span>
                      <Badge
                        tone="info"
                        className="rounded-full px-1.5 py-[2px] text-3xs leading-none font-medium"
                      >
                        Skill
                      </Badge>
                      {active ? null : (
                        <span className="rounded-full border border-border bg-surface-muted px-1.5 py-[2px] text-3xs leading-none font-medium text-muted-foreground">
                          {inactiveLabel}
                        </span>
                      )}
                    </div>
                    <div className={CARD_META_CLASS}>
                      {skill.description ? (
                        <span>{skill.description}</span>
                      ) : null}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-1.5">
                    <CopyButton
                      value={skill.name}
                      ariaLabel={t("Copy {value}", { value: skill.name })}
                    />
                  </div>
                </div>
              ))}
            </div>
            <p className="mt-1.5 text-[10.5px] leading-relaxed text-muted-foreground/75">
              {t(
                "Skills come from contributes.skills, distributed and validated with the plugin package; once enabled, the agent can select them or you can invoke them by slash name.",
              )}
            </p>
          </>
        )}
      </div>

      <div id={detailAnchorId("mcp")} className="mt-[17px] scroll-mt-14">
        <DetailGroupHead title={t("MCP servers")} count={mcpServers.length} />
        {mcpServers.length === 0 ? (
          <GroupEmpty>{t("No MCP servers.")}</GroupEmpty>
        ) : (
          <>
            <div className={CARD_CLASS}>
              {mcpServers.map((server) => {
                const endpoint = [server.command ?? "", ...(server.args ?? [])]
                  .filter((part) => part.length > 0)
                  .join(" ");
                const copyValue = endpoint || server.name;
                return (
                  <div key={server.name} className={CARD_ROW_CLASS}>
                    <span
                      aria-hidden="true"
                      className="inline-flex size-[34px] shrink-0 items-center justify-center rounded-[9px] bg-gradient-to-br from-[#334155] to-[#0f172a] text-white shadow-[inset_0_0_0_1px_rgba(255,255,255,0.09)]"
                    >
                      <Server className="size-3.5" strokeWidth={1.8} />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5 text-[12.5px] font-semibold text-foreground">
                        <span className="font-mono">{server.name}</span>
                        <span className="rounded-full border border-border bg-surface-muted px-1.5 py-[2px] text-3xs leading-none font-medium text-muted-foreground">
                          {server.transport}
                        </span>
                      </div>
                      <div className={CARD_META_CLASS}>
                        {endpoint ? (
                          <span className="font-mono">{endpoint}</span>
                        ) : (
                          t(
                            "Provided by the Braid host bridge without starting an external MCP process.",
                          )
                        )}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <CopyButton
                        value={copyValue}
                        ariaLabel={t("Copy {value}", { value: copyValue })}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
            <p className="mt-1.5 text-[10.5px] leading-relaxed text-muted-foreground/75">
              {t(
                "MCP servers are registered with this host when the plugin is enabled and removed together on disable or uninstall; no MCP tools are exposed while disabled.",
              )}
            </p>
          </>
        )}
      </div>

      <div id={detailAnchorId("extensions")} className="mt-[17px] scroll-mt-14">
        <DetailGroupHead
          title={t("Agents & panels")}
          count={panels.length + settingsPages.length + agents.length}
        />
        {panels.length === 0 &&
        settingsPages.length === 0 &&
        agents.length === 0 ? (
          <GroupEmpty>{t("No panels, settings pages or agents.")}</GroupEmpty>
        ) : (
          <>
            {panels.length > 0 ? (
              <div className="mb-3">
                <SubgroupTitle title={t("Panels")} count={panels.length} />
                <div className={CARD_CLASS}>
                  {panels.map((panel) => (
                    <div key={panel.id} className={CARD_ROW_CLASS}>
                      <div className="min-w-0 flex-1">
                        <div className="text-[12.5px] font-semibold text-foreground">
                          {t(panel.title)}
                        </div>
                        <div className={CARD_META_CLASS}>
                          <span className="font-mono">{panel.id}</span>
                          <MetaSep />
                          <span>ui={panel.ui}</span>
                          <MetaSep />
                          <span className="font-mono">{panel.entry}</span>
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-1.5">
                        {active ? (
                          <Button
                            size="sm"
                            variant="secondary"
                            disabled={!onOpenPanel}
                            className="h-7 rounded-lg px-2.5 text-[11.5px]"
                            onClick={() => onOpenPanel?.(plugin, panel)}
                          >
                            {t("Open panel")}
                          </Button>
                        ) : (
                          <span className="text-2xs whitespace-nowrap text-muted-foreground/75">
                            {t("Enable plugin to open")}
                          </span>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            ) : null}
            {settingsPages.length > 0 ? (
              <div className="mb-3">
                <SubgroupTitle
                  title={t("Settings pages")}
                  count={settingsPages.length}
                />
                <div className={CARD_CLASS}>
                  {settingsPages.map((page) => (
                    <div key={page.category} className={CARD_ROW_CLASS}>
                      <div className="min-w-0 flex-1">
                        <div className="text-[12.5px] font-semibold text-foreground">
                          {t(page.title)}
                        </div>
                        <div className={CARD_META_CLASS}>
                          {t(page.description)}
                          <MetaSep />
                          <span>{page.mode}</span>
                          <MetaSep />
                          <span>{(page.scopes ?? ["global"]).join(" / ")}</span>
                          <MetaSep />
                          <span>
                            {t("{count} settings", {
                              count: page.settingKeys.length,
                            })}
                          </span>
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-1.5">
                        {active ? (
                          <Button
                            size="sm"
                            variant="secondary"
                            className="h-7 rounded-lg px-2.5 text-[11.5px]"
                            aria-label={t("Configure {name}", {
                              name: t(page.title),
                            })}
                            disabled={!onConfigurePlugin}
                            onClick={() => onConfigurePlugin?.(plugin)}
                          >
                            {t("Configure")}
                          </Button>
                        ) : (
                          <span className="text-2xs whitespace-nowrap text-muted-foreground/75">
                            {t("Enable plugin to configure")}
                          </span>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            ) : null}
            {agents.length > 0 ? (
              <div className="mb-1">
                <SubgroupTitle title={t("Team Agents")} count={agents.length} />
                <div className={CARD_CLASS}>
                  {agents.map((agent) => (
                    <div
                      key={agent.agent_id}
                      className={cn(CARD_ROW_CLASS, "items-start")}
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5 text-[12.5px] font-semibold text-foreground">
                          <span>{agent.display_name}</span>
                          <code className="font-mono text-[10.5px] font-normal text-muted-foreground/75">
                            {agent.agent_id}
                          </code>
                          {agent.can_delegate ? (
                            <Badge
                              tone="info"
                              className="rounded-full px-1.5 py-[2px] text-3xs leading-none font-medium"
                            >
                              {t("Can delegate · depth {depth}", {
                                depth: agent.max_child_depth,
                              })}
                            </Badge>
                          ) : null}
                        </div>
                        {agent.system_prompt ? (
                          <div className={cn(CARD_META_CLASS, "line-clamp-2")}>
                            {agent.system_prompt}
                          </div>
                        ) : null}
                      </div>
                      {agent.can_delegate ? null : (
                        <span className="shrink-0 text-2xs whitespace-nowrap text-muted-foreground/75">
                          {t("No delegation")}
                        </span>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            ) : null}
          </>
        )}
      </div>
    </section>
  );
}

const RISK_TONE_CLASSES = {
  neutral: "border-border bg-surface-muted text-muted-foreground",
  info: "border-accent/30 bg-accent/15 text-accent",
  warning: "border-warning/32 bg-warning-surface text-warning",
} as const;

export function DetailPermissionsSection({
  plugin,
  onReviewGrowth,
}: {
  plugin: PluginSummary;
  onReviewGrowth?: (plugin: PluginSummary, mode: PluginGrowthMode) => void;
}) {
  const t = useT();
  const executionMeta = pluginExecutionMetadata(plugin.execution);
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const capabilities = plugin.capabilities ?? [];
  const showGrowth =
    plugin.access_growth && (!plugin.installed || updateAvailable);
  const growthMode: PluginGrowthMode = plugin.installed ? "update" : "install";
  const nextExecution =
    updateAvailable && plugin.latest_execution
      ? pluginExecutionMetadata(plugin.latest_execution)
      : null;
  return (
    <section id={detailAnchorId("permissions")} className="mb-6 scroll-mt-14">
      <DocSectionHead
        title={t("Permissions & execution")}
        sub={t("{count} host capabilities", { count: capabilities.length })}
      />
      <div className="mb-3.5 flex items-start gap-2.5 rounded-xl border border-border bg-surface px-3.5 py-3">
        <span className="flex size-[34px] shrink-0 items-center justify-center rounded-[9px] border border-border bg-surface-muted text-accent">
          <ShieldCheck
            aria-hidden="true"
            className="size-4"
            strokeWidth={1.8}
          />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5 text-[12.5px] font-semibold text-foreground">
            <span>{t(executionMeta.label)}</span>
            <span
              className={cn(
                "rounded-full border px-1.5 py-[3px] text-3xs leading-none font-semibold whitespace-nowrap",
                RISK_TONE_CLASSES[executionMeta.tone],
              )}
            >
              {t(executionMeta.risk)}
            </span>
            {nextExecution && nextExecution.label !== executionMeta.label ? (
              <span className="text-[11px] font-semibold text-warning">
                → {t(nextExecution.label)}
              </span>
            ) : null}
          </div>
          <p className="mt-0.5 text-xs leading-relaxed text-muted-foreground">
            {t(executionMeta.description)}
          </p>
        </div>
      </div>

      {showGrowth ? (
        <div
          role="alert"
          className="mb-3.5 flex flex-col gap-2 rounded-[10px] border border-warning/30 bg-warning-surface px-3 py-2.5 text-xs leading-relaxed text-warning"
        >
          <div className="flex items-start gap-1.5">
            <AlertTriangle
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0"
            />
            <span>
              {plugin.installed
                ? t(
                    "Access growth: this update expands access to host data or capabilities and needs explicit confirmation.",
                  )
                : t(
                    "Access growth: this plugin requests host capabilities that need explicit confirmation.",
                  )}
            </span>
          </div>
          {onReviewGrowth ? (
            <Button
              size="sm"
              variant="secondary"
              className="h-7 self-start rounded-lg px-2.5 text-[11.5px]"
              onClick={() => onReviewGrowth(plugin, growthMode)}
            >
              {t("Review changes")}
            </Button>
          ) : null}
        </div>
      ) : null}

      <div className="mb-5">
        <h3 className="mb-1.5 text-[12.5px] font-semibold text-foreground">
          {t("Host capabilities")}{" "}
          <span className="font-medium text-muted-foreground/75 tabular-nums">
            {capabilities.length}
          </span>
        </h3>
        {capabilities.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("No host capabilities requested.")}
          </p>
        ) : (
          <div className="flex flex-col">
            {capabilities.map((capability, index) => (
              <div
                key={capability}
                className={cn(
                  "flex items-start gap-2.5 py-1.5",
                  index > 0 && "border-t border-border",
                )}
              >
                <span className="mt-0.5 inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-success-surface text-success">
                  <Check aria-hidden="true" className="size-2.5" />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5 text-xs font-semibold text-foreground">
                    <span>{t(pluginCapabilityDescription(capability))}</span>
                    <code className="rounded-[5px] border border-border px-1 py-px font-mono text-[10.5px] font-normal text-muted-foreground/75">
                      {capability}
                    </code>
                  </div>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      <p className="mt-4 border-t border-border pt-3 text-[11px] leading-[1.7] text-muted-foreground/75">
        {t(
          "The plugin catalog only validates manifests and package integrity; it does not audit third-party plugin behavior. Confirm the source is trusted before installing; sidecar host.* calls are still checked per capability above, and calls beyond granted capabilities are rejected. Updates that add capabilities or raise the execution tier require fresh confirmation.",
        )}
      </p>
    </section>
  );
}

function changelogLines(changelog: string): string[] {
  return changelog
    .split(/\r?\n/)
    .map((line) => line.replace(/^\s*[-*•]\s*/, "").trim())
    .filter((line) => line.length > 0);
}

export function DetailChangelogSection({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const notes = useMemo(() => pluginReleaseNotes(plugin), [plugin]);
  const executionMeta = pluginExecutionMetadata(plugin.execution);
  const source = pluginSourceText(plugin) ?? t("Catalog");
  const installedAt = formatPluginDate(plugin.installed_at);
  const updated = formatPluginDate(plugin.updated_at ?? plugin.installed_at);
  const kv: { label: string; value: ReactNode }[] = [
    {
      label: t("Publisher"),
      value: plugin.publisher,
    },
    {
      label: t("Version"),
      value: (
        <span>
          v{plugin.version}
          {updateAvailable && plugin.latest_version ? (
            <span className="ml-1 font-semibold text-warning">
              → v{plugin.latest_version}
            </span>
          ) : null}
        </span>
      ),
    },
    {
      label: t("Qualified key"),
      value: <code className="font-mono text-2xs">{plugin.qualified_key}</code>,
    },
    { label: t("Source"), value: source },
    { label: t("Execution"), value: t(executionMeta.label) },
    {
      label: t("Content hash"),
      value: plugin.content_hash ? (
        <span className="inline-flex items-center gap-1">
          <code className="font-mono text-2xs">
            {plugin.content_hash.slice(0, 20)}
            {plugin.content_hash.length > 20 ? "…" : ""}
          </code>
          <CopyButton
            value={plugin.content_hash}
            ariaLabel={t("Copy {value}", { value: t("Content hash") })}
          />
        </span>
      ) : (
        <span className="text-muted-foreground/75">—</span>
      ),
    },
    {
      label: t("Engine"),
      value: (
        <span className="font-mono text-2xs">
          engines.braid {plugin.manifest?.engines.braid ?? t("Not declared")}
        </span>
      ),
    },
    {
      label: t("Installed at"),
      value:
        installedAt ?? (plugin.installed ? t("Unknown") : t("Not installed")),
    },
    { label: t("Updated"), value: updated ?? t("Unknown") },
  ];
  return (
    <section id={detailAnchorId("changelog")} className="scroll-mt-14">
      <DocSectionHead
        title={t("Version & changelog")}
        sub={t("Current v{version}", { version: plugin.version })}
      />
      <dl className="mb-4 grid grid-cols-1 items-baseline gap-x-[18px] gap-y-[9px] rounded-xl border border-border bg-surface px-3.5 py-3 text-[11.5px] min-[560px]:grid-cols-[auto_minmax(0,1fr)_auto_minmax(0,1fr)]">
        {kv.map((entry) => (
          <div key={entry.label} className="contents">
            <dt className="whitespace-nowrap text-muted-foreground/75">
              {entry.label}
            </dt>
            <dd className="m-0 min-w-0 text-foreground [overflow-wrap:anywhere]">
              {entry.value}
            </dd>
          </div>
        ))}
      </dl>
      <div className="mt-4 mb-0">
        <h3 className="mb-1.5 text-[12.5px] font-semibold text-foreground">
          {t("Changelog")}
        </h3>
        {notes.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("No changelog available.")}
          </p>
        ) : (
          <ol className="flex flex-col gap-3">
            {notes.map((note, index) => {
              const isCurrent = note.version === plugin.version;
              const isUpdate =
                updateAvailable &&
                note.version === plugin.latest_version &&
                note.version !== plugin.version;
              const lines = changelogLines(note.changelog);
              return (
                <li
                  key={`${note.version}:${index}`}
                  className="flex flex-col gap-1 border-t border-dashed border-border pt-2.5 first:border-t-0 first:pt-0"
                >
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-[12.5px] font-semibold text-foreground">
                      v{note.version}
                    </span>
                    {isCurrent ? (
                      <span className="rounded-full border border-success/30 bg-success-surface px-1.5 py-[3px] text-3xs leading-none font-medium text-success">
                        {t("Current")}
                      </span>
                    ) : null}
                    {isUpdate ? (
                      <span className="rounded-full border border-warning/30 bg-warning-surface px-1.5 py-[3px] text-3xs leading-none font-medium text-warning">
                        {t("Update available")}
                      </span>
                    ) : null}
                  </div>
                  {lines.length > 0 ? (
                    <ul className="flex list-disc flex-col gap-1 pl-4 text-[12.5px] leading-relaxed text-muted-foreground marker:text-muted-foreground/60">
                      {lines.map((line, lineIndex) => (
                        <li key={`${index}:${lineIndex}`}>{line}</li>
                      ))}
                    </ul>
                  ) : null}
                </li>
              );
            })}
          </ol>
        )}
      </div>
    </section>
  );
}
