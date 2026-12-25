import { describe, expect, it } from "vitest";
import {
  boundedEntries,
  clampHeight,
  fallbackOrigin,
  MAX_POPOVER_ENTRIES,
  MAX_POPOVER_LABEL_CHARS,
  POPOVER_HEIGHT,
  POPOVER_MIN_HEIGHT,
  PopoverGeneration,
  popoverOrigin,
  type ScreenRect,
} from "../popover";
import type { PopoverEntry } from "../types";

function rect(x: number, y: number, width: number, height: number): ScreenRect {
  return { x, y, width, height };
}

function entry(hostId: string, threadId: string, title: string): PopoverEntry {
  return {
    hostId,
    threadId,
    projectId: "project-1",
    hostName: "studio",
    title,
    detail: "Bash: pnpm test",
  };
}

describe("approval popover model", () => {
  it("drops entries without identifiers", () => {
    const bounded = boundedEntries([
      entry("", "thread-1", "blank host"),
      entry("host-1", "  ", "blank thread"),
      entry("host-1", "thread-1", "usable"),
    ]);
    expect(bounded).toHaveLength(1);
    expect(bounded[0].title).toBe("usable");
    expect(bounded[0].projectId).toBe("project-1");
  });

  it("truncates to the budget and clamps labels by unicode scalars", () => {
    const many = Array.from({ length: MAX_POPOVER_ENTRIES + 4 }, (_, index) =>
      entry("host-1", `thread-${index}`, "title"),
    );
    const bounded = boundedEntries(many);
    expect(bounded).toHaveLength(MAX_POPOVER_ENTRIES);
    expect(bounded[MAX_POPOVER_ENTRIES - 1].threadId).toBe("thread-7");
    const long = "审".repeat(MAX_POPOVER_LABEL_CHARS + 10);
    const clamped = boundedEntries([entry("host-1", "thread-1", long)]);
    expect(Array.from(clamped[0].title)).toHaveLength(MAX_POPOVER_LABEL_CHARS);
    expect(clamped[0].title.endsWith("…")).toBe(true);
    expect(
      boundedEntries([entry("host-1", "thread-1", "Short title")])[0].title,
    ).toBe("Short title");
  });

  it("centers under the icon and stays inside screen edges", () => {
    const screen = rect(0, 0, 1920, 1080);
    expect(popoverOrigin(rect(1000, 0, 40, 24), screen, 360, 420, 6)).toEqual({
      x: 840,
      y: 30,
    });
    expect(popoverOrigin(rect(10, 0, 40, 24), screen, 360, 420, 6)).toEqual({
      x: 0,
      y: 30,
    });
    expect(popoverOrigin(rect(1900, 0, 40, 24), screen, 360, 420, 6)).toEqual({
      x: 1560,
      y: 30,
    });
    expect(
      popoverOrigin(rect(1000, 1040, 40, 24), screen, 360, 420, 6),
    ).toEqual({
      x: 840,
      y: 660,
    });
  });

  it("pins to the top-left when the screen is smaller than the popover", () => {
    expect(
      popoverOrigin(rect(0, 0, 40, 24), rect(-100, -50, 320, 300), 360, 420, 6),
    ).toEqual({ x: -100, y: -50 });
    expect(fallbackOrigin(rect(0, 0, 1920, 1080), 360, 420, 6)).toEqual({
      x: 1554,
      y: 6,
    });
  });

  it("retires older timers through its generation token", () => {
    const generation = new PopoverGeneration();
    const first = generation.begin();
    expect(generation.isCurrent(first)).toBe(true);
    const second = generation.begin();
    expect(generation.isCurrent(first)).toBe(false);
    expect(generation.isCurrent(second)).toBe(true);
  });

  it("clamps reported content heights", () => {
    expect(clampHeight(0)).toBe(POPOVER_MIN_HEIGHT);
    expect(clampHeight(200)).toBe(200);
    expect(clampHeight(Number.MAX_VALUE)).toBe(POPOVER_HEIGHT);
    expect(clampHeight(Number.NaN)).toBe(POPOVER_HEIGHT);
  });
});
