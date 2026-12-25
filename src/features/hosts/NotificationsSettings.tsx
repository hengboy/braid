import { useEffect, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  getPlatform,
  type NotificationPreferences,
  platformMode,
} from "@/platform";

type NotificationAdapter = {
  load: () => Promise<NotificationPreferences>;
  save: (
    preferences: NotificationPreferences,
  ) => Promise<NotificationPreferences>;
};

type LoadState = "loading" | "unavailable" | "ready";

type DesktopNotificationRow = {
  key: keyof NotificationPreferences;
  label: string;
  description: string;
};

const DESKTOP_ROWS: readonly DesktopNotificationRow[] = [
  {
    key: "banners",
    label: "Show desktop notifications",
    description:
      "Post macOS banners for terminal turn outcomes and authentication failures reported by the local host's hook events.",
  },
  {
    key: "sound",
    label: "Alert sound",
    description:
      "Play a sound when a turn fails or authentication is required.",
  },
  {
    key: "quietFocused",
    label: "Quiet while Braid is focused",
    description: "Only post banners when the window is in the background.",
  },
];

const NOTIFICATION_RULES: readonly {
  title: string;
  description: string;
  badge: string;
  tone: "warning" | "neutral";
}[] = [
  {
    title: "Authentication required",
    description: "Provider sign-in expired or needs attention.",
    badge: "Banner + sound",
    tone: "warning",
  },
  {
    title: "Turn failed",
    description: "Shows the error code as the banner detail.",
    badge: "Banner + sound",
    tone: "warning",
  },
  {
    title: "Turn completed",
    description: "Shows the first line of the reply.",
    badge: "Banner, silent",
    tone: "neutral",
  },
  {
    title: "Turn interrupted / cancelled",
    description: "Open Braid to review the turn.",
    badge: "Banner, silent",
    tone: "neutral",
  },
  {
    title: "Approvals & questions",
    description:
      "Tool approvals and questions use the menu-bar popover; browser approvals stay in their thread card. No desktop banner.",
    badge: "In-app, no banner",
    tone: "neutral",
  },
];

/**
 * Settings → Notifications. Native banners and sounds are a built-in hook
 * consumer of the local embedded host, so browser builds and adapters without
 * the optional preference methods show a desktop-only notice instead of inert
 * switches. The fixed notification rules are always documented.
 */
