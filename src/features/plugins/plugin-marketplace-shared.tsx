import type { PluginSummary } from "@braid/protocol-ts";
import {
  AlertTriangle,
  Blocks,
  Check,
  CheckCircle2,
  Copy,
  FileText,
  Search,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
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

/** Solid accent button used for primary plugin actions. */
export const PLUGIN_PRIMARY_BUTTON_CLASS =
  "border-transparent bg-[#2f6fed] text-white hover:bg-[#3d7bf7] active:bg-[#2a60d4] [[data-theme=light]_&]:bg-[#2563eb] [[data-theme=light]_&]:hover:bg-[#1d4ed8]";

/** Amber update button used inline in installed rows and market cards. */
export const PLUGIN_UPDATE_BUTTON_CLASS =
  "border-warning/35 bg-warning-surface text-warning hover:border-warning/50 hover:bg-warning/20 hover:text-warning";

/** Tinted destructive button used by the uninstall confirmation. */
export const PLUGIN_DANGER_BUTTON_CLASS =
  "border-danger/40 bg-danger-surface text-danger hover:border-danger/60 hover:bg-danger/20";

const ORIGIN_CLASSES: Record<PluginOrigin, string> = {
  official: "border-accent/30 bg-accent/15 text-accent",
  community: "border-border bg-surface-muted text-muted-foreground",
  "self-developed":
    "border-violet-500/35 bg-violet-500/15 text-violet-300 [[data-theme=light]_&]:text-violet-700",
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
        "inline-flex items-center rounded-full border px-1.5 py-[3px] text-3xs leading-none font-medium whitespace-nowrap",
        ORIGIN_CLASSES[origin],
        className,
      )}
    >
      {t(ORIGIN_LABEL_KEYS[origin])}
    </span>
  );
}

type TileStyle = {
  background: string;
  mark: ReactNode;
};

const tileSvg = (children: ReactNode) => (
  <svg
    viewBox="0 0 24 24"
    width="18"
    height="18"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.8"
    strokeLinecap="round"
    strokeLinejoin="round"
    className="size-[18px]"
    aria-hidden="true"
  >
    {children}
  </svg>
);

const TILE_STYLES: Record<string, TileStyle> = {
  collaboration: {
    background: "linear-gradient(140deg,#3b82f6,#1d4ed8)",
    mark: tileSvg(
      <>
        <circle cx="6" cy="12" r="2.4" />
        <circle cx="17.5" cy="6" r="2.1" />
        <circle cx="17.5" cy="18" r="2.1" />
        <path d="M8.2 11 15.5 7M8.2 13l7.3 4" />
      </>,
    ),
  },
  council: {
    background: "linear-gradient(140deg,#f472b6,#be185d)",
    mark: tileSvg(
      <>
        <circle cx="9" cy="8" r="3" />
        <path d="M3.5 19a5.5 5.5 0 0 1 11 0M16 5.3a3 3 0 0 1 0 5.4M17.5 14.2a5.2 5.2 0 0 1 3 4.8" />
      </>,
    ),
  },
  team: {
    background: "linear-gradient(140deg,#a78bfa,#6d28d9)",
    mark: tileSvg(
      <>
        <rect x="5" y="4" width="14" height="16" rx="3" />
        <path d="m8.5 11 2 2 4.5-4.5M8.5 16.5h7" />
      </>,
    ),
  },
  quick: {
    background: "linear-gradient(140deg,#fb923c,#ea580c)",
    mark: tileSvg(<path d="M5 7l5 5-5 5M12.5 17H19" strokeWidth="2" />),
  },
  notes: {
    background: "linear-gradient(140deg,#facc15,#d97706)",
    mark: tileSvg(
      <>
        <rect x="5" y="4" width="14" height="16" rx="3" />
        <path d="M9 9h6M9 13h4M9 16.5h3" />
      </>,
    ),
  },
  linear: {
    background: "linear-gradient(140deg,#818cf8,#4338ca)",
    mark: tileSvg(
      <>
        <circle cx="12" cy="12" r="7" />
        <path d="M7.4 9.5l7.1 7.1M9.7 6.6l7.7 7.7" />
      </>,
    ),
  },
  context7: {
    background: "linear-gradient(140deg,#1e293b,#0b1220)",
    mark: (
      <span
        className="inline-flex items-center font-mono text-[11px] leading-none font-extrabold tracking-[-0.8px] text-sky-300"
        aria-hidden="true"
      >
        &lt;/&gt;
        <sup className="ml-px text-[9px] text-fuchsia-300">7</sup>
      </span>
    ),
  },
  notion: {
    background: "linear-gradient(140deg,#f8fafc,#e2e8f0)",
    mark: (
      <span
        className="font-serif text-[20px] leading-none font-bold text-slate-900"
        aria-hidden="true"
      >
        N
      </span>
    ),
  },
  github: {
    background: "linear-gradient(140deg,#334155,#0f172a)",
    mark: tileSvg(
      <>
        <circle cx="6" cy="6" r="2.1" />
        <circle cx="6" cy="18" r="2.1" />
        <circle cx="18" cy="8" r="2.1" />
        <path d="M6 8.2v7.6M18 10.2c0 3.1-3.8 4.2-6.8 4.2H8.5" />
      </>,
    ),
  },
  qa: {
    background: "linear-gradient(140deg,#22d3ee,#0e7490)",
    mark: tileSvg(
      <>
        <rect x="4" y="5" width="16" height="14" rx="3" />
        <path d="M4 9.5h16M8 13.5l2.4 2.4 4.6-4.6" />
      </>,
    ),
  },
  release: {
    background: "linear-gradient(140deg,#2dd4bf,#0f766e)",
    mark: tileSvg(
      <>
        <path d="M12 3.5 18.5 6v5c0 4-2.5 6.8-6.5 8.6C8 17.8 5.5 15 5.5 11V6L12 3.5Z" />
        <path d="m9 11.5 2 2 4-4" />
      </>,
    ),
  },
};

