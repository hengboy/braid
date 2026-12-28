import type {
  AgentTeamWorkerSummary,
  SubagentSummary,
  ThreadArtifact,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  artifactKindLabel,
  classifySessionArtifact,
  latestSessionArtifacts,
  mergeSessionArtifacts,
} from "../features/thread/session-artifacts";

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

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-1",
    short_id: "scout-1",
    parent_thread_id: "thread-1",
    parent_turn_id: "turn-1",
    trigger_source: "user_mention",
    agent_id: "scout",
    title: "Research export bottleneck",
    provider: "opencode",
    provider_session_id: null,
    model: "deepseek-v4.1-flash",
    reasoning_effort: "high",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
    workspace_id: "ws-1",
    worktree_branch: null,
    worktree_merge_state: "none",
    merge_conflict: null,
    task_packet: {
      goal: "Research",
      read_scope: [],
      write_scope: [],
      anchor_refs: [],
      verify_commands: [],
      expected_verdict: null,
      upstream_worker_ids: [],
      parent_context_mode: "none",
      handoff_digest: null,
      artifact_refs: [],
      attachment_ids: [],
      workspace_from_worker_id: null,
    },
    status: "completed",
    verdict: "done",
    result_summary: null,
    error_code: null,
    error_message: null,
    usage: null,
    total_usage: null,
    changed_files: [],
    verification_results: [],
    routing_note: null,
    review_round: 0,
    summarized_to_lead: true,
    consumed_by_wait: false,
    item_count: 0,
    turn_count: 1,
    last_sequence: 0,
    created_at: 1,
    started_at: 1,
    finished_at: 20,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: true,
    playbook_run_id: null,
    ...overrides,
  };
}

function persisted(overrides: Partial<ThreadArtifact> = {}): ThreadArtifact {
  return {
    artifact_id: "artifact-1",
    thread_id: "thread-1",
    path: ".ai-workflow/plans/20261228/plan.md",
    title: "Feature plan",
    kind: "plan",
    source: "workspace",
    source_worker_id: null,
    pinned: false,
    created_at: 100,
    updated_at: 100,
    ...overrides,
  };
}

describe("session artifact classification", () => {
  it("classifies Spec, Plan, Report and Doc documents", () => {
    expect(classifySessionArtifact("/repo/docs/api-spec.md")).toBe("spec");
    expect(classifySessionArtifact("specs/login.md")).toBe("spec");
    expect(classifySessionArtifact("requirements.md")).toBe("spec");
    expect(classifySessionArtifact(".ai-workflow/plans/plan.md")).toBe("plan");
    expect(classifySessionArtifact("order-export-plan.md")).toBe("plan");
    expect(classifySessionArtifact("scout-report-w1.md")).toBe("report");
    expect(classifySessionArtifact("/tmp/benchmark.html")).toBe("doc");
    expect(artifactKindLabel("spec")).toBe("Spec");
    expect(artifactKindLabel("plan")).toBe("Plan");
    expect(artifactKindLabel("report")).toBe("Report");
    expect(artifactKindLabel("doc")).toBe("Doc");
  });
});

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
    const rows = latestSessionArtifacts(turns, null, ROOT);
    expect(rows.map((row) => [row.path, row.updatedAt, row.kind])).toEqual([
      ["/tmp/notes/new.md", 30, "doc"],
      ["/tmp/notes/old.md", 30, "doc"],
    ]);
    expect(rows.every((row) => row.derived === true)).toBe(true);
    expect(rows.every((row) => row.source === "main_session")).toBe(true);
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
    expect(latestSessionArtifacts(turns, null, ROOT)).toMatchObject([
      { path: "/tmp/plan.md", updatedAt: 40, kind: "plan" },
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
    expect(
      latestSessionArtifacts(turns, null, ROOT).map((row) => row.path),
    ).toEqual([
      "/tmp/budget.xlsx",
      "/tmp/deck.pptx",
      "/tmp/guide.mdx",
      "/tmp/plan.pdf",
      "/tmp/report.HTML",
    ]);
  });

  it("lists only newly created files and ignores ordinary code edits", () => {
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
            ["src/app.ts", "src/features/thread/ThreadWorkspace.tsx"],
            { finished_at: 5 },
            true,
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
    expect(
      latestSessionArtifacts(turns, null, ROOT).map((row) => row.path),
    ).toEqual(["/tmp/created-by-flag.md"]);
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
    expect(
      latestSessionArtifacts(turns, null, ROOT).map((row) => [
        row.path,
        row.updatedAt,
      ]),
    ).toEqual([
      ["/tmp/方案 草稿.md", 8],
      ["/tmp/report.html", 7],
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
    expect(
      latestSessionArtifacts(turns, null, ROOT).map((row) => row.path),
    ).toEqual(["/tmp/ok.md"]);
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
    expect(
      latestSessionArtifacts(turns, null, ROOT).map((row) => row.path),
    ).toEqual(["/tmp/kept.md"]);
  });

  it("includes workspace Spec/Plan documents while still dropping workspace code", () => {
    const turns = [
      turn({
        tool_calls: [
          writeTool(
            "tool-1",
            [
              "/Users/me/worktree/.ai-workflow/plans/feature/plan.md",
              "/Users/me/worktree/docs/brief-spec.md",
              "docs/local-report.md",
              "../shared/report.md",
              "/tmp/outside.md",
              "/Users/me/worktree/src/export.ts",
            ],
            { finished_at: 6 },
          ),
        ],
      }),
    ];
    expect(
      latestSessionArtifacts(turns, null, ROOT).map((row) => [
        row.path,
        row.kind,
      ]),
    ).toEqual([
      ["/Users/me/shared/report.md", "report"],
      ["/Users/me/worktree/.ai-workflow/plans/feature/plan.md", "plan"],
      ["/Users/me/worktree/docs/brief-spec.md", "spec"],
      ["/Users/me/worktree/docs/local-report.md", "report"],
      ["/tmp/outside.md", "doc"],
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

  it("falls back to the owning turn's timestamps and includes live hot writes", () => {
    const turns = [
      turn({
        finished_at: null,
        started_at: 12,
        created_at: 9,
        tool_calls: [writeTool("tool-1", ["/tmp/fallback.md"])],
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
      ).map((row) => [row.path, row.updatedAt]),
    ).toEqual([
      ["/tmp/live.md", 20],
      ["/tmp/fallback.md", 12],
      ["/tmp/untimed.md", 0],
    ]);
  });

  it("includes documents newly created by native subagents and Agent Workers", () => {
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
            path: "/tmp/src/child.ts",
            additions: 1,
            deletions: 0,
            is_new: true,
          },
        ],
      }),
    ];
    const workers = [
      worker({
        worker_id: "worker-scout",
        short_id: "scout-1",
        changed_files: [
          {
            path: "/Users/me/worktree/docs/scout-report-w1.md",
            additions: 64,
            deletions: 0,
            is_new: true,
          },
          {
            path: "/tmp/analysis-notes.md",
            additions: 1,
            deletions: 0,
            is_new: true,
          },
          {
            path: "/tmp/changed-existing.md",
            additions: 1,
            deletions: 1,
            is_new: false,
          },
          {
            path: "/tmp/worker-code.ts",
            additions: 10,
            deletions: 0,
            is_new: true,
          },
        ],
        finished_at: 30,
      }),
    ];
    const rows = latestSessionArtifacts(turns, null, ROOT, agents, workers);
    expect(
      rows.map((row) => [row.path, row.kind, row.source, row.sourceWorkerId]),
    ).toEqual([
      [
        "/Users/me/worktree/docs/scout-report-w1.md",
        "report",
        "agent_worker",
        "worker-scout",
      ],
      ["/tmp/analysis-notes.md", "doc", "agent_worker", "worker-scout"],
      ["/Users/me/shared/child.html", "doc", "main_session", null],
      ["/tmp/report/main.md", "report", "main_session", null],
    ]);
  });
});

