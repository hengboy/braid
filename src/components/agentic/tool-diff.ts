import type { ToolCallProgress } from "@braid/protocol-ts";
import { toolInputObject } from "./tool-input";

export type FileDiffEntry = {
  path: string;
  additions: number;
  deletions: number;
  diff: string;
  isNew: boolean;
  editCount: number;
};

/**
 * Computes a concise unified diff from old/new strings when a provider did not
 * attach pre-formatted diff text on `metadata.files`.
 */
function buildUnifiedDiff(
  path: string,
  oldText: string,
  newText: string,
): { diff: string; additions: number; deletions: number } {
  const oldLines = oldText.replace(/\r\n/g, "\n").split("\n");
  const newLines = newText.replace(/\r\n/g, "\n").split("\n");

  let prefix = 0;
  while (
    prefix < oldLines.length &&
    prefix < newLines.length &&
    oldLines[prefix] === newLines[prefix]
  ) {
    prefix++;
  }

  let oldEnd = oldLines.length - 1;
  let newEnd = newLines.length - 1;
  while (
    oldEnd >= prefix &&
    newEnd >= prefix &&
    oldLines[oldEnd] === newLines[newEnd]
  ) {
    oldEnd--;
    newEnd--;
  }

  const removed = oldLines.slice(prefix, oldEnd + 1);
  const added = newLines.slice(prefix, newEnd + 1);
  const ctxBefore = oldLines.slice(Math.max(0, prefix - 2), prefix);
  const ctxAfter = oldLines.slice(
    oldEnd + 1,
    Math.min(oldLines.length, oldEnd + 3),
  );
  const oldStart = Math.max(1, prefix - ctxBefore.length + 1);
  const newStart = Math.max(1, prefix - ctxBefore.length + 1);
  const oldCount = ctxBefore.length + removed.length + ctxAfter.length;
  const newCount = ctxBefore.length + added.length + ctxAfter.length;

  const lines: string[] = [
    `--- a/${path}`,
    `+++ b/${path}`,
    `@@ -${oldStart},${oldCount} +${newStart},${newCount} @@`,
    ...ctxBefore.map((line) => ` ${line}`),
    ...removed.map((line) => `-${line}`),
    ...added.map((line) => `+${line}`),
    ...ctxAfter.map((line) => ` ${line}`),
  ];

  return {
    diff: lines.slice(0, 120).join("\n"),
    additions: added.length,
    deletions: removed.length,
  };
}

function buildNewFileDiff(
  path: string,
  content: string,
): { diff: string; additions: number } {
  const contentLines = content.replace(/\r\n/g, "\n").split("\n");
  const capped = contentLines.slice(0, 60);
  const lines = [
    "--- /dev/null",
    `+++ b/${path}`,
    `@@ -0,0 +1,${contentLines.length} @@`,
    ...capped.map((line) => `+${line}`),
  ];
  if (contentLines.length > capped.length) {
    lines.push(` ... (+${contentLines.length - capped.length} more lines)`);
  }
  return { diff: lines.join("\n"), additions: contentLines.length };
}

export function stripWorkspacePrefix(
  rawPath: string,
  workspaceRoot?: string | null,
): string {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return trimmed;
  }
  if (workspaceRoot) {
    const root = workspaceRoot.replace(/\/+$/, "");
    if (trimmed.startsWith(`${root}/`)) {
      return trimmed.slice(root.length + 1);
    }
  }
  return trimmed;
}

const WINDOWS_DRIVE = /^[A-Za-z]:[\\/]/;

/**
 * True when a stripped tool path still names a location outside the thread
 * workspace: an absolute path the workspace prefix could not strip, or a
 * relative path whose `..` segments climb past the workspace root.
 */
function escapesWorkspace(path: string): boolean {
  const trimmed = path.trim();
  if (!trimmed) {
    return false;
  }
  if (
    trimmed.startsWith("/") ||
    trimmed.startsWith("\\\\") ||
    WINDOWS_DRIVE.test(trimmed)
  ) {
    return true;
  }
  let depth = 0;
  for (const segment of trimmed.split(/[\\/]/)) {
    if (!segment || segment === ".") {
      continue;
    }
    if (segment === "..") {
      depth -= 1;
      if (depth < 0) {
        return true;
      }
    } else {
      depth += 1;
    }
  }
  return false;
}

function looksLikeFilePath(value: string): boolean {
  const trimmed = value.trim();
  if (!trimmed || /\s/.test(trimmed)) {
    return false;
  }
  return trimmed.includes("/") || /\.[A-Za-z0-9]{1,10}$/.test(trimmed);
}

