import {
  ArrowLeft,
  HardDrive,
  RefreshCw,
  Settings2,
  TriangleAlert,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { describeError, failureOf } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type WorktreeResourcesHttp = {
  getWorktreeResources?: () => Promise<unknown>;
  updateWorktreeCleanupRules?: (rules: {
    enabled: boolean;
    idle_days: number;
  }) => Promise<unknown>;
};

export type WorktreeResource = {
  workspace_id: string;
  project_id: string;
  project_name: string;
  branch_name: string;
  thread_id: string | null;
  thread_title: string | null;
  kind: "main" | "worktree";
  workspace_status: "active" | "archived" | "cleaned";
  archived: boolean;
  size_bytes: number;
  dirty_files: number;
  unmerged_commits: number;
  last_activity_ms: number;
  risk: "main" | "safe" | "unmerged" | "dirty";
  eligible: boolean;
};

export type WorktreeCleanupRules = {
  enabled: boolean;
  idle_days: number;
  updated_at: number;
};

export type WorktreeResourcesPanelProps = {
  hostId: string;
  http: WorktreeResourcesHttp;
  onCommand?: (command: Record<string, unknown>) => unknown;
  onBack: () => void;
};

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function numberValue(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function parseResource(value: unknown): WorktreeResource | null {
  const row = asRecord(value);
  if (!row) {
    return null;
  }
  const workspaceId = text(row.workspace_id);
  if (!workspaceId) {
    return null;
  }
  const kind = row.kind === "main" ? "main" : "worktree";
  const risk =
    row.risk === "main" || row.risk === "unmerged" || row.risk === "dirty"
      ? row.risk
      : "safe";
  return {
    workspace_id: workspaceId,
    project_id: text(row.project_id),
    project_name: text(row.project_name),
    branch_name: text(row.branch_name),
    thread_id: typeof row.thread_id === "string" ? row.thread_id : null,
    thread_title:
      typeof row.thread_title === "string" ? row.thread_title : null,
    kind,
    workspace_status:
      row.workspace_status === "archived" || row.workspace_status === "cleaned"
        ? row.workspace_status
        : "active",
    archived: row.archived === true,
    size_bytes: Math.max(0, numberValue(row.size_bytes)),
    dirty_files: Math.max(0, numberValue(row.dirty_files)),
    unmerged_commits: Math.max(0, numberValue(row.unmerged_commits)),
    last_activity_ms: numberValue(row.last_activity_ms),
    risk,
    eligible: row.eligible === true && kind === "worktree",
  };
}

function parseRules(value: unknown): WorktreeCleanupRules {
  const row = asRecord(value) ?? {};
  const idle = Math.trunc(numberValue(row.idle_days));
  return {
    enabled: row.enabled === true,
    idle_days: idle >= 1 ? idle : 7,
    updated_at: numberValue(row.updated_at),
  };
}

function parseResourcesResponse(value: unknown): {
  worktrees: WorktreeResource[];
  rules: WorktreeCleanupRules;
} {
  const row = asRecord(value) ?? {};
  const list = Array.isArray(row.worktrees)
    ? row.worktrees
    : Array.isArray(row.resources)
      ? row.resources
      : [];
  const worktrees = list
    .map(parseResource)
    .filter((entry): entry is WorktreeResource => entry !== null);
  return { worktrees, rules: parseRules(row.rules) };
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) {
    return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
  }
  if (bytes >= 1024 ** 2) {
    return `${Math.round(bytes / 1024 ** 2)} MB`;
  }
  if (bytes >= 1024) {
    return `${Math.round(bytes / 1024)} KB`;
  }
  return `${Math.max(0, Math.round(bytes))} B`;
}

function relativeAge(timestamp: number, t: ReturnType<typeof useT>): string {
  if (!timestamp) {
    return t("unknown");
  }
  const seconds = Math.max(0, Math.floor((Date.now() - timestamp) / 1000));
  if (seconds < 60) {
    return t("just now");
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return t("{count} min ago", { count: minutes });
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return t("{count} h ago", { count: hours });
  }
  return t("{count} d ago", { count: Math.floor(hours / 24) });
}

function idleDays(timestamp: number): number {
  if (!timestamp) {
    return 0;
  }
  return Math.max(0, Math.floor((Date.now() - timestamp) / 86_400_000));
}

function riskBadge(
  row: WorktreeResource,
  t: ReturnType<typeof useT>,
): {
  tone: BadgeTone;
  label: string;
} {
  if (row.risk === "main") {
    return { tone: "neutral", label: t("Main checkout") };
  }
  if (row.risk === "dirty") {
    return {
      tone: "danger",
      label: t("Uncommitted changes ({count})", { count: row.dirty_files }),
    };
  }
  if (row.risk === "unmerged") {
    return {
      tone: "warning",
      label: t("Unmerged commits ({count})", { count: row.unmerged_commits }),
    };
  }
  return { tone: "success", label: t("Safe to clean") };
}

export function WorktreeResourcesPanel({
  hostId,
  http,
  onCommand,
  onBack,
}: WorktreeResourcesPanelProps) {
  const t = useT();
  const [worktrees, setWorktrees] = useState<WorktreeResource[]>([]);
  const [rules, setRules] = useState<WorktreeCleanupRules>({
    enabled: false,
    idle_days: 7,
    updated_at: 0,
  });
  const [status, setStatus] = useState<"loading" | "ready" | "error">(
    "loading",
  );
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [previewOpen, setPreviewOpen] = useState(false);
  const [cleaning, setCleaning] = useState(false);
  const [cleanNotice, setCleanNotice] = useState<string | null>(null);
  const [rulesOpen, setRulesOpen] = useState(false);
  const [ruleDraft, setRuleDraft] = useState<WorktreeCleanupRules>(rules);
  const [rulePreviewed, setRulePreviewed] = useState(false);
  const [ruleConfirmed, setRuleConfirmed] = useState(false);
  const [ruleError, setRuleError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const get = http.getWorktreeResources;
    if (!get) {
      setStatus("error");
      setError(t("This host does not expose worktree resources."));
      return;
    }
    setStatus((current) => (current === "ready" ? "ready" : "loading"));
    try {
      const parsed = parseResourcesResponse(await get());
      setWorktrees(parsed.worktrees);
      setRules(parsed.rules);
      setError(null);
      setStatus("ready");
    } catch (caught) {
      setStatus("error");
      setError(describeError(caught));
    }
  }, [http.getWorktreeResources, t]);

  useEffect(() => {
    setSelected(new Set());
    setStatus("loading");
    void load();
  }, [hostId, load]);

  const totalBytes = worktrees.reduce((sum, row) => sum + row.size_bytes, 0);
  const safeRows = worktrees.filter((row) => row.risk === "safe");
  const attentionRows = worktrees.filter(
    (row) => row.risk === "unmerged" || row.risk === "dirty",
  );
  const selectedRows = worktrees.filter((row) =>
    selected.has(row.workspace_id),
  );
  const toClean = selectedRows.filter(
    (row) => row.risk !== "dirty" && row.risk !== "main",
  );
  const toKeep = selectedRows.filter((row) => row.risk === "dirty");
  const reclaimedBytes = toClean.reduce((sum, row) => sum + row.size_bytes, 0);
  const ruleMatched = useMemo(
    () =>
      worktrees.filter(
        (row) =>
          row.eligible &&
          row.archived &&
          row.risk !== "dirty" &&
          row.risk !== "main" &&
          idleDays(row.last_activity_ms) >= ruleDraft.idle_days,
      ),
    [ruleDraft.idle_days, worktrees],
  );

  const toggleRow = (id: string, checked: boolean) => {
    setSelected((current) => {
      const next = new Set(current);
      if (checked) {
        next.add(id);
      } else {
        next.delete(id);
      }
      return next;
    });
  };

  const selectSafe = () => {
    setSelected(
      new Set(
        worktrees
          .filter((row) => row.eligible && row.risk === "safe")
          .map((row) => row.workspace_id),
      ),
    );
  };

  const confirmClean = async () => {
    if (cleaning || toClean.length === 0 || !onCommand) {
      return;
    }
    setCleaning(true);
    setError(null);
    const failures: string[] = [];
    for (const row of toClean) {
      try {
        const result = await onCommand({
          method: "workspace_clean",
          project_id: row.project_id,
          workspace_id: row.workspace_id,
          force: false,
        });
        const failure = failureOf(result);
        if (failure) {
          failures.push(`${row.branch_name}: ${failure}`);
        }
      } catch (caught) {
        failures.push(`${row.branch_name}: ${describeError(caught)}`);
      }
    }
    setCleaning(false);
    setPreviewOpen(false);
    setSelected(new Set());
    await load();
    if (failures.length > 0) {
      setError(failures.join("; "));
    } else {
      setCleanNotice(
        t("Cleaned {count} worktrees and reclaimed {size}.", {
          count: toClean.length,
          size: formatBytes(reclaimedBytes),
        }),
      );
    }
  };

  const openRules = () => {
    setRuleDraft({ ...rules });
    setRulePreviewed(false);
    setRuleConfirmed(false);
    setRuleError(null);
    setRulesOpen(true);
  };

  const saveRules = async () => {
    const update = http.updateWorktreeCleanupRules;
    if (!update) {
      setRuleError(t("This host does not expose cleanup rules."));
      return;
    }
    setRuleError(null);
    try {
      const updated = parseRules(
        await update({
          enabled: ruleDraft.enabled,
          idle_days: Math.max(1, Math.trunc(ruleDraft.idle_days)),
        }),
      );
      setRules(updated);
      setRulesOpen(false);
    } catch (caught) {
      setRuleError(describeError(caught));
    }
  };

  const canSaveRules =
    !ruleDraft.enabled ||
    (rulePreviewed && (ruleMatched.length === 0 || ruleConfirmed));

  return (
    <section
      data-testid="worktree-resources-panel"
      className="flex h-full min-h-0 flex-1 flex-col overflow-hidden bg-background"
    >
      <header className="flex flex-wrap items-center gap-2 border-b border-border px-4 py-3">
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Back")}
          onClick={onBack}
        >
          <ArrowLeft aria-hidden="true" className="size-4" />
        </Button>
        <div className="min-w-0 flex-1">
          <h1 className="flex items-center gap-1.5 text-sm font-semibold text-foreground">
            <HardDrive
              aria-hidden="true"
              className="size-4 text-muted-foreground"
            />
            {t("Worktrees")}
          </h1>
          <p className="text-xs text-muted-foreground">
            {t(
              "Review disk usage and git risk, then clean isolated worktrees safely.",
            )}
          </p>
        </div>
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Refresh")}
          onClick={() => void load()}
        >
          <RefreshCw aria-hidden="true" className="size-3.5" />
          {t("Refresh")}
        </Button>
        <Button
          size="sm"
          variant="outline"
          data-testid="worktree-rules-open"
          onClick={openRules}
        >
          <Settings2 aria-hidden="true" className="size-3.5" />
          {t("Cleanup rules")}
        </Button>
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3">
        {status === "loading" && worktrees.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("Scanning worktrees…")}
          </p>
        ) : null}
        {status === "error" ? (
          <div
            role="alert"
            className="mb-3 flex flex-wrap items-center gap-2 rounded-md border border-danger/40 bg-danger-surface px-3 py-2 text-xs text-danger"
          >
            <TriangleAlert aria-hidden="true" className="size-3.5 shrink-0" />
            <span className="min-w-0 flex-1">{error}</span>
            <Button size="sm" variant="outline" onClick={() => void load()}>
              {t("Retry")}
            </Button>
          </div>
        ) : null}
        {cleanNotice ? (
          <div
            role="status"
            className="mb-3 flex items-center gap-2 rounded-md border border-success/40 bg-success-surface px-3 py-2 text-xs text-success"
          >
            <span className="min-w-0 flex-1">{cleanNotice}</span>
            <button
              type="button"
              aria-label={t("Dismiss")}
              onClick={() => setCleanNotice(null)}
              className="rounded px-1"
            >
              ×
            </button>
          </div>
        ) : null}

        <div className="mb-3 grid gap-2 sm:grid-cols-2 lg:grid-cols-4">
          <div className="rounded-lg border border-border bg-surface p-3">
            <div className="text-xs text-muted-foreground">
              {t("Worktrees")}
            </div>
            <div className="text-lg font-semibold tabular-nums">
              {worktrees.length}
            </div>
          </div>
          <div className="rounded-lg border border-border bg-surface p-3">
            <div className="text-xs text-muted-foreground">
              {t("Disk usage")}
            </div>
            <div className="text-lg font-semibold tabular-nums">
              {formatBytes(totalBytes)}
            </div>
          </div>
          <div className="rounded-lg border border-border bg-surface p-3">
            <div className="text-xs text-muted-foreground">
              {t("Safe to clean")}
            </div>
            <div className="text-lg font-semibold tabular-nums">
              {safeRows.length}
            </div>
          </div>
          <div className="rounded-lg border border-border bg-surface p-3">
            <div className="text-xs text-muted-foreground">
              {t("Needs attention")}
            </div>
            <div className="text-lg font-semibold tabular-nums">
              {attentionRows.length}
            </div>
          </div>
        </div>

        <div className="rounded-lg border border-border bg-surface">
          <div className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2">
            <div className="min-w-0 flex-1 text-xs text-muted-foreground">
              {t("Automatic cleanup rules:")}{" "}
              {rules.enabled ? (
                <Badge tone="warning">
                  {t("Enabled · idle ≥ {days} days", { days: rules.idle_days })}
                </Badge>
              ) : (
                <Badge>{t("Off by default")}</Badge>
              )}
            </div>
            <Button size="sm" variant="ghost" onClick={selectSafe}>
              {t("Select safe")}
            </Button>
            <Button
              size="sm"
              data-testid="worktree-clean-preview"
              disabled={toClean.length === 0 && toKeep.length === 0}
              onClick={() => setPreviewOpen(true)}
            >
              {t("Preview clean ({count})", { count: selectedRows.length })}
            </Button>
          </div>

          {status === "ready" && worktrees.length === 0 ? (
            <div className="px-3 py-8 text-center text-xs text-muted-foreground">
              {t("No worktrees are registered yet.")}
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full text-xs">
                <thead>
                  <tr className="border-b border-border text-left text-muted-foreground">
                    <th className="w-8 px-3 py-2" />
                    <th className="px-2 py-2 font-medium">
                      {t("Branch / thread")}
                    </th>
                    <th className="px-2 py-2 font-medium">{t("Project")}</th>
                    <th className="px-2 py-2 font-medium">{t("Size")}</th>
                    <th className="px-2 py-2 font-medium">
                      {t("Last activity")}
                    </th>
                    <th className="px-2 py-2 font-medium">{t("Git risk")}</th>
                  </tr>
                </thead>
                <tbody>
                  {worktrees.map((row) => {
                    const badge = riskBadge(row, t);
                    const checked = selected.has(row.workspace_id);
                    return (
                      <tr
                        key={row.workspace_id}
                        data-testid="worktree-resource-row"
                        data-workspace-id={row.workspace_id}
                        className={cn(
                          "border-b border-border/60 last:border-b-0",
                          checked && "bg-surface-muted/60",
                        )}
                      >
                        <td className="px-3 py-2">
                          <input
                            type="checkbox"
                            aria-label={t("Select {branch}", {
                              branch: row.branch_name,
                            })}
                            disabled={!row.eligible}
                            checked={checked}
                            onChange={(event) =>
                              toggleRow(row.workspace_id, event.target.checked)
                            }
                          />
                        </td>
                        <td className="px-2 py-2">
                          <div className="font-mono text-foreground">
                            {row.branch_name}
                          </div>
                          <div className="text-muted-foreground">
                            {row.thread_title ?? t("No thread")}
                          </div>
                        </td>
                        <td className="px-2 py-2 text-muted-foreground">
                          <div>{row.project_name || row.project_id}</div>
                          <Badge>
                            {row.archived ? t("Archived") : t("Active")}
                          </Badge>
                        </td>
                        <td className="px-2 py-2 font-mono tabular-nums">
                          {formatBytes(row.size_bytes)}
                        </td>
                        <td className="px-2 py-2 text-muted-foreground">
                          {relativeAge(row.last_activity_ms, t)}
                        </td>
                        <td className="px-2 py-2">
                          <Badge tone={badge.tone}>{badge.label}</Badge>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>

      <Dialog
        open={previewOpen}
        onOpenChange={setPreviewOpen}
        title={t("Preview clean")}
        description={t(
          "Cleaning removes the selected worktree directories. Unmerged branches are preserved in the repository.",
        )}
      >
        <div className="space-y-3 text-xs">
          <div>
            <h2 className="mb-1 font-semibold text-foreground">
              {t("Will clean ({count})", { count: toClean.length })}
            </h2>
            {toClean.length === 0 ? (
              <p className="text-muted-foreground">
                {t("No worktrees will be cleaned.")}
              </p>
            ) : (
              <div className="space-y-1">
                {toClean.map((row) => (
                  <div
                    key={row.workspace_id}
                    className="flex items-center justify-between gap-2 rounded-md border border-border bg-surface px-2 py-1.5"
                  >
                    <span className="font-mono">{row.branch_name}</span>
                    <span className="text-muted-foreground">
                      {formatBytes(row.size_bytes)}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
          {toKeep.length > 0 ? (
            <div>
              <h2 className="mb-1 font-semibold text-foreground">
                {t("Will keep ({count})", { count: toKeep.length })}
              </h2>
              <div className="space-y-1">
                {toKeep.map((row) => (
                  <div
                    key={row.workspace_id}
                    className="flex items-center justify-between gap-2 rounded-md border border-danger/40 bg-surface px-2 py-1.5"
                  >
                    <span className="font-mono">{row.branch_name}</span>
                    <Badge tone="danger">
                      {t("Kept · uncommitted changes")}
                    </Badge>
                  </div>
                ))}
              </div>
            </div>
          ) : null}
          <p className="rounded-md border border-success/40 bg-success-surface px-2 py-1.5 text-success">
            {t("Estimated disk release: {size}", {
              size: formatBytes(reclaimedBytes),
            })}
          </p>
        </div>
        <div className="mt-3 flex justify-end gap-2">
          <Button variant="outline" onClick={() => setPreviewOpen(false)}>
            {t("Cancel")}
          </Button>
          <Button
            variant="danger"
            data-testid="worktree-clean-confirm"
            disabled={cleaning || toClean.length === 0 || !onCommand}
            onClick={() => void confirmClean()}
          >
            {cleaning
              ? t("Cleaning…")
              : t("Clean {count} worktrees", { count: toClean.length })}
          </Button>
        </div>
      </Dialog>

      <Dialog
        open={rulesOpen}
        onOpenChange={setRulesOpen}
        title={t("Automatic cleanup rules")}
        description={t(
          "Rules are off by default. Preview the matching worktrees and confirm before enabling.",
        )}
      >
        <div className="space-y-3 text-xs">
          <label className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface px-3 py-2">
            <span>
              <strong className="block text-foreground">
                {t("Enable automatic cleanup")}
              </strong>
              <span className="text-muted-foreground">
                {t("Runs daily in the background for matching worktrees.")}
              </span>
            </span>
            <input
              type="checkbox"
              data-testid="worktree-rules-enabled"
              checked={ruleDraft.enabled}
              onChange={(event) => {
                setRuleDraft((current) => ({
                  ...current,
                  enabled: event.target.checked,
                }));
                setRulePreviewed(false);
                setRuleConfirmed(false);
              }}
            />
          </label>
          <label className="block text-muted-foreground">
            {t("Archived and idle for at least (days)")}
            <input
              type="number"
              min={1}
              value={ruleDraft.idle_days}
              onChange={(event) => {
                const value = Math.max(1, Number(event.target.value) || 1);
                setRuleDraft((current) => ({ ...current, idle_days: value }));
                setRulePreviewed(false);
                setRuleConfirmed(false);
              }}
              className="mt-1 block w-32 rounded-md border border-border bg-surface px-2 py-1 text-foreground"
            />
          </label>
          <div className="flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              data-testid="worktree-rules-preview"
              onClick={() => {
                setRulePreviewed(true);
                setRuleConfirmed(false);
              }}
            >
              {t("Preview matches")}
            </Button>
            <span className="text-muted-foreground">
              {rulePreviewed
                ? t("{count} matching worktrees", { count: ruleMatched.length })
                : t("Preview required before enabling")}
            </span>
          </div>
          {rulePreviewed ? (
            <div className="space-y-1">
              {ruleMatched.length === 0 ? (
                <p className="text-muted-foreground">
                  {t("No worktrees currently match these rules.")}
                </p>
              ) : (
                ruleMatched.map((row) => (
                  <div
                    key={row.workspace_id}
                    className="flex items-center justify-between gap-2 rounded-md border border-border bg-surface px-2 py-1.5"
                  >
                    <span className="font-mono">{row.branch_name}</span>
                    <span className="text-muted-foreground">
                      {formatBytes(row.size_bytes)}
                    </span>
                  </div>
                ))
              )}
              {ruleDraft.enabled && ruleMatched.length > 0 ? (
                <label className="flex items-start gap-2 pt-1 text-muted-foreground">
                  <input
                    type="checkbox"
                    data-testid="worktree-rules-confirm"
                    checked={ruleConfirmed}
                    onChange={(event) => setRuleConfirmed(event.target.checked)}
                  />
                  <span>
                    {t(
                      "I understand these {count} worktrees may be cleaned automatically when the rule is enabled.",
                      { count: ruleMatched.length },
                    )}
                  </span>
                </label>
              ) : null}
            </div>
          ) : null}
          {ruleError ? (
            <p role="alert" className="text-danger">
              {ruleError}
            </p>
          ) : null}
        </div>
        <div className="mt-3 flex justify-end gap-2">
          <Button variant="outline" onClick={() => setRulesOpen(false)}>
            {t("Cancel")}
          </Button>
          <Button
            data-testid="worktree-rules-save"
            disabled={!canSaveRules}
            onClick={() => void saveRules()}
          >
            {t("Save rules")}
          </Button>
        </div>
      </Dialog>
    </section>
  );
}
