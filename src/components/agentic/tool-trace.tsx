import type { ToolCallProgress } from "@braid/protocol-ts";
import { useState } from "react";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";

export type BlobOutputProps = {
  sha256: string;
  label: string;
  getBlob: (sha256: string) => Promise<Blob>;
};

type BlobState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ready"; text: string }
  | { status: "error" };

/**
 * Lazily fetches spilled content on demand. Tool output above 256 KiB and
 * turn text above the hot-buffer limit live in the host blob store, so the
 * timeline only carries a digest and preview until the reader expands it.
 */
export function BlobOutput({ sha256, label, getBlob }: BlobOutputProps) {
  const [state, setState] = useState<BlobState>({ status: "idle" });

  const expand = async () => {
    setState({ status: "loading" });
    try {
      const blob = await getBlob(sha256);
      setState({ status: "ready", text: await blob.text() });
    } catch {
      setState({ status: "error" });
    }
  };

  return (
    <div className="mt-1 flex flex-col gap-1">
      <Button
        variant="outline"
        size="sm"
        className="self-start"
        aria-expanded={state.status === "ready"}
        onClick={() => void expand()}
      >
        {label}
      </Button>
      {state.status === "loading" ? (
        <p className="text-xs text-muted-foreground">Loading output…</p>
      ) : null}
      {state.status === "ready" ? (
        <pre className="max-h-64 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-xs whitespace-pre-wrap text-foreground">
          {state.text}
        </pre>
      ) : null}
      {state.status === "error" ? (
        <p className="text-xs text-danger">Failed to load spilled output.</p>
      ) : null}
    </div>
  );
}

export type ToolTraceProps = {
  tools: ToolCallProgress[];
  getBlob: (sha256: string) => Promise<Blob>;
};

/** Tool-call trace with on-demand expansion of spilled blob output. */
export function ToolTrace({ tools, getBlob }: ToolTraceProps) {
  if (tools.length === 0) {
    return null;
  }

  return (
    <ul className="flex flex-col gap-2">
      {tools.map((tool) => (
        <li
          key={tool.tool_call_id}
          className="rounded-lg border border-border bg-surface px-3 py-2"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="font-mono text-xs text-foreground">
              {tool.name}
            </span>
            <Badge tone={tool.status === "failed" ? "danger" : "neutral"}>
              {tool.status}
            </Badge>
          </div>
          {tool.output_preview ? (
            <pre className="mt-1 max-h-32 overflow-auto font-mono text-xs whitespace-pre-wrap text-muted-foreground">
              {tool.output_preview}
            </pre>
          ) : null}
          {tool.blob_sha256 ? (
            <BlobOutput
              sha256={tool.blob_sha256}
              label="Expand output"
              getBlob={getBlob}
            />
          ) : null}
        </li>
      ))}
    </ul>
  );
}
