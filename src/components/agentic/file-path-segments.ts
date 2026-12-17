/**
 * Pre-parser that lifts repository file paths out of assistant prose so the
 * renderer can show them as interactive pills. A path token is rewritten into
 * a `braid-file:` link, or into a `braid-diff:` link when it leads one line of
 * a change-summary run. The scan is fence-aware and skips Markdown links,
 * non-path inline code spans and anything that reads as prose (`e.g.`,
 * `1.2.3`, URLs, absolute or parent paths), so ordinary text keeps its bytes.
 */

/** Common code and text extensions a path token may end with. */
const EXTENSION_LIST = [
  "ts",
  "tsx",
  "js",
  "jsx",
  "mjs",
  "cjs",
  "json",
  "jsonc",
  "md",
  "mdx",
  "rs",
  "py",
  "go",
  "java",
  "kt",
  "kts",
  "c",
  "h",
  "cc",
  "cpp",
  "hpp",
  "cs",
  "rb",
  "php",
  "swift",
  "sh",
  "bash",
  "zsh",
  "fish",
  "toml",
  "yaml",
  "yml",
  "css",
  "scss",
  "sass",
  "less",
  "html",
  "htm",
  "sql",
  "graphql",
  "gql",
  "proto",
  "txt",
  "csv",
  "tsv",
  "xml",
  "ini",
  "conf",
  "vue",
  "svelte",
  "astro",
  "ipynb",
] as const;

/** The extension whitelist the path token rule accepts. */
export const FILE_EXTENSIONS: ReadonlySet<string> = Object.freeze(
  new Set<string>(EXTENSION_LIST),
);

/**
 * One run of Markdown that keeps its own rendering. A `summary` run carries the
 * paths it lifted so the renderer can label and count them.
 */
export type FilePathSegment =
  | { kind: "markdown"; markdown: string }
  | { kind: "summary"; markdown: string; paths: string[] };

type Fence = { char: string; length: number } | null;

type PathToken = {
  path: string;
  line: number | null;
  /** Offset of the token in its source line. */
  index: number;
  /** Length of the token, including any `:line` suffix. */
  length: number;
};

const EXTENSION_SOURCE = [...FILE_EXTENSIONS]
  .sort((left, right) => right.length - left.length)
  .join("|");
const SEGMENT_SOURCE = String.raw`[\w.@+-]+`;
const PATH_BODY_SOURCE = String.raw`(?:${SEGMENT_SOURCE}/)*${SEGMENT_SOURCE}\.(?:${EXTENSION_SOURCE})`;
const PATH_TOKEN_SOURCE = String.raw`(?<![\w/.])(?<path>${PATH_BODY_SOURCE})(?::(?<line>\d+))?(?!\w)`;

const PATH_TOKEN = new RegExp(PATH_TOKEN_SOURCE, "g");
const PATH_TOKEN_AT = new RegExp(PATH_TOKEN_SOURCE, "y");
const PATH_TOKEN_FULL = new RegExp(
  String.raw`^(?<path>${PATH_BODY_SOURCE})(?::(?<line>\d+))?$`,
);
const LIST_MARKER = /^(?:[-*+]|\d{1,9}[.)])\s+/;
const BOLD_OPENER = /^(?:\*\*|__)/;
/** GFM table delimiter row, for example `| --- | :--: |`. */
const GFM_DELIMITER = /^\s*\|(?:\s*:?-{1,}:?\s*\|)+\s*$/;
const TABLE_ROW = /^\s*\|/;
const INLINE_CODE = /`+/g;
const MARKDOWN_LINK = /!?\[[^\]]*\]\([^)]*\)/g;

/** Wholly relative path whose segments never step outside the workspace. */
function isRelativePath(path: string): boolean {
  return path.split("/").every((segment) => segment !== "..");
}

/** Converts one regex match into a token, rejecting parent-directory paths. */
function toPathToken(match: RegExpExecArray, index: number): PathToken | null {
  const path = match.groups?.path;
  if (!path || !isRelativePath(path)) {
    return null;
  }
  const line = match.groups?.line;
  return {
    path,
    line: line ? Number(line) : null,
    index,
    length: match[0].length,
  };
}

/** Link Markdown for one pill; the visible label is only the base name. */
function pillLink(path: string, line: number | null, kind: "file" | "diff") {
  const label = path.slice(path.lastIndexOf("/") + 1);
  if (kind === "diff") {
    return `[${label}](braid-diff:${path})`;
  }
  return `[${label}](braid-file:${path}${line === null ? "" : `#L${line}`})`;
}

/**
 * Advances the fenced-code state for one line. `delimiter` reports whether the
 * line opens or closes a fence, which keeps fenced content out of every scan.
 */
function advanceFence(
  line: string,
  fence: Fence,
): { fence: Fence; delimiter: boolean } {
  const match = /^\s*(`{3,}|~{3,})/.exec(line);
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

