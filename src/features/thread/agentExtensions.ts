import type {
  AgentExtensionEntry,
  AgentExtensionKind,
  AgentExtensionSource,
} from "@braid/protocol-ts";

/** One inline composer pill: a skill/command extension or a mention. */
export type ComposerPill = {
  kind:
    | AgentExtensionKind
    | "team_agent"
    | "playbook"
    | "worker"
    | "artifact"
    | "mention"
    | "file";
  name: string;
  /** Visible pill label when it differs from the stored name. */
  label?: string;
  description?: string;
  source?: AgentExtensionSource;
  invocation?: string;
  /** Raw token inserted verbatim, used by mentions and references. */
  token?: string;
  /** Provider backing a Team Agent or Agent Worker, shown as the pill icon. */
  provider?: string;
};

/** Mention kinds that persist across a composer remount. */
export type ComposerMentionKind = "agent" | "playbook" | "worker";

/** Mention pills persisted with a draft, separate from provider extensions. */
export type ComposerMention = {
  kind: ComposerMentionKind;
  name: string;
  token: string;
  label?: string;
  provider?: string;
};

/** Token prefixes reserved by non-agent mention namespaces. */
export const RESERVED_MENTION_PREFIXES: readonly string[] = [
  "worker:",
  "skill:",
  "command:",
  "mention:",
];

/**
 * Whether an Agent Team agent or playbook id is safe to form a bare `@<id>`
 * token without colliding with another mention namespace.
 */
export function isValidAgentTeamMentionId(id: string): boolean {
  const trimmed = id.trim();
  if (trimmed.length === 0 || trimmed.startsWith("@")) {
    return false;
  }
  if (trimmed.includes(":")) {
    return false;
  }
  if (RESERVED_MENTION_PREFIXES.some((prefix) => trimmed.startsWith(prefix))) {
    return false;
  }
  return !/\s/.test(trimmed);
}

/**
 * Claims a bare mention token once, rejecting duplicates and identifiers that
 * collide with another namespace. Deterministic callers visit higher-priority
 * groups first, so the first owner wins.
 */
export function claimMentionToken(
  claimed: Set<string>,
  token: string,
): boolean {
  if (claimed.has(token)) {
    return false;
  }
  claimed.add(token);
  return true;
}

/**
 * The `@query` token currently being typed at the caret.
 *
 * `start` is the index of the `@` so a selection can replace exactly the typed
 * trigger. An `@` only starts a token at the beginning of the message or after
 * whitespace, which keeps emails from opening the menu.
 */
export type ExtensionTrigger = { start: number; query: string };

/** Matches an `@` token that ends at the caret. */
const EXTENSION_TRIGGER = /(^|\s)@(\S*)$/;

/** Matches a `/` token that ends at the caret. */
const SLASH_TRIGGER = /(^|\s)\/(\S*)$/;

export function matchExtensionTrigger(
  text: string,
  caret: number,
): ExtensionTrigger | null {
  const before = text.slice(0, Math.max(0, Math.min(caret, text.length)));
  const match = EXTENSION_TRIGGER.exec(before);
  if (!match) {
    return null;
  }
  const query = match[2] ?? "";
  return { start: before.length - query.length - 1, query };
}

/**
 * The `/query` token currently being typed at the caret, or null when the
 * text looks like a path or ordinary slash text.
 *
 * A `/` starts a token at the beginning of a line or after whitespace. A
 * query that itself contains `/` only opens the menu when it is still a prefix
 * of a known extension name, so nested command names such as `/team/review`
 * keep working while `/Users/me/notes.md` and `see /private/tmp/x` stay plain
 * text.
 */
export function matchSlashTrigger(
  text: string,
  caret: number,
  extensionNames: readonly string[] = [],
): ExtensionTrigger | null {
  const before = text.slice(0, Math.max(0, Math.min(caret, text.length)));
  const match = SLASH_TRIGGER.exec(before);
  if (!match) {
    return null;
  }
  const query = match[2] ?? "";
  if (
    query.includes("/") &&
    !extensionNames.some((name) => name.startsWith(query))
  ) {
    return null;
  }
  return { start: before.length - query.length - 1, query };
}

