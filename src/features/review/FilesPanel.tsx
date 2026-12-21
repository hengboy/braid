import type {
  FileSearchEntry,
  FileSearchResponse,
  FsListEntry,
  FsListResponse,
  OpenPreviewResponse,
} from "@braid/protocol-ts";
import {
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  RotateCw,
  Search,
  X,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { FileKindIcon, fileKind } from "./fileIcons";

/** Read-only file source the panel lists and previews one directory at a time. */
export type FilesSource = {
  root: string;
  list: (path?: string) => Promise<FsListResponse>;
  read: (path: string) => Promise<Blob>;
  /** Bounded recursive backend search; absent or rejecting sources fall back. */
  search?: (query: string) => Promise<FileSearchResponse>;
  /** Opens one active file in the built-in browser when the host supports it. */
  preview?: (path: string) => Promise<OpenPreviewResponse>;
};

export type FilesPanelProps = {
  files: FilesSource;
  /**
   * When supplied (e.g. inside the multi-tab workbench), clicking a file opens
   * or focuses a dedicated file viewer tab instead of rendering an inline
   * preview below the tree.
   */
  onOpenFile?: (path: string) => void;
};

const LOADING = "Loading files…";
const EMPTY = "This folder is empty.";
const NO_MATCHES = "No matching files.";
const LIST_ERROR = "Could not list this folder.";
const SEARCH_ERROR = "Could not search files.";
const SEARCH_UNAVAILABLE = "Search unavailable; showing loaded files only.";
const SEARCH_TRUNCATED = "Showing the first matches only.";
const OPAQUE = "Preview not available for this file type.";
const TOO_LARGE = "File is too large to preview (limit 2 MiB).";
const PREVIEW_ERROR = "Could not preview this file.";
const SEARCH_DEBOUNCE_MS = 500;

type DirectoryState =
  | { status: "loading"; entries: FsListEntry[] }
  | { status: "ready"; entries: FsListEntry[] }
  | { status: "error"; entries: FsListEntry[] };

type PreviewState =
  | { status: "idle" }
  | { status: "loading"; name: string }
  | { status: "text"; name: string; text: string }
  | { status: "image"; name: string; url: string }
  | { status: "opaque"; name: string; url: string }
  | { status: "message"; name: string; text: string };

type SearchState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "results"; entries: FileSearchEntry[]; truncated: boolean }
  | { status: "fallback" }
  | { status: "error" };

/** Directories first, then each group in case-insensitive name order. */
function sortedEntries(entries: FsListEntry[]): FsListEntry[] {
  const rank = (entry: FsListEntry) =>
    entry.kind === "directory" ? 0 : entry.kind === "file" ? 1 : 2;
  return [...entries].sort((left, right) => {
    const byRank = rank(left) - rank(right);
    if (byRank !== 0) {
      return byRank;
    }
    return left.name.localeCompare(right.name, undefined, {
      sensitivity: "base",
    });
  });
}

