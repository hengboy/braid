import type { ContextUsage, ToolTodoItem, Workspace } from "@braid/protocol-ts";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  formatContextTokens,
  formatContextWindowTokens,
  formatExactTokenCount,
  getContextRemainingTokens,
  getContextUsagePercent,
} from "../features/thread/context-usage";
import {
  SessionContextPanel,
  type SessionContextPanelProps,
} from "../features/thread/SessionContextPanel";
import {
  createFakeClient,
  hostDescriptor,
  openThread,
  renderApp,
  seedThread,
} from "./support/app-flow-harness";

/** Renders the panel directly with the required host and subagent props. */
function renderPanel(extra: Partial<SessionContextPanelProps> = {}) {
  return render(
    <SessionContextPanel
      hostName="Local Host"
      hostStatus="connected"
      subagents={[]}
      onOpenSubagent={() => {}}
      {...extra}
    />,
  );
}

/** Builds one finite context usage pair. */
function usage(used_tokens: number, window_tokens: number): ContextUsage {
  return { used_tokens, window_tokens };
}

const workspace: Workspace = {
  workspace_id: "ws-1",
  project_id: "proj-1",
  kind: "main",
  status: "active",
  branch_name: "main",
  worktree_path: "/work/braid",
  base_branch: null,
  created_at: 1,
  updated_at: 2,
};

const steps: ToolTodoItem[] = [{ text: "Step 1", status: "in_progress" }];

describe("context usage formatting helpers", () => {
  it("formats compact token units per R-12", () => {
    expect(formatContextTokens(157_900)).toBe("157.9k");
    expect(formatContextTokens(24_000)).toBe("24k");
    expect(formatContextTokens(42_100)).toBe("42.1k");
    expect(formatContextTokens(200_000)).toBe("200k");
    expect(formatContextTokens(923_776)).toBe("923.8k");
    expect(formatContextTokens(999)).toBe("999");
    expect(formatContextTokens(999_949)).toBe("999.9k");
    expect(formatContextTokens(999_950)).toBe("1M");
    expect(formatContextTokens(1_234_567)).toBe("1.23M");
    expect(formatContextTokens(1_048_576)).toBe("1.05M");
    expect(formatContextTokens(0)).toBe("0");
  });

  it("special-cases only the 1,048,576 window limit as 1M", () => {
    expect(formatContextWindowTokens(1_048_576)).toBe("1M");
    expect(formatContextWindowTokens(200_000)).toBe("200k");
    expect(formatContextWindowTokens(999)).toBe("999");
    expect(formatContextWindowTokens(1_048_577)).toBe("1.05M");
  });

  it("formats exact grouped counts for the Usage row", () => {
    expect(formatExactTokenCount(42_100)).toBe("42,100");
    expect(formatExactTokenCount(200_000)).toBe("200,000");
    expect(formatExactTokenCount(1_048_576)).toBe("1,048,576");
    expect(formatExactTokenCount(999)).toBe("999");
    expect(formatExactTokenCount(0)).toBe("0");
  });

  it("rounds and clamps percentages and remaining tokens", () => {
    expect(getContextUsagePercent(usage(42_100, 200_000))).toBe(21);
    expect(getContextUsagePercent(usage(124_800, 1_048_576))).toBe(12);
    expect(getContextUsagePercent(usage(250, 200))).toBe(100);
    expect(getContextUsagePercent(usage(100, 0))).toBe(0);
    expect(getContextUsagePercent(null)).toBe(0);
    expect(getContextRemainingTokens(usage(42_100, 200_000))).toBe(157_900);
    expect(getContextRemainingTokens(usage(250, 200))).toBe(0);
    expect(getContextRemainingTokens(usage(100, 0))).toBe(0);
    expect(getContextRemainingTokens(null)).toBe(0);
  });
});

