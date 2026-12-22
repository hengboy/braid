import type {
  SubagentSummary,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { latestSessionArtifacts } from "../features/thread/session-artifacts";

const ROOT = "/Users/me/worktree";

function writeTool(
  id: string,
  paths: string[],
  overrides: Partial<ToolCallProgress> = {},
  isNew: boolean | null = true,
): ToolCallProgress {
  return {
    tool_call_id: id,
    name: "write",
    status: "completed",
    output_preview: null,
    blob_sha256: null,
    category: "file_change",
    metadata: {
      files: paths.map((path) => ({
        path,
        ...(isNew === null ? {} : { is_new: isNew }),
      })),
      todos: [],
    },
    ...overrides,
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

describe("latestSessionArtifacts", () => {
  it("reports nothing before a new document write completes", () => {
    expect(latestSessionArtifacts([], null, ROOT)).toEqual([]);
    expect(latestSessionArtifacts([turn()], hot([]), ROOT)).toEqual([]);
  });

  it("orders created documents newest first and keeps the latest write per path", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["/tmp/notes/old.md"], { finished_at: 10 }),
        ],
      }),
      turn({
        turn_id: "turn-2",
        ordinal: 2,
        finished_at: 20,
        tool_calls: [
          writeTool("tool-2", ["/tmp/notes/new.md", "/tmp/notes/old.md"], {
            finished_at: 30,
          }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/notes/new.md", updatedAt: 30 },
      { path: "/tmp/notes/old.md", updatedAt: 30 },
    ]);
  });

  it("keeps the greatest timestamp when a path is created twice", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["/tmp/plan.md"], { finished_at: 40 }),
          writeTool("tool-2", ["/tmp/plan.md"], { finished_at: 25 }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/plan.md", updatedAt: 40 },
    ]);
  });

  it("accepts common document formats and rejects source files and backups", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool(
            "tool-1",
            [
              "/tmp/guide.mdx",
              "/tmp/report.HTML",
              "/tmp/plan.pdf",
              "/tmp/budget.xlsx",
              "/tmp/deck.pptx",
              "/tmp/code.ts",
              "/tmp/README.md.bak",
            ],
            { finished_at: 5 },
          ),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/budget.xlsx", updatedAt: 5 },
      { path: "/tmp/deck.pptx", updatedAt: 5 },
      { path: "/tmp/guide.mdx", updatedAt: 5 },
      { path: "/tmp/plan.pdf", updatedAt: 5 },
      { path: "/tmp/report.HTML", updatedAt: 5 },
    ]);
  });

  it("lists only newly created files, not edited or overwritten ones", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["/tmp/edited.md"], { finished_at: 3 }, false),
          writeTool(
            "tool-2",
            ["/tmp/overwritten.md"],
            {
              finished_at: 4,
              output_preview: "Wrote file successfully: /tmp/overwritten.md",
            },
            null,
          ),
          writeTool(
            "tool-3",
            ["/tmp/plain.md"],
            { finished_at: 5, output_preview: "Edited /tmp/plain.md" },
            null,
          ),
          writeTool(
            "tool-4",
            ["/tmp/created-by-flag.md"],
            { finished_at: 6 },
            true,
          ),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/created-by-flag.md", updatedAt: 6 },
    ]);
  });

  it("recognizes provider creation output when metadata omits paths or is_new", () => {
    const turns = [
      turn({
        tool_calls: [
          {
            tool_call_id: "opencode-write",
            name: "write",
            status: "completed",
            output_preview: "Created file successfully: /tmp/方案 草稿.md",
            blob_sha256: null,
            category: "file_change",
            finished_at: 8,
            metadata: { files: [], todos: [] },
          },
          {
            tool_call_id: "claude-write",
            name: "Write",
            status: "completed",
            output_preview: "File created successfully at: /tmp/report.html",
            blob_sha256: null,
            category: "file_change",
            finished_at: 7,
            metadata: {
              files: [{ path: "/tmp/report.html" }],
              todos: [],
            },
          },
          {
            tool_call_id: "opencode-overwrite",
            name: "write",
            status: "completed",
            output_preview: "Wrote file successfully: /tmp/existing.md",
            blob_sha256: null,
            category: "file_change",
            finished_at: 9,
            metadata: { files: [], todos: [] },
          },
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/方案 草稿.md", updatedAt: 8 },
      { path: "/tmp/report.html", updatedAt: 7 },
    ]);
  });

  it("skips unfinished, failed, and non-write tools", () => {
    const turns = [
      turn({
        finished_at: 50,
        tool_calls: [
          writeTool("tool-1", ["/tmp/running.md"], { status: "running" }),
          writeTool("tool-2", ["/tmp/failed.md"], { status: "failed" }),
          writeTool("tool-3", ["/tmp/read.md"], { category: "file_read" }),
          writeTool("tool-4", ["/tmp/command.md"], { category: "command" }),
          writeTool("tool-5", ["/tmp/ok.md"], { finished_at: 7 }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/ok.md", updatedAt: 7 },
    ]);
  });

  it("drops a rolled-back turn's created documents", () => {
    const turns = [
      turn({
        tool_calls: [writeTool("tool-1", ["/tmp/kept.md"], { finished_at: 3 })],
      }),
      turn({
        turn_id: "turn-2",
        ordinal: 2,
        rolled_back_at: 9,
        tool_calls: [
          writeTool("tool-2", ["/tmp/dropped.md"], { finished_at: 8 }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/kept.md", updatedAt: 3 },
    ]);
  });

  it("drops files inside the session working directory and resolves outside relative paths", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool(
            "tool-1",
            [
              "/Users/me/worktree/docs/setup.md",
              "docs/local.md",
              "../shared/report.md",
              "/tmp/outside.md",
            ],
            { finished_at: 6 },
          ),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/Users/me/shared/report.md", updatedAt: 6 },
      { path: "/tmp/outside.md", updatedAt: 6 },
    ]);
  });

  it("reports nothing when the session working directory is unknown", () => {
    const turns = [
      turn({
        tool_calls: [writeTool("tool-1", ["/tmp/plan.md"], { finished_at: 1 })],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, null)).toEqual([]);
  });

  it("falls back to the owning turn's timestamps", () => {
    const turns = [
      turn({
        finished_at: null,
        started_at: 12,
        created_at: 9,
        tool_calls: [writeTool("tool-1", ["/tmp/fallback.md"])],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/fallback.md", updatedAt: 12 },
    ]);
  });

  it("includes a live hot-buffer write with no persisted turn", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["/tmp/committed.md"], { finished_at: 11 }),
        ],
      }),
    ];
    expect(
      latestSessionArtifacts(
        turns,
        hot([
          writeTool("tool-live", ["/tmp/live.md"], { finished_at: 20 }),
          writeTool("tool-untimed", ["/tmp/untimed.md"]),
        ]),
        ROOT,
      ),
    ).toEqual([
      { path: "/tmp/live.md", updatedAt: 20 },
      { path: "/tmp/committed.md", updatedAt: 11 },
      { path: "/tmp/untimed.md", updatedAt: 0 },
    ]);
  });

  it("breaks timestamp ties by path ascending", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["/tmp/zebra.md", "/tmp/alpha.md"], {
            finished_at: 15,
          }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, ROOT)).toEqual([
      { path: "/tmp/alpha.md", updatedAt: 15 },
      { path: "/tmp/zebra.md", updatedAt: 15 },
    ]);
  });

  it("does not mutate its inputs", () => {
    const tools = [
      writeTool("tool-1", ["/tmp/one.md", "/tmp/two.md"], { finished_at: 4 }),
    ];
    const turns = [turn({ tool_calls: tools })];
    latestSessionArtifacts(
      turns,
      hot([writeTool("tool-live", ["/tmp/live.md"])]),
      ROOT,
    );
    expect(turns[0]?.tool_calls).toHaveLength(1);
    expect(tools[0]?.metadata?.files).toHaveLength(2);
  });
});

