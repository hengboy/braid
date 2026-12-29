import type {
  AgentExtensionList,
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AgentTeamWorkerSummary,
  AttachmentInfo,
  FileSearchResponse,
  HostDescriptor,
  Thread,
  ThreadArtifact,
  Workspace,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  buildAgentTeamDispatch,
  parseAgentTeamMentions,
} from "@/features/thread/agent-team-runs";
import {
  composeExtensionMessage,
  extensionToken,
  filterAgentExtensions,
  isExtensionKind,
  isLineStart,
  matchExtensionTrigger,
  matchSlashTrigger,
  removeExtensionTokens,
  splitExtensionSegments,
} from "@/features/thread/agentExtensions";
import {
  Composer,
  type ComposerDraft,
  type ComposerInputState,
} from "@/features/thread/Composer";
import {
  readThreadInput,
  writeThreadInput,
} from "@/features/thread/composer-drafts";
import {
  agentTeamIsolationModeForPolicy,
  agentTeamPermissionPolicyForMode,
} from "@/features/thread/permissionModes";
import { makeHostDescriptor } from "./host-fixtures";

function providerSummary(
  providerId: string,
  displayName: string,
  modelId: string,
  modelLabel: string,
  supportsAgentExtensions: boolean,
): HostDescriptor["available_providers"][number] {
  return {
    provider_id: providerId,
    display_name: displayName,
    version: null,
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: false,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: supportsAgentExtensions,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: ["supervised", "full_access"],
    },
    models: [
      {
        model_id: modelId,
        display_name: modelLabel,
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ],
  };
}

function descriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: "host-1",
    display_name: "Local",
    server_version: "1",
    available_providers: [
      providerSummary("codex", "Codex", "codex-model-1", "Codex Model", true),
      providerSummary(
        "claude",
        "Claude",
        "claude-model-1",
        "Claude Model",
        true,
      ),
    ],
    capabilities: {
      supports_pty: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
    },
  });
}

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Slash menu",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function workspaceFixture(): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind: "worktree",
    status: "active",
    branch_name: "braid/slash",
    worktree_path: "/worktrees/braid/slash",
    created_at: 1,
    updated_at: 1,
  };
}

const extensionList: AgentExtensionList = {
  supported: true,
  extensions: [
    {
      kind: "skill",
      name: "bro",
      description: "Restate the last message in plain human language.",
      source: "user",
      invocation: "$bro",
    },
    {
      kind: "command",
      name: "review",
      description: "Review code for correctness and missing tests.",
      source: "project",
      invocation: "/prompts:review",
    },
  ],
};

function agentProfile(
  overrides: Partial<AgentTeamAgentProfile> = {},
): AgentTeamAgentProfile {
  return {
    agent_id: "scout",
    display_name: "Scout",
    builtin: true,
    provider: "opencode",
    model: "deepseek-v4.1-flash",
    reasoning_effort: null,
    permission_policy: "read_only",
    prefer_heterogeneous: false,
    system_prompt: "",
    updated_at: 1,
    can_delegate: false,
    max_child_depth: 0,
    ...overrides,
  };
}

function playbookFixture(
  overrides: Partial<AgentTeamPlaybookDefinition> = {},
): AgentTeamPlaybookDefinition {
  return {
    playbook_id: "feature-flow",
    display_name: "Feature Flow",
    description: "Scout → Spec → Implementer → Reviewer → Merge",
    builtin: true,
    stages: [],
    ...overrides,
  };
}

function workerFixture(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-2",
    short_id: "impl-2",
    parent_thread_id: "thread-1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement cursor export",
    provider: "claude",
    provider_session_id: null,
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-1",
    worktree_branch: "braid/agent-team-w2",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Implement export",
      read_scope: [],
      write_scope: [],
      anchor_refs: [],
      verify_commands: [],
      expected_verdict: null,
      upstream_worker_ids: [],
      parent_context_mode: "none",
      handoff_digest: null,
      artifact_refs: [],
      attachment_ids: [],
      workspace_from_worker_id: null,
    },
    status: "completed",
    verdict: "done",
    result_summary: null,
    error_code: null,
    error_message: null,
    usage: null,
    total_usage: null,
    changed_files: [],
    verification_results: [],
    routing_note: null,
    review_round: 0,
    summarized_to_lead: false,
    consumed_by_wait: false,
    item_count: 0,
    turn_count: 1,
    last_sequence: 0,
    created_at: 1,
    started_at: null,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: false,
    playbook_run_id: null,
    ...overrides,
  };
}

