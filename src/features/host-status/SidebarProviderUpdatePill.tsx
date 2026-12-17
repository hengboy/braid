import { ArrowUpCircle, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useT } from "@/lib/i18n";
import type { ProviderUpdateRow } from "./useUpdateCenter";

export type SidebarProviderUpdatePillProps = {
  /** Providers whose checked latest version is ahead of the installed one. */
  providers: ProviderUpdateRow[];
  /** Opens Settings → Providers for the active host. */
  onOpen: () => void;
};

/** Short visible period before an untouched update notice hides itself. */
const VISIBLE_MS = 12_000;

/**
 * Sidebar notice for a behind provider on the active host. It survives only
 * for a short visible period, pauses while hovered or focused, can be
 * dismissed explicitly, and only ever names providers from the current
 * check result.
 */
export function SidebarProviderUpdatePill({
  providers,
  onOpen,
}: SidebarProviderUpdatePillProps) {
  const t = useT();
  const [visible, setVisible] = useState(true);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const key = providers
    .map((provider) => `${provider.provider_id}:${provider.latest_version}`)
    .join("|");

  useEffect(() => {
    setVisible(true);
    setHovered(false);
    setFocused(false);
  }, [key]);

  useEffect(() => {
    if (providers.length === 0 || !visible || hovered || focused) {
      return;
    }
    const timer = setTimeout(() => setVisible(false), VISIBLE_MS);
    return () => clearTimeout(timer);
  }, [providers.length, visible, hovered, focused, key]);

  if (providers.length === 0 || !visible) {
    return null;
  }

  return (
    <div className="mx-2 mb-1 flex items-center gap-1 rounded-md border border-warning/40 bg-warning-surface px-1.5 py-1 text-[0.65rem] text-foreground">
      <button
        type="button"
        aria-label={t("Provider updates")}
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onClick={onOpen}
        className="flex min-w-0 flex-1 items-center gap-1 rounded-sm text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
      >
        <ArrowUpCircle
          aria-hidden="true"
          className="size-3 shrink-0 text-warning"
        />
        <span className="min-w-0 truncate">
          {t("{providers} available", {
            providers: providers
              .map((provider) =>
                t("{name} {version}", {
                  name: provider.display_name,
                  version: provider.latest_version ?? t("update"),
                }),
              )
              .join(", "),
          })}
        </span>
      </button>
      <button
        type="button"
        aria-label={t("Dismiss provider update")}
        title={t("Dismiss provider update")}
        onClick={() => setVisible(false)}
        className="shrink-0 rounded-sm p-0.5 text-muted-foreground hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
      >
        <X aria-hidden="true" className="size-3" />
      </button>
    </div>
  );
}
