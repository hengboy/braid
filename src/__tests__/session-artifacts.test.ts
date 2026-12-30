import type {
  AgentTeamWorkerSummary,
  SubagentSummary,
  ThreadArtifact,
  ToolCallProgress,
  Turn,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  artifactKindLabel,
  cardDocumentSessionArtifacts,
  classifySessionArtifact,
  collectCardDocuments,
  latestWorkerArtifacts,
} from "../features/thread/session-artifacts";

const ROOT = "/Users/me/worktree";

/** Exactly `count` non-whitespace filler characters. */
function filler(count: number): string {
  return "x".repeat(count);
}

/** A formal Markdown document of at least the card character floor. */
function documentTitle(title = "实施方案", count = 500): string {
  return `# ${title}\n\n${filler(count)}`;
}

function writeTool(
  overrides: Partial<ToolCallProgress> = {},
): ToolCallProgress {
  return {
    tool_call_id: "write-1",
    name: "write",
    status: "completed",
    output_preview: null,
    blob_sha256: null,
    category: "file_change",
    metadata: { files: [], todos: [] },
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
    path: "/var/braid/session-documents/thread-1/turn-1.md",
    title: "实施方案",
    kind: "plan",
    source: "card_document",
    source_worker_id: null,
    pinned: false,
    created_at: 100,
    updated_at: 100,
    ...overrides,
  };
}

describe("session artifact classification", () => {
  it("classifies Spec, Plan, Report and Doc documents and title keywords", () => {
    expect(classifySessionArtifact("/repo/docs/api-spec.md")).toBe("spec");
    expect(classifySessionArtifact("specs/login.md")).toBe("spec");
    expect(classifySessionArtifact("requirements.md")).toBe("spec");
    expect(classifySessionArtifact(".ai-workflow/plans/plan.md")).toBe("plan");
    expect(classifySessionArtifact("order-export-plan.md")).toBe("plan");
    expect(classifySessionArtifact("scout-report-w1.md")).toBe("report");
    expect(classifySessionArtifact("/tmp/benchmark.html")).toBe("doc");

    expect(classifySessionArtifact("实施方案")).toBe("plan");
    expect(classifySessionArtifact("实施计划")).toBe("plan");
    expect(classifySessionArtifact("性能测试报告")).toBe("report");
    expect(classifySessionArtifact("接口规范")).toBe("spec");
    expect(classifySessionArtifact("需求说明")).toBe("spec");
    expect(classifySessionArtifact("操作手册")).toBe("spec");
    expect(classifySessionArtifact("开发指南")).toBe("spec");
    expect(classifySessionArtifact("设计文档")).toBe("spec");
    expect(classifySessionArtifact("技术文档")).toBe("spec");
    expect(classifySessionArtifact("发布纪要")).toBe("doc");

    expect(artifactKindLabel("spec")).toBe("Spec");
    expect(artifactKindLabel("plan")).toBe("Plan");
    expect(artifactKindLabel("report")).toBe("Report");
    expect(artifactKindLabel("doc")).toBe("Doc");
  });
});

describe("collectCardDocuments", () => {
  it("extracts a card reply from a legacy assistant_message", () => {
    const markdown = documentTitle("实施方案");
    const turns = [
      turn({
        turn_id: "turn-card",
        assistant_message: markdown,
        finished_at: 40,
      }),
    ];
    expect(collectCardDocuments(turns)).toEqual([
      {
        turnId: "turn-card",
        title: "实施方案",
        markdown,
        kind: "plan",
        updatedAt: 40,
      },
    ]);
  });

  it("uses the last non-empty assistant_text item when items are present", () => {
    const earlier = documentTitle("旧方案");
    const latest = documentTitle("技术文档");
    const turns = [
      turn({
        assistant_message: earlier,
        items: [
          {
            item_id: "i-1",
            ordinal: 1,
            kind: "assistant_text",
            text: earlier,
            created_at: 1,
          },
          { item_id: "i-2", ordinal: 2, kind: "tool_call", created_at: 2 },
          {
            item_id: "i-3",
            ordinal: 3,
            kind: "assistant_text",
            text: "   ",
            created_at: 3,
          },
          {
            item_id: "i-4",
            ordinal: 4,
            kind: "assistant_text",
            text: latest,
            created_at: 4,
          },
        ],
        finished_at: 50,
      }),
    ];
    expect(collectCardDocuments(turns)).toEqual([
      {
        turnId: "turn-1",
        title: "技术文档",
        markdown: latest,
        kind: "spec",
        updatedAt: 50,
      },
    ]);
  });

  it("skips non-document, summary, short and rolled-back replies", () => {
    const turns = [
      turn({
        turn_id: "summary",
        assistant_message: documentTitle("调研总结"),
      }),
      turn({
        turn_id: "short",
        assistant_message: "# 实施方案\n\nshort",
      }),
      turn({
        turn_id: "rolled-back",
        rolled_back_at: 9,
        assistant_message: documentTitle("实施方案"),
      }),
      turn({
        turn_id: "plain",
        assistant_message: "Three modules were refactored.",
      }),
    ];
    expect(collectCardDocuments(turns)).toEqual([]);
  });

  it("excludes an implementation turn's enhanced structured completion report", () => {
    const report = `# 实施报告\n\nStatus: done\nSummary: ${filler(450)}`;
    const implementation = turn({
      turn_id: "impl",
      status: "completed",
      assistant_message: report,
      tool_calls: [writeTool()],
    });
    expect(collectCardDocuments([implementation])).toEqual([]);

    const childImplementation = turn({
      turn_id: "impl-child",
      status: "completed",
      assistant_message: report,
    });
    const child = subagent({
      parent_turn_id: "impl-child",
      changed_files: [
        { path: "/tmp/out.ts", additions: 1, deletions: 0, is_new: true },
      ],
    });
    expect(collectCardDocuments([childImplementation], [child])).toEqual([]);

    const conversation = turn({
      turn_id: "chat",
      status: "completed",
      assistant_message: report,
    });
    expect(collectCardDocuments([conversation])).toMatchObject([
      { turnId: "chat", title: "实施报告", kind: "report" },
    ]);
  });

  it("keeps a card reply on an implementation turn without a structured report", () => {
    const markdown = documentTitle("实施方案");
    const turns = [
      turn({
        status: "completed",
        assistant_message: markdown,
        tool_calls: [writeTool()],
      }),
    ];
    expect(collectCardDocuments(turns)).toMatchObject([
      { title: "实施方案", markdown, kind: "plan" },
    ]);
  });
});

