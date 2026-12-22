import {
  AlertCircle,
  AlertTriangle,
  Check,
  ChevronRight,
  Clock,
  FileDiff,
  GitBranch,
  GitFork,
  Info,
  Lightbulb,
  Link2,
  OctagonAlert,
} from "lucide-react";
import {
  Children,
  isValidElement,
  memo,
  type ReactNode,
  useEffect,
  useMemo,
  useState,
} from "react";
import type { Components } from "react-markdown";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { useT } from "../../lib/i18n";
import { isHttpUrl } from "../../lib/url";
import { cn } from "../../lib/utils";
import { CommitFileListCard } from "./changed-files-summary";
import { CodeBlock } from "./code-block";
import {
  type CompletionReport,
  type CompletionReportMeta,
  extractCommitSha,
  extractVerificationSignals,
  isNonBlockingOpenItems,
  parseCommitFileList,
  parseOpenItems,
  splitCompletionReport,
} from "./completion-report";
import {
  type FilePathSegment,
  scanFilePathSegments,
} from "./file-path-segments";
import { ImageLightbox } from "./image-lightbox";
import type { OpenFileHandler } from "./open-file";
import { type DetailsSegment, splitDetailsSegments } from "./rehype-details";
import { useSessionLinkOpener } from "./session-link-context";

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
 * A real tag-like raw-HTML opener immediately following `<`. The name boundary
 * excludes autolinks such as `<https://example.com>` or `<user@example.com>`,
 * whose name is followed by `:` or `@`.
 */
const HTML_OPENER_AT_START = /^(?:\/?[A-Za-z][A-Za-z0-9-]*(?=[\s/>]|$)|[!?])/;

/**
 * Linear-time scan matching CommonMark container prefixes (`>`, `-`/`*`/`+`,
 * ordered list markers) with up to 3 leading spaces per marker. Replaces the
 * previous nested-quantifier regex to eliminate catastrophic backtracking on
 * deeply nested blockquotes.
 */
function findContainerPrefixEnd(line: string): number {
  const len = line.length;
  let i = 0;
  while (i < len) {
    let cursor = i;
    let spaces = 0;
    while (cursor < len && spaces < 3 && line.charCodeAt(cursor) === 32) {
      cursor += 1;
      spaces += 1;
    }
    if (cursor >= len) {
      break;
    }
    const ch = line.charCodeAt(cursor);
    // Blockquote marker: `>[ \t]*`
    if (ch === 62) {
      cursor += 1;
      while (
        cursor < len &&
        (line.charCodeAt(cursor) === 32 || line.charCodeAt(cursor) === 9)
      ) {
        cursor += 1;
      }
      i = cursor;
      continue;
    }
    // Bullet list marker: `[-*+][ \t]+`
    if (ch === 45 || ch === 42 || ch === 43) {
      const next = cursor + 1;
      if (
        next < len &&
        (line.charCodeAt(next) === 32 || line.charCodeAt(next) === 9)
      ) {
        cursor = next + 1;
        while (
          cursor < len &&
          (line.charCodeAt(cursor) === 32 || line.charCodeAt(cursor) === 9)
        ) {
          cursor += 1;
        }
        i = cursor;
        continue;
      }
      break;
    }
    // Ordered list marker: `\d{1,9}[.)][ \t]+`
    if (ch >= 48 && ch <= 57) {
      let digits = 0;
      while (
        cursor < len &&
        digits < 9 &&
        line.charCodeAt(cursor) >= 48 &&
        line.charCodeAt(cursor) <= 57
      ) {
        cursor += 1;
        digits += 1;
      }
      if (
        cursor < len &&
        (line.charCodeAt(cursor) === 46 || line.charCodeAt(cursor) === 41)
      ) {
        const afterPunct = cursor + 1;
        if (
          afterPunct < len &&
          (line.charCodeAt(afterPunct) === 32 ||
            line.charCodeAt(afterPunct) === 9)
        ) {
          cursor = afterPunct + 1;
          while (
            cursor < len &&
            (line.charCodeAt(cursor) === 32 || line.charCodeAt(cursor) === 9)
          ) {
            cursor += 1;
          }
          i = cursor;
          continue;
        }
      }
      break;
    }
    break;
  }
  return i;
}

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
      if (fenceChar !== "") {
        return line;
      }
      const prefixEnd = findContainerPrefixEnd(line);
      if (
        prefixEnd >= line.length ||
        line.charCodeAt(prefixEnd) !== 60 ||
        !HTML_OPENER_AT_START.test(line.slice(prefixEnd + 1))
      ) {
        return line;
      }
      return `${line.slice(0, prefixEnd)}\\<${line.slice(prefixEnd + 1)}`;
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
  const t = useT();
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
        aria-label={t("Open image: {name}", {
          name: label || t("image"),
        })}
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

/** Handlers a file-path pill may call. */
type PillHandlers = {
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
};

/**
 * One parsed details block from the narrow subset. The disclosure is
 * controlled so both the summary and the body render as Markdown, and opening
 * it keeps interactive children mounted instead of re-parsing them.
 */
