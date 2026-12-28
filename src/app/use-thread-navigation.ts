import { type BraidStoreApi, NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread } from "@braid/protocol-ts";
import { useEffect, useMemo, useRef, useState } from "react";
import { groupThreadsByProject } from "../features/thread/thread-sections";
import {
  emptyNavigationHistory,
  goBack,
  goForward,
  goHome,
  type HistoryEntry,
  type HistoryEntryExists,
  type NavigationHistory,
  navigationAvailability,
  recordSelection,
} from "./navigation-history";

/** Waiting rows outrank idle rows when two threads share the same timestamp. */
const ATTENTION_STATUSES = new Set(["waiting_approval"]);

/**
 * Thread a jump targets. A request that names its thread selects that thread; a
 * workspace-wide request falls back to the workspace's first thread.
 */
export function jumpThread(
  target: { threadId?: string | null; workspaceId?: string | null },
  threads: Thread[],
): Thread | undefined {
  if (target.threadId) {
    return threads.find((thread) => thread.thread_id === target.threadId);
  }
  if (target.workspaceId) {
    return threads.find((thread) => thread.workspace_id === target.workspaceId);
  }
  return undefined;
}

/** Thread the operator asked to open, kept until it hydrates. */
export type PendingJump = {
  hostId: string;
  threadId: string | null;
  workspaceId: string | null;
  /** Project the thread belongs to, when the jump crosses projects. */
  projectId?: string | null;
};

type NavigationClient = {
  hostId: string;
  store: BraidStoreApi;
};

export type ThreadNavigation = {
  atHome: boolean;
  setAtHome: (atHome: boolean) => void;
  explicitThreadId: string | null;
  setExplicitThreadId: (threadId: string | null) => void;
  explicitProjectId: string | null;
  setExplicitProjectId: (projectId: string | null) => void;
  newThreadProjectId: string | null;
  setNewThreadProjectId: (projectId: string | null) => void;
  selectedProjectId: string | null;
  selectedThreadId: string | null;
  selectedThread: Thread | undefined;
  projectThreads: Thread[];
  /** Live threads grouped by project, the same grouping the sidebar renders. */
  threadsByProject: Record<string, Thread[]>;
  newThreadProjectTarget: string | null;
  historyAvailability: { canBack: boolean; canForward: boolean };
  selectThread: (threadId: string, projectId: string) => void;
  openNewThreadDraft: (projectId: string) => void;
  goToHome: () => void;
  navigateBack: () => void;
  navigateForward: () => void;
  pendingJump: PendingJump | null;
  setPendingJump: (jump: PendingJump | null) => void;
};

/**
 * Owns the workbench's selection: the explicit thread and project, the home
 * draft, the next-New-Thread target, the bounded history and a held cross-host
 * jump. The visible thread is derived, never stored separately, so a host
 * switch or a refetch cannot leave a stale row selected.
 */
