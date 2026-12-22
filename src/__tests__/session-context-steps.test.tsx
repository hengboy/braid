import type { ToolTodoItem } from "@braid/protocol-ts";
import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  SessionContextPanel,
  type SessionContextPanelProps,
} from "../features/thread/SessionContextPanel";

/** Renders the panel directly with the required host and subagent props. */
function renderPanel(extra: Partial<SessionContextPanelProps> = {}) {
  return render(
    <SessionContextPanel
      hostName="Local Host"
      subagents={[]}
      onOpenSubagent={() => {}}
      {...extra}
    />,
  );
}

/** One numbered step list for the auto-scroll geometry cases. */
function makeSteps(statuses: ToolTodoItem["status"][]): ToolTodoItem[] {
  return statuses.map((status, index) => ({
    text: `Step ${index + 1}`,
    status,
  }));
}

/**
 * Gives the rendered list and its rows the non-zero geometry jsdom lacks:
 * the 5th row is the previous completed row and the 6th is the active row.
 */
function stubFollowGeometry(list: HTMLElement) {
  const scrollTo = vi.fn();
  Object.defineProperty(list, "scrollTo", {
    configurable: true,
    writable: true,
    value: scrollTo,
  });
  Object.defineProperty(list, "clientHeight", {
    configurable: true,
    value: 176,
  });
  Object.defineProperty(list, "scrollHeight", {
    configurable: true,
    value: 400,
  });
  const previous = list.querySelector(
    '[data-session-context-step="4"]',
  ) as HTMLElement;
  const active = list.querySelector(
    '[data-session-context-step="5"]',
  ) as HTMLElement;
  Object.defineProperty(previous, "offsetHeight", {
    configurable: true,
    value: 36,
  });
  Object.defineProperty(active, "offsetTop", {
    configurable: true,
    value: 170,
  });
  Object.defineProperty(active, "offsetHeight", {
    configurable: true,
    value: 24,
  });
  return scrollTo;
}