function SafeDetails({
  segment,
  summarizeChangedFiles,
  onOpenFile,
  onOpenDiff,
}: {
  segment: DetailsBlock;
  summarizeChangedFiles: boolean;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  // The native disclosure owns the open state: the browser toggles it on the
  // summary, and a re-render with the same prop never resets it. Summaries and
  // bodies are Markdown, and nothing inside is remounted on toggle.
  return (
    <details
      open={segment.open}
      className="my-2.5 rounded-lg border border-border/60 bg-surface/65 px-3 py-2"
    >
      <summary className="cursor-pointer select-none text-xs font-medium text-muted-foreground transition-colors hover:text-foreground">
        <MarkdownText
          text={segment.summary}
          inline
          className="text-xs"
          summarizeChangedFiles={summarizeChangedFiles}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff}
        />
      </summary>
      <div className="mt-2 border-t border-border/45 pt-2">
        <MarkdownText
          text={segment.body}
          className="text-xs"
          summarizeChangedFiles={summarizeChangedFiles}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff}
        />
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
  const t = useT();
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
          <span>{t(meta.label)}</span>
        </div>
        <div className="text-foreground/85">{alert.body}</div>
      </blockquote>
    );
  }
  return <blockquote>{children}</blockquote>;
}

/** A `braid-file:` or `braid-diff:` target encoded in a generated link. */
type PillTarget = {
  kind: "file" | "diff";
  path: string;
  line: number | null;
};

const PILL_HREF = /^(braid-file|braid-diff):(.+?)(?:#L(\d+))?$/i;
const PILL_HREF_PREFIX = /^braid-(?:file|diff):/i;
const PILL_CLASS =
  "inline-flex max-w-full items-center gap-1 rounded-md border border-accent/25 bg-accent/10 px-1.5 py-0.5 align-baseline font-mono text-[0.82em] font-medium text-accent no-underline transition-colors hover:border-accent/45 hover:bg-accent/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/70";

/** Last path segment, used as a pill's visible label. */
function pillLabel(path: string): string {
  const parts = path.split("/");
  return parts[parts.length - 1] ?? path;
}

/** Reads a pill target from a generated link destination, else null. */
function parsePillHref(href: string): PillTarget | null {
  const match = PILL_HREF.exec(href.trim());
  if (!match) {
    return null;
  }
  const path = match[2];
  if (!path) {
    return null;
  }
  return {
    kind: match[1].toLowerCase() === "braid-diff" ? "diff" : "file",
    path,
    line: match[3] ? Number(match[3]) : null,
  };
}

/**
 * One file-path pill: the visible label is the base name, the title and
 * accessible name carry the full path, and activation opens the file tab at its
 * line or the review diff for that path. Without the matching handler the pill
 * degrades to its full path text, so no directory or line is silently lost.
 */
function FilePill({
  target,
  handlers,
}: {
  target: PillTarget;
  handlers: PillHandlers;
}) {
  const t = useT();
  const label = pillLabel(target.path);
  if (target.kind === "diff") {
    const openDiff = handlers.onOpenDiff;
    if (!openDiff) {
      return <span>{target.path}</span>;
    }
    return (
      <button
        type="button"
        title={target.path}
        aria-label={t("Open review diff for {path}", { path: target.path })}
        className={PILL_CLASS}
        onClick={() => openDiff(target.path)}
      >
        {label}
      </button>
    );
  }
  const openFile = handlers.onOpenFile;
  if (!openFile) {
    return (
      <span>
        {target.line === null ? target.path : `${target.path}:${target.line}`}
      </span>
    );
  }
  return (
    <button
      type="button"
      title={target.path}
      aria-label={t("Open {path} in a tab", { path: target.path })}
      className={PILL_CLASS}
      onClick={(event) =>
        openFile(target.path, target.line, {
          external: event.metaKey || event.ctrlKey,
        })
      }
    >
      {label}
    </button>
  );
}

/**
 * One Markdown link. A generated file or diff pill is intercepted before the
 * scheme allowlist because `safeHref` rejects every unknown scheme; other links
 * keep the existing allowlisted rendering.
 */
function MarkdownLink({
  href,
  handlers,
  children,
}: {
  href?: string;
  handlers: PillHandlers;
  children: ReactNode;
}) {
  const opener = useSessionLinkOpener();
  const pill = href ? parsePillHref(href) : null;
  if (pill) {
    return <FilePill target={pill} handlers={handlers} />;
  }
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
    <a
      href={target}
      rel="noopener noreferrer"
      onClick={(event) => {
        if (opener && isHttpUrl(target) && opener(target)) {
          event.preventDefault();
        }
      }}
      onAuxClick={(event) => {
        if (
          event.button === 1 &&
          opener &&
          isHttpUrl(target) &&
          opener(target)
        ) {
          event.preventDefault();
        }
      }}
    >
      {children}
    </a>
  );
}

/**
 * Inline code stays inert except when the entire span is one http(s) URL:
 * assistant output often wraps links in backticks, so that URL still routes
 * through the shared session link opener and opens the built-in browser tab.
 */