const FALLBACK_TILE_STYLES: Record<PluginCategoryGroup, TileStyle> = {
  collaboration: TILE_STYLES.collaboration as TileStyle,
  productivity: TILE_STYLES.quick as TileStyle,
  workspace: TILE_STYLES.notes as TileStyle,
  development: TILE_STYLES.qa as TileStyle,
  other: {
    background: "linear-gradient(140deg,#64748b,#334155)",
    mark: tileSvg(<Blocks />),
  },
};

function tileStyleFor(plugin: PluginSummary): TileStyle {
  const haystack =
    `${plugin.qualified_key} ${plugin.id} ${plugin.name}`.toLowerCase();
  if (haystack.includes("context7")) {
    return TILE_STYLES.context7 as TileStyle;
  }
  if (haystack.includes("notion")) {
    return TILE_STYLES.notion as TileStyle;
  }
  if (haystack.includes("github") || haystack.includes("pr-review")) {
    return TILE_STYLES.github as TileStyle;
  }
  if (haystack.includes("release-guard")) {
    return TILE_STYLES.release as TileStyle;
  }
  if (haystack.includes("council")) {
    return TILE_STYLES.council as TileStyle;
  }
  if (haystack.includes("playbook") || haystack.includes("team")) {
    return TILE_STYLES.team as TileStyle;
  }
  if (haystack.includes("quick") || haystack.includes("prompt")) {
    return TILE_STYLES.quick as TileStyle;
  }
  if (haystack.includes("notes")) {
    return TILE_STYLES.notes as TileStyle;
  }
  if (haystack.includes("linear")) {
    return TILE_STYLES.linear as TileStyle;
  }
  if (haystack.includes("collaboration")) {
    return TILE_STYLES.collaboration as TileStyle;
  }
  if (haystack.includes("browser-qa") || haystack.includes("qa")) {
    return TILE_STYLES.qa as TileStyle;
  }
  return (
    FALLBACK_TILE_STYLES[pluginCategoryGroup(plugin)] ??
    (TILE_STYLES.release as TileStyle)
  );
}

const TILE_SIZES = {
  xs: "size-5 rounded-md",
  sm: "size-9 rounded-[10px]",
  md: "size-11 rounded-[11px]",
  lg: "size-12 rounded-[13px]",
  xl: "size-14 rounded-[15px]",
} as const;

const TILE_MARK_SIZES = {
  xs: "scale-[0.55]",
  sm: "scale-[0.9]",
  md: "scale-100",
  lg: "scale-[1.1]",
  xl: "scale-[1.2]",
} as const;

