import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, render, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MessageBubble } from "@/components/agentic/message-bubble";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import { useUpdateCenter } from "@/features/host-status/useUpdateCenter";
import { makeHostDescriptor } from "./host-fixtures";

const indexCss = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8");

describe("Spinner", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("delegates to a rotating loading status ring with no loader icon", () => {
    vi.spyOn(performance, "now").mockReturnValue(120);
    const { container } = render(<Spinner className="size-3.5 text-accent" />);
    const wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.tagName).toBe("SPAN");
    expect(wrapper).toHaveAttribute("aria-hidden", "true");
    expect(wrapper).toHaveAttribute("data-status-ring", "loading");
    expect(wrapper).toHaveClass(
      "relative",
      "inline-flex",
      "shrink-0",
      "text-accent",
      "size-3.5",
    );
    expect(wrapper.style.width).toBe("14px");
    expect(wrapper.style.height).toBe("14px");
    const ring = wrapper.querySelector("span.braid-status-spin") as HTMLElement;
    expect(ring).not.toBeNull();
    expect(ring.querySelector("svg.braid-status-ring")).not.toBeNull();
    expect(ring).toHaveAttribute("aria-hidden", "true");
    expect(ring.style.animationDuration).toBe("900ms");
    expect(ring.style.animationDelay).toBe("-120ms");
    expect(wrapper.querySelector(".lucide-loader-2")).toBeNull();
    expect(wrapper.querySelector(".lucide-loader-circle")).toBeNull();
    const circle = wrapper.querySelector("circle");
    expect(circle).toHaveAttribute("stroke-dasharray", "245 115");
  });

  it("accepts the legacy circle prop without changing the ring", () => {
    const { container } = render(<Spinner circle />);
    const wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper).toHaveAttribute("data-status-ring", "loading");
    expect(wrapper.querySelector("span.braid-status-spin")).not.toBeNull();
    expect(wrapper.querySelector(".lucide-loader-circle")).toBeNull();
  });

  it("turns a label into role img on the rotating wrapper", () => {
    const { container } = render(<Spinner label="in progress" />);
    const wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.tagName).toBe("SPAN");
    expect(wrapper).toHaveAttribute("role", "img");
    expect(wrapper).toHaveAttribute("aria-label", "in progress");
    expect(wrapper).not.toHaveAttribute("aria-hidden");
    expect(wrapper).toHaveAttribute("data-status-ring", "loading");
    const ring = wrapper.querySelector("span.braid-status-spin");
    expect(ring).not.toBeNull();
    expect(ring?.querySelector("svg.braid-status-ring")).not.toBeNull();
    expect(ring).toHaveAttribute("aria-hidden", "true");
  });

  it("uses the md size by default and forwards explicit sizes", () => {
    const { container, rerender } = render(<Spinner />);
    let wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.style.width).toBe("14px");
    expect(wrapper.style.height).toBe("14px");

    rerender(<Spinner size="xs" />);
    wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.style.width).toBe("10px");

    rerender(<Spinner size="sm" />);
    wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.style.width).toBe("12px");

    rerender(<Spinner size="lg" />);
    wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.style.width).toBe("20px");
    expect(wrapper.style.height).toBe("20px");
  });

  it("keeps the spin and skeleton animation contracts in the stylesheet", () => {
    expect(indexCss).toContain("@keyframes braid-status-spin");
    expect(indexCss).toMatch(
      /\.braid-status-spin\s*\{[^}]*animation:\s*braid-status-spin 900ms linear infinite;/,
    );
    expect(indexCss).toMatch(
      /\.braid-status-spin\s*\{[^}]*transform-origin:\s*50% 50%;/,
    );
    expect(indexCss).toMatch(
      /\.braid-status-spin\s*\{[^}]*will-change:\s*transform;/,
    );
    expect(indexCss).toMatch(
      /\.braid-status-spin\s*\{[^}]*backface-visibility:\s*hidden;/,
    );
    expect(indexCss).toMatch(
      /@media \(prefers-reduced-motion: reduce\)\s*\{\s*\.braid-status-spin\s*\{[^}]*animation:\s*none;/,
    );
    expect(indexCss).toMatch(
      /\.braid-status-glyph-core > svg\s*\{[^}]*width:\s*54%;[^}]*height:\s*54%;[^}]*stroke-width:\s*3\.4;/,
    );
    expect(indexCss).toContain("@keyframes braid-skeleton-pulse");
    expect(indexCss).toMatch(
      /\.braid-skeleton\s*\{[^}]*background:\s*var\(--color-surface-muted\);[^}]*animation:\s*braid-skeleton-pulse 1800ms ease-in-out infinite;/,
    );
    expect(indexCss).toMatch(
      /@media \(prefers-reduced-motion: reduce\)\s*\{\s*\.braid-skeleton\s*\{[^}]*animation:\s*none;/,
    );
    expect(indexCss).not.toContain("braid-running-bar");
    expect(indexCss).not.toContain("braid-term-");
  });
});

