/** Parses a structured tool input, ignoring plain text, arrays and invalid JSON. */
export function toolInputObject(
  input: string | null | undefined,
): Record<string, unknown> | null {
  const text = input?.trim();
  if (!text?.startsWith("{")) {
    return null;
  }
  try {
    const parsed: unknown = JSON.parse(text);
    return typeof parsed === "object" &&
      parsed !== null &&
      !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

/** First non-empty string field among `keys` of a structured tool input. */
export function toolInputField(
  input: string | null | undefined,
  keys: readonly string[],
): string | null {
  const object = toolInputObject(input);
  if (!object) {
    return null;
  }
  for (const key of keys) {
    const value = object[key];
    if (typeof value === "string" && value.trim()) {
      return value;
    }
  }
  return null;
}

/** First non-empty line, shortened for one inline preview. */
export function firstLinePreview(text: string, limit = 140): string {
  const line = text
    .split("\n")
    .map((candidate) => candidate.trim())
    .find(Boolean);
  if (!line) {
    return "";
  }
  return line.length > limit ? `${line.slice(0, limit)}…` : line;
}

const DESCRIPTIVE_KEYS = [
  "description",
  "summary",
  "command",
  "query",
  "pattern",
  "path",
  "filePath",
  "file_path",
  "url",
  "code",
  "prompt",
  "name",
] as const;

/**
 * One-line description of a tool input: the provider's own descriptive field when it has one,
 * otherwise the first meaningful line of the raw input. JSON framing is stripped so a reader never
 * sees `{"code":"…` as the summary.
 */
export function compactToolInput(
  input: string | null | undefined,
): string | null {
  const text = input?.trim();
  if (!text) {
    return null;
  }
  const described = toolInputField(text, DESCRIPTIVE_KEYS);
  if (described) {
    return firstLinePreview(described) || null;
  }
  const object = toolInputObject(text);
  const firstString = object
    ? Object.entries(object).find(
        (entry): entry is [string, string] =>
          typeof entry[1] === "string" && entry[1].trim() !== "",
      )
    : undefined;
  const preview = firstLinePreview(
    firstString ? `${firstString[0]}: ${firstString[1]}` : text,
  );
  return preview || null;
}

/** Pretty-prints a JSON tool input; plain text is returned unchanged. */
export function prettyToolInput(
  input: string | null | undefined,
): string | null {
  const text = input?.trim();
  if (!text) {
    return null;
  }
  const object = toolInputObject(text);
  if (object) {
    return JSON.stringify(object, null, 2);
  }
  return text;
}