function InlineCode({
  className,
  children,
}: {
  className?: string;
  children?: ReactNode;
}) {
  const opener = useSessionLinkOpener();
  const isBlock = typeof className === "string" && /language-/.test(className);
  if (isBlock) {
    return (
      <code
        className={cn(
          "font-mono",
          "block text-xs whitespace-pre text-foreground",
        )}
      >
        {children}
      </code>
    );
  }
  const raw = textOf(children);
  const target = raw.trim();
  if (raw === target && isHttpUrl(target)) {
    return (
      <code className="font-mono">
        <a
          href={target}
          rel="noopener noreferrer"
          className="break-all"
          onClick={(event) => {
            if (opener?.(target)) {
              event.preventDefault();
            }
          }}
          onAuxClick={(event) => {
            if (event.button === 1 && opener?.(target)) {
              event.preventDefault();
            }
          }}
        >
          {target}
        </a>
      </code>
    );
  }
  return <code className="font-mono">{children}</code>;
}

/**
 * The full element mapping for one set of pill handlers. Built per render from
 * `MarkdownText`'s `useMemo`, so the pill closures always match the current
 * callbacks.
 */
function buildComponents(
  handlers: PillHandlers,
  summarizeChangedFiles: boolean,
): Components {
  return {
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
      const titleMatch = /(?:^|\s)title=(?:"([^"]+)"|'([^']+)'|(\S+))/.exec(
        meta,
      );
      const title = titleMatch?.[1] ?? titleMatch?.[2] ?? titleMatch?.[3];
      const rawCode = textOf(props?.children ?? children);
      if (summarizeChangedFiles && !language && !title) {
        const commitFiles = parseCommitFileList(rawCode);
        if (commitFiles) {
          return (
            <CommitFileListCard
              files={commitFiles}
              onOpenFile={handlers.onOpenFile}
              onOpenDiff={handlers.onOpenDiff}
            />
          );
        }
      }
      return <CodeBlock code={rawCode} language={language} title={title} />;
    },
    code: ({ className, children }) => (
      <InlineCode className={className}>{children}</InlineCode>
    ),
    table: ({ children }) => (
      <div className="chat-markdown-table-container overflow-x-auto overscroll-x-contain overscroll-y-none">
        <table>{children}</table>
      </div>
    ),
    thead: ({ children }) => <thead>{children}</thead>,
    tbody: ({ children }) => <tbody>{children}</tbody>,
    tr: ({ children }) => <tr>{children}</tr>,
    th: ({ children }) => <th>{children}</th>,
    td: ({ children }) => <td>{children}</td>,
    a: ({ href, children }) => (
      <MarkdownLink href={href} handlers={handlers}>
        {children}
      </MarkdownLink>
    ),
    img: ({ src, alt }) => <MarkdownImage src={src} alt={alt} />,
  };
}

/** Passes generated pill destinations through and allowlists every other URL. */
const URL_TRANSFORM = (url: string) =>
  PILL_HREF_PREFIX.test(url) ? url : (safeHref(url) ?? "");

/** One details block or scan segment, flattened for rendering. */
type RenderSegment =
  | FilePathSegment
  | { kind: "details"; segment: DetailsBlock };

/**
 * A change-summary run: two or more consecutive path-led lines lifted out of
 * the prose. Each path renders as a diff pill, and "Open full diff" is offered
 * only when the caller can open the review tab.
 */
function ChangedFilesBlock({
  segment,
  components,
  onOpenDiff,
}: {
  segment: Extract<FilePathSegment, { kind: "summary" }>;
  components: Components;
  onOpenDiff?: (path?: string | null) => void;
}) {
  const t = useT();
  return (
    <div className="my-2.5 rounded-lg border border-border/60 bg-surface/65 px-3 py-2">
      <div className="mb-1.5 flex items-center justify-between gap-2 text-xs font-medium text-muted-foreground">
        <span>
          {t("Changed files · {count} files", {
            count: segment.paths.length,
          })}
        </span>
        {onOpenDiff ? (
          <button
            type="button"
            className="rounded-md px-1.5 py-0.5 text-2xs text-accent transition-colors hover:bg-accent/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/70"
            onClick={() => onOpenDiff()}
          >
            {t("Open full diff")}
          </button>
        ) : null}
      </div>
      <Markdown
        remarkPlugins={[remarkGfm]}
        components={components}
        urlTransform={URL_TRANSFORM}
      >
        {escapeLineLeadingHtml(segment.markdown)}
      </Markdown>
    </div>
  );
}

/**
 * Renders assistant Markdown through `react-markdown` and `remark-gfm`. No
 * raw-HTML plugin is configured, so raw HTML is never rendered as markup and
 * appears only as inert text; the sole exception is the details subset that the
 * pre-parser lifts into a controlled disclosure. A line-leading HTML block
 * opener is backslash-escaped before parsing, so it cannot open an inert HTML
 * block that would consume the following Markdown; fenced code keeps its
 * content unchanged. The component mapping covers every semantic element, the
 * link allowlist, fenced code blocks with copy and wrap controls, and images
 * limited to `http:` and `https:` sources. When a file handler is supplied,
 * path tokens become pills and path runs become change summaries; without one
 * every byte renders exactly as before. The container wraps an unbroken token
 * instead of widening the timeline.
 */
