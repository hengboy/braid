import { Check, Copy, WrapText } from "lucide-react";
import {
  type ReactNode,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  canHighlightSource,
  codeLanguageLabel,
  HIGHLIGHT_DEBOUNCE_MS,
  type HighlightHandle,
  type HighlightToken,
  requestHighlight,
} from "../../lib/code-highlight";
import { useT } from "../../lib/i18n";
import { useResolvedTheme } from "../../lib/theme";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";

export type CodeBlockProps = {
  /** Raw fenced text with the parser's single trailing newline. */
  code: string;
  /** Info string of the fence, empty when the author wrote none. */
  language?: string;
  /** Optional filename or title shown in the code block header. */
  title?: string;
  className?: string;
};

type CopyState = "idle" | "copied" | "failed";

/** Shiki FontStyle bitmask flags (Italic=1, Bold=2, Underline=4). */
const FONT_STYLE_ITALIC = 1;
const FONT_STYLE_BOLD = 2;
const FONT_STYLE_UNDERLINE = 4;

/** Bounded cache so remounted code blocks initialize highlighted immediately. */
const HIGHLIGHT_CACHE_LIMIT = 64;
const highlightCache = new Map<string, HighlightToken[][]>();

function highlightCacheKey(
  language: string,
  source: string,
  resolved: string,
): string {
  return `${resolved}\u0000${language}\u0000${source}`;
}

function readCachedHighlight(key: string): HighlightToken[][] | undefined {
  return highlightCache.get(key);
}

function storeCachedHighlight(key: string, lines: HighlightToken[][]): void {
  highlightCache.set(key, lines);
  while (highlightCache.size > HIGHLIGHT_CACHE_LIMIT) {
    const oldest = highlightCache.keys().next().value;
    if (oldest === undefined) {
      break;
    }
    highlightCache.delete(oldest);
  }
}

/** Renders one highlighted source row, falling back to its plain text. */
export function HighlightedRow({ tokens }: { tokens: HighlightToken[] }) {
  return (
    <>
      {tokens.map((token, index) => {
        const styleBits = token.fontStyle ?? 0;
        return (
          <span
            key={`${index}-${token.content}`}
            style={{
              color: token.color,
              fontStyle:
                (styleBits & FONT_STYLE_ITALIC) !== 0 ? "italic" : undefined,
              fontWeight: (styleBits & FONT_STYLE_BOLD) !== 0 ? 600 : undefined,
              textDecoration:
                (styleBits & FONT_STYLE_UNDERLINE) !== 0
                  ? "underline"
                  : undefined,
            }}
          >
            {token.content}
          </span>
        );
      })}
    </>
  );
}

/**
 * Standalone progressive syntax-highlighted code surface without chrome,
 * shared by inline tool inspectors (commands, diffs, JSON arguments).
 */
export function HighlightedCode({
  code,
  language,
  className,
}: {
  code: string;
  language: string;
  className?: string;
}) {
  const [tokens, setTokens] = useState<HighlightToken[][] | null>(null);
  const resolved = useResolvedTheme();
  const source = useMemo(() => code.replace(/\n$/, ""), [code]);
  const blockKey = useId();

  useEffect(() => {
    if (!language.trim() || !source || !canHighlightSource(source)) {
      return;
    }
    let cancelled = false;
    let request: HighlightHandle | null = null;
    // Keep the previous tokens visible until the new answer arrives so a
    // streaming block never flashes plain text between highlights.
    const timer = window.setTimeout(() => {
      if (cancelled) {
        return;
      }
      request = requestHighlight(
        language,
        source.split("\n"),
        resolved,
        blockKey,
      );
      void request.result.then((lines) => {
        if (!cancelled && lines) {
          setTokens(lines);
        }
      });
    }, HIGHLIGHT_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      request?.cancel();
    };
  }, [language, source, resolved, blockKey]);

  return (
    <code className={cn("font-mono", className)}>
      {tokens
        ? tokens.map((line, index) => (
            <span key={index} className="block">
              {line.length > 0 ? <HighlightedRow tokens={line} /> : "\n"}
            </span>
          ))
        : source}
    </code>
  );
}

/**
 * One fenced code block with a language label, a copy action and its own wrap
 * toggle. Highlighting is progressive: the block stays plain monospace until
 * the shared worker answers, and the wrap toggle only changes this block.
 */
