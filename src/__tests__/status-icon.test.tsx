import { render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  StatusIcon,
  type StatusIconKind,
  type StatusIconSize,
} from "@/components/agentic/status-icon";

const SPINNING_KINDS: StatusIconKind[] = ["running", "loading", "queued"];
const STATIC_KINDS: StatusIconKind[] = [
  "waiting",
  "draft",
  "done",
  "idle",
  "failed",
  "conflict",
  "interrupted",
  "blocked",
  "unknown",
];
const TONE_CLASS: Record<StatusIconKind, string> = {
  running: "text-warning",
  loading: "text-accent",
  waiting: "text-warning",
  queued: "text-muted-foreground",
  draft: "text-muted-foreground",
  done: "text-success",
  idle: "text-success",
  failed: "text-danger",
  conflict: "text-danger",
  interrupted: "text-warning",
  blocked: "text-warning",
  unknown: "text-muted-foreground",
};
const CENTER_ICONS: Partial<Record<StatusIconKind, string>> = {
  done: "lucide-check",
  idle: "lucide-check",
  failed: "lucide-x",
  conflict: "lucide-git-merge",
  interrupted: "lucide-pause",
  blocked: "lucide-lock",
};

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
    const firstRoot = first.container.querySelector(
      "[data-status-ring]",
    ) as HTMLElement;
    const firstMountedAt = now;

    now = 550;
    const loading = render(<StatusIcon kind="loading" />);
    const loadingRoot = loading.container.querySelector(
      "[data-status-ring]",
    ) as HTMLElement;
    const loadingMountedAt = now;

    now = 1030;
    const queued = render(<StatusIcon kind="queued" />);
    const queuedRoot = queued.container.querySelector(
      "[data-status-ring]",
    ) as HTMLElement;
    const queuedMountedAt = now;

    const rings = [firstRoot, loadingRoot, queuedRoot].map((root) => {
      expect(root.style.animationDuration).toBe("");
      expect(root.style.animationDelay).toBe("");
      const ring = root.querySelector("span.braid-status-spin") as HTMLElement;
      expect(ring).not.toBeNull();
      expect(ring.querySelector("svg")).toHaveClass("braid-status-ring");
      expect(ring.style.animationDuration).toBe("900ms");
      expect(parseTimeMs(ring.style.animationDelay)).toBeLessThanOrEqual(0);
      return ring;
    });

    expect(firstRoot).toHaveAttribute("data-status-ring", "running");
    expect(loadingRoot).toHaveAttribute("data-status-ring", "loading");
    expect(queuedRoot).toHaveAttribute("data-status-ring", "queued");
    expect(firstRoot).toHaveClass(TONE_CLASS.running);
    expect(loadingRoot).toHaveClass(TONE_CLASS.loading);
    expect(queuedRoot).toHaveClass(TONE_CLASS.queued);

    const at = 2000;
    const phases = [
      phaseAt(rings[0], firstMountedAt, at),
      phaseAt(rings[1], loadingMountedAt, at),
      phaseAt(rings[2], queuedMountedAt, at),
    ];
    expect(new Set(phases).size).toBe(1);
    expect(phases[0]).toBe(at % 900);
  });

  it("uses an open 245 degree arc only for spinning kinds", () => {
    for (const kind of SPINNING_KINDS) {
      const { container, unmount } = render(<StatusIcon kind={kind} />);
      const root = container.querySelector("[data-status-ring]") as HTMLElement;
      expect(root).toHaveClass(TONE_CLASS[kind]);
      const ring = root.querySelector(".braid-status-spin");
      expect(ring).not.toBeNull();
      expect(ring?.tagName.toLowerCase()).toBe("span");
      expect(ring?.querySelector("svg")).not.toBeNull();
      const circle = root.querySelector("circle");
      expect(circle).toHaveAttribute("stroke-dasharray", "245 115");
      expect(circle).toHaveAttribute("stroke-linecap", "butt");
      expect(circle).toHaveAttribute("fill", "none");
      expect(circle).toHaveAttribute("stroke", "currentColor");
      unmount();
    }

    for (const kind of STATIC_KINDS) {
      const { container, unmount } = render(<StatusIcon kind={kind} />);
      const root = container.querySelector("[data-status-ring]") as HTMLElement;
      expect(root).toHaveClass(TONE_CLASS[kind]);
      const svg = root.querySelector("svg") as SVGElement;
      expect(svg).toHaveClass("braid-status-ring");
      expect(root.querySelector(".braid-status-spin")).toBeNull();
      expect(svg.style.animationDuration).toBe("");
      expect(svg.style.animationDelay).toBe("");
      const circle = root.querySelector("circle");
      expect(circle).not.toBeNull();
      const dash = circle?.getAttribute("stroke-dasharray");
      expect(dash).not.toBe("245 115");
      if (kind === "draft") {
        expect(dash).toBe("12 12");
      } else {
        expect(dash).toBeNull();
      }
      unmount();
    }
  });

  it("renders center symbols only for terminal and blocked kinds", () => {
    const glyphless: StatusIconKind[] = [
      ...SPINNING_KINDS,
      "waiting",
      "draft",
      "unknown",
    ];
    for (const kind of glyphless) {
      const { container, unmount } = render(<StatusIcon kind={kind} />);
      expect(container.querySelector(".braid-status-glyph-core")).toBeNull();
      expect(container.querySelectorAll("svg")).toHaveLength(1);
      unmount();
    }

    for (const [kind, iconClass] of Object.entries(CENTER_ICONS) as [
      StatusIconKind,
      string,
    ][]) {
      const { container, unmount } = render(<StatusIcon kind={kind} />);
      const core = container.querySelector(".braid-status-glyph-core");
      expect(core).not.toBeNull();
      expect(core).toHaveClass(
        "pointer-events-none",
        "absolute",
        "inset-0",
        "grid",
        "place-items-center",
      );
      const icon = core?.querySelector("svg");
      expect(icon).not.toBeNull();
      expect(icon).toHaveClass(iconClass);
      expect(icon).toHaveAttribute("aria-hidden", "true");
      unmount();
    }
  });

  it("hides decorative glyphs and exposes labeled glyphs as images", () => {
    const running = render(
      <StatusIcon kind="running" data-running-marker="" />,
    );
    const runningRoot = running.container.firstElementChild as HTMLElement;
    expect(runningRoot).toHaveAttribute("aria-hidden", "true");
    expect(runningRoot).not.toHaveAttribute("role");
    expect(runningRoot).toHaveAttribute("data-status-ring", "running");
    expect(runningRoot).toHaveAttribute("data-running-marker", "");

    const idle = render(<StatusIcon kind="idle" data-idle-mark="" />);
    const idleRoot = idle.container.firstElementChild as HTMLElement;
    expect(idleRoot).toHaveAttribute("data-status-ring", "idle");
    expect(idleRoot).toHaveAttribute("data-idle-mark", "");

    const labeled = render(<StatusIcon kind="done" label="Completed" />);
    const labeledRoot = labeled.container.firstElementChild as HTMLElement;
    expect(labeledRoot).toHaveAttribute("role", "img");
    expect(labeledRoot).toHaveAttribute("aria-label", "Completed");
    expect(labeledRoot).not.toHaveAttribute("aria-hidden");
    expect(labeledRoot).toHaveAttribute("data-status-ring", "done");
  });

  it("applies numeric geometry per size with sm as the default", () => {
    const sizes: [StatusIconSize, number, number][] = [
      ["xs", 10, 2.2],
      ["sm", 12, 2.4],
      ["md", 14, 2.6],
      ["lg", 20, 3.0],
    ];

    for (const [size, px, ringWidth] of sizes) {
      const { container, unmount } = render(
        <StatusIcon kind="waiting" size={size} />,
      );
      const root = container.firstElementChild as HTMLElement;
      expect(root.style.width).toBe(`${px}px`);
      expect(root.style.height).toBe(`${px}px`);
      const svg = root.querySelector("svg") as SVGElement;
      expect(svg).toHaveAttribute("width", String(px));
      expect(svg).toHaveAttribute("height", String(px));
      expect(svg).toHaveAttribute("viewBox", `0 0 ${px} ${px}`);
      const circle = svg.querySelector("circle") as SVGCircleElement;
      expect(Number(circle.getAttribute("cx"))).toBe(px / 2);
      expect(Number(circle.getAttribute("cy"))).toBe(px / 2);
      expect(Number(circle.getAttribute("r"))).toBeCloseTo(
        (px - ringWidth) / 2,
      );
      expect(Number(circle.getAttribute("stroke-width"))).toBeCloseTo(
        ringWidth,
      );
      unmount();
    }

    const defaultRender = render(<StatusIcon kind="waiting" />);
    const defaultRoot = defaultRender.container
      .firstElementChild as HTMLElement;
    expect(defaultRoot.style.width).toBe("12px");
    expect(defaultRoot.style.height).toBe("12px");
  });
});
