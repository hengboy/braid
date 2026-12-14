import { describe, expect, it } from "vitest";
import { suggestMarkdownFilename } from "@/lib/save-markdown";

const DATE = new Date(2026, 0, 5);

describe("suggestMarkdownFilename", () => {
  it("names the file after the prompt's first clause", () => {
    expect(
      suggestMarkdownFilename(
        "在会话详情中，将 Agent 的输出保存为 Markdown 文件",
        "",
        DATE,
      ),
    ).toBe("在会话详情中-20260105.md");
  });

  it("appends clauses while the first clause is too short", () => {
    expect(
      suggestMarkdownFilename("会话详情中，将 Agent 的输出…", "", DATE),
    ).toBe("会话详情中将Agent的输出-20260105.md");
  });

  it("keeps hyphenated words for an English prompt", () => {
    expect(
      suggestMarkdownFilename(
        "Please save this reply as a Markdown file",
        "",
        DATE,
      ),
    ).toBe("Please-save-this-20260105.md");
  });

  it("drops characters that are invalid in a file name", () => {
    const filename = suggestMarkdownFilename('a/b\\c:d*e?f"g<h>i|j', "", DATE);
    expect(filename).toBe("abcde-20260105.md");
    for (const char of '/\\:*?"<>|') {
      expect(filename).not.toContain(char);
    }
  });

  it("falls back to agent-reply when nothing usable remains", () => {
    expect(suggestMarkdownFilename("！！！？？。", "", DATE)).toBe(
      "agent-reply-20260105.md",
    );
  });

  it("falls back to the reply when the prompt is missing", () => {
    expect(suggestMarkdownFilename(null, "修复完成，请查看 diff", DATE)).toBe(
      "修复完成请查看diff-20260105.md",
    );
  });

  it("caps the topic at 20 characters", () => {
    const filename = suggestMarkdownFilename(
      "一二三四五六七八九十一二三四五六七八九十一二三",
      "",
      DATE,
    );
    expect(filename).toBe(
      "一二三四五六七八九十一二三四五六七八九十-20260105.md",
    );
    expect(filename.split("-")[0]).toHaveLength(20);
  });

  it("strips headings, emphasis, links and code before naming", () => {
    expect(
      suggestMarkdownFilename(
        "## 修复 **登录** 问题\n\n见 [文档](https://example.com)，以及 `code`",
        "",
        DATE,
      ),
    ).toBe("修复登录问题-20260105.md");
  });

  it("does not leave a doubled hyphen when the cut lands on one", () => {
    expect(
      suggestMarkdownFilename(
        "abcdefghijklmnopqrs-tuvwxyz more words",
        "",
        DATE,
      ),
    ).toBe("abcdefghijklmnopqrs-20260105.md");
    expect(
      suggestMarkdownFilename(
        "一二三四五六七八九十一二三四五六七八九-abc",
        "",
        DATE,
      ),
    ).toBe("一二三四五六七八九十一二三四五六七八九-20260105.md");
  });

  it("zero-pads the month and day", () => {
    expect(suggestMarkdownFilename("hi", "", new Date(2026, 8, 9))).toBe(
      "hi-20260909.md",
    );
  });
});
