import type { ToolCallProgress } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ThoughtRow } from "@/components/agentic/thought-row";
import {
  MarkdownText,
  STREAM_MARKDOWN_DEBOUNCE_MS,
  splitStableMarkdownBlocks,
  splitStreamingMarkdown,
} from "../components/agentic/markdown-text";
import { MessageBubble } from "../components/agentic/message-bubble";
import { SessionLinkProvider } from "../components/agentic/session-link-context";
import { ToolCallInspector } from "../components/agentic/tool-call-inspector";
import { formatWorkDuration } from "../components/agentic/work-log";
import { codeLanguageLabel, highlightLanguage } from "../lib/code-highlight";

type XssWindow = Window & { __braidXss?: number };

function unsafeWindow(): XssWindow {
  return window as XssWindow;
}

/**
 * Clicks `element` and reports whether the event was prevented after React's
 * handlers ran. The observing listener also prevents the final default so
 * jsdom never attempts a real navigation.
 */
function clickPrevented(element: Element): boolean {
  let prevented = false;
  const observer = (event: Event) => {
    prevented = event.defaultPrevented;
    event.preventDefault();
  };
  window.addEventListener("click", observer, { once: true });
  try {
    fireEvent.click(element);
  } finally {
    window.removeEventListener("click", observer);
  }
  return prevented;
}

function middleClick(element: Element): MouseEvent {
  const event = new MouseEvent("auxclick", {
    bubbles: true,
    cancelable: true,
    button: 1,
  });
  fireEvent(element, event);
  return event;
}

const WEB_SEARCH_URL =
  "https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html";

function webSearchTool(): ToolCallProgress {
  return {
    tool_call_id: "web-search-1",
    name: "web_search",
    category: "web_search",
    title: "Search the web",
    status: "completed",
    input: "rust ownership",
    output_preview: null,
    blob_sha256: null,
    started_at: 1_000,
    finished_at: 1_500,
    metadata: {
      files: [],
      todos: [],
      web: {
        query: "rust ownership",
        results: [
          {
            title: "Ownership chapter",
            url: WEB_SEARCH_URL,
            snippet: "ownership-snippet-only",
          },
        ],
      },
    },
  };
}

function webFetchTool(): ToolCallProgress {
  return {
    tool_call_id: "web-fetch-1",
    name: "web_fetch",
    category: "web_fetch",
    title: "Fetch docs",
    status: "completed",
    input: null,
    output_preview: null,
    blob_sha256: null,
    started_at: 2_000,
    finished_at: 2_500,
    metadata: {
      files: [],
      todos: [],
      web: {
        url: "https://example.com/docs",
        results: [],
        content: "Fetched document body",
      },
    },
  };
}

describe("assistant markdown output", () => {
  it("renders assistant markdown as semantic GFM elements", () => {
    const markdown = [
      "# Release notes",
      "",
      "Use **bold word** for emphasis.",
      "",
      "- first item",
      "- second item",
      "",
      "| Name | Value |",
      "| --- | --- |",
      "| alpha | 1 |",
      "",
      "```ts",
      "const answer = 42;",
      "```",
    ].join("\n");

    const { container } = render(
      <MessageBubble author="assistant" text={markdown} />,
    );

    expect(
      screen.getByRole("heading", { name: "Release notes" }),
    ).toBeInTheDocument();

    const strong = within(container).getByText("bold word");
    expect(strong.tagName).toBe("STRONG");

    const items = within(container)
      .getAllByRole("listitem")
      .map((item) => item.textContent);
    expect(items).toEqual(
      expect.arrayContaining(["first item", "second item"]),
    );

    const table = screen.getByRole("table");
    expect(
      within(table).getByRole("columnheader", { name: "Name" }),
    ).toBeInTheDocument();
    expect(
      within(table).getByRole("columnheader", { name: "Value" }),
    ).toBeInTheDocument();
    expect(
      within(table)
        .getAllByRole("cell")
        .map((cell) => cell.textContent),
    ).toEqual(expect.arrayContaining(["alpha", "1"]));

    const code = container.querySelector("pre code");
    expect(code).not.toBeNull();
    expect(code?.textContent).toContain("const answer = 42;");

    const paragraphText = [...container.querySelectorAll("p")]
      .map((paragraph) => paragraph.textContent ?? "")
      .join("\n");
    expect(paragraphText).not.toContain("# Release notes");
    expect(paragraphText).not.toContain("**bold word**");
    expect(paragraphText).not.toContain("| Name | Value |");
    expect(paragraphText).not.toContain("```ts");
  });

  it("keeps safe links and never executes raw assistant markup", () => {
    delete unsafeWindow().__braidXss;
    const markdown = [
      "<script>window.__braidXss = 1</script>",
      '<img src=x onerror="window.__braidXss = 1">',
      "[label](javascript:alert(1))",
      "[safe](https://example.com)",
      "[ctx](braid-ctx://workspace/one)",
    ].join("\n");

    const { container } = render(
      <MessageBubble author="assistant" text={markdown} />,
    );

    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(unsafeWindow().__braidXss).toBeUndefined();
    expect(container.querySelector('a[href^="javascript:"]')).toBeNull();

    expect(screen.getByRole("link", { name: "safe" })).toHaveAttribute(
      "href",
      "https://example.com",
    );
    expect(screen.getByRole("link", { name: "ctx" })).toHaveAttribute(
      "href",
      "braid-ctx://workspace/one",
    );
  });

  it("renders inline semantics in partial streaming markdown without throwing", () => {
    const partial = "Streaming **bold** text and an unclosed ```ts fence";
    let container: HTMLElement | null = null;
    expect(() => {
      container = render(
        <MessageBubble author="assistant" text={partial} />,
      ).container;
    }).not.toThrow();

    const strong =
      (container as HTMLElement | null)?.querySelector("strong") ?? null;
    expect(strong).not.toBeNull();
    expect(strong?.textContent).toContain("bold");
  });

  it("keeps raw HTML inside an inline code span byte-for-byte", () => {
    const { container } = render(
      <MessageBubble author="assistant" text="Use `<div>` literally." />,
    );
    const code = container.querySelector("code");
    expect(code).not.toBeNull();
    expect(code?.textContent).toBe("<div>");
  });

  it("preserves a fenced block inside a list item whose content contains an indented HTML tag", () => {
    const markdown = [
      "- example",
      "  ```ts",
      "  <div>",
      "  const value = 1;",
      "  ```",
    ].join("\n");

    const { container } = render(
      <MessageBubble author="assistant" text={markdown} />,
    );

    const code = container.querySelector("pre code");
    expect(code).not.toBeNull();
    expect(code?.textContent).toContain("<div>");
    expect(code?.textContent).toContain("const value = 1;");
    expect(code?.textContent).not.toContain("\\");
  });

  it("keeps line-leading HTML after container markers inert without swallowing following markdown", () => {
    delete unsafeWindow().__braidXss;
    const markdown = [
      "- <p>x</p>",
      "  [safe](https://example.com)",
      "> <script>window.__braidXss = 1</script>",
      "> [ctx](braid-ctx://workspace/one)",
    ].join("\n");

    const { container } = render(
      <MessageBubble author="assistant" text={markdown} />,
    );

    expect(container.querySelector("script")).toBeNull();
    expect(unsafeWindow().__braidXss).toBeUndefined();
    expect(container.textContent).toContain("<p>x</p>");
    expect(container.textContent).toContain("window.__braidXss");
    expect(screen.getByRole("link", { name: "safe" })).toHaveAttribute(
      "href",
      "https://example.com",
    );
    expect(screen.getByRole("link", { name: "ctx" })).toHaveAttribute(
      "href",
      "braid-ctx://workspace/one",
    );
  });

  it("handles deeply nested container prefixes in linear time without backtracking", () => {
    const deep = `${"> ".repeat(40)}plain text without opener`;
    const start = performance.now();
    const { container } = render(<MarkdownText text={deep} />);
    const elapsedMs = performance.now() - start;
    expect(container.textContent).toContain("plain text without opener");
    expect(elapsedMs).toBeLessThan(200);
  });

  it("defers synchronous Markdown parsing for oversized payloads behind an opt-in button", () => {
    const huge = `heading\n\n${"a".repeat(100_050)}`;
    const { container } = render(<MarkdownText text={huge} />);
    expect(container.querySelector("pre")).not.toBeNull();
    expect(
      screen.getByRole("button", { name: /Render formatted Markdown/i }),
    ).toBeInTheDocument();
  });
});