function artifactFixture(
  overrides: Partial<ThreadArtifact> = {},
): ThreadArtifact {
  return {
    artifact_id: "art-1",
    thread_id: "thread-1",
    path: "order-export-plan.md",
    title: "Order export plan",
    kind: "plan",
    source: "main_session",
    source_worker_id: null,
    pinned: true,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function attachmentFixture(id = "att-1"): AttachmentInfo {
  return {
    attachment_id: id,
    thread_id: "thread-1",
    name: "notes.txt",
    mime_type: "text/plain",
    size_bytes: 11,
    sha256: "a".repeat(64),
    created_at: 1,
  };
}

function renderComposer(
  overrides: {
    onSubmit?: (draft: ComposerDraft) => void;
    onLoadAgentExtensions?: (providerId: string) => Promise<AgentExtensionList>;
    agentTeamAgents?: readonly AgentTeamAgentProfile[];
    agentTeamPlaybooks?: readonly AgentTeamPlaybookDefinition[];
    agentTeamWorkers?: readonly AgentTeamWorkerSummary[];
    threadArtifacts?: readonly ThreadArtifact[];
    agentTeamMenuEnabled?: boolean;
    onSearchFiles?: (query: string) => Promise<FileSearchResponse>;
    pluginMentions?: readonly string[];
    initialInput?: Partial<ComposerInputState>;
  } = {},
) {
  const onSubmit = vi.fn(overrides.onSubmit ?? (() => undefined));
  const onLoadAgentExtensions =
    overrides.onLoadAgentExtensions ?? vi.fn(async () => extensionList);
  render(
    <Composer
      thread={threadFixture()}
      descriptor={descriptor()}
      running={false}
      onSubmit={onSubmit}
      workspace={workspaceFixture()}
      onLoadAgentExtensions={onLoadAgentExtensions}
      agentTeamAgents={overrides.agentTeamAgents}
      agentTeamPlaybooks={overrides.agentTeamPlaybooks}
      agentTeamWorkers={overrides.agentTeamWorkers}
      threadArtifacts={overrides.threadArtifacts}
      onSearchFiles={overrides.onSearchFiles}
      pluginMentions={overrides.pluginMentions}
      initialInput={overrides.initialInput}
    />,
  );
  return { onSubmit, onLoadAgentExtensions };
}

const defaultAgents = [
  agentProfile(), // scout
  agentProfile({
    agent_id: "implementer",
    display_name: "Implementer",
    provider: "claude",
    model: "claude-model-1",
    permission_policy: "isolated_write",
  }),
  agentProfile({
    agent_id: "reviewer",
    display_name: "Reviewer",
    provider: "codex",
    model: "codex-model-1",
    prefer_heterogeneous: true,
  }),
  agentProfile({
    agent_id: "orchestrator",
    display_name: "Orchestrator",
    provider: "claude",
    model: "claude-model-1",
    can_delegate: true,
    max_child_depth: 2,
  }),
];

const defaultPlaybooks = [
  playbookFixture(),
  playbookFixture({
    playbook_id: "review-gate",
    display_name: "Review Gate",
    description: "Heterogeneous reviewer gate",
  }),
  playbookFixture({
    playbook_id: "parallel-implement",
    display_name: "Parallel Implement",
    description: "Parallel isolated implement slices",
  }),
];

describe("matchExtensionTrigger", () => {
  it("triggers on @ tokens but never on slashes, paths or emails", () => {
    expect(matchExtensionTrigger("@", 1)).toEqual({ start: 0, query: "" });
    expect(matchExtensionTrigger("@review", 7)).toEqual({
      start: 0,
      query: "review",
    });
    expect(matchExtensionTrigger("@skill:foo", 10)).toEqual({
      start: 0,
      query: "skill:foo",
    });
    expect(matchExtensionTrigger("run @rev", 8)).toEqual({
      start: 4,
      query: "rev",
    });
    expect(matchExtensionTrigger("line\n@review", 12)).toEqual({
      start: 5,
      query: "review",
    });
    expect(matchExtensionTrigger("@command:foo/bar", 16)).toEqual({
      start: 0,
      query: "command:foo/bar",
    });
    expect(matchExtensionTrigger("/", 1)).toBeNull();
    expect(matchExtensionTrigger("/review", 7)).toBeNull();
    expect(matchExtensionTrigger("/private/tmp/x", 14)).toBeNull();
    expect(matchExtensionTrigger("/Users/me/notes.md", 17)).toBeNull();
    expect(matchExtensionTrigger("see /Users/me/notes.md", 21)).toBeNull();
    expect(matchExtensionTrigger("word/notcommand", 15)).toBeNull();
    expect(matchExtensionTrigger("user@example.com", 16)).toBeNull();
    expect(matchExtensionTrigger("word@notcommand", 15)).toBeNull();
  });
});

describe("matchSlashTrigger and line start", () => {
  it("triggers on bare slash tokens at line start or after whitespace", () => {
    expect(matchSlashTrigger("/", 1)).toEqual({ start: 0, query: "" });
    expect(matchSlashTrigger("/rev", 4)).toEqual({ start: 0, query: "rev" });
    expect(matchSlashTrigger("run /rev", 8)).toEqual({
      start: 4,
      query: "rev",
    });
    expect(matchSlashTrigger("line\n/rev", 9)).toEqual({
      start: 5,
      query: "rev",
    });
    expect(matchSlashTrigger("  /team/re", 10, ["team/review"])).toEqual({
      start: 2,
      query: "team/re",
    });
    expect(
      matchSlashTrigger("run /team/re", "run /team/re".length, ["team/review"]),
    ).toEqual({
      start: 4,
      query: "team/re",
    });
  });

  it("rejects paths, URLs and ordinary slash text", () => {
    expect(matchSlashTrigger("/Users/me/notes.md", 18)).toBeNull();
    expect(
      matchSlashTrigger("see /private/tmp/x", "see /private/tmp/x".length),
    ).toBeNull();
    expect(matchSlashTrigger("word/notcommand", 15)).toBeNull();
    expect(matchSlashTrigger("https://example.com/review", 28)).toBeNull();
    // A slash inside the query only opens for a known nested name prefix.
    expect(matchSlashTrigger("/team/re", 8, [])).toBeNull();
    expect(matchSlashTrigger("/team/re", 8, ["review"])).toBeNull();
    expect(matchSlashTrigger("user@example.com", 16)).toBeNull();
  });

  it("detects line start with optional leading indentation", () => {
    expect(isLineStart("/x", 0)).toBe(true);
    expect(isLineStart("  /x", 2)).toBe(true);
    expect(isLineStart("\t /x", 2)).toBe(true);
    expect(isLineStart("hello /x", 6)).toBe(false);
    expect(isLineStart("a\n  /x", 4)).toBe(true);
    expect(isLineStart("line\n/x", 5)).toBe(true);
  });
});

describe("extension tokens", () => {
  it("uses bare /name for extension kinds and keeps explicit mention tokens", () => {
    expect(extensionToken({ kind: "skill", name: "bro" })).toBe("/bro");
    expect(extensionToken({ kind: "command", name: "review" })).toBe("/review");
    expect(extensionToken({ kind: "unknown", name: "legacy" })).toBe("/legacy");
    expect(
      extensionToken({ kind: "team_agent", name: "scout", token: "@scout" }),
    ).toBe("@scout");
    expect(
      extensionToken({ kind: "mention", name: "reviewer", token: "@reviewer" }),
    ).toBe("@reviewer");
    expect(isExtensionKind("skill")).toBe(true);
    expect(isExtensionKind("command")).toBe(true);
    expect(isExtensionKind("unknown")).toBe(true);
    expect(isExtensionKind("mention")).toBe(false);
    expect(isExtensionKind("file")).toBe(false);
  });
});

describe("agent extension filtering", () => {
  it("matches only the type and name", () => {
    const names = (query: string) =>
      filterAgentExtensions(extensionList.extensions, query).map(
        (entry) => entry.name,
      );

    expect(names("skill")).toEqual(["bro"]);
    expect(names("BRO")).toEqual(["bro"]);
    expect(names("command")).toEqual(["review"]);
    expect(names("plain human")).toEqual([]);
    expect(names("user")).toEqual([]);
    expect(names("prompts:review")).toEqual([]);
  });
});

describe("composeExtensionMessage", () => {
  const [bro, review] = extensionList.extensions;

  it("expands standalone tokens but not the prefix of a longer name", () => {
    expect(composeExtensionMessage("/review", [review])).toBe(
      "/prompts:review",
    );
    expect(composeExtensionMessage("/reviewer", [review])).toBe("/reviewer");
    expect(composeExtensionMessage("/reviews", [review])).toBe("/reviews");
  });

  it("expands every occurrence in place and trims whitespace", () => {
    expect(composeExtensionMessage("one /bro two /bro", [bro])).toBe(
      "one $bro two $bro",
    );
    expect(
      composeExtensionMessage("line\n/review then\n/review", [review]),
    ).toBe("line\n/prompts:review then\n/prompts:review");
    expect(composeExtensionMessage("  /bro  ", [bro])).toBe("$bro");
  });

  it("auto-expands typed /name tokens from the available catalog", () => {
    expect(composeExtensionMessage("/bro", [], [bro])).toBe("$bro");
    expect(composeExtensionMessage("/review", [], [review])).toBe(
      "/prompts:review",
    );
    expect(composeExtensionMessage("/bro\n/review", [], [bro, review])).toBe(
      "$bro\n/prompts:review",
    );
  });

  it("keeps inline command tokens as plain text", () => {
    expect(composeExtensionMessage("run /review now", [], [review])).toBe(
      "run /review now",
    );
    expect(composeExtensionMessage("run /bro now", [], [bro])).toBe(
      "run $bro now",
    );
  });

  it("prefers the skill on an unselected same-name collision and honours a selected entry", () => {
    const skillSame = {
      kind: "skill" as const,
      name: "same",
      description: "Skill copy.",
      source: "user" as const,
      invocation: "$same-skill",
    };
    const commandSame = {
      kind: "command" as const,
      name: "same",
      description: "Command copy.",
      source: "project" as const,
      invocation: "/prompts:same",
    };
    const available = [commandSame, skillSame];
    // Manual typing defaults to the skill regardless of catalog order.
    expect(composeExtensionMessage("/same", [], available)).toBe("$same-skill");
    // A chosen command row overrides the catalog skill for its token.
    expect(composeExtensionMessage("/same", [commandSame], available)).toBe(
      "/prompts:same",
    );
    expect(composeExtensionMessage("/same", [skillSame], available)).toBe(
      "$same-skill",
    );
  });

  it("does not re-expand provider invocations produced in the same pass", () => {
    const alias = {
      kind: "skill" as const,
      name: "alias",
      description: "Alias to another token.",
      source: "user" as const,
      invocation: "/bro",
    };
    const replaceable = {
      kind: "skill" as const,
      name: "bro",
      description: "Own invocation.",
      source: "user" as const,
      invocation: "$bro",
    };
    expect(
      composeExtensionMessage("/alias /bro", [], [alias, replaceable]),
    ).toBe("/bro $bro");
  });

  it("expands the provider invocation matrix", () => {
    const invocation = (
      provider: string,
      kind: "skill" | "command",
      name: string,
      value: string,
    ) => ({
      kind,
      name,
      description: `${provider} ${kind}`,
      source: "user" as const,
      invocation: value,
    });
    const cases: Array<{
      provider: string;
      entries: Array<ReturnType<typeof invocation>>;
      expected: string;
    }> = [
      {
        provider: "claude",
        entries: [
          invocation("claude", "skill", "bro", "/bro"),
          invocation("claude", "command", "review", "/review"),
        ],
        expected: "/bro\n/review",
      },
      {
        provider: "claude_sdk",
        entries: [
          invocation("claude_sdk", "skill", "bro", "/bro"),
          invocation("claude_sdk", "command", "review", "/review"),
        ],
        expected: "/bro\n/review",
      },
      {
        provider: "codex",
        entries: [invocation("codex", "skill", "bro", "$bro")],
        expected: "$bro\n/review",
      },
      {
        provider: "opencode",
        entries: [
          invocation("opencode", "skill", "bro", "@bro"),
          invocation("opencode", "command", "review", "/review"),
        ],
        expected: "@bro\n/review",
      },
      {
        provider: "antigravity",
        entries: [
          invocation("antigravity", "skill", "bro", "/bro"),
          invocation("antigravity", "command", "review", "/review"),
        ],
        expected: "/bro\n/review",
      },
      {
        provider: "acp:custom",
        entries: [
          invocation("acp:custom", "skill", "bro", "/bro"),
          invocation("acp:custom", "command", "review", "/review"),
        ],
        expected: "/bro\n/review",
      },
    ];
    for (const testCase of cases) {
      expect(
        composeExtensionMessage("/bro\n/review", [], testCase.entries),
        testCase.provider,
      ).toBe(testCase.expected);
    }
  });
});

describe("splitExtensionSegments", () => {
  const [skill, review] = extensionList.extensions;

  function shape(text: string): string[] {
    return splitExtensionSegments(text, extensionList.extensions).map(
      (segment) =>
        segment.kind === "text" ? `text:${segment.text}` : segment.entry.name,
    );
  }

  it("keeps plain text as one run", () => {
    expect(shape("just words")).toEqual(["text:just words"]);
    expect(shape("")).toEqual([]);
  });

  it("splits line-start command tokens and inline skill tokens", () => {
    expect(shape("/review now")).toEqual(["review", "text: now"]);
    expect(shape("run /review now")).toEqual(["text:run /review now"]);
    expect(shape("run /bro now")).toEqual(["text:run ", "bro", "text: now"]);
    expect(shape("line\n  /review now")).toEqual([
      "text:line\n  ",
      "review",
      "text: now",
    ]);
  });

  it("splits every standalone occurrence", () => {
    expect(shape("/bro then /bro")).toEqual(["bro", "text: then ", "bro"]);
  });

  it("leaves a token inside a longer name or path as text", () => {
    expect(shape("/reviewer")).toEqual(["text:/reviewer"]);
    expect(shape("x/review")).toEqual(["text:x/review"]);
    expect(shape("/Users/me/review")).toEqual(["text:/Users/me/review"]);
  });

  it("keeps the longest token when two share a start", () => {
    const longer = { ...review, name: "review:deep" };
    const entries = [review, longer];
    expect(
      splitExtensionSegments("/review:deep now", entries).map((segment) =>
        segment.kind === "text" ? `text:${segment.text}` : segment.entry.name,
      ),
    ).toEqual(["review:deep", "text: now"]);
    expect(skill.kind).toBe("skill");
  });

  it("keeps the first entry for a same-token collision", () => {
    const commandSame = { ...review, name: "same" };
    const skillSame = { ...skill, name: "same" };
    const segments = splitExtensionSegments("/same", [commandSame, skillSame]);
    expect(segments).toEqual([{ kind: "extension", entry: commandSame }]);
  });
});

describe("removeExtensionTokens", () => {
  const review = extensionList.extensions[1];

  it("removes the token and one separator space, keeping other text", () => {
    expect(removeExtensionTokens("/review ", [review])).toBe("");
    expect(removeExtensionTokens("/review", [review])).toBe("");
    expect(removeExtensionTokens("run /review ", [review])).toBe("run");
    expect(removeExtensionTokens("run /review args", [review])).toBe(
      "run args",
    );
    expect(removeExtensionTokens("keep me", [review])).toBe("keep me");
    expect(removeExtensionTokens("run /reviewer", [review])).toBe(
      "run /reviewer",
    );
  });
});

describe("Agent Team mention parsing and permissions", () => {
  it("classifies line-start versus inline mentions deterministically", () => {
    const options = {
      agentIds: ["scout", "implementer"],
      playbookIds: ["feature-flow"],
    };
    const legacyRoleToken = ["@", "role", ":scout"].join("");
    const mentions = parseAgentTeamMentions(
      `@implementer build it\nreview please @scout and @worker:scout-1\n@feature-flow next\n${legacyRoleToken} ignored`,
      options,
    );
    expect(
      mentions.map((mention) => [mention.kind, mention.id, mention.lineStart]),
    ).toEqual([
      ["agent", "implementer", true],
      ["agent", "scout", false],
      ["worker", "scout-1", false],
      ["playbook", "feature-flow", true],
    ]);
    // Leading indentation keeps line-start classification.
    expect(
      parseAgentTeamMentions("  @scout audit", options)[0]?.lineStart,
    ).toBe(true);
    expect(parseAgentTeamMentions(`${legacyRoleToken} hi`, options)).toEqual(
      [],
    );
  });

  it("maps the permission matrix with implementer isolated under Supervised", () => {
    expect(agentTeamPermissionPolicyForMode("supervised", "scout")).toBe(
      "read_only",
    );
    expect(agentTeamPermissionPolicyForMode("full_access", "reviewer")).toBe(
      "full_access",
    );
    expect(agentTeamPermissionPolicyForMode("full_access", "scout")).toBe(
      "full_access",
    );
    expect(agentTeamPermissionPolicyForMode("supervised", "implementer")).toBe(
      "isolated_write",
    );
    expect(agentTeamPermissionPolicyForMode("supervised", "orchestrator")).toBe(
      "isolated_write",
    );
    expect(agentTeamPermissionPolicyForMode("supervised", "reviewer")).toBe(
      "read_only",
    );
    expect(agentTeamPermissionPolicyForMode("supervised", "scout")).toBe(
      "read_only",
    );
    expect(agentTeamPermissionPolicyForMode("auto", "implementer")).toBe(
      "auto_write",
    );
    expect(agentTeamIsolationModeForPolicy("isolated_write")).toBe(
      "isolated_worktree",
    );
    expect(
      agentTeamIsolationModeForPolicy("read_only", {
        workspaceFromWorkerId: "worker-2",
      }),
    ).toBe("shared_read");
  });

  it("builds a complete structured task packet and reviewer mount plan", () => {
    const worker = workerFixture();
    const plan = buildAgentTeamDispatch({
      target: {
        kind: "agent",
        id: "reviewer",
        token: "@reviewer",
      },
      typedMessage: "@reviewer review @worker:impl-2 please",
      goal: "review @worker:impl-2 please",
      permissionMode: "supervised",
      agents: defaultAgents,
      playbooks: defaultPlaybooks,
      workers: [worker],
      inlineWorkerIds: [],
      taskPacketOptions: {
        includeRecentDigest: true,
        artifactRefs: ["art-1"],
        upstreamWorkerIds: [],
        attachmentIds: ["att-1"],
        provider: null,
        model: null,
        reasoningEffort: null,
        isolationMode: null,
        readScope: "src/export/**",
        writeScope: "",
        verifyCommands: "pnpm typecheck\ncargo test -p order-export",
        workspaceFromWorkerId: null,
      },
    });
    expect(plan?.kind).toBe("spawn");
    if (plan?.kind !== "spawn") {
      return;
    }
    const target = plan.targets[0];
    expect(target).toMatchObject({
      agent_id: "reviewer",
      permission_policy: "read_only",
      isolation_mode: "shared_read",
      task_packet: {
        goal: "review @worker:impl-2 please",
        read_scope: ["src/export/**"],
        write_scope: [],
        verify_commands: ["pnpm typecheck", "cargo test -p order-export"],
        upstream_worker_ids: ["worker-2"],
        parent_context_mode: "summary_and_pinned_artifacts",
        artifact_refs: ["art-1"],
        attachment_ids: ["att-1"],
        workspace_from_worker_id: "worker-2",
      },
    });
  });

  it("builds playbook and worker plans without an extra main-model hop", () => {
    const worker = workerFixture();
    const options = {
      includeRecentDigest: true,
      artifactRefs: [],
      upstreamWorkerIds: [],
      attachmentIds: [],
      readScope: "",
      writeScope: "",
      verifyCommands: "",
    };
    expect(
      buildAgentTeamDispatch({
        target: {
          kind: "playbook",
          id: "feature-flow",
          token: "@feature-flow",
        },
        typedMessage: "@feature-flow ship export",
        goal: "ship export",
        permissionMode: "supervised",
        taskPacketOptions: options,
      }),
    ).toEqual({
      kind: "playbook",
      playbookId: "feature-flow",
      goal: "ship export",
    });
    expect(
      buildAgentTeamDispatch({
        target: { kind: "worker", id: "impl-2", token: "@worker:impl-2" },
        typedMessage: "@worker:impl-2 fix it",
        goal: "fix it",
        permissionMode: "supervised",
        workers: [worker],
        taskPacketOptions: options,
      }),
    ).toEqual({
      kind: "worker",
      shortId: "impl-2",
      workerId: "worker-2",
      text: "fix it",
    });
  });
});

describe("legacy composer drafts", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("discards legacy role mentions while keeping valid mentions", () => {
    localStorage.setItem(
      "braid.composer-drafts",
      JSON.stringify({
        "thread-1": {
          text: "draft",
          selectedMentions: [
            { kind: "role", name: "scout" },
            {
              kind: "agent",
              name: "implementer",
              token: "@implementer",
              provider: "claude",
            },
            {
              kind: "worker",
              name: "impl-2",
              token: "@worker:impl-2",
              label: "@implementer #impl-2",
            },
          ],
        },
      }),
    );
    const draft = readThreadInput("thread-1");
    expect(draft?.text).toBe("draft");
    expect(draft?.selectedMentions).toEqual([
      {
        kind: "agent",
        name: "implementer",
        token: "@implementer",
        provider: "claude",
      },
      {
        kind: "worker",
        name: "impl-2",
        token: "@worker:impl-2",
        label: "@implementer #impl-2",
      },
    ]);

    writeThreadInput("thread-2", {
      text: "typed",
      attachments: [],
      selectedExtensions: [],
      selectedMentions: [
        { kind: "role" as never, name: "scout", token: "@scout" },
      ],
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: null,
      permissionMode: "supervised",
    });
    expect(readThreadInput("thread-2")?.selectedMentions).toEqual([]);
  });
});

describe("composer @ mention menu", () => {
  it("renders only mention groups with no skills or commands", async () => {
    const user = userEvent.setup();
    renderComposer({
      agentTeamAgents: [
        ...defaultAgents,
        agentProfile({
          agent_id: "custom",
          display_name: "Custom",
          builtin: false,
        }),
      ],
      agentTeamPlaybooks: defaultPlaybooks,
      agentTeamWorkers: [
        workerFixture({ status: "running", direction: "ui-panel" }),
      ],
      threadArtifacts: [artifactFixture()],
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await within(list).findByRole("group", { name: "Artifacts & Files" });
    const groups = within(list).getAllByRole("group");
    expect(groups.map((group) => group.getAttribute("aria-label"))).toEqual([
      "Team Agents",
      "Agent Workers",
      "Artifacts & Files",
    ]);
    expect(within(list).queryByRole("group", { name: "Roles" })).toBeNull();
    expect(within(list).queryByRole("group", { name: "Playbooks" })).toBeNull();
    expect(
      within(list).queryByRole("group", { name: "Skills & Commands" }),
    ).toBeNull();
    expect(within(list).queryByRole("option", { name: /\/bro/ })).toBeNull();
    expect(within(list).queryByRole("option", { name: /\/review/ })).toBeNull();
    expect(list.textContent).not.toContain(["@", "role", ":"].join(""));
    expect(within(list).queryByText(/role:/)).toBeNull();

    const teamAgents = within(list).getByRole("group", {
      name: "Team Agents",
    });
    expect(
      within(teamAgents).getByRole("option", { name: /@scout/ }),
    ).toBeInTheDocument();
    expect(
      within(teamAgents).getByRole("option", { name: /@implementer/ }),
    ).toBeInTheDocument();
    expect(
      within(teamAgents).getByRole("option", { name: /@reviewer/ }),
    ).toBeInTheDocument();
    expect(
      within(teamAgents).getByRole("option", { name: /@orchestrator/ }),
    ).toBeInTheDocument();
    expect(
      within(teamAgents).queryByRole("option", { name: /@custom/ }),
    ).toBeNull();
    expect(
      within(list).queryByRole("option", { name: /@feature-flow/ }),
    ).toBeNull();

    const workers = within(list).getByRole("group", {
      name: "Agent Workers",
    });
    const workerOption = within(workers).getByRole("option", {
      name: /@implementer\/ui-panel/,
    });
    expect(workerOption).toHaveTextContent("@implementer/ui-panel");

    const artifacts = within(list).getByRole("group", {
      name: "Artifacts & Files",
    });
    expect(
      within(artifacts).getByRole("option", { name: /@order-export-plan\.md/ }),
    ).toBeInTheDocument();
  });

  it("renders plugin mentions in their own mention group", async () => {
    const user = userEvent.setup();
    renderComposer({
      pluginMentions: ["@hidden", "@notes", "@reviewer"],
      agentTeamAgents: defaultAgents,
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@hi");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const pluginGroup = await within(list).findByRole("group", {
      name: "Plugin Mentions",
    });
    expect(
      within(pluginGroup).getByRole("option", { name: "@hidden" }),
    ).toBeInTheDocument();
    // The same token already claimed by Team Agents stays a Team Agent.
    expect(
      within(pluginGroup).queryByRole("option", { name: "@reviewer" }),
    ).toBeNull();
    expect(
      within(list).queryByRole("group", { name: "Skills & Commands" }),
    ).toBeNull();
  });

  it("rejects duplicate and colliding namespace ids deterministically", async () => {
    const user = userEvent.setup();
    renderComposer({
      agentTeamAgents: [
        agentProfile({ agent_id: "scout" }),
        agentProfile({ agent_id: "scout", display_name: "Scout Duplicate" }),
        agentProfile({ agent_id: "worker:bad" }),
      ],
      agentTeamPlaybooks: [
        playbookFixture({ playbook_id: "scout", display_name: "Collision" }),
        playbookFixture({ playbook_id: "feature-flow" }),
      ],
      agentTeamWorkers: [
        workerFixture({
          worker_id: "w-1",
          short_id: "same",
          status: "running",
        }),
        workerFixture({
          worker_id: "w-2",
          short_id: "same",
          status: "running",
        }),
      ],
      threadArtifacts: [
        artifactFixture({ path: "scout", title: "Collision" }),
        artifactFixture({ artifact_id: "art-2", path: "plan.md" }),
      ],
    });
    await user.type(screen.getByLabelText("Message"), "@");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await within(list).findByRole("group", { name: "Artifacts & Files" });

    const allOptions = within(list).getAllByRole("option");
    expect(
      allOptions.filter((option) =>
        (option.getAttribute("aria-label") ?? "").startsWith("@scout "),
      ),
    ).toHaveLength(1);
    expect(within(list).queryByRole("group", { name: "Playbooks" })).toBeNull();
    const artifactsGroup = within(list).getByRole("group", {
      name: "Artifacts & Files",
    });
    const workersGroup = within(list).getByRole("group", {
      name: "Agent Workers",
    });
    expect(
      within(artifactsGroup).queryByRole("option", { name: /@scout/ }),
    ).toBeNull();
    expect(
      within(artifactsGroup).getByRole("option", { name: /@plan\.md/ }),
    ).toBeInTheDocument();
    expect(within(workersGroup).getAllByRole("option")).toHaveLength(1);
  });

  it("renders team agent and worker pills with unified provider icons", async () => {
    const user = userEvent.setup();
    renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamWorkers: [workerFixture({ status: "running" })],
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@worker:impl");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}");

    const workerPill = composer.querySelector('[data-token="@worker:impl-2"]');
    expect(workerPill).not.toBeNull();
    expect(workerPill).toHaveAttribute("data-extension-kind", "worker");
    expect(
      within(workerPill as HTMLElement).getByText("@implementer #impl-2"),
    ).toBeInTheDocument();
    expect(workerPill?.querySelector("svg")).not.toBeNull();
  });

  it("shows Agent Team groups and intercepts line-start @agent as a core feature", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamPlaybooks: defaultPlaybooks,
      agentTeamWorkers: [
        workerFixture({ status: "running", direction: "ui-panel" }),
      ],
      threadArtifacts: [artifactFixture()],
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await within(list).findByRole("group", { name: "Team Agents" });
    expect(
      within(list).getByRole("group", { name: "Team Agents" }),
    ).toBeVisible();
    expect(within(list).queryByRole("group", { name: "Playbooks" })).toBeNull();
    expect(
      within(list).getByRole("group", { name: "Agent Workers" }),
    ).toBeVisible();
    expect(
      within(list).getByRole("option", { name: /@implementer\/ui-panel/ }),
    ).toBeInTheDocument();
    expect(
      within(list).getByRole("group", { name: "Artifacts & Files" }),
    ).toBeVisible();
    await user.keyboard("{Escape}");

    await user.clear(composer);
    await user.type(composer, "@implementer ship it");
    await user.keyboard("{Escape}");
    expect(screen.getByTestId("composer-task-packet")).toBeVisible();
    expect(screen.getByTestId("task-packet-capsule")).toBeVisible();
    expect(screen.queryByTestId("task-packet-drawer")).toBeNull();
    await user.keyboard("{Enter}");

    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft.text).toBe("@implementer ship it");
    expect(draft.agentTeamDispatch).toBeDefined();
  });
});

