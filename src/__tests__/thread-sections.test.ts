import type {
  AgentTeamWorkerSummary,
  Project,
  Thread,
  ThreadStatus,
  Turn,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  ARCHIVED_INITIAL_COUNT,
  ARCHIVED_PAGE_SIZE,
  buildProjectGroups,
  disambiguateProjectPaths,
  groupThreadsByProject,
  highestPriorityDot,
  isUnstartedThread,
  newestFirst,
  nextArchivedCount,
  orderPinnedThreads,
  runningAgentTeamThreadIds,
  statusDot,
  threadDisplayTitle,
} from "../features/thread/thread-sections";

/**
 * Public classification contract for the project-grouped sidebar. The module
 * must export `buildProjectGroups(projects, threads)`, returning one group per
 * visible project plus global `pinned` and `archived` lists, and keep the
 * status-dot and Archived-pagination helpers.
 */
function project(projectId: string, name: string, updatedAt = 100): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/workspaces/${projectId}`,
    default_branch: "main",
    created_at: 10,
    updated_at: updatedAt,
  };
}

function thread(
  threadId: string,
  projectId: string,
  overrides: Partial<Thread> = {},
): Thread {
  return {
    thread_id: threadId,
    project_id: projectId,
    workspace_id: `ws-${projectId}`,
    title: `${threadId} title`,
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 100,
    archived_at: null,
    pinned_at: null,
    ...overrides,
  };
}

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-1",
    short_id: "scout-1",
    parent_thread_id: "thread-1",
    parent_turn_id: "turn-1",
    trigger_source: "user_mention",
    agent_id: "scout",
    title: "Research export bottleneck",
    provider: "opencode",
    provider_session_id: null,
    model: "deepseek-v4.1-flash",
    reasoning_effort: "high",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
    workspace_id: "ws-1",
    worktree_branch: null,
    worktree_merge_state: "none",
    merge_conflict: null,
    task_packet: {
      goal: "Research",
      read_scope: [],
      write_scope: [],
      anchor_refs: [],
      verify_commands: [],
      expected_verdict: null,
      upstream_worker_ids: [],
      parent_context_mode: "none",
      handoff_digest: null,
      artifact_refs: [],
      attachment_ids: [],
      workspace_from_worker_id: null,
    },
    status: "running",
    verdict: null,
    result_summary: null,
    error_code: null,
    error_message: null,
    usage: null,
    total_usage: null,
    changed_files: [],
    verification_results: [],
    routing_note: null,
    review_round: 0,
    summarized_to_lead: false,
    consumed_by_wait: false,
    item_count: 0,
    turn_count: 1,
    last_sequence: 0,
    created_at: 1,
    started_at: 1,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: true,
    playbook_run_id: null,
    ...overrides,
  };
}

const ids = (threads: Thread[]): string[] =>
  threads.map((entry) => entry.thread_id);

function at<T>(items: readonly T[], index: number): T {
  const item = items[index];
  if (item === undefined) {
    throw new Error(`Missing item at index ${index}`);
  }
  return item;
}

describe("project-grouped thread sections", () => {
  it("includes only projects with an unarchived conversation in display order", () => {
    const projects = [
      project("proj-one", "One"),
      project("proj-two", "Two"),
      project("proj-three", "Archived"),
      project("proj-four", "Four"),
    ];
    const result = buildProjectGroups(projects, [
      thread("t-one", "proj-one", { updated_at: 500 }),
      thread("t-archived", "proj-three", {
        archived_at: 100,
        updated_at: 300,
      }),
      thread("t-four", "proj-four", { updated_at: 300 }),
    ]);

    expect(result.groups.map((group) => group.projectId)).toEqual([
      "proj-one",
      "proj-four",
    ]);
    expect(result.groups.map((group) => group.name)).toEqual(["One", "Four"]);
    expect(result.groups).toHaveLength(2);
    expect(ids(result.archived)).toEqual(["t-archived"]);
  });

  it("keeps a project visible when its only unarchived conversation is pinned", () => {
    const result = buildProjectGroups(
      [project("proj-a", "Alpha")],
      [thread("pinned", "proj-a", { pinned_at: 100 })],
    );

    expect(result.groups.map((group) => group.projectId)).toEqual(["proj-a"]);
    expect(ids(at(result.groups, 0).threads)).toEqual([]);
    expect(ids(result.pinned)).toEqual(["pinned"]);
  });

  it("keeps in-flight and restart-interrupted conversations under their project", () => {
    const projects = [project("proj-a", "Alpha")];
    const result = buildProjectGroups(projects, [
      thread("run", "proj-a", { status: "working", updated_at: 500 }),
      thread("stopped", "proj-a", {
        status: "interrupted",
        updated_at: 900,
      }),
      thread("ask", "proj-a", {
        status: "waiting_approval",
        updated_at: 700,
      }),
      thread("failed", "proj-a", { status: "error", updated_at: 300 }),
      thread("idle", "proj-a", { updated_at: 100 }),
    ]);

    expect(result.groups).toHaveLength(1);
    expect(ids(at(result.groups, 0).threads)).toEqual([
      "run",
      "stopped",
      "ask",
      "failed",
      "idle",
    ]);
    expect(at(result.groups, 0).count).toBe(5);
    expect(at(result.groups, 0).statusDot).toBe("danger");
  });

  it("orders non-done conversations inside each project by newest creation regardless of activity", () => {
    const older = thread("018f0b6e-1c00-7000-8000-000000000001", "proj-a", {
      status: "working",
      updated_at: 900,
    });
    const newer = thread("018f0b6e-1c01-7000-8000-000000000002", "proj-a", {
      status: "working",
      updated_at: 100,
    });
    const idle = thread("018f0b6e-1bff-7000-8000-000000000000", "proj-a", {
      updated_at: 500,
    });
    const projects = [project("proj-a", "Alpha")];

    expect(
      ids(
        at(buildProjectGroups(projects, [older, newer, idle]).groups, 0)
          .threads,
      ),
    ).toEqual([newer.thread_id, older.thread_id, idle.thread_id]);

    // Opening or refreshing a conversation advances updated_at, but the
    // creation-ordered project group keeps its arrangement.
    const refreshedNewer = { ...newer, updated_at: 9_000 };
    const refreshedOlder = { ...older, updated_at: 10_000 };
    expect(
      ids(
        at(
          buildProjectGroups(projects, [refreshedOlder, refreshedNewer, idle])
            .groups,
          0,
        ).threads,
      ),
    ).toEqual([newer.thread_id, older.thread_id, idle.thread_id]);
  });

  it("orders in-flight and restart-interrupted conversations above newer idle rows", () => {
    const projects = [project("proj-a", "Alpha")];
    const olderRunning = thread(
      "018f0b6e-1c00-7000-8000-000000000001",
      "proj-a",
      { status: "working", updated_at: 100 },
    );
    const middleInterrupted = thread(
      "018f0b6e-1c01-7000-8000-000000000002",
      "proj-a",
      { status: "interrupted", updated_at: 200 },
    );
    const newerIdle = thread("018f0b6e-1c02-7000-8000-000000000003", "proj-a", {
      status: "idle",
      updated_at: 900,
    });
    const newestWaiting = thread(
      "018f0b6e-1c03-7000-8000-000000000004",
      "proj-a",
      { status: "waiting_approval", updated_at: 300 },
    );
    const done = thread("018f0b6e-1c04-7000-8000-000000000005", "proj-a", {
      status: "idle",
      updated_at: 950,
    });

    const result = buildProjectGroups(
      projects,
      [olderRunning, newerIdle, newestWaiting, done, middleInterrupted],
      undefined,
      { [done.thread_id]: 1_000 },
    );

    expect(ids(at(result.groups, 0).threads)).toEqual([
      newestWaiting.thread_id,
      middleInterrupted.thread_id,
      olderRunning.thread_id,
      newerIdle.thread_id,
      done.thread_id,
    ]);
  });

  it("orders idle background-running conversations in the running block", () => {
    const projects = [project("proj-a", "Alpha")];
    const olderRunning = thread(
      "018f0b6e-1c00-7000-8000-000000000001",
      "proj-a",
      { status: "working", updated_at: 100 },
    );
    const backgroundRunning = thread(
      "018f0b6e-1c01-7000-8000-000000000002",
      "proj-a",
      { status: "idle", updated_at: 200 },
    );
    const backgroundDone = thread(
      "018f0b6e-1c02-7000-8000-000000000003",
      "proj-a",
      { status: "idle", updated_at: 250 },
    );
    const newerIdle = thread("018f0b6e-1c03-7000-8000-000000000004", "proj-a", {
      status: "idle",
      updated_at: 900,
    });
    const done = thread("018f0b6e-1c04-7000-8000-000000000005", "proj-a", {
      status: "idle",
      updated_at: 950,
    });

    const result = buildProjectGroups(
      projects,
      [olderRunning, backgroundRunning, backgroundDone, newerIdle, done],
      undefined,
      { [backgroundDone.thread_id]: 1_000, [done.thread_id]: 2_000 },
      new Set([backgroundRunning.thread_id, backgroundDone.thread_id]),
    );

    expect(ids(at(result.groups, 0).threads)).toEqual([
      backgroundDone.thread_id,
      backgroundRunning.thread_id,
      olderRunning.thread_id,
      newerIdle.thread_id,
      done.thread_id,
    ]);
  });

  it("orders done conversations after non-done ones by newest completion time", () => {
    const projects = [project("proj-a", "Alpha")];
    const oldest = thread("018f0b6e-1c00-7000-8000-000000000001", "proj-a");
    const middle = thread("018f0b6e-1c01-7000-8000-000000000002", "proj-a");
    const newest = thread("018f0b6e-1c02-7000-8000-000000000003", "proj-a");
    const doneEarly = thread("018f0b6e-1c03-7000-8000-000000000004", "proj-a");
    const doneLate = thread("018f0b6e-1c04-7000-8000-000000000005", "proj-a");

    const result = buildProjectGroups(
      projects,
      [oldest, doneEarly, middle, doneLate, newest],
      undefined,
      {
        [doneEarly.thread_id]: 1_000,
        [doneLate.thread_id]: 2_000,
      },
    );

    expect(ids(at(result.groups, 0).threads)).toEqual([
      newest.thread_id,
      middle.thread_id,
      oldest.thread_id,
      doneLate.thread_id,
      doneEarly.thread_id,
    ]);
  });

  it("orders completed conversations by host completion time even after their Done mark clears", () => {
    const projects = [project("proj-a", "Alpha")];
    const running = thread("018f0b6e-1c00-7000-8000-000000000001", "proj-a", {
      status: "working",
    });
    const doneEarly = thread("018f0b6e-1c01-7000-8000-000000000002", "proj-a", {
      completed_at: 1_000,
    });
    const doneLate = thread("018f0b6e-1c02-7000-8000-000000000003", "proj-a", {
      completed_at: 3_000,
    });
    const doneMiddle = thread(
      "018f0b6e-1c03-7000-8000-000000000004",
      "proj-a",
      {
        completed_at: 2_000,
      },
    );

    const result = buildProjectGroups(
      projects,
      [doneEarly, doneMiddle, doneLate, running],
      undefined,
      // Only opened legacy rows would have no mark; host completion time still
      // orders every completed row newest first.
      {},
    );

    expect(ids(at(result.groups, 0).threads)).toEqual([
      running.thread_id,
      doneLate.thread_id,
      doneMiddle.thread_id,
      doneEarly.thread_id,
    ]);
  });

  it("hides unstarted draft conversations from the sidebar list", () => {
    const projects = [
      project("proj-draft", "Draft Only"),
      project("proj-a", "Alpha"),
    ];
    const draft = thread("018f0b6e-1c00-7000-8000-000000000001", "proj-a", {
      title: "New Thread",
    });
    const started = thread("018f0b6e-1c01-7000-8000-000000000002", "proj-a", {
      title: "Started conversation",
    });
    const draftOnly = thread(
      "018f0b6e-1c02-7000-8000-000000000003",
      "proj-draft",
      { title: "" },
    );

    const result = buildProjectGroups(projects, [draft, started, draftOnly]);

    expect(result.groups.map((group) => group.projectId)).toEqual(["proj-a"]);
    expect(ids(at(result.groups, 0).threads)).toEqual([started.thread_id]);
    expect(at(result.groups, 0).count).toBe(1);
  });

  it("keeps archived restart-interrupted conversations in Archived only", () => {
    const result = buildProjectGroups(
      [project("proj-a", "Alpha")],
      [
        thread("archived", "proj-a", {
          status: "interrupted",
          archived_at: 100,
        }),
      ],
    );

    expect(result.groups).toEqual([]);
    expect(ids(result.archived)).toEqual(["archived"]);
  });

  it("collects pinned conversations into one global Pinned list, newest pin first", () => {
    const projects = [project("proj-a", "Alpha"), project("proj-b", "Beta")];
    const result = buildProjectGroups(projects, [
      thread("newest", "proj-a", { updated_at: 900 }),
      thread("working", "proj-a", {
        status: "working",
        updated_at: 600,
      }),
      thread("older", "proj-a", { updated_at: 100 }),
      thread("pinned-old", "proj-a", { pinned_at: 200, updated_at: 300 }),
      thread("pinned-new", "proj-b", { pinned_at: 500, updated_at: 250 }),
      thread("pinned-working", "proj-b", {
        status: "working",
        pinned_at: 600,
        updated_at: 700,
      }),
      thread("beta", "proj-b", { updated_at: 400 }),
    ]);

    // Pin membership wins over the project group, so a pinned running
    // conversation still sits in Pinned with its run status; unpinned
    // in-flight conversations stay in their project group and sort first in
    // newest-creation order.
    expect(ids(result.pinned)).toEqual([
      "pinned-working",
      "pinned-new",
      "pinned-old",
    ]);
    const alpha = at(result.groups, 0);
    expect(ids(alpha.threads)).toEqual(["working", "newest", "older"]);
    expect(alpha.count).toBe(3);
    expect(alpha.statusDot).toBe("accent");
    expect(ids(at(result.groups, 1).threads)).toEqual(["beta"]);
    expect(at(result.groups, 1).count).toBe(1);
    expect(
      ids(
        orderPinnedThreads([
          thread("a", "proj-a", { pinned_at: 100, updated_at: 900 }),
          thread("b", "proj-a", { pinned_at: 200, updated_at: 100 }),
        ]),
      ),
    ).toEqual(["b", "a"]);
  });

  it("keeps an archived pinned conversation in Archived instead of Pinned", () => {
    const result = buildProjectGroups(
      [project("proj-a", "Alpha")],
      [
        thread("archived-pinned", "proj-a", {
          archived_at: 100,
          pinned_at: 200,
        }),
      ],
    );

    expect(result.pinned).toEqual([]);
    expect(ids(result.archived)).toEqual(["archived-pinned"]);
    expect(result.groups).toEqual([]);
  });

  it("disambiguates duplicate project names with the shortest distinct parent path", () => {
    const projects: Project[] = [
      { ...project("p1", "web"), root_path: "/Users/dev/work/web" },
      { ...project("p2", "web"), root_path: "/Users/dev/personal/web" },
      { ...project("p3", "unique"), root_path: "/Users/dev/work/unique" },
    ];
    expect(disambiguateProjectPaths(projects)).toEqual({
      p1: "work",
      p2: "personal",
    });

    const deepSameParent: Project[] = [
      { ...project("p1", "app"), root_path: "/Users/dev/org-a/shared/app" },
      { ...project("p2", "app"), root_path: "/Users/dev/org-b/shared/app" },
    ];
    expect(disambiguateProjectPaths(deepSameParent)).toEqual({
      p1: "org-a/shared",
      p2: "org-b/shared",
    });
  });

  it("adds a No Project group only when it owns a listed thread and sorts it last", () => {
    const projects = [project("proj-a", "Alpha")];
    const withoutScratch = buildProjectGroups(projects, [
      thread("t", "proj-a", { updated_at: 100 }),
    ]);
    expect(withoutScratch.groups.map((group) => group.projectId)).toEqual([
      "proj-a",
    ]);

    const withScratch = buildProjectGroups(projects, [
      thread("t", "proj-a", { updated_at: 100 }),
      thread("scratch", "no-project", { updated_at: 700 }),
    ]);
    expect(withScratch.groups.map((group) => group.projectId)).toEqual([
      "proj-a",
      "no-project",
    ]);
    expect(at(withScratch.groups, 1).name).toBe("No Project");
    expect(ids(at(withScratch.groups, 1).threads)).toEqual(["scratch"]);
    expect(at(withScratch.groups, 1).count).toBe(1);
  });

  it("moves archived threads into a newest-first global list", () => {
    const projects = [project("proj-a", "Alpha")];
    const result = buildProjectGroups(projects, [
      thread("live", "proj-a", { updated_at: 200 }),
      thread("archive-old", "proj-a", { archived_at: 50, updated_at: 400 }),
      thread("archive-new", "proj-a", { archived_at: 60, updated_at: 700 }),
    ]);

    expect(ids(at(result.groups, 0).threads)).toEqual(["live"]);
    expect(ids(result.archived)).toEqual(["archive-new", "archive-old"]);
  });

  it("handles a host with no projects and no threads", () => {
    const result = buildProjectGroups([], []);
    expect(result.groups).toEqual([]);
    expect(result.pinned).toEqual([]);
    expect(result.archived).toEqual([]);
  });

  it("maps thread and group dots by highest status priority", () => {
    expect(
      statusDot(thread("danger", "proj-a", { status: "auth_required" })),
    ).toBe("danger");
    expect(statusDot(thread("danger-2", "proj-a", { status: "error" }))).toBe(
      "danger",
    );
    expect(
      statusDot(thread("warning", "proj-a", { status: "waiting_approval" })),
    ).toBe("warning");
    expect(
      statusDot(thread("warning-2", "proj-a", { status: "interrupted" })),
    ).toBe("warning");
    expect(statusDot(thread("accent", "proj-a", { status: "preparing" }))).toBe(
      "accent",
    );
    expect(statusDot(thread("accent-2", "proj-a", { status: "working" }))).toBe(
      "accent",
    );
    expect(statusDot(thread("none", "proj-a", { status: "idle" }))).toBe(
      "none",
    );

    expect(
      highestPriorityDot([
        thread("a", "proj-a", { status: "working" }),
        thread("b", "proj-a", { status: "auth_required" as ThreadStatus }),
        thread("c", "proj-a", { status: "waiting_approval" }),
      ]),
    ).toBe("danger");
    expect(
      highestPriorityDot([
        thread("a", "proj-a", { status: "preparing" }),
        thread("b", "proj-a", { status: "interrupted" }),
      ]),
    ).toBe("warning");
    expect(
      highestPriorityDot([thread("a", "proj-a", { status: "idle" })]),
    ).toBe("none");
  });

  it("paginates Archived ten initially and twenty-five per Show more", () => {
    expect(ARCHIVED_INITIAL_COUNT).toBe(10);
    expect(ARCHIVED_PAGE_SIZE).toBe(25);
    expect(nextArchivedCount(0)).toBe(10);
    expect(nextArchivedCount(10)).toBe(35);
    expect(nextArchivedCount(35)).toBe(60);

    const archived = Array.from({ length: 80 }, (_, index) =>
      thread(`archived-${index}`, "proj-a", {
        archived_at: 90,
        updated_at: 1_000 - index,
      }),
    );
    const result = buildProjectGroups([project("proj-a", "Alpha")], archived);
    expect(result.archived).toHaveLength(80);
    expect(ids(result.archived.slice(0, ARCHIVED_INITIAL_COUNT))).toEqual(
      ids(archived.slice(0, 10)),
    );
    expect(
      ids(result.archived.slice(0, nextArchivedCount(ARCHIVED_INITIAL_COUNT))),
    ).toEqual(ids(archived.slice(0, 35)));
  });
});

describe("flat project grouping and ordering", () => {
  it("groups every thread by project id and keeps the arrival order", () => {
    const rows = [
      thread("b", "proj-b", { updated_at: 1 }),
      thread("a1", "proj-a", { updated_at: 2 }),
      thread("a2", "proj-a", { archived_at: 9, updated_at: 3 }),
      thread("b2", "proj-b", { updated_at: 4 }),
    ];

    const grouped = groupThreadsByProject(rows);

    expect(Object.keys(grouped)).toEqual(["proj-b", "proj-a"]);
    expect(ids(grouped["proj-b"] ?? [])).toEqual(["b", "b2"]);
    expect(ids(grouped["proj-a"] ?? [])).toEqual(["a1", "a2"]);
  });

  it("orders newest first without mutating the input array", () => {
    const rows = [
      thread("old", "proj-a", { updated_at: 10 }),
      thread("new", "proj-a", { updated_at: 30 }),
      thread("mid", "proj-a", { updated_at: 20 }),
    ];

    expect(ids(newestFirst(rows))).toEqual(["new", "mid", "old"]);
    expect(ids(rows)).toEqual(["old", "new", "mid"]);
  });
});

describe("active Agent Team worker projection", () => {
  it("collects thread ids with any active worker status", () => {
    const workersByThread: Record<string, AgentTeamWorkerSummary[]> = {
      queued: [worker({ status: "queued" })],
      preparing: [worker({ status: "preparing" })],
      running: [worker({ status: "running" })],
      waiting: [worker({ status: "waiting_approval" })],
      completed: [worker({ status: "completed" })],
      failed: [worker({ status: "failed" })],
      cancelled: [worker({ status: "cancelled" })],
      interrupted: [worker({ status: "interrupted" })],
      mixed: [
        worker({ worker_id: "worker-done", status: "completed" }),
        worker({ worker_id: "worker-live", status: "running" }),
      ],
      empty: [],
    };

    expect([...runningAgentTeamThreadIds(workersByThread)].sort()).toEqual([
      "mixed",
      "preparing",
      "queued",
      "running",
      "waiting",
    ]);
    expect(runningAgentTeamThreadIds(undefined).size).toBe(0);
  });

  it("keeps active-worker rows in the running block alongside background tasks", () => {
    const projects = [project("proj-a", "Alpha")];
    const workerRunning = thread("worker-running", "proj-a", {
      status: "idle",
      completed_at: 1_000,
      updated_at: 200,
    });
    const backgroundRunning = thread("background-running", "proj-a", {
      status: "idle",
      completed_at: 900,
      updated_at: 300,
    });
    const done = thread("done", "proj-a", {
      status: "idle",
      completed_at: 2_000,
      updated_at: 400,
    });
    const runningIds = new Set([
      ...new Set([backgroundRunning.thread_id]),
      ...runningAgentTeamThreadIds({
        [workerRunning.thread_id]: [worker({ status: "preparing" })],
      }),
    ]);

    const result = buildProjectGroups(
      projects,
      [done, workerRunning, backgroundRunning],
      undefined,
      undefined,
      runningIds,
    );

    expect(ids(at(result.groups, 0).threads)).toEqual([
      workerRunning.thread_id,
      backgroundRunning.thread_id,
      done.thread_id,
    ]);
  });
});

describe("unstarted conversation classification", () => {
  function turn(): Turn {
    return {
      turn_id: "turn-1",
      thread_id: "draft",
      ordinal: 1,
      status: "completed",
      queue_position: null,
      steer_when_ready_turn_id: null,
      provider: "codex",
      model: "codex-model",
      reasoning_effort: null,
      user_message: { text: "hello", attachments: [] },
      usage: null,
      error_code: null,
      created_at: 1,
      started_at: 1,
      finished_at: 2,
      tool_calls: [],
    };
  }

  function draft(overrides: Partial<Thread> = {}): Thread {
    return thread("draft", "proj-a", { title: "", ...overrides });
  }

  function optimisticTurn(): Turn {
    return { ...turn(), turn_id: "optimistic:1" };
  }

  it("treats an untitled idle row without turns as unstarted", () => {
    expect(isUnstartedThread(draft())).toBe(true);
    expect(isUnstartedThread(draft(), [])).toBe(true);
    expect(isUnstartedThread(draft({ status: "unknown" }))).toBe(true);
  });

  it("treats the host placeholder title as an unstarted conversation", () => {
    expect(isUnstartedThread(draft({ title: "New Thread" }))).toBe(true);
    expect(isUnstartedThread(draft({ title: " New Thread " }), [])).toBe(true);
    expect(
      isUnstartedThread(draft({ title: "New Thread", status: "working" })),
    ).toBe(false);
    expect(isUnstartedThread(draft({ title: "New Threads" }))).toBe(false);
  });

  it("never treats a titled, non-idle or turned row as unstarted", () => {
    expect(isUnstartedThread(thread("titled", "proj-a"))).toBe(false);
    expect(isUnstartedThread(draft(), [turn()])).toBe(false);
    expect(isUnstartedThread(draft(), [optimisticTurn(), turn()])).toBe(false);
    for (const status of [
      "preparing",
      "working",
      "waiting_approval",
      "interrupted",
      "error",
      "auth_required",
    ] satisfies ThreadStatus[]) {
      expect(isUnstartedThread(draft({ status }))).toBe(false);
    }
  });

  it("ignores client-local optimistic turns when classifying a draft", () => {
    expect(isUnstartedThread(draft(), [optimisticTurn()])).toBe(true);
    expect(
      isUnstartedThread(draft({ title: "New Thread" }), [optimisticTurn()]),
    ).toBe(true);

    const projects = [
      project("proj-draft", "Draft Only"),
      project("proj-a", "Alpha"),
    ];
    const optimisticDraft = thread("draft", "proj-draft", {
      title: "New Thread",
    });
    const started = thread("started", "proj-a", { title: "Started" });
    const hidden = buildProjectGroups(
      projects,
      [optimisticDraft, started],
      undefined,
      undefined,
      undefined,
      { draft: [optimisticTurn()] },
    );
    expect(hidden.groups.map((group) => group.projectId)).toEqual(["proj-a"]);
    expect(ids(at(hidden.groups, 0).threads)).toEqual(["started"]);

    const revealed = buildProjectGroups(
      projects,
      [optimisticDraft, started],
      undefined,
      undefined,
      undefined,
      { draft: [optimisticTurn(), turn()] },
    );
    expect(revealed.groups.map((group) => group.projectId)).toEqual([
      "proj-draft",
      "proj-a",
    ]);
    expect(ids(at(revealed.groups, 0).threads)).toEqual(["draft"]);
  });

  it("lets a known empty turn list confirm the draft and a known turn list deny it", () => {
    expect(isUnstartedThread(draft(), [])).toBe(true);
    expect(isUnstartedThread(draft({ title: "Named" }), [])).toBe(false);
  });

  it("renders the host placeholder as the localized untitled label", () => {
    const t = ((source: string) =>
      source === "New thread" ? "新会话" : source) as Parameters<
      typeof threadDisplayTitle
    >[1];
    expect(threadDisplayTitle("New Thread", t)).toBe("新会话");
    expect(threadDisplayTitle("  New Thread ", t)).toBe("新会话");
    expect(threadDisplayTitle("", t)).toBe("新会话");
    expect(threadDisplayTitle("Named thread", t)).toBe("Named thread");
  });
});