/** Plugin icon tile matched to the reference palette and identity marks. */
export function PluginTileArt({
  plugin,
  size = "sm",
  className,
}: {
  plugin: PluginSummary;
  size?: keyof typeof TILE_SIZES;
  className?: string;
}) {
  const style = tileStyleFor(plugin);
  return (
    <span
      aria-hidden="true"
      data-tile-size={size}
      style={{ background: style.background }}
      className={cn(
        "inline-flex shrink-0 items-center justify-center overflow-hidden text-white shadow-[inset_0_0_0_1px_rgba(255,255,255,.09),0_1px_2px_rgba(0,0,0,.18)]",
        TILE_SIZES[size],
        className,
      )}
    >
      <span
        className={cn(
          "inline-flex items-center justify-center",
          TILE_MARK_SIZES[size],
        )}
      >
        {style.mark}
      </span>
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
      title={plugin.enabled ? t("Disable") : t("Enable")}
      disabled={disabled}
      onClick={(event) => {
        event.stopPropagation();
        onToggle();
      }}
      className={cn(
        "relative inline-flex h-[18px] w-[31px] shrink-0 cursor-pointer items-center rounded-full border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45",
        plugin.enabled
          ? "border-[#2f6fed] bg-[#2f6fed]"
          : "border-border-strong bg-surface-raised",
        className,
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          "absolute top-[2px] left-[2px] block size-3 rounded-full bg-white shadow-sm transition-transform",
          plugin.enabled ? "translate-x-[13px]" : "translate-x-0",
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
        "inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] text-muted-foreground transition-colors hover:bg-surface-raised hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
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
        "mb-2.5 flex items-start gap-2 rounded-[10px] border px-2.5 py-2 text-xs leading-relaxed",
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
  icon,
  title,
  description,
  action,
}: {
  icon?: ReactNode;
  title: string;
  description?: string;
  action?: ReactNode;
}) {
  return (
    <div className="mt-3 flex flex-col items-center justify-center gap-[7px] rounded-2xl border border-dashed border-border-strong bg-surface px-6 py-10 text-center">
      <span className="mb-0.5 flex size-[42px] items-center justify-center rounded-xl border border-border bg-surface-muted text-muted-foreground">
        {icon ?? <Search aria-hidden="true" className="size-5" />}
      </span>
      <p className="text-sm font-semibold text-foreground">{title}</p>
      {description ? (
        <p className="max-w-[460px] text-xs leading-relaxed text-muted-foreground">
          {description}
        </p>
      ) : null}
      {action ? (
        <div className="mt-2 flex flex-wrap justify-center gap-2">{action}</div>
      ) : null}
    </div>
  );
}

const TINY_BADGE_CLASS =
  "inline-flex items-center gap-1 rounded-full border px-1.5 py-[3px] text-3xs leading-none font-medium whitespace-nowrap";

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
        <span
          className={cn(
            TINY_BADGE_CLASS,
            "border-border bg-surface-muted text-muted-foreground",
          )}
        >
          {t("Disabled")}
        </span>
      ) : null}
      {updateAvailable ? (
        <span
          className={cn(
            TINY_BADGE_CLASS,
            "border-warning/30 bg-warning-surface text-warning",
          )}
        >
          {plugin.latest_version
            ? t("Update available v{version}", {
                version: plugin.latest_version,
              })
            : t("Update available")}
        </span>
      ) : null}
      {loadError ? (
        <span
          className={cn(
            TINY_BADGE_CLASS,
            "border-danger/30 bg-danger-surface text-danger",
          )}
          title={plugin.error_message ?? undefined}
        >
          {t("Load error")}
        </span>
      ) : null}
    </>
  );
}

