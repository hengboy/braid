/**
 * Syntax highlighting worker for the review drawer. Shiki loads grammars and
 * themes off the main thread so a large patch never blocks input, and the
 * answer is a plain token list rather than HTML so the renderer stays the only
 * place that writes markup.
 */
import { type BundledLanguage, createHighlighter } from "shiki";

type HighlightRequest = {
  id: number;
  language: string;
  lines: string[];
};

type HighlightToken = { content: string; color?: string; fontStyle?: number };

type HighlightResponse =
  | { id: number; lines: HighlightToken[][] }
  | { id: number; error: string };

type WorkerScope = {
  onmessage: ((event: MessageEvent<HighlightRequest>) => void) | null;
  postMessage: (message: HighlightResponse) => void;
};

const scope = self as unknown as WorkerScope;

const THEME = "github-light";
const LANGUAGES: BundledLanguage[] = [
  "typescript",
  "tsx",
  "javascript",
  "jsx",
  "json",
  "css",
  "html",
  "markdown",
  "rust",
  "python",
  "go",
  "shellscript",
  "yaml",
  "toml",
];

type Highlighter = Awaited<ReturnType<typeof createHighlighter>>;

let highlighterPromise: Promise<Highlighter> | null = null;

function getHighlighter(): Promise<Highlighter> {
  if (!highlighterPromise) {
    highlighterPromise = createHighlighter({
      themes: [THEME],
      langs: LANGUAGES,
    });
  }
  return highlighterPromise;
}

function resolveLanguage(language: string): BundledLanguage | "text" {
  return LANGUAGES.includes(language as BundledLanguage)
    ? (language as BundledLanguage)
    : "text";
}

async function highlight(
  request: HighlightRequest,
): Promise<HighlightToken[][]> {
  if (request.lines.length === 0) {
    return [];
  }
  const highlighter = await getHighlighter();
  const result = await highlighter.codeToTokens(request.lines.join("\n"), {
    lang: resolveLanguage(request.language),
    theme: THEME,
  });
  return result.tokens.map((line) =>
    line.map((token) => ({
      content: token.content,
      color: token.color,
      fontStyle: token.fontStyle,
    })),
  );
}

scope.onmessage = (event) => {
  const request = event.data;
  void highlight(request)
    .then((lines) => {
      scope.postMessage({ id: request.id, lines });
    })
    .catch((error: unknown) => {
      scope.postMessage({
        id: request.id,
        error: error instanceof Error ? error.message : "highlight failed",
      });
    });
};
