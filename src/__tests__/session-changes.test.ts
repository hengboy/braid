import type {
  SubagentItem,
  SubagentSummary,
  ToolCallProgress,
  Turn,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  buildSessionChangedFilesIndex,
  latestImplementationTurn,
  turnHasImplementationChanges,
} from "@/features/thread/session-changes";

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

  it("ignores child runs whose parent turn was rolled back", () => {
    const rolledBack = turn({
      turn_id: "turn-rolled-back",
      rolled_back_at: 4,
      tool_calls: [],
    });
    const liveParent = turn({ turn_id: "turn-live", tool_calls: [] });
    const index = buildSessionChangedFilesIndex({
      turns: [rolledBack, liveParent],
      subagents: [
        subagent({
          subagent_id: "sa-rolled-back",
          parent_turn_id: "turn-rolled-back",
          changed_files: [
            {
              path: "/repo/src/rolled-back.ts",
              additions: 1,
              deletions: 0,
              diff: "",
              is_new: false,
              edit_count: 1,
            },
          ],
        }),
        subagent({
          subagent_id: "sa-rolled-back-live",
          parent_turn_id: "turn-rolled-back",
          changed_files: [],
        }),
        subagent({
          subagent_id: "sa-live",
          parent_turn_id: "turn-live",
          changed_files: [
            {
              path: "/repo/src/live.ts",
              additions: 1,
              deletions: 0,
              diff: "",
              is_new: false,
              edit_count: 1,
            },
          ],
        }),
      ],
      subagentItemsByRun: {
        "sa-rolled-back-live": [
          toolItem(
            'edit {"file_path":"/repo/src/live-rolled-back.ts","oldString":"a","newString":"b"}',
          ),
        ],
      },
      workspaceRoots: ["/repo"],
    });

    expect(index.session.map((file) => file.path)).toEqual(["src/live.ts"]);
    expect(index.byTurn["turn-rolled-back"] ?? []).toHaveLength(0);
    expect(index.byTurn["turn-live"]?.map((file) => file.path)).toEqual([
      "src/live.ts",
    ]);
    expect(turnHasImplementationChanges(rolledBack, index)).toBe(false);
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

describe("turnHasImplementationChanges", () => {
  it("is true for a completed turn whose main tools edited files", () => {
    const implementation = turn({
      turn_id: "turn-edit",
      tool_calls: [editTool("/repo/src/main.ts")],
    });
    const index = buildSessionChangedFilesIndex({
      turns: [implementation],
      workspaceRoots: ["/repo"],
    });

    expect(turnHasImplementationChanges(implementation, index)).toBe(true);
  });

  it("is false for a follow-up Q&A turn even when another turn edited files", () => {
    const implementation = turn({
      turn_id: "turn-edit",
      ordinal: 1,
      tool_calls: [editTool("/repo/src/main.ts")],
    });
    const followUp = turn({
      turn_id: "turn-qa",
      ordinal: 2,
      tool_calls: [],
      user_message: { text: "What does that function do?", attachments: [] },
    });
    const index = buildSessionChangedFilesIndex({
      turns: [implementation, followUp],
      workspaceRoots: ["/repo"],
    });

    expect(index.session).toHaveLength(1);
    expect(turnHasImplementationChanges(followUp, index)).toBe(false);
  });

  it("is true for a parent turn whose only changes came from a child run", () => {
    const parent = turn({ turn_id: "turn-parent", tool_calls: [] });
    const index = buildSessionChangedFilesIndex({
      turns: [parent],
      workspaceRoots: ["/repo"],
    });

    expect(
      turnHasImplementationChanges(parent, index, [
        subagent({
          parent_turn_id: "turn-parent",
          changed_files: [
            {
              path: "/repo/src/child.ts",
              additions: 1,
              deletions: 0,
              diff: "",
              is_new: false,
              edit_count: 1,
            },
          ],
        }),
      ]),
    ).toBe(true);
  });

  it("is false for rolled-back and running turns even when the index has files", () => {
    const rolledBack = turn({
      turn_id: "turn-rolled-back",
      rolled_back_at: 4,
    });
    const running = turn({ turn_id: "turn-running", status: "running" });
    const index = {
      session: [],
      byTurn: {
        "turn-rolled-back": [
          {
            path: "src/main.ts",
            additions: 1,
            deletions: 1,
            diff: "",
            isNew: false,
            editCount: 1,
            contributors: [],
          },
        ],
        "turn-running": [
          {
            path: "src/main.ts",
            additions: 1,
            deletions: 1,
            diff: "",
            isNew: false,
            editCount: 1,
            contributors: [],
          },
        ],
      },
    } as Parameters<typeof turnHasImplementationChanges>[1];

    expect(turnHasImplementationChanges(rolledBack, index)).toBe(false);
    expect(turnHasImplementationChanges(running, index)).toBe(false);
  });

  it("falls back to completed file_change tools when the index dropped the path", () => {
    const outsideRoot = turn({
      turn_id: "turn-outside",
      tool_calls: [editTool("/private/var/folders/tmp/scratch.ts")],
    });
    const index = buildSessionChangedFilesIndex({
      turns: [outsideRoot],
      workspaceRoots: ["/repo"],
    });

    expect(index.byTurn["turn-outside"]).toHaveLength(0);
    expect(turnHasImplementationChanges(outsideRoot, index)).toBe(true);
  });

  it("is false for active, queued and interrupted turns even when files were recorded", () => {
    const files = [
      {
        path: "src/main.ts",
        additions: 1,
        deletions: 1,
        diff: "",
        isNew: false,
        editCount: 1,
        contributors: [],
      },
    ];
    const statuses = [
      "preparing",
      "running",
      "waiting_approval",
      "interrupted",
      "queued",
      "unknown",
    ] as const;
    for (const [index, status] of statuses.entries()) {
      const active = turn({
        turn_id: `turn-${status}`,
        ordinal: index + 1,
        status,
      });
      const indexWithFiles = {
        session: files,
        byTurn: { [`turn-${status}`]: files },
      } as unknown as Parameters<typeof turnHasImplementationChanges>[1];

      expect(
        turnHasImplementationChanges(active, indexWithFiles, [
          subagent({ parent_turn_id: `turn-${status}` }),
        ]),
      ).toBe(false);
      expect(
        latestImplementationTurn([active], indexWithFiles),
      ).toBeUndefined();
    }
  });

  it("does not treat a failed file_change tool as implementation", () => {
    const failed = turn({
      turn_id: "turn-failed",
      tool_calls: [
        {
          ...editTool("/repo/src/main.ts"),
          status: "failed",
        },
      ],
    });
    const index = buildSessionChangedFilesIndex({
      turns: [failed],
      workspaceRoots: ["/repo"],
    });

    expect(index.byTurn["turn-failed"]).toHaveLength(0);
    expect(index.session).toEqual([]);
    expect(turnHasImplementationChanges(failed, index)).toBe(false);
  });

  it("does not treat a cancelled file_change tool as implementation", () => {
    const cancelled = turn({
      turn_id: "turn-cancelled",
      tool_calls: [
        {
          ...editTool("/repo/src/main.ts"),
          status: "cancelled",
          metadata: { files: [], todos: [] },
        },
      ],
    });
    const index = buildSessionChangedFilesIndex({
      turns: [cancelled],
      workspaceRoots: ["/repo"],
    });

    expect(index.byTurn["turn-cancelled"]).toHaveLength(0);
    expect(turnHasImplementationChanges(cancelled, index)).toBe(false);
  });
});

describe("latestImplementationTurn", () => {
  it("skips a trailing no-edit follow-up and returns the earlier implementation", () => {
    const implementation = turn({
      turn_id: "turn-edit",
      ordinal: 1,
      tool_calls: [editTool("/repo/src/main.ts")],
    });
    const followUp = turn({
      turn_id: "turn-qa",
      ordinal: 2,
      tool_calls: [],
    });
    const index = buildSessionChangedFilesIndex({
      turns: [implementation, followUp],
      workspaceRoots: ["/repo"],
    });

    expect(latestImplementationTurn([implementation, followUp], index)).toBe(
      implementation,
    );
  });

  it("returns undefined when no turn has implementation changes", () => {
    const qa = turn({ turn_id: "turn-qa", tool_calls: [] });
    const index = buildSessionChangedFilesIndex({
      turns: [qa],
      workspaceRoots: ["/repo"],
    });

    expect(latestImplementationTurn([qa], index)).toBeUndefined();
  });

  it("ignores a later out-of-root fallback turn without indexed files", () => {
    const indexed = turn({
      turn_id: "turn-indexed",
      ordinal: 1,
      tool_calls: [editTool("/repo/src/main.ts")],
    });
    const outsideOnly = turn({
      turn_id: "turn-outside",
      ordinal: 2,
      tool_calls: [editTool("/private/var/folders/tmp/scratch.ts")],
    });
    const index = buildSessionChangedFilesIndex({
      turns: [indexed, outsideOnly],
      workspaceRoots: ["/repo"],
    });

    expect(turnHasImplementationChanges(outsideOnly, index)).toBe(true);
    expect(index.byTurn["turn-outside"]).toHaveLength(0);
    expect(latestImplementationTurn([indexed, outsideOnly], index)).toBe(
      indexed,
    );
  });

  it("ignores rolled-back, queued and running turns", () => {
    const earlier = turn({
      turn_id: "turn-edit",
      ordinal: 1,
      status: "completed",
    });
    const rolledBack = turn({
      turn_id: "turn-rolled-back",
      ordinal: 2,
      rolled_back_at: 4,
    });
    const queued = turn({
      turn_id: "turn-queued",
      ordinal: 3,
      queue_position: 1,
    });
    const running = turn({
      turn_id: "turn-running",
      ordinal: 4,
      status: "running",
    });
    const files = [
      {
        path: "src/main.ts",
        additions: 1,
        deletions: 1,
        diff: "",
        isNew: false,
        editCount: 1,
        contributors: [],
      },
    ];
    const index = {
      session: [],
      byTurn: {
        "turn-edit": files,
        "turn-rolled-back": files,
        "turn-queued": files,
        "turn-running": files,
      },
    } as unknown as Parameters<typeof latestImplementationTurn>[1];

    expect(
      latestImplementationTurn([earlier, rolledBack, queued, running], index),
    ).toBe(earlier);
  });
});
