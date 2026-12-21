import { Globe, ShieldCheck } from "lucide-react";
import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { normalizeBrowserAddress } from "./BrowserToolbar";

/** One other human tab offered as a quick link from the start page. */
export type BrowserStartPageQuickLink = {
  sessionId: string;
  label: string;
  url: string;
};

export type BrowserStartPageProps = {
  onNavigate: (url: string) => void;
  quickLinks: BrowserStartPageQuickLink[];
  onOpenSession: (sessionId: string) => void;
};

/**
 * Lightweight start page overlay shown over the canvas while the active
 * session sits on an empty/about:blank page and no navigation is in flight.
 */
export function BrowserStartPage({
  onNavigate,
  quickLinks,
  onOpenSession,
}: BrowserStartPageProps) {
  const t = useT();
  const [address, setAddress] = useState("");

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const target = normalizeBrowserAddress(address);
    if (!target) {
      return;
    }
    onNavigate(target);
    setAddress("");
  };

  return (
    <div
      data-testid="browser-start-page"
      className="absolute inset-0 z-10 flex items-center justify-center overflow-auto bg-surface/95 p-4 backdrop-blur-sm"
    >
      <div className="flex w-full max-w-lg flex-col gap-4 rounded-card border border-border-strong bg-surface-raised/95 p-5 shadow-2xl">
        <div className="flex items-start gap-3">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-accent/15 text-accent">
            <Globe aria-hidden="true" className="size-4" />
          </span>
          <div className="min-w-0">
            <h2 className="text-sm font-semibold text-foreground">
              {t("New Tab")}
            </h2>
            <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
              {t(
                "Pages you open here stay in this project's isolated browser space.",
              )}
            </p>
          </div>
        </div>

        <form onSubmit={submit} className="flex min-w-0 items-center gap-2">
          <input
            aria-label={t("Start page address")}
            placeholder={t("Search or enter URL")}
            value={address}
            spellCheck={false}
            autoComplete="off"
            className="h-8 min-w-0 flex-1 rounded-md border border-border bg-surface px-2.5 font-mono text-xs text-foreground outline-none placeholder:text-muted-foreground focus:border-accent/70 focus:ring-2 focus:ring-accent/15"
            onChange={(event) => setAddress(event.target.value)}
          />
          <Button type="submit" size="sm" className="h-8 shrink-0">
            {t("Open address")}
          </Button>
        </form>

        {quickLinks.length > 0 ? (
          <div className="flex flex-col gap-1.5">
            <h3 className="text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
              {t("Other human tabs in this space")}
            </h3>
            <ul className="flex flex-col gap-1">
              {quickLinks.map((link) => (
                <li key={link.sessionId}>
                  <button
                    type="button"
                    onClick={() => onOpenSession(link.sessionId)}
                    className="flex w-full min-w-0 items-center gap-2 rounded-md border border-border bg-surface/70 px-2.5 py-1.5 text-left text-xs transition-colors hover:border-border-strong hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    <Globe
                      aria-hidden="true"
                      className="size-3.5 shrink-0 text-muted-foreground"
                    />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium text-foreground">
                        {link.label}
                      </span>
                      <span className="block truncate font-mono text-[11px] text-muted-foreground">
                        {link.url}
                      </span>
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ) : null}

        <p className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
          <ShieldCheck
            aria-hidden="true"
            className="size-3.5 shrink-0 text-success"
          />
          {t("Braid never shares sign-in state between projects.")}
        </p>
      </div>
    </div>
  );
}
