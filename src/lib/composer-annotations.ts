import type { AttachmentInfo } from "@braid/protocol-ts";

export type ComposerAnnotationRect = {
  x: number;
  y: number;
  width: number;
  height: number;
};

export type ComposerAnnotation = {
  id: string;
  url: string;
  title: string;
  tagName: string;
  selector: string;
  sourceFile: string | null;
  reactComponents: string[];
  textSnippet: string;
  comment: string;
  rect: ComposerAnnotationRect;
  thumbnailDataUrl: string | null;
  attachment: AttachmentInfo | null;
};

export type ComposerContext = {
  id: string;
  url: string;
  title: string;
  formatted: string;
  thumbnailDataUrl: string | null;
  attachment: AttachmentInfo | null;
};

export type ElementContextMarkdownInput = {
  url: string;
  title: string;
  selector: string;
  sourceFile?: string | null;
  reactComponents?: readonly string[];
  textSnippet?: string | null;
  comment?: string | null;
};

export type ParsedElementContext = {
  url: string;
  title: string;
  selector: string;
  sourceFile: string;
  reactComponents: string[];
  textSnippet: string;
  comment: string;
};

export type ParsedComposerMessage = {
  annotations: ParsedElementContext[];
  rest: string;
};

const BLOCK_HEADER = "## Element context";

let composerItemSequence = 0;

export function nextComposerItemId(prefix: string): string {
  composerItemSequence += 1;
  return `${prefix}-${Date.now().toString(36)}-${composerItemSequence}`;
}

function singleLine(value: string | null | undefined): string {
  return (value ?? "").replace(/\r\n?/g, "\n").replace(/\n+/g, " ").trim();
}

function normalizeComponents(
  components: readonly string[] | null | undefined,
): string[] {
  if (!Array.isArray(components)) {
    return [];
  }
  const normalized: string[] = [];
  for (const item of components) {
    if (typeof item !== "string") {
      continue;
    }
    const value = singleLine(item);
    if (value) {
      normalized.push(value);
    }
  }
  return normalized;
}

function formatSourceLine(
  sourceFile: string | null | undefined,
  reactComponents: readonly string[] | null | undefined,
): string {
  const file = singleLine(sourceFile);
  const components = normalizeComponents(reactComponents).join(" > ");
  if (file && components) {
    return `\`${file}\` (${components})`;
  }
  if (file) {
    return `\`${file}\``;
  }
  if (components) {
    return components;
  }
  return "";
}

export function formatElementContextMarkdown(
  input: ElementContextMarkdownInput,
): string {
  const lines: string[] = [BLOCK_HEADER];
  const url = singleLine(input.url);
  if (url) {
    lines.push(`- URL: ${url}`);
  }
  const title = singleLine(input.title);
  if (title) {
    lines.push(`- Title: ${title}`);
  }
  const selector = singleLine(input.selector);
  if (selector) {
    lines.push(`- Selector: \`${selector}\``);
  }
  const source = formatSourceLine(input.sourceFile, input.reactComponents);
  if (source) {
    lines.push(`- Source: ${source}`);
  }
  const text = singleLine(input.textSnippet);
  if (text) {
    lines.push(`- Text: ${text}`);
  }
  const comment = singleLine(input.comment);
  if (comment) {
    lines.push(`- Comment: ${comment}`);
  }
  return lines.join("\n");
}

function hostnameFromUrl(url: string): string {
  const trimmed = url.trim();
  if (!trimmed) {
    return "";
  }
  try {
    return new URL(trimmed).hostname;
  } catch {
    return "";
  }
}

export function formatElementContextLine(input: {
  tagName: string;
  textSnippet: string;
  url: string;
}): string {
  const tag = input.tagName.trim().toLowerCase() || "element";
  const text = singleLine(input.textSnippet);
  const host = hostnameFromUrl(input.url);
  let line = `<${tag}>`;
  if (text) {
    line += ` "${text}"`;
  }
  if (host) {
    line += ` · ${host}`;
  }
  return line;
}

