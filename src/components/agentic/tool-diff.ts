import type { ToolCallProgress, ToolFileChange } from "@braid/protocol-ts";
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
 * A contributor that wrote a file: the main conversation or one subagent run.
 * `turnOrdinal` lets a caller keep per-turn attribution when it aggregates a
 * whole session.
 */
export type FileContributor = {
  kind: "main" | "subagent";
  subagentId?: string;
  label: string;
  additions: number;
  deletions: number;
  editCount: number;
  isNew: boolean;
  diff: string;
  turnOrdinal?: number;
};

/** One path merged from every contributor, still carrying each contributor's own stats. */
export type AttributedFileDiff = {
  path: string;
  additions: number;
  deletions: number;
  diff: string;
  isNew: boolean;
  editCount: number;
  contributors: FileContributor[];
};

/** Identifies who a batch of changes belongs to. */
export type ContributorIdentity = {
  kind: "main" | "subagent";
  subagentId?: string;
  label: string;
  turnOrdinal?: number;
};

/** Roots a tool path may be relative to, tried in order. */
export type WorkspaceRoots =
  | string
  | readonly (string | null | undefined)[]
  | null
  | undefined;

/** Non-empty roots without a trailing separator, in caller order. */
function normalizeRoots(roots?: WorkspaceRoots): string[] {
  if (!roots) {
    return [];
  }
  const list = typeof roots === "string" ? [roots] : roots;
  return list.map((root) => root?.replace(/\/+$/, "") ?? "").filter(Boolean);
}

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

function buildContentDiff(
  path: string,
  content: string,
  isNew: boolean,
): { diff: string; additions: number } {
  const contentLines = content.replace(/\r\n/g, "\n").split("\n");
  const capped = contentLines.slice(0, 60);
  const lines = [
    isNew ? "--- /dev/null" : `--- a/${path}`,
    `+++ b/${path}`,
    isNew
      ? `@@ -0,0 +1,${contentLines.length} @@`
      : `@@ -1,0 +1,${contentLines.length} @@`,
    ...capped.map((line) => `+${line}`),
  ];
  if (contentLines.length > capped.length) {
    lines.push(` ... (+${contentLines.length - capped.length} more lines)`);
  }
  return { diff: lines.join("\n"), additions: contentLines.length };
}

/** True only for a tool whose name states it creates a file, never for a generic write. */
function isExplicitCreateTool(name: string): boolean {
  return name.toLowerCase().replace(/[^a-z0-9]/g, "") === "createfile";
}