export function CodeBlock({
  code,
  language = "",
  title,
  className,
}: CodeBlockProps) {
  const t = useT();
  const [wrap, setWrap] = useState(false);
  const [copyState, setCopyState] = useState<CopyState>("idle");
  const resetTimerRef = useRef<number | null>(null);
  const resolved = useResolvedTheme();
  const source = useMemo(() => code.replace(/\n$/, ""), [code]);
  const blockKey = useId();
  const [tokens, setTokens] = useState<HighlightToken[][] | null>(() =>
    language.trim() && canHighlightSource(source)
      ? (readCachedHighlight(highlightCacheKey(language, source, resolved)) ??
        null)
      : null,
  );
  const label =
    title?.trim() ||
    (language.trim() ? codeLanguageLabel(language) : t("code"));

  useEffect(() => {
    return () => {
      if (resetTimerRef.current !== null) {
        window.clearTimeout(resetTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!language.trim() || !source || !canHighlightSource(source)) {
      return;
    }
    const key = highlightCacheKey(language, source, resolved);
    const cached = readCachedHighlight(key);
    if (cached) {
      setTokens(cached);
      return;
    }
    let cancelled = false;
    let request: HighlightHandle | null = null;
    // A streaming fence updates every frame; debounce the worker request while
    // keeping the last highlighted rows on screen instead of clearing them.
    const timer = window.setTimeout(() => {
      if (cancelled) {
        return;
      }
      request = requestHighlight(
        language,
        source.split("\n"),
        resolved,
        blockKey,
      );
      void request.result.then((lines) => {
        if (lines) {
          storeCachedHighlight(key, lines);
        }
        if (!cancelled && lines) {
          setTokens(lines);
        }
      });
    }, HIGHLIGHT_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      request?.cancel();
    };
  }, [language, source, resolved, blockKey]);

  const copy = () => {
    const clipboard =
      typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      setCopyState("failed");
      return;
    }
    clipboard.writeText(source).then(
      () => {
        setCopyState("copied");
        if (resetTimerRef.current !== null) {
          window.clearTimeout(resetTimerRef.current);
        }
        resetTimerRef.current = window.setTimeout(() => {
          setCopyState("idle");
        }, 1500);
      },
      () => setCopyState("failed"),
    );
  };

  const rows: ReactNode = tokens
    ? tokens.map((line, index) => (
        <span key={index} className="block">
          {line.some((token) => token.content.length > 0) ? (
            <HighlightedRow tokens={line} />
          ) : (
            // Keep one text node per empty row so a blank line still breaks.
            // Shiki reports blank lines as `[{ content: "" }]` as well as `[]`.
            "\n"
          )}
        </span>
      ))
    : source
      ? source.split("\n").map((line, index) => (
          <span key={index} className="block">
            {line.length > 0 ? line : "\n"}
          </span>
        ))
      : source;

  return (
    <div
      data-language={language || undefined}
      data-wrap={wrap ? "true" : "false"}
      className={cn(
        "chat-markdown-codeblock my-2.5 overflow-hidden rounded-lg border border-border/60 bg-surface/85",
        className,
      )}
    >
      <div className="flex items-center justify-between gap-2 border-b border-border/45 bg-surface-muted/45 px-3 py-1.5 select-none">
        <span className="truncate font-mono text-2xs tracking-wide text-muted-foreground">
          {label}
        </span>
        <div className="flex shrink-0 items-center gap-1" role="toolbar">
          {copyState === "failed" ? (
            <span role="status" className="text-2xs text-danger">
              {t("Copy failed")}
            </span>
          ) : null}
          {copyState === "copied" ? (
            <span role="status" className="text-2xs text-success">
              {t("Copied")}
            </span>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            className={cn(
              "h-6 gap-1 px-1.5 text-2xs text-muted-foreground hover:text-foreground",
              wrap && "bg-surface-raised/70 text-foreground",
            )}
            aria-pressed={wrap}
            onClick={() => setWrap((current) => !current)}
          >
            <WrapText className="size-3" aria-hidden="true" />
            <span>{t("Wrap")}</span>
          </Button>
          <Button
            size="sm"
            variant="ghost"
            className="h-6 gap-1 px-1.5 text-2xs text-muted-foreground hover:text-foreground"
            onClick={copy}
          >
            {copyState === "copied" ? (
              <Check className="size-3 text-success" aria-hidden="true" />
            ) : (
              <Copy className="size-3" aria-hidden="true" />
            )}
            <span>{t("Copy")}</span>
          </Button>
        </div>
      </div>
      <pre
        className={cn(
          "chat-code-scroll bg-transparent px-3.5 py-3 font-mono text-[length:var(--font-size-code)] leading-[1.6] text-foreground/92 overscroll-x-contain overscroll-y-none",
          wrap
            ? "break-words whitespace-pre-wrap"
            : "overflow-x-auto whitespace-pre",
        )}
      >
        <code className="font-mono text-[length:var(--font-size-code)]">
          {rows}
        </code>
      </pre>
    </div>
  );
}
