import type { ToolCallCategory, ToolCallProgress } from "@braid/protocol-ts";
import {
  AlertCircle,
  Bot,
  ChevronRight,
  Eye,
  FilePenLine,
  Globe,
  ListTodo,
  PanelRightOpen,
  Search,
  Sparkles,
  Terminal,
  Wrench,
  X,
} from "lucide-react";
import { memo, useMemo, useState, useSyncExternalStore } from "react";
import { type Translate, translate, useI18n, useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";
import { Spinner } from "../ui/spinner";
import { BlobOutput } from "./blob-output";
import { ExpandableFileDiffRow } from "./changed-files-summary";
import { normalizeWorkspacePath, useWorkspaceRoot } from "./file-preview";
import { formatMessageTime } from "./message-bubble";
import type { OpenFileHandler } from "./open-file";
import { ThoughtRow } from "./thought-row";
import { ToolCallInspector } from "./tool-call-inspector";
import { aggregateChangedFiles, extractToolFileDiffs } from "./tool-diff";
import {
  compactToolInput,
  toolInputField,
  toolInputObject,
} from "./tool-input";

export type WorkLogProps = {
  tools: ToolCallProgress[];
  /** Optional persisted reasoning summary folded inside the same turn work block. */
  reasoning?: string | null;
  getBlob?: (sha256: string) => Promise<Blob>;
  /** Opens the review tab focused on one changed path. */
  onOpenDiff?: (path: string) => void;
  /** Opens a referenced file in a dedicated file tab. */
  onOpenFile?: OpenFileHandler;
  /** Opens a tool call's full evidence in a dedicated right-pane tab. */
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  /** Opens spilled output in a dedicated blob viewer tab. */
  onOpenBlob?: (sha256: string, label: string) => void;
  /** Turn timestamps used when no tool reported its own. */
  startedAt?: number | null;
  finishedAt?: number | null;
  /** Turn status used to choose the fold label ("Worked for" vs "Stopped after"). */
  status?: string;
  /** Starts expanded; the live work log uses this, persisted turns do not. */
  defaultExpanded?: boolean;
  /**
   * Reports the reader's disclosure choice so the parent can remember it for
   * this conversation and restore it on the next mount.
   */
  onExpandedChange?: (expanded: boolean) => void;
  /** Live active stream mode: keeps the running tool rows lightweight. */
  live?: boolean;
};

/**
 * One module-level 1-second clock shared by every active WorkLog and
 * ToolGroupRow. Subscribers share a single interval, which stops when the
 * last live row leaves the screen instead of each row owning a timer.
 */
let sharedClockNow = Date.now();
let sharedClockTimer: ReturnType<typeof setInterval> | null = null;
const sharedClockListeners = new Set<() => void>();
const noopSubscribe = () => () => {};
const getSharedClockNow = () => sharedClockNow;

function subscribeSharedClock(listener: () => void): () => void {
  sharedClockListeners.add(listener);
  if (sharedClockTimer === null) {
    sharedClockNow = Date.now();
    sharedClockTimer = setInterval(() => {
      sharedClockNow = Date.now();
      for (const notify of sharedClockListeners) {
        notify();
      }
    }, 1000);
  }
  return () => {
    sharedClockListeners.delete(listener);
    if (sharedClockListeners.size === 0 && sharedClockTimer !== null) {
      clearInterval(sharedClockTimer);
      sharedClockTimer = null;
    }
  };
}

function useSharedClock(active: boolean): number {
  return useSyncExternalStore(
    active ? subscribeSharedClock : noopSubscribe,
    getSharedClockNow,
    getSharedClockNow,
  );
}

/** Entries painted on the first page of an expanded work log. */
const PAGE_SIZE = 20;
/** Hard ceiling of entry rows mounted at once, whatever the history length. */
const MAX_WINDOW = 30;

/** Shared stable empty tool list so memoized rows skip re-renders. */
export const EMPTY_TOOLS: ToolCallProgress[] = [];

type CountKey =
  | "command"
  | "file_change"
  | "file_read"
  | "file_search"
  | "web_search"
  | "web_fetch"
  | "subagent"
  | "todo_list"
  | "skill"
  | "dynamic";

const COUNT_LABEL: Record<CountKey, [string, string]> = {
  command: ["{count} command", "{count} commands"],
  file_change: ["{count} edit", "{count} edits"],
  file_read: ["{count} read", "{count} reads"],
  file_search: ["{count} search", "{count} searches"],
  web_search: ["{count} web search", "{count} web searches"],
  web_fetch: ["{count} fetch", "{count} fetches"],
  subagent: ["{count} subagent", "{count} subagents"],
  todo_list: ["{count} todo", "{count} todos"],
  skill: ["{count} skill", "{count} skills"],
  dynamic: ["{count} dynamic tool", "{count} dynamic tools"],
};

/** Maps a category to its summary bucket; compaction is not a work category. */
function countKey(
  category: ToolCallCategory | null | undefined,
): CountKey | null {
  switch (category) {
    case "file_read":
    case "file_change":
    case "command":
    case "web_search":
    case "web_fetch":
    case "file_search":
    case "todo_list":
    case "subagent":
    case "skill":
      return category;
    case "dynamic":
    case "unknown":
    case null:
    case undefined:
      return "dynamic";
    default:
      return null;
  }
}

function plural(
  count: number,
  [one, many]: [string, string],
  t: Translate,
): string {
  return t(count === 1 ? one : many, { count });
}

const defaultTranslate: Translate = (source, vars) =>
  translate("en", source, vars);

/** Formats an elapsed millisecond span cleanly (ms / 1.2s / 12s / 2m 15s / 1h 2m). */
export function formatWorkDuration(
  start: number,
  end: number,
  t: Translate = defaultTranslate,
): string {
  const span = Math.max(0, end - start);
  if (span < 1000) {
    return t("{ms}ms", { ms: Math.round(span) });
  }
  if (span < 10_000) {
    const tenths = Math.round(span / 100) / 10;
    if (tenths < 10) {
      return t("{seconds}s", { seconds: tenths.toFixed(1) });
    }
    return t("{seconds}s", { seconds: 10 });
  }
  const totalSeconds = Math.round(span / 1000);
  if (totalSeconds < 60) {
    return t("{seconds}s", { seconds: totalSeconds });
  }
  const totalMinutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (totalMinutes < 60) {
    return seconds > 0
      ? t("{minutes}m {seconds}s", { minutes: totalMinutes, seconds })
      : t("{minutes}m", { minutes: totalMinutes });
  }
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (minutes > 0 && seconds > 0) {
    return t("{hours}h {minutes}m {seconds}s", { hours, minutes, seconds });
  }
  if (minutes > 0) {
    return t("{hours}h {minutes}m", { hours, minutes });
  }
  return seconds > 0
    ? t("{hours}h {seconds}s", { hours, seconds })
    : t("{hours}h", { hours });
}

function elapsedDuration(
  tools: ToolCallProgress[],
  startedAt?: number | null,
  finishedAt?: number | null,
  t: Translate = defaultTranslate,
): { text: string | null; subSecond: boolean } {
  if (startedAt != null && finishedAt != null) {
    return {
      text: formatWorkDuration(startedAt, finishedAt, t),
      subSecond: Math.max(0, finishedAt - startedAt) < 1000,
    };
  }
  const starts = tools
    .map((tool) => tool.started_at)
    .filter((value): value is number => typeof value === "number");
  const finishes = tools
    .map((tool) => tool.finished_at)
    .filter((value): value is number => typeof value === "number");
  if (starts.length === 0 && finishes.length === 0) {
    return { text: null, subSecond: false };
  }
  const start = starts.length > 0 ? Math.min(...starts) : Math.min(...finishes);
  const end = finishes.length > 0 ? Math.max(...finishes) : Math.max(...starts);
  return {
    text: formatWorkDuration(start, end, t),
    subSecond: Math.max(0, end - start) < 1000,
  };
}

function collectCounts(tools: ToolCallProgress[]): Record<CountKey, number> {
  const counts: Record<CountKey, number> = {
    command: 0,
    file_change: 0,
    file_read: 0,
    file_search: 0,
    web_search: 0,
    web_fetch: 0,
    subagent: 0,
    todo_list: 0,
    skill: 0,
    dynamic: 0,
  };
  for (const tool of tools) {
    const key = countKey(tool.category);
    if (key) {
      counts[key] += 1;
    }
  }
  return counts;
}

function summaryParts(
  counts: Record<CountKey, number>,
  t: Translate,
): string[] {
  return (Object.keys(counts) as CountKey[])
    .filter((key) => counts[key] > 0)
    .map((key) => plural(counts[key], COUNT_LABEL[key], t));
}

function naturalClause(key: CountKey, count: number, t: Translate): string {
  switch (key) {
    case "command":
      return count === 1
        ? t("ran 1 command")
        : t("ran {count} commands", { count });
    case "file_change":
      return count === 1
        ? t("changed 1 file")
        : t("changed {count} files", { count });
    case "file_read":
      return count === 1
        ? t("read 1 file")
        : t("read {count} files", { count });
    case "file_search":
      return count === 1
        ? t("searched code")
        : t("searched code {count} times", { count });
    case "web_search":
      return count === 1
        ? t("searched the web")
        : t("searched the web {count} times", { count });
    case "web_fetch":
      return count === 1
        ? t("fetched 1 page")
        : t("fetched {count} pages", { count });
    case "subagent":
      return count === 1
        ? t("ran 1 subagent")
        : t("ran {count} subagents", { count });
    case "todo_list":
      return t("updated tasks");
    case "skill":
      return count === 1
        ? t("used 1 skill")
        : t("used {count} skills", { count });
    case "dynamic":
      return count === 1
        ? t("used 1 tool")
        : t("used {count} tools", { count });
  }
}

function capitalize(text: string): string {
  return text ? `${text[0].toUpperCase()}${text.slice(1)}` : text;
}

/** Builds a concise t3code-style natural summary of at most two action clauses. */
function naturalSummary(
  counts: Record<CountKey, number>,
  hasReasoning: boolean,
  t: Translate,
): string {
  const active = (Object.keys(counts) as CountKey[]).filter(
    (key) => counts[key] > 0,
  );
  if (active.length === 0) {
    return hasReasoning ? t("Thought") : "";
  }
  const clauses = active
    .slice(0, 2)
    .map((key) => naturalClause(key, counts[key], t));
  const extraCount = active
    .slice(2)
    .reduce((total, key) => total + counts[key], 0);
  const sentence =
    clauses.length === 2
      ? t("{first} and {second}", {
          first: clauses[0],
          second: clauses[1],
        })
      : clauses[0];
  if (extraCount > 0) {
    return t("{sentence} (+{count})", {
      sentence: capitalize(sentence),
      count: extraCount,
    });
  }
  return capitalize(sentence);
}

/** Chronological order by `started_at`, keeping input order for equal times. */
function chronological(tools: ToolCallProgress[]): ToolCallProgress[] {
  return tools
    .map((tool, index) => ({ tool, index }))
    .sort((left, right) => {
      const leftStart = left.tool.started_at ?? Number.POSITIVE_INFINITY;
      const rightStart = right.tool.started_at ?? Number.POSITIVE_INFINITY;
      if (leftStart !== rightStart) {
        return leftStart - rightStart;
      }
      return left.index - right.index;
    })
    .map((entry) => entry.tool);
}

function basenameOf(path: string): string {
  const cleaned = path.replace(/\/+$/, "");
  const index = cleaned.lastIndexOf("/");
  return index >= 0 ? cleaned.slice(index + 1) : cleaned;
}

function resolveSkillName(tool: ToolCallProgress): string | null {
  const fromMeta = tool.metadata?.skill?.name?.trim();
  if (fromMeta) {
    return fromMeta;
  }
  const fromInput = toolInputField(tool.input, ["id", "name", "skill"]);
  if (fromInput) {
    return fromInput;
  }
  const fromOutput = tool.output_preview?.match(
    /<skill_content[^>]*\bname="([^"]+)"/,
  )?.[1];
  return fromOutput?.trim() || null;
}

