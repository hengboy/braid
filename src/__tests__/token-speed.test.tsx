import { act, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MessageBubble } from "@/components/agentic/message-bubble";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";
import {
  formatTps,
  formatTtft,
  summarizeSessionSpeed,
  turnTps,
  turnTtftMs,
} from "@/lib/token-speed";

vi.mock("@/platform", () => ({
  platformMode: "web",
  getPlatform: vi.fn(async () => ({
    saveTextFile: vi.fn(async () => "/tmp/reply.md"),
  })),
}));

describe("token speed calculations", () => {
  it("derives one turn's TTFT and TPS and formats them", () => {
    const turn = {
      status: "completed" as const,
      started_at: 1_000,
      first_token_at: 1_820,
      finished_at: 13_220,
      usage: {
        input_tokens: 100,
        output_tokens: 480,
        total_tokens: 580,
        cost_usd: null,
      },
    };
    expect(turnTtftMs(turn)).toBe(820);
    expect(turnTps(turn)).toBeCloseTo(480 / 11.4, 4);
    expect(formatTtft(820)).toBe("820ms");
    expect(formatTtft(1_460)).toBe("1.46s");
    expect(formatTps(480 / 11.4)).toBe("42.1 tok/s");
    expect(formatTtft(null)).toBe("—");
    expect(formatTps(null)).toBe("—");
  });

  it("summarizes completed sessions with median TTFT and weighted TPS", () => {
    const base = {
      usage: {
        input_tokens: 0,
        output_tokens: 100,
        total_tokens: 100,
        cost_usd: null,
      },
    };
    const summary = summarizeSessionSpeed([
      {
        ...base,
        status: "completed",
        started_at: 0,
        first_token_at: 400,
        finished_at: 2_400,
      },
      {
        ...base,
        status: "completed",
        started_at: 0,
        first_token_at: 900,
        finished_at: 3_900,
      },
      {
        ...base,
        status: "completed",
        started_at: 0,
        first_token_at: 1_400,
        finished_at: 5_400,
      },
      {
        ...base,
        status: "failed",
        started_at: 0,
        first_token_at: 10,
        finished_at: 20,
      },
    ]);
    expect(summary.ttftMs).toBe(900);
    expect(summary.tps).toBeCloseTo(300 / 9, 4);
  });

  it("ignores turns without usage or first-token time", () => {
    expect(
      summarizeSessionSpeed([
        {
          status: "completed",
          started_at: 0,
          first_token_at: null,
          finished_at: 2_000,
          usage: null,
        },
        {
          status: "cancelled",
          started_at: 0,
          first_token_at: 500,
          finished_at: 2_000,
          usage: {
            input_tokens: 0,
            output_tokens: 50,
            total_tokens: 50,
            cost_usd: null,
          },
        },
      ]),
    ).toEqual({ ttftMs: null, tps: null });
  });
});

describe("MessageBubble token speed action bar", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("always shows copy, download, time, TTFT and TPS in that order", () => {
    render(
      <MessageBubble
        author="assistant"
        text="hello"
        timestamp={1_700_000_000_000}
        startedAt={1_000}
        firstTokenAt={1_820}
        finishedAt={13_220}
        outputTokens={480}
        promptText="question"
        showTokenSpeed
      />,
    );
    const copy = screen.getByRole("button", { name: "Copy message" });
    const save = screen.getByRole("button", {
      name: "Save as Markdown file",
    });
    const time = document.querySelector("time");
    const ttft = screen.getByTestId("turn-ttft");
    const tps = screen.getByTestId("turn-tps");
    expect(time).not.toBeNull();
    expect(ttft).toHaveTextContent("TTFT820ms");
    expect(tps).toHaveTextContent("TPS42.1 tok/s");
    const row = ttft.parentElement as HTMLElement;
    expect(row.className).not.toContain("opacity-0");

    const nodes = [copy, save, time as Node, ttft, tps];
    for (let index = 0; index < nodes.length - 1; index += 1) {
      expect(
        nodes[index].compareDocumentPosition(nodes[index + 1]) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    }
    expect(within(row).getByText("TTFT")).toBeInTheDocument();
  });

  it("renders persisted turn TTFT and TPS on the final answer inside the timeline", () => {
    render(
      <VirtualTimeline
        turns={[
          {
            turn_id: "turn-1",
            thread_id: "thread-1",
            ordinal: 1,
            status: "completed",
            queue_position: null,
            steer_when_ready_turn_id: null,
            provider: "opencode",
            model: "claude-sonnet-4",
            reasoning_effort: "high",
            user_message: { text: "question", attachments: [] },
            usage: {
              input_tokens: 100,
              output_tokens: 480,
              total_tokens: 580,
              cost_usd: null,
            },
            error_code: null,
            created_at: 1_000,
            started_at: 1_000,
            finished_at: 13_220,
            first_token_at: 1_820,
            assistant_message: "Done.",
            reasoning_summary: null,
            assistant_blob_sha256: null,
            checkpoint_id: null,
            tool_calls: [],
            items: [],
            rolled_back_at: null,
            rolled_back_by_checkpoint_id: null,
          },
        ]}
      />,
    );
    expect(screen.getByTestId("turn-ttft")).toHaveTextContent("TTFT820ms");
    expect(screen.getByTestId("turn-tps")).toHaveTextContent("TPS42.1 tok/s");
  });

  it("shows an em dash when the turn has no speed data", () => {
    render(
      <MessageBubble
        author="assistant"
        text="hello"
        startedAt={1_000}
        firstTokenAt={null}
        finishedAt={2_000}
        outputTokens={null}
        showTokenSpeed
      />,
    );
    expect(screen.getByTestId("turn-ttft")).toHaveTextContent("TTFT—");
    expect(screen.getByTestId("turn-tps")).toHaveTextContent("TPS—");
  });

  it("counts up waiting time while a streaming turn has not produced a token", () => {
    vi.useFakeTimers();
    vi.setSystemTime(10_000);
    render(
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
    expect(screen.getByTestId("turn-ttft")).toHaveTextContent("TTFT200ms");
    act(() => {
      vi.advanceTimersByTime(300);
    });
    expect(screen.getByTestId("turn-ttft")).toHaveTextContent("TTFT500ms");
    expect(screen.getByTestId("turn-tps")).toHaveTextContent("TPS—");
  });
});
