import type { SubagentItem, SubagentSummary } from "@braid/protocol-ts";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SubagentPanel } from "../features/thread/SubagentPanel";
import { buildSubagentSegments } from "../features/thread/subagent-segments";

const THREAD_ID = "thread-1";
const SUBAGENT_ID = "sub-1";

function run(overrides: Partial<SubagentSummary> = {}): SubagentSummary {
  return {
    subagent_id: SUBAGENT_ID,
    thread_id: THREAD_ID,
    parent_turn_id: "turn-1",
    parent_tool_call_id: "call-1",
    provider: "codex",
    model: "gpt-6-luna",
    title: "Audit routes",
    status: "completed",
    progress: null,
    result_preview: null,
    error_code: null,
    started_at: 1000,
    finished_at: 2000,
    capabilities: {
      native_child_events: true,
      steer: true,
      cancel: true,
      child_approval: true,
      session_fork: false,
    },
    item_count: 0,
    last_sequence: 0,
    ...overrides,
  };
}

function item(overrides: Partial<SubagentItem> = {}): SubagentItem {
  return {
    item_id: "item-1",
    ordinal: 0,
    sequence: 1,
    kind: "message",
    text: "",
    text_truncated: false,
    blob_sha256: null,
    created_at: 1000,
    ...overrides,
  };
}

/**
 * Renders the pane directly with a complete run, so `isFullyLoaded` skips the
 * history read and the supplied items paint as their segments.
 */
function renderPanel(
  items: SubagentItem[],
  overrides: Partial<{
    onGetBlob: (sha256: string) => Promise<Blob>;
    onLoadHistory: (threadId: string, subagentId: string) => Promise<unknown>;
  }> = {},
) {
  const onGetBlob = overrides.onGetBlob ?? vi.fn();
  const onLoadHistory =
    overrides.onLoadHistory ?? vi.fn().mockResolvedValue(undefined);
  const view = render(
    <SubagentPanel
      threadId={THREAD_ID}
      subagentId={SUBAGENT_ID}
      run={run({
        item_count: items.length,
        last_sequence: items.reduce(
          (highest, entry) => Math.max(highest, entry.sequence),
          0,
        ),
      })}
      items={items}
      approvals={[]}
      onLoadHistory={onLoadHistory}
      onGetBlob={onGetBlob}
    />,
  );
  return { ...view, onGetBlob, onLoadHistory };
}

