import type {
  CreateProjectRequest,
  HostCapabilities,
  HostKind,
  Project,
  PullRequestRecord,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import { Plus } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { getPlatform, type PlatformMode } from "@/platform";
import { ThreadListColumn } from "../thread/ThreadListColumn";
import {
  RemoteDirectoryBrowser,
  type RemoteFsListing,
} from "./RemoteDirectoryBrowser";

export type ProjectSidebarProps = {
  projects: Project[];
  onSelectProject?: (projectId: string) => void;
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
  /** Threads of every project, keyed by project id. */
  threadsByProject?: Record<string, Thread[]>;
  /** Flat thread list used when `threadsByProject` is not supplied. */
  threads?: Thread[];
  selectedProjectId: string | null;
  selectedThreadId?: string | null;
  onSelectThread?: (threadId: string) => void;
  onNewThread?: (mode: "auto" | "worktree" | "main") => void;
  /** Queued turn count per thread id. */
  queuedCounts?: Record<string, number>;
  /** Workspaces of the selected project, used for branch badges. */
  workspaces?: Workspace[];
  /** Known pull request stacks per thread id. */
  pullRequestsByThread?: Record<string, PullRequestRecord[]>;
  onRefreshPullRequests?: (threadId: string) => void;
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
 * Sidebar navigation: grouped projects with their threads, followed by the
 * pinned Add project row and its collapsible registration form. The form is
 * open while the host has no projects and collapses once a project exists.
 */
export function ProjectSidebar({
  projects,
  onSelectProject,
  onCreateProject,
  onToggleAutoWorktree,
  mode,
  hostKind,
  capabilities,
  remoteFs,
  onSelectRemotePath,
  threadsByProject,
  threads,
  selectedProjectId,
  selectedThreadId,
  onSelectThread,
  onNewThread,
  queuedCounts,
  workspaces,
  pullRequestsByThread,
  onRefreshPullRequests,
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
      className="flex h-full min-h-0 w-full flex-col gap-2 px-3 py-3"
    >
      <div className="min-h-0 flex-1 overflow-y-auto pr-0.5">
        <ThreadListColumn
          projects={projects}
          threadsByProject={threadsByProject}
          threads={threads}
          selectedProjectId={selectedProjectId}
          selectedThreadId={selectedThreadId}
          onSelectProject={onSelectProject}
          onSelectThread={onSelectThread}
          onNewThread={onNewThread}
          onToggleAutoWorktree={onToggleAutoWorktree}
          queuedCounts={queuedCounts}
          workspaces={workspaces}
          pullRequestsByThread={pullRequestsByThread}
          onRefreshPullRequests={onRefreshPullRequests}
        />
      </div>

      <div className="flex shrink-0 flex-col gap-2">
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
            <label
              className="text-xs text-muted-foreground"
              htmlFor="root-path"
            >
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
      </div>
    </section>
  );
}
