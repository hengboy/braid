import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { Composer } from "@/features/thread/Composer";
import {
  beginComposerComposition,
  clearComposerUndo,
  commitComposerComposition,
  createComposerUndoState,
  recordComposerChange,
  undoComposerChange,
} from "@/features/thread/composer-undo";
import { makeHostDescriptor } from "./host-fixtures";

function threadFixture() {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Undo audit",
    status: "idle" as const,
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised" as const,
    interaction_mode: "normal" as const,
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
  };
}

function fieldText(field: HTMLElement): string {
  let text = "";
  for (const node of Array.from(field.childNodes)) {
    if (node.nodeType === 3) {
      text += (node as Text).data;
      continue;
    }
    const element = node as HTMLElement;
    if (element.tagName === "BR") {
      if (element.hasAttribute("data-composer-placeholder")) {
        continue;
      }
      text += "\n";
    }
  }
  return text;
}

function renderComposer(
  options: {
    onSubmit?: () => boolean | undefined;
    undoShortcut?: string;
    userInputHistory?: readonly string[];
  } = {},
) {
  return render(
    <Composer
      thread={threadFixture()}
      descriptor={makeHostDescriptor({ host_id: "local-host" })}
      running={false}
      onSubmit={options.onSubmit ?? vi.fn()}
      focusOnMount
      undoShortcut={options.undoShortcut}
      userInputHistory={options.userInputHistory}
    />,
  );
}

function pressModChord(
  key: string,
  target: HTMLElement,
  modifiers: { meta?: boolean; ctrl?: boolean; shift?: boolean } = {},
) {
  fireEvent.keyDown(target, {
    key,
    code: /^[a-z]$/i.test(key) ? `Key${key.toUpperCase()}` : key,
    metaKey: modifiers.meta ?? true,
    ctrlKey: modifiers.ctrl ?? false,
    shiftKey: modifiers.shift ?? false,
    altKey: false,
  });
}

describe("composer undo history", () => {
  it("merges continuous typing and splits on pause, paste and programmatic insert", () => {
    const state = createComposerUndoState();
    recordComposerChange(state, { text: "", caret: 0 }, "a", "typing", 1000);
    recordComposerChange(state, { text: "a", caret: 1 }, "ab", "typing", 1500);
    expect(state.entries).toEqual([{ text: "", caret: 0 }]);

    recordComposerChange(
      state,
      { text: "ab", caret: 2 },
      "abc",
      "typing",
      2600,
    );
    expect(state.entries).toEqual([
      { text: "", caret: 0 },
      { text: "ab", caret: 2 },
    ]);

    recordComposerChange(
      state,
      { text: "abc", caret: 3 },
      "abc!",
      "paste",
      2700,
    );
    recordComposerChange(
      state,
      { text: "abc!", caret: 4 },
      "abc!!",
      "programmatic",
      2800,
    );
    recordComposerChange(
      state,
      { text: "abc!!", caret: 5 },
      "abc!!x",
      "typing",
      2900,
    );
    expect(state.entries).toHaveLength(5);

    expect(undoComposerChange(state)).toEqual({ text: "abc!!", caret: 5 });
    expect(undoComposerChange(state)).toEqual({ text: "abc!", caret: 4 });
    expect(undoComposerChange(state)).toEqual({ text: "abc", caret: 3 });
    expect(undoComposerChange(state)).toEqual({ text: "ab", caret: 2 });
    expect(undoComposerChange(state)).toEqual({ text: "", caret: 0 });
    expect(undoComposerChange(state)).toBeNull();
  });

  it("clears history when the draft becomes empty", () => {
    const state = createComposerUndoState();
    recordComposerChange(
      state,
      { text: "", caret: 0 },
      "draft",
      "typing",
      1000,
    );
    expect(state.entries).toHaveLength(1);
    recordComposerChange(
      state,
      { text: "draft", caret: 5 },
      "",
      "typing",
      1500,
    );
    expect(state.entries).toEqual([]);
    expect(undoComposerChange(state)).toBeNull();
    clearComposerUndo(state);
  });

  it("commits an IME composition as one batch and starts fresh after it", () => {
    const state = createComposerUndoState();
    recordComposerChange(state, { text: "", caret: 0 }, "ab", "typing", 1000);
    beginComposerComposition(state, { text: "ab", caret: 2 });
    commitComposerComposition(state, "ab你好");
    expect(state.entries).toEqual([
      { text: "", caret: 0 },
      { text: "ab", caret: 2 },
    ]);
    recordComposerChange(
      state,
      { text: "ab你好", caret: 4 },
      "ab你好!",
      "typing",
      1100,
    );
    expect(state.entries).toHaveLength(3);
    expect(undoComposerChange(state)).toEqual({ text: "ab你好", caret: 4 });
    expect(undoComposerChange(state)).toEqual({ text: "ab", caret: 2 });
    expect(undoComposerChange(state)).toEqual({ text: "", caret: 0 });
  });
});

