import type {
  SubagentItem,
  SubagentSummary,
  ToolCallProgress,
  Turn,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { buildSessionChangedFilesIndex } from "@/features/thread/session-changes";

function turn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    reasoning_effort: "high",
    user_message: { text: "Implement it", attachments: [] },
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 2,
    finished_at: 3,
    assistant_message: "Done.",
    reasoning_summary: null,
    assistant_blob_sha256: null,
    checkpoint_id: null,
    tool_calls: [],
    items: [],
    rolled_back_at: null,
    rolled_back_by_checkpoint_id: null,
    ...overrides,
  };
}

function editTool(path: string): ToolCallProgress {
  return {
    tool_call_id: `tc-${path}`,
    name: "edit",
    category: "file_change",
    title: `Edit ${path}`,
    status: "completed",
    input: JSON.stringify({
      file_path: path,
      oldString: "before",
      newString: "after",
    }),
    output_preview: null,
    blob_sha256: null,
    metadata: {
      files: [
        {
          path,
          additions: 1,
          deletions: 1,
          diff: `--- a/${path}\n+++ b/${path}\n-before\n+after`,
        },
      ],
      todos: [],
    },
  };
}

function subagent(overrides: Partial<SubagentSummary> = {}): SubagentSummary {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: "call-wrong-thread",
    provider: "opencode",
    model: "claude-sonnet-4",
    title: "Implement diff view",
    status: "completed",
    progress: null,
    result_preview: null,
    error_code: null,
    started_at: 2,
    finished_at: 3,
    capabilities: {
      native_child_events: true,
      steer: false,
      cancel: false,
      child_approval: false,
      session_fork: false,
    },
    item_count: 0,
    last_sequence: 0,
    isolated_browser_only: false,
    ...overrides,
  };
}

function toolItem(text: string): SubagentItem {
  return {
    item_id: `item-${text}`,
    ordinal: 0,
    sequence: 1,
    kind: "tool",
    text,
    text_truncated: false,
    blob_sha256: null,
    created_at: 3,
  };
}

describe("buildSessionChangedFilesIndex", () => {
  it("gathers main and subagent edits by path and keeps both contributors", () => {
    const index = buildSessionChangedFilesIndex({
      turns: [turn({ tool_calls: [editTool("/repo/src/shared.ts")] })],
      subagents: [
        subagent({
          changed_files: [
            {
              path: "/repo/src/shared.ts",
              additions: 4,
              deletions: 2,
              diff: "--- a/src/shared.ts\n+++ b/src/shared.ts\n-old\n+new",
              is_new: false,
              edit_count: 3,
            },
            {
              path: "/repo/src/child.ts",
              additions: 10,
              deletions: 0,
              diff: "",
              is_new: true,
              edit_count: 1,
            },
          ],
        }),
      ],
      workspaceRoots: ["/repo"],
    });

    expect(index.session.map((file) => file.path)).toEqual([
      "src/shared.ts",
      "src/child.ts",
    ]);
    const shared = index.session.find((file) => file.path === "src/shared.ts");
    expect(shared?.contributors).toHaveLength(2);
    expect(shared?.contributors.map((c) => c.kind)).toEqual([
      "main",
      "subagent",
    ]);
    expect(shared?.contributors[1]?.label).toBe("Implement diff view");
    expect(shared?.contributors[1]?.editCount).toBe(3);
    expect(index.byTurn["turn-1"]?.map((file) => file.path)).toEqual([
      "src/shared.ts",
      "src/child.ts",
    ]);
    const child = index.session.find((file) => file.path === "src/child.ts");
    expect(child?.isNew).toBe(true);
  });

  it("attributes a child by subagent_id, never by its parent tool-call link", () => {
    const index = buildSessionChangedFilesIndex({
      turns: [turn({ tool_calls: [] })],
      subagents: [
        subagent({
          subagent_id: "sa-writer",
          title: "Writer",
          changed_files: [
            {
              path: "/repo/src/writer.ts",
              additions: 1,
              deletions: 0,
              diff: "",
              is_new: false,
              edit_count: 1,
            },
          ],
        }),
        subagent({ subagent_id: "sa-reviewer", title: "Reviewer" }),
      ],
      workspaceRoots: ["/repo"],
    });

    expect(index.session).toHaveLength(1);
    expect(index.session[0]?.contributors[0]?.subagentId).toBe("sa-writer");
    expect(
      index.session.some((file) =>
        file.contributors.some((c) => c.subagentId === "sa-reviewer"),
      ),
    ).toBe(false);
  });

  it("falls back to live child items when the projection is still empty", () => {
    const index = buildSessionChangedFilesIndex({
      turns: [],
      subagents: [subagent({ changed_files: [] })],
      subagentItemsByRun: {
        "sa-1": [
          toolItem(
            'edit {"file_path":"/repo/src/live.ts","oldString":"a","newString":"b"}',
          ),
        ],
      },
      workspaceRoots: ["/repo"],
    });

    expect(index.session).toHaveLength(1);
    expect(index.session[0]?.path).toBe("src/live.ts");
    expect(index.session[0]?.contributors[0]?.label).toBe(
      "Implement diff view",
    );
  });

  it("falls back to the project root after a worktree was cleaned", () => {
    const index = buildSessionChangedFilesIndex({
      turns: [turn({ tool_calls: [editTool("/project/src/main.ts")] })],
      subagents: [],
      workspaceRoots: ["/stale-worktree", "/project"],
    });

    expect(index.session.map((file) => file.path)).toEqual(["src/main.ts"]);
  });

  it("drops a path that stays outside every known root", () => {
    const index = buildSessionChangedFilesIndex({
      turns: [
        turn({
          tool_calls: [
            editTool("/private/var/folders/tmp/scratch.ts"),
            editTool("../outside.ts"),
          ],
        }),
      ],
      workspaceRoots: ["/repo"],
    });

    expect(index.session).toEqual([]);
  });
});
