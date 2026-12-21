import { Download, RotateCw } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { CodeBlock } from "@/components/agentic/code-block";
import { ImageLightbox } from "@/components/agentic/image-lightbox";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { FileKindIcon, fileKind } from "./fileIcons";

export type FileViewerPaneProps = {
  /** Short file or attachment name shown in the header and download attribute. */
  name: string;
  /** Full relative path or metadata subtitle shown beside the header. */
  subtitle?: string;
  /** Fetches raw bytes for this file or attachment. */
  readBlob: () => Promise<Blob>;
  /** Optional declared MIME type (e.g. from AttachmentInfo). */
  mimeTypeHint?: string | null;
  /** Rejects active extensions (html/svg/xml/js) from text/image rendering. */
  blockActiveExtensions?: boolean;
  /** Opens the active file in the built-in browser when the host supports it. */
  onPreviewWeb?: () => Promise<void>;
};

type ViewerState =
  | { status: "loading" }
  | { status: "text"; text: string; url: string }
  | { status: "image"; url: string }
  | { status: "opaque"; url: string; reason: string }
  | { status: "error"; message: string };

const ACTIVE_EXTENSIONS = new Set([
  "html",
  "htm",
  "xhtml",
  "svg",
  "xml",
  "js",
  "mjs",
]);

const TEXT_MIME_TYPES = new Set([
  "application/json",
  "application/xml",
  "application/javascript",
  "application/x-javascript",
  "application/x-sh",
  "application/x-yaml",
  "application/yaml",
  "application/toml",
]);

const OPAQUE_MESSAGE = "Preview not available for this file type.";
const ACTIVE_MESSAGE = "Active content is not previewed.";
const PREVIEW_WEB_BUTTON = "Preview in Browser";
const PREVIEW_WEB_OPENING = "Opening preview…";
const PREVIEW_WEB_ERROR = "Could not open preview in the built-in browser.";
const NOT_UTF8_MESSAGE = "This file is not UTF-8 text — preview not available.";
const NOT_FOUND_MESSAGE = "File not found.";
const TOO_LARGE_MESSAGE = "File is too large to preview (limit 2 MiB).";
const GENERIC_ERROR_MESSAGE = "Could not load this file.";

function fileExtension(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 && dot < name.length - 1
    ? name.slice(dot + 1).toLowerCase()
    : "";
}

function failureMessage(error: unknown): string {
  if (typeof error === "object" && error !== null) {
    const { status, code } = error as { status?: unknown; code?: unknown };
    if (status === 404 || code === "not_found") {
      return NOT_FOUND_MESSAGE;
    }
    if (status === 413 || code === "payload_too_large") {
      return TOO_LARGE_MESSAGE;
    }
  }
  return GENERIC_ERROR_MESSAGE;
}

/**
 * Shared right-pane viewer for both single workspace/project files and message
 * attachments. Renders syntax-highlighted text via the shared `CodeBlock`,
 * raster images with `ImageLightbox` zoom, and an explicit fallback + download
 * link for binary, oversized or active-content files.
 */
