import {
  asRecord,
  type BraidStoreApi,
  collectAllDiffPages,
  type DiffQueryParams,
  diffKeys,
} from "@braid/client-runtime";
import type {
  CheckpointRecord,
  DiffFileSummary,
  PaginatedDiffResponse,
  Workspace,
} from "@braid/protocol-ts";
import { parsePatchFiles } from "@pierre/diffs";
import { useQuery } from "@tanstack/react-query";
import { ChevronDown, ChevronRight } from "lucide-react";
import {
  type CSSProperties,
  type KeyboardEvent,
  type PointerEvent,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { type HighlightToken, requestHighlight } from "@/lib/code-highlight";
import { requestComposerInsert } from "@/lib/composer-insert";
import { describeError } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { useResolvedTheme } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { AgentFilesRail } from "./AgentFilesRail";
import { FileKindIcon, fileKind } from "./fileIcons";
import { ReviewNoteCard, ReviewNoteEditor } from "./ReviewNoteThread";
import {
  buildReviewPrompt,
  normalizeSnippet,
  parseReviewNote,
  parseReviewNotesResponse,
  type ReviewNote,
  type ReviewNoteDisplay,
  type ReviewNoteSide,
} from "./review-notes";

/** Structural host client the review surfaces depend on. */
export type ReviewClient = {
  hostId?: string;
  baseUrl?: string;
  wsUrl?: string;
  store?: BraidStoreApi;
  http: {
    getDiff?: (
      projectId: string,
      params?: DiffQueryParams,
    ) => Promise<PaginatedDiffResponse>;
    listReviewNotes?: (workspaceId: string) => Promise<unknown>;
    getAgentTeamRunDiff?: (
      threadId: string,
      runId: string,
    ) => Promise<PaginatedDiffResponse>;
  };
};

export type DiffViewSettings = "unified" | "split";

/** Narrowest rail width a drag or arrow key can reach. */
const RAIL_MIN_WIDTH = 160;
/** Responsive rail share of the two-column row when no width was stored. */
const RAIL_MAX_RATIO = 0.6;
const RAIL_KEY_STEP = 16;
const RAIL_DEFAULT_WIDTH = "clamp(180px, 28%, 340px)";

/** Changeset sizes above these bounds switch to on-demand/limited rendering. */
export const LARGE_DIFF_FILE_COUNT = 50;
export const LARGE_DIFF_LINE_THRESHOLD = 2000;
export const LARGE_DIFF_LINE_CHUNK = 400;
/** Matches the `text-xs` line height of every diff row and hunk header. */
const DIFF_ROW_HEIGHT_PX = 16;
/** Delay that folds a burst of workspace file changes into one diff read. */
const FILE_CHANGE_REFRESH_DELAY_MS = 500;
/** Retries granted to a diff read refused by the host's rate limiter. */
const RATE_LIMIT_RETRIES = 3;
/** Delay between rate-limited diff attempts, giving the token bucket time to refill. */
const RATE_LIMIT_RETRY_DELAY_MS = 500;

/** Keeps only the first `limit` rendered lines across all hunks. */
export function limitDiffHunks(
  hunks: DiffHunk[],
  limit: number,
): { hunks: DiffHunk[]; truncated: boolean; shown: number } {
  const result: DiffHunk[] = [];
  let remaining = limit;
  let shown = 0;
  let truncated = false;
  for (const hunk of hunks) {
    if (remaining <= 0) {
      truncated = result.length > 0 || hunk.lines.length > 0;
      break;
    }
    if (hunk.lines.length <= remaining) {
      result.push(hunk);
      remaining -= hunk.lines.length;
      shown += hunk.lines.length;
      continue;
    }
    result.push({ header: hunk.header, lines: hunk.lines.slice(0, remaining) });
    shown += remaining;
    remaining = 0;
    truncated = true;
    break;
  }
  return { hunks: result, truncated, shown };
}

const noopSubscribe = () => () => {};

/** Asks the shared worker for tokens; without an answer the renderer stays plain. */
function useHighlightedLines(
  language: string,
  lines: string[],
): HighlightToken[][] | null {
  const [tokens, setTokens] = useState<HighlightToken[][] | null>(null);
  const resolved = useResolvedTheme();
  const blockKey = useId();
  const key = useMemo(() => lines.join("\n"), [lines]);

  useEffect(() => {
    if (key.length === 0) {
      return;
    }
    const request = requestHighlight(language, lines, resolved, blockKey);
    let cancelled = false;
    void request.result.then((rows) => {
      if (!cancelled && rows) {
        setTokens(rows);
      }
    });
    return () => {
      cancelled = true;
      request.cancel();
    };
  }, [key, language, lines, resolved, blockKey]);

  return tokens;
}

type DiffLine = {
  kind: "context" | "addition" | "deletion";
  text: string;
  oldNumber: number | null;
  newNumber: number | null;
  tokenIndex: number;
};

type DiffHunk = { header: string; lines: DiffLine[] };
type DiffFile = { path: string; hunks: DiffHunk[] };

function stripTrailingNewline(value: string): string {
  return value.endsWith("\n") ? value.slice(0, -1) : value;
}

/** Converts one unified patch into renderable hunks with line numbers. */
function toDiffFile(path: string, patch: string): DiffFile {
  const parsed = parsePatchFiles(`--- a/${path}\n+++ b/${path}\n${patch}`, {
    cacheKeyPrefix: path,
  });
  const metadata = parsed[0]?.files[0];
  if (!metadata) {
    return { path, hunks: [] };
  }
  let tokenIndex = 0;
  const hunks = metadata.hunks.map((hunk) => {
    const lines: DiffLine[] = [];
    let oldNumber = hunk.deletionStart;
    let newNumber = hunk.additionStart;
    for (const content of hunk.hunkContent) {
      if (content.type === "context") {
        for (let index = 0; index < content.lines; index += 1) {
          const text = stripTrailingNewline(
            metadata.additionLines[content.additionLineIndex + index] ?? "",
          );
          lines.push({
            kind: "context",
            text,
            oldNumber,
            newNumber,
            tokenIndex: tokenIndex++,
          });
          oldNumber += 1;
          newNumber += 1;
        }
        continue;
      }
      for (let index = 0; index < content.deletions; index += 1) {
        lines.push({
          kind: "deletion",
          text: stripTrailingNewline(
            metadata.deletionLines[content.deletionLineIndex + index] ?? "",
          ),
          oldNumber,
          newNumber: null,
          tokenIndex: tokenIndex++,
        });
        oldNumber += 1;
      }
      for (let index = 0; index < content.additions; index += 1) {
        lines.push({
          kind: "addition",
          text: stripTrailingNewline(
            metadata.additionLines[content.additionLineIndex + index] ?? "",
          ),
          oldNumber: null,
          newNumber,
          tokenIndex: tokenIndex++,
        });
        newNumber += 1;
      }
    }
    return { header: (hunk.hunkSpecs ?? "").trim(), lines };
  });
  return { path, hunks };
}

type SplitRow = { left?: DiffLine; right?: DiffLine };

/** Pairs deletions with additions so the split view reads side by side. */
function toSplitRows(lines: DiffLine[]): SplitRow[] {
  const rows: SplitRow[] = [];
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    if (!line) {
      break;
    }
    if (line.kind === "context") {
      rows.push({ left: line, right: line });
      index += 1;
      continue;
    }
    const deletions: DiffLine[] = [];
    const additions: DiffLine[] = [];
    while (index < lines.length && lines[index]?.kind === "deletion") {
      const next = lines[index];
      if (next) {
        deletions.push(next);
      }
      index += 1;
    }
    while (index < lines.length && lines[index]?.kind === "addition") {
      const next = lines[index];
      if (next) {
        additions.push(next);
      }
      index += 1;
    }
    const height = Math.max(deletions.length, additions.length);
    for (let row = 0; row < height; row += 1) {
      rows.push({ left: deletions[row], right: additions[row] });
    }
  }
  return rows;
}

/** `1 file` / `N files`, shared by the header stat pill and the rail. */
function fileCountLabel(count: number, t: Translate): string {
  return count === 1 ? t("1 file") : t("{count} files", { count });
}

function languageFor(path: string): string {
  const extension = path.split(".").pop()?.toLowerCase() ?? "";
  const languages: Record<string, string> = {
    ts: "typescript",
    tsx: "tsx",
    js: "javascript",
    jsx: "jsx",
    json: "json",
    css: "css",
    html: "html",
    md: "markdown",
    rs: "rust",
    py: "python",
    go: "go",
    sh: "shellscript",
    yaml: "yaml",
    yml: "yaml",
    toml: "toml",
  };
  return languages[extension] ?? "text";
}

