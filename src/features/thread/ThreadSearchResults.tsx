import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, ThreadSearchResult } from "@braid/protocol-ts";
import { cn } from "@/lib/utils";

export type ThreadSearchResultsProps = {
  results: ThreadSearchResult[];
  /** Visible projects, used to label each result's project. */
  projects: Project[];
  /** Label of the hidden No Project space. */
  noProjectLabel?: string;
  highlightedIndex: number;
  onSelect: (result: ThreadSearchResult) => void;
  onHighlight?: (index: number) => void;
};

/** Human-readable project label for one search result. */
function projectLabel(
  projectId: string,
  projects: Project[],
  noProjectLabel: string,
): string {
  if (projectId === NO_PROJECT_ID) {
    return noProjectLabel;
  }
  return (
    projects.find((project) => project.project_id === projectId)?.name ??
    projectId
  );
}

/**
 * Bounded search result list. It replaces the regular sidebar list while a
 * query is active, naming each row's project, its match kind and whether the
 * thread is archived; the highlighted row is the one Enter opens.
 */
export function ThreadSearchResults({
  results,
  projects,
  noProjectLabel = "No Project",
  highlightedIndex,
  onSelect,
  onHighlight,
}: ThreadSearchResultsProps) {
  return (
    <div
      role="listbox"
      aria-label="Search results"
      className="flex flex-col gap-0.5"
    >
      {results.map((result, index) => {
        const archived =
          result.archived_at !== null && result.archived_at !== undefined;
        return (
          <div
            key={result.thread_id}
            role="option"
            tabIndex={0}
            data-thread-id={result.thread_id}
            data-match-kind={result.match_kind}
            data-archived={archived ? "true" : "false"}
            data-project-id={result.project_id}
            aria-selected={index === highlightedIndex}
            onClick={() => onSelect(result)}
            onMouseEnter={() => onHighlight?.(index)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                onSelect(result);
              }
            }}
            className={cn(
              "flex cursor-default flex-col gap-0.5 rounded-md px-2 py-1.5 text-left transition-colors",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
              index === highlightedIndex
                ? "bg-surface-muted text-foreground"
                : "text-muted-foreground hover:bg-surface-muted/60",
            )}
          >
            <span className="truncate text-sm">{result.title}</span>
            <span className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <span>
                {result.match_kind === "title"
                  ? "Title match"
                  : "Message match"}
              </span>
              <span aria-hidden="true">·</span>
              <span>
                {projectLabel(result.project_id, projects, noProjectLabel)}
              </span>
              {archived ? (
                <>
                  <span aria-hidden="true">·</span>
                  <span>Archived</span>
                </>
              ) : null}
            </span>
          </div>
        );
      })}
      {results.length === 0 ? (
        <div
          role="presentation"
          className="px-2 py-1 text-xs text-muted-foreground"
        >
          No matching threads.
        </div>
      ) : null}
    </div>
  );
}