describe("session context steps", () => {
  it("renders icon and text status without per-row badges", () => {
    renderPanel({
      todos: [
        { text: "Read the projection", status: "completed" },
        { text: "Add the Steps section", status: "in_progress" },
        { text: "Cover the selector", status: "pending" },
        { text: "Resolve the gap", status: "unknown" },
      ],
    });

    const list = screen.getByTestId("session-context-tasks-list");
    const section = screen.getByTestId("session-context-tasks");
    const rows = Array.from(list.children) as HTMLElement[];
    expect(rows).toHaveLength(4);

    const completedRow = rows[0] as HTMLElement;
    expect(completedRow).toHaveAttribute("data-session-context-step", "0");
    expect(completedRow).toHaveAttribute(
      "data-session-context-step-status",
      "completed",
    );
    expect(completedRow.textContent).toBe("Read the projection");
    expect(within(completedRow).getByText("Read the projection")).toHaveClass(
      "text-xs",
      "font-medium",
      "break-words",
      "text-muted-foreground",
      "line-through",
    );
    const completedIcon = within(completedRow).getByRole("img", {
      name: "completed",
    });
    expect(completedIcon).toHaveAttribute("data-status-ring", "done");
    expect(completedIcon).toHaveClass("text-success");
    expect(completedIcon.querySelector(".braid-status-spin")).toBeNull();

    const activeRow = rows[1] as HTMLElement;
    expect(activeRow).toHaveAttribute("data-session-context-step", "1");
    expect(activeRow).toHaveAttribute(
      "data-session-context-step-status",
      "in_progress",
    );
    expect(activeRow.textContent).toBe("Add the Steps section");
    expect(within(activeRow).getByText("Add the Steps section")).toHaveClass(
      "text-xs",
      "font-medium",
      "break-words",
      "text-foreground",
    );
    expect(
      within(activeRow).getByText("Add the Steps section"),
    ).not.toHaveClass("line-through");
    const activeIcon = within(activeRow).getByRole("img", {
      name: "in progress",
    });
    expect(activeIcon).toHaveAttribute("data-status-ring", "running");
    expect(activeIcon).toHaveClass("text-warning");
    expect(activeIcon.querySelector(".braid-status-spin")).not.toBeNull();

    const pendingRow = rows[2] as HTMLElement;
    expect(pendingRow).toHaveAttribute("data-session-context-step", "2");
    expect(pendingRow).toHaveAttribute(
      "data-session-context-step-status",
      "pending",
    );
    expect(pendingRow.textContent).toBe("Cover the selector");
    expect(within(pendingRow).getByText("Cover the selector")).toHaveClass(
      "text-xs",
      "font-medium",
      "break-words",
      "text-foreground/85",
    );
    const pendingIcon = within(pendingRow).getByRole("img", {
      name: "pending",
    });
    expect(pendingIcon).toHaveAttribute("data-status-ring", "draft");
    expect(pendingIcon).toHaveClass("text-muted-foreground");
    expect(pendingIcon.querySelector(".braid-status-spin")).toBeNull();

    const unknownRow = rows[3] as HTMLElement;
    expect(unknownRow).toHaveAttribute("data-session-context-step", "3");
    expect(unknownRow).toHaveAttribute(
      "data-session-context-step-status",
      "unknown",
    );
    expect(unknownRow.textContent).toBe("Resolve the gap");
    expect(within(unknownRow).getByText("Resolve the gap")).toHaveClass(
      "text-xs",
      "font-medium",
      "break-words",
      "text-warning",
    );
    const unknownIcon = within(unknownRow).getByRole("img", {
      name: "unknown",
    });
    expect(unknownIcon).toHaveAttribute("data-status-ring", "unknown");
    expect(unknownIcon).toHaveClass("text-muted-foreground");

    for (const label of ["completed", "in progress", "pending", "unknown"]) {
      expect(
        within(section).queryByText(label),
        `no per-row ${label} badge copy`,
      ).toBeNull();
    }
  });

  it("follows the active step and scrolls to the end when every step is done", () => {
    const { rerender } = renderPanel({
      todos: makeSteps([
        "completed",
        "completed",
        "completed",
        "completed",
        "in_progress",
        "pending",
        "pending",
        "pending",
        "pending",
        "pending",
      ]),
    });
    const list = screen.getByTestId("session-context-tasks-list");
    const scrollTo = stubFollowGeometry(list);

    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        todos={makeSteps([
          "completed",
          "completed",
          "completed",
          "completed",
          "completed",
          "in_progress",
          "pending",
          "pending",
          "pending",
          "pending",
        ])}
      />,
    );

    // previous 36px height -> peek min(36 + 2, 176 - 24 - 4) = 38; 170 - 38.
    expect(scrollTo).toHaveBeenCalledTimes(1);
    expect(scrollTo).toHaveBeenCalledWith({ top: 132, behavior: "smooth" });

    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        todos={makeSteps(Array<ToolTodoItem["status"]>(10).fill("completed"))}
      />,
    );

    expect(scrollTo).toHaveBeenLastCalledWith({
      top: 224,
      behavior: "smooth",
    });
  });

  it("scrolls back to the top when the active step targets offset zero", () => {
    const { rerender } = renderPanel({
      todos: makeSteps([
        "completed",
        "completed",
        "pending",
        "pending",
        "pending",
        "pending",
      ]),
    });
    const list = screen.getByTestId("session-context-tasks-list");
    const scrollTo = vi.fn();
    Object.defineProperty(list, "scrollTo", {
      configurable: true,
      writable: true,
      value: scrollTo,
    });
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 176,
    });
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 400,
    });
    list.scrollTop = 150;

    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        todos={makeSteps([
          "in_progress",
          "pending",
          "pending",
          "pending",
          "pending",
          "pending",
        ])}
      />,
    );

    expect(scrollTo).toHaveBeenCalledTimes(1);
    expect(scrollTo).toHaveBeenCalledWith({ top: 0, behavior: "smooth" });
  });

  it("uses instant scrolling when reduced motion is preferred", () => {
    vi.spyOn(window, "matchMedia").mockImplementation(
      (query: string) =>
        ({
          matches: query === "(prefers-reduced-motion: reduce)",
          media: query,
          onchange: null,
          addListener: vi.fn(),
          removeListener: vi.fn(),
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          dispatchEvent: vi.fn(() => false),
        }) as unknown as MediaQueryList,
    );
    const { rerender } = renderPanel({
      todos: makeSteps([
        "completed",
        "completed",
        "completed",
        "completed",
        "in_progress",
        "pending",
        "pending",
        "pending",
        "pending",
        "pending",
      ]),
    });
    const list = screen.getByTestId("session-context-tasks-list");
    const scrollTo = stubFollowGeometry(list);

    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        todos={makeSteps([
          "completed",
          "completed",
          "completed",
          "completed",
          "completed",
          "in_progress",
          "pending",
          "pending",
          "pending",
          "pending",
        ])}
      />,
    );

    expect(scrollTo).toHaveBeenCalledWith({ top: 132, behavior: "auto" });
  });

  it("renders a bounded loading skeleton, then a stale warning with retry", () => {
    const { rerender } = renderPanel({ stepsLoading: true });

    expect(screen.getByTestId("session-context-tasks-count")).toHaveTextContent(
      "—/—",
    );
    const progress = screen.getByTestId("session-context-tasks-progress");
    expect(progress).toHaveStyle({ width: "0%" });
    expect(progress).not.toHaveClass("bg-success");
    expect(screen.queryByTestId("session-context-tasks-list")).toBeNull();

    const loading = screen.getByTestId("session-context-tasks-loading");
    expect(loading).toHaveAttribute("aria-busy", "true");
    expect(loading).toHaveAttribute("aria-label", "Steps");
    const skeletonRows = within(loading).getAllByRole("listitem");
    expect(skeletonRows).toHaveLength(3);
    const widths = ["84%", "66%", "73%"];
    skeletonRows.forEach((row, index) => {
      expect(row).not.toHaveClass("animate-pulse");
      const [circle, bar] = Array.from(row.children) as HTMLElement[];
      expect(circle).toHaveClass(
        "braid-skeleton",
        "size-3.5",
        "shrink-0",
        "rounded-full",
      );
      expect(circle).not.toHaveClass("bg-surface-muted");
      expect(bar).toHaveClass("braid-skeleton", "h-3", "rounded");
      expect(bar).toHaveStyle({ width: widths[index] });
    });
    const status = screen.getByRole("status");
    expect(status).toHaveTextContent("Reading steps…");
    const loadingRing = status.querySelector('[data-status-ring="loading"]');
    expect(loadingRing).not.toBeNull();
    expect(loadingRing).toHaveClass("text-accent");
    expect(loadingRing).toHaveAttribute("aria-hidden", "true");
    const spinner = loadingRing?.querySelector(".braid-status-spin");
    expect(spinner).not.toBeNull();
    expect(spinner?.tagName.toLowerCase()).toBe("span");
    expect(spinner).toHaveClass("braid-status-spin");
    expect(spinner?.querySelector("svg")).toHaveClass("braid-status-ring");

    const retry = vi.fn();
    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        todos={[
          { text: "One", status: "completed" },
          { text: "Two", status: "completed" },
          { text: "Three", status: "in_progress" },
          { text: "Four", status: "pending" },
        ]}
        stepsStale
        onRetrySteps={retry}
      />,
    );

    expect(screen.queryByTestId("session-context-tasks-loading")).toBeNull();
    expect(screen.queryByTestId("session-context-tasks-list")).not.toBeNull();
    expect(screen.getByTestId("session-context-tasks-count")).toHaveTextContent(
      "2/4",
    );
    const alert = screen.getByTestId("session-context-tasks-stale");
    expect(alert).toHaveAttribute("role", "alert");
    expect(alert).toHaveTextContent("Steps may be out of date.");
    const retryButton = screen.getByTestId("session-context-tasks-retry");
    expect(retryButton).toHaveTextContent("Retry");
    fireEvent.click(retryButton);
    expect(retry).toHaveBeenCalledTimes(1);

    const rows = Array.from(
      screen.getByTestId("session-context-tasks-list").children,
    ) as HTMLElement[];
    expect(rows).toHaveLength(4);
    const formerlyActive = rows[2] as HTMLElement;
    expect(formerlyActive).toHaveAttribute(
      "data-session-context-step-status",
      "unknown",
    );
    expect(
      within(formerlyActive).getByRole("img", { name: "unknown" }),
    ).toHaveAttribute("data-status-ring", "unknown");
    expect(within(formerlyActive).getByText("Three")).toHaveClass(
      "text-warning",
    );
    expect(screen.queryByRole("img", { name: "in progress" })).toBeNull();
    expect(
      screen
        .getByTestId("session-context-panel")
        .querySelector(".braid-status-spin"),
    ).toBeNull();
    expect(screen.getByTestId("session-context-tasks-progress")).toHaveStyle({
      width: "50%",
    });
  });

  it("stays hidden when empty and clears loading once the read settles", () => {
    const { rerender } = renderPanel();
    expect(screen.queryByTestId("session-context-tasks")).toBeNull();

    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        stepsLoading
      />,
    );
    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();

    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
      />,
    );
    expect(screen.queryByTestId("session-context-tasks")).toBeNull();
  });

  it("shows the stale strip without a cached list and offers retry", () => {
    const retry = vi.fn();
    const { rerender } = renderPanel({
      stepsStale: true,
      onRetrySteps: retry,
    });

    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
    expect(screen.getByTestId("session-context-tasks-count")).toHaveTextContent(
      "—/—",
    );
    const progress = screen.getByTestId("session-context-tasks-progress");
    expect(progress).toHaveStyle({ width: "0%" });
    expect(progress).not.toHaveClass("bg-success");
    const alert = screen.getByTestId("session-context-tasks-stale");
    expect(alert).toHaveAttribute("role", "alert");
    expect(alert).toHaveTextContent("Steps may be out of date.");
    expect(screen.queryByTestId("session-context-tasks-list")).toBeNull();
    const retryButton = screen.getByTestId("session-context-tasks-retry");
    expect(retryButton).toHaveTextContent("Retry");
    fireEvent.click(retryButton);
    expect(retry).toHaveBeenCalledTimes(1);

    rerender(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={() => {}}
        stepsStale
      />,
    );
    expect(
      screen.getByTestId("session-context-tasks-stale"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("session-context-tasks-retry")).toBeNull();
    expect(screen.queryByTestId("session-context-tasks-list")).toBeNull();
  });
});