describe("assistant code blocks", () => {
  it("AC-014 labels each fenced block and gives it its own copy and wrap controls", () => {
    const markdown = [
      "```ts",
      "const answer: number = 42;",
      "```",
      "",
      "```",
      "plain block content",
      "```",
    ].join("\n");

    const { container } = render(<MarkdownText text={markdown} />);

    expect(container.querySelectorAll("pre")).toHaveLength(2);
    expect(container.textContent).toMatch(/typescript|\bts\b/i);
    // A fence without a language still gets the neutral `code` label.
    expect(
      [...container.querySelectorAll("*")].some(
        (node) =>
          node.children.length === 0 && node.textContent?.trim() === "code",
      ),
    ).toBe(true);

    const copyButtons = within(container).queryAllByRole("button", {
      name: /copy/i,
    });
    expect(copyButtons).toHaveLength(2);
    const wraps = [
      ...within(container).queryAllByRole("button", { name: /wrap/i }),
      ...within(container).queryAllByRole("checkbox", { name: /wrap/i }),
    ];
    expect(wraps).toHaveLength(2);

    fireEvent.click(wraps[0]!);
    const pressed = (element: HTMLElement) =>
      element.getAttribute("aria-pressed") === "true" ||
      (element as HTMLInputElement).checked === true;
    expect(pressed(wraps[0]!)).toBe(true);
    expect(pressed(wraps[1]!)).toBe(false);
  });

  it("AC-014 reports a rejected clipboard write without changing the block", async () => {
    const descriptor = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      const { container } = render(
        <MarkdownText text={"```ts\nconst value = 7;\n```"} />,
      );
      const copy = within(container).getByRole("button", { name: /copy/i });
      fireEvent.click(copy);

      await waitFor(() =>
        expect(container.textContent).toMatch(
          /copy failed|could not copy|copy error/i,
        ),
      );
      expect(writeText).toHaveBeenCalled();
      expect(container.querySelector("pre code")?.textContent).toContain(
        "const value = 7;",
      );
    } finally {
      if (descriptor) {
        Object.defineProperty(navigator, "clipboard", descriptor);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });
});

describe("safe details subset", () => {
  it("AC-015 renders details collapsed, opens it and renders Markdown inside", () => {
    const markdown = [
      "<details>",
      "<summary>**More**</summary>",
      "Body with **bold** and [link](https://example.com)",
      "</details>",
    ].join("\n");

    const { container } = render(<MarkdownText text={markdown} />);
    const details = container.querySelector("details");
    expect(details, "the narrow details subset should render").not.toBeNull();
    expect(details).not.toHaveAttribute("open");

    const summary = within(details as HTMLElement).getByText("More");
    expect(summary.closest("strong")).not.toBeNull();

    fireEvent.click(within(details as HTMLElement).getByText("More"));
    expect(details).toHaveAttribute("open");
    expect(
      within(details as HTMLElement)
        .getByText("bold")
        .closest("strong"),
    ).not.toBeNull();
    expect(
      within(details as HTMLElement).getByRole("link", { name: "link" }),
    ).toHaveAttribute("href", "https://example.com");
  });

  it("AC-015 renders a single-line inline details block collapsed and opens Markdown summary and body", () => {
    const exact = "<details><summary>More</summary>body</details>";
    const { container } = render(<MarkdownText text={exact} />);
    const details = container.querySelector("details");
    expect(
      details,
      "a single-line inline details block should render",
    ).not.toBeNull();
    expect(details).not.toHaveAttribute("open");
    expect(
      within(details as HTMLElement).getByText("More"),
    ).toBeInTheDocument();
    expect(
      within(details as HTMLElement).getByText("body"),
    ).toBeInTheDocument();

    fireEvent.click(within(details as HTMLElement).getByText("More"));
    expect(details).toHaveAttribute("open");

    // The inline summary and body still run through the Markdown renderer.
    const marked = render(
      <MarkdownText text="<details><summary>**Bold summary**</summary>**Bold body**</details>" />,
    );
    const markdownDetails = marked.container.querySelector(
      "details",
    ) as HTMLElement | null;
    expect(markdownDetails).not.toBeNull();
    expect(
      within(markdownDetails as HTMLElement)
        .getByText("Bold summary")
        .closest("strong"),
    ).not.toBeNull();
    expect(
      within(markdownDetails as HTMLElement)
        .getByText("Bold body")
        .closest("strong"),
    ).not.toBeNull();
  });

  it("AC-016 keeps other raw HTML inert including a details handler and summary script", () => {
    delete unsafeWindow().__braidXss;
    const markdown = [
      "<script>window.__braidXss = 1</script>",
      '<img src=x onerror="window.__braidXss = 2">',
      '<p style="color:red" onclick="window.__braidXss = 3">styled</p>',
      '<details ontoggle="window.__braidXss = 4"><summary>ok<script>window.__braidXss = 5</script></summary>safe body</details>',
    ].join("\n");

    const { container } = render(<MarkdownText text={markdown} />);

    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img[onerror]")).toBeNull();
    expect(container.querySelector("[style]")).toBeNull();
    expect(container.querySelector("[onclick]")).toBeNull();
    expect(container.querySelector("[ontoggle]")).toBeNull();
    expect(unsafeWindow().__braidXss).toBeUndefined();
    expect(container.textContent).toContain("safe body");
  });
});

describe("image lightbox", () => {
  function findLightbox(): HTMLElement | null {
    return (document.querySelector('[role="dialog"]') ??
      document.querySelector("[data-testid*=lightbox]") ??
      document.querySelector("[data-testid*=Lightbox]") ??
      document.querySelector("dialog")) as HTMLElement | null;
  }

  it("AC-017 opens an http(s) Markdown image in an Escape-dismissable lightbox", async () => {
    const markdown = [
      "![diagram](https://example.com/diagram.png)",
      "![insecure](http://example.com/insecure.png)",
      "![scheme](javascript:alert(1))",
      "![embedded](data:image/png;base64,AAAA)",
      "![relative](./local.png)",
    ].join("\n");

    const { container } = render(<MarkdownText text={markdown} />);

    const safe = within(container).getByRole("img", { name: "diagram" });
    expect(safe).toHaveAttribute("src", "https://example.com/diagram.png");
    expect(
      within(container).getByRole("img", { name: "insecure" }),
    ).toHaveAttribute("src", "http://example.com/insecure.png");
    expect(
      container.querySelector('img[src^="javascript:"], img[src^="data:"]'),
    ).toBeNull();

    fireEvent.click(safe);
    const lightbox = findLightbox();
    expect(
      lightbox,
      "activating a safe image should open a lightbox",
    ).not.toBeNull();
    expect(within(lightbox as HTMLElement).getByRole("img")).toHaveAttribute(
      "src",
      "https://example.com/diagram.png",
    );
    fireEvent.click(
      within(lightbox as HTMLElement).getByRole("button", { name: /close/i }),
    );
    expect(findLightbox()).toBeNull();

    fireEvent.click(safe);
    expect(findLightbox()).not.toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(findLightbox()).toBeNull());
  });

  it("AC-017 never turns a non-http(s) image source into a lightbox", () => {
    const { container } = render(
      <MarkdownText
        text={[
          "![scheme](javascript:alert(1))",
          "![embedded](data:image/png;base64,AAAA)",
          "![relative](./local.png)",
        ].join("\n")}
      />,
    );

    for (const alt of ["scheme", "embedded", "relative"]) {
      const image = container.querySelector(`img[alt="${alt}"]`);
      if (image) {
        fireEvent.click(image);
        expect(findLightbox()).toBeNull();
      }
    }
    expect(
      container.querySelector('img[src^="javascript:"], img[src^="data:"]'),
    ).toBeNull();
  });

  it("renders GitHub alerts and bold keyword contrast inside chat-markdown", () => {
    const { container } = render(
      <MarkdownText
        text={[
          "Key **Invariant** with `inline_token`.",
          "",
          "> [!WARNING]",
          "> Check rollback boundaries before merging.",
        ].join("\n")}
      />,
    );

    expect(container.querySelector(".chat-markdown")).not.toBeNull();
    const bold = screen.getByText("Invariant");
    expect(bold.tagName).toBe("STRONG");
    expect(bold.className).toMatch(/font-bold/);
    const alert = container.querySelector('[data-alert-kind="warning"]');
    expect(alert).not.toBeNull();
    expect(alert?.textContent).toContain("Warning");
    expect(alert?.textContent).toContain(
      "Check rollback boundaries before merging.",
    );
  });

  it("folds reasoning and tools into Worked for above the assistant answer", () => {
    const { container } = render(
      <MessageBubble
        author="assistant"
        text="Final polished answer."
        reasoning="Step 1: inspect timeline layout."
        startedAt={1_000}
        finishedAt={13_000}
        tools={[
          {
            tool_call_id: "t-1",
            name: "bash",
            category: "command",
            title: "pnpm test",
            status: "completed",
            output_preview: null,
            blob_sha256: null,
            started_at: 2_000,
            finished_at: 8_000,
          },
        ]}
      />,
    );

    const foldButton = screen.getByRole("button", { name: /worked for 12s/i });
    expect(foldButton).toHaveAttribute("aria-expanded", "false");
    expect(foldButton.textContent).toContain("Worked for 12s");
    expect(foldButton.textContent).toContain("Ran 1 command");
    // Reasoning stays hidden until the Worked-for fold is expanded.
    expect(
      screen.queryByText(/Step 1: inspect timeline layout\./),
    ).not.toBeInTheDocument();

    const answerNode = screen.getByText("Final polished answer.");
    // Worked-for disclosure renders above the assistant answer.
    expect(
      Boolean(
        foldButton.compareDocumentPosition(answerNode) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ),
    ).toBe(true);

    fireEvent.click(foldButton);
    expect(foldButton).toHaveAttribute("aria-expanded", "true");
    const reasoningDetails = container.querySelector(
      "details[data-work-reasoning]",
    ) as HTMLDetailsElement | null;
    expect(reasoningDetails).not.toBeNull();
    expect(reasoningDetails?.open).toBe(false);
    expect(screen.getByText("pnpm test")).toBeInTheDocument();
  });

  it("labels a finished thought and previews an untitled tool input", () => {
    render(
      <MessageBubble
        author="assistant"
        text="Done."
        reasoning="Checked the layout."
        startedAt={1_000}
        finishedAt={2_000}
        tools={[
          {
            tool_call_id: "t-1",
            name: "execute",
            category: "unknown",
            title: null,
            status: "completed",
            output_preview: null,
            blob_sha256: null,
            input: '{"code":"const r = await tools.search({query: \\"x\\"});"}',
            input_truncated: false,
            started_at: 1_100,
            finished_at: 1_500,
          },
        ]}
      />,
    );

    fireEvent.click(
      screen.getByRole("button", { name: /worked for 1(\.0)?s/i }),
    );
    expect(screen.getByText("Thought")).toBeInTheDocument();
    expect(screen.queryByText("Reasoning")).not.toBeInTheDocument();
    expect(screen.getByText("execute")).toBeInTheDocument();
    expect(
      screen.getByText(/const r = await tools\.search/),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByText("execute").closest("button") as Element);
    expect(screen.getByText("Code")).toBeInTheDocument();
  });

  it("formats work durations cleanly across ms, s, m and h without 60s rollover", () => {
    expect(formatWorkDuration(0, 420)).toBe("420ms");
    expect(formatWorkDuration(0, 1_240)).toBe("1.2s");
    expect(formatWorkDuration(0, 9_960)).toBe("10s");
    expect(formatWorkDuration(0, 59_600)).toBe("1m");
    expect(formatWorkDuration(0, 135_000)).toBe("2m 15s");
    expect(formatWorkDuration(0, 3_725_000)).toBe("1h 2m 5s");
  });

  it("maps extended code languages and labels cleanly", () => {
    expect(highlightLanguage("dockerfile")).toBe("docker");
    expect(highlightLanguage("c++")).toBe("cpp");
    expect(highlightLanguage("patch")).toBe("diff");
    expect(codeLanguageLabel("dockerfile")).toBe("Dockerfile");
    expect(codeLanguageLabel("sql")).toBe("SQL");
    expect(codeLanguageLabel("")).toBe("code");
  });

  it("extracts fence title metadata for code block headers", () => {
    const { container } = render(
      <MarkdownText
        text={[
          "```tsx title=src/components/agentic/work-log.tsx",
          "export const answer = 42;",
          "```",
        ].join("\n")}
      />,
    );

    const block = container.querySelector(
      '.chat-markdown-codeblock[data-language="tsx"]',
    );
    expect(block).not.toBeNull();
    expect(block?.textContent).toContain("src/components/agentic/work-log.tsx");
  });

  it("ignores inline code <details> mentions before a real disclosure block", () => {
    const { container } = render(
      <MarkdownText
        text={[
          "Inline mention of `<details>` stays intact.",
          "",
          "```rust",
          "fn keep_me() {}",
          "```",
          "",
          "<details>",
          "<summary>Real disclosure</summary>",
          "Disclosure body.",
          "</details>",
        ].join("\n")}
      />,
    );

    expect(
      container.querySelector('.chat-markdown-codeblock[data-language="rust"]'),
    ).not.toBeNull();
    expect(screen.getByText("fn keep_me() {}")).toBeInTheDocument();
    expect(screen.getByText("Real disclosure")).toBeInTheDocument();
  });
});

