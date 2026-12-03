import type { ToolCallCategory, ToolCallProgress } from "@braid/protocol-ts";
import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { cn } from "../../lib/utils";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { BlobOutput } from "./blob-output";
import { TOOL_CATEGORY_LABEL, ToolCallInspector } from "./tool-call-inspector";

export type WorkLogProps = {
  tools: ToolCallProgress[];
  getBlob: (sha256: string) => Promise<Blob>;
  /** Opens the review drawer focused on one changed path. */
  onOpenDiff?: (path: string) => void;
  /** Turn timestamps used when no tool reported its own. */
  startedAt?: number | null;
  finishedAt?: number | null;
  /** Starts expanded; the live work log uses this, persisted turns do not. */
  defaultExpanded?: boolean;
};

/** Entries painted on the first page of an expanded work log. */
const PAGE_SIZE = 20;
/** Hard ceiling of entry rows mounted at once, whatever the history length. */
const MAX_WINDOW = 30;

type CountKey =
  | "file_read"
  | "file_change"
  | "command"
  | "web_search"
  | "web_fetch"
  | "file_search"
  | "todo_list"
  | "subagent"
  | "skill"
  | "dynamic";

const COUNT_LABEL: Record<CountKey, [string, string]> = {
  file_read: ["read", "reads"],
  file_change: ["edit", "edits"],
  command: ["command", "commands"],
  web_search: ["web search", "web searches"],
  web_fetch: ["fetch", "fetches"],
  file_search: ["search", "searches"],
  todo_list: ["todo", "todos"],
  subagent: ["subagent", "subagents"],
  skill: ["skill", "skills"],
  dynamic: ["dynamic tool", "dynamic tools"],
};

/** Maps a category to its summary bucket; compaction is not a work category. */
function countKey(
  category: ToolCallCategory | null | undefined,
): CountKey | null {
  switch (category) {
    case "file_read":
    case "file_change":
    case "command":
    case "web_search":
    case "web_fetch":
    case "file_search":
    case "todo_list":
    case "subagent":
    case "skill":
      return category;
    case "dynamic":
    case "unknown":
    case null:
    case undefined:
      return "dynamic";
    default:
      return null;
  }
}

function plural(count: number, [one, many]: [string, string]): string {
  return `${count} ${count === 1 ? one : many}`;
}

/** Formats an elapsed millisecond span without ever emitting `NaN`. */
function formatDuration(start: number, end: number): string {
  const span = Math.max(0, end - start);
  if (span < 1000) {
    return `${Math.round(span)}ms`;
  }
  if (span < 60_000) {
    return `${(span / 1000).toFixed(1)}s`;
  }
  const minutes = Math.floor(span / 60_000);
  const seconds = Math.round((span % 60_000) / 1000);
  return `${minutes}m ${seconds}s`;
}

function elapsedLabel(tools: ToolCallProgress[]): string {
  const starts = tools
    .map((tool) => tool.started_at)
    .filter((value): value is number => typeof value === "number");
  const finishes = tools
    .map((tool) => tool.finished_at)
    .filter((value): value is number => typeof value === "number");
  if (starts.length === 0 && finishes.length === 0) {
    return "no duration";
  }
  const start = starts.length > 0 ? Math.min(...starts) : Math.min(...finishes);
  const end = finishes.length > 0 ? Math.max(...finishes) : Math.max(...starts);
  return formatDuration(start, end);
}

function summaryParts(tools: ToolCallProgress[]): string[] {
  const counts: Record<CountKey, number> = {
    file_read: 0,
    file_change: 0,
    command: 0,
    web_search: 0,
    web_fetch: 0,
    file_search: 0,
    todo_list: 0,
    subagent: 0,
    skill: 0,
    dynamic: 0,
  };
  for (const tool of tools) {
    const key = countKey(tool.category);
    if (key) {
      counts[key] += 1;
    }
  }
  return (Object.keys(counts) as CountKey[])
    .filter((key) => counts[key] > 0)
    .map((key) => plural(counts[key], COUNT_LABEL[key]));
}

/** Chronological order by `started_at`, keeping input order for equal times. */
function chronological(tools: ToolCallProgress[]): ToolCallProgress[] {
  return tools
    .map((tool, index) => ({ tool, index }))
    .sort((left, right) => {
      const leftStart = left.tool.started_at ?? Number.POSITIVE_INFINITY;
      const rightStart = right.tool.started_at ?? Number.POSITIVE_INFINITY;
      if (leftStart !== rightStart) {
        return leftStart - rightStart;
      }
      return left.index - right.index;
    })
    .map((entry) => entry.tool);
}