/** Half-open source range of an inline code span, backticks included. */
type Span = {
  start: number;
  end: number;
  contentStart: number;
  contentEnd: number;
};

/** Inline code spans on one line, using the same tick pairing as the parser. */
function codeSpans(line: string): Span[] {
  const spans: Span[] = [];
  INLINE_CODE.lastIndex = 0;
  let open = INLINE_CODE.exec(line);
  while (open) {
    const ticks = open[0];
    const contentStart = open.index + ticks.length;
    const closeIndex = line.indexOf(ticks, contentStart);
    if (closeIndex === -1) {
      open = INLINE_CODE.exec(line);
      continue;
    }
    spans.push({
      start: open.index,
      end: closeIndex + ticks.length,
      contentStart,
      contentEnd: closeIndex,
    });
    INLINE_CODE.lastIndex = closeIndex + ticks.length;
    open = INLINE_CODE.exec(line);
  }
  return spans;
}

/** Half-open ranges of Markdown links and images on one line. */
function linkRanges(line: string): Array<{ start: number; end: number }> {
  const ranges: Array<{ start: number; end: number }> = [];
  MARKDOWN_LINK.lastIndex = 0;
  for (
    let match = MARKDOWN_LINK.exec(line);
    match;
    match = MARKDOWN_LINK.exec(line)
  ) {
    ranges.push({ start: match.index, end: match.index + match[0].length });
  }
  return ranges;
}

function overlapsAny(
  start: number,
  end: number,
  ranges: Array<{ start: number; end: number }>,
): boolean {
  return ranges.some((range) => start < range.end && end > range.start);
}

/** Applies non-overlapping replacements sorted by source position. */
function applyEdits(
  line: string,
  edits: Array<{ start: number; end: number; text: string }>,
): string {
  if (edits.length === 0) {
    return line;
  }
  const sorted = [...edits].sort((left, right) => left.start - right.start);
  let result = "";
  let cursor = 0;
  for (const edit of sorted) {
    result += line.slice(cursor, edit.start) + edit.text;
    cursor = edit.end;
  }
  return result + line.slice(cursor);
}

/** Rewrites every eligible path token on a prose line into a file pill. */
function scanMarkdownLine(line: string): string {
  const spans = codeSpans(line);
  const protectedRanges = [...spans, ...linkRanges(line)];
  const edits: Array<{ start: number; end: number; text: string }> = [];

  for (const span of spans) {
    const content = line.slice(span.contentStart, span.contentEnd);
    const match = PATH_TOKEN_FULL.exec(content);
    const token = match ? toPathToken(match, span.start) : null;
    if (token) {
      edits.push({
        start: span.start,
        end: span.end,
        text: pillLink(token.path, token.line, "file"),
      });
    }
  }

  PATH_TOKEN.lastIndex = 0;
  for (
    let match = PATH_TOKEN.exec(line);
    match;
    match = PATH_TOKEN.exec(line)
  ) {
    const start = match.index;
    const end = start + match[0].length;
    if (overlapsAny(start, end, protectedRanges)) {
      continue;
    }
    const token = toPathToken(match, start);
    if (token) {
      edits.push({
        start,
        end,
        text: pillLink(token.path, token.line, "file"),
      });
    }
  }
  return applyEdits(line, edits);
}

/**
 * The path token that leads one change-summary line, after indentation, an
 * optional list marker or table pipe, and an optional bold wrapper.
 */
