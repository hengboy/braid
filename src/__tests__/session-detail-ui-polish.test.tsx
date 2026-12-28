import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type {
  SubagentItem,
  SubagentSummary,
  Turn,
  TurnHotSnapshot,
  TurnItem,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { SubagentPanel } from "@/features/thread/SubagentPanel";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";

function rawSource(module: Record<string, string>): string {
  return Object.values(module)[0] ?? "";
}

const sources = {
  timeline: rawSource(
    import.meta.glob("../features/thread/VirtualTimeline.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>,
  ),
  subagent: rawSource(
    import.meta.glob("../features/thread/SubagentPanel.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>,
  ),
  buttons: rawSource(
    import.meta.glob("../features/thread/TimelineScrollButtons.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>,
  ),
  bubble: rawSource(
    import.meta.glob("../components/agentic/message-bubble.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>,
  ),
  diff: rawSource(
    import.meta.glob("../features/review/DiffViewer.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>,
  ),
  commitControl: rawSource(
    import.meta.glob("../features/review/ReviewCommitControl.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>,
  ),
  css: readFileSync(resolve(process.cwd(), "src/index.css"), "utf8"),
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
    user_message: { text: "Implement the timeline", attachments: [] },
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
    title: "Check the layout",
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
    item_count: 1,
    last_sequence: 1,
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
    text: "child reply",
    text_truncated: false,
    blob_sha256: null,
    created_at: 1_700_000_003_000,
    ...overrides,
  };
}

function stubScrollable(scroller: HTMLElement, initialTop = 500) {
  let top = initialTop;
  Object.defineProperty(scroller, "scrollHeight", {
    configurable: true,
    get: () => 2000,
  });
  Object.defineProperty(scroller, "clientHeight", {
    configurable: true,
    get: () => 400,
  });
  Object.defineProperty(scroller, "scrollTop", {
    configurable: true,
    get: () => top,
    set: (value: number) => {
      top = value;
    },
  });
  return {
    setTop: (value: number) => {
      top = value;
    },
  };
}

function rawTake(selector: string): HTMLElement {
  const element = document.querySelector(selector);
  if (!(element instanceof HTMLElement)) {
    throw new Error(`Missing element: ${selector}`);
  }
  return element;
}

function stubPromptGeometry(viewportHeight = 120) {
  const original = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "getBoundingClientRect",
  );
  const rect = (top: number, height: number) =>
    ({
      top,
      bottom: top + height,
      height,
      left: 0,
      right: 0,
      width: 0,
      x: 0,
      y: top,
      toJSON: () => ({}),
    }) as DOMRect;
  Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
    configurable: true,
    writable: true,
    value(this: HTMLElement) {
      if (this.getAttribute("data-testid") === "virtual-timeline-scroll") {
        return rect(0, viewportHeight);
      }
      if (!this.hasAttribute("data-prompt-turn-id")) {
        return rect(0, 0);
      }
      const row = this.closest("[data-index]");
      const rowIndex = Number(row?.getAttribute("data-index") ?? 0);
      const scroller = this.closest(
        '[data-testid="virtual-timeline-scroll"]',
      ) as HTMLElement | null;
      return rect(rowIndex * 120 - (scroller?.scrollTop ?? 0), 32);
    },
  });
  return () => {
    if (original) {
      Object.defineProperty(
        HTMLElement.prototype,
        "getBoundingClientRect",
        original,
      );
    }
  };
}

describe("session detail UI polish", () => {
  it("floats icon-only scroll buttons over the message viewport and follows scroll edges", async () => {
    const turns = Array.from({ length: 20 }, (_, index) =>
      makeTurn({
        turn_id: `turn-${index}`,
        ordinal: index + 1,
        user_message: { text: `prompt ${index}`, attachments: [] },
      }),
    );
    render(<VirtualTimeline turns={turns} />);
    const scroller = screen.getByTestId("virtual-timeline-scroll");
    const scroll = stubScrollable(scroller, 500);
    const top = rawTake('[data-scroll-edge="top"]') as HTMLButtonElement;
    const bottom = rawTake('[data-scroll-edge="bottom"]') as HTMLButtonElement;
    expect(top).toHaveAttribute("aria-label", "Scroll to top");
    expect(top).toHaveAttribute("title", "Scroll to top");
    expect(top.className).toContain("size-[30px]");
    expect(top.className).toContain("rounded-full");
    expect(top.className).toContain("top-2.5");
    expect(top.className).toContain("left-1/2");
    expect(top.className).toContain("-translate-x-1/2");
    expect(top.className).toContain("z-20");
    expect(top.querySelector(".lucide-arrow-up-to-line")).not.toBeNull();
    expect(bottom).toHaveAttribute("aria-label", "Scroll to bottom");
    expect(bottom).toHaveAttribute("title", "Scroll to bottom");
    expect(bottom.className).toContain("bottom-2.5");
    expect(bottom.querySelector(".lucide-arrow-down-to-line")).not.toBeNull();

    act(() => {
      fireEvent.scroll(scroller);
    });
    await waitFor(() => expect(top).toHaveAttribute("data-hidden", "false"));
    expect(bottom).toHaveAttribute("data-hidden", "false");

    act(() => {
      scroll.setTop(0);
      fireEvent.scroll(scroller);
    });
    await waitFor(() => expect(top).toHaveAttribute("data-hidden", "true"));
    expect(top).toHaveClass("pointer-events-none", "opacity-0");
    expect(bottom).toHaveAttribute("data-hidden", "false");

    act(() => {
      scroll.setTop(1600);
      fireEvent.scroll(scroller);
    });
    await waitFor(() => expect(bottom).toHaveAttribute("data-hidden", "true"));
    expect(top).toHaveAttribute("data-hidden", "false");

    Object.defineProperty(scroller, "scrollHeight", {
      configurable: true,
      get: () => 400,
    });
    act(() => {
      fireEvent.scroll(scroller);
    });
    await waitFor(() => {
      expect(top).toHaveAttribute("data-hidden", "true");
      expect(bottom).toHaveAttribute("data-hidden", "true");
    });
  });
  it("delegates scroll buttons to the virtualizer in both panes", async () => {
    const user = userEvent.setup();
    const calls: ScrollToOptions[] = [];
    const original = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "scrollTo",
    );
    Object.defineProperty(HTMLElement.prototype, "scrollTo", {
      configurable: true,
      writable: true,
      value(this: HTMLElement, options?: ScrollToOptions) {
        calls.push(options ?? {});
        if (typeof options?.top === "number") {
          this.scrollTop = options.top;
        }
      },
    });
    try {
      const main = render(
        <VirtualTimeline
          turns={Array.from({ length: 16 }, (_, index) =>
            makeTurn({
              turn_id: `turn-${index}`,
              ordinal: index + 1,
              user_message: { text: `prompt ${index}`, attachments: [] },
            }),
          )}
        />,
      );
      const scroller = screen.getByTestId("virtual-timeline-scroll");
      const scroll = stubScrollable(scroller, 500);
      act(() => {
        fireEvent.scroll(scroller);
      });
      const top = rawTake('[data-scroll-edge="top"]') as HTMLButtonElement;
      const bottom = rawTake(
        '[data-scroll-edge="bottom"]',
      ) as HTMLButtonElement;
      await waitFor(() => expect(top).toHaveAttribute("data-hidden", "false"));
      calls.length = 0;
      await user.click(top);
      await waitFor(() => expect(calls.length).toBeGreaterThan(0));
      expect(calls.at(-1)?.top).toBe(0);
      expect(calls.at(-1)?.behavior).toBe("smooth");

      scroll.setTop(500);
      act(() => {
        fireEvent.scroll(scroller);
      });
      await waitFor(() =>
        expect(bottom).toHaveAttribute("data-hidden", "false"),
      );
      calls.length = 0;
      await user.click(bottom);
      await waitFor(() => expect(calls.length).toBeGreaterThan(0));
      expect(typeof calls.at(-1)?.top).toBe("number");
      expect(calls.at(-1)?.behavior).toBe("smooth");
      main.unmount();

      const items = Array.from({ length: 12 }, (_, index) =>
        makeItem({
          item_id: `item-${index}`,
          ordinal: index,
          sequence: index + 1,
          text: `child ${index}`,
        }),
      );
      const subagent = render(
        <SubagentPanel
          threadId="thread-1"
          subagentId="sa-1"
          run={makeSubagent({
            item_count: items.length,
            last_sequence: items.length,
          })}
          items={items}
          approvals={[]}
        />,
      );
      const childScroller = screen.getByTestId("virtual-timeline-scroll");
      stubScrollable(childScroller, 500);
      act(() => {
        fireEvent.scroll(childScroller);
      });
      await waitFor(() =>
        expect(
          screen.getByRole("button", { name: "Scroll to top" }),
        ).toBeInTheDocument(),
      );
      expect(
        screen.getByRole("button", { name: "Scroll to bottom" }),
      ).toBeInTheDocument();
      subagent.unmount();
    } finally {
      if (original) {
        Object.defineProperty(HTMLElement.prototype, "scrollTo", original);
      } else {
        Reflect.deleteProperty(HTMLElement.prototype, "scrollTo");
      }
    }
  });

  it("forwards wheel gestures over the rail and floating scroll buttons into the timeline", async () => {
    render(
      <VirtualTimeline
        turns={[
          makeTurn({
            turn_id: "wheel-1",
            user_message: { text: "first prompt", attachments: [] },
          }),
          makeTurn({
            turn_id: "wheel-2",
            ordinal: 2,
            user_message: { text: "second prompt", attachments: [] },
          }),
        ]}
      />,
    );
    const scroller = screen.getByTestId("virtual-timeline-scroll");
    stubScrollable(scroller, 500);
    const wheelCalls: ScrollToOptions[] = [];
    Object.defineProperty(scroller, "scrollBy", {
      configurable: true,
      value: (options?: ScrollToOptions) => {
        wheelCalls.push(options ?? {});
      },
    });
    act(() => {
      fireEvent.scroll(scroller);
    });
    const top = rawTake('[data-scroll-edge="top"]') as HTMLButtonElement;
    const bottom = rawTake('[data-scroll-edge="bottom"]') as HTMLButtonElement;
    await waitFor(() => expect(top).toHaveAttribute("data-hidden", "false"));
    const rail = await screen.findByRole("navigation", {
      name: /user message history/i,
    });

    fireEvent.wheel(top, { deltaY: 90 });
    expect(wheelCalls.at(-1)).toEqual({ top: 90 });
    fireEvent.wheel(bottom, { deltaY: -45 });
    expect(wheelCalls.at(-1)).toEqual({ top: -45 });
    fireEvent.wheel(rail, { deltaY: 120 });
    expect(wheelCalls.at(-1)).toEqual({ top: 120 });
    fireEvent.wheel(top, { deltaY: 2, deltaMode: 1 });
    expect(wheelCalls.at(-1)).toEqual({ top: 32 });
  });

  it("routes scroll controls through the virtualizer without direct scrollTop writes", () => {
    expect(sources.timeline).toContain("TimelineScrollButtons");
    expect(sources.subagent).toContain("TimelineScrollButtons");
    expect(sources.timeline).toMatch(
      /virtualizer\.scrollToIndex\(0,\s*\{\s*align:\s*"start",\s*behavior:\s*"smooth",?\s*\}\)/,
    );
    expect(sources.subagent).toMatch(
      /virtualizer\.scrollToIndex\(0,\s*\{\s*align:\s*"start",\s*behavior:\s*"smooth",?\s*\}\)/,
    );
    expect(sources.timeline).toMatch(
      /virtualizer\.scrollToEnd\(\{\s*behavior:\s*"smooth"\s*\}\)/,
    );
    expect(sources.subagent).toMatch(
      /virtualizer\.scrollToEnd\(\{\s*behavior:\s*"smooth"\s*\}\)/,
    );
    expect(sources.buttons).toContain("ResizeObserver");
    expect(sources.buttons).toContain("requestAnimationFrame");
    for (const source of [
      sources.timeline,
      sources.subagent,
      sources.buttons,
    ]) {
      expect(source).not.toMatch(/\.scrollTop\s*=/);
    }
  });

  it("renders the shared Brain thought icon in main and subagent views with a live accent pulse", () => {
    const reasoningItem: TurnItem = {
      item_id: "reason-1",
      ordinal: 0,
      kind: "reasoning",
      text: "Inspecting the timeline layout.",
      created_at: 1_700_000_001_000,
    };
    const completed = render(
      <VirtualTimeline turns={[makeTurn({ items: [reasoningItem] })]} />,
    );
    expect(completed.container.querySelectorAll(".lucide-brain")).toHaveLength(
      1,
    );
    expect(completed.container.querySelector(".lucide-lightbulb")).toBeNull();
    expect(
      completed.container.querySelector(".braid-thought-live-icon"),
    ).toBeNull();
    completed.unmount();

    const hot: TurnHotSnapshot = {
      turn_id: "turn-live",
      delta_seq: 1,
      base_seq: 0,
      text: "",
      reasoning: "Live reasoning preview.",
      active_tools: [],
      items: [],
      approx_bytes: 12,
      overflow_blob_sha256: null,
      overflow_truncated: false,
    };
    const live = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            turn_id: "turn-live",
            status: "running",
            assistant_message: null,
            items: [],
          }),
        ]}
        hot={hot}
      />,
    );
    const liveThought = live.container.querySelector(
      "details[data-work-reasoning]",
    );
    expect(liveThought?.querySelector(".lucide-brain")).not.toBeNull();
    const liveIcon = liveThought?.querySelector(".braid-thought-live-icon");
    expect(liveIcon).not.toBeNull();
    expect(liveIcon).toHaveClass("text-accent");
    live.unmount();

    const child = render(
      <SubagentPanel
        threadId="thread-1"
        subagentId="sa-1"
        run={makeSubagent({ status: "running" })}
        items={[
          makeItem({
            item_id: "r-1",
            ordinal: 0,
            sequence: 1,
            kind: "reasoning",
            text: "Checking child reasoning.",
          }),
        ]}
        approvals={[]}
      />,
    );
    const childThought = child.container.querySelector(
      "details[data-work-reasoning]",
    );
    expect(childThought?.querySelector(".lucide-brain")).not.toBeNull();
    expect(childThought?.querySelector(".lucide-lightbulb")).toBeNull();
    const childLive = childThought?.querySelector(".braid-thought-live-icon");
    expect(childLive).not.toBeNull();
    expect(childLive).toHaveClass("text-accent");
  });

  it("removes timeline checkpoint restore while retaining review drawer restore controls", async () => {
    expect(sources.timeline).not.toMatch(
      /Restore checkpoint|pendingRestore|asCheckpointRestoreResult|fileRestoreAvailable|data-turn-actions|workspaceExclusive/,
    );
    expect(sources.bubble).not.toContain("checkpointId");
    expect(sources.bubble).not.toContain("onRestoreCheckpoint");
    expect(sources.diff).not.toContain('aria-label={t("Checkpoint")}');
    expect(sources.diff).not.toContain('t("Checkpoint")');
    expect(sources.diff).toContain("ReviewCommitControl");
    expect(sources.commitControl).toContain('t("Commit changes")');
    expect(sources.commitControl).toContain('t("Push")');
    expect(sources.diff).toContain("Restore conversation only");
    expect(sources.diff).toContain("Undo");

    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            checkpoint_id: "cp-1",
            user_message: { text: "checkpoint prompt", attachments: [] },
          }),
        ]}
      />,
    );
    expect(await screen.findByText("checkpoint prompt")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /restore checkpoint/i }),
    ).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(container.querySelector("[data-turn-actions]")).toBeNull();
  });

  it("styles the rail with GPU clip-path ticks, proximity wave and reduced motion", () => {
    expect(sources.css).toContain(
      "clip-path: inset(0.5px 14px 0.5px 0 round 999px)",
    );
    expect(sources.css).toContain(
      "clip-path: inset(0px 4px 0px 0 round 999px)",
    );
    expect(sources.css).toContain(
      "clip-path: inset(0px 0px 0px 0 round 999px)",
    );
    expect(sources.css).toContain(":has(");
    expect(sources.css).toContain("cubic-bezier(0.22, 1.18, 0.36, 1)");
    expect(sources.css).toContain("mask-image: linear-gradient");
    expect(sources.css).toContain("braid-thought-breathe");
    expect(sources.css).toContain("prefers-reduced-motion: reduce");
  });

  it("renders capsule ticks and syncs the preview badge with the live active state", async () => {
    const user = userEvent.setup();
    const restore = stubPromptGeometry(120);
    try {
      const turns = [
        makeTurn({
          turn_id: "rail-1",
          created_at: 1_700_000_000_000,
          assistant_message: "first reply",
          user_message: { text: "first prompt", attachments: ["att-1"] },
        }),
        makeTurn({
          turn_id: "rail-2",
          ordinal: 2,
          created_at: 1_700_000_100_000,
          assistant_message: "second reply",
          user_message: { text: "second prompt", attachments: [] },
        }),
      ];
      render(<VirtualTimeline turns={turns} />);
      const rail = await screen.findByRole("navigation", {
        name: /user message history/i,
      });
      expect(rail).toHaveClass("history-rail", "w-8", "shrink-0");
      expect(rail.querySelector(".history-rail-inner")).not.toBeNull();
      const dots = within(rail).getAllByRole("button", {
        name: /jump to message/i,
      });
      expect(dots).toHaveLength(2);
      expect(dots[0]).toHaveClass("rail-dot-btn");
      expect(dots[0]?.querySelector(".rail-indicator")).not.toBeNull();
      expect(dots[0]).toHaveAttribute("data-active", "true");
      expect(dots[1]).toHaveAttribute("data-muted", "true");

      await user.hover(dots[0] as HTMLElement);
      const popup = await waitFor(
        () => {
          const element = document.querySelector(
            "[data-preview-card-popup]",
          ) as HTMLElement | null;
          expect(element).not.toBeNull();
          return element as HTMLElement;
        },
        { timeout: 2000 },
      );
      expect(popup.textContent).toContain("#01");
      expect(popup.textContent).toContain("1 attachment");
      expect(popup.textContent).not.toContain("User message");
      expect(popup.querySelector(".lucide-paperclip")).not.toBeNull();
      expect(popup.querySelector(".text-2xs")).not.toBeNull();
      expect(popup.innerHTML).not.toContain("text-[11px]");
      expect(within(popup).getByText("first prompt")).toHaveClass(
        "font-medium",
      );
      expect(within(popup).getByText("first reply")).toHaveClass(
        "border-l-2",
        "border-border-strong/75",
      );
      const activeBadge = popup.querySelector("[data-preview-index]");
      expect(activeBadge).toHaveClass("bg-accent/18", "text-accent");

      const scroller = screen.getByTestId("virtual-timeline-scroll");
      await act(async () => {
        scroller.scrollTop = 120;
        fireEvent.scroll(scroller);
      });
      await waitFor(() => {
        const badge = document.querySelector("[data-preview-index]");
        expect(badge).not.toBeNull();
        expect(badge).toHaveClass("bg-surface-muted", "text-muted-foreground");
        expect(badge).not.toHaveClass("bg-accent/18");
      });

      await user.hover(dots[1] as HTMLElement);
      await waitFor(() => {
        const next = document.querySelector(
          "[data-preview-card-popup]",
        ) as HTMLElement | null;
        expect(next?.textContent).toContain("#02");
        expect(next?.querySelector("[data-preview-index]")).toHaveClass(
          "bg-accent/18",
          "text-accent",
        );
      });
    } finally {
      restore();
    }
  });
});
