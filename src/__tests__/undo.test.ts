import { describe, expect, it } from "vitest";

/**
 * The undo module is pure: an arrangement operation reduces to a transient
 * notice carrying one inverse command per accepted thread. These tests define
 * its public contract before the module exists, so a missing implementation is
 * an honest red rather than a silent skip.
 */
type ArrangementMethod =
  | "thread_pin"
  | "thread_unpin"
  | "thread_snooze"
  | "thread_wake"
  | "thread_archive"
  | "thread_unarchive"
  | "thread_delete";

type ArrangementOperation = {
  method: ArrangementMethod;
  threadIds: string[];
  snoozedUntil?: number | null;
  previousSnoozedUntil?: number | null;
};

type UndoCommand = {
  method: Exclude<ArrangementMethod, "thread_delete">;
  thread_id: string;
  snoozed_until?: number;
};

type UndoNotice = {
  summary: string;
  commands: UndoCommand[];
  expiresAt: number;
};

type UndoModule = {
  UNDO_NOTICE_MS: number;
  reduceUndoNotice: (
    current: UndoNotice | null,
    operation: ArrangementOperation,
    nowMs: number,
  ) => UndoNotice | null;
  isUndoNoticeActive: (notice: UndoNotice | null, nowMs: number) => boolean;
  undoCommands: (notice: UndoNotice | null, nowMs: number) => UndoCommand[];
};

async function loadUndo(): Promise<UndoModule> {
  return (await import("../app/undo")) as unknown as UndoModule;
}

const NOW = 1_760_000_000_000;

describe("arrangement undo notice", () => {
  it("builds an inverse notice for the same thread set", async () => {
    const { reduceUndoNotice, UNDO_NOTICE_MS } = await loadUndo();

    const notice = reduceUndoNotice(
      null,
      { method: "thread_pin", threadIds: ["thread-a", "thread-b"] },
      NOW,
    );

    expect(notice).not.toBeNull();
    expect(UNDO_NOTICE_MS).toBe(8_000);
    expect(notice?.summary).toBe("Pinned 2 threads");
    expect(notice?.commands).toEqual([
      { method: "thread_unpin", thread_id: "thread-a" },
      { method: "thread_unpin", thread_id: "thread-b" },
    ]);
    expect(notice?.expiresAt).toBe(NOW + 8_000);
  });

  it("maps every arrangement to its inverse and restores the prior wake time", async () => {
    const { reduceUndoNotice } = await loadUndo();
    const inverseOf = (operation: ArrangementOperation) =>
      reduceUndoNotice(null, operation, NOW)?.commands;

    expect(inverseOf({ method: "thread_unpin", threadIds: ["t"] })).toEqual([
      { method: "thread_pin", thread_id: "t" },
    ]);
    expect(
      inverseOf({ method: "thread_snooze", threadIds: ["t"], snoozedUntil: 5 }),
    ).toEqual([{ method: "thread_wake", thread_id: "t" }]);
    expect(
      inverseOf({
        method: "thread_wake",
        threadIds: ["t"],
        previousSnoozedUntil: 1_234,
      }),
    ).toEqual([
      { method: "thread_snooze", thread_id: "t", snoozed_until: 1_234 },
    ]);
    expect(inverseOf({ method: "thread_archive", threadIds: ["t"] })).toEqual([
      { method: "thread_unarchive", thread_id: "t" },
    ]);
    expect(inverseOf({ method: "thread_unarchive", threadIds: ["t"] })).toEqual(
      [{ method: "thread_archive", thread_id: "t" }],
    );
  });

  it("produces no notice for a delete", async () => {
    const { reduceUndoNotice } = await loadUndo();

    expect(
      reduceUndoNotice(
        null,
        { method: "thread_delete", threadIds: ["t"] },
        NOW,
      ),
    ).toBeNull();
  });

  it("expires after eight seconds and then issues no commands", async () => {
    const { reduceUndoNotice, isUndoNoticeActive, undoCommands } =
      await loadUndo();
    const notice = reduceUndoNotice(
      null,
      { method: "thread_archive", threadIds: ["t"] },
      NOW,
    );

    expect(isUndoNoticeActive(notice, NOW + 7_999)).toBe(true);
    expect(undoCommands(notice, NOW + 7_999)).toHaveLength(1);
    expect(isUndoNoticeActive(notice, NOW + 8_000)).toBe(false);
    expect(undoCommands(notice, NOW + 8_000)).toEqual([]);
  });

  it("replaces the previous notice with the newer operation", async () => {
    const { reduceUndoNotice } = await loadUndo();
    const first = reduceUndoNotice(
      null,
      { method: "thread_pin", threadIds: ["old"] },
      NOW,
    );
    const second = reduceUndoNotice(
      first,
      { method: "thread_archive", threadIds: ["new-a", "new-b"] },
      NOW + 1_000,
    );

    expect(second?.summary).toBe("Archived 2 threads");
    expect(second?.expiresAt).toBe(NOW + 9_000);
    expect(second?.commands.map((command) => command.thread_id)).toEqual([
      "new-a",
      "new-b",
    ]);
  });

  it("issues one inverse command per accepted thread in a batch", async () => {
    const { reduceUndoNotice, undoCommands } = await loadUndo();
    const notice = reduceUndoNotice(
      null,
      { method: "thread_archive", threadIds: ["t1", "t2", "t3"] },
      NOW,
    );

    expect(undoCommands(notice, NOW)).toEqual([
      { method: "thread_unarchive", thread_id: "t1" },
      { method: "thread_unarchive", thread_id: "t2" },
      { method: "thread_unarchive", thread_id: "t3" },
    ]);
  });
});
