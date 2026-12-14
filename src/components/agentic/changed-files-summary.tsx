import { ChevronRight, FileDiff, FilePenLine } from "lucide-react";
import { useState } from "react";
import { cn } from "@/lib/utils";
import type { CommitFileEntry } from "./completion-report";
import type { OpenFileHandler } from "./open-file";
import { type FileDiffEntry, splitFilePath } from "./tool-diff";

/** Colorized unified git diff block shared by edit tool groups and changed-files cards. */
export function UnifiedDiffView({ diff }: { diff: string }) {
  if (!diff.trim()) {
    return (
      <p className="px-2.5 py-2 text-xs text-muted-foreground">
        No unified diff available.
      </p>
    );
  }
  const lines = diff.replace(/\r\n/g, "\n").split("\n");
  return (
    <div className="chat-code-scroll max-h-72 overflow-auto bg-surface/80 font-mono text-xs leading-relaxed select-text">
      {lines.map((line, index) => {
        const cls = line.startsWith("@@")
          ? "bg-accent/10 text-accent py-0.5"
          : line.startsWith("+++") || line.startsWith("---")
            ? "text-muted-foreground/75"
            : line.startsWith("+")
              ? "bg-success-surface/60 text-success"
              : line.startsWith("-")
                ? "bg-danger-surface/60 text-danger"
                : "text-muted-foreground";
        return (
          <div
            key={index}
            className={cn("min-w-max px-2.5 whitespace-pre", cls)}
          >
            {line || " "}
          </div>
        );
      })}
    </div>
  );
}

export function ExpandableFileDiffRow({
  entry,
  onOpenDiff,
}: {
  entry: FileDiffEntry;
  onOpenDiff?: (path: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const { dir, base } = splitFilePath(entry.path);
  return (
    <div className="min-w-0">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        className="group/file-row flex min-h-7 w-full items-center gap-2 rounded-md px-1.5 py-1 text-left transition-colors hover:bg-surface-muted/65"
      >
        <FilePenLine
          aria-hidden="true"
          className="size-3.5 shrink-0 text-warning/90"
        />
        <span
          title={entry.path}
          className="min-w-0 flex-1 truncate font-mono text-xs"
        >
          {dir ? <span className="text-muted-foreground">{dir}</span> : null}
          <span className="font-medium text-foreground">{base}</span>
        </span>
        <span className="inline-flex shrink-0 items-center gap-2">
          {entry.isNew ? (
            <span className="rounded border border-success/35 bg-success-surface px-1 font-mono text-3xs text-success">
              NEW
            </span>
          ) : null}
          {entry.editCount > 1 ? (
            <span className="rounded border border-border bg-surface-muted px-1 font-mono text-3xs text-muted-foreground">
              {entry.editCount} edits
            </span>
          ) : null}
          <span className="inline-flex items-center gap-1 font-mono text-2xs tabular-nums">
            <span className="text-success">+{entry.additions}</span>
            <span className="text-danger">-{entry.deletions}</span>
          </span>
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 text-muted-foreground/60 transition-transform",
              open && "rotate-90 text-muted-foreground",
            )}
          />
        </span>
      </button>
      {open ? (
        <div className="mt-1 mb-1.5 ml-5 overflow-hidden rounded-lg border border-border/70 bg-surface">
          <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-surface-muted/55 px-2.5 py-1.5 font-mono text-2xs text-muted-foreground">
            <span className="min-w-0 truncate">
              {entry.path}
              {entry.editCount > 1 ? ` · ${entry.editCount} edits` : ""}
            </span>
            <span className="inline-flex shrink-0 items-center gap-2">
              <span className="text-success">+{entry.additions}</span>
              <span className="text-danger">-{entry.deletions}</span>
              {onOpenDiff ? (
                <button
                  type="button"
                  onClick={() => onOpenDiff(entry.path)}
                  className="rounded px-1.5 py-0.5 font-sans text-2xs font-medium text-accent transition-colors hover:bg-accent/15"
                >
                  Open diff
                </button>
              ) : null}
            </span>
          </div>
          <UnifiedDiffView diff={entry.diff} />
        </div>
      ) : null}
    </div>
  );
}

/**
 * Turn-end changed files summary aggregated from real `file_change` tools.
 * Deduplicates by path, totals `+additions / -deletions`, and lets each row
 * expand inline to inspect its merged unified git diff.
 */
