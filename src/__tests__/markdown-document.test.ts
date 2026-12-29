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

  it("rejects a short reply even with a formal heading", () => {
    const text = `# 实施方案\n\n${filler(100)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
    expect(isMarkdownDocumentReply(text)).toBe(false);
  });

  it("rejects a long reply without a heading", () => {
    const text = filler(600);
    expect(parseMarkdownDocument(text)).toBeNull();
    expect(isMarkdownDocumentReply(text)).toBe(false);
  });

  it("rejects a level-3 heading as the only heading", () => {
    const text = `### 实施方案\n\n${filler(600)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
  });

  it("treats 399 non-whitespace characters as too short and 400 as enough", () => {
    const header = "# 实施方案";
    const padding = 399 - header.replace(/\s/g, "").length;
    const shortText = `${header}\n${filler(padding)}`;
    const longText = `${header}\n${filler(padding + 1)}`;
    expect(shortText.replace(/\s/g, "").length).toBe(399);
    expect(longText.replace(/\s/g, "").length).toBe(400);
    expect(parseMarkdownDocument(shortText)).toBeNull();
    expect(parseMarkdownDocument(longText)).not.toBeNull();
  });

  it("counts non-whitespace characters, ignoring spaces and newlines", () => {
    const body = `${filler(100)} ${filler(100)}\n\n${filler(200)}`;
    const header = "# 实施方案";
    const text = `${header}\n\n${body}`;
    expect(parseMarkdownDocument(text)?.charCount).toBe(
      header.replace(/\s/g, "").length + 400,
    );
  });

  it("rejects a heading that only appears inside a backtick fence", () => {
    const text = `\`\`\`md\n# 实施方案\n\`\`\`\n\n${filler(600)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
    expect(isMarkdownDocumentReply(text)).toBe(false);
  });

  it("rejects a heading that only appears inside a tilde fence", () => {
    const text = `~~~md\n## 实施方案\n~~~\n\n${filler(600)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
  });

  it("accepts a formal heading outside fences in a long reply", () => {
    const text = `# 性能测试报告\n\n${filler(500)}`;
    const model = parseMarkdownDocument(text);
    expect(model).not.toBeNull();
    expect(model?.title).toBe("性能测试报告");
    expect(isMarkdownDocumentReply(text)).toBe(true);
  });

  it("finds a heading after a closed fence and ignores the heading inside it", () => {
    const text = `\`\`\`\n# 实施方案\n\`\`\`\n\n## 技术文档\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("技术文档");
  });
});

describe("markdown-document title extraction", () => {
  it("extracts an h1 title", () => {
    const text = `# 实施方案\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("实施方案");
  });

  it("extracts an h2 title", () => {
    const text = `## 实施方案\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("实施方案");
  });

  it("strips trailing closing hashes", () => {
    const text = `## 实施方案 ##\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("实施方案");
  });

  it("strips emphasis and backtick markers", () => {
    const text = `# **实施** \`方案\`\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("实施 方案");
  });

  it("uses the first heading as the title", () => {
    const text = `# 设计文档\n\n## 技术文档\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe("设计文档");
  });
});

