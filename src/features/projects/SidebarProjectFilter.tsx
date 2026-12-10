import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project } from "@braid/protocol-ts";
import { Plus, SquarePen } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Button } from "@/components/ui/button";
import {
  Combobox,
  type ComboboxOption,
  type ComboboxSelectionEvent,
} from "@/components/ui/combobox";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { cn } from "@/lib/utils";
import { ProjectActionsMenu, ProjectBadge } from "../thread";

const ALL_PROJECTS = "__all__";

/** Fixed popup width in pixels, used to clamp it to the viewport. */
const POPUP_WIDTH = 256;
const POPUP_GAP = 4;
const VIEWPORT_PADDING = 8;

export type SidebarProjectFilterProps = {
  /** Visible projects of the active host; the hidden space is separate. */
  projects: Project[];
  /** Chosen project ids; an empty list means every project. */
  selectedProjectIds: string[];
  /** Whether the hidden No Project space currently has active threads. */
  showNoProject: boolean;
  /** Label of the hidden No Project space. */
  noProjectLabel?: string;
  onSelectionChange: (projectIds: string[]) => void;
  /** Opens the shared project registration dialog. */
  onAddProject: () => void;
  /** Creates a thread directly inside the chosen project. */
  onCreateThread?: (projectId: string) => void;
  /** Opens the settings dialog focused on the named project. */
  onOpenProjectSettings?: (projectId: string) => void;
  /** Reveals the named project's checkout in the file manager. */
  onRevealProject?: (project: Project) => void;
  /** Deletes the named project; a rejection keeps the row in place. */
  onDeleteProject?: (projectId: string) => Promise<void> | void;
  /** Whether the active host can reveal a project in the file manager. */
  showRevealInFinder?: boolean;
};

/**
 * Project filter and management popup. A plain click replaces the selection,
 * Cmd/Ctrl-click adds to or removes from it, All projects clears it, and each
 * project row exposes New Thread and project lifecycle actions.
 */