describe("file path pills", () => {
  function renderWithHandlers(text: string) {
    const onOpenFile = vi.fn();
    const onOpenDiff = vi.fn();
    const result = render(
      <MarkdownText
        text={text}
        onOpenFile={onOpenFile}
        onOpenDiff={onOpenDiff}
      />,
    );
    return { ...result, onOpenFile, onOpenDiff };
  }

  it("turns a prose path into a base-name pill that opens the file tab", () => {
    const { onOpenFile, onOpenDiff } = renderWithHandlers(
      "See src/features/review/tabs.ts for details.",
    );

    const pill = screen.getByRole("button", {
      name: "Open src/features/review/tabs.ts in a tab",
    });
    expect(pill.textContent).toBe("tabs.ts");
    expect(pill).toHaveAttribute("title", "src/features/review/tabs.ts");

    fireEvent.click(pill);
    expect(onOpenFile).toHaveBeenCalledWith(
      "src/features/review/tabs.ts",
      null,
      { external: false },
    );
    expect(onOpenDiff).not.toHaveBeenCalled();
  });

  it("asks for the external handler on a Cmd click", () => {
    const { onOpenFile } = renderWithHandlers(
      "See src/features/review/tabs.ts for details.",
    );

    const pill = screen.getByRole("button", {
      name: "Open src/features/review/tabs.ts in a tab",
    });
    fireEvent.click(pill, { metaKey: true });
    expect(onOpenFile).toHaveBeenCalledWith(
      "src/features/review/tabs.ts",
      null,
      { external: true },
    );
  });

  it("asks for the external handler on a Ctrl click", () => {
    const { onOpenFile } = renderWithHandlers(
      "The crash is at src/app/App.tsx:412 in the run.",
    );

    const pill = screen.getByRole("button", {
      name: "Open src/app/App.tsx in a tab",
    });
    fireEvent.click(pill, { ctrlKey: true });
    expect(onOpenFile).toHaveBeenCalledWith("src/app/App.tsx", 412, {
      external: true,
    });
  });

  it("opens a path with a line suffix at that line", () => {
    const { onOpenFile } = renderWithHandlers(
      "The crash is at src/app/App.tsx:412 in the run.",
    );

    const pill = screen.getByRole("button", {
      name: "Open src/app/App.tsx in a tab",
    });
    expect(pill.textContent).toBe("App.tsx");
    fireEvent.click(pill);
    expect(onOpenFile).toHaveBeenCalledWith("src/app/App.tsx", 412, {
      external: false,
    });
  });

  it("turns a path-only inline code span into a pill and leaves other code spans", () => {
    const { container } = renderWithHandlers(
      "Edit `src/a.ts` but keep `const value = 1` as code.",
    );

    const pill = screen.getByRole("button", {
      name: "Open src/a.ts in a tab",
    });
    expect(pill.textContent).toBe("a.ts");

    const code = container.querySelector("code");
    expect(code?.textContent).toBe("const value = 1");
    expect(container.textContent).not.toContain("`src/a.ts`");
  });

  it("renders a path run as one change summary whose pills open the review diff", () => {
    const { onOpenFile, onOpenDiff } = renderWithHandlers(
      ["- src/a.ts", "- src/app/b.ts", "- src/app/c.ts"].join("\n"),
    );

    expect(screen.getByText("Changed files · 3 files")).toBeInTheDocument();
    const pills = screen.getAllByRole("button", {
      name: /^Open review diff for /,
    });
    expect(pills).toHaveLength(3);
    expect(pills[0]?.textContent).toBe("a.ts");

    const paths = ["src/a.ts", "src/app/b.ts", "src/app/c.ts"];
    for (const pill of pills) {
      fireEvent.click(pill);
    }
    for (const [index, path] of paths.entries()) {
      expect(onOpenDiff).toHaveBeenNthCalledWith(index + 1, path);
    }
    expect(onOpenFile).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Open full diff" }));
    expect(onOpenDiff).toHaveBeenLastCalledWith();
  });

  it("detects a table with at least two path rows as a change summary", () => {
    renderWithHandlers(
      [
        "| File | Change |",
        "| --- | --- |",
        "| src/a.ts | +1 |",
        "| src/app/b.ts | +2 |",
      ].join("\n"),
    );

    expect(screen.getByText("Changed files · 2 files")).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: "Open review diff for src/app/b.ts",
      }),
    ).toBeInTheDocument();
  });

  it("renders a table path run as a real table inside the change summary", () => {
    const { container } = renderWithHandlers(
      [
        "| File | Change |",
        "| --- | --- |",
        "| src/a.ts | +1 |",
        "| src/app/b.ts | +2 |",
      ].join("\n"),
    );

    expect(screen.getByText("Changed files · 2 files")).toBeInTheDocument();
    const table = screen.getByRole("table");
    expect(
      within(table).getByRole("columnheader", { name: "File" }),
    ).toBeInTheDocument();
    const pills = within(table).getAllByRole("button", {
      name: /^Open review diff for /,
    });
    expect(pills.map((pill) => pill.textContent)).toEqual(["a.ts", "b.ts"]);
    expect(container.textContent).not.toContain("|");
  });

  it("keeps a single path line as a plain file pill", () => {
    renderWithHandlers("src/a.ts");

    expect(screen.queryByText(/Changed files/)).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Open src/a.ts in a tab" }),
    ).toBeInTheDocument();
  });

  it("leaves prose, links, fenced code and out-of-workspace paths untouched", () => {
    const { container } = renderWithHandlers(
      [
        "Versions 1.2.3 and e.g. stay prose.",
        "A ratio a/b stays prose.",
        "The URL https://example.com/a.ts stays a link.",
        "A parent path ../outside.ts stays prose.",
        "An absolute /etc/passwd stays prose.",
        "",
        "```ts",
        'const file = "src/a.ts";',
        "```",
        "",
        "Keep [x](src/a.ts) as a link.",
      ].join("\n"),
    );

    expect(
      within(container).queryAllByRole("button", { name: /^Open / }),
    ).toHaveLength(0);
    expect(container.textContent).toContain("1.2.3");
    expect(container.textContent).toContain("e.g.");
    expect(container.textContent).toContain("a/b");
    expect(container.textContent).toContain("../outside.ts");
    expect(container.textContent).toContain("/etc/passwd");
    expect(container.querySelector("pre code")?.textContent).toContain(
      "src/a.ts",
    );
    expect(screen.getByRole("link", { name: "x" })).toHaveAttribute(
      "href",
      "src/a.ts",
    );
  });

  it("renders no pills at all when no handler is passed", () => {
    const { container } = render(
      <MarkdownText text="See src/features/review/tabs.ts for details." />,
    );

    expect(container.querySelector("button")).toBeNull();
    expect(container.textContent).toContain(
      "src/features/review/tabs.ts for details.",
    );
    expect(container.textContent).not.toContain("Changed files");
  });

  it("keeps the full path as text when only the diff handler is available", () => {
    const onOpenDiff = vi.fn();
    const { container } = render(
      <MarkdownText text="Edit src/a.ts now" onOpenDiff={onOpenDiff} />,
    );

    expect(container.querySelector("button")).toBeNull();
    expect(container.textContent).toContain("Edit src/a.ts now");
  });

  it("shows summary paths in full and hides Open full diff without a diff handler", () => {
    const onOpenFile = vi.fn();
    const { container } = render(
      <MarkdownText
        text={["- src/a.ts", "- src/app/b.ts"].join("\n")}
        onOpenFile={onOpenFile}
      />,
    );

    expect(screen.getByText("Changed files · 2 files")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Open full diff" }),
    ).not.toBeInTheDocument();
    expect(within(container).queryAllByRole("button")).toHaveLength(0);
    expect(container.textContent).toContain("src/a.ts");
    expect(container.textContent).toContain("src/app/b.ts");
  });
});

