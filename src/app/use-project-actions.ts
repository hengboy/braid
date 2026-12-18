import {
  asRecord,
  NO_PROJECT_ID,
  threadKeys,
  workspaceKeys,
} from "@braid/client-runtime";
import type {
  CreateProjectRequest,
  InitProjectRequest,
  Project,
  Thread,
  Turn,
} from "@braid/protocol-ts";
import type { QueryClient, QueryKey } from "@tanstack/react-query";
import { useRef, useState } from "react";
import type { ComposerDraft } from "../features/thread/Composer";
import type { resolveComposerDefaults } from "../features/thread/composerDefaults";
import {
  isUnstartedThread,
  newestFirst,
} from "../features/thread/thread-sections";
import { describeError, failureOf } from "../lib/errors";
import { useT } from "../lib/i18n";
import { getPlatform } from "../platform";
import type { BraidClient } from "./App";
import {
  createdThreadFromCommand,
  type DraftPathGrantSpec,
  extractAccessScopeResult,
  nextCommandId,
  planDraftGrantChanges,
} from "./command-results";

type PendingProjectDelete = { projectId: string; name: string };

/** Strips trailing slashes so workspace coverage comparisons match the host. */
function trimTrailingSlashes(path: string): string {
  return path.length > 1 ? path.replace(/\/+$/, "") : path;
}

/**
 * Drops desired draft grants already covered by the session workspace root,
 * matching host seeding, which skips workspace-covered defaults.
 */
function desiredGrantsOutsideWorkspace(
  grants: readonly DraftPathGrantSpec[],
  workspaceRoot: string | null | undefined,
): DraftPathGrantSpec[] {
  if (!workspaceRoot) {
    return [...grants];
  }
  const root = trimTrailingSlashes(workspaceRoot);
  return grants.filter((grant) => {
    const path = trimTrailingSlashes(grant.path);
    if (root === "/") {
      return !path.startsWith("/");
    }
    return path !== root && !path.startsWith(`${root}/`);
  });
}

export type ProjectActions = {
  adoptProject: (created: Project) => Promise<void>;
  createProject: (request: CreateProjectRequest) => Promise<void>;
  openNewProject: () => void;
  selectNoProject: () => Promise<boolean>;
  createProjectFromDialog: (request: {
    name: string;
    root_path: string;
  }) => Promise<void>;
  loadProjectDefaults: () => Promise<{ default_projects_dir: string | null }>;
  initProjectFromDialog: (request: InitProjectRequest) => Promise<void>;
  toggleAutoWorktree: (projectId: string, enabled: boolean) => Promise<void>;
  ensureNoProjectSpace: () => Promise<boolean>;
  createThreadInProject: (
    projectId: string,
    workspaceMode: "auto" | "worktree" | "main",
    worktreeBaseBranch?: string,
  ) => Promise<void>;
  newThreadForProject: (
    projectId: string,
    workspaceMode: "auto" | "worktree" | "main",
    worktreeBaseBranch?: string,
  ) => Promise<void>;
  newThread: (
    workspaceMode: "auto" | "worktree" | "main",
    worktreeBaseBranch?: string,
  ) => Promise<void>;
  newThreadInProject: (
    workspaceMode: "auto" | "worktree" | "main",
    projectId?: string,
    worktreeBaseBranch?: string,
  ) => Promise<void>;
  deleteProject: (projectId: string) => Promise<void>;
  pendingProjectDelete: PendingProjectDelete | null;
  requestProjectDelete: (projectId: string) => void;
  confirmProjectDelete: () => Promise<void>;
  cancelProjectDelete: () => void;
  revealProjectInFileManager: (project: Project) => Promise<void>;
  submitMessage: (draft: ComposerDraft) => Promise<boolean>;
  ensureDraftThread: (projectId: string) => Promise<Thread | null>;
  startThreadFromDraft: (
    projectId: string,
    draft: ComposerDraft,
  ) => Promise<boolean>;
  /**
   * Creates and starts a Braid thread for a Pull requests / Issues workflow
   * session without selecting it, so the tool page can keep its session screen.
   */
  startSessionThread: (input: {
    projectId: string;
    prompt: string;
    providerId: string;
    modelId: string;
    reasoningEffort: string | null;
    workspaceMode?: "auto" | "worktree" | "main";
  }) => Promise<{ threadId: string; worktree?: string } | null>;
};

