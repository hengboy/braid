import type { PluginSummary } from "@braid/protocol-ts";
import {
  AlertTriangle,
  Blocks,
  Check,
  CheckCircle2,
  Code,
  Copy,
  History,
  Notebook,
  Sparkles,
  Users,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  ORIGIN_LABEL_KEYS,
  type PluginCategoryGroup,
  type PluginOrigin,
  pluginCategoryGroup,
  pluginHasLoadError,
  pluginReleaseNotes,
} from "./plugin-marketplace-model";
import { isPluginUpdateAvailable } from "./plugin-registry";

const ORIGIN_CLASSES: Record<PluginOrigin, string> = {
  official: "border-accent/30 bg-accent/15 text-accent",
  community: "border-border bg-surface-muted text-muted-foreground",
  "self-developed":
    "border-violet-500/30 bg-violet-500/15 text-violet-300 [[data-theme=light]_&]:text-violet-700",
};

/** Small pill naming a plugin's origin with deterministic tone. */
export function OriginBadge({
  origin,
  className,
}: {
  origin: PluginOrigin;
  className?: string;
}) {
  const t = useT();
  return (
    <span
      className={cn(
        "inline-flex items-center rounded-full border px-2 py-0.5 text-2xs font-medium whitespace-nowrap",
        ORIGIN_CLASSES[origin],
        className,
      )}
    >
      {t(ORIGIN_LABEL_KEYS[origin])}
    </span>
  );
}

const GROUP_ICONS: Record<PluginCategoryGroup, typeof Blocks> = {
  collaboration: Users,
  productivity: Sparkles,
  workspace: Notebook,
  development: Code,
  other: Blocks,
};

const TILE_TONES = [
  "from-accent/35 via-accent/10 to-surface-muted text-accent",
  "from-success/30 via-success/10 to-surface-muted text-success",
  "from-warning/30 via-warning/10 to-surface-muted text-warning",
  "from-violet-500/30 via-violet-500/10 to-surface-muted text-violet-500",
  "from-accent/25 via-surface-muted/60 to-surface-muted text-foreground",
];

const TILE_SIZES = {
  sm: "size-9 rounded-lg",
  md: "size-11 rounded-lg",
  lg: "size-14 rounded-xl",
  xl: "size-20 rounded-2xl",
} as const;

const TILE_ICON_SIZES = {
  sm: "size-4",
  md: "size-5",
  lg: "size-6",
  xl: "size-8",
} as const;

function hashKey(value: string): number {
  let hash = 0;
  for (let index = 0; index < value.length; index += 1) {
    hash = (hash * 31 + value.charCodeAt(index)) >>> 0;
  }
  return hash;
}

/** Deterministic decorative tile art derived from the plugin's category. */
export function PluginTileArt({
  plugin,
  size = "md",
  className,
}: {
  plugin: PluginSummary;
  size?: keyof typeof TILE_SIZES;
  className?: string;
}) {
  const group = pluginCategoryGroup(plugin);
  const Icon = GROUP_ICONS[group];
  const tone = TILE_TONES[hashKey(plugin.qualified_key) % TILE_TONES.length];
  return (
    <span
      aria-hidden="true"
      data-tile-size={size}
      className={cn(
        "inline-flex shrink-0 items-center justify-center border border-border bg-gradient-to-br",
        TILE_SIZES[size],
        tone,
        className,
      )}
    >
      <Icon className={TILE_ICON_SIZES[size]} strokeWidth={1.8} />
    </span>
  );
}

/** Enable/disable switch shared by the detail aside and installed rows. */
export function ToggleSwitch({
  plugin,
  disabled,
  onToggle,
  className,
}: {
  plugin: PluginSummary;
  disabled: boolean;
  onToggle: () => void;
  className?: string;
}) {
  const t = useT();
  return (
    <button
      type="button"
      role="switch"
      aria-checked={plugin.enabled}
      aria-label={t("Toggle {name}", { name: plugin.name })}
      disabled={disabled}
      onClick={(event) => {
        event.stopPropagation();
        onToggle();
      }}
      className={cn(
        "relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45",
        plugin.enabled
          ? "border-accent bg-accent"
          : "border-border-strong bg-surface-muted",
        className,
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          "block size-3.5 rounded-full bg-background transition-transform",
          plugin.enabled ? "translate-x-[18px]" : "translate-x-[3px]",
        )}
      />
    </button>
  );
}

