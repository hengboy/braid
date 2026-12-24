import type { BrowserSession, BrowserVisitEntry } from "@braid/protocol-ts";
import {
  ArrowRight,
  Globe,
  Lock,
  Search,
  ShieldAlert,
  SlidersHorizontal,
  X,
} from "lucide-react";
import {
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { isBlankBrowserUrl } from "@/lib/url";
import { cn } from "@/lib/utils";

const LOADING_DELAY_MS = 200;
const LOADING_STEP_MS = 180;
const LOADING_FADEOUT_MS = 220;
const SUGGESTIONS_DEBOUNCE_MS = 80;
const NARROW_OMNIBOX_PX = 220;
const MAX_VISIT_SUGGESTIONS = 8;

export type FormattedUnfocusedUrl = {
  origin: string;
  rest: string;
  secure: boolean;
  insecure: boolean;
  loopback: boolean;
  scheme: "https" | "http" | "other";
};

function isLoopbackHostname(hostname: string): boolean {
  const normalized = hostname.toLowerCase();
  return (
    normalized === "localhost" ||
    normalized === "127.0.0.1" ||
    normalized === "[::1]" ||
    normalized === "::1"
  );
}

/**
 * Formats a URL for Orca-style unfocused omnibox display: hides `https://` and
 * loopback `http://`, keeps `http://` visible with an insecure warning for
 * non-loopback hosts, and separates the highlighted origin from the path.
 */
export function formatUnfocusedUrl(url: string): FormattedUnfocusedUrl {
  const trimmed = url.trim();
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "https:" || parsed.protocol === "http:") {
      const rawRest = `${parsed.pathname}${parsed.search}${parsed.hash}`;
      const rest = rawRest === "/" ? "" : rawRest;
      if (parsed.protocol === "https:") {
        return {
          origin: parsed.host,
          rest,
          secure: true,
          insecure: false,
          loopback: isLoopbackHostname(parsed.hostname),
          scheme: "https",
        };
      }
      const loopback = isLoopbackHostname(parsed.hostname);
      return {
        origin: loopback ? parsed.host : parsed.origin,
        rest,
        secure: false,
        insecure: !loopback,
        loopback,
        scheme: "http",
      };
    }
  } catch {
    // Non-URL input falls through as one muted segment.
  }
  return {
    origin: trimmed,
    rest: "",
    secure: false,
    insecure: false,
    loopback: false,
    scheme: "other",
  };
}

/** Returns true when raw omnibox input resolves directly to a URL rather than a search query. */
export function isDirectUrlInput(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) {
    return false;
  }
  if (
    /^(https?|about|file|chrome|data|view-source):/i.test(trimmed) ||
    /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(trimmed)
  ) {
    return true;
  }
  if (
    /^(localhost|127\.0\.0\.1|\[::1\]|0\.0\.0\.0)(:\d+)?(\/.*)?$/i.test(trimmed)
  ) {
    return true;
  }
  return (
    !/\s/.test(trimmed) && (trimmed.includes(".") || trimmed.includes(":"))
  );
}

export function normalizeBrowserAddress(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  if (
    /^(https?|about|file|chrome|data|view-source):/i.test(trimmed) ||
    /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(trimmed)
  ) {
    return trimmed;
  }
  if (
    /^(localhost|127\.0\.0\.1|\[::1\]|0\.0\.0\.0)(:\d+)?(\/.*)?$/i.test(trimmed)
  ) {
    return `http://${trimmed}`;
  }
  if (!/\s/.test(trimmed) && (trimmed.includes(".") || trimmed.includes(":"))) {
    return `https://${trimmed}`;
  }
  return `https://www.google.com/search?q=${encodeURIComponent(trimmed)}`;
}

function sessionDisplayTitle(session: BrowserSession): string {
  const title = session.title?.trim();
  if (title && title.toLowerCase() !== "about:blank") {
    return title;
  }
  try {
    const parsed = new URL(session.url);
    return parsed.hostname || session.url;
  } catch {
    return session.url;
  }
}

function compactUrl(url: string): string {
  const formatted = formatUnfocusedUrl(url);
  return `${formatted.origin}${formatted.rest}`;
}