function entryTitle(tool: ToolCallProgress): string {
  return tool.title?.trim() || tool.name?.trim() || "Tool call";
}

function EntryRow({
  tool,
  getBlob,
  onOpenDiff,
}: {
  tool: ToolCallProgress;
  getBlob: (sha256: string) => Promise<Blob>;
  onOpenDiff?: (path: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const category = tool.category ?? "unknown";
  // A row written before the classified vocabulary has no typed evidence, so
  // its preview and spilled output stay visible without a second expansion.
  const legacy = !tool.category || tool.category === "unknown";
  return (
    <li
      data-tool-call-id={tool.tool_call_id}
      className="rounded-md border border-border/60 bg-surface/40"
    >
      <button
        type="button"
        aria-expanded={open}
        className="flex w-full items-center gap-2 px-2 py-1 text-left"
        onClick={() => setOpen((current) => !current)}
      >
        <ChevronDown
          aria-hidden="true"
          className={cn(
            "size-3.5 shrink-0 text-muted-foreground transition-transform",
            open ? "rotate-0" : "-rotate-90",
          )}
        />
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-foreground">
          {entryTitle(tool)}
        </span>
        <span className="shrink-0 text-[0.65rem] text-muted-foreground">
          {TOOL_CATEGORY_LABEL[category]}
        </span>
        <Badge tone={tool.status === "failed" ? "danger" : "neutral"}>
          {tool.status}
        </Badge>
      </button>
      {legacy ? (
        <div className="flex flex-col gap-1 border-t border-border/40 px-2 py-1">
          {tool.output_preview ? (
            <pre className="max-h-40 overflow-auto break-all whitespace-pre-wrap font-mono text-xs text-muted-foreground">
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
        </div>
      ) : null}
      {open ? (
        <div className="max-h-80 overflow-auto border-t border-border/40 px-2 py-2">
          <ToolCallInspector
            tool={tool}
            getBlob={getBlob}
            onOpenDiff={onOpenDiff}
          />
        </div>
      ) : null}
    </li>
  );
}

/**
 * Collapsed one-line summary of a turn's tool calls. Expanding it mounts the
 * entries in chronological order, each independently expandable, inside a
 * bounded window. Entry rows stay unmounted while the log is collapsed, so a
 * long turn never pays for a hidden list.
 */
export function WorkLog({
  tools,
  getBlob,
  onOpenDiff,
  startedAt,
  finishedAt,
  defaultExpanded = false,
}: WorkLogProps) {
  const [expanded, setExpanded] = useState(defaultExpanded);
  const [windowStart, setWindowStart] = useState<number | null>(null);

  if (tools.length === 0) {
    return null;
  }

  const ordered = chronological(tools);
  const total = ordered.length;
  const initialStart = Math.max(0, total - PAGE_SIZE);
  const start =
    windowStart === null ? initialStart : Math.min(windowStart, initialStart);
  const windowSize = Math.min(MAX_WINDOW, total);
  const entries = ordered.slice(start, start + windowSize);
  const parts = summaryParts(tools).join(" · ");
  const duration =
    startedAt != null && finishedAt != null
      ? formatDuration(startedAt, finishedAt)
      : elapsedLabel(tools);

  return (
    <div className="flex flex-col gap-1.5">
      <button
        type="button"
        data-work-log-summary
        aria-expanded={expanded}
        aria-label={`Work log: ${parts || "no tool calls"}. Elapsed ${duration}.`}
        className="flex w-full flex-wrap items-center gap-x-2 gap-y-1 rounded-md border border-border/60 bg-surface-muted px-2 py-1 text-left text-xs text-muted-foreground hover:text-foreground"
        onClick={() => setExpanded((current) => !current)}
      >
        <ChevronDown
          aria-hidden="true"
          className={cn(
            "size-3.5 shrink-0 transition-transform",
            expanded ? "rotate-0" : "-rotate-90",
          )}
        />
        <span className="font-medium text-foreground">Work log</span>{" "}
        <span className="min-w-0">{parts || "No tool calls"}</span>{" "}
        <span className="ml-auto shrink-0 font-mono">{duration}</span>
      </button>
      {expanded ? (
        <div className="flex flex-col gap-1.5">
          {start > 0 ? (
            <Button
              size="sm"
              variant="outline"
              className="self-start"
              onClick={() => setWindowStart(Math.max(0, start - PAGE_SIZE))}
            >
              Show earlier entries
            </Button>
          ) : null}
          <ul className="flex min-w-0 flex-col gap-1.5">
            {entries.map((tool) => (
              <EntryRow
                key={tool.tool_call_id}
                tool={tool}
                getBlob={getBlob}
                onOpenDiff={onOpenDiff}
              />
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  );
}
