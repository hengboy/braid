import type {
  SubagentSummary,
  ToolCallProgress,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { render, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  isNonBlockingOpenItems,
  splitCompletionReport,
} from "@/components/agentic/completion-report";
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

  it("renders interrupted and resumed turns without a completed delivery card", () => {
    const interrupted = makeTurn({
      turn_id: "turn-interrupted",
      ordinal: 1,
      status: "interrupted",
      assistant_message: REPORT,
      tool_calls: [editTool("src/main.ts")],
    });
    const preparing = makeTurn({
      turn_id: "turn-preparing",
      ordinal: 2,
      status: "preparing",
      user_message: { text: "Continue after restart", attachments: [] },
      assistant_message: REPORT,
      tool_calls: [editTool("src/other.ts")],
    });
    const { container } = render(
      <VirtualTimeline
        turns={[interrupted, preparing]}
        workspace={WORKSPACE}
        subagents={[makeSubagent()]}
      />,
    );

    expect(container.querySelector("[data-completion-report]")).toBeNull();
    expect(container.querySelector("[data-changed-files-summary]")).toBeNull();
    expect(container.textContent).not.toContain("Changed files");
    expect(container.textContent).toContain("Continue after restart");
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
        turns={[
          makeTurn({
            assistant_message: plainBlock,
            tool_calls: [editTool("src/main.ts")],
          }),
        ]}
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
        turns={[
          makeTurn({
            assistant_message: plainInline,
            tool_calls: [editTool("src/main.ts")],
          }),
        ]}
        workspace={WORKSPACE}
      />,
    );
    const inlineReport = inlineContainer.querySelector(
      "[data-completion-report]",
    );
    expect(inlineReport).not.toBeNull();
    expect(inlineReport?.textContent).toContain("已提交并清理 worktree。");
  });

  it("renders the delivery card for backtick-wrapped report labels", () => {
    const backtickReport = [
      "前置说明：两项后台任务仍在进行，完成后继续汇总。",
      "",
      "`Status`：完成，相关测试与验证均已通过。",
      "",
      "`Summary`：",
      "- **隔离探针的 cwd**：新增 `probe_working_directory()`。",
      "- **本地稳定签名**：新增本地签名脚本并验证通过。",
      "",
      "`Evidence`：",
      "- `cargo test -p braid-adapters --lib`：150 passed，0 failed。",
      "- `pnpm typecheck`：通过。",
      "",
      "`Open items`：",
      "- 当前运行中的 app 仍是旧签名包，下次重建时更新。",
      "",
      "VERDICT: VERIFIED",
    ].join("\n");
    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            assistant_message: backtickReport,
            tool_calls: [editTool("src/main.ts")],
          }),
        ]}
        workspace={WORKSPACE}
      />,
    );

    const report = container.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    expect(container.textContent).toContain(
      "前置说明：两项后台任务仍在进行，完成后继续汇总。",
    );
    expect(report?.textContent).toContain("完成，相关测试与验证均已通过。");
    expect(report?.textContent).toContain("隔离探针的 cwd");
    expect(report?.textContent).toContain("本地稳定签名");
    expect(report?.textContent).toContain("Open items");
    expect(
      within(report as HTMLElement).getByRole("button", {
        name: /Verification details \(2 items\)/i,
      }),
    ).toBeInTheDocument();
  });

  it("recognizes backtick and bold label wrappers with Chinese or ASCII colons", () => {
    const variants = [
      ["`Status`：完成", "`Summary`：已完成。", "完成", "已完成。"],
      ["**Status:** 完成", "**Summary:** 已完成。", "完成", "已完成。"],
      ["**Status**: 完成", "**Summary**: 已完成。", "完成", "已完成。"],
      ["**`Status`**：完成", "**`Summary`**：已完成。", "完成", "已完成。"],
      ["`Status:` 完成", "`Summary:` 已完成。", "完成", "已完成。"],
    ];
    for (const [statusLine, summaryLine, status, summary] of variants) {
      const parsed = splitCompletionReport(
        [`${statusLine}`, "", `${summaryLine}`].join("\n"),
      ).report;
      expect(parsed?.statusText).toBe(status);
      expect(parsed?.summary).toBe(summary);
    }
  });

  it("keeps the scope switch on the latest implementation turn and leaves a trailing Q&A turn plain", () => {
    const first = makeTurn({
      turn_id: "turn-1",
      ordinal: 1,
      tool_calls: [editTool("src/main.ts")],
      assistant_message: "First turn.",
    });
    const second = makeTurn({
      turn_id: "turn-2",
      ordinal: 2,
      tool_calls: [editTool("src/other.ts")],
      assistant_message: REPORT,
    });
    const qa = makeTurn({
      turn_id: "turn-3",
      ordinal: 3,
      user_message: { text: "What changed?", attachments: [] },
      tool_calls: [],
      assistant_message: REPORT,
    });
    const { container } = render(
      <VirtualTimeline turns={[first, second, qa]} workspace={WORKSPACE} />,
    );

    const firstTurn = container.querySelector(
      '[data-turn-id="turn-1"]',
    ) as HTMLElement;
    const firstSummary = firstTurn.querySelector(
      "[data-changed-files-summary]",
    ) as HTMLElement;
    expect(firstSummary).not.toBeNull();
    expect(firstSummary.textContent).toContain("main.ts");
    expect(
      within(firstSummary).queryByRole("button", { name: "Full session" }),
    ).toBeNull();

    const secondTurn = container.querySelector(
      '[data-turn-id="turn-2"]',
    ) as HTMLElement;
    const report = secondTurn.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    const card = report?.querySelector(
      "[data-changed-files-summary]",
    ) as HTMLElement;
    expect(card).not.toBeNull();
    expect(
      within(card).getByRole("button", { name: "This turn" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(card).getByRole("button", { name: "Full session" }),
    ).not.toBeNull();

    const qaTurn = container.querySelector(
      '[data-turn-id="turn-3"]',
    ) as HTMLElement;
    expect(qaTurn.querySelector("[data-completion-report]")).toBeNull();
    expect(qaTurn.querySelector("[data-changed-files-summary]")).toBeNull();
    expect(qaTurn.textContent).not.toContain("Changed files");
    expect(
      within(qaTurn).getByRole("heading", { name: "Status" }),
    ).toBeInTheDocument();
    expect(qaTurn.textContent).toContain("Completed and commit: abc1234");
  });

  it("appends no Changed files card to a trailing no-edit follow-up turn", () => {
    const implementation = makeTurn({
      turn_id: "turn-1",
      ordinal: 1,
      tool_calls: [editTool("src/main.ts")],
      assistant_message: "Implemented.",
    });
    const followUp = makeTurn({
      turn_id: "turn-2",
      ordinal: 2,
      user_message: { text: "Summarize the change", attachments: [] },
      tool_calls: [],
      assistant_message: REPORT,
    });
    const { container } = render(
      <VirtualTimeline
        turns={[implementation, followUp]}
        workspace={WORKSPACE}
      />,
    );

    const implementationTurn = container.querySelector(
      '[data-turn-id="turn-1"]',
    ) as HTMLElement;
    expect(
      implementationTurn.querySelector("[data-changed-files-summary]"),
    ).not.toBeNull();
    const followUpTurn = container.querySelector(
      '[data-turn-id="turn-2"]',
    ) as HTMLElement;
    expect(followUpTurn.querySelector("[data-completion-report]")).toBeNull();
    expect(
      followUpTurn.querySelector("[data-changed-files-summary]"),
    ).toBeNull();
    expect(followUpTurn.textContent).not.toContain("Changed files");
  });

  it("shows the delivery card for a parent turn whose files came from a subagent run", () => {
    const parent = makeTurn({
      turn_id: "turn-1",
      ordinal: 1,
      tool_calls: [],
      assistant_message: REPORT,
    });
    const { container } = render(
      <VirtualTimeline
        turns={[parent]}
        workspace={WORKSPACE}
        subagents={[makeSubagent()]}
      />,
    );

    const report = container.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    const card = report?.querySelector(
      "[data-changed-files-summary]",
    ) as HTMLElement;
    expect(card).not.toBeNull();
    expect(card.textContent).toContain("shared.ts");
    expect(card.textContent).toContain("1 file");
  });

  it("keeps a rolled-back parent turn's cards unmounted and its child files out of the session scope", async () => {
    const user = userEvent.setup();
    const first = makeTurn({
      turn_id: "turn-1",
      ordinal: 1,
      tool_calls: [editTool("src/main.ts")],
      assistant_message: "First implementation.",
    });
    const rolledBack = makeTurn({
      turn_id: "turn-2",
      ordinal: 2,
      rolled_back_at: 1_700_000_020_000,
      tool_calls: [],
      assistant_message: REPORT,
    });
    const latest = makeTurn({
      turn_id: "turn-3",
      ordinal: 3,
      tool_calls: [editTool("src/other.ts")],
      assistant_message: "Latest implementation.",
    });
    const rolledBackChild = makeSubagent({
      subagent_id: "sa-rolled-back",
      parent_turn_id: "turn-2",
      result_preview: [
        REPORT,
        "",
        "```",
        "src/rolled-back.ts",
        "src/other.ts",
        "```",
      ].join("\n"),
      changed_files: [
        {
          path: "/worktrees/braid/unified-card/src/rolled-back.ts",
          additions: 1,
          deletions: 0,
          diff: "",
          is_new: false,
          edit_count: 1,
        },
      ],
    });
    const { container } = render(
      <VirtualTimeline
        turns={[first, rolledBack, latest]}
        workspace={WORKSPACE}
        subagents={[rolledBackChild]}
      />,
    );

    expect(container.textContent).not.toContain("rolled-back.ts");

    await user.click(
      within(container).getByRole("button", { name: /1 rolled back turn/ }),
    );
    const rolledBackTurn = container.querySelector(
      '[data-turn-id="turn-2"]',
    ) as HTMLElement;
    expect(rolledBackTurn).not.toBeNull();
    expect(
      rolledBackTurn.querySelector("[data-changed-files-summary]"),
    ).toBeNull();
    expect(rolledBackTurn.querySelector("[data-completion-report]")).toBeNull();

    const delegationRow = rolledBackTurn.querySelector(
      '[data-subagent-delegation="sa-rolled-back"]',
    ) as HTMLElement;
    expect(delegationRow).not.toBeNull();
    await user.click(
      within(delegationRow).getByRole("button", {
        name: "Expand delegation details",
      }),
    );
    expect(delegationRow.querySelector("[data-completion-report]")).toBeNull();
    expect(
      delegationRow.querySelector("[data-commit-files-summary]"),
    ).toBeNull();
    expect(delegationRow.textContent).not.toContain("Changed files");
    expect(delegationRow.textContent).toContain("Completed and commit");

    const latestTurn = container.querySelector(
      '[data-turn-id="turn-3"]',
    ) as HTMLElement;
    const card = latestTurn.querySelector(
      "[data-changed-files-summary]",
    ) as HTMLElement;
    expect(card).not.toBeNull();
    await user.click(
      within(card).getByRole("button", { name: "Full session" }),
    );
    expect(card.textContent).toContain("main.ts");
    expect(card.textContent).not.toContain("rolled-back.ts");
  });

  it("keeps clickable path pills in a Q&A turn without adding a Changed files block", async () => {
    const user = userEvent.setup();
    const onOpenFile = vi.fn();
    const qa = makeTurn({
      turn_id: "turn-qa",
      ordinal: 1,
      user_message: { text: "Where is the entry point?", attachments: [] },
      tool_calls: [],
      assistant_message: [
        "The entry point lives here:",
        "",
        "- src/app.ts",
        "- src/utils.ts",
      ].join("\n"),
    });
    const { container } = render(
      <VirtualTimeline
        turns={[qa]}
        workspace={WORKSPACE}
        onOpenFile={onOpenFile}
      />,
    );

    const turn = container.querySelector(
      '[data-turn-id="turn-qa"]',
    ) as HTMLElement;
    const pill = within(turn).getByRole("button", {
      name: "Open src/app.ts in a tab",
    });
    await user.click(pill);
    expect(onOpenFile).toHaveBeenCalledWith(
      "src/app.ts",
      null,
      expect.anything(),
    );
    expect(turn.textContent).not.toContain("Changed files");
    expect(turn.querySelector("[data-changed-files-summary]")).toBeNull();
  });
});