/** Copies text through the browser clipboard when the surface exists. */
export async function copyTextToClipboard(value: string): Promise<boolean> {
  try {
    const clipboard =
      typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      return false;
    }
    await clipboard.writeText(value);
    return true;
  } catch {
    return false;
  }
}

/** Small icon button that copies one real contribution value. */
export function CopyButton({
  value,
  ariaLabel,
  className,
}: {
  value: string;
  ariaLabel: string;
  className?: string;
}) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      aria-label={ariaLabel}
      title={ariaLabel}
      onClick={(event) => {
        event.stopPropagation();
        void copyTextToClipboard(value).then((ok) => {
          if (ok) {
            setCopied(true);
          }
        });
      }}
      className={cn(
        "inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        copied && "text-success",
        className,
      )}
    >
      {copied ? (
        <Check aria-hidden="true" className="size-3.5" />
      ) : (
        <Copy aria-hidden="true" className="size-3.5" />
      )}
      <span className="sr-only">{t("Copy")}</span>
    </button>
  );
}

export type FeedbackTone = "success" | "warning" | "danger";

export type Feedback = {
  tone: FeedbackTone;
  message: string;
};

/** Action result banner shown under the page header. */
export function FeedbackBanner({ feedback }: { feedback: Feedback }) {
  const danger = feedback.tone === "danger";
  const warning = feedback.tone === "warning";
  return (
    <div
      role={danger ? "alert" : "status"}
      className={cn(
        "flex items-start gap-2 rounded-lg border px-3 py-2 text-xs leading-relaxed",
        danger
          ? "border-danger/35 bg-danger-surface text-danger"
          : warning
            ? "border-warning/35 bg-warning-surface text-warning"
            : "border-success/35 bg-success-surface text-success",
      )}
    >
      {danger || warning ? (
        <AlertTriangle
          aria-hidden="true"
          className="mt-0.5 size-3.5 shrink-0"
        />
      ) : (
        <CheckCircle2 aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
      )}
      <span className="min-w-0 [overflow-wrap:anywhere]">
        {feedback.message}
      </span>
    </div>
  );
}

/** Centered empty/no-results panel with an optional action. */
export function EmptyPanel({
  title,
  description,
  action,
}: {
  title: string;
  description?: string;
  action?: ReactNode;
}) {
  return (
    <div className="flex flex-col items-center justify-center gap-2 rounded-card border border-dashed border-border bg-surface p-8 text-center">
      <p className="text-sm font-medium text-foreground">{title}</p>
      {description ? (
        <p className="max-w-md text-xs text-muted-foreground">{description}</p>
      ) : null}
      {action ? <div className="mt-1">{action}</div> : null}
    </div>
  );
}

