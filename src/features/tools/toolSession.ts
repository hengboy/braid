import type {
  ForgeAnalysisRunner,
  MergePullRequestResponse,
  PrereviewResponse,
  ProjectIssues,
  ProjectPullRequests,
  ResearchResponse,
} from "@braid/protocol-ts";
import type { AnalysisRunnerWire } from "./analysisRunner";

export type ToolHttp = {
  getProjectPullRequests?: (projectId: string) => Promise<ProjectPullRequests>;
  getProjectIssues?: (projectId: string) => Promise<ProjectIssues>;
  prereviewPullRequest?: (
    projectId: string,
    number: number,
    runner?: ForgeAnalysisRunner,
  ) => Promise<PrereviewResponse>;
  researchIssue?: (
    projectId: string,
    number: number,
    runner?: ForgeAnalysisRunner,
  ) => Promise<ResearchResponse>;
  mergePullRequest?: (
    projectId: string,
    number: number,
  ) => Promise<MergePullRequestResponse>;
};

export type WorkflowSessionKind = "review" | "implementation";

export type StartWorkflowSessionInput = {
  kind: WorkflowSessionKind;
  projectId: string;
  number: number;
  branch: string;
  prompt: string;
  runner?: AnalysisRunnerWire;
};

export type StartWorkflowSessionResult = {
  threadId?: string;
  worktree?: string;
} | null;

export type ToolNavigateTarget = {
  kind: "pull-request" | "issue";
  projectId: string;
  number: number;
};

export function buildReviewPrompt(input: {
  number: number;
  title?: string;
  branch?: string;
}): string {
  const title = input.title ? ` ${input.title}` : "";
  return [
    `Review pull request #${input.number}${title}.`,
    input.branch ? `Branch: ${input.branch}.` : "",
    "Inspect the diff, list concrete findings ordered by severity, and propose focused fixes or follow-up issues.",
  ]
    .filter(Boolean)
    .join(" ");
}

export function buildResearchPrompt(input: {
  number: number;
  title?: string;
}): string {
  const title = input.title ? ` ${input.title}` : "";
  return [
    `Research issue #${input.number}${title}.`,
    "Read the relevant code, assess feasibility, outline an implementation plan, call out risks and any split suggestion, and estimate the work.",
  ].join(" ");
}

export function buildImplementationPrompt(input: {
  number: number;
  title?: string;
}): string {
  const title = input.title ? ` ${input.title}` : "";
  return [
    `Implement fix for issue #${input.number}${title}.`,
    "Work in an isolated worktree on a fix branch, add tests, and report changed files and verification.",
  ].join(" ");
}