export function useThreadNavigation(input: {
  client: NavigationClient;
  threads: Thread[];
  knownThreadRows: Thread[];
  knownProjects: Project[];
  markSeen: (hostId: string, threadId: string) => void;
  revealProject: (projectId: string) => void;
  leaveToolPage: () => void;
  manager?: { selectHost?: (hostId: string) => void };
}): ThreadNavigation {
  const {
    client,
    knownProjects,
    knownThreadRows,
    leaveToolPage,
    manager,
    markSeen,
    revealProject,
    threads,
  } = input;

  const [explicitThreadId, setExplicitThreadId] = useState<string | null>(null);
  const [explicitProjectId, setExplicitProjectId] = useState<string | null>(
    null,
  );
  /**
   * The home draft hides any thread and tool page. A fresh launch starts here
   * so the operator can chat without picking a history row.
   */
  const [atHome, setAtHome] = useState(true);
  /**
   * Project the New Thread action and composer target, kept independent of the
   * conversation the workspace currently shows. The initial draft targets the
   * hidden No Project space, which is ensured on first submission.
   */
  const [newThreadProjectId, setNewThreadProjectId] = useState<string | null>(
    NO_PROJECT_ID,
  );
  const [history, setHistory] = useState<NavigationHistory>(
    emptyNavigationHistory,
  );
  /** Thread a history navigation just selected, so it is not recorded again. */
  const historyAppliedThread = useRef<string | null>(null);
  const [pendingJump, setPendingJump] = useState<PendingJump | null>(null);
  /** Host the shell was last rendered for, so a switch runs its landing once. */
  const previousHostId = useRef(client.hostId);
  const pendingJumpRef = useRef(pendingJump);
  pendingJumpRef.current = pendingJump;

  // Navigation state belongs to the host that opened it. A held jump for the
  // new host keeps its own target; every other host switch lands on the draft.
  useEffect(() => {
    if (previousHostId.current === client.hostId) {
      return;
    }
    previousHostId.current = client.hostId;
    if (pendingJumpRef.current?.hostId === client.hostId) {
      return;
    }
    setAtHome(true);
    setNewThreadProjectId(NO_PROJECT_ID);
    setExplicitThreadId(null);
    setExplicitProjectId(null);
  }, [client.hostId]);

  /** Opens one thread row and leaves the empty home workspace. */
  const selectThread = (threadId: string, projectId: string) => {
    // An explicit selection supersedes any held jump, including one whose
    // target thread never hydrates; a stale jump must not pull the operator
    // back to its project on subsequent selections.
    setPendingJump(null);
    markSeen(client.hostId, threadId);
    setAtHome(false);
    leaveToolPage();
    revealProject(projectId);
    setNewThreadProjectId(projectId);
    setExplicitProjectId(projectId);
    setExplicitThreadId(threadId);
  };

  // A history entry still names a target when it is the home workspace, a peer
  // this client cannot inspect yet, or a row the active host still lists.
  const historyEntryExists: HistoryEntryExists = (entry) =>
    entry.kind === "home" ||
    entry.hostId !== client.hostId ||
    knownThreadRows.some((thread) => thread.thread_id === entry.threadId);

  const historyAvailability = navigationAvailability(
    history,
    historyEntryExists,
  );

  /** Restores one stored entry, switching hosts when the entry names another. */
  const applyHistoryEntry = (entry: HistoryEntry) => {
    if (entry.kind === "home") {
      setAtHome(true);
      setNewThreadProjectId(null);
      return;
    }
    if (entry.hostId === client.hostId) {
      historyAppliedThread.current = entry.threadId;
      selectThread(entry.threadId, entry.projectId);
      return;
    }
    // A peer's rows hydrate after the switch, so the jump waits for them.
    setAtHome(false);
    setNewThreadProjectId(entry.projectId);
    setExplicitProjectId(entry.projectId);
    setExplicitThreadId(entry.threadId);
    manager?.selectHost?.(entry.hostId);
    setPendingJump({
      hostId: entry.hostId,
      threadId: entry.threadId,
      workspaceId: null,
      projectId: entry.projectId,
    });
  };

  const navigateBack = () => {
    const next = goBack(history, historyEntryExists);
    if (next === history) {
      return;
    }
    setHistory(next);
    const entry = next.entries[next.index];
    if (entry) {
      applyHistoryEntry(entry);
    }
  };

  const navigateForward = () => {
    const next = goForward(history, historyEntryExists);
    if (next === history) {
      return;
    }
    setHistory(next);
    const entry = next.entries[next.index];
    if (entry) {
      applyHistoryEntry(entry);
    }
  };

  /** Opens the threadless New Thread draft targeting one project. */
  const openNewThreadDraft = (projectId: string) => {
    setPendingJump(null);
    leaveToolPage();
    revealProject(projectId);
    setNewThreadProjectId(projectId);
    setExplicitProjectId(projectId);
    setExplicitThreadId(null);
    setAtHome(true);
  };

  /** Returns the New Thread action to the No Project draft workspace. */
  const goToHome = () => {
    setPendingJump(null);
    setAtHome(true);
    setNewThreadProjectId(NO_PROJECT_ID);
    setExplicitThreadId(null);
    setExplicitProjectId(null);
    leaveToolPage();
    setHistory((current) => goHome(current));
  };

  const threadsByProject = useMemo(
    () => groupThreadsByProject(threads),
    [threads],
  );
  const explicitThread = explicitThreadId
    ? knownThreadRows.find((thread) => thread.thread_id === explicitThreadId)
    : undefined;
  // An explicit thread may belong to a project the visible list no longer
  // carries, such as an archived row opened from search; its own project id
  // still identifies the workspace it should show.
  const selectedProjectId = (() => {
    if (explicitProjectId === NO_PROJECT_ID) {
      return NO_PROJECT_ID;
    }
    const explicitProjectExists =
      explicitProjectId !== null &&
      (knownProjects.some(
        (project) => project.project_id === explicitProjectId,
      ) ||
        explicitThread?.project_id === explicitProjectId);
    if (explicitProjectExists) {
      return explicitProjectId;
    }
    return (
      knownProjects[0]?.project_id ??
      explicitThread?.project_id ??
      threads[0]?.project_id ??
      null
    );
  })();
  // A header click sets the next New Thread and composer target without moving
  // the visible selection. A pending id that is not No Project and no longer a
  // known project falls back to the project the workspace shows. The hidden
  // space only carries the draft once the host created it; a host that has not
  // created it and already lists a project drafts in that project instead.
  const newThreadProjectTarget =
    newThreadProjectId === NO_PROJECT_ID ||
    (newThreadProjectId !== null &&
      knownProjects.some(
        (project) => project.project_id === newThreadProjectId,
      ))
      ? newThreadProjectId
      : selectedProjectId;
  const projectThreads = selectedProjectId
    ? (threadsByProject[selectedProjectId] ?? [])
    : [];
  // With no explicit selection the newest activity wins, so the pane and the
  // sidebar's newest-first order agree. At equal recency a thread waiting on a
  // person outranks an idle one.
  const newestProjectThread = projectThreads.reduce<Thread | null>(
    (newest, thread) => {
      if (newest === null || thread.updated_at > newest.updated_at) {
        return thread;
      }
      if (
        thread.updated_at === newest.updated_at &&
        ATTENTION_STATUSES.has(thread.status) &&
        !ATTENTION_STATUSES.has(newest.status)
      ) {
        return thread;
      }
      return newest;
    },
    null,
  );
  // The draft hides any conversation, so a fresh launch and every home return
  // select no historical row. An explicit thread navigation still
  // selects its row, and a host switch without a jump lands back on the draft.
  const selectedThreadId = atHome
    ? null
    : explicitThread?.project_id === selectedProjectId
      ? explicitThread.thread_id
      : explicitProjectId === NO_PROJECT_ID
        ? null
        : (newestProjectThread?.thread_id ?? null);
  const selectedThread = useMemo(
    () =>
      selectedThreadId
        ? knownThreadRows.find(
            (thread) => thread.thread_id === selectedThreadId,
          )
        : undefined,
    [knownThreadRows, selectedThreadId],
  );

  // A thread the workspace is showing that becomes archived or leaves the
  // known rows (deleted) returns the operator to the New Thread draft of the
  // project the row belonged to. Explicitly selecting an already-archived row
  // stays a read-only visit until that row is deleted; deleting its project is
  // a project transition, and host switches own their own landing.
  const viewedThread = useRef<{
    hostId: string;
    threadId: string;
    projectId: string;
    archived: boolean;
  } | null>(null);
  useEffect(() => {
    const isArchivedRow = (row: Thread) =>
      row.archived_at !== null && row.archived_at !== undefined;
    const previous = viewedThread.current;
    if (previous && previous.hostId === client.hostId) {
      const projectExists =
        previous.projectId === NO_PROJECT_ID ||
        knownProjects.some(
          (project) => project.project_id === previous.projectId,
        );
      if (projectExists) {
        const row = knownThreadRows.find(
          (thread) => thread.thread_id === previous.threadId,
        );
        const archivedNow = row !== undefined && isArchivedRow(row);
        if (row === undefined || (!previous.archived && archivedNow)) {
          openNewThreadDraft(previous.projectId);
          viewedThread.current = null;
          return;
        }
      }
    }
    viewedThread.current = selectedThread
      ? {
          hostId: client.hostId,
          threadId: selectedThread.thread_id,
          projectId: selectedThread.project_id,
          archived: isArchivedRow(selectedThread),
        }
      : null;
  }, [
    client.hostId,
    knownProjects,
    knownThreadRows,
    openNewThreadDraft,
    selectedThread,
  ]);

  // Every rendered thread selection enters the bounded history once. A
  // selection restored by Back or Forward is skipped so the forward branch it
  // came from survives.
  useEffect(() => {
    if (atHome || !selectedThreadId || !selectedProjectId) {
      return;
    }
    if (historyAppliedThread.current === selectedThreadId) {
      historyAppliedThread.current = null;
      return;
    }
    setHistory((current) => {
      const entry = current.entries[current.index];
      if (
        entry?.kind === "thread" &&
        entry.threadId === selectedThreadId &&
        entry.hostId === client.hostId &&
        entry.projectId === selectedProjectId
      ) {
        return current;
      }
      return recordSelection(current, {
        threadId: selectedThreadId,
        hostId: client.hostId,
        projectId: selectedProjectId,
      });
    });
  }, [atHome, client.hostId, selectedProjectId, selectedThreadId]);

  // A jump taken before the target host finished loading waits here: the host
  // switch, the target project and thread hydration all complete first, and
  // only then is the blocked thread finalized. The request is dropped once it
  // resolves.
  useEffect(() => {
    if (!pendingJump || pendingJump.hostId !== client.hostId) {
      return;
    }
    const jumpProjectId = pendingJump.projectId ?? null;
    if (jumpProjectId && jumpProjectId !== selectedProjectId) {
      // Selecting the thread before its project would leave the current
      // project's list in charge of the visible thread, so the project switch
      // comes first and the next pass resolves the thread.
      if (explicitProjectId !== jumpProjectId) {
        setExplicitProjectId(jumpProjectId);
      }
      return;
    }
    // An explicit thread jump may target an archived row (an archived group or
    // search result), so it resolves against every known row of the active
    // host; workspace jumps still resolve against the active list.
    const jumpRows = pendingJump.threadId ? knownThreadRows : threads;
    const candidates = jumpProjectId
      ? jumpRows.filter((thread) => thread.project_id === jumpProjectId)
      : jumpRows;
    const target = jumpThread(pendingJump, candidates);
    if (!target) {
      return;
    }
    selectThread(target.thread_id, target.project_id);
    setPendingJump(null);
  }, [
    client,
    explicitProjectId,
    knownThreadRows,
    pendingJump,
    selectedProjectId,
    threads,
  ]);

  return {
    atHome,
    setAtHome,
    explicitThreadId,
    setExplicitThreadId,
    explicitProjectId,
    setExplicitProjectId,
    newThreadProjectId,
    setNewThreadProjectId,
    selectedProjectId,
    selectedThreadId,
    selectedThread,
    projectThreads,
    threadsByProject,
    newThreadProjectTarget,
    historyAvailability,
    selectThread,
    openNewThreadDraft,
    goToHome,
    navigateBack,
    navigateForward,
    pendingJump,
    setPendingJump,
  };
}
