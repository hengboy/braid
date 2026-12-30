import type {
  AgentTeamWorkerSummary,
  SubagentSummary,
  ThreadArtifact,
  ThreadArtifactKind,
  ThreadArtifactSource,
  ToolFileChange,
  Turn,
} from "@braid/protocol-ts";
import { splitCompletionReport } from "@/components/agentic/completion-report";
import { parseMarkdownDocument } from "@/components/agentic/markdown-document";
import {
  buildSessionChangedFilesIndex,
  turnHasImplementationChanges,
} from "./session-changes";

/**
 * One artifact row shown in the Session Context panel.
 *
 * Only persisted `ThreadArtifact` rows backed by a Markdown document card
 * (`source === "card_document"`) enter the panel list. `path` and `updatedAt`
 * stay the stable display keys and newest-first sort inputs, while persisted
 * rows add their badge kind, handoff pin and origin metadata.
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
    /(^|[_.-])plans?([_.-]|$)/.test(base) ||
    normalized.includes("方案") ||
    normalized.includes("计划")
  ) {
    return "plan";
  }
  if (
    /(^|[/_.-])specs?([/_.-]|$)/.test(normalized) ||
    /(^|[_.-])specs?([_.-]|$)/.test(base) ||
    /(^|[_.-])requirements?([_.-]|$)/.test(base) ||
    normalized.includes("规范") ||
    normalized.includes("需求") ||
    normalized.includes("手册") ||
    normalized.includes("指南") ||
    normalized.includes("设计文档") ||
    normalized.includes("技术文档")
  ) {
    return "spec";
  }
  if (
    /(^|[/_.-])reports?([/_.-]|$)/.test(normalized) ||
    /(^|[_.-])reports?([_.-]|$)/.test(base) ||
    normalized.includes("报告")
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

/** One card-formatted Markdown document extracted from a persisted turn. */
export type CardDocument = {
  turnId: string;
  title: string;
  markdown: string;
  kind: Exclude<ThreadArtifactKind, "unknown">;
  updatedAt: number;
};

/** The last non-empty assistant reply of one persisted turn, if any. */
function finalAssistantReply(turn: Turn): string | null {
  if (turn.items && turn.items.length > 0) {
    for (let index = turn.items.length - 1; index >= 0; index -= 1) {
      const item = turn.items[index];
      if (item?.kind !== "assistant_text") {
        continue;
      }
      const text = item.text ?? "";
      if (text.trim()) {
        return text;
      }
    }
  }
  const fallback = turn.assistant_message ?? "";
  return fallback.trim() ? fallback : null;
}

/**
 * Formal Markdown document cards rendered by the conversation's completed
 * assistant replies. A reply qualifies through `parseMarkdownDocument`, and an
 * implementation turn whose final reply renders as the enhanced structured
 * completion report is excluded exactly as the timeline excludes it. Rolled-back
 * turns never produce a card document.
 */
export function collectCardDocuments(
  turns: readonly Turn[],
  subagents: readonly SubagentSummary[] = [],
): CardDocument[] {
  const index = buildSessionChangedFilesIndex({ turns, subagents });
  const documents: CardDocument[] = [];
  for (const turn of turns) {
    if (turn.rolled_back_at != null) {
      continue;
    }
    const text = finalAssistantReply(turn);
    if (!text) {
      continue;
    }
    if (
      turnHasImplementationChanges(turn, index, subagents) &&
      splitCompletionReport(text).report !== null
    ) {
      continue;
    }
    const model = parseMarkdownDocument(text);
    if (!model) {
      continue;
    }
    documents.push({
      turnId: turn.turn_id,
      title: model.title,
      markdown: model.rawMarkdown,
      kind: classifySessionArtifact(model.title),
      updatedAt: turn.finished_at ?? turn.started_at ?? turn.created_at,
    });
  }
  return documents;
}

/**
 * Panel artifacts from persisted `ThreadArtifact` rows: only rows whose source
 * is `card_document` enter the Session Context document list, sorted pinned
 * first, then newest update, then path. Historical `workspace`,
 * `main_session` and `agent_worker` rows stay out.
 */
export function cardDocumentSessionArtifacts(
  persisted: readonly ThreadArtifact[] = [],
): SessionArtifact[] {
  return persisted
    .filter((artifact) => artifact.source === "card_document")
    .map(fromPersistedArtifact)
    .sort(compareSessionArtifacts);
}

/**
 * Worker-only derived document rows for the Agent Team worker row Pin action.
 * These rows never enter the Session Context document list; the worker row
 * persists one through `thread_artifact_upsert` with source `agent_worker`.
 */
export function latestWorkerArtifacts(
  workers: readonly AgentTeamWorkerSummary[],
  sessionRoot?: string | null,
): SessionArtifact[] {
  const byPath = new Map<string, SessionArtifact>();
  for (const worker of workers) {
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

function fromPersistedArtifact(artifact: ThreadArtifact): SessionArtifact {
  return {
    path: artifact.path || artifact.title,
    updatedAt: Math.max(artifact.updated_at ?? 0, artifact.created_at ?? 0),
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
