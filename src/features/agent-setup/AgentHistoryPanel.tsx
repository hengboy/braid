import type {
  AgentSessionCandidate,
  AgentSessionsHistoryAdoptResult,
  AgentSessionsHistoryScanResult,
} from "@braid/protocol-ts";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  RefreshCw,
  Search,
} from "lucide-react";
import { useMemo, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import { describeError } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { formatRelativeActivity } from "../thread";
import {
  filterHistorySessions,
  groupHistorySessions,
  type HistoryGroupMode,
  type HistorySortMode,
  sessionAgentLabel,
  sortHistorySessions,
} from "./history";

export type AgentHistoryPanelProps = {
  onScanAgentSessions: () =>
    | Promise<AgentSessionsHistoryScanResult>
    | AgentSessionsHistoryScanResult;
  onAdoptAgentSession: (
    key: string,
  ) =>
    | Promise<AgentSessionsHistoryAdoptResult>
    | AgentSessionsHistoryAdoptResult;
  onOpenImportedThread?: (result: AgentSessionsHistoryAdoptResult) => void;
  onOpenHistoryThread?: (threadId: string, projectId: string) => void;
};

type HistoryState =
  | { phase: "idle" }
  | { phase: "scanning" }
  | { phase: "error" }
  | {
      phase: "ready";
      sessions: AgentSessionCandidate[];
      truncated: boolean;
    };

type PrimaryActionKind = "adopt" | "open" | "disabled";

type PrimaryAction = {
  label: string;
  kind: PrimaryActionKind;
};

function primaryActionFor(
  session: AgentSessionCandidate,
  t: Translate,
): PrimaryAction {
  if (!session.resumable) {
    return { label: t("No messages to resume"), kind: "disabled" };
  }
  if (!session.already_imported) {
    return { label: t("Continue in Braid"), kind: "adopt" };
  }
  if (session.new_turns > 0) {
    return {
      label: t("Backfill +{count}", { count: session.new_turns }),
      kind: "adopt",
    };
  }
  return { label: t("Open session"), kind: "open" };
}

function SessionStatusBadge({ session }: { session: AgentSessionCandidate }) {
  const t = useT();
  if (!session.resumable) {
    return <Badge tone="warning">{t("Not saved")}</Badge>;
  }
  if (!session.already_imported) {
    return <Badge tone="info">{t("Not imported")}</Badge>;
  }
  if (session.new_turns > 0) {
    return (
      <Badge tone="warning">
        {t("Backfill +{count}", { count: session.new_turns })}
      </Badge>
    );
  }
  return <Badge tone="success">{t("Already in Braid · up to date")}</Badge>;
}

function SkeletonRows({ count = 3 }: { count?: number }) {
  return (
    <div className="flex flex-col gap-2" aria-hidden="true">
      {Array.from({ length: count }, (_, index) => (
        <Skeleton
          key={index}
          className="h-[62px] rounded-card border border-border bg-surface-muted/60"
        />
      ))}
    </div>
  );
}

function CopyFieldButton({
  label,
  copied,
  onCopy,
}: {
  label: string;
  copied: boolean;
  onCopy: () => void;
}) {
  const t = useT();
  return (
    <Button
      size="sm"
      variant="secondary"
      aria-label={label}
      title={label}
      onClick={onCopy}
    >
      {copied ? (
        <Check aria-hidden="true" className="size-3.5" />
      ) : (
        <Copy aria-hidden="true" className="size-3.5" />
      )}
      {copied ? t("Copied") : label}
    </Button>
  );
}

function MetadataRow({
  label,
  value,
  mono = false,
}: {
  label: string;
  value: string;
  mono?: boolean;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <dt className="text-2xs font-medium text-muted-foreground">{label}</dt>
      <dd
        className={cn(
          "min-w-0 text-xs break-all text-foreground",
          mono && "font-mono",
        )}
      >
        {value}
      </dd>
    </div>
  );
}

function SessionRow({
  session,
  expanded,
  busy,
  nowMs,
  copiedField,
  onToggle,
  onPrimary,
  onCopy,
}: {
  session: AgentSessionCandidate;
  expanded: boolean;
  busy: boolean;
  nowMs: number;
  copiedField: string | null;
  onToggle: () => void;
  onPrimary: () => void;
  onCopy: (field: string, text: string) => void;
}) {
  const t = useT();
  const primary = primaryActionFor(session, t);
  const agentLabel = sessionAgentLabel(session.source);
  const relative = formatRelativeActivity(session.updated_at ?? 0, nowMs, t);
  const latestPreview = session.preview_messages.at(-1)?.text?.trim() ?? "";
  const messageLabel =
    session.message_count === 1
      ? t("1 message")
      : t("{count} messages", { count: session.message_count });
  const subagentLabel =
    session.subagent_count === 1
      ? t("1 subagent")
      : t("{count} subagents", { count: session.subagent_count });
  const openDisabled =
    primary.kind === "open" && (!session.thread_id || !session.project_id);

  const recentTurns = session.preview_messages.slice(-3);

  return (
    <li
      data-session-key={session.key}
      className="rounded-md border border-border bg-surface"
    >
      <div className="flex items-start gap-2 p-2.5">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={onToggle}
          className="flex min-w-0 flex-1 items-start gap-2 rounded-md text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <AgentLogo
            providerId={session.source}
            className="mt-0.5 size-4 shrink-0 text-foreground"
          />
          <span className="flex min-w-0 flex-1 flex-col gap-1">
            <span className="flex flex-wrap items-center gap-2">
              <span className="truncate text-sm font-medium text-foreground">
                {session.title || t("Untitled session")}
              </span>
              <SessionStatusBadge session={session} />
            </span>
            {latestPreview ? (
              <span className="line-clamp-2 text-xs text-muted-foreground">
                {latestPreview}
              </span>
            ) : null}
            <span className="flex flex-wrap items-center gap-1.5 text-2xs text-muted-foreground">
              <span>{agentLabel}</span>
              <span aria-hidden="true">·</span>
              <span>{messageLabel}</span>
              {session.subagent_count > 0 ? (
                <>
                  <span aria-hidden="true">·</span>
                  <span>{subagentLabel}</span>
                </>
              ) : null}
              {relative ? (
                <>
                  <span aria-hidden="true">·</span>
                  <span>{relative}</span>
                </>
              ) : null}
              {session.model ? (
                <>
                  <span aria-hidden="true">·</span>
                  <span className="truncate">{session.model}</span>
                </>
              ) : null}
            </span>
          </span>
        </button>
        <div className="flex shrink-0 flex-col items-end gap-1">
          <Button
            size="sm"
            variant={primary.kind === "disabled" ? "secondary" : "default"}
            disabled={primary.kind === "disabled" || openDisabled || busy}
            aria-busy={busy || undefined}
            onClick={onPrimary}
          >
            {primary.label}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            aria-expanded={expanded}
            onClick={onToggle}
          >
            {expanded ? t("Hide details") : t("Details")}
          </Button>
        </div>
      </div>

      {expanded ? (
        <div className="flex flex-col gap-3 border-t border-border p-2.5">
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="sm"
              variant={primary.kind === "disabled" ? "secondary" : "default"}
              disabled={primary.kind === "disabled" || openDisabled || busy}
              onClick={onPrimary}
            >
              {primary.label}
            </Button>
            <CopyFieldButton
              label={t("Copy resume command")}
              copied={copiedField === `${session.key}:resume`}
              onCopy={() => onCopy("resume", session.resume_command)}
            />
            <CopyFieldButton
              label={t("Copy session ID")}
              copied={copiedField === `${session.key}:session`}
              onCopy={() => onCopy("session", session.session_id)}
            />
            <CopyFieldButton
              label={t("Copy log path")}
              copied={copiedField === `${session.key}:path`}
              onCopy={() => onCopy("path", session.file_path)}
            />
          </div>

          <div className="flex flex-col gap-1 rounded-md border border-border bg-surface-raised p-2.5">
            <h3 className="text-xs font-semibold text-foreground">
              {t("First prompt")}
            </h3>
            <p className="text-xs whitespace-pre-wrap text-muted-foreground">
              {session.first_prompt?.trim() || t("No first prompt recorded.")}
            </p>
          </div>

          <div className="flex flex-col gap-1.5">
            <h3 className="text-xs font-semibold text-foreground">
              {t("Recent turns")}
            </h3>
            {recentTurns.length > 0 ? (
              <ul className="flex flex-col gap-1.5">
                {recentTurns.map((message, index) => (
                  <li
                    key={`${message.role}:${index}`}
                    className="rounded-md border border-border bg-surface-raised px-2.5 py-2"
                  >
                    <p className="text-2xs font-medium tracking-wide text-muted-foreground uppercase">
                      {message.role}
                    </p>
                    <p className="text-xs whitespace-pre-wrap text-foreground">
                      {message.text}
                    </p>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-xs text-muted-foreground">
                {t("No preview messages.")}
              </p>
            )}
          </div>

          <dl className="grid grid-cols-1 gap-x-4 gap-y-1.5 sm:grid-cols-2">
            <MetadataRow label={t("Directory")} value={session.cwd || "—"} />
            <MetadataRow label={t("Branch")} value={session.branch || "—"} />
            <MetadataRow label={t("Model")} value={session.model || "—"} />
            <MetadataRow
              label={t("Messages")}
              value={String(session.message_count)}
            />
            <MetadataRow
              label={t("Subagents")}
              value={String(session.subagent_count)}
            />
            <MetadataRow
              label={t("File path")}
              value={session.file_path}
              mono
            />
            <MetadataRow
              label={t("Resume command")}
              value={session.resume_command}
              mono
            />
          </dl>

          {session.subagent_count > 0 ? (
            <p className="text-2xs text-muted-foreground">
              {t("Includes {count} subagent sessions.", {
                count: session.subagent_count,
              })}
            </p>
          ) : null}
        </div>
      ) : null}
    </li>
  );
}

/**
 * Agent session history browser inside the first-run guide: scans native
 * Claude Code and Codex sessions, filters and groups them like the orca panel
 * and lets one session be continued, backfilled or opened in Braid.
 */
export function AgentHistoryPanel({
  onScanAgentSessions,
  onAdoptAgentSession,
  onOpenImportedThread,
  onOpenHistoryThread,
}: AgentHistoryPanelProps) {
  const t = useT();
  const [history, setHistory] = useState<HistoryState>({ phase: "idle" });
  const [query, setQuery] = useState("");
  const [selectedAgents, setSelectedAgents] = useState<Set<string>>(
    () => new Set(),
  );
  const [hideEmpty, setHideEmpty] = useState(true);
  const [group, setGroup] = useState<HistoryGroupMode>("project");
  const [sort, setSort] = useState<HistorySortMode>("updated");
  const [viewOpen, setViewOpen] = useState(false);
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(
    () => new Set(),
  );
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  const [adoptingKey, setAdoptingKey] = useState<string | null>(null);
  const [adoptError, setAdoptError] = useState<string | null>(null);
  const [statusNote, setStatusNote] = useState<string | null>(null);
  const [copiedField, setCopiedField] = useState<string | null>(null);

  const sessions = history.phase === "ready" ? history.sessions : [];
  const availableSources = useMemo(() => {
    const sources: string[] = [];
    for (const session of sessions) {
      if (!sources.includes(session.source)) {
        sources.push(session.source);
      }
    }
    return sources;
  }, [sessions]);

  const filtered = useMemo(
    () =>
      filterHistorySessions(sessions, {
        query,
        agents: selectedAgents,
        hideEmpty,
      }),
    [sessions, query, selectedAgents, hideEmpty],
  );
  const sorted = useMemo(
    () => sortHistorySessions(filtered, sort),
    [filtered, sort],
  );
  const groups = useMemo(
    () => groupHistorySessions(sorted, group),
    [sorted, group],
  );
  const hiddenEmptyCount = useMemo(
    () =>
      hideEmpty ? sessions.filter((session) => !session.resumable).length : 0,
    [sessions, hideEmpty],
  );

  const runScan = async () => {
    if (history.phase === "scanning") {
      return;
    }
    setHistory({ phase: "scanning" });
    setAdoptError(null);
    setStatusNote(null);
    setCopiedField(null);
    try {
      const result = await onScanAgentSessions();
      const nextSessions = Array.isArray(result.sessions)
        ? result.sessions
        : [];
      const sources = new Set(nextSessions.map((session) => session.source));
      setSelectedAgents(sources);
      setQuery("");
      setCollapsedGroups(new Set());
      setExpandedKey(null);
      setHistory({
        phase: "ready",
        sessions: nextSessions,
        truncated: result.truncated === true,
      });
    } catch {
      setHistory({ phase: "error" });
    }
  };

  const selectAllAgents = () => {
    setSelectedAgents(new Set(availableSources));
  };

  const clearAgents = () => {
    setSelectedAgents(new Set());
  };

  const toggleAgent = (source: string, checked: boolean) => {
    setSelectedAgents((current) => {
      const next = new Set(current);
      if (checked) {
        next.add(source);
      } else {
        next.delete(source);
      }
      return next;
    });
  };

  const resetView = () => {
    setQuery("");
    setSelectedAgents(new Set(availableSources));
    setHideEmpty(true);
    setGroup("project");
    setSort("updated");
    setCollapsedGroups(new Set());
  };

  const toggleGroup = (key: string) => {
    setCollapsedGroups((current) => {
      const next = new Set(current);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  };

  const copyField = async (sessionKey: string, field: string, text: string) => {
    try {
      const clipboard =
        typeof navigator === "undefined" ? undefined : navigator.clipboard;
      if (!clipboard?.writeText) {
        return;
      }
      await clipboard.writeText(text);
      setCopiedField(`${sessionKey}:${field}`);
    } catch {
      setCopiedField(null);
    }
  };

  const adoptSession = async (session: AgentSessionCandidate) => {
    if (adoptingKey) {
      return;
    }
    setAdoptingKey(session.key);
    setAdoptError(null);
    setStatusNote(null);
    try {
      const result = await onAdoptAgentSession(session.key);
      const wasImported = session.already_imported;
      setHistory((current) =>
        current.phase === "ready"
          ? {
              ...current,
              sessions: current.sessions.map((entry) =>
                entry.key === session.key
                  ? {
                      ...entry,
                      already_imported: true,
                      new_turns: 0,
                      project_id: result.project.project_id,
                      thread_id: result.thread_id,
                      message_count: result.total_turns,
                      updated_at: Date.now(),
                    }
                  : entry,
              ),
            }
          : current,
      );
      if (!wasImported) {
        onOpenImportedThread?.(result);
      } else {
        setStatusNote(
          result.added_turns > 0
            ? t("Backfilled {count} messages, no duplicates", {
                count: result.added_turns,
              })
            : t("Already up to date."),
        );
      }
    } catch (error) {
      setAdoptError(
        describeError(error, t("Could not continue this session.")),
      );
    } finally {
      setAdoptingKey(null);
    }
  };

  const runPrimary = (session: AgentSessionCandidate) => {
    if (adoptingKey || !session.resumable) {
      return;
    }
    if (session.already_imported && session.new_turns === 0) {
      if (session.thread_id && session.project_id) {
        onOpenHistoryThread?.(session.thread_id, session.project_id);
      }
      return;
    }
    void adoptSession(session);
  };

  if (history.phase === "idle") {
    return (
      <section
        aria-label={t("Agent session history")}
        className="flex flex-col gap-3"
      >
        <div className="flex flex-col gap-3 rounded-card border border-border bg-surface p-4 sm:flex-row sm:items-center sm:justify-between">
          <div className="flex flex-col gap-1">
            <h2 className="text-sm font-semibold text-foreground">
              {t("Agent session history")}
            </h2>
            <p className="max-w-xl text-xs text-muted-foreground">
              {t(
                "Braid can read your Claude Code and Codex session history, preview each session and continue it in Braid.",
              )}
            </p>
          </div>
          <Button size="sm" variant="secondary" onClick={() => void runScan()}>
            {t("Find sessions")}
          </Button>
        </div>
      </section>
    );
  }

  if (history.phase === "scanning") {
    return (
      <section
        aria-label={t("Agent session history")}
        className="flex flex-col gap-3"
      >
        <div className="flex flex-col gap-3 rounded-card border border-border bg-surface p-4">
          <div className="flex items-center gap-2 text-sm text-foreground">
            <Spinner size="md" />
            <span>{t("Scanning sessions")}</span>
          </div>
          <SkeletonRows count={3} />
        </div>
      </section>
    );
  }

  if (history.phase === "error") {
    return (
      <section
        aria-label={t("Agent session history")}
        className="flex flex-col gap-3"
      >
        <div className="flex flex-col gap-2 rounded-card border border-border bg-surface p-4">
          <p className="text-sm font-medium text-foreground">
            {t("Could not read session history")}
          </p>
          <div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => void runScan()}
            >
              {t("Retry")}
            </Button>
          </div>
        </div>
      </section>
    );
  }

  if (history.sessions.length === 0) {
    return (
      <section
        aria-label={t("Agent session history")}
        className="flex flex-col gap-3"
      >
        <div className="flex flex-col gap-2 rounded-card border border-border bg-surface p-4">
          <p className="text-sm font-medium text-foreground">
            {t("No session history found")}
          </p>
          <div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => void runScan()}
            >
              {t("Scan again")}
            </Button>
          </div>
        </div>
      </section>
    );
  }

  const nowMs = Date.now();
  const summary =
    hiddenEmptyCount > 0
      ? t("{groups} groups · {hidden} empty hidden", {
          groups: groups.length,
          hidden: hiddenEmptyCount,
        })
      : t("{groups} groups", { groups: groups.length });

  return (
    <section
      aria-label={t("Agent session history")}
      className="flex flex-col gap-3"
    >
      <div className="flex flex-col gap-3 rounded-card border border-border bg-surface">
        <div className="flex items-start justify-between gap-2 border-b border-border p-3">
          <div className="min-w-0 flex-1">
            <h2 className="text-sm font-semibold text-foreground">
              {t("Agent session history")}
            </h2>
            <p className="text-xs text-muted-foreground">
              {t("{shown} shown · {total} recent", {
                shown: filtered.length,
                total: sessions.length,
              })}
            </p>
          </div>
          <Button
            size="sm"
            variant="ghost"
            aria-label={t("Refresh sessions")}
            title={t("Refresh sessions")}
            onClick={() => void runScan()}
          >
            <RefreshCw aria-hidden="true" className="size-3.5" />
          </Button>
        </div>

        <div className="flex flex-col gap-3 px-3 pb-3">
          <div className="flex flex-wrap items-center gap-2">
            <fieldset
              className="m-0 flex min-w-0 items-center gap-1 border-0 p-0"
              aria-label={t("Session scope")}
            >
              <Button size="sm" variant="secondary" aria-pressed="true">
                {t("All")}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled
                title={t("Workspace scope needs an active project.")}
              >
                {t("Workspace")}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled
                title={t("Project scope needs an active project.")}
              >
                {t("Project")}
              </Button>
            </fieldset>
            <div className="relative min-w-0 flex-1">
              <Search
                aria-hidden="true"
                className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground"
              />
              <Input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder={t("Search sessions")}
                aria-label={t("Search sessions")}
                className="h-8 pl-7 text-xs"
              />
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <fieldset
              className="m-0 flex min-w-0 items-center gap-1 border-0 p-0"
              aria-label={t("Sort sessions")}
            >
              <Button
                size="sm"
                variant={sort === "updated" ? "secondary" : "ghost"}
                aria-pressed={sort === "updated"}
                onClick={() => setSort("updated")}
              >
                {t("Last updated")}
              </Button>
              <Button
                size="sm"
                variant={sort === "created" ? "secondary" : "ghost"}
                aria-pressed={sort === "created"}
                onClick={() => setSort("created")}
              >
                {t("Created")}
              </Button>
            </fieldset>
            <div className="flex items-center gap-2">
              <span className="text-2xs text-muted-foreground">{summary}</span>
              <Button
                size="sm"
                variant="secondary"
                aria-expanded={viewOpen}
                onClick={() => setViewOpen((open) => !open)}
              >
                {t("View")}
              </Button>
            </div>
          </div>

          {viewOpen ? (
            <fieldset
              aria-label={t("View options")}
              className="m-0 flex min-w-0 flex-col gap-2 rounded-md border border-border bg-surface-muted/40 p-3"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-xs font-medium text-muted-foreground">
                  {t("Agents")}
                </span>
                <div className="flex items-center gap-1">
                  <Button size="sm" variant="ghost" onClick={selectAllAgents}>
                    {t("Select all")}
                  </Button>
                  <Button size="sm" variant="ghost" onClick={clearAgents}>
                    {t("Clear")}
                  </Button>
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-3">
                {availableSources.map((source) => {
                  const label = sessionAgentLabel(source);
                  return (
                    <span
                      key={source}
                      className="flex items-center gap-1.5 text-xs text-foreground"
                    >
                      <Checkbox
                        checked={selectedAgents.has(source)}
                        aria-label={label}
                        onCheckedChange={(checked) =>
                          toggleAgent(source, checked)
                        }
                      />
                      <span>{label}</span>
                    </span>
                  );
                })}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-medium text-muted-foreground">
                  {t("Group by")}
                </span>
                <Button
                  size="sm"
                  variant={group === "project" ? "secondary" : "ghost"}
                  aria-pressed={group === "project"}
                  onClick={() => setGroup("project")}
                >
                  {t("Project")}
                </Button>
                <Button
                  size="sm"
                  variant={group === "agent" ? "secondary" : "ghost"}
                  aria-pressed={group === "agent"}
                  onClick={() => setGroup("agent")}
                >
                  {t("Agent")}
                </Button>
                <span className="flex items-center gap-1.5 text-xs text-foreground">
                  <Checkbox
                    checked={hideEmpty}
                    aria-label={t("Hide empty sessions")}
                    onCheckedChange={(checked) => setHideEmpty(checked)}
                  />
                  <span>{t("Hide empty sessions")}</span>
                </span>
                <Button size="sm" variant="ghost" onClick={resetView}>
                  {t("Reset")}
                </Button>
              </div>
            </fieldset>
          ) : null}

          {history.truncated ? (
            <p className="text-2xs text-muted-foreground">
              {t("Showing the most recent sessions.")}
            </p>
          ) : null}

          {adoptError ? (
            <p role="alert" className="text-xs text-danger">
              {adoptError}
            </p>
          ) : null}

          {statusNote ? (
            <p role="status" className="text-xs text-success">
              {statusNote}
            </p>
          ) : null}

          {selectedAgents.size === 0 ? (
            <div className="flex flex-col items-start gap-2 rounded-md border border-dashed border-border p-4">
              <p className="text-sm font-medium text-foreground">
                {t("No agents selected")}
              </p>
              <Button size="sm" variant="secondary" onClick={selectAllAgents}>
                {t("Select all")}
              </Button>
            </div>
          ) : filtered.length === 0 ? (
            <div className="flex flex-col items-start gap-1 rounded-md border border-dashed border-border p-4">
              <p className="text-sm font-medium text-foreground">
                {t("No sessions match your filters.")}
              </p>
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              {groups.map((groupEntry) => {
                const collapsed = collapsedGroups.has(groupEntry.key);
                return (
                  <div
                    key={groupEntry.key}
                    data-history-group={groupEntry.key}
                    className="flex flex-col gap-1.5"
                  >
                    <button
                      type="button"
                      aria-expanded={!collapsed}
                      title={
                        group === "project" ? groupEntry.key : groupEntry.label
                      }
                      onClick={() => toggleGroup(groupEntry.key)}
                      className="flex items-center gap-1.5 rounded-md py-1 text-left text-xs font-medium text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                    >
                      {collapsed ? (
                        <ChevronRight aria-hidden="true" className="size-3.5" />
                      ) : (
                        <ChevronDown aria-hidden="true" className="size-3.5" />
                      )}
                      <span className="min-w-0 truncate">
                        {groupEntry.label}
                      </span>
                      <span className="shrink-0 text-2xs">
                        {groupEntry.sessions.length}
                      </span>
                    </button>
                    {collapsed ? null : (
                      <ul className="flex flex-col gap-1.5">
                        {groupEntry.sessions.map((session) => (
                          <SessionRow
                            key={session.key}
                            session={session}
                            expanded={expandedKey === session.key}
                            busy={adoptingKey === session.key}
                            nowMs={nowMs}
                            copiedField={copiedField}
                            onToggle={() =>
                              setExpandedKey((current) =>
                                current === session.key ? null : session.key,
                              )
                            }
                            onPrimary={() => runPrimary(session)}
                            onCopy={(field, text) =>
                              void copyField(session.key, field, text)
                            }
                          />
                        ))}
                      </ul>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
