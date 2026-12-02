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

type HighlightRequest = { id: number; language: string; lines: string[] };

type HighlightResponse =
  | { id: number; lines: HighlightToken[][] }
  | { id: number; error: string };

export type HighlightHandle = {
  /** Resolves to token rows, or `null` when highlighting is unavailable. */
  result: Promise<HighlightToken[][] | null>;
  /** Drops the pending request without touching the shared worker. */
  cancel: () => void;
};

let worker: Worker | null = null;
let workerUnavailable = false;
let nextRequestId = 1;
const pending = new Map<number, (response: HighlightResponse) => void>();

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
      const handler = pending.get(event.data.id);
      if (handler) {
        pending.delete(event.data.id);
        handler(event.data);
      }
    };
    created.onerror = () => {
      workerUnavailable = true;
      for (const handler of pending.values()) {
        handler({ id: 0, error: "highlight worker failed" });
      }
      pending.clear();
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
): HighlightHandle {
  const activeWorker = lines.length > 0 ? getHighlightWorker() : null;
  if (!activeWorker) {
    return { result: Promise.resolve(null), cancel: () => {} };
  }
  const id = nextRequestId;
  nextRequestId += 1;
  const result = new Promise<HighlightToken[][] | null>((resolve) => {
    pending.set(id, (response) => {
      resolve("error" in response ? null : response.lines);
    });
    try {
      activeWorker.postMessage({
        id,
        language: highlightLanguage(language),
        lines,
      } satisfies HighlightRequest);
    } catch {
      pending.delete(id);
      resolve(null);
    }
  });
  return {
    result,
    cancel: () => {
      pending.delete(id);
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
  yml: "yaml",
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
  html: "HTML",
  md: "Markdown",
  markdown: "Markdown",
  rs: "Rust",
  rust: "Rust",
  py: "Python",
  python: "Python",
  go: "Go",
  sh: "Shell",
  bash: "Shell",
  zsh: "Shell",
  shellscript: "Shell",
  yaml: "YAML",
  yml: "YAML",
  toml: "TOML",
  sql: "SQL",
  text: "Text",
};

/** Human name of a fenced block's language; an absent language reads `code`. */
export function codeLanguageLabel(language: string): string {
  const normalized = language.trim().toLowerCase();
  if (!normalized) {
    return "code";
  }
  return LANGUAGE_LABELS[normalized] ?? normalized;
}
