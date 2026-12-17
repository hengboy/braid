import type { SubagentSummary } from "@braid/protocol-ts";
import { ChevronRight, FileDiff, FilePenLine } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { CommitFileEntry } from "./completion-report";
import type { OpenFileHandler } from "./open-file";
import {
  type AttributedFileDiff,
  type FileContributor,
  type FileDiffEntry,
  splitFilePath,
} from "./tool-diff";

/** Colorized unified git diff block shared by edit tool groups and changed-files cards. */
export function UnifiedDiffView({ diff }: { diff: string }) {
  const t = useT();
  if (!diff.trim()) {
    return (
      <p className="px-2.5 py-2 text-xs text-muted-foreground">
        {t("No unified diff available.")}
      </p>
    );
  }
  const lines = diff.replace(/\r\n/g, "\n").split("\n");
  return (
    <div className="chat-code-scroll max-h-72 overflow-auto bg-surface/80 font-mono text-xs leading-relaxed select-text">
      {lines.map((line, index) => {
        const cls = line.startsWith("@@")
          ? "bg-accent/10 text-accent py-0.5"
          : line.startsWith("+++") || line.startsWith("---")
            ? "text-muted-foreground/75"
            : line.startsWith("+")
              ? "bg-success-surface/60 text-success"
              : line.startsWith("-")
                ? "bg-danger-surface/60 text-danger"
                : "text-muted-foreground";
        return (
          <div
            key={index}
            className={cn("min-w-max px-2.5 whitespace-pre", cls)}
          >
            {line || " "}
          </div>
        );
      })}
    </div>
  );
}

export function ExpandableFileDiffRow({
  entry,
  onOpenFile,
  onOpenDiff,
}: {
  entry: FileDiffEntry;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path: string) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const { dir, base } = splitFilePath(entry.path);
  return (
    <div className="min-w-0">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => {
          onOpenFile?.(entry.path);
          setOpen((current) => !current);
        }}
        className="group/file-row flex min-h-7 w-full items-center gap-2 rounded-md px-1.5 py-1 text-left transition-colors hover:bg-surface-muted/65"
      >
        <FilePenLine
          aria-hidden="true"
          className="size-3.5 shrink-0 text-warning/90"
        />
        <span
          title={entry.path}
          className="min-w-0 flex-1 truncate font-mono text-xs"
        >
          {dir ? <span className="text-muted-foreground">{dir}</span> : null}
          <span className="font-medium text-foreground">{base}</span>
        </span>
        <span className="inline-flex shrink-0 items-center gap-2">
          {entry.isNew ? (
            <span className="rounded border border-success/35 bg-success-surface px-1 font-mono text-3xs text-success">
              {t("NEW")}
            </span>
          ) : null}
          {entry.editCount > 1 ? (
            <span className="rounded border border-border bg-surface-muted px-1 font-mono text-3xs text-muted-foreground">
              {t("{count} edits", { count: entry.editCount })}
            </span>
          ) : null}
          <span className="inline-flex items-center gap-1 font-mono text-2xs tabular-nums">
            <span className="text-success">+{entry.additions}</span>
            <span className="text-danger">-{entry.deletions}</span>
          </span>
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 text-muted-foreground/60 transition-transform",
              open && "rotate-90 text-muted-foreground",
            )}
          />
        </span>
      </button>
      {open ? (
        <div className="mt-1 mb-1.5 ml-5 overflow-hidden rounded-lg border border-border/70 bg-surface">
          <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-surface-muted/55 px-2.5 py-1.5 font-mono text-2xs text-muted-foreground">
            <span className="min-w-0 truncate">
              {entry.path}
              {entry.editCount > 1
                ? t(" · {count} edits", { count: entry.editCount })
                : ""}
            </span>
            <span className="inline-flex shrink-0 items-center gap-2">
              <span className="text-success">+{entry.additions}</span>
              <span className="text-danger">-{entry.deletions}</span>
              {onOpenDiff ? (
                <button
                  type="button"
                  onClick={() => onOpenDiff(entry.path)}
                  className="rounded px-1.5 py-0.5 font-sans text-2xs font-medium text-accent transition-colors hover:bg-accent/15"
                >
                  {t("Open diff")}
                </button>
              ) : null}
            </span>
          </div>
          <UnifiedDiffView diff={entry.diff} />
        </div>
      ) : null}
    </div>
  );
}

