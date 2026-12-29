import { describe, expect, it } from "vitest";
import {
  isMarkdownDocumentReply,
  MARKDOWN_DOCUMENT_MIN_CHARS,
  parseMarkdownDocument,
} from "../components/agentic/markdown-document";

/** Exactly `count` non-whitespace characters. */
function filler(count: number): string {
  return "x".repeat(count);
}

describe("markdown-document detection", () => {
  it("exposes the 400 non-whitespace character floor", () => {
    expect(MARKDOWN_DOCUMENT_MIN_CHARS).toBe(400);
  });

  it("rejects a short reply even with a heading", () => {
    const text = `# Title\n\n${filler(100)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
    expect(isMarkdownDocumentReply(text)).toBe(false);
  });

  it("rejects a long reply without a heading", () => {
    const text = filler(600);
    expect(parseMarkdownDocument(text)).toBeNull();
    expect(isMarkdownDocumentReply(text)).toBe(false);
  });

  it("rejects a level-3 heading as the only heading", () => {
    const text = `### Subheading\n\n${filler(600)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
  });

  it("treats 399 non-whitespace characters as too short and 400 as enough", () => {
    const shortText = `# Title\n${filler(393)}`;
    const longText = `# Title\n${filler(394)}`;
    expect(shortText.replace(/\s/g, "").length).toBe(399);
    expect(longText.replace(/\s/g, "").length).toBe(400);
    expect(parseMarkdownDocument(shortText)).toBeNull();
    expect(parseMarkdownDocument(longText)).not.toBeNull();
  });

  it("counts non-whitespace characters, ignoring spaces and newlines", () => {
    const body = `${filler(100)} ${filler(100)}\n\n${filler(200)}`;
    const text = `# Title\n\n${body}`;
    expect(parseMarkdownDocument(text)?.charCount).toBe(406);
  });

  it("rejects a heading that only appears inside a backtick fence", () => {
    const text = `\`\`\`md\n# Not a heading\n\`\`\`\n\n${filler(600)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
    expect(isMarkdownDocumentReply(text)).toBe(false);
  });

  it("rejects a heading that only appears inside a tilde fence", () => {
    const text = `~~~md\n## Not a heading\n~~~\n\n${filler(600)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
  });

  it("accepts a heading outside fences in a long reply", () => {
    const text = `# Document title\n\n${filler(500)}`;
    const model = parseMarkdownDocument(text);
    expect(model).not.toBeNull();
    expect(model?.title).toBe("Document title");
    expect(isMarkdownDocumentReply(text)).toBe(true);
  });

  it("finds a heading after a closed fence and ignores the heading inside it", () => {
    const text = `\`\`\`\n# Fake\n\`\`\`\n\n## Real title\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("Real title");
  });
});

describe("markdown-document title extraction", () => {
  it("extracts an h1 title", () => {
    const text = `# Release plan\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("Release plan");
  });

  it("extracts an h2 title", () => {
    const text = `## Release plan\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("Release plan");
  });

  it("strips trailing closing hashes", () => {
    const text = `## Release plan ##\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("Release plan");
  });

  it("strips emphasis and backtick markers", () => {
    const text = `# **Release** \`plan\`\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("Release plan");
  });

  it("uses the first qualifying heading as the title", () => {
    const text = `# First\n\n## Second\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("First");
  });
});

