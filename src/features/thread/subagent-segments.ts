import type {
  SubagentItem,
  ToolCallCategory,
  ToolCallProgress,
} from "@braid/protocol-ts";
import { toolInputObject } from "@/components/agentic/tool-input";

export type SubagentSegment =
  | {
      /** One merged run of consecutive `message` or `reasoning` fragments. */
      kind: "message" | "reasoning";
      /** Stable key: the first contributing item's `item_id`. */
      key: string;
      /** Fragment texts concatenated with no separator, in ordinal order. */
      text: string;
      /** True when this segment holds one item whose text was truncated by the host. */
      truncated: boolean;
      item: SubagentItem;
    }
  | { kind: "user"; key: string; text: string; item: SubagentItem }
  | { kind: "tool"; key: string; item: SubagentItem }
  | { kind: "unknown"; key: string; item: SubagentItem };

function proseKind(item: SubagentItem): "message" | "reasoning" | null {
  return item.kind === "message" || item.kind === "reasoning"
    ? item.kind
    : null;
}

export function buildSubagentSegments(
  items: SubagentItem[],
): SubagentSegment[] {
  const ordered = [...items].sort(
    (a, b) => a.ordinal - b.ordinal || a.sequence - b.sequence,
  );
  const segments: SubagentSegment[] = [];

  for (const item of ordered) {
    if (item.kind === "user") {
      segments.push({
        kind: "user",
        key: item.item_id,
        text: item.text,
        item,
      });
      continue;
    }

    const kind = proseKind(item);
    if (kind === null) {
      segments.push({
        kind: item.kind === "tool" ? "tool" : "unknown",
        key: item.item_id,
        item,
      });
      continue;
    }

    const last = segments[segments.length - 1];
    // Truncated items never merge, and a segment holding one never absorbs a neighbour.
    if (
      last !== undefined &&
      (last.kind === "message" || last.kind === "reasoning") &&
      last.kind === kind &&
      !last.truncated &&
      item.text_truncated !== true
    ) {
      last.text += item.text;
      continue;
    }

    segments.push({
      kind,
      key: item.item_id,
      text: item.text,
      truncated: item.text_truncated === true,
      item,
    });
  }

  return segments;
}

function inferToolCategory(name: string): ToolCallCategory {
  const lower = name.trim().toLowerCase();
  if (
    lower === "read" ||
    lower === "read_file" ||
    lower === "view" ||
    lower === "view_file"
  ) {
    return "file_read";
  }
  if (
    lower === "edit" ||
    lower === "write" ||
    lower === "write_file" ||
    lower === "apply_patch" ||
    lower === "multiedit" ||
    lower === "str_replace"
  ) {
    return "file_change";
  }
  if (
    lower === "grep" ||
    lower === "glob" ||
    lower === "search" ||
    lower === "find" ||
    lower === "find_by_name" ||
    lower === "ripgrep"
  ) {
    return "file_search";
  }
  if (
    lower === "bash" ||
    lower === "shell" ||
    lower === "command" ||
    lower === "commandexecution" ||
    lower === "exec" ||
    lower === "run_command"
  ) {
    return "command";
  }
  if (lower === "skill" || lower === "use_skill") {
    return "skill";
  }
  if (lower === "web_search" || lower === "websearch") {
    return "web_search";
  }
  if (lower === "web_fetch" || lower === "webfetch") {
    return "web_fetch";
  }
  if (lower === "todo" || lower === "todowrite" || lower === "todo_write") {
    return "todo_list";
  }
  if (lower === "subagent" || lower === "task") {
    return "subagent";
  }
  return "unknown";
}

/**
 * Parses a subagent `tool` item's `"{name} {input}"` text into a structured
 * `ToolCallProgress` so child runs reuse the main timeline's tool category
 * icons, semantic brief summaries, file diffs, and inspector panels.
 */
export function parseSubagentToolItem(
  item: SubagentItem,
  expandedText?: string,
): ToolCallProgress {
  const raw = (expandedText ?? item.text).trim();
  const match = /^(\S+)([\s\S]*)$/.exec(raw);
  const name = match?.[1] ?? "tool";
  const detail = match?.[2]?.trim() ?? "";
  const category = inferToolCategory(name);
  const inputObj = toolInputObject(detail);

  let input: string | null = detail || null;
  if (category === "command" && inputObj) {
    const cmd =
      (typeof inputObj.command === "string" && inputObj.command) ||
      (typeof inputObj.cmd === "string" && inputObj.cmd) ||
      null;
    if (cmd) {
      input = cmd;
    }
  }

  const filePath =
    (typeof inputObj?.filePath === "string" && inputObj.filePath.trim()) ||
    (typeof inputObj?.file_path === "string" && inputObj.file_path.trim()) ||
    (typeof inputObj?.path === "string" && inputObj.path.trim()) ||
    null;

  const pattern =
    (typeof inputObj?.pattern === "string" && inputObj.pattern.trim()) ||
    (typeof inputObj?.query === "string" && inputObj.query.trim()) ||
    null;

  const skillName =
    category === "skill"
      ? (typeof inputObj?.id === "string" && inputObj.id.trim()) ||
        (typeof inputObj?.name === "string" && inputObj.name.trim()) ||
        (typeof inputObj?.skill === "string" && inputObj.skill.trim()) ||
        null
      : null;

  return {
    tool_call_id: item.item_id,
    name,
    status: "completed",
    output_preview: null,
    blob_sha256: item.blob_sha256 ?? null,
    category,
    title: null,
    input,
    input_truncated: item.text_truncated,
    started_at: item.created_at,
    finished_at: item.created_at,
    exit_code: null,
    metadata: {
      files:
        filePath && (category === "file_read" || category === "file_change")
          ? [{ path: filePath, additions: null, deletions: null, diff: null }]
          : [],
      search:
        pattern && category === "file_search" ? { pattern, matches: [] } : null,
      web:
        category === "web_search" && pattern
          ? { query: pattern, url: null, content: null, results: [] }
          : category === "web_fetch" && typeof inputObj?.url === "string"
            ? { query: null, url: inputObj.url, content: null, results: [] }
            : null,
      todos: [],
      compaction: null,
      skill: skillName ? { name: skillName, arguments: null } : null,
    },
  };
}
