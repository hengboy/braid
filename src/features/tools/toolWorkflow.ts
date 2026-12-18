import type { PullRequestState } from "@braid/protocol-ts";
import { useCallback, useState } from "react";
import type { PrereviewRecord, ResearchRecord } from "./analysisRunner";

export type ToolEventKind =
  | "created"
  | "prereview_done"
  | "research_done"
  | "review_session"
  | "implementation_session"
  | "comment_draft"
  | "derived_issue"
  | "produced_pr"
  | "review_done"
  | "merged"
  | "issue_closed";

export const TOOL_EVENT_LABEL_KEYS: Record<ToolEventKind, string> = {
  created: "Created",
  prereview_done: "Pre-review complete",
  research_done: "Research complete",
  review_session: "Review session",
  implementation_session: "Implementation session",
  comment_draft: "Comment draft",
  derived_issue: "Derived issue",
  produced_pr: "Produced PR",
  review_done: "Review complete",
  merged: "Merge complete",
  issue_closed: "Issue closed",
};

export const MILESTONE_EVENT_KINDS: ReadonlySet<ToolEventKind> = new Set([
  "prereview_done",
  "research_done",
  "review_done",
  "produced_pr",
  "merged",
  "issue_closed",
]);

export type ToolEvent = {
  id: string;
  at: number;
  kind: ToolEventKind;
  detail?: string;
};

export type ToolRef = {
  kind: "pr" | "issue";
  projectId: string;
  /** Issue numbers are numeric; derived drafts carry a reserved local number. */
  number: number;
};

export type ReviewSession = {
  id: string;
  projectId: string;
  prNumber: number;
  status: "running" | "done";
  branch: string;
  worktree: string;
  threadId?: string;
  startedAt: number;
  finishedAt?: number;
};

export type ImplementationSession = {
  id: string;
  projectId: string;
  issueNumber: number;
  status: "running" | "done";
  branch: string;
  worktree: string;
  threadId?: string;
  startedAt: number;
  finishedAt?: number;
};

export type CommentDraft = {
  text: string;
  createdAt: number;
};

export type DerivedIssue = {
  id: string;
  projectId: string;
  /** Reserved local number used as the research request target. */
  number: number;
  displayNumber: string;
  title: string;
  body: string;
  sourcePrNumber: number;
  createdAt: number;
};

export type ToolWorkflowState = {
  prereviews: Record<string, PrereviewRecord>;
  researches: Record<string, ResearchRecord>;
  reviewSessions: Record<string, ReviewSession>;
  implementationSessions: Record<string, ImplementationSession>;
  drafts: Record<string, CommentDraft>;
  reviewed: Record<string, true>;
  merged: Record<string, true>;
  issueClosed: Record<string, true>;
  derivedIssues: DerivedIssue[];
  prIssues: Record<string, number>;
  issuePrs: Record<string, number>;
  events: Record<string, ToolEvent[]>;
};

export type ToolNavTarget = {
  nonce: number;
  kind: "pull-request" | "issue";
  projectId: string;
  number: number;
};

export type ToolWorkflowController = {
  state: ToolWorkflowState;
  update: (updater: (state: ToolWorkflowState) => ToolWorkflowState) => void;
};

export function emptyToolWorkflowState(): ToolWorkflowState {
  return {
    prereviews: {},
    researches: {},
    reviewSessions: {},
    implementationSessions: {},
    drafts: {},
    reviewed: {},
    merged: {},
    issueClosed: {},
    derivedIssues: [],
    prIssues: {},
    issuePrs: {},
    events: {},
  };
}

export function prKey(projectId: string, number: number): string {
  return `${projectId}#pr:${number}`;
}

export function issueKey(projectId: string, number: number): string {
  return `${projectId}#issue:${number}`;
}

export function toolRefKey(ref: ToolRef): string {
  return ref.kind === "pr"
    ? prKey(ref.projectId, ref.number)
    : issueKey(ref.projectId, ref.number);
}

function appendEvent(
  state: ToolWorkflowState,
  ref: ToolRef,
  kind: ToolEventKind,
  at: number,
  detail?: string,
): ToolWorkflowState {
  const key = toolRefKey(ref);
  const existing = state.events[key] ?? [];
  const event: ToolEvent = {
    id: `${key}:${kind}:${existing.length}:${at}`,
    at,
    kind,
    ...(detail ? { detail } : {}),
  };
  return {
    ...state,
    events: {
      ...state.events,
      [key]: [...existing, event].slice(-200),
    },
  };
}

