import { act, render, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MessageBubble } from "@/components/agentic/message-bubble";
import { Spinner } from "@/components/ui/spinner";
import { useUpdateCenter } from "@/features/host-status/useUpdateCenter";
import { makeHostDescriptor } from "./host-fixtures";

describe("Spinner", () => {
  it("animates a wrapper span around the default loader icon", () => {
    const { container } = render(<Spinner className="size-3.5 text-accent" />);
    const wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.tagName).toBe("SPAN");
    expect(wrapper).toHaveAttribute("aria-hidden", "true");
    expect(wrapper).toHaveClass(
      "inline-flex",
      "shrink-0",
      "animate-spin",
      "will-change-transform",
      "size-3.5",
      "text-accent",
    );
    const icon = wrapper.querySelector("svg");
    expect(icon).not.toBeNull();
    expect(icon).toHaveClass("lucide-loader-2", "size-full");
    expect(icon).toHaveAttribute("aria-hidden", "true");
  });

  it("renders the circle loader variant", () => {
    const { container } = render(<Spinner circle />);
    const wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper).toHaveClass("animate-spin", "will-change-transform");
    expect(wrapper.querySelector("svg")).toHaveClass("lucide-loader-circle");
  });

  it("turns a label into role img on the rotating wrapper", () => {
    const { container } = render(<Spinner label="in progress" />);
    const wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper.tagName).toBe("SPAN");
    expect(wrapper).toHaveAttribute("role", "img");
    expect(wrapper).toHaveAttribute("aria-label", "in progress");
    expect(wrapper).not.toHaveAttribute("aria-hidden");
    expect(wrapper).toHaveClass("animate-spin", "will-change-transform");
    expect(wrapper.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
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
