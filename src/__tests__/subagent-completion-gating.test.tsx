import type {
  SubagentItem,
  SubagentSummary,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SubagentDelegationRow } from "@/components/agentic/subagent-delegation-row";
import { SubagentStatusDot } from "@/components/agentic/subagent-row";
import { SubagentPanel } from "@/features/thread/SubagentPanel";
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
    user_message: { text: "Implement the change", attachments: [] },
    usage: null,
    error_code: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: 1_700_000_012_000,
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

const REPORT = [
  "## Status",
  "Completed analysis",
  "",
  "## Summary",
  "- Read-only answer",
  "",
  "## Evidence",
  "- No files changed",
  "",
  "## Open items",
  "- None",
].join("\n");

const CHANGED_FILE = {
  path: "src/a.ts",
  additions: 2,
  deletions: 1,
  diff: "--- a/src/a.ts\n+++ b/src/a.ts\n-old\n+new",
};

function makeRun(overrides: Partial<SubagentSummary> = {}): SubagentSummary {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: "call-1",
    provider: "opencode",
    model: "claude-sonnet-4",
    title: "Audit routes",
    status: "completed",
    progress: null,
    result_preview: null,
    error_code: null,
    started_at: 1_700_000_000_000,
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
    changed_files: [],
    browser_session_id: null,
    browser_run_id: null,
    isolated_browser_only: false,
    ...overrides,
  };
}

function makeItem(overrides: Partial<SubagentItem> = {}): SubagentItem {
  return {
    item_id: "item-1",
    ordinal: 0,
    sequence: 1,
    kind: "message",
    text: "",
    text_truncated: false,
    blob_sha256: null,
    created_at: 1_700_000_001_000,
    ...overrides,
  };
}

