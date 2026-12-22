/**
 * Shared Shiki highlighting bridge for assistant code blocks and the review
 * diff viewer. The worker runs on Shiki's JavaScript regex engine, so no
 * WebAssembly ships to the client. An unavailable worker, an unknown language
 * or a failed request leaves the caller rendering plain monospace text.
 */
export type HighlightToken = {
  content: string;
  color?: string;
  fontStyle?: number;
};

/** Shiki theme family the worker highlights against. */
export type HighlightTheme = "light" | "dark";

type HighlightRequest = {
  id: number;
  language: string;
  lines: string[];
  theme: HighlightTheme;
  /** Optional stable block identity; newer requests supersede older ones. */
  blockKey?: string;
};

type CancelMessage = { type: "cancel"; id: number };

type HighlightResponse =
  | { id: number; lines: HighlightToken[][] }
  | { id: number; error: string };

export type HighlightHandle = {
  /** Resolves to token rows, or `null` when highlighting is unavailable. */
  result: Promise<HighlightToken[][] | null>;
  /** Drops the pending request without touching the shared worker. */
  cancel: () => void;
};

/** Debounce applied to rapidly changing streaming code before asking the worker. */
export const HIGHLIGHT_DEBOUNCE_MS = 150;

/**
 * Upper bounds for syntax highlighting a single code block. Past this size the
 * block stays plain monospace: a large block expands into thousands of token
 * spans, and mounting or updating that DOM while the timeline scrolls stalls
 * the main thread long enough to freeze every status animation in the webview.
 */
export const HIGHLIGHT_MAX_LINES = 120;
export const HIGHLIGHT_MAX_CHARS = 12_000;

/** Whether a code block is small enough to be tokenized without blocking scroll. */
export function canHighlightSource(source: string): boolean {
  if (source.length > HIGHLIGHT_MAX_CHARS) {
    return false;
  }
  let lines = 1;
  for (let index = 0; index < source.length; index += 1) {
    if (source.charCodeAt(index) === 10) {
      lines += 1;
      if (lines > HIGHLIGHT_MAX_LINES) {
        return false;
      }
    }
  }
  return true;
}

let worker: Worker | null = null;
let workerUnavailable = false;
let nextRequestId = 1;
const pending = new Map<
  number,
  {
    blockKey?: string;
    resolve: (lines: HighlightToken[][] | null) => void;
  }
>();
/** Latest request id per block, so newer content supersedes older work. */
const latestByBlock = new Map<string, number>();

/** Lazily creates the highlighting worker; an unavailable worker stays null. */
function getHighlightWorker(): Worker | null {
  if (workerUnavailable) {
    return null;
  }
  if (worker) {
    return worker;
  }
  if (typeof Worker === "undefined") {
    workerUnavailable = true;
    return null;
  }
  try {
    const created = new Worker(
      new URL("./code-highlighter.worker.ts", import.meta.url),
      { type: "module" },
    );
    created.onmessage = (event: MessageEvent<HighlightResponse>) => {
      const entry = pending.get(event.data.id);
      if (!entry) {
        return;
      }
      pending.delete(event.data.id);
      if (
        entry.blockKey !== undefined &&
        latestByBlock.get(entry.blockKey) === event.data.id
      ) {
        latestByBlock.delete(entry.blockKey);
      }
      entry.resolve("error" in event.data ? null : event.data.lines);
    };
    created.onerror = () => {
      workerUnavailable = true;
      for (const entry of pending.values()) {
        entry.resolve(null);
      }
      pending.clear();
      latestByBlock.clear();
    };
    worker = created;
    return worker;
  } catch {
    workerUnavailable = true;
    return null;
  }
}

/**
 * Asks the shared worker to tokenize `lines`. The caller keeps rendering plain
 * text until the promise resolves, and a failed or unavailable worker resolves
 * to `null` rather than rejecting.
 */