function HighlightedLine({
  line,
  tokens,
}: {
  line: DiffLine;
  tokens: HighlightToken[][] | null;
}) {
  const lineTokens = tokens?.[line.tokenIndex];
  return (
    <span>
      {lineTokens
        ? lineTokens.map((token, index) => {
            const styleBits = token.fontStyle ?? 0;
            return (
              <span
                key={`${index}-${token.content}`}
                style={{
                  color: token.color,
                  fontStyle: (styleBits & 1) !== 0 ? "italic" : undefined,
                  fontWeight: (styleBits & 2) !== 0 ? 600 : undefined,
                }}
              >
                {token.content}
              </span>
            );
          })
        : line.text}
    </span>
  );
}

const ROW_TONE: Record<DiffLine["kind"], string> = {
  context: "text-foreground",
  addition: "bg-success-surface text-success",
  deletion: "bg-danger-surface text-danger",
};

type NoteSelection = {
  filePath: string;
  side: ReviewNoteSide;
  startLine: number;
  endLine: number;
  snippet: string;
};

type ReviewRenderContext = {
  readOnly: boolean;
  selection: NoteSelection | null;
  notesByAnchor: Map<string, ReviewNoteDisplay[]>;
  busyNoteId: string | null;
  onSelectLine: (
    filePath: string,
    side: ReviewNoteSide,
    lineNumber: number,
    extend: boolean,
  ) => void;
  onResolve: (note: ReviewNoteDisplay) => void;
  onReopen: (note: ReviewNoteDisplay) => void;
  onDelete: (note: ReviewNoteDisplay) => void;
  onRelocate: (note: ReviewNoteDisplay) => void;
  onSaveNote: (text: string) => Promise<boolean>;
  onCancelEdit: () => void;
};

function reviewAnchorKey(
  path: string,
  side: ReviewNoteSide,
  lineNumber: number,
): string {
  return `${path}|${side}|${lineNumber}`;
}

function ReviewThread({
  filePath,
  side,
  lineNumber,
  review,
}: {
  filePath: string;
  side: ReviewNoteSide;
  lineNumber: number;
  review: ReviewRenderContext;
}) {
  const key = reviewAnchorKey(filePath, side, lineNumber);
  const notes = review.notesByAnchor.get(key) ?? [];
  const selection = review.selection;
  const editing =
    selection !== null &&
    selection.filePath === filePath &&
    selection.side === side &&
    selection.endLine === lineNumber;
  if (notes.length === 0 && !editing) {
    return null;
  }
  const range = selection
    ? selection.startLine === selection.endLine
      ? `L${selection.endLine}`
      : `L${selection.startLine}-L${selection.endLine}`
    : "";
  return (
    <div
      data-review-thread={key}
      className="border-t border-border/60 bg-surface/70 py-1.5"
    >
      {notes.map((note) => (
        <ReviewNoteCard
          key={note.note_id}
          note={note}
          busy={review.busyNoteId === note.note_id}
          readOnly={review.readOnly}
          onResolve={review.onResolve}
          onReopen={review.onReopen}
          onDelete={review.onDelete}
          onRelocate={review.onRelocate}
        />
      ))}
      {editing && selection ? (
        <ReviewNoteEditor
          range={range}
          onSave={review.onSaveNote}
          onCancel={review.onCancelEdit}
        />
      ) : null}
    </div>
  );
}

function lineIsSelected(
  review: ReviewRenderContext,
  path: string,
  side: ReviewNoteSide,
  lineNumber: number | null,
): boolean {
  const selection = review.selection;
  if (!selection || lineNumber === null) {
    return false;
  }
  return (
    selection.filePath === path &&
    selection.side === side &&
    lineNumber >= selection.startLine &&
    lineNumber <= selection.endLine
  );
}