describe("summarizeChangedFiles control", () => {
  it("keeps each path in a run as a clickable file pill when disabled", () => {
    const onOpenFile = vi.fn();
    const { container } = render(
      <MarkdownText
        text={["- src/a.ts", "- src/app/b.ts", "- src/app/c.ts"].join("\n")}
        onOpenFile={onOpenFile}
        summarizeChangedFiles={false}
      />,
    );

    expect(screen.queryByText(/Changed files/)).not.toBeInTheDocument();
    const pills = within(container).getAllByRole("button", {
      name: /^Open .* in a tab$/,
    });
    expect(pills).toHaveLength(3);
    expect(pills[0]).toHaveAccessibleName("Open src/a.ts in a tab");
    expect(pills[0]?.textContent).toBe("a.ts");

    fireEvent.click(pills[1]!);
    expect(onOpenFile).toHaveBeenCalledWith("src/app/b.ts", null, {
      external: false,
    });
  });

  it("renders a pure path fenced block as an ordinary code block when disabled", () => {
    const text = ["```", "src/a.ts", "src/app/b.ts", "```"].join("\n");
    const { container, rerender } = render(
      <MarkdownText text={text} summarizeChangedFiles={false} />,
    );

    expect(container.querySelector("[data-commit-files-summary]")).toBeNull();
    expect(container.textContent).not.toContain("Changed files");
    const code = container.querySelector("pre code");
    expect(code).not.toBeNull();
    expect(code?.textContent).toContain("src/a.ts");
    expect(code?.textContent).toContain("src/app/b.ts");

    rerender(<MarkdownText text={text} />);
    expect(
      container.querySelector("[data-commit-files-summary]"),
    ).not.toBeNull();
    expect(container.textContent).toContain("Changed files");
  });

  it("keeps prepareMarkdown cache results distinct for each summarizeChangedFiles value", () => {
    const pathRun = ["- src/cache-one.ts", "- src/cache-two.ts"].join("\n");

    const summarized = render(
      <MarkdownText
        text={pathRun}
        onOpenFile={vi.fn()}
        summarizeChangedFiles
      />,
    );
    expect(summarized.getByText("Changed files · 2 files")).toBeInTheDocument();
    summarized.unmount();

    const pills = render(
      <MarkdownText
        text={pathRun}
        onOpenFile={vi.fn()}
        summarizeChangedFiles={false}
      />,
    );
    expect(pills.queryByText(/Changed files/)).not.toBeInTheDocument();
    expect(
      pills.getByRole("button", { name: "Open src/cache-one.ts in a tab" }),
    ).toBeInTheDocument();
    pills.unmount();

    // Reverse order on a second text proves the key differs in both directions.
    const reverseText = [
      "```",
      "src/reverse-one.ts",
      "src/reverse-two.ts",
      "```",
    ].join("\n");
    const plain = render(
      <MarkdownText text={reverseText} summarizeChangedFiles={false} />,
    );
    expect(
      plain.container.querySelector("[data-commit-files-summary]"),
    ).toBeNull();
    plain.unmount();

    const card = render(
      <MarkdownText text={reverseText} summarizeChangedFiles />,
    );
    expect(
      card.container.querySelector("[data-commit-files-summary]"),
    ).not.toBeNull();
  });

  it("passes summarizeChangedFiles={false} through MessageBubble to the assistant body", () => {
    const { container } = render(
      <MessageBubble
        author="assistant"
        text={["- src/a.ts", "- src/b.ts"].join("\n")}
        onOpenFile={vi.fn()}
        summarizeChangedFiles={false}
      />,
    );

    expect(screen.queryByText(/Changed files/)).not.toBeInTheDocument();
    expect(
      within(container).getByRole("button", { name: "Open src/a.ts in a tab" }),
    ).toBeInTheDocument();
  });

  it("does not auto-format completion reports on MessageBubble unless enabled", () => {
    const text = ["## Status", "Completed", "", "## Summary", "Done."].join(
      "\n",
    );

    const plain = render(<MessageBubble author="assistant" text={text} />);
    expect(
      plain.container.querySelector("[data-completion-report]"),
    ).toBeNull();
    expect(plain.container.textContent).toContain("Completed");
    plain.unmount();

    const enhanced = render(
      <MessageBubble author="assistant" text={text} enhanceCompletionReport />,
    );
    expect(
      enhanced.container.querySelector("[data-completion-report]"),
    ).not.toBeNull();
    expect(enhanced.container.textContent).toContain("Completed");
  });

  it("inherits summarizeChangedFiles={false} into a details body path list", () => {
    const { container } = render(
      <MarkdownText
        text={[
          "<details>",
          "<summary>More</summary>",
          "- src/a.ts",
          "- src/b.ts",
          "</details>",
        ].join("\n")}
        summarizeChangedFiles={false}
        onOpenFile={vi.fn()}
      />,
    );

    expect(screen.queryByText(/Changed files/)).not.toBeInTheDocument();
    expect(
      within(container)
        .getAllByRole("button", { name: /^Open .* in a tab$/ })
        .map((pill) => pill.getAttribute("aria-label")),
    ).toEqual(["Open src/a.ts in a tab", "Open src/b.ts in a tab"]);
  });

  it("inherits summarizeChangedFiles={false} into a details body path fenced block", () => {
    const { container } = render(
      <MarkdownText
        text={[
          "<details>",
          "<summary>More</summary>",
          "```",
          "src/a.ts",
          "src/b.ts",
          "```",
          "</details>",
        ].join("\n")}
        summarizeChangedFiles={false}
      />,
    );

    expect(container.querySelector("[data-commit-files-summary]")).toBeNull();
    expect(container.textContent).not.toContain("Changed files");
    const code = container.querySelector("pre code");
    expect(code).not.toBeNull();
    expect(code?.textContent).toContain("src/a.ts");
    expect(code?.textContent).toContain("src/b.ts");
  });

  it("never summarizes reasoning fenced paths into changed files", () => {
    const reasoning = ["```", "src/a.ts", "src/b.ts", "```"].join("\n");
    const { container } = render(
      <ThoughtRow reasoning={reasoning} defaultExpanded />,
    );

    expect(container.querySelector("details")).toHaveAttribute("open");
    expect(container.querySelector("[data-commit-files-summary]")).toBeNull();
    expect(container.textContent).not.toContain("Changed files");
    const code = container.querySelector("pre code");
    expect(code).not.toBeNull();
    expect(code?.textContent).toContain("src/a.ts");
    expect(code?.textContent).toContain("src/b.ts");
  });

  it("passes summarizeChangedFiles={false} through CompletionReportBlock", () => {
    const { container } = render(
      <MarkdownText
        text={[
          "## Status",
          "Done",
          "",
          "## Summary",
          "- src/a.ts",
          "- src/b.ts",
        ].join("\n")}
        enhanceCompletionReport
        summarizeChangedFiles={false}
        onOpenFile={vi.fn()}
      />,
    );

    const report = container.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    expect(
      within(report as HTMLElement).queryByText(/Changed files/),
    ).not.toBeInTheDocument();
    expect(
      within(report as HTMLElement)
        .getAllByRole("button", { name: /^Open .* in a tab$/ })
        .map((pill) => pill.getAttribute("aria-label")),
    ).toEqual(["Open src/a.ts in a tab", "Open src/b.ts in a tab"]);
  });
});

