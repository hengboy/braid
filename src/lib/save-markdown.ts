/**
 * Character budget for the topic part of a saved Markdown file name. Long
 * enough to recognise the conversation, short enough for every file manager
 * to show the date stamp beside it.
 */
export const SAVE_NAME_CHAR_LIMIT = 20;

/** A topic shorter than this reads as a fragment, so clauses are appended. */
const MIN_TOPIC_LENGTH = 6;

const CJK_PATTERN = /[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/;
const ASCII_WORD_PATTERN = /[A-Za-z0-9]/;
const CLAUSE_SEPARATOR = /[,，。！？!?；;\n]+/;

function isAsciiWord(char: string | undefined): boolean {
  return char !== undefined && ASCII_WORD_PATTERN.test(char);
}

/**
 * Removes Markdown syntax that would otherwise leak into the file name.
 * Newlines survive because they still separate clauses.
 */
function stripMarkdown(text: string): string {
  return text
    .replace(/```[\s\S]*?```/g, "\n")
    .replace(/`[^`\n]*`/g, " ")
    .replace(/!\[[^\]]*\]\([^)]*\)/g, " ")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/^[ \t]*>+[ \t]?/gm, "")
    .replace(/^#{1,6}[ \t]+/gm, "")
    .replace(/[*_~]+/g, "")
    .replace(/[ \t]+/g, " ");
}

/**
 * Picks the first clause and appends following clauses while the result is
 * still too short to identify the conversation.
 */
function pickClause(text: string): string {
  const clauses = stripMarkdown(text)
    .split(CLAUSE_SEPARATOR)
    .map((clause) => clause.trim())
    .filter((clause) => clause.length > 0);

  let picked = "";
  for (const clause of clauses) {
    picked = picked ? `${picked} ${clause}` : clause;
    if (Array.from(picked).length >= MIN_TOPIC_LENGTH) {
      break;
    }
  }
  return picked;
}

/**
 * Keeps only characters that are safe on every file system. A space becomes
 * a hyphen between ASCII words but disappears beside CJK, where it would
 * read as a gap inside one phrase.
 */
function sanitizeTopic(text: string): string {
  const chars = Array.from(text);
  let topic = "";

  for (let index = 0; index < chars.length; index += 1) {
    const char = chars[index];
    if (
      isAsciiWord(char) ||
      char === "-" ||
      (char !== undefined && CJK_PATTERN.test(char))
    ) {
      topic += char;
    } else if (
      char === " " &&
      isAsciiWord(chars[index - 1]) &&
      isAsciiWord(chars[index + 1])
    ) {
      topic += "-";
    }
  }

  return topic.replace(/-+/g, "-").replace(/^[-.]+|[-.]+$/g, "");
}

/**
 * Caps the topic at the character limit, stepping back to the previous hyphen
 * only when the cut would split an English word. CJK text needs no boundary,
 * so it is cut at the limit directly.
 */
function truncateTopic(topic: string): string {
  const chars = Array.from(topic);
  if (chars.length <= SAVE_NAME_CHAR_LIMIT) {
    return topic;
  }

  const kept = chars.slice(0, SAVE_NAME_CHAR_LIMIT).join("");
  if (CJK_PATTERN.test(kept)) {
    return trimTrailingHyphen(kept);
  }

  if (isAsciiWord(kept.at(-1)) && isAsciiWord(chars[SAVE_NAME_CHAR_LIMIT])) {
    const boundary = kept.lastIndexOf("-");
    if (boundary > 0) {
      return trimTrailingHyphen(kept.slice(0, boundary));
    }
  }
  return trimTrailingHyphen(kept);
}

/** A cut can land on a hyphen, which would read as a doubled separator before the date. */
function trimTrailingHyphen(topic: string): string {
  return topic.replace(/-+$/, "");
}

function deriveTopic(text: string | null | undefined): string {
  return text ? truncateTopic(sanitizeTopic(pickClause(text))) : "";
}

function formatDate(date: Date): string {
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${date.getFullYear()}${month}${day}`;
}

/**
 * Suggests `<topic>-YYYYMMDD.md` for one assistant reply. The prompt names the
 * file because it describes the request; the reply is only a fallback for
 * turns without one.
 */
export function suggestMarkdownFilename(
  promptText: string | null | undefined,
  replyText: string,
  date: Date = new Date(),
): string {
  const topic =
    deriveTopic(promptText) || deriveTopic(replyText) || "agent-reply";
  return `${topic}-${formatDate(date)}.md`;
}
