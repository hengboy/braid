import type {
  AgentTeamWorkerSummary,
  SubagentSummary,
  ThreadArtifact,
  ThreadArtifactKind,
  ThreadArtifactSource,
  ToolCallProgress,
  ToolFileChange,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";

/**
 * One artifact row shown in the Session Context panel.
 *
 * `path` and `updatedAt` stay the stable display keys for auto-derived
 * documents, while persisted `ThreadArtifact` rows add their badge kind,
 * handoff pin and origin metadata. Persisted rows win when both describe the
 * same path.
 */
export type SessionArtifact = {
  /** Absolute or workspace-relative path of the document. */
  path: string;
  /** Epoch milliseconds of the latest write, the newest-first sort key. */
  updatedAt: number;
  /** Stable row identity; persisted artifact id or `derived:<path>`. */
  id?: string;
  title?: string;
  kind?: ThreadArtifactKind;
  source?: ThreadArtifactSource;
  pinned?: boolean;
  sourceWorkerId?: string | null;
  /** Present when the row came from `proj_thread_artifacts`. */
  artifact?: ThreadArtifact;
  /** True while the row is derived from observed writes only. */
  derived?: boolean;
};

/** Document extensions eligible for the Artifacts list. */
const DOCUMENT_EXTENSIONS = new Set([
  "md",
  "mdx",
  "markdown",
  "txt",
  "text",
  "html",
  "htm",
  "xhtml",
  "pdf",
  "doc",
  "docx",
  "xls",
  "xlsx",
  "ppt",
  "pptx",
  "csv",
  "tsv",
  "rtf",
  "odt",
  "ods",
  "odp",
  "epub",
  "pages",
  "numbers",
  "key",
  "tex",
]);

/** First line some providers print when a write created a brand-new file. */
const CREATED_OUTPUT_PATTERN =
  /(?:^|\n)(?:Created file successfully:|File created successfully at:)\s*([^\n]+?)\s*(?:\n|$)/;

/** Basename of one path. */
export function artifactBaseName(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  const slash = normalized.lastIndexOf("/");
  return slash < 0 ? normalized : normalized.slice(slash + 1);
}

/** Directory prefix of one artifact path. */
export function artifactPathParts(path: string): {
  name: string;
  directory: string;
} {
  const normalized = path.replace(/\\/g, "/");
  const slash = normalized.lastIndexOf("/");
  return slash < 0
    ? { name: normalized, directory: "" }
    : {
        name: normalized.slice(slash + 1),
        directory: normalized.slice(0, slash),
      };
}

/** True when the path's basename carries an eligible document extension. */
export function isDocumentPath(path: string): boolean {
  const name = artifactBaseName(path);
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) {
    return false;
  }
  return DOCUMENT_EXTENSIONS.has(name.slice(dot + 1).toLowerCase());
}

/**
 * Badge kind inferred from a document path or title. Ordinary source files and
 * code edits never reach this classifier because only document paths enter the
 * Artifacts list.
 */
export function classifySessionArtifact(
  pathOrTitle: string,
): Exclude<ThreadArtifactKind, "unknown"> {
  const normalized = pathOrTitle.trim().replace(/\\/g, "/").toLowerCase();
  const base = artifactBaseName(normalized);
  if (
    /(^|[/_.-])plans?([/_.-]|$)/.test(normalized) ||
    /(^|[_.-])plans?([_.-]|$)/.test(base)
  ) {
    return "plan";
  }
  if (
    /(^|[/_.-])specs?([/_.-]|$)/.test(normalized) ||
    /(^|[_.-])specs?([_.-]|$)/.test(base) ||
    /(^|[_.-])requirements?([_.-]|$)/.test(base)
  ) {
    return "spec";
  }
  if (
    /(^|[/_.-])reports?([/_.-]|$)/.test(normalized) ||
    /(^|[_.-])reports?([_.-]|$)/.test(base)
  ) {
    return "report";
  }
  return "doc";
}

/** Human badge label for one artifact kind. */
export function artifactKindLabel(
  kind: ThreadArtifactKind | undefined,
): string {
  switch (kind) {
    case "spec":
      return "Spec";
    case "plan":
      return "Plan";
    case "report":
      return "Report";
    case "doc":
    case "unknown":
    default:
      return "Doc";
  }
}