function subagent(overrides: Partial<SubagentSummary> = {}): SubagentSummary {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    title: "Write docs",
    status: "completed",
    progress: null,
    result_preview: null,
    error_code: null,
    started_at: 5,
    finished_at: 9,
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

describe("latestSessionArtifacts subagent deliverables", () => {
  it("includes documents a subagent newly created outside the working directory", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["/tmp/report/main.md"], { finished_at: 4 }),
        ],
      }),
    ];
    const agents = [
      subagent({
        changed_files: [
          {
            path: "/Users/me/shared/child.html",
            additions: 3,
            deletions: 0,
            is_new: true,
          },
          {
            path: "/Users/me/shared/main.md",
            additions: 1,
            deletions: 0,
            is_new: false,
          },
          {
            path: "/tmp/src/child.ts",
            additions: 1,
            deletions: 0,
            is_new: true,
          },
          {
            path: "/Users/me/worktree/docs/inside.md",
            additions: 1,
            deletions: 0,
            is_new: true,
          },
        ],
      }),
    ];

    expect(latestSessionArtifacts(turns, null, ROOT, agents)).toEqual([
      { path: "/Users/me/shared/child.html", updatedAt: 9 },
      { path: "/tmp/report/main.md", updatedAt: 4 },
    ]);
  });
});
