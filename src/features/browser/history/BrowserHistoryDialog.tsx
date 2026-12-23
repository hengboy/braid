import type { BrowserVisitEntry } from "@braid/protocol-ts";
import { Clock, Globe, RotateCcw, Search, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";

const HISTORY_SEARCH_DEBOUNCE_MS = 80;
const HISTORY_LIST_LIMIT = 100;

export type BrowserHistoryDialogProps = {
  open: boolean;
  spaceId: string | null;
  onClose: () => void;
  onNavigate: (url: string) => void;
  onListVisits: (
    spaceId: string,
    options?: { query?: string; limit?: number },
  ) => Promise<BrowserVisitEntry[]>;
  onDeleteVisit: (spaceId: string, visitId: string) => Promise<void>;
  onClearVisits: (
    spaceId: string,
    sinceMs?: number | null,
  ) => Promise<BrowserVisitEntry[]>;
  onRestoreVisits: (
    spaceId: string,
    visits: BrowserVisitEntry[],
  ) => Promise<BrowserVisitEntry[]>;
};

type VisitGroup = {
  key: string;
  label: string;
  entries: BrowserVisitEntry[];
};

function startOfLocalDay(reference: Date): number {
  return new Date(
    reference.getFullYear(),
    reference.getMonth(),
    reference.getDate(),
  ).getTime();
}

function formatVisitTime(timestampMs: number): string {
  const date = new Date(timestampMs);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  return date.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatDateHeading(date: Date, now: Date): string {
  return date.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year: date.getFullYear() === now.getFullYear() ? undefined : "numeric",
  });
}