export function FileViewerPane({
  name,
  subtitle,
  readBlob,
  mimeTypeHint = null,
  blockActiveExtensions = true,
  onPreviewWeb,
}: FileViewerPaneProps) {
  const t = useT();
  const [state, setState] = useState<ViewerState>({ status: "loading" });
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const requestId = useRef(0);
  const urls = useRef<Set<string>>(new Set());
  const readBlobRef = useRef(readBlob);
  readBlobRef.current = readBlob;

  const openInBrowser = async () => {
    if (!onPreviewWeb || previewBusy) {
      return;
    }
    setPreviewBusy(true);
    setPreviewError(null);
    try {
      await onPreviewWeb();
    } catch {
      setPreviewError(PREVIEW_WEB_ERROR);
    } finally {
      setPreviewBusy(false);
    }
  };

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

  useEffect(() => {
    void reloadNonce;
    const current = requestId.current + 1;
    requestId.current = current;
    revokeUrls();
    setLightboxOpen(false);
    setPreviewBusy(false);
    setPreviewError(null);
    setState({ status: "loading" });

    void (async () => {
      try {
        const blob = await readBlobRef.current();
        if (requestId.current !== current) {
          return;
        }
        const url = URL.createObjectURL(blob);
        urls.current.add(url);
        const rawType = (blob.type || mimeTypeHint || "")
          .split(";")[0]
          .trim()
          .toLowerCase();
        const ext = fileExtension(name);
        const activeExt = blockActiveExtensions && ACTIVE_EXTENSIONS.has(ext);

        if (activeExt) {
          setState({ status: "opaque", url, reason: ACTIVE_MESSAGE });
          return;
        }
        if (rawType.startsWith("image/")) {
          setState({ status: "image", url });
          return;
        }
        if (rawType.startsWith("text/") || TEXT_MIME_TYPES.has(rawType)) {
          const text = await blob.text();
          if (requestId.current !== current) {
            return;
          }
          if (text.includes("\uFFFD")) {
            setState({ status: "opaque", url, reason: NOT_UTF8_MESSAGE });
            return;
          }
          setState({ status: "text", text, url });
          return;
        }
        setState({ status: "opaque", url, reason: OPAQUE_MESSAGE });
      } catch (error) {
        if (requestId.current !== current) {
          return;
        }
        setState({ status: "error", message: failureMessage(error) });
      }
    })();
  }, [blockActiveExtensions, mimeTypeHint, name, reloadNonce, revokeUrls]);

  const downloadUrl =
    state.status === "text" ||
    state.status === "image" ||
    state.status === "opaque"
      ? state.url
      : null;

  return (
    <div
      data-testid="file-viewer-pane"
      className="flex min-h-0 flex-1 flex-col"
    >
      <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border px-3 py-1.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <FileKindIcon
            kind={fileKind(name)}
            className="size-3.5 shrink-0 text-muted-foreground"
          />
          <span
            title={subtitle || name}
            className="min-w-0 truncate font-mono text-xs text-foreground"
          >
            {subtitle || name}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {downloadUrl ? (
            <a
              href={downloadUrl}
              download={name}
              aria-label={t("Download {name}", { name })}
              className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs text-muted-foreground hover:bg-surface-muted hover:text-foreground"
            >
              <Download aria-hidden="true" className="size-3.5" />
              <span>{t("Download")}</span>
            </a>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            aria-label={t("Reload file")}
            className="shrink-0 px-1.5"
            onClick={() => setReloadNonce((value) => value + 1)}
          >
            <RotateCw aria-hidden="true" className="size-3.5" />
          </Button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-auto p-3">
        {state.status === "loading" ? (
          <p className="text-xs text-muted-foreground">
            {t("Loading preview…")}
          </p>
        ) : null}

        {state.status === "error" ? (
          <div className="flex flex-col items-start gap-2">
            <p role="alert" className="break-words text-xs text-danger">
              {t(state.message)}
            </p>
            <Button
              size="sm"
              variant="outline"
              onClick={() => setReloadNonce((value) => value + 1)}
            >
              {t("Retry")}
            </Button>
          </div>
        ) : null}

        {state.status === "image" ? (
          <div className="flex flex-col items-start gap-2">
            <button
              type="button"
              aria-label={t("Open image: {name}", { name })}
              className="max-w-full cursor-zoom-in"
              onClick={() => setLightboxOpen(true)}
            >
              <img
                src={state.url}
                alt={name}
                className="max-h-[70vh] max-w-full rounded-md border border-border object-contain"
              />
            </button>
            <ImageLightbox
              src={lightboxOpen ? state.url : null}
              alt={name}
              onClose={() => setLightboxOpen(false)}
            />
          </div>
        ) : null}

        {state.status === "text" ? (
          <CodeBlock
            code={state.text}
            language={fileExtension(name)}
            title={name}
            className="my-0"
          />
        ) : null}

        {state.status === "opaque" ? (
          <div className="flex flex-col items-start gap-2">
            {state.reason === ACTIVE_MESSAGE && onPreviewWeb ? (
              <Button
                size="sm"
                variant="outline"
                disabled={previewBusy}
                onClick={() => void openInBrowser()}
              >
                {previewBusy ? t(PREVIEW_WEB_OPENING) : t(PREVIEW_WEB_BUTTON)}
              </Button>
            ) : (
              <p className="break-words text-xs text-muted-foreground">
                {t(state.reason)}
              </p>
            )}
            {previewError ? (
              <p role="alert" className="break-words text-xs text-danger">
                {t(previewError)}
              </p>
            ) : null}
            <a
              href={state.url}
              download={name}
              aria-label={t("Download {name}", { name })}
              className="text-xs text-accent underline-offset-2 hover:underline"
            >
              {t("Download {name}", { name })}
            </a>
          </div>
        ) : null}
      </div>
    </div>
  );
}
