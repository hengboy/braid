import type { ToolCallProgress } from "@braid/protocol-ts";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { WorkLog } from "../components/agentic/work-log";

function tool(overrides: Partial<ToolCallProgress> = {}): ToolCallProgress {
  return {
    tool_call_id: "tool-1",
    name: "shell",
    category: "command",
    status: "completed",
    title: "Run a command",
    input: null,
    output_preview: "ok",
    blob_sha256: null,
    started_at: 100,
    finished_at: 150,
    metadata: {
      files: [],
      todos: [],
    },
    ...overrides,
  };
}

function summaryText(): string {
  return screen.getByRole("button", { name: /Work/ }).textContent ?? "";
}

describe("live work fold header", () => {
  it("names the running call by its friendly title, not an older call or raw name", () => {
    render(
      <WorkLog
        tools={[
          tool({
            tool_call_id: "read-old",
            name: "read",
            category: "file_read",
            status: "completed",
            title: "Read old.ts",
            started_at: 100,
            finished_at: 150,
          }),
          tool({
            tool_call_id: "run-tests",
            name: "shell",
            category: "command",
            status: "running",
            title: "npm test",
            started_at: 200,
            finished_at: null,
          }),
        ]}
        live
        defaultExpanded={false}
      />,
    );

    const header = summaryText();
    expect(header).toContain("npm test");
    expect(header).not.toContain("Read old.ts");
    expect(header).not.toContain("shell");
  });

  it("falls back to the last started completed call, never the oldest", () => {
    render(
      <WorkLog
        tools={[
          tool({
            tool_call_id: "read-old",
            name: "read",
            category: "file_read",
            title: "Read old.ts",
            started_at: 100,
            finished_at: 150,
          }),
          tool({
            tool_call_id: "edit-new",
            name: "edit",
            category: "file_change",
            title: "Edit new.ts",
            started_at: 200,
            finished_at: 250,
          }),
        ]}
        live
        defaultExpanded={false}
      />,
    );

    const header = summaryText();
    expect(header).toContain("Edit new.ts");
    expect(header).not.toContain("Read old.ts");
  });

  it("updates the header when a newly started call arrives", () => {
    const completed = [
      tool({
        tool_call_id: "read-old",
        name: "read",
        category: "file_read",
        title: "Read old.ts",
        started_at: 100,
        finished_at: 150,
      }),
      tool({
        tool_call_id: "edit-new",
        name: "edit",
        category: "file_change",
        title: "Edit new.ts",
        started_at: 200,
        finished_at: 250,
      }),
    ];

    const { rerender } = render(
      <WorkLog tools={completed} live defaultExpanded={false} />,
    );
    expect(summaryText()).toContain("Edit new.ts");

    rerender(
      <WorkLog
        tools={[
          ...completed,
          tool({
            tool_call_id: "search-docs",
            name: "web_search",
            category: "web_search",
            status: "running",
            title: "Search docs",
            started_at: 300,
            finished_at: null,
          }),
        ]}
        live
        defaultExpanded={false}
      />,
    );
    expect(summaryText()).toContain("Search docs");
  });
});
