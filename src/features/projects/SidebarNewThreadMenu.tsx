import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project } from "@braid/protocol-ts";
import { Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";

export type SidebarNewThreadMenuProps = {
  /** Visible projects of the active host. */
  projects: Project[];
  /** The hidden No Project space, when this host has created it. */
  noProjectProject?: Project | null;
  /** Project the workspace currently acts on; null when none is current. */
  currentProjectId: string | null;
  /** Whether the hidden No Project space is the explicitly chosen project. */
  noProjectCurrent?: boolean;
  /** Creates a thread in the named project. */
  onCreateThread: (projectId: string) => void;
  /** Whether the host project list is still being read. */
  loading?: boolean;
};

/**
 * Sidebar New Thread entry. A visible current project creates there directly,
 * including a Shift-click; with no current project the control opens a chooser
 * that reuses the shared project rows instead of a second registration form.
 */
export function SidebarNewThreadMenu({
  projects,
  noProjectProject,
  currentProjectId,
  noProjectCurrent = false,
  onCreateThread,
  loading = false,
}: SidebarNewThreadMenuProps) {
  const [chooserOpen, setChooserOpen] = useState(false);
  const [queuedCreates, setQueuedCreates] = useState(0);
  const createHandler = useRef(onCreateThread);
  createHandler.current = onCreateThread;
  const current =
    currentProjectId !== null &&
    projects.some((project) => project.project_id === currentProjectId)
      ? currentProjectId
      : noProjectCurrent && noProjectProject
        ? NO_PROJECT_ID
        : (projects[0]?.project_id ?? null);

  // A click that lands before the project projection arrives is held rather
  // than opening a chooser the arriving project would immediately invalidate.
  useEffect(() => {
    if (loading || queuedCreates === 0) {
      return;
    }
    const first = projects[0]?.project_id;
    if (first) {
      for (let index = 0; index < queuedCreates; index += 1) {
        createHandler.current(first);
      }
    } else {
      setChooserOpen(true);
    }
    setQueuedCreates(0);
  }, [loading, projects, queuedCreates]);

  const create = () => {
    if (current) {
      onCreateThread(current);
      return;
    }
    if (loading) {
      setQueuedCreates((count) => count + 1);
      return;
    }
    setChooserOpen(true);
  };

  const choose = (projectId: string) => {
    setChooserOpen(false);
    onCreateThread(projectId);
  };

  const choices: Project[] = [
    ...projects,
    ...(noProjectProject ? [noProjectProject] : []),
  ];

  return (
    <>
      <Button
        variant="secondary"
        className="w-full justify-center gap-1.5 shadow-sm"
        onClick={create}
      >
        <Plus aria-hidden="true" className="size-4" />
        New Thread
      </Button>
      <Dialog
        open={chooserOpen}
        onOpenChange={setChooserOpen}
        title="Choose a project"
        description="Pick the project that should own the new thread."
      >
        {choices.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            No project is available yet.
          </p>
        ) : (
          <div
            role="listbox"
            aria-label="Projects"
            className="flex flex-col gap-0.5"
          >
            {choices.map((project) => (
              <button
                key={project.project_id}
                type="button"
                role="option"
                aria-selected={project.project_id === currentProjectId}
                onClick={() => choose(project.project_id)}
                className={cn(
                  "w-full rounded-sm px-2 py-1.5 text-left text-sm text-muted-foreground transition-colors",
                  "hover:bg-surface-muted hover:text-foreground",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                )}
              >
                {project.project_id === NO_PROJECT_ID
                  ? "No Project"
                  : project.name}
              </button>
            ))}
          </div>
        )}
      </Dialog>
    </>
  );
}