function CompletionReportBlock({
  report,
  meta,
  footer,
  summarizeChangedFiles,
  onOpenFile,
  onOpenDiff,
  onFocusChangedFiles,
}: {
  report: CompletionReport;
  meta?: CompletionReportMeta;
  footer?: ReactNode;
  summarizeChangedFiles: boolean;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
  onFocusChangedFiles?: () => void;
}) {
  const t = useT();
  const [evidenceOpen, setEvidenceOpen] = useState(false);
  const signals = useMemo(
    () => extractVerificationSignals(report.evidence),
    [report.evidence],
  );
  const commitSha =
    meta?.commitSha ??
    extractCommitSha(report.statusText, report.summary, report.evidence);
  const openItems = parseOpenItems(report.openItems);
  const nonBlocking = isNonBlockingOpenItems(report.openItems);
  return (
    <div
      data-completion-report
      className="mt-3 overflow-hidden rounded-xl border border-border/80 bg-surface"
    >
      <div
        aria-hidden="true"
        className="h-[2.5px] w-full bg-gradient-to-r from-success via-accent/70 to-transparent"
      />
      <div className="flex flex-col gap-2 border-b border-border/60 bg-gradient-to-b from-success-surface/25 to-transparent px-3.5 pt-3 pb-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex shrink-0 items-center gap-1.5 rounded-md border border-success/40 bg-success-surface px-2 py-0.5 text-xs font-semibold text-success">
              <Check aria-hidden="true" className="size-3" />
              <span>{t("Done")}</span>
            </span>
            {commitSha ? (
              <span className="inline-flex items-center gap-1 rounded-md border border-border bg-surface-muted px-1.5 py-0.5 font-mono text-3xs text-muted-foreground">
                <GitBranch aria-hidden="true" className="size-3" />
                {commitSha}
              </span>
            ) : null}
          </div>
          <div className="flex flex-wrap items-center gap-2 text-3xs text-muted-foreground">
            {meta?.durationLabel ? (
              <span className="inline-flex items-center gap-1">
                <Clock aria-hidden="true" className="size-3" />
                {meta.durationLabel}
              </span>
            ) : null}
            {meta?.subagentCount ? (
              <button
                type="button"
                onClick={onFocusChangedFiles}
                disabled={!onFocusChangedFiles}
                title={t("Filter the changed files by subagent")}
                className="inline-flex items-center gap-1 rounded transition-colors enabled:hover:text-foreground disabled:cursor-default"
              >
                <GitFork aria-hidden="true" className="size-3" />
                {meta.subagentCount === 1
                  ? t("{count} subagent ({edited} edited)", {
                      count: meta.subagentCount,
                      edited: meta.editedSubagentCount ?? 0,
                    })
                  : t("{count} subagents ({edited} edited)", {
                      count: meta.subagentCount,
                      edited: meta.editedSubagentCount ?? 0,
                    })}
              </button>
            ) : null}
            {meta?.changedFileCount ? (
              <button
                type="button"
                onClick={onFocusChangedFiles}
                disabled={!onFocusChangedFiles}
                className="inline-flex items-center gap-1 rounded transition-colors enabled:hover:text-foreground disabled:cursor-default"
              >
                <FileDiff aria-hidden="true" className="size-3" />
                {meta.changedFileCount === 1
                  ? t("{count} file", { count: meta.changedFileCount })
                  : t("{count} files", { count: meta.changedFileCount })}
              </button>
            ) : null}
            {meta?.finishedLabel ? (
              <span className="font-mono">{meta.finishedLabel}</span>
            ) : null}
          </div>
        </div>
        <MarkdownText
          text={report.statusText}
          className="text-sm font-semibold text-foreground"
          summarizeChangedFiles={summarizeChangedFiles}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff}
        />
      </div>
      {report.summary ? (
        <section className="border-b border-border/60 px-3.5 py-2.5">
          <p className="mb-1.5 text-3xs font-semibold tracking-[0.06em] text-muted-foreground uppercase">
            {t("Summary")}
          </p>
          <MarkdownText
            text={report.summary}
            className="text-sm"
            summarizeChangedFiles={summarizeChangedFiles}
            onOpenFile={onOpenFile}
            onOpenDiff={onOpenDiff}
          />
        </section>
      ) : null}
      {openItems.length > 0 ? (
        <section className="border-b border-border/60 px-3.5 py-2.5">
          {nonBlocking ? (
            <div className="flex items-center gap-2 rounded-md border border-border/70 bg-surface-muted/40 px-2.5 py-1.5 text-xs text-muted-foreground">
              <Check
                aria-hidden="true"
                className="size-3.5 shrink-0 text-success"
              />
              <span className="font-medium text-foreground/85">
                {t("No blocking open items")}
              </span>
              <span className="min-w-0 truncate">· {openItems[0]}</span>
            </div>
          ) : (
            <div className="rounded-lg border border-border/80 border-l-[3px] border-l-warning bg-warning-surface/20 px-3 py-2">
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-warning">
                  <AlertCircle aria-hidden="true" className="size-3.5" />
                  <span>{t("Open items")}</span>
                  <span className="rounded-full bg-warning/15 px-1.5 font-mono text-3xs">
                    {openItems.length}
                  </span>
                </span>
                <span className="text-3xs text-muted-foreground">
                  {t("Follow-ups / notes")}
                </span>
              </div>
              <ol className="flex flex-col gap-1">
                {openItems.map((item, index) => (
                  <li
                    key={`${index}:${item}`}
                    className="flex items-start gap-2 text-xs text-foreground/90"
                  >
                    <span className="mt-px inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-warning/15 font-mono text-3xs text-warning">
                      {index + 1}
                    </span>
                    <MarkdownText
                      text={item}
                      inline
                      className="min-w-0 text-xs"
                      summarizeChangedFiles={summarizeChangedFiles}
                      onOpenFile={onOpenFile}
                      onOpenDiff={onOpenDiff}
                    />
                  </li>
                ))}
              </ol>
            </div>
          )}
        </section>
      ) : null}
      {report.evidence ? (
        <section className="flex flex-col gap-1.5 px-3.5 py-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-1.5">
              {signals.map((signal) => (
                <span
                  key={signal.text}
                  className={cn(
                    "inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-3xs",
                    signal.ok
                      ? "border-success/30 bg-success-surface/60 text-success"
                      : "border-border bg-surface-muted text-muted-foreground",
                  )}
                >
                  <Check aria-hidden="true" className="size-2.5" />
                  {signal.text}
                </span>
              ))}
            </div>
            <button
              type="button"
              aria-expanded={evidenceOpen}
              onClick={() => setEvidenceOpen((current) => !current)}
              className="inline-flex self-start items-center gap-1.5 rounded-md border border-border/70 bg-surface/70 px-2.5 py-1 text-xs font-medium text-muted-foreground transition-colors hover:border-border-strong hover:text-foreground"
            >
              <ChevronRight
                aria-hidden="true"
                className={cn(
                  "size-3.5 transition-transform duration-200",
                  evidenceOpen && "rotate-90",
                )}
              />
              <span>
                {report.evidenceCount === 1
                  ? t("Verification details ({count} item)", {
                      count: report.evidenceCount,
                    })
                  : t("Verification details ({count} items)", {
                      count: report.evidenceCount,
                    })}
              </span>
            </button>
          </div>
          {evidenceOpen ? (
            <div className="rounded-lg border border-border/60 bg-surface/65 px-3 py-2">
              <MarkdownText
                text={report.evidence}
                className="text-xs text-muted-foreground"
                summarizeChangedFiles={summarizeChangedFiles}
                onOpenFile={onOpenFile}
                onOpenDiff={onOpenDiff}
              />
            </div>
          ) : null}
        </section>
      ) : null}
      {footer ? <div className="bg-surface/40">{footer}</div> : null}
    </div>
  );
}

