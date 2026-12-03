import type {
  ToolCallCategory,
  ToolCallProgress,
  ToolFileChange,
} from "@braid/protocol-ts";
import { type ReactNode, useState } from "react";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { BlobOutput } from "./blob-output";
import {
  FilePreview,
  normalizeWorkspacePath,
  toolFilePath,
  useWorkspaceRoot,
} from "./file-preview";

export type ToolCallInspectorProps = {
  tool: ToolCallProgress;
  getBlob?: (sha256: string) => Promise<Blob>;
  /** Opens the review drawer focused on one changed path. */
  onOpenDiff?: (path: string) => void;
};

const NOT_PROVIDED = "Not provided";
const NO_CONTENT = "No content available";

/** Category label shown on an entry header and inside its evidence panel. */
export const TOOL_CATEGORY_LABEL: Record<ToolCallCategory, string> = {
  command: "Command",
  file_read: "File read",
  file_change: "File change",
  file_search: "File search",
  web_search: "Web search",
  web_fetch: "Web fetch",
  todo_list: "Todo list",
  subagent: "Subagent",
  context_compaction: "Context compaction",
  skill: "Skill",
  dynamic: "Dynamic",
  unknown: "Tool",
};

/** Reads a possibly-missing string, falling back to a neutral label. */
function valueOr(value: string | null | undefined, fallback: string): string {
  return value && value.trim() ? value : fallback;
}