function firstSkillSummaryLine(
  output: string | null | undefined,
): string | null {
  if (!output) {
    return null;
  }
  const stripped = output
    .replace(/<skill_content[^>]*>/gi, "")
    .replace(/<\/skill_content>/gi, "")
    .replace(/^---[\s\S]*?---/, "");
  for (const rawLine of stripped.split("\n")) {
    const line = rawLine.replace(/^#+\s*/, "").trim();
    if (line && !line.startsWith("<")) {
      return line.length > 72 ? `${line.slice(0, 72)}…` : line;
    }
  }
  return null;
}

function isBareToolName(title: string, name: string): boolean {
  if (!title) {
    return true;
  }
  const lowerTitle = title.toLowerCase();
  const lowerName = name.toLowerCase();
  return (
    lowerTitle === lowerName ||
    lowerTitle === "read" ||
    lowerTitle === "grep" ||
    lowerTitle === "glob" ||
    lowerTitle === "edit" ||
    lowerTitle === "write" ||
    lowerTitle === "bash" ||
    lowerTitle === "skill" ||
    lowerTitle === "search"
  );
}

function stripWorkspaceFromText(
  text: string,
  workspaceRoot?: string | null,
): string {
  if (!workspaceRoot || !text) {
    return text;
  }
  const root = workspaceRoot.replace(/\/+$/, "");
  if (!root) {
    return text;
  }
  return text.split(`${root}/`).join("").split(root).join(".");
}

function questionPromptFromInput(
  input: string | null | undefined,
): string | null {
  const obj = toolInputObject(input);
  const questions = Array.isArray(obj?.questions) ? obj.questions : null;
  if (!questions || questions.length === 0) {
    return null;
  }
  const first = questions[0];
  if (typeof first !== "object" || first === null) {
    return null;
  }
  const record = first as Record<string, unknown>;
  const text =
    (typeof record.question === "string" && record.question.trim()) ||
    (typeof record.text === "string" && record.text.trim()) ||
    (typeof record.header === "string" && record.header.trim()) ||
    null;
  return text ? (text.length > 72 ? `${text.slice(0, 72)}…` : text) : null;
}

export function entryTitle(
  tool: ToolCallProgress,
  workspaceRoot?: string | null,
  t: Translate = defaultTranslate,
): string {
  const category = tool.category ?? "unknown";
  const rawTitle = stripWorkspaceFromText(
    tool.title?.trim() ?? "",
    workspaceRoot,
  );
  const rawName = tool.name?.trim() ?? "";

  if (category === "skill") {
    const skillName = resolveSkillName(tool);
    if (rawTitle && !isBareToolName(rawTitle, rawName)) {
      return rawTitle;
    }
    return skillName
      ? t("Skill · {name}", { name: skillName })
      : rawTitle || rawName || t("Skill");
  }

  if (rawTitle && !isBareToolName(rawTitle, rawName)) {
    return rawTitle;
  }

  if (
    rawName.toLowerCase() === "question" ||
    rawName.toLowerCase() === "askuserquestion"
  ) {
    const prompt = questionPromptFromInput(tool.input);
    return prompt ? t("Ask · {prompt}", { prompt }) : t("Ask user");
  }

  switch (category) {
    case "file_read": {
      const path =
        tool.metadata?.files?.[0]?.path?.trim() ||
        toolInputField(tool.input, ["path", "filePath", "file_path"]);
      const rel = path
        ? (normalizeWorkspacePath(path, workspaceRoot) ?? path)
        : null;
      return rel
        ? t("Read {name}", { name: basenameOf(rel) })
        : rawTitle || rawName || t("Read file");
    }
    case "file_change": {
      const firstPath = extractToolFileDiffs(tool, workspaceRoot)[0]?.path;
      if (firstPath) {
        const verb = rawName.toLowerCase() === "write" ? t("Write") : t("Edit");
        return t("{verb} {name}", { verb, name: basenameOf(firstPath) });
      }
      return rawTitle || rawName || t("Edit file");
    }
    case "file_search": {
      const pattern =
        tool.metadata?.search?.pattern?.trim() ||
        toolInputField(tool.input, ["pattern", "query", "include"]);
      return pattern
        ? t('Search "{pattern}"', { pattern })
        : rawTitle || rawName || t("Search code");
    }
    case "command": {
      const desc = toolInputField(tool.input, ["description"]);
      if (desc) {
        return desc;
      }
      const cmd =
        toolInputField(tool.input, ["command", "cmd"]) ?? tool.input?.trim();
      if (cmd) {
        const firstLine = cmd.split("\n")[0]?.trim() ?? cmd;
        return firstLine.length > 72 ? `${firstLine.slice(0, 72)}…` : firstLine;
      }
      return rawTitle || rawName || t("Run command");
    }
    case "web_search": {
      const query =
        tool.metadata?.web?.query?.trim() ||
        toolInputField(tool.input, ["query", "q"]);
      return query
        ? t('Web search "{query}"', { query })
        : rawTitle || rawName || t("Web search");
    }
    case "web_fetch": {
      const url =
        tool.metadata?.web?.url?.trim() || toolInputField(tool.input, ["url"]);
      return url
        ? t("Fetch {url}", { url })
        : rawTitle || rawName || t("Web fetch");
    }
    case "todo_list":
      return tool.metadata?.todos?.length
        ? t("Update tasks ({count})", {
            count: tool.metadata.todos.length,
          })
        : rawTitle || t("Update tasks");
    default:
      return rawTitle || rawName || t("Tool call");
  }
}

/**
 * One-line secondary brief for every tool category so rows never collapse to
 * bare tool names like `read` / `grep` / `skill`.
 */
export function entryDetail(
  tool: ToolCallProgress,
  workspaceRoot?: string | null,
  t: Translate = defaultTranslate,
): string | null {
  const category = tool.category ?? "unknown";
  const title = entryTitle(tool, workspaceRoot, t);
  const lowerTitle = title.toLowerCase();
  const inputObj = toolInputObject(tool.input);

  switch (category) {
    case "skill": {
      const skillName = resolveSkillName(tool);
      if (skillName && !lowerTitle.includes(skillName.toLowerCase())) {
        return skillName;
      }
      const args = tool.metadata?.skill?.arguments?.trim();
      if (args) {
        return args.length > 72 ? `${args.slice(0, 72)}…` : args;
      }
      return firstSkillSummaryLine(tool.output_preview);
    }
    case "file_read": {
      const rawPath =
        tool.metadata?.files?.[0]?.path?.trim() ||
        toolInputField(tool.input, ["path", "filePath", "file_path"]);
      const rel = rawPath
        ? (normalizeWorkspacePath(rawPath, workspaceRoot) ?? rawPath)
        : null;
      const offset =
        typeof inputObj?.offset === "number"
          ? inputObj.offset
          : typeof inputObj?.startLine === "number"
            ? inputObj.startLine
            : null;
      const limit =
        typeof inputObj?.limit === "number"
          ? inputObj.limit
          : typeof inputObj?.endLine === "number" && offset !== null
            ? Math.max(1, inputObj.endLine - offset + 1)
            : null;
      const range =
        offset !== null
          ? limit !== null
            ? `L${offset}–${offset + limit - 1}`
            : `L${offset}+`
          : null;
      const parts: string[] = [];
      if (rel && !lowerTitle.includes(rel.toLowerCase())) {
        parts.push(rel);
      }
      if (range) {
        parts.push(range);
      }
      return parts.length > 0 ? parts.join(" · ") : null;
    }
    case "file_change": {
      const firstPath = extractToolFileDiffs(tool, workspaceRoot)[0]?.path;
      if (firstPath && !lowerTitle.includes(firstPath.toLowerCase())) {
        return firstPath;
      }
      return null;
    }
    case "file_search": {
      const parts: string[] = [];
      const pattern = tool.metadata?.search?.pattern?.trim();
      if (pattern && !lowerTitle.includes(pattern.toLowerCase())) {
        parts.push(pattern);
      }
      const scope = toolInputField(tool.input, ["path", "include", "glob"]);
      const relScope = scope
        ? (normalizeWorkspacePath(scope, workspaceRoot) ??
          stripWorkspaceFromText(scope, workspaceRoot))
        : null;
      if (relScope && !lowerTitle.includes(relScope.toLowerCase())) {
        parts.push(relScope);
      }
      const matchCount = tool.metadata?.search?.matches?.length ?? 0;
      if (matchCount > 0) {
        parts.push(
          matchCount === 1
            ? t("{count} match", { count: matchCount })
            : t("{count} matches", { count: matchCount }),
        );
      }
      return parts.length > 0 ? parts.join(" · ") : null;
    }
    case "command": {
      const cmd =
        toolInputField(tool.input, ["command", "cmd"]) ?? tool.input?.trim();
      if (cmd) {
        const line = cmd.split("\n")[0]?.trim() ?? cmd;
        if (line && !lowerTitle.includes(line.slice(0, 24).toLowerCase())) {
          return line.length > 64 ? `${line.slice(0, 64)}…` : line;
        }
      }
      return null;
    }
    case "web_search": {
      const query = tool.metadata?.web?.query?.trim();
      if (query && !lowerTitle.includes(query.toLowerCase())) {
        return query;
      }
      const count = tool.metadata?.web?.results?.length ?? 0;
      return count > 0 ? t("{count} results", { count }) : null;
    }
    case "web_fetch": {
      const url = tool.metadata?.web?.url?.trim();
      return url && !lowerTitle.includes(url.toLowerCase()) ? url : null;
    }
    case "todo_list":
      return tool.metadata?.todos?.length
        ? t("{count} steps", { count: tool.metadata.todos.length })
        : null;
    default: {
      if (
        tool.name.toLowerCase() === "question" ||
        tool.name.toLowerCase() === "askuserquestion"
      ) {
        return null;
      }
      const compact = compactToolInput(tool.input);
      return compact && !lowerTitle.includes(compact.toLowerCase())
        ? stripWorkspaceFromText(compact, workspaceRoot)
        : null;
    }
  }
}

/**
 * Friendly label of one invoked tool: its classified title, then a derived
 * detail, then the provider name, avoiding a detail already carried by the title.
 */
function toolActivityLabel(
  tool: ToolCallProgress,
  t: Translate = defaultTranslate,
): string {
  const title = tool.title?.trim();
  const detail = entryDetail(tool, undefined, t);
  if (title) {
    if (detail && !title.toLowerCase().includes(detail.toLowerCase())) {
      return `${title} · ${detail}`;
    }
    return title;
  }
  return detail || entryTitle(tool, undefined, t);
}

/**
 * Selects the tool the live fold header names: the newest running call wins,
 * otherwise the last started call. Input order breaks ties, and a call without
 * a known start never outranks one that reported it.
 */
function liveActivityLabel(
  tools: ToolCallProgress[],
  t: Translate = defaultTranslate,
): string | null {
  if (tools.length === 0) {
    return null;
  }
  const startedValue = (tool: ToolCallProgress): number =>
    tool.started_at ?? Number.NEGATIVE_INFINITY;
  const newest = (pool: ToolCallProgress[]): ToolCallProgress =>
    pool.reduce((best, tool) =>
      startedValue(tool) >= startedValue(best) ? tool : best,
    );
  const running = tools.filter((tool) => tool.status === "running");
  return toolActivityLabel(newest(running.length > 0 ? running : tools), t);
}

export function ToolCategoryIcon({
  category,
  status,
}: {
  category: ToolCallCategory;
  status: ToolCallProgress["status"];
}) {
  if (status === "running") {
    return <Spinner size="md" className="text-accent" />;
  }
  const iconClass = cn(
    "size-3.5 shrink-0",
    status === "failed" ? "text-danger/85" : "text-muted-foreground/75",
  );
  if (status === "failed" && category === "unknown") {
    return <AlertCircle aria-hidden="true" className={iconClass} />;
  }
  switch (category) {
    case "command":
      return <Terminal aria-hidden="true" className={iconClass} />;
    case "file_read":
      return <Eye aria-hidden="true" className={iconClass} />;
    case "file_change":
      return <FilePenLine aria-hidden="true" className={iconClass} />;
    case "file_search":
      return <Search aria-hidden="true" className={iconClass} />;
    case "web_search":
    case "web_fetch":
      return <Globe aria-hidden="true" className={iconClass} />;
    case "todo_list":
      return <ListTodo aria-hidden="true" className={iconClass} />;
    case "subagent":
      return <Bot aria-hidden="true" className={iconClass} />;
    case "skill":
      return <Sparkles aria-hidden="true" className={iconClass} />;
    default:
      return <Wrench aria-hidden="true" className={iconClass} />;
  }
}

export function fileDiffTotals(
  tool: ToolCallProgress,
  workspaceRoot?: string | null,
): { additions: number; deletions: number } | null {
  const entries = extractToolFileDiffs(tool, workspaceRoot);
  if (entries.length === 0) {
    return null;
  }
  let additions = 0;
  let deletions = 0;
  for (const entry of entries) {
    additions += entry.additions;
    deletions += entry.deletions;
  }
  return { additions, deletions };
}

function EntryRow({
  tool,
  getBlob,
  onOpenDiff,
  onOpenFile,
  onOpenToolCall,
  onOpenBlob,
}: {
  tool: ToolCallProgress;
  getBlob?: (sha256: string) => Promise<Blob>;
  onOpenDiff?: (path: string) => void;
  onOpenFile?: OpenFileHandler;
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  onOpenBlob?: (sha256: string, label: string) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const workspaceRoot = useWorkspaceRoot();
  const category = tool.category ?? "unknown";
  // A row written before the classified vocabulary has neither category nor
  // structured input/metadata, so its preview stays visible without a second click.
  const legacy = !tool.category && !tool.input && !tool.metadata;
  const failed = tool.status === "failed";
  const diffTotals =
    category === "file_change" ? fileDiffTotals(tool, workspaceRoot) : null;
  const title = entryTitle(tool, workspaceRoot, t);
  const detail = entryDetail(tool, workspaceRoot, t);

  return (
    <li data-tool-call-id={tool.tool_call_id} className="min-w-0">
      <div className="group/work-row flex min-w-0 items-center gap-0.5">
        <button
          type="button"
          aria-expanded={open}
          className="group/work-entry flex min-h-7 min-w-0 flex-1 items-center gap-1.5 rounded-md px-1 py-0.5 text-left transition-colors hover:bg-surface-muted/45"
          onClick={() => setOpen((current) => !current)}
        >
          <span className="flex w-6 shrink-0 items-center justify-center">
            <ToolCategoryIcon category={category} status={tool.status} />
          </span>
          <span
            className={cn(
              "min-w-0 flex-1 truncate text-[13px] leading-relaxed",
              failed
                ? "font-medium text-danger"
                : "text-muted-foreground group-hover/work-entry:text-foreground",
            )}
          >
            {title}
          </span>
          {detail ? (
            <span
              className={cn(
                "max-w-[45%] min-w-0 shrink-0 truncate text-xs text-muted-foreground/60",
                category === "skill" ? "block" : "hidden sm:block",
              )}
            >
              · {detail}
            </span>
          ) : null}
          {diffTotals ? (
            <span className="inline-flex shrink-0 items-center gap-1 font-mono text-2xs tabular-nums">
              <span className="text-success">+{diffTotals.additions}</span>
              <span className="text-danger">-{diffTotals.deletions}</span>
            </span>
          ) : null}
          {failed ? (
            <span className="inline-flex shrink-0 items-center gap-0.5 text-2xs font-medium text-danger">
              <X className="size-3" aria-hidden="true" />
              <span>{t("failed")}</span>
            </span>
          ) : tool.status === "cancelled" ? (
            <span className="shrink-0 text-2xs text-warning">
              {t("cancelled")}
            </span>
          ) : null}
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 text-muted-foreground/60 transition-transform",
              open && "rotate-90 text-muted-foreground",
            )}
          />
        </button>
        {onOpenToolCall ? (
          <button
            type="button"
            aria-label={t("Open details for {title}", { title })}
            title={t("Open in tab")}
            onClick={() => onOpenToolCall(tool, title)}
            className="flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground/70 opacity-0 transition-opacity hover:bg-surface-muted hover:text-foreground group-hover/work-row:opacity-100 focus-visible:opacity-100 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent"
          >
            <PanelRightOpen aria-hidden="true" className="size-3.5" />
          </button>
        ) : null}
      </div>
      {legacy ? (
        <div className="ms-7 mt-1 flex flex-col gap-1 border-l border-border/50 py-1 pl-3">
          {tool.output_preview ? (
            <pre className="chat-code-scroll max-h-40 overflow-auto break-all whitespace-pre-wrap font-mono text-xs text-muted-foreground">
              {tool.output_preview}
            </pre>
          ) : null}
          {tool.blob_sha256 && getBlob ? (
            <BlobOutput
              sha256={tool.blob_sha256}
              label={t("Expand output")}
              getBlob={getBlob}
              onOpenBlob={onOpenBlob}
            />
          ) : null}
        </div>
      ) : null}
      {open ? (
        <div className="ms-7 mt-1 max-h-80 overflow-auto border-l border-border/50 py-1.5 pl-3">
          <ToolCallInspector
            tool={tool}
            getBlob={getBlob}
            onOpenDiff={onOpenDiff}
            onOpenFile={onOpenFile}
            onOpenBlob={onOpenBlob}
          />
        </div>
      ) : null}
    </li>
  );
}

