import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread, ThreadSearchResult } from "@braid/protocol-ts";
import { Folder, MessageSquare, Search, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";
import { projectLabel } from "@/lib/projects";
import { cn } from "@/lib/utils";
import { formatRelativeActivity } from "./ThreadRow";
import { ScratchProjectIcon } from "./thread-card-meta";
import { threadDisplayTitle } from "./thread-sections";
import {
  type HostThreadSearchResult,
  type ThreadSearchHostSource,
  type ThreadSearchHttp,
  useThreadSearch,
} from "./useThreadSearch";

const RECENT_LIMIT = 50;

export type ThreadSearchDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Active host HTTP surface; a missing search route falls back to loaded rows. */
  http: ThreadSearchHttp;
  /** Every thread row the client already holds, archived included. */
  loadedThreads: Thread[];
  /** Restricts the host query; an empty list searches every project. */
  projectIds?: string[];
  /** Visible projects, used to label each result's project. */
  projects: Project[];
  /** Label of the hidden No Project space. */
  noProjectLabel?: string;
  /** Connected hosts to search in parallel, each tagged with its host label. */
  hostSources?: readonly ThreadSearchHostSource[];
  /** Opens the chosen thread; the dialog closes before this runs. */
  onSelect: (result: ThreadSearchResult, hostId?: string) => void;
};

/** One search row in the shape the host search and the recent list share. */
function recentResult(thread: Thread): HostThreadSearchResult {
  return {
    thread_id: thread.thread_id,
    project_id: thread.project_id,
    title: thread.title,
    match_kind: "title",
    archived_at: thread.archived_at ?? null,
    updated_at: thread.updated_at,
  };
}

/**
 * Modal conversation search. The field debounces into the bounded host search,
 * arrows move the highlight, Enter opens the highlighted row and Escape first
 * clears an active query before closing. With no query the list shows recent
 * conversations so the surface is useful as a switchboard, not only a search.
 */
