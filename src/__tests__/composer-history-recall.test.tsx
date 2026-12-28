import type { Thread, Turn } from "@braid/protocol-ts";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { Composer } from "@/features/thread/Composer";
import { composerUserInputHistory } from "@/features/thread/composer-history";
import { ThreadWorkspace } from "@/features/thread/ThreadWorkspace";
import { makeHostDescriptor } from "./host-fixtures";

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "History audit",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function turnFixture(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: "medium",
    user_message: { text: "hello", attachments: [] },
    assistant_message: "done",
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
    ...overrides,
  };
}

function descriptor() {
  return makeHostDescriptor({ host_id: "local-host" });
}

/** Mirrors the plain text serialization these tests produce. */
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

function composerElement(
  history: readonly string[],
  options: {
    initialText?: string;
    hasOlderTurns?: boolean;
    onLoadOlderTurns?: () => void;
  } = {},
) {
  return (
    <Composer
      thread={threadFixture()}
      descriptor={descriptor()}
      running={false}
      onSubmit={vi.fn()}
      focusOnMount
      initialInput={
        options.initialText === undefined
          ? undefined
          : { text: options.initialText }
      }
      userInputHistory={history}
      hasOlderTurns={options.hasOlderTurns}
      onLoadOlderTurns={options.onLoadOlderTurns}
    />
  );
}

describe("composer history recall", () => {
  it("steps from the newest user prompt to the oldest while the recalled text stays untouched", async () => {
    const user = userEvent.setup();
    render(composerElement(["first prompt", "second prompt", "third prompt"]));
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("third prompt");

    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("second prompt");

    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("first prompt");

    // The oldest user prompt is the boundary.
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("first prompt");
  });

  it("steps forward through newer prompts with ArrowDown and stops at the newest", async () => {
    const user = userEvent.setup();
    render(composerElement(["first prompt", "second prompt", "third prompt"]));
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("{ArrowUp}{ArrowUp}{ArrowUp}");
    expect(fieldText(field)).toBe("first prompt");

    await user.keyboard("{ArrowDown}");
    expect(fieldText(field)).toBe("second prompt");

    await user.keyboard("{ArrowDown}");
    expect(fieldText(field)).toBe("third prompt");

    await user.keyboard("{ArrowDown}");
    expect(fieldText(field)).toBe("third prompt");
  });

  it("keeps the caret at the end of the recalled prompt", async () => {
    const user = userEvent.setup();
    render(composerElement(["older", "latest"]));
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("{ArrowUp}");
    await user.keyboard("!");
    expect(fieldText(field)).toBe("latest!");
  });

  it("preserves line breaks in recalled prompts", async () => {
    const user = userEvent.setup();
    render(composerElement(["line one\nline two"]));
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("line one\nline two");
  });

  it("does not recall over a non-empty draft", async () => {
    const user = userEvent.setup();
    render(composerElement(["old prompt"], { initialText: "my draft" }));
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("my draft");
  });

  it("stops history stepping after the recalled text is edited, then restarts from newest when cleared", async () => {
    const user = userEvent.setup();
    render(composerElement(["first", "second", "third"]));
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("{ArrowUp}{ArrowUp}");
    expect(fieldText(field)).toBe("second");

    await user.keyboard(" edited");
    expect(fieldText(field)).toBe("second edited");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("second edited");
    await user.keyboard("{ArrowDown}");
    expect(fieldText(field)).toBe("second edited");

    await user.clear(field);
    expect(fieldText(field)).toBe("");
    await user.keyboard("{ArrowDown}");
    expect(fieldText(field)).toBe("");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("third");
  });

  it("requests older turns at the loaded history boundary", async () => {
    const user = userEvent.setup();
    const onLoadOlderTurns = vi.fn();
    const { rerender } = render(
      composerElement(["first", "second"], {
        hasOlderTurns: true,
        onLoadOlderTurns,
      }),
    );
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.keyboard("{ArrowUp}");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("first");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("first");
    expect(onLoadOlderTurns).toHaveBeenCalledTimes(1);

    rerender(
      composerElement(["older", "first", "second"], {
        hasOlderTurns: false,
        onLoadOlderTurns,
      }),
    );
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("older");
  });
});

describe("thread composer history source", () => {
  it("recalls earlier user prompts and skips host wake turns and empty prompts", async () => {
    const user = userEvent.setup();
    const turns = [
      turnFixture({
        turn_id: "turn-1",
        ordinal: 1,
        user_message: { text: "first user prompt", attachments: [] },
      }),
      turnFixture({
        turn_id: "turn-2",
        ordinal: 2,
        user_message: { text: "second user prompt", attachments: [] },
      }),
      turnFixture({
        turn_id: "turn-3",
        ordinal: 3,
        origin: "background_wake",
        user_message: { text: "wake continuation", attachments: [] },
      }),
      turnFixture({
        turn_id: "turn-4",
        ordinal: 4,
        origin: "directed_wake",
        user_message: { text: "Background task finished", attachments: [] },
      }),
      turnFixture({
        turn_id: "turn-5",
        ordinal: 5,
        user_message: { text: "   ", attachments: [] },
      }),
      turnFixture({
        turn_id: "turn-6",
        ordinal: 6,
        user_message: { text: "third user prompt", attachments: [] },
      }),
    ];
    render(
      <ThreadWorkspace
        thread={threadFixture()}
        turns={turns}
        queuedTurns={[
          turnFixture({
            turn_id: "turn-7",
            ordinal: 7,
            status: "queued",
            user_message: { text: "queued user prompt", attachments: [] },
          }),
        ]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );
    const field = screen.getByRole("textbox", { name: "Message" });

    await user.click(field);
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("queued user prompt");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("third user prompt");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("second user prompt");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("first user prompt");
    await user.keyboard("{ArrowUp}");
    expect(fieldText(field)).toBe("first user prompt");
  });

  it("deduplicates turns also present in the queued list and orders oldest first", () => {
    const prompt = turnFixture({
      turn_id: "turn-2",
      ordinal: 2,
      user_message: { text: "second", attachments: [] },
    });
    expect(
      composerUserInputHistory(
        [
          prompt,
          turnFixture({
            turn_id: "turn-1",
            ordinal: 1,
            user_message: { text: "first", attachments: [] },
          }),
        ],
        [prompt],
      ),
    ).toEqual(["first", "second"]);
  });
});