const REMARK_PLUGINS = [remarkGfm];

const MAX_PREPROCESSED_CACHE_ENTRIES = 200;
const MAX_CACHED_TEXT_LENGTH = 64 * 1024;

type PreparedMarkdownSegment =
  | { kind: "details"; segment: DetailsBlock }
  | { kind: "summary"; segment: FilePathSegment & { kind: "summary" } }
  | { kind: "markdown"; escaped: string };

type PreparedMarkdown = {
  segments: PreparedMarkdownSegment[];
  report: CompletionReport | null;
};

const preprocessedCache = new Map<string, PreparedMarkdown>();

/**
 * Normalizes assistant Markdown into render segments. A streaming
 * intermediate state passes `useCache = false` so its ever-growing prefixes
 * never evict the bounded cache of finished messages.
 */
function prepareMarkdown(
  text: string,
  inline: boolean,
  enhanceCompletionReport: boolean,
  scanning: boolean,
  summarizeChangedFiles: boolean,
  useCache = true,
): PreparedMarkdown {
  const cacheable = useCache && text.length <= MAX_CACHED_TEXT_LENGTH;
  const cacheKey = cacheable
    ? `${inline ? "1" : "0"}:${enhanceCompletionReport ? "1" : "0"}:${scanning ? "1" : "0"}:${summarizeChangedFiles ? "1" : "0"}:${text}`
    : null;
  if (cacheKey !== null) {
    const cached = preprocessedCache.get(cacheKey);
    if (cached) {
      // Refresh LRU recency.
      preprocessedCache.delete(cacheKey);
      preprocessedCache.set(cacheKey, cached);
      return cached;
    }
  }
  const split =
    !inline && enhanceCompletionReport
      ? splitCompletionReport(text)
      : { leadMarkdown: text, report: null };
  const rawSegments = splitDetailsSegments(
    split.leadMarkdown,
  ).flatMap<RenderSegment>((segment) =>
    segment.kind === "details"
      ? [{ kind: "details", segment }]
      : scanning
        ? scanFilePathSegments(segment.text, {
            summarizePathRuns: summarizeChangedFiles,
          })
        : [{ kind: "markdown", markdown: segment.text }],
  );
  const segments: PreparedMarkdownSegment[] = [];
  for (const segment of rawSegments) {
    if (segment.kind === "details") {
      segments.push(segment);
    } else if (segment.kind === "summary") {
      segments.push({ kind: "summary", segment });
    } else if (segment.markdown.trim() !== "") {
      segments.push({
        kind: "markdown",
        escaped: escapeLineLeadingHtml(segment.markdown),
      });
    }
  }
  const prepared: PreparedMarkdown = { segments, report: split.report };
  if (cacheKey !== null) {
    if (preprocessedCache.size >= MAX_PREPROCESSED_CACHE_ENTRIES) {
      const oldest = preprocessedCache.keys().next().value;
      if (oldest !== undefined) {
        preprocessedCache.delete(oldest);
      }
    }
    preprocessedCache.set(cacheKey, prepared);
  }
  return prepared;
}