describe("subagent panel rendering", () => {
  it("merges consecutive reasoning deltas into one collapsed thought", async () => {
    const user = userEvent.setup();
    const { container, onLoadHistory } = renderPanel([
      item({
        item_id: "r1",
        ordinal: 0,
        sequence: 1,
        kind: "reasoning",
        text: "Let me check the ",
      }),
      item({
        item_id: "r2",
        ordinal: 1,
        sequence: 2,
        kind: "reasoning",
        text: "reason",
      }),
      item({
        item_id: "r3",
        ordinal: 2,
        sequence: 3,
        kind: "reasoning",
        text: "ing here.",
      }),
    ]);

    const thoughts = container.querySelectorAll("details[data-work-reasoning]");
    expect(thoughts).toHaveLength(1);
    expect(onLoadHistory).not.toHaveBeenCalled();

    const thought = thoughts[0] as HTMLDetailsElement;
    expect(thought.open).toBe(false);
    // A closed native disclosure keeps its body mounted but hidden, so the
    // reader never sees the joined sentence until they open the thought.
    const body = thought.querySelector(".chat-markdown");
    expect(body?.textContent).toBe("Let me check the reasoning here.");
    expect(body).not.toBeVisible();

    await user.click(thought.querySelector("summary") as HTMLElement);
    await waitFor(() => expect(thought.open).toBe(true));
    expect(body).toBeVisible();
    expect(body?.textContent).toBe("Let me check the reasoning here.");
  });

  it("renders a message item as Markdown prose instead of literal text", () => {
    const { container } = renderPanel([
      item({ item_id: "m1", text: "## Result\n\n- **bold** item" }),
    ]);

    const heading = screen.getByRole("heading", { level: 2, name: "Result" });
    expect(heading.tagName).toBe("H2");
    expect(screen.getByText("bold").tagName).toBe("STRONG");
    expect(container.textContent).not.toContain("## Result");
    expect(container.querySelector(".whitespace-pre-wrap")).toBeNull();
  });

  it("renders a tool item as one name row that expands to its raw text", async () => {
    const user = userEvent.setup();
    const { container } = renderPanel([
      item({ item_id: "m1", ordinal: 0, sequence: 1, text: "Before the tool" }),
      item({
        item_id: "t1",
        ordinal: 1,
        sequence: 2,
        kind: "tool",
        text: 'bash {"command":"ls -la"}',
      }),
      item({ item_id: "m2", ordinal: 2, sequence: 3, text: "After the tool" }),
    ]);

    const rows = Array.from(
      container.querySelectorAll("[data-subagent-segment]"),
    );
    expect(
      rows.map((row) => row.getAttribute("data-subagent-segment")),
    ).toEqual(["message", "tool", "message"]);
    expect(rows[0]?.textContent).toBe("Before the tool");
    expect(rows[2]?.textContent).toBe("After the tool");

    const toggle = screen.getByRole("button", { name: /bash/ });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle.textContent).toContain("bash");
    expect(toggle.textContent).toContain("ls -la");
    expect(container.querySelector("pre")).toBeNull();

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(container.querySelector("pre")?.textContent).toBe(
      'bash {"command":"ls -la"}',
    );
  });

  it("keeps a host-truncated message as its own blob-expandable segment", async () => {
    const user = userEvent.setup();
    const onGetBlob = vi
      .fn<(sha256: string) => Promise<Blob>>()
      .mockResolvedValue(new Blob(["**complete** text"]));
    const { container } = renderPanel(
      [
        item({ item_id: "m1", ordinal: 0, sequence: 1, text: "First part" }),
        item({
          item_id: "m2",
          ordinal: 1,
          sequence: 2,
          text: "partial text",
          text_truncated: true,
          blob_sha256: "blob-1",
        }),
        item({ item_id: "m3", ordinal: 2, sequence: 3, text: "Last part" }),
      ],
      { onGetBlob },
    );

    const rows = Array.from(
      container.querySelectorAll('[data-subagent-segment="message"]'),
    );
    expect(rows).toHaveLength(3);
    // The truncated segment never hides the partial text it already holds.
    expect(rows[1]?.textContent).toContain("partial text");

    const expand = screen.getByRole("button", { name: "Show full text" });
    expect(rows[1]?.contains(expand)).toBe(true);

    await user.click(expand);
    await waitFor(() => expect(onGetBlob).toHaveBeenCalledWith("blob-1"));
    const complete = await screen.findByText("complete");
    expect(complete.tagName).toBe("STRONG");
    expect(container.textContent).not.toContain("partial text");
  });

  it("orders one item row per segment by ordinal even when items are shuffled", () => {
    const items = [
      item({ item_id: "tail", ordinal: 3, sequence: 4, text: "tail note" }),
      item({
        item_id: "reason-2",
        ordinal: 2,
        sequence: 3,
        kind: "reasoning",
        text: "second thought",
      }),
      item({
        item_id: "call",
        ordinal: 1,
        sequence: 2,
        kind: "tool",
        text: "bash ls",
      }),
      item({
        item_id: "reason-1",
        ordinal: 0,
        sequence: 1,
        kind: "reasoning",
        text: "first thought",
      }),
    ];
    const { container } = renderPanel(items);

    const rows = Array.from(container.querySelectorAll("[data-subagent-item]"));
    expect(rows).toHaveLength(buildSubagentSegments(items).length);
    expect(
      rows.map((row) => row.getAttribute("data-subagent-segment")),
    ).toEqual(["reasoning", "tool", "reasoning", "message"]);
    expect(rows.map((row) => row.getAttribute("data-index"))).toEqual([
      "0",
      "1",
      "2",
      "3",
    ]);
    const texts = rows.map((row) => row.textContent ?? "");
    expect(texts[0]).toContain("first thought");
    expect(texts[1]).toContain("bash");
    expect(texts[2]).toContain("second thought");
    expect(texts[3]).toContain("tail note");
  });

  it("marks an in-flight run with the shared three-bar breathing marker", () => {
    const loadedItems = [item({ text: "Reading routes" })];
    const { container, rerender } = render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({
          status: "running",
          finished_at: null,
          item_count: 1,
          last_sequence: 1,
        })}
        items={loadedItems}
        approvals={[]}
        onLoadHistory={vi.fn()}
        onGetBlob={vi.fn()}
      />,
    );
    expect(
      container.querySelector("[data-subagent-status] [data-running-marker]"),
    ).not.toBeNull();
    expect(container.querySelectorAll(".braid-running-bar")).toHaveLength(3);

    rerender(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({
          status: "completed",
          finished_at: 2000,
          item_count: 1,
          last_sequence: 1,
        })}
        items={loadedItems}
        approvals={[]}
        onLoadHistory={vi.fn()}
        onGetBlob={vi.fn()}
      />,
    );
    expect(container.querySelector("[data-running-marker]")).toBeNull();
    expect(container.querySelector("[data-subagent-status]")).not.toBeNull();
  });
});
