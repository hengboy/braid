import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { useEffect, useRef, useState } from "react";
import { approvalFailureMessage } from "@/components/agentic/approval-card";
import { describeError } from "@/lib/errors";
import { useT } from "@/lib/i18n";

type ApprovalResponderOptions = {
  canRespond?: boolean;
  fallback?: string;
  /** Include a structured `{ message }` payload in the fallback resolution. */
  includePayload?: boolean;
  /** Clear stored errors whenever this key changes. */
  resetKey?: unknown;
};

/** Shared command-channel approval response state for timeline and panel cards. */
export function useApprovalResponder(
  onCommand: ((command: Record<string, unknown>) => unknown) | undefined,
  {
    canRespond = true,
    fallback = "The decision could not be sent.",
    includePayload = false,
    resetKey,
  }: ApprovalResponderOptions = {},
) {
  const t = useT();
  const [errors, setErrors] = useState<Record<string, string>>({});
  const previousResetKey = useRef(resetKey);

  useEffect(() => {
    if (previousResetKey.current !== resetKey) {
      previousResetKey.current = resetKey;
      setErrors({});
    }
  }, [resetKey]);

  const respond = (approval: Approval, decision: ApprovalDecision) => {
    if (!canRespond) {
      return;
    }
    void (async () => {
      try {
        const result = await onCommand?.({
          method: "approval_respond",
          thread_id: approval.thread_id,
          approval_id: approval.approval_id,
          decision,
        });
        const message = approvalFailureMessage(result, t);
        setErrors((current) => {
          if (message === null) {
            if (!(approval.approval_id in current)) {
              return current;
            }
            const next = { ...current };
            delete next[approval.approval_id];
            return next;
          }
          return { ...current, [approval.approval_id]: message };
        });
      } catch (cause) {
        const fallbackText = t(fallback);
        const message = includePayload
          ? describeError(cause, fallbackText)
          : cause instanceof Error && cause.message
            ? cause.message
            : fallbackText;
        setErrors((current) => ({
          ...current,
          [approval.approval_id]: message,
        }));
      }
    })();
  };

  return { errors, respond };
}
