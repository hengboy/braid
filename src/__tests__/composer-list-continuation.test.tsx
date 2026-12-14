import type { Thread } from "@braid/protocol-ts";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { Composer, type ComposerInputState } from "@/features/thread/Composer";
import { ThreadWorkspace } from "@/features/thread/ThreadWorkspace";
import { makeHostDescriptor } from "./host-fixtures";

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Queue audit",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function descriptor() {
  return makeHostDescriptor({ host_id: "local-host" });
}

function restoredInput(text: string): ComposerInputState {
  return {
    text,
    attachments: [],
    selectedExtensions: [],
    providerId: "codex",
    modelId: "codex-model-1",
    reasoningEffort: "medium",
    permissionMode: "supervised",
  };
}

/** Mirrors `serializeComposerInput` for the plain text these tests produce. */
function fieldText(field: HTMLElement): string {
  let text = "";
  for (const node of Array.from(field.childNodes)) {
    if (node.nodeType === 3) {
      text += (node as Text).data;
      continue;
    }
    if ((node as HTMLElement).tagName === "BR") {
      // The rebuilt field ends a trailing newline with a caret-only break that
      // carries no content, exactly as `serializeComposerInput` treats it.
      if ((node as HTMLElement).hasAttribute("data-composer-placeholder")) {
        continue;
      }
      text += "\n";
    }
  }
  return text;
}

/** Plain-text offset of the selection focus, or -1 outside the field. */
function caretOffset(field: HTMLElement): number {
  const selection = document.getSelection();
  if (!selection || selection.rangeCount === 0 || !selection.focusNode) {
    return -1;
  }
  const focus = selection.focusNode;
  if (focus !== field && !field.contains(focus)) {
    return -1;
  }
  let offset = 0;
  let found = -1;
  const walk = (node: Node) => {
    if (found >= 0) {
      return;
    }
    if (node === focus) {
      if (node.nodeType === 3) {
        found = offset + selection.focusOffset;
      } else {
        for (const child of Array.from(node.childNodes).slice(
          0,
          selection.focusOffset,
        )) {
          walk(child);
        }
        if (found < 0) {
          found = offset;
        }
      }
      return;
    }
    if (node.nodeType === 3) {
      offset += (node as Text).data.length;
      return;
    }
    if ((node as HTMLElement).tagName === "BR") {
      offset += 1;
      return;
    }
    for (const child of Array.from(node.childNodes)) {
      walk(child);
    }
  };
  walk(field);
  return found;
}

function renderComposer(
  overrides: { focusOnMount?: boolean; initialInput?: ComposerInputState } = {},
) {
  return render(
    <Composer
      thread={threadFixture()}
      descriptor={descriptor()}
      running={false}
      onSubmit={vi.fn()}
      {...overrides}
    />,
  );
}

describe("Composer list continuation", () => {
  it("inserts the next number on Shift+Enter after a list line", async () => {
    const user = userEvent.setup();
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.click(field);
    await user.keyboard("1. a");
    await user.keyboard("{Shift>}{Enter}{/Shift}");

    expect(fieldText(field)).toBe("1. a\n2. ");
    expect(caretOffset(field)).toBe(8);
  });

  it("keeps the bullet on Shift+Enter", async () => {
    const user = userEvent.setup();
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.click(field);
    await user.keyboard("- a");
    await user.keyboard("{Shift>}{Enter}{/Shift}");

    expect(fieldText(field)).toBe("- a\n- ");
    expect(caretOffset(field)).toBe(6);
  });

  it("exits an empty item without leaving a blank line", async () => {
    const user = userEvent.setup();
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.click(field);
    await user.keyboard("1. a");
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    expect(fieldText(field)).toBe("1. a\n2. ");

    await user.keyboard("{Shift>}{Enter}{/Shift}");

    expect(fieldText(field)).toBe("1. a\n");
    expect(caretOffset(field)).toBe(5);

    await user.keyboard("plain");
    expect(fieldText(field)).toBe("1. a\nplain");
  });

  it("leaves a selected range to the browser on Shift+Enter", async () => {
    const user = userEvent.setup();
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });
    await user.click(field);
    await user.keyboard("1. abcd");

    const textNode = Array.from(field.childNodes).find(
      (node) => node.nodeType === 3,
    ) as Text | undefined;
    expect(textNode?.data).toBe("1. abcd");
    const range = document.createRange();
    range.setStart(textNode as Text, 3);
    range.setEnd(textNode as Text, 5);
    const selection = document.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    expect(selection?.isCollapsed).toBe(false);

    await user.keyboard("{Shift>}{Enter}{/Shift}");

    // jsdom runs no contenteditable default insertion, so assert only that the
    // list continuation was not taken over for the selected range.
    expect(fieldText(field)).not.toContain("2. ");
  });

  it("focuses a mounted composer and keeps the caret through a re-render", () => {
    const input = restoredInput("restored draft");
    const { rerender } = renderComposer({
      focusOnMount: true,
      initialInput: input,
    });
    const field = screen.getByRole("textbox", { name: "Message" });

    expect(document.activeElement).toBe(field);
    expect(caretOffset(field)).toBe("restored draft".length);

    rerender(
      <Composer
        thread={threadFixture({ status: "running" })}
        descriptor={descriptor()}
        running
        onSubmit={vi.fn()}
        focusOnMount
        initialInput={input}
      />,
    );

    expect(document.activeElement).toBe(field);
    expect(caretOffset(field)).toBe("restored draft".length);
  });
});

describe("New-conversation composer focus", () => {
  function renderWorkspace(thread: Thread) {
    return render(
      <ThreadWorkspace
        thread={thread}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );
  }

  it("focuses the composer of an unstarted thread", () => {
    renderWorkspace(threadFixture({ title: "New Thread" }));

    expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus();
  });

  it("leaves a titled thread's composer unfocused while its turns load", () => {
    renderWorkspace(threadFixture({ title: "Alpha thread" }));

    expect(screen.getByRole("textbox", { name: "Message" })).not.toHaveFocus();
  });
});
