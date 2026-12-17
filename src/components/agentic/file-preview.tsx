import type { ToolCallProgress } from "@braid/protocol-ts";
import {
  createContext,
  type ReactNode,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";
import { useT } from "../../lib/i18n";
import { Button } from "../ui/button";
import { ImageLightbox } from "./image-lightbox";
import type { OpenFileHandler } from "./open-file";

/** Reads one workspace file as raw bytes; the host decides the media type. */
export type WorkspaceFileFetcher = (path: string) => Promise<Blob>;

const WorkspaceFileContext = createContext<WorkspaceFileFetcher | null>(null);
const WorkspaceRootContext = createContext<string | null>(null);
const OpenFileContext = createContext<OpenFileHandler | null>(null);

/**
 * Supplies the selected thread's workspace file reader to every preview in the
 * timeline. The provider renders no element, so the timeline keeps its single
 * scroll container.
 */
export function FilePreviewProvider({
  fetcher,
  workspaceRoot = null,
  onOpenFile,
  children,
}: {
  fetcher?: WorkspaceFileFetcher;
  /** Absolute checkout the thread's tools ran in, used to relativize paths. */
  workspaceRoot?: string | null;
  /** Opens a workspace file in the right-hand dynamic tab panel. */
  onOpenFile?: OpenFileHandler;
  children: ReactNode;
}) {
  return (
    <WorkspaceFileContext.Provider value={fetcher ?? null}>
      <WorkspaceRootContext.Provider value={workspaceRoot}>
        <OpenFileContext.Provider value={onOpenFile ?? null}>
          {children}
        </OpenFileContext.Provider>
      </WorkspaceRootContext.Provider>
    </WorkspaceFileContext.Provider>
  );
}

/** Absolute checkout path the surrounding timeline's tools ran in. */
export function useWorkspaceRoot(): string | null {
  return useContext(WorkspaceRootContext);
}

/** Callback that opens a workspace file in the right-hand dynamic tab panel. */
export function useOpenFile(): OpenFileHandler | null {
  return useContext(OpenFileContext);
}

/**
 * Turns an absolute provider path inside the thread's workspace into the
 * workspace-relative request path the host route expects. A relative path and
 * an absolute path outside the workspace are returned unchanged, so the host
 * still refuses an out-of-workspace reference instead of the client silently
 * rebasing it.
 */
export function normalizeWorkspacePath(
  path: string | null | undefined,
  workspaceRoot: string | null | undefined,
): string | null {
  if (!path) {
    return null;
  }
  const trimmed = path.trim();
  if (!trimmed) {
    return null;
  }
  if (!trimmed.startsWith("/") || !workspaceRoot) {
    return trimmed;
  }
  const root = workspaceRoot.replace(/\/+$/, "");
  if (!root) {
    return trimmed;
  }
  if (trimmed === root) {
    return "";
  }
  return trimmed.startsWith(`${root}/`)
    ? trimmed.slice(root.length + 1)
    : trimmed;
}

/** Extensions whose first bytes are only fetched behind an explicit action. */
const TEXT_EXTENSIONS = new Set([
  "ts",
  "tsx",
  "js",
  "jsx",
  "json",
  "md",
  "txt",
  "rs",
  "toml",
  "yaml",
  "yml",
  "css",
]);

/** Extensions the host downgrades instead of serving as renderable content. */
const ACTIVE_EXTENSIONS = new Set([
  "html",
  "htm",
  "xhtml",
  "svg",
  "xml",
  "js",
  "mjs",
]);

const FILE_NOT_FOUND = "File not found";
const FILE_TOO_LARGE = "File is too large to preview (limit 2 MiB)";
const BINARY_FILE = "Binary file — preview not available";
const ACTIVE_CONTENT = "Active content is not previewed";
const NOT_UTF8 = "This file is not UTF-8 text — preview not available";
const UNAVAILABLE = "File preview is unavailable";

function baseName(path: string): string {
  return path.split("/").pop() || path;
}

function extension(path: string): string {
  const name = baseName(path);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function isActivePath(path: string): boolean {
  return ACTIVE_EXTENSIONS.has(extension(path));
}

function isTextPath(path: string): boolean {
  return TEXT_EXTENSIONS.has(extension(path));
}

/**
 * Derives the workspace-relative path a tool referenced: the structured file
 * metadata wins, then a recognized path field of a JSON input object, and a
 * single-line, non-JSON input string last.
 */
export function toolFilePath(
  tool: Pick<ToolCallProgress, "input" | "metadata">,
): string | null {
  const listed = tool.metadata?.files?.[0]?.path?.trim();
  if (listed) {
    return listed;
  }
  const raw = tool.input?.trim();
  if (!raw) {
    return null;
  }
  if (raw.startsWith("{") || raw.startsWith("[")) {
    try {
      const parsed: unknown = JSON.parse(raw);
      if (
        typeof parsed === "object" &&
        parsed !== null &&
        !Array.isArray(parsed)
      ) {
        const record = parsed as Record<string, unknown>;
        for (const key of ["file_path", "filePath", "path", "filename"]) {
          const value = record[key];
          if (typeof value === "string" && value.trim()) {
            return value.trim();
          }
        }
      }
    } catch {
      return null;
    }
    return null;
  }
  if (/\s/.test(raw)) {
    return null;
  }
  return raw;
}

type PreviewState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "image"; objectUrl: string }
  | { status: "text"; text: string }
  | { status: "message"; text: string };

function message(text: string): PreviewState {
  return { status: "message", text };
}

/** Maps a fetch failure onto the explicit fallback the reader sees. */
function previewError(error: unknown): string {
  if (typeof error === "object" && error !== null) {
    const { status, code } = error as { status?: unknown; code?: unknown };
    if (status === 404 || code === "not_found") {
      return FILE_NOT_FOUND;
    }
    if (status === 413 || code === "payload_too_large") {
      return FILE_TOO_LARGE;
    }
  }
  return UNAVAILABLE;
}

/**
 * Decides how a fetched blob may render. Active paths never become an image or
 * echoed text, non-image bytes never become an `<img>`, and binary or non-UTF-8
 * content degrades to an explanation.
 */
async function previewOf(path: string, blob: Blob): Promise<PreviewState> {
  const type = blob.type.toLowerCase();
  if (type === "application/octet-stream" || type === "") {
    return message(isActivePath(path) ? ACTIVE_CONTENT : BINARY_FILE);
  }
  if (isActivePath(path)) {
    return message(ACTIVE_CONTENT);
  }
  if (type.startsWith("image/")) {
    return { status: "image", objectUrl: URL.createObjectURL(blob) };
  }
  if (type.startsWith("text/")) {
    const text = await blob.text();
    return text.includes("\uFFFD")
      ? message(NOT_UTF8)
      : { status: "text", text };
  }
  return message(BINARY_FILE);
}

/**
 * Preview of one workspace file referenced by a tool call. Images show a
 * bounded thumbnail that opens the shared lightbox, text files are fetched on
 * demand and shown as selectable monospace, and every failure or unsafe type
 * renders an explicit explanation instead of an empty or broken preview.
 */
export function FilePreview({ path: rawPath }: { path: string | null }) {
  const t = useT();
  const workspaceRoot = useWorkspaceRoot();
  const openFile = useOpenFile();
  const path = normalizeWorkspacePath(rawPath, workspaceRoot);
  const fetcher = useContext(WorkspaceFileContext);
  const [state, setState] = useState<PreviewState>({ status: "idle" });
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const urls = useRef<Set<string>>(new Set());
  const fetcherRef = useRef(fetcher);
  fetcherRef.current = fetcher;
  /** Latest request wins, so a slow response never replaces a newer one. */
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      for (const url of urls.current) {
        URL.revokeObjectURL(url);
      }
      urls.current.clear();
    },
    [],
  );

  const load = async () => {
    const reader = fetcherRef.current;
    if (!path || !reader) {
      setState(message(UNAVAILABLE));
      return;
    }
    const request = requestRef.current + 1;
    requestRef.current = request;
    setState({ status: "loading" });
    try {
      const next = await previewOf(path, await reader(path));
      if (request !== requestRef.current) {
        if (next.status === "image") {
          URL.revokeObjectURL(next.objectUrl);
        }
        return;
      }
      if (next.status === "image") {
        urls.current.add(next.objectUrl);
      }
      setState(next);
    } catch (error) {
      if (request === requestRef.current) {
        setState(message(previewError(error)));
      }
    }
  };
  const loadRef = useRef(load);
  loadRef.current = load;

  // Images and non-text files classify themselves from the response, so they
  // fetch as soon as the entry expands; text waits behind an explicit action.
  useEffect(() => {
    if (!path || isTextPath(path)) {
      return;
    }
    void loadRef.current();
  }, [path]);

  const name = path ? baseName(path) : t("workspace file");

  return (
    <div className="flex min-w-0 flex-col gap-1">
      {state.status === "idle" && path && isTextPath(path) ? (
        <div className="flex flex-wrap items-center gap-1.5">
          <Button
            size="sm"
            variant="outline"
            className="self-start"
            onClick={() => void load()}
          >
            {t("Load preview")}
          </Button>
          {openFile ? (
            <Button
              size="sm"
              variant="ghost"
              aria-label={t("Open {name} in tab", { name })}
              className="self-start"
              onClick={(event) =>
                openFile(path, null, {
                  external: event.metaKey || event.ctrlKey,
                })
              }
            >
              {t("Open in tab")}
            </Button>
          ) : null}
        </div>
      ) : path && openFile ? (
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Open {name} in tab", { name })}
          className="h-6 self-start px-2 text-2xs text-muted-foreground hover:text-foreground"
          onClick={(event) =>
            openFile(path, null, {
              external: event.metaKey || event.ctrlKey,
            })
          }
        >
          {t("Open in tab")}
        </Button>
      ) : null}
      {state.status === "loading" ? (
        <p className="text-xs text-muted-foreground">{t("Loading preview…")}</p>
      ) : null}
      {state.status === "message" ? (
        <p className="break-words text-xs text-muted-foreground">
          {t(state.text)}
        </p>
      ) : null}
      {state.status === "image" ? (
        <>
          <button
            type="button"
            aria-label={t("Open image: {name}", { name })}
            className="max-w-full cursor-zoom-in self-start"
            onClick={() => setLightboxOpen(true)}
          >
            <img
              src={state.objectUrl}
              alt={name}
              className="max-h-48 max-w-full rounded-md border border-border object-contain"
            />
          </button>
          <ImageLightbox
            src={lightboxOpen ? state.objectUrl : null}
            alt={name}
            onClose={() => setLightboxOpen(false)}
          />
        </>
      ) : null}
      {state.status === "text" ? (
        <pre className="max-h-60 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-xs break-all whitespace-pre-wrap text-foreground">
          {state.text}
        </pre>
      ) : null}
    </div>
  );
}
