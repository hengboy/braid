import {
  AlertCircle,
  AlertTriangle,
  Info,
  Lightbulb,
  Link2,
  OctagonAlert,
} from "lucide-react";
import { Children, isValidElement, type ReactNode, useState } from "react";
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
      className="my-2.5 rounded-lg border border-border/60 bg-surface/65 px-3 py-2"
    >
      <summary className="cursor-pointer select-none text-xs font-medium text-muted-foreground transition-colors hover:text-foreground">
        <MarkdownText text={segment.summary} inline className="text-xs" />
      </summary>
      <div className="mt-2 border-t border-border/45 pt-2">
        <MarkdownText text={segment.body} className="text-xs" />
      </div>
    </details>
  );
}

type GitHubAlertKind = "NOTE" | "TIP" | "IMPORTANT" | "WARNING" | "CAUTION";

const GITHUB_ALERT_META: Record<
  GitHubAlertKind,
  {
    label: string;
    borderClass: string;
    titleClass: string;
    bgClass: string;
    Icon: typeof Info;
  }
> = {
  NOTE: {
    label: "Note",
    borderClass: "border-l-accent",
    titleClass: "text-accent",
    bgClass: "bg-accent/[0.06]",
    Icon: Info,
  },
  TIP: {
    label: "Tip",
    borderClass: "border-l-success",
    titleClass: "text-success",
    bgClass: "bg-success/[0.06]",
    Icon: Lightbulb,
  },
  IMPORTANT: {
    label: "Important",
    borderClass: "border-l-accent",
    titleClass: "text-accent",
    bgClass: "bg-accent/[0.08]",
    Icon: AlertCircle,
  },
  WARNING: {
    label: "Warning",
    borderClass: "border-l-warning",
    titleClass: "text-warning",
    bgClass: "bg-warning/[0.06]",
    Icon: AlertTriangle,
  },
  CAUTION: {
    label: "Caution",
    borderClass: "border-l-danger",
    titleClass: "text-danger",
    bgClass: "bg-danger/[0.06]",
    Icon: OctagonAlert,
  },
};

const ALERT_MARKER_PATTERN =
  /^\s*\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\s*(?:\n|$)/i;

/**
 * Extracts a GitHub-style alert marker (`[!NOTE]`, `[!TIP]`, etc.) from the
 * leading paragraph of a blockquote without dropping the rest of its content.
 */
function parseGitHubAlert(children: ReactNode): {
  kind: GitHubAlertKind;
  body: ReactNode;
} | null {
  const items = Children.toArray(children);
  const firstElementIndex = items.findIndex((item) => isValidElement(item));
  if (firstElementIndex < 0) {
    return null;
  }
  const firstElement = items[firstElementIndex];
  if (!isValidElement<{ children?: ReactNode }>(firstElement)) {
    return null;
  }
  const firstChildren = Children.toArray(firstElement.props.children);
  const lead = firstChildren[0];
  if (typeof lead !== "string") {
    return null;
  }
  const match = ALERT_MARKER_PATTERN.exec(lead);
  if (!match) {
    return null;
  }
  const kind = match[1].toUpperCase() as GitHubAlertKind;
  const remainder = lead.slice(match[0].length);
  const nextFirstChildren = [
    ...(remainder ? [remainder] : []),
    ...firstChildren.slice(1),
  ];
  const nextItems = [...items];
  if (nextFirstChildren.length > 0) {
    nextItems[firstElementIndex] = (
      <p
        key="alert-lead"
        className="my-1.5 leading-relaxed first:mt-0 last:mb-0"
      >
        {nextFirstChildren}
      </p>
    );
  } else {
    nextItems.splice(firstElementIndex, 1);
  }
  return { kind, body: nextItems };
}

function MarkdownBlockquote({ children }: { children?: ReactNode }) {
  const alert = parseGitHubAlert(children);
  if (alert) {
    const meta = GITHUB_ALERT_META[alert.kind];
    const Icon = meta.Icon;
    return (
      <blockquote
        data-alert-kind={alert.kind.toLowerCase()}
        className={cn(
          "my-2.5 rounded-r-md border-l-2 px-3 py-2",
          meta.borderClass,
          meta.bgClass,
        )}
      >
        <div
          className={cn(
            "mb-1 flex items-center gap-1.5 text-xs font-semibold",
            meta.titleClass,
          )}
        >
          <Icon className="size-3.5 shrink-0" aria-hidden="true" />
          <span>{meta.label}</span>
        </div>
        <div className="text-foreground/85">{alert.body}</div>
      </blockquote>
    );
  }
  return <blockquote>{children}</blockquote>;
}

