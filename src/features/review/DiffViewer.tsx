import {
  type BraidStoreApi,
  type DiffQueryParams,
  diffKeys,
} from "@braid/client-runtime";
import type {
  CheckpointRecord,
  PaginatedDiffResponse,
  PtySessionInfo,
  QuickActionsResponse,
  Workspace,
} from "@braid/protocol-ts";
import { parsePatchFiles } from "@pierre/diffs";
import { useQuery } from "@tanstack/react-query";
import {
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
        <div className="overflow-x-auto">
          <SplitFile file={file} tokens={tokens} />
        </div>
      ) : (
        <div className="overflow-x-auto">
          <UnifiedFile file={file} tokens={tokens} />
        </div>
      )}
    </section>
  );
}

type RpcRecord = Record<string, unknown>;
type RestoreMode = "files_and_conversation" | "conversation_only";

function asRecord(value: unknown): RpcRecord | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as RpcRecord)
    : null;
}

/** Human-readable text of a rejected command or query. */
function errorMessageOf(error: unknown): string {
  if (error instanceof Error && error.message) {
    return error.message;
  }
  const message = asRecord(error)?.message;
  return typeof message === "string" && message.length > 0
    ? message
    : String(error);
}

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
  return { code, message: message ?? code ?? "The host rejected the command." };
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
  /** Announces a failed diff request or command to the drawer banner. */
  onError?: (message: string) => void;
};

type PagingState = {
  scope: string;
  cursor: string | null;
  history: (string | null)[];
  note: string | null;
};

type PendingSkippedRestore = {
  command: RpcRecord;
  files: string[];
};

