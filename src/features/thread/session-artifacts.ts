import type {
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { stripWorkspacePrefix } from "@/components/agentic/tool-diff";

/** One markdown file the conversation wrote, keyed by its workspace-relative path. */
export type SessionArtifact = {
  /** Workspace-relative path, with any workspace root prefix stripped. */
  path: string;
  /** Epoch milliseconds of the last completed write; the newest-first sort key. */
  updatedAt: number;
};

const WINDOWS_PATH = /^(?:[A-Za-z]:[\\/]|\\\\)/;

/**
 * True when a stripped path is still absolute, names a Windows drive or UNC
 * location, or climbs out of the workspace with a `..` segment. Such a file
 * cannot be opened in a workspace file tab.
 */
function escapesWorkspace(path: string): boolean {
  if (path.startsWith("/") || WINDOWS_PATH.test(path)) {
    return true;
  }
  return path.split(/[\\/]/).includes("..");
}

/** True when a workspace-relative path names a markdown file with a basename. */
function isMarkdown(path: string): boolean {
  const lower = path.toLowerCase();
  const suffix = lower.endsWith(".mdx")
    ? ".mdx"
    : lower.endsWith(".md")
      ? ".md"
      : null;
  if (!suffix) {
    return false;
  }
  const base = lower.slice(0, -suffix.length);
  return base.slice(base.lastIndexOf("/") + 1).length > 0;
}

/**
 * The workspace-relative markdown path one `metadata.files` entry names, or
 * `null` when it is empty, outside the workspace, or not markdown.
 */
function artifactPath(
  rawPath: string,
  workspaceRoot?: string | null,
): string | null {
  const path = stripWorkspacePrefix(rawPath, workspaceRoot).trim();
  if (!path || escapesWorkspace(path) || !isMarkdown(path)) {
    return null;
  }
  return path;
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

/**
 * Records every markdown file written by the completed `file_change` tools in
 * `tools`, keeping the greatest write time per path.
 */
function collectArtifacts(
  tools: readonly ToolCallProgress[],
  turn: Turn | null,
  into: Map<string, SessionArtifact>,
  workspaceRoot?: string | null,
): void {
  for (const tool of tools) {
    if (tool.category !== "file_change" || tool.status !== "completed") {
      continue;
    }
    const updatedAt = writeTime(tool, turn);
    for (const file of tool.metadata?.files ?? []) {
      const path = artifactPath(file.path, workspaceRoot);
      if (!path) {
        continue;
      }
      const existing = into.get(path);
      if (!existing || updatedAt > existing.updatedAt) {
        into.set(path, { path, updatedAt });
      }
    }
  }
}

/**
 * The markdown files the selected conversation wrote, newest first, whether
 * they came from a persisted turn or the live hot buffer.
 *
 * Only completed `file_change` tools count, and only for turns the timeline
 * still shows; a path keeps its latest write, so re-editing one file does not
 * list it twice. The live turn is folded in because it is not persisted yet,
 * and its tools carry no owning turn, so a tool with no timestamps sorts last.
 * Paths outside the workspace and non-markdown files are omitted because the
 * Artifacts section opens each entry in a workspace file tab.
 */
export function latestSessionArtifacts(
  turns: readonly Turn[],
  hot?: TurnHotSnapshot | null,
  workspaceRoot?: string | null,
): SessionArtifact[] {
  const byPath = new Map<string, SessionArtifact>();
  if (hot) {
    collectArtifacts(hot.active_tools, null, byPath, workspaceRoot);
  }
  for (const turn of turns) {
    if (turn.rolled_back_at != null) {
      continue;
    }
    collectArtifacts(turn.tool_calls ?? [], turn, byPath, workspaceRoot);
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