export function requestHighlight(
  language: string,
  lines: string[],
  theme: HighlightTheme,
  blockKey?: string,
): HighlightHandle {
  const activeWorker = lines.length > 0 ? getHighlightWorker() : null;
  if (!activeWorker) {
    return { result: Promise.resolve(null), cancel: () => {} };
  }
  const id = nextRequestId;
  nextRequestId += 1;
  const cancelPending = (notifyWorker: boolean): void => {
    const entry = pending.get(id);
    if (!entry) {
      return;
    }
    pending.delete(id);
    if (blockKey !== undefined && latestByBlock.get(blockKey) === id) {
      latestByBlock.delete(blockKey);
    }
    if (notifyWorker) {
      try {
        activeWorker.postMessage({
          type: "cancel",
          id,
        } satisfies CancelMessage);
      } catch {
        // A terminated worker has already dropped its queue.
      }
    }
    entry.resolve(null);
  };
  if (blockKey !== undefined) {
    const previous = latestByBlock.get(blockKey);
    if (previous !== undefined) {
      const previousEntry = pending.get(previous);
      if (previousEntry) {
        pending.delete(previous);
        previousEntry.resolve(null);
        try {
          activeWorker.postMessage({
            type: "cancel",
            id: previous,
          } satisfies CancelMessage);
        } catch {
          // A terminated worker has already dropped its queue.
        }
      }
    }
    latestByBlock.set(blockKey, id);
  }
  const result = new Promise<HighlightToken[][] | null>((resolve) => {
    pending.set(id, { blockKey, resolve });
    try {
      activeWorker.postMessage({
        id,
        language: highlightLanguage(language),
        lines,
        theme,
        blockKey,
      } satisfies HighlightRequest);
    } catch {
      pending.delete(id);
      resolve(null);
    }
  });
  return {
    result,
    cancel: () => {
      cancelPending(true);
    },
  };
}

/** Canonical worker grammar ids for the short fence aliases authors write. */
const LANGUAGE_IDS: Record<string, string> = {
  ts: "typescript",
  js: "javascript",
  md: "markdown",
  rs: "rust",
  py: "python",
  sh: "shellscript",
  bash: "shellscript",
  zsh: "shellscript",
  shell: "shellscript",
  yml: "yaml",
  dockerfile: "docker",
  "c++": "cpp",
  cxx: "cpp",
  cc: "cpp",
  h: "c",
  hpp: "cpp",
  kt: "kotlin",
  gql: "graphql",
  patch: "diff",
  svg: "xml",
};

/** The grammar id a reported language resolves to before the worker loads it. */
export function highlightLanguage(language: string): string {
  const normalized = language.trim().toLowerCase();
  return LANGUAGE_IDS[normalized] ?? normalized;
}

/** Display names for the languages a fenced block or a patch path can name. */
const LANGUAGE_LABELS: Record<string, string> = {
  ts: "TypeScript",
  typescript: "TypeScript",
  tsx: "TSX",
  js: "JavaScript",
  javascript: "JavaScript",
  jsx: "JSX",
  json: "JSON",
  css: "CSS",
  scss: "SCSS",
  html: "HTML",
  xml: "XML",
  svg: "SVG",
  vue: "Vue",
  md: "Markdown",
  markdown: "Markdown",
  rs: "Rust",
  rust: "Rust",
  py: "Python",
  python: "Python",
  go: "Go",
  java: "Java",
  kt: "Kotlin",
  kotlin: "Kotlin",
  swift: "Swift",
  c: "C",
  h: "C",
  cpp: "C++",
  "c++": "C++",
  cxx: "C++",
  cc: "C++",
  hpp: "C++",
  sh: "Shell",
  bash: "Shell",
  zsh: "Shell",
  shell: "Shell",
  shellscript: "Shell",
  docker: "Dockerfile",
  dockerfile: "Dockerfile",
  diff: "Diff",
  patch: "Diff",
  yaml: "YAML",
  yml: "YAML",
  toml: "TOML",
  sql: "SQL",
  graphql: "GraphQL",
  gql: "GraphQL",
  text: "Text",
  plain: "Text",
  plaintext: "Text",
};

/** Human name of a fenced block's language; an absent language reads `code`. */
export function codeLanguageLabel(language: string): string {
  const normalized = language.trim().toLowerCase();
  if (!normalized) {
    return "code";
  }
  return LANGUAGE_LABELS[normalized] ?? normalized;
}
