import type { BraidStoreApi, DiffQueryParams } from "@braid/client-runtime";
import type {
  PaginatedDiffResponse,
  PtySessionInfo,
  QuickActionsResponse,
  Workspace,
} from "@braid/protocol-ts";
import { parsePatchFiles } from "@pierre/diffs";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";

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
    listQuickActions?: (
      projectId: string,
      workspaceId?: string,
    ) => Promise<QuickActionsResponse>;
    createPtySession?: (workspaceId: string) => Promise<PtySessionInfo>;
  };
};

export type DiffViewSettings = "unified" | "split";

type HighlightToken = { content: string; color?: string; fontStyle?: number };

type WorkerResponse =
  | { id: number; lines: HighlightToken[][] }
  | { id: number; error: string };

let worker: Worker | null = null;
let workerUnavailable = false;
let nextRequestId = 1;
const pending = new Map<number, (response: WorkerResponse) => void>();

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
      new URL("./diff-highlighter.worker.ts", import.meta.url),
      { type: "module" },
    );
    created.onmessage = (event: MessageEvent<WorkerResponse>) => {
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

const noopSubscribe = () => () => {};

/** Asks the worker for tokens; without an answer the renderer stays plain. */
function useHighlightedLines(
  language: string,
  lines: string[],
): HighlightToken[][] | null {
  const [tokens, setTokens] = useState<HighlightToken[][] | null>(null);
  const key = useMemo(() => lines.join("\n"), [lines]);

  useEffect(() => {
    setTokens(null);
    const activeWorker = getHighlightWorker();
    if (!activeWorker || key.length === 0) {
      return;
    }
    const id = nextRequestId;
    nextRequestId += 1;
    let cancelled = false;
    pending.set(id, (response) => {
      if (cancelled || "error" in response) {
        return;
      }
      setTokens(response.lines);
    });
    try {
      activeWorker.postMessage({ id, language, lines });
    } catch {
      pending.delete(id);
    }
    return () => {
      cancelled = true;
      pending.delete(id);
    };
  }, [key, language, lines]);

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
        ? lineTokens.map((token, index) => (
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
          ))
        : line.text}
    </span>
  );
}

const ROW_TONE: Record<DiffLine["kind"], string> = {
  context: "text-foreground",
  addition: "bg-success-surface text-success",
  deletion: "bg-danger-surface text-danger",
};

