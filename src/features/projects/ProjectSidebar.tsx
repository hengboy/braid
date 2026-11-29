import type {
  CreateProjectRequest,
  HostCapabilities,
  HostKind,
  Project,
} from "@braid/protocol-ts";
import { type FormEvent, useState } from "react";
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

/** Project navigation plus registration of a local checkout. */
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
    } catch (error) {
      // The host's rejection names the concrete policy failure, so it is shown
      // verbatim instead of a generic sentence the operator cannot act on.
      setError(projectErrorText(error));
    }
    setBusy(false);
  };

  return (
    <aside
      aria-label="Projects"
      className="flex h-full min-h-0 w-full flex-col gap-4 overflow-y-auto border-r border-border bg-surface/60 p-3"
    >
      <section className="flex flex-col gap-2">
        <h2 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
          Projects
        </h2>
        {projects.length === 0 ? (
          <p className="text-xs text-muted-foreground">No projects yet.</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {projects.map((project) => (
              <li key={project.project_id} className="flex flex-col gap-1">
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
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                    project.project_id === selectedProjectId
                      ? "bg-accent/10 font-medium text-foreground"
                      : "text-foreground hover:bg-surface-muted",
                  )}
                >
                  {project.name}
                </button>
                <p className="truncate px-2 text-xs text-muted-foreground">
                  {project.root_path}
                </p>
                <label
                  className="flex items-center gap-2 px-2 text-xs text-muted-foreground"
                  htmlFor={`auto-worktree-${project.project_id}`}
                >
                  <Checkbox
                    id={`auto-worktree-${project.project_id}`}
                    aria-label={`Auto worktree for ${project.name}`}
                    checked={project.auto_worktree === true}
                    onCheckedChange={(checked) => {
                      if (!onToggleAutoWorktree) {
                        return;
                      }
                      onToggleAutoWorktree(project.project_id, checked);
                    }}
                  />
                  <span>Auto worktree</span>
                </label>
              </li>
            ))}
          </ul>
        )}
      </section>

      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => void submit(event)}
      >
        <h2 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
          Add project
        </h2>
        <label className="text-xs text-muted-foreground" htmlFor="project-name">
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
    </aside>
  );
}
