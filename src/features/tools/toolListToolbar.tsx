import type { Project } from "@braid/protocol-ts";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";

/** Project filter value that keeps every project in scope. */
export const ALL_PROJECTS = "all";
/** Sort value keeping the host's own order. */
export const SORT_RECENT = "recent";
/** Sort value ordering rows by title. */
export const SORT_TITLE = "title";

export type SortOrder = typeof SORT_RECENT | typeof SORT_TITLE;

/** The loaded row shape both tool pages filter and sort by title. */
export type ToolListItem = { title: string };

/** Only a web address becomes a navigable external link. */
export function isExternalUrl(url: string): boolean {
  try {
    const parsed = new URL(url);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

/** Shared toolbar control frame so the native pickers match the page. */
const PICKER_CLASS =
  "h-8 rounded-md border border-border bg-surface-raised px-2 text-xs text-foreground transition-colors hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

/**
 * The toolbar both tool pages share: one title search, one Recent/Title sort
 * and one project filter. It only rearranges already-loaded per-project results
 * and never triggers a read.
 */
export function ToolListToolbar({
  search,
  onSearchChange,
  sort,
  onSortChange,
  projectFilter,
  onProjectFilterChange,
  projects,
  searchLabel,
  sortLabel,
}: {
  search: string;
  onSearchChange: (value: string) => void;
  sort: SortOrder;
  onSortChange: (value: SortOrder) => void;
  projectFilter: string;
  onProjectFilterChange: (value: string) => void;
  projects: Project[];
  /** Accessible name of the search field, such as `Search pull requests`. */
  searchLabel: string;
  /** Accessible name of the sort picker, such as `Sort pull requests`. */
  sortLabel: string;
}) {
  const t = useT();
  return (
    <div className="mt-3 flex flex-wrap items-center gap-2">
      <Input
        type="search"
        aria-label={searchLabel}
        placeholder={t("Search titles…")}
        value={search}
        onChange={(event) => onSearchChange(event.target.value)}
        autoComplete="off"
        className="h-8 min-w-40 flex-1 text-xs"
      />
      <select
        aria-label={sortLabel}
        className={PICKER_CLASS}
        value={sort}
        onChange={(event) => onSortChange(event.target.value as SortOrder)}
      >
        <option value={SORT_RECENT}>{t("Recent")}</option>
        <option value={SORT_TITLE}>{t("Title")}</option>
      </select>
      <select
        aria-label={t("Filter projects")}
        className={PICKER_CLASS}
        value={projectFilter}
        onChange={(event) => onProjectFilterChange(event.target.value)}
      >
        <option value={ALL_PROJECTS}>{t("All projects")}</option>
        {projects.map((project) => (
          <option key={project.project_id} value={project.project_id}>
            {project.name}
          </option>
        ))}
      </select>
    </div>
  );
}

/** The structural part of one per-project read both pages rely on. */
export type ToolQueryResult<TData> = {
  data?: TData;
  isError?: boolean;
  isPending?: boolean;
};

/** One project's loaded, filtered and sorted rows. */
export type ToolListSection<TData, TRow> = {
  project: Project;
  result: ToolQueryResult<TData> | undefined;
  data: TData | undefined;
  unavailable: boolean;
  rows: TRow[];
};

/**
 * Derive the visible sections and the page-level empty result from the loaded
 * per-project reads. Rows keep the host order unless the Title sort is chosen,
 * and a section survives an active search only while it has matches or the
 * project read failed. Search and the Title sort run over every loaded row, so
 * a match beyond the render cap still counts; only the rendered rows are capped.
 */
export function buildToolListSections<
  TData extends { unavailable: boolean },
  TRow extends ToolListItem,
>({
  projects,
  results,
  projectFilter,
  search,
  sort,
  limit,
  items,
}: {
  projects: Project[];
  results: ReadonlyArray<ToolQueryResult<TData> | undefined>;
  projectFilter: string;
  search: string;
  sort: SortOrder;
  /** Most rows one project contributes to the page. */
  limit: number;
  /** The loaded rows of one project read before filtering. */
  items: (data: TData) => TRow[];
}) {
  const needle = search.trim().toLocaleLowerCase();
  const visibleProjects =
    projectFilter === ALL_PROJECTS
      ? projects
      : projects.filter((project) => project.project_id === projectFilter);

  const built = visibleProjects.map((project) => {
    const result = results[projects.indexOf(project)];
    const data = result?.data;
    const unavailable = result?.isError === true || data?.unavailable === true;
    const loaded = data ? items(data) : [];
    const matched = loaded.filter((row) =>
      needle === "" ? true : row.title.toLocaleLowerCase().includes(needle),
    );
    const ordered =
      sort === SORT_TITLE
        ? [...matched].sort((left, right) =>
            left.title
              .toLocaleLowerCase()
              .localeCompare(right.title.toLocaleLowerCase()),
          )
        : matched;
    return {
      section: {
        project,
        result,
        data,
        unavailable,
        rows: ordered.slice(0, limit),
      },
      matchedCount: matched.length,
    };
  });
  const sections: ToolListSection<TData, TRow>[] = built.map(
    (entry) => entry.section,
  );

  // Count every filtered row, not just the rendered window: `noMatches` means
  // rows existed in the active scope but all were filtered out, so a match past
  // the render cap must not report "no matches".
  const matchedTotal = built.reduce(
    (count, entry) => count + entry.matchedCount,
    0,
  );
  const loadedTotal = sections.reduce(
    (count, section) => count + (section.data ? items(section.data).length : 0),
    0,
  );
  const anyPending = sections.some(
    (section) => !section.data && !section.unavailable,
  );
  const anyUnavailable = sections.some((section) => section.unavailable);
  // Rows existed in the active scope but every one was filtered out, so the
  // page reports one result instead of empty sections. A project that simply
  // has no rows keeps its own empty sentence.
  const noMatches =
    loadedTotal > 0 && matchedTotal === 0 && !anyPending && !anyUnavailable;
  const rendered = sections.filter(
    (section) =>
      section.unavailable || needle === "" || section.rows.length > 0,
  );

  return { sections, rendered, noMatches };
}