function UnifiedFile({
  file,
  tokens,
}: {
  file: DiffFile;
  tokens: HighlightToken[][] | null;
}) {
  return (
    <div className="flex flex-col">
      {file.hunks.map((hunk, hunkIndex) => (
        <div key={`${file.path}-hunk-${hunkIndex}`} className="flex flex-col">
          <div className="bg-surface-muted px-2 font-mono text-xs text-muted-foreground">
            {hunk.header}
          </div>
          {hunk.lines.map((line) => (
            <div
              key={`${file.path}-${line.tokenIndex}`}
              className={cn(
                "flex gap-2 px-2 font-mono text-xs whitespace-pre",
                ROW_TONE[line.kind],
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
            </div>
          ))}
        </div>
      ))}
    </div>
  );
}

function SplitFile({
  file,
  tokens,
}: {
  file: DiffFile;
  tokens: HighlightToken[][] | null;
}) {
  return (
    <div className="flex flex-col">
      {file.hunks.map((hunk, hunkIndex) => (
        <div key={`${file.path}-hunk-${hunkIndex}`} className="flex flex-col">
          <div className="bg-surface-muted px-2 font-mono text-xs text-muted-foreground">
            {hunk.header}
          </div>
          {toSplitRows(hunk.lines).map((row) => {
            const key = `${file.path}-${row.left?.tokenIndex ?? "x"}-${row.right?.tokenIndex ?? "x"}`;
            return (
              <div key={key} className="grid grid-cols-2 gap-px">
                {[row.left, row.right].map((line, side) =>
                  line ? (
                    <div
                      key={`${key}-${side}`}
                      className={cn(
                        "flex gap-2 px-2 font-mono text-xs whitespace-pre",
                        ROW_TONE[line.kind],
                      )}
                    >
                      <span className="w-10 shrink-0 text-right text-muted-foreground">
                        {line.oldNumber ?? line.newNumber ?? ""}
                      </span>
                      <HighlightedLine line={line} tokens={tokens} />
                    </div>
                  ) : (
                    <div key={`${key}-${side}-empty`} className="px-2" />
                  ),
                )}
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
}: {
  path: string;
  language: string;
  additionCount: number;
  deletionCount: number;
  hunks: DiffHunk[];
  view: DiffViewSettings;
}) {
  const lines = useMemo(
    () => hunks.flatMap((hunk) => hunk.lines.map((line) => line.text)),
    [hunks],
  );
  const tokens = useHighlightedLines(language, lines);
  const file: DiffFile = { path, hunks };
  return (
    <section
      aria-label={`Diff for ${path}`}
      className="overflow-hidden rounded-md border border-border"
    >
      <div className="flex items-center gap-2 border-b border-border bg-surface px-2 py-1">
        <span className="truncate font-mono text-xs text-foreground">
          {path}
        </span>
        {additionCount > 0 ? (
          <Badge tone="success">+{additionCount}</Badge>
        ) : null}
        {deletionCount > 0 ? (
          <Badge tone="danger">-{deletionCount}</Badge>
        ) : null}
      </div>
      {view === "split" ? (
        <SplitFile file={file} tokens={tokens} />
      ) : (
        <UnifiedFile file={file} tokens={tokens} />
      )}
    </section>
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
};

type PendingConfirmation = null | "merge" | "clean";

/**
 * Paginated workspace diff. Pierre parses each unified patch and Shiki (in a
 * worker) tokenizes it, while a failed worker degrades to plain monospace
 * lines. The visible page refreshes when the host reports workspace file
 * changes; a cleaned workspace keeps historical checkpoint diffs readable.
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
}: DiffViewerProps) {
  const [page, setPage] = useState<PaginatedDiffResponse | null>(null);
  const [cursor, setCursor] = useState<string | null>(null);
  const [history, setHistory] = useState<(string | null)[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [refreshNote, setRefreshNote] = useState<string | null>(null);
  const [confirmation, setConfirmation] = useState<PendingConfirmation>(null);

  const cleaned = workspace.status === "cleaned";
  const fileRestoreAvailable =
    workspace.kind === "worktree" && workspace.status === "active";

  const store = client.store;
  const hostId = client.hostId ?? "";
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

  const load = useCallback(
    async (nextCursor: string | null) => {
      if (!client.http.getDiff) {
        setError("This host does not expose diffs.");
        setLoading(false);
        return;
      }
      setLoading(true);
      setError(null);
      try {
        const params: DiffQueryParams = {
          workspace_id: workspace.workspace_id,
        };
        if (checkpointId) {
          params.checkpoint_id = checkpointId;
        }
        if (nextCursor) {
          params.cursor = nextCursor;
        }
        const data = await client.http.getDiff(projectId, params);
        setPage(data ?? null);
      } catch {
        setError("Could not load the workspace diff.");
      } finally {
        setLoading(false);
      }
    },
    [client, projectId, workspace.workspace_id, checkpointId],
  );

  useEffect(() => {
    void load(cursor);
  }, [load, cursor]);

  const lastVersion = useRef(fileChangeVersion);
  useEffect(() => {
    if (fileChangeVersion === lastVersion.current) {
      return;
    }
    lastVersion.current = fileChangeVersion;
    setRefreshNote("Workspace files changed. The diff was refreshed.");
    void load(cursor);
  }, [fileChangeVersion, load, cursor]);

  const files = useMemo(
    () =>
      (page?.patches ?? []).map((patch) => ({
        patch,
        file: toDiffFile(patch.path, patch.patch),
      })),
    [page],
  );

  const advance = (next: string | null) => {
    setHistory((current) => [...current, cursor]);
    setCursor(next);
  };

  const goBack = () => {
    const previous = history[history.length - 1] ?? null;
    setHistory((current) => current.slice(0, -1));
    setCursor(previous);
  };

  /**
   * Restores the turn that owns the visible checkpoint, falling back to the
   * thread's latest live turn. A files-and-conversation restore may name only
   * the target turn's own checkpoint, while a conversation-only restore must
   * carry no checkpoint id at all.
   */
  const restore = (mode: "files_and_conversation" | "conversation_only") => {
    if (!onCommand) {
      return;
    }
    const turns =
      client.store?.getState().hosts[hostId]?.turnsByThread[threadId] ?? [];
    const target =
      turns.find(
        (turn) => checkpointId !== null && turn.checkpoint_id === checkpointId,
      ) ??
      [...turns].reverse().find((turn) => turn.rolled_back_at == null) ??
      turns[turns.length - 1];
    void onCommand({
      method: "checkpoint_restore",
      thread_id: threadId,
      target_turn_id: target?.turn_id ?? threadId,
      restore_mode: mode,
      checkpoint_id:
        mode === "files_and_conversation"
          ? (target?.checkpoint_id ?? null)
          : null,
      confirm_skipped_files: false,
    });
  };

  const dispatchConfirmed = () => {
    const action = confirmation;
    setConfirmation(null);
    if (!onCommand) {
      return;
    }
    if (action === "merge") {
      void onCommand({
        method: "workspace_merge",
        project_id: projectId,
        workspace_id: workspace.workspace_id,
        merge_target_branch: workspace.base_branch ?? null,
      });
    }
    if (action === "clean") {
      void onCommand({
        method: "workspace_clean",
        project_id: projectId,
        workspace_id: workspace.workspace_id,
        force: false,
      });
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2 p-2">
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-xs font-semibold text-foreground">
          Files changed
        </span>
        <Button
          size="sm"
          variant={view === "unified" ? "secondary" : "outline"}
          aria-pressed={view === "unified"}
          onClick={() => onViewChange("unified")}
        >
          Unified
        </Button>
        <Button
          size="sm"
          variant={view === "split" ? "secondary" : "outline"}
          aria-pressed={view === "split"}
          onClick={() => onViewChange("split")}
        >
          Split
        </Button>
        <div className="ml-auto flex items-center gap-1">
          <Button
            size="sm"
            variant="outline"
            disabled={history.length === 0}
            onClick={goBack}
          >
            Previous page
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={!page?.has_more}
            onClick={() => advance(page?.next_cursor ?? null)}
          >
            Next page
          </Button>
        </div>
      </div>

      {cleaned ? (
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          This cleaned workspace is read-only. Historical checkpoint diffs stay
          readable.
        </p>
      ) : null}
      {refreshNote ? (
        <p className="text-xs text-muted-foreground">{refreshNote}</p>
      ) : null}

      <div className="flex flex-wrap items-center gap-1">
        <Button
          size="sm"
          variant="outline"
          disabled={cleaned}
          onClick={() => setConfirmation("merge")}
        >
          Merge
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={cleaned}
          onClick={() => setConfirmation("clean")}
        >
          Clean
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={!fileRestoreAvailable}
          onClick={() => restore("files_and_conversation")}
        >
          {fileRestoreAvailable ? "Restore" : "Restore files"}
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={cleaned}
          onClick={() => restore("conversation_only")}
        >
          Restore conversation only
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={cleaned}
          onClick={() =>
            void onCommand?.({
              method: "checkpoint_undo_restore",
              thread_id: threadId,
            })
          }
        >
          Undo
        </Button>
      </div>
      {!fileRestoreAvailable ? (
        <p className="text-xs text-muted-foreground">
          File restore is not available for this workspace; restoring files is
          disabled. Conversation-only restore stays available.
        </p>
      ) : null}

      {page && page.files.length > 0 ? (
        <nav aria-label="Changed files" className="flex flex-wrap gap-1">
          {page.files.map((file, index) => (
            <Button
              key={file.path}
              size="sm"
              variant="ghost"
              aria-label={`Go to ${file.path}`}
              onClick={() => {
                const element = document.getElementById(`diff-file-${index}`);
                element?.scrollIntoView({ block: "nearest" });
              }}
            >
              {index + 1}
            </Button>
          ))}
        </nav>
      ) : null}

      <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto">
        {loading && !page ? (
          <p className="text-xs text-muted-foreground">Loading diff…</p>
        ) : null}
        {error ? <p className="text-xs text-danger">{error}</p> : null}
        {page && files.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            No changes in this workspace.
          </p>
        ) : null}
        {files.map(({ patch, file }, index) => (
          <div key={patch.path} id={`diff-file-${index}`}>
            <FileSection
              path={patch.path}
              language={languageFor(patch.path)}
              additionCount={
                page?.files.find((summary) => summary.path === patch.path)
                  ?.additions ?? 0
              }
              deletionCount={
                page?.files.find((summary) => summary.path === patch.path)
                  ?.deletions ?? 0
              }
              hunks={file.hunks}
              view={view}
            />
          </div>
        ))}
        {page?.has_more ? (
          <p className="text-xs text-muted-foreground">
            More files are available on the next page.
          </p>
        ) : null}
      </div>

      <Dialog
        open={confirmation !== null}
        onOpenChange={(open) => {
          if (!open) {
            setConfirmation(null);
          }
        }}
        title={confirmation === "clean" ? "Clean workspace" : "Merge workspace"}
        description="This changes the repository checkout. Confirm to continue."
      >
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => setConfirmation(null)}>
            Cancel
          </Button>
          <Button onClick={dispatchConfirmed}>Confirm</Button>
        </div>
      </Dialog>
    </div>
  );
}
