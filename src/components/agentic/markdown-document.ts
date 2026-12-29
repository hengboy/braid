/**
 * Detects completed assistant replies that read as a formal Markdown document:
 * an ATX `#`/`##` heading outside fenced code blocks, a document-type keyword
 * in the first heading without an exploratory/summary/QA exclusion keyword,
 * and enough non-whitespace content to justify a card. Keeps the original text
 * intact for Raw/copy and offers a Preview with only the first heading removed.
 */

/** Minimum non-whitespace characters a reply needs to qualify as a document. */
export const MARKDOWN_DOCUMENT_MIN_CHARS = 400;

/** Title keywords that identify a formal document deliverable. */
const DOCUMENT_TITLE_KEYWORDS = [
  "方案",
  "报告",
  "计划",
  "规范",
  "手册",
  "指南",
  "设计文档",
  "技术文档",
];

/**
 * Title keywords for research, exploration, troubleshooting and Q&A summaries.
 * Exclusions take precedence over the document keywords.
 */
const EXCLUDED_TITLE_KEYWORDS = [
  "总结",
  "排查",
  "探索",
  "说明",
  "记录",
  "结果",
  "问答",
];

export type MarkdownDocumentModel = {
  title: string;
  previewMarkdown: string;
  rawMarkdown: string;
  charCount: number;
  lineCount: number;
};

type Fence = { char: string; length: number } | null;

const ATX_HEADING = /^ {0,3}(#{1,2})(?:[ \t]+(.*))?$/;
const FENCE_MARKER = /^\s*(`{3,}|~{3,})/;

/**
 * Advances fenced-code state for one line. `delimiter` reports whether the line
 * opens or closes a fence, so fenced lines never count as headings.
 */
function advanceFence(
  line: string,
  fence: Fence,
): { fence: Fence; delimiter: boolean } {
  const match = FENCE_MARKER.exec(line);
  const marker = match?.[1];
  if (!marker) {
    return { fence, delimiter: false };
  }
  const char = marker[0] ?? "";
  const rest = line.slice(match[0].length);
  if (!fence) {
    return { fence: { char, length: marker.length }, delimiter: true };
  }
  if (
    char === fence.char &&
    marker.length >= fence.length &&
    rest.trim() === ""
  ) {
    return { fence: null, delimiter: true };
  }
  return { fence, delimiter: false };
}

/** Splits on any Markdown line ending so CRLF and lone CR analyze like LF. */
function splitLines(text: string): string[] {
  return text.split(/\r\n|\r|\n/);
}

/** Cleans heading text: strips trailing closing hashes, `*` and backticks. */
function cleanHeadingText(raw: string): string {
  return raw
    .replace(/\s+#+\s*$/, "")
    .trim()
    .replace(/[*`]/g, "")
    .trim();
}

/** Whether a heading names a formal document rather than a summary or Q&A. */
function isFormalDocumentTitle(title: string): boolean {
  if (EXCLUDED_TITLE_KEYWORDS.some((word) => title.includes(word))) {
    return false;
  }
  return DOCUMENT_TITLE_KEYWORDS.some((word) => title.includes(word));
}

/**
 * Parses a reply as a Markdown document when it has an ATX `#`/`##` heading
 * outside fenced code whose text names a formal document (allow list without
 * any exclusion keyword), and at least `MARKDOWN_DOCUMENT_MIN_CHARS`
 * non-whitespace characters. Returns null when the reply does not qualify.
 */
export function parseMarkdownDocument(
  text: string,
): MarkdownDocumentModel | null {
  if (!text) {
    return null;
  }
  const charCount = text.replace(/\s/g, "").length;
  if (charCount < MARKDOWN_DOCUMENT_MIN_CHARS) {
    return null;
  }
  const lines = splitLines(text);
  let fence: Fence = null;
  let headingIndex = -1;
  let title = "";
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index] ?? "";
    const step = advanceFence(line, fence);
    fence = step.fence;
    if (step.delimiter || step.fence !== null) {
      continue;
    }
    const match = ATX_HEADING.exec(line);
    if (!match) {
      continue;
    }
    headingIndex = index;
    title = cleanHeadingText(match[2] ?? "");
    break;
  }
  if (headingIndex < 0) {
    return null;
  }
  if (!isFormalDocumentTitle(title)) {
    return null;
  }
  const previewLines = lines.filter((_, index) => index !== headingIndex);
  if (
    headingIndex === 0 &&
    previewLines.length > 0 &&
    (previewLines[0] ?? "").trim() === ""
  ) {
    previewLines.shift();
  }
  return {
    title,
    previewMarkdown: previewLines.join("\n"),
    rawMarkdown: text,
    charCount,
    lineCount: lines.length,
  };
}

/** Whether a reply qualifies for the Markdown document card view. */
export function isMarkdownDocumentReply(text: string): boolean {
  return typeof text === "string" && parseMarkdownDocument(text) !== null;
}
