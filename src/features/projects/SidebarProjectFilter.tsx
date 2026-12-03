import { NO_PROJECT_ID } from "@braid/client-runtime";
import { Plus } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Combobox,
  type ComboboxOption,
  type ComboboxSelectionEvent,
} from "@/components/ui/combobox";
import { cn } from "@/lib/utils";

const ALL_PROJECTS = "__all__";

export type SidebarProjectFilterProps = {
  /** Visible projects of the active host; the hidden space is separate. */
  projects: Array<{ project_id: string; name: string }>;
  /** Chosen project ids; an empty list means every project. */
  selectedProjectIds: string[];
  /** Whether the hidden No Project space currently has active threads. */
  showNoProject: boolean;
  /** Label of the hidden No Project space. */
  noProjectLabel?: string;
  onSelectionChange: (projectIds: string[]) => void;
  /** Opens the shared project registration dialog. */
  onAddProject: () => void;
};

/**
 * Project filter popup. A plain click replaces the selection, Cmd/Ctrl-click adds
 * to or removes from it, and All projects clears it. The popup is non-modal so
 * the operator can keep browsing the sidebar while a filter is applied.
 */
export function SidebarProjectFilter({
  projects,
  selectedProjectIds,
  showNoProject,
  noProjectLabel = "No Project",
  onSelectionChange,
  onAddProject,
}: SidebarProjectFilterProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (target && rootRef.current?.contains(target)) {
        return;
      }
      setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const options = useMemo<ComboboxOption[]>(() => {
    const rows: ComboboxOption[] = [
      { value: ALL_PROJECTS, label: "All projects" },
      ...projects.map((project) => ({
        value: project.project_id,
        label: project.name,
      })),
    ];
    if (showNoProject) {
      rows.push({ value: NO_PROJECT_ID, label: noProjectLabel });
    }
    return rows;
  }, [noProjectLabel, projects, showNoProject]);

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
          open ? "bg-surface-muted text-foreground" : "",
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
      {open ? (
        <div
          role="dialog"
          aria-label="Project filter"
          className="absolute top-full right-0 z-40 mt-1 flex w-64 flex-col gap-2 rounded-card border border-border-strong bg-surface-raised p-2 shadow-2xl"
        >
          <Combobox
            searchLabel="Search projects"
            listLabel="Projects"
            options={options}
            selected={selected}
            onSelect={select}
          />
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
        </div>
      ) : null}
    </div>
  );
}