describe("composer slash skills and commands", () => {
  const collisionCatalog: AgentExtensionList = {
    supported: true,
    extensions: [
      {
        kind: "command",
        name: "same",
        description: "Command copy.",
        source: "project",
        invocation: "/prompts:same",
      },
      {
        kind: "skill",
        name: "same",
        description: "Skill copy.",
        source: "user",
        invocation: "$same-skill",
      },
    ],
  };

  it("lists skills and commands with type, description and source", async () => {
    const user = userEvent.setup();
    const { onLoadAgentExtensions } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(
      within(list).getByRole("group", { name: "Skills & Commands" }),
    ).toBeVisible();
    const rows = within(list).getAllByRole("option");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("/bro");
    expect(rows[0]).toHaveTextContent("Skill");
    expect(within(rows[0]).getByText("/bro").className).toContain(
      "font-semibold",
    );
    expect(rows[0]).toHaveTextContent(
      "Restate the last message in plain human language.",
    );
    expect(rows[1]).toHaveTextContent("/review");
    expect(rows[1]).toHaveTextContent("Command");
    expect(rows[1]).toHaveTextContent(
      "Review code for correctness and missing tests.",
    );
    expect(rows[0]).not.toHaveTextContent(["@", "skill:"].join(""));
    expect(onLoadAgentExtensions).toHaveBeenCalledWith("codex");
    const description = within(rows[0]).getByTitle(
      "Restate the last message in plain human language.",
    );
    expect(description.className).toContain("truncate");
    expect(within(rows[0]).getByTitle("User")).toBeInTheDocument();
    expect(within(rows[1]).getByTitle("Project")).toBeInTheDocument();
    expect(rows[0]).toHaveAttribute("aria-selected", "true");
    expect(rows[0].className).toContain("ring-1");
    expect(rows[1]).not.toHaveAttribute("aria-selected", "true");
    expect(rows[1].className).not.toContain("ring-1");
  });

  it("groups mixed extension kinds as Skills before Commands", async () => {
    const user = userEvent.setup();
    const mixed: AgentExtensionList = {
      supported: true,
      extensions: [extensionList.extensions[1], extensionList.extensions[0]],
    };
    renderComposer({
      onLoadAgentExtensions: vi.fn(async () => mixed),
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const options = within(list).getAllByRole("option");
    expect(options[0]).toHaveTextContent("/bro");
    expect(options[1]).toHaveTextContent("/review");
  });

  it("offers commands only at line start and skills inline", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");
    const lineStartList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(lineStartList).getAllByRole("option")).toHaveLength(2);
    expect(
      within(lineStartList).getByRole("option", { name: /\/review/ }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await user.clear(composer);
    await user.type(composer, "please /");
    const inlineList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const inlineOptions = within(inlineList).getAllByRole("option");
    expect(inlineOptions).toHaveLength(1);
    expect(inlineOptions[0]).toHaveTextContent("/bro");
    expect(
      within(inlineList).queryByRole("option", { name: /\/review/ }),
    ).toBeNull();
  });

  it("allows commands after a newline with leading indentation", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.click(composer);
    await user.type(composer, "line");
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    await user.type(composer, "  /");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(list).getAllByRole("option")).toHaveLength(2);
    expect(
      within(list).getByRole("option", { name: /\/review/ }),
    ).toBeInTheDocument();
  });

  it("keeps the slash menu closed for paths and ordinary slash text", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/Users/me/notes.md");
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();

    await user.clear(composer);
    await user.type(composer, "see /private/tmp/x");
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();

    await user.clear(composer);
    await user.type(composer, "word/notcommand");
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
  });

  it("keeps nested slash command names open when the prefix matches", async () => {
    const user = userEvent.setup();
    const nested: AgentExtensionList = {
      supported: true,
      extensions: [
        {
          kind: "command",
          name: "team/review",
          description: "Nested team command.",
          source: "project",
          invocation: "/team:review",
        },
      ],
    };
    renderComposer({
      onLoadAgentExtensions: vi.fn(async () => nested),
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/team/re");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(
      within(list).getByRole("option", { name: /\/team\/review/ }),
    ).toBeInTheDocument();

    await user.clear(composer);
    await user.type(composer, "/team/unknown");
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
  });

  it("searches files for the @ query and inserts the matched path", async () => {
    const user = userEvent.setup();
    const onSearchFiles = vi.fn(
      async (query: string): Promise<FileSearchResponse> => ({
        entries: query.includes("app")
          ? [{ path: "src/app.ts", name: "app.ts" }]
          : [],
        truncated: false,
      }),
    );
    const { onSubmit } = renderComposer({ onSearchFiles });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@app");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const files = await within(list).findByRole("group", {
      name: "Artifacts & Files",
    });
    const option = within(files).getByRole("option", {
      name: "@src/app.ts",
    });
    await user.click(option);
    expect(onSearchFiles).toHaveBeenCalledWith("app");
    expect(composer.textContent).toBe("@src/app.ts ");
    await user.type(composer, "please{Enter}");
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "@src/app.ts please" }),
    );
  });

  it("filters as the query grows and inserts the visible token in place", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/rev");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(list).getAllByRole("option")).toHaveLength(1);
    await user.keyboard("{Enter}");

    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    const pill = composer.querySelector('[data-token="/review"]');
    expect(pill).not.toBeNull();
    expect(pill).toHaveAttribute("data-extension-kind", "command");
    expect(
      within(pill as HTMLElement).getByText("/review"),
    ).toBeInTheDocument();
    expect(composer.textContent).toBe("/review ");
    expect(screen.queryByTestId("composer-extensions")).toBeNull();
    expect(screen.queryByRole("button", { name: "Remove review" })).toBeNull();
  });

  it("keeps typed text separated from the token when text follows the trigger", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.click(composer);
    await user.keyboard("Please review  now");
    await user.keyboard("{ArrowLeft}{ArrowLeft}{ArrowLeft}{ArrowLeft}");
    await user.keyboard(" /br");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}");
    await user.keyboard("src{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: "Please review  $bro src now",
      }),
    );
  });

  it("keeps a mid-message inline skill selection where the user typed it", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "Please review /br");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(list).queryByRole("option", { name: /\/review/ })).toBeNull();
    await user.keyboard("{Enter}");

    expect(composer.querySelector('[data-token="/bro"]')).not.toBeNull();
    expect(composer.textContent).toBe("Please review /bro ");
    await user.type(composer, "src/app.ts{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: "Please review $bro src/app.ts",
      }),
    );
  });

  it("expands the selection to its agent-native invocation on send", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}");
    await user.type(composer, "src/app.ts{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "/prompts:review src/app.ts" }),
    );
  });

  it("navigates rows with the arrow keys before the field sends", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{ArrowDown}{Enter}");

    expect(composer.querySelector('[data-token="/review"]')).not.toBeNull();
  });

  it("refetches the catalog and clears the stale token after the agent changes", async () => {
    const user = userEvent.setup();
    const onLoadAgentExtensions = vi.fn(
      async (_providerId: string) => extensionList,
    );
    renderComposer({ onLoadAgentExtensions });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    expect(onLoadAgentExtensions).toHaveBeenCalledWith("codex");
    await user.keyboard("{Enter}");
    expect(composer.querySelector('[data-token="/review"]')).not.toBeNull();

    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = screen.getByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: /Claude/ }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(
      within(models).getByRole("option", { name: /Claude Model/ }),
    );

    expect(composer.querySelector("[data-token]")).toBeNull();
    expect(composer.textContent).toBe("");

    await user.type(composer, "/");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    expect(onLoadAgentExtensions).toHaveBeenLastCalledWith("claude");
  });

  it("keeps the slash menu closed when the provider cannot list extensions", async () => {
    const user = userEvent.setup();
    const onLoadAgentExtensions = vi.fn(async () => extensionList);
    render(
      <Composer
        thread={threadFixture()}
        descriptor={{
          ...descriptor(),
          available_providers: [
            providerSummary(
              "codex",
              "Codex",
              "codex-model-1",
              "Codex Model",
              false,
            ),
          ],
        }}
        running={false}
        onSubmit={vi.fn()}
        workspace={workspaceFixture()}
        onLoadAgentExtensions={onLoadAgentExtensions}
      />,
    );

    await user.type(screen.getByLabelText("Message"), "/");

    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    expect(onLoadAgentExtensions).not.toHaveBeenCalled();
  });

  it("refreshes the catalog when the slash menu opens again so dynamic commands appear", async () => {
    const user = userEvent.setup();
    const onLoadAgentExtensions = vi
      .fn()
      .mockResolvedValueOnce({ supported: false, extensions: [] })
      .mockResolvedValueOnce({
        supported: true,
        extensions: [extensionList.extensions[0]],
      })
      .mockResolvedValueOnce({
        supported: true,
        extensions: [
          extensionList.extensions[0],
          {
            kind: "command",
            name: "protocol-command",
            description: "Advertised by the agent protocol.",
            source: "unknown",
            invocation: "/protocol-command",
          },
        ],
      });
    renderComposer({ onLoadAgentExtensions });
    const composer = screen.getByLabelText("Message");

    await waitFor(() =>
      expect(onLoadAgentExtensions).toHaveBeenCalledWith("codex"),
    );
    await user.type(composer, "/");
    const first = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(
      within(first).queryByRole("option", { name: /protocol-command/ }),
    ).toBeNull();
    expect(
      within(first).getByRole("option", { name: /\/bro/ }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await user.clear(composer);
    await user.type(composer, "/");
    const second = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await waitFor(() =>
      expect(
        within(second).getByRole("option", { name: /protocol-command/ }),
      ).toBeInTheDocument(),
    );
    expect(onLoadAgentExtensions.mock.calls.length).toBeGreaterThanOrEqual(3);
  });

  it("lists both same-name skill and command rows and executes the chosen command", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      onLoadAgentExtensions: vi.fn(async () => collisionCatalog),
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/same");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const options = within(list).getAllByRole("option");
    expect(options).toHaveLength(2);
    expect(options[0]).toHaveAttribute("data-extension-option-kind", "skill");
    expect(options[1]).toHaveAttribute("data-extension-option-kind", "command");
    expect(options[0]).toHaveTextContent("/same");
    expect(options[0]).toHaveTextContent("Skill");
    expect(options[1]).toHaveTextContent("/same");
    expect(options[1]).toHaveTextContent("Command");

    await user.click(
      within(list).getByRole("option", { name: /\/same · Command/ }),
    );
    const pill = composer.querySelector('[data-token="/same"]');
    expect(pill).toHaveAttribute("data-extension-kind", "command");
    expect(composer.textContent).toBe("/same ");
    await user.type(composer, "now{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "/prompts:same now" }),
    );
  });

  it("executes the chosen skill row when both kinds share a name", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      onLoadAgentExtensions: vi.fn(async () => collisionCatalog),
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/same");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await user.click(
      within(list).getByRole("option", { name: /\/same · Skill/ }),
    );
    const pill = composer.querySelector('[data-token="/same"]');
    expect(pill).toHaveAttribute("data-extension-kind", "skill");
    await user.type(composer, "now{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "$same-skill now" }),
    );
  });

  it("defaults a manually typed same-name token to the skill", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      onLoadAgentExtensions: vi.fn(async () => collisionCatalog),
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/same");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Escape}");
    await waitFor(() => {
      const pill = composer.querySelector('[data-token="/same"]');
      expect(pill).toHaveAttribute("data-extension-kind", "skill");
    });
    await user.keyboard("{Enter}");

    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({ text: "$same-skill" }),
      ),
    );
  });

  it("expands manually typed /name tokens from the loaded catalog", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/bro");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(composer.querySelector('[data-token="/bro"]')).not.toBeNull(),
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({ text: "$bro" }),
      ),
    );

    await user.type(composer, "/review");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Escape}{Enter}");
    await waitFor(() =>
      expect(onSubmit).toHaveBeenLastCalledWith(
        expect.objectContaining({ text: "/prompts:review" }),
      ),
    );
  });

  it("renders a restored draft /name token as a pill without opening the menu", async () => {
    renderComposer({
      initialInput: {
        text: "use /bro now",
        selectedExtensions: [],
        providerId: "codex",
      },
    });
    const composer = screen.getByLabelText("Message");

    await waitFor(() =>
      expect(composer.querySelector('[data-token="/bro"]')).not.toBeNull(),
    );
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    const pill = composer.querySelector('[data-token="/bro"]');
    expect(within(pill as HTMLElement).getByText("/bro")).toBeInTheDocument();
  });
});