/**
 * Extracts per-file diff records from one `file_change` tool call, falling back
 * to structured input (`oldString`/`newString`/`content`) when `metadata.files`
 * omits the diff text or path.
 */
export function extractToolFileDiffs(
  tool: ToolCallProgress,
  workspaceRoot?: string | null,
): FileDiffEntry[] {
  const metaFiles = tool.metadata?.files ?? [];
  const inputObj = toolInputObject(tool.input);
  const titleCandidate =
    tool.title?.replace(/^(?:Edit|Write|Create|Delete|Update)\s+/i, "") ?? "";
  const inputPathRaw =
    (typeof inputObj?.path === "string" && inputObj.path) ||
    (typeof inputObj?.file_path === "string" && inputObj.file_path) ||
    (looksLikeFilePath(titleCandidate) ? titleCandidate : "");
  const inputPath = stripWorkspacePrefix(inputPathRaw, workspaceRoot);

  const isWrite = tool.name.toLowerCase() === "write";
  const oldStr =
    typeof inputObj?.oldString === "string"
      ? inputObj.oldString
      : typeof inputObj?.old_string === "string"
        ? inputObj.old_string
        : null;
  const newStr =
    typeof inputObj?.newString === "string"
      ? inputObj.newString
      : typeof inputObj?.new_string === "string"
        ? inputObj.new_string
        : null;
  const contentStr =
    typeof inputObj?.content === "string" ? inputObj.content : null;

  if (metaFiles.length > 0) {
    return metaFiles.map((file) => {
      const path =
        stripWorkspacePrefix(file.path, workspaceRoot) ||
        inputPath ||
        tool.name;
      let additions = file.additions ?? 0;
      let deletions = file.deletions ?? 0;
      let diff = file.diff?.trim() ?? "";

      if (!diff && oldStr !== null && newStr !== null) {
        const built = buildUnifiedDiff(path, oldStr, newStr);
        diff = built.diff;
        if (additions === 0 && deletions === 0) {
          additions = built.additions;
          deletions = built.deletions;
        }
      } else if (!diff && contentStr !== null) {
        const built = buildNewFileDiff(path, contentStr);
        diff = built.diff;
        if (additions === 0) {
          additions = built.additions;
        }
      }

      return {
        path,
        additions,
        deletions,
        diff,
        isNew: isWrite && deletions === 0,
        editCount: 1,
      };
    });
  }

  if (!inputPath && !oldStr && !contentStr) {
    return [];
  }

  const path = inputPath || tool.name;
  if (oldStr !== null && newStr !== null) {
    const built = buildUnifiedDiff(path, oldStr, newStr);
    return [
      {
        path,
        additions: built.additions,
        deletions: built.deletions,
        diff: built.diff,
        isNew: false,
        editCount: 1,
      },
    ];
  }
  if (contentStr !== null) {
    const built = buildNewFileDiff(path, contentStr);
    return [
      {
        path,
        additions: built.additions,
        deletions: 0,
        diff: built.diff,
        isNew: true,
        editCount: 1,
      },
    ];
  }

  return [
    {
      path,
      additions: 0,
      deletions: 0,
      diff: tool.output_preview ?? "",
      isNew: isWrite,
      editCount: 1,
    },
  ];
}

/**
 * Deduplicates and merges all `file_change` tool calls of a turn by path,
 * summing additions/deletions and joining their unified diff hunks. When the
 * workspace root is known, paths outside it (temporary files an agent edited
 * elsewhere) are left out of the summary.
 */
export function aggregateChangedFiles(
  tools: ToolCallProgress[],
  workspaceRoot?: string | null,
): FileDiffEntry[] {
  const byPath = new Map<string, FileDiffEntry>();
  for (const tool of tools) {
    if (tool.category !== "file_change") {
      continue;
    }
    for (const entry of extractToolFileDiffs(tool, workspaceRoot)) {
      if (workspaceRoot && escapesWorkspace(entry.path)) {
        continue;
      }
      const existing = byPath.get(entry.path);
      if (!existing) {
        byPath.set(entry.path, { ...entry });
      } else {
        existing.additions += entry.additions;
        existing.deletions += entry.deletions;
        existing.editCount += entry.editCount;
        if (entry.diff) {
          existing.diff = existing.diff
            ? `${existing.diff}\n\n${entry.diff}`
            : entry.diff;
        }
      }
    }
  }
  return Array.from(byPath.values());
}

/** Splits a file path into its directory prefix and highlighted basename. */
export function splitFilePath(path: string): { dir: string; base: string } {
  const index = path.lastIndexOf("/");
  if (index < 0) {
    return { dir: "", base: path };
  }
  return { dir: path.slice(0, index + 1), base: path.slice(index + 1) };
}
