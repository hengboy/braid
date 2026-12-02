import { isValidElement, type ReactNode, useState } from "react";
import type { Components } from "react-markdown";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { cn } from "../../lib/utils";
import { CodeBlock } from "./code-block";
import { ImageLightbox } from "./image-lightbox";
import { type DetailsSegment, splitDetailsSegments } from "./rehype-details";

/** Schemes Braid navigation supports, plus relative and anchor targets. */
const SAFE_PROTOCOL = /^(?:https?:|mailto:|braid-ctx:)/i;
const ANY_PROTOCOL = /^[a-z][a-z0-9+.-]*:/i;
/** Markdown images may only load directly over `http:` or `https:`. */
const REMOTE_IMAGE = /^https?:\/\//i;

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

/** Raw text of a React node tree, used to read a fenced block's source. */
function textOf(node: unknown): string {
  if (typeof node === "string" || typeof node === "number") {
    return String(node);
  }
  if (Array.isArray(node)) {
    return node.map(textOf).join("");
  }
  if (isValidElement(node)) {
    return textOf((node.props as { children?: unknown }).children);
  }
  return "";
}

/**
 * A Markdown image whose source is `http:` or `https:`. Activating it opens the
 * shared lightbox; every other scheme or a relative path stays inert text so no
 * active source is ever created.
 */
function MarkdownImage({ src, alt }: { src?: string; alt?: string }) {
  const [open, setOpen] = useState(false);
  const safe = typeof src === "string" && REMOTE_IMAGE.test(src) ? src : null;
  if (!safe) {
    return alt ? <span className="text-muted-foreground">{alt}</span> : null;
  }
  const label = alt ?? "";
  return (
    <>
      <button
        type="button"
        aria-label={`Open image: ${label || "image"}`}
        className="my-1 block max-w-full cursor-zoom-in"
        onClick={() => setOpen(true)}
      >
        <img
          src={safe}
          alt={label}
          loading="lazy"
          referrerPolicy="no-referrer"
          className="max-h-64 max-w-full rounded-md border border-border object-contain"
        />
      </button>
      <ImageLightbox
        src={open ? safe : null}
        alt={label}
        onClose={() => setOpen(false)}
      />
    </>
  );
}

/** The details member of a parsed segment list. */
type DetailsBlock = Extract<DetailsSegment, { kind: "details" }>;

/**
 * One parsed details block from the narrow subset. The disclosure is
 * controlled so both the summary and the body render as Markdown, and opening
 * it keeps interactive children mounted instead of re-parsing them.
 */
function SafeDetails({ segment }: { segment: DetailsBlock }) {
  // The native disclosure owns the open state: the browser toggles it on the
  // summary, and a re-render with the same prop never resets it. Summaries and
  // bodies are Markdown, and nothing inside is remounted on toggle.
  return (
    <details
      open={segment.open}
      className="my-2 rounded-md border border-border bg-surface-muted px-2 py-1"
    >
      <summary className="cursor-pointer text-xs text-muted-foreground">
        <MarkdownText text={segment.summary} className="inline text-xs" />
      </summary>
      <div className="mt-1">
        <MarkdownText text={segment.body} className="text-xs" />
      </div>
    </details>
  );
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
  pre: ({ children }) => {
    const child = Array.isArray(children) ? children[0] : children;
    const props = isValidElement(child)
      ? (child.props as { className?: string; children?: ReactNode })
      : null;
    const language =
      /language-([\w-]+)/.exec(props?.className ?? "")?.[1] ?? "";
    return (
      <CodeBlock
        code={textOf(props?.children ?? children)}
        language={language}
      />
    );
  },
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
  img: ({ src, alt }) => <MarkdownImage src={src} alt={alt} />,
};

const URL_TRANSFORM = (url: string) => safeHref(url) ?? "";

/**
 * Renders assistant Markdown through `react-markdown` and `remark-gfm`. No
 * raw-HTML plugin is configured, so raw HTML is never rendered as markup and
 * appears only as inert text; the sole exception is the details subset that the
 * pre-parser lifts into a controlled disclosure. A line-leading HTML block
 * opener is backslash-escaped before parsing, so it cannot open an inert HTML
 * block that would consume the following Markdown; fenced code keeps its
 * content unchanged. The component mapping covers every semantic element, the
 * link allowlist, fenced code blocks with copy and wrap controls, and images
 * limited to `http:` and `https:` sources. The container wraps an unbroken
 * token instead of widening the timeline.
 */
export function MarkdownText({
  text,
  className,
}: {
  text: string;
  className?: string;
}) {
  const segments = splitDetailsSegments(text);
  return (
    <div
      className={cn("min-w-0 break-words text-sm text-foreground", className)}
    >
      {segments.map((segment, index) =>
        segment.kind === "details" ? (
          <SafeDetails key={index} segment={segment} />
        ) : segment.text.trim() === "" ? null : (
          <Markdown
            key={index}
            remarkPlugins={[remarkGfm]}
            components={components}
            urlTransform={URL_TRANSFORM}
          >
            {escapeLineLeadingHtml(segment.text)}
          </Markdown>
        ),
      )}
    </div>
  );
}