/** Installed-row status badges: Disabled, Update available vX, Load error. */
export function RowStatusBadges({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  if (!plugin.installed) {
    return null;
  }
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const loadError = pluginHasLoadError(plugin);
  return (
    <>
      {!plugin.enabled ? (
        <Badge tone="neutral" className="px-2 py-0 text-2xs">
          {t("Disabled")}
        </Badge>
      ) : null}
      {updateAvailable ? (
        <Badge tone="warning" className="px-2 py-0 text-2xs">
          {plugin.latest_version
            ? t("Update available v{version}", {
                version: plugin.latest_version,
              })
            : t("Update available")}
        </Badge>
      ) : null}
      {loadError ? (
        <Badge
          tone="danger"
          className="px-2 py-0 text-2xs"
          title={plugin.error_message ?? undefined}
        >
          {t("Load error")}
        </Badge>
      ) : null}
    </>
  );
}

/** Detail-page status badges: Enabled/Disabled, Update available, Not installed. */
export function DetailStatusBadges({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  if (!plugin.installed) {
    return (
      <Badge tone="neutral" className="px-2 py-0 text-2xs">
        {t("Not installed")}
      </Badge>
    );
  }
  const updateAvailable = isPluginUpdateAvailable(plugin);
  return (
    <>
      <Badge
        tone={plugin.enabled ? "success" : "neutral"}
        className="px-2 py-0 text-2xs"
      >
        {plugin.enabled ? t("Enabled") : t("Disabled")}
      </Badge>
      {updateAvailable ? (
        <Badge tone="warning" className="px-2 py-0 text-2xs">
          {t("Update available")}
        </Badge>
      ) : null}
      {pluginHasLoadError(plugin) ? (
        <Badge tone="danger" className="px-2 py-0 text-2xs">
          {t("Load error")}
        </Badge>
      ) : null}
    </>
  );
}

/** Hover/focus preview; clicking pins until Escape or an outside click. */
export function ChangelogPopover({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  const notes = useMemo(() => pluginReleaseNotes(plugin), [plugin]);
  const [pinned, setPinned] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const rootRef = useRef<HTMLFieldSetElement>(null);
  const open = pinned || hovered || focused;
  const close = () => {
    setPinned(false);
    setHovered(false);
    setFocused(false);
  };

  useEscapeDismiss(open, close);

  useEffect(() => {
    if (!open) {
      return;
    }
    const handlePointerDown = (event: PointerEvent) => {
      const root = rootRef.current;
      if (root && !root.contains(event.target as Node)) {
        setPinned(false);
        setHovered(false);
        setFocused(false);
      }
    };
    document.addEventListener("pointerdown", handlePointerDown);
    return () => document.removeEventListener("pointerdown", handlePointerDown);
  }, [open]);

  if (notes.length === 0) {
    return null;
  }
  const updateAvailable = isPluginUpdateAvailable(plugin);
  const triggerLabel = t("Changelog for {name}", { name: plugin.name });
  return (
    <fieldset
      ref={rootRef}
      className="relative m-0 inline-flex min-w-0 border-0 p-0"
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
    >
      <button
        type="button"
        aria-label={triggerLabel}
        aria-haspopup="dialog"
        aria-expanded={open}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onClick={(event) => {
          event.stopPropagation();
          if (pinned) {
            close();
          } else {
            setPinned(true);
          }
        }}
        className={cn(
          "inline-flex size-7 cursor-pointer items-center justify-center rounded-md border border-transparent text-muted-foreground transition-colors hover:border-border hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          open && "border-border bg-surface-muted text-foreground",
        )}
      >
        <History aria-hidden="true" className="size-3.5" />
      </button>
      {open ? (
        <div
          role="dialog"
          aria-label={triggerLabel}
          className="absolute top-full right-0 z-40 mt-1 w-80 max-w-[calc(100vw-2rem)] overflow-hidden rounded-card border border-border-strong bg-surface-raised text-left text-xs text-foreground shadow-2xl"
        >
          <div className="flex items-center justify-between gap-2 border-b border-border px-3 py-2">
            <span className="text-xs font-semibold text-foreground">
              {t("Changelog")}
            </span>
            <span className="text-2xs text-muted-foreground">
              {t("Version history")}
            </span>
          </div>
          <section
            data-testid="changelog-popover-body"
            aria-label={t("Scrollable changelog")}
            className="flex max-h-60 flex-col gap-2.5 overflow-y-auto overscroll-contain px-3 py-2"
          >
            {notes.map((note, index) => {
              const isCurrent = note.version === plugin.version;
              const isUpdate =
                updateAvailable &&
                note.version === plugin.latest_version &&
                note.version !== plugin.version;
              return (
                <div
                  key={`${note.version}:${index}`}
                  className="flex flex-col gap-1 border-b border-border/60 pb-2 last:border-b-0 last:pb-0"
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
                </div>
              );
            })}
          </section>
          <p className="border-t border-border px-3 py-1.5 text-2xs text-muted-foreground">
            {t("Scroll to view older versions")}
          </p>
        </div>
      ) : null}
    </fieldset>
  );
}
