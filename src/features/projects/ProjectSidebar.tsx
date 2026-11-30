import type {
  CreateProjectRequest,
  HostCapabilities,
  HostKind,
  Project,
} from "@braid/protocol-ts";
import { Plus } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { getPlatform, type PlatformMode } from "@/platform";
import {
  RemoteDirectoryBrowser,
  type RemoteFsListing,
} from "./RemoteDirectoryBrowser";

export type ProjectSidebarProps = {
  projects: Project[];
  selectedProjectId: string | null;
  onSelectProject: (projectId: string) => void;
  onCreateProject: (request: CreateProjectRequest) => Promise<void>;
  /** Persists the project's isolated-worktree default on the host. */
  onToggleAutoWorktree?: (projectId: string, enabled: boolean) => void;
  mode: PlatformMode;
  /** Host the sidebar is acting on; an omitted kind is treated as local. */
  hostKind?: HostKind;
  /** Capabilities of the active host, which gate remote directory browsing. */
  capabilities?: HostCapabilities;
  /** Remote listing surface; present only when the host exposes `/api/fs/list`. */
  remoteFs?: RemoteFsListing;
  onSelectRemotePath?: (path: string) => void;
};

/** Human-readable text for a rejected project registration. */
function projectErrorText(error: unknown): string {
  if (error instanceof Error && error.message.length > 0) {
    return error.message;
  }
  return typeof error === "string" && error.length > 0
    ? error
    : "Could not create the project.";
}

/**
 * Project navigation plus registration of a local checkout. The registration
 * form stays behind an Add project disclosure: it is open by default while the
 * host has no projects, and collapsed once a project exists.
 */
export function ProjectSidebar({
  projects,
  selectedProjectId,
  onSelectProject,
  onCreateProject,
  onToggleAutoWorktree,
  mode,
  hostKind,
  capabilities,
  remoteFs,
  onSelectRemotePath,
}: ProjectSidebarProps) {
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const hasProjects = projects.length > 0;
  const [formOpen, setFormOpen] = useState(!hasProjects);

  // The list landing collapses an untouched form, while a draft typed during
  // the initial load keeps it open. An explicit toggle is left untouched.
  useEffect(() => {
    if (hasProjects && name.trim() === "" && rootPath.trim() === "") {
      setFormOpen(false);
    }
  }, [hasProjects, name, rootPath]);

  const selectedProject =
    projects.find((project) => project.project_id === selectedProjectId) ??
    projects[0];

  // A remote headless host can only browse through its sandboxed listing
  // endpoint; without that capability the manual path stays the only input.
  const remoteBrowsing =
    hostKind === "remote_headless" &&
    capabilities?.supports_remote_fs === true &&
    remoteFs !== undefined;
  const nativeBrowsing = hostKind !== "remote_headless" && mode === "tauri";

  const browse = async () => {
    if (remoteBrowsing) {
      setBrowsing(true);
      return;
    }
    try {
      const platform = await getPlatform();
      const picked = await platform.pickDirectory();
      if (picked) {
        setRootPath(picked);
      }
    } catch {
      setError("Could not open the directory picker.");
    }
  };

  const selectRemotePath = (path: string) => {
    setRootPath(path);
    onSelectRemotePath?.(path);
    setBrowsing(false);
  };

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!name.trim() || !rootPath.trim()) {
      setError("Project name and root path are required.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onCreateProject({
        name: name.trim(),
        root_path: rootPath.trim(),
        default_branch: "main",
      });
      setName("");
      setRootPath("");
      // A completed registration collapses the form; only the initial project
      // load keeps it open while no project exists yet.
      setFormOpen(false);
    } catch (error) {
      // The host's rejection names the concrete policy failure, so it is shown
      // verbatim instead of a generic sentence the operator cannot act on.
      setError(projectErrorText(error));
    }
    setBusy(false);
  };

  return (
    <section
      aria-label="Projects"
      className="flex w-full flex-col gap-3 px-3 py-3"
    >
      <section className="flex flex-col gap-2">
        <h2 className="text-[0.65rem] font-semibold tracking-wide text-muted-foreground uppercase">
          Projects
        </h2>
        {projects.length === 0 ? (
          <p className="text-xs text-muted-foreground">No projects yet.</p>
        ) : (
          <ul className="flex max-h-56 flex-col gap-0.5 overflow-y-auto pr-0.5">
            {projects.map((project) => {
              const selected = project.project_id === selectedProjectId;
              return (
                <li key={project.project_id}>
                  <button
                    type="button"
                    onClick={() => onSelectProject(project.project_id)}
                    aria-current={selected ? "true" : undefined}
                    className={cn(
                      "w-full truncate rounded-md px-2 py-1.5 text-left text-sm transition-colors",
                      "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      selected
                        ? "bg-surface-muted font-medium text-foreground"
                        : "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
                    )}
                  >
                    {project.name}
                  </button>
                </li>
              );
            })}
          </ul>
        )}

        {selectedProject ? (
          <div className="rounded-md border border-border bg-surface-raised/60 px-2 py-2">
            <p className="truncate text-xs text-muted-foreground">
              {selectedProject.root_path}
            </p>
            <label
              className="mt-1.5 flex items-center gap-2 text-xs text-muted-foreground"
              htmlFor={`auto-worktree-${selectedProject.project_id}`}
            >
              <Checkbox
                id={`auto-worktree-${selectedProject.project_id}`}
                aria-label={`Auto worktree for ${selectedProject.name}`}
                checked={selectedProject.auto_worktree === true}
                onCheckedChange={(checked) => {
                  if (!onToggleAutoWorktree) {
                    return;
                  }
                  onToggleAutoWorktree(selectedProject.project_id, checked);
                }}
              />
              <span>Auto worktree</span>
            </label>
          </div>
        ) : null}

        <Button
          size="sm"
          variant="ghost"
          className="w-full justify-start"
          aria-expanded={formOpen}
          aria-controls="add-project-form"
          onClick={() => setFormOpen((open) => !open)}
        >
          <Plus aria-hidden="true" className="size-3.5" />
          Add project
        </Button>
      </section>

      {formOpen ? (
        <form
          id="add-project-form"
          className="flex flex-col gap-2 rounded-md border border-border bg-surface-raised/60 p-2"
          onSubmit={(event) => void submit(event)}
        >
          <label
            className="text-xs text-muted-foreground"
            htmlFor="project-name"
          >
            Project name
          </label>
          <Input
            id="project-name"
            value={name}
            onChange={(event) => setName(event.target.value)}
            autoComplete="off"
          />
          <label className="text-xs text-muted-foreground" htmlFor="root-path">
            Root path
          </label>
          <div className="flex gap-1">
            <Input
              id="root-path"
              value={rootPath}
              onChange={(event) => setRootPath(event.target.value)}
              placeholder="/path/to/project"
              autoComplete="off"
            />
            {remoteBrowsing || nativeBrowsing ? (
              <Button variant="outline" onClick={() => void browse()}>
                Browse
              </Button>
            ) : null}
          </div>
          {browsing && remoteFs ? (
            <RemoteDirectoryBrowser
              http={remoteFs}
              onSelect={selectRemotePath}
              onClose={() => setBrowsing(false)}
            />
          ) : null}
          <Button type="submit" disabled={busy}>
            Create Project
          </Button>
          {error ? (
            <p className="text-xs text-danger" role="alert">
              {error}
            </p>
          ) : null}
        </form>
      ) : null}
    </section>
  );
}