/** Detail-page status badges: Enabled/Disabled, Update available, Not installed. */
export function DetailStatusBadges({ plugin }: { plugin: PluginSummary }) {
  const t = useT();
  if (!plugin.installed) {
    return (
      <span
        className={cn(
          TINY_BADGE_CLASS,
          "border-border bg-surface-muted text-muted-foreground",
        )}
      >
        {t("Not installed")}
      </span>
    );
  }
  const updateAvailable = isPluginUpdateAvailable(plugin);
  return (
    <>
      <span
        className={cn(
          TINY_BADGE_CLASS,
          plugin.enabled
            ? "border-success/30 bg-success-surface text-success"
            : "border-border bg-surface-muted text-muted-foreground",
        )}
      >
        <span
          aria-hidden="true"
          className={cn(
            "size-1.5 rounded-full",
            plugin.enabled ? "bg-success" : "bg-muted-foreground/60",
          )}
        />
        {plugin.enabled ? t("Enabled") : t("Disabled")}
      </span>
      {updateAvailable ? (
        <span
          className={cn(
            TINY_BADGE_CLASS,
            "border-warning/30 bg-warning-surface text-warning",
          )}
        >
          {plugin.latest_version
            ? t("Update available v{version}", {
                version: plugin.latest_version,
              })
            : t("Update available")}
        </span>
      ) : null}
      {pluginHasLoadError(plugin) ? (
        <span
          className={cn(
            TINY_BADGE_CLASS,
            "border-danger/30 bg-danger-surface text-danger",
          )}
        >
          {t("Load error")}
        </span>
      ) : null}
    </>
  );
}

function changelogLines(changelog: string): string[] {
  return changelog
    .split(/\r?\n/)
    .map((line) => line.replace(/^\s*[-*•]\s*/, "").trim())
    .filter((line) => line.length > 0);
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
        title={triggerLabel}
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
          "inline-flex size-7 cursor-pointer items-center justify-center rounded-[7px] border border-transparent text-muted-foreground transition-colors hover:bg-surface-raised hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          open && "bg-surface-raised text-foreground",
        )}
      >
        <FileText aria-hidden="true" className="size-3.5" />
      </button>
      {open ? (
        <div
          role="dialog"
          aria-label={triggerLabel}
          className="absolute top-full right-0 z-50 w-[360px] max-w-[calc(100vw-2rem)] pt-1.5 text-left"
        >
          <div className="overflow-hidden rounded-xl border border-border-strong bg-surface text-xs text-foreground shadow-2xl">
            <div className="flex items-start justify-between gap-2.5 border-b border-border px-3 pt-2.5 pb-2">
              <div className="min-w-0">
                <div className="text-xs font-semibold text-foreground">
                  {t("Changelog")}
                </div>
                <div className="mt-0.5 truncate text-[10.5px] text-muted-foreground/75">
                  {t("{name} · {count} versions", {
                    name: plugin.name,
                    count: notes.length,
                  })}
                </div>
              </div>
              <span className="mt-0.5 shrink-0 rounded-full border border-border px-1.5 py-0.5 text-[9.5px] whitespace-nowrap text-muted-foreground/75">
                {t("Scrollable")}
              </span>
            </div>
            <section
              data-testid="changelog-popover-body"
              aria-label={t("Scrollable changelog")}
              className="flex max-h-60 flex-col gap-2.5 overflow-y-auto overscroll-contain px-3 py-2.5"
            >
              {notes.map((note, index) => {
                const isCurrent = note.version === plugin.version;
                const isUpdate =
                  updateAvailable &&
                  note.version === plugin.latest_version &&
                  note.version !== plugin.version;
                const lines = changelogLines(note.changelog);
                return (
                  <div
                    key={`${note.version}:${index}`}
                    className="flex flex-col gap-1 border-b border-dashed border-border pb-2.5 last:border-b-0 last:pb-0"
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-[11.5px] font-semibold text-foreground">
                        v{note.version}
                      </span>
                      {isCurrent ? (
                        <span
                          className={cn(
                            TINY_BADGE_CLASS,
                            "border-success/30 bg-success-surface text-success",
                          )}
                        >
                          {t("Current")}
                        </span>
                      ) : null}
                      {isUpdate ? (
                        <span
                          className={cn(
                            TINY_BADGE_CLASS,
                            "border-warning/30 bg-warning-surface text-warning",
                          )}
                        >
                          {t("Update available")}
                        </span>
                      ) : null}
                    </div>
                    {lines.length > 0 ? (
                      <ul className="flex list-disc flex-col gap-1 pl-4 text-[11px] leading-relaxed text-muted-foreground marker:text-muted-foreground/60">
                        {lines.map((line, lineIndex) => (
                          <li key={`${index}:${lineIndex}`}>{line}</li>
                        ))}
                      </ul>
                    ) : null}
                  </div>
                );
              })}
            </section>
          </div>
        </div>
      ) : null}
    </fieldset>
  );
}
