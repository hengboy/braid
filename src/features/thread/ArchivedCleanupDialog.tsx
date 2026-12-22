import type {
  ArchivedSessionCleanupItem,
  ArchivedSessionCleanupResponse,
  ArchivedSessionCleanupRules,
  Thread,
  UpdateArchivedSessionCleanupRulesRequest,
} from "@braid/protocol-ts";
import { TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { describeError } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { threadDisplayTitle } from "./thread-sections";

export type ArchivedCleanupHttp = {
  listArchivedThreads?: () => Promise<Thread[]>;
  getArchivedSessionCleanupRules?: () => Promise<ArchivedSessionCleanupRules>;
  updateArchivedSessionCleanupRules?: (
    rules: UpdateArchivedSessionCleanupRulesRequest,
  ) => Promise<ArchivedSessionCleanupRules>;
  cleanupExpiredArchivedSessions?: () => Promise<ArchivedSessionCleanupResponse>;
  cleanupArchivedSession?: (
    threadId: string,
  ) => Promise<ArchivedSessionCleanupResponse>;
};

const RETENTION_MIN_DAYS = 1;
const RETENTION_MAX_DAYS = 3650;
const DAY_MS = 86_400_000;

function clampRetentionDays(value: number): number {
  if (!Number.isFinite(value)) {
    return 7;
  }
  return Math.min(
    RETENTION_MAX_DAYS,
    Math.max(RETENTION_MIN_DAYS, Math.trunc(value)),
  );
}

function normalizeRules(
  value: ArchivedSessionCleanupRules,
): ArchivedSessionCleanupRules {
  return {
    enabled: value.enabled === true,
    retention_days: clampRetentionDays(value.retention_days),
    updated_at: typeof value.updated_at === "number" ? value.updated_at : 0,
  };
}

function itemNeedsAttention(item: ArchivedSessionCleanupItem): boolean {
  return (
    !item.thread_deleted ||
    item.provider_status === "failed" ||
    item.provider_status === "unsupported" ||
    item.worktree_status === "failed"
  );
}

function CleanupResultView({
  result,
}: {
  result: ArchivedSessionCleanupResponse;
}) {
  const t = useT();
  const incomplete = result.items.filter(itemNeedsAttention);
  return (
    <div className="space-y-2">
      <p
        role="status"
        className={`rounded-md border px-2 py-1.5 ${
          result.failed_threads > 0
            ? "border-warning/40 bg-warning-surface text-warning"
            : "border-success/40 bg-success-surface text-success"
        }`}
      >
        {t("Deleted {deleted} archived sessions, {failed} failed.", {
          deleted: result.deleted_threads,
          failed: result.failed_threads,
        })}
      </p>
      {incomplete.length > 0 ? (
        <div className="space-y-1">
          <h2 className="font-semibold text-foreground">
            {t("Items that were not fully cleaned up")}
          </h2>
          <ul className="space-y-1">
            {incomplete.map((item, index) => (
              <li
                key={`${item.thread_id}-${index}`}
                className="rounded-md border border-danger/40 bg-surface px-2 py-1.5"
              >
                <div className="font-medium text-foreground">
                  {item.title || item.thread_id}
                </div>
                <div className="text-muted-foreground">
                  {t("Agent session: {status}", {
                    status: item.provider_status,
                  })}
                  {item.provider_detail ? ` — ${item.provider_detail}` : ""}
                </div>
                <div className="text-muted-foreground">
                  {t("Worktree: {status}", {
                    status: item.worktree_status,
                  })}
                  {item.worktree_detail ? ` — ${item.worktree_detail}` : ""}
                </div>
                {item.thread_deleted ? null : (
                  <div className="text-danger">
                    {t("Braid session was not deleted.")}
                  </div>
                )}
                {item.error ? (
                  <div className="text-danger">{item.error}</div>
                ) : null}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  );
}

export type ArchivedCleanupDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  http: ArchivedCleanupHttp;
  archivedThreads: readonly Thread[];
};

export function ArchivedCleanupDialog({
  open,
  onOpenChange,
  http,
  archivedThreads,
}: ArchivedCleanupDialogProps) {
  const t = useT();
  const [rules, setRules] = useState<ArchivedSessionCleanupRules | null>(null);
  const [draft, setDraft] = useState({
    enabled: false,
    retention_days: 7,
  });
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [cleaning, setCleaning] = useState(false);
  const [cleanupResult, setCleanupResult] =
    useState<ArchivedSessionCleanupResponse | null>(null);
  const [cleanupError, setCleanupError] = useState<string | null>(null);
  const [previewThreads, setPreviewThreads] = useState<
    readonly Thread[] | null
  >(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);

  const loadRules = useCallback(async () => {
    setRules(null);
    const get = http.getArchivedSessionCleanupRules;
    if (!get) {
      setLoadError(t("This host does not expose archived session cleanup."));
      return;
    }
    setLoading(true);
    setLoadError(null);
    try {
      const loaded = normalizeRules(await get());
      setRules(loaded);
      setDraft({
        enabled: loaded.enabled,
        retention_days: loaded.retention_days,
      });
    } catch (caught) {
      setRules(null);
      setLoadError(describeError(caught));
    } finally {
      setLoading(false);
    }
  }, [http.getArchivedSessionCleanupRules, t]);

  useEffect(() => {
    if (!open) {
      return;
    }
    setRules(null);
    setLoadError(null);
    setSaveError(null);
    setConfirming(false);
    setCleaning(false);
    setCleanupResult(null);
    setCleanupError(null);
    setPreviewThreads(null);
    setPreviewError(null);
    setPreviewLoading(false);
    void loadRules();
    const list = http.listArchivedThreads;
    if (!list) {
      setPreviewThreads(archivedThreads);
      return;
    }
    let cancelled = false;
    setPreviewLoading(true);
    void list()
      .then((rows) => {
        if (!cancelled) {
          setPreviewThreads(rows);
        }
      })
      .catch((caught) => {
        if (!cancelled) {
          setPreviewThreads(null);
          setPreviewError(describeError(caught));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setPreviewLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [open, loadRules, http.listArchivedThreads, archivedThreads]);

  const draftRetentionDays = clampRetentionDays(draft.retention_days);
  const cutoff =
    rules !== null ? Date.now() - rules.retention_days * DAY_MS : null;
  const expiredCount =
    rules !== null &&
    cutoff !== null &&
    previewThreads !== null &&
    previewError === null
      ? previewThreads.filter(
          (thread) =>
            thread.archived_at != null && thread.archived_at <= cutoff,
        ).length
      : null;
  const canCleanup =
    rules !== null && expiredCount !== null && expiredCount > 0 && !cleaning;

  const saveRules = async () => {
    const update = http.updateArchivedSessionCleanupRules;
    if (!update) {
      setSaveError(t("This host does not expose archived session cleanup."));
      return;
    }
    if (saving) {
      return;
    }
    setSaving(true);
    setSaveError(null);
    try {
      const updated = normalizeRules(
        await update({
          enabled: draft.enabled,
          retention_days: draftRetentionDays,
        }),
      );
      setRules(updated);
      setDraft({
        enabled: updated.enabled,
        retention_days: updated.retention_days,
      });
    } catch (caught) {
      setSaveError(describeError(caught));
    } finally {
      setSaving(false);
    }
  };

  const runCleanup = async () => {
    const cleanup = http.cleanupExpiredArchivedSessions;
    if (!cleanup) {
      setCleanupError(t("This host does not expose archived session cleanup."));
      return;
    }
    if (cleaning) {
      return;
    }
    setCleaning(true);
    setCleanupError(null);
    try {
      const result = await cleanup();
      setCleanupResult(result);
      setConfirming(false);
      const list = http.listArchivedThreads;
      if (list) {
        try {
          setPreviewThreads(await list());
        } catch {
          // Keep the previous preview when the refresh fails.
        }
      } else {
        const deletedIds = new Set(
          result.items
            .filter((item) => item.thread_deleted)
            .map((item) => item.thread_id),
        );
        setPreviewThreads((current) =>
          current
            ? current.filter((thread) => !deletedIds.has(thread.thread_id))
            : current,
        );
      }
    } catch (caught) {
      setCleanupError(describeError(caught));
    } finally {
      setCleaning(false);
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={t("Clean up archived sessions")}
      description={t(
        "Automatically remove archived sessions after a retention period, or clean them up manually now.",
      )}
    >
      <div className="space-y-3 text-xs">
        {loading && rules === null ? (
          <p className="text-muted-foreground">{t("Loading cleanup rules…")}</p>
        ) : null}
        {loadError ? (
          <div
            role="alert"
            className="flex flex-wrap items-center gap-2 rounded-md border border-danger/40 bg-danger-surface px-2 py-1.5 text-danger"
          >
            <TriangleAlert aria-hidden="true" className="size-3.5 shrink-0" />
            <span className="min-w-0 flex-1">{loadError}</span>
            <Button
              size="sm"
              variant="outline"
              onClick={() => void loadRules()}
            >
              {t("Retry")}
            </Button>
          </div>
        ) : null}
        {rules !== null ? (
          <div className="space-y-3">
            <label className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface px-3 py-2">
              <span>
                <strong className="block text-foreground">
                  {t("Enable automatic cleanup")}
                </strong>
                <span className="text-muted-foreground">
                  {t(
                    "Runs hourly in the background, deleting archived sessions with their agent tool sessions and worktrees past the retention period.",
                  )}
                </span>
              </span>
              <input
                type="checkbox"
                data-testid="archived-cleanup-enabled"
                checked={draft.enabled}
                onChange={(event) =>
                  setDraft((current) => ({
                    ...current,
                    enabled: event.target.checked,
                  }))
                }
              />
            </label>
            <label className="block text-muted-foreground">
              {t("Retention period (days)")}
              <input
                type="number"
                min={RETENTION_MIN_DAYS}
                max={RETENTION_MAX_DAYS}
                data-testid="archived-cleanup-retention"
                value={draft.retention_days}
                onChange={(event) =>
                  setDraft((current) => ({
                    ...current,
                    retention_days: clampRetentionDays(
                      Number(event.target.value) || RETENTION_MIN_DAYS,
                    ),
                  }))
                }
                className="mt-1 block w-32 rounded-md border border-border bg-surface px-2 py-1 text-foreground"
              />
            </label>
            {saveError ? (
              <p role="alert" className="text-danger">
                {saveError}
              </p>
            ) : null}
            <div className="flex justify-end">
              <Button
                size="sm"
                data-testid="archived-cleanup-save"
                disabled={saving}
                onClick={() => void saveRules()}
              >
                {saving ? t("Saving…") : t("Save rules")}
              </Button>
            </div>
          </div>
        ) : null}
        <div className="space-y-2 rounded-md border border-border bg-surface px-3 py-2">
          {previewLoading ? (
            <p className="text-muted-foreground">
              {t("Loading archived sessions…")}
            </p>
          ) : previewError ? (
            <p role="alert" className="text-danger">
              {previewError}
            </p>
          ) : expiredCount !== null ? (
            <p className="text-muted-foreground">
              {t(
                "{count} archived sessions on this host are past the retention period.",
                { count: expiredCount },
              )}
            </p>
          ) : null}
          {confirming ? (
            <div className="space-y-2">
              <p className="font-semibold text-foreground">
                {t("Clean up expired archived sessions?")}
              </p>
              <p className="text-danger">
                {t(
                  "Cleaning up permanently deletes archived Braid sessions, their matching agent tool sessions and subagent sessions, and their Braid worktrees. This cannot be undone.",
                )}
              </p>
              {cleanupError ? (
                <p role="alert" className="text-danger">
                  {cleanupError}
                </p>
              ) : null}
              <div className="flex justify-end gap-2">
                <Button
                  size="sm"
                  variant="outline"
                  disabled={cleaning}
                  onClick={() => {
                    setConfirming(false);
                    setCleanupError(null);
                  }}
                >
                  {t("Cancel")}
                </Button>
                <Button
                  size="sm"
                  variant="danger"
                  data-testid="archived-cleanup-confirm"
                  disabled={cleaning}
                  onClick={() => void runCleanup()}
                >
                  {cleaning ? t("Cleaning up…") : t("Confirm cleanup")}
                </Button>
              </div>
            </div>
          ) : (
            <div className="flex justify-end">
              <Button
                size="sm"
                variant="danger"
                data-testid="archived-cleanup-expired"
                disabled={!canCleanup}
                onClick={() => {
                  setCleanupError(null);
                  setCleanupResult(null);
                  setConfirming(true);
                }}
              >
                {t("Clean up expired")}
              </Button>
            </div>
          )}
        </div>
        {cleanupError && !confirming ? (
          <p role="alert" className="text-danger">
            {cleanupError}
          </p>
        ) : null}
        {cleanupResult ? <CleanupResultView result={cleanupResult} /> : null}
      </div>
      <div className="mt-3 flex justify-end">
        <Button variant="outline" onClick={() => onOpenChange(false)}>
          {t("Close")}
        </Button>
      </div>
    </Dialog>
  );
}

export type ArchivedThreadCleanupDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  http: ArchivedCleanupHttp;
  thread: Thread | null;
};

export function ArchivedThreadCleanupDialog({
  open,
  onOpenChange,
  http,
  thread,
}: ArchivedThreadCleanupDialogProps) {
  const t = useT();
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<ArchivedSessionCleanupResponse | null>(
    null,
  );
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    setRunning(false);
    setResult(null);
    setError(null);
  }, [open, thread?.thread_id]);

  const run = async () => {
    if (!thread) {
      return;
    }
    const cleanup = http.cleanupArchivedSession;
    if (!cleanup) {
      setError(t("This host does not expose archived session cleanup."));
      return;
    }
    if (running) {
      return;
    }
    setRunning(true);
    setError(null);
    try {
      setResult(await cleanup(thread.thread_id));
    } catch (caught) {
      setError(describeError(caught));
    } finally {
      setRunning(false);
    }
  };

  const title = thread ? threadDisplayTitle(thread.title, t) : "";

  return (
    <Dialog
      open={open && thread !== null}
      onOpenChange={onOpenChange}
      title={t("Clean up archived session")}
      description={
        thread
          ? t(
              'Permanently delete "{title}" from Braid, its matching agent tool session and subagent sessions, and its Braid worktree? This cannot be undone.',
              { title },
            )
          : undefined
      }
    >
      <div className="space-y-3 text-xs">
        {error ? (
          <p role="alert" className="text-danger">
            {error}
          </p>
        ) : null}
        {result ? <CleanupResultView result={result} /> : null}
      </div>
      <div className="mt-3 flex justify-end gap-2">
        {result ? (
          <Button
            data-testid="archived-thread-cleanup-done"
            onClick={() => onOpenChange(false)}
          >
            {t("Done")}
          </Button>
        ) : (
          <>
            <Button
              variant="outline"
              disabled={running}
              onClick={() => onOpenChange(false)}
            >
              {t("Cancel")}
            </Button>
            <Button
              variant="danger"
              data-testid="archived-thread-cleanup-confirm"
              disabled={running || !thread}
              onClick={() => void run()}
            >
              {running ? t("Cleaning up…") : t("Clean up now")}
            </Button>
          </>
        )}
      </div>
    </Dialog>
  );
}