function VisitFavicon({ url }: { url?: string | null }) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  if (url && failedUrl !== url) {
    return (
      <img
        src={url}
        alt=""
        aria-hidden="true"
        className="size-4 shrink-0 rounded-xs object-contain"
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

/**
 * Searchable space-scoped browsing history overlay with day grouping, single-entry
 * deletion, time-range clearing (Last hour / Today / All time) and one-click Undo.
 */
export function BrowserHistoryDialog({
  open,
  spaceId,
  onClose,
  onNavigate,
  onListVisits,
  onDeleteVisit,
  onClearVisits,
  onRestoreVisits,
}: BrowserHistoryDialogProps) {
  const t = useT();
  const [query, setQuery] = useState("");
  const [visits, setVisits] = useState<BrowserVisitEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [undoVisits, setUndoVisits] = useState<BrowserVisitEntry[] | null>(
    null,
  );
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const requestSeqRef = useRef(0);

  useEscapeDismiss(open, onClose);

  const loadVisits = useCallback(
    async (targetSpaceId: string, searchQuery: string) => {
      const sequence = ++requestSeqRef.current;
      setLoading(true);
      try {
        const trimmed = searchQuery.trim();
        const rows = await onListVisits(targetSpaceId, {
          query: trimmed.length > 0 ? trimmed : undefined,
          limit: HISTORY_LIST_LIMIT,
        });
        if (requestSeqRef.current === sequence) {
          setVisits(rows);
        }
      } catch {
        if (requestSeqRef.current === sequence) {
          setVisits([]);
        }
      } finally {
        if (requestSeqRef.current === sequence) {
          setLoading(false);
        }
      }
    },
    [onListVisits],
  );

  // Reset search and undo bar when reopening, and focus the search input.
  useEffect(() => {
    if (!open) {
      setQuery("");
      setUndoVisits(null);
      return;
    }
    const timer = window.setTimeout(() => {
      searchInputRef.current?.focus();
    }, 0);
    return () => {
      window.clearTimeout(timer);
    };
  }, [open]);

  // Load visits when open or when the search query changes.
  useEffect(() => {
    if (!open || !spaceId) {
      return;
    }
    const delay = query.length === 0 ? 0 : HISTORY_SEARCH_DEBOUNCE_MS;
    const timer = window.setTimeout(() => {
      void loadVisits(spaceId, query);
    }, delay);
    return () => {
      window.clearTimeout(timer);
    };
  }, [loadVisits, open, query, spaceId]);

  const groups = useMemo<VisitGroup[]>(() => {
    const now = new Date();
    const todayStart = startOfLocalDay(now);
    const yesterdayStart = todayStart - 24 * 60 * 60 * 1000;
    const sorted = [...visits].sort(
      (left, right) => right.last_visited_at - left.last_visited_at,
    );
    const byKey = new Map<string, VisitGroup>();

    for (const entry of sorted) {
      const ts = entry.last_visited_at;
      let key: string;
      let label: string;
      if (ts >= todayStart) {
        key = "today";
        label = t("Today");
      } else if (ts >= yesterdayStart) {
        key = "yesterday";
        label = t("Yesterday");
      } else {
        const date = new Date(ts);
        key = `${date.getFullYear()}-${date.getMonth() + 1}-${date.getDate()}`;
        label = formatDateHeading(date, now);
      }
      const existing = byKey.get(key);
      if (existing) {
        existing.entries.push(entry);
      } else {
        byKey.set(key, { key, label, entries: [entry] });
      }
    }
    return Array.from(byKey.values());
  }, [t, visits]);

  const handleDelete = async (visitId: string) => {
    if (!spaceId) {
      return;
    }
    setVisits((current) =>
      current.filter((entry) => entry.visit_id !== visitId),
    );
    try {
      await onDeleteVisit(spaceId, visitId);
    } catch {
      void loadVisits(spaceId, query);
    }
  };

  const handleClear = async (range: "hour" | "today" | "all") => {
    if (!spaceId || busy) {
      return;
    }
    const now = new Date();
    const sinceMs =
      range === "hour"
        ? now.getTime() - 60 * 60 * 1000
        : range === "today"
          ? startOfLocalDay(now)
          : null;
    setBusy(true);
    try {
      const deleted = await onClearVisits(spaceId, sinceMs);
      if (deleted.length > 0) {
        setUndoVisits(deleted);
        const deletedIds = new Set(deleted.map((entry) => entry.visit_id));
        setVisits((current) =>
          current.filter((entry) => !deletedIds.has(entry.visit_id)),
        );
      }
    } catch {
      // Keep current list visible on transient error.
    } finally {
      setBusy(false);
    }
  };

  const handleUndo = async () => {
    if (!spaceId || !undoVisits || undoVisits.length === 0 || busy) {
      return;
    }
    const toRestore = undoVisits;
    setBusy(true);
    try {
      await onRestoreVisits(spaceId, toRestore);
      setUndoVisits(null);
      await loadVisits(spaceId, query);
    } catch {
      // Keep undo bar available so the user can retry.
    } finally {
      setBusy(false);
    }
  };

  if (!open) {
    return null;
  }

  return (
    <>
      <div
        aria-hidden="true"
        className="absolute inset-0 z-30 bg-scrim/40"
        onClick={onClose}
      />
      <div
        role="dialog"
        aria-label={t("History")}
        data-testid="browser-history-dialog"
        className="absolute inset-y-0 right-0 z-40 flex w-[min(420px,96%)] flex-col border-l border-border-strong bg-surface-raised shadow-2xl"
      >
        <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
          <Clock aria-hidden="true" className="size-4 text-muted-foreground" />
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
            {t("History")}
          </h2>
          <button
            type="button"
            aria-label={t("Close history")}
            title={t("Close history")}
            onClick={onClose}
            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </header>

        <div className="flex shrink-0 flex-col gap-2 border-b border-border px-3 py-2">
          <div className="flex items-center gap-1.5 rounded-md border border-border bg-surface px-2 py-1 focus-within:border-accent/70 focus-within:ring-2 focus-within:ring-accent/15">
            <Search
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <input
              ref={searchInputRef}
              aria-label={t("Search history")}
              placeholder={t("Search history")}
              value={query}
              spellCheck={false}
              autoComplete="off"
              className="h-5 min-w-0 flex-1 bg-transparent text-xs text-foreground outline-none placeholder:text-muted-foreground"
              onChange={(event) => setQuery(event.target.value)}
            />
            {query.length > 0 ? (
              <button
                type="button"
                aria-label={t("Clear search")}
                onClick={() => setQuery("")}
                className="inline-flex size-4 items-center justify-center rounded-sm text-muted-foreground hover:text-foreground"
              >
                <X aria-hidden="true" className="size-3" />
              </button>
            ) : null}
          </div>

          <fieldset
            aria-label={t("Clear history")}
            className="m-0 flex flex-wrap items-center gap-1.5 border-0 p-0 text-[11px]"
          >
            <legend className="sr-only">{t("Clear history")}</legend>
            <span className="inline-flex items-center gap-1 text-muted-foreground">
              <Trash2 aria-hidden="true" className="size-3" />
              {t("Clear history")}:
            </span>
            <Button
              size="sm"
              variant="outline"
              disabled={busy || !spaceId}
              onClick={() => void handleClear("hour")}
              className="h-6 px-2 text-[11px]"
            >
              {t("Last hour")}
            </Button>
            <Button
              size="sm"
              variant="outline"
              disabled={busy || !spaceId}
              onClick={() => void handleClear("today")}
              className="h-6 px-2 text-[11px]"
            >
              {t("Today")}
            </Button>
            <Button
              size="sm"
              variant="outline"
              disabled={busy || !spaceId}
              onClick={() => void handleClear("all")}
              className="h-6 px-2 text-[11px]"
            >
              {t("All time")}
            </Button>
          </fieldset>
        </div>

        {undoVisits && undoVisits.length > 0 ? (
          <div
            role="status"
            data-testid="browser-history-undo"
            className="flex shrink-0 items-center justify-between gap-2 border-b border-border bg-accent/10 px-3 py-1.5 text-xs text-foreground"
          >
            <span className="min-w-0 truncate">
              {t("Cleared {count} history items", {
                count: undoVisits.length,
              })}
            </span>
            <Button
              size="sm"
              variant="secondary"
              disabled={busy}
              onClick={() => void handleUndo()}
              className="h-6 shrink-0 gap-1 px-2 text-[11px]"
            >
              <RotateCcw aria-hidden="true" className="size-3" />
              {t("Undo")}
            </Button>
          </div>
        ) : null}

        <div className="chat-code-scroll flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
          {loading && visits.length === 0 ? (
            <div className="flex items-center justify-center py-8 text-xs text-muted-foreground">
              <Spinner size="md" className="mr-2" />
            </div>
          ) : groups.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-xs text-muted-foreground">
              {query.trim().length > 0
                ? t("No matching history")
                : t("No history yet")}
            </p>
          ) : (
            groups.map((group) => (
              <section key={group.key} className="flex flex-col gap-1">
                <h3 className="px-1 text-[11px] font-semibold tracking-wide text-muted-foreground">
                  {group.label}
                </h3>
                <div className="flex flex-col gap-0.5">
                  {group.entries.map((entry) => {
                    const displayTitle = entry.title?.trim() || entry.url;
                    return (
                      <div
                        key={entry.visit_id}
                        className="group/visit flex items-center gap-1 rounded-md border border-transparent bg-surface/60 transition-colors hover:border-border hover:bg-surface"
                      >
                        <button
                          type="button"
                          className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left"
                          onClick={() => {
                            onNavigate(entry.url);
                            onClose();
                          }}
                        >
                          <VisitFavicon url={entry.favicon_url} />
                          <div className="min-w-0 flex-1">
                            <p className="truncate text-xs font-medium text-foreground">
                              {displayTitle}
                            </p>
                            <p className="truncate font-mono text-[10px] text-muted-foreground">
                              {entry.url}
                            </p>
                          </div>
                          <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                            {formatVisitTime(entry.last_visited_at)}
                          </span>
                        </button>
                        <button
                          type="button"
                          aria-label={t("Remove from history")}
                          title={t("Remove from history")}
                          onClick={() => void handleDelete(entry.visit_id)}
                          className="mr-1 inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-muted-foreground opacity-60 transition-colors hover:bg-surface-muted hover:text-foreground group-hover/visit:opacity-100"
                        >
                          <X aria-hidden="true" className="size-3" />
                        </button>
                      </div>
                    );
                  })}
                </div>
              </section>
            ))
          )}
        </div>
      </div>
    </>
  );
}
