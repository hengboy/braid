import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import type { AgentTeamWorkerPanelProps } from "./AgentTeamWorkerPanel";
import { AgentTeamWorkerPanel } from "./AgentTeamWorkerPanel";

export type { AgentTeamWorkerPanelProps };
/** Backwards-compatible alias: the v5 worker conversation panel. */
export { AgentTeamWorkerPanel, AgentTeamWorkerPanel as AgentTeamRunPanel };
export type AgentTeamRunPanelProps = AgentTeamWorkerPanelProps;

/** DIFF view over an Agent Worker's isolated worktree. */
export type AgentTeamWorkerDiffPanelProps = {
  threadId: string;
  workerId: string;
  title: string;
  client: {
    http: {
      getAgentTeamWorkerDiff?: (
        threadId: string,
        workerId: string,
      ) => Promise<import("@braid/protocol-ts").PaginatedDiffResponse>;
      /** Legacy v4 alias; the v5 worker diff reader takes precedence. */
      getAgentTeamRunDiff?: (
        threadId: string,
        workerId: string,
      ) => Promise<import("@braid/protocol-ts").PaginatedDiffResponse>;
    };
  };
  pluginEnabled?: boolean;
  onCommand: (command: Record<string, unknown>) => unknown;
};

export type AgentTeamDiffPanelProps = AgentTeamWorkerDiffPanelProps;

/** Worktree diff and merge confirmation panel for one isolated Agent Worker. */
export function AgentTeamDiffPanel({
  threadId,
  workerId,
  title,
  client,
  pluginEnabled = true,
  onCommand,
}: AgentTeamWorkerDiffPanelProps) {
  const t = useT();
  const [data, setData] = useState<
    import("@braid/protocol-ts").PaginatedDiffResponse | null
  >(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const fetchDiff =
    client.http.getAgentTeamWorkerDiff ?? client.http.getAgentTeamRunDiff;

  useEffect(() => {
    if (!fetchDiff) {
      setLoading(false);
      setError(t("This host cannot read an Agent Worker worktree diff."));
      return;
    }
    let active = true;
    setLoading(true);
    setError(null);
    void fetchDiff(threadId, workerId)
      .then((response) => {
        if (active) {
          setData(response);
        }
      })
      .catch((cause: unknown) => {
        if (active) {
          setError(
            describeError(cause, t("The worktree diff could not be read.")),
          );
        }
      })
      .finally(() => {
        if (active) {
          setLoading(false);
        }
      });
    return () => {
      active = false;
    };
  }, [fetchDiff, workerId, t, threadId]);

  const runAction = async (method: string) => {
    if (!pluginEnabled || busy) {
      return;
    }
    setBusy(true);
    setActionError(null);
    try {
      const result = await onCommand({
        method,
        thread_id: threadId,
        worker_id: workerId,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setActionError(failure);
      }
    } catch (cause) {
      setActionError(describeError(cause, t("The command could not be sent.")));
    } finally {
      setBusy(false);
    }
  };

  const patchesByPath = new Map(
    (data?.patches ?? []).map((patch) => [patch.path, patch.patch] as const),
  );
  const files =
    data && data.files.length > 0
      ? data.files
      : (data?.patches ?? []).map((patch) => ({
          path: patch.path,
          additions: 0,
          deletions: 0,
        }));

  return (
    <div
      data-agent-team-worker-diff={workerId}
      data-testid="agent-team-diff-panel"
      className="flex min-h-0 min-w-0 flex-1 flex-col"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-border px-4 py-2">
        <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
          {title}
        </h2>
        <Button
          size="sm"
          variant="default"
          disabled={!pluginEnabled || busy || loading}
          onClick={() => void runAction("agent_team_worktree_merge")}
        >
          {t("Confirm & Merge (with Checkpoint)")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={!pluginEnabled || busy || loading}
          onClick={() => void runAction("agent_team_worktree_discard")}
        >
          {t("Discard")}
        </Button>
      </div>
      {!pluginEnabled ? (
        <p
          data-testid="agent-team-diff-readonly"
          className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2.5 py-1.5 text-xs text-muted-foreground"
        >
          {t("Agent Team plugin is disabled. This worktree diff is read-only.")}
        </p>
      ) : null}
      {actionError ? (
        <p role="alert" className="mx-4 mt-2 text-xs text-danger">
          {actionError}
        </p>
      ) : null}
      <div className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-3 py-3">
        {loading ? (
          <p className="text-xs text-muted-foreground">{t("Reading diff…")}</p>
        ) : error ? (
          <p role="alert" className="text-xs text-danger">
            {error}
          </p>
        ) : files.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("This worktree has no changes.")}
          </p>
        ) : (
          <div className="flex flex-col gap-3">
            <ul
              aria-label={t("Changed files")}
              className="flex flex-col gap-1 rounded-md border border-border bg-surface/70 p-1.5"
            >
              {files.map((file) => (
                <li
                  key={file.path}
                  data-agent-worker-diff-file={file.path}
                  className="flex items-center gap-2 text-xs"
                >
                  <span className="min-w-0 flex-1 truncate font-mono text-foreground">
                    {file.path}
                  </span>
                  <span className="shrink-0 font-mono text-2xs text-success tabular-nums">
                    +{file.additions}
                  </span>
                  <span className="shrink-0 font-mono text-2xs text-danger tabular-nums">
                    -{file.deletions}
                  </span>
                </li>
              ))}
            </ul>
            {files.map((file) => {
              const patch = patchesByPath.get(file.path);
              if (!patch) {
                return null;
              }
              return (
                <div
                  key={`patch:${file.path}`}
                  data-agent-worker-diff-patch={file.path}
                  className="overflow-hidden rounded-md border border-border bg-surface/70"
                >
                  <div className="border-b border-border px-2.5 py-1 font-mono text-[11px] text-muted-foreground">
                    {file.path}
                  </div>
                  <pre className="max-h-96 overflow-auto p-2.5 font-mono text-[11px] leading-relaxed text-foreground">
                    {patch}
                  </pre>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
