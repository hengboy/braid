import { describe, expect, it } from "vitest";
import {
  emptyNavigationHistory,
  goBack,
  goForward,
  goHome,
  type HistoryEntry,
  type NavigationHistory,
  navigationAvailability,
  recordSelection,
  type ThreadSelection,
} from "../app/navigation-history";

/**
 * These assertions pin the public boundary of the navigation-history module:
 * a serializable `{ entries, index }` state and pure transitions. Entries keep
 * the host and project beside the thread id so a restored selection can act on
 * the right workspace. Availability takes an explicit predicate so a deleted
 * thread can be skipped without mutating the stored chain.
 */

const threadEntry = (
  threadId: string,
  overrides: Partial<{ hostId: string; projectId: string }> = {},
) => ({
  kind: "thread" as const,
  threadId,
  hostId: overrides.hostId ?? "host-a",
  projectId: overrides.projectId ?? "proj-1",
});

function select(
  state: NavigationHistory,
  threadId: string,
  identity: { hostId: string; projectId: string } = {
    hostId: "host-a",
    projectId: "proj-1",
  },
): NavigationHistory {
  return recordSelection(state, {
    threadId,
    hostId: identity.hostId,
    projectId: identity.projectId,
  });
}

function threadIds(state: NavigationHistory): string[] {
  return state.entries
    .filter(
      (entry): entry is Extract<HistoryEntry, { kind: "thread" }> =>
        entry.kind === "thread",
    )
    .map((entry) => entry.threadId);
}

const allExist = () => true;

describe("navigation history", () => {
  it("records a thread selection with its host and project", () => {
    const empty = emptyNavigationHistory();
    expect(empty).toEqual({ entries: [], index: -1 });
    expect(navigationAvailability(empty, allExist)).toEqual({
      canBack: false,
      canForward: false,
      current: null,
    });

    const first = select(empty, "t1", {
      hostId: "host-b",
      projectId: "proj-2",
    });
    expect(first.entries).toEqual([
      threadEntry("t1", { hostId: "host-b", projectId: "proj-2" }),
    ]);
    expect(navigationAvailability(first, allExist)).toEqual({
      canBack: false,
      canForward: false,
      current: threadEntry("t1", { hostId: "host-b", projectId: "proj-2" }),
    });
  });

  it("rejects a thread selection that omits its host or project identity", () => {
    const state = emptyNavigationHistory();
    expect(() =>
      recordSelection(state, {
        threadId: "t1",
      } as unknown as ThreadSelection),
    ).toThrow();
    expect(() =>
      recordSelection(state, {
        threadId: "t2",
        hostId: "host-a",
      } as unknown as ThreadSelection),
    ).toThrow();
  });

  it("keeps only the newest fifty selections", () => {
    let state = emptyNavigationHistory();
    for (let ordinal = 1; ordinal <= 51; ordinal += 1) {
      state = select(state, `t${ordinal}`);
    }
    expect(state.entries).toHaveLength(50);
    expect(threadIds(state)).toEqual(
      Array.from({ length: 50 }, (_, index) => `t${index + 2}`),
    );
    expect(navigationAvailability(state, allExist).current).toMatchObject({
      threadId: "t51",
    });
  });

  it("exposes canBack and canForward and drops the discarded branch", () => {
    let state = select(
      select(select(emptyNavigationHistory(), "t1"), "t2"),
      "t3",
    );
    expect(navigationAvailability(state, allExist)).toMatchObject({
      canBack: true,
      canForward: false,
    });

    state = goBack(state, allExist);
    expect(navigationAvailability(state, allExist)).toMatchObject({
      current: threadEntry("t2"),
      canBack: true,
      canForward: true,
    });

    state = goBack(state, allExist);
    state = select(state, "t4");
    expect(threadIds(state)).toEqual(["t1", "t4"]);
    expect(navigationAvailability(state, allExist)).toMatchObject({
      current: threadEntry("t4"),
      canBack: true,
      canForward: false,
    });
  });

  it("skips a back target whose thread no longer exists", () => {
    const state = select(
      select(select(emptyNavigationHistory(), "t1"), "t2"),
      "t3",
    );
    const exists = (entry: HistoryEntry) =>
      entry.kind === "home" || entry.threadId !== "t1";

    const atSecond = goBack(state, exists);
    expect(navigationAvailability(atSecond, exists).current).toMatchObject({
      threadId: "t2",
    });

    const atSecondAgain = goBack(atSecond, exists);
    expect(navigationAvailability(atSecondAgain, exists).current).toMatchObject(
      { threadId: "t2" },
    );
    expect(navigationAvailability(atSecondAgain, exists).canBack).toBe(false);
    expect(atSecondAgain.entries).toHaveLength(3);
  });

  it("skips a forward target whose thread no longer exists", () => {
    let state = select(
      select(select(emptyNavigationHistory(), "t1"), "t2"),
      "t3",
    );
    state = goBack(goBack(state, allExist), allExist);
    const exists = (entry: HistoryEntry) =>
      entry.kind === "home" || entry.threadId !== "t2";

    expect(navigationAvailability(state, exists).canForward).toBe(true);
    state = goForward(state, exists);
    expect(navigationAvailability(state, allExist).current).toMatchObject({
      threadId: "t3",
    });
    expect(state.entries).toHaveLength(3);
  });

  it("returns home to the thread workspace without corrupting the bound", () => {
    let state = select(select(emptyNavigationHistory(), "t1"), "t2");
    state = goHome(state);
    expect(navigationAvailability(state, allExist)).toMatchObject({
      current: { kind: "home" },
      canBack: true,
      canForward: false,
    });
    expect(threadIds(state)).toEqual(["t1", "t2"]);
    expect(goBack(state, allExist).entries).toHaveLength(3);
    expect(
      navigationAvailability(goBack(state, allExist), allExist).current,
    ).toMatchObject({ threadId: "t2" });

    let bounded = emptyNavigationHistory();
    for (let ordinal = 1; ordinal <= 50; ordinal += 1) {
      bounded = select(bounded, `t${ordinal}`);
    }
    bounded = goHome(bounded);
    expect(bounded.entries).toHaveLength(50);
    expect(threadIds(bounded)[0]).toBe("t2");
    expect(navigationAvailability(bounded, allExist).current).toEqual({
      kind: "home",
    });
  });

  it("does not duplicate a consecutive selection of the same thread", () => {
    let state = select(select(emptyNavigationHistory(), "t1"), "t2");
    expect(select(state, "t2")).toEqual(state);

    state = goBack(state, allExist);
    state = select(state, "t2");
    expect(threadIds(state)).toEqual(["t1", "t2"]);
    expect(state.entries).toHaveLength(2);
    expect(navigationAvailability(state, allExist)).toMatchObject({
      current: threadEntry("t2"),
      canForward: false,
    });
  });
});
