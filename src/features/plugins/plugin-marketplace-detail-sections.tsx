import type {
  PluginPanelContribution,
  PluginSummary,
} from "@braid/protocol-ts";
import { AlertTriangle, Check, Copy, Shield } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import { MarkdownText } from "@/components/agentic/markdown-text";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import {
  detailAnchorId,
  formatPluginDate,
  type PluginGrowthMode,
  pluginCapabilityDescription,
  pluginExamples,
  pluginExecutionMetadata,
  pluginOrigin,
  pluginReadme,
  pluginReleaseNotes,
  pluginSettingsPages,
  pluginSourceText,
} from "./plugin-marketplace-model";
import {
  CopyButton,
  copyTextToClipboard,
  DetailStatusBadges,
  OriginBadge,
  PluginTileArt,
} from "./plugin-marketplace-shared";
import { isPluginUpdateAvailable } from "./plugin-registry";

function CopyableChip({ value, label }: { value: string; label: string }) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  const ariaLabel = t("Copy {value}", { value: label });
  return (
    <button
      type="button"
      aria-label={ariaLabel}
      title={ariaLabel}
      onClick={() => {
        void copyTextToClipboard(value).then((ok) => {
          if (ok) {
            setCopied(true);
          }
        });
      }}
      className="inline-flex cursor-pointer items-center gap-1.5 rounded-md border border-border bg-surface-raised px-2 py-1 font-mono text-2xs text-foreground transition-colors hover:border-border-strong hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
    >
      {copied ? (
        <Check aria-hidden="true" className="size-3 text-success" />
      ) : (
        <Copy aria-hidden="true" className="size-3 text-muted-foreground" />
      )}
      <span className="truncate">{label}</span>
    </button>
  );
}