/** Whether only leading indentation precedes `offset` on its line. */
export function isLineStart(text: string, offset: number): boolean {
  const clamped = Math.max(0, Math.min(offset, text.length));
  const lineStart = clamped === 0 ? 0 : text.lastIndexOf("\n", clamped - 1) + 1;
  return /^\s*$/.test(text.slice(lineStart, clamped));
}

/** Case-insensitive filter over the type and name of every row. */
export function filterAgentExtensions(
  entries: AgentExtensionEntry[],
  query: string,
): AgentExtensionEntry[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) {
    return entries;
  }
  return entries.filter((entry) =>
    `${entry.kind} ${entry.name}`.toLowerCase().includes(needle),
  );
}

/** Replaces the typed trigger with the entry's visible token, in place. */
export function insertExtensionToken(
  text: string,
  trigger: ExtensionTrigger,
  entry: Pick<ComposerPill, "kind" | "name" | "token" | "label">,
): { text: string; caret: number } {
  const end = trigger.start + 1 + trigger.query.length;
  const rest = text.slice(end);
  // Keep one separator space after the token and put the caret after it. The
  // typed trigger is replaced in place, so following text (or a line break)
  // must never leave the caret on the token's own edge, where the next
  // keystroke would merge into the invocation.
  const body = `${extensionToken(entry)} `;
  return {
    text: text.slice(0, trigger.start) + body + rest,
    caret: trigger.start + body.length,
  };
}

/** Whether a pill kind is a provider skill/command extension. */
export function isExtensionKind(kind: string): boolean {
  return kind === "skill" || kind === "command" || kind === "unknown";
}

/** Whether an extension may only be invoked at the start of a line. */
export function requiresLineStart(kind: string): boolean {
  return isExtensionKind(kind) && kind !== "skill";
}

/** Display token shown in the menu, e.g. `/bro` or `@scout`. */
export function extensionToken(entry: {
  kind: string;
  name: string;
  token?: string;
}): string {
  if (entry.token && entry.token.length > 0) {
    return entry.token;
  }
  if (isExtensionKind(entry.kind)) {
    return `/${entry.name}`;
  }
  return `@${entry.kind}:${entry.name}`;
}

/** Characters that can appear inside an extension token. */
const TOKEN_CHARACTER = /[\w./:-]/;

/** One run of the draft: plain text or a whole selected extension token. */
export type ExtensionSegment =
  | { kind: "text"; text: string }
  | { kind: "extension"; entry: ComposerPill };

/**
 * Splits a draft into plain runs and whole extension tokens.
 *
 * A token counts only when it is delimited exactly like send-time expansion, so
 * a shorter name never splits the prefix of a longer one, and the longest
 * matching token wins at a shared start.
 */
export function splitExtensionSegments(
  text: string,
  entries: readonly ComposerPill[],
): ExtensionSegment[] {
  const candidates = entries
    .map((entry) => ({ entry, token: extensionToken(entry) }))
    .filter((candidate) => candidate.token.length > 0)
    .sort((a, b) => b.token.length - a.token.length);
  const segments: ExtensionSegment[] = [];
  let runStart = 0;
  let index = 0;
  while (index < text.length) {
    const match = candidates.find(({ entry, token }) => {
      if (!text.startsWith(token, index)) {
        return false;
      }
      const before = index === 0 ? "" : text.charAt(index - 1);
      const after = text.charAt(index + token.length);
      if (requiresLineStart(entry.kind) && !isLineStart(text, index)) {
        return false;
      }
      return (
        (before === "" || !TOKEN_CHARACTER.test(before)) &&
        (after === "" || !TOKEN_CHARACTER.test(after))
      );
    });
    if (!match) {
      index += 1;
      continue;
    }
    if (index > runStart) {
      segments.push({ kind: "text", text: text.slice(runStart, index) });
    }
    segments.push({ kind: "extension", entry: match.entry });
    index += match.token.length;
    runStart = index;
  }
  if (runStart < text.length) {
    segments.push({ kind: "text", text: text.slice(runStart) });
  }
  return segments;
}