describe("subagent completion gating", () => {
  it("uses implementationChanges from the parent when run.changed_files is empty", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <SubagentDelegationRow
        run={makeRun({ result_preview: REPORT, changed_files: [] })}
        implementationChanges
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "Expand delegation details" }),
    );

    const report = container.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    expect(report?.textContent).toContain("Completed analysis");
  });

  it("keeps a delegation result as plain Markdown when implementationChanges is false", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <SubagentDelegationRow
        run={makeRun({
          result_preview: REPORT,
          changed_files: [CHANGED_FILE],
        })}
        implementationChanges={false}
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "Expand delegation details" }),
    );

    expect(container.querySelector("[data-completion-report]")).toBeNull();
    expect(screen.getByText("Completed analysis")).toBeVisible();
  });

  it("renders the delivery card from the live child items fallback in the timeline", async () => {
    const user = userEvent.setup();
    const run = makeRun({
      subagent_id: "sa-1",
      parent_turn_id: "turn-1",
      changed_files: [],
      result_preview: REPORT,
    });
    const liveEdit = makeItem({
      item_id: "child-item-1",
      kind: "tool",
      text: 'edit {"file_path":"/worktrees/braid/unified-card/src/live.ts","oldString":"a","newString":"b"}',
    });
    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ turn_id: "turn-1" })]}
        workspace={WORKSPACE}
        subagents={[run]}
        subagentItemsByRun={{ "sa-1": [liveEdit] }}
      />,
    );

    const row = container.querySelector(
      '[data-subagent-delegation="sa-1"]',
    ) as HTMLElement;
    expect(row).not.toBeNull();
    await user.click(
      within(row).getByRole("button", { name: "Expand delegation details" }),
    );

    const report = row.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    expect(report?.textContent).toContain("Completed analysis");
  });

  it("keeps a read-only delegation with no live items as plain Markdown in the timeline", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ turn_id: "turn-1" })]}
        workspace={WORKSPACE}
        subagents={[
          makeRun({
            subagent_id: "sa-1",
            parent_turn_id: "turn-1",
            changed_files: [],
            result_preview: REPORT,
          }),
        ]}
      />,
    );

    const row = container.querySelector(
      '[data-subagent-delegation="sa-1"]',
    ) as HTMLElement;
    expect(row).not.toBeNull();
    await user.click(
      within(row).getByRole("button", { name: "Expand delegation details" }),
    );

    expect(row.querySelector("[data-completion-report]")).toBeNull();
    expect(screen.getByText("Completed analysis")).toBeVisible();
  });

  it("keeps a read-only delegation result as plain Markdown without a delivery card", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <SubagentDelegationRow
        run={makeRun({ result_preview: REPORT, changed_files: [] })}
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "Expand delegation details" }),
    );

    expect(container.querySelector("[data-completion-report]")).toBeNull();
    expect(screen.getByText("Completed analysis")).toBeVisible();
    expect(screen.getByText("Read-only answer")).toBeVisible();
  });

  it("renders the delivery card for a delegation that changed files", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <SubagentDelegationRow
        run={makeRun({
          result_preview: REPORT,
          changed_files: [CHANGED_FILE],
        })}
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "Expand delegation details" }),
    );

    const report = container.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    expect(report?.textContent).toContain("Done");
    expect(report?.textContent).toContain("Completed analysis");
  });

  it("does not summarize path runs or pure-path code blocks without changed files", async () => {
    const user = userEvent.setup();
    const text = [
      "- src/a.ts",
      "- src/b.ts",
      "",
      "```",
      "src/c.ts",
      "src/d.ts",
      "```",
    ].join("\n");
    const { container } = render(
      <SubagentDelegationRow
        run={makeRun({ result_preview: text, changed_files: [] })}
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "Expand delegation details" }),
    );

    expect(container.querySelector("[data-commit-files-summary]")).toBeNull();
    expect(container.textContent).not.toContain("Changed files");
    expect(container.querySelector("pre code")?.textContent).toContain(
      "src/c.ts",
    );
  });

  it("summarizes a pure-path code block when changed files exist", async () => {
    const user = userEvent.setup();
    const text = ["```", "src/a.ts", "src/b.ts", "```"].join("\n");
    const { container } = render(
      <SubagentDelegationRow
        run={makeRun({
          result_preview: text,
          changed_files: [CHANGED_FILE],
        })}
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "Expand delegation details" }),
    );

    expect(
      container.querySelector("[data-commit-files-summary]"),
    ).not.toBeNull();
    expect(container.textContent).toContain("Changed files");
    expect(container.textContent).toContain("src/a.ts");
  });

  it("keeps continuous path lines as pills without a Changed files summary for a read-only run", () => {
    const onOpenFile = vi.fn();
    const onOpenDiff = vi.fn();
    const items = [makeItem({ text: ["- src/a.ts", "- src/b.ts"].join("\n") })];
    const readOnly = render(
      <SubagentPanel
        threadId="thread-1"
        subagentId="sa-1"
        run={makeRun({
          changed_files: [],
          item_count: 1,
          last_sequence: 1,
        })}
        items={items}
        approvals={[]}
        onOpenFile={onOpenFile}
        onOpenDiff={onOpenDiff}
      />,
    );

    expect(readOnly.container.textContent).not.toContain("Changed files");
    expect(
      screen.getByRole("button", { name: "Open src/a.ts in a tab" }),
    ).toBeInTheDocument();
    readOnly.unmount();

    render(
      <SubagentPanel
        threadId="thread-1"
        subagentId="sa-1"
        run={makeRun({
          changed_files: [CHANGED_FILE],
          item_count: 1,
          last_sequence: 1,
        })}
        items={items}
        approvals={[]}
        onOpenFile={onOpenFile}
        onOpenDiff={onOpenDiff}
      />,
    );

    expect(screen.getByText("Changed files · 2 files")).toBeVisible();
  });

  it("gates the subagent panel result preview and segmented messages on changes", async () => {
    const onLoadHistory = vi.fn().mockResolvedValue(undefined);
    const preview = render(
      <SubagentPanel
        threadId="thread-1"
        subagentId="sa-1"
        run={makeRun({ result_preview: REPORT, changed_files: [] })}
        items={[]}
        approvals={[]}
        onLoadHistory={onLoadHistory}
      />,
    );
    expect(
      preview.container.querySelector("[data-completion-report]"),
    ).toBeNull();
    expect(screen.getByText("Completed analysis")).toBeVisible();
    preview.unmount();

    const items = [makeItem({ text: REPORT })];
    const segmented = render(
      <SubagentPanel
        threadId="thread-1"
        subagentId="sa-1"
        run={makeRun({
          changed_files: [CHANGED_FILE],
          item_count: 1,
          last_sequence: 1,
        })}
        items={items}
        approvals={[]}
      />,
    );
    const report = segmented.container.querySelector(
      "[data-completion-report]",
    );
    expect(report).not.toBeNull();
    expect(report?.textContent).toContain("Completed analysis");
    segmented.unmount();

    const readOnlySegmented = render(
      <SubagentPanel
        threadId="thread-1"
        subagentId="sa-1"
        run={makeRun({
          changed_files: [],
          item_count: 1,
          last_sequence: 1,
        })}
        items={items}
        approvals={[]}
      />,
    );
    expect(
      readOnlySegmented.container.querySelector("[data-completion-report]"),
    ).toBeNull();
    expect(screen.getByText("Completed analysis")).toBeVisible();
  });

  it("omits status loading icons from a running delegation row while keeping the breathing verb and status text", () => {
    const { container } = render(
      <SubagentDelegationRow
        run={makeRun({ status: "running", finished_at: null })}
      />,
    );
    const row = container.querySelector(
      '[data-subagent-delegation="sa-1"]',
    ) as HTMLElement | null;
    expect(row).not.toBeNull();
    expect(row?.querySelector("[data-subagent-status]")).toBeNull();
    expect(row?.querySelector("[data-status-ring]")).toBeNull();
    expect(row?.querySelector("[data-running-marker]")).toBeNull();
    const shimmer = row?.querySelector(".braid-thinking-shimmer");
    expect(shimmer).not.toBeNull();
    expect(shimmer?.textContent).toBe("Delegating review");
    expect(row?.querySelector(".animate-pulse")).toBeNull();
    expect(row?.textContent).toContain("Running");
    expect(row?.textContent).not.toContain("Done");
  });

  it("keeps the default SubagentStatusDot accessible label for session context rows", () => {
    const { container } = render(
      <SubagentStatusDot run={makeRun({ status: "completed" })} />,
    );
    const marker = container.querySelector("[data-subagent-status]");
    expect(marker).toHaveAttribute("role", "img");
    expect(marker).toHaveAttribute("aria-label", "Completed");
    expect(marker).not.toHaveAttribute("aria-hidden");
  });
});