export function NotificationsSettingsPanel() {
  const t = useT();
  const [loadState, setLoadState] = useState<LoadState>(
    platformMode === "desktop" ? "loading" : "unavailable",
  );
  const [adapter, setAdapter] = useState<NotificationAdapter | null>(null);
  const [preferences, setPreferences] =
    useState<NotificationPreferences | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const mounted = useRef(true);
  const sequence = useRef(0);

  useEffect(() => {
    mounted.current = true;
    if (platformMode !== "desktop") {
      setLoadState("unavailable");
      return () => {
        mounted.current = false;
      };
    }
    let active = true;
    void (async () => {
      try {
        const platform = await getPlatform();
        if (!active) {
          return;
        }
        const getPreferences = platform.getNotificationPreferences;
        const setPreferencesFn = platform.setNotificationPreferences;
        if (
          typeof getPreferences !== "function" ||
          typeof setPreferencesFn !== "function"
        ) {
          setLoadState("unavailable");
          return;
        }
        const boundAdapter: NotificationAdapter = {
          load: () => getPreferences.call(platform),
          save: (next) => setPreferencesFn.call(platform, next),
        };
        setAdapter(boundAdapter);
        try {
          const loaded = await boundAdapter.load();
          if (!active) {
            return;
          }
          setPreferences(loaded);
          setLoadState("ready");
        } catch (cause) {
          if (!active) {
            return;
          }
          setError(
            failureOr(cause, "Could not load notification preferences."),
          );
          setLoadState("ready");
        }
      } catch (cause) {
        if (!active) {
          return;
        }
        setError(failureOr(cause, "Could not load notification preferences."));
        setLoadState("ready");
      }
    })();
    return () => {
      active = false;
      mounted.current = false;
    };
  }, []);

  const toggle = async (key: keyof NotificationPreferences) => {
    const previous = preferences;
    const currentAdapter = adapter;
    if (!previous || !currentAdapter || saving) {
      return;
    }
    const next: NotificationPreferences = {
      ...previous,
      [key]: !previous[key],
    };
    const currentSequence = sequence.current + 1;
    sequence.current = currentSequence;
    setSaving(true);
    setError(null);
    try {
      const stored = await currentAdapter.save(next);
      if (!mounted.current || sequence.current !== currentSequence) {
        return;
      }
      setPreferences(stored ?? next);
      setError(null);
    } catch (cause) {
      if (!mounted.current || sequence.current !== currentSequence) {
        return;
      }
      setPreferences(previous);
      setError(failureOr(cause, "Could not save notification preferences."));
    } finally {
      if (mounted.current && sequence.current === currentSequence) {
        setSaving(false);
      }
    }
  };

  return (
    <section className="flex flex-col gap-4">
      <div className="rounded-md border border-accent/30 bg-accent/10 px-3 py-2 text-xs text-foreground">
        <p>
          {t(
            "Desktop app only. Native banners and sounds are a built-in consumer of the local embedded host's hook events. Remote hosts rely on host-level hooks.",
          )}
        </p>
      </div>
      {loadState === "unavailable" ? (
        <div className="rounded-md border border-border bg-surface-muted px-3 py-2 text-xs text-muted-foreground">
          <p>
            {t(
              "Desktop notification preferences are only available in the Braid desktop app.",
            )}
          </p>
        </div>
      ) : (
        <section className="flex flex-col gap-2">
          <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
            {t("Desktop notifications")}
          </h3>
          {loadState === "loading" ? (
            <p className="text-xs text-muted-foreground">
              {t("Loading desktop notification preferences…")}
            </p>
          ) : (
            <>
              {error ? (
                <p role="alert" className="text-xs text-danger">
                  {t(error)}
                </p>
              ) : null}
              {preferences ? (
                <div className="flex flex-col gap-2">
                  {DESKTOP_ROWS.map((row) => {
                    const value = preferences[row.key];
                    const disabled =
                      saving || (row.key !== "banners" && !preferences.banners);
                    return (
                      <div
                        key={row.key}
                        className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface p-3"
                      >
                        <div className="flex min-w-0 flex-col gap-0.5">
                          <span className="text-sm font-medium text-foreground">
                            {t(row.label)}
                          </span>
                          <span className="text-xs text-muted-foreground">
                            {t(row.description)}
                          </span>
                        </div>
                        <button
                          type="button"
                          role="switch"
                          aria-checked={value}
                          aria-label={t(row.label)}
                          disabled={disabled}
                          onClick={() => void toggle(row.key)}
                          className={cn(
                            "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45",
                            value
                              ? "border-accent bg-accent"
                              : "border-border bg-surface-muted",
                          )}
                        >
                          <span
                            aria-hidden="true"
                            className={cn(
                              "inline-block size-4 rounded-full shadow-sm transition-transform",
                              value
                                ? "translate-x-4 bg-accent-foreground"
                                : "translate-x-0.5 bg-muted-foreground",
                            )}
                          />
                        </button>
                      </div>
                    );
                  })}
                </div>
              ) : null}
            </>
          )}
        </section>
      )}
      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("When Braid notifies you")}
        </h3>
        <p className="text-xs text-muted-foreground">
          {t(
            "Built-in hook consumer rules on the local host; tool approvals and questions stay in the menu-bar popover, browser approvals stay in their thread card, and none posts a banner.",
          )}
        </p>
        <div className="overflow-hidden rounded-md border border-border bg-surface">
          <ul className="flex flex-col">
            {NOTIFICATION_RULES.map((rule, index) => (
              <li
                key={rule.title}
                className={cn(
                  "flex items-start justify-between gap-3 px-3 py-2",
                  index > 0 && "border-t border-border",
                )}
              >
                <div className="flex min-w-0 flex-col gap-0.5">
                  <span className="text-sm font-medium text-foreground">
                    {t(rule.title)}
                  </span>
                  <span className="text-xs text-muted-foreground">
                    {t(rule.description)}
                  </span>
                </div>
                <Badge tone={rule.tone} className="shrink-0">
                  {t(rule.badge)}
                </Badge>
              </li>
            ))}
          </ul>
        </div>
      </section>
    </section>
  );
}
