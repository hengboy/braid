import type { ToolCallProgress } from "@braid/protocol-ts";
import { RotateCw } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { CodeBlock } from "@/components/agentic/code-block";
import {
  FilePreviewProvider,
  type WorkspaceFileFetcher,
} from "@/components/agentic/file-preview";
import { ToolCallInspector } from "@/components/agentic/tool-call-inspector";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";

export type ToolCallPaneProps = {
  tool: ToolCallProgress | null;
  getBlob?: (sha256: string) => Promise<Blob>;
  onOpenDiff?: (path: string) => void;
  onOpenFile?: (path: string) => void;
  onOpenBlob?: (sha256: string, label: string) => void;
  workspaceFileFetcher?: WorkspaceFileFetcher;
  workspaceRoot?: string | null;
};

/**
 * Right-pane view of one tool call's full structured evidence without the
 * timeline's inline height clamp.
 */
export function ToolCallPane({
  tool,
  getBlob,
  onOpenDiff,
  onOpenFile,
  onOpenBlob,
  workspaceFileFetcher,
  workspaceRoot = null,
}: ToolCallPaneProps) {
  const t = useT();
  if (!tool) {
    return (
      <div className="p-3 text-xs text-muted-foreground">
        {t("Tool call details are no longer available in this conversation.")}
      </div>
    );
  }

  return (
    <FilePreviewProvider
      fetcher={workspaceFileFetcher}
      workspaceRoot={workspaceRoot}
      onOpenFile={onOpenFile}
    >
      <div
        data-testid="tool-call-pane"
        className="min-h-0 flex-1 overflow-auto p-3"
      >
        <ToolCallInspector
          tool={tool}
          getBlob={getBlob}
          onOpenDiff={onOpenDiff}
          onOpenFile={onOpenFile}
          onOpenBlob={onOpenBlob}
        />
      </div>
    </FilePreviewProvider>
  );
}

export type BlobViewerPaneProps = {
  sha256: string;
  title: string;
  getBlob?: (sha256: string) => Promise<Blob>;
};

type BlobLoadState =
  | { status: "loading" }
  | { status: "ready"; text: string }
  | { status: "error"; message: string };

/**
 * Right-pane viewer for spilled turn or tool output stored by content digest.
 */
export function BlobViewerPane({
  sha256,
  title,
  getBlob,
}: BlobViewerPaneProps) {
  const t = useT();
  const [state, setState] = useState<BlobLoadState>({ status: "loading" });
  const [reloadNonce, setReloadNonce] = useState(0);
  const requestId = useRef(0);
  const getBlobRef = useRef(getBlob);
  getBlobRef.current = getBlob;

  useEffect(() => {
    void reloadNonce;
    const current = requestId.current + 1;
    requestId.current = current;
    const reader = getBlobRef.current;
    if (!reader) {
      setState({
        status: "error",
        message: "Spilled output reader is unavailable.",
      });
      return;
    }
    setState({ status: "loading" });
    void reader(sha256)
      .then((blob) => blob.text())
      .then((text) => {
        if (requestId.current === current) {
          setState({ status: "ready", text });
        }
      })
      .catch(() => {
        if (requestId.current === current) {
          setState({
            status: "error",
            message: "Failed to load spilled output.",
          });
        }
      });
  }, [reloadNonce, sha256]);

  return (
    <div
      data-testid="blob-viewer-pane"
      className="flex min-h-0 flex-1 flex-col"
    >
      <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border px-3 py-1.5">
        <span className="min-w-0 truncate text-xs font-medium text-foreground">
          {title}
        </span>
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Reload output")}
          className="shrink-0 px-1.5"
          onClick={() => setReloadNonce((value) => value + 1)}
        >
          <RotateCw aria-hidden="true" className="size-3.5" />
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {state.status === "loading" ? (
          <p className="text-xs text-muted-foreground">
            {t("Loading output…")}
          </p>
        ) : null}
        {state.status === "error" ? (
          <div className="flex flex-col items-start gap-2">
            <p role="alert" className="text-xs text-danger">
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
        {state.status === "ready" ? (
          <CodeBlock code={state.text} title={title} className="my-0" />
        ) : null}
      </div>
    </div>
  );
}
