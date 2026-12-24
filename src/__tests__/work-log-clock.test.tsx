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

  it("suppresses a sub-second Chinese live work-log duration until it reaches a full tick", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-12-15T12:00:00Z"));
    const { I18nProvider } = await import("../lib/i18n");
    const { WorkLog } = await import("../components/agentic/work-log");
    const startedAt = Date.now() - 400;
    const { container } = render(
      <I18nProvider language="zh">
        <WorkLog tools={[runningTool("call-zh")]} live startedAt={startedAt} />
      </I18nProvider>,
    );
    const header = () => container.querySelector("[data-work-log-summary]");
    expect(header()?.textContent).toContain("工作中");
    expect(header()?.textContent).not.toContain("毫秒");

    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(header()?.textContent).toContain("2.4 秒");
    expect(header()?.getAttribute("aria-label")).toContain("2.4 秒");
  });

  it("suppresses a sub-second Chinese live tool-group duration until it reaches a full tick", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-12-15T12:00:00Z"));
    const { I18nProvider } = await import("../lib/i18n");
    const { ToolGroupRow } = await import("../components/agentic/work-log");
    const Row = ToolGroupRow as ComponentType<{
      tools: ToolCallProgress[];
      live?: boolean;
      startedAt?: number;
    }>;
    const startedAt = Date.now() - 400;
    const { container } = render(
      <I18nProvider language="zh">
        <Row
          live
          tools={[runningTool("call-zh-group")]}
          startedAt={startedAt}
        />
      </I18nProvider>,
    );
    const header = () => container.querySelector("[data-work-log-summary]");
    expect(header()?.textContent).toContain("工作中");
    expect(header()?.textContent).not.toContain("毫秒");

    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(header()?.textContent).toContain("2.4 秒");
    expect(header()?.getAttribute("aria-label")).toContain("2.4 秒");
  });

  it("recomputes memoized work-log translations after a language switch", async () => {
    const { I18nProvider } = await import("../lib/i18n");
    const { WorkLog } = await import("../components/agentic/work-log");
    const tools: ToolCallProgress[] = [
      {
        tool_call_id: "call-complete",
        name: "bash",
        status: "completed",
        output_preview: null,
        blob_sha256: null,
        category: "command",
        input: JSON.stringify({ command: "echo hi" }),
        started_at: 1000,
        finished_at: 2000,
      },
    ];
    const { container, rerender } = render(
      <I18nProvider language="en">
        <WorkLog tools={tools} startedAt={1000} finishedAt={2000} />
      </I18nProvider>,
    );
    const summary = () => container.querySelector("[data-work-log-summary]");
    expect(summary()?.textContent).toContain("Ran 1 command");
    expect(summary()?.textContent).toContain("Worked for");

    rerender(
      <I18nProvider language="zh">
        <WorkLog tools={tools} startedAt={1000} finishedAt={2000} />
      </I18nProvider>,
    );
    expect(summary()?.textContent).toContain("运行了 1 条命令");
    expect(summary()?.textContent).toContain("已工作");
  });

  it("renders a running tool-group header with shimmer and a static icon, no status ring", async () => {
    const { ToolGroupRow } = await import("../components/agentic/work-log");
    const Row = ToolGroupRow as ComponentType<{
      tools: ToolCallProgress[];
      live?: boolean;
    }>;
    const { container } = render(
      <Row live tools={[runningTool("call-group-static")]} />,
    );
    const header = container.querySelector("[data-work-log-summary]");
    expect(header?.querySelector(".braid-thinking-shimmer")).not.toBeNull();
    expect(header?.querySelector(".lucide-wrench")).not.toBeNull();
    expect(header?.querySelector("[data-status-ring]")).toBeNull();
    expect(header?.querySelector(".braid-status-ring")).toBeNull();
  });

  it("renders a static category icon for running tool rows with no loading ring", async () => {
    const { ToolGroupRow } = await import("../components/agentic/work-log");
    const { container } = render(
      <ToolGroupRow
        live
        defaultExpanded
        tools={[runningTool("call-row-static")]}
      />,
    );
    const entry = container.querySelector(
      '[data-tool-call-id="call-row-static"]',
    );
    expect(entry?.querySelector(".lucide-terminal")).not.toBeNull();
    expect(entry?.querySelector("[data-status-ring]")).toBeNull();
    expect(container.querySelector('[data-status-ring="loading"]')).toBeNull();
  });

  it("keeps the static category icon for a running ToolCategoryIcon", async () => {
    const { ToolCategoryIcon } = await import("../components/agentic/work-log");
    const { container } = render(
      <ToolCategoryIcon category="file_read" status="running" />,
    );
    expect(container.querySelector(".lucide-eye")).not.toBeNull();
    expect(container.querySelector("[data-status-ring]")).toBeNull();
    expect(container.querySelector(".braid-status-ring")).toBeNull();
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
