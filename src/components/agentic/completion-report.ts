/**
 * Helpers for improving readability of completed assistant output:
 * - Breaks legacy flattened segments where `Status` / `Summary` / `Evidence` /
 *   `Open items` got glued onto the end of a preceding sentence without a newline.
 * - Extracts structured completion reports so verbose verification commands can
 *   fold behind a clean toggle while concise summary stays scannable.
 * - Detects commit-style path-list fenced blocks so they render as a compact
 *   `Changed files` summary without synthetic git diff stats.
 */

export type CompletionReportSection = {
  name: "Summary" | "Evidence" | "Open items";
  body: string;
};

export type CompletionReport = {
  statusText: string;
  summary: string | null;
  evidence: string | null;
  evidenceCount: number;
  openItems: string | null;
};

export type CommitFileEntry = {
  path: string;
  note: string;
  isNew: boolean;
};

/**
 * Separates block headings glued directly after punctuation/text outside fenced
 * code blocks (a known artifact of pre-segmented flattened turn buffers).
 */
export function normalizeMergedMarkdown(raw: string): string {
  if (!raw) {
    return "";
  }
  const chunks = raw.split(/(```[\s\S]*?```)/g);
  return chunks
    .map((chunk, index) => {
      if (index % 2 === 1) {
        return chunk;
      }
      return chunk
        .replace(
          /([^\n])(##\s+(?:Status|Summary|Evidence|Open items)\b)/g,
          "$1\n\n$2",
        )
        .replace(
          /([^\n])(\*\*(?:Status|Summary|Evidence|Open items)\*\*\s*[：:])/g,
          "$1\n\n$2",
        )
        .replace(
          /([^\n])(\*\*(?:Status|Summary|Evidence|Open items)[：:]\*\*)/g,
          "$1\n\n$2",
        )
        .replace(/([。！？?!）)])(##\s+)/g, "$1\n\n$2");
    })
    .join("");
}

/**
 * Splits a message into leading prose plus an optional structured completion
 * report (`Status` + `Summary` / `Evidence` / `Open items`).
 */
export function splitCompletionReport(raw: string): {
  leadMarkdown: string;
  report: CompletionReport | null;
} {
  const normalized = normalizeMergedMarkdown(raw);
  const startRegex = /(?:^|\n)(?:##\s+Status\b|\*\*Status\*\*\s*[：:])/m;
  const startMatch = startRegex.exec(normalized);
  if (!startMatch) {
    return { leadMarkdown: normalized, report: null };
  }

  const splitIdx =
    startMatch.index + (normalized[startMatch.index] === "\n" ? 1 : 0);
  const leadMarkdown = normalized.slice(0, splitIdx).trim();
  const reportRaw = normalized.slice(splitIdx).trim();

  const headerRegex =
    /^(?:##\s+(Status|Summary|Evidence|Open items)\b|\*\*(Status|Summary|Evidence|Open items)\*\*\s*[：:]?(.*))$/gm;
  const headers: Array<{
    name: string;
    start: number;
    end: number;
    inlineRest: string;
  }> = [];

  let match = headerRegex.exec(reportRaw);
  while (match) {
    headers.push({
      name: match[1] || match[2],
      start: match.index,
      end: headerRegex.lastIndex,
      inlineRest: (match[3] || "").trim(),
    });
    match = headerRegex.exec(reportRaw);
  }

  if (headers.length === 0) {
    return { leadMarkdown: normalized, report: null };
  }

  const byName = new Map<string, string>();
  headers.forEach((header, index) => {
    const nextStart =
      index + 1 < headers.length ? headers[index + 1].start : reportRaw.length;
    const tail = reportRaw.slice(header.end, nextStart).trim();
    const body = [header.inlineRest, tail].filter(Boolean).join("\n");
    byName.set(header.name, body);
  });

  const statusText = byName.get("Status")?.trim() ?? "";
  if (!statusText) {
    return { leadMarkdown: normalized, report: null };
  }

  const summary = byName.get("Summary")?.trim() || null;
  const evidence = byName.get("Evidence")?.trim() || null;
  const openItemsRaw = byName.get("Open items")?.trim() || null;
  const openItems =
    openItemsRaw &&
    !/^(?:none|n\/a|无|暂无)\.?$/i.test(
      openItemsRaw.replace(/^[-*\s]+/, "").trim(),
    )
      ? openItemsRaw
      : null;

  const evidenceCount = evidence
    ? Math.max(
        1,
        evidence
          .split("\n")
          .filter((line) => /^\s*(?:[-*]|\d+\.)\s+/.test(line)).length,
      )
    : 0;

  return {
    leadMarkdown,
    report: {
      statusText,
      summary,
      evidence,
      evidenceCount,
      openItems,
    },
  };
}

const COMMIT_PATH_LINE =
  /^([A-Za-z0-9_.\-@/]+\.(?:tsx?|jsx?|rs|css|scss|html|json|ya?ml|toml|md|sh|py|sql|txt))(?:\s+[（(]([^）)]+)[）)]|\s+[-—]\s+(.+))?$/;

/**
 * Recognizes an unlabelled fenced code block whose non-empty lines are all
 * relative workspace file paths (such as a staged/committed file list).
 */
export function parseCommitFileList(code: string): CommitFileEntry[] | null {
  const nonEmpty = code
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  if (nonEmpty.length < 2) {
    return null;
  }
  const files: CommitFileEntry[] = [];
  for (const line of nonEmpty) {
    const match = COMMIT_PATH_LINE.exec(line);
    if (!match) {
      return null;
    }
    const path = match[1];
    if (path.startsWith("/") || path.includes("..")) {
      return null;
    }
    const note = (match[2] || match[3] || "").trim();
    const isNew = /^(?:新增|new|added|created)$/i.test(note);
    files.push({
      path,
      note: isNew ? "" : note,
      isNew,
    });
  }
  return files;
}
