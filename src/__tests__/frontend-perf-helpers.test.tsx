import type {
  Activity,
  Approval,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  LARGE_DIFF_LINE_THRESHOLD,
  limitDiffHunks,
} from "../features/review/DiffViewer";
import {
  buildHistoryRows,
  buildHotRow,
} from "../features/thread/VirtualTimeline";

function turn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "gpt-5",
    reasoning_effort: null,
    user_message: { text: "prompt", attachments: [] },
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
    tool_calls: [],
    ...overrides,
  };
}

function questionActivity(id: string, turnId: string): Activity {
  return {
    activity_id: id,
    thread_id: "thread-1",
    turn_id: turnId,
    kind: "user_question",
    summary: "question",
    payload: null,
    created_at: 3,
  };
}

function pendingQuestion(id: string, turnId: string): Approval {
  return {
    approval_id: id,
    thread_id: "thread-1",
    turn_id: turnId,
    kind: "user_input_question",
    status: "pending",
    request: { tool_name: "question", command: null, payload: null },
    decision: null,
    resolved_by_client: null,
    created_at: 3,
    resolved_at: null,
  };
}

const hot: TurnHotSnapshot = {
  turn_id: "turn-live",
  delta_seq: 2,
  base_seq: 1,
  text: "streaming",
  reasoning: "",
  active_tools: [],
  approx_bytes: 9,
  overflow_blob_sha256: null,
  overflow_truncated: false,
};

describe("timeline history and hot row split", () => {
  it("keeps live-turn questions in the hot row and out of the history rows", () => {
    const turns = [
      turn(),
      turn({ turn_id: "turn-live", ordinal: 2, status: "running" }),
    ];
    const activities = [questionActivity("q1", "turn-live")];
    const approvals = [pendingQuestion("a1", "turn-live")];
    const history = buildHistoryRows(turns, approvals, activities, "turn-live");
    expect(history.every((row) => row.type !== "hot")).toBe(true);
    const liveTurnRow = history.find(
      (row) => row.type === "turn" && row.turn.turn_id === "turn-live",
    );
    expect(liveTurnRow?.type === "turn" && liveTurnRow.activities).toEqual([]);
    expect(
      liveTurnRow?.type === "turn" && liveTurnRow.pendingQuestions,
    ).toEqual([]);

    const hotRow = buildHotRow(
      hot,
      turns[1],
      activities.filter((item) => item.kind === "user_question"),
      approvals,
    );
    expect(hotRow?.type).toBe("hot");
    if (hotRow?.type === "hot") {
      expect(hotRow.questionActivities.map((item) => item.activity_id)).toEqual(
        ["q1"],
      );
      expect(hotRow.pendingQuestions.map((item) => item.approval_id)).toEqual([
        "a1",
      ]);
    }
  });

  it("drops a stale empty hot row once the turn is terminal", () => {
    const terminal = turn({ turn_id: "turn-live", status: "completed" });
    expect(
      buildHotRow(
        { ...hot, text: "", delta_seq: 0, approx_bytes: 0 },
        terminal,
        [],
        [],
      ),
    ).toBeNull();
    expect(buildHotRow(hot, terminal, [], [])?.type).toBe("hot");
  });
});

describe("large diff protection helpers", () => {
  it("keeps only the requested number of lines across hunks", () => {
    const lines = Array.from(
      { length: LARGE_DIFF_LINE_THRESHOLD + 50 },
      (_, index) => ({
        kind: "context" as const,
        text: `line ${index}`,
        oldNumber: index + 1,
        newNumber: index + 1,
        tokenIndex: index,
      }),
    );
    const hunks = [
      { header: "@@ -1 +1 @@", lines: lines.slice(0, 300) },
      { header: "@@ -301 +301 @@", lines: lines.slice(300) },
    ];
    const limited = limitDiffHunks(hunks, 400);
    expect(limited.shown).toBe(400);
    expect(limited.truncated).toBe(true);
    const rendered = limited.hunks.flatMap((hunk) => hunk.lines);
    expect(rendered).toHaveLength(400);
    expect(rendered[0]?.text).toBe("line 0");
    expect(rendered.at(-1)?.text).toBe("line 399");
    expect(limitDiffHunks(hunks, 10_000).truncated).toBe(false);
  });
});
