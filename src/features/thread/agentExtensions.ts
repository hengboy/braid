import type { AgentExtensionEntry } from "@braid/protocol-ts";

/**
 * The `/query` token currently being typed at the caret.
 *
 * `start` is the index of the slash so a selection can remove exactly the
 * typed trigger. A slash only starts a token at the beginning of the message or
 * after whitespace, which keeps URLs and paths from opening the menu.
 */
export type SlashTrigger = { start: number; query: string };

/** Matches a slash token that ends at the caret. */
const SLASH_TRIGGER = /(^|\s)\/(\S*)$/;

export function matchSlashTrigger(
  text: string,
  caret: number,
): SlashTrigger | null {
  const before = text.slice(0, Math.max(0, Math.min(caret, text.length)));
  const match = SLASH_TRIGGER.exec(before);
  if (!match) {
    return null;
  }
  const query = match[2] ?? "";
  return { start: before.length - query.length - 1, query };
}

/** Case-insensitive filter over the type, name and description of every row. */
export function filterAgentExtensions(
  entries: AgentExtensionEntry[],
  query: string,
): AgentExtensionEntry[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) {
    return entries;
  }
  return entries.filter((entry) =>
    `${entry.kind} ${entry.name} ${entry.description}`
      .toLowerCase()
      .includes(needle),
  );
}

/** Removes the typed trigger, returning the text and caret to restore. */
export function removeSlashTrigger(
  text: string,
  trigger: SlashTrigger,
): { text: string; caret: number } {
  const end = trigger.start + 1 + trigger.query.length;
  return {
    text: text.slice(0, trigger.start) + text.slice(end),
    caret: trigger.start,
  };
}

/** Display token shown in the menu, e.g. `/skill:bro` or `/command:review`. */
export function extensionToken(entry: AgentExtensionEntry): string {
  return `/${entry.kind}:${entry.name}`;
}

/**
 * Prefixes the harness-native invocation of every selected extension.
 *
 * The agent receives plain text, so this is the only place a skill or command
 * token becomes the syntax its own CLI understands.
 */
export function composeExtensionMessage(
  text: string,
  selected: AgentExtensionEntry[],
): string {
  const invocations = selected
    .map((entry) => entry.invocation.trim())
    .filter((invocation) => invocation.length > 0);
  const body = text.trim();
  return [...invocations, body].filter((part) => part.length > 0).join(" ");
}