/** Whether a recorded URL may become a navigable link. */
function isHttpUrl(raw: string): boolean {
  try {
    const url = new URL(raw);
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}

function Section({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-1">
      <span className="text-[0.65rem] font-medium tracking-[0.06em] text-muted-foreground uppercase">
        {label}
      </span>
      {children}
    </div>
  );
}

function CodeBlock({ text }: { text: string }) {
  return (
    <pre className="max-h-40 overflow-auto break-all whitespace-pre-wrap rounded-md bg-surface-muted p-2 font-mono text-xs text-foreground">
      {text}
    </pre>
  );
}

function EmptyNote({ text }: { text: string }) {
  return <p className="text-xs text-muted-foreground">{text}</p>;
}

function CommandEvidence({
  tool,
  getBlob,
}: {
  tool: ToolCallProgress;
  getBlob?: (sha256: string) => Promise<Blob>;
}) {
  const [copied, setCopied] = useState<"idle" | "ok" | "failed">("idle");
  const command = valueOr(tool.input, NOT_PROVIDED);
  const copy = async () => {
    if (!tool.input) {
      return;
    }
    try {
      await navigator.clipboard.writeText(tool.input);
      setCopied("ok");
    } catch {
      setCopied("failed");
    }
  };
  return (
    <>
      <Section label="Command">
        <CodeBlock text={command} />
        <div className="flex items-center gap-2">
          <Button
            size="sm"
            variant="outline"
            className="self-start"
            disabled={!tool.input}
            onClick={() => void copy()}
          >
            Copy command
          </Button>
          {copied === "ok" ? (
            <span className="text-xs text-muted-foreground">Copied</span>
          ) : null}
          {copied === "failed" ? (
            <span className="text-xs text-danger">Copy failed</span>
          ) : null}
        </div>
      </Section>
      <Section label="Terminal output">
        {tool.output_preview ? (
          <CodeBlock text={tool.output_preview} />
        ) : (
          <EmptyNote text={NO_CONTENT} />
        )}
      </Section>
      {tool.exit_code != null ? (
        <Badge tone={tool.exit_code === 0 ? "success" : "danger"}>
          exit {tool.exit_code}
        </Badge>
      ) : (
        <p className="text-xs text-muted-foreground">
          Exit code {NOT_PROVIDED}
        </p>
      )}
      {tool.blob_sha256 && getBlob ? (
        <BlobOutput
          sha256={tool.blob_sha256}
          label="Expand output"
          getBlob={getBlob}
        />
      ) : null}
    </>
  );
}

function FileReadEvidence({
  tool,
  getBlob,
}: {
  tool: ToolCallProgress;
  getBlob?: (sha256: string) => Promise<Blob>;
}) {
  const workspaceRoot = useWorkspaceRoot();
  const path = normalizeWorkspacePath(toolFilePath(tool), workspaceRoot);
  return (
    <>
      <Section label="File path">
        <CodeBlock text={valueOr(path, NOT_PROVIDED)} />
      </Section>
      <Section label="File preview">
        {path ? (
          <FilePreview path={path} />
        ) : (
          <EmptyNote text="No workspace file path reported." />
        )}
      </Section>
      <Section label="Content preview">
        {tool.output_preview ? (
          <CodeBlock text={tool.output_preview} />
        ) : (
          <EmptyNote text={NO_CONTENT} />
        )}
      </Section>
      {tool.blob_sha256 && getBlob ? (
        <BlobOutput
          sha256={tool.blob_sha256}
          label="Expand content"
          getBlob={getBlob}
        />
      ) : null}
    </>
  );
}

function FileChangeRow({
  file,
  onOpenDiff,
}: {
  file: ToolFileChange;
  onOpenDiff?: (path: string) => void;
}) {
  const workspaceRoot = useWorkspaceRoot();
  const path = normalizeWorkspacePath(file.path, workspaceRoot) ?? file.path;
  return (
    <div className="flex flex-col gap-1 rounded-md border border-border/60 p-2">
      <div className="flex flex-wrap items-center gap-2">
        <CodeBlock text={path} />
        <Badge tone="success">+{file.additions ?? 0}</Badge>
        <Badge tone="danger">-{file.deletions ?? 0}</Badge>
      </div>
      {file.diff ? (
        <CodeBlock text={file.diff} />
      ) : (
        <EmptyNote text="No diff text available." />
      )}
      <Button
        size="sm"
        variant="outline"
        className="self-start"
        disabled={!onOpenDiff}
        onClick={() => onOpenDiff?.(path)}
      >
        Open diff for {path}
      </Button>
    </div>
  );
}

function FileChangeEvidence({
  tool,
  onOpenDiff,
}: {
  tool: ToolCallProgress;
  onOpenDiff?: (path: string) => void;
}) {
  const files = tool.metadata?.files ?? [];
  return (
    <Section label="Changed files">
      {files.length === 0 ? (
        <EmptyNote text="No file changes reported." />
      ) : (
        <div className="flex flex-col gap-2">
          {files.map((file) => (
            <FileChangeRow
              key={file.path}
              file={file}
              onOpenDiff={onOpenDiff}
            />
          ))}
        </div>
      )}
    </Section>
  );
}

function FileSearchEvidence({ tool }: { tool: ToolCallProgress }) {
  const search = tool.metadata?.search;
  return (
    <>
      <Section label="Pattern">
        <CodeBlock
          text={valueOr(search?.pattern ?? tool.input, NOT_PROVIDED)}
        />
      </Section>
      <Section label="Matches">
        {search && search.matches.length > 0 ? (
          <ul className="max-h-40 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-xs text-foreground">
            {search.matches.map((match) => (
              <li key={match} className="break-all">
                {match}
              </li>
            ))}
          </ul>
        ) : (
          <EmptyNote text="No matches reported." />
        )}
      </Section>
    </>
  );
}

function WebSearchEvidence({ tool }: { tool: ToolCallProgress }) {
  const web = tool.metadata?.web;
  return (
    <>
      <Section label="Query">
        <CodeBlock text={valueOr(web?.query ?? tool.input, NOT_PROVIDED)} />
      </Section>
      <Section label="Results">
        {web && web.results.length > 0 ? (
          <ul className="flex flex-col gap-1.5">
            {web.results.map((result) => (
              <li key={`${result.url}-${result.title}`} className="min-w-0">
                {isHttpUrl(result.url) ? (
                  <a
                    href={result.url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="break-all text-accent underline"
                  >
                    {result.title || result.url}
                  </a>
                ) : (
                  <span className="break-all font-mono text-xs">
                    {result.title || result.url}
                  </span>
                )}
                {result.snippet ? (
                  <p className="text-xs text-muted-foreground">
                    {result.snippet}
                  </p>
                ) : null}
              </li>
            ))}
          </ul>
        ) : (
          <EmptyNote text="No results reported." />
        )}
      </Section>
    </>
  );
}

function WebFetchEvidence({ tool }: { tool: ToolCallProgress }) {
  const web = tool.metadata?.web;
  const url = web?.url ?? tool.input;
  return (
    <>
      <Section label="URL">
        {url ? (
          isHttpUrl(url) ? (
            <a
              href={url}
              target="_blank"
              rel="noopener noreferrer"
              className="break-all font-mono text-xs text-accent underline"
            >
              {url}
            </a>
          ) : (
            <CodeBlock text={url} />
          )
        ) : (
          <EmptyNote text={NOT_PROVIDED} />
        )}
      </Section>
      <Section label="Fetched content">
        {web?.content ? (
          <CodeBlock text={web.content} />
        ) : (
          <EmptyNote text={NO_CONTENT} />
        )}
      </Section>
    </>
  );
}

const TODO_STATUS_LABEL: Record<string, string> = {
  pending: "pending",
  in_progress: "in progress",
  completed: "completed",
  unknown: "unknown",
};

function TodoEvidence({ tool }: { tool: ToolCallProgress }) {
  const todos = tool.metadata?.todos ?? [];
  return (
    <Section label="Steps">
      {todos.length === 0 ? (
        <EmptyNote text="No todo steps reported." />
      ) : (
        <ul className="flex flex-col gap-1">
          {todos.map((todo) => (
            <li
              key={todo.text}
              className="flex items-center justify-between gap-2 rounded-md border border-border/60 px-2 py-1"
            >
              <span className="min-w-0 break-all text-xs text-foreground">
                {todo.text}
              </span>
              <Badge
                tone={
                  todo.status === "completed"
                    ? "success"
                    : todo.status === "in_progress"
                      ? "info"
                      : "neutral"
                }
              >
                {TODO_STATUS_LABEL[todo.status] ?? todo.status}
              </Badge>
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

function SubagentEvidence({ tool }: { tool: ToolCallProgress }) {
  return (
    <>
      <Section label="Subagent">
        <CodeBlock text={valueOr(tool.title ?? tool.name, NOT_PROVIDED)} />
      </Section>
      <Section label="Prompt">
        {tool.input ? (
          <CodeBlock text={tool.input} />
        ) : (
          <EmptyNote text={NOT_PROVIDED} />
        )}
      </Section>
    </>
  );
}

function SkillEvidence({ tool }: { tool: ToolCallProgress }) {
  const skill = tool.metadata?.skill;
  return (
    <>
      <Section label="Skill">
        <CodeBlock text={valueOr(skill?.name ?? tool.name, NOT_PROVIDED)} />
      </Section>
      <Section label="Arguments">
        {(skill?.arguments ?? tool.input) ? (
          <CodeBlock text={skill?.arguments ?? tool.input ?? ""} />
        ) : (
          <EmptyNote text="No arguments provided." />
        )}
      </Section>
    </>
  );
}

function GenericEvidence({ tool }: { tool: ToolCallProgress }) {
  const workspaceRoot = useWorkspaceRoot();
  const path = normalizeWorkspacePath(toolFilePath(tool), workspaceRoot);
  return (
    <>
      <Section label="Tool">
        <CodeBlock text={valueOr(tool.name, "unknown")} />
      </Section>
      <Section label="Arguments">
        {tool.input ? (
          <CodeBlock text={tool.input} />
        ) : (
          <EmptyNote text="No arguments provided." />
        )}
      </Section>
      {path ? (
        <Section label="File preview">
          <FilePreview path={path} />
        </Section>
      ) : null}
      {tool.input_truncated ? (
        <p className="text-xs text-warning">Arguments were truncated.</p>
      ) : null}
    </>
  );
}

const PREVIEW_CATEGORIES: ReadonlySet<ToolCallCategory> = new Set([
  "file_change",
  "file_search",
  "web_search",
  "web_fetch",
  "todo_list",
]);

/**
 * Category-specific evidence of one expanded tool entry. Every optional field
 * degrades to a neutral label, and every long value sits in a bounded
 * monospace block so a path, command or diff never widens the timeline.
 */
export function ToolCallInspector({
  tool,
  getBlob,
  onOpenDiff,
}: ToolCallInspectorProps) {
  const category = tool.category ?? "unknown";
  return (
    <div className="flex flex-col gap-2 text-xs">
      {category === "command" ? (
        <CommandEvidence tool={tool} getBlob={getBlob} />
      ) : null}
      {category === "file_read" ? (
        <FileReadEvidence tool={tool} getBlob={getBlob} />
      ) : null}
      {category === "file_change" ? (
        <FileChangeEvidence tool={tool} onOpenDiff={onOpenDiff} />
      ) : null}
      {category === "file_search" ? <FileSearchEvidence tool={tool} /> : null}
      {category === "web_search" ? <WebSearchEvidence tool={tool} /> : null}
      {category === "web_fetch" ? <WebFetchEvidence tool={tool} /> : null}
      {category === "todo_list" ? <TodoEvidence tool={tool} /> : null}
      {category === "subagent" ? <SubagentEvidence tool={tool} /> : null}
      {category === "skill" ? <SkillEvidence tool={tool} /> : null}
      {category === "dynamic" || category === "unknown" ? (
        <GenericEvidence tool={tool} />
      ) : null}
      {category === "context_compaction" ? (
        <Section label="Context compaction">
          <p className="text-xs text-muted-foreground">
            {tool.output_preview ?? NO_CONTENT}
          </p>
        </Section>
      ) : null}
      {PREVIEW_CATEGORIES.has(category) && tool.output_preview ? (
        <Section label="Output">
          <CodeBlock text={tool.output_preview} />
        </Section>
      ) : null}
      {tool.blob_sha256 &&
      getBlob &&
      category !== "command" &&
      category !== "file_read" ? (
        <BlobOutput
          sha256={tool.blob_sha256}
          label="Expand output"
          getBlob={getBlob}
        />
      ) : null}
      {tool.status === "failed" ? (
        <p className="text-xs text-danger">This tool reported a failure.</p>
      ) : null}
    </div>
  );
}