describe("streaming Markdown", () => {
  it("splits stable blocks at top-level blank lines without cutting fenced code", () => {
    const text = [
      "```ts",
      "const a = 1;",
      "",
      "const b = 2;",
      "```",
      "",
      "After fence.",
      "",
      "Still typing **bold",
    ].join("\n");
    const split = splitStreamingMarkdown(text);
    expect(split.stablePrefix).toBe(
      "```ts\nconst a = 1;\n\nconst b = 2;\n```\n\nAfter fence.\n\n",
    );
    expect(split.activeTail).toBe("Still typing **bold");
    expect(splitStableMarkdownBlocks(split.stablePrefix)).toEqual([
      "```ts\nconst a = 1;\n\nconst b = 2;\n```",
      "After fence.",
    ]);
  });

  it("shows the active tail as plain text and settles it after a 150ms quiet period", () => {
    vi.useFakeTimers();
    try {
      const text = "Stable paragraph.\n\n**bold**";
      const { container, rerender } = render(
        <MarkdownText text={text} streaming />,
      );
      expect(screen.getByText("Stable paragraph.").tagName).toBe("P");
      const tail = container.querySelector("[data-streaming-tail]");
      expect(tail?.textContent).toBe("**bold**");
      expect(
        container.querySelector("strong"),
        "the active tail is not parsed while streaming",
      ).toBeNull();

      act(() => {
        vi.advanceTimersByTime(STREAM_MARKDOWN_DEBOUNCE_MS);
      });
      expect(container.querySelector("strong")?.textContent).toBe("bold");
      expect(container.querySelector("[data-streaming-tail]")).toBeNull();

      // A newer delta returns the tail to immediate plain text and restarts
      // the trailing debounce instead of parsing every frame.
      rerender(
        <MarkdownText
          text={"Stable paragraph.\n\n**bold**\n\n*more*"}
          streaming
        />,
      );
      expect(
        container.querySelector("[data-streaming-tail]")?.textContent,
      ).toBe("*more*");
      expect(container.querySelector("em")).toBeNull();

      // Once the turn finishes, the full parser owns the message again.
      rerender(
        <MarkdownText
          text={"Stable paragraph.\n\n**bold**\n\n*more*"}
          streaming={false}
        />,
      );
      expect(container.querySelector("strong")?.textContent).toBe("bold");
      expect(container.querySelector("em")?.textContent).toBe("more");
    } finally {
      vi.useRealTimers();
    }
  });

  it("skips prepareMarkdown entirely for payloads over 100 KB and shows a bounded preview", () => {
    const huge = `# Heading\n\n${"b".repeat(100_100)}`;
    const { container } = render(<MarkdownText text={huge} />);
    const pre = container.querySelector("pre");
    expect(pre).not.toBeNull();
    expect(pre?.textContent?.length ?? 0).toBeLessThan(huge.length);
    expect(
      screen.getByRole("button", { name: /Render formatted Markdown/i }),
    ).toBeInTheDocument();
  });
});

