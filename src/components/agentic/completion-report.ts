/**
 * Helpers for improving readability of completed assistant output:
 * - Breaks legacy flattened segments where `Status` / `Summary` / `Evidence` /
 *   `Open items` got glued onto the end of a preceding sentence without a newline.
 * - Extracts structured completion reports so verbose verification commands can
 *   fold behind a clean toggle while concise summary stays scannable. Accepts
 *   Markdown headings, bold labels and plain `Status:`-style labels.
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

/** Turn-level facts the unified delivery card shows beside the report. */
export type CompletionReportMeta = {
  /** Elapsed label of the turn, such as `12m 04s`. */
  durationLabel?: string | null;
  /** Local completion clock label. */
  finishedLabel?: string | null;
  /** Child runs launched by the turn. */
  subagentCount?: number;
  /** Child runs that recorded changed files. */
  editedSubagentCount?: number;
  /** Files attributed to the turn. */
  changedFileCount?: number;
  /** Short local commit SHA named by the report or the caller. */
  commitSha?: string | null;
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
        .replace(
          /([^\n])(`(?:Status|Summary|Evidence|Open items)`\s*[：:])/g,
          "$1\n\n$2",
        )
        .replace(
          /([^\n])(\*\*`?(?:Status|Summary|Evidence|Open items)`?\*\*\s*[：:])/g,
          "$1\n\n$2",
        )
        .replace(/([。！？?!）)])(##\s+)/g, "$1\n\n$2");
    })
    .join("");
}

/**
 * Report label token in the heading, bold and colon-separated forms produced by
 * Bun/Codex/Claude replies, including inline-code labels such as `` `Status`：``.
 */