function summaryTokenAt(line: string): PathToken | null {
  const indentation = line.length - line.trimStart().length;
  let rest = line.slice(indentation);
  let offset = indentation;

  const marker = LIST_MARKER.exec(rest);
  if (marker) {
    rest = rest.slice(marker[0].length);
    offset += marker[0].length;
  }
  if (BOLD_OPENER.test(rest)) {
    rest = rest.slice(2);
    offset += 2;
  }
  const leadingSpace = /^\s*/.exec(rest)?.[0].length ?? 0;
  rest = rest.slice(leadingSpace);
  offset += leadingSpace;
  if (rest.startsWith("|")) {
    rest = rest.slice(1);
    offset += 1;
  }
  const pipeSpace = /^\s*/.exec(rest)?.[0].length ?? 0;
  rest = rest.slice(pipeSpace);
  offset += pipeSpace;

  PATH_TOKEN_AT.lastIndex = 0;
  const match = PATH_TOKEN_AT.exec(rest);
  return match ? toPathToken(match, offset) : null;
}

/** Replaces a summary line's leading token with a review-diff pill. */
function rewriteSummaryLine(line: string, token: PathToken): string {
  return (
    line.slice(0, token.index) +
    pillLink(token.path, token.line, "diff") +
    line.slice(token.index + token.length)
  );
}

/** Options controlling how a scan treats runs of path-led lines. */
export type ScanFilePathOptions = {
  /**
   * When true (default), two or more consecutive path-led lines are lifted
   * into a `summary` segment. When false every path line stays ordinary
   * Markdown and becomes a file pill.
   */
  summarizePathRuns?: boolean;
};

/**
 * Splits Markdown into plain and summary runs. A summary run is two or more
 * consecutive path-led lines; a lone path line stays prose and gets a file
 * pill instead. Fenced blocks are copied untouched and never join a run.
 * Passing `summarizePathRuns: false` keeps every path line as ordinary
 * Markdown.
 */
export function scanFilePathSegments(
  text: string,
  options: ScanFilePathOptions = {},
): FilePathSegment[] {
  const summarizePathRuns = options.summarizePathRuns ?? true;
  const lines = text.split("\n");
  const scannable: boolean[] = [];
  let fence: Fence = null;
  for (const line of lines) {
    const step = advanceFence(line, fence);
    fence = step.fence;
    scannable.push(!step.delimiter && step.fence === null);
  }
  const summaryTokens = lines.map((line, index) =>
    summarizePathRuns && scannable[index] ? summaryTokenAt(line) : null,
  );

  const segments: FilePathSegment[] = [];
  let markdown: string[] = [];
  const flush = () => {
    if (markdown.length > 0) {
      segments.push({ kind: "markdown", markdown: markdown.join("\n") });
      markdown = [];
    }
  };

  let index = 0;
  while (index < lines.length) {
    if (summaryTokens[index]) {
      let end = index + 1;
      while (end < lines.length && summaryTokens[end]) {
        end += 1;
      }
      if (end - index >= 2) {
        const paths: string[] = [];
        const rewritten: string[] = [];
        for (let cursor = index; cursor < end; cursor += 1) {
          const line = lines[cursor] ?? "";
          const token = summaryTokens[cursor];
          if (!token) {
            continue;
          }
          paths.push(token.path);
          rewritten.push(rewriteSummaryLine(line, token));
        }
        // A table body needs its header and delimiter rows to render as a
        // table, so lift the two buffered rows into the summary itself.
        const liftsTableHeader =
          TABLE_ROW.test(lines[index] ?? "") &&
          markdown.length >= 2 &&
          TABLE_ROW.test(markdown[markdown.length - 2] ?? "") &&
          GFM_DELIMITER.test(markdown[markdown.length - 1] ?? "");
        const header = liftsTableHeader
          ? markdown.splice(markdown.length - 2, 2)
          : [];
        flush();
        segments.push({
          kind: "summary",
          markdown: [...header, ...rewritten].join("\n"),
          paths,
        });
        index = end;
        continue;
      }
    }
    const line = lines[index] ?? "";
    markdown.push(scannable[index] ? scanMarkdownLine(line) : line);
    index += 1;
  }
  flush();
  if (segments.length === 0) {
    segments.push({ kind: "markdown", markdown: text });
  }
  return segments;
}