describe("session link interception", () => {
  it("routes an https Markdown link through the provider and prevents default navigation", () => {
    const opener = vi.fn(() => true);
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    try {
      render(
        <SessionLinkProvider value={opener}>
          <MessageBubble
            author="assistant"
            text="See [docs](https://example.com/docs) for details."
          />
        </SessionLinkProvider>,
      );

      const link = screen.getByRole("link", { name: "docs" });
      expect(link).toHaveAttribute("href", "https://example.com/docs");
      expect(link).toHaveAttribute("rel", "noopener noreferrer");
      expect(clickPrevented(link)).toBe(true);
      expect(opener).toHaveBeenCalledWith("https://example.com/docs");
      expect(openSpy).not.toHaveBeenCalled();
    } finally {
      openSpy.mockRestore();
    }
  });

  it("routes a URL-only inline code span through the provider as a real link", () => {
    const opener = vi.fn(() => true);
    render(
      <SessionLinkProvider value={opener}>
        <MarkdownText text="服务地址：`http://127.0.0.1:17420`。" />
      </SessionLinkProvider>,
    );

    const link = screen.getByRole("link", {
      name: "http://127.0.0.1:17420",
    });
    expect(link).toHaveAttribute("href", "http://127.0.0.1:17420");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(clickPrevented(link)).toBe(true);
    expect(opener).toHaveBeenCalledWith("http://127.0.0.1:17420");
  });

  it("keeps ordinary inline code and fenced URL code inert", () => {
    const opener = vi.fn(() => true);
    render(
      <SessionLinkProvider value={opener}>
        <MarkdownText
          text={[
            "Keep `const value = 1` as code.",
            "```",
            "http://127.0.0.1:17420",
            "```",
          ].join("\n")}
        />
      </SessionLinkProvider>,
    );

    expect(screen.queryByRole("link")).not.toBeInTheDocument();
    expect(opener).not.toHaveBeenCalled();
  });

  it("leaves the anchor default intact when the provider opener declines the link", () => {
    const opener = vi.fn(() => false);
    render(
      <SessionLinkProvider value={opener}>
        <MarkdownText text="See [docs](https://example.com/docs)." />
      </SessionLinkProvider>,
    );

    const link = screen.getByRole("link", { name: "docs" });
    expect(clickPrevented(link)).toBe(false);
    expect(opener).toHaveBeenCalledWith("https://example.com/docs");
  });

  it("routes a middle-click on an https Markdown link through the provider", () => {
    const opener = vi.fn(() => true);
    render(
      <SessionLinkProvider value={opener}>
        <MarkdownText text="See [docs](https://example.com/docs)." />
      </SessionLinkProvider>,
    );

    const link = screen.getByRole("link", { name: "docs" });
    const event = middleClick(link);
    expect(event.defaultPrevented).toBe(true);
    expect(opener).toHaveBeenCalledWith("https://example.com/docs");
  });

  it("never calls the opener for mailto, relative or braid-ctx links", () => {
    const opener = vi.fn(() => true);
    render(
      <SessionLinkProvider value={opener}>
        <MarkdownText
          text={[
            "[mail](mailto:hi@example.com)",
            "[relative](./notes.md)",
            "[anchor](#section)",
            "[ctx](braid-ctx://workspace/one)",
          ].join(" ")}
        />
      </SessionLinkProvider>,
    );

    for (const name of ["mail", "relative", "anchor", "ctx"]) {
      const link = screen.getByRole("link", { name });
      expect(clickPrevented(link), `${name} stays a normal link`).toBe(false);
    }
    expect(opener).not.toHaveBeenCalled();
  });

  it("keeps a normal anchor without a session link provider", () => {
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    try {
      render(
        <MessageBubble
          author="assistant"
          text="See [docs](https://example.com/docs)."
        />,
      );

      const link = screen.getByRole("link", { name: "docs" });
      expect(link).toHaveAttribute("href", "https://example.com/docs");
      expect(link).toHaveAttribute("rel", "noopener noreferrer");
      expect(link).not.toHaveAttribute("target");
      expect(openSpy).not.toHaveBeenCalled();
    } finally {
      openSpy.mockRestore();
    }
  });

  it("routes a web_search evidence link through the provider", () => {
    const opener = vi.fn(() => true);
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    try {
      render(
        <SessionLinkProvider value={opener}>
          <ToolCallInspector tool={webSearchTool()} />
        </SessionLinkProvider>,
      );

      const link = screen.getByRole("link", { name: /Ownership chapter/i });
      expect(link).toHaveAttribute("href", WEB_SEARCH_URL);
      expect(link).not.toHaveAttribute("target");
      expect(clickPrevented(link)).toBe(true);
      expect(opener).toHaveBeenCalledWith(WEB_SEARCH_URL);
      expect(openSpy).not.toHaveBeenCalled();
    } finally {
      openSpy.mockRestore();
    }
  });

  it("routes a web_fetch evidence link through the provider on click and middle-click", () => {
    const opener = vi.fn(() => true);
    render(
      <SessionLinkProvider value={opener}>
        <ToolCallInspector tool={webFetchTool()} />
      </SessionLinkProvider>,
    );

    const link = screen.getByRole("link", {
      name: "https://example.com/docs",
    });
    expect(link).not.toHaveAttribute("target");
    expect(clickPrevented(link)).toBe(true);
    expect(middleClick(link).defaultPrevented).toBe(true);
    expect(opener).toHaveBeenNthCalledWith(1, "https://example.com/docs");
    expect(opener).toHaveBeenNthCalledWith(2, "https://example.com/docs");
  });

  it("keeps target=_blank on tool evidence links without a provider", () => {
    render(<ToolCallInspector tool={webSearchTool()} />);

    const link = screen.getByRole("link", { name: /Ownership chapter/i });
    expect(link).toHaveAttribute("target", "_blank");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
  });
});

describe("nested scroll containment", () => {
  it("lets vertical scrolling chain past the expanded ThoughtRow body", () => {
    const { container } = render(
      <ThoughtRow reasoning="Inspecting the layout." defaultExpanded />,
    );
    const body = container.querySelector("details > div");
    expect(body).toHaveClass("overflow-auto");
    expect(body).toHaveClass("overscroll-x-contain");
    expect(body).not.toHaveClass("overscroll-y-none");
  });

  it("lets vertical scrolling chain past the markdown table wrapper", () => {
    const { container } = render(
      <MarkdownText
        text={["| Name | Value |", "| --- | --- |", "| alpha | 1 |"].join("\n")}
      />,
    );
    const wrapper = container.querySelector(".chat-markdown-table-container");
    expect(wrapper).toHaveClass("overflow-x-auto");
    expect(wrapper).toHaveClass("overscroll-x-contain");
    expect(wrapper).not.toHaveClass("overscroll-y-none");
  });
});