describe("session context Context section", () => {
  it("renders between Changes and Steps even when Changes is absent", () => {
    const first = renderPanel({
      workspace,
      changes: { files: 1, additions: 2, deletions: 1 },
      todos: steps,
      contextUsage: usage(42_100, 200_000),
    });
    const panel = screen.getByTestId("session-context-panel");
    const changes = within(panel).getByTestId("session-context-changes");
    const context = within(panel).getByTestId("session-context-context");
    const tasks = within(panel).getByTestId("session-context-tasks");
    expect(
      changes.compareDocumentPosition(context) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      context.compareDocumentPosition(tasks) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    first.unmount();

    renderPanel({
      todos: steps,
      contextUsage: usage(42_100, 200_000),
    });
    expect(
      screen.queryByTestId("session-context-changes"),
    ).not.toBeInTheDocument();
    const contextOnly = screen.getByTestId("session-context-context");
    const tasksOnly = screen.getByTestId("session-context-tasks");
    expect(
      contextOnly.compareDocumentPosition(tasksOnly) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("shows one compact inline row and an accent progress bar without extras", () => {
    renderPanel({
      workspace,
      todos: steps,
      contextUsage: usage(42_100, 200_000),
    });

    const section = screen.getByTestId("session-context-context");
    const row = within(section).getByTestId("session-context-context-row");
    const value = within(section).getByTestId("session-context-context-value");
    expect(value.textContent).toBe("42.1k / 200k");
    expect(value).toHaveClass(
      "ml-auto",
      "tabular-nums",
      "text-[11px]",
      "text-muted-foreground",
      "whitespace-nowrap",
    );
    expect(within(row).getByText("Context")).toBeInTheDocument();
    expect(row.querySelector("svg")).not.toBeNull();
    expect(section.textContent).not.toContain("%");
    expect(section.textContent).not.toContain("tokens");
    expect(section.textContent).not.toContain("Context usage");

    const progress = within(section).getByTestId(
      "session-context-context-progress",
    );
    expect(progress).toHaveStyle({ width: "21%" });
    expect(progress).toHaveClass("bg-accent");
    expect(progress.parentElement).toHaveClass(
      "mx-2.5",
      "h-[3px]",
      "rounded-full",
      "bg-surface-muted",
    );
  });

  it("updates load and bar width through compaction, growth and high occupancy", () => {
    const baseProps: Partial<SessionContextPanelProps> = {
      workspace,
      todos: steps,
    };
    const { rerender } = render(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        {...baseProps}
        contextUsage={usage(42_100, 200_000)}
      />,
    );
    expect(
      screen.getByTestId("session-context-context-value").textContent,
    ).toBe("42.1k / 200k");
    expect(screen.getByTestId("session-context-context-progress")).toHaveStyle({
      width: "21%",
    });

    const rerenderUsage = (next: ContextUsage) =>
      rerender(
        <SessionContextPanel
          hostName="Local Host"
          subagents={[]}
          onOpenSubagent={() => {}}
          {...baseProps}
          contextUsage={next}
        />,
      );

    rerenderUsage(usage(21_600, 200_000));
    expect(
      screen.getByTestId("session-context-context-value").textContent,
    ).toBe("21.6k / 200k");
    expect(screen.getByTestId("session-context-context-progress")).toHaveStyle({
      width: "11%",
    });

    rerenderUsage(usage(45_600, 200_000));
    expect(
      screen.getByTestId("session-context-context-value").textContent,
    ).toBe("45.6k / 200k");
    expect(screen.getByTestId("session-context-context-progress")).toHaveStyle({
      width: "23%",
    });

    rerenderUsage(usage(176_000, 200_000));
    expect(
      screen.getByTestId("session-context-context-value").textContent,
    ).toBe("176k / 200k");
    const progress = screen.getByTestId("session-context-context-progress");
    expect(progress).toHaveStyle({ width: "88%" });
    expect(progress).toHaveClass("bg-accent");
    expect(progress.className).not.toContain("bg-warning");
    expect(progress.className).not.toContain("bg-danger");
  });

  it("renders nothing when usage is absent, null or has no window", () => {
    const { rerender } = render(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        contextUsage={null}
      />,
    );
    expect(screen.queryByTestId("session-context-context")).toBeNull();
    expect(
      screen.getByTestId("session-context-panel").textContent,
    ).not.toContain("Context");

    const renderUsage = (next?: ContextUsage | null) =>
      rerender(
        <SessionContextPanel
          hostName="Local Host"
          subagents={[]}
          onOpenSubagent={() => {}}
          contextUsage={next}
        />,
      );

    renderUsage(undefined);
    expect(screen.queryByTestId("session-context-context")).toBeNull();

    renderUsage(usage(100, 0));
    expect(screen.queryByTestId("session-context-context")).toBeNull();
    expect(screen.queryByText("Unavailable")).toBeNull();
    expect(screen.queryByText("0%")).toBeNull();
  });

  it("shows the full breakdown on hover, wires aria-describedby and hides on unhover", async () => {
    const user = userEvent.setup();
    renderPanel({ contextUsage: usage(42_100, 200_000) });
    const row = screen.getByTestId("session-context-context-row");
    expect(row.tagName).toBe("BUTTON");
    expect(row).toHaveAttribute("type", "button");
    expect(row.getAttribute("aria-label")).toContain("42.1k");
    expect(row.getAttribute("aria-label")).toContain("200k");
    expect(row.getAttribute("aria-label")).toContain("21%");

    await user.hover(row);
    const tooltip = await screen.findByRole("tooltip");
    expect(tooltip).toHaveAttribute("role", "tooltip");
    expect(row).toHaveAttribute("aria-describedby", tooltip.id);
    expect(within(tooltip).getByText("Context")).toBeInTheDocument();
    expect(within(tooltip).getByText("Usage")).toBeInTheDocument();
    expect(
      within(tooltip).getByText("42,100 / 200,000 tokens"),
    ).toBeInTheDocument();
    expect(within(tooltip).getByText("Percentage")).toBeInTheDocument();
    expect(within(tooltip).getByText("21%")).toBeInTheDocument();
    expect(
      within(tooltip).getByText("Model context limit"),
    ).toBeInTheDocument();
    expect(within(tooltip).getByText("200k tokens")).toBeInTheDocument();
    expect(within(tooltip).getByText("Remaining")).toBeInTheDocument();
    expect(within(tooltip).getByText("157.9k tokens")).toBeInTheDocument();
    expect(within(tooltip).getByText("Updated just now")).toBeInTheDocument();
    expect(tooltip.textContent).not.toContain("codex-model-1");
    expect(tooltip.textContent).not.toContain("gpt");

    await user.unhover(row);
    await waitFor(() => expect(screen.queryByRole("tooltip")).toBeNull());
  });

  it("shows the same breakdown on keyboard focus and updates while open", async () => {
    const baseProps = {
      hostName: "Local Host",
      subagents: [],
      onOpenSubagent: () => {},
    } satisfies Partial<SessionContextPanelProps>;
    const { rerender } = render(
      <SessionContextPanel
        {...baseProps}
        contextUsage={usage(42_100, 200_000)}
      />,
    );
    const row = screen.getByTestId("session-context-context-row");
    act(() => row.focus());
    const tooltip = await screen.findByRole("tooltip");
    expect(row).toHaveAttribute("aria-describedby", tooltip.id);
    expect(within(tooltip).getByText("21%")).toBeInTheDocument();
    expect(within(tooltip).getByText("Updated just now")).toBeInTheDocument();

    rerender(
      <SessionContextPanel
        {...baseProps}
        contextUsage={usage(45_600, 200_000)}
        contextUsageLive
      />,
    );
    await waitFor(() =>
      expect(
        within(screen.getByRole("tooltip")).getByText(
          "45,600 / 200,000 tokens",
        ),
      ).toBeInTheDocument(),
    );
    const updated = screen.getByRole("tooltip");
    expect(within(updated).getByText("23%")).toBeInTheDocument();
    expect(within(updated).getByText("200k tokens")).toBeInTheDocument();
    expect(within(updated).getByText("154.4k tokens")).toBeInTheDocument();
    expect(within(updated).getByText("Live · updating")).toBeInTheDocument();
    expect(within(updated).queryByText("Updated just now")).toBeNull();

    act(() => screen.getByTestId("session-context-context-row").blur());
    await waitFor(() => expect(screen.queryByRole("tooltip")).toBeNull());
  });

  it("formats the 1M Antigravity window in the row and tooltip", async () => {
    const user = userEvent.setup();
    renderPanel({ contextUsage: usage(124_800, 1_048_576) });
    expect(
      screen.getByTestId("session-context-context-value").textContent,
    ).toBe("124.8k / 1M");
    expect(screen.getByTestId("session-context-context-progress")).toHaveStyle({
      width: "12%",
    });

    await user.hover(screen.getByTestId("session-context-context-row"));
    const tooltip = await screen.findByRole("tooltip");
    expect(
      within(tooltip).getByText("124,800 / 1,048,576 tokens"),
    ).toBeInTheDocument();
    expect(within(tooltip).getByText("12%")).toBeInTheDocument();
    expect(within(tooltip).getByText("1M tokens")).toBeInTheDocument();
    expect(within(tooltip).getByText("923.8k tokens")).toBeInTheDocument();
  });

  it("keeps the 1M window label while formatting a 1,048,576 remaining value by the general rule", async () => {
    const user = userEvent.setup();
    renderPanel({ contextUsage: usage(0, 1_048_576) });
    expect(
      screen.getByTestId("session-context-context-value").textContent,
    ).toBe("0 / 1M");

    await user.hover(screen.getByTestId("session-context-context-row"));
    const tooltip = await screen.findByRole("tooltip");
    expect(
      within(tooltip).getByText("0 / 1,048,576 tokens"),
    ).toBeInTheDocument();
    expect(within(tooltip).getByText("1M tokens")).toBeInTheDocument();
    expect(within(tooltip).getByText("1.05M tokens")).toBeInTheDocument();
  });

  it("stays read-only when the Context row is clicked", async () => {
    const user = userEvent.setup();
    const handlers = {
      onOpenChanges: vi.fn(),
      onRetryChanges: vi.fn(),
      onRetrySteps: vi.fn(),
      onOpenSubagent: vi.fn(),
      onOpenArtifact: vi.fn(),
      onOpenBackgroundTask: vi.fn(),
      onOpenFiles: vi.fn(),
      onOpenBrowser: vi.fn(),
      onPluginCommand: vi.fn(),
      onHiddenItemsChange: vi.fn(),
      onOpenAgentTeamRun: vi.fn(),
    };
    renderPanel({
      workspace,
      changes: { files: 1, additions: 1, deletions: 0 },
      todos: steps,
      artifacts: [{ path: "notes.md", updatedAt: 1 }],
      contextUsage: usage(42_100, 200_000),
      ...handlers,
    });

    const row = screen.getByTestId("session-context-context-row");
    expect(row).toHaveAttribute("type", "button");
    expect(row.getAttribute("aria-label")).toContain("42.1k / 200k");
    await user.click(row);
    for (const handler of Object.values(handlers)) {
      expect(handler).not.toHaveBeenCalled();
    }
    expect(
      screen.queryByTestId("session-context-customize-popover"),
    ).toBeNull();
  });
});

describe("thread workspace context wiring", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("passes the main thread context usage and running state to the panel", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(client, {
      title: "Context thread",
      status: "working",
      context_usage: { used_tokens: 42_100, window_tokens: 200_000 },
    });
    client.http.listThreads.mockResolvedValue([seeded]);
    renderApp(client);
    await openThread("Context thread");

    const section = await screen.findByTestId("session-context-context");
    expect(
      within(section).getByTestId("session-context-context-value").textContent,
    ).toBe("42.1k / 200k");

    const user = userEvent.setup();
    await user.hover(
      within(section).getByTestId("session-context-context-row"),
    );
    const tooltip = await screen.findByTestId(
      "session-context-context-tooltip",
    );
    expect(within(tooltip).getByText("Live · updating")).toBeInTheDocument();
  });
});
