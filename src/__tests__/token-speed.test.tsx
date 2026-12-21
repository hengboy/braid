import { act, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MessageBubble } from "@/components/agentic/message-bubble";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";
import { formatTps, formatTtft, turnTps, turnTtftMs } from "@/lib/token-speed";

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
      items: [
        {
          item_id: "turn-1:item:0",
          ordinal: 0,
          kind: "reasoning" as const,
          created_at: 2_000,
          finished_at: 3_000,
        },
        {
          item_id: "turn-1:item:1",
          ordinal: 1,
          kind: "tool_call" as const,
          created_at: 3_000,
          finished_at: 9_000,
        },
        {
          item_id: "turn-1:item:2",
          ordinal: 2,
          kind: "assistant_text" as const,
          created_at: 9_500,
          finished_at: 11_500,
        },
      ],
    };
    expect(turnTtftMs(turn)).toBe(820);
    expect(turnTps(turn)).toBeCloseTo(160, 4);
    expect(formatTtft(820)).toBe("820ms");
    expect(formatTtft(1_460)).toBe("1.46s");
    expect(formatTps(160)).toBe("160.0 tok/s");
    expect(formatTtft(null)).toBe("—");
    expect(formatTps(null)).toBe("—");
  });

  it("divides output tokens by streamed generation time across provider requests", () => {
    const turn = {
      status: "completed" as const,
      started_at: 1_000,
      first_token_at: 2_000,
      finished_at: 62_000,
      usage: {
        input_tokens: 100,
        output_tokens: 900,
        total_tokens: 1_000,
        cost_usd: null,
      },
      items: [
        {
          item_id: "turn-1:item:0",
          ordinal: 0,
          kind: "reasoning" as const,
          created_at: 2_000,
          finished_at: 3_000,
        },
        {
          item_id: "turn-1:item:1",
          ordinal: 1,
          kind: "tool_call" as const,
          created_at: 3_000,
          finished_at: 30_000,
        },
        {
          item_id: "turn-1:item:2",
          ordinal: 2,
          kind: "assistant_text" as const,
          created_at: 30_000,
          finished_at: 32_000,
        },
        {
          item_id: "turn-1:item:3",
          ordinal: 3,
          kind: "reasoning" as const,
          created_at: 40_000,
          finished_at: 45_000,
        },
        {
          item_id: "turn-1:item:4",
          ordinal: 4,
          kind: "tool_call" as const,
          created_at: 45_000,
          finished_at: 60_000,
        },
        {
          item_id: "turn-1:item:5",
          ordinal: 5,
          kind: "assistant_text" as const,
          created_at: 60_000,
          finished_at: 61_000,
        },
      ],
    };
    // 9s of streamed reasoning and answer time, not the 61s whole turn.
    expect(turnTps(turn)).toBeCloseTo(100, 4);
  });

  it("prefers provider-reported generation time over item-derived windows", () => {
    const turn = {
      status: "completed" as const,
      started_at: 1_785_112_221,
      first_token_at: 1_785_112_862,
      finished_at: 1_785_148_484,
      usage: {
        input_tokens: 87_055,
        output_tokens: 1_720,
        total_tokens: 88_775,
        cost_usd: 0,
        generation_ms: 12_981,
      },
      items: [],
    };
    // Real turn 01a29621: 7 requests summing 1720 tokens over 12.981s of
    // generation time. The AI gateway's weighted per-request TPS was 132.5.
    expect(turnTps(turn)).toBeCloseTo(132.5, 1);
    expect(formatTps(turnTps(turn))).toBe("132.5 tok/s");
  });

  it("merges overlapping streamed segments so concurrent timestamps are counted once", () => {
    const turn = {
      started_at: 1_000,
      first_token_at: 2_000,
      finished_at: 10_000,
      usage: {
        input_tokens: 100,
        output_tokens: 400,
        total_tokens: 500,
        cost_usd: null,
      },
      items: [
        {
          item_id: "turn-1:item:0",
          ordinal: 0,
          kind: "reasoning" as const,
          created_at: 2_000,
          finished_at: 4_000,
        },
        {
          item_id: "turn-1:item:1",
          ordinal: 1,
          kind: "assistant_text" as const,
          created_at: 3_000,
          finished_at: 6_000,
        },
      ],
    };
    // Union is 2s..6s = 4s, so 400 / 4s = 100 tok/s.
    expect(turnTps(turn)).toBeCloseTo(100, 4);
  });

  it("falls back to the generation window, then the whole turn, when items are unavailable", () => {
    const usage = {
      input_tokens: 100,
      output_tokens: 400,
      total_tokens: 500,
      cost_usd: null,
    };
    expect(
      turnTps({
        started_at: 1_000,
        first_token_at: 7_000,
        finished_at: 11_000,
        usage,
      }),
    ).toBeCloseTo(100, 4);
    expect(
      turnTps({
        started_at: 1_000,
        first_token_at: null,
        finished_at: 11_000,
        usage,
      }),
    ).toBeCloseTo(40, 4);
  });

  it("requires a positive attempt window and an explicit token count", () => {
    const usage = {
      input_tokens: 100,
      output_tokens: 400,
      total_tokens: 500,
      cost_usd: null,
    };
    expect(
      turnTps({
        started_at: 1_000,
        first_token_at: 2_000,
        finished_at: 1_000,
        usage,
      }),
    ).toBeNull();
    expect(
      turnTps({
        started_at: 1_000,
        first_token_at: 12_000,
        finished_at: 11_000,
        usage,
      }),
    ).toBeNull();
    expect(
      turnTps({
        started_at: null,
        first_token_at: null,
        finished_at: 11_000,
        usage,
      }),
    ).toBeNull();
    expect(
      turnTps({
        started_at: 1_000,
        first_token_at: 2_000,
        finished_at: 11_000,
        usage: null,
      }),
    ).toBeNull();
    expect(
      turnTps({
        started_at: 1_000,
        first_token_at: 2_000,
        finished_at: 11_000,
        usage: { ...usage, output_tokens: 0 },
      }),
    ).toBe(0);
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
        items={[
          {
            item_id: "turn-1:item:0",
            ordinal: 0,
            kind: "reasoning",
            created_at: 2_000,
            finished_at: 3_000,
          },
          {
            item_id: "turn-1:item:1",
            ordinal: 1,
            kind: "tool_call",
            created_at: 3_000,
            finished_at: 9_000,
          },
          {
            item_id: "turn-1:item:2",
            ordinal: 2,
            kind: "assistant_text",
            created_at: 9_500,
            finished_at: 11_500,
          },
        ]}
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
    expect(tps).toHaveTextContent("TPS160.0 tok/s");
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

  it("uses provider-reported generation time when present on the bubble", () => {
    render(
      <MessageBubble
        author="assistant"
        text="hello"
        startedAt={1_785_112_221}
        firstTokenAt={1_785_112_862}
        finishedAt={1_785_148_484}
        outputTokens={1_720}
        generationMs={12_981}
        showTokenSpeed
      />,
    );
    expect(screen.getByTestId("turn-tps")).toHaveTextContent("TPS132.5 tok/s");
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
            items: [
              {
                item_id: "turn-1:item:0",
                ordinal: 0,
                kind: "reasoning",
                created_at: 2_000,
                finished_at: 3_000,
              },
              {
                item_id: "turn-1:item:1",
                ordinal: 1,
                kind: "tool_call",
                created_at: 3_000,
                finished_at: 9_000,
              },
              {
                item_id: "turn-1:item:2",
                ordinal: 2,
                kind: "assistant_text",
                created_at: 9_500,
                finished_at: 11_500,
              },
            ],
            rolled_back_at: null,
            rolled_back_by_checkpoint_id: null,
          },
        ]}
      />,
    );
    expect(screen.getByTestId("turn-ttft")).toHaveTextContent("TTFT820ms");
    expect(screen.getByTestId("turn-tps")).toHaveTextContent("TPS160.0 tok/s");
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