/**
 * Owns project registration and the first-message path: creating or adopting a
 * project, ensuring the hidden No Project space, creating a thread, and
 * submitting a draft into a new or selected conversation.
 */
export function useProjectActions(input: {
  client: BraidClient;
  queryClient: QueryClient;
  noProjectKey: QueryKey;
  resolvedComposerDefaults: ReturnType<typeof resolveComposerDefaults>;
  newThreadProjectTarget: string | null;
  selectedThread: Thread | undefined;
  projects: Project[];
  threadsByProject: Record<string, Thread[]>;
  turnsByThread?: Record<string, Turn[]>;
  selectThread: (threadId: string, projectId: string) => void;
  revealProject: (projectId: string) => void;
  runCommand: (command: Record<string, unknown>) => Promise<unknown>;
  setAtHome: (atHome: boolean) => void;
  setNewThreadProjectId: (projectId: string | null) => void;
  setExplicitProjectId: (projectId: string | null) => void;
  setExplicitThreadId: (threadId: string | null) => void;
  setCommandError: (message: string | null) => void;
  setNewProjectOpen: (open: boolean) => void;
}): ProjectActions {
  const {
    client,
    newThreadProjectTarget,
    noProjectKey,
    projects,
    queryClient,
    resolvedComposerDefaults,
    revealProject,
    runCommand,
    selectedThread,
    selectThread,
    setAtHome,
    setCommandError,
    setExplicitProjectId,
    setExplicitThreadId,
    setNewProjectOpen,
    setNewThreadProjectId,
    threadsByProject,
    turnsByThread,
  } = input;
  const t = useT();
  const [pendingProjectDelete, setPendingProjectDelete] =
    useState<PendingProjectDelete | null>(null);
  /**
   * Unstarted threads created to hold attachments uploaded from a threadless
   * draft. The draft keeps its local input; the row only exists so the host
   * has a thread to bind the upload to and is reused when the draft is sent.
   */
  const draftThreadsRef = useRef(new Map<string, Thread>());

  /**
   * Returns the live unstarted thread already prepared for a draft's project,
   * or drops the cached id when that row was archived, started or removed.
   */
  const liveDraftThread = (projectId: string): Thread | null => {
    const cached = draftThreadsRef.current.get(projectId);
    if (!cached) {
      return null;
    }
    const live = (
      client.store.getState().hosts[client.hostId]?.threads ?? []
    ).find((thread) => thread.thread_id === cached.thread_id);
    const usable =
      live !== undefined &&
      (live.archived_at === null || live.archived_at === undefined) &&
      (live.status === "idle" || live.status === "unknown") &&
      (turnsByThread?.[live.thread_id]?.length ?? 0) === 0;
    if (!usable) {
      draftThreadsRef.current.delete(projectId);
      return null;
    }
    return live;
  };

  /**
   * Ensures a threadless draft can upload an attachment by creating (or
   * reusing) an unstarted thread row for its project without selecting it, so
   * the composer stays mounted and keeps its draft text and local chips.
   */
  const ensureDraftThread = async (
    projectId: string,
  ): Promise<Thread | null> => {
    const existing = liveDraftThread(projectId);
    if (existing) {
      return existing;
    }
    try {
      if (projectId === NO_PROJECT_ID && !(await ensureNoProjectSpace())) {
        return null;
      }
      const result = await runCommand({
        method: "thread_create",
        project_id: projectId,
        provider: resolvedComposerDefaults.providerId,
        model: resolvedComposerDefaults.modelId,
        reasoning_effort: resolvedComposerDefaults.reasoningEffort,
        permission_mode: resolvedComposerDefaults.permissionMode,
        interaction_mode: "normal",
        workspace_mode: "auto",
      });
      if (asRecord(result)?.ok === false) {
        return null;
      }
      const created = createdThreadFromCommand(result);
      if (!created) {
        const failure = failureOf(result, t);
        if (failure || asRecord(result)?.status === "rejected") {
          setCommandError(failure ?? t("The host rejected the new thread."));
        }
        return null;
      }
      const current =
        client.store.getState().hosts[client.hostId]?.threads ?? [];
      if (!current.some((thread) => thread.thread_id === created.thread_id)) {
        client.store.setThreads(client.hostId, projectId, [
          ...current,
          created,
        ]);
      }
      draftThreadsRef.current.set(projectId, created);
      void refreshProjectProjections(projectId);
      return created;
    } catch (error) {
      setCommandError(describeError(error));
      return null;
    }
  };

  /**
   * Refreshes one project's thread and workspace projections together. A
   * created or isolated thread persists its workspace row in the same command,
   * so refreshing only the thread would leave the project's workspace list
   * stale and the session card on an unknown checkout.
   */
  const refreshProjectProjections = (projectId: string) =>
    Promise.all([
      queryClient.invalidateQueries({
        queryKey: threadKeys.all(client.hostId),
      }),
      queryClient.invalidateQueries({
        queryKey: workspaceKeys.byProject(client.hostId, projectId).queryKey,
      }),
    ]);

  /**
   * Adopts a project the host just registered: it joins the visible list when
   * absent, becomes the New Thread and composer target, and the composite
   * thread and workspace reads refresh for the row that did not exist before.
   */
  const adoptProject = async (created: Project) => {
    const current =
      client.store.getState().hosts[client.hostId]?.projects ?? [];
    if (!current.some((project) => project.project_id === created.project_id)) {
      client.store.setProjects(client.hostId, [...current, created]);
    }
    setExplicitProjectId(created.project_id);
    setNewThreadProjectId(created.project_id);
    await Promise.all([
      queryClient.invalidateQueries({
        queryKey: [...threadKeys.all(client.hostId), "composite"],
      }),
      queryClient.invalidateQueries({
        queryKey: workspaceKeys.byProject(client.hostId, created.project_id)
          .queryKey,
      }),
    ]);
  };

  const createProject = async (request: CreateProjectRequest) => {
    const created = await client.http.createProject(request);
    await adoptProject(created);
  };

  /**
   * Selects the hidden "No Project" scratch space, ensuring it exists on a host
   * that has not created it yet. It never joins the visible project list. It
   * resolves after the hidden space exists and answers `false` when the ensure
   * failed, so a caller that starts a thread there waits for the row.
   */
  const selectNoProject = async (): Promise<boolean> => {
    try {
      const existing = await client.http.getNoProject?.();
      const hidden = existing ?? (await client.http.ensureNoProject?.());
      if (!hidden) {
        setCommandError(t("This host cannot open the No Project space."));
        return false;
      }
      queryClient.setQueryData(noProjectKey, hidden);
      setAtHome(false);
      setNewThreadProjectId(NO_PROJECT_ID);
      setExplicitProjectId(NO_PROJECT_ID);
      setExplicitThreadId(null);
      return true;
    } catch (error) {
      setCommandError(describeError(error));
      return false;
    }
  };

  /**
   * Opens the unified Add Project modal on its Sources view. The native
   * directory picker belongs to the modal's Local folder source, so every
   * entry point - sidebar, filter, composer, home and command palette - takes
   * the same keyboard-first path.
   */
  const openNewProject = () => {
    setNewProjectOpen(true);
  };

  /** Registers a directory chosen in the dialog and selects the new project. */
  const createProjectFromDialog = async (request: {
    name: string;
    root_path: string;
  }) => {
    // A rejection propagates to the dialog, which keeps itself open and shows
    // the host's message inline; no store state changes before success.
    await createProject(request as CreateProjectRequest);
  };

  /** Loads the host's new-project defaults for the dialog probe. */
  const loadProjectDefaults = async (): Promise<{
    default_projects_dir: string | null;
  }> => {
    const load = client.http.getProjectDefaults;
    if (!load) {
      throw new Error(t("New project creation is not supported on this host."));
    }
    const defaults = await load();
    return { default_projects_dir: defaults.default_projects_dir ?? null };
  };

  /** Initializes a new local Git project and adopts the returned project. */
  const initProjectFromDialog = async (request: InitProjectRequest) => {
    const init = client.http.initProject;
    if (!init) {
      throw new Error(t("New project creation is not supported on this host."));
    }
    const created = await init(request);
    await adoptProject(created);
  };

  const toggleAutoWorktree = async (
    projectId: string,
    enabled: boolean,
  ): Promise<void> => {
    const update = client.http.updateProject;
    if (!update) {
      throw new Error(t("project updates are unavailable"));
    }
    const updated = await update(projectId, { auto_worktree: enabled });
    const current =
      client.store.getState().hosts[client.hostId]?.projects ?? [];
    client.store.setProjects(
      client.hostId,
      current.map((project) =>
        project.project_id === projectId ? updated : project,
      ),
    );
  };

  /**
   * Ensures the hidden No Project space exists and caches it. Callers that
   * create a thread there wait for the row first, because the host refuses a
   * create for a project that does not exist yet.
   */
  const ensureNoProjectSpace = async (): Promise<boolean> => {
    try {
      if (queryClient.getQueryData(noProjectKey)) {
        return true;
      }
      const hidden = await client.http.ensureNoProject?.();
      if (!hidden) {
        setCommandError(t("This host cannot open the No Project space."));
        return false;
      }
      queryClient.setQueryData(noProjectKey, hidden);
      return true;
    } catch (error) {
      setCommandError(describeError(error));
      return false;
    }
  };

  /** Creates the thread row and opens its detail for an already-ready project. */
  const createThreadInProject = async (
    projectId: string,
    workspaceMode: "auto" | "worktree" | "main",
    worktreeBaseBranch?: string,
  ) => {
    let result: unknown;
    try {
      result = await client.submit({
        method: "thread_create",
        project_id: projectId,
        provider: resolvedComposerDefaults.providerId,
        model: resolvedComposerDefaults.modelId,
        reasoning_effort: resolvedComposerDefaults.reasoningEffort,
        permission_mode: resolvedComposerDefaults.permissionMode,
        interaction_mode: "normal",
        workspace_mode: workspaceMode,
        // The start branch only belongs to an isolated worktree; every other
        // mode keeps the field off the wire so the host's fail-closed check
        // never sees a base it would reject.
        ...(workspaceMode === "worktree" && worktreeBaseBranch
          ? { worktree_base_branch: worktreeBaseBranch }
          : {}),
        command_id: nextCommandId(),
      });
    } catch (error) {
      setCommandError(describeError(error));
      return;
    }
    const created = createdThreadFromCommand(result);
    if (!created) {
      // A rejected command is a receipt, not a thrown error: the host answers
      // `status: "rejected"` with the reason, so a caller that only catches
      // exceptions would drop the failure and leave the click silent.
      const failure = failureOf(result, t);
      if (failure || asRecord(result)?.status === "rejected") {
        setCommandError(failure ?? t("The host rejected the new thread."));
      }
      return;
    }
    const current = client.store.getState().hosts[client.hostId]?.threads ?? [];
    if (!current.some((thread) => thread.thread_id === created.thread_id)) {
      client.store.setThreads(client.hostId, projectId, [...current, created]);
    }
    setExplicitProjectId(projectId);
    setExplicitThreadId(created.thread_id);
    // The draft owns the pane until the created row exists, so a slow isolated
    // worktree can never fall back to the project's newest conversation.
    setAtHome(false);
    // `thread_created` is committed to the new thread's own stream, which this
    // client subscribes to only after selecting the thread. Merging the command
    // result shows the row now, and this mutation refresh reconciles it with the
    // committed projection.
    await refreshProjectProjections(projectId);
  };

  /**
   * Moves the selected conversation into a fresh isolated worktree when it has
   * not started. A worktree picked for a new conversation belongs to that
   * conversation, so the switch never leaves a second empty row behind. Returns
   * `false` when there is no unstarted conversation to reuse and the caller has
   * to create one instead.
   */
  const isolateUnstartedThread = async (
    projectId: string,
  ): Promise<boolean> => {
    if (!selectedThread || selectedThread.project_id !== projectId) {
      return false;
    }
    if (
      !isUnstartedThread(
        selectedThread,
        turnsByThread?.[selectedThread.thread_id],
      )
    ) {
      return false;
    }
    try {
      await client.submit({
        method: "thread_isolate",
        thread_id: selectedThread.thread_id,
        command_id: nextCommandId(),
      });
    } catch (error) {
      setCommandError(describeError(error));
      return true;
    }
    await refreshProjectProjections(projectId);
    return true;
  };

  /**
   * Newest conversation of a project that has not sent its first message. The
   * New Thread entry points resume this row so repeated clicks do not stack
   * identical empty conversations, and its typed input and posture stay on the
   * same thread instead of being lost with the discarded row.
   */
  const unstartedThreadInProject = (projectId: string): Thread | null => {
    const rows = (threadsByProject[projectId] ?? []).filter((thread) =>
      isUnstartedThread(thread, turnsByThread?.[thread.thread_id]),
    );
    return newestFirst(rows)[0] ?? null;
  };

  const newThreadForProject = async (
    projectId: string,
    workspaceMode: "auto" | "worktree" | "main",
    worktreeBaseBranch?: string,
  ) => {
    revealProject(projectId);
    setNewThreadProjectId(projectId);
    // An explicit start branch makes a different empty conversation, so it must
    // never be folded into an existing draft or moved in place.
    const reusable = !worktreeBaseBranch;
    // A worktree pick on a conversation that has not started moves that
    // conversation instead of opening a second empty one beside it.
    if (
      reusable &&
      workspaceMode === "worktree" &&
      (await isolateUnstartedThread(projectId))
    ) {
      setAtHome(false);
      return;
    }
    // Only the mode-agnostic entry points resume a draft; an explicit worktree
    // or main-checkout request always creates the conversation it asked for.
    if (reusable && workspaceMode === "auto") {
      const existing = unstartedThreadInProject(projectId);
      if (existing) {
        selectThread(existing.thread_id, projectId);
        return;
      }
    }
    if (projectId === NO_PROJECT_ID && !(await ensureNoProjectSpace())) {
      return;
    }
    await createThreadInProject(projectId, workspaceMode, worktreeBaseBranch);
  };

  const newThread = async (
    workspaceMode: "auto" | "worktree" | "main",
    worktreeBaseBranch?: string,
  ) => {
    if (!newThreadProjectTarget) {
      return;
    }
    await newThreadForProject(
      newThreadProjectTarget,
      workspaceMode,
      worktreeBaseBranch,
    );
  };

  /**
   * Starts a thread in an explicit project when one is supplied, so a caller
   * that just changed the pending target does not depend on that state update
   * having flushed before the command dispatches. An explicit hidden target is
   * already ensured by its caller; the pending-target path still ensures it.
   */
  const newThreadInProject = async (
    workspaceMode: "auto" | "worktree" | "main",
    projectId?: string,
    worktreeBaseBranch?: string,
  ) => {
    const target = projectId ?? newThreadProjectTarget;
    if (!target) {
      return;
    }
    if (projectId === undefined) {
      await newThreadForProject(target, workspaceMode, worktreeBaseBranch);
      return;
    }
    revealProject(target);
    setNewThreadProjectId(target);
    if (!worktreeBaseBranch && workspaceMode === "auto") {
      const existing = unstartedThreadInProject(target);
      if (existing) {
        selectThread(existing.thread_id, target);
        return;
      }
    }
    await createThreadInProject(target, workspaceMode, worktreeBaseBranch);
  };

  /** Deletes a project; its committed event drops the rows and their threads. */
  const deleteProject = async (projectId: string) => {
    await runCommand({ method: "project_delete", project_id: projectId });
  };

  /** Opens the confirmation for one project instead of deleting it at once. */
  const requestProjectDelete = (projectId: string) => {
    const project = projects.find((item) => item.project_id === projectId);
    setPendingProjectDelete({ projectId, name: project?.name ?? projectId });
  };

  const confirmProjectDelete = async () => {
    const pending = pendingProjectDelete;
    if (!pending) {
      return;
    }
    setPendingProjectDelete(null);
    await deleteProject(pending.projectId);
  };

  /** Reveals a local checkout through the desktop shell's file manager. */
  const revealProjectInFileManager = async (project: Project) => {
    try {
      const platform = await getPlatform();
      await platform.revealInFileManager(project.root_path);
    } catch (error) {
      setCommandError(describeError(error));
    }
  };

  const submitMessage = (draft: ComposerDraft): Promise<boolean> => {
    if (selectedThread) {
      void runCommand({
        method: "message_submit",
        thread_id: selectedThread.thread_id,
        message: { text: draft.text, attachments: draft.attachments },
        dispatch_mode: draft.dispatchMode,
        delivery_intent: draft.deliveryIntent,
        interaction_mode: draft.interactionMode,
        permission_mode: draft.permissionMode,
        provider: draft.provider,
        model: draft.model,
        reasoning_effort: draft.reasoningEffort,
        ...(draft.confirmedPathGrants && draft.confirmedPathGrants.length > 0
          ? { confirmed_path_grants: draft.confirmedPathGrants }
          : {}),
      });
      return Promise.resolve(true);
    }
    const targetProjectId = newThreadProjectTarget;
    if (!targetProjectId) {
      return Promise.resolve(false);
    }
    return startThreadFromDraft(targetProjectId, draft);
  };

  /**
   * Creates a thread for a draft submission and sends its first message. The
   * hidden No Project space is ensured first, because the host rejects a
   * thread_create for a project row that does not exist yet. A failure leaves
   * the draft untouched and reports through the dismissible command error.
   */
  const startThreadFromDraft = async (
    projectId: string,
    draft: ComposerDraft,
  ): Promise<boolean> => {
    try {
      let created = liveDraftThread(projectId);
      if (!created) {
        if (projectId === NO_PROJECT_ID && !(await ensureNoProjectSpace())) {
          return false;
        }
        const result = await runCommand({
          method: "thread_create",
          project_id: projectId,
          provider: draft.provider,
          model: draft.model,
          reasoning_effort: draft.reasoningEffort,
          permission_mode: draft.permissionMode,
          interaction_mode: draft.interactionMode,
          workspace_mode: draft.worktree ? "worktree" : "auto",
          // The base travels only with an isolated worktree request; the default
          // draft path stays byte-for-byte the old `workspace_mode: "auto"`.
          ...(draft.worktree && draft.worktreeBaseBranch
            ? { worktree_base_branch: draft.worktreeBaseBranch }
            : {}),
        });
        if (asRecord(result)?.ok === false) {
          return false;
        }
        const fresh = createdThreadFromCommand(result);
        if (!fresh) {
          const failure = failureOf(result, t);
          if (failure || asRecord(result)?.status === "rejected") {
            setCommandError(failure ?? t("The host rejected the new thread."));
          }
          return false;
        }
        const current =
          client.store.getState().hosts[client.hostId]?.threads ?? [];
        if (!current.some((thread) => thread.thread_id === fresh.thread_id)) {
          client.store.setThreads(client.hostId, projectId, [
            ...current,
            fresh,
          ]);
        }
        created = fresh;
        // The host persists the thread's workspace row with the thread, so the
        // project's projection refetches now instead of waiting for the first
        // message to be accepted.
        void refreshProjectProjections(projectId);
      }
      const rejectedCommand = (result: unknown): boolean => {
        const record = asRecord(result);
        return (
          record?.ok === false ||
          record?.status === "rejected" ||
          record?.status === "failed"
        );
      };
      const runDraftScopeCommand = async (
        command: Record<string, unknown>,
        fallback: string,
      ): Promise<boolean> => {
        const result = await runCommand(command);
        if (!rejectedCommand(result)) {
          return true;
        }
        setCommandError(failureOf(result, t) ?? t(fallback));
        return false;
      };
      const addDraftGrant = (grant: DraftPathGrantSpec) =>
        runDraftScopeCommand(
          {
            method: "thread_path_grant_add",
            thread_id: created.thread_id,
            path: grant.path,
            access_mode: grant.access_mode,
            scope: "session",
            source: grant.source,
          },
          "The path grant could not be added.",
        );
      if (draft.draftPathGrants !== undefined) {
        const desiredGrants = draft.draftPathGrants;
        const readScope = async () => {
          try {
            const scopeResult = await client.submit({
              method: "thread_access_scope_get",
              thread_id: created.thread_id,
              command_id: nextCommandId(),
            });
            return rejectedCommand(scopeResult)
              ? null
              : extractAccessScopeResult(scopeResult);
          } catch {
            return null;
          }
        };
        // The scope read is best-effort: bypass the error-setting runCommand
        // wrapper so hosts without the command fall back to add-only silently,
        // with one silent retry for a transient failure.
        let scope = await readScope();
        if (!scope) {
          scope = await readScope();
        }
        if (scope) {
          const plan = planDraftGrantChanges(
            scope.grants,
            desiredGrantsOutsideWorkspace(desiredGrants, scope.workspace_root),
          );
          for (const grant of plan.revoke) {
            if (
              !(await runDraftScopeCommand(
                {
                  method: "thread_path_grant_revoke",
                  thread_id: created.thread_id,
                  grant_id: grant.grant_id,
                },
                "The path grant could not be added.",
              ))
            ) {
              return false;
            }
          }
          for (const grant of plan.updateMode) {
            if (
              !(await runDraftScopeCommand(
                {
                  method: "thread_path_grant_update_mode",
                  thread_id: created.thread_id,
                  grant_id: grant.grant_id,
                  access_mode: grant.access_mode,
                },
                "The path grant could not be added.",
              ))
            ) {
              return false;
            }
          }
          for (const grant of plan.add) {
            if (!(await addDraftGrant(grant))) {
              return false;
            }
          }
        } else {
          // A host without a scope read still receives the desired additions.
          for (const grant of desiredGrants) {
            if (!(await addDraftGrant(grant))) {
              return false;
            }
          }
        }
      }
      if (draft.draftCapabilities !== undefined) {
        const capabilitiesUpdated = await runDraftScopeCommand(
          {
            method: "thread_isolation_update",
            thread_id: created.thread_id,
            capabilities: draft.draftCapabilities,
          },
          "Session capabilities could not be updated.",
        );
        if (!capabilitiesUpdated) {
          return false;
        }
      } else if (draft.draftSshAgentAccess) {
        const sshUpdated = await runDraftScopeCommand(
          {
            method: "thread_isolation_update",
            thread_id: created.thread_id,
            ssh_agent_access: true,
          },
          "SSH agent access could not be enabled.",
        );
        if (!sshUpdated) {
          return false;
        }
      }
      const submitted = await runCommand({
        method: "message_submit",
        thread_id: created.thread_id,
        message: { text: draft.text, attachments: draft.attachments },
        dispatch_mode: draft.dispatchMode,
        delivery_intent: draft.deliveryIntent,
        interaction_mode: draft.interactionMode,
        permission_mode: draft.permissionMode,
        provider: draft.provider,
        model: draft.model,
        reasoning_effort: draft.reasoningEffort,
        ...(draft.confirmedPathGrants && draft.confirmedPathGrants.length > 0
          ? { confirmed_path_grants: draft.confirmedPathGrants }
          : {}),
      });
      if (asRecord(submitted)?.ok === false) {
        setCommandError(
          describeError(
            asRecord(submitted)?.error ?? t("The message could not be sent."),
          ),
        );
        return false;
      }
      draftThreadsRef.current.delete(projectId);
      // Navigation follows the accepted submit: the created row stays in the
      // store, but a rejected first message must leave the draft mounted so its
      // text and attachments survive for a retry.
      setNewThreadProjectId(projectId);
      setExplicitProjectId(projectId);
      setExplicitThreadId(created.thread_id);
      setAtHome(false);
      void queryClient.invalidateQueries({
        queryKey: threadKeys.all(client.hostId),
      });
      return true;
    } catch (error) {
      setCommandError(describeError(error));
      return false;
    }
  };
  /** Creates and starts a workflow session thread without navigating to it. */
  const startSessionThread = async (input: {
    projectId: string;
    prompt: string;
    providerId: string;
    modelId: string;
    reasoningEffort: string | null;
    workspaceMode?: "auto" | "worktree" | "main";
  }): Promise<{ threadId: string; worktree?: string } | null> => {
    try {
      const result = await client.submit({
        method: "thread_create",
        project_id: input.projectId,
        provider: input.providerId,
        model: input.modelId,
        reasoning_effort: input.reasoningEffort,
        permission_mode: "supervised",
        interaction_mode: "normal",
        workspace_mode: input.workspaceMode ?? "worktree",
        command_id: nextCommandId(),
      });
      const created = createdThreadFromCommand(result);
      if (!created) {
        const failure = failureOf(result, t);
        if (failure || asRecord(result)?.status === "rejected") {
          setCommandError(failure ?? t("The host rejected the new thread."));
        }
        return null;
      }
      const current =
        client.store.getState().hosts[client.hostId]?.threads ?? [];
      if (!current.some((thread) => thread.thread_id === created.thread_id)) {
        client.store.setThreads(client.hostId, input.projectId, [
          ...current,
          created,
        ]);
      }
      await client.submit({
        method: "message_submit",
        thread_id: created.thread_id,
        message: { text: input.prompt, attachments: [] },
        dispatch_mode: "start_immediately",
        delivery_intent: "auto",
        interaction_mode: "normal",
        permission_mode: "supervised",
        provider: input.providerId,
        model: input.modelId,
        reasoning_effort: input.reasoningEffort,
        command_id: nextCommandId(),
      });
      await refreshProjectProjections(input.projectId);
      const workspace = (
        client.store.getState().hosts[client.hostId]?.workspacesByProject?.[
          input.projectId
        ] ?? []
      ).find((item) => item.workspace_id === created.workspace_id);
      return {
        threadId: created.thread_id,
        ...(workspace?.worktree_path
          ? { worktree: workspace.worktree_path }
          : {}),
      };
    } catch (error) {
      setCommandError(describeError(error));
      return null;
    }
  };

  const cancelProjectDelete = () => setPendingProjectDelete(null);

  return {
    adoptProject,
    createProject,
    openNewProject,
    selectNoProject,
    createProjectFromDialog,
    loadProjectDefaults,
    initProjectFromDialog,
    toggleAutoWorktree,
    ensureNoProjectSpace,
    createThreadInProject,
    newThreadForProject,
    newThread,
    newThreadInProject,
    deleteProject,
    pendingProjectDelete,
    requestProjectDelete,
    confirmProjectDelete,
    cancelProjectDelete,
    revealProjectInFileManager,
    submitMessage,
    ensureDraftThread,
    startThreadFromDraft,
    startSessionThread,
  };
}
