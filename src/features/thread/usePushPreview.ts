import type { BraidStoreApi } from "@braid/client-runtime";
import type {
  PushCommit,
  PushPreviewResponse,
  Workspace,
} from "@braid/protocol-ts";
import { QueryClientContext, useQuery } from "@tanstack/react-query";
import { useContext } from "react";
import { useT } from "@/lib/i18n";
import {
  sessionStandaloneClient,
  useWorkspaceChangeRefetch,
} from "./useSessionChanges";

/** Source pieces the session card reads the push preview from. */
export type PushPreviewSource = {
  /** Host whose checkout is read; it also scopes the query key. */
  hostId?: string;
  /** Store whose per-workspace file-change counter refreshes the preview. */
  store?: BraidStoreApi;
  /** Commits-to-push reader of the same host client. */
  getPushPreview?: (workspaceId: string) => Promise<PushPreviewResponse>;
};

/** Commits-to-push state the card renders. */
export type SessionPushPreview = {
  state: "loading" | "error" | "ready";
  ahead: number;
  commits: PushCommit[];
  has_more: boolean;
};

/**
 * Commits `HEAD` of the conversation's checkout would push to its origin,
 * read from local refs only. It stays disabled unless the workspace is an
 * active Git checkout with a push reader, and returns `null` while inactive so
 * a checkout cleaned after its preview loaded stops showing stale commits. A
 * host file-change event refreshes it, so an external commit or push moves the
 * ahead count without waiting for the workspace to be re-selected.
 */
export function usePushPreview({
  source,
  workspace,
  enabled = true,
}: {
  source?: PushPreviewSource;
  workspace?: Workspace | null;
  enabled?: boolean;
}): SessionPushPreview | null {
  const t = useT();
  const hostId = source?.hostId ?? "";
  const getPushPreview = source?.getPushPreview;
  const workspaceId = workspace?.workspace_id ?? "";

  const active =
    enabled &&
    workspace?.status === "active" &&
    (workspace.kind === "worktree" || workspace.kind === "main") &&
    Boolean(getPushPreview) &&
    Boolean(workspace.workspace_id);

  const queryClient = useContext(QueryClientContext) ?? sessionStandaloneClient;
  const previewQuery = useQuery(
    {
      queryKey: [hostId, "workspace", workspaceId, "push"],
      queryFn: async (): Promise<PushPreviewResponse> => {
        if (!getPushPreview) {
          throw new Error(t("This host does not expose a push preview."));
        }
        return getPushPreview(workspaceId);
      },
      enabled: active,
    },
    queryClient,
  );

  useWorkspaceChangeRefetch(source, workspaceId, active, previewQuery.refetch);

  if (!active) {
    return null;
  }
  if (previewQuery.isError) {
    return { state: "error", ahead: 0, commits: [], has_more: false };
  }
  const data = previewQuery.data;
  if (!data) {
    return { state: "loading", ahead: 0, commits: [], has_more: false };
  }
  return {
    state: "ready",
    ahead: data.ahead,
    commits: data.commits,
    has_more: data.has_more,
  };
}
