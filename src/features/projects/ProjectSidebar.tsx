import type {
  CreateProjectRequest,
  HostCapabilities,
  HostKind,
  Project,
  Thread,
} from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, FolderPlus } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { getPlatform, type PlatformMode } from "@/platform";
import { ThreadListColumn, type ThreadListSearch } from "../thread";
import {
  RemoteDirectoryBrowser,
  type RemoteFsListing,
} from "./RemoteDirectoryBrowser";

export type ProjectSidebarProps = {
  projects: Project[];
  onSelectProject?: (projectId: string) => void;
  onCreateProject: (request: CreateProjectRequest) => Promise<void>;
  /**
   * Opens the registration dialog instead of the inline form. When supplied,
   * the sidebar never renders its own fields: the dialog owns the picker and
   * the remote directory browser.
   */
  onAddProject?: () => void;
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
  /** Threads of the hidden "No Project" space, shown as their own group. */
  noProjectThreads?: Thread[];
  /** The hidden scratch project, supplying copy values for its rows. */
  noProjectProject?: Project | null;
  /** Archived threads across every project and the hidden scratch space. */
  archivedThreads?: Thread[];
  storedArchivedThreads?: Thread[];
  /** Flat thread list used when `threadsByProject` is not supplied. */
  threads?: Thread[];
  selectedProjectId: string | null;
  selectedThreadId?: string | null;
  onSelectThread?: (threadId: string, projectId: string) => void;
  onNewThread?: (mode: "auto" | "worktree" | "main") => void;
  /** Opens a thread in the named project instead of the selected one. */
  onCreateThread?: (projectId: string) => void;
  /** Opens the settings dialog focused on the named project. */
  onOpenProjectSettings?: (projectId: string) => void;
  /** Deletes the named project; a rejection keeps the row in place. */
  onDeleteProject?: (projectId: string) => Promise<void> | void;
  /** Reveals the named project's checkout in the file manager. */
  onRevealProject?: (project: Project) => void;
  /** Collapsed project ids; an absent id renders expanded. */
  collapsedProjectIds?: Record<string, boolean>;
  /** Persists one project's collapsed state. */
  onToggleProjectCollapsed?: (projectId: string, collapsed: boolean) => void;
  onArchiveThread?: (threadId: string) => void;
  onUnarchiveThread?: (threadId: string) => void;
  onRenameThread?: (threadId: string, title: string) => void;
  onDeleteThread?: (threadId: string) => void;
  /** A settled search whose rows replace the grouped list. */
  search?: ThreadListSearch | null;
  onPinThread?: (threadId: string) => void;
  onUnpinThread?: (threadId: string) => void;
  onSnoozeThreads?: (threadIds: string[], snoozedUntil: number) => void;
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
 * Sidebar navigation: the PROJECTS header with its icon add control, then the
 * grouped projects. A host that routes registration through the shared dialog
 * renders only the control; a direct caller without that callback keeps the
 * original inline form beside it.
 */
export function ProjectSidebar({
  projects,
  onSelectProject,
  onCreateProject,
  onAddProject,
  mode,
  hostKind,
  capabilities,
  remoteFs,
  onSelectRemotePath,
  threadsByProject,
  threads,
  noProjectThreads,
  noProjectProject,
  archivedThreads,
  storedArchivedThreads,
  selectedProjectId,
  selectedThreadId,
  onSelectThread,
  onNewThread,
  onCreateThread,
  onOpenProjectSettings,
  onDeleteProject,
  onRevealProject,
  collapsedProjectIds,
  onToggleProjectCollapsed,
  onArchiveThread,
  onUnarchiveThread,
  onRenameThread,
  onDeleteThread,
  search,
  onPinThread,
  onUnpinThread,
  onSnoozeThreads,
}: ProjectSidebarProps) {
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const [projectsCollapsed, setProjectsCollapsed] = useState(false);
  const hasProjects = projects.length > 0;
  const [formOpen, setFormOpen] = useState(!hasProjects);
  const [formTouched, setFormTouched] = useState(false);
  const inlineForm = onAddProject === undefined;
  const formVisible =
    inlineForm &&
    formOpen &&
    (formTouched ||
      !hasProjects ||
      name.trim() !== "" ||
      rootPath.trim() !== "");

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
      className="flex h-full min-h-0 w-full flex-col gap-2 px-3 pt-3"
    >
      <div className="group flex shrink-0 items-center justify-between gap-2 px-2">
        <button
          type="button"
          aria-label="PROJECTS"
          aria-expanded={!projectsCollapsed}
          aria-controls="sidebar-projects-list"
          onClick={() => setProjectsCollapsed((collapsed) => !collapsed)}
          className="flex min-w-0 items-center gap-1 rounded-sm text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          {projectsCollapsed ? (
            <ChevronRight aria-hidden="true" className="size-3.5 shrink-0" />
          ) : (
            <ChevronDown aria-hidden="true" className="size-3.5 shrink-0" />
          )}
          <span className="truncate">Projects</span>
        </button>
        <Button
          size="sm"
          variant="ghost"
          className="pointer-events-none size-6 shrink-0 p-0 opacity-0 transition-opacity group-hover:pointer-events-auto group-hover:opacity-100 group-focus-within:pointer-events-auto group-focus-within:opacity-100"
          aria-label="Add project"
          title="Add project"
          aria-expanded={inlineForm ? formVisible : undefined}
          aria-controls={inlineForm ? "add-project-form" : undefined}
          onClick={() => {
            if (onAddProject) {
              onAddProject();
              return;
            }
            setFormOpen(!formVisible);
            setFormTouched(true);
          }}
        >
          <FolderPlus aria-hidden="true" className="size-3.5" />
        </Button>
      </div>

      {formVisible ? (
        <form
          id="add-project-form"
          className="flex shrink-0 flex-col gap-2 rounded-md border border-border bg-surface-raised/60 p-2"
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

      <ThreadListColumn
        projects={projects}
        threadsByProject={threadsByProject}
        threads={threads}
        search={search}
        selectedProjectId={selectedProjectId}
        selectedThreadId={selectedThreadId}
        onSelectProject={onSelectProject}
        onSelectThread={onSelectThread}
        onNewThread={onNewThread}
        onCreateThread={onCreateThread}
        onOpenProjectSettings={onOpenProjectSettings}
        onDeleteProject={onDeleteProject}
        onRevealProject={onRevealProject}
        // A local desktop host owns the checkout on this machine; a browser
        // session and a remote host have no file manager to open it in.
        showRevealInFinder={mode === "tauri" && hostKind !== "remote_headless"}
        collapsedProjectIds={collapsedProjectIds}
        onToggleProjectCollapsed={onToggleProjectCollapsed}
        noProjectThreads={noProjectThreads}
        noProjectProject={noProjectProject}
        archivedThreads={archivedThreads}
        storedArchivedThreads={storedArchivedThreads}
        onArchiveThread={onArchiveThread}
        onUnarchiveThread={onUnarchiveThread}
        onRenameThread={onRenameThread}
        onDeleteThread={onDeleteThread}
        onPinThread={onPinThread}
        onUnpinThread={onUnpinThread}
        onSnoozeThreads={onSnoozeThreads}
        projectsCollapsed={projectsCollapsed}
        hideHeading
      />
    </section>
  );
}
