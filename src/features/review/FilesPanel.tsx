import type { FsListEntry, FsListResponse } from "@braid/protocol-ts";
import { ChevronRight, File as FileIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** Read-only file source the panel lists and previews one directory at a time. */
export type FilesSource = {
  root: string;
  list: (path?: string) => Promise<FsListResponse>;
  read: (path: string) => Promise<Blob>;
};

export type FilesPanelProps = {
  files: FilesSource;
};

const LOADING = "Loading files…";
const EMPTY = "This folder is empty.";
const LIST_ERROR = "Could not list this folder.";
const OPAQUE = "Preview not available for this file type.";
const TOO_LARGE = "File is too large to preview (limit 2 MiB).";
const PREVIEW_ERROR = "Could not preview this file.";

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

/**
 * Read-only directory tree and single-file preview of the selected project or
 * thread workspace. Directories load only when first expanded, each listing
 * keeps its own labelled loading, empty and error state, and a fetched file
 * renders as text or an image only when the host typed it as such; every other
 * response stays an explanation plus a download action.
 */
export function FilesPanel({ files }: FilesPanelProps) {
  const [directories, setDirectories] = useState<
    Record<string, DirectoryState>
  >({});
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [preview, setPreview] = useState<PreviewState>({ status: "idle" });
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

  // A new root or source belongs to another scope, so its tree and preview
  // start over instead of showing the previous target's rows.
  useEffect(() => {
    // A pending preview belongs to the previous scope, so its late answer must
    // not paint over the new tree.
    previewRequest.current += 1;
    setDirectories({});
    setExpanded(new Set());
    setPreview({ status: "idle" });
    revokeUrls();
    void loadDirectory(files.root);
  }, [files.root, loadDirectory, revokeUrls]);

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

  const openFile = async (entry: FsListEntry) => {
    const request = previewRequest.current + 1;
    previewRequest.current = request;
    const name = baseName(entry.path) || entry.name;
    revokeUrls();
    setPreview({ status: "loading", name });
    try {
      const blob = await files.read(entry.path);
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

  const renderDirectory = (path: string) => {
    const state = directories[path];
    if (!state || state.status === "loading") {
      return (
        <p className="px-2 py-1 text-xs text-muted-foreground">{LOADING}</p>
      );
    }
    if (state.status === "error") {
      return (
        <div className="flex items-center gap-2 px-2 py-1">
          <p className="min-w-0 flex-1 text-xs text-danger">{LIST_ERROR}</p>
          <Button
            size="sm"
            variant="outline"
            className="h-6 px-2 text-[0.7rem]"
            onClick={() => void loadDirectory(path)}
          >
            Retry
          </Button>
        </div>
      );
    }
    if (state.entries.length === 0) {
      return <p className="px-2 py-1 text-xs text-muted-foreground">{EMPTY}</p>;
    }
    return (
      <ul className="flex flex-col">
        {sortedEntries(state.entries).map((entry) => {
          const directory = entry.kind === "directory";
          const isExpanded = expanded.has(entry.path);
          return (
            <li key={entry.path}>
              <button
                type="button"
                aria-expanded={directory ? isExpanded : undefined}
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
                  <FileIcon
                    aria-hidden="true"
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

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="min-h-0 flex-1 overflow-auto px-2 py-2">
        {renderDirectory(files.root)}
      </div>
      {preview.status === "idle" ? null : (
        <div className="max-h-[45%] shrink-0 overflow-auto border-t border-border px-2 py-2">
          {preview.status === "loading" ? (
            <p className="text-xs text-muted-foreground">Loading preview…</p>
          ) : null}
          {preview.status === "message" ? (
            <p className="break-words text-xs text-muted-foreground">
              {preview.text}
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
                {OPAQUE}
              </p>
              <a
                href={preview.url}
                download={preview.name}
                aria-label={`Download ${preview.name}`}
                className="self-start text-xs text-accent underline-offset-2 hover:underline"
              >
                Download
              </a>
            </div>
          ) : null}
        </div>
      )}
    </div>
  );
}
