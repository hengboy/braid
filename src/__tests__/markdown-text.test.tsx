import { render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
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
});
