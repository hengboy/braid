import type { Project } from "@braid/protocol-ts";
import { Check, ChevronDown } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

/** Project filter value that keeps every project in scope. */
export const ALL_PROJECTS = "all";
/** Sort value keeping the host's own order. */
export const SORT_RECENT = "recent";
/** Sort value ordering rows by title. */
export const SORT_TITLE = "title";

export type SortOrder = typeof SORT_RECENT | typeof SORT_TITLE;

/** The loaded row shape both tool pages filter and sort by title. */
export type ToolListItem = { title: string };

/** Per-project summary the custom switcher shows beside each option. */
export type ToolProjectStatus = {
  count?: number;
  unavailable?: boolean;
};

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

const PROJECT_COLOR_CLASSES = [
  "bg-accent",
  "bg-success",
  "bg-warning",
  "bg-danger",
  "bg-muted-foreground",
] as const;

/** Stable colour token per project id so the same project reads the same. */
export function projectColorClass(projectId: string): string {
  let hash = 0;
  for (let index = 0; index < projectId.length; index += 1) {
    hash = (hash * 31 + projectId.charCodeAt(index)) >>> 0;
  }
  return PROJECT_COLOR_CLASSES[hash % PROJECT_COLOR_CLASSES.length];
}

/** One colour dot shared by the trigger and the project options. */
export function ProjectColorDot({
  projectId,
  className,
}: {
  projectId: string;
  className?: string;
}) {
  return (
    <span
      aria-hidden="true"
      data-project-color={projectId}
      className={cn(
        "size-2 shrink-0 rounded-full",
        projectColorClass(projectId),
        className,
      )}
    />
  );
}

type SwitcherOption = {
  value: string;
  label: string;
  count?: number;
  unavailable: boolean;
  projectId?: string;
};

/**
 * Custom project switcher pill. A popover lists every project with its row
 * count and unavailable state; the trigger closes on outside press, Escape and
 * a pick, and ArrowUp/ArrowDown/Enter drive the same choices from the keyboard.
 */