function withEvent(
  state: ToolWorkflowState,
  ref: ToolRef,
  kind: ToolEventKind,
  detail?: string,
  at = Date.now(),
): ToolWorkflowState {
  let next = state;
  const existing = next.events[toolRefKey(ref)] ?? [];
  if (
    kind !== "created" &&
    !existing.some((event) => event.kind === "created")
  ) {
    next = appendEvent(next, ref, "created", Math.max(0, at - 1));
  }
  return appendEvent(next, ref, kind, at, detail);
}

/** Seeds the 新建 node once when a detail or session screen opens. */
export function ensureCreatedEvent(
  state: ToolWorkflowState,
  ref: ToolRef,
  at = Date.now(),
): ToolWorkflowState {
  const existing = state.events[toolRefKey(ref)] ?? [];
  if (existing.some((event) => event.kind === "created")) {
    return state;
  }
  const created =
    existing.length > 0
      ? Math.max(0, Math.min(...existing.map((event) => event.at)) - 1)
      : at;
  return appendEvent(state, ref, "created", created);
}

/** Sorted timeline, with a synthetic 新建 node before actions exist. */
export function timelineFor(
  state: ToolWorkflowState,
  ref: ToolRef,
): ToolEvent[] {
  const events = state.events[toolRefKey(ref)] ?? [];
  const sorted = [...events].sort((left, right) => left.at - right.at);
  if (sorted.some((event) => event.kind === "created")) {
    return sorted;
  }
  const firstAt = sorted[0]?.at ?? Date.now();
  return [
    {
      id: `${toolRefKey(ref)}:created:synthetic`,
      at: Math.max(0, firstAt - 1),
      kind: "created",
    },
    ...sorted,
  ];
}

export function recordPrereview(
  state: ToolWorkflowState,
  projectId: string,
  number: number,
  record: PrereviewRecord,
): ToolWorkflowState {
  const normalised = { ...record, projectId, number };
  const next = {
    ...state,
    prereviews: { ...state.prereviews, [prKey(projectId, number)]: normalised },
  };
  return withEvent(
    next,
    { kind: "pr", projectId, number },
    "prereview_done",
    `${normalised.providerId} · ${normalised.result.risk}`,
  );
}

export function recordResearch(
  state: ToolWorkflowState,
  projectId: string,
  number: number,
  record: ResearchRecord,
): ToolWorkflowState {
  const normalised = { ...record, projectId, number };
  const next = {
    ...state,
    researches: {
      ...state.researches,
      [issueKey(projectId, number)]: normalised,
    },
  };
  return withEvent(
    next,
    { kind: "issue", projectId, number },
    "research_done",
    normalised.providerId,
  );
}

export function createReviewSession(
  state: ToolWorkflowState,
  input: {
    projectId: string;
    prNumber: number;
    branch?: string;
    worktree?: string;
  },
): ToolWorkflowState {
  const key = prKey(input.projectId, input.prNumber);
  if (state.reviewSessions[key]) {
    return state;
  }
  const session: ReviewSession = {
    id: `review:${key}`,
    projectId: input.projectId,
    prNumber: input.prNumber,
    status: "running",
    branch: input.branch ?? `review/pr-${input.prNumber}`,
    worktree:
      input.worktree ?? `~/.braid/worktrees/review-pr-${input.prNumber}`,
    startedAt: Date.now(),
  };
  const next = {
    ...state,
    reviewSessions: { ...state.reviewSessions, [key]: session },
  };
  return withEvent(
    next,
    { kind: "pr", projectId: input.projectId, number: input.prNumber },
    "review_session",
    session.branch,
  );
}

export function attachReviewThread(
  state: ToolWorkflowState,
  projectId: string,
  prNumber: number,
  threadId: string,
  worktree?: string,
): ToolWorkflowState {
  const key = prKey(projectId, prNumber);
  const session = state.reviewSessions[key];
  if (!session) {
    return state;
  }
  return {
    ...state,
    reviewSessions: {
      ...state.reviewSessions,
      [key]: {
        ...session,
        threadId,
        ...(worktree ? { worktree } : {}),
      },
    },
  };
}

export function finishReviewSession(
  state: ToolWorkflowState,
  projectId: string,
  prNumber: number,
): ToolWorkflowState {
  const key = prKey(projectId, prNumber);
  const session = state.reviewSessions[key];
  const next: ToolWorkflowState = {
    ...state,
    reviewed: { ...state.reviewed, [key]: true },
    reviewSessions: session
      ? {
          ...state.reviewSessions,
          [key]: {
            ...session,
            status: "done",
            finishedAt: Date.now(),
          },
        }
      : state.reviewSessions,
  };
  return withEvent(
    next,
    { kind: "pr", projectId, number: prNumber },
    "review_done",
  );
}