export function DetailOverviewSection({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  const executionMeta = pluginExecutionMetadata(plugin.execution);
  const examples = useMemo(() => pluginExamples(plugin), [plugin]);
  const readme = pluginReadme(plugin);
  return (
    <section
      id={detailAnchorId("overview")}
      className="flex scroll-mt-28 flex-col gap-4"
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start">
        <PluginTileArt plugin={plugin} size="lg" />
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h1 className="text-lg font-semibold text-foreground">
              {plugin.name}
            </h1>
            <OriginBadge origin={pluginOrigin(plugin)} />
            <DetailStatusBadges plugin={plugin} />
          </div>
          <p className="mt-1 font-mono text-2xs text-muted-foreground [overflow-wrap:anywhere]">
            {plugin.qualified_key} · {plugin.publisher} ·{" "}
            {t(executionMeta.label)} · v{plugin.version}
          </p>
          {plugin.description ? (
            <p className="mt-2 text-sm leading-relaxed text-muted-foreground">
              {plugin.description}
            </p>
          ) : null}
          {plugin.error_message ? (
            <div
              role="alert"
              className="mt-2 rounded-lg border border-danger/35 bg-danger-surface px-3 py-2 text-xs text-danger"
            >
              {plugin.error_message}
            </div>
          ) : null}
        </div>
      </div>

      {examples.length > 0 ? (
        <div className="rounded-card border border-border bg-surface p-3">
          <h2 className="text-2xs font-semibold tracking-[0.08em] text-muted-foreground uppercase">
            {t("Examples")}
          </h2>
          <p className="mt-1 text-2xs text-muted-foreground">
            {t("Click an example to copy it.")}
          </p>
          <div className="mt-2 flex flex-wrap gap-1.5">
            {examples.map((example) => (
              <CopyableChip
                key={example.id}
                value={example.copyValue}
                label={example.label}
              />
            ))}
          </div>
        </div>
      ) : null}

      <div className="rounded-card border border-border bg-surface p-4">
        <h2 className="text-xs font-semibold tracking-[0.06em] text-muted-foreground uppercase">
          {t("README")}
        </h2>
        <div className="mt-2">
          {readme ? (
            <MarkdownText
              text={readme}
              summarizeChangedFiles={false}
              className="text-sm"
            />
          ) : (
            <>
              {plugin.description ? (
                <p className="text-sm leading-relaxed text-foreground/90">
                  {plugin.description}
                </p>
              ) : null}
              <p className="mt-1 text-xs text-muted-foreground">
                {t("No README provided.")}
              </p>
            </>
          )}
        </div>
      </div>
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
  const roles = contributions?.roles ?? [];
  const settingsPages = pluginSettingsPages(plugin);
  const active = plugin.installed && plugin.enabled;
  return (
    <section
      id={detailAnchorId("contents")}
      className="scroll-mt-28 rounded-card border border-border bg-surface p-4"
    >
      <h2 className="text-sm font-semibold text-foreground">{t("Contents")}</h2>
      <div className="mt-3 flex flex-col gap-5">
        <div
          id={detailAnchorId("commands")}
          className="flex scroll-mt-28 flex-col gap-2"
        >
          <h3 className="text-xs font-semibold text-foreground">
            {t("Commands & quick mentions")}
          </h3>
          {commands.length === 0 && mentions.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No commands or mentions.")}
            </p>
          ) : (
            <>
              {commands.length > 0 ? (
                <ul className="flex flex-col gap-2">
                  {commands.map((command) => (
                    <li
                      key={command.id}
                      className="flex items-start justify-between gap-2 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                    >
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-xs font-medium text-foreground">
                            {command.title}
                          </span>
                          <code className="font-mono text-2xs text-muted-foreground">
                            {command.id}
                          </code>
                        </div>
                        {command.description ? (
                          <p className="mt-0.5 text-xs text-muted-foreground">
                            {command.description}
                          </p>
                        ) : null}
                      </div>
                      <CopyButton
                        value={command.id}
                        ariaLabel={t("Copy {value}", { value: command.id })}
                      />
                    </li>
                  ))}
                </ul>
              ) : null}
              {mentions.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  <span className="text-2xs font-medium text-muted-foreground">
                    {t("Quick mentions")}
                  </span>
                  <div className="flex flex-wrap gap-1.5">
                    {mentions.map((mention) => (
                      <span
                        key={mention}
                        className="inline-flex items-center gap-1 rounded-md border border-border bg-surface-raised py-0.5 pr-1 pl-2"
                      >
                        <code className="font-mono text-2xs text-foreground">
                          {mention}
                        </code>
                        <CopyButton
                          value={mention}
                          ariaLabel={t("Copy {value}", { value: mention })}
                          className="size-5"
                        />
                      </span>
                    ))}
                  </div>
                </div>
              ) : null}
            </>
          )}
        </div>

        <div
          id={detailAnchorId("skills")}
          className="flex scroll-mt-28 flex-col gap-2"
        >
          <h3 className="text-xs font-semibold text-foreground">
            {t("Skills")}
          </h3>
          {skills.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No skills declared.")}
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {skills.map((skill) => (
                <li
                  key={skill.name}
                  className="flex items-start justify-between gap-2 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                >
                  <div className="min-w-0">
                    <code className="font-mono text-xs font-medium text-foreground">
                      {skill.name}
                    </code>
                    {skill.description ? (
                      <p className="mt-0.5 text-xs text-muted-foreground">
                        {skill.description}
                      </p>
                    ) : null}
                  </div>
                  <CopyButton
                    value={skill.name}
                    ariaLabel={t("Copy {value}", { value: skill.name })}
                  />
                </li>
              ))}
            </ul>
          )}
        </div>

        <div
          id={detailAnchorId("mcp")}
          className="flex scroll-mt-28 flex-col gap-2"
        >
          <h3 className="text-xs font-semibold text-foreground">
            {t("MCP servers")}
          </h3>
          {mcpServers.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No MCP servers.")}
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {mcpServers.map((server) => {
                const endpoint = [server.command ?? "", ...(server.args ?? [])]
                  .filter((part) => part.length > 0)
                  .join(" ");
                const copyValue = endpoint || server.name;
                return (
                  <li
                    key={server.name}
                    className="flex items-start justify-between gap-2 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                  >
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-xs font-medium text-foreground">
                          {server.name}
                        </span>
                        <code className="rounded bg-surface-muted px-1.5 py-0.5 font-mono text-2xs text-muted-foreground">
                          {server.transport}
                        </code>
                      </div>
                      {endpoint ? (
                        <code className="mt-1 block font-mono text-2xs text-muted-foreground [overflow-wrap:anywhere]">
                          {endpoint}
                        </code>
                      ) : null}
                    </div>
                    <CopyButton
                      value={copyValue}
                      ariaLabel={t("Copy {value}", { value: copyValue })}
                    />
                  </li>
                );
              })}
            </ul>
          )}
        </div>

        <div
          id={detailAnchorId("extensions")}
          className="flex scroll-mt-28 flex-col gap-2"
        >
          <h3 className="text-xs font-semibold text-foreground">
            {t("Roles & panels")}
          </h3>
          {panels.length === 0 &&
          settingsPages.length === 0 &&
          roles.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No panels, settings pages or roles.")}
            </p>
          ) : (
            <>
              {panels.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  <span className="text-2xs font-medium text-muted-foreground">
                    {t("Panels")}
                  </span>
                  <ul className="flex flex-col gap-2">
                    {panels.map((panel) => (
                      <li
                        key={panel.id}
                        className="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                      >
                        <div className="min-w-0">
                          <div className="text-xs font-medium text-foreground">
                            {panel.title}
                          </div>
                          <div className="font-mono text-2xs text-muted-foreground">
                            {panel.id} · {panel.ui}
                          </div>
                        </div>
                        {active ? (
                          <Button
                            size="sm"
                            variant="secondary"
                            disabled={!onOpenPanel}
                            onClick={() => onOpenPanel?.(plugin, panel)}
                          >
                            {t("Open panel")}
                          </Button>
                        ) : (
                          <span className="text-2xs text-muted-foreground">
                            {t("Enable plugin to open")}
                          </span>
                        )}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
              {settingsPages.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  <span className="text-2xs font-medium text-muted-foreground">
                    {t("Settings pages")}
                  </span>
                  <ul className="flex flex-col gap-2">
                    {settingsPages.map((page) => (
                      <li
                        key={page.category}
                        className="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                      >
                        <div className="min-w-0">
                          <div className="text-xs font-medium text-foreground">
                            {page.title}
                          </div>
                          <p className="text-2xs text-muted-foreground">
                            {page.description}
                          </p>
                        </div>
                        {active ? (
                          <Button
                            size="sm"
                            variant="secondary"
                            aria-label={t("Configure {name}", {
                              name: page.title,
                            })}
                            disabled={!onConfigurePlugin}
                            onClick={() => onConfigurePlugin?.(plugin)}
                          >
                            {t("Configure")}
                          </Button>
                        ) : (
                          <span className="text-2xs text-muted-foreground">
                            {t("Enable plugin to configure")}
                          </span>
                        )}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
              {roles.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  <span className="text-2xs font-medium text-muted-foreground">
                    {t("Roles")}
                  </span>
                  <ul className="flex flex-col gap-2">
                    {roles.map((role) => (
                      <li
                        key={role.role_id}
                        className="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                      >
                        <div className="min-w-0">
                          <span className="text-xs font-medium text-foreground">
                            {role.display_name}
                          </span>{" "}
                          <code className="font-mono text-2xs text-muted-foreground">
                            {role.role_id}
                          </code>
                        </div>
                        <span className="shrink-0 text-2xs text-muted-foreground">
                          {role.can_delegate
                            ? t("Can delegate · depth {depth}", {
                                depth: role.max_child_depth,
                              })
                            : t("No delegation")}
                        </span>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
            </>
          )}
        </div>
      </div>
    </section>
  );
}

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
  return (
    <section
      id={detailAnchorId("permissions")}
      className="scroll-mt-28 rounded-card border border-border bg-surface p-4"
    >
      <h2 className="text-sm font-semibold text-foreground">
        {t("Permissions & execution")}
      </h2>
      <div className="mt-3 flex flex-col gap-4">
        <div className="flex items-start gap-3 rounded-lg border border-border bg-surface-raised p-3">
          <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-md bg-surface-muted text-muted-foreground">
            <Shield aria-hidden="true" className="size-4" />
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-foreground">
                {t(executionMeta.label)}
              </span>
              <Badge tone={executionMeta.tone} className="px-2 py-0 text-2xs">
                {t(executionMeta.risk)}
              </Badge>
            </div>
            <p className="mt-1 text-xs text-muted-foreground">
              {t(executionMeta.description)}
            </p>
            {updateAvailable &&
            plugin.latest_execution &&
            plugin.latest_execution !== plugin.execution ? (
              <p className="mt-1 text-xs text-warning">
                {t("Update changes execution tier to {tier}", {
                  tier: t(
                    pluginExecutionMetadata(plugin.latest_execution).label,
                  ),
                })}
              </p>
            ) : null}
          </div>
        </div>

        {showGrowth ? (
          <div
            role="alert"
            className="flex flex-col gap-2 rounded-lg border border-warning/35 bg-warning-surface p-3 text-xs text-warning"
          >
            <div className="flex items-start gap-2">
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
                className="self-start"
                onClick={() => onReviewGrowth(plugin, growthMode)}
              >
                {t("Review changes")}
              </Button>
            ) : null}
          </div>
        ) : null}

        <div className="flex flex-col gap-2">
          <h3 className="text-xs font-semibold text-foreground">
            {t("Host capabilities")}
          </h3>
          {capabilities.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No host capabilities requested.")}
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {capabilities.map((capability) => (
                <li
                  key={capability}
                  className="flex flex-col gap-0.5 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                >
                  <span className="text-xs text-foreground">
                    {t(pluginCapabilityDescription(capability))}
                  </span>
                  <code className="font-mono text-2xs text-muted-foreground">
                    {capability}
                  </code>
                </li>
              ))}
            </ul>
          )}
        </div>

        <p className="flex items-start gap-2 text-2xs leading-relaxed text-muted-foreground">
          <Shield
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
          />
          <span>
            {t(
              "Plugins run with the permissions you approve. Review capabilities and execution tier before installing or updating.",
            )}
          </span>
        </p>
      </div>
    </section>
  );
}

function MetadataItem({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5 rounded-md border border-border/60 bg-surface-raised px-2.5 py-1.5">
      <dt className="text-2xs text-muted-foreground">{label}</dt>
      <dd className="min-w-0 text-xs text-foreground [overflow-wrap:anywhere]">
        {children}
      </dd>
    </div>
  );
}

export function DetailChangelogSection({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const notes = useMemo(() => pluginReleaseNotes(plugin), [plugin]);
  const executionMeta = pluginExecutionMetadata(plugin.execution);
  const source = pluginSourceText(plugin) ?? t("Catalog");
  const updated = formatPluginDate(plugin.updated_at ?? plugin.installed_at);
  return (
    <section
      id={detailAnchorId("changelog")}
      className="scroll-mt-28 rounded-card border border-border bg-surface p-4"
    >
      <h2 className="text-sm font-semibold text-foreground">
        {t("Version & changelog")}
      </h2>
      <div className="mt-3 flex flex-col gap-4">
        <dl className="grid gap-2 sm:grid-cols-2">
          <MetadataItem label={t("Version")}>v{plugin.version}</MetadataItem>
          {updateAvailable && plugin.latest_version ? (
            <MetadataItem label={t("Latest")}>
              v{plugin.latest_version}
            </MetadataItem>
          ) : null}
          <MetadataItem label={t("Publisher")}>{plugin.publisher}</MetadataItem>
          <MetadataItem label={t("Qualified key")}>
            <code className="font-mono text-2xs">{plugin.qualified_key}</code>
          </MetadataItem>
          <MetadataItem label={t("Source")}>{source}</MetadataItem>
          <MetadataItem label={t("Execution")}>
            {t(executionMeta.label)}
          </MetadataItem>
          <MetadataItem label={t("Updated")}>
            {updated ?? t("Unknown")}
          </MetadataItem>
          {plugin.content_hash ? (
            <MetadataItem label={t("Content hash")}>
              <code className="font-mono text-2xs">{plugin.content_hash}</code>
            </MetadataItem>
          ) : null}
          <MetadataItem label={t("Engine")}>
            {plugin.manifest?.engines.braid ?? t("Not declared")}
          </MetadataItem>
        </dl>
        <div className="flex flex-col gap-2">
          <h3 className="text-xs font-semibold text-foreground">
            {t("Changelog")}
          </h3>
          {notes.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No changelog available.")}
            </p>
          ) : (
            <ol className="flex flex-col gap-2">
              {notes.map((note, index) => {
                const isCurrent = note.version === plugin.version;
                const isUpdate =
                  updateAvailable &&
                  note.version === plugin.latest_version &&
                  note.version !== plugin.version;
                return (
                  <li
                    key={`${note.version}:${index}`}
                    className="flex flex-col gap-1 rounded-md border border-border/70 bg-surface-raised px-3 py-2"
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono text-2xs font-semibold text-foreground">
                        v{note.version}
                      </span>
                      {isCurrent ? (
                        <Badge tone="success" className="px-1.5 py-0 text-2xs">
                          {t("Current")}
                        </Badge>
                      ) : null}
                      {isUpdate ? (
                        <Badge tone="warning" className="px-1.5 py-0 text-2xs">
                          {t("Update available")}
                        </Badge>
                      ) : null}
                    </div>
                    {note.changelog.trim().length > 0 ? (
                      <p className="text-xs leading-relaxed whitespace-pre-wrap text-muted-foreground">
                        {note.changelog}
                      </p>
                    ) : null}
                  </li>
                );
              })}
            </ol>
          )}
        </div>
      </div>
    </section>
  );
}