export type ChangedFilesScope = "turn" | "session";

type FileFilter = "all" | "main" | "subagents" | string;

/** Short label of a contributor badge. */
function contributorBadge(contributor: FileContributor, t: Translate): string {
  if (contributor.kind === "main") {
    return t("Main");
  }
  return contributor.label;
}

/** Contributor label without a duplicate "Main" badge on a subagent row. */
function contributorLabel(
  contributors: FileContributor[],
  t: Translate,
): string | null {
  const subagents = contributors.filter(
    (contributor) => contributor.kind === "subagent",
  );
  if (subagents.length === 1) {
    return subagents[0].label;
  }
  if (subagents.length > 1) {
    return t("{count} subagents", { count: subagents.length });
  }
  return null;
}

/** One contributor's operation name: a created file or an edit. */
function operationLabel(contributor: FileContributor, t: Translate): string {
  return contributor.isNew ? t("created") : t("edited");
}

/** Expanded file row: contributor detail, then one or more unified diffs. */
function AttributedFileRow({
  entry,
  onOpenFile,
  onOpenDiff,
  onOpenSubagent,
}: {
  entry: AttributedFileDiff;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path: string) => void;
  onOpenSubagent?: (subagentId: string) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const { dir, base } = splitFilePath(entry.path);
  const subagentLabelText = contributorLabel(entry.contributors, t);
  const hasMain = entry.contributors.some(
    (contributor) => contributor.kind === "main",
  );
  const sectionedDiff =
    entry.contributors.filter((contributor) => contributor.diff.trim()).length >
    1;

  return (
    <div className="min-w-0">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => {
          onOpenFile?.(entry.path);
          setOpen((current) => !current);
        }}
        className="group/file-row flex min-h-7 w-full items-center gap-2 rounded-md px-1.5 py-1 text-left transition-colors hover:bg-surface-muted/65"
      >
        <FilePenLine
          aria-hidden="true"
          className="size-3.5 shrink-0 text-warning/90"
        />
        <span
          title={entry.path}
          className="min-w-0 flex-1 truncate font-mono text-xs"
        >
          {dir ? <span className="text-muted-foreground">{dir}</span> : null}
          <span className="font-medium text-foreground">{base}</span>
        </span>
        <span className="inline-flex shrink-0 items-center gap-1.5">
          {hasMain ? (
            <span className="rounded border border-border bg-surface-muted px-1 font-mono text-3xs text-foreground">
              {t("Main")}
            </span>
          ) : null}
          {subagentLabelText ? (
            <span
              title={entry.contributors
                .filter((contributor) => contributor.kind === "subagent")
                .map((contributor) => contributor.label)
                .join(" + ")}
              className="max-w-[11rem] truncate rounded border border-accent/35 bg-accent/10 px-1 font-mono text-3xs text-accent"
            >
              {subagentLabelText}
            </span>
          ) : null}
          {entry.isNew ? (
            <span className="rounded border border-success/35 bg-success-surface px-1 font-mono text-3xs text-success">
              {t("NEW")}
            </span>
          ) : null}
          {entry.editCount > 1 ? (
            <span className="rounded border border-border bg-surface-muted px-1 font-mono text-3xs text-muted-foreground">
              {t("{count} edits", { count: entry.editCount })}
            </span>
          ) : null}
          <span className="inline-flex items-center gap-1 font-mono text-2xs tabular-nums">
            <span className="text-success">+{entry.additions}</span>
            <span className="text-danger">-{entry.deletions}</span>
          </span>
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 text-muted-foreground/60 transition-transform",
              open && "rotate-90 text-muted-foreground",
            )}
          />
        </span>
      </button>
      {open ? (
        <div className="mt-1 mb-1.5 ml-5 overflow-hidden rounded-lg border border-border/70 bg-surface">
          <div className="flex flex-wrap items-center gap-1.5 border-b border-border/70 bg-surface-muted/55 px-2.5 py-1.5 text-2xs">
            <span className="font-medium text-muted-foreground">
              {t("Contributors")}
            </span>
            {entry.contributors.map((contributor) => (
              <span
                key={`${contributor.kind}:${contributor.subagentId ?? ""}`}
                className="inline-flex max-w-full items-center gap-1 rounded border border-border/70 bg-surface px-1.5 py-0.5"
              >
                <span
                  className={cn(
                    "max-w-[9rem] truncate rounded px-1 font-mono text-3xs",
                    contributor.kind === "main"
                      ? "bg-surface-muted text-foreground"
                      : "bg-accent/10 text-accent",
                  )}
                  title={contributor.label}
                >
                  {contributorBadge(contributor, t)}
                </span>
                <span className="font-mono text-muted-foreground">
                  {operationLabel(contributor, t)} · {contributor.editCount}×
                </span>
                <span className="inline-flex items-center gap-1 font-mono tabular-nums">
                  <span className="text-success">+{contributor.additions}</span>
                  <span className="text-danger">-{contributor.deletions}</span>
                </span>
                {contributor.kind === "subagent" &&
                contributor.subagentId &&
                onOpenSubagent ? (
                  <button
                    type="button"
                    onClick={() => onOpenSubagent(contributor.subagentId ?? "")}
                    className="rounded px-1 font-sans text-3xs font-medium text-accent transition-colors hover:bg-accent/15"
                  >
                    {t("Open trace")}
                  </button>
                ) : null}
              </span>
            ))}
            <span className="ml-auto inline-flex items-center gap-2">
              <button
                type="button"
                onClick={() => onOpenDiff?.(entry.path)}
                disabled={!onOpenDiff}
                className="rounded px-1.5 py-0.5 font-sans text-2xs font-medium text-accent transition-colors hover:bg-accent/15 disabled:opacity-50"
              >
                {t("Open diff")}
              </button>
            </span>
          </div>
          {sectionedDiff ? (
            <div className="flex flex-col gap-0.5 p-1">
              {entry.contributors
                .filter((contributor) => contributor.diff.trim())
                .map((contributor) => (
                  <div
                    key={`diff:${contributor.kind}:${contributor.subagentId ?? ""}`}
                  >
                    <div className="px-1.5 py-1 font-mono text-3xs text-muted-foreground">
                      {contributorBadge(contributor, t)}
                    </div>
                    <UnifiedDiffView diff={contributor.diff} />
                  </div>
                ))}
            </div>
          ) : (
            <UnifiedDiffView diff={entry.diff} />
          )}
        </div>
      ) : null}
    </div>
  );
}

