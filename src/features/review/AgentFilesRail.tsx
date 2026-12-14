import type { DiffFileSummary } from "@braid/protocol-ts";
import type { CSSProperties } from "react";
import { cn } from "@/lib/utils";
import { FileKindIcon, fileKind } from "./fileIcons";

/**
 * Fixed rail beside the stacked diff. It lists the changed files of the loaded
 * page, marks the file currently in view and reports the whole-diff totals when
 * the host supplied them, while the owning viewer keeps every width decision
 * (the rail only receives the resulting `style`).
 */
export type AgentFilesRailProps = {
  files: DiffFileSummary[];
  activeIndex: number;
  loading?: boolean;
  onSelect?: (index: number) => void;
  totalFiles?: number | null;
  totalAdditions?: number | null;
  totalDeletions?: number | null;
  /** Inline width and clamp the owning viewer computed for the rail element. */
  style?: CSSProperties;
};

function baseName(path: string): string {
  const parts = path.split("/");
  return parts[parts.length - 1] ?? path;
}

/** Project-relative directory of a changed path, without the file name. */
function directoryName(path: string): string {
  const parts = path.split("/");
  parts.pop();
  return parts.join("/");
}

function fileCountLabel(count: number): string {
  return count === 1 ? "1 file" : `${count} files`;
}

export function AgentFilesRail({
  files,
  activeIndex,
  loading = false,
  onSelect,
  totalFiles,
  totalAdditions,
  totalDeletions,
  style,
}: AgentFilesRailProps) {
  const additions =
    totalAdditions ?? files.reduce((sum, file) => sum + file.additions, 0);
  const deletions =
    totalDeletions ?? files.reduce((sum, file) => sum + file.deletions, 0);
  const count = totalFiles ?? files.length;

  return (
    <aside
      aria-label="Agent Edit Files"
      style={style}
      className="flex min-h-0 shrink-0 flex-col bg-surface"
    >
      <header className="flex items-center justify-between gap-2 border-b border-border px-2 py-1.5">
        <span className="text-xs font-semibold text-foreground">
          Agent Edit Files
        </span>
        <span className="text-[11px] text-muted-foreground">
          {loading ? "—" : fileCountLabel(files.length)}
        </span>
      </header>
      {loading || files.length === 0 ? (
        <div className="min-h-0 flex-1 overflow-y-auto px-2 py-1">
          <p className="text-xs text-muted-foreground">
            {loading ? "Reading diff…" : "No changed files."}
          </p>
        </div>
      ) : (
        <ul className="min-h-0 flex-1 overflow-y-auto py-1">
          {files.map((file, index) => {
            const active = index === activeIndex;
            const directory = directoryName(file.path);
            return (
              <li key={file.path}>
                <button
                  type="button"
                  data-rail-file={file.path}
                  title={file.path}
                  aria-current={active ? "true" : undefined}
                  onClick={() => onSelect?.(index)}
                  className={cn(
                    "flex w-full items-center gap-2 px-2 py-1 text-left",
                    active
                      ? "bg-surface-muted text-foreground"
                      : "text-muted-foreground hover:bg-surface-muted/60",
                  )}
                >
                  <FileKindIcon
                    kind={fileKind(file.path)}
                    className="size-3.5 shrink-0"
                  />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate font-mono text-xs text-foreground">
                      {baseName(file.path)}
                    </span>
                    {directory ? (
                      <span className="truncate font-mono text-[11px] text-muted-foreground">
                        {directory}
                      </span>
                    ) : null}
                  </span>
                  {file.additions > 0 ? (
                    <span className="shrink-0 text-[11px] text-success">
                      +{file.additions}
                    </span>
                  ) : null}
                  {file.deletions > 0 ? (
                    <span className="shrink-0 text-[11px] text-danger">
                      −{file.deletions}
                    </span>
                  ) : null}
                </button>
              </li>
            );
          })}
        </ul>
      )}
      <footer className="flex items-center justify-between gap-2 border-t border-border px-2 py-1.5 text-[11px] text-muted-foreground">
        {loading ? (
          <span>Reading diff…</span>
        ) : files.length === 0 ? (
          <span>{fileCountLabel(0)}</span>
        ) : (
          <>
            <span>{fileCountLabel(count)}</span>
            <span className="flex items-center gap-1">
              <span className="text-success">+{additions}</span>
              <span className="text-danger">−{deletions}</span>
            </span>
          </>
        )}
      </footer>
    </aside>
  );
}