export function recordCommentDraft(
  state: ToolWorkflowState,
  projectId: string,
  prNumber: number,
  text: string,
): ToolWorkflowState {
  const key = prKey(projectId, prNumber);
  const next: ToolWorkflowState = {
    ...state,
    drafts: { ...state.drafts, [key]: { text, createdAt: Date.now() } },
  };
  return withEvent(
    next,
    { kind: "pr", projectId, number: prNumber },
    "comment_draft",
  );
}

export function createDerivedIssue(
  state: ToolWorkflowState,
  input: {
    projectId: string;
    sourcePrNumber: number;
    title: string;
    body: string;
  },
): ToolWorkflowState {
  const index = state.derivedIssues.length + 1;
  const issue: DerivedIssue = {
    id: `derived:${input.projectId}:${input.sourcePrNumber}:${index}`,
    projectId: input.projectId,
    number: 900000 + index,
    displayNumber: `D${index}`,
    title: input.title,
    body: input.body,
    sourcePrNumber: input.sourcePrNumber,
    createdAt: Date.now(),
  };
  const next: ToolWorkflowState = {
    ...state,
    derivedIssues: [...state.derivedIssues, issue],
  };
  const withPrEvent = withEvent(
    next,
    { kind: "pr", projectId: input.projectId, number: input.sourcePrNumber },
    "derived_issue",
    input.title,
  );
  return withEvent(
    withPrEvent,
    { kind: "issue", projectId: input.projectId, number: issue.number },
    "created",
  );
}

export function createImplementationSession(
  state: ToolWorkflowState,
  input: {
    projectId: string;
    issueNumber: number;
    branch?: string;
    worktree?: string;
  },
): ToolWorkflowState {
  const key = issueKey(input.projectId, input.issueNumber);
  if (state.implementationSessions[key]) {
    return state;
  }
  const session: ImplementationSession = {
    id: `implementation:${key}`,
    projectId: input.projectId,
    issueNumber: input.issueNumber,
    status: "running",
    branch: input.branch ?? `fix/issue-${input.issueNumber}`,
    worktree:
      input.worktree ?? `~/.braid/worktrees/fix-issue-${input.issueNumber}`,
    startedAt: Date.now(),
  };
  const next = {
    ...state,
    implementationSessions: {
      ...state.implementationSessions,
      [key]: session,
    },
  };
  return withEvent(
    next,
    { kind: "issue", projectId: input.projectId, number: input.issueNumber },
    "implementation_session",
    session.branch,
  );
}

export function attachImplementationThread(
  state: ToolWorkflowState,
  projectId: string,
  issueNumber: number,
  threadId: string,
  worktree?: string,
): ToolWorkflowState {
  const key = issueKey(projectId, issueNumber);
  const session = state.implementationSessions[key];
  if (!session) {
    return state;
  }
  return {
    ...state,
    implementationSessions: {
      ...state.implementationSessions,
      [key]: {
        ...session,
        threadId,
        ...(worktree ? { worktree } : {}),
      },
    },
  };
}

export function finishImplementationSession(
  state: ToolWorkflowState,
  projectId: string,
  issueNumber: number,
): ToolWorkflowState {
  const key = issueKey(projectId, issueNumber);
  const session = state.implementationSessions[key];
  if (!session) {
    return state;
  }
  return {
    ...state,
    implementationSessions: {
      ...state.implementationSessions,
      [key]: {
        ...session,
        status: "done",
        finishedAt: Date.now(),
      },
    },
  };
}

export function linkPrToIssue(
  state: ToolWorkflowState,
  projectId: string,
  prNumber: number,
  issueNumber: number,
): ToolWorkflowState {
  const pKey = prKey(projectId, prNumber);
  const iKey = issueKey(projectId, issueNumber);
  if (
    state.prIssues[pKey] === issueNumber &&
    state.issuePrs[iKey] === prNumber
  ) {
    return state;
  }
  const next: ToolWorkflowState = {
    ...state,
    prIssues: { ...state.prIssues, [pKey]: issueNumber },
    issuePrs: { ...state.issuePrs, [iKey]: prNumber },
  };
  return withEvent(
    next,
    { kind: "issue", projectId, number: issueNumber },
    "produced_pr",
    `#${prNumber}`,
  );
}