describe("mergeSessionArtifacts", () => {
  it("merges persisted workspace Spec/Plan and worker reports, pinned first", () => {
    const derived = latestSessionArtifacts(
      [
        turn({
          tool_calls: [
            writeTool(
              "tool-1",
              ["/Users/me/worktree/docs/scout-report-w1.md"],
              { finished_at: 5 },
            ),
            writeTool("tool-2", ["/tmp/extra-notes.md"], { finished_at: 3 }),
          ],
        }),
      ],
      null,
      ROOT,
    );
    const persistedRows = [
      persisted({
        artifact_id: "a-plan",
        path: ".ai-workflow/plans/feature/plan.md",
        title: "Feature plan",
        kind: "plan",
        source: "main_session",
        pinned: true,
        updated_at: 200,
      }),
      persisted({
        artifact_id: "a-spec",
        path: "docs/brief-spec.md",
        title: "Brief spec",
        kind: "spec",
        source: "workspace",
        pinned: false,
        updated_at: 150,
      }),
      persisted({
        artifact_id: "a-report",
        path: "/Users/me/worktree/docs/scout-report-w1.md",
        title: "Scout report",
        kind: "report",
        source: "agent_worker",
        source_worker_id: "worker-scout",
        pinned: false,
        updated_at: 120,
      }),
    ];
    const merged = mergeSessionArtifacts(derived, persistedRows);
    expect(
      merged.map((row) => [row.id, row.path, row.kind, row.pinned]),
    ).toEqual([
      ["a-plan", ".ai-workflow/plans/feature/plan.md", "plan", true],
      ["a-spec", "docs/brief-spec.md", "spec", false],
      [
        "a-report",
        "/Users/me/worktree/docs/scout-report-w1.md",
        "report",
        false,
      ],
      ["derived:/tmp/extra-notes.md", "/tmp/extra-notes.md", "doc", false],
    ]);
    const report = merged.find((row) => row.id === "a-report");
    expect(report?.source).toBe("agent_worker");
    expect(report?.sourceWorkerId).toBe("worker-scout");
    expect(report?.artifact?.artifact_id).toBe("a-report");
    expect(report?.title).toBe("Scout report");
  });

  it("returns persisted rows even when no derived documents exist", () => {
    const merged = mergeSessionArtifacts(
      [],
      [
        persisted({ artifact_id: "a1", pinned: true }),
        persisted({
          artifact_id: "a2",
          path: "docs/notes.md",
          kind: "doc",
          pinned: false,
          updated_at: 50,
        }),
      ],
    );
    expect(merged.map((row) => row.id)).toEqual(["a1", "a2"]);
  });
});
