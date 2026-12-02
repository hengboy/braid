import type { Components } from "react-markdown";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { cn } from "../../lib/utils";

/** Schemes Braid navigation supports, plus relative and anchor targets. */
const SAFE_PROTOCOL = /^(?:https?:|mailto:|braid-ctx:)/i;
const ANY_PROTOCOL = /^[a-z][a-z0-9+.-]*:/i;

/**
 * Keeps a Markdown link navigable only when it targets an allowed scheme or a
 * relative/anchor path. Any other scheme is returned as null so the link
 * renders as inert text instead of a navigable anchor.
 */
function safeHref(href: string | undefined): string | null {
  if (!href) {
    return null;
  }
  const value = href.trim();
  if (SAFE_PROTOCOL.test(value)) {
    return value;
  }
  if (ANY_PROTOCOL.test(value)) {
    return null;
  }
  return value;
}

/**
 * Container prefixes that precede line-leading content: blockquote markers and
 * bullet or ordered list markers, nested in any order. Leading indentation
 * before the first marker stays within CommonMark's three-space limit so an
 * indented code block keeps its bytes.
 */
const LINE_PREFIX = String.raw`(?: {0,3}(?:>[ \t]*|[-*+][ \t]+|\d{1,9}[.)][ \t]+))*`;
/**
 * A real tag-like raw-HTML opener. The name boundary excludes autolinks such
 * as `<https://example.com>` or `<user@example.com>`, whose name is followed
 * by `:` or `@`.
 */
const HTML_OPENER = String.raw`(?:\/?[A-Za-z][A-Za-z0-9-]*(?=[\s/>]|$)|[!?])`;
const LINE_LEADING_HTML = new RegExp(`^(${LINE_PREFIX})(<)(?=${HTML_OPENER})`);

/**
 * Backslash-escapes a line-leading raw-HTML block opener outside fenced code,
 * including one reached after container markers such as `- <p>` or
 * `> <script>`, so CommonMark cannot start an inert HTML block that would
 * swallow the following Markdown inside that container.
 *
 * Fences are tracked relative to their container: a closer may be indented
 * within a list item or blockquote and still closes the block. Fenced content
 * and inline code spans are never touched, and every other line stays
 * byte-for-byte.
 */
function escapeLineLeadingHtml(text: string): string {
  let fenceChar = "";
  let fenceLength = 0;
  return text
    .split("\n")
    .map((line) => {
      const fence = /^\s*(`{3,}|~{3,})/.exec(line);
      if (fence) {
        const marker = fence[1];
        const char = marker[0];
        const rest = line.slice(fence[0].length);
        if (fenceChar === "") {
          fenceChar = char;
          fenceLength = marker.length;
        } else if (
          char === fenceChar &&
          marker.length >= fenceLength &&
          rest.trim() === ""
        ) {
          fenceChar = "";
          fenceLength = 0;
        }
        return line;
      }
      if (fenceChar !== "" || !LINE_LEADING_HTML.test(line)) {
        return line;
      }
      return line.replace(LINE_LEADING_HTML, "$1\\<");
    })
    .join("\n");
}

const components: Components = {
  h1: ({ children }) => (
    <h1 className="mt-3 mb-1 font-semibold text-base text-foreground first:mt-0">
      {children}
    </h1>
  ),
  h2: ({ children }) => (
    <h2 className="mt-3 mb-1 font-semibold text-sm text-foreground first:mt-0">
      {children}
    </h2>
  ),
  h3: ({ children }) => (
    <h3 className="mt-2 mb-1 font-semibold text-sm text-foreground first:mt-0">
      {children}
    </h3>
  ),
  h4: ({ children }) => (
    <h4 className="mt-2 mb-1 font-semibold text-sm text-foreground first:mt-0">
      {children}
    </h4>
  ),
  h5: ({ children }) => (
    <h5 className="mt-2 mb-1 font-semibold text-sm text-foreground first:mt-0">
      {children}
    </h5>
  ),
  h6: ({ children }) => (
    <h6 className="mt-2 mb-1 font-semibold text-sm text-foreground first:mt-0">
      {children}
    </h6>
  ),
  p: ({ children }) => (
    <p className="my-1.5 leading-relaxed first:mt-0 last:mb-0">{children}</p>
  ),
  strong: ({ children }) => (
    <strong className="font-semibold">{children}</strong>
  ),
  em: ({ children }) => <em className="italic">{children}</em>,
  ul: ({ children }) => (
    <ul className="my-1.5 list-disc space-y-0.5 pl-5">{children}</ul>
  ),
  ol: ({ children }) => (
    <ol className="my-1.5 list-decimal space-y-0.5 pl-5">{children}</ol>
  ),
  li: ({ children }) => (
    <li className="marker:text-muted-foreground">{children}</li>
  ),
  blockquote: ({ children }) => (
    <blockquote className="my-2 border-l-2 border-border-strong pl-3 text-muted-foreground">
      {children}
    </blockquote>
  ),
  hr: () => <hr className="my-3 border-border" />,
  pre: ({ children }) => (
    <pre className="my-2 overflow-x-auto rounded-md border border-border bg-surface-muted p-3">
      {children}
    </pre>
  ),
  code: ({ className, children }) => {
    const isBlock =
      typeof className === "string" && /language-/.test(className);
    return (
      <code
        className={cn(
          "font-mono text-xs",
          isBlock
            ? "block whitespace-pre text-foreground"
            : "rounded bg-surface-raised px-1 py-0.5 text-foreground",
        )}
      >
        {children}
      </code>
    );
  },
  table: ({ children }) => (
    <div className="my-2 overflow-x-auto">
      <table className="w-full border-collapse text-left text-xs">
        {children}
      </table>
    </div>
  ),
  thead: ({ children }) => (
    <thead className="border-b border-border-strong text-foreground">
      {children}
    </thead>
  ),
  tbody: ({ children }) => <tbody>{children}</tbody>,
  tr: ({ children }) => (
    <tr className="border-b border-border/60 last:border-b-0">{children}</tr>
  ),
  th: ({ children }) => <th className="px-2 py-1 font-semibold">{children}</th>,
  td: ({ children }) => <td className="px-2 py-1 align-top">{children}</td>,
  a: ({ href, children }) => {
    const target = safeHref(href);
    if (target === null) {
      return <span>{children}</span>;
    }
    return (
      <a
        className="text-accent underline underline-offset-2"
        href={target}
        rel="noopener noreferrer"
      >
        {children}
      </a>
    );
  },
};

/**
 * Renders assistant Markdown through `react-markdown` and `remark-gfm`. No
 * raw-HTML plugin is configured, so raw HTML is never rendered as markup and
 * appears only as inert text. A line-leading HTML block opener is
 * backslash-escaped before parsing, so it cannot open an inert HTML block that
 * would consume the following Markdown; fenced code keeps its content
 * unchanged. The component mapping above covers every semantic element. Links
 * keep the allowlist enforced by `safeHref` and `urlTransform`, and the
 * container wraps an unbroken token instead of widening the timeline.
 */
export function MarkdownText({
  text,
  className,
}: {
  text: string;
  className?: string;
}) {
  return (
    <div
      className={cn("min-w-0 break-words text-sm text-foreground", className)}
    >
      <Markdown
        remarkPlugins={[remarkGfm]}
        components={components}
        urlTransform={(url) => safeHref(url) ?? ""}
      >
        {escapeLineLeadingHtml(text)}
      </Markdown>
    </div>
  );
}
