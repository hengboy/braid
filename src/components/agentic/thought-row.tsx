import { ChevronRight, Lightbulb } from "lucide-react";
import { useState } from "react";
import { cn } from "@/lib/utils";
import { MarkdownText } from "./markdown-text";
import { formatMessageTime } from "./message-bubble";

function flattenThoughtPreview(reasoning: string): string {
  const withoutFences = reasoning.replace(/```[\s\S]*?```/g, " ");
  const firstLine =
    withoutFences
      .split(/\r?\n+/)
      .map((line) =>
        line
          .replace(/[#>*_`~[\]]+/g, "")
          .replace(/\s+/g, " ")
          .trim(),
      )
      .find(Boolean) ?? "";
  if (!firstLine) {
    return "";
  }
  return firstLine.length > 120 ? `${firstLine.slice(0, 120)}…` : firstLine;
}

/**
 * Single collapsible reasoning row aligned to the shared 30px work-row axis
 * (`w-6` icon slot + `gap-1.5`). Keeps Braid's native `Lightbulb` icon for both
 * live streaming and completed thinking segments, and preserves native
 * `<details data-work-reasoning>` semantics.
 */
export function ThoughtRow({
  reasoning,
  live = false,
  timestamp,
  defaultExpanded = false,
  variant = "nested",
}: {
  reasoning: string;
  live?: boolean;
  timestamp?: number | null;
  defaultExpanded?: boolean;
  /**
   * `"timeline"` renders the standalone t3code-aligned row (preview-only header
   * when collapsed, switching to `Thought`/`Thinking` when expanded, and mounts
   * the Markdown body on demand). `"nested"` keeps the compact `Thought · preview`
   * header inside `WorkLog` and `SubagentPanel`.
   */
  variant?: "timeline" | "nested";
}) {
  const [open, setOpen] = useState(defaultExpanded);
  const preview = flattenThoughtPreview(reasoning);
  const label = live ? "Thinking" : "Thought";
  const collapsedText = preview || label;
  const timeLabel = formatMessageTime(timestamp);
  const isTimeline = variant === "timeline";
  const mountBody = !isTimeline || open;

  return (
    <details
      data-work-reasoning
      data-live-thinking={live ? "" : undefined}
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
      className="group/thought min-w-0 px-0.5 py-0.5"
    >
      <summary
        aria-label={open ? "Hide full reasoning" : "Show full reasoning"}
        className="flex min-h-6 w-full cursor-pointer list-none items-center gap-1.5 rounded-md py-0.5 text-left text-sm leading-relaxed text-muted-foreground select-none transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-focus/70 [&::-webkit-details-marker]:hidden"
      >
        <span className="flex w-6 shrink-0 items-center justify-center">
          <Lightbulb
            aria-hidden="true"
            className={cn(
              "size-4 transition-colors",
              live
                ? "text-muted-foreground/85"
                : "text-muted-foreground/75 group-hover/thought:text-foreground/85",
            )}
          />
        </span>
        {isTimeline ? (
          open ? (
            <span
              className={cn(
                "min-w-0 flex-1 truncate font-medium",
                live ? "braid-thinking-shimmer" : "text-muted-foreground",
              )}
            >
              {label}
            </span>
          ) : (
            <span
              className={cn(
                "min-w-0 flex-1 truncate font-normal",
                live ? "braid-thinking-shimmer" : "text-muted-foreground",
              )}
            >
              {collapsedText}
            </span>
          )
        ) : (
          <>
            <span className="shrink-0 font-medium text-muted-foreground">
              {label}
            </span>
            {!open && preview ? (
              <span className="min-w-0 flex-1 truncate text-muted-foreground/75">
                · {preview}
              </span>
            ) : (
              <span className="min-w-0 flex-1" />
            )}
          </>
        )}
        {live ? <span className="sr-only">Live</span> : null}
        <span className="flex shrink-0 items-center gap-2 pl-2">
          {timeLabel ? (
            <time className="text-xs tabular-nums whitespace-nowrap text-muted-foreground/70 opacity-0 transition-opacity duration-150 group-hover/thought:opacity-100 group-focus-within/thought:opacity-100">
              {timeLabel}
            </time>
          ) : null}
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 text-muted-foreground/55 transition-transform duration-200 group-open/thought:rotate-90 group-open/thought:text-muted-foreground",
            )}
          />
        </span>
      </summary>
      {mountBody ? (
        <div className="ms-7.5 mt-1.5 mb-1 max-h-96 overflow-auto border-l border-border/50 py-1 pl-3 select-text">
          <MarkdownText
            text={reasoning}
            className="text-xs leading-relaxed text-muted-foreground"
          />
        </div>
      ) : null}
    </details>
  );
}
