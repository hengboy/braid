import type { Project } from "@braid/protocol-ts";
import { Check, Plus } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useEffect, useState } from "react";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { ProjectBadge, ScratchProjectIcon } from "../thread";

export type ProjectPickerDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  projects: readonly Project[];
  selectedProjectId?: string | null;
  onSelectProject: (projectId: string) => void;
  /** Starts the scratch draft the No Project row stands for. */
  onSelectNoProject: () => void;
  /** Opens the unified Add project flow after the picker closes. */
  onCreateProject: () => void;
};

/** One row of the picker list, in display order. */
type PickerRow =
  | { kind: "no-project" }
  | { kind: "project"; project: Project }
  | { kind: "create" };

const OPTIONS_LIST_ID = "project-picker-options";
const NO_PROJECT_OPTION_ID = "project-picker-option-no-project";
const NEW_PROJECT_OPTION_ID = "project-picker-option-new";

const NO_PROJECT_LABEL = "No Project";

const KEYBOARD_HINTS = ["↑ ↓ Navigate", "Enter Select", "Esc Close"] as const;

/** Option element id for a project's combobox active descendant. */
function projectOptionId(projectId: string): string {
  return `project-picker-option-${projectId}`;
}

/** Option element id for any picker row. */
function rowOptionId(row: PickerRow): string {
  if (row.kind === "no-project") {
    return NO_PROJECT_OPTION_ID;
  }
  if (row.kind === "project") {
    return projectOptionId(row.project.project_id);
  }
  return NEW_PROJECT_OPTION_ID;
}

/**
 * Centered project picker for the workbench welcome page. The search input
 * filters projects by name or root path while `No Project` and a bottom
 * `New project` row stay reachable; keyboard and pointer share one highlight
 * over the combined rows.
 */