export function ThreadSearchDialog({
  open,
  onOpenChange,
  http,
  loadedThreads,
  projectIds,
  projects,
  noProjectLabel,
  hostSources,
  onSelect,
}: ThreadSearchDialogProps) {
  const t = useT();
  const multiHost = hostSources !== undefined;
  const search = useThreadSearch({
    http,
    loadedThreads,
    projectIds,
    hostSources,
  });
  const { clear, query, setQuery, setHighlightedIndex } = search;
  const inputRef = useRef<HTMLInputElement | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());

  // A closed dialog forgets its query so the next open starts clean.
  useEffect(() => {
    if (!open) {
      clear();
    }
  }, [clear, open]);

  // The dialog primitive may move focus after the mount pass; one deferred
  // focus keeps the field ready for typing in every open.
  useEffect(() => {
    if (!open) {
      return;
    }
    setNowMs(Date.now());
    const timer = window.setTimeout(() => inputRef.current?.focus(), 0);
    return () => window.clearTimeout(timer);
  }, [open]);

  const trimmed = query.trim();
  const active = trimmed.length > 0;

  const recent = useMemo<HostThreadSearchResult[]>(() => {
    if (hostSources !== undefined) {
      const rows: HostThreadSearchResult[] = [];
      for (const source of hostSources) {
        const seen = new Set<string>();
        for (const thread of source.loadedThreads) {
          if (thread.archived_at !== null && thread.archived_at !== undefined) {
            continue;
          }
          if (
            source.projectIds &&
            source.projectIds.length > 0 &&
            !source.projectIds.includes(thread.project_id)
          ) {
            continue;
          }
          if (seen.has(thread.thread_id)) {
            continue;
          }
          seen.add(thread.thread_id);
          rows.push({
            ...recentResult(thread),
            hostId: source.hostId,
            hostLabel: source.hostLabel,
          });
        }
      }
      return rows
        .sort((left, right) => right.updated_at - left.updated_at)
        .slice(0, RECENT_LIMIT);
    }
    const byId = new Map<string, HostThreadSearchResult>();
    for (const thread of loadedThreads) {
      if (thread.archived_at !== null && thread.archived_at !== undefined) {
        continue;
      }
      if (
        projectIds &&
        projectIds.length > 0 &&
        !projectIds.includes(thread.project_id)
      ) {
        continue;
      }
      if (!byId.has(thread.thread_id)) {
        byId.set(thread.thread_id, recentResult(thread));
      }
    }
    return [...byId.values()]
      .sort((left, right) => right.updated_at - left.updated_at)
      .slice(0, RECENT_LIMIT);
  }, [hostSources, loadedThreads, projectIds]);

  const projectsByHost = useMemo(() => {
    if (hostSources === undefined) {
      return null;
    }
    return new Map(
      hostSources.map((source) => [source.hostId, source.projects] as const),
    );
  }, [hostSources]);

  const rows: HostThreadSearchResult[] = active ? search.results : recent;
  const highlighted = active ? search.highlightedIndex : 0;
  const listLabel = active ? t("Search results") : t("Recent conversations");

  const submit = (row: HostThreadSearchResult | undefined) => {
    if (!row) {
      return;
    }
    onOpenChange(false);
    if (multiHost) {
      onSelect(row, row.hostId);
    } else {
      onSelect(row);
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={t("Search threads")}
      titleClassName="sr-only"
      bodyClassName="mt-0"
      className="top-[12%] w-[min(42rem,92vw)] translate-y-0 overflow-hidden p-0"
    >
      <div className="flex flex-col">
        <div className="flex items-center gap-2 border-b border-border px-3">
          <Search
            aria-hidden="true"
            className="size-4 shrink-0 text-muted-foreground"
          />
          <Input
            ref={inputRef}
            type="search"
            aria-label={t("Search threads")}
            placeholder={t("Search conversations…")}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                // An active query clears first; an empty one lets the dialog
                // primitive close the surface through its own handler.
                if (query) {
                  event.preventDefault();
                  event.stopPropagation();
                  clear();
                }
                return;
              }
              if (event.key === "ArrowDown") {
                if (!active) {
                  return;
                }
                event.preventDefault();
                search.moveHighlight(1);
              } else if (event.key === "ArrowUp") {
                if (!active) {
                  return;
                }
                event.preventDefault();
                search.moveHighlight(-1);
              } else if (event.key === "Enter") {
                const row = rows[highlighted];
                if (row) {
                  event.preventDefault();
                  submit(row);
                }
              }
            }}
            className="h-11 rounded-none border-0 bg-transparent px-0 hover:border-0 focus-visible:outline-none [&::-webkit-search-cancel-button]:appearance-none [&::-webkit-search-decoration]:appearance-none"
          />
          {query ? (
            <button
              type="button"
              aria-label={t("Clear search")}
              title={t("Clear search")}
              onClick={clear}
              className="inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <X aria-hidden="true" className="size-3.5" />
            </button>
          ) : (
            <kbd className="shrink-0 rounded border border-border px-1.5 py-0.5 text-[10px] text-muted-foreground">
              Esc
            </kbd>
          )}
        </div>
        <div
          role="listbox"
          aria-label={listLabel}
          className="flex max-h-[min(60vh,34rem)] flex-col gap-0.5 overflow-y-auto p-2"
        >
          {rows.map((row, index) => {
            const archived =
              row.archived_at !== null && row.archived_at !== undefined;
            const relative = formatRelativeActivity(row.updated_at, nowMs, t);
            const rowProjects =
              multiHost && row.hostId && projectsByHost
                ? (projectsByHost.get(row.hostId) ?? projects)
                : projects;
            return (
              <div
                key={`${row.hostId ?? ""}:${row.thread_id}`}
                role="option"
                tabIndex={0}
                data-thread-id={row.thread_id}
                data-host-id={row.hostId}
                data-match-kind={row.match_kind}
                data-archived={archived ? "true" : "false"}
                data-project-id={row.project_id}
                aria-selected={index === highlighted}
                onClick={() => submit(row)}
                onMouseEnter={() => setHighlightedIndex(index)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    submit(row);
                  }
                }}
                className={cn(
                  "flex cursor-default items-center gap-2 rounded-lg px-2.5 py-2 text-left transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  index === highlighted
                    ? "bg-surface-muted text-foreground"
                    : "text-muted-foreground hover:bg-surface-muted/60",
                )}
              >
                <MessageSquare
                  aria-hidden="true"
                  className="size-4 shrink-0 text-muted-foreground"
                />
                <span className="min-w-0 flex-1 truncate text-sm text-foreground">
                  {threadDisplayTitle(row.title, t)}
                </span>
                <span className="flex max-w-[45%] shrink-0 items-center gap-1 truncate text-xs text-muted-foreground">
                  {row.project_id === NO_PROJECT_ID ? (
                    <ScratchProjectIcon className="size-3.5" />
                  ) : (
                    <Folder aria-hidden="true" className="size-3.5 shrink-0" />
                  )}
                  <span className="truncate">
                    {projectLabel(row.project_id, rowProjects, noProjectLabel)}
                  </span>
                  {multiHost && row.hostLabel ? (
                    <span className="max-w-28 shrink-0 truncate rounded-full border border-border bg-surface-muted px-1.5 text-[10px] leading-4 text-muted-foreground">
                      {row.hostLabel}
                    </span>
                  ) : null}
                  {archived ? (
                    <span className="shrink-0">· {t("Archived")}</span>
                  ) : null}
                </span>
                {relative ? (
                  <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                    {relative}
                  </span>
                ) : null}
              </div>
            );
          })}
          {rows.length === 0 ? (
            <div
              role="presentation"
              className="px-2 py-1 text-xs text-muted-foreground"
            >
              {active && search.mode === "searching"
                ? t("Searching…")
                : active && search.mode === "error"
                  ? t("Search is unavailable on this host.")
                  : active
                    ? t("No matching threads.")
                    : t("No conversations yet.")}
            </div>
          ) : null}
        </div>
      </div>
    </Dialog>
  );
}
