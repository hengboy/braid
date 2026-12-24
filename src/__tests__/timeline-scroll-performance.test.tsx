import type { Turn } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import * as turnSegments from "@/features/thread/turn-segments";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";

class IntersectionObserverStub implements IntersectionObserver {
  static instances: IntersectionObserverStub[] = [];
  readonly root: Element | Document | null;
  readonly rootMargin = "0px";
  readonly scrollMargin = "0px";
  readonly thresholds = [0];
  readonly observed = new Set<Element>();
  constructor(
    private readonly callback: IntersectionObserverCallback,
    options?: IntersectionObserverInit,
  ) {
    this.root = options?.root ?? null;
    IntersectionObserverStub.instances.push(this);
  }
  observe(target: Element): void {
    this.observed.add(target);
  }
  unobserve(target: Element): void {
    this.observed.delete(target);
  }
  disconnect(): void {
    this.observed.clear();
  }
  takeRecords(): IntersectionObserverEntry[] {
    return [];
  }
  /** Test seam: deliver synthetic intersection entries to this observer. */
  trigger(entries: Array<{ target: Element; isIntersecting: boolean }>): void {
    this.callback(
      entries.map(({ target, isIntersecting }) => ({
        target,
        isIntersecting,
        intersectionRatio: isIntersecting ? 1 : 0,
      })) as unknown as IntersectionObserverEntry[],
      this,
    );
  }
}

function installIntersectionObserverStub(): {
  instances: IntersectionObserverStub[];
  restore: () => void;
} {
  const key = "IntersectionObserver";
  const original = Object.getOwnPropertyDescriptor(globalThis, key);
  IntersectionObserverStub.instances = [];
  Object.defineProperty(globalThis, key, {
    configurable: true,
    writable: true,
    value: IntersectionObserverStub,
  });
  return {
    instances: IntersectionObserverStub.instances,
    restore: () => {
      IntersectionObserverStub.instances = [];
      if (original) {
        Object.defineProperty(globalThis, key, original);
      } else {
        Reflect.deleteProperty(globalThis, key);
      }
    },
  };
}

function spyGeometryReads(): { reads: Element[]; restore: () => void } {
  const original = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "getBoundingClientRect",
  );
  const base = HTMLElement.prototype.getBoundingClientRect;
  const reads: Element[] = [];
  Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
    configurable: true,
    writable: true,
    value(this: HTMLElement) {
      reads.push(this);
      return base.call(this);
    },
  });
  return {
    reads,
    restore: () => {
      if (original) {
        Object.defineProperty(
          HTMLElement.prototype,
          "getBoundingClientRect",
          original,
        );
      } else {
        Reflect.deleteProperty(HTMLElement.prototype, "getBoundingClientRect");
      }
    },
  };
}

function turnFixture(overrides: Partial<Turn> = {}): Turn {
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
    user_message: { text: "prompt 0", attachments: [] },
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
    ...overrides,
  };
}

function twoTurnTimeline() {
  return [
    turnFixture({
      turn_id: "turn-1",
      user_message: { text: "first prompt", attachments: [] },
    }),
    turnFixture({
      turn_id: "turn-2",
      ordinal: 2,
      created_at: 2,
      user_message: { text: "second prompt", attachments: [] },
    }),
  ];
}