function SuggestionFavicon({ url }: { url?: string | null }) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  if (url && failedUrl !== url) {
    return (
      <img
        src={url}
        alt=""
        aria-hidden="true"
        className="size-3.5 shrink-0 rounded-xs object-contain"
        onError={() => setFailedUrl(url)}
      />
    );
  }
  return (
    <Globe
      aria-hidden="true"
      className="size-3.5 shrink-0 text-muted-foreground"
    />
  );
}

type OmniboxSuggestion =
  | {
      kind: "primary";
      id: string;
      url: string;
      label: string;
      isSearch: boolean;
    }
  | {
      kind: "tab";
      id: string;
      sessionId: string;
      title: string;
      url: string;
      faviconUrl: string | null;
    }
  | {
      kind: "visit";
      id: string;
      visitId: string;
      title: string;
      url: string;
      faviconUrl: string | null;
    };

export type BrowserOmniboxProps = {
  sessionUrl: string;
  loading?: boolean;
  addressInputRef: RefObject<HTMLInputElement | null>;
  sessions?: BrowserSession[];
  activeSessionId?: string | null;
  onNavigate: (url: string) => void;
  onActivateSession?: (sessionId: string) => void;
  onListVisits?: (query: string, limit: number) => Promise<BrowserVisitEntry[]>;
  onDeleteVisit?: (visitId: string) => Promise<void>;
  onOpenSiteControls?: () => void;
  siteControlsOpen?: boolean;
};

/**
 * Orca-style omnibox with origin-highlighted unfocused display, delayed 2px
 * bottom loading progress line, live history + open-tab suggestions dropdown,
 * and narrow-container focus expansion.
 */