describe("markdown-document content model", () => {
  const raw = [
    "# 实施方案",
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
    expect(model?.previewMarkdown).not.toContain("# 实施方案");
  });

  it("keeps the raw text exactly as passed", () => {
    const model = parseMarkdownDocument(raw);
    expect(model?.rawMarkdown).toBe(raw);
  });

  it("removes a mid-document heading line and keeps surrounding lines", () => {
    const text = `Intro line\n\n## 技术文档\n\n${filler(500)}`;
    const model = parseMarkdownDocument(text);
    expect(model?.title).toBe("技术文档");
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

describe("markdown-document content type gating", () => {
  it.each([
    "方案",
    "报告",
    "计划",
    "规范",
    "手册",
    "指南",
    "设计文档",
    "技术文档",
  ])("accepts a title containing the formal document keyword %s", (word) => {
    const text = `# ${word}\n\n${filler(500)}`;
    expect(parseMarkdownDocument(text)?.title).toBe(word);
  });

  it("keeps research and analysis reports when the title names a report", () => {
    for (const title of ["调研报告", "分析报告", "性能测试报告"]) {
      const text = `# ${title}\n\n${filler(500)}`;
      expect(parseMarkdownDocument(text)?.title).toBe(title);
    }
  });

  it.each([
    "调研总结",
    "Bug 探索：缓存失效原因",
    "缓存失效排查记录",
    "测试结果",
    "目前哪些内容会格式化成卡片？",
    "前端测试报告总结",
    "改造方案说明",
    "实施计划记录",
    "问答：卡片触发规则",
    "Release plan",
  ])("rejects summary, exploration and Q&A title %s", (title) => {
    const text = `# ${title}\n\n${filler(600)}`;
    expect(parseMarkdownDocument(text)).toBeNull();
    expect(isMarkdownDocumentReply(text)).toBe(false);
  });

  it("lets exclusion keywords override document keywords", () => {
    for (const title of ["性能测试报告总结", "改造方案说明", "实施计划记录"]) {
      const text = `# ${title}\n\n${filler(600)}`;
      expect(parseMarkdownDocument(text)).toBeNull();
    }
  });

  it("uses only the first heading for content type gating", () => {
    const excludedFirst = `# 调研总结\n\n## 实施方案\n\n${filler(500)}`;
    expect(parseMarkdownDocument(excludedFirst)).toBeNull();
    const acceptedFirst = `# 实施方案\n\n## 调研总结\n\n${filler(500)}`;
    expect(parseMarkdownDocument(acceptedFirst)?.title).toBe("实施方案");
  });
});

describe("markdown-document CRLF and CR handling", () => {
  it("qualifies a CRLF document and keeps raw exact with LF-normalized preview", () => {
    const raw = `# 实施方案\r\n\r\nIntro line\r\n\r\n${filler(500)}\r\n`;
    const model = parseMarkdownDocument(raw);
    expect(model).not.toBeNull();
    expect(model?.title).toBe("实施方案");
    expect(model?.previewMarkdown).toBe(`Intro line\n\n${filler(500)}\n`);
    expect(model?.rawMarkdown).toBe(raw);
    expect(model?.rawMarkdown).toContain("\r\n");
    expect(model?.charCount).toBe(raw.replace(/\s/g, "").length);
    expect(model?.lineCount).toBe(6);
    expect(isMarkdownDocumentReply(raw)).toBe(true);
  });

  it("qualifies a CRLF h2 heading and cleans its title", () => {
    const raw = `## **计划** ##\r\n\r\n${filler(500)}\r\n`;
    const model = parseMarkdownDocument(raw);
    expect(model?.title).toBe("计划");
    expect(model?.rawMarkdown).toBe(raw);
  });

  it("ignores a heading inside a CRLF fenced code block", () => {
    const raw = `\`\`\`md\r\n# 实施方案\r\n\`\`\`\r\n\r\n${filler(500)}\r\n`;
    expect(parseMarkdownDocument(raw)).toBeNull();
    expect(isMarkdownDocumentReply(raw)).toBe(false);
  });

  it("handles lone CR line endings", () => {
    const raw = `# 设计方案\r\rIntro\r\r${filler(500)}\r`;
    const model = parseMarkdownDocument(raw);
    expect(model?.title).toBe("设计方案");
    expect(model?.previewMarkdown).toBe(`Intro\n\n${filler(500)}\n`);
    expect(model?.rawMarkdown).toBe(raw);
    expect(model?.lineCount).toBe(6);
  });

  it("still enforces the 399/400 non-whitespace boundary with CRLF", () => {
    const header = "# 实施方案";
    const padding = 399 - header.replace(/\s/g, "").length;
    const shortRaw = `${header}\r\n${filler(padding)}\r\n`;
    const longRaw = `${header}\r\n${filler(padding + 1)}\r\n`;
    expect(shortRaw.replace(/\s/g, "").length).toBe(399);
    expect(longRaw.replace(/\s/g, "").length).toBe(400);
    expect(parseMarkdownDocument(shortRaw)).toBeNull();
    expect(parseMarkdownDocument(longRaw)).not.toBeNull();
  });
});
