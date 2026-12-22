import type { AgentSessionCandidate } from "@braid/protocol-ts";
import { providerFallbackName } from "@/lib/providers";

export type HistoryGroupMode = "project" | "agent";
export type HistorySortMode = "updated" | "created";

export type HistorySessionFilter = {
  query: string;
  agents: ReadonlySet<string>;
  hideEmpty: boolean;
};

export type HistorySessionGroup = {
  key: string;
  label: string;
  sessions: AgentSessionCandidate[];
};

/** Display name of the agent that recorded a native session. */
export function sessionAgentLabel(source: string): string {
  return providerFallbackName(source);
}

function matchesQuery(session: AgentSessionCandidate, query: string): boolean {
  if (!query) {
    return true;
  }
  const haystack = [
    session.title,
    session.cwd,
    session.branch ?? "",
    session.model ?? "",
    session.first_prompt ?? "",
    ...session.preview_messages.map((message) => message.text),
  ]
    .join("\n")
    .toLowerCase();
  return haystack.includes(query);
}

/** Applies the search text, agent picker and hide-empty filter. */
export function filterHistorySessions(
  sessions: readonly AgentSessionCandidate[],
  { query, agents, hideEmpty }: HistorySessionFilter,
): AgentSessionCandidate[] {
  const needle = query.trim().toLowerCase();
  return sessions.filter((session) => {
    if (!agents.has(session.source)) {
      return false;
    }
    if (hideEmpty && !session.resumable) {
      return false;
    }
    return matchesQuery(session, needle);
  });
}

function projectLabel(cwd: string): string {
  const trimmed = cwd.trim().replace(/[\\/]+$/, "");
  if (!trimmed) {
    return "";
  }
  const segment = trimmed.split(/[\\/]/).filter(Boolean).at(-1);
  return segment || trimmed;
}

/** Groups sorted sessions by project folder or by agent label, first-seen order. */
export function groupHistorySessions(
  sessions: readonly AgentSessionCandidate[],
  group: HistoryGroupMode,
): HistorySessionGroup[] {
  const groups = new Map<string, HistorySessionGroup>();
  for (const session of sessions) {
    const key =
      group === "agent" ? session.source : session.cwd.trim() || "(unknown)";
    const label =
      group === "agent"
        ? sessionAgentLabel(session.source)
        : projectLabel(session.cwd) || "(unknown)";
    const existing = groups.get(key);
    if (existing) {
      existing.sessions.push(session);
    } else {
      groups.set(key, { key, label, sessions: [session] });
    }
  }
  return [...groups.values()];
}

function updatedAtOf(session: AgentSessionCandidate): number {
  const value = session.updated_at;
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

/**
 * Orders sessions newest-updated first by default. Candidate rows carry no
 * creation timestamp, so the "Created" sort falls back to updated_at ascending
 * (oldest session first); Array.sort keeps equal timestamps in input order.
 */
export function sortHistorySessions(
  sessions: readonly AgentSessionCandidate[],
  sort: HistorySortMode,
): AgentSessionCandidate[] {
  const direction = sort === "created" ? 1 : -1;
  return [...sessions].sort(
    (left, right) => (updatedAtOf(left) - updatedAtOf(right)) * direction,
  );
}