/** One filter pill, shared by the scope filters and the per-subagent filters. */
function FilterPill({
  active,
  onClick,
  children,
  tone = "neutral",
  title,
}: {
  active: boolean;
  onClick?: () => void;
  children: ReactNode;
  tone?: "neutral" | "accent";
  title?: string;
}) {
  const classes = cn(
    "inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-3xs font-medium transition-colors",
    tone === "accent"
      ? active
        ? "border-accent/50 bg-accent/15 text-accent"
        : "border-accent/30 bg-accent/5 text-accent hover:bg-accent/10"
      : active
        ? "border-border-strong bg-surface-muted text-foreground"
        : "border-border bg-surface/70 text-muted-foreground hover:text-foreground",
    onClick ? "cursor-pointer" : "cursor-default",
  );
  if (!onClick) {
    return (
      <span title={title} className={cn(classes, "border-dashed opacity-70")}>
        {children}
      </span>
    );
  }
  return (
    <button type="button" title={title} onClick={onClick} className={classes}>
      {children}
    </button>
  );
}

/** Largest subagent pill count rendered before the disclosure. */
const MAX_VISIBLE_SUBAGENT_PILLS = 6;

/**
 * Turn-end changed files summary aggregated from real `file_change` tools of
 * the main conversation and every subagent run. Deduplicates by path, totals
 * `+additions / -deletions`, filters by contributor and expands each row inline
 * to inspect its merged or per-contributor unified diff.
 */