/**
 * Removes every delimited occurrence of `token` plus one separator space.
 *
 * A following space is consumed when present; otherwise one preceding space is
 * removed if it is there. Other text, line breaks and spacing stay untouched.
 */
function removeToken(text: string, token: string): string {
  let result = "";
  let index = 0;
  while (index <= text.length) {
    const at = text.indexOf(token, index);
    if (at === -1) {
      return result + text.slice(index);
    }
    const before = at === 0 ? "" : text.charAt(at - 1);
    const end = at + token.length;
    const after = end >= text.length ? "" : text.charAt(end);
    if (
      (before === "" || !TOKEN_CHARACTER.test(before)) &&
      (after === "" || !TOKEN_CHARACTER.test(after))
    ) {
      const between = text.slice(index, at);
      if (after === " ") {
        result += between;
        index = end + 1;
        // A token at the end of the text leaves its preceding separator
        // dangling, since nothing follows to need the space.
        if (index === text.length) {
          result = result.replace(/ $/, "");
        }
      } else if (before === " ") {
        // Drop the separator space copied just before the token.
        result = (result + between).replace(/ $/, "");
        index = end;
      } else {
        result += between;
        index = end;
      }
    } else {
      // This is only a piece of a longer token; copy one character and keep
      // scanning so a later standalone occurrence still matches.
      result += text.slice(index, at + 1);
      index = at + 1;
    }
  }
  return result;
}

/** Removes every delimited occurrence of the selected tokens from `text`. */
export function removeExtensionTokens(
  text: string,
  entries: readonly ComposerPill[],
): string {
  let result = text;
  for (const entry of entries) {
    result = removeToken(result, extensionToken(entry));
  }
  return result;
}

/**
 * Expands every selected extension token in place to the harness-native
 * invocation the agent understands, leaving all other text and spacing intact.
 *
 * The agent receives plain text, so this is the only place a skill or command
 * token becomes the syntax its own CLI understands.
 */
export function composeExtensionMessage(
  text: string,
  selected: readonly ComposerPill[],
  available: readonly ComposerPill[] = [],
): string {
  const expansions = new Map<
    string,
    { invocation: string; lineStartOnly: boolean }
  >();
  const record = (entry: ComposerPill, override: boolean): void => {
    const invocation = entry.invocation?.trim() ?? "";
    if (invocation.length === 0) {
      return;
    }
    const token = extensionToken(entry);
    if (token.length === 0) {
      return;
    }
    if (override || !expansions.has(token)) {
      expansions.set(token, {
        invocation,
        lineStartOnly: requiresLineStart(entry.kind),
      });
    }
  };
  // Unselected catalog entries prefer the skill when names collide; selected
  // entries then override the catalog for their own token.
  const skillFirst = [...available].sort(
    (left, right) =>
      Number(right.kind === "skill") - Number(left.kind === "skill"),
  );
  for (const entry of skillFirst) {
    record(entry, false);
  }
  for (const entry of selected) {
    record(entry, true);
  }
  if (expansions.size === 0) {
    return text.trim();
  }
  const tokens = [...expansions.keys()].sort(
    (left, right) => right.length - left.length,
  );
  let result = "";
  let index = 0;
  while (index < text.length) {
    let matched: string | null = null;
    for (const token of tokens) {
      if (!text.startsWith(token, index)) {
        continue;
      }
      const expansion = expansions.get(token);
      if (expansion?.lineStartOnly && !isLineStart(text, index)) {
        continue;
      }
      const before = index === 0 ? "" : text.charAt(index - 1);
      const end = index + token.length;
      const after = end >= text.length ? "" : text.charAt(end);
      if (
        (before === "" || !TOKEN_CHARACTER.test(before)) &&
        (after === "" || !TOKEN_CHARACTER.test(after))
      ) {
        matched = token;
        break;
      }
    }
    if (matched === null) {
      result += text.charAt(index);
      index += 1;
    } else {
      result += expansions.get(matched)?.invocation ?? matched;
      index += matched.length;
    }
  }
  return result.trim();
}
