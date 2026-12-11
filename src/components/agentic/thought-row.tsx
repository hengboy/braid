import { ChevronRight, Lightbulb } from "lucide-react";
import { useState } from "react";
import { MarkdownText } from "./markdown-text";

function flattenThoughtPreview(reasoning: string): string {
  const flat = reasoning
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/[#>*_`~[\]]+/g, "")
    .replace(/\s+/g, " ")
    .trim();
  if (!flat) {
    return "Thought";
  }
  return flat.length > 120 ? `${flat.slice(0, 120)}…` : flat;
}

export function ThoughtRow({ reasoning }: { reasoning: string }) {
  const [open, setOpen] = useState(false);
  const preview = flattenThoughtPreview(reasoning);
  return (
    <details
      data-work-reasoning
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
      className="group/thought rounded-md text-xs text-muted-foreground"
    >
      <summary className="flex min-h-7 cursor-pointer list-none items-center gap-1.5 rounded-md px-1 py-0.5 select-none transition-colors hover:bg-surface-muted/45 hover:text-foreground [&::-webkit-details-marker]:hidden">
        <span className="flex w-6 shrink-0 items-center justify-center">
          <Lightbulb
            aria-hidden="true"
            className="size-3.5 text-muted-foreground/75"
          />
        </span>
        <span className="shrink-0 font-medium text-muted-foreground">
          Thought
        </span>
        {!open && preview !== "Thought" ? (
          <span className="min-w-0 flex-1 truncate text-muted-foreground/75">
            · {preview}
          </span>
        ) : (
          <span className="min-w-0 flex-1" />
        )}
        <ChevronRight
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground/65 transition-transform group-open/thought:rotate-90"
        />
      </summary>
      <div className="ms-7 mt-1 max-h-96 overflow-auto border-l border-border/50 py-1 pl-3 select-text">
        <MarkdownText
          text={reasoning}
          className="text-xs leading-relaxed text-muted-foreground"
        />
      </div>
    </details>
  );
}
