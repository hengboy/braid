import { MAX_SUBAGENT_ITEMS_PER_RUN } from "@braid/client-runtime";
import type { SubagentItem, SubagentSummary } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider, type Language } from "@/lib/i18n";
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
    isolated_browser_only: false,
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
    // Collapsed timeline-variant thoughts show a single-line preview and mount
    // their Markdown body on demand when expanded.
    expect(thought.querySelector("summary")?.textContent).toContain(
      "Let me check the reasoning here.",
    );
    expect(thought.querySelector(".chat-markdown")).toBeNull();

    await user.click(thought.querySelector("summary") as HTMLElement);
    await waitFor(() => expect(thought.open).toBe(true));
    const body = thought.querySelector(".chat-markdown");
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

  it("renders a tool item with semantic summary and expands the shared ToolCallInspector", async () => {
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
    expect(rows[0]?.textContent).toContain("Before the tool");
    expect(rows[2]?.textContent).toContain("After the tool");

    const toggle = screen.getByRole("button", { name: /ls -la/ });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle.textContent).toContain("ls -la");
    expect(container.querySelector("pre")).toBeNull();

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(container.querySelector("pre")?.textContent).toContain("ls -la");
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
    expect(texts[1]).toContain("ls");
    expect(texts[2]).toContain("second thought");
    expect(texts[3]).toContain("tail note");
  });

  it("shows the complete subagent model in the panel header", () => {
    const longModel = "anthropic/claude-sonnet-4-5-20250929:thinking-extended";
    const { container } = render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ model: longModel })}
        items={[]}
        approvals={[]}
      />,
    );
    const model = container.querySelector(
      "[data-subagent-model]",
    ) as HTMLElement | null;
    expect(model).not.toBeNull();
    expect(model).toHaveTextContent(longModel);
    expect(model).toHaveAttribute("title", longModel);
    expect(model).not.toHaveClass("hidden");
    expect(model).not.toHaveClass("truncate");
  });

  it("marks an in-flight run with the shared spinning status ring", () => {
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
    expect(
      container.querySelector(
        '[data-subagent-status] [data-status-ring="running"]',
      ),
    ).not.toBeNull();
    const headerMarker = container.querySelector(
      "[data-subagent-status]",
    ) as HTMLElement | null;
    expect(headerMarker).not.toBeNull();
    expect(headerMarker).toHaveAttribute("aria-hidden", "true");
    expect(headerMarker).not.toHaveAttribute("role");
    expect(headerMarker).not.toHaveAttribute("aria-label");
    expect(container.textContent).toContain("Running");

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

  it("aligns child conversation layout with main thread: prompt bubble, follow-up user bubble, edit diff, and pending question flow", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => undefined);
    const pendingQuestion = {
      approval_id: "child-q-1",
      thread_id: THREAD_ID,
      turn_id: "turn-1",
      subagent_id: SUBAGENT_ID,
      kind: "user_input_question" as const,
      status: "pending" as const,
      request: {
        tool_name: null,
        command: null,
        payload: {
          questions: [
            {
              id: "q1",
              text: "Keep strict types?",
              options: [{ label: "Yes, strict", value: "strict" }],
            },
          ],
        },
      },
      decision: null,
      resolved_by_client: null,
      created_at: 1_700_000_005_000,
      resolved_at: null,
    };

    const { container } = render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({
          status: "running",
          prompt: "Inspect `src/greeting.ts` and suggest a banner.",
          item_count: 3,
          last_sequence: 3,
          capabilities: {
            native_child_events: true,
            steer: true,
            cancel: true,
            child_approval: true,
            session_fork: false,
          },
        })}
        items={[
          item({
            item_id: "t-edit",
            ordinal: 0,
            sequence: 1,
            kind: "tool",
            text: `edit ${JSON.stringify({
              file_path: "src/greeting.ts",
              oldString: "return 'hi';",
              newString: "return 'hello';",
            })}`,
          }),
          item({
            item_id: "u-steer",
            ordinal: 1,
            sequence: 2,
            kind: "user",
            text: "Also check `src/config.ts`.",
          }),
          item({
            item_id: "m-reply",
            ordinal: 2,
            sequence: 3,
            kind: "message",
            text: "Checking `src/config.ts` next.",
          }),
        ]}
        approvals={[pendingQuestion]}
        onCommand={onCommand}
      />,
    );

    // Initial launch prompt renders as a right-aligned user bubble.
    const promptEl = container.querySelector("[data-subagent-prompt]");
    expect(promptEl).not.toBeNull();
    expect(
      promptEl?.querySelector('[data-message-author="user"]'),
    ).not.toBeNull();
    expect(promptEl?.textContent).toContain("src/greeting.ts");

    // Follow-up steer user item renders as its own user bubble.
    expect(
      container.querySelectorAll('[data-message-author="user"]'),
    ).toHaveLength(2);
    expect(container.textContent).toContain("Also check src/config.ts.");

    // Pending child question shows both inline waiting row and bottom PendingQuestionPanel.
    const waitingRow = container.querySelector("[data-user-input-pending]");
    expect(waitingRow).not.toBeNull();
    expect(waitingRow?.textContent).toContain("Waiting for your input");
    expect(container.querySelector("[data-questionnaire]")).not.toBeNull();

    // Edit tool row shows computed +1/-1 and expands inline unified diff.
    const editBtn = screen.getByRole("button", { name: /Edit greeting\.ts/i });
    await user.click(editBtn);
    expect(container.textContent).toContain("-return 'hi';");
    expect(container.textContent).toContain("+return 'hello';");

    // Composer-style steer textarea submits on Enter.
    const textarea = screen.getByRole("textbox", { name: "Steer subagent" });
    await user.type(textarea, "Focus on types{Enter}");
    expect(onCommand).toHaveBeenCalledWith({
      method: "subagent_steer",
      thread_id: THREAD_ID,
      subagent_id: SUBAGENT_ID,
      text: "Focus on types",
    });
  });

  it("keeps the steer draft and reports a rejected steer so it can be retried", async () => {
    const user = userEvent.setup();
    const onCommand = vi
      .fn()
      .mockResolvedValueOnce({
        command_id: "cmd-1",
        status: "rejected",
        data: null,
        error: {
          code: "invalid_state",
          message: "subagent run is no longer actionable",
        },
      })
      .mockResolvedValueOnce({
        command_id: "cmd-2",
        status: "accepted",
        data: {},
        error: null,
      });

    render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ status: "running", item_count: 0, last_sequence: 0 })}
        items={[]}
        approvals={[]}
        onCommand={onCommand}
      />,
    );

    const textarea = screen.getByRole("textbox", { name: "Steer subagent" });
    await user.type(textarea, "Focus on types{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "subagent run is no longer actionable",
    );
    expect(textarea).toHaveValue("Focus on types");

    const send = screen.getByRole("button", { name: "Send steer" });
    expect(send).toBeEnabled();
    await user.click(send);
    await waitFor(() => expect(onCommand).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(textarea).toHaveValue(""));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("disables steer submission while a steer is in flight and ignores repeats", async () => {
    const user = userEvent.setup();
    let settle: (value: unknown) => void = () => {};
    const pending = new Promise((resolve) => {
      settle = resolve;
    });
    const onCommand = vi.fn(() => pending);

    render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ status: "running", item_count: 0, last_sequence: 0 })}
        items={[]}
        approvals={[]}
        onCommand={onCommand}
      />,
    );

    const textarea = screen.getByRole("textbox", { name: "Steer subagent" });
    await user.type(textarea, "Focus on types{Enter}");
    await waitFor(() => expect(textarea).toBeDisabled());
    const send = screen.getByRole("button", { name: "Send steer" });
    expect(send).toBeDisabled();
    expect(onCommand).toHaveBeenCalledTimes(1);

    fireEvent.submit(textarea.closest("form") as HTMLFormElement);
    expect(onCommand).toHaveBeenCalledTimes(1);

    await act(async () => {
      settle({
        command_id: "cmd-1",
        status: "accepted",
        data: {},
        error: null,
      });
    });
    await waitFor(() => expect(textarea).toBeEnabled());
    await waitFor(() => expect(textarea).toHaveValue(""));
  });

  it("reads history for a sparse retained tail without a completion marker", async () => {
    const onLoadHistory = vi.fn().mockResolvedValue(undefined);
    render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ item_count: 300, last_sequence: 300 })}
        items={[
          item({
            item_id: "retained-299",
            ordinal: 298,
            sequence: 299,
            kind: "reasoning",
            text: "kept older item",
          }),
          item({
            item_id: "retained-300",
            ordinal: 299,
            sequence: 300,
            text: "kept newest item",
          }),
        ]}
        approvals={[]}
        onLoadHistory={onLoadHistory}
      />,
    );
    await waitFor(() => expect(onLoadHistory).toHaveBeenCalledTimes(1));
    expect(onLoadHistory).toHaveBeenCalledWith(THREAD_ID, SUBAGENT_ID);
  });

  it("treats authoritative tail-pruned history marked complete as loaded", () => {
    const onLoadHistory = vi.fn().mockResolvedValue(undefined);
    const items = Array.from({ length: 256 }, (_, index) => {
      const sequence = 45 + index;
      return item({
        item_id: `kept-${sequence}`,
        ordinal: sequence - 1,
        sequence,
        kind: "reasoning",
        text: `kept item ${sequence}`,
      });
    });
    const { container } = render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ item_count: 300, last_sequence: 300 })}
        items={items}
        approvals={[]}
        historyComplete
        onLoadHistory={onLoadHistory}
      />,
    );
    expect(onLoadHistory).not.toHaveBeenCalled();
    expect(container.textContent).toContain("kept item 45");
  });

  it("refetches when completion is cleared for an open panel after the cursor advances", async () => {
    const onLoadHistory = vi.fn().mockResolvedValue(undefined);
    const retained = [
      item({
        item_id: "kept-299",
        ordinal: 298,
        sequence: 299,
        kind: "reasoning",
        text: "kept older item",
      }),
      item({
        item_id: "kept-300",
        ordinal: 299,
        sequence: 300,
        text: "kept newest item",
      }),
    ];
    const tree = (lastSequence: number, historyComplete: boolean) => (
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({
          item_count: lastSequence,
          last_sequence: lastSequence,
        })}
        items={retained}
        approvals={[]}
        historyComplete={historyComplete}
        onLoadHistory={onLoadHistory}
      />
    );
    const { rerender } = render(tree(300, true));
    expect(onLoadHistory).not.toHaveBeenCalled();

    rerender(tree(301, false));
    await waitFor(() => expect(onLoadHistory).toHaveBeenCalledTimes(1));
    expect(onLoadHistory).toHaveBeenCalledWith(THREAD_ID, SUBAGENT_ID);
  });

  it("reads history for a partial list even when its newest item reaches the run sequence", async () => {
    const onLoadHistory = vi.fn().mockResolvedValue(undefined);
    render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ item_count: 50, last_sequence: 50 })}
        items={[
          item({
            item_id: "partial-50",
            ordinal: 49,
            sequence: 50,
            text: "only the newest item",
          }),
        ]}
        approvals={[]}
        onLoadHistory={onLoadHistory}
      />,
    );
    await waitFor(() => expect(onLoadHistory).toHaveBeenCalledTimes(1));
    expect(onLoadHistory).toHaveBeenCalledWith(THREAD_ID, SUBAGENT_ID);
  });

  it("treats a client-capped tail history as loaded", () => {
    const onLoadHistory = vi.fn().mockResolvedValue(undefined);
    const items = Array.from(
      { length: MAX_SUBAGENT_ITEMS_PER_RUN },
      (_, index) =>
        item({
          item_id: `capped-${index}`,
          ordinal: 3000 + index,
          sequence: 3001 + index,
          kind: "user",
          text: `capped item ${index}`,
        }),
    );
    render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ item_count: 5000, last_sequence: 5000 })}
        items={items}
        approvals={[]}
        onLoadHistory={onLoadHistory}
      />,
    );
    expect(onLoadHistory).not.toHaveBeenCalled();
  });

  it("still reads history when the newest item precedes the run sequence", async () => {
    const onLoadHistory = vi.fn().mockResolvedValue(undefined);
    render(
      <SubagentPanel
        threadId={THREAD_ID}
        subagentId={SUBAGENT_ID}
        run={run({ item_count: 50, last_sequence: 50 })}
        items={[
          item({
            item_id: "partial-40",
            ordinal: 39,
            sequence: 40,
            text: "partial item",
          }),
        ]}
        approvals={[]}
        onLoadHistory={onLoadHistory}
      />,
    );
    await waitFor(() => expect(onLoadHistory).toHaveBeenCalledTimes(1));
    expect(onLoadHistory).toHaveBeenCalledWith(THREAD_ID, SUBAGENT_ID);
  });

  it("retranslates the child-history fallback error on a language switch without reloading", async () => {
    const onLoadHistory = vi.fn(async () => {
      throw new Error();
    });
    const failedRun = run({ item_count: 1, last_sequence: 1 });
    const tree = (language: Language) => (
      <I18nProvider language={language}>
        <SubagentPanel
          threadId={THREAD_ID}
          subagentId={SUBAGENT_ID}
          run={failedRun}
          items={[]}
          approvals={[]}
          onLoadHistory={onLoadHistory}
        />
      </I18nProvider>
    );

    const { rerender } = render(tree("en"));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The child history could not be read.",
    );
    expect(onLoadHistory).toHaveBeenCalledTimes(1);

    rerender(tree("zh"));
    expect(screen.getByRole("alert")).toHaveTextContent("无法读取子级历史。");
    expect(onLoadHistory).toHaveBeenCalledTimes(1);
  });
});
