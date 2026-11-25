import type { CreateProjectRequest, Project } from "@braid/protocol-ts";
import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { getPlatform, type PlatformMode } from "@/platform";

export type ProjectSidebarProps = {
  projects: Project[];
  selectedProjectId: string | null;
  onSelectProject: (projectId: string) => void;
  onCreateProject: (request: CreateProjectRequest) => Promise<void>;
  mode: PlatformMode;
};

/** Project navigation plus registration of a local checkout. */
export function ProjectSidebar({
  projects,
  selectedProjectId,
  onSelectProject,
  onCreateProject,
  mode,
}: ProjectSidebarProps) {
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const browse = async () => {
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
    } catch {
      setError("Could not create the project.");
    }
    setBusy(false);
  };

  return (
    <aside className="flex w-64 shrink-0 flex-col gap-4 border-r border-zinc-200 bg-white/60 p-3">
      <section className="flex flex-col gap-2">
        <h2 className="text-xs font-semibold uppercase tracking-wide text-zinc-500">
          Projects
        </h2>
        {projects.length === 0 ? (
          <p className="text-xs text-zinc-500">No projects yet.</p>
        ) : (
          <ul className="flex flex-col gap-1">
            {projects.map((project) => (
              <li key={project.project_id}>
                <button
                  type="button"
                  onClick={() => onSelectProject(project.project_id)}
                  aria-current={
                    project.project_id === selectedProjectId
                      ? "true"
                      : undefined
                  }
                  className={cn(
                    "w-full rounded-md px-2 py-1 text-left text-sm",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-600",
                    project.project_id === selectedProjectId
                      ? "bg-blue-50 font-medium text-zinc-900"
                      : "text-zinc-900 hover:bg-zinc-100",
                  )}
                >
                  {project.name}
                </button>
                <p className="truncate px-2 text-xs text-zinc-500">
                  {project.root_path}
                </p>
              </li>
            ))}
          </ul>
        )}
      </section>

      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => void submit(event)}
      >
        <h2 className="text-xs font-semibold uppercase tracking-wide text-zinc-500">
          Add project
        </h2>
        <label className="text-xs text-zinc-500" htmlFor="project-name">
          Project name
        </label>
        <Input
          id="project-name"
          value={name}
          onChange={(event) => setName(event.target.value)}
          autoComplete="off"
        />
        <label className="text-xs text-zinc-500" htmlFor="root-path">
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
          {mode === "tauri" ? (
            <Button variant="outline" onClick={() => void browse()}>
              Browse
            </Button>
          ) : null}
        </div>
        <Button type="submit" disabled={busy}>
          Create Project
        </Button>
        {error ? (
          <p className="text-xs text-red-600" role="alert">
            {error}
          </p>
        ) : null}
      </form>
    </aside>
  );
}
