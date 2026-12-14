import type {
  ToolCallProgress,
  ToolTodoItem,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { latestSessionTodos } from "../features/thread/session-todos";

function todoTool(
  id: string,
  todos: ToolTodoItem[],
  status: ToolCallProgress["status"] = "completed",
): ToolCallProgress {
  return {
    tool_call_id: id,
    name: "todo_write",
    status,
    output_preview: null,
    blob_sha256: null,
    category: "todo_list",
    metadata: { files: [], todos },
  };
}

function turn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: "medium",
    user_message: { text: "hello", attachments: [] },
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
    tool_calls: [],
    ...overrides,
  };
}

function hot(activeTools: ToolCallProgress[]): TurnHotSnapshot {
  return {
    turn_id: "turn-live",
    delta_seq: 4,
    base_seq: 0,
    text: "",
    reasoning: "",
    active_tools: activeTools,
    approx_bytes: 120,
    overflow_blob_sha256: null,
    overflow_truncated: false,
  };
}

const steps: ToolTodoItem[] = [
  { text: "Read the projection", status: "completed" },
  { text: "Add the card section", status: "in_progress" },
  { text: "Cover the selector", status: "pending" },
];

describe("latestSessionTodos", () => {
  it("reports nothing before a planning tool writes a list", () => {
    expect(latestSessionTodos([])).toBeNull();
    expect(
      latestSessionTodos([
        turn({ tool_calls: [todoTool("tool-1", [])] }),
        turn({ ordinal: 2, turn_id: "turn-2" }),
      ]),
    ).toBeNull();
  });

  it("takes the newest turn's list instead of merging turns", () => {
    const older = [steps[0] as ToolTodoItem];
    const newer = [steps[1] as ToolTodoItem, steps[2] as ToolTodoItem];
    const turns = [
      turn({ tool_calls: [todoTool("tool-1", older)] }),
      turn({
        turn_id: "turn-2",
        ordinal: 2,
        tool_calls: [todoTool("tool-2", newer)],
      }),
    ];
    expect(latestSessionTodos(turns)).toEqual(newer);
    // Order in the array never decides which write is newest.
    expect(latestSessionTodos([...turns].reverse())).toEqual(newer);
  });

  it("keeps the newest write inside one turn", () => {
    const first = [steps[0] as ToolTodoItem];
    const second = [steps[0] as ToolTodoItem, steps[1] as ToolTodoItem];
    expect(
      latestSessionTodos([
        turn({
          tool_calls: [todoTool("tool-1", first), todoTool("tool-2", second)],
        }),
      ]),
    ).toEqual(second);
  });

  it("prefers the live hot buffer over every persisted turn", () => {
    const turns = [turn({ tool_calls: [todoTool("tool-1", steps)] })];
    const live = [
      { text: "Live step", status: "in_progress" },
    ] satisfies ToolTodoItem[];
    expect(
      latestSessionTodos(turns, hot([todoTool("tool-live", live)])),
    ).toEqual(live);
  });

  it("falls back to the last persisted list while a live turn has not written one", () => {
    const turns = [turn({ tool_calls: [todoTool("tool-1", steps)] })];
    expect(latestSessionTodos(turns, hot([todoTool("tool-2", [])]))).toEqual(
      steps,
    );
  });

  it("skips a rolled-back turn's list", () => {
    const rolledBack = [
      { text: "Discarded step", status: "pending" },
    ] satisfies ToolTodoItem[];
    const turns = [
      turn({ tool_calls: [todoTool("tool-1", steps)] }),
      turn({
        turn_id: "turn-2",
        ordinal: 2,
        rolled_back_at: 9,
        tool_calls: [todoTool("tool-2", rolledBack)],
      }),
    ];
    expect(latestSessionTodos(turns)).toEqual(steps);
  });

  it("keeps a fully completed list", () => {
    const done = steps.map(
      (step) => ({ ...step, status: "completed" }) as ToolTodoItem,
    );
    expect(
      latestSessionTodos([turn({ tool_calls: [todoTool("tool-1", done)] })]),
    ).toEqual(done);
  });
});