describe("timeline scroll performance", () => {
  it("observes prompt nodes and drives rail state from intersection entries without scroll geometry reads", async () => {
    const stub = installIntersectionObserverStub();
    const geometry = spyGeometryReads();
    try {
      render(<VirtualTimeline turns={twoTurnTimeline()} />);
      const rail = await screen.findByRole("navigation", {
        name: /user message history/i,
      });
      const scroller = screen.getByTestId("virtual-timeline-scroll");
      const observer = stub.instances.find(
        (instance) => instance.root === scroller,
      );
      expect(
        observer,
        "the rail observes with the scroller as root",
      ).toBeDefined();
      const prompts = Array.from(
        scroller.querySelectorAll("[data-prompt-turn-id]"),
      );
      expect(prompts).toHaveLength(2);
      for (const prompt of prompts) {
        expect(observer?.observed.has(prompt)).toBe(true);
      }

      const dots = within(rail).getAllByRole("button", {
        name: /jump to message/i,
      });
      expect(dots[0]).toHaveAttribute("data-muted", "true");
      expect(dots[1]).toHaveAttribute("data-muted", "true");

      geometry.reads.length = 0;
      act(() => {
        observer?.trigger([
          { target: prompts[0] as Element, isIntersecting: true },
          { target: prompts[1] as Element, isIntersecting: false },
        ]);
      });
      await waitFor(() =>
        expect(dots[0]).toHaveAttribute("data-active", "true"),
      );
      expect(dots[1]).toHaveAttribute("data-muted", "true");
      expect(
        geometry.reads.filter(
          (element) =>
            element === scroller || element.hasAttribute("data-prompt-turn-id"),
        ),
        "intersection updates read no scroller or prompt geometry",
      ).toHaveLength(0);

      geometry.reads.length = 0;
      await act(async () => {
        fireEvent.scroll(scroller);
      });
      expect(
        geometry.reads,
        "scrolling the timeline performs no rail geometry reads",
      ).toHaveLength(0);
    } finally {
      geometry.restore();
      stub.restore();
    }
  });

  it("reuses persisted turn segments across rerenders and hot text deltas", async () => {
    const buildSpy = vi.spyOn(turnSegments, "buildPersistedTurnSegments");
    try {
      const turns = [
        turnFixture({
          turn_id: "turn-1",
          assistant_message: "persisted reply one",
          user_message: { text: "first prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "turn-2",
          ordinal: 2,
          created_at: 2,
          assistant_message: "persisted reply two",
          user_message: { text: "second prompt", attachments: [] },
        }),
      ];
      const hot = {
        turn_id: "live-turn",
        delta_seq: 1,
        base_seq: 0,
        text: "first delta",
        reasoning: "",
        active_tools: [],
        approx_bytes: 11,
        overflow_blob_sha256: null,
        overflow_truncated: false,
      };
      const view = render(<VirtualTimeline turns={turns} hot={hot} />);
      expect(await screen.findByText("persisted reply one")).toBeTruthy();
      expect(screen.getByText("persisted reply two")).toBeTruthy();
      const initialCalls = buildSpy.mock.calls.length;
      expect(initialCalls).toBeGreaterThanOrEqual(2);

      // A streaming text delta and a scroll-to-bottom request re-render the
      // timeline without changing committed turns: cached segments must hold.
      view.rerender(
        <VirtualTimeline
          turns={turns}
          hot={{ ...hot, delta_seq: 2, text: "second delta" }}
          scrollToBottomRequest={1}
        />,
      );
      expect(await screen.findByText("second delta")).toBeTruthy();
      expect(buildSpy.mock.calls).toHaveLength(initialCalls);

      // Changing committed turns invalidates the per-turn cache.
      view.rerender(
        <VirtualTimeline
          turns={[
            ...turns,
            turnFixture({
              turn_id: "turn-3",
              ordinal: 3,
              created_at: 3,
              assistant_message: "persisted reply three",
              user_message: { text: "third prompt", attachments: [] },
            }),
          ]}
        />,
      );
      expect(await screen.findByText("persisted reply three")).toBeTruthy();
      expect(buildSpy.mock.calls.length).toBeGreaterThan(initialCalls);
    } finally {
      buildSpy.mockRestore();
    }
  });

  it("unobserves unmounted prompt nodes and prunes their visible state", async () => {
    const stub = installIntersectionObserverStub();
    try {
      render(<VirtualTimeline turns={twoTurnTimeline()} />);
      const rail = await screen.findByRole("navigation", {
        name: /user message history/i,
      });
      const scroller = screen.getByTestId("virtual-timeline-scroll");
      const observer = stub.instances.find(
        (instance) => instance.root === scroller,
      );
      const prompts = Array.from(
        scroller.querySelectorAll("[data-prompt-turn-id]"),
      );
      const dots = within(rail).getAllByRole("button", {
        name: /jump to message/i,
      });

      act(() => {
        observer?.trigger([
          { target: prompts[1] as Element, isIntersecting: true },
        ]);
      });
      await waitFor(() =>
        expect(dots[1]).toHaveAttribute("data-active", "true"),
      );

      act(() => {
        prompts[1]?.remove();
      });
      await waitFor(() =>
        expect(observer?.observed.has(prompts[1] as Element)).toBe(false),
      );
      await waitFor(() =>
        expect(dots[1]).toHaveAttribute("data-muted", "true"),
      );
    } finally {
      stub.restore();
    }
  });
});
