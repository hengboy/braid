/**
 * Syntax highlighting worker shared by assistant code blocks and the review
 * drawer. Shiki runs off the main thread on its JavaScript regex engine, so the
 * worker ships no WebAssembly, and the light and dark themes and each grammar
 * arrive as separate dynamic imports the first time a block asks for them. The
 * answer is a plain token list rather than HTML so the renderer stays the only
 * place that writes markup.
 */
import type { HighlighterCore, LanguageRegistration } from "shiki/core";
import { createHighlighterCore } from "shiki/core";
import { createJavaScriptRegexEngine } from "shiki/engine/javascript";

type HighlightTheme = "light" | "dark";

type HighlightRequest = {
  id: number;
  language: string;
  lines: string[];
  theme: HighlightTheme;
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

const THEMES = {
  dark: "github-dark-default",
  light: "github-light-default",
} as const;

/**
 * Grammars that ship as their own chunk, keyed by the language id a caller
 * reports. A language outside this map highlights as plain text instead of
 * pulling in extra grammars.
 */
const LANGUAGE_LOADERS = {
  typescript: () => import("shiki/langs/typescript.mjs"),
  tsx: () => import("shiki/langs/tsx.mjs"),
  javascript: () => import("shiki/langs/javascript.mjs"),
  jsx: () => import("shiki/langs/jsx.mjs"),
  json: () => import("shiki/langs/json.mjs"),
  css: () => import("shiki/langs/css.mjs"),
  scss: () => import("shiki/langs/scss.mjs"),
  html: () => import("shiki/langs/html.mjs"),
  xml: () => import("shiki/langs/xml.mjs"),
  vue: () => import("shiki/langs/vue.mjs"),
  markdown: () => import("shiki/langs/markdown.mjs"),
  rust: () => import("shiki/langs/rust.mjs"),
  python: () => import("shiki/langs/python.mjs"),
  go: () => import("shiki/langs/go.mjs"),
  java: () => import("shiki/langs/java.mjs"),
  kotlin: () => import("shiki/langs/kotlin.mjs"),
  swift: () => import("shiki/langs/swift.mjs"),
  c: () => import("shiki/langs/c.mjs"),
  cpp: () => import("shiki/langs/cpp.mjs"),
  sql: () => import("shiki/langs/sql.mjs"),
  graphql: () => import("shiki/langs/graphql.mjs"),
  shellscript: () => import("shiki/langs/shellscript.mjs"),
  docker: () => import("shiki/langs/docker.mjs"),
  diff: () => import("shiki/langs/diff.mjs"),
  yaml: () => import("shiki/langs/yaml.mjs"),
  toml: () => import("shiki/langs/toml.mjs"),
} satisfies Record<string, () => Promise<{ default: LanguageRegistration[] }>>;

type SupportedLanguage = keyof typeof LANGUAGE_LOADERS;

let corePromise: Promise<HighlighterCore> | null = null;

const loadedLanguages = new Map<SupportedLanguage, Promise<void>>();

function getCore(): Promise<HighlighterCore> {
  if (!corePromise) {
    corePromise = createHighlighterCore({
      engine: createJavaScriptRegexEngine(),
      themes: [
        () => import("shiki/themes/github-dark-default.mjs"),
        () => import("shiki/themes/github-light-default.mjs"),
      ],
    });
  }
  return corePromise;
}

function resolveLanguage(language: string): SupportedLanguage | null {
  return Object.hasOwn(LANGUAGE_LOADERS, language)
    ? (language as SupportedLanguage)
    : null;
}

/** Imports a grammar once; concurrent requests share the same import. */
function loadLanguage(
  core: HighlighterCore,
  language: SupportedLanguage,
): Promise<void> {
  let loading = loadedLanguages.get(language);
  if (!loading) {
    loading = core.loadLanguage(LANGUAGE_LOADERS[language]);
    loadedLanguages.set(language, loading);
  }
  return loading;
}

async function highlight(
  request: HighlightRequest,
): Promise<HighlightToken[][]> {
  if (request.lines.length === 0) {
    return [];
  }
  const core = await getCore();
  const language = resolveLanguage(request.language);
  if (language) {
    await loadLanguage(core, language);
  }
  const result = core.codeToTokens(request.lines.join("\n"), {
    lang: language ?? "text",
    theme: request.theme === "light" ? THEMES.light : THEMES.dark,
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
