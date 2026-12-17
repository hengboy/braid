import type { DiffFileSummary } from "@braid/protocol-ts";
import { X } from "lucide-react";
import { type CSSProperties, useMemo, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { FileKindIcon, fileKind } from "./fileIcons";

/**
 * Fixed rail beside the stacked diff. It lists every changed file of the whole
 * diff, filters its own rows by path, marks the file currently in view and
 * reports the whole-diff totals when the host supplied them, while the owning
 * viewer keeps every width decision (the rail only receives the resulting
 * `style`).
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

function fileCountLabel(count: number, t: Translate): string {
  return count === 1 ? t("1 file") : t("{count} files", { count });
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
  const t = useT();
  const [filter, setFilter] = useState("");
  const additions =
    totalAdditions ?? files.reduce((sum, file) => sum + file.additions, 0);
  const deletions =
    totalDeletions ?? files.reduce((sum, file) => sum + file.deletions, 0);
  const count = totalFiles ?? files.length;
  const query = filter.trim().toLowerCase();
  // The index a row reports stays the original one, because the diff column is
  // indexed by the unfiltered list.
  const rows = useMemo(() => {
    const indexed = files.map((file, index) => ({ file, index }));
    if (!query) {
      return indexed;
    }
    return indexed.filter(({ file }) =>
      file.path.toLowerCase().includes(query),
    );
  }, [files, query]);

  return (
    <aside
      aria-label={t("Agent Edit Files")}
      style={style}
      className="flex min-h-0 shrink-0 flex-col bg-surface"
    >
      <header className="flex items-center justify-between gap-2 border-b border-border px-2 py-1.5">
        <span className="text-xs font-semibold text-foreground">
          {t("Agent Edit Files")}
        </span>
        <Badge
          tone="neutral"
          className="px-1.5 py-0 font-mono text-[11px] tabular-nums"
        >
          {loading
            ? "—"
            : query
              ? `${rows.length}/${files.length}`
              : fileCountLabel(files.length, t)}
        </Badge>
      </header>
      <div className="flex items-center gap-1 border-b border-border px-2 py-1">
        <input
          type="search"
          aria-label={t("Filter Agent Edit Files")}
          placeholder={t("Filter files…")}
          value={filter}
          onChange={(event) => setFilter(event.target.value)}
          className="min-w-0 flex-1 rounded border border-border bg-surface px-1.5 py-0.5 text-xs text-foreground placeholder:text-muted-foreground focus-visible:border-accent focus-visible:outline-none"
        />
        {filter ? (
          <button
            type="button"
            aria-label={t("Clear filter")}
            title={t("Clear filter")}
            onClick={() => setFilter("")}
            className="flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent"
          >
            <X aria-hidden="true" className="size-3" />
          </button>
        ) : null}
      </div>
      {loading ? (
        <div className="min-h-0 flex-1 overflow-y-auto px-2 py-1">
          <p className="text-xs text-muted-foreground">{t("Reading diff…")}</p>
        </div>
      ) : files.length === 0 ? (
        <div className="min-h-0 flex-1 overflow-y-auto px-2 py-1">
          <p className="text-xs text-muted-foreground">
            {t("No changed files.")}
          </p>
        </div>
      ) : rows.length === 0 ? (
        <div className="min-h-0 flex-1 overflow-y-auto px-2 py-1">
          <p className="text-xs text-muted-foreground">
            {t("No matching files.")}
          </p>
        </div>
      ) : (
        <ul className="min-h-0 flex-1 overflow-y-auto py-1">
          {rows.map(({ file, index }) => {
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
                    "relative flex w-full items-center gap-2 py-1 pr-2 pl-2.5 text-left transition-colors",
                    active
                      ? "bg-surface-muted text-foreground"
                      : "text-muted-foreground hover:bg-surface-muted/60",
                  )}
                >
                  <span
                    aria-hidden="true"
                    className={cn(
                      "absolute inset-y-0.5 left-0 w-0.5 rounded-full",
                      active ? "bg-accent" : "bg-transparent",
                    )}
                  />
                  <FileKindIcon
                    kind={fileKind(file.path)}
                    className="size-3.5 shrink-0"
                  />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span
                      className={cn(
                        "truncate font-mono text-xs",
                        active
                          ? "font-medium text-foreground"
                          : "text-foreground/85",
                      )}
                    >
                      {baseName(file.path)}
                    </span>
                    {directory ? (
                      <span className="truncate font-mono text-[11px] text-muted-foreground/80">
                        {directory}
                      </span>
                    ) : null}
                  </span>
                  {file.additions > 0 ? (
                    <span className="shrink-0 font-mono text-[11px] tabular-nums text-success">
                      +{file.additions}
                    </span>
                  ) : null}
                  {file.deletions > 0 ? (
                    <span className="shrink-0 font-mono text-[11px] tabular-nums text-danger">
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
          <span>{t("Reading diff…")}</span>
        ) : files.length === 0 ? (
          <span>{fileCountLabel(0, t)}</span>
        ) : (
          <>
            <span>{fileCountLabel(count, t)}</span>
            <span className="flex items-center gap-1 font-mono tabular-nums">
              <span className="text-success">+{additions}</span>
              <span className="text-danger">−{deletions}</span>
            </span>
          </>
        )}
      </footer>
    </aside>
  );
}