export function stripWorkspacePrefix(
  rawPath: string,
  workspaceRoot?: WorkspaceRoots,
): string {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return trimmed;
  }
  for (const root of normalizeRoots(workspaceRoot)) {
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
export function escapesWorkspace(path: string): boolean {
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
  workspaceRoot?: WorkspaceRoots,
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
      const isNew = file.is_new ?? isExplicitCreateTool(tool.name);

      if (!diff && oldStr !== null && newStr !== null) {
        const built = buildUnifiedDiff(path, oldStr, newStr);
        diff = built.diff;
        if (additions === 0 && deletions === 0) {
          additions = built.additions;
          deletions = built.deletions;
        }
      } else if (!diff && contentStr !== null) {
        const built = buildContentDiff(path, contentStr, isNew);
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
        isNew,
        editCount: Math.max(1, file.edit_count ?? 1),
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
    const isNew = isExplicitCreateTool(tool.name);
    const built = buildContentDiff(path, contentStr, isNew);
    return [
      {
        path,
        additions: built.additions,
        deletions: 0,
        diff: built.diff,
        isNew,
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
      isNew: isExplicitCreateTool(tool.name),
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
  workspaceRoot?: WorkspaceRoots,
): FileDiffEntry[] {
  const byPath = new Map<string, FileDiffEntry>();
  for (const tool of tools) {
    for (const entry of toolFileDiffs(tool, workspaceRoot)) {
      const existing = byPath.get(entry.path);
      if (!existing) {
        byPath.set(entry.path, { ...entry });
      } else {
        existing.additions += entry.additions;
        existing.deletions += entry.deletions;
        existing.editCount += entry.editCount;
        existing.isNew ||= entry.isNew;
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

/** The write-tool file entries of one tool that stay inside a known root. */
function toolFileDiffs(
  tool: ToolCallProgress,
  workspaceRoot?: WorkspaceRoots,
): FileDiffEntry[] {
  if (tool.category !== "file_change" || tool.status !== "completed") {
    return [];
  }
  const hasRoots = normalizeRoots(workspaceRoot).length > 0;
  return extractToolFileDiffs(tool, workspaceRoot).filter(
    (entry) => !hasRoots || !escapesWorkspace(entry.path),
  );
}

/** One host-projected subagent change as a diff entry, or `null` when it escapes every root. */
export function toolFileChangeEntry(
  change: ToolFileChange,
  workspaceRoot?: WorkspaceRoots,
): FileDiffEntry | null {
  const path = stripWorkspacePrefix(change.path, workspaceRoot).trim();
  if (!path) {
    return null;
  }
  if (normalizeRoots(workspaceRoot).length > 0 && escapesWorkspace(path)) {
    return null;
  }
  return {
    path,
    additions: change.additions ?? 0,
    deletions: change.deletions ?? 0,
    diff: change.diff?.trim() ?? "",
    isNew: change.is_new === true,
    editCount: Math.max(1, change.edit_count ?? 1),
  };
}

function contributorKey(identity: ContributorIdentity): string {
  return `${identity.kind}:${identity.subagentId ?? ""}`;
}

/**
 * Merges one entry into the attributed file map, keeping a per-contributor
 * detail so a path two agents wrote shows both. File totals stay the sum of
 * every contributor's own counters.
 */
export function mergeAttributedFile(
  byPath: Map<string, AttributedFileDiff>,
  entry: FileDiffEntry,
  identity: ContributorIdentity,
): void {
  let file = byPath.get(entry.path);
  if (!file) {
    file = {
      path: entry.path,
      additions: 0,
      deletions: 0,
      diff: "",
      isNew: false,
      editCount: 0,
      contributors: [],
    };
    byPath.set(entry.path, file);
  }
  const key = contributorKey(identity);
  let contributor = file.contributors.find(
    (candidate) => contributorKey(candidate) === key,
  );
  if (!contributor) {
    contributor = {
      kind: identity.kind,
      subagentId: identity.subagentId,
      label: identity.label,
      additions: 0,
      deletions: 0,
      editCount: 0,
      isNew: false,
      diff: "",
      turnOrdinal: identity.turnOrdinal,
    };
    file.contributors.push(contributor);
  }
  contributor.additions += entry.additions;
  contributor.deletions += entry.deletions;
  contributor.editCount += entry.editCount;
  contributor.isNew ||= entry.isNew;
  if (entry.diff) {
    contributor.diff = contributor.diff
      ? `${contributor.diff}\n\n${entry.diff}`
      : entry.diff;
  }
  file.additions = file.contributors.reduce((sum, c) => sum + c.additions, 0);
  file.deletions = file.contributors.reduce((sum, c) => sum + c.deletions, 0);
  file.editCount = file.contributors.reduce((sum, c) => sum + c.editCount, 0);
  file.isNew ||= entry.isNew;
  if (entry.diff) {
    file.diff = file.diff ? `${file.diff}\n\n${entry.diff}` : entry.diff;
  }
}

/** Every entry of one `file_change` tool batch, attributed to one contributor. */
export function aggregateAttributedChangedFiles(
  tools: readonly ToolCallProgress[],
  workspaceRoot: WorkspaceRoots,
  identity: ContributorIdentity,
): AttributedFileDiff[] {
  const byPath = new Map<string, AttributedFileDiff>();
  for (const tool of tools) {
    for (const entry of toolFileDiffs(tool, workspaceRoot)) {
      mergeAttributedFile(byPath, entry, identity);
    }
  }
  return Array.from(byPath.values());
}

/** Wraps already aggregated entries with a single contributor. */
export function attributeFileDiffs(
  files: readonly FileDiffEntry[],
  identity: ContributorIdentity,
): AttributedFileDiff[] {
  const byPath = new Map<string, AttributedFileDiff>();
  for (const entry of files) {
    mergeAttributedFile(byPath, entry, identity);
  }
  return Array.from(byPath.values());
}

/** Merges pre-attributed files into one attributed map. */
export function mergeAttributedFiles(
  into: Map<string, AttributedFileDiff>,
  files: readonly AttributedFileDiff[],
): void {
  for (const file of files) {
    for (const contributor of file.contributors) {
      const { additions, deletions, editCount, diff, isNew, ...identity } =
        contributor;
      mergeAttributedFile(
        into,
        { path: file.path, additions, deletions, diff, isNew, editCount },
        identity,
      );
    }
  }
}

/** Splits a file path into its directory prefix and highlighted basename. */
export function splitFilePath(path: string): { dir: string; base: string } {
  const index = path.lastIndexOf("/");
  if (index < 0) {
    return { dir: "", base: path };
  }
  return { dir: path.slice(0, index + 1), base: path.slice(index + 1) };
}