function parseReportLabelLine(
  line: string,
): { name: string; inlineRest: string } | null {
  const heading =
    /^\s{0,3}#{1,6}\s+(Status|Summary|Evidence|Open items)(?:[ \t]*[：:][ \t]*(.*)|[ \t]+(.*)|[ \t]*)$/.exec(
      line,
    );
  if (heading) {
    const label = heading[1] ?? "";
    return {
      name: label,
      inlineRest: (heading[2] ?? heading[3] ?? "").trim(),
    };
  }
  const bold =
    /^\s*\*\*\s*`?(Status|Summary|Evidence|Open items)`?\s*[：:]?\s*\*\*\s*[：:]?\s*(.*)$/.exec(
      line,
    );
  if (bold) {
    return {
      name: bold[1] ?? "",
      inlineRest: (bold[2] ?? "").trim(),
    };
  }
  const inlineCodeColon =
    /^\s*(?:\*\*)?`(Status|Summary|Evidence|Open items)\s*[：:]\s*`(?:\*\*)?\s*(.*)$/.exec(
      line,
    );
  if (inlineCodeColon) {
    return {
      name: inlineCodeColon[1] ?? "",
      inlineRest: (inlineCodeColon[2] ?? "").trim(),
    };
  }
  const plain =
    /^\s*(?:\*\*)?`?(Status|Summary|Evidence|Open items)`?(?:\*\*)?\s*[：:]\s*(.*)$/.exec(
      line,
    );
  if (plain) {
    return {
      name: plain[1] ?? "",
      inlineRest: (plain[2] ?? "").trim(),
    };
  }
  return null;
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
  const lines = normalized.split("\n");
  const startLine = lines.findIndex(
    (line) => parseReportLabelLine(line)?.name === "Status",
  );
  if (startLine === -1) {
    return { leadMarkdown: normalized, report: null };
  }

  const leadMarkdown = lines.slice(0, startLine).join("\n").trim();
  const reportLines = lines.slice(startLine);
  const headers: Array<{
    name: string;
    line: number;
    inlineRest: string;
  }> = [];
  reportLines.forEach((line, index) => {
    const parsed = parseReportLabelLine(line);
    if (parsed) {
      headers.push({
        name: parsed.name,
        line: index,
        inlineRest: parsed.inlineRest,
      });
    }
  });

  if (headers.length === 0) {
    return { leadMarkdown: normalized, report: null };
  }

  const byName = new Map<string, string>();
  headers.forEach((header, index) => {
    const nextLine =
      index + 1 < headers.length ? headers[index + 1].line : reportLines.length;
    const tail = reportLines
      .slice(header.line + 1, nextLine)
      .join("\n")
      .trim();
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

/** One high-signal verification claim lifted out of the evidence block. */
export type VerificationSignal = {
  text: string;
  ok: boolean;
};

/** Lines that name a verification command or result worth showing inline. */
const VERIFICATION_SIGNAL =
  /\b(?:verify(?::fast)?|VERIFIED|pnpm [\w:-]+|cargo (?:test|check|clippy|build)|typecheck|lint|build|worktree cleaned|tests? (?:pass|green)|all checks passed)\b/i;

const FAILURE_SIGNAL = /(?:fail(?:ed|ure)?|error|broken|错误|失败|未通过)/i;

/** Strips a list marker and inline Markdown emphasis from one line. */
function plainLine(line: string): string {
  return line
    .replace(/^\s*(?:[-*+]|\d+\.)\s+/, "")
    .replace(/[`*_]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

/** Short, high-signal label of one verification line. */
function verificationSignalText(text: string): string {
  const counts = /(\d+)\s*\/\s*(\d+)/.exec(text);
  const withCounts = (label: string) =>
    counts ? `${label} ${counts[1]}/${counts[2]}` : label;
  if (/\bVERIFIED\b/i.test(text)) {
    return "VERIFIED";
  }
  if (/worktree cleaned/i.test(text)) {
    return "worktree cleaned";
  }
  if (/verify:fast/i.test(text)) {
    return withCounts("verify:fast");
  }
  if (/\bverify\b/i.test(text)) {
    return withCounts("verify");
  }
  if (/cargo\s+test/i.test(text)) {
    return withCounts("cargo test");
  }
  if (/cargo\s+clippy|clippy/i.test(text)) {
    return "clippy";
  }
  if (/cargo\s+check/i.test(text)) {
    return "cargo check";
  }
  if (/pnpm\s+(?:run\s+)?test|\btests?\b/i.test(text)) {
    return withCounts("pnpm test");
  }
  if (/typecheck/i.test(text)) {
    return "typecheck";
  }
  if (/\blint\b/i.test(text)) {
    return "lint";
  }
  if (/\bbuild\b/i.test(text)) {
    return "build";
  }
  return text.slice(0, 48);
}

/**
 * Up to `limit` inline verification chips from an evidence block, preserving
 * the order the report listed and dropping blank or non-signal lines.
 */
export function extractVerificationSignals(
  evidence: string | null | undefined,
  limit = 4,
): VerificationSignal[] {
  if (!evidence) {
    return [];
  }
  const seen = new Set<string>();
  const signals: VerificationSignal[] = [];
  for (const raw of evidence.replace(/\r\n/g, "\n").split("\n")) {
    const line = plainLine(raw);
    if (!line || !VERIFICATION_SIGNAL.test(line)) {
      continue;
    }
    const text = verificationSignalText(line);
    const key = text.toLowerCase();
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    signals.push({ text, ok: !FAILURE_SIGNAL.test(line) });
    if (signals.length >= limit) {
      break;
    }
  }
  return signals;
}

/**
 * The local short commit SHA a report names, when the status, summary or
 * evidence mentions one. A bare hex token only counts beside a commit word.
 */
export function extractCommitSha(
  ...sources: Array<string | null | undefined>
): string | null {
  for (const source of sources) {
    if (!source) {
      continue;
    }
    const match =
      /(?:commit|提交|sha)[^\nA-Za-z0-9]{0,12}([0-9a-f]{7,40})\b/i.exec(source);
    if (match?.[1]) {
      return match[1].slice(0, 7);
    }
  }
  return null;
}

const NON_BLOCKING_OPEN_ITEMS =
  /^(?:无|暂无|无阻塞|暂无阻塞|无待办|无待跟进|无遗留|none|no blocking|no blockers|nothing blocking|no open items)(?:$|[\s,，。.;；:：])/i;

/** The numbered items of an `Open items` body, or its prose when it has no list. */
export function parseOpenItems(raw: string | null | undefined): string[] {
  if (!raw) {
    return [];
  }
  const entries = raw
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((line) => ({
      text: plainLine(line),
      listed: /^\s*(?:[-*+]|\d+\.)\s+/.test(line),
    }))
    .filter((entry) => entry.text);
  const items = entries
    .filter((entry) => entry.listed)
    .map((entry) => entry.text);
  if (items.length > 0) {
    return items;
  }
  return entries.length > 0
    ? [entries.map((entry) => entry.text).join(" ")]
    : [];
}

/** True when the only open item explicitly reports that nothing is blocking. */
export function isNonBlockingOpenItems(
  raw: string | null | undefined,
): boolean {
  const items = parseOpenItems(raw);
  return (
    items.length <= 1 &&
    items.every((item) => NON_BLOCKING_OPEN_ITEMS.test(item))
  );
}
