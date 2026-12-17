import type {
  SubagentSummary,
  ToolCallProgress,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { render, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { isNonBlockingOpenItems } from "@/components/agentic/completion-report";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";

const WORKSPACE: Workspace = {
  workspace_id: "ws-1",
  project_id: "project-1",
  kind: "worktree",
  status: "active",
  branch_name: "braid/unified-card",
  worktree_path: "/worktrees/braid/unified-card",
  created_at: 1,
  updated_at: 1,
  base_branch: "main",
  merge_conflict: null,
};

const REPORT = [
  "## Status",
  "Completed and commit: abc1234",
  "## Summary",
  "- Implemented the unified delivery card.",
  "- Wired subagent changed files.",
  "## Evidence",
  "- `pnpm typecheck` passed",
  "- `pnpm test` passed",
  "- `VERIFIED`",
  "## Open items",
  "- 无阻塞，仅记录 follow-up。",
].join("\n");

function makeTurn(overrides: Partial<Turn> = {}): Turn {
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
    user_message: { text: "Implement the card", attachments: [] },
    usage: null,
    error_code: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: 1_700_000_012_000,
    assistant_message: REPORT,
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

function makeSubagent(
  overrides: Partial<SubagentSummary> = {},
): SubagentSummary {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    title: "Implement diff view",
    status: "completed",
    progress: null,
    result_preview: null,
    error_code: null,
    started_at: 1_700_000_002_000,
    finished_at: 1_700_000_005_000,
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
    changed_files: [
      {
        path: "/worktrees/braid/unified-card/src/shared.ts",
        additions: 4,
        deletions: 2,
        diff: "--- a/src/shared.ts\n+++ b/src/shared.ts\n-old\n+new",
        is_new: false,
        edit_count: 2,
      },
    ],
    ...overrides,
  };
}

describe("unified delivery card", () => {
  it("shows delivery facts, refined open items and verification chips", () => {
    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ tool_calls: [editTool("src/main.ts")] })]}
        workspace={WORKSPACE}
        subagents={[makeSubagent()]}
      />,
    );

    const report = container.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    expect(report?.textContent).toContain("Done");
    expect(report?.textContent).toContain("abc1234");
    expect(report?.textContent).toContain("11s");
    expect(report?.textContent).toContain("1 subagent");
    expect(report?.textContent).toContain("2 files");
    expect(report?.textContent).toContain("typecheck");
    expect(report?.textContent).toContain("VERIFIED");
    expect(report?.textContent).toContain("No blocking open items");
    expect(report?.textContent).not.toContain("pnpm typecheck");
    expect(isNonBlockingOpenItems("无。验证用的临时目录不影响仓库。")).toBe(
      true,
    );
    expect(isNonBlockingOpenItems("无法完成构建，需要修复依赖。")).toBe(false);
    // The changed-files card is embedded in the same delivery surface.
    expect(
      report?.querySelector("[data-changed-files-summary]"),
    ).not.toBeNull();
  });

  it("filters by subagent and opens its trace from the file row", async () => {
    const user = userEvent.setup();
    const onOpenSubagent = vi.fn();
    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ tool_calls: [editTool("src/main.ts")] })]}
        workspace={WORKSPACE}
        subagents={[makeSubagent()]}
        onOpenSubagent={onOpenSubagent}
      />,
    );

    const report = container.querySelector("[data-completion-report]");
    const card = report?.querySelector("[data-changed-files-summary]");
    expect(card).not.toBeNull();

    await user.click(
      within(card as HTMLElement).getByRole("button", {
        name: /All Subagents \(1\)/,
      }),
    );

    const rowButton = within(card as HTMLElement)
      .getByTitle("src/shared.ts")
      .closest("button");
    expect(rowButton).not.toBeNull();
    await user.click(rowButton as HTMLElement);

    expect(card?.textContent).toContain("Contributors");
    expect(card?.textContent).toContain("Implement diff view");
    await user.click(
      within(card as HTMLElement).getByRole("button", {
        name: "Open trace",
      }),
    );
    expect(onOpenSubagent).toHaveBeenCalledWith("sa-1");
  });

  it("recognizes plain colon-separated labels with multiline and inline bodies", () => {
    const plainBlock = [
      "Status: 已完成",
      "",
      "Summary:",
      "- 改为平滑滚动。",
      "",
      "Evidence:",
      "- `pnpm typecheck` 通过",
      "",
      "Open items: 无",
    ].join("\n");
    const plainInline = [
      "Status: 已完成",
      "",
      "Summary: 已提交并清理 worktree。",
      "",
      "Evidence:",
      "- `pnpm test` 通过",
      "",
      "Open items: 无",
    ].join("\n");
    const { container: blockContainer } = render(
      <VirtualTimeline
        turns={[makeTurn({ assistant_message: plainBlock })]}
        workspace={WORKSPACE}
      />,
    );
    const blockReport = blockContainer.querySelector(
      "[data-completion-report]",
    );
    expect(blockReport).not.toBeNull();
    expect(blockReport?.textContent).toContain("已完成");
    expect(blockReport?.textContent).toContain("改为平滑滚动。");
    expect(blockReport?.textContent).toContain("typecheck");

    const { container: inlineContainer } = render(
      <VirtualTimeline
        turns={[makeTurn({ assistant_message: plainInline })]}
        workspace={WORKSPACE}
      />,
    );
    const inlineReport = inlineContainer.querySelector(
      "[data-completion-report]",
    );
    expect(inlineReport).not.toBeNull();
    expect(inlineReport?.textContent).toContain("已提交并清理 worktree。");
  });

  it("defaults the final turn without edits to the full session scope", () => {
    const first = makeTurn({
      turn_id: "turn-1",
      ordinal: 1,
      tool_calls: [editTool("src/main.ts")],
      assistant_message: "First turn.",
    });
    const final = makeTurn({
      turn_id: "turn-2",
      ordinal: 2,
      tool_calls: [],
      assistant_message: REPORT,
    });
    const { container } = render(
      <VirtualTimeline turns={[first, final]} workspace={WORKSPACE} />,
    );

    const report = container.querySelector("[data-completion-report]");
    const card = report?.querySelector("[data-changed-files-summary]");
    expect(card).not.toBeNull();
    expect(card?.textContent).toContain("1 file");
    expect(card?.textContent).toContain("main.ts");
    expect(
      within(card as HTMLElement).getByRole("button", {
        name: "Full session",
      }),
    ).toHaveAttribute("aria-pressed", "true");
  });
});
