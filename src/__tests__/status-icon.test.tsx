import { render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { StatusIcon } from "@/components/agentic/status-icon";

function parseTimeMs(value: string): number {
  const match = /^(-?[\d.]+)(ms|s)$/.exec(value.trim());
  if (!match) {
    throw new Error(`unexpected time value: ${value}`);
  }
  const amount = Number(match[1]);
  return match[2] === "s" ? amount * 1000 : amount;
}

function phaseAt(element: HTMLElement, mountedAt: number, at: number) {
  const duration = parseTimeMs(
    element.style.animationDuration ||
      getComputedStyle(element).animationDuration,
  );
  const delay = parseTimeMs(element.style.animationDelay);
  return (((at - mountedAt - delay) % duration) + duration) % duration;
}

describe("StatusIcon", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("keeps every spinning status ring on the same rotation phase", () => {
    let now = 100;
    vi.spyOn(performance, "now").mockImplementation(() => now);

    const first = render(<StatusIcon kind="running" />);
    const firstRing = first.container.querySelector(
      "[data-status-ring]",
    ) as HTMLElement;
    const firstMount = now;

    now = 550;
    const second = render(<StatusIcon kind="running" />);
    const secondRing = second.container.querySelector(
      "[data-status-ring]",
    ) as HTMLElement;
    const secondMount = now;

    now = 1030;
    const queued = render(<StatusIcon kind="queued" />);
    const queuedRing = queued.container.querySelector(
      "[data-status-ring]",
    ) as HTMLElement;
    const queuedMount = now;

    const durations = [firstRing, secondRing, queuedRing].map((ring) =>
      parseTimeMs(ring.style.animationDuration),
    );
    expect(new Set(durations)).toEqual(new Set([900]));
    for (const ring of [firstRing, secondRing, queuedRing]) {
      expect(ring).toHaveClass("animate-spin", "will-change-transform");
    }

    const at = 2000;
    const phases = [
      phaseAt(firstRing, firstMount, at),
      phaseAt(secondRing, secondMount, at),
      phaseAt(queuedRing, queuedMount, at),
    ];
    expect(new Set(phases).size).toBe(1);
    expect(phases[0]).toBe(at % 900);
  });

  it("leaves static status glyphs without spin timing styles", () => {
    const { container } = render(<StatusIcon kind="waiting" />);
    const ring = container.querySelector("[data-status-ring]") as HTMLElement;
    expect(ring.style.animationDuration).toBe("");
    expect(ring.style.animationDelay).toBe("");
    expect(ring).not.toHaveClass("animate-spin");
  });
});
