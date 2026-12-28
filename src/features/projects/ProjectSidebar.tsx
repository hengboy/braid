import type {
  Activity,
  AgentTeamWorkerSummary,
  CreateProjectRequest,
  HostCapabilities,
  HostKind,
  Project,
  ProviderSummary,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { FolderPlus } from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { getPlatform, type PlatformMode } from "@/platform";
import type { ActivePluginCommand } from "../plugins";
import {
  type ArchivedCleanupHttp,
  type SidebarHostGroup,
  ThreadListColumn,
} from "../thread";
import {
  RemoteDirectoryBrowser,
  type RemoteFsListing,
} from "./RemoteDirectoryBrowser";

export type ProjectSidebarProps = {
  projects: Project[];
  onSelectProject?: (projectId: string, hostId?: string) => void;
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
  /** Display name of the active host shown in card footers and hover previews. */
  hostName?: string;
  /** Provider summaries used to resolve friendly model and handoff names. */
  providers?: readonly ProviderSummary[];
  /** Known workspaces keyed by workspace id, used to resolve thread branches. */
  workspacesById?: Readonly<Record<string, Workspace>>;
  /** Observed thread activities keyed by thread id, used for handoff origin badges. */
  activitiesByThread?: Readonly<Record<string, readonly Activity[]>>;
  /** Loaded turns keyed by thread id, used to derive involved agents. */
  turnsByThread?: Readonly<Record<string, readonly Turn[]>>;
  /** Agent Team child runs keyed by parent thread id. */
  agentTeamWorkersByThread?: Readonly<
    Record<string, readonly AgentTeamWorkerSummary[]>
  >;
  /** Opens an Agent Team child run's dynamic trace tab. */
  onOpenAgentTeamRun?: (
    threadId: string,
    runId: string,
    title?: string,
    hostId?: string,
  ) => void;
  /** Capabilities of the active host, which gate remote directory browsing. */
  capabilities?: HostCapabilities;
  /** Remote listing surface; present only when the host exposes `/api/fs/list`. */
  remoteFs?: RemoteFsListing;
  onSelectRemotePath?: (path: string) => void;
  /** Threads of every project, keyed by project id. */
  threadsByProject?: Record<string, Thread[]>;
  /** Threads of the hidden "No Project" space. */
  noProjectThreads?: Thread[];
  /** The hidden scratch project, supplying copy values for its rows. */
  noProjectProject?: Project | null;
  /** Archived threads across every project and the hidden scratch space. */
  archivedThreads?: Thread[];
  /** Optional archived-session cleanup HTTP surface for the active host. */
  archivedCleanupHttp?: ArchivedCleanupHttp;
  storedArchivedThreads?: Thread[];
  /**
   * Thread ids whose last run finished and whose card has not been opened,
   * keyed to their completion time in epoch milliseconds.
   */
  doneThreadTimes?: Readonly<Record<string, number>>;
  /** Thread ids whose turn ended but still have a running background task. */
  backgroundRunningThreadIds?: ReadonlySet<string>;
  /** Thread ids carrying browser-local unsent composer text. */
  draftThreadIds?: ReadonlySet<string>;
  /** Clears a recorded workspace merge conflict from its thread's card. */
  onDismissMergeConflict?: (threadId: string, hostId?: string) => void;
  /** Flat thread list used when `threadsByProject` is not supplied. */
  threads?: Thread[];
  /** Host sections for grouped multi-host sidebar mode. */
  hostGroups?: readonly SidebarHostGroup[];
  selectedProjectId: string | null;
  /** Host whose row is currently selected in grouped mode. */
  selectedHostId?: string | null;
  selectedThreadId?: string | null;
  onSelectThread?: (
    threadId: string,
    projectId: string,
    hostId?: string,
  ) => void;
  onNewThread?: (mode: "auto" | "worktree" | "main") => void;
  /** Opens a thread in the named project instead of the selected one. */
  onCreateThread?: (projectId: string, hostId?: string) => void;
  /** Opens the settings dialog focused on the named project. */
  onOpenProjectSettings?: (projectId: string, hostId?: string) => void;
  /** Deletes the named project; a rejection keeps the row in place. */
  onDeleteProject?: (
    projectId: string,
    hostId?: string,
  ) => Promise<void> | void;
  /** Reveals the named project's checkout in the file manager. */
  onRevealProject?: (project: Project, hostId?: string) => void;
  collapsedProjectIds?: Record<string, boolean>;
  onToggleProjectCollapsed?: (
    projectId: string,
    collapsed: boolean,
    hostId?: string,
  ) => void;
  /** Heading row placed between the Pinned block and the project list. */
  projectsHeading?: ReactNode;
  /** Empty state rendered inside the grouped scroll area when no host group shows. */
  groupedEmptyState?: ReactNode;
  onArchiveThread?: (threadId: string, hostId?: string) => void;
  onUnarchiveThread?: (threadId: string, hostId?: string) => void;
  onRenameThread?: (threadId: string, title: string, hostId?: string) => void;
  onForkThread?: (threadId: string, hostId?: string) => void;
  onDeleteThread?: (threadId: string, hostId?: string) => void;
  onPinThread?: (threadId: string, hostId?: string) => void;
  onUnpinThread?: (threadId: string, hostId?: string) => void;
  /** Plugin commands contributed to the thread actions surface. */
  pluginThreadActionCommands?: readonly ActivePluginCommand[];
  /** Invokes one plugin command with the acted-on project and thread ids. */
  onPluginThreadAction?: (
    pluginKey: string,
    commandId: string,
    projectId: string,
    threadId: string,
  ) => void;
};

/**
 * Sidebar navigation housing the flat conversation card list. Direct callers
 * without a shared registration modal keep the inline project registration form
 * above the list.
 */
export function ProjectSidebar({
  projects,
  onSelectProject,
  onCreateProject,
  onAddProject,
  mode,
  hostKind,
  hostName,
  providers,
  workspacesById,
  activitiesByThread,
  turnsByThread,
  agentTeamWorkersByThread,
  onOpenAgentTeamRun,
  capabilities,
  remoteFs,
  onSelectRemotePath,
  threadsByProject,
  threads,
  noProjectThreads,
  noProjectProject,
  archivedThreads,
  archivedCleanupHttp,
  storedArchivedThreads,
  doneThreadTimes,
  backgroundRunningThreadIds,
  draftThreadIds,
  onDismissMergeConflict,
  hostGroups,
  selectedProjectId,
  selectedHostId,
  selectedThreadId,
  onSelectThread,
  onNewThread,
  onCreateThread,
  onOpenProjectSettings,
  onDeleteProject,
  onRevealProject,
  collapsedProjectIds,
  onToggleProjectCollapsed,
  projectsHeading,
  groupedEmptyState,
  onArchiveThread,
  onUnarchiveThread,
  onRenameThread,
  onForkThread,
  onDeleteThread,
  onPinThread,
  onUnpinThread,
  pluginThreadActionCommands,
  onPluginThreadAction,
}: ProjectSidebarProps) {
  const t = useT();
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [browsing, setBrowsing] = useState(false);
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

  // A remote headless host can only browse through its directory listing
  // endpoint; without that capability the manual path stays the only input.
  const remoteBrowsing =
    hostKind === "remote_headless" &&
    capabilities?.supports_remote_fs === true &&
    remoteFs !== undefined;
  const nativeBrowsing = hostKind !== "remote_headless" && mode === "desktop";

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
      setError(t("Could not open the directory picker."));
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
      setError(t("Project name and root path are required."));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onCreateProject({
        name: name.trim(),
        root_path: rootPath.trim(),
        default_branch: "",
      });
      setName("");
      setRootPath("");
      // A completed registration collapses the form; only the initial project
      // load keeps it open while no project exists yet.
      setFormOpen(false);
    } catch (error) {
      // The host's rejection names the concrete policy failure, so it is shown
      // verbatim instead of a generic sentence the operator cannot act on.
      setError(failureOr(error, t("Could not create the project.")));
    }
    setBusy(false);
  };

  return (
    <section
      aria-label={t("Projects")}
      className="flex h-full min-h-0 w-full flex-col gap-1 px-0 pt-0"
    >
      {inlineForm ? (
        <div className="flex shrink-0 items-center justify-between gap-2 px-2.5 pt-1">
          <span className="truncate text-[13px] font-semibold text-muted-foreground">
            {t("Projects")}
          </span>
          <Button
            size="sm"
            variant="ghost"
            className="size-6 shrink-0 p-0"
            aria-label={t("Add project")}
            title={t("Add project")}
            aria-expanded={formVisible}
            aria-controls="add-project-form"
            onClick={() => {
              setFormOpen(!formVisible);
              setFormTouched(true);
            }}
          >
            <FolderPlus aria-hidden="true" className="size-3.5" />
          </Button>
        </div>
      ) : null}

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
            {t("Project name")}
          </label>
          <Input
            id="project-name"
            value={name}
            onChange={(event) => setName(event.target.value)}
            autoComplete="off"
          />
          <label className="text-xs text-muted-foreground" htmlFor="root-path">
            {t("Root path")}
          </label>
          <div className="flex gap-1">
            <Input
              id="root-path"
              value={rootPath}
              onChange={(event) => setRootPath(event.target.value)}
              placeholder={t("/path/to/project")}
              autoComplete="off"
            />
            {remoteBrowsing || nativeBrowsing ? (
              <Button variant="outline" onClick={() => void browse()}>
                {t("Browse")}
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
            {t("Create Project")}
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
        hostGroups={hostGroups}
        selectedProjectId={selectedProjectId}
        selectedHostId={selectedHostId}
        selectedThreadId={selectedThreadId}
        hostName={hostName}
        providers={providers}
        workspacesById={workspacesById}
        activitiesByThread={activitiesByThread}
        turnsByThread={turnsByThread}
        agentTeamWorkersByThread={agentTeamWorkersByThread}
        onOpenAgentTeamRun={onOpenAgentTeamRun}
        onSelectProject={onSelectProject}
        onSelectThread={onSelectThread}
        onNewThread={onNewThread}
        onCreateThread={onCreateThread}
        onOpenProjectSettings={onOpenProjectSettings}
        onDeleteProject={onDeleteProject}
        onRevealProject={onRevealProject}
        // A local desktop host owns the checkout on this machine; a browser
        // session and a remote host have no file manager to open it in.
        showRevealInFinder={
          mode === "desktop" && hostKind !== "remote_headless"
        }
        collapsedProjectIds={collapsedProjectIds}
        onToggleProjectCollapsed={onToggleProjectCollapsed}
        projectsHeading={projectsHeading}
        groupedEmptyState={groupedEmptyState}
        noProjectThreads={noProjectThreads}
        noProjectProject={noProjectProject}
        archivedThreads={archivedThreads}
        archivedCleanupHttp={archivedCleanupHttp}
        storedArchivedThreads={storedArchivedThreads}
        doneThreadTimes={doneThreadTimes}
        backgroundRunningThreadIds={backgroundRunningThreadIds}
        draftThreadIds={draftThreadIds}
        onDismissMergeConflict={onDismissMergeConflict}
        onArchiveThread={onArchiveThread}
        onUnarchiveThread={onUnarchiveThread}
        onRenameThread={onRenameThread}
        onForkThread={onForkThread}
        onDeleteThread={onDeleteThread}
        onPinThread={onPinThread}
        onUnpinThread={onUnpinThread}
        pluginThreadActionCommands={pluginThreadActionCommands}
        onPluginThreadAction={onPluginThreadAction}
        hideHeading
      />
    </section>
  );
}