/**
 * Collapsed turn work fold ("Worked for xx") combining reasoning and tool
 * calls above the assistant answer. Expanding mounts the entries in
 * chronological order, each independently expandable, inside a bounded window.
 * Entry rows stay unmounted while collapsed, so a long turn never pays for a
 * hidden list.
 */
export const WorkLog = memo(function WorkLog({
  tools,
  reasoning,
  getBlob,
  onOpenDiff,
  onOpenFile,
  onOpenToolCall,
  onOpenBlob,
  startedAt,
  finishedAt,
  status,
  defaultExpanded = false,
  onExpandedChange,
  live = false,
}: WorkLogProps) {
  const { language, t } = useI18n();
  const [expanded, setExpanded] = useState(defaultExpanded);
  const [windowStart, setWindowStart] = useState<number | null>(null);
  // The live fold shares one module-level second clock with every other live
  // work log on screen.
  const liveNow = useSharedClock(live);

  const trimmedReasoning = reasoning?.trim() || "";
  const hasReasoning = trimmedReasoning.length > 0;

  const { ordered, parts, summaryText } = useMemo(() => {
    const sorted = chronological(tools);
    const nextCounts = collectCounts(tools);
    return {
      ordered: sorted,
      counts: nextCounts,
      parts: summaryParts(nextCounts, t).join(" · "),
      summaryText: naturalSummary(nextCounts, hasReasoning, t),
    };
  }, [tools, hasReasoning, t, language]);

  if (!live && tools.length === 0 && !hasReasoning) {
    return null;
  }

  const total = ordered.length;
  const expandable = hasReasoning || total > 0;
  const initialStart = Math.max(0, total - PAGE_SIZE);
  const start =
    windowStart === null ? initialStart : Math.min(windowStart, initialStart);
  const windowSize = Math.min(MAX_WINDOW, total);
  const entries = ordered.slice(start, start + windowSize);
  const { text: duration, subSecond: durationSubSecond } = elapsedDuration(
    tools,
    startedAt,
    finishedAt ?? (live ? liveNow : null),
    t,
  );
  const isStopped = status === "cancelled" || status === "interrupted";
  // A sub-second live span would flicker "Working for 0ms"; wait for a full tick.
  const liveDuration = duration && !durationSubSecond ? duration : null;
  const foldTitle = live
    ? liveDuration
      ? t("Working for {duration}", { duration: liveDuration })
      : t("Working")
    : isStopped
      ? duration
        ? t("Stopped after {duration}", { duration })
        : t("Stopped")
      : duration
        ? t("Worked for {duration}", { duration })
        : t("Worked");
  // Derived from the same tools the fold renders, so the live header always
  // names the latest invoked tool and the persisted fold stays unchanged.
  const liveLabel = live ? liveActivityLabel(tools, t) : null;

  const ariaLabel = t("{title}. Work log: {work}. Elapsed {elapsed}.", {
    title: foldTitle,
    work: parts || (hasReasoning ? t("reasoning") : t("no tool calls")),
    elapsed: duration ?? t("no duration"),
  });

  return (
    <div className="flex flex-col gap-1" data-work-fold>
      <div className="flex items-center gap-1.5 border-b border-border/50 pb-1.5">
        <button
          type="button"
          data-work-log-summary
          aria-expanded={expandable ? expanded : undefined}
          aria-label={ariaLabel}
          className="group/work-fold flex min-w-0 flex-1 items-center gap-1.5 rounded-md px-1 py-0.5 text-left text-sm leading-relaxed text-muted-foreground tabular-nums transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-focus/70"
          onClick={() => {
            if (expandable) {
              const next = !expanded;
              setExpanded(next);
              onExpandedChange?.(next);
            }
          }}
        >
          <span className="shrink-0 font-normal">{foldTitle}</span>
          {live && liveLabel ? (
            <>
              <span aria-hidden="true" className="shrink-0">
                ·
              </span>
              <span className="min-w-0 truncate">{liveLabel}</span>
            </>
          ) : null}
          {expandable ? (
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3.5 shrink-0 text-muted-foreground/75 transition-transform group-hover/work-fold:text-foreground",
                expanded && "rotate-90",
              )}
            />
          ) : null}
          {summaryText && !live ? (
            <span className="ml-auto min-w-0 truncate text-xs text-muted-foreground/70">
              {summaryText}
            </span>
          ) : null}
        </button>
      </div>
      {expanded && expandable ? (
        <div className="flex flex-col gap-1 py-1">
          {hasReasoning ? <ThoughtRow reasoning={trimmedReasoning} /> : null}
          {start > 0 ? (
            <Button
              size="sm"
              variant="ghost"
              className="h-6 self-start px-2 text-xs text-muted-foreground hover:text-foreground"
              onClick={() => setWindowStart(Math.max(0, start - PAGE_SIZE))}
            >
              {t("Show earlier entries")}
            </Button>
          ) : null}
          {entries.length > 0 ? (
            <ul className="flex min-w-0 flex-col gap-0.5">
              {entries.map((tool) => (
                <EntryRow
                  key={tool.tool_call_id}
                  tool={tool}
                  getBlob={getBlob}
                  onOpenDiff={onOpenDiff}
                  onOpenFile={onOpenFile}
                  onOpenToolCall={onOpenToolCall}
                  onOpenBlob={onOpenBlob}
                />
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
    </div>
  );
});

export type ToolGroupRowProps = {
  tools: ToolCallProgress[];
  /** True when every call in this group is a `file_change` edit. */
  editOnly?: boolean;
  /** True while one or more calls in this group are actively streaming. */
  live?: boolean;
  startedAt?: number | null;
  finishedAt?: number | null;
  timestamp?: number | null;
  defaultExpanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
  getBlob?: (sha256: string) => Promise<Blob>;
  onOpenDiff?: (path: string) => void;
  onOpenFile?: OpenFileHandler;
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  onOpenBlob?: (sha256: string, label: string) => void;
};

/**
 * Inline tool-group row aligned to the shared 30px work-row axis.
 * - Pure `file_change` groups expand to the deduplicated file list with
 *   per-file `+additions / -deletions` and inline unified git diff.
 * - All other groups expand to Braid's rich per-tool `EntryRow` list, keeping
 *   brief context on every row and detailed inspection on click.
 */
export const ToolGroupRow = memo(function ToolGroupRow({
  tools,
  editOnly = false,
  live = false,
  startedAt,
  finishedAt,
  timestamp,
  defaultExpanded = false,
  onExpandedChange,
  getBlob,
  onOpenDiff,
  onOpenFile,
  onOpenToolCall,
  onOpenBlob,
}: ToolGroupRowProps) {
  const { language, t } = useI18n();
  const [expanded, setExpanded] = useState(defaultExpanded);
  const [windowStart, setWindowStart] = useState<number | null>(null);
  const workspaceRoot = useWorkspaceRoot();

  const hasRunning = live || tools.some((tool) => tool.status === "running");
  const liveNow = useSharedClock(hasRunning);

  const isEditGroup =
    editOnly || tools.every((tool) => tool.category === "file_change");
  const {
    changedFiles,
    totalAdditions,
    totalDeletions,
    ordered,
    counts,
    parts,
  } = useMemo(() => {
    const files = isEditGroup
      ? aggregateChangedFiles(tools, workspaceRoot)
      : [];
    const additions = files.reduce((sum, item) => sum + item.additions, 0);
    const deletions = files.reduce((sum, item) => sum + item.deletions, 0);
    const sorted = chronological(tools);
    const nextCounts = collectCounts(sorted);
    return {
      changedFiles: files,
      totalAdditions: additions,
      totalDeletions: deletions,
      ordered: sorted,
      counts: nextCounts,
      parts: summaryParts(nextCounts, t).join(" · "),
    };
  }, [isEditGroup, tools, workspaceRoot, t, language]);

  if (tools.length === 0) {
    return null;
  }
  const { text: duration, subSecond: durationSubSecond } = elapsedDuration(
    ordered,
    startedAt,
    finishedAt ?? (hasRunning ? liveNow : null),
    t,
  );
  const liveDuration = duration && !durationSubSecond ? duration : null;
  const liveLabel = hasRunning ? liveActivityLabel(ordered, t) : null;
  const livePrefix = liveDuration
    ? t("Working for {duration}", { duration: liveDuration })
    : t("Working");
  const liveHeader = liveLabel
    ? t("{prefix} · {label}", { prefix: livePrefix, label: liveLabel })
    : livePrefix;

  const headerLabel = isEditGroup
    ? hasRunning
      ? liveHeader
      : changedFiles.length > 0
        ? changedFiles.length === 1
          ? t("Edited {count} file", { count: changedFiles.length })
          : t("Edited {count} files", { count: changedFiles.length })
        : ordered.length === 1
          ? t("Edited {count} file", { count: ordered.length })
          : t("Edited {count} files", { count: ordered.length })
    : hasRunning
      ? liveHeader
      : naturalSummary(counts, false, t) ||
        t("Used {count} tools", { count: ordered.length });

  const rowTimestamp =
    timestamp ??
    ordered[ordered.length - 1]?.finished_at ??
    ordered[0]?.started_at ??
    null;
  const timeLabel = formatMessageTime(rowTimestamp);

  const total = ordered.length;
  const initialStart = Math.max(0, total - PAGE_SIZE);
  const start =
    windowStart === null ? initialStart : Math.min(windowStart, initialStart);
  const windowSize = Math.min(MAX_WINDOW, total);
  const entries = ordered.slice(start, start + windowSize);
  const ariaLabel = t("{title}. Work log: {work}. Elapsed {elapsed}.", {
    title: headerLabel,
    work: parts || t("tool calls"),
    elapsed: duration ?? t("no duration"),
  });

  return (
    <div
      data-work-fold
      data-tool-group={isEditGroup ? "edit" : "work"}
      className="group/tool-group min-w-0 px-0.5 py-0.5"
    >
      <button
        type="button"
        data-work-log-summary
        aria-expanded={expanded}
        aria-label={ariaLabel}
        onClick={() => {
          const next = !expanded;
          setExpanded(next);
          onExpandedChange?.(next);
        }}
        className="flex min-h-6 w-full items-center gap-1.5 rounded-md py-0.5 text-left text-sm leading-relaxed text-muted-foreground select-none transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-focus/70"
      >
        <span className="flex w-6 shrink-0 items-center justify-center">
          {hasRunning ? (
            <Spinner size="md" className="text-accent" />
          ) : isEditGroup ? (
            <FilePenLine
              aria-hidden="true"
              className="size-4 text-warning/90"
            />
          ) : (
            <Wrench
              aria-hidden="true"
              className="size-4 text-muted-foreground/75"
            />
          )}
        </span>
        <span
          className={cn(
            "min-w-0 flex-1 truncate",
            hasRunning
              ? "braid-thinking-shimmer font-medium"
              : "font-normal text-muted-foreground group-hover/tool-group:text-foreground",
          )}
        >
          {headerLabel}
        </span>
        <span className="flex shrink-0 items-center gap-2 pl-2">
          {isEditGroup && changedFiles.length > 0 ? (
            <span className="inline-flex items-center gap-1 font-mono text-2xs tabular-nums">
              <span className="text-success">+{totalAdditions}</span>
              <span className="text-danger">-{totalDeletions}</span>
            </span>
          ) : null}
          {timeLabel ? (
            <time className="text-xs tabular-nums whitespace-nowrap text-muted-foreground/70 opacity-0 transition-opacity duration-150 group-hover/tool-group:opacity-100 group-focus-within/tool-group:opacity-100">
              {timeLabel}
            </time>
          ) : null}
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 text-muted-foreground/55 transition-transform duration-200",
              expanded && "rotate-90 text-muted-foreground",
            )}
          />
        </span>
      </button>

      {expanded ? (
        <div className="ms-7.5 mt-1 mb-1 flex flex-col gap-1 border-l border-border/50 py-1 pl-2.5">
          {isEditGroup && changedFiles.length > 0 ? (
            <div className="flex flex-col gap-0.5">
              {changedFiles.map((entry) => (
                <ExpandableFileDiffRow
                  key={entry.path}
                  entry={entry}
                  onOpenFile={onOpenFile}
                  onOpenDiff={onOpenDiff}
                />
              ))}
            </div>
          ) : (
            <>
              {start > 0 ? (
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 self-start px-2 text-xs text-muted-foreground hover:text-foreground"
                  onClick={() => setWindowStart(Math.max(0, start - PAGE_SIZE))}
                >
                  {t("Show earlier entries")}
                </Button>
              ) : null}
              <ul className="flex min-w-0 flex-col gap-0.5">
                {entries.map((tool) => (
                  <EntryRow
                    key={tool.tool_call_id}
                    tool={tool}
                    getBlob={getBlob}
                    onOpenDiff={onOpenDiff}
                    onOpenFile={onOpenFile}
                    onOpenToolCall={onOpenToolCall}
                    onOpenBlob={onOpenBlob}
                  />
                ))}
              </ul>
            </>
          )}
        </div>
      ) : null}
    </div>
  );
});
