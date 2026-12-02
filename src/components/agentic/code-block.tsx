import { type ReactNode, useEffect, useMemo, useState } from "react";
import {
  codeLanguageLabel,
  type HighlightToken,
  requestHighlight,
} from "../../lib/code-highlight";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";

export type CodeBlockProps = {
  /** Raw fenced text with the parser's single trailing newline. */
  code: string;
  /** Info string of the fence, empty when the author wrote none. */
  language?: string;
  className?: string;
};

type CopyState = "idle" | "copied" | "failed";

/** Renders one highlighted source row, falling back to its plain text. */
function HighlightedRow({ tokens }: { tokens: HighlightToken[] }) {
  return (
    <>
      {tokens.map((token, index) => (
        <span
          key={`${index}-${token.content}`}
          style={{
            color: token.color,
            fontStyle:
              token.fontStyle && token.fontStyle > 0 ? "italic" : undefined,
          }}
        >
          {token.content}
        </span>
      ))}
    </>
  );
}

/**
 * One fenced code block with a language label, a copy action and its own wrap
 * toggle. Highlighting is progressive: the block stays plain monospace until
 * the shared worker answers, and the wrap toggle only changes this block.
 */
export function CodeBlock({ code, language = "", className }: CodeBlockProps) {
  const [wrap, setWrap] = useState(false);
  const [copyState, setCopyState] = useState<CopyState>("idle");
  const [tokens, setTokens] = useState<HighlightToken[][] | null>(null);
  const source = useMemo(() => code.replace(/\n$/, ""), [code]);
  const label = codeLanguageLabel(language);

  useEffect(() => {
    setTokens(null);
    if (!language.trim()) {
      return;
    }
    const request = requestHighlight(language, source.split("\n"));
    let cancelled = false;
    void request.result.then((lines) => {
      if (!cancelled && lines) {
        setTokens(lines);
      }
    });
    return () => {
      cancelled = true;
      request.cancel();
    };
  }, [language, source]);

  const copy = () => {
    const clipboard =
      typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      setCopyState("failed");
      return;
    }
    clipboard.writeText(source).then(
      () => setCopyState("copied"),
      () => setCopyState("failed"),
    );
  };

  const rows: ReactNode = tokens
    ? tokens.map((line, index) => (
        <span key={index} className="block">
          {line.length > 0 ? (
            <HighlightedRow tokens={line} />
          ) : (
            // Keep one text node per empty row so a blank line still breaks.
            "\n"
          )}
        </span>
      ))
    : source;

  return (
    <div
      className={cn(
        "my-2 overflow-hidden rounded-md border border-border",
        className,
      )}
    >
      <div className="flex items-center justify-between gap-2 border-b border-border bg-surface-muted px-2 py-1">
        <span className="font-mono text-[0.65rem] tracking-wide text-muted-foreground uppercase">
          {label}
        </span>
        <div className="flex items-center gap-1">
          {copyState === "failed" ? (
            <span role="status" className="text-[0.65rem] text-danger">
              Copy failed
            </span>
          ) : null}
          {copyState === "copied" ? (
            <span
              role="status"
              className="text-[0.65rem] text-muted-foreground"
            >
              Copied
            </span>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            className="h-5 px-1.5 text-[0.65rem]"
            onClick={copy}
          >
            Copy
          </Button>
          <Button
            size="sm"
            variant="ghost"
            className="h-5 px-1.5 text-[0.65rem]"
            aria-pressed={wrap}
            onClick={() => setWrap((current) => !current)}
          >
            Wrap
          </Button>
        </div>
      </div>
      <pre
        className={cn(
          "bg-surface-muted px-3 py-2 font-mono text-xs text-foreground",
          wrap
            ? "break-words whitespace-pre-wrap"
            : "overflow-x-auto whitespace-pre",
        )}
      >
        <code className="font-mono text-xs">{rows}</code>
      </pre>
    </div>
  );
}
