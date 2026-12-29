import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MessageBubble } from "../components/agentic/message-bubble";

const DOC_TEXT = [
  "# 部署实施方案",
  "",
  "## Steps",
  "",
  "This deployment checklist walks through the release window, starting with the pre-flight checks and ending with the rollback verification step for the workbench.",
  "",
  "Every owner should read the section that applies before the maintenance window opens so the handoff stays clean and no step is missed during the cutover, and each reviewer records the verification result beside their name before the checklist closes. All owners confirm the rollback path before sign-off.",
  "",
  "```ts",
  "const release = true;",
  "```",
].join("\n");

const DOC_CHARS = DOC_TEXT.replace(/\s/g, "").length;
const DOC_LINES = DOC_TEXT.split("\n").length;

function installClipboard() {
  const original = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  return {
    writeText,
    restore() {
      if (original) {
        Object.defineProperty(navigator, "clipboard", original);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    },
  };
}

describe("Markdown document card in MessageBubble", () => {
  it("renders a completed long document reply as a card with title, meta and preview", () => {
    const { container } = render(
      <MessageBubble author="assistant" text={DOC_TEXT} />,
    );

    const card = container.querySelector(
      "[data-markdown-document-card]",
    ) as HTMLElement | null;
    expect(card).not.toBeNull();
    expect(
      within(card as HTMLElement).getByText("部署实施方案"),
    ).toHaveAttribute("data-markdown-document-title");

    const meta = card?.querySelector(
      "[data-markdown-document-meta]",
    ) as HTMLElement | null;
    expect(meta).not.toBeNull();
    expect(meta).toHaveTextContent(
      `Markdown · ${DOC_CHARS} chars · ${DOC_LINES} lines`,
    );

    const previewTab = within(card as HTMLElement).getByRole("tab", {
      name: "Preview",
    });
    expect(previewTab).toHaveAttribute("aria-selected", "true");

    const preview = card?.querySelector(
      "[data-markdown-document-preview]",
    ) as HTMLElement | null;
    expect(preview).not.toBeNull();
    expect(
      within(preview as HTMLElement).queryByRole("heading", {
        name: "部署实施方案",
      }),
    ).not.toBeInTheDocument();
    expect(preview?.textContent).not.toContain("# 部署实施方案");
    expect(
      within(preview as HTMLElement).getByRole("heading", { name: "Steps" }),
    ).toBeInTheDocument();
    expect(preview?.textContent).toContain(
      "This deployment checklist walks through the release window",
    );
  });

  it("shows the complete raw source in Raw view and restores Preview", () => {
    const { container } = render(
      <MessageBubble author="assistant" text={DOC_TEXT} />,
    );
    const card = container.querySelector(
      "[data-markdown-document-card]",
    ) as HTMLElement;

    fireEvent.click(within(card).getByRole("tab", { name: "Raw" }));

    expect(within(card).getByRole("tab", { name: "Raw" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    const raw = card.querySelector(
      "[data-markdown-document-raw]",
    ) as HTMLElement | null;
    expect(raw).not.toBeNull();
    expect(raw?.textContent).toBe(DOC_TEXT);
    expect(raw?.textContent).toContain("# 部署实施方案");
    expect(raw?.textContent).toContain("```ts");
    expect(card.querySelector("[data-markdown-document-preview]")).toBeNull();

    fireEvent.click(within(card).getByRole("tab", { name: "Preview" }));

    expect(card.querySelector("[data-markdown-document-raw]")).toBeNull();
    const preview = card.querySelector(
      "[data-markdown-document-preview]",
    ) as HTMLElement | null;
    expect(preview).not.toBeNull();
    expect(
      within(preview as HTMLElement).getByRole("heading", { name: "Steps" }),
    ).toBeInTheDocument();
  });

  it("copies the full raw markdown while collapsed and in Raw view", async () => {
    vi.useFakeTimers();
    const clipboard = installClipboard();
    try {
      const { container } = render(
        <MessageBubble author="assistant" text={DOC_TEXT} />,
      );
      const card = container.querySelector(
        "[data-markdown-document-card]",
      ) as HTMLElement;
      const content = card.querySelector(
        "[data-markdown-document-content]",
      ) as HTMLElement;
      expect(content).toHaveAttribute("data-expanded", "false");

      const copy = within(card).getByRole("button", {
        name: "Copy all Markdown",
      });
      fireEvent.click(copy);
      await act(async () => {});
      expect(clipboard.writeText).toHaveBeenCalledWith(DOC_TEXT);
      expect(copy).toHaveAttribute("aria-label", "Copied");

      act(() => {
        vi.advanceTimersByTime(1500);
      });
      expect(copy).toHaveAttribute("aria-label", "Copy all Markdown");

      fireEvent.click(within(card).getByRole("tab", { name: "Raw" }));
      fireEvent.click(copy);
      await act(async () => {});
      expect(clipboard.writeText).toHaveBeenCalledTimes(2);
      expect(clipboard.writeText).toHaveBeenLastCalledWith(DOC_TEXT);
      expect(copy).toHaveAttribute("aria-label", "Copied");
    } finally {
      vi.useRealTimers();
      clipboard.restore();
    }
  });

  it("collapses by default with a fade and toggles View all and Collapse", () => {
    const { container } = render(
      <MessageBubble author="assistant" text={DOC_TEXT} />,
    );
    const card = container.querySelector(
      "[data-markdown-document-card]",
    ) as HTMLElement;
    const content = card.querySelector(
      "[data-markdown-document-content]",
    ) as HTMLElement;

    expect(content).toHaveAttribute("data-expanded", "false");
    expect(content).toHaveClass("max-h-[300px]");
    expect(content).toHaveClass("overflow-hidden");
    expect(card.querySelector("[data-markdown-document-fade]")).not.toBeNull();

    const viewAll = within(card).getByRole("button", { name: "View all" });
    expect(viewAll).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(viewAll);

    expect(content).toHaveAttribute("data-expanded", "true");
    expect(content).not.toHaveClass("max-h-[300px]");
    expect(card.querySelector("[data-markdown-document-fade]")).toBeNull();
    const collapse = within(card).getByRole("button", { name: "Collapse" });
    expect(collapse).toHaveAttribute("aria-expanded", "true");
    expect(content.textContent).toContain(
      "Every owner should read the section that applies",
    );

    fireEvent.click(collapse);
    expect(content).toHaveAttribute("data-expanded", "false");
    expect(content).toHaveClass("max-h-[300px]");
    expect(card.querySelector("[data-markdown-document-fade]")).not.toBeNull();
    expect(
      within(card).getByRole("button", { name: "View all" }),
    ).toHaveAttribute("aria-expanded", "false");
  });

  it("omits the message-level copy control on card replies but keeps save", () => {
    const { container } = render(
      <MessageBubble
        author="assistant"
        text={DOC_TEXT}
        promptText="Draft the deployment checklist"
        timestamp={1_700_000_000_000}
        showTokenSpeed
      />,
    );

    expect(
      container.querySelector("[data-markdown-document-card]"),
    ).not.toBeNull();
    expect(
      screen.getByRole("button", { name: "Copy all Markdown" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Copy message" }),
    ).not.toBeInTheDocument();
    expect(container.querySelector("time")).not.toBeNull();
    expect(screen.getByTestId("turn-ttft")).toBeInTheDocument();
    expect(screen.getByTestId("turn-tps")).toBeInTheDocument();
  });

  it("keeps the message copy control and no card for a short assistant reply", () => {
    const { container } = render(
      <MessageBubble
        author="assistant"
        text="Short answer with no heading."
        promptText="Say hello"
      />,
    );

    expect(container.querySelector("[data-markdown-document-card]")).toBeNull();
    expect(
      screen.getByRole("button", { name: "Copy message" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Save as Markdown file" }),
    ).toBeInTheDocument();
  });

  it("renders no card while streaming and swaps to the card when streaming ends", () => {
    const { container, rerender } = render(
      <MessageBubble author="assistant" text={DOC_TEXT} streaming />,
    );

    expect(container.querySelector("[data-markdown-document-card]")).toBeNull();

    rerender(<MessageBubble author="assistant" text={DOC_TEXT} />);
    expect(
      container.querySelector("[data-markdown-document-card]"),
    ).not.toBeNull();
  });

  it("keeps the structured completion report for an enhanced report reply", () => {
    const reportText = [
      "# 发布报告",
      "",
      "Lead paragraph describing the completed change set for the workbench.",
      "",
      "## Status",
      "Completed",
      "",
      "## Summary",
      "Delivered the planned implementation across the affected workbench surfaces and verified every touched behavior with focused component tests while preserving existing rendering contracts for short replies, streaming replies and structured completion reports.",
      "",
      "## Evidence",
      "- pnpm vitest run src/__tests__/markdown-document-card.test.tsx",
      "- pnpm typecheck",
    ].join("\n");

    const { container } = render(
      <MessageBubble
        author="assistant"
        text={reportText}
        enhanceCompletionReport
      />,
    );

    expect(container.querySelector("[data-markdown-document-card]")).toBeNull();
    expect(container.querySelector("[data-completion-report]")).not.toBeNull();
  });

  it("keeps a long exploration or research summary outside the card", () => {
    const exploration = DOC_TEXT.replace("# 部署实施方案", "# 调研总结");
    const { container } = render(
      <MessageBubble author="assistant" text={exploration} />,
    );

    expect(container.querySelector("[data-markdown-document-card]")).toBeNull();
    expect(
      screen.getByRole("button", { name: "Copy message" }),
    ).toBeInTheDocument();
  });

  it("never renders a card for a long user message with a heading", () => {
    const { container } = render(
      <MessageBubble author="user" text={DOC_TEXT} />,
    );

    expect(container.querySelector("[data-markdown-document-card]")).toBeNull();
  });
});
