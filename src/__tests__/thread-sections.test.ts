import type { Project, Thread, ThreadStatus, Turn } from "@braid/protocol-ts";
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
  orderGroupThreads,
  statusDot,
} from "../features/thread/thread-sections";

/**
 * Public classification contract for the project-grouped sidebar. The module
 * must export `buildProjectGroups(projects, threads, { nowMs })`, returning one
 * group per visible project plus global `working`, `snoozed` and `archived`
 * lists, and keep the status-dot and Archived-pagination helpers.
 */
const NOW = 2_000_000;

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
    last_event_seq: 0,
    updated_at: 100,
    archived_at: null,
    pinned_at: null,
    snoozed_until: null,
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
  it("creates exactly one group per visible project in display order, including empty projects", () => {
    const projects = [
      project("proj-one", "One"),
      project("proj-two", "Two"),
      project("proj-three", "Three"),
    ];
    const result = buildProjectGroups(
      projects,
      [
        thread("t-one", "proj-one", { updated_at: 500 }),
        thread("t-three", "proj-three", { updated_at: 300 }),
      ],
      { nowMs: NOW },
    );

    expect(result.groups.map((group) => group.projectId)).toEqual([
      "proj-one",
      "proj-two",
      "proj-three",
    ]);
    expect(result.groups.map((group) => group.name)).toEqual([
      "One",
      "Two",
      "Three",
    ]);
    expect(result.groups).toHaveLength(3);

    const empty = at(result.groups, 1);
    expect(empty.threads).toEqual([]);
    expect(empty.count).toBe(0);
    expect(empty.statusDot).toBe("none");
    expect(result.snoozed).toEqual([]);
    expect(result.archived).toEqual([]);
  });

  it("keeps a restart-interrupted conversation in the Working list beside live runs", () => {
    const projects = [project("proj-a", "Alpha")];
    const result = buildProjectGroups(
      projects,
      [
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
      ],
      { nowMs: NOW },
    );

    // A restart interruption and every in-flight status share the Working list,
    // ordered by activity; only a failed run rejoins its project group.
    expect(ids(result.working)).toEqual(["stopped", "ask", "run"]);
    expect(ids(at(result.groups, 0).threads)).toEqual(["failed", "idle"]);
    expect(at(result.groups, 0).statusDot).toBe("danger");
  });

  it("never moves a snoozed or archived restart-interrupted conversation into Working", () => {
    const result = buildProjectGroups(
      [project("proj-a", "Alpha")],
      [
        thread("snoozed", "proj-a", {
          status: "interrupted",
          snoozed_until: NOW + 60_000,
        }),
        thread("archived", "proj-a", {
          status: "interrupted",
          archived_at: 100,
        }),
      ],
      { nowMs: NOW },
    );

    expect(result.working).toEqual([]);
    expect(ids(result.snoozed)).toEqual(["snoozed"]);
    expect(ids(result.archived)).toEqual(["archived"]);
  });

  it("places pinned threads first inside each project group, followed by newest activity first", () => {
    const projects = [project("proj-a", "Alpha"), project("proj-b", "Beta")];
    const result = buildProjectGroups(
      projects,
      [
        thread("older", "proj-a", { updated_at: 100 }),
        thread("newest", "proj-a", { updated_at: 900 }),
        thread("pinned-old", "proj-a", { pinned_at: 200, updated_at: 300 }),
        thread("pinned-new", "proj-a", { pinned_at: 500, updated_at: 250 }),
        thread("working", "proj-a", {
          status: "working",
          updated_at: 600,
        }),
        thread("beta", "proj-b", { updated_at: 400 }),
      ],
      { nowMs: NOW },
    );

    const alpha = at(result.groups, 0);
    expect(ids(alpha.threads)).toEqual([
      "pinned-new",
      "pinned-old",
      "newest",
      "older",
    ]);
    expect(alpha.count).toBe(4);
    expect(alpha.statusDot).toBe("none");
    expect(ids(result.working)).toEqual(["working"]);
    expect(ids(at(result.groups, 1).threads)).toEqual(["beta"]);
    expect(at(result.groups, 1).count).toBe(1);
    expect(
      ids(
        orderGroupThreads([
          thread("a", "proj-a", { updated_at: 200 }),
          thread("b", "proj-a", { pinned_at: 100, updated_at: 100 }),
        ]),
      ),
    ).toEqual(["b", "a"]);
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
    const withoutScratch = buildProjectGroups(
      projects,
      [thread("t", "proj-a", { updated_at: 100 })],
      { nowMs: NOW },
    );
    expect(withoutScratch.groups.map((group) => group.projectId)).toEqual([
      "proj-a",
    ]);

    const withScratch = buildProjectGroups(
      projects,
      [
        thread("t", "proj-a", { updated_at: 100 }),
        thread("scratch", "no-project", { updated_at: 700 }),
      ],
      { nowMs: NOW },
    );
    expect(withScratch.groups.map((group) => group.projectId)).toEqual([
      "proj-a",
      "no-project",
    ]);
    expect(at(withScratch.groups, 1).name).toBe("No Project");
    expect(ids(at(withScratch.groups, 1).threads)).toEqual(["scratch"]);
    expect(at(withScratch.groups, 1).count).toBe(1);
  });

  it("moves actively snoozed and archived threads into newest-first global lists", () => {
    const projects = [project("proj-a", "Alpha")];
    const result = buildProjectGroups(
      projects,
      [
        thread("live", "proj-a", { updated_at: 200 }),
        thread("snooze-old", "proj-a", {
          snoozed_until: NOW + 10_000,
          updated_at: 300,
        }),
        thread("snooze-new", "proj-a", {
          snoozed_until: NOW + 20_000,
          updated_at: 800,
        }),
        thread("archive-old", "proj-a", { archived_at: 50, updated_at: 400 }),
        thread("archive-new", "proj-a", { archived_at: 60, updated_at: 700 }),
      ],
      { nowMs: NOW },
    );

    expect(ids(at(result.groups, 0).threads)).toEqual(["live"]);
    expect(ids(result.snoozed)).toEqual(["snooze-new", "snooze-old"]);
    expect(ids(result.archived)).toEqual(["archive-new", "archive-old"]);
  });

  it("returns an expired snooze to its project group", () => {
    const projects = [project("proj-a", "Alpha")];
    const result = buildProjectGroups(
      projects,
      [
        thread("expired", "proj-a", {
          snoozed_until: NOW - 1,
          updated_at: 100,
        }),
        thread("boundary", "proj-a", { snoozed_until: NOW, updated_at: 90 }),
        thread("future", "proj-a", {
          snoozed_until: NOW + 1_000,
          updated_at: 80,
        }),
      ],
      { nowMs: NOW },
    );

    expect(ids(at(result.groups, 0).threads)).toEqual(["expired", "boundary"]);
    expect(ids(result.snoozed)).toEqual(["future"]);
    expect(result.archived).toEqual([]);
  });

  it("handles a host with no projects and no threads", () => {
    const result = buildProjectGroups([], [], { nowMs: NOW });
    expect(result.groups).toEqual([]);
    expect(result.working).toEqual([]);
    expect(result.snoozed).toEqual([]);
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
    const result = buildProjectGroups([project("proj-a", "Alpha")], archived, {
      nowMs: NOW,
    });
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

  it("lets a known empty turn list confirm the draft and a known turn list deny it", () => {
    expect(isUnstartedThread(draft(), [])).toBe(true);
    expect(isUnstartedThread(draft({ title: "Named" }), [])).toBe(false);
  });
});