function UnifiedFile({
  file,
  tokens,
  review,
}: {
  file: DiffFile;
  tokens: HighlightToken[][] | null;
  review: ReviewRenderContext;
}) {
  const t = useT();
  return (
    <div className="flex flex-col">
      {file.hunks.map((hunk, hunkIndex) => (
        <div key={`${file.path}-hunk-${hunkIndex}`} className="flex flex-col">
          <div className="bg-surface-muted px-2 font-mono text-xs text-muted-foreground">
            {hunk.header}
          </div>
          {hunk.lines.map((line) => {
            const side: ReviewNoteSide =
              line.kind === "deletion" ? "old" : "new";
            const lineNumber = side === "old" ? line.oldNumber : line.newNumber;
            const selected = lineIsSelected(
              review,
              file.path,
              side,
              lineNumber,
            );
            const hasNotes =
              lineNumber !== null &&
              (review.notesByAnchor.get(
                reviewAnchorKey(file.path, side, lineNumber),
              )?.length ?? 0) > 0;
            return (
              <div key={`${file.path}-${line.tokenIndex}`}>
                <button
                  type="button"
                  data-review-line={
                    lineNumber === null ? undefined : `${side}:${lineNumber}`
                  }
                  disabled={review.readOnly || lineNumber === null}
                  onClick={
                    lineNumber === null
                      ? undefined
                      : (event) => {
                          review.onSelectLine(
                            file.path,
                            side,
                            lineNumber,
                            event.shiftKey,
                          );
                        }
                  }
                  className={cn(
                    "group flex w-full gap-2 border-l-2 border-l-transparent px-2 text-left font-mono text-xs whitespace-pre",
                    ROW_TONE[line.kind],
                    selected && "ring-1 ring-inset ring-accent",
                    hasNotes && "border-l-warning",
                    lineNumber !== null &&
                      !review.readOnly &&
                      "cursor-pointer hover:bg-surface-muted/40",
                  )}
                >
                  <span className="w-10 shrink-0 text-right text-muted-foreground">
                    {line.oldNumber ?? ""}
                  </span>
                  <span className="w-10 shrink-0 text-right text-muted-foreground">
                    {line.newNumber ?? ""}
                  </span>
                  <span className="w-3 shrink-0">
                    {line.kind === "addition"
                      ? "+"
                      : line.kind === "deletion"
                        ? "-"
                        : " "}
                  </span>
                  <HighlightedLine line={line} tokens={tokens} />
                  {lineNumber !== null && !review.readOnly ? (
                    <span
                      aria-hidden="true"
                      title={t("Add review note")}
                      className="ml-auto shrink-0 px-1 text-muted-foreground opacity-0 group-hover:opacity-100"
                    >
                      +
                    </span>
                  ) : null}
                </button>
                {lineNumber !== null ? (
                  <ReviewThread
                    filePath={file.path}
                    side={side}
                    lineNumber={lineNumber}
                    review={review}
                  />
                ) : null}
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}

function SplitFile({
  file,
  tokens,
  review,
}: {
  file: DiffFile;
  tokens: HighlightToken[][] | null;
  review: ReviewRenderContext;
}) {
  const t = useT();
  return (
    <div className="flex flex-col">
      {file.hunks.map((hunk, hunkIndex) => (
        <div key={`${file.path}-hunk-${hunkIndex}`} className="flex flex-col">
          <div className="bg-surface-muted px-2 font-mono text-xs text-muted-foreground">
            {hunk.header}
          </div>
          {toSplitRows(hunk.lines).map((row) => {
            const key = `${file.path}-${row.left?.tokenIndex ?? "x"}-${row.right?.tokenIndex ?? "x"}`;
            const anchors: Array<{ side: ReviewNoteSide; lineNumber: number }> =
              [];
            const pushAnchor = (line: DiffLine, column: number) => {
              const side: ReviewNoteSide =
                column === 0 && line.kind === "deletion" ? "old" : "new";
              const lineNumber =
                side === "old" ? line.oldNumber : line.newNumber;
              if (
                lineNumber !== null &&
                !anchors.some(
                  (anchor) =>
                    anchor.side === side && anchor.lineNumber === lineNumber,
                )
              ) {
                anchors.push({ side, lineNumber });
              }
            };
            if (row.left) pushAnchor(row.left, 0);
            if (row.right) pushAnchor(row.right, 1);
            return (
              <div key={key}>
                <div className="grid grid-cols-2 gap-px">
                  {[row.left, row.right].map((line, column) =>
                    line ? (
                      (() => {
                        const side: ReviewNoteSide =
                          column === 0 && line.kind === "deletion"
                            ? "old"
                            : "new";
                        const lineNumber =
                          side === "old" ? line.oldNumber : line.newNumber;
                        const selected = lineIsSelected(
                          review,
                          file.path,
                          side,
                          lineNumber,
                        );
                        const hasNotes =
                          lineNumber !== null &&
                          (review.notesByAnchor.get(
                            reviewAnchorKey(file.path, side, lineNumber),
                          )?.length ?? 0) > 0;
                        return (
                          <button
                            type="button"
                            key={`${key}-${column}`}
                            data-review-line={
                              lineNumber === null
                                ? undefined
                                : `${side}:${lineNumber}`
                            }
                            disabled={review.readOnly || lineNumber === null}
                            onClick={
                              lineNumber === null
                                ? undefined
                                : (event) => {
                                    review.onSelectLine(
                                      file.path,
                                      side,
                                      lineNumber,
                                      event.shiftKey,
                                    );
                                  }
                            }
                            className={cn(
                              "group flex w-full gap-2 border-l-2 border-l-transparent px-2 text-left font-mono text-xs whitespace-pre",
                              ROW_TONE[line.kind],
                              selected && "ring-1 ring-inset ring-accent",
                              hasNotes && "border-l-warning",
                              lineNumber !== null &&
                                !review.readOnly &&
                                "cursor-pointer hover:bg-surface-muted/40",
                            )}
                          >
                            <span className="w-10 shrink-0 text-right text-muted-foreground">
                              {line.oldNumber ?? line.newNumber ?? ""}
                            </span>
                            <HighlightedLine line={line} tokens={tokens} />
                            {lineNumber !== null && !review.readOnly ? (
                              <span
                                aria-hidden="true"
                                title={t("Add review note")}
                                className="ml-auto shrink-0 px-1 text-muted-foreground opacity-0 group-hover:opacity-100"
                              >
                                +
                              </span>
                            ) : null}
                          </button>
                        );
                      })()
                    ) : (
                      <div key={`${key}-${column}-empty`} className="px-2" />
                    ),
                  )}
                </div>
                {anchors.map((anchor) => (
                  <ReviewThread
                    key={`${anchor.side}:${anchor.lineNumber}`}
                    filePath={file.path}
                    side={anchor.side}
                    lineNumber={anchor.lineNumber}
                    review={review}
                  />
                ))}
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}

function FileSection({
  path,
  language,
  additionCount,
  deletionCount,
  hunks,
  view,
  collapsed,
  onToggle,
  review,
}: {
  path: string;
  language: string;
  additionCount: number;
  deletionCount: number;
  hunks: DiffHunk[];
  view: DiffViewSettings;
  collapsed: boolean;
  onToggle: () => void;
  review: ReviewRenderContext;
}) {
  const t = useT();
  const [visible, setVisible] = useState(false);
  const sectionRef = useRef<HTMLElement | null>(null);
  const totalLines = useMemo(
    () => hunks.reduce((sum, hunk) => sum + hunk.lines.length, 0),
    [hunks],
  );
  const largeFile = totalLines > LARGE_DIFF_LINE_THRESHOLD;
  const [lineLimit, setLineLimit] = useState(() =>
    totalLines > LARGE_DIFF_LINE_THRESHOLD
      ? LARGE_DIFF_LINE_CHUNK
      : Number.POSITIVE_INFINITY,
  );
  useEffect(() => {
    setLineLimit(
      totalLines > LARGE_DIFF_LINE_THRESHOLD
        ? LARGE_DIFF_LINE_CHUNK
        : Number.POSITIVE_INFINITY,
    );
  }, [hunks, totalLines]);
  const limited = useMemo(
    () =>
      largeFile && Number.isFinite(lineLimit)
        ? limitDiffHunks(hunks, lineLimit)
        : { hunks, truncated: false, shown: totalLines },
    [hunks, largeFile, lineLimit, totalLines],
  );
  const lines = useMemo(
    () => limited.hunks.flatMap((hunk) => hunk.lines.map((line) => line.text)),
    [limited.hunks],
  );
  // Offscreen file bodies skip layout and paint through `content-visibility`,
  // while this line-count placeholder keeps the scroll extent stable.
  const estimatedBodyHeight = useMemo(() => {
    const rows = limited.hunks.reduce(
      (sum, hunk) =>
        sum +
        1 +
        (view === "split" ? toSplitRows(hunk.lines).length : hunk.lines.length),
      0,
    );
    return Math.max(DIFF_ROW_HEIGHT_PX, rows * DIFF_ROW_HEIGHT_PX);
  }, [limited.hunks, view]);
  const bodyStyle = {
    contentVisibility: "auto",
    containIntrinsicSize: `auto ${estimatedBodyHeight}px`,
  } satisfies CSSProperties;
  // Only a section at or near the viewport spends a worker request; a host
  // without IntersectionObserver degrades to highlighting immediately.
  useEffect(() => {
    if (visible) {
      return;
    }
    const node = sectionRef.current;
    if (!node || typeof IntersectionObserver === "undefined") {
      setVisible(true);
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setVisible(true);
          observer.disconnect();
        }
      },
      { rootMargin: "300px 0px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [visible]);
  const tokens = useHighlightedLines(
    language,
    visible && !collapsed ? lines : NO_LINES,
  );
  const file: DiffFile = { path, hunks: limited.hunks };
  return (
    <section
      ref={sectionRef}
      aria-label={t("Diff for {path}", { path })}
      className="rounded-md border border-border bg-surface"
    >
      <button
        type="button"
        aria-expanded={!collapsed}
        aria-label={t("Toggle diff for {path}", { path })}
        title={path}
        onClick={onToggle}
        className="sticky top-0 z-10 flex w-full items-center gap-2 rounded-t-md border-b border-border bg-surface px-2 py-1 text-left transition-colors hover:bg-surface-muted/60 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-accent"
      >
        {collapsed ? (
          <ChevronRight
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        ) : (
          <ChevronDown
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
        )}
        <FileKindIcon
          kind={fileKind(path)}
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-foreground">
          {path}
        </span>
        {additionCount > 0 ? (
          <Badge tone="success" className="font-mono tabular-nums">
            +{additionCount}
          </Badge>
        ) : null}
        {deletionCount > 0 ? (
          <Badge tone="danger" className="font-mono tabular-nums">
            -{deletionCount}
          </Badge>
        ) : null}
      </button>
      {collapsed ? null : (
        <div className="overflow-x-auto" style={bodyStyle}>
          {view === "split" ? (
            <SplitFile file={file} tokens={tokens} review={review} />
          ) : (
            <UnifiedFile file={file} tokens={tokens} review={review} />
          )}
        </div>
      )}
      {!collapsed && limited.truncated ? (
        <div className="flex items-center justify-between gap-2 border-t border-border px-2 py-1.5 text-xs text-muted-foreground">
          <span>
            {t("Showing {shown} of {total} lines", {
              shown: limited.shown,
              total: totalLines,
            })}
          </span>
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              setLineLimit((current) =>
                Number.isFinite(current)
                  ? current + LARGE_DIFF_LINE_CHUNK
                  : current,
              )
            }
          >
            {t("Show next {count} lines", {
              count: Math.min(
                LARGE_DIFF_LINE_CHUNK,
                totalLines - limited.shown,
              ),
            })}
          </Button>
        </div>
      ) : null}
    </section>
  );
}

type RpcRecord = Record<string, unknown>;
type RestoreMode = "files_and_conversation" | "conversation_only";

/**
 * Canonical machine code of a host failure. The host states it either as a
 * canonical string or as a snake_case prefix on the message (`dirty_worktree:
 * ...`), so both forms normalize to the same code. A numeric JSON-RPC
 * transport code is never a domain code and stays `null`.
 */
function canonicalCode(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  if (!trimmed) {
    return null;
  }
  if (!/^[a-z][a-z0-9]*(?:_[a-z0-9]+)*$/.test(trimmed)) {
    return trimmed;
  }
  return trimmed
    .split("_")
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join("");
}

/** Canonical code carried by the `<snake_case_code>: <message>` prefix. */
function prefixCode(message: string | null): string | null {
  const match = message?.match(/^([a-z][a-z0-9]*(?:_[a-z0-9]+)*):\s/);
  return match ? canonicalCode(match[1]) : null;
}

/**
 * Reads the structured failure a command result or rejected diff query carries.
 * A host error keeps its canonical code so a caller can offer a dedicated
 * recovery path.
 */
function commandFailure(
  value: unknown,
  t: Translate = (source) => source,
): { code: string | null; message: string } | null {
  const record = asRecord(value);
  if (!record) {
    return null;
  }
  const nested = asRecord(record.error);
  const source = nested ?? (value instanceof Error ? record : null);
  const rejected = record.ok === false || record.status === "failed";
  if (!source && !rejected) {
    return null;
  }
  const message =
    typeof source?.message === "string" && source.message.length > 0
      ? source.message
      : null;
  const code = canonicalCode(source?.code) ?? prefixCode(message);
  return {
    code,
    message: message ?? code ?? t("The host rejected the command."),
  };
}

/** Whether a rejected diff query was refused by the host's rate limiter. */
function isRateLimitedFailure(error: unknown): boolean {
  const record = asRecord(error);
  return (
    record?.code === "rate_limited" ||
    record?.status === 429 ||
    /too many requests/i.test(
      typeof record?.message === "string" ? record.message : "",
    )
  );
}

export type DiffViewerProps = {
  client: ReviewClient;
  projectId: string;
  threadId: string;
  workspace: Workspace;
  checkpointId?: string | null;
  view: DiffViewSettings;
  onViewChange: (view: DiffViewSettings) => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /** Thread checkpoints, newest last. */
  checkpoints?: CheckpointRecord[];
  /** Whether this thread solely owns an active isolated worktree. */
  workspaceExclusive?: boolean;
  /** Changed file to reveal; the matching loaded row becomes current. */
  focusPath?: string | null;
  /** Monotonic trigger so re-selecting the same path scrolls back to it. */
  focusNonce?: number;
  /** Announces a failed diff request or command to the drawer banner. */
  onError?: (message: string) => void;
};

type PendingSkippedRestore = {
  command: RpcRecord;
  files: string[];
};

/** Stable empty highlight input, so a hidden section never re-requests tokens. */
const NO_LINES: string[] = [];

/** One changed file as the list renders it, parsed from its unified patch. */
type DiffRow = {
  patch: { path: string; patch: string };
  file: DiffFile;
};

/** Reads one side's line texts keyed by its old/new line number. */
function linesForSide(
  file: DiffFile,
  side: ReviewNoteSide,
): Map<number, string> {
  const lines = new Map<number, string>();
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      const number = side === "old" ? line.oldNumber : line.newNumber;
      if (number !== null) {
        lines.set(number, line.text);
      }
    }
  }
  return lines;
}

/** Collects an inclusive line range's snippet, or null when any line is gone. */
function collectSnippet(
  file: DiffFile,
  side: ReviewNoteSide,
  startLine: number,
  endLine: number,
): string | null {
  const lines = linesForSide(file, side);
  const texts: string[] = [];
  for (let line = startLine; line <= endLine; line += 1) {
    const text = lines.get(line);
    if (text === undefined) {
      return null;
    }
    texts.push(text);
  }
  return texts.join("\n");
}

/**
 * Whole workspace diff. Pierre parses each unified patch and Shiki (in a
 * worker) tokenizes it on demand, while a failed worker degrades to plain
 * monospace lines. A host that answers the whole diff is read in one request;
 * an older host that still pages is followed by the shared page walker and
 * merged by path, so the list always shows every changed file. An inactive
 * workspace waits for its checkpoints and then reads a historical checkpoint
 * diff instead of asking the host for a live one; only an active, isolated
 * worktree enables file restore, merge and clean.
 */
export function DiffViewer({
  client,
  projectId,
  threadId,
  workspace,
  checkpointId = null,
  view,
  onViewChange,
  onCommand,
  checkpoints = [],
  workspaceExclusive = true,
  focusPath = null,
  focusNonce,
  onError,
}: DiffViewerProps) {
  const t = useT();
  const [selection, setSelection] = useState<{
    scope: string;
    id: string | null;
  }>(() => ({
    scope: `${workspace.workspace_id}|${checkpointId ?? ""}`,
    id: null,
  }));
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const [refreshNote, setRefreshNote] = useState<{
    scope: string;
    note: string | null;
  }>({ scope: "", note: null });
  const [forceClean, setForceClean] = useState(false);
  const [skippedRestore, setSkippedRestore] =
    useState<PendingSkippedRestore | null>(null);
  const [reviewNotes, setReviewNotes] = useState<ReviewNote[]>([]);
  const [reviewNotesStatus, setReviewNotesStatus] = useState<
    "idle" | "loading" | "ready" | "error"
  >("idle");
  const [reviewNotesError, setReviewNotesError] = useState<string | null>(null);
  const [reviewNotesRefresh, setReviewNotesRefresh] = useState(0);
  const [noteSelection, setNoteSelection] = useState<NoteSelection | null>(
    null,
  );
  const [busyNoteId, setBusyNoteId] = useState<string | null>(null);
  const [reviewSendOpen, setReviewSendOpen] = useState(false);
  const [reviewPromptDraft, setReviewPromptDraft] = useState("");
  const [reviewNotice, setReviewNotice] = useState<string | null>(null);
  const [railWidth, setRailWidth] = useState<number | null>(() => {
    const stored = client.store?.getState().preferences.diff?.railWidth;
    return typeof stored === "number" && Number.isFinite(stored) && stored > 0
      ? stored
      : null;
  });
  const [activeIndex, setActiveIndex] = useState(0);
  const focusRowRef = useRef<HTMLDivElement | null>(null);
  const diffScrollRef = useRef<HTMLDivElement | null>(null);
  const diffRowRef = useRef<HTMLDivElement | null>(null);
  const draggingRailRef = useRef(false);
  const draggedRailWidthRef = useRef<number | null>(null);
  const programmaticScrollIndexRef = useRef<number | null>(null);
  const scrollSyncTimerRef = useRef<number | null>(null);
  const scrollFrameRef = useRef<number | null>(null);

  const hostId = client.hostId ?? "";
  const store = client.store;
  // Every HttpClient method is bound to its instance at construction, so a
  // component may hold one or hand it to an effect as a callback.
  const getDiff = client.http.getDiff;
  const inactive =
    workspace.status === "cleaned" || workspace.status === "archived";
  const gitCheckout =
    workspace.kind === "worktree" || workspace.kind === "main";
  const hasGitContext =
    gitCheckout &&
    (workspace.kind === "main" || workspace.branch_name.trim().length > 0);

  const descriptor = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () => store?.getState().hosts[hostId]?.descriptor,
    () => undefined,
  );
  const supportsDiff =
    descriptor?.capabilities.supports_paginated_diff !== false;
  const listReviewNotes = client.http.listReviewNotes;
  const supportsReviewNotes =
    descriptor?.capabilities.supports_review_notes === true;

  const fileChangeVersion = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () =>
      store
        ? (store.getState().hosts[hostId]?.fileChangesVersionByWorkspace[
            workspace.workspace_id
          ] ?? 0)
        : 0,
    () => 0,
  );

  const selectionScope = `${workspace.workspace_id}|${checkpointId ?? ""}`;
  const selectedCheckpoint =
    selection.scope === selectionScope ? selection.id : null;
  const latestCheckpoint =
    checkpoints[checkpoints.length - 1]?.checkpoint_id ?? null;
  const effectiveCheckpointId =
    checkpointId ?? selectedCheckpoint ?? (inactive ? latestCheckpoint : null);

  const scopeKey = `${workspace.workspace_id}|${effectiveCheckpointId ?? "live"}`;
  const note = refreshNote.scope === scopeKey ? refreshNote.note : null;

  const live = workspace.status === "active";
  const queriesEnabled =
    supportsDiff &&
    Boolean(getDiff) &&
    hasGitContext &&
    (live || Boolean(effectiveCheckpointId));

  const diffParams: DiffQueryParams = {
    workspace_id: workspace.workspace_id,
  };
  if (effectiveCheckpointId) {
    diffParams.checkpoint_id = effectiveCheckpointId;
  }
  const diffDescriptor = diffKeys.list(
    hostId,
    projectId,
    workspace.workspace_id,
    diffParams,
  );
  const diffQuery = useQuery({
    queryKey: diffDescriptor.queryKey,
    queryFn: ({ signal }) =>
      getDiff
        ? collectAllDiffPages(getDiff, projectId, diffParams, { signal })
        : Promise.reject(new Error(t("This host does not expose diffs."))),
    enabled: queriesEnabled,
    retry: (failureCount, error) =>
      failureCount < RATE_LIMIT_RETRIES && isRateLimitedFailure(error),
    retryDelay: RATE_LIMIT_RETRY_DELAY_MS,
  });

  const diffFailure = commandFailure(diffQuery.error, t);
  const gitUnavailable =
    diffFailure?.code === "GitUnavailable" ||
    /git\s*unavailable|not a git/i.test(diffFailure?.message ?? "");

  const reportedQueryError = useRef<unknown>(null);
  useEffect(() => {
    const error = diffQuery.error;
    if (!error || reportedQueryError.current === error) {
      return;
    }
    reportedQueryError.current = error;
    const failure = commandFailure(error, t);
    if (failure?.code === "GitUnavailable") {
      return;
    }
    onError?.(failure?.message ?? describeError(error));
  }, [diffQuery.error, onError, t]);

  const lastFileChange = useRef({
    scope: scopeKey,
    version: fileChangeVersion,
  });
  useEffect(() => {
    const previous = lastFileChange.current;
    if (previous.scope !== scopeKey) {
      lastFileChange.current = { scope: scopeKey, version: fileChangeVersion };
      return;
    }
    if (previous.version === fileChangeVersion) {
      return;
    }
    lastFileChange.current = { scope: scopeKey, version: fileChangeVersion };
    if (!queriesEnabled) {
      return;
    }
    const timer = window.setTimeout(() => {
      setRefreshNote({
        scope: scopeKey,
        note: "Workspace files changed. The diff was refreshed.",
      });
      void diffQuery.refetch();
    }, FILE_CHANGE_REFRESH_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [fileChangeVersion, queriesEnabled, scopeKey, diffQuery.refetch]);

  const bundle = queriesEnabled ? (diffQuery.data ?? null) : null;
  const files = useMemo<DiffRow[]>(
    () =>
      (bundle?.patches ?? []).map((patch) => ({
        patch,
        file: toDiffFile(patch.path, patch.patch),
      })),
    [bundle],
  );
  const summaryByPath = useMemo(
    () => new Map((bundle?.files ?? []).map((file) => [file.path, file])),
    [bundle],
  );
  useEffect(() => {
    let cancelled = false;
    setNoteSelection(null);
    if (!supportsReviewNotes || typeof listReviewNotes !== "function") {
      setReviewNotes([]);
      setReviewNotesStatus("ready");
      setReviewNotesError(null);
      return;
    }
    setReviewNotesStatus((current) =>
      current === "ready" ? "ready" : "loading",
    );
    void listReviewNotes(workspace.workspace_id)
      .then((response) => {
        if (cancelled) {
          return;
        }
        setReviewNotes(parseReviewNotesResponse(response));
        setReviewNotesStatus("ready");
        setReviewNotesError(null);
      })
      .catch((error: unknown) => {
        if (cancelled) {
          return;
        }
        setReviewNotesStatus("error");
        setReviewNotesError(describeError(error));
      });
    return () => {
      cancelled = true;
    };
  }, [
    fileChangeVersion,
    hostId,
    listReviewNotes,
    reviewNotesRefresh,
    supportsReviewNotes,
    workspace.workspace_id,
  ]);

  const reviewNotesDisplay = useMemo<ReviewNoteDisplay[]>(() => {
    const byPath = new Map(files.map(({ file }) => [file.path, file]));
    return reviewNotes.map((note) => {
      const file = byPath.get(note.path);
      if (!file) {
        return { ...note, outdated: true };
      }
      const current = collectSnippet(
        file,
        note.side,
        note.start_line,
        note.end_line,
      );
      const outdated =
        current === null ||
        normalizeSnippet(current) !== normalizeSnippet(note.snippet);
      return { ...note, outdated };
    });
  }, [files, reviewNotes]);

  const { notesByAnchor, detachedNotes } = useMemo(() => {
    const byAnchor = new Map<string, ReviewNoteDisplay[]>();
    const detached: ReviewNoteDisplay[] = [];
    const filesByPath = new Map(files.map(({ file }) => [file.path, file]));
    for (const note of reviewNotesDisplay) {
      const file = filesByPath.get(note.path);
      if (!file) {
        detached.push(note);
        continue;
      }
      const lineNumbers = [...linesForSide(file, note.side).keys()];
      if (lineNumbers.length === 0) {
        detached.push(note);
        continue;
      }
      const available = new Set(lineNumbers);
      let anchorLine = note.end_line;
      if (!available.has(anchorLine)) {
        anchorLine = lineNumbers.reduce((best, candidate) =>
          Math.abs(candidate - anchorLine) < Math.abs(best - anchorLine)
            ? candidate
            : best,
        );
      }
      const key = reviewAnchorKey(note.path, note.side, anchorLine);
      const entries = byAnchor.get(key) ?? [];
      entries.push(note);
      byAnchor.set(key, entries);
    }
    return { notesByAnchor: byAnchor, detachedNotes: detached };
  }, [files, reviewNotesDisplay]);

  const openReviewNotes = useMemo(
    () => reviewNotesDisplay.filter((note) => note.status === "open"),
    [reviewNotesDisplay],
  );
  // The rail indexes the same patch array, so a row index always addresses the
  // matching diff section; per-file counts come from the summary map.
  const railFiles = useMemo<DiffFileSummary[]>(
    () =>
      files.map(({ patch }) => {
        const summary = summaryByPath.get(patch.path);
        return {
          path: patch.path,
          additions: summary?.additions ?? 0,
          deletions: summary?.deletions ?? 0,
        };
      }),
    [files, summaryByPath],
  );
  // A different workspace or checkpoint is a different diff, so its collapse
  // state and current row must not leak across.
  const lastScope = useRef(scopeKey);
  useEffect(() => {
    if (lastScope.current === scopeKey) {
      return;
    }
    lastScope.current = scopeKey;
    programmaticScrollIndexRef.current = null;
    setCollapsed(new Set());
    setActiveIndex(0);
  }, [scopeKey]);
  // A very large changeset starts folded so the panel mounts headers only;
  // opening one file or Expand all mounts bodies on demand.
  const largeChangeSet = files.length > LARGE_DIFF_FILE_COUNT;
  const largeInitializedScope = useRef<string | null>(null);
  useEffect(() => {
    if (!largeChangeSet || files.length === 0) {
      return;
    }
    if (largeInitializedScope.current === scopeKey) {
      return;
    }
    largeInitializedScope.current = scopeKey;
    setCollapsed(new Set(files.map(({ patch }) => patch.path)));
  }, [files, largeChangeSet, scopeKey]);
  // A refresh may shrink the list past the current row; clamp instead of
  // resetting the reader's place on every data update.
  useEffect(() => {
    setActiveIndex((current) =>
      files.length === 0 ? 0 : Math.min(current, files.length - 1),
    );
  }, [files.length]);
  const focusPresent =
    focusPath !== null &&
    (bundle?.files ?? []).some((file) => file.path === focusPath);
  // A requested path absent from the whole diff gets an explicit notice instead
  // of an unexplained empty drawer.
  const focusMissing =
    focusPath !== null &&
    bundle !== null &&
    !focusPresent &&
    !diffQuery.isPending;

  /**
   * Keeps an explicit selection current while its own scrollIntoView settles;
   * otherwise the scroll-derived row can override a clicked or focused file
   * whose target cannot reach the column's top edge. The window assumes the
   * instant `scrollIntoView` used here; widen it if smooth scrolling is added.
   */
  const holdActiveThroughScroll = (index: number) => {
    programmaticScrollIndexRef.current = index;
    if (scrollSyncTimerRef.current !== null) {
      window.clearTimeout(scrollSyncTimerRef.current);
    }
    scrollSyncTimerRef.current = window.setTimeout(() => {
      programmaticScrollIndexRef.current = null;
      scrollSyncTimerRef.current = null;
    }, 200);
  };

  useEffect(
    () => () => {
      if (scrollSyncTimerRef.current !== null) {
        window.clearTimeout(scrollSyncTimerRef.current);
      }
      if (scrollFrameRef.current !== null) {
        window.cancelAnimationFrame(scrollFrameRef.current);
        scrollFrameRef.current = null;
      }
    },
    [],
  );

  useEffect(() => {
    void focusNonce;
    if (!focusPath) {
      return;
    }
    const index = files.findIndex(({ patch }) => patch.path === focusPath);
    if (index >= 0) {
      setCollapsed((current) => {
        if (!current.has(focusPath)) {
          return current;
        }
        const next = new Set(current);
        next.delete(focusPath);
        return next;
      });
      holdActiveThroughScroll(index);
      setActiveIndex(index);
    }
    const node = focusRowRef.current;
    if (!node) {
      return;
    }
    if (typeof node.scrollIntoView === "function") {
      node.scrollIntoView({ block: "nearest" });
    }
    node.focus({ preventScroll: true });
  }, [focusNonce, focusPath, files]);

  /** Responsive fallback a fresh rail uses before any width is stored. */
  const responsiveRailWidth = () => {
    const width = diffRowRef.current?.getBoundingClientRect().width ?? 0;
    if (width <= 0) {
      return 280;
    }
    return Math.min(Math.max(width * 0.28, 180), 340);
  };

  /** Keeps any drag, arrow key or stored width inside the row's own bounds. */
  const clampRailWidth = (value: number) => {
    const width = diffRowRef.current?.getBoundingClientRect().width ?? 0;
    const upper =
      width > 0 ? Math.max(RAIL_MIN_WIDTH, width * RAIL_MAX_RATIO) : Infinity;
    return Math.round(Math.min(Math.max(value, RAIL_MIN_WIDTH), upper));
  };

  const persistRailWidth = (value: number | null) => {
    setRailWidth(value);
    store?.setPreferences({ diff: { railWidth: value } });
  };

  const handleRailPointerDown = (event: PointerEvent<HTMLHRElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.currentTarget.focus({ preventScroll: true });
    draggingRailRef.current = true;
    draggedRailWidthRef.current = railWidth;
    if (typeof event.currentTarget.setPointerCapture === "function") {
      event.currentTarget.setPointerCapture(event.pointerId);
    }
  };

  const handleRailPointerMove = (event: PointerEvent<HTMLHRElement>) => {
    if (!draggingRailRef.current) {
      return;
    }
    const rect = diffRowRef.current?.getBoundingClientRect();
    if (!rect) {
      return;
    }
    const next = clampRailWidth(rect.right - event.clientX);
    if (!Number.isFinite(next)) {
      return;
    }
    draggedRailWidthRef.current = next;
    setRailWidth(next);
  };

  const handleRailPointerUp = (event: PointerEvent<HTMLHRElement>) => {
    if (!draggingRailRef.current) {
      return;
    }
    draggingRailRef.current = false;
    if (typeof event.currentTarget.releasePointerCapture === "function") {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    const next = draggedRailWidthRef.current;
    if (next !== null && Number.isFinite(next)) {
      store?.setPreferences({ diff: { railWidth: next } });
    }
  };

  const handleRailKeyDown = (event: KeyboardEvent<HTMLHRElement>) => {
    if (event.key === "Home") {
      event.preventDefault();
      persistRailWidth(null);
      return;
    }
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") {
      return;
    }
    event.preventDefault();
    const base = railWidth ?? responsiveRailWidth();
    const step = event.key === "ArrowLeft" ? RAIL_KEY_STEP : -RAIL_KEY_STEP;
    persistRailWidth(clampRailWidth(base + step));
  };

  const selectRailFile = (index: number) => {
    const row = files[index];
    holdActiveThroughScroll(index);
    setActiveIndex(index);
    if (row) {
      // A folded file must open before its section can be scrolled to.
      setCollapsed((current) => {
        if (!current.has(row.patch.path)) {
          return current;
        }
        const next = new Set(current);
        next.delete(row.patch.path);
        return next;
      });
    }
    const scrollToRow = () => {
      const node = diffScrollRef.current?.querySelector<HTMLElement>(
        `[data-diff-file-index="${index}"]`,
      );
      if (node && typeof node.scrollIntoView === "function") {
        node.scrollIntoView({ block: "start" });
      }
    };
    // Expanding a row changes the layout, so the scroll runs after that paint.
    if (typeof window.requestAnimationFrame === "function") {
      window.requestAnimationFrame(scrollToRow);
    } else {
      scrollToRow();
    }
  };

  /** Marks the last file whose top reached the scroll column's own top edge. */
  const syncActiveFromScroll = () => {
    const container = diffScrollRef.current;
    if (!container) {
      return;
    }
    const held = programmaticScrollIndexRef.current;
    if (held !== null) {
      setActiveIndex((previous) => (previous === held ? previous : held));
      return;
    }
    const edge = container.scrollTop + 8;
    const sections = container.querySelectorAll<HTMLElement>(
      "[data-diff-file-index]",
    );
    let current = 0;
    sections.forEach((node) => {
      const index = Number(node.dataset.diffFileIndex);
      if (Number.isFinite(index) && node.offsetTop <= edge) {
        current = index;
      }
    });
    // At the bottom the last file's top can never reach the column's top edge,
    // so its row is the current one even though an earlier file passed `edge`.
    const atBottom =
      container.scrollHeight - container.scrollTop - container.clientHeight <=
      2;
    const lastIndex = Number(
      sections[sections.length - 1]?.dataset.diffFileIndex,
    );
    if (atBottom && Number.isFinite(lastIndex)) {
      current = lastIndex;
    }
    setActiveIndex((previous) => (previous === current ? previous : current));
  };

  /** Coalesces a burst of scroll events into one frame of row detection. */
  const handleDiffScroll = () => {
    if (typeof window.requestAnimationFrame !== "function") {
      syncActiveFromScroll();
      return;
    }
    if (scrollFrameRef.current !== null) {
      return;
    }
    scrollFrameRef.current = window.requestAnimationFrame(() => {
      scrollFrameRef.current = null;
      syncActiveFromScroll();
    });
  };

  const reportFailure = (message: string) => {
    onError?.(message);
  };

  const runCommand = async (command: RpcRecord): Promise<unknown> => {
    if (!onCommand) {
      return null;
    }
    try {
      return await onCommand(command);
    } catch (error) {
      reportFailure(describeError(error));
      return null;
    }
  };

  const handleWorkspaceResult = (result: unknown, offerForce = true) => {
    const failure = commandFailure(result, t);
    if (!failure) {
      return;
    }
    if (offerForce && failure.code === "DirtyWorktree") {
      setForceClean(true);
      return;
    }
    reportFailure(failure.message);
  };

  const mergeWorkspace = () => {
    void runCommand({
      method: "workspace_merge",
      project_id: projectId,
      workspace_id: workspace.workspace_id,
      merge_target_branch: workspace.base_branch ?? null,
    }).then((result) => handleWorkspaceResult(result));
  };

  const finishWorkspace = () => {
    void runCommand({
      method: "workspace_finish",
      project_id: projectId,
      workspace_id: workspace.workspace_id,
    }).then((result) => handleWorkspaceResult(result, false));
  };

  const cleanWorkspace = (force: boolean) => {
    void runCommand({
      method: "workspace_clean",
      project_id: projectId,
      workspace_id: workspace.workspace_id,
      force,
    }).then((result) => handleWorkspaceResult(result, !force));
  };

  const reopenWorkspace = () => {
    void runCommand({
      method: "workspace_reopen",
      project_id: projectId,
      workspace_id: workspace.workspace_id,
    }).then((result) => handleWorkspaceResult(result, false));
  };

  const forceCleanWorkspace = () => {
    setForceClean(false);
    cleanWorkspace(true);
  };

  /**
   * Restores the turn that owns the visible checkpoint, falling back to the
   * thread's latest live turn. A files-and-conversation restore names that
   * turn's own checkpoint (or the selected historical one), while a
   * conversation-only restore must carry no checkpoint id at all.
   */
  const restoreCommand = (mode: RestoreMode): RpcRecord => {
    const turns =
      client.store?.getState().hosts[hostId]?.turnsByThread[threadId] ?? [];
    const target =
      turns.find(
        (turn) =>
          effectiveCheckpointId !== null &&
          turn.checkpoint_id === effectiveCheckpointId,
      ) ??
      [...turns].reverse().find((turn) => turn.rolled_back_at == null) ??
      turns[turns.length - 1];
    return {
      method: "checkpoint_restore",
      thread_id: threadId,
      target_turn_id: target?.turn_id ?? threadId,
      restore_mode: mode,
      checkpoint_id:
        mode === "files_and_conversation"
          ? (target?.checkpoint_id ?? effectiveCheckpointId)
          : null,
      confirm_skipped_files: false,
    };
  };

  const requestRestore = (mode: RestoreMode) => {
    void (async () => {
      const command = restoreCommand(mode);
      const result = await runCommand(command);
      if (result === null) {
        return;
      }
      const failure = commandFailure(result, t);
      if (failure) {
        reportFailure(failure.message);
        return;
      }
      const payload = asRecord(asRecord(result)?.data) ?? asRecord(result);
      if (payload?.confirmation_required !== true) {
        return;
      }
      const affected = Array.isArray(payload.affected_skipped_files)
        ? payload.affected_skipped_files.filter(
            (path): path is string => typeof path === "string",
          )
        : [];
      setSkippedRestore({
        command: { ...command, confirm_skipped_files: true },
        files: affected,
      });
    })();
  };

  const confirmSkippedRestore = () => {
    const pending = skippedRestore;
    setSkippedRestore(null);
    if (!pending) {
      return;
    }
    void (async () => {
      const result = await runCommand(pending.command);
      const failure = result === null ? null : commandFailure(result, t);
      if (failure) {
        reportFailure(failure.message);
      }
    })();
  };

  const undoRestore = () => {
    void runCommand({
      method: "checkpoint_undo_restore",
      thread_id: threadId,
    }).then((result) => {
      const failure = commandFailure(result, t);
      if (failure) {
        reportFailure(failure.message);
      }
    });
  };

  const parseNoteResult = (result: unknown): ReviewNote | null => {
    const failure = commandFailure(result, t);
    if (failure) {
      reportFailure(failure.message);
      return null;
    }
    const record = asRecord(result);
    const data =
      record && asRecord(record.data) ? asRecord(record.data) : record;
    const nested = data ? asRecord(data.note) : null;
    const candidate = nested ?? data;
    const parsed = parseReviewNote(candidate ?? result);
    if (!parsed) {
      reportFailure(t("The host returned an invalid review note."));
      return null;
    }
    return parsed;
  };

  const createReviewNote = async (text: string): Promise<boolean> => {
    if (!noteSelection) {
      return false;
    }
    const selection = noteSelection;
    setBusyNoteId("new");
    const result = await runCommand({
      method: "review_note_create",
      workspace_id: workspace.workspace_id,
      path: selection.filePath,
      side: selection.side,
      start_line: selection.startLine,
      end_line: selection.endLine,
      snippet: selection.snippet,
      body: text,
    });
    setBusyNoteId(null);
    const note = parseNoteResult(result);
    if (!note) {
      return false;
    }
    setReviewNotes((current) => [
      ...current.filter((entry) => entry.note_id !== note.note_id),
      note,
    ]);
    setNoteSelection(null);
    setReviewNotice(t("Review note added."));
    return true;
  };

  const updateReviewNote = async (
    noteId: string,
    patch: Record<string, unknown>,
  ): Promise<ReviewNote | null> => {
    setBusyNoteId(noteId);
    const result = await runCommand({
      method: "review_note_update",
      note_id: noteId,
      ...patch,
    });
    setBusyNoteId(null);
    const updated = parseNoteResult(result);
    if (!updated) {
      return null;
    }
    setReviewNotes((current) =>
      current.map((entry) =>
        entry.note_id === updated.note_id ? updated : entry,
      ),
    );
    return updated;
  };

  const resolveReviewNote = (note: ReviewNoteDisplay) => {
    void updateReviewNote(note.note_id, { status: "resolved" });
  };

  const reopenReviewNote = (note: ReviewNoteDisplay) => {
    void updateReviewNote(note.note_id, { status: "open" });
  };

  const deleteReviewNote = async (note: ReviewNoteDisplay) => {
    setBusyNoteId(note.note_id);
    const result = await runCommand({
      method: "review_note_delete",
      note_id: note.note_id,
    });
    setBusyNoteId(null);
    const failure = commandFailure(result, t);
    if (failure) {
      reportFailure(failure.message);
      return;
    }
    setReviewNotes((current) =>
      current.filter((entry) => entry.note_id !== note.note_id),
    );
  };

  const relocateReviewNote = (note: ReviewNoteDisplay) => {
    const file = files.find((row) => row.file.path === note.path)?.file;
    if (!file) {
      reportFailure(t("The file for this note is no longer in the diff."));
      return;
    }
    const numbers = [...linesForSide(file, note.side).keys()];
    if (numbers.length === 0) {
      reportFailure(t("No lines remain on this side of the diff."));
      return;
    }
    const target = numbers.reduce((best, candidate) =>
      Math.abs(candidate - note.start_line) < Math.abs(best - note.start_line)
        ? candidate
        : best,
    );
    const snippet = collectSnippet(file, note.side, target, target) ?? "";
    void updateReviewNote(note.note_id, {
      start_line: target,
      end_line: target,
      snippet,
    });
  };

  const handleSelectLine = (
    filePath: string,
    side: ReviewNoteSide,
    lineNumber: number,
    extend: boolean,
  ) => {
    if (!supportsReviewNotes) {
      reportFailure(t("Review notes are unavailable on this host version."));
      return;
    }
    const file = files.find((row) => row.file.path === filePath)?.file;
    if (!file) {
      return;
    }
    if (
      extend &&
      noteSelection &&
      noteSelection.filePath === filePath &&
      noteSelection.side === side
    ) {
      const startLine = Math.min(noteSelection.startLine, lineNumber);
      const endLine = Math.max(noteSelection.endLine, lineNumber);
      const snippet = collectSnippet(file, side, startLine, endLine);
      if (snippet === null) {
        return;
      }
      setNoteSelection({ filePath, side, startLine, endLine, snippet });
      return;
    }
    const snippet = collectSnippet(file, side, lineNumber, lineNumber);
    if (snippet === null) {
      return;
    }
    setNoteSelection({
      filePath,
      side,
      startLine: lineNumber,
      endLine: lineNumber,
      snippet,
    });
  };

  const openReviewSendDialog = () => {
    const prompt = buildReviewPrompt(reviewNotesDisplay);
    if (!prompt) {
      return;
    }
    setReviewPromptDraft(prompt);
    setReviewSendOpen(true);
  };

  const insertReviewPrompt = () => {
    const prompt = reviewPromptDraft.trim();
    if (!prompt) {
      return;
    }
    requestComposerInsert(threadId, prompt);
    setReviewSendOpen(false);
    setReviewNotice(
      t(
        "Review notes were inserted into the composer. Review and send them when ready.",
      ),
    );
  };

  const reviewRender: ReviewRenderContext = {
    readOnly: !supportsReviewNotes,
    selection: noteSelection,
    notesByAnchor,
    busyNoteId,
    onSelectLine: handleSelectLine,
    onResolve: resolveReviewNote,
    onReopen: reopenReviewNote,
    onDelete: (note) => void deleteReviewNote(note),
    onRelocate: relocateReviewNote,
    onSaveNote: createReviewNote,
    onCancelEdit: () => setNoteSelection(null),
  };

  const fileRestoreAvailable =
    workspaceExclusive &&
    workspace.kind === "worktree" &&
    workspace.status === "active";
  const canManageWorktree =
    workspace.kind === "worktree" && workspace.status === "active";
  const reopenAvailable =
    workspace.kind === "worktree" &&
    workspace.status === "cleaned" &&
    descriptor?.capabilities.supports_workspace_reopen === true;

  const totalFiles = bundle?.totalFiles ?? railFiles.length;
  const totalAdditions =
    bundle?.totalAdditions ??
    railFiles.reduce((sum, file) => sum + file.additions, 0);
  const totalDeletions =
    bundle?.totalDeletions ??
    railFiles.reduce((sum, file) => sum + file.deletions, 0);
  const allCollapsed =
    railFiles.length > 0 && railFiles.every((file) => collapsed.has(file.path));
  const toggleCollapsed = (path: string) => {
    setCollapsed((current) => {
      const next = new Set(current);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
      }
      return next;
    });
  };
  const collapseAll = () => {
    setCollapsed(new Set(railFiles.map((file) => file.path)));
  };
  const expandAll = () => {
    setCollapsed(new Set());
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex flex-wrap items-center gap-2 border-b border-border bg-surface px-3 py-1.5">
        <span className="text-xs font-semibold text-foreground">
          {t("Files changed")}
        </span>
        <span className="inline-flex items-center gap-2 rounded-full border border-border bg-surface-muted px-2 py-0.5 text-[11px] text-muted-foreground">
          <span>{fileCountLabel(totalFiles, t)}</span>
          <span className="flex items-center gap-1 font-mono tabular-nums">
            <span className="text-success">+{totalAdditions}</span>
            <span className="text-danger">−{totalDeletions}</span>
          </span>
        </span>
        {supportsReviewNotes ? (
          <span
            data-testid="review-notes-open-count"
            className="inline-flex items-center gap-1 rounded-full border border-border bg-surface-muted px-2 py-0.5 text-[11px] text-muted-foreground"
          >
            {t("{count} review notes open", { count: openReviewNotes.length })}
          </span>
        ) : null}
        <div className="ml-auto flex flex-wrap items-center gap-1">
          {supportsReviewNotes ? (
            <Button
              size="sm"
              variant="ghost"
              data-testid="review-notes-send"
              disabled={openReviewNotes.length === 0 || noteSelection !== null}
              onClick={openReviewSendDialog}
            >
              {openReviewNotes.length > 0
                ? t("Send review notes ({count})", {
                    count: openReviewNotes.length,
                  })
                : t("Send review notes")}
            </Button>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            disabled={railFiles.length === 0 || allCollapsed}
            onClick={collapseAll}
          >
            {t("Collapse all")}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            disabled={collapsed.size === 0}
            onClick={expandAll}
          >
            {t("Expand all")}
          </Button>
          <fieldset
            aria-label={t("Diff view")}
            className="m-0 inline-flex min-w-0 items-center gap-0.5 rounded-md border border-border bg-surface-muted p-0"
          >
            <button
              type="button"
              aria-pressed={view === "unified"}
              onClick={() => onViewChange("unified")}
              className={cn(
                "rounded px-2 py-0.5 text-xs transition-colors",
                view === "unified"
                  ? "bg-surface-raised text-foreground shadow-xs"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              {t("Unified")}
            </button>
            <button
              type="button"
              aria-pressed={view === "split"}
              onClick={() => onViewChange("split")}
              className={cn(
                "rounded px-2 py-0.5 text-xs transition-colors",
                view === "split"
                  ? "bg-surface-raised text-foreground shadow-xs"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              {t("Split")}
            </button>
          </fieldset>
          {checkpoints.length > 0 ? (
            <label className="flex items-center gap-1 text-xs text-muted-foreground">
              {t("Checkpoint")}
              <select
                aria-label={t("Checkpoint")}
                className="rounded-md border border-border bg-surface px-1 py-0.5 text-xs text-foreground"
                value={effectiveCheckpointId ?? ""}
                onChange={(event) =>
                  setSelection({
                    scope: selectionScope,
                    id: event.target.value || null,
                  })
                }
              >
                {live ? <option value="">{t("Live workspace")}</option> : null}
                {checkpoints.map((checkpoint) => (
                  <option
                    key={checkpoint.checkpoint_id}
                    value={checkpoint.checkpoint_id}
                  >
                    {checkpoint.checkpoint_id}
                  </option>
                ))}
              </select>
            </label>
          ) : null}
        </div>
      </div>

      {inactive ? (
        <p className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground">
          {t(
            "This workspace is read-only. Historical checkpoint diffs stay readable.",
          )}
          {workspace.status === "cleaned"
            ? ` ${t("Sending a message reopens its worktree.")}`
            : null}
        </p>
      ) : null}
      {inactive && !effectiveCheckpointId ? (
        <p className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground">
          {t(
            "No checkpoints are available for this read-only workspace, so there is no historical diff to show.",
          )}
        </p>
      ) : null}
      {!gitCheckout ? (
        <p className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground">
          {t(
            "This project is not a Git checkout, so diffs, Merge and Clean are unavailable.",
          )}
        </p>
      ) : null}
      {!supportsDiff ? (
        <p className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground">
          {t("Paginated diffs are unavailable on this host.")}
        </p>
      ) : null}
      {gitUnavailable ? (
        <p className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground">
          {t(
            "Git is unavailable for this workspace, so diff history cannot be loaded.",
          )}
        </p>
      ) : null}
      {note ? (
        <p className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground">
          {t(note)}
        </p>
      ) : null}
      {descriptor !== undefined && !supportsReviewNotes ? (
        <p
          data-testid="review-notes-readonly"
          className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground"
        >
          {t(
            "Review notes are unavailable on this host version. Upgrade the host to annotate diffs.",
          )}
        </p>
      ) : null}
      {reviewNotesStatus === "loading" ? (
        <p className="border-b border-border bg-surface-muted px-3 py-1 text-xs text-muted-foreground">
          {t("Loading review notes…")}
        </p>
      ) : null}
      {reviewNotesStatus === "error" ? (
        <div
          role="alert"
          className="flex items-center gap-2 border-b border-border bg-danger-surface px-3 py-1 text-xs text-danger"
        >
          <span className="min-w-0 flex-1">
            {reviewNotesError ?? t("Review notes could not be loaded.")}
          </span>
          <Button
            size="sm"
            variant="outline"
            onClick={() => setReviewNotesRefresh((value) => value + 1)}
          >
            {t("Retry")}
          </Button>
        </div>
      ) : null}
      {reviewNotice ? (
        <div
          role="status"
          className="flex items-center gap-2 border-b border-border bg-success-surface px-3 py-1 text-xs text-success"
        >
          <span className="min-w-0 flex-1">{reviewNotice}</span>
          <button
            type="button"
            aria-label={t("Dismiss review note notice")}
            onClick={() => setReviewNotice(null)}
            className="rounded px-1 hover:bg-surface-muted"
          >
            ×
          </button>
        </div>
      ) : null}

      <div className="flex flex-wrap items-center gap-1 border-b border-border bg-surface/70 px-3 py-1">
        <Button
          size="sm"
          variant="ghost"
          disabled={!canManageWorktree}
          onClick={mergeWorkspace}
        >
          {t("Merge")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={!canManageWorktree}
          onClick={finishWorkspace}
        >
          {t("Finish")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={!canManageWorktree}
          onClick={() => cleanWorkspace(false)}
        >
          {t("Clean")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={!reopenAvailable}
          onClick={reopenWorkspace}
        >
          {t("Reopen")}
        </Button>
        <span aria-hidden="true" className="mx-1 h-4 w-px bg-border" />
        <Button
          size="sm"
          variant="ghost"
          disabled={!fileRestoreAvailable}
          onClick={() => requestRestore("files_and_conversation")}
        >
          {fileRestoreAvailable ? t("Restore") : t("Restore files")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          onClick={() => requestRestore("conversation_only")}
        >
          {t("Restore conversation only")}
        </Button>
        <Button size="sm" variant="ghost" onClick={undoRestore}>
          {t("Undo")}
        </Button>
      </div>

      <div ref={diffRowRef} className="flex min-h-0 flex-1 overflow-hidden">
        <div
          ref={diffScrollRef}
          data-diff-scroll=""
          onScroll={handleDiffScroll}
          className="chat-code-scroll relative flex min-h-0 min-w-0 flex-1 flex-col gap-2.5 overflow-y-auto bg-surface-muted/25 p-2.5"
        >
          {queriesEnabled && diffQuery.isPending && !bundle ? (
            <p className="text-xs text-muted-foreground">
              {focusPath
                ? t("Opening {path}…", { path: focusPath })
                : t("Loading diff…")}
            </p>
          ) : null}
          {focusMissing ? (
            <p
              role="status"
              className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground"
            >
              {t("{path} is not in the current diff.", {
                path: focusPath,
              })}
            </p>
          ) : null}
          {queriesEnabled && bundle && files.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No changes in this workspace.")}
            </p>
          ) : null}
          {files.map(({ patch, file }, index) => {
            const focused = focusPath === patch.path;
            const summary = summaryByPath.get(patch.path);
            return (
              <div
                key={patch.path}
                data-diff-file-index={index}
                data-active={index === activeIndex ? "true" : undefined}
                ref={focused ? focusRowRef : undefined}
                tabIndex={focused ? -1 : undefined}
                aria-current={focused ? "true" : undefined}
                className="scroll-mt-2 outline-none"
              >
                <FileSection
                  path={patch.path}
                  language={languageFor(patch.path)}
                  additionCount={summary?.additions ?? 0}
                  deletionCount={summary?.deletions ?? 0}
                  hunks={file.hunks}
                  view={view}
                  collapsed={collapsed.has(patch.path)}
                  onToggle={() => toggleCollapsed(patch.path)}
                  review={reviewRender}
                />
              </div>
            );
          })}
          {detachedNotes.length > 0 ? (
            <div className="rounded-md border border-border bg-surface">
              <div className="border-b border-border px-2 py-1 text-xs font-medium text-muted-foreground">
                {t("Review notes on files no longer in the diff")}
              </div>
              <div className="py-1.5">
                {detachedNotes.map((note) => (
                  <ReviewNoteCard
                    key={note.note_id}
                    note={note}
                    busy={busyNoteId === note.note_id}
                    readOnly={!supportsReviewNotes}
                    onResolve={resolveReviewNote}
                    onReopen={reopenReviewNote}
                    onDelete={(entry) => void deleteReviewNote(entry)}
                    onRelocate={relocateReviewNote}
                  />
                ))}
              </div>
            </div>
          ) : null}
        </div>
        <hr
          tabIndex={0}
          aria-orientation="vertical"
          aria-label={t("Resize Agent Edit Files")}
          className="m-0 w-1.5 shrink-0 cursor-col-resize border-y-0 border-r-0 border-l border-border bg-transparent p-0 transition-colors hover:border-accent focus-visible:border-accent focus-visible:outline-none"
          onPointerDown={handleRailPointerDown}
          onPointerMove={handleRailPointerMove}
          onPointerUp={handleRailPointerUp}
          onPointerCancel={handleRailPointerUp}
          onDoubleClick={() => persistRailWidth(null)}
          onKeyDown={handleRailKeyDown}
        />
        <AgentFilesRail
          files={railFiles}
          activeIndex={activeIndex}
          loading={Boolean(queriesEnabled && diffQuery.isPending && !bundle)}
          onSelect={selectRailFile}
          totalFiles={bundle?.totalFiles}
          totalAdditions={bundle?.totalAdditions}
          totalDeletions={bundle?.totalDeletions}
          style={{
            width: railWidth ?? RAIL_DEFAULT_WIDTH,
            minWidth: RAIL_MIN_WIDTH,
            maxWidth: "60%",
          }}
        />
      </div>

      <Dialog
        open={forceClean}
        onOpenChange={(open) => {
          if (!open) {
            setForceClean(false);
          }
        }}
        title={t("Force clean workspace")}
        description={t(
          "The worktree has changes that a normal clean refuses to discard. Forcing the clean removes those changes permanently.",
        )}
      >
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => setForceClean(false)}>
            {t("Cancel")}
          </Button>
          <Button onClick={forceCleanWorkspace}>{t("Force clean")}</Button>
        </div>
      </Dialog>

      <Dialog
        open={skippedRestore !== null}
        onOpenChange={(open) => {
          if (!open) {
            setSkippedRestore(null);
          }
        }}
        title={t("Confirm skipped files")}
        description={t(
          "Paths skipped during checkpoint capture stay untouched on disk. If a skipped path overlaps the target tree it is overwritten by the restore and cannot be undone.",
        )}
      >
        <ul className="max-h-40 list-inside list-disc overflow-y-auto font-mono text-xs text-foreground">
          {(skippedRestore?.files ?? []).map((path) => (
            <li key={path}>{path}</li>
          ))}
        </ul>
        <div className="mt-2 flex justify-end gap-2">
          <Button variant="outline" onClick={() => setSkippedRestore(null)}>
            {t("Cancel")}
          </Button>
          <Button onClick={confirmSkippedRestore}>
            {t("Confirm restore")}
          </Button>
        </div>
      </Dialog>

      <Dialog
        open={reviewSendOpen}
        onOpenChange={setReviewSendOpen}
        title={t("Send review notes to agent")}
        description={t(
          "Unresolved review notes are grouped by file and inserted into the composer for you to edit before sending.",
        )}
      >
        <textarea
          aria-label={t("Review prompt")}
          rows={12}
          value={reviewPromptDraft}
          onChange={(event) => setReviewPromptDraft(event.target.value)}
          className="w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 font-mono text-xs text-foreground outline-none focus-visible:border-accent"
        />
        <div className="mt-2 flex justify-end gap-2">
          <Button variant="outline" onClick={() => setReviewSendOpen(false)}>
            {t("Cancel")}
          </Button>
          <Button
            disabled={!reviewPromptDraft.trim()}
            onClick={insertReviewPrompt}
          >
            {t("Insert into composer")}
          </Button>
        </div>
      </Dialog>
    </div>
  );
}
