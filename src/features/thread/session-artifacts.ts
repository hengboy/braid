import type {
  SubagentSummary,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";

/** One newly created, out-of-workspace document the conversation wrote. */
export type SessionArtifact = {
  /** Absolute path of the newly created document. */
  path: string;
  /** Epoch milliseconds of the create write; the newest-first sort key. */
  updatedAt: number;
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

/** True when the path's basename carries an eligible document extension. */
function isDocument(path: string): boolean {
  const name = path.slice(path.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) {
    return false;
  }
  return DOCUMENT_EXTENSIONS.has(name.slice(dot + 1).toLowerCase());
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
 * The absolute path of one newly written document outside the session working
 * directory, or `null` when it is inside the project, not a document, or not
 * resolvable.
 */
function artifactPath(
  rawPath: string,
  sessionRoot?: string | null,
): string | null {
  const root = sessionRoot?.trim() ? normalizeAbsolute(sessionRoot) : null;
  if (!root) {
    return null;
  }
  const path = resolveAbsolute(rawPath, root);
  if (!path || isInsideRoot(path, root) || !isDocument(path)) {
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
): void {
  const existing = into.get(path);
  if (!existing || updatedAt > existing.updatedAt) {
    into.set(path, { path, updatedAt });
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
        const path = artifactPath(
          file.path.trim() || createdFromOutput || "",
          sessionRoot,
        );
        if (path) {
          recordArtifact(into, path, updatedAt);
        }
      }
      continue;
    }
    if (createdFromOutput) {
      const path = artifactPath(createdFromOutput, sessionRoot);
      if (path) {
        recordArtifact(into, path, updatedAt);
      }
    }
  }
}

/**
 * The documents the selected conversation newly created outside its working
 * directory, newest first, whether they came from a persisted turn or the live
 * hot buffer.
 *
 * Only completed `file_change` tools that created a new file count, and only
 * for turns the timeline still shows; a path keeps its latest create write, so
 * re-editing one file does not list it twice and editing an existing file never
 * lists it. The live turn is folded in because it is not persisted yet, and its
 * tools carry no owning turn, so a tool with no timestamps sorts last. Files
 * inside the session working directory and non-document files are omitted.
 */
export function latestSessionArtifacts(
  turns: readonly Turn[],
  hot?: Pick<TurnHotSnapshot, "active_tools"> | null,
  sessionRoot?: string | null,
  subagents?: readonly SubagentSummary[],
): SessionArtifact[] {
  const byPath = new Map<string, SessionArtifact>();
  if (hot) {
    collectArtifacts(hot.active_tools, null, byPath, sessionRoot);
  }
  for (const turn of turns) {
    if (turn.rolled_back_at != null) {
      continue;
    }
    collectArtifacts(turn.tool_calls ?? [], turn, byPath, sessionRoot);
  }
  // A child run's own newly created documents count even when it wrote them through its own tools.
  for (const run of subagents ?? []) {
    const updatedAt = run.finished_at ?? run.started_at;
    for (const file of run.changed_files ?? []) {
      if (file.is_new !== true) {
        continue;
      }
      const path = artifactPath(file.path, sessionRoot);
      if (path) {
        recordArtifact(byPath, path, updatedAt);
      }
    }
  }
  return Array.from(byPath.values()).sort((a, b) => {
    if (a.updatedAt !== b.updatedAt) {
      return b.updatedAt - a.updatedAt;
    }
    if (a.path !== b.path) {
      return a.path < b.path ? -1 : 1;
    }
    return 0;
  });
}