describe("markdown-document content model", () => {
  const raw = [
    "# Release plan",
    "",
    "Intro paragraph with **bold** text.",
    "",
    "| Column | Value |",
    "| --- | --- |",
    "| alpha | beta |",
    "",
    "## Details",
    "",
    "```ts",
    "const value = 1;",
    "```",
    "",
    filler(500),
  ].join("\n");

  it("removes only the first heading line from preview when it starts the reply", () => {
    const model = parseMarkdownDocument(raw);
    expect(model).not.toBeNull();
    expect(model?.previewMarkdown.startsWith("Intro paragraph")).toBe(true);
    expect(model?.previewMarkdown).toBe(raw.split("\n").slice(2).join("\n"));
    expect(model?.previewMarkdown).toContain("## Details");
    expect(model?.previewMarkdown).toContain("| Column | Value |");
    expect(model?.previewMarkdown).toContain("```ts\nconst value = 1;\n```");
    expect(model?.previewMarkdown).not.toContain("# Release plan");
  });

  it("keeps the raw text exactly as passed", () => {
    const model = parseMarkdownDocument(raw);
    expect(model?.rawMarkdown).toBe(raw);
  });

  it("removes a mid-document heading line and keeps surrounding lines", () => {
    const text = `Intro line\n\n## Middle title\n\n${filler(500)}`;
    const model = parseMarkdownDocument(text);
    expect(model?.title).toBe("Middle title");
    expect(model?.previewMarkdown).toBe(
      ["Intro line", "", "", filler(500)].join("\n"),
    );
  });

  it("reports exact non-whitespace character count", () => {
    const model = parseMarkdownDocument(raw);
    expect(model?.charCount).toBe(raw.replace(/\s/g, "").length);
  });

  it("reports exact line count", () => {
    const model = parseMarkdownDocument(raw);
    expect(model?.lineCount).toBe(raw.split("\n").length);
  });

  it("handles null, undefined and empty input safely", () => {
    expect(parseMarkdownDocument("")).toBeNull();
    expect(parseMarkdownDocument(null as unknown as string)).toBeNull();
    expect(parseMarkdownDocument(undefined as unknown as string)).toBeNull();
    expect(isMarkdownDocumentReply("")).toBe(false);
    expect(isMarkdownDocumentReply(null as unknown as string)).toBe(false);
    expect(isMarkdownDocumentReply(undefined as unknown as string)).toBe(false);
  });
});

describe("markdown-document CRLF and CR handling", () => {
  it("qualifies a CRLF document and keeps raw exact with LF-normalized preview", () => {
    const raw = `# CRLF title\r\n\r\nIntro line\r\n\r\n${filler(500)}\r\n`;
    const model = parseMarkdownDocument(raw);
    expect(model).not.toBeNull();
    expect(model?.title).toBe("CRLF title");
    expect(model?.previewMarkdown).toBe(`Intro line\n\n${filler(500)}\n`);
    expect(model?.rawMarkdown).toBe(raw);
    expect(model?.rawMarkdown).toContain("\r\n");
    expect(model?.charCount).toBe(raw.replace(/\s/g, "").length);
    expect(model?.lineCount).toBe(6);
    expect(isMarkdownDocumentReply(raw)).toBe(true);
  });

  it("qualifies a CRLF h2 heading and cleans its title", () => {
    const raw = `## **Plan** ##\r\n\r\n${filler(500)}\r\n`;
    const model = parseMarkdownDocument(raw);
    expect(model?.title).toBe("Plan");
    expect(model?.rawMarkdown).toBe(raw);
  });

  it("ignores a heading inside a CRLF fenced code block", () => {
    const raw = `\`\`\`md\r\n# Fake\r\n\`\`\`\r\n\r\n${filler(500)}\r\n`;
    expect(parseMarkdownDocument(raw)).toBeNull();
    expect(isMarkdownDocumentReply(raw)).toBe(false);
  });

  it("handles lone CR line endings", () => {
    const raw = `# Title\r\rIntro\r\r${filler(500)}\r`;
    const model = parseMarkdownDocument(raw);
    expect(model?.title).toBe("Title");
    expect(model?.previewMarkdown).toBe(`Intro\n\n${filler(500)}\n`);
    expect(model?.rawMarkdown).toBe(raw);
    expect(model?.lineCount).toBe(6);
  });

  it("still enforces the 399/400 non-whitespace boundary with CRLF", () => {
    const shortRaw = `# Title\r\n${filler(393)}\r\n`;
    const longRaw = `# Title\r\n${filler(394)}\r\n`;
    expect(shortRaw.replace(/\s/g, "").length).toBe(399);
    expect(longRaw.replace(/\s/g, "").length).toBe(400);
    expect(parseMarkdownDocument(shortRaw)).toBeNull();
    expect(parseMarkdownDocument(longRaw)).not.toBeNull();
  });
});