const MAX_SYNC_MARKDOWN_CHARS = 100_000;
/** Characters shown in the oversized plain preview before opt-in parsing. */
const OVERSIZED_PREVIEW_CHARS = 8_000;
/** Quiet period before the active streaming tail settles into Markdown. */
export const STREAM_MARKDOWN_DEBOUNCE_MS = 150;

type ScanState = {
  fenceChar: string;
  fenceLength: number;
  detailsDepth: number;
};

function scanLineState(line: string, state: ScanState): void {
  const fence = /^\s*(`{3,}|~{3,})/.exec(line);
  if (fence) {
    const marker = fence[1];
    const char = marker[0];
    const rest = line.slice(fence[0].length);
    if (state.fenceChar === "") {
      state.fenceChar = char;
      state.fenceLength = marker.length;
    } else if (
      char === state.fenceChar &&
      marker.length >= state.fenceLength &&
      rest.trim() === ""
    ) {
      state.fenceChar = "";
      state.fenceLength = 0;
    }
    return;
  }
  if (state.fenceChar !== "") {
    return;
  }
  if (/^\s*<details(?:\s|>|$)/i.test(line)) {
    state.detailsDepth += 1;
  } else if (/^\s*<\/details>/i.test(line)) {
    state.detailsDepth = Math.max(0, state.detailsDepth - 1);
  }
}

/**
 * Splits a streaming Markdown string at the last top-level blank line outside
 * a fence or details block. The prefix before the boundary is closed and safe
 * to memoize; the remainder is the active streaming tail.
 */
export function splitStreamingMarkdown(text: string): {
  stablePrefix: string;
  activeTail: string;
} {
  const lines = text.split("\n");
  const state: ScanState = {
    fenceChar: "",
    fenceLength: 0,
    detailsDepth: 0,
  };
  let boundary = 0;
  let offset = 0;
  let previousLineWasBlank = false;
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index] ?? "";
    const lineEnd = offset + line.length + (index < lines.length - 1 ? 1 : 0);
    const atTopLevel = state.fenceChar === "" && state.detailsDepth === 0;
    if (atTopLevel && line.trim() === "" && !previousLineWasBlank) {
      boundary = lineEnd;
      previousLineWasBlank = true;
    } else {
      if (line.trim() !== "") {
        previousLineWasBlank = false;
      }
    }
    scanLineState(line, state);
    offset = lineEnd;
  }
  return {
    stablePrefix: text.slice(0, boundary),
    activeTail: text.slice(boundary),
  };
}

/** Splits closed Markdown blocks at top-level blank lines. */
export function splitStableMarkdownBlocks(prefix: string): string[] {
  if (prefix.trim() === "") {
    return [];
  }
  const lines = prefix.split("\n");
  const state: ScanState = {
    fenceChar: "",
    fenceLength: 0,
    detailsDepth: 0,
  };
  const blocks: string[] = [];
  let current: string[] = [];
  for (const line of lines) {
    const atTopLevel = state.fenceChar === "" && state.detailsDepth === 0;
    if (atTopLevel && line.trim() === "") {
      if (current.length > 0) {
        blocks.push(current.join("\n"));
        current = [];
      }
      continue;
    }
    current.push(line);
    scanLineState(line, state);
  }
  if (current.length > 0) {
    blocks.push(current.join("\n"));
  }
  return blocks;
}

/** Trailing-debounce value used only while a Markdown message is streaming. */
function useStreamingSettledTail(
  tail: string,
  streaming: boolean,
): string | null {
  const [settled, setSettled] = useState<string | null>(null);
  useEffect(() => {
    if (!streaming) {
      setSettled(tail);
      return;
    }
    const timer = window.setTimeout(
      () => setSettled(tail),
      STREAM_MARKDOWN_DEBOUNCE_MS,
    );
    return () => window.clearTimeout(timer);
  }, [streaming, tail]);
  return streaming ? settled : tail;
}

const MemoizedMarkdown = memo(function MemoizedMarkdown({
  content,
  components,
}: {
  content: string;
  components: Components;
}) {
  return (
    <Markdown
      remarkPlugins={REMARK_PLUGINS}
      components={components}
      urlTransform={URL_TRANSFORM}
    >
      {content}
    </Markdown>
  );
});

/**
 * One closed streaming-prefix block. Its parsed Markdown is memoized by the
 * exact block content, so appending new blocks never re-parses earlier ones.
 */
const StableMarkdownBlock = memo(function StableMarkdownBlock({
  block,
  components,
  inline,
  scanning,
  summarizeChangedFiles,
  onOpenFile,
  onOpenDiff,
}: {
  block: string;
  components: Components;
  inline: boolean;
  scanning: boolean;
  summarizeChangedFiles: boolean;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  const escaped = useMemo(() => escapeLineLeadingHtml(block), [block]);
  const prepared = useMemo(
    () =>
      prepareMarkdown(
        block,
        inline,
        false,
        scanning,
        summarizeChangedFiles,
        false,
      ),
    [block, inline, scanning, summarizeChangedFiles],
  );
  // Path scanning and details are handled by the ordinary segment pipeline;
  // the escaped block is the fallback for the common paragraph/code case.
  if (prepared.segments.length === 0) {
    return null;
  }
  return (
    <>
      {prepared.segments.map((segment, index) =>
        segment.kind === "markdown" ? (
          <MemoizedMarkdown
            key={index}
            content={segment.escaped || escaped}
            components={components}
          />
        ) : segment.kind === "summary" ? (
          <ChangedFilesBlock
            key={index}
            segment={segment.segment}
            components={components}
            onOpenDiff={onOpenDiff}
          />
        ) : (
          <SafeDetails
            key={index}
            segment={segment.segment}
            summarizeChangedFiles={summarizeChangedFiles}
            onOpenFile={onOpenFile}
            onOpenDiff={onOpenDiff}
          />
        ),
      )}
    </>
  );
});

/** Plain text tail shown immediately while the 150 ms Markdown debounce runs. */
function ActiveStreamingTail({
  tail,
  settled,
  components,
  inline,
  scanning,
  summarizeChangedFiles,
  onOpenFile,
  onOpenDiff,
}: {
  tail: string;
  settled: boolean;
  components: Components;
  inline: boolean;
  scanning: boolean;
  summarizeChangedFiles: boolean;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  if (tail === "") {
    return null;
  }
  if (!settled) {
    return (
      <span className="whitespace-pre-wrap break-words" data-streaming-tail>
        {tail}
      </span>
    );
  }
  return (
    <StableMarkdownBlock
      block={tail}
      components={components}
      inline={inline}
      scanning={scanning}
      summarizeChangedFiles={summarizeChangedFiles}
      onOpenFile={onOpenFile}
      onOpenDiff={onOpenDiff}
    />
  );
}

/** Deferred plain preview for a payload over the synchronous parse ceiling. */
function OversizedMarkdown({
  text,
  inline,
  enhanceCompletionReport,
  summarizeChangedFiles,
  completionMeta,
  completionFooter,
  onFocusChangedFiles,
  streaming,
  onOpenFile,
  onOpenDiff,
}: {
  text: string;
  inline: boolean;
  enhanceCompletionReport: boolean;
  summarizeChangedFiles: boolean;
  /** Turn facts the unified delivery card shows beside a report. */
  completionMeta?: CompletionReportMeta;
  /** Server content pinned to the bottom of the unified delivery card. */
  completionFooter?: ReactNode;
  /** Focuses the changed-files card's subagent filter. */
  onFocusChangedFiles?: () => void;
  streaming: boolean;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  const t = useT();
  const [formatted, setFormatted] = useState(false);
  if (formatted) {
    return (
      <MarkdownContent
        text={text}
        inline={inline}
        enhanceCompletionReport={enhanceCompletionReport}
        summarizeChangedFiles={summarizeChangedFiles}
        completionMeta={completionMeta}
        completionFooter={completionFooter}
        onFocusChangedFiles={onFocusChangedFiles}
        streaming={streaming}
        onOpenFile={onOpenFile}
        onOpenDiff={onOpenDiff}
      />
    );
  }
  const preview = `${text.slice(0, OVERSIZED_PREVIEW_CHARS)}${
    text.length > OVERSIZED_PREVIEW_CHARS ? "\n…" : ""
  }`;
  return (
    <div className="flex flex-col gap-2">
      <pre className="max-h-96 overflow-auto rounded-md border border-border/60 bg-surface-muted/40 p-3 font-mono text-xs whitespace-pre-wrap text-foreground">
        {preview}
      </pre>
      <button
        type="button"
        className="self-start text-xs text-muted-foreground underline underline-offset-2 transition-colors hover:text-foreground"
        onClick={() => setFormatted(true)}
      >
        {t("Render formatted Markdown ({size} KB)", {
          size: Math.round(text.length / 1024),
        })}
      </button>
    </div>
  );
}

function MarkdownContent({
  text,
  inline,
  enhanceCompletionReport,
  summarizeChangedFiles,
  completionMeta,
  completionFooter,
  onFocusChangedFiles,
  streaming,
  onOpenFile,
  onOpenDiff,
}: {
  text: string;
  inline: boolean;
  enhanceCompletionReport: boolean;
  summarizeChangedFiles: boolean;
  /** Turn facts the unified delivery card shows beside a report. */
  completionMeta?: CompletionReportMeta;
  /** Server content pinned to the bottom of the unified delivery card. */
  completionFooter?: ReactNode;
  /** Focuses the changed-files card's subagent filter. */
  onFocusChangedFiles?: () => void;
  streaming: boolean;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  const scanning = Boolean(onOpenFile || onOpenDiff);
  const components = useMemo(
    () => buildComponents({ onOpenFile, onOpenDiff }, summarizeChangedFiles),
    [onOpenFile, onOpenDiff, summarizeChangedFiles],
  );
  const activeComponents = useMemo<Components>(
    () =>
      inline
        ? {
            ...components,
            p: ({ children }) => <span className="inline">{children}</span>,
          }
        : components,
    [components, inline],
  );
  const streamingSplit = useMemo(
    () => (streaming ? splitStreamingMarkdown(text) : null),
    [streaming, text],
  );
  const stableBlocks = useMemo(
    () =>
      streamingSplit
        ? splitStableMarkdownBlocks(streamingSplit.stablePrefix)
        : [],
    [streamingSplit],
  );
  const tail = streamingSplit?.activeTail ?? "";
  const settledTail = useStreamingSettledTail(tail, streaming);
  const prepared = useMemo(
    () =>
      streaming
        ? null
        : prepareMarkdown(
            text,
            inline,
            enhanceCompletionReport,
            scanning,
            summarizeChangedFiles,
          ),
    [
      text,
      inline,
      enhanceCompletionReport,
      scanning,
      summarizeChangedFiles,
      streaming,
    ],
  );
  return (
    <>
      {streaming ? (
        <>
          {stableBlocks.map((block, index) => (
            <StableMarkdownBlock
              key={index}
              block={block}
              components={activeComponents}
              inline={inline}
              scanning={scanning}
              summarizeChangedFiles={summarizeChangedFiles}
              onOpenFile={onOpenFile}
              onOpenDiff={onOpenDiff}
            />
          ))}
          <ActiveStreamingTail
            tail={tail}
            settled={settledTail === tail}
            components={activeComponents}
            inline={inline}
            scanning={scanning}
            summarizeChangedFiles={summarizeChangedFiles}
            onOpenFile={onOpenFile}
            onOpenDiff={onOpenDiff}
          />
        </>
      ) : (
        <>
          {prepared?.segments.map((segment, index) =>
            segment.kind === "details" ? (
              <SafeDetails
                key={index}
                segment={segment.segment}
                summarizeChangedFiles={summarizeChangedFiles}
                onOpenFile={onOpenFile}
                onOpenDiff={onOpenDiff}
              />
            ) : segment.kind === "summary" ? (
              <ChangedFilesBlock
                key={index}
                segment={segment.segment}
                components={activeComponents}
                onOpenDiff={onOpenDiff}
              />
            ) : (
              <MemoizedMarkdown
                key={index}
                content={segment.escaped}
                components={activeComponents}
              />
            ),
          )}
          {prepared?.report ? (
            <CompletionReportBlock
              report={prepared.report}
              meta={completionMeta}
              footer={completionFooter}
              summarizeChangedFiles={summarizeChangedFiles}
              onFocusChangedFiles={onFocusChangedFiles}
              onOpenFile={onOpenFile}
              onOpenDiff={onOpenDiff}
            />
          ) : null}
        </>
      )}
    </>
  );
}

export const MarkdownText = memo(function MarkdownText({
  text,
  className,
  inline = false,
  enhanceCompletionReport = false,
  summarizeChangedFiles = true,
  completionMeta,
  completionFooter,
  onFocusChangedFiles,
  streaming = false,
  onOpenFile,
  onOpenDiff,
}: {
  text: string;
  className?: string;
  inline?: boolean;
  /**
   * When true, separates legacy glued `Status` headings and renders structured
   * completion reports with scannable summary + folded verification details.
   */
  enhanceCompletionReport?: boolean;
  /**
   * When true (default), consecutive path lines and pure path fenced blocks
   * may collapse into `Changed files` cards. When false, paths stay file pills
   * or ordinary code blocks.
   */
  summarizeChangedFiles?: boolean;
  /** Turn facts the unified delivery card shows beside a report. */
  completionMeta?: CompletionReportMeta;
  /** Server content pinned to the bottom of the unified delivery card. */
  completionFooter?: ReactNode;
  /** Focuses the changed-files card's subagent filter. */
  onFocusChangedFiles?: () => void;
  /** True while the turn is still streaming; renders incrementally. */
  streaming?: boolean;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  const Root = inline ? "span" : "div";
  return (
    <Root
      className={cn(
        "chat-markdown min-w-0 break-words",
        inline ? "inline" : "block",
        className,
      )}
    >
      {text.length > MAX_SYNC_MARKDOWN_CHARS ? (
        <OversizedMarkdown
          text={text}
          inline={inline}
          enhanceCompletionReport={enhanceCompletionReport}
          summarizeChangedFiles={summarizeChangedFiles}
          completionMeta={completionMeta}
          completionFooter={completionFooter}
          onFocusChangedFiles={onFocusChangedFiles}
          streaming={streaming}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff}
        />
      ) : (
        <MarkdownContent
          text={text}
          inline={inline}
          enhanceCompletionReport={enhanceCompletionReport}
          summarizeChangedFiles={summarizeChangedFiles}
          completionMeta={completionMeta}
          completionFooter={completionFooter}
          onFocusChangedFiles={onFocusChangedFiles}
          streaming={streaming}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff}
        />
      )}
    </Root>
  );
});
