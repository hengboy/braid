import type { BraidStoreApi, BrowserClient } from "@braid/client-runtime";
import type {
  BrowserApproval,
  BrowserHandoff,
  BrowserSession,
} from "@braid/protocol-ts";
import { useState } from "react";
import { describeError } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import {
  BrowserApprovalCard,
  type BrowserApprovalDecision,
} from "./BrowserApprovalCard";
import { BrowserHandoffCard } from "./BrowserHandoffCard";

/** One active browser notice rendered inline in its owning thread's timeline. */
export type BrowserTimelineNotice =
  | {
      kind: "approval";
      sessionId: string;
      approval: BrowserApproval;
    }
  | {
      kind: "handoff";
      sessionId: string;
      handoff?: BrowserHandoff | null;
      legacyWaiting?: boolean;
      session?: BrowserSession;
    };

export type BrowserInlineNoticeProps = {
  notice: BrowserTimelineNotice;
  browserClient?: BrowserClient | null;
  hostId: string;
  store: BraidStoreApi;
  onOpenBrowser?: () => void;
};

/**
 * Inline browser notice row for the owning conversation timeline. It performs
 * approval and handoff actions against the host and mirrors their results into
 * the shared browser store.
 */
export function BrowserInlineNotice({
  notice,
  browserClient,
  hostId,
  store,
  onOpenBrowser,
}: BrowserInlineNoticeProps) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const missingClientError = t("Browser client is unavailable.");
  const visibleError = error ?? (browserClient ? null : missingClientError);

  const handoff =
    notice.kind === "handoff"
      ? (notice.handoff ?? notice.session?.handoff ?? null)
      : null;
  const handoffActive =
    handoff?.status === "waiting" || handoff?.status === "human_processing";
  const legacyWaiting =
    notice.kind === "handoff"
      ? (notice.legacyWaiting ??
        (!handoff && notice.session?.status === "waiting_human"))
      : false;

  const runAction = async (action: () => Promise<void>, fallback: string) => {
    if (busy) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (actionError) {
      setError(describeError(actionError, t(fallback)));
    } finally {
      setBusy(false);
    }
  };

  const decideApproval = (
    decision: BrowserApprovalDecision,
  ): void | Promise<void> => {
    if (notice.kind !== "approval") {
      return;
    }
    if (!browserClient) {
      setError(missingClientError);
      return;
    }
    const client = browserClient;
    return runAction(async () => {
      const updated = await client.respondApproval(
        notice.approval.approval_id,
        {
          approved: decision !== "deny",
          decided_by: decision === "session" ? "human:session" : "human",
        },
      );
      store.setBrowserApproval(hostId, updated);
    }, "The browser approval decision could not be sent.");
  };

  const completeHandoff = (): void | Promise<void> => {
    if (notice.kind !== "handoff") {
      return;
    }
    if (!browserClient) {
      setError(missingClientError);
      return;
    }
    const client = browserClient;
    return runAction(async () => {
      if (handoffActive) {
        const response = await client.completeHandoff(notice.sessionId, {
          by: "human",
        });
        store.upsertBrowserSession(hostId, response.session);
        if (response.lease !== undefined) {
          store.setBrowserLease(
            hostId,
            notice.sessionId,
            response.lease ?? null,
          );
        }
        return;
      }
      const response = await client.releaseControl(notice.sessionId);
      store.setBrowserLease(hostId, notice.sessionId, response.lease ?? null);
    }, "The browser handoff could not be completed.");
  };

  const cancelHandoff = (): void | Promise<void> => {
    if (notice.kind !== "handoff") {
      return;
    }
    if (!browserClient) {
      setError(missingClientError);
      return;
    }
    const client = browserClient;
    return runAction(async () => {
      const response = await client.cancelHandoff(notice.sessionId, {
        by: "human",
      });
      store.upsertBrowserSession(hostId, response.session);
      if (response.lease !== undefined) {
        store.setBrowserLease(hostId, notice.sessionId, response.lease ?? null);
      }
    }, "The browser handoff could not be cancelled.");
  };

  const extendHandoff = (): void | Promise<void> => {
    if (notice.kind !== "handoff") {
      return;
    }
    if (!browserClient) {
      setError(missingClientError);
      return;
    }
    const client = browserClient;
    return runAction(async () => {
      const response = await client.extendHandoff(notice.sessionId);
      store.upsertBrowserSession(hostId, response.session);
      if (response.lease !== undefined) {
        store.setBrowserLease(hostId, notice.sessionId, response.lease ?? null);
      }
    }, "The browser handoff could not be extended.");
  };

  return (
    <div
      data-testid="browser-inline-notice"
      data-browser-inline-notice={notice.kind}
      data-session-id={notice.sessionId}
      className="flex flex-col gap-2"
    >
      {notice.kind === "approval" ? (
        <BrowserApprovalCard
          approval={notice.approval}
          onDecide={decideApproval}
          busy={busy}
          error={visibleError}
          onOpenBrowser={onOpenBrowser}
        />
      ) : (
        <BrowserHandoffCard
          handoff={handoff}
          legacyWaiting={legacyWaiting}
          handoffBusy={busy}
          handoffError={visibleError}
          onOpenBrowser={onOpenBrowser}
          onReturnControl={() => void completeHandoff()}
          onCancelHandoff={() => void cancelHandoff()}
          onExtendHandoff={() => void extendHandoff()}
        />
      )}
    </div>
  );
}
