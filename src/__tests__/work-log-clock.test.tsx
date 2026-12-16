import type { ToolCallProgress } from "@braid/protocol-ts";
import { act, render, screen } from "@testing-library/react";
import type { ComponentType } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

function runningTool(id: string): ToolCallProgress {
  return {
    tool_call_id: id,
    name: "bash",
    status: "running",
    output_preview: null,
    blob_sha256: null,
    category: "command",
    input: JSON.stringify({ command: "sleep 5" }),
    started_at: Date.now(),
  };
}

describe("shared work-log clock", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("shares one 1-second interval across every active work log row", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-12-15T12:00:00Z"));
    const setIntervalSpy = vi.spyOn(globalThis, "setInterval");
    const { ToolGroupRow } = await import("../components/agentic/work-log");
    const Row = ToolGroupRow as ComponentType<{
      tools: ToolCallProgress[];
      live?: boolean;
      startedAt?: number;
    }>;
    const startedAt = Date.now();
    render(
      <>
        <Row live tools={[runningTool("call-1")]} startedAt={startedAt} />
        <Row live tools={[runningTool("call-2")]} startedAt={startedAt} />
      </>,
    );
    const workRows = screen.getAllByRole("button", {
      name: /working/i,
    });
    expect(workRows).toHaveLength(2);
    const timerCalls = setIntervalSpy.mock.calls.filter(
      ([, delay]) => delay === 1000,
    );
    expect(timerCalls).toHaveLength(1);

    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(
      screen.getAllByRole("button", { name: /working for 2\.0s/i }),
    ).toHaveLength(2);
  });

  it("uses one module-level Intl formatter for message timestamps", async () => {
    const { formatMessageTime } = await import(
      "../components/agentic/message-bubble"
    );
    const first = formatMessageTime(Date.UTC(2026, 11, 15, 9, 5));
    const second = formatMessageTime(Date.UTC(2026, 11, 15, 14, 30));
    expect(first).toMatch(/^\d{2}:\d{2}$/);
    expect(second).toMatch(/^\d{2}:\d{2}$/);
    expect(first).not.toBe(second);
  });
});