describe("Skeleton", () => {
  it("renders an aria-hidden pulsing block and forwards overrides", () => {
    const { container } = render(<Skeleton className="h-3 w-24" />);
    const block = container.firstElementChild as HTMLElement;
    expect(block.tagName).toBe("SPAN");
    expect(block).toHaveAttribute("aria-hidden", "true");
    expect(block).toHaveClass("braid-skeleton", "block", "h-3", "w-24");

    const labeled = render(<Skeleton aria-hidden={false} />);
    const node = labeled.container.firstElementChild as HTMLElement;
    expect(node).toHaveAttribute("aria-hidden", "false");
  });
});

describe("useUpdateCenter polling", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("polls a running job every 500ms and keeps unchanged job state stable", async () => {
    vi.useFakeTimers();
    let statusCalls = 0;
    const runningJob = {
      job_id: "job-1",
      provider_id: "codex",
      status: "running" as const,
      output_tail: "",
      restart_advisory: null,
    };
    const client = {
      hostId: "local-host",
      submit: vi.fn(async (command: Record<string, unknown>) => {
        switch (command.method) {
          case "provider_update_check":
            return { providers: [] };
          case "provider_update_start":
            return { status: "accepted", job_id: "job-1" };
          case "provider_update_status":
            statusCalls += 1;
            if (statusCalls === 1) {
              return runningJob;
            }
            if (statusCalls === 2) {
              return { ...runningJob };
            }
            return { ...runningJob, status: "succeeded", output_tail: "ok" };
          default:
            return {};
        }
      }),
    };
    const { result } = renderHook(() =>
      useUpdateCenter(client, makeHostDescriptor()),
    );
    await act(async () => {});
    expect(result.current.checking).toBe(false);

    let startPromise: Promise<unknown> = Promise.resolve();
    act(() => {
      startPromise = result.current.startProviderUpdate({
        provider_id: "codex",
        installed_version: "1.0.0",
        latest_version: "2.0.0",
        availability: "available",
        command: "npm install -g @openai/codex",
        command_digest: "sha256:abc",
      });
    });
    await act(async () => {});
    expect(statusCalls).toBe(1);
    const firstJob = result.current.providerJob;
    expect(firstJob?.status).toBe("running");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(499);
    });
    expect(statusCalls).toBe(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(statusCalls).toBe(2);
    expect(result.current.providerJob).toBe(firstJob);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    await act(async () => {
      await startPromise;
    });
    expect(statusCalls).toBe(3);
    expect(result.current.providerJob?.status).toBe("succeeded");
    expect(result.current.runningProviderId).toBeNull();
  });
});

describe("MessageBubble waiting TTFT timer", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("updates only the TTFT label while waiting without remounting", () => {
    vi.useFakeTimers();
    vi.setSystemTime(10_000);
    const { container } = render(
      <MessageBubble
        author="assistant"
        text="streaming"
        startedAt={9_800}
        firstTokenAt={null}
        finishedAt={null}
        outputTokens={null}
        streaming
        showTokenSpeed
      />,
    );
    const article = container.querySelector("article");
    const label = document.querySelector('[data-testid="turn-ttft"]');
    const value = label?.lastElementChild;
    expect(label).toHaveTextContent("TTFT200ms");

    act(() => {
      vi.advanceTimersByTime(300);
    });

    const nextLabel = document.querySelector('[data-testid="turn-ttft"]');
    expect(nextLabel).toHaveTextContent("TTFT500ms");
    expect(container.querySelector("article")).toBe(article);
    expect(nextLabel?.lastElementChild).toBe(value);
  });
});
