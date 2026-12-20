import type {
  SubagentSummary,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { latestSessionArtifacts } from "../features/thread/session-artifacts";

function writeTool(
  id: string,
  paths: string[],
  overrides: Partial<ToolCallProgress> = {},
): ToolCallProgress {
  return {
    tool_call_id: id,
    name: "write",
    status: "completed",
    output_preview: null,
    blob_sha256: null,
    category: "file_change",
    metadata: { files: paths.map((path) => ({ path })), todos: [] },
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
  it("reports nothing before a markdown write completes", () => {
    expect(latestSessionArtifacts([])).toEqual([]);
    expect(latestSessionArtifacts([turn()], hot([]))).toEqual([]);
  });

  it("orders writes newest first and keeps the latest write per path", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["notes/old.md"], { finished_at: 10 }),
        ],
      }),
      turn({
        turn_id: "turn-2",
        ordinal: 2,
        finished_at: 20,
        tool_calls: [
          writeTool("tool-2", ["notes/new.md", "notes/old.md"], {
            finished_at: 30,
          }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns)).toEqual([
      { path: "notes/new.md", updatedAt: 30 },
      { path: "notes/old.md", updatedAt: 30 },
    ]);
  });

  it("keeps the greatest timestamp when a path is written twice", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["plan.md"], { finished_at: 40 }),
          writeTool("tool-2", ["plan.md"], { finished_at: 25 }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns)).toEqual([
      { path: "plan.md", updatedAt: 40 },
    ]);
  });

  it("accepts .mdx and rejects .txt and README.md.bak", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["guide.mdx", "notes.txt", "README.md.bak"], {
            finished_at: 5,
          }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns)).toEqual([
      { path: "guide.mdx", updatedAt: 5 },
    ]);
  });

  it("skips unfinished, failed, and non-write tools", () => {
    const turns = [
      turn({
        finished_at: 50,
        tool_calls: [
          writeTool("tool-1", ["running.md"], { status: "running" }),
          writeTool("tool-2", ["failed.md"], { status: "failed" }),
          writeTool("tool-3", ["read.md"], { category: "file_read" }),
          writeTool("tool-4", ["command.md"], { category: "command" }),
          writeTool("tool-5", ["ok.md"], { finished_at: 7 }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns)).toEqual([
      { path: "ok.md", updatedAt: 7 },
    ]);
  });

  it("drops a rolled-back turn's files", () => {
    const turns = [
      turn({
        tool_calls: [writeTool("tool-1", ["kept.md"], { finished_at: 3 })],
      }),
      turn({
        turn_id: "turn-2",
        ordinal: 2,
        rolled_back_at: 9,
        tool_calls: [writeTool("tool-2", ["dropped.md"], { finished_at: 8 })],
      }),
    ];
    expect(latestSessionArtifacts(turns)).toEqual([
      { path: "kept.md", updatedAt: 3 },
    ]);
  });

  it("strips the workspace root and drops paths outside it", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool(
            "tool-1",
            ["/repo/docs/setup.md", "../outside.md", "/elsewhere/note.md"],
            { finished_at: 6 },
          ),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns, null, "/repo")).toEqual([
      { path: "docs/setup.md", updatedAt: 6 },
    ]);
  });

  it("falls back to the owning turn's timestamps", () => {
    const turns = [
      turn({
        finished_at: null,
        started_at: 12,
        created_at: 9,
        tool_calls: [writeTool("tool-1", ["fallback.md"])],
      }),
    ];
    expect(latestSessionArtifacts(turns)).toEqual([
      { path: "fallback.md", updatedAt: 12 },
    ]);
  });

  it("includes a live hot-buffer write with no persisted turn", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["committed.md"], { finished_at: 11 }),
        ],
      }),
    ];
    expect(
      latestSessionArtifacts(
        turns,
        hot([
          writeTool("tool-live", ["live.md"], { finished_at: 20 }),
          writeTool("tool-untimed", ["untimed.md"]),
        ]),
      ),
    ).toEqual([
      { path: "live.md", updatedAt: 20 },
      { path: "committed.md", updatedAt: 11 },
      { path: "untimed.md", updatedAt: 0 },
    ]);
  });

  it("breaks timestamp ties by path ascending", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["zebra.md", "alpha.md"], { finished_at: 15 }),
        ],
      }),
    ];
    expect(latestSessionArtifacts(turns)).toEqual([
      { path: "alpha.md", updatedAt: 15 },
      { path: "zebra.md", updatedAt: 15 },
    ]);
  });

  it("does not mutate its inputs", () => {
    const tools = [
      writeTool("tool-1", ["one.md", "two.md"], { finished_at: 4 }),
    ];
    const turns = [turn({ tool_calls: tools })];
    latestSessionArtifacts(turns, hot([writeTool("tool-live", ["live.md"])]));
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
  it("includes markdown a subagent wrote, newest first and deduplicated", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool("tool-1", ["/project/docs/main.md"], { finished_at: 4 }),
        ],
      }),
    ];
    const agents = [
      subagent({
        changed_files: [
          { path: "/project/docs/child.md", additions: 3, deletions: 0 },
          { path: "/project/docs/main.md", additions: 1, deletions: 0 },
          { path: "/project/src/child.ts", additions: 1, deletions: 0 },
          { path: "/outside/leak.md", additions: 1, deletions: 0 },
        ],
      }),
    ];

    expect(
      latestSessionArtifacts(
        turns,
        null,
        ["/stale-worktree", "/project"],
        agents,
      ),
    ).toEqual([
      { path: "docs/child.md", updatedAt: 9 },
      { path: "docs/main.md", updatedAt: 9 },
    ]);
  });
});
