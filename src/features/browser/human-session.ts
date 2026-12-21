import type { BrowserSession, ControlLease } from "@braid/protocol-ts";

/** One live browser session paired with the lease that governs its control. */
export type HumanSessionCandidate = {
  session: BrowserSession;
  lease?: ControlLease | null;
};

/**
 * Picks the browser session a human link-open should reuse.
 *
 * Closed and crashed sessions are ignored, and a session held by an active
 * agent lease is never treated as human-controlled. A session bound to the
 * current thread wins over other threads; within the winning pool the newest
 * `updated_at` wins, with session id as a deterministic tie-breaker.
 */
export function pickHumanBrowserSession(
  candidates: HumanSessionCandidate[],
  threadId?: string | null,
): BrowserSession | null {
  const usable = candidates.filter(({ session, lease }) => {
    if (session.status === "closed" || session.status === "crashed") {
      return false;
    }
    if (lease && lease.status === "active" && lease.owner_kind === "agent") {
      return false;
    }
    return true;
  });
  if (usable.length === 0) {
    return null;
  }
  const threadMatches = threadId
    ? usable.filter(({ session }) => session.thread_id === threadId)
    : [];
  const pool = threadMatches.length > 0 ? threadMatches : usable;
  const ranked = [...pool].sort((left, right) => {
    if (right.session.updated_at !== left.session.updated_at) {
      return right.session.updated_at - left.session.updated_at;
    }
    return left.session.session_id.localeCompare(right.session.session_id);
  });
  return ranked[0]?.session ?? null;
}