/**
 * Paginated workspace diff. Pierre parses each unified patch and Shiki (in a
 * worker) tokenizes it, while a failed worker degrades to plain monospace
 * lines. Pages live in the shared query cache keyed by workspace, checkpoint
 * and cursor, so two surfaces showing the same page share one request. An
 * inactive workspace waits for its checkpoints and then reads a historical
 * checkpoint diff instead of asking the host for a live one; only an active,
 * isolated worktree enables file restore, merge and clean.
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
  onError,
}: DiffViewerProps) {
  const [selection, setSelection] = useState<{
    scope: string;
    id: string | null;
  }>(() => ({
    scope: `${workspace.workspace_id}|${checkpointId ?? ""}`,
    id: null,
  }));
  const [pagingState, setPagingState] = useState<PagingState>(() => ({
    scope: "",
    cursor: null,
    history: [],
    note: null,
  }));
  const [forceClean, setForceClean] = useState(false);
  const [skippedRestore, setSkippedRestore] =
    useState<PendingSkippedRestore | null>(null);
  const focusRowRef = useRef<HTMLDivElement | null>(null);

  const hostId = client.hostId ?? "";
  const store = client.store;
  // HttpClient.getDiff reads its own baseUrl, token and fetch implementation
  // through `this`, so the optional method must stay bound to its receiver.
  const getDiff = client.http.getDiff?.bind(client.http);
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
  const paging: PagingState =
    pagingState.scope === scopeKey
      ? pagingState
      : { scope: scopeKey, cursor: null, history: [], note: null };
  const updatePaging = (patch: Partial<Omit<PagingState, "scope">>) => {
    const base =
      pagingState.scope === scopeKey
        ? pagingState
        : { scope: scopeKey, cursor: null, history: [], note: null };
    setPagingState({ ...base, ...patch });
  };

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
  if (paging.cursor) {
    diffParams.cursor = paging.cursor;
  }
  const diffDescriptor = diffKeys.list(
    hostId,
    projectId,
    workspace.workspace_id,
    diffParams,
  );
  const diffQuery = useQuery({
    queryKey: diffDescriptor.queryKey,
    queryFn: () =>
      getDiff
        ? getDiff(projectId, diffParams)
        : Promise.reject(new Error("This host does not expose diffs.")),
    enabled: queriesEnabled,
  });

  const diffFailure = commandFailure(diffQuery.error);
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
    const failure = commandFailure(error);
    if (failure?.code === "GitUnavailable") {
      return;
    }
    onError?.(failure?.message ?? errorMessageOf(error));
  }, [diffQuery.error, onError]);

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
    setPagingState((current) => {
      const base =
        current.scope === scopeKey
          ? current
          : { scope: scopeKey, cursor: null, history: [], note: null };
      return {
        ...base,
        note: "Workspace files changed. The diff was refreshed.",
      };
    });
    void diffQuery.refetch();
  }, [fileChangeVersion, queriesEnabled, scopeKey, diffQuery.refetch]);

  const page = queriesEnabled ? (diffQuery.data ?? null) : null;
  const files = useMemo(
    () =>
      (page?.patches ?? []).map((patch) => ({
        patch,
        file: toDiffFile(patch.path, patch.patch),
      })),
    [page],
  );
  const focusPresent =
    focusPath !== null &&
    (page?.files ?? []).some((file) => file.path === focusPath);
  // A requested path absent from the loaded page gets an explicit notice
  // instead of an unexplained empty drawer.
  const focusMissing =
    focusPath !== null &&
    page !== null &&
    !focusPresent &&
    !diffQuery.isPending;

  useEffect(() => {
    const node = focusRowRef.current;
    if (!focusPath || !node) {
      return;
    }
    if (typeof node.scrollIntoView === "function") {
      node.scrollIntoView({ block: "nearest" });
    }
    node.focus({ preventScroll: true });
  }, [focusPath, files]);

  const advance = (next: string | null) => {
    updatePaging({ history: [...paging.history, paging.cursor], cursor: next });
  };
  const goBack = () => {
    const previous = paging.history[paging.history.length - 1] ?? null;
    updatePaging({ history: paging.history.slice(0, -1), cursor: previous });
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
      reportFailure(errorMessageOf(error));
      return null;
    }
  };

  const handleWorkspaceResult = (result: unknown, offerForce = true) => {
    const failure = commandFailure(result);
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

  const cleanWorkspace = (force: boolean) => {
    void runCommand({
      method: "workspace_clean",
      project_id: projectId,
      workspace_id: workspace.workspace_id,
      force,
    }).then((result) => handleWorkspaceResult(result, !force));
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
      const failure = commandFailure(result);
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
      const failure = result === null ? null : commandFailure(result);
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
      const failure = commandFailure(result);
      if (failure) {
        reportFailure(failure.message);
      }
    });
  };

  const fileRestoreAvailable =
    workspaceExclusive &&
    workspace.kind === "worktree" &&
    workspace.status === "active";
  const canManageWorktree =
    workspace.kind === "worktree" && workspace.status === "active";

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2 p-2">
      <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-surface px-2 py-1.5">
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
        {checkpoints.length > 0 ? (
          <label className="flex items-center gap-1 text-xs text-muted-foreground">
            Checkpoint
            <select
              aria-label="Checkpoint"
              className="rounded-md border border-border bg-surface px-1 py-0.5 text-xs text-foreground"
              value={effectiveCheckpointId ?? ""}
              onChange={(event) =>
                setSelection({
                  scope: selectionScope,
                  id: event.target.value || null,
                })
              }
            >
              {live ? <option value="">Live workspace</option> : null}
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
        <div className="ml-auto flex items-center gap-1">
          <Button
            size="sm"
            variant="outline"
            disabled={paging.history.length === 0}
            onClick={goBack}
          >
            Previous page
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={!queriesEnabled || !page?.has_more}
            onClick={() => advance(page?.next_cursor ?? null)}
          >
            Next page
          </Button>
        </div>
      </div>

      {inactive ? (
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          This workspace is read-only. Historical checkpoint diffs stay
          readable.
        </p>
      ) : null}
      {inactive && !effectiveCheckpointId ? (
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          No checkpoints are available for this read-only workspace, so there is
          no historical diff to show.
        </p>
      ) : null}
      {!gitCheckout ? (
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          This project is not a Git checkout, so diffs, Merge and Clean are
          unavailable.
        </p>
      ) : null}
      {!supportsDiff ? (
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          Paginated diffs are unavailable on this host.
        </p>
      ) : null}
      {gitUnavailable ? (
        <p className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          Git is unavailable for this workspace, so diff history cannot be
          loaded.
        </p>
      ) : null}
      {paging.note ? (
        <p className="text-xs text-muted-foreground">{paging.note}</p>
      ) : null}

      <div className="flex flex-wrap items-center gap-1 rounded-lg border border-border bg-surface px-2 py-1.5">
        <Button
          size="sm"
          variant="outline"
          disabled={!canManageWorktree}
          onClick={mergeWorkspace}
        >
          Merge
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={!canManageWorktree}
          onClick={() => cleanWorkspace(false)}
        >
          Clean
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={!fileRestoreAvailable}
          onClick={() => requestRestore("files_and_conversation")}
        >
          {fileRestoreAvailable ? "Restore" : "Restore files"}
        </Button>
        <Button
          size="sm"
          variant="outline"
          onClick={() => requestRestore("conversation_only")}
        >
          Restore conversation only
        </Button>
        <Button size="sm" variant="outline" onClick={undoRestore}>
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
              title={file.path}
              onClick={() => {
                const element = document.getElementById(`diff-file-${index}`);
                element?.scrollIntoView({ block: "nearest" });
              }}
            >
              {file.path.split("/").pop() ?? file.path}
            </Button>
          ))}
        </nav>
      ) : null}

      <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto">
        {queriesEnabled && diffQuery.isPending && !page ? (
          <p className="text-xs text-muted-foreground">
            {focusPath ? `Opening ${focusPath}…` : "Loading diff…"}
          </p>
        ) : null}
        {focusMissing ? (
          <p
            role="status"
            className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground"
          >
            {focusPath} is not in the current diff.
          </p>
        ) : null}
        {queriesEnabled && page && files.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            No changes in this workspace.
          </p>
        ) : null}
        {files.map(({ patch, file }, index) => {
          const focused = focusPath === patch.path;
          return (
            <div
              key={patch.path}
              id={`diff-file-${index}`}
              ref={focused ? focusRowRef : undefined}
              tabIndex={focused ? -1 : undefined}
              aria-current={focused ? "true" : undefined}
              className="scroll-mt-2 outline-none"
            >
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
          );
        })}
        {page?.has_more ? (
          <p className="text-xs text-muted-foreground">
            More files are available on the next page.
          </p>
        ) : null}
      </div>

      <Dialog
        open={forceClean}
        onOpenChange={(open) => {
          if (!open) {
            setForceClean(false);
          }
        }}
        title="Force clean workspace"
        description="The worktree has changes that a normal clean refuses to discard. Forcing the clean removes those changes permanently."
      >
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => setForceClean(false)}>
            Cancel
          </Button>
          <Button onClick={forceCleanWorkspace}>Force clean</Button>
        </div>
      </Dialog>

      <Dialog
        open={skippedRestore !== null}
        onOpenChange={(open) => {
          if (!open) {
            setSkippedRestore(null);
          }
        }}
        title="Confirm skipped files"
        description="Paths skipped during checkpoint capture stay untouched on disk. If a skipped path overlaps the target tree it is overwritten by the restore and cannot be undone."
      >
        <ul className="max-h-40 list-inside list-disc overflow-y-auto font-mono text-xs text-foreground">
          {(skippedRestore?.files ?? []).map((path) => (
            <li key={path}>{path}</li>
          ))}
        </ul>
        <div className="mt-2 flex justify-end gap-2">
          <Button variant="outline" onClick={() => setSkippedRestore(null)}>
            Cancel
          </Button>
          <Button onClick={confirmSkippedRestore}>Confirm restore</Button>
        </div>
      </Dialog>
    </div>
  );
}
