import type { ToolCallProgress } from "@braid/protocol-ts";
import { useState } from "react";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";

export type ToolTraceProps = {
  tools: ToolCallProgress[];
  getBlob: (sha256: string) => Promise<Blob>;
};

type BlobState =
  | { status: "loading" }
  | { status: "ready"; text: string }
  | { status: "error" };

/** Tool-call trace with on-demand expansion of spilled blob output. */
export function ToolTrace({ tools, getBlob }: ToolTraceProps) {
  const [expanded, setExpanded] = useState<Record<string, BlobState>>({});

  const expand = async (tool: ToolCallProgress) => {
    const sha = tool.blob_sha256;
    if (!sha) {
      return;
    }
    setExpanded((current) => ({
      ...current,
      [tool.tool_call_id]: { status: "loading" },
    }));
    try {
      const blob = await getBlob(sha);
      const text = await blob.text();
      setExpanded((current) => ({
        ...current,
        [tool.tool_call_id]: { status: "ready", text },
      }));
    } catch {
      setExpanded((current) => ({
        ...current,
        [tool.tool_call_id]: { status: "error" },
      }));
    }
  };

  if (tools.length === 0) {
    return null;
  }

  return (
    <ul className="flex flex-col gap-2">
      {tools.map((tool) => {
        const state = expanded[tool.tool_call_id];
        return (
          <li
            key={tool.tool_call_id}
            className="rounded-lg border border-zinc-200 bg-white px-3 py-2"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="font-mono text-xs text-zinc-900">
                {tool.name}
              </span>
              <Badge tone={tool.status === "failed" ? "danger" : "neutral"}>
                {tool.status}
              </Badge>
            </div>
            {tool.output_preview ? (
              <pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap font-mono text-xs text-zinc-500">
                {tool.output_preview}
              </pre>
            ) : null}
            {tool.blob_sha256 ? (
              <Button
                variant="outline"
                size="sm"
                className="mt-2"
                onClick={() => void expand(tool)}
              >
                Expand output
              </Button>
            ) : null}
            {state?.status === "loading" ? (
              <p className="mt-2 text-xs text-zinc-500">Loading output…</p>
            ) : null}
            {state?.status === "ready" ? (
              <pre className="mt-2 max-h-64 overflow-auto whitespace-pre-wrap font-mono text-xs text-zinc-900">
                {state.text}
              </pre>
            ) : null}
            {state?.status === "error" ? (
              <p className="mt-2 text-xs text-red-600">
                Failed to load spilled output.
              </p>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}