export function ProjectSwitcher({
  projects,
  value,
  onChange,
  projectStatus,
  label,
}: {
  projects: Project[];
  value: string;
  onChange: (next: string) => void;
  projectStatus?: Record<string, ToolProjectStatus>;
  label?: string;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const accessibleLabel = label ?? t("Filter projects");

  const options = useMemo<SwitcherOption[]>(() => {
    const totalCount = projects.reduce((total, project) => {
      const count = projectStatus?.[project.project_id]?.count ?? 0;
      return total + count;
    }, 0);
    return [
      {
        value: ALL_PROJECTS,
        label: t("All projects"),
        count: totalCount,
        unavailable: false,
      },
      ...projects.map((project) => ({
        value: project.project_id,
        label: project.name,
        count: projectStatus?.[project.project_id]?.count,
        unavailable: projectStatus?.[project.project_id]?.unavailable === true,
        projectId: project.project_id,
      })),
    ];
  }, [projects, projectStatus, t]);

  const selectedIndex = Math.max(
    0,
    options.findIndex((option) => option.value === value),
  );
  const selectedOption = options[selectedIndex] ?? options[0];

  useEffect(() => {
    if (!open) {
      return;
    }
    setActiveIndex(selectedIndex);
  }, [open, selectedIndex]);

  useEscapeDismiss(open, () => setOpen(false));

  useEffect(() => {
    if (!open) {
      return;
    }
    const handlePointerDown = (event: PointerEvent) => {
      if (
        rootRef.current &&
        event.target instanceof Node &&
        !rootRef.current.contains(event.target)
      ) {
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", handlePointerDown);
    return () => document.removeEventListener("pointerdown", handlePointerDown);
  }, [open]);

  const choose = (next: string) => {
    onChange(next);
    setOpen(false);
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    if (event.key === "Escape") {
      if (open) {
        event.preventDefault();
        setOpen(false);
      }
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open) {
        setOpen(true);
        setActiveIndex(selectedIndex);
        return;
      }
      const direction = event.key === "ArrowDown" ? 1 : -1;
      setActiveIndex((current) => {
        if (options.length === 0) {
          return 0;
        }
        return (current + direction + options.length) % options.length;
      });
      return;
    }
    if (event.key === "Enter" || event.key === " ") {
      if (open && options.length > 0) {
        event.preventDefault();
        choose(options[activeIndex]?.value ?? ALL_PROJECTS);
      }
    }
  };

  return (
    <div ref={rootRef} className="relative" data-testid="project-switcher">
      <button
        type="button"
        aria-label={accessibleLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        onKeyDown={handleKeyDown}
        className={cn(
          "inline-flex h-8 max-w-56 cursor-pointer items-center gap-1.5 rounded-full border px-2.5 text-xs transition-colors",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          open
            ? "border-accent bg-surface-muted text-foreground"
            : "border-border bg-surface-raised text-foreground hover:border-border-strong",
        )}
      >
        {selectedOption?.projectId ? (
          <ProjectColorDot projectId={selectedOption.projectId} />
        ) : (
          <span
            aria-hidden="true"
            className="size-2 shrink-0 rounded-full border border-muted-foreground"
          />
        )}
        <span className="min-w-0 truncate font-medium">
          {selectedOption?.label ?? t("All projects")}
        </span>
        {selectedOption?.count !== undefined ? (
          <span className="shrink-0 tabular-nums text-muted-foreground">
            {selectedOption.count}
          </span>
        ) : null}
        <ChevronDown
          aria-hidden="true"
          className={cn(
            "size-3.5 shrink-0 text-muted-foreground transition-transform",
            open && "rotate-180",
          )}
        />
      </button>
      {open ? (
        <div
          role="listbox"
          aria-label={accessibleLabel}
          onKeyDown={handleKeyDown}
          className="absolute top-full left-0 z-40 mt-1 flex max-h-72 min-w-56 flex-col gap-0.5 overflow-y-auto rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl"
        >
          {options.map((option, index) => {
            const selected = option.value === value;
            const active = index === activeIndex;
            return (
              <button
                key={option.value}
                type="button"
                role="option"
                aria-selected={selected}
                data-value={option.value}
                onMouseEnter={() => setActiveIndex(index)}
                onClick={() => choose(option.value)}
                className={cn(
                  "flex w-full cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  active && "bg-surface-muted text-foreground",
                  selected ? "text-foreground" : "text-muted-foreground",
                )}
              >
                <span className="flex w-3 shrink-0 items-center justify-center">
                  {selected ? (
                    <Check aria-hidden="true" className="size-3 text-accent" />
                  ) : null}
                </span>
                {option.projectId ? (
                  <ProjectColorDot projectId={option.projectId} />
                ) : (
                  <span
                    aria-hidden="true"
                    className="size-2 shrink-0 rounded-full border border-muted-foreground"
                  />
                )}
                <span className="min-w-0 flex-1 truncate font-medium">
                  {option.label}
                </span>
                {option.unavailable ? (
                  <span
                    className="shrink-0 rounded-sm bg-warning-surface px-1 text-[10px] text-warning"
                    title={t("Unavailable")}
                  >
                    403 · {t("Unavailable")}
                  </span>
                ) : null}
                {option.count !== undefined ? (
                  <span className="shrink-0 tabular-nums text-muted-foreground">
                    {option.count}
                  </span>
                ) : null}
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

/**
 * The toolbar both tool pages share: one title search, one Recent/Title sort
 * and one custom project switcher. It only rearranges already-loaded
 * per-project results and never triggers a read.
 */
export function ToolListToolbar({
  search,
  onSearchChange,
  sort,
  onSortChange,
  projectFilter,
  onProjectFilterChange,
  projects,
  projectStatus,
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
  projectStatus?: Record<string, ToolProjectStatus>;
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
      <ProjectSwitcher
        projects={projects}
        value={projectFilter}
        onChange={onProjectFilterChange}
        projectStatus={projectStatus}
      />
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