export function SidebarProjectFilter({
  projects,
  selectedProjectIds,
  showNoProject,
  noProjectLabel = "No Project",
  onSelectionChange,
  onAddProject,
  onCreateThread,
  onOpenProjectSettings,
  onRevealProject,
  onDeleteProject,
  showRevealInFinder = false,
}: SidebarProjectFilterProps) {
  const [open, setOpen] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [popupPosition, setPopupPosition] = useState<{
    top: number;
    left: number;
  } | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const popupRef = useRef<HTMLDivElement | null>(null);

  // The sidebar clips its own children, so the popup renders in a portal and
  // is clamped to the viewport; a narrow sidebar would otherwise cut off its
  // left edge.
  useLayoutEffect(() => {
    if (!open) {
      setPopupPosition(null);
      return;
    }
    const place = () => {
      const rect = rootRef.current?.getBoundingClientRect();
      if (!rect) {
        return;
      }
      const maxLeft = Math.max(
        VIEWPORT_PADDING,
        window.innerWidth - POPUP_WIDTH - VIEWPORT_PADDING,
      );
      setPopupPosition({
        top: rect.bottom + POPUP_GAP,
        left: Math.max(
          VIEWPORT_PADDING,
          Math.min(rect.right - POPUP_WIDTH, maxLeft),
        ),
      });
    };
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (rootRef.current?.contains(target) ||
          popupRef.current?.contains(target) ||
          target.closest('[role="menu"], [role="menuitem"]'))
      ) {
        return;
      }
      setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [open]);

  useEscapeDismiss(open, () => setOpen(false));

  const copyProjectName = async (name: string) => {
    try {
      await navigator.clipboard.writeText(name);
      setActionError(null);
    } catch {
      setActionError("Could not copy the project name to the clipboard.");
    }
  };

  const removeProject = async (projectId: string) => {
    setActionError(null);
    try {
      await onDeleteProject?.(projectId);
    } catch {
      setActionError("Could not delete the project.");
    }
  };

  const options = useMemo<ComboboxOption[]>(() => {
    const rows: ComboboxOption[] = [
      { value: ALL_PROJECTS, label: "All projects" },
      ...projects.map((project) => ({
        value: project.project_id,
        label: project.name,
        leading: (
          <ProjectBadge
            projectId={project.project_id}
            projectName={project.name}
          />
        ),
        trailing: (
          <>
            {onCreateThread ? (
              <button
                type="button"
                aria-label={`New thread in ${project.name}`}
                title="New Thread"
                onClick={(event) => {
                  event.stopPropagation();
                  setOpen(false);
                  onCreateThread(project.project_id);
                }}
                className="inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              >
                <SquarePen aria-hidden="true" className="size-3.5" />
              </button>
            ) : null}
            {onOpenProjectSettings || onDeleteProject || onRevealProject ? (
              <ProjectActionsMenu
                showRevealInFinder={showRevealInFinder}
                onCopyName={() => {
                  void copyProjectName(project.name);
                }}
                onOpenSettings={() => {
                  setOpen(false);
                  onOpenProjectSettings?.(project.project_id);
                }}
                onRevealInFinder={() => {
                  setOpen(false);
                  onRevealProject?.(project);
                }}
                onDelete={() => {
                  void removeProject(project.project_id);
                }}
              />
            ) : null}
          </>
        ),
      })),
    ];
    if (showNoProject) {
      rows.push({
        value: NO_PROJECT_ID,
        label: noProjectLabel,
        leading: (
          <ProjectBadge
            projectId={NO_PROJECT_ID}
            projectName={noProjectLabel}
          />
        ),
        trailing: onCreateThread ? (
          <button
            type="button"
            aria-label={`New thread in ${noProjectLabel}`}
            title="New Thread"
            onClick={(event) => {
              event.stopPropagation();
              setOpen(false);
              onCreateThread(NO_PROJECT_ID);
            }}
            className="inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <SquarePen aria-hidden="true" className="size-3.5" />
          </button>
        ) : undefined,
      });
    }
    return rows;
  }, [
    noProjectLabel,
    onCreateThread,
    onDeleteProject,
    onOpenProjectSettings,
    onRevealProject,
    projects,
    showNoProject,
    showRevealInFinder,
  ]);

  const selected =
    selectedProjectIds.length === 0 ? [ALL_PROJECTS] : selectedProjectIds;

  const select = (value: string, event: ComboboxSelectionEvent) => {
    if (value === ALL_PROJECTS) {
      onSelectionChange([]);
      return;
    }
    if (event.metaKey || event.ctrlKey) {
      const next = selectedProjectIds.includes(value)
        ? selectedProjectIds.filter((id) => id !== value)
        : [...selectedProjectIds, value];
      onSelectionChange(next);
      return;
    }
    onSelectionChange([value]);
  };

  return (
    <div ref={rootRef} className="relative shrink-0">
      <button
        type="button"
        aria-label="Project filter"
        title="Project filter"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        className={cn(
          "inline-flex size-7 items-center justify-center rounded-sm text-muted-foreground transition-colors",
          "hover:bg-surface-muted hover:text-foreground",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          open || selectedProjectIds.length > 0
            ? "bg-surface-muted text-foreground"
            : "",
        )}
      >
        <svg
          aria-hidden="true"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="size-3.5"
        >
          <path d="M3 5h18l-7 8v6l-4 2v-8L3 5Z" />
        </svg>
      </button>
      {open && popupPosition
        ? createPortal(
            <div
              ref={popupRef}
              role="dialog"
              aria-label="Project filter"
              style={{
                top: popupPosition.top,
                left: popupPosition.left,
                width: POPUP_WIDTH,
              }}
              className="fixed z-40 flex flex-col gap-2 rounded-card border border-border-strong bg-surface-raised p-2 shadow-2xl"
            >
              <Combobox
                searchLabel="Search projects"
                listLabel="Projects"
                options={options}
                selected={selected}
                onSelect={select}
              />
              {actionError ? (
                <p role="alert" className="px-2 text-[11px] text-danger">
                  {actionError}
                </p>
              ) : null}
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="justify-start gap-1.5"
                onClick={() => {
                  setOpen(false);
                  onAddProject();
                }}
              >
                <Plus aria-hidden="true" className="size-3.5" />
                Add project
              </Button>
            </div>,
            document.body,
          )
        : null}
    </div>
  );
}
