import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MarkdownText } from "../components/agentic/markdown-text";
import { MessageBubble } from "../components/agentic/message-bubble";

type XssWindow = Window & { __braidXss?: number };

function unsafeWindow(): XssWindow {
  return window as XssWindow;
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
});