export function ChangedFilesSummaryCard({
  files,
  onOpenDiff,
  defaultExpanded = true,
}: {
  files: FileDiffEntry[];
  onOpenDiff?: (path?: string | null) => void;
  defaultExpanded?: boolean;
}) {
  const [expanded, setExpanded] = useState(defaultExpanded);
  if (files.length === 0) {
    return null;
  }
  const totalAdditions = files.reduce((sum, item) => sum + item.additions, 0);
  const totalDeletions = files.reduce((sum, item) => sum + item.deletions, 0);

  return (
    <section
      data-changed-files-summary
      aria-label="Changed files"
      className="mt-2 overflow-hidden rounded-lg border border-border/75 bg-surface/80"
    >
      <div className="flex items-center justify-between gap-2 bg-surface-muted/45 px-3 py-2">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-w-0 flex-1 items-center gap-2 text-left text-xs font-medium text-foreground"
        >
          <FileDiff
            aria-hidden="true"
            className="size-3.5 shrink-0 text-warning"
          />
          <span>Changed files</span>
          <span className="font-normal text-muted-foreground">
            {files.length} {files.length === 1 ? "file" : "files"}
          </span>
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 text-muted-foreground/70 transition-transform",
              expanded && "rotate-90",
            )}
          />
        </button>
        <div className="flex shrink-0 items-center gap-2.5">
          <span className="inline-flex items-center gap-1.5 font-mono text-2xs tabular-nums">
            <span className="text-success">+{totalAdditions}</span>
            <span className="text-danger">-{totalDeletions}</span>
          </span>
          {onOpenDiff ? (
            <button
              type="button"
              onClick={() => onOpenDiff()}
              className="rounded-md border border-accent/30 bg-accent/10 px-2 py-0.5 text-2xs font-medium text-accent transition-colors hover:bg-accent/15"
            >
              Open Review
            </button>
          ) : null}
        </div>
      </div>
      {expanded ? (
        <div className="flex flex-col gap-0.5 border-t border-border/60 px-1.5 py-1.5">
          {files.map((entry) => (
            <ExpandableFileDiffRow
              key={entry.path}
              entry={entry}
              onOpenDiff={onOpenDiff ? (p) => onOpenDiff(p) : undefined}
            />
          ))}
        </div>
      ) : null}
    </section>
  );
}

/**
 * Commit / file-list variant of the `Changed files` summary card used when
 * rendering a path-list block without git diff line statistics.
 */
export function CommitFileListCard({
  files,
  onOpenFile,
  onOpenDiff,
}: {
  files: CommitFileEntry[];
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  const [expanded, setExpanded] = useState(true);
  if (files.length === 0) {
    return null;
  }
  return (
    <section
      data-commit-files-summary
      aria-label="Changed files"
      className="my-2.5 overflow-hidden rounded-lg border border-border/75 bg-surface/80"
    >
      <div className="flex items-center justify-between gap-2 bg-surface-muted/45 px-3 py-2">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-w-0 flex-1 items-center gap-2 text-left text-xs font-medium text-foreground"
        >
          <FileDiff
            aria-hidden="true"
            className="size-3.5 shrink-0 text-warning"
          />
          <span>Changed files</span>
          <span className="font-normal text-muted-foreground">
            {files.length} {files.length === 1 ? "file" : "files"}
          </span>
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 text-muted-foreground/70 transition-transform",
              expanded && "rotate-90",
            )}
          />
        </button>
        {onOpenDiff ? (
          <button
            type="button"
            onClick={() => onOpenDiff()}
            className="rounded-md border border-accent/30 bg-accent/10 px-2 py-0.5 text-2xs font-medium text-accent transition-colors hover:bg-accent/15"
          >
            Open Review
          </button>
        ) : null}
      </div>
      {expanded ? (
        <div className="flex flex-col gap-0.5 border-t border-border/60 px-1.5 py-1.5">
          {files.map((file) => {
            const { dir, base } = splitFilePath(file.path);
            const clickable = Boolean(onOpenFile || onOpenDiff);
            return (
              <div
                key={file.path}
                className="flex min-h-7 items-center gap-2 rounded-md px-1.5 py-1 text-xs transition-colors hover:bg-surface-muted/55"
              >
                <FilePenLine
                  aria-hidden="true"
                  className="size-3.5 shrink-0 text-warning/90"
                />
                {clickable ? (
                  <button
                    type="button"
                    title={file.path}
                    onClick={() =>
                      onOpenFile
                        ? onOpenFile(file.path)
                        : onOpenDiff?.(file.path)
                    }
                    className="min-w-0 flex-1 truncate text-left font-mono text-xs hover:underline"
                  >
                    {dir ? (
                      <span className="text-muted-foreground">{dir}</span>
                    ) : null}
                    <span className="font-medium text-foreground">{base}</span>
                  </button>
                ) : (
                  <span
                    title={file.path}
                    className="min-w-0 flex-1 truncate font-mono text-xs"
                  >
                    {dir ? (
                      <span className="text-muted-foreground">{dir}</span>
                    ) : null}
                    <span className="font-medium text-foreground">{base}</span>
                  </span>
                )}
                <span className="inline-flex shrink-0 items-center gap-1.5">
                  {file.isNew ? (
                    <span className="rounded border border-success/35 bg-success-surface px-1 font-mono text-3xs text-success">
                      NEW
                    </span>
                  ) : null}
                  {file.note ? (
                    <span className="rounded border border-border bg-surface-muted px-1.5 py-0.5 text-2xs text-muted-foreground">
                      {file.note}
                    </span>
                  ) : null}
                </span>
              </div>
            );
          })}
        </div>
      ) : null}
    </section>
  );
}
