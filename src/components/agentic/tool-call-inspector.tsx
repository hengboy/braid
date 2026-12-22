import type { ToolCallCategory, ToolCallProgress } from "@braid/protocol-ts";
import {
  Check,
  CheckCircle2,
  Circle,
  Copy,
  ExternalLink,
  FileDiff,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { useT } from "@/lib/i18n";
import { isHttpUrl } from "@/lib/url";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { Spinner } from "../ui/spinner";
import { BlobOutput } from "./blob-output";
import { UnifiedDiffView } from "./changed-files-summary";
import { HighlightedCode } from "./code-block";
import {
  FilePreview,
  normalizeWorkspacePath,
  toolFilePath,
  useWorkspaceRoot,
} from "./file-preview";
import type { OpenFileHandler } from "./open-file";
import { useSessionLinkOpener } from "./session-link-context";
import { extractToolFileDiffs, type FileDiffEntry } from "./tool-diff";
import { prettyToolInput, toolInputField, toolInputObject } from "./tool-input";

export type ToolCallInspectorProps = {
  tool: ToolCallProgress;
  getBlob?: (sha256: string) => Promise<Blob>;
  /** Opens the review tab focused on one changed path. */
  onOpenDiff?: (path: string) => void;
  /** Opens a referenced workspace file in a dedicated file tab. */
  onOpenFile?: OpenFileHandler;
  /** Opens spilled output in a dedicated blob viewer tab. */
  onOpenBlob?: (sha256: string, label: string) => void;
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
  return value?.trim() ? value : fallback;
}

function Section({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-1">
      <span className="text-3xs font-medium tracking-[0.06em] text-muted-foreground/85 uppercase">
        {label}
      </span>
      {children}
    </div>
  );
}

function looksLikeJson(text: string): boolean {
  const trimmed = text.trim();
  return (
    (trimmed.startsWith("{") && trimmed.endsWith("}")) ||
    (trimmed.startsWith("[") && trimmed.endsWith("]"))
  );
}

function EvidenceCode({ text, language }: { text: string; language?: string }) {
  return (
    <pre className="chat-code-scroll max-h-40 overflow-auto break-all whitespace-pre-wrap rounded-md border border-border/45 bg-surface/80 px-2.5 py-2 font-mono text-xs leading-relaxed text-foreground/90 select-text">
      {language ? (
        <HighlightedCode
          code={text}
          language={language}
          className="text-xs leading-relaxed"
        />
      ) : (
        text
      )}
    </pre>
  );
}

function EmptyNote({ text }: { text: string }) {
  return <p className="text-xs text-muted-foreground">{text}</p>;
}

function CommandEvidence({
  tool,
  getBlob,
  onOpenBlob,
}: {
  tool: ToolCallProgress;
  getBlob?: (sha256: string) => Promise<Blob>;
  onOpenBlob?: (sha256: string, label: string) => void;
}) {
  const t = useT();
  const [copied, setCopied] = useState<"idle" | "ok" | "failed">("idle");
  const command = valueOr(tool.input, t(NOT_PROVIDED));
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
      <Section label={t("Command")}>
        <EvidenceCode
          text={command}
          language={tool.input ? "shellscript" : undefined}
        />
        <div className="flex items-center gap-2">
          <Button
            size="sm"
            variant="ghost"
            className="h-6 gap-1 self-start px-2 text-2xs text-muted-foreground hover:text-foreground"
            disabled={!tool.input}
            onClick={() => void copy()}
          >
            {copied === "ok" ? (
              <Check className="size-3 text-success" aria-hidden="true" />
            ) : (
              <Copy className="size-3" aria-hidden="true" />
            )}
            <span>{t("Copy command")}</span>
          </Button>
          {copied === "ok" ? (
            <span className="text-2xs text-success">{t("Copied")}</span>
          ) : null}
          {copied === "failed" ? (
            <span className="text-2xs text-danger">{t("Copy failed")}</span>
          ) : null}
        </div>
      </Section>
      <Section label={t("Terminal output")}>
        {tool.output_preview ? (
          <EvidenceCode text={tool.output_preview} />
        ) : (
          <EmptyNote text={t(NO_CONTENT)} />
        )}
      </Section>
      {tool.exit_code != null ? (
        <Badge
          className="self-start"
          tone={tool.exit_code === 0 ? "success" : "danger"}
        >
          {t("exit {code}", { code: tool.exit_code })}
        </Badge>
      ) : (
        <p className="text-xs text-muted-foreground">
          {t("Exit code {value}", { value: t(NOT_PROVIDED) })}
        </p>
      )}
      {tool.blob_sha256 && getBlob ? (
        <BlobOutput
          sha256={tool.blob_sha256}
          label={t("Expand output")}
          getBlob={getBlob}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
    </>
  );
}

function FileReadEvidence({
  tool,
  getBlob,
  onOpenBlob,
}: {
  tool: ToolCallProgress;
  getBlob?: (sha256: string) => Promise<Blob>;
  onOpenBlob?: (sha256: string, label: string) => void;
}) {
  const t = useT();
  const workspaceRoot = useWorkspaceRoot();
  const path = normalizeWorkspacePath(toolFilePath(tool), workspaceRoot);
  return (
    <>
      <Section label={t("File path")}>
        <EvidenceCode text={valueOr(path, t(NOT_PROVIDED))} />
      </Section>
      <Section label={t("File preview")}>
        {path ? (
          <FilePreview path={path} />
        ) : (
          <EmptyNote text={t("No workspace file path reported.")} />
        )}
      </Section>
      <Section label={t("Content preview")}>
        {tool.output_preview ? (
          <EvidenceCode text={tool.output_preview} />
        ) : (
          <EmptyNote text={t(NO_CONTENT)} />
        )}
      </Section>
      {tool.blob_sha256 && getBlob ? (
        <BlobOutput
          sha256={tool.blob_sha256}
          label={t("Expand content")}
          getBlob={getBlob}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
    </>
  );
}

function FileChangeRow({
  file,
  onOpenFile,
  onOpenDiff,
}: {
  file: FileDiffEntry;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path: string) => void;
}) {
  const t = useT();
  const path = file.path;
  return (
    <div className="flex flex-col gap-1.5 rounded-lg border border-border/50 bg-surface/50 p-2.5">
      <div className="flex flex-wrap items-center gap-2">
        {onOpenFile ? (
          <button
            type="button"
            aria-label={t("Open {path} in a tab", { path })}
            title={path}
            onClick={(event) =>
              onOpenFile(path, null, {
                external: event.metaKey || event.ctrlKey,
              })
            }
            className="min-w-0 truncate text-left font-mono text-xs text-accent underline-offset-2 hover:underline"
          >
            {path}
          </button>
        ) : (
          <EvidenceCode text={path} />
        )}
        <span className="inline-flex items-center gap-1.5 font-mono text-xs tabular-nums">
          <Badge tone="success">+{file.additions}</Badge>
          <Badge tone="danger">-{file.deletions}</Badge>
        </span>
      </div>
      {file.diff ? (
        <div className="overflow-hidden rounded-md border border-border/45">
          <UnifiedDiffView diff={file.diff} />
        </div>
      ) : (
        <EmptyNote text={t("No diff text available.")} />
      )}
      <Button
        size="sm"
        variant="ghost"
        className="h-6 gap-1.5 self-start px-2 text-2xs text-muted-foreground hover:text-foreground"
        disabled={!onOpenDiff}
        onClick={() => onOpenDiff?.(path)}
      >
        <FileDiff className="size-3" aria-hidden="true" />
        <span>{t("Open diff for {path}", { path })}</span>
      </Button>
    </div>
  );
}

function FileChangeEvidence({
  tool,
  onOpenFile,
  onOpenDiff,
}: {
  tool: ToolCallProgress;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path: string) => void;
}) {
  const t = useT();
  const workspaceRoot = useWorkspaceRoot();
  const files = extractToolFileDiffs(tool, workspaceRoot);
  return (
    <Section label={t("Changed files")}>
      {files.length === 0 ? (
        <EmptyNote text={t("No file changes reported.")} />
      ) : (
        <div className="flex flex-col gap-2">
          {files.map((file) => (
            <FileChangeRow
              key={file.path}
              file={file}
              onOpenFile={onOpenFile}
              onOpenDiff={onOpenDiff}
            />
          ))}
        </div>
      )}
    </Section>
  );
}

function FileSearchEvidence({
  tool,
  onOpenFile,
}: {
  tool: ToolCallProgress;
  onOpenFile?: OpenFileHandler;
}) {
  const t = useT();
  const workspaceRoot = useWorkspaceRoot();
  const search = tool.metadata?.search;
  return (
    <>
      <Section label={t("Pattern")}>
        <EvidenceCode
          text={valueOr(search?.pattern ?? tool.input, t(NOT_PROVIDED))}
        />
      </Section>
      <Section label={t("Matches")}>
        {search && search.matches.length > 0 ? (
          <ul className="chat-code-scroll max-h-40 overflow-auto rounded-md border border-border/45 bg-surface/80 p-2 font-mono text-xs leading-relaxed text-foreground/90">
            {search.matches.map((match) => {
              const normalized =
                normalizeWorkspacePath(match, workspaceRoot) ?? match;
              return (
                <li key={match} className="break-all py-0.5">
                  {onOpenFile ? (
                    <button
                      type="button"
                      className="text-left text-accent hover:underline"
                      onClick={(event) =>
                        onOpenFile(normalized, null, {
                          external: event.metaKey || event.ctrlKey,
                        })
                      }
                    >
                      {match}
                    </button>
                  ) : (
                    match
                  )}
                </li>
              );
            })}
          </ul>
        ) : (
          <EmptyNote text={t("No matches reported.")} />
        )}
      </Section>
    </>
  );
}

function WebSearchEvidence({ tool }: { tool: ToolCallProgress }) {
  const t = useT();
  const opener = useSessionLinkOpener();
  const web = tool.metadata?.web;
  return (
    <>
      <Section label={t("Query")}>
        <EvidenceCode
          text={valueOr(web?.query ?? tool.input, t(NOT_PROVIDED))}
        />
      </Section>
      <Section label={t("Results")}>
        {web && web.results.length > 0 ? (
          <ul className="flex flex-col gap-1.5">
            {web.results.map((result) => (
              <li key={`${result.url}-${result.title}`} className="min-w-0">
                {isHttpUrl(result.url) ? (
                  <a
                    href={result.url}
                    target={opener ? undefined : "_blank"}
                    rel="noopener noreferrer"
                    onClick={(event) => {
                      if (opener?.(result.url)) {
                        event.preventDefault();
                      }
                    }}
                    onAuxClick={(event) => {
                      if (event.button === 1 && opener?.(result.url)) {
                        event.preventDefault();
                      }
                    }}
                    className="inline-flex items-center gap-1 break-all font-medium text-accent hover:underline"
                  >
                    <span>{result.title || result.url}</span>
                    <ExternalLink
                      className="size-3 shrink-0 opacity-75"
                      aria-hidden="true"
                    />
                  </a>
                ) : (
                  <span className="break-all font-mono text-xs">
                    {result.title || result.url}
                  </span>
                )}
                {result.snippet ? (
                  <p className="mt-0.5 text-xs leading-relaxed text-muted-foreground">
                    {result.snippet}
                  </p>
                ) : null}
              </li>
            ))}
          </ul>
        ) : (
          <EmptyNote text={t("No results reported.")} />
        )}
      </Section>
    </>
  );
}

function WebFetchEvidence({ tool }: { tool: ToolCallProgress }) {
  const t = useT();
  const opener = useSessionLinkOpener();
  const web = tool.metadata?.web;
  const url = web?.url ?? tool.input;
  return (
    <>
      <Section label={t("URL")}>
        {url ? (
          isHttpUrl(url) ? (
            <a
              href={url}
              target={opener ? undefined : "_blank"}
              rel="noopener noreferrer"
              onClick={(event) => {
                if (opener?.(url)) {
                  event.preventDefault();
                }
              }}
              onAuxClick={(event) => {
                if (event.button === 1 && opener?.(url)) {
                  event.preventDefault();
                }
              }}
              className="inline-flex items-center gap-1 break-all font-mono text-xs text-accent hover:underline"
            >
              <span>{url}</span>
              <ExternalLink
                className="size-3 shrink-0 opacity-75"
                aria-hidden="true"
              />
            </a>
          ) : (
            <EvidenceCode text={url} />
          )
        ) : (
          <EmptyNote text={t(NOT_PROVIDED)} />
        )}
      </Section>
      <Section label={t("Fetched content")}>
        {web?.content ? (
          <EvidenceCode text={web.content} />
        ) : (
          <EmptyNote text={t(NO_CONTENT)} />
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
  const t = useT();
  const todos = tool.metadata?.todos ?? [];
  return (
    <Section label={t("Steps")}>
      {todos.length === 0 ? (
        <EmptyNote text={t("No todo steps reported.")} />
      ) : (
        <ul className="flex flex-col gap-1">
          {todos.map((todo) => (
            <li
              key={todo.text}
              className="flex items-center justify-between gap-2 rounded-md border border-border/45 bg-surface/50 px-2.5 py-1.5"
            >
              <span className="flex min-w-0 items-center gap-2 break-all text-xs text-foreground/90">
                {todo.status === "completed" ? (
                  <CheckCircle2
                    className="size-3.5 shrink-0 text-success"
                    aria-hidden="true"
                  />
                ) : todo.status === "in_progress" ? (
                  <Spinner size="md" className="shrink-0 text-accent" />
                ) : (
                  <Circle
                    className="size-3.5 shrink-0 text-muted-foreground/70"
                    aria-hidden="true"
                  />
                )}
                <span>{todo.text}</span>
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
                {TODO_STATUS_LABEL[todo.status]
                  ? t(TODO_STATUS_LABEL[todo.status] ?? todo.status)
                  : todo.status}
              </Badge>
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

function SubagentEvidence({ tool }: { tool: ToolCallProgress }) {
  const t = useT();
  return (
    <>
      <Section label={t("Subagent")}>
        <EvidenceCode
          text={valueOr(tool.title ?? tool.name, t(NOT_PROVIDED))}
        />
      </Section>
      <Section label={t("Prompt")}>
        {tool.input ? (
          <EvidenceCode
            text={tool.input}
            language={looksLikeJson(tool.input) ? "json" : undefined}
          />
        ) : (
          <EmptyNote text={t(NOT_PROVIDED)} />
        )}
      </Section>
    </>
  );
}

function SkillEvidence({ tool }: { tool: ToolCallProgress }) {
  const t = useT();
  const skill = tool.metadata?.skill;
  const inputName = toolInputField(tool.input, ["id", "name", "skill"]);
  const outputName =
    tool.output_preview?.match(/<skill_content[^>]*\bname="([^"]+)"/)?.[1] ??
    null;
  const resolvedName = skill?.name ?? inputName ?? outputName ?? tool.name;
  const args = skill?.arguments ?? prettyToolInput(tool.input);
  return (
    <>
      <Section label={t("Skill")}>
        <EvidenceCode text={valueOr(resolvedName, t(NOT_PROVIDED))} />
      </Section>
      <Section label={t("Arguments")}>
        {args ? (
          <EvidenceCode
            text={args}
            language={looksLikeJson(args) ? "json" : undefined}
          />
        ) : (
          <EmptyNote text={t("No arguments provided.")} />
        )}
      </Section>
    </>
  );
}

function GenericEvidence({ tool }: { tool: ToolCallProgress }) {
  const t = useT();
  const workspaceRoot = useWorkspaceRoot();
  const path = normalizeWorkspacePath(toolFilePath(tool), workspaceRoot);
  const code = toolInputField(tool.input, ["code"]);
  const description = toolInputField(tool.input, ["description", "summary"]);
  const argumentsText = prettyToolInput(tool.input);
  return (
    <>
      {description ? (
        <Section label={t("Description")}>
          <p className="break-words text-xs leading-relaxed text-foreground/90">
            {description}
          </p>
        </Section>
      ) : null}
      {code ? (
        <Section label={t("Code")}>
          <EvidenceCode text={code} language="javascript" />
        </Section>
      ) : argumentsText ? (
        <Section label={t("Arguments")}>
          <EvidenceCode
            text={argumentsText}
            language={toolInputObject(tool.input) ? "json" : undefined}
          />
        </Section>
      ) : (
        <EmptyNote text={t("No arguments provided.")} />
      )}
      {path ? (
        <Section label={t("File preview")}>
          <FilePreview path={path} />
        </Section>
      ) : null}
      {tool.input_truncated ? (
        <p className="text-xs text-warning">{t("Arguments were truncated.")}</p>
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
  "skill",
  "dynamic",
  "unknown",
]);

/**
 * What the expanded record is, before its evidence: the shared category, the provider's own tool
 * name and the derived title, so a row never opens into an unexplained monospace blob.
 */
function ToolHeader({ tool }: { tool: ToolCallProgress }) {
  const t = useT();
  const category = tool.category ?? "unknown";
  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-border/40 pb-2">
      <Badge
        tone="neutral"
        className="px-1.5 py-0 text-3xs tracking-[0.04em] uppercase"
      >
        {t(TOOL_CATEGORY_LABEL[category])}
      </Badge>
      <span className="break-all font-mono text-2xs text-muted-foreground">
        {valueOr(tool.name, t("unknown"))}
      </span>
    </div>
  );
}

/**
 * Category-specific evidence of one expanded tool entry. Every optional field
 * degrades to a neutral label, and every long value sits in a bounded
 * monospace block so a path, command or diff never widens the timeline.
 */
export function ToolCallInspector({
  tool,
  getBlob,
  onOpenDiff,
  onOpenFile,
  onOpenBlob,
}: ToolCallInspectorProps) {
  const t = useT();
  const category = tool.category ?? "unknown";
  return (
    <div className="flex flex-col gap-2.5 text-xs">
      <ToolHeader tool={tool} />
      {category === "command" ? (
        <CommandEvidence
          tool={tool}
          getBlob={getBlob}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
      {category === "file_read" ? (
        <FileReadEvidence
          tool={tool}
          getBlob={getBlob}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
      {category === "file_change" ? (
        <FileChangeEvidence
          tool={tool}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff}
        />
      ) : null}
      {category === "file_search" ? (
        <FileSearchEvidence tool={tool} onOpenFile={onOpenFile} />
      ) : null}
      {category === "web_search" ? <WebSearchEvidence tool={tool} /> : null}
      {category === "web_fetch" ? <WebFetchEvidence tool={tool} /> : null}
      {category === "todo_list" ? <TodoEvidence tool={tool} /> : null}
      {category === "subagent" ? <SubagentEvidence tool={tool} /> : null}
      {category === "skill" ? <SkillEvidence tool={tool} /> : null}
      {category === "dynamic" || category === "unknown" ? (
        <GenericEvidence tool={tool} />
      ) : null}
      {category === "context_compaction" ? (
        <Section label={t("Context compaction")}>
          <p className="text-xs text-muted-foreground">
            {tool.output_preview ?? t(NO_CONTENT)}
          </p>
        </Section>
      ) : null}
      {PREVIEW_CATEGORIES.has(category) && tool.output_preview ? (
        <Section label={t("Output")}>
          <EvidenceCode text={tool.output_preview} />
        </Section>
      ) : null}
      {tool.blob_sha256 &&
      getBlob &&
      category !== "command" &&
      category !== "file_read" ? (
        <BlobOutput
          sha256={tool.blob_sha256}
          label={t("Expand output")}
          getBlob={getBlob}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
      {tool.status === "failed" ? (
        <p className="text-xs text-danger">
          {t("This tool reported a failure.")}
        </p>
      ) : null}
    </div>
  );
}
