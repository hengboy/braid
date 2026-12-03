import type { Thread, ThreadStatus } from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  ARCHIVED_INITIAL_COUNT,
  ARCHIVED_PAGE_SIZE,
  buildInboxSections,
  classifyThread,
  highestPriorityDot,
  type InboxViewMode,
  nextArchivedCount,
  type StatusDot,
  statusDot,
  type ThreadSectionId,
} from "../features/thread/thread-sections";

/**
 * Public classification contract for the thread inbox. Implementation must
 * export exactly these names from `src/features/thread/thread-sections.ts`:
 * `classifyThread(thread, options)`, `buildInboxSections(threads, options)`,
 * `statusDot(thread)`, `highestPriorityDot(threads)`, `nextArchivedCount(shown)`,
 * `ARCHIVED_INITIAL_COUNT`, `ARCHIVED_PAGE_SIZE`, and the `InboxViewMode`,
 * `ThreadSectionId` and `StatusDot` types.
 */
const NOW = 1_000_000;

type Options = { mode: InboxViewMode; workingShelf: boolean; nowMs: number };

const INBOX: Options = { mode: "inbox", workingShelf: true, nowMs: NOW };
const FOLDERS: Options = { mode: "folders", workingShelf: true, nowMs: NOW };

function row(threadId: string, overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: threadId,
    project_id: "proj-a",
    workspace_id: "ws-a",
    title: threadId,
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
  threads.map((thread) => thread.thread_id);

describe("thread section classification", () => {
  it("assigns each thread to exactly one section at the documented precedence", () => {
    const everything = row("everything", {
      status: "working" as ThreadStatus,
      pinned_at: 50,
      snoozed_until: NOW + 60_000,
      archived_at: 90,
    });
    const pinned = row("pinned", { pinned_at: 50 });
    const snoozed = row("snoozed", { snoozed_until: NOW + 60_000 });
    const working = row("working", { status: "auth_required" });
    const active = row("active");

    expect(classifyThread(everything, INBOX)).toBe("archived");
    expect(classifyThread({ ...everything, archived_at: null }, INBOX)).toBe(
      "snoozed",
    );
    expect(
      classifyThread(
        { ...everything, archived_at: null, snoozed_until: null },
        INBOX,
      ),
    ).toBe("pinned");
    expect(classifyThread(pinned, INBOX)).toBe("pinned");
    expect(classifyThread(snoozed, INBOX)).toBe("snoozed");
    expect(classifyThread(working, INBOX)).toBe("working");
    expect(classifyThread(active, INBOX)).toBe("active");

    const result = buildInboxSections(
      [everything, pinned, snoozed, working, active],
      INBOX,
    );
    const assigned = Object.values(result.bySection).flat();
    expect(assigned).toHaveLength(5);
    expect(new Set(assigned.map((thread) => thread.thread_id)).size).toBe(5);
    expect(ids(result.bySection.archived)).toEqual(["everything"]);
    expect(ids(result.bySection.snoozed)).toEqual(["snoozed"]);
    expect(ids(result.bySection.pinned)).toEqual(["pinned"]);
    expect(ids(result.bySection.working)).toEqual(["working"]);
    expect(ids(result.bySection.active)).toEqual(["active"]);
  });

  it("renders sections in Pinned, Active, Working, Snoozed, Archived order", () => {
    const result = buildInboxSections(
      [
        row("archived", { archived_at: 90 }),
        row("snoozed", { snoozed_until: NOW + 60_000 }),
        row("working", { status: "preparing" }),
        row("active"),
        row("pinned", { pinned_at: 50 }),
      ],
      INBOX,
    );
    expect(result.sections.map((section) => section.id)).toEqual([
      "pinned",
      "active",
      "working",
      "snoozed",
      "archived",
    ] as ThreadSectionId[]);
    expect(result.sections.map((section) => section.title)).toEqual([
      "Pinned",
      "Active",
      "Working",
      "Snoozed",
      "Archived",
    ]);
  });

  it("keeps Working inbox-only and enabled-only, with exactly the four statuses", () => {
    for (const status of [
      "preparing",
      "working",
      "waiting_approval",
      "auth_required",
    ] as ThreadStatus[]) {
      expect(classifyThread(row(status, { status }), INBOX)).toBe("working");
      expect(classifyThread(row(status, { status }), FOLDERS)).toBe("active");
      expect(
        classifyThread(row(status, { status }), {
          ...INBOX,
          workingShelf: false,
        }),
      ).toBe("active");
    }
    for (const status of [
      "idle",
      "interrupted",
      "error",
      "unknown",
    ] as ThreadStatus[]) {
      expect(classifyThread(row(status, { status }), INBOX)).toBe("active");
    }
    expect(
      classifyThread(
        row("pinned-working", { status: "working", pinned_at: 50 }),
        INBOX,
      ),
    ).toBe("pinned");
    expect(
      classifyThread(
        row("snoozed-working", {
          status: "working",
          snoozed_until: NOW + 60_000,
        }),
        INBOX,
      ),
    ).toBe("snoozed");
    expect(
      classifyThread(
        row("archived-working", { status: "working", archived_at: 90 }),
        INBOX,
      ),
    ).toBe("archived");
  });

  it("lists each project's pinned, active and working rows newest-first in folder mode", () => {
    const result = buildInboxSections(
      [
        row("beta-active", { project_id: "proj-b", updated_at: 60 }),
        row("alpha", { project_id: "proj-a", updated_at: 90 }),
        row("newer-alpha", { project_id: "proj-a", updated_at: 200 }),
        row("scratch", { project_id: "no-project", updated_at: 40 }),
        row("working", {
          project_id: "proj-a",
          status: "working",
          updated_at: 50,
        }),
        row("pinned", {
          project_id: "proj-b",
          pinned_at: 50,
          updated_at: 100,
        }),
      ],
      { ...FOLDERS, projectNames: { "proj-a": "Alpha", "proj-b": "Beta" } },
    );

    expect(result.sections.map((section) => section.id)).not.toContain(
      "active",
    );
    expect(result.sections.map((section) => section.id)).not.toContain(
      "working",
    );
    expect(result.folders.map((folder) => folder.projectId)).toEqual([
      "proj-a",
      "proj-b",
      "no-project",
    ]);
    expect(result.folders.map((folder) => folder.name)).toEqual([
      "Alpha",
      "Beta",
      "No Project",
    ]);

    const alpha = result.folders[0]!;
    expect(ids(alpha.threads)).toEqual(["newer-alpha", "alpha", "working"]);
    expect(alpha.count).toBe(alpha.threads.length);
    expect(alpha.statusDot).toBe("accent");

    const beta = result.folders[1]!;
    expect(ids(beta.threads)).toEqual(["pinned", "beta-active"]);
    expect(beta.count).toBe(beta.threads.length);
    expect(beta.statusDot).toBe("none");

    expect(ids(result.folders[2]!.threads)).toEqual(["scratch"]);
    expect(result.folders[2]!.statusDot).toBe("none");
  });

  it("maps folder header dots by highest status priority", () => {
    expect(statusDot(row("danger", { status: "auth_required" }))).toBe(
      "danger",
    );
    expect(statusDot(row("danger-2", { status: "error" }))).toBe("danger");
    expect(statusDot(row("warning", { status: "waiting_approval" }))).toBe(
      "warning",
    );
    expect(statusDot(row("warning-2", { status: "interrupted" }))).toBe(
      "warning",
    );
    expect(statusDot(row("accent", { status: "preparing" }))).toBe("accent");
    expect(statusDot(row("accent-2", { status: "working" }))).toBe("accent");
    expect(statusDot(row("none", { status: "idle" }))).toBe("none");

    expect(
      highestPriorityDot([
        row("a", { status: "working" }),
        row("b", { status: "auth_required" }),
        row("c", { status: "waiting_approval" }),
      ]),
    ).toBe("danger" as StatusDot);
    expect(
      highestPriorityDot([
        row("a", { status: "preparing" }),
        row("b", { status: "interrupted" }),
      ]),
    ).toBe("warning");
    expect(highestPriorityDot([row("a", { status: "idle" })])).toBe("none");
  });

  it("paginates Archived ten initially and twenty-five per Show more", () => {
    expect(ARCHIVED_INITIAL_COUNT).toBe(10);
    expect(ARCHIVED_PAGE_SIZE).toBe(25);
    expect(nextArchivedCount(0)).toBe(10);
    expect(nextArchivedCount(10)).toBe(35);
    expect(nextArchivedCount(35)).toBe(60);

    const archived = Array.from({ length: 80 }, (_, index) =>
      row(`archived-${index}`, { archived_at: 90, updated_at: index }),
    );
    const result = buildInboxSections([...archived, row("active")], INBOX);
    expect(result.bySection.archived).toHaveLength(80);
    expect(
      ids(result.bySection.archived.slice(0, ARCHIVED_INITIAL_COUNT)),
    ).toEqual(ids(archived.slice(0, 10)));
    expect(
      ids(
        result.bySection.archived.slice(
          0,
          nextArchivedCount(ARCHIVED_INITIAL_COUNT),
        ),
      ),
    ).toEqual(ids(archived.slice(0, 35)));
  });

  it("returns an expired snooze to Pinned or Active from the minute tick alone", () => {
    const expiredPinned = row("expired-pinned", {
      pinned_at: 50,
      snoozed_until: NOW - 1,
    });
    const expiredActive = row("expired-active", { snoozed_until: NOW });
    const future = row("future", { snoozed_until: NOW + 120_000 });

    expect(classifyThread(expiredPinned, INBOX)).toBe("pinned");
    expect(classifyThread(expiredActive, INBOX)).toBe("active");
    expect(classifyThread(future, INBOX)).toBe("snoozed");

    const result = buildInboxSections([expiredPinned, expiredActive, future], {
      ...INBOX,
      nowMs: NOW + 60_000,
    });
    expect(ids(result.bySection.pinned)).toEqual(["expired-pinned"]);
    expect(ids(result.bySection.active)).toEqual(["expired-active"]);
    expect(ids(result.bySection.snoozed)).toEqual(["future"]);
  });
});