function baseName(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

/** Maps a rejected read onto the message the reader sees. */
function previewFailure(error: unknown): string {
  if (typeof error === "object" && error !== null) {
    const { status, code } = error as { status?: unknown; code?: unknown };
    if (status === 413 || code === "payload_too_large") {
      return TOO_LARGE;
    }
  }
  return PREVIEW_ERROR;
}

function rejectionStatus(error: unknown): unknown {
  return typeof error === "object" && error !== null
    ? (error as { status?: unknown }).status
    : undefined;
}

/**
 * Read-only directory tree and single-file preview of the selected project or
 * thread workspace. Directories load only when first expanded, each listing
 * keeps its own labelled loading, empty and error state, and a fetched file
 * renders as text or an image only when the host typed it as such; every other
 * response stays an explanation plus a download action. A search box debounces
 * into the bounded backend search and falls back to filtering the loaded tree
 * when the host predates that route.
 */
export function FilesPanel({ files, onOpenFile }: FilesPanelProps) {
  const t = useT();
  const [directories, setDirectories] = useState<
    Record<string, DirectoryState>
  >({});
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [preview, setPreview] = useState<PreviewState>({ status: "idle" });
  const [query, setQuery] = useState("");
  const [searchState, setSearchState] = useState<SearchState>({
    status: "idle",
  });
  const [searchNonce, setSearchNonce] = useState(0);
  const requests = useRef<Record<string, number>>({});
  const previewRequest = useRef(0);
  const urls = useRef<Set<string>>(new Set());

  const revokeUrls = useCallback(() => {
    for (const url of urls.current) {
      URL.revokeObjectURL(url);
    }
    urls.current.clear();
  }, []);

  useEffect(
    () => () => {
      revokeUrls();
    },
    [revokeUrls],
  );

  const loadDirectory = useCallback(
    async (path: string) => {
      const request = (requests.current[path] ?? 0) + 1;
      requests.current[path] = request;
      setDirectories((current) => ({
        ...current,
        [path]: { status: "loading", entries: [] },
      }));
      try {
        const response = await files.list(path);
        if (requests.current[path] !== request) {
          return;
        }
        setDirectories((current) => ({
          ...current,
          [path]: { status: "ready", entries: response.entries },
        }));
      } catch {
        if (requests.current[path] !== request) {
          return;
        }
        setDirectories((current) => ({
          ...current,
          [path]: { status: "error", entries: [] },
        }));
      }
    },
    [files],
  );

  // A new root or source belongs to another scope, so its tree, search and
  // preview start over instead of showing the previous target's rows.
  useEffect(() => {
    // A pending preview belongs to the previous scope, so its late answer must
    // not paint over the new tree.
    previewRequest.current += 1;
    setDirectories({});
    setExpanded(new Set());
    setPreview({ status: "idle" });
    setQuery("");
    setSearchState({ status: "idle" });
    revokeUrls();
    void loadDirectory(files.root);
  }, [files.root, loadDirectory, revokeUrls]);

  // The backend search is debounced so a typed word issues one request; a
  // legacy host that rejects the route filters the loaded tree instead.
  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed) {
      setSearchState({ status: "idle" });
      return;
    }
    const runSearch = files.search;
    if (!runSearch) {
      setSearchState({ status: "fallback" });
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      setSearchState({ status: "loading" });
      void runSearch(trimmed)
        .then((response) => {
          if (cancelled) {
            return;
          }
          setSearchState({
            status: "results",
            entries: response.entries,
            truncated: response.truncated,
          });
        })
        .catch((error: unknown) => {
          if (cancelled) {
            return;
          }
          const status = rejectionStatus(error);
          setSearchState(
            status === 404 || status === 405
              ? { status: "fallback" }
              : { status: "error" },
          );
        });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [files.search, query, searchNonce]);

  const toggleDirectory = (path: string) => {
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
        if (!directories[path]) {
          void loadDirectory(path);
        }
      }
      return next;
    });
  };

  // Every currently listed directory node, collected across the loaded
  // listings; expanding one loads its children without recursing further.
  const listedDirectories = (): string[] => {
    const paths = new Set<string>();
    for (const state of Object.values(directories)) {
      if (state.status !== "ready") {
        continue;
      }
      for (const entry of state.entries) {
        if (entry.kind === "directory") {
          paths.add(entry.path);
        }
      }
    }
    return [...paths];
  };

  const toggleAll = () => {
    if (expanded.size > 0) {
      setExpanded(new Set());
      return;
    }
    const paths = listedDirectories();
    setExpanded(new Set(paths));
    for (const path of paths) {
      if (!directories[path]) {
        void loadDirectory(path);
      }
    }
  };

  const refresh = () => {
    const activeSearch =
      query.trim() !== "" &&
      Boolean(files.search) &&
      searchState.status !== "fallback";
    if (activeSearch) {
      setSearchNonce((current) => current + 1);
      return;
    }
    void loadDirectory(files.root);
    for (const path of expanded) {
      void loadDirectory(path);
    }
  };

  const openPath = async (path: string, fallbackName: string) => {
    if (onOpenFile) {
      onOpenFile(path);
      return;
    }
    const request = previewRequest.current + 1;
    previewRequest.current = request;
    const name = baseName(path) || fallbackName;
    revokeUrls();
    setPreview({ status: "loading", name });
    try {
      const blob = await files.read(path);
      if (previewRequest.current !== request) {
        return;
      }
      const type = blob.type.toLowerCase();
      if (type.startsWith("image/")) {
        const url = URL.createObjectURL(blob);
        urls.current.add(url);
        setPreview({ status: "image", name, url });
        return;
      }
      if (type.startsWith("text/")) {
        const text = await blob.text();
        if (previewRequest.current !== request) {
          return;
        }
        setPreview({ status: "text", name, text });
        return;
      }
      const url = URL.createObjectURL(blob);
      urls.current.add(url);
      setPreview({ status: "opaque", name, url });
    } catch (error) {
      if (previewRequest.current !== request) {
        return;
      }
      setPreview({ status: "message", name, text: previewFailure(error) });
    }
  };

  const openFile = (entry: FsListEntry) => openPath(entry.path, entry.name);

  // While the backend search is unavailable, the query narrows the rows the
  // tree already loaded instead of replacing them.
  const fallbackQuery =
    searchState.status === "fallback" ? query.trim().toLowerCase() : "";

  const visibleEntries = (entries: FsListEntry[]): FsListEntry[] => {
    if (!fallbackQuery) {
      return entries;
    }
    return entries.filter(
      (entry) =>
        entry.name.toLowerCase().includes(fallbackQuery) ||
        entry.path.toLowerCase().includes(fallbackQuery),
    );
  };

  const renderDirectory = (path: string) => {
    const state = directories[path];
    if (!state || state.status === "loading") {
      return (
        <p className="px-2 py-1 text-xs text-muted-foreground">{t(LOADING)}</p>
      );
    }
    if (state.status === "error") {
      return (
        <div className="flex items-center gap-2 px-2 py-1">
          <p className="min-w-0 flex-1 text-xs text-danger">{t(LIST_ERROR)}</p>
          <Button
            size="sm"
            variant="outline"
            className="h-6 px-2 text-[0.7rem]"
            onClick={() => void loadDirectory(path)}
          >
            {t("Retry")}
          </Button>
        </div>
      );
    }
    const entries = visibleEntries(state.entries);
    if (entries.length === 0) {
      return (
        <p className="px-2 py-1 text-xs text-muted-foreground">
          {fallbackQuery ? t(NO_MATCHES) : t(EMPTY)}
        </p>
      );
    }
    return (
      <ul className="flex flex-col">
        {sortedEntries(entries).map((entry) => {
          const directory = entry.kind === "directory";
          const isExpanded = expanded.has(entry.path);
          return (
            <li key={entry.path}>
              <button
                type="button"
                aria-expanded={directory ? isExpanded : undefined}
                data-file-kind={directory ? undefined : fileKind(entry.name)}
                className={cn(
                  "flex w-full items-center gap-1 rounded-sm px-1 py-0.5 text-left text-xs",
                  "hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                  directory ? "text-foreground" : "text-muted-foreground",
                )}
                onClick={() =>
                  directory ? toggleDirectory(entry.path) : void openFile(entry)
                }
              >
                {directory ? (
                  <ChevronRight
                    aria-hidden="true"
                    className={cn(
                      "size-3 shrink-0 text-muted-foreground transition-transform",
                      isExpanded && "rotate-90",
                    )}
                  />
                ) : (
                  <FileKindIcon
                    kind={fileKind(entry.name)}
                    className="size-3 shrink-0 text-muted-foreground"
                  />
                )}
                <span className="min-w-0 truncate">{entry.name}</span>
              </button>
              {directory && isExpanded ? (
                <div className="pl-3">{renderDirectory(entry.path)}</div>
              ) : null}
            </li>
          );
        })}
      </ul>
    );
  };

  const renderSearchResults = (entries: FileSearchEntry[]) => {
    if (entries.length === 0) {
      return (
        <p className="px-2 py-1 text-xs text-muted-foreground">
          {t(NO_MATCHES)}
        </p>
      );
    }
    return (
      <ul className="flex flex-col">
        {entries.map((entry) => (
          <li key={entry.path}>
            <button
              type="button"
              data-file-kind={fileKind(entry.name)}
              className="flex w-full min-w-0 items-center gap-1 rounded-sm px-1 py-0.5 text-left text-xs hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
              onClick={() => void openPath(entry.path, entry.name)}
            >
              <FileKindIcon
                kind={fileKind(entry.name)}
                className="size-3 shrink-0 text-muted-foreground"
              />
              <span className="min-w-0 shrink truncate text-foreground">
                {entry.name}
              </span>
              <span className="min-w-0 flex-1 truncate text-muted-foreground">
                {entry.path}
              </span>
            </button>
          </li>
        ))}
      </ul>
    );
  };

  const searching = query.trim() !== "";
  const showFallbackHint = searching && searchState.status === "fallback";

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-center gap-1 px-2 pt-2">
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Refresh files")}
          className="shrink-0 px-1.5"
          onClick={refresh}
        >
          <RotateCw aria-hidden="true" className="size-3.5" />
        </Button>
        <div className="relative min-w-0 flex-1">
          <Search
            aria-hidden="true"
            className="pointer-events-none absolute top-1/2 left-1.5 size-3 -translate-y-1/2 text-muted-foreground"
          />
          <input
            type="text"
            aria-label={t("Search files")}
            placeholder={t("Search files")}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            className="h-7 w-full rounded-md border border-border bg-surface pl-6 pr-2 text-xs text-foreground placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
          />
        </div>
        {query ? (
          <Button
            size="sm"
            variant="ghost"
            aria-label={t("Clear search")}
            className="shrink-0 px-1.5"
            onClick={() => setQuery("")}
          >
            <X aria-hidden="true" className="size-3.5" />
          </Button>
        ) : null}
        <Button
          size="sm"
          variant="ghost"
          aria-label={
            expanded.size > 0
              ? t("Collapse all directories")
              : t("Expand all directories")
          }
          aria-pressed={expanded.size > 0}
          className="shrink-0 px-1.5"
          onClick={toggleAll}
        >
          {expanded.size > 0 ? (
            <ChevronsDownUp aria-hidden="true" className="size-3.5" />
          ) : (
            <ChevronsUpDown aria-hidden="true" className="size-3.5" />
          )}
        </Button>
      </div>
      {showFallbackHint ? (
        <p className="px-2 pt-1 text-[0.7rem] text-muted-foreground">
          {t(SEARCH_UNAVAILABLE)}
        </p>
      ) : null}
      {searching && searchState.status === "error" ? (
        <p className="px-2 pt-1 text-xs text-danger">{t(SEARCH_ERROR)}</p>
      ) : null}
      <div className="min-h-0 flex-1 overflow-auto px-2 py-2">
        {searching &&
        searchState.status === "results" &&
        searchState.entries.length > 0 ? (
          <>
            {renderSearchResults(searchState.entries)}
            {searchState.truncated ? (
              <p className="px-2 pt-1 text-[0.7rem] text-muted-foreground">
                {t(SEARCH_TRUNCATED)}
              </p>
            ) : null}
          </>
        ) : searching && searchState.status === "results" ? (
          renderSearchResults([])
        ) : (
          renderDirectory(files.root)
        )}
      </div>
      {onOpenFile || preview.status === "idle" ? null : (
        <div className="max-h-[45%] shrink-0 overflow-auto border-t border-border px-2 py-2">
          {preview.status === "loading" ? (
            <p className="text-xs text-muted-foreground">
              {t("Loading preview…")}
            </p>
          ) : null}
          {preview.status === "message" ? (
            <p className="break-words text-xs text-muted-foreground">
              {t(preview.text)}
            </p>
          ) : null}
          {preview.status === "image" ? (
            <img
              src={preview.url}
              alt={preview.name}
              className="max-h-48 max-w-full rounded-md border border-border object-contain"
            />
          ) : null}
          {preview.status === "text" ? (
            <pre className="max-h-60 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-xs break-all whitespace-pre-wrap text-foreground">
              {preview.text}
            </pre>
          ) : null}
          {preview.status === "opaque" ? (
            <div className="flex flex-col gap-1">
              <p className="break-words text-xs text-muted-foreground">
                {t(OPAQUE)}
              </p>
              <a
                href={preview.url}
                download={preview.name}
                aria-label={t("Download {name}", { name: preview.name })}
                className="self-start text-xs text-accent underline-offset-2 hover:underline"
              >
                {t("Download")}
              </a>
            </div>
          ) : null}
        </div>
      )}
    </div>
  );
}