export function formatComposerAnnotationAsMarkdown(
  annotation: ComposerAnnotation,
): string {
  return formatElementContextMarkdown({
    url: annotation.url,
    title: annotation.title,
    selector: annotation.selector,
    sourceFile: annotation.sourceFile,
    reactComponents: annotation.reactComponents,
    textSnippet: annotation.textSnippet,
    comment: annotation.comment,
  });
}

export function formatComposerAnnotationsAsMarkdown(
  annotations: readonly ComposerAnnotation[],
): string {
  return annotations
    .map((annotation) => formatComposerAnnotationAsMarkdown(annotation))
    .join("\n\n");
}

function stripBackticks(value: string): string {
  const trimmed = value.trim();
  if (trimmed.length >= 2 && trimmed.startsWith("`") && trimmed.endsWith("`")) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

function splitComponents(value: string): string[] {
  return value
    .split(">")
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
}

function parseSourceField(raw: string): {
  sourceFile: string;
  reactComponents: string[];
} {
  const value = raw.trim();
  if (!value) {
    return { sourceFile: "", reactComponents: [] };
  }
  if (value.startsWith("`")) {
    const closing = value.indexOf("`", 1);
    if (closing > 0) {
      const sourceFile = value.slice(1, closing).trim();
      const remainder = value.slice(closing + 1).trim();
      if (
        remainder.startsWith("(") &&
        remainder.endsWith(")") &&
        remainder.length >= 2
      ) {
        return {
          sourceFile,
          reactComponents: splitComponents(remainder.slice(1, -1)),
        };
      }
      return { sourceFile, reactComponents: [] };
    }
  }
  if (value.startsWith("(") && value.endsWith(")") && value.length >= 2) {
    return {
      sourceFile: "",
      reactComponents: splitComponents(value.slice(1, -1)),
    };
  }
  if (value.includes(">")) {
    return { sourceFile: "", reactComponents: splitComponents(value) };
  }
  return { sourceFile: value, reactComponents: [] };
}

function trimOuterBlankLines(text: string): string {
  const lines = text.split("\n");
  let start = 0;
  let end = lines.length;
  while (start < end && lines[start].trim() === "") {
    start += 1;
  }
  while (end > start && lines[end - 1].trim() === "") {
    end -= 1;
  }
  return lines.slice(start, end).join("\n");
}

export function parseComposerAnnotationsFromMessage(
  text: string,
): ParsedComposerMessage {
  const normalized = text.replace(/\r\n?/g, "\n");
  if (!normalized.includes(BLOCK_HEADER)) {
    return { annotations: [], rest: trimOuterBlankLines(normalized) };
  }
  const lines = normalized.split("\n");
  const fenced = new Array<boolean>(lines.length).fill(false);
  let fenceChar: string | null = null;
  for (let i = 0; i < lines.length; i += 1) {
    const fence = /^(`{3,}|~{3,})/.exec(lines[i].trim());
    if (fenceChar === null) {
      if (fence) {
        fenceChar = fence[1][0];
        fenced[i] = true;
      }
      continue;
    }
    fenced[i] = true;
    if (fence && fence[1][0] === fenceChar) {
      fenceChar = null;
    }
  }
  const removed = new Array<boolean>(lines.length).fill(false);
  const annotations: ParsedElementContext[] = [];
  let index = 0;
  while (index < lines.length) {
    if (fenced[index] || lines[index].trim() !== BLOCK_HEADER) {
      index += 1;
      continue;
    }
    const start = index;
    let cursor = index + 1;
    const fields: {
      url?: string;
      title?: string;
      selector?: string;
      sourceFile?: string;
      reactComponents?: string[];
      textSnippet?: string;
      comment?: string;
    } = {};
    let recognized = false;
    while (cursor < lines.length) {
      const line = lines[cursor].trim();
      if (!line) {
        break;
      }
      if (line === BLOCK_HEADER || line.startsWith("## ")) {
        break;
      }
      const match = /^- ([A-Za-z][A-Za-z ]*):(?:\s?(.*))?$/.exec(line);
      if (!match) {
        break;
      }
      const key = match[1].trim().toLowerCase();
      const value = match[2] ?? "";
      if (key === "url") {
        fields.url = value.trim();
      } else if (key === "title") {
        fields.title = value.trim();
      } else if (key === "selector") {
        fields.selector = stripBackticks(value);
      } else if (key === "source") {
        const parsedSource = parseSourceField(value);
        fields.sourceFile = parsedSource.sourceFile;
        fields.reactComponents = parsedSource.reactComponents;
      } else if (key === "text") {
        fields.textSnippet = value.trim();
      } else if (key === "comment") {
        fields.comment = value.trim();
      } else {
        break;
      }
      recognized = true;
      cursor += 1;
    }
    const parsed: ParsedElementContext = {
      url: fields.url ?? "",
      title: fields.title ?? "",
      selector: fields.selector ?? "",
      sourceFile: fields.sourceFile ?? "",
      reactComponents: fields.reactComponents ?? [],
      textSnippet: fields.textSnippet ?? "",
      comment: fields.comment ?? "",
    };
    const hasContent = Boolean(
      parsed.url ||
        parsed.title ||
        parsed.selector ||
        parsed.sourceFile ||
        parsed.reactComponents.length > 0 ||
        parsed.textSnippet ||
        parsed.comment,
    );
    const hasSignature = Boolean(parsed.url || parsed.selector);
    if (!recognized || !hasContent || !hasSignature) {
      index += 1;
      continue;
    }
    annotations.push(parsed);
    for (let k = start; k < cursor; k += 1) {
      removed[k] = true;
    }
    let end = cursor;
    while (end < lines.length && !removed[end] && lines[end].trim() === "") {
      removed[end] = true;
      end += 1;
    }
    index = end;
  }
  const restLines = lines.filter((_, lineIndex) => !removed[lineIndex]);
  return {
    annotations,
    rest: trimOuterBlankLines(restLines.join("\n")),
  };
}

export function groupComposerAnnotationsByPage(
  annotations: readonly ComposerAnnotation[],
): {
  key: string;
  url: string;
  title: string;
  annotations: ComposerAnnotation[];
}[] {
  const groups = new Map<
    string,
    {
      key: string;
      url: string;
      title: string;
      annotations: ComposerAnnotation[];
    }
  >();
  for (const annotation of annotations) {
    const key = `${annotation.url}::${annotation.title}`;
    const existing = groups.get(key);
    if (existing) {
      existing.annotations.push(annotation);
      continue;
    }
    groups.set(key, {
      key,
      url: annotation.url,
      title: annotation.title,
      annotations: [annotation],
    });
  }
  return Array.from(groups.values());
}

function mergeById<T extends { id: string }>(
  existing: readonly T[],
  incoming: readonly T[] | undefined,
): T[] {
  const merged = [...existing];
  if (!incoming) {
    return merged;
  }
  for (const item of incoming) {
    const index = merged.findIndex((row) => row.id === item.id);
    if (index >= 0) {
      merged[index] = item;
    } else {
      merged.push(item);
    }
  }
  return merged;
}

export function mergeComposerAnnotations(
  existing: readonly ComposerAnnotation[],
  incoming: readonly ComposerAnnotation[] | undefined,
): ComposerAnnotation[] {
  return mergeById(existing, incoming);
}

export function mergeComposerContexts(
  existing: readonly ComposerContext[],
  incoming: readonly ComposerContext[] | undefined,
): ComposerContext[] {
  return mergeById(existing, incoming);
}

export function composerAnnotationSummary(
  annotation: ComposerAnnotation,
): string {
  const comment = annotation.comment.trim();
  if (comment) {
    return comment;
  }
  const firstComponent =
    normalizeComponents(annotation.reactComponents)[0] ?? "";
  const parts = [
    firstComponent,
    annotation.sourceFile?.trim() ?? "",
    annotation.selector.trim(),
  ].filter((part) => part.length > 0);
  return parts.join(" · ");
}