export function BrowserOmnibox({
  sessionUrl,
  loading = false,
  addressInputRef,
  sessions = [],
  activeSessionId = null,
  onNavigate,
  onActivateSession,
  onListVisits,
  onDeleteVisit,
  onOpenSiteControls,
  siteControlsOpen = false,
}: BrowserOmniboxProps) {
  const t = useT();
  const [address, setAddress] = useState(sessionUrl ?? "");
  const [editing, setEditing] = useState(false);
  const [visits, setVisits] = useState<BrowserVisitEntry[]>([]);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [narrow, setNarrow] = useState(false);
  const [progressBar, setProgressBar] = useState<{
    visible: boolean;
    percent: number;
    fading: boolean;
  }>({ visible: false, percent: 0, fading: false });

  const anchorRef = useRef<HTMLDivElement | null>(null);
  const localInputRef = useRef<HTMLInputElement | null>(null);
  const selectTimerRef = useRef<number | null>(null);
  const visitSeqRef = useRef(0);
  const barVisibleRef = useRef(false);
  barVisibleRef.current = progressBar.visible;

  useEffect(() => {
    if (!editing) {
      setAddress(sessionUrl ?? "");
    }
  }, [editing, sessionUrl]);

  useEffect(() => {
    return () => {
      if (selectTimerRef.current !== null) {
        window.clearTimeout(selectTimerRef.current);
        selectTimerRef.current = null;
      }
    };
  }, []);

  // Measure the omnibox slot to expand as an overlay when narrow (< 220px).
  useEffect(() => {
    const node = anchorRef.current;
    if (!node) {
      return;
    }
    const updateWidth = (width: number) => {
      setNarrow(width > 0 && width < NARROW_OMNIBOX_PX);
    };
    updateWidth(node.getBoundingClientRect().width);
    if (typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (entry) {
        updateWidth(entry.contentRect.width);
      }
    });
    observer.observe(node);
    return () => {
      observer.disconnect();
    };
  }, []);

  // Delayed 2px bottom loading progress bar (only appears if loading > 200ms).
  useEffect(() => {
    let delayTimer: number | null = null;
    let stepTimer: number | null = null;
    let fadeTimer: number | null = null;

    if (loading) {
      delayTimer = window.setTimeout(() => {
        setProgressBar({ visible: true, percent: 18, fading: false });
        stepTimer = window.setInterval(() => {
          setProgressBar((current) => {
            if (!current.visible || current.fading) {
              return current;
            }
            const next = Math.min(
              88,
              current.percent + (90 - current.percent) * 0.22,
            );
            return { ...current, percent: next };
          });
        }, LOADING_STEP_MS);
      }, LOADING_DELAY_MS);
    } else if (barVisibleRef.current) {
      setProgressBar({ visible: true, percent: 100, fading: true });
      fadeTimer = window.setTimeout(() => {
        setProgressBar({ visible: false, percent: 0, fading: false });
      }, LOADING_FADEOUT_MS);
    }

    return () => {
      if (delayTimer !== null) {
        window.clearTimeout(delayTimer);
      }
      if (stepTimer !== null) {
        window.clearInterval(stepTimer);
      }
      if (fadeTimer !== null) {
        window.clearTimeout(fadeTimer);
      }
    };
  }, [loading]);

  // Fetch debounced visit suggestions while editing.
  useEffect(() => {
    if (!editing || !onListVisits) {
      if (!editing) {
        setVisits([]);
      }
      return;
    }
    const sequence = ++visitSeqRef.current;
    const query = address.trim();
    const timer = window.setTimeout(() => {
      void onListVisits(query, MAX_VISIT_SUGGESTIONS)
        .then((rows) => {
          if (visitSeqRef.current === sequence) {
            setVisits(rows);
          }
        })
        .catch(() => {
          if (visitSeqRef.current === sequence) {
            setVisits([]);
          }
        });
    }, SUGGESTIONS_DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [address, editing, onListVisits]);

  const suggestions = useMemo<OmniboxSuggestion[]>(() => {
    if (!editing) {
      return [];
    }
    const items: OmniboxSuggestion[] = [];
    const trimmed = address.trim();
    const lower = trimmed.toLowerCase();

    if (trimmed.length > 0) {
      const normalized = normalizeBrowserAddress(trimmed);
      if (normalized) {
        const direct = isDirectUrlInput(trimmed);
        items.push({
          kind: "primary",
          id: "primary",
          url: normalized,
          label: direct ? normalized : trimmed,
          isSearch: !direct,
        });
      }
    }

    const matchingTabs = sessions
      .filter((session) => {
        if (
          session.session_id === activeSessionId ||
          session.status === "closed" ||
          isBlankBrowserUrl(session.url)
        ) {
          return false;
        }
        if (lower.length === 0) {
          return true;
        }
        return (
          session.title.toLowerCase().includes(lower) ||
          session.url.toLowerCase().includes(lower)
        );
      })
      .slice(0, lower.length > 0 ? 4 : 3);

    for (const session of matchingTabs) {
      items.push({
        kind: "tab",
        id: `tab:${session.session_id}`,
        sessionId: session.session_id,
        title: sessionDisplayTitle(session),
        url: session.url,
        faviconUrl: session.favicon_url ?? null,
      });
    }

    for (const visit of visits.slice(0, MAX_VISIT_SUGGESTIONS)) {
      items.push({
        kind: "visit",
        id: `visit:${visit.visit_id}`,
        visitId: visit.visit_id,
        title: visit.title?.trim() || compactUrl(visit.url),
        url: visit.url,
        faviconUrl: visit.favicon_url ?? null,
      });
    }

    return items;
  }, [activeSessionId, address, editing, sessions, visits]);

  const safeSelectedIndex =
    suggestions.length === 0
      ? 0
      : Math.min(selectedIndex, suggestions.length - 1);

  const cancelEditing = useCallback(() => {
    if (selectTimerRef.current !== null) {
      window.clearTimeout(selectTimerRef.current);
      selectTimerRef.current = null;
    }
    setEditing(false);
    setAddress(sessionUrl ?? "");
    localInputRef.current?.blur();
  }, [sessionUrl]);

  useEscapeDismiss(editing, cancelEditing);

  const setInputRef = (node: HTMLInputElement | null) => {
    localInputRef.current = node;
    addressInputRef.current = node;
  };

  const commitSuggestion = (item: OmniboxSuggestion) => {
    if (selectTimerRef.current !== null) {
      window.clearTimeout(selectTimerRef.current);
      selectTimerRef.current = null;
    }
    setEditing(false);
    localInputRef.current?.blur();
    if (item.kind === "tab") {
      setAddress(item.url);
      onActivateSession?.(item.sessionId);
      return;
    }
    setAddress(item.url);
    onNavigate(item.url);
  };

  const submitAddress = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const activeItem = suggestions[safeSelectedIndex];
    if (activeItem && activeItem.kind !== "primary") {
      commitSuggestion(activeItem);
      return;
    }
    const target = normalizeBrowserAddress(address);
    if (!target) {
      return;
    }
    onNavigate(target);
    setEditing(false);
    localInputRef.current?.blur();
  };

  const handleInputKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (suggestions.length === 0) {
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setSelectedIndex(
        safeSelectedIndex < suggestions.length - 1 ? safeSelectedIndex + 1 : 0,
      );
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      setSelectedIndex(
        safeSelectedIndex > 0 ? safeSelectedIndex - 1 : suggestions.length - 1,
      );
    }
  };

  const handleRemoveVisit = (visitId: string) => {
    setVisits((current) =>
      current.filter((visit) => visit.visit_id !== visitId),
    );
    if (onDeleteVisit) {
      void onDeleteVisit(visitId).catch(() => {});
    }
  };

  const formatted = formatUnfocusedUrl(sessionUrl ?? "");
  const expandedOverlay = editing && narrow;
  const showDropdown = editing && suggestions.length > 0;

  return (
    <div ref={anchorRef} className="min-w-0 flex-1">
      <form
        onSubmit={submitAddress}
        data-testid="browser-omnibox"
        data-omnibox-expanded={expandedOverlay ? "true" : "false"}
        className={cn(
          "flex min-w-0 items-center gap-1.5 rounded-full border border-border bg-surface-raised/80 py-1 pr-2 pl-2 shadow-xs transition-colors focus-within:border-accent/70 focus-within:ring-2 focus-within:ring-accent/15",
          expandedOverlay
            ? "absolute inset-x-0 top-0 z-50 bg-surface-raised shadow-lg"
            : "relative w-full",
        )}
      >
        {onOpenSiteControls ? (
          <button
            type="button"
            data-testid="browser-site-controls"
            aria-label={t("Site and isolation policy")}
            title={t("Site and isolation policy")}
            aria-haspopup="dialog"
            aria-expanded={siteControlsOpen}
            onMouseDown={(event) => event.preventDefault()}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              onOpenSiteControls();
            }}
            className={cn(
              "inline-flex size-5 shrink-0 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
              siteControlsOpen && "bg-surface-muted text-foreground",
            )}
          >
            <SlidersHorizontal aria-hidden="true" className="size-3.5" />
          </button>
        ) : formatted.secure ? (
          <Lock
            aria-label="Secure connection"
            className="size-3.5 shrink-0 text-success"
          />
        ) : formatted.insecure ? (
          <ShieldAlert
            aria-label="Not secure"
            className="size-3.5 shrink-0 text-warning"
          />
        ) : (
          <Globe
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        )}
        <div className="relative min-w-0 flex-1">
          {!editing ? (
            <div
              aria-hidden="true"
              data-testid="browser-omnibox-display"
              className="pointer-events-none absolute inset-0 flex items-center truncate text-xs"
            >
              <span className="shrink-0 font-semibold text-foreground">
                {formatted.origin}
              </span>
              {formatted.rest ? (
                <span className="truncate text-muted-foreground">
                  {formatted.rest}
                </span>
              ) : null}
            </div>
          ) : null}
          <input
            ref={setInputRef}
            aria-label="Address bar"
            placeholder={t("Search or enter URL")}
            value={address}
            spellCheck={false}
            autoComplete="off"
            className={cn(
              "h-5 w-full min-w-0 bg-transparent font-mono text-xs text-foreground outline-none placeholder:text-muted-foreground",
              !editing && "text-transparent caret-transparent",
            )}
            onChange={(event) => {
              setAddress(event.target.value);
              setSelectedIndex(0);
            }}
            onKeyDown={handleInputKeyDown}
            onFocus={(event) => {
              setEditing(true);
              const node = event.currentTarget;
              if (selectTimerRef.current !== null) {
                window.clearTimeout(selectTimerRef.current);
              }
              selectTimerRef.current = window.setTimeout(() => {
                selectTimerRef.current = null;
                if (document.activeElement === node) {
                  node.select();
                }
              }, 0);
            }}
            onBlur={() => {
              if (selectTimerRef.current !== null) {
                window.clearTimeout(selectTimerRef.current);
                selectTimerRef.current = null;
              }
              setEditing(false);
              setAddress(sessionUrl ?? "");
            }}
          />
        </div>

        {progressBar.visible ? (
          <div
            role="progressbar"
            aria-label={t("Page loading")}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(progressBar.percent)}
            data-testid="browser-omnibox-progress"
            className="pointer-events-none absolute inset-x-2 bottom-0 h-[2px] overflow-hidden rounded-full"
          >
            <div
              className="h-full bg-accent transition-[width,opacity] duration-200 ease-out motion-reduce:transition-none"
              style={{
                width: `${progressBar.percent}%`,
                opacity: progressBar.fading ? 0 : 1,
              }}
            />
          </div>
        ) : null}

        {showDropdown ? (
          <div
            role="listbox"
            aria-label={t("Address suggestions")}
            data-testid="browser-omnibox-suggestions"
            onMouseDown={(event) => event.preventDefault()}
            className="absolute inset-x-0 top-full z-50 mt-1 flex max-h-72 flex-col gap-0.5 overflow-y-auto rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl"
          >
            {suggestions.map((item, index) => {
              const selected = index === safeSelectedIndex;
              return (
                <div
                  key={item.id}
                  role="option"
                  tabIndex={-1}
                  aria-selected={selected}
                  className={cn(
                    "group/suggestion flex items-center gap-1 rounded-sm transition-colors",
                    selected
                      ? "bg-surface-muted text-foreground"
                      : "text-muted-foreground hover:bg-surface-muted/70 hover:text-foreground",
                  )}
                  onMouseEnter={() => setSelectedIndex(index)}
                >
                  <button
                    type="button"
                    tabIndex={-1}
                    className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left"
                    onClick={() => commitSuggestion(item)}
                  >
                    {item.kind === "primary" ? (
                      item.isSearch ? (
                        <Search
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-accent"
                        />
                      ) : (
                        <Globe
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-accent"
                        />
                      )
                    ) : (
                      <SuggestionFavicon url={item.faviconUrl} />
                    )}

                    <span className="min-w-0 flex-1 truncate font-medium text-foreground">
                      {item.kind === "primary" ? item.label : item.title}
                    </span>

                    {item.kind === "primary" ? (
                      <span className="shrink-0 text-[10px] text-muted-foreground">
                        {item.isSearch ? t("Search") : t("Go to URL")}
                      </span>
                    ) : item.kind === "tab" ? (
                      <>
                        <span className="hidden max-w-40 truncate font-mono text-[10px] text-muted-foreground @sm:inline">
                          {compactUrl(item.url)}
                        </span>
                        <span className="inline-flex shrink-0 items-center gap-0.5 rounded-sm bg-accent/15 px-1.5 py-0.5 text-[10px] font-medium text-accent">
                          <ArrowRight aria-hidden="true" className="size-2.5" />
                          {t("Switch to tab")}
                        </span>
                      </>
                    ) : (
                      <span className="max-w-44 truncate font-mono text-[10px] text-muted-foreground">
                        {compactUrl(item.url)}
                      </span>
                    )}
                  </button>

                  {item.kind === "visit" && onDeleteVisit ? (
                    <button
                      type="button"
                      tabIndex={-1}
                      aria-label={t("Remove from history")}
                      title={t("Remove from history")}
                      className="mr-1 inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground opacity-60 transition-colors hover:bg-surface hover:text-foreground group-hover/suggestion:opacity-100"
                      onClick={(event) => {
                        event.stopPropagation();
                        handleRemoveVisit(item.visitId);
                      }}
                    >
                      <X aria-hidden="true" className="size-3" />
                    </button>
                  ) : null}
                </div>
              );
            })}
          </div>
        ) : null}
      </form>
    </div>
  );
}