describe("composer undo input", () => {
  it("undoes a paste batch with Cmd+Z, then the previous typing batch, never clearing all at once", async () => {
    const user = userEvent.setup();
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("hello");
    fireEvent.paste(field, {
      clipboardData: {
        getData: () => " world",
        files: [],
        items: [],
      },
    });
    expect(fieldText(field)).toBe("hello world");

    pressModChord("z", field);
    expect(fieldText(field)).toBe("hello");

    pressModChord("z", field);
    expect(fieldText(field)).toBe("");

    // No history left: the chord is inert instead of clearing anything.
    await user.keyboard("again");
    expect(fieldText(field)).toBe("again");
    pressModChord("z", field);
    expect(fieldText(field)).toBe("");
    pressModChord("z", field);
    expect(fieldText(field)).toBe("");
  });

  it("treats a programmatic list continuation as its own batch", async () => {
    const user = userEvent.setup();
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("- item");
    fireEvent.keyDown(field, {
      key: "Enter",
      code: "Enter",
      shiftKey: true,
    });
    expect(fieldText(field)).toBe("- item\n- ");

    pressModChord("z", field);
    expect(fieldText(field)).toBe("- item");
  });

  it("keeps an IME commit as one undo step", () => {
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });

    field.textContent = "ab";
    fireEvent.input(field);
    expect(fieldText(field)).toBe("ab");

    fireEvent.compositionStart(field);
    field.textContent = "ab你";
    fireEvent.input(field);
    field.textContent = "ab你好";
    fireEvent.input(field);
    fireEvent.compositionEnd(field);
    expect(fieldText(field)).toBe("ab你好");

    pressModChord("z", field);
    expect(fieldText(field)).toBe("ab");
  });

  it("clears undo history after sending", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn(() => true);
    renderComposer({ onSubmit });
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("send me");
    fireEvent.keyDown(field, { key: "Enter", code: "Enter" });
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "send me" }),
    );
    expect(fieldText(field)).toBe("");

    pressModChord("z", field);
    expect(fieldText(field)).toBe("");
  });

  it("clears undo history after recalling history", async () => {
    const user = userEvent.setup();
    renderComposer({ userInputHistory: ["previous"] });
    const field = screen.getByRole("textbox", { name: "Message" });

    fireEvent.keyDown(field, { key: "ArrowUp", code: "ArrowUp" });
    expect(fieldText(field)).toBe("previous");
    await user.keyboard("!");
    expect(fieldText(field)).toBe("previous!");
    pressModChord("z", field);
    expect(fieldText(field)).toBe("previous");
    pressModChord("z", field);
    expect(fieldText(field)).toBe("previous");
  });

  it("honours a custom undo chord and ignores the old default", async () => {
    const user = userEvent.setup();
    renderComposer({ undoShortcut: "Mod+U" });
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("abc");
    pressModChord("z", field);
    expect(fieldText(field)).toBe("abc");

    pressModChord("u", field);
    expect(fieldText(field)).toBe("");
  });

  it("stops the consumed undo chord before document-level shortcuts", async () => {
    const user = userEvent.setup();
    renderComposer();
    const field = screen.getByRole("textbox", { name: "Message" });
    const documentKeyDown = vi.fn();
    document.addEventListener("keydown", documentKeyDown);
    try {
      await user.keyboard("abc");
      documentKeyDown.mockClear();
      pressModChord("z", field);
      expect(fieldText(field)).toBe("");
      expect(documentKeyDown).not.toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", documentKeyDown);
    }
  });
});
