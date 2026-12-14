import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SaveMarkdownButton } from "@/components/agentic/save-markdown-button";
import { suggestMarkdownFilename } from "@/lib/save-markdown";

const platformHarness = vi.hoisted(() => ({
  saveTextFile: vi.fn(
    async (_request: {
      suggestedName: string;
      content: string;
    }): Promise<string | null> => "/tmp/reply.md",
  ),
}));

vi.mock("@/platform", () => ({
  getPlatform: vi.fn(async () => ({
    saveTextFile: platformHarness.saveTextFile,
  })),
}));

const CONTENT = "# Result\n\nThe reply body.";
const PROMPT = "Save the agent reply as a markdown file";

function deferredSave() {
  let resolve!: (value: string | null) => void;
  const promise = new Promise<string | null>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

describe("SaveMarkdownButton", () => {
  beforeEach(() => {
    platformHarness.saveTextFile.mockReset();
    platformHarness.saveTextFile.mockResolvedValue("/tmp/reply.md");
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("saves the exact reply under a name derived from the prompt", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <SaveMarkdownButton content={CONTENT} promptText={PROMPT} />,
    );

    await user.click(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    );

    await waitFor(() =>
      expect(platformHarness.saveTextFile).toHaveBeenCalledTimes(1),
    );
    expect(platformHarness.saveTextFile).toHaveBeenCalledWith({
      suggestedName: suggestMarkdownFilename(PROMPT, CONTENT),
      content: CONTENT,
    });
    await waitFor(() =>
      expect(container.querySelector(".lucide-check")).not.toBeNull(),
    );
    expect(container.querySelector("[data-save-markdown-error]")).toBeNull();
  });

  it("keeps the saved check for 1.5 s, then returns to idle", async () => {
    vi.useFakeTimers();
    const { container } = render(
      <SaveMarkdownButton content={CONTENT} promptText={PROMPT} />,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    );
    await act(async () => {});
    expect(container.querySelector(".lucide-check")).not.toBeNull();

    act(() => {
      vi.advanceTimersByTime(1500);
    });
    expect(container.querySelector(".lucide-check")).toBeNull();
    expect(container.querySelector(".lucide-download")).not.toBeNull();
  });

  it("reports a rejected write beside the button and returns to idle", async () => {
    platformHarness.saveTextFile.mockRejectedValue(new Error("disk is full"));
    const user = userEvent.setup();
    const { container } = render(
      <SaveMarkdownButton content={CONTENT} promptText={PROMPT} />,
    );

    await user.click(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    );

    const error = await screen.findByRole("status");
    expect(error).toHaveAttribute("data-save-markdown-error");
    expect(error).toHaveTextContent("Save failed: disk is full");
    expect(container.querySelector(".lucide-download")).not.toBeNull();
  });

  it("falls back to a generic reason for an empty error message", async () => {
    platformHarness.saveTextFile.mockRejectedValue(new Error(""));
    const user = userEvent.setup();
    render(<SaveMarkdownButton content={CONTENT} promptText={PROMPT} />);

    await user.click(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    );

    expect(await screen.findByRole("status")).toHaveTextContent(
      "Save failed: the file could not be written",
    );
  });

  it("returns to idle without an error when the save panel is cancelled", async () => {
    platformHarness.saveTextFile.mockResolvedValue(null);
    const user = userEvent.setup();
    const { container } = render(
      <SaveMarkdownButton content={CONTENT} promptText={PROMPT} />,
    );

    await user.click(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    );

    await waitFor(() =>
      expect(platformHarness.saveTextFile).toHaveBeenCalledTimes(1),
    );
    expect(screen.queryByRole("status")).toBeNull();
    expect(container.querySelector(".lucide-check")).toBeNull();
    expect(container.querySelector(".lucide-download")).not.toBeNull();
  });

  it("centres its icon in the footer row like the copy button", () => {
    render(<SaveMarkdownButton content={CONTENT} promptText={PROMPT} />);

    expect(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    ).toHaveClass("items-center", "h-6", "w-6");
  });

  it("is disabled while the save is pending", async () => {
    const pending = deferredSave();
    platformHarness.saveTextFile.mockReturnValue(pending.promise);
    const user = userEvent.setup();
    render(<SaveMarkdownButton content={CONTENT} promptText={PROMPT} />);

    const button = screen.getByRole("button", {
      name: "Save as Markdown file",
    });
    await user.click(button);
    expect(button).toBeDisabled();

    await act(async () => {
      pending.resolve("/tmp/reply.md");
    });
    await waitFor(() => expect(button).toBeEnabled());
  });
});