export function ChangedFilesSummaryCard({
  files,
  sessionFiles,
  subagents = [],
  onOpenFile,
  onOpenDiff,
  onOpenSubagent,
  defaultExpanded = true,
  defaultScope = "turn",
  embed = false,
  focusRequest,
}: {
  /** Files the main conversation and this turn's child runs wrote. */
  files: AttributedFileDiff[];
  /** Whole-session files; enables the `This turn / Full session` switch. */
  sessionFiles?: AttributedFileDiff[] | null;
  /** Child runs, so a read-only run can still show a dashed `· 0` pill. */
  subagents?: readonly SubagentSummary[];
  /** Opens one changed file's content in the right-hand workbench file tab. */
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
  onOpenSubagent?: (subagentId: string) => void;
  defaultExpanded?: boolean;
  defaultScope?: ChangedFilesScope;
  /** Renders inside the completion card without its own outer surface. */
  embed?: boolean;
  /** A caller bump focused on the subagent filter (e.g. from the completion header). */
  focusRequest?: number;
}) {
  const t = useT();
  const scopeSwitch = Boolean(sessionFiles);
  const [expanded, setExpanded] = useState(defaultExpanded);
  const [scope, setScope] = useState<ChangedFilesScope>(
    scopeSwitch ? defaultScope : "turn",
  );
  const [filter, setFilter] = useState<FileFilter>("all");
  const [showAllSubagents, setShowAllSubagents] = useState(false);
  useEffect(() => {
    if (focusRequest === undefined) {
      return;
    }
    setExpanded(true);
    setFilter("subagents");
  }, [focusRequest]);

  const active = scope === "session" && sessionFiles ? sessionFiles : files;
  if (active.length === 0 && !sessionFiles?.length) {
    return null;
  }

  const subagentContributors = new Map<
    string,
    { label: string; count: number }
  >();
  for (const file of active) {
    for (const contributor of file.contributors) {
      if (contributor.kind !== "subagent" || !contributor.subagentId) {
        continue;
      }
      const known = subagentContributors.get(contributor.subagentId);
      if (known) {
        known.count += 1;
      } else {
        subagentContributors.set(contributor.subagentId, {
          label: contributor.label,
          count: 1,
        });
      }
    }
  }
  const mainCount = active.filter((file) =>
    file.contributors.some((contributor) => contributor.kind === "main"),
  ).length;
  const subagentFiles = active.filter((file) =>
    file.contributors.some((contributor) => contributor.kind === "subagent"),
  ).length;
  const hasSubagents =
    subagentContributors.size > 0 ||
    subagents.some((run) => run.changed_files?.length);
  const visible = active.filter((file) => {
    if (filter === "all") {
      return true;
    }
    if (filter === "main") {
      return file.contributors.some(
        (contributor) => contributor.kind === "main",
      );
    }
    if (filter === "subagents") {
      return file.contributors.some(
        (contributor) => contributor.kind === "subagent",
      );
    }
    return file.contributors.some(
      (contributor) => contributor.subagentId === filter,
    );
  });
  const totalAdditions = active.reduce((sum, file) => sum + file.additions, 0);
  const totalDeletions = active.reduce((sum, file) => sum + file.deletions, 0);
  const showsFilters =
    hasSubagents && (mainCount > 0 || subagentContributors.size > 1);

  const subagentPills = subagents
    .map((run) => ({
      id: run.subagent_id,
      label: run.title.trim() || t("Subagent"),
      count: subagentContributors.get(run.subagent_id)?.count ?? 0,
    }))
    .sort((a, b) => b.count - a.count);
  const derivedPills = Array.from(subagentContributors, ([id, value]) => ({
    id,
    label: value.label,
    count: value.count,
  })).filter((pill) => !subagentPills.some((known) => known.id === pill.id));
  const allPills = [...subagentPills, ...derivedPills];
  const limitedPills = showAllSubagents
    ? allPills
    : allPills.slice(0, MAX_VISIBLE_SUBAGENT_PILLS);

  return (
    <section
      data-changed-files-summary
      aria-label={t("Changed files")}
      className={cn(
        "overflow-hidden",
        embed
          ? "border-t border-border/60 bg-surface/45"
          : "mt-2 rounded-lg border border-border/75 bg-surface/80",
      )}
    >
      <div className="flex items-center justify-between gap-2 bg-surface-muted/45 px-3 py-2">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-w-0 flex-1 items-center gap-2 text-left text-xs font-medium text-foreground"
        >
          <FileDiff
            aria-hidden="true"
            className="size-3.5 shrink-0 text-warning"
          />
          <span>{t("Changed files")}</span>
          <span className="font-normal text-muted-foreground">
            {active.length === 1
              ? t("{count} file", { count: active.length })
              : t("{count} files", { count: active.length })}
          </span>
          {subagentFiles > 0 && hasSubagents ? (
            <span className="hidden font-normal text-muted-foreground sm:inline">
              {mainCount > 0 ? (
                <>
                  <span className="text-foreground/70">
                    {t("Main {count}", { count: mainCount })}
                  </span>
                  <span className="px-1">·</span>
                </>
              ) : null}
              <span>
                {subagentContributors.size === 1
                  ? t("{count} subagent ({files})", {
                      count: subagentContributors.size,
                      files: subagentFiles,
                    })
                  : t("{count} subagents ({files})", {
                      count: subagentContributors.size,
                      files: subagentFiles,
                    })}
              </span>
            </span>
          ) : null}
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 text-muted-foreground/70 transition-transform",
              expanded && "rotate-90",
            )}
          />
        </button>
        <div className="flex shrink-0 items-center gap-2.5">
          {scopeSwitch ? (
            <span className="inline-flex overflow-hidden rounded-md border border-border/80">
              {(["turn", "session"] as const).map((value) => (
                <button
                  key={value}
                  type="button"
                  aria-pressed={scope === value}
                  onClick={() => {
                    setScope(value);
                    setFilter("all");
                  }}
                  className={cn(
                    "px-2 py-0.5 text-3xs font-medium transition-colors",
                    scope === value
                      ? "bg-surface-muted text-foreground"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  {value === "turn" ? t("This turn") : t("Full session")}
                </button>
              ))}
            </span>
          ) : null}
          <span
            title={t(
              "Tool edit volume; a worktree's net additions and deletions are in Open Review.",
            )}
            className="inline-flex items-center gap-1.5 font-mono text-2xs tabular-nums"
          >
            <span className="text-success">+{totalAdditions}</span>
            <span className="text-danger">-{totalDeletions}</span>
          </span>
          {onOpenDiff ? (
            <button
              type="button"
              onClick={() => onOpenDiff()}
              className="rounded-md border border-accent/30 bg-accent/10 px-2 py-0.5 text-2xs font-medium text-accent transition-colors hover:bg-accent/15"
            >
              {t("Open Review")}
            </button>
          ) : null}
        </div>
      </div>
      {expanded ? (
        <div className="flex flex-col gap-0.5 border-t border-border/60 px-1.5 py-1.5">
          {showsFilters ? (
            <div className="flex flex-wrap items-center gap-1.5 px-1 pb-1">
              <FilterPill
                active={filter === "all"}
                onClick={() => setFilter("all")}
              >
                {t("All ({count})", { count: active.length })}
              </FilterPill>
              {mainCount > 0 ? (
                <FilterPill
                  active={filter === "main"}
                  onClick={() => setFilter("main")}
                >
                  {t("Main ({count})", { count: mainCount })}
                </FilterPill>
              ) : null}
              <FilterPill
                active={filter === "subagents"}
                tone="accent"
                onClick={() => setFilter("subagents")}
              >
                {t("All Subagents ({count})", { count: subagentFiles })}
              </FilterPill>
              {limitedPills.map((pill) => (
                <FilterPill
                  key={pill.id}
                  tone="accent"
                  active={filter === pill.id}
                  onClick={
                    pill.count > 0 ? () => setFilter(pill.id) : undefined
                  }
                  title={pill.id}
                >
                  <span className="max-w-[9rem] truncate">{pill.label}</span>
                  <span className="opacity-70">
                    {pill.count > 0
                      ? t("({count})", { count: pill.count })
                      : t("· 0")}
                  </span>
                </FilterPill>
              ))}
              {allPills.length > MAX_VISIBLE_SUBAGENT_PILLS ? (
                <FilterPill
                  active={false}
                  onClick={() => setShowAllSubagents((current) => !current)}
                >
                  {showAllSubagents
                    ? t("Show fewer")
                    : t("More ({count})", {
                        count: allPills.length - MAX_VISIBLE_SUBAGENT_PILLS,
                      })}
                </FilterPill>
              ) : null}
            </div>
          ) : null}
          {visible.length > 0 ? (
            visible.map((entry) => (
              <AttributedFileRow
                key={entry.path}
                entry={entry}
                onOpenFile={onOpenFile}
                onOpenDiff={onOpenDiff ? (p) => onOpenDiff(p) : undefined}
                onOpenSubagent={onOpenSubagent}
              />
            ))
          ) : (
            <div className="flex flex-col items-start gap-2 px-2 py-2 text-xs text-muted-foreground">
              <span>
                {scope === "turn"
                  ? t("This turn recorded no file edits.")
                  : t("No file matched this filter.")}
              </span>
              {scope === "turn" && sessionFiles && sessionFiles.length > 0 ? (
                <button
                  type="button"
                  onClick={() => {
                    setScope("session");
                    setFilter("all");
                  }}
                  className="rounded-md border border-accent/30 bg-accent/10 px-2 py-0.5 text-2xs font-medium text-accent transition-colors hover:bg-accent/15"
                >
                  {t("Show all {count} session files", {
                    count: sessionFiles.length,
                  })}
                </button>
              ) : null}
            </div>
          )}
        </div>
      ) : null}
    </section>
  );
}

