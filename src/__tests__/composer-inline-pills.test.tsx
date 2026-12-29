import type { AgentExtensionEntry } from "@braid/protocol-ts";
import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { type KeyboardEvent, useRef, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import {
  ComposerInput,
  type ComposerInputCaret,
} from "@/features/thread/ComposerInput";

const review: AgentExtensionEntry = {
  kind: "skill",
  name: "review",
  description: "Review code for correctness and missing tests.",
  source: "project",
  invocation: "$review",
};

type HarnessProps = {
  initial?: string;
  initialCaret?: number;
  insertAt?: number;
  onKeyDown?: (event: KeyboardEvent<HTMLDivElement>) => void;
  onPasteFiles?: (files: File[]) => void;
};

/**
 * Mirrors the app: the plain text is the source of truth, and a programmatic
 * insertion bumps the revision and hands back a caret nonce.
 */
function Harness({
  initial = "",
  initialCaret,
  insertAt,
  onKeyDown,
  onPasteFiles,
}: HarnessProps) {
  const [value, setValue] = useState(initial);
  const [revision, setRevision] = useState(0);
  const [caret, setCaret] = useState<ComposerInputCaret | null>(
    initialCaret === undefined ? null : { offset: initialCaret, nonce: 1 },
  );
  const caretRef = useRef(initialCaret ?? initial.length);
  const nonceRef = useRef(1);

  const handleChange = (next: string, nextCaret: number) => {
    setValue(next);
    caretRef.current = nextCaret;
  };

  const handleCaretChange = (nextCaret: number) => {
    caretRef.current = nextCaret;
  };

  const insertToken = () => {
    const offset = insertAt ?? caretRef.current;
    const token = "/review ";
    const next = `${value.slice(0, offset)}${token}${value.slice(offset)}`;
    nonceRef.current += 1;
    caretRef.current = offset + token.length;
    setValue(next);
    setRevision((current) => current + 1);
    setCaret({ offset: offset + token.length, nonce: nonceRef.current });
  };

  return (
    <div>
      <ComposerInput
        value={value}
        tokens={[review]}
        revision={revision}
        caret={caret}
        placeholder="Ask anything, @ to mention, / for skills and commands"
        onChange={handleChange}
        onCaretChange={handleCaretChange}
        onKeyDown={onKeyDown}
        onPasteFiles={onPasteFiles}
      />
      <button type="button" onClick={insertToken}>
        insert token
      </button>
      <output data-testid="value">{value}</output>
    </div>
  );
}

function messageField(): HTMLElement {
  return screen.getByRole("textbox", { name: "Message" });
}

function currentValue(): string {
  return screen.getByTestId("value").textContent ?? "";
}

describe("ComposerInput inline pills", () => {
  it("renders a mid-message token as one pill while keeping the plain token", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <Harness initial="Please review  now" insertAt={14} />,
    );

    await user.click(screen.getByRole("button", { name: "insert token" }));

    const field = messageField();
    const pills = container.querySelectorAll("[data-extension-kind]");
    expect(pills).toHaveLength(1);

    const pill = pills[0] as HTMLElement;
    expect(pill).toHaveAttribute("data-extension-kind", "skill");
    expect(pill).toHaveAttribute("data-token", "/review");
    expect(pill.querySelector("svg")).not.toBeNull();
    expect(within(pill).getByText("/review")).toBeInTheDocument();
    expect(field.textContent).toBe("Please review /review  now");
    expect(currentValue()).toContain("/review");
  });

  it("appends typed text after a programmatic pill", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <Harness initial="Please review  now" insertAt={14} />,
    );

    await user.click(screen.getByRole("button", { name: "insert token" }));
    await user.keyboard("please");

    expect(currentValue()).toContain("/review please");
    expect(container.querySelectorAll("[data-extension-kind]")).toHaveLength(1);
  });

  it("removes a trailing space first, then the whole pill on Backspace", async () => {
    const user = userEvent.setup();
    const { container } = render(<Harness initial="" insertAt={0} />);

    await user.click(screen.getByRole("button", { name: "insert token" }));
    expect(currentValue()).toBe("/review ");
    expect(container.querySelector("[data-extension-kind]")).not.toBeNull();

    await user.keyboard("{Backspace}");
    expect(currentValue()).toBe("/review");
    expect(container.querySelector("[data-extension-kind]")).not.toBeNull();

    await user.keyboard("{Backspace}");
    expect(currentValue()).toBe("");
    expect(container.querySelector("[data-extension-kind]")).toBeNull();
  });

  it("removes a pill atomically with Delete before it", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <Harness initial="/review" initialCaret={0} />,
    );

    expect(container.querySelector("[data-extension-kind]")).not.toBeNull();

    await user.keyboard("{Delete}");

    expect(currentValue()).toBe("");
    expect(container.querySelector("[data-extension-kind]")).toBeNull();
  });

  it("renders the first token as the pill label when both kinds share /name", () => {
    const skill: AgentExtensionEntry = {
      kind: "skill",
      name: "same",
      description: "Skill copy.",
      source: "user",
      invocation: "$same",
    };
    const command: AgentExtensionEntry = {
      kind: "command",
      name: "same",
      description: "Command copy.",
      source: "project",
      invocation: "/prompts:same",
    };
    const { container } = render(
      <ComposerInput
        value="/same now"
        tokens={[skill, command]}
        revision={0}
        caret={null}
        placeholder="Ask anything, @ to mention, / for skills and commands"
        onChange={vi.fn()}
        onCaretChange={vi.fn()}
      />,
    );
    const pills = container.querySelectorAll("[data-extension-kind]");
    expect(pills).toHaveLength(1);
    const pill = pills[0] as HTMLElement;
    expect(pill).toHaveAttribute("data-token", "/same");
    expect(pill).toHaveAttribute("data-extension-kind", "skill");
    expect(within(pill).getByText("/same")).toBeInTheDocument();
  });

  it("renders a command pill only at line start", () => {
    const command: AgentExtensionEntry = {
      kind: "command",
      name: "deploy",
      description: "Deploy the app.",
      source: "project",
      invocation: "/prompts:deploy",
    };
    const inline = render(
      <ComposerInput
        value="please /deploy now"
        tokens={[command]}
        revision={0}
        caret={null}
        placeholder="Ask anything, @ to mention, / for skills and commands"
        onChange={vi.fn()}
        onCaretChange={vi.fn()}
      />,
    );
    expect(
      inline.container.querySelectorAll("[data-extension-kind]"),
    ).toHaveLength(0);
    inline.unmount();

    const lineStart = render(
      <ComposerInput
        value="  /deploy now"
        tokens={[command]}
        revision={0}
        caret={null}
        placeholder="Ask anything, @ to mention, / for skills and commands"
        onChange={vi.fn()}
        onCaretChange={vi.fn()}
      />,
    );
    const pills = lineStart.container.querySelectorAll("[data-extension-kind]");
    expect(pills).toHaveLength(1);
    expect(pills[0]).toHaveAttribute("data-extension-kind", "command");
    expect(pills[0]).toHaveAttribute("data-token", "/deploy");
  });

  it("serializes Shift+Enter as a newline", async () => {
    const user = userEvent.setup();
    render(<Harness />);

    await user.click(messageField());
    await user.keyboard("line one");
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    await user.keyboard("line two");

    expect(currentValue()).toBe("line one\nline two");
  });

  it("inserts pasted text as plain text", async () => {
    const user = userEvent.setup();
    render(<Harness />);

    await user.click(messageField());
    await user.paste("hello\nworld");

    expect(currentValue()).toBe("hello\nworld");
  });

  it("keeps a pasted trailing newline as an empty last line for the next keystroke", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    const field = messageField();

    await user.click(field);
    await user.paste("line one\n");
    expect(field.querySelector("[data-composer-placeholder]")).not.toBeNull();

    await user.keyboard("next");

    expect(currentValue()).toBe("line one\nnext");
  });

  it("forwards clipboard files to the paste handler instead of text", () => {
    const onPasteFiles = vi.fn();
    const file = new File(["image"], "shot.png", { type: "image/png" });
    render(<Harness onPasteFiles={onPasteFiles} />);

    fireEvent.paste(messageField(), {
      clipboardData: {
        items: [{ kind: "file", getAsFile: () => file }],
        getData: () => "",
      },
    });

    expect(onPasteFiles).toHaveBeenCalledTimes(1);
    expect(onPasteFiles).toHaveBeenCalledWith([file]);
    expect(currentValue()).toBe("");
  });

  it("reads clipboard files from the file list when items are absent", () => {
    const onPasteFiles = vi.fn();
    const file = new File(["pdf"], "doc.pdf", { type: "application/pdf" });
    render(<Harness onPasteFiles={onPasteFiles} />);

    fireEvent.paste(messageField(), {
      clipboardData: {
        items: [],
        files: [file],
        getData: () => "",
      },
    });

    expect(onPasteFiles).toHaveBeenCalledWith([file]);
  });

  it("falls back to the pasted text when no file handler is wired", () => {
    render(<Harness />);

    fireEvent.paste(messageField(), {
      clipboardData: {
        items: [{ kind: "file", getAsFile: () => new File(["x"], "shot.png") }],
        getData: () => "spreadsheet cell",
      },
    });

    expect(currentValue()).toBe("spreadsheet cell");
  });

  it("forwards plain keys and lets a prevented key insert nothing", async () => {
    const user = userEvent.setup();
    const onKeyDown = vi.fn((event: KeyboardEvent<HTMLDivElement>) => {
      if (event.key === "Enter") {
        event.preventDefault();
      }
    });
    render(<Harness onKeyDown={onKeyDown} />);

    await user.click(messageField());
    await user.keyboard("ab");
    await user.keyboard("{ArrowDown}");
    await user.keyboard("{Enter}");

    const keys = onKeyDown.mock.calls.map(([event]) => event.key);
    expect(keys).toContain("ArrowDown");
    expect(keys).toContain("Enter");
    expect(currentValue()).toBe("ab");
  });

  it("ignores paste and an IME Enter while disabled", () => {
    const onChange = vi.fn();
    const onKeyDown = vi.fn();
    render(
      <ComposerInput
        value=""
        tokens={[review]}
        revision={0}
        caret={null}
        placeholder="Ask anything, @ to mention, / for skills and commands"
        disabled
        onChange={onChange}
        onCaretChange={vi.fn()}
        onKeyDown={onKeyDown}
      />,
    );
    const field = messageField();

    fireEvent.paste(field, { clipboardData: { getData: () => "pasted" } });
    fireEvent.keyDown(field, { key: "Enter", keyCode: 229 });
    fireEvent.keyDown(field, { key: "Enter" });

    expect(onChange).not.toHaveBeenCalled();
    // WebKit commits composition with keyCode 229 even though isComposing is false.
    expect(onKeyDown).toHaveBeenCalledTimes(1);
  });

  it("renders the placeholder outside the editable field once the draft is cleared", () => {
    render(<Harness initial="draft" />);
    const field = messageField();
    expect(field).toHaveAttribute("data-empty", "false");

    field.replaceChildren();
    fireEvent.input(field);

    expect(currentValue()).toBe("");
    expect(field).toHaveAttribute("data-empty", "true");
    expect(field.textContent).toBe("");
    const placeholder = screen.getByText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(field).not.toContainElement(placeholder);
    expect(placeholder).toHaveAttribute("aria-hidden", "true");
  });
});