export function ProjectPickerDialog({
  open,
  onOpenChange,
  projects,
  selectedProjectId,
  onSelectProject,
  onSelectNoProject,
  onCreateProject,
}: ProjectPickerDialogProps): ReactNode {
  const t = useT();
  const [query, setQuery] = useState("");
  const [highlighted, setHighlighted] = useState(0);

  // Closing drops the transient search and highlight so reopening starts with
  // the full list on its first row.
  useEffect(() => {
    if (open) {
      return;
    }
    setQuery("");
    setHighlighted(0);
  }, [open]);

  const normalizedQuery = query.trim().toLowerCase();
  const visibleProjects = projects.filter(
    (project) =>
      project.name.toLowerCase().includes(normalizedQuery) ||
      project.root_path.toLowerCase().includes(normalizedQuery),
  );
  // The scratch space answers only to its own name, so searching for a project
  // does not leave an unrelated row above the results.
  const noProjectLabel = t(NO_PROJECT_LABEL);
  const showNoProject = noProjectLabel.toLowerCase().includes(normalizedQuery);
  const rows: PickerRow[] = [
    ...(showNoProject ? [{ kind: "no-project" } as const] : []),
    ...visibleProjects.map(
      (project) => ({ kind: "project", project }) as const,
    ),
    { kind: "create" },
  ];
  const rowCount = rows.length;
  const activeIndex = Math.min(highlighted, rowCount - 1);
  const activeRow = rows[activeIndex];
  const projectOffset = showNoProject ? 1 : 0;
  const createIndex = rowCount - 1;
  const rowClass = (index: number) =>
    cn(
      "flex w-full cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-left",
      index === activeIndex ? "bg-surface-muted" : "hover:bg-surface-muted",
    );

  const selectProject = (projectId: string) => {
    onSelectProject(projectId);
    onOpenChange(false);
  };

  const selectNoProject = () => {
    onSelectNoProject();
    onOpenChange(false);
  };

  const createProject = () => {
    onOpenChange(false);
    onCreateProject();
  };

  const activateRow = (index: number) => {
    const row = rows[Math.min(index, rowCount - 1)];
    if (row?.kind === "no-project") {
      selectNoProject();
      return;
    }
    if (row?.kind === "project") {
      selectProject(row.project.project_id);
      return;
    }
    createProject();
  };

  const moveHighlight = (delta: number) => {
    setHighlighted(
      (current) =>
        (Math.min(current, rowCount - 1) + delta + rowCount) % rowCount,
    );
  };

  const onSearchKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      moveHighlight(1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      moveHighlight(-1);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      activateRow(activeIndex);
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      onOpenChange(false);
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={t("Choose project")}
      description={t("Pick an existing project or create a new one.")}
      className="w-[min(30rem,92vw)]"
    >
      <div className="flex flex-col gap-2">
        <Input
          role="combobox"
          aria-label={t("Search projects")}
          placeholder={t("Search projects...")}
          aria-autocomplete="list"
          aria-expanded
          aria-controls={OPTIONS_LIST_ID}
          aria-activedescendant={activeRow ? rowOptionId(activeRow) : undefined}
          autoComplete="off"
          spellCheck={false}
          autoFocus
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setHighlighted(0);
          }}
          onKeyDown={onSearchKeyDown}
        />
        <div className="flex items-center justify-between px-2">
          <span className="text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
            {t("Projects")}
          </span>
          <span className="text-xs text-muted-foreground">
            {visibleProjects.length}
          </span>
        </div>
        <div
          id={OPTIONS_LIST_ID}
          role="listbox"
          aria-label={t("Projects")}
          className="max-h-[50vh] overflow-y-auto"
        >
          {showNoProject ? (
            <button
              id={NO_PROJECT_OPTION_ID}
              type="button"
              role="option"
              aria-selected={activeIndex === 0}
              tabIndex={-1}
              className={rowClass(0)}
              onMouseMove={() => setHighlighted(0)}
              onMouseDown={(event) => event.preventDefault()}
              onClick={selectNoProject}
            >
              <ScratchProjectIcon className="size-4" />
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="truncate text-sm text-foreground">
                  {noProjectLabel}
                </span>
                <span className="truncate text-xs text-muted-foreground">
                  {t("Scratch workspace without a project")}
                </span>
              </span>
            </button>
          ) : null}
          {visibleProjects.map((project, offset) => {
            const index = projectOffset + offset;
            const selected = project.project_id === selectedProjectId;
            return (
              <button
                key={project.project_id}
                id={projectOptionId(project.project_id)}
                type="button"
                role="option"
                aria-selected={index === activeIndex}
                tabIndex={-1}
                className={rowClass(index)}
                onMouseMove={() => setHighlighted(index)}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => selectProject(project.project_id)}
              >
                <ProjectBadge
                  projectId={project.project_id}
                  projectName={project.name}
                />
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-sm text-foreground">
                    {project.name}
                  </span>
                  <span className="truncate text-xs text-muted-foreground">
                    {project.root_path}
                  </span>
                </span>
                {selected ? (
                  <Check
                    aria-hidden="true"
                    className="size-4 shrink-0 text-accent"
                  />
                ) : null}
              </button>
            );
          })}
          {visibleProjects.length === 0 ? (
            <p className="px-2 py-1 text-xs text-muted-foreground">
              {projects.length === 0
                ? t("No projects yet.")
                : t("No matching projects.")}
            </p>
          ) : null}
          <div className="my-1 border-t border-border" />
          <button
            id={NEW_PROJECT_OPTION_ID}
            type="button"
            role="option"
            aria-selected={activeIndex === createIndex}
            tabIndex={-1}
            className={cn(rowClass(createIndex), "text-sm text-foreground")}
            onMouseMove={() => setHighlighted(createIndex)}
            onMouseDown={(event) => event.preventDefault()}
            onClick={createProject}
          >
            <Plus
              aria-hidden="true"
              className="size-4 shrink-0 text-muted-foreground"
            />
            <span className="truncate">{t("New project")}</span>
          </button>
        </div>
      </div>

      <div className="mt-3 flex flex-wrap gap-3 border-t border-border pt-2 text-[11px] text-muted-foreground">
        {KEYBOARD_HINTS.map((hint) => (
          <kbd key={hint} className="font-sans">
            {t(hint)}
          </kbd>
        ))}
      </div>
    </Dialog>
  );
}
