/**
 * Narrow pre-parser for the one raw-HTML subset assistant Markdown may render:
 * a line holding exactly `<details>` or `<details open>`, a line holding
 * `<summary>…</summary>`, and a matching `</details>` line. Everything else —
 * any other tag, attribute, handler, style or script — stays inert Markdown
 * text. Fenced code is never inspected, so a block may document the markup.
 */
export type DetailsSegment =
  | { kind: "markdown"; text: string }
  | { kind: "details"; open: boolean; summary: string; body: string };

type Fence = { char: string; length: number } | null;

const DETAILS_OPEN = /^<details(?:\s+open)?\s*>$/i;
const DETAILS_CLOSE = /^<\/details\s*>$/i;
const SUMMARY_LINE = /^<summary\s*>(.*)<\/summary\s*>$/i;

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

/** Index of the `</details>` line closing the block that opens before `start`. */
function findDetailsClose(lines: string[], start: number): number | null {
  let fence: Fence = null;
  for (let index = start; index < lines.length; index += 1) {
    const line = lines[index] ?? "";
    const step = advanceFence(line, fence);
    if (step.delimiter) {
      fence = step.fence;
      continue;
    }
    if (fence === null && DETAILS_CLOSE.test(line)) {
      return index;
    }
  }
  return null;
}

/**
 * Splits Markdown into plain segments and the details blocks it may render. A
 * details block without a summary line stays plain text, so no unlabelled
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
    const opener = fence === null ? DETAILS_OPEN.exec(line) : null;
    const closeIndex = opener ? findDetailsClose(lines, index + 1) : null;
    if (opener && closeIndex !== null) {
      const blockLines = lines.slice(index + 1, closeIndex);
      const summaryIndex = blockLines.findIndex((candidate) =>
        SUMMARY_LINE.test(candidate),
      );
      const summaryLine = blockLines[summaryIndex];
      if (summaryIndex >= 0 && summaryLine) {
        flush();
        segments.push({
          kind: "details",
          open: /\sopen\s*>/i.test(line),
          summary: SUMMARY_LINE.exec(summaryLine)?.[1]?.trim() ?? "",
          body: blockLines
            .slice(summaryIndex + 1)
            .join("\n")
            .trim(),
        });
        index = closeIndex + 1;
        continue;
      }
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