/** Normalizes one absolute POSIX or drive-letter path, resolving `.` and `..`. */
function normalizeAbsolute(rawPath: string): string | null {
  const trimmed = rawPath.trim().replace(/\\/g, "/");
  if (!trimmed) {
    return null;
  }
  const drive = /^[A-Za-z]:\//.test(trimmed) ? trimmed.slice(0, 2) : null;
  if (!drive && !trimmed.startsWith("/")) {
    return null;
  }
  const prefix = drive ? `${drive}/` : "/";
  const parts: string[] = [];
  for (const part of trimmed.slice(prefix.length).split("/")) {
    if (!part || part === ".") {
      continue;
    }
    if (part === "..") {
      if (parts.length === 0) {
        return null;
      }
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  return `${prefix}${parts.join("/")}`;
}

/** Resolves a raw tool path against the session's working directory. */
function resolveAbsolute(
  rawPath: string,
  sessionRoot: string | null | undefined,
): string | null {
  const trimmed = rawPath.trim().replace(/\\/g, "/");
  if (!trimmed) {
    return null;
  }
  if (trimmed.startsWith("/") || /^[A-Za-z]:\//.test(trimmed)) {
    return normalizeAbsolute(trimmed);
  }
  const root = sessionRoot?.trim();
  if (!root) {
    return null;
  }
  const normalizedRoot = normalizeAbsolute(root);
  if (!normalizedRoot) {
    return null;
  }
  return normalizeAbsolute(
    `${normalizedRoot === "/" ? "" : normalizedRoot}/${trimmed}`,
  );
}

/** True when `path` is the root directory or one of its descendants. */
function isInsideRoot(path: string, root: string): boolean {
  return root === "/"
    ? path.startsWith("/")
    : path === root || path.startsWith(`${root}/`);
}

/**
 * The absolute path of one document, resolving relative paths against the
 * session working directory. Code files, backups and non-documents return
 * `null`, so ordinary workspace edits never pollute Artifacts.
 */
function documentArtifactPath(
  rawPath: string,
  sessionRoot?: string | null,
): string | null {
  if (!sessionRoot?.trim()) {
    return null;
  }
  const path = resolveAbsolute(rawPath, sessionRoot);
  if (!path || !isDocumentPath(path)) {
    return null;
  }
  return path;
}

/** The path a provider names when its completed write created a new file. */
function createdPathFromOutput(tool: ToolCallProgress): string | null {
  const match = tool.output_preview?.match(CREATED_OUTPUT_PATTERN);
  return match?.[1]?.trim() || null;
}

/** The completion time of one tool write, falling back to its owning turn. */
function writeTime(tool: ToolCallProgress, turn: Turn | null): number {
  const toolTime = tool.finished_at ?? tool.started_at;
  if (toolTime != null) {
    return toolTime;
  }
  if (!turn) {
    return 0;
  }
  return turn.finished_at ?? turn.started_at ?? turn.created_at;
}

/** Records one artifact, keeping the greatest write time per path. */
function recordArtifact(
  into: Map<string, SessionArtifact>,
  path: string,
  updatedAt: number,
  meta: {
    source: ThreadArtifactSource;
    sourceWorkerId?: string | null;
    kind?: ThreadArtifactKind;
  } = { source: "workspace" },
): void {
  const existing = into.get(path);
  if (!existing || updatedAt > existing.updatedAt) {
    into.set(path, {
      path,
      updatedAt,
      id: `derived:${path}`,
      title: artifactBaseName(path),
      kind: meta.kind ?? classifySessionArtifact(path),
      source: meta.source,
      pinned: false,
      sourceWorkerId: meta.sourceWorkerId ?? null,
      derived: true,
    });
  }
}

/**
 * Records every document newly created by the completed `file_change` tools in
 * `tools`, keeping the greatest write time per path.
 */
function collectArtifacts(
  tools: readonly ToolCallProgress[],
  turn: Turn | null,
  into: Map<string, SessionArtifact>,
  sessionRoot?: string | null,
  source: ThreadArtifactSource = "main_session",
): void {
  for (const tool of tools) {
    if (tool.category !== "file_change" || tool.status !== "completed") {
      continue;
    }
    const updatedAt = writeTime(tool, turn);
    const createdFromOutput = createdPathFromOutput(tool);
    const files = (tool.metadata?.files ?? []).filter(
      (file) => file.path?.trim().length > 0,
    );
    if (files.length > 0) {
      for (const file of files) {
        const isNew =
          file.is_new === true ||
          (file.is_new == null && createdFromOutput !== null);
        if (!isNew) {
          continue;
        }
        const path = documentArtifactPath(
          file.path.trim() || createdFromOutput || "",
          sessionRoot,
        );
        if (path) {
          recordArtifact(into, path, updatedAt, { source });
        }
      }
      continue;
    }
    if (createdFromOutput) {
      const path = documentArtifactPath(createdFromOutput, sessionRoot);
      if (path) {
        recordArtifact(into, path, updatedAt, { source });
      }
    }
  }
}

/** Records new documents reported as changed files of a child run/worker. */
function collectChangedFileDocuments(
  files: readonly ToolFileChange[] | undefined,
  updatedAt: number,
  into: Map<string, SessionArtifact>,
  sessionRoot: string | null | undefined,
  source: ThreadArtifactSource,
  sourceWorkerId: string | null,
): void {
  for (const file of files ?? []) {
    if (file.is_new !== true) {
      continue;
    }
    const path = documentArtifactPath(file.path, sessionRoot);
    if (path) {
      recordArtifact(into, path, updatedAt, { source, sourceWorkerId });
    }
  }
}

/**
 * The documents the selected conversation newly created, newest first,
 * whether they came from a persisted turn, the live hot buffer, a native
 * subagent run or an Agent Worker. Only completed `file_change` tools and
 * reported `changed_files` that created a new document count; ordinary code
 * edits never enter the list. Workspace documents such as Spec and Plan files
 * are included alongside out-of-workspace documents.
 */
export function latestSessionArtifacts(
  turns: readonly Turn[],
  hot?: Pick<TurnHotSnapshot, "active_tools"> | null,
  sessionRoot?: string | null,
  subagents?: readonly SubagentSummary[],
  workers?: readonly AgentTeamWorkerSummary[],
): SessionArtifact[] {
  const byPath = new Map<string, SessionArtifact>();
  if (hot) {
    collectArtifacts(
      hot.active_tools,
      null,
      byPath,
      sessionRoot,
      "main_session",
    );
  }
  for (const turn of turns) {
    if (turn.rolled_back_at != null) {
      continue;
    }
    collectArtifacts(
      turn.tool_calls ?? [],
      turn,
      byPath,
      sessionRoot,
      "main_session",
    );
  }
  for (const run of subagents ?? []) {
    const updatedAt = run.finished_at ?? run.started_at;
    collectChangedFileDocuments(
      run.changed_files,
      updatedAt,
      byPath,
      sessionRoot,
      "main_session",
      null,
    );
  }
  for (const worker of workers ?? []) {
    const updatedAt =
      worker.finished_at ?? worker.started_at ?? worker.created_at;
    collectChangedFileDocuments(
      worker.changed_files,
      updatedAt,
      byPath,
      sessionRoot,
      "agent_worker",
      worker.worker_id,
    );
  }
  return Array.from(byPath.values()).sort(compareSessionArtifacts);
}

function sameArtifactPath(left: string, right: string): boolean {
  if (left === right) {
    return true;
  }
  const cleanLeft = left.replace(/\\/g, "/").replace(/\/+$/, "");
  const cleanRight = right.replace(/\\/g, "/").replace(/\/+$/, "");
  if (cleanLeft === cleanRight) {
    return true;
  }
  return (
    cleanLeft.endsWith(`/${cleanRight}`) || cleanRight.endsWith(`/${cleanLeft}`)
  );
}

function fromPersistedArtifact(
  artifact: ThreadArtifact,
  derivedPath?: string,
  derivedUpdatedAt?: number,
): SessionArtifact {
  return {
    path: artifact.path || derivedPath || artifact.title,
    updatedAt: Math.max(
      artifact.updated_at ?? 0,
      derivedUpdatedAt ?? 0,
      artifact.created_at ?? 0,
    ),
    id: artifact.artifact_id,
    title: artifact.title.trim() || artifactBaseName(artifact.path),
    kind: artifact.kind,
    source: artifact.source,
    pinned: artifact.pinned === true,
    sourceWorkerId: artifact.source_worker_id ?? null,
    artifact,
    derived: false,
  };
}

/**
 * Merges auto-derived documents with persisted `ThreadArtifact` rows. A
 * persisted row always wins for the same path so its badge, pin and identity
 * survive refreshes; pinned rows sort first, then newest writes.
 */
export function mergeSessionArtifacts(
  derived: readonly SessionArtifact[],
  persisted: readonly ThreadArtifact[] = [],
): SessionArtifact[] {
  const merged: SessionArtifact[] = derived.map((row) => ({
    ...row,
    id: row.id ?? `derived:${row.path}`,
    title: row.title ?? artifactBaseName(row.path),
    kind: row.kind ?? classifySessionArtifact(row.path),
    source: row.source ?? "main_session",
    pinned: row.pinned === true,
    sourceWorkerId: row.sourceWorkerId ?? null,
    derived: row.derived !== false,
  }));
  for (const artifact of persisted) {
    const index = merged.findIndex(
      (row) =>
        row.artifact?.artifact_id === artifact.artifact_id ||
        sameArtifactPath(row.path, artifact.path),
    );
    if (index >= 0) {
      const existing = merged[index];
      merged[index] = fromPersistedArtifact(
        artifact,
        existing.path,
        existing.updatedAt,
      );
    } else {
      merged.push(fromPersistedArtifact(artifact));
    }
  }
  return merged.sort(compareSessionArtifacts);
}

function compareSessionArtifacts(
  left: SessionArtifact,
  right: SessionArtifact,
): number {
  if ((left.pinned === true) !== (right.pinned === true)) {
    return left.pinned === true ? -1 : 1;
  }
  if (left.updatedAt !== right.updatedAt) {
    return right.updatedAt - left.updatedAt;
  }
  if (left.path !== right.path) {
    return left.path < right.path ? -1 : 1;
  }
  return 0;
}

/** Whether two artifact paths refer to the same file. */
export function sameSessionArtifactPath(left: string, right: string): boolean {
  return sameArtifactPath(left, right);
}