/**
 * Commit / file-list variant of the `Changed files` summary card used when
 * rendering a path-list block without git diff line statistics.
 */
export function CommitFileListCard({
  files,
  onOpenFile,
  onOpenDiff,
}: {
  files: CommitFileEntry[];
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
}) {
  const t = useT();
  const [expanded, setExpanded] = useState(true);
  if (files.length === 0) {
    return null;
  }
  return (
    <section
      data-commit-files-summary
      aria-label={t("Changed files")}
      className="my-2.5 overflow-hidden rounded-lg border border-border/75 bg-surface/80"
    >
      <div className="flex items-center justify-between gap-2 bg-surface-muted/45 px-3 py-2">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-w-0 flex-1 items-center gap-2 text-left text-xs font-medium text-foreground"
        >
          <FileDiff
            aria-hidden="true"
            className="size-3.5 shrink-0 text-warning"
          />
          <span>{t("Changed files")}</span>
          <span className="font-normal text-muted-foreground">
            {files.length === 1
              ? t("{count} file", { count: files.length })
              : t("{count} files", { count: files.length })}
          </span>
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 text-muted-foreground/70 transition-transform",
              expanded && "rotate-90",
            )}
          />
        </button>
        {onOpenDiff ? (
          <button
            type="button"
            onClick={() => onOpenDiff()}
            className="rounded-md border border-accent/30 bg-accent/10 px-2 py-0.5 text-2xs font-medium text-accent transition-colors hover:bg-accent/15"
          >
            {t("Open Review")}
          </button>
        ) : null}
      </div>
      {expanded ? (
        <div className="flex flex-col gap-0.5 border-t border-border/60 px-1.5 py-1.5">
          {files.map((file) => {
            const { dir, base } = splitFilePath(file.path);
            const clickable = Boolean(onOpenFile || onOpenDiff);
            return (
              <div
                key={file.path}
                className="flex min-h-7 items-center gap-2 rounded-md px-1.5 py-1 text-xs transition-colors hover:bg-surface-muted/55"
              >
                <FilePenLine
                  aria-hidden="true"
                  className="size-3.5 shrink-0 text-warning/90"
                />
                {clickable ? (
                  <button
                    type="button"
                    title={file.path}
                    onClick={() =>
                      onOpenFile
                        ? onOpenFile(file.path)
                        : onOpenDiff?.(file.path)
                    }
                    className="min-w-0 flex-1 truncate text-left font-mono text-xs hover:underline"
                  >
                    {dir ? (
                      <span className="text-muted-foreground">{dir}</span>
                    ) : null}
                    <span className="font-medium text-foreground">{base}</span>
                  </button>
                ) : (
                  <span
                    title={file.path}
                    className="min-w-0 flex-1 truncate font-mono text-xs"
                  >
                    {dir ? (
                      <span className="text-muted-foreground">{dir}</span>
                    ) : null}
                    <span className="font-medium text-foreground">{base}</span>
                  </span>
                )}
                <span className="inline-flex shrink-0 items-center gap-1.5">
                  {file.isNew ? (
                    <span className="rounded border border-success/35 bg-success-surface px-1 font-mono text-3xs text-success">
                      {t("NEW")}
                    </span>
                  ) : null}
                  {file.note ? (
                    <span className="rounded border border-border bg-surface-muted px-1.5 py-0.5 text-2xs text-muted-foreground">
                      {file.note}
                    </span>
                  ) : null}
                </span>
              </div>
            );
          })}
        </div>
      ) : null}
    </section>
  );
}
