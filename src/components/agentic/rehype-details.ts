/**
 * Narrow pre-parser for the one raw-HTML subset assistant Markdown may render:
 * `<details>` or `<details open>` holding one `<summary>…</summary>` and a
 * body. The tags may each sit on their own line or share a line with the body
 * text, so both the block and single-line inline forms collapse into the same
 * controlled disclosure. Everything else — any other tag, attribute, handler,
 * style or script — stays inert Markdown text. Fenced code is never inspected,
 * so a block may document the markup.
 */
export type DetailsSegment =
  | { kind: "markdown"; text: string }
  | { kind: "details"; open: boolean; summary: string; body: string };

type Fence = { char: string; length: number } | null;

const DETAILS_OPEN = /<details(?:\s+open)?\s*>/gi;
const DETAILS_CLOSE = /<\/details\s*>/i;
const SUMMARY = /<summary\s*>([\s\S]*?)<\/summary\s*>/i;

/**
 * Finds the first `<details>` opener on `line` that does not sit inside an
 * inline backtick code span (for example, `` `<details>` `` in prose or tables).
 */
function findDetailsOpener(line: string): RegExpExecArray | null {
  const codeSpans: Array<[number, number]> = [];
  let i = 0;
  while (i < line.length) {
    if (line[i] === "`") {
      let tickEnd = i;
      while (tickEnd < line.length && line[tickEnd] === "`") {
        tickEnd += 1;
      }
      const ticks = line.slice(i, tickEnd);
      const closeIndex = line.indexOf(ticks, tickEnd);
      if (closeIndex !== -1) {
        codeSpans.push([i, closeIndex + ticks.length]);
        i = closeIndex + ticks.length;
        continue;
      }
      i = tickEnd;
      continue;
    }
    i += 1;
  }

  DETAILS_OPEN.lastIndex = 0;
  let match = DETAILS_OPEN.exec(line);
  while (match) {
    const start = match.index;
    const insideCode = codeSpans.some(
      ([spanStart, spanEnd]) => start >= spanStart && start < spanEnd,
    );
    if (!insideCode) {
      return match;
    }
    match = DETAILS_OPEN.exec(line);
  }
  return null;
}

/**
 * Advances the fenced-code state for one line. `delimiter` reports whether the
 * line opens or closes a fence, which keeps its bytes out of the details scan.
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

type ParsedDetails = {
  open: boolean;
  summary: string;
  body: string;
  /** Line holding the matching close tag. */
  closeLine: number;
  /** Text after the close tag on that line. */
  rest: string;
};

/**
 * Reads one details block starting at the given opener. The body may continue
 * over later lines; a fenced block inside the body never contributes a close
 * tag. Returns null when no close tag or no summary tag is present, which keeps
 * the whole region as inert Markdown.
 */
function parseDetails(
  lines: string[],
  lineIndex: number,
  opener: RegExpExecArray,
): ParsedDetails | null {
  const line = lines[lineIndex] ?? "";
  const openTag = opener[0];
  let inner = line.slice(opener.index + openTag.length);
  let closeLine = lineIndex;
  let rest = "";

  const sameLine = DETAILS_CLOSE.exec(inner);
  if (sameLine) {
    rest = inner.slice(sameLine.index + sameLine[0].length);
    inner = inner.slice(0, sameLine.index);
  } else {
    let fence: Fence = null;
    let closeIndex = -1;
    for (let next = lineIndex + 1; next < lines.length; next += 1) {
      const candidate = lines[next] ?? "";
      const step = advanceFence(candidate, fence);
      if (step.delimiter) {
        fence = step.fence;
        continue;
      }
      if (fence !== null) {
        continue;
      }
      if (DETAILS_CLOSE.test(candidate)) {
        closeIndex = next;
        break;
      }
    }
    if (closeIndex < 0) {
      return null;
    }
    const closeSource = lines[closeIndex] ?? "";
    const match = DETAILS_CLOSE.exec(closeSource);
    if (!match) {
      return null;
    }
    inner = [
      inner,
      ...lines.slice(lineIndex + 1, closeIndex),
      closeSource.slice(0, match.index),
    ].join("\n");
    rest = closeSource.slice(match.index + match[0].length);
    closeLine = closeIndex;
  }

  const summary = SUMMARY.exec(inner);
  if (!summary) {
    return null;
  }
  return {
    open: /\sopen\s*>/i.test(openTag),
    summary: (summary[1] ?? "").trim(),
    body: inner.slice(summary.index + summary[0].length).trim(),
    closeLine,
    rest,
  };
}

/**
 * Splits Markdown into plain segments and the details blocks it may render. A
 * details block without a summary stays plain text, so no unlabelled
 * collapsible region is invented.
 */
export function splitDetailsSegments(text: string): DetailsSegment[] {
  const lines = text.split("\n");
  const segments: DetailsSegment[] = [];
  let markdown: string[] = [];
  let fence: Fence = null;

  const flush = () => {
    if (markdown.length > 0) {
      segments.push({ kind: "markdown", text: markdown.join("\n") });
      markdown = [];
    }
  };

  let index = 0;
  while (index < lines.length) {
    const line = lines[index] ?? "";
    const step = advanceFence(line, fence);
    if (step.delimiter) {
      fence = step.fence;
      markdown.push(line);
      index += 1;
      continue;
    }
    if (fence !== null) {
      markdown.push(line);
      index += 1;
      continue;
    }
    const opener = findDetailsOpener(line);
    const parsed = opener ? parseDetails(lines, index, opener) : null;
    if (opener && parsed) {
      const prefix = line.slice(0, opener.index);
      flush();
      if (prefix.trim() !== "") {
        segments.push({ kind: "markdown", text: prefix });
      }
      segments.push({
        kind: "details",
        open: parsed.open,
        summary: parsed.summary,
        body: parsed.body,
      });
      if (parsed.rest !== "") {
        markdown.push(parsed.rest);
      }
      index = parsed.closeLine + 1;
      continue;
    }
    markdown.push(line);
    index += 1;
  }
  flush();
  if (segments.length === 0) {
    segments.push({ kind: "markdown", text });
  }
  return segments;
}