describe("cardDocumentSessionArtifacts", () => {
  it("keeps only persisted card documents, pinned first then newest then path", () => {
    const rows = cardDocumentSessionArtifacts([
      persisted({
        artifact_id: "old-card",
        created_at: 50,
        updated_at: 50,
      }),
      persisted({
        artifact_id: "workspace-row",
        source: "workspace",
        pinned: true,
        updated_at: 900,
      }),
      persisted({
        artifact_id: "main-row",
        source: "main_session",
        updated_at: 800,
      }),
      persisted({
        artifact_id: "worker-row",
        source: "agent_worker",
        source_worker_id: "worker-1",
        updated_at: 700,
      }),
      persisted({
        artifact_id: "pinned",
        pinned: true,
        created_at: 10,
        updated_at: 10,
        path: "/var/braid/session-documents/thread-1/turn-pinned.md",
      }),
      persisted({
        artifact_id: "newer",
        updated_at: 300,
        path: "/var/braid/session-documents/thread-1/turn-b.md",
      }),
      persisted({
        artifact_id: "tie-b",
        updated_at: 200,
        path: "/var/braid/session-documents/thread-1/turn-z.md",
      }),
      persisted({
        artifact_id: "tie-a",
        updated_at: 200,
        path: "/var/braid/session-documents/thread-1/turn-a.md",
      }),
    ]);
    expect(rows.map((row) => [row.id, row.pinned, row.updatedAt])).toEqual([
      ["pinned", true, 10],
      ["newer", false, 300],
      ["tie-a", false, 200],
      ["tie-b", false, 200],
      ["old-card", false, 50],
    ]);
    const pinned = rows[0];
    expect(pinned).toMatchObject({
      path: "/var/braid/session-documents/thread-1/turn-pinned.md",
      title: "实施方案",
      kind: "plan",
      source: "card_document",
      sourceWorkerId: null,
      derived: false,
      artifact: { artifact_id: "pinned" },
    });
  });

  it("returns nothing when only legacy workspace, session or worker rows exist", () => {
    expect(
      cardDocumentSessionArtifacts([
        persisted({ source: "workspace", pinned: true }),
        persisted({ source: "main_session" }),
        persisted({ source: "agent_worker" }),
      ]),
    ).toEqual([]);
  });
});

describe("latestWorkerArtifacts", () => {
  it("keeps only newly created document files for the worker Pin action", () => {
    const workers = [
      worker({
        worker_id: "worker-scout",
        short_id: "scout-1",
        changed_files: [
          {
            path: "docs/scout-report-w1.md",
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
            path: "src/worker-code.ts",
            additions: 10,
            deletions: 0,
            is_new: true,
          },
        ],
        finished_at: 30,
      }),
    ];
    const rows = latestWorkerArtifacts(workers, ROOT);
    expect(
      rows.map((row) => [row.path, row.kind, row.source, row.sourceWorkerId]),
    ).toEqual([
      [
        `${ROOT}/docs/scout-report-w1.md`,
        "report",
        "agent_worker",
        "worker-scout",
      ],
      ["/tmp/analysis-notes.md", "doc", "agent_worker", "worker-scout"],
    ]);
  });
});