export function mergeLocalPullRequest(
  state: ToolWorkflowState,
  projectId: string,
  prNumber: number,
  linkedIssueNumber?: number,
): ToolWorkflowState {
  const pKey = prKey(projectId, prNumber);
  let next: ToolWorkflowState = {
    ...state,
    merged: { ...state.merged, [pKey]: true },
  };
  next = withEvent(next, { kind: "pr", projectId, number: prNumber }, "merged");
  if (linkedIssueNumber !== undefined) {
    const iKey = issueKey(projectId, linkedIssueNumber);
    const mergedWithLinks: ToolWorkflowState = {
      ...next,
      issueClosed: { ...next.issueClosed, [iKey]: true },
      prIssues: { ...next.prIssues, [pKey]: linkedIssueNumber },
      issuePrs: { ...next.issuePrs, [iKey]: prNumber },
    };
    return withEvent(
      mergedWithLinks,
      { kind: "issue", projectId, number: linkedIssueNumber },
      "issue_closed",
    );
  }
  return next;
}

/** Reads an issue reference such as `fix/issue-7` or `issue/7`. */
export function parseIssueNumberFromBranch(headBranch: string): number | null {
  const match = /(?:^|[^a-z0-9])issue[-_/ ]?(\d+)/i.exec(headBranch);
  if (!match) {
    return null;
  }
  const value = Number.parseInt(match[1] ?? "", 10);
  return Number.isFinite(value) && value > 0 ? value : null;
}

export function linkedIssueNumber(
  state: ToolWorkflowState,
  projectId: string,
  prNumber: number,
  headBranch: string,
): number | undefined {
  const explicit = state.prIssues[prKey(projectId, prNumber)];
  if (explicit !== undefined) {
    return explicit;
  }
  return parseIssueNumberFromBranch(headBranch) ?? undefined;
}

export function linkedPrNumber(
  state: ToolWorkflowState,
  projectId: string,
  issueNumber: number,
): number | undefined {
  return state.issuePrs[issueKey(projectId, issueNumber)];
}

export const PR_STAGES = [
  "all",
  "new",
  "prereviewed",
  "in_session",
  "reviewed",
  "merged",
] as const;
export type PrStage = (typeof PR_STAGES)[number];

export const ISSUE_STAGES = [
  "all",
  "new",
  "researched",
  "in_session",
  "done",
] as const;
export type IssueStage = (typeof ISSUE_STAGES)[number];

export function prStage(
  state: ToolWorkflowState,
  projectId: string,
  pullRequest: {
    number: number;
    state: PullRequestState;
  },
): Exclude<PrStage, "all"> {
  const key = prKey(projectId, pullRequest.number);
  if (state.merged[key] || pullRequest.state === "merged") {
    return "merged";
  }
  if (state.reviewed[key]) {
    return "reviewed";
  }
  const session = state.reviewSessions[key];
  if (session?.status === "running") {
    return "in_session";
  }
  if (session) {
    return "reviewed";
  }
  if (state.prereviews[key]) {
    return "prereviewed";
  }
  return "new";
}

export function issueStage(
  state: ToolWorkflowState,
  projectId: string,
  issueNumber: number,
): Exclude<IssueStage, "all"> {
  const key = issueKey(projectId, issueNumber);
  const pr = state.issuePrs[key];
  const prMerged =
    pr !== undefined && state.merged[prKey(projectId, pr)] === true;
  if (state.issueClosed[key] || prMerged) {
    return "done";
  }
  const session = state.implementationSessions[key];
  if (session?.status === "running") {
    return "in_session";
  }
  if (session?.status === "done") {
    return "done";
  }
  if (state.researches[key]) {
    return "researched";
  }
  return "new";
}

/**
 * Per-host local workflow state for the Pull requests and Issues pages. It
 * lives in App so navigating between the pages keeps links, cached analyses,
 * drafts, sessions and local merge/close transitions for the session.
 */
export function useToolWorkflowState(hostId: string): ToolWorkflowController {
  const [entry, setEntry] = useState<{
    hostId: string;
    state: ToolWorkflowState;
  }>(() => ({ hostId, state: emptyToolWorkflowState() }));
  const state =
    entry.hostId === hostId ? entry.state : emptyToolWorkflowState();
  const update = useCallback(
    (updater: (current: ToolWorkflowState) => ToolWorkflowState) => {
      setEntry((previous) => {
        const base =
          previous.hostId === hostId
            ? previous.state
            : emptyToolWorkflowState();
        const next = updater(base);
        if (next === base) {
          return previous;
        }
        return { hostId, state: next };
      });
    },
    [hostId],
  );
  return { state, update };
}