describe("composer quick dispatch drafts", () => {
  it("sends a line-start @implementer with structured packet and attachments", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamWorkers: [
        workerFixture({
          worker_id: "worker-1",
          short_id: "scout-1",
          agent_id: "scout",
          isolation_mode: "shared_read",
          worktree_merge_state: "none",
        }),
        workerFixture(),
      ],
      threadArtifacts: [artifactFixture()],
      initialInput: { attachments: [attachmentFixture("att-9")] },
    });
    const composer = screen.getByLabelText("Message");

    await user.click(composer);
    await user.keyboard("@implementer use @worker:scout-1 findings");
    await user.keyboard("{Escape}");
    await user.keyboard("{Enter}");

    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft.text).toBe("@implementer use @worker:scout-1 findings");
    expect(draft.agentTeamDispatch).toMatchObject({
      kind: "spawn",
      agentId: "implementer",
      targets: [
        expect.objectContaining({
          agent_id: "implementer",
          permission_policy: "isolated_write",
          isolation_mode: "isolated_worktree",
          task_packet: expect.objectContaining({
            goal: "use @worker:scout-1 findings",
            upstream_worker_ids: ["worker-1"],
            parent_context_mode: "summary_and_pinned_artifacts",
            artifact_refs: ["art-1"],
            attachment_ids: ["att-9"],
          }),
        }),
      ],
    });
  });

  it("leaves an inline @agent mention to the Main Session message", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamPlaybooks: defaultPlaybooks,
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "please ask @implementer to review");
    expect(
      await screen.findByTestId("composer-agent-team-inline-hint"),
    ).toBeVisible();
    await user.keyboard("{Escape}");
    await user.keyboard("{Enter}");

    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft.text).toBe("please ask @implementer to review");
    expect(draft.agentTeamDispatch).toBeUndefined();
  });

  it("dispatches same-line multiple agent mentions as sibling targets with split goals", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamPlaybooks: defaultPlaybooks,
      agentTeamWorkers: [workerFixture()],
    });
    const composer = screen.getByLabelText("Message");

    await user.click(composer);
    await user.keyboard("@scout audit repo @implementer fix tests");
    await user.keyboard("{Escape}{Enter}");

    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    const dispatch = draft.agentTeamDispatch;
    expect(dispatch?.kind).toBe("spawn");
    if (dispatch?.kind !== "spawn") {
      return;
    }
    expect(dispatch.targets).toHaveLength(2);
    expect(dispatch.targets[0]).toMatchObject({
      agent_id: "scout",
      permission_policy: "read_only",
      isolation_mode: "shared_read",
      task_packet: expect.objectContaining({ goal: "audit repo" }),
    });
    expect(dispatch.targets[1]).toMatchObject({
      agent_id: "implementer",
      permission_policy: "isolated_write",
      isolation_mode: "isolated_worktree",
      task_packet: expect.objectContaining({ goal: "fix tests" }),
    });
    expect(dispatch.targets[0]?.task_packet.goal).not.toContain("@implementer");
    expect(dispatch.targets[0]?.task_packet.goal).not.toContain("fix tests");
    expect(draft.agentTeamTargets).toHaveLength(2);
  });

  it("dispatches multi-line agent mentions as sibling targets", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamPlaybooks: defaultPlaybooks,
    });
    const composer = screen.getByLabelText("Message");

    await user.click(composer);
    await user.type(composer, "@scout audit repo");
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    await user.type(composer, "@implementer fix tests");
    await user.keyboard("{Escape}{Enter}");

    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    const dispatch = draft.agentTeamDispatch;
    expect(dispatch?.kind).toBe("spawn");
    if (dispatch?.kind !== "spawn") {
      return;
    }
    expect(dispatch.targets.map((target) => target.agent_id)).toEqual([
      "scout",
      "implementer",
    ]);
    expect(dispatch.targets.map((target) => target.task_packet.goal)).toEqual([
      "audit repo",
      "fix tests",
    ]);
  });

  it("blocks mixed agent and playbook targets with a visible validation error", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamPlaybooks: defaultPlaybooks,
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@scout audit repo @feature-flow ship it");
    await user.keyboard("{Escape}");
    expect(
      await screen.findByTestId("composer-agent-team-dispatch-error"),
    ).toBeVisible();
    await user.keyboard("{Enter}");
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("blocks a line-start worker mixed with agent targets", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamWorkers: [workerFixture()],
      initialInput: {
        text: "@worker:impl-2 keep going\n@implementer fix tests",
      },
    });
    expect(
      await screen.findByTestId("composer-agent-team-dispatch-error"),
    ).toBeVisible();
    await user.click(screen.getByLabelText("Message"));
    await user.keyboard("{Escape}{Enter}");
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("routes line-start playbook and worker mentions directly", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamPlaybooks: defaultPlaybooks,
      agentTeamWorkers: [workerFixture()],
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@feature-flow ship the export");
    await user.keyboard("{Escape}");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    expect(onSubmit.mock.calls[0]?.[0]).toMatchObject({
      agentTeamDispatch: {
        kind: "playbook",
        playbookId: "feature-flow",
        goal: "ship the export",
      },
    });

    await user.clear(composer);
    await user.type(composer, "@worker:impl-2 add a regression test");
    await user.keyboard("{Escape}");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(2));
    expect(onSubmit.mock.calls[1]?.[0]).toMatchObject({
      agentTeamDispatch: {
        kind: "worker",
        shortId: "impl-2",
        workerId: "worker-2",
        text: "add a regression test",
      },
    });
  });

  it("shows the collapsed Task Packet capsule for a line-start mention", async () => {
    const user = userEvent.setup();
    renderComposer({
      agentTeamAgents: defaultAgents,
      agentTeamWorkers: [workerFixture()],
      threadArtifacts: [artifactFixture()],
    });
    await user.type(screen.getByLabelText("Message"), "@implementer ship it");
    expect(
      await screen.findByTestId("task-packet-capsule"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("task-packet-drawer")).toBeNull();
  });
});