const components: Components = {
  h1: ({ children }) => <h1>{children}</h1>,
  h2: ({ children }) => <h2>{children}</h2>,
  h3: ({ children }) => <h3>{children}</h3>,
  h4: ({ children }) => <h4>{children}</h4>,
  h5: ({ children }) => <h5>{children}</h5>,
  h6: ({ children }) => <h6>{children}</h6>,
  p: ({ children }) => <p>{children}</p>,
  strong: ({ children }) => (
    <strong className="font-bold text-foreground">{children}</strong>
  ),
  em: ({ children }) => <em className="italic">{children}</em>,
  ul: ({ children }) => <ul>{children}</ul>,
  ol: ({ children }) => <ol>{children}</ol>,
  li: ({ children }) => <li>{children}</li>,
  blockquote: ({ children }) => (
    <MarkdownBlockquote>{children}</MarkdownBlockquote>
  ),
  hr: () => <hr />,
  pre: ({ node, children }) => {
    const child = Array.isArray(children) ? children[0] : children;
    const props = isValidElement(child)
      ? (child.props as {
          className?: string;
          children?: ReactNode;
        })
      : null;
    const codeNode = node?.children?.[0] as
      | { data?: { meta?: unknown } }
      | undefined;
    const language =
      /language-([^\s]+)/.exec(props?.className ?? "")?.[1] ?? "";
    const meta =
      typeof codeNode?.data?.meta === "string" ? codeNode.data.meta : "";
    const titleMatch = /(?:^|\s)title=(?:"([^"]+)"|'([^']+)'|(\S+))/.exec(meta);
    const title = titleMatch?.[1] ?? titleMatch?.[2] ?? titleMatch?.[3];
    return (
      <CodeBlock
        code={textOf(props?.children ?? children)}
        language={language}
        title={title}
      />
    );
  },
  code: ({ className, children }) => {
    const isBlock =
      typeof className === "string" && /language-/.test(className);
    return (
      <code
        className={cn(
          "font-mono",
          isBlock && "block text-xs whitespace-pre text-foreground",
        )}
      >
        {children}
      </code>
    );
  },
  table: ({ children }) => (
    <div className="chat-markdown-table-container overflow-x-auto">
      <table>{children}</table>
    </div>
  ),
  thead: ({ children }) => <thead>{children}</thead>,
  tbody: ({ children }) => <tbody>{children}</tbody>,
  tr: ({ children }) => <tr>{children}</tr>,
  th: ({ children }) => <th>{children}</th>,
  td: ({ children }) => <td>{children}</td>,
  a: ({ href, children }) => {
    const target = safeHref(href);
    if (target === null) {
      return <span>{children}</span>;
    }
    if (/^braid-ctx:/i.test(target)) {
      return (
        <a
          className="inline-flex items-center gap-1 rounded-md border border-accent/25 bg-accent/10 px-1.5 py-0.5 align-baseline font-mono text-[0.82em] font-medium text-accent no-underline transition-colors hover:border-accent/45 hover:bg-accent/15 hover:no-underline"
          href={target}
          rel="noopener noreferrer"
        >
          <Link2 className="size-3 shrink-0 opacity-80" aria-hidden="true" />
          <span>{children}</span>
        </a>
      );
    }
    return (
      <a href={target} rel="noopener noreferrer">
        {children}
      </a>
    );
  },
  img: ({ src, alt }) => <MarkdownImage src={src} alt={alt} />,
};

const inlineComponents: Components = {
  ...components,
  p: ({ children }) => <span className="inline">{children}</span>,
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
  inline = false,
}: {
  text: string;
  className?: string;
  inline?: boolean;
}) {
  const segments = splitDetailsSegments(text);
  const Root = inline ? "span" : "div";
  return (
    <Root
      className={cn(
        "chat-markdown min-w-0 break-words",
        inline ? "inline" : "block",
        className,
      )}
    >
      {segments.map((segment, index) =>
        segment.kind === "details" ? (
          <SafeDetails key={index} segment={segment} />
        ) : segment.text.trim() === "" ? null : (
          <Markdown
            key={index}
            remarkPlugins={[remarkGfm]}
            components={inline ? inlineComponents : components}
            urlTransform={URL_TRANSFORM}
          >
            {escapeLineLeadingHtml(segment.text)}
          </Markdown>
        ),
      )}
    </Root>
  );
}
