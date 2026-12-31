import type {
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AgentTeamWorkerSummary,
  AttachmentInfo,
  HostDescriptor,
  Thread,
  ThreadArtifact,
  Workspace,
} from "@braid/protocol-ts";
import { QueryClient as TanStackQueryClient } from "@tanstack/react-query";
import {
  act,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useProjectActions } from "../app/use-project-actions";
import { buildAgentTeamDispatch } from "../features/thread/agent-team-runs";
import { Composer, type ComposerDraft } from "../features/thread/Composer";
import {
  ComposerTaskPacketDrawer,
  defaultComposerTaskPacketValue,
} from "../features/thread/ComposerTaskPacketDrawer";
import { makeHostDescriptor } from "./host-fixtures";

function provider(
  providerId: string,
  displayName: string,
  modelId: string,
  modelLabel: string,
  efforts: string[] = [],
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
      supports_reasoning_effort: efforts.length > 0,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: true,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: [
        "supervised",
        "auto_accept_edits",
        "auto",
        "full_access",
      ],
    },
    models: [
      {
        model_id: modelId,
        display_name: modelLabel,
        reasoning_efforts: efforts,
        default_reasoning_effort: efforts[0] ?? null,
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
      provider("codex", "Codex", "codex-model-1", "Codex Model", [
        "low",
        "high",
      ]),
      provider("claude", "Claude", "claude-model-1", "Claude Model", [
        "medium",
      ]),
    ],
    capabilities: {
      supports_pty: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
    },
  });
}

function threadFixture(): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Drawer",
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
  };
}

function workspaceFixture(): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind: "worktree",
    status: "active",
    branch_name: "braid/drawer",
    worktree_path: "/worktrees/braid/drawer",
    created_at: 1,
    updated_at: 1,
  };
}

function agent(
  agentId: string,
  overrides: Partial<AgentTeamAgentProfile> = {},
): AgentTeamAgentProfile {
  return {
    agent_id: agentId,
    display_name: agentId.charAt(0).toUpperCase() + agentId.slice(1),
    builtin: true,
    provider: "claude",
    model: "claude-model-1",
    reasoning_effort: null,
    permission_policy:
      agentId === "implementer" ? "isolated_write" : "read_only",
    prefer_heterogeneous: agentId === "reviewer",
    system_prompt: "",
    updated_at: 1,
    can_delegate: agentId === "orchestrator",
    max_child_depth: 1,
    ...overrides,
  };
}

function playbook(playbookId: string): AgentTeamPlaybookDefinition {
  return {
    playbook_id: playbookId,
    display_name: playbookId,
    description: "A collaboration workflow",
    builtin: true,
    stages: [],
  };
}

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-2",
    short_id: "impl-2",
    parent_thread_id: "thread-1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement export",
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

function artifact(): ThreadArtifact {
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
  };
}

function attachment(): AttachmentInfo {
  return {
    attachment_id: "att-1",
    thread_id: "thread-1",
    name: "notes.txt",
    mime_type: "text/plain",
    size_bytes: 5,
    sha256: "b".repeat(64),
    created_at: 1,
  };
}

const agents = [
  agent("scout", { provider: "codex", model: "codex-model-1" }),
  agent("implementer"),
  agent("reviewer", { provider: "codex", model: "codex-model-1" }),
  agent("orchestrator"),
];

const playbooks = [
  playbook("feature-flow"),
  playbook("review-gate"),
  playbook("parallel-implement"),
];

function renderDrawerComposer(
  overrides: {
    text?: string;
    attachments?: AttachmentInfo[];
    onSubmit?: (draft: ComposerDraft) => void;
  } = {},
) {
  const onSubmit = vi.fn(overrides.onSubmit ?? (() => undefined));
  render(
    <Composer
      thread={threadFixture()}
      descriptor={descriptor()}
      running={false}
      onSubmit={onSubmit}
      workspace={workspaceFixture()}
      agentTeamAgents={agents}
      agentTeamPlaybooks={playbooks}
      agentTeamWorkers={[worker()]}
      threadArtifacts={[artifact()]}
      initialInput={{
        text: overrides.text ?? "",
        attachments: overrides.attachments ?? [attachment()],
      }}
    />,
  );
  return { onSubmit };
}

describe("ComposerTaskPacketDrawer", () => {
  it("defaults implementer to isolated write and reviewer to the unmerged mount", () => {
    expect(
      defaultComposerTaskPacketValue({
        target: {
          kind: "agent",
          id: "implementer",
          token: "@implementer",
          agent: agents[1],
        },
        permissionMode: "supervised",
        pinnedArtifactIds: ["art-1"],
        draftAttachmentIds: ["att-1"],
        inlineWorkerIds: ["worker-2"],
        workers: [worker()],
      }),
    ).toMatchObject({
      includeRecentDigest: true,
      artifactRefs: ["art-1"],
      attachmentIds: ["att-1"],
      upstreamWorkerIds: ["worker-2"],
      isolationMode: "isolated_worktree",
      workspaceFromWorkerId: null,
    });
    expect(
      defaultComposerTaskPacketValue({
        target: {
          kind: "agent",
          id: "reviewer",
          token: "@reviewer",
          agent: agents[2],
        },
        permissionMode: "supervised",
        pinnedArtifactIds: [],
        draftAttachmentIds: [],
        inlineWorkerIds: [],
        workers: [worker()],
      }),
    ).toMatchObject({
      isolationMode: "shared_read",
      workspaceFromWorkerId: "worker-2",
    });
    expect(
      defaultComposerTaskPacketValue({
        target: {
          kind: "agent",
          id: "orchestrator",
          token: "@orchestrator",
          agent: agents[3],
        },
        permissionMode: "supervised",
        pinnedArtifactIds: [],
        draftAttachmentIds: [],
        inlineWorkerIds: [],
        workers: [worker()],
      }),
    ).toMatchObject({
      isolationMode: "isolated_worktree",
      workspaceFromWorkerId: null,
    });
  });

  it("renders a collapsed capsule and expands the drawer until Escape dismisses it", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderDrawerComposer({
      text: "@reviewer review @worker:impl-2",
    });

    const capsule = await screen.findByTestId("task-packet-capsule");
    expect(capsule).toHaveTextContent("Dispatch to @reviewer");
    expect(screen.queryByTestId("task-packet-shared-note")).toBeNull();
    expect(screen.queryByTestId("task-packet-drawer")).toBeNull();

    await user.click(capsule);
    const drawer = await screen.findByRole("dialog", { name: "Task Packet" });
    expect(drawer).toBeVisible();
    expect(
      screen.getByTestId("task-packet-reviewer-mount-hint"),
    ).toHaveTextContent(
      "Read-only direct mount of @worker:impl-2 isolated worktree",
    );
    expect(
      within(drawer).getByRole("checkbox", {
        name: "Main Session recent summary",
      }),
    ).toBeChecked();
    expect(
      within(drawer).getByRole("checkbox", {
        name: /Artifact: Order export plan/,
      }),
    ).toBeChecked();
    expect(
      within(drawer).getByRole("checkbox", { name: "notes.txt" }),
    ).toBeChecked();

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByTestId("task-packet-drawer")).toBeNull(),
    );
    // Default collapse still sends immediately with Enter.
    const composer = screen.getByLabelText("Message");
    await user.click(composer);
    await user.keyboard("{Escape}{Enter}");
    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
  });

  it("edits context, engine, isolation, scopes and verify commands into the packet", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderDrawerComposer({
      text: "@reviewer review @worker:impl-2",
    });

    await user.click(await screen.findByTestId("task-packet-capsule"));
    const drawer = await screen.findByRole("dialog", { name: "Task Packet" });

    await user.click(
      within(drawer).getByRole("checkbox", {
        name: "Main Session recent summary",
      }),
    );
    await user.click(
      within(drawer).getByRole("checkbox", { name: "notes.txt" }),
    );
    await user.selectOptions(
      within(drawer).getByLabelText("Provider"),
      "codex",
    );
    await user.selectOptions(
      within(drawer).getByLabelText("Model"),
      "codex-model-1",
    );
    await user.selectOptions(
      within(drawer).getByLabelText("Reasoning effort"),
      "high",
    );
    await user.selectOptions(
      within(drawer).getByLabelText("Isolation mode"),
      "shared_read",
    );
    await user.type(
      within(drawer).getByLabelText("Read scope"),
      "src/export/**",
    );
    await user.type(
      within(drawer).getByLabelText("Write scope"),
      "tests/export/**",
    );
    await user.type(
      within(drawer).getByLabelText("Verify commands"),
      "pnpm typecheck",
    );
    await user.type(
      within(drawer).getByLabelText("Verify commands"),
      "{Enter}cargo test -p order-export",
    );
    // Typing Enter in the textarea inserts a newline instead of submitting.
    expect(drawer).toBeVisible();

    const composer = screen.getByLabelText("Message");
    await user.click(composer);
    await user.keyboard("{Escape}{Enter}");

    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft.agentTeamDispatch).toMatchObject({
      kind: "spawn",
      agentId: "reviewer",
      targets: [
        expect.objectContaining({
          agent_id: "reviewer",
          provider: "codex",
          model: "codex-model-1",
          reasoning_effort: "high",
          permission_policy: "read_only",
          isolation_mode: "shared_read",
          task_packet: expect.objectContaining({
            read_scope: ["src/export/**"],
            write_scope: ["tests/export/**"],
            verify_commands: ["pnpm typecheck", "cargo test -p order-export"],
            parent_context_mode: "pinned_artifacts",
            artifact_refs: ["art-1"],
            attachment_ids: [],
            upstream_worker_ids: ["worker-2"],
            workspace_from_worker_id: "worker-2",
          }),
        }),
      ],
    });
  });

  it("hides the drawer for inline mentions and when the plugin is disabled", async () => {
    const user = userEvent.setup();
    render(
      <Composer
        thread={threadFixture()}
        descriptor={descriptor()}
        running={false}
        onSubmit={vi.fn()}
        workspace={workspaceFixture()}
        agentTeamAgents={agents}
        agentTeamPlaybooks={playbooks}
        agentTeamWorkers={[worker()]}
        threadArtifacts={[artifact()]}
        initialInput={{ text: "please ask @reviewer to look", attachments: [] }}
      />,
    );
    expect(screen.queryByTestId("composer-task-packet")).toBeNull();
    expect(
      await screen.findByTestId("composer-agent-team-inline-hint"),
    ).toBeVisible();
    await user.click(screen.getByLabelText("Message"));
    expect(screen.queryByTestId("composer-task-packet")).toBeNull();
  });

  it("marks multi-target task packet settings as shared and resolves each target isolation", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderDrawerComposer({
      text: "@scout audit repo @implementer fix tests",
    });
    const capsule = await screen.findByTestId("task-packet-capsule");
    expect(capsule).toHaveTextContent("Dispatch to @scout, @implementer");
    const sharedNote = screen.getByTestId("task-packet-shared-note");
    expect(sharedNote).toBeVisible();
    expect(sharedNote).toHaveTextContent(
      "Shared settings apply to all 2 targets",
    );
    expect(sharedNote).toHaveTextContent("@scout");
    expect(sharedNote).toHaveTextContent("@implementer");

    await user.click(capsule);
    const drawer = await screen.findByRole("dialog", { name: "Task Packet" });
    expect(within(drawer).getByLabelText("Isolation mode")).toHaveValue("");
    expect(sharedNote).toBeVisible();

    const composer = screen.getByLabelText("Message");
    await user.click(composer);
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
  });

  it("dismisses an uncontrolled drawer panel through the shared Escape layer", async () => {
    const user = userEvent.setup();
    const onOpenChange = vi.fn();
    const target = {
      kind: "agent" as const,
      id: "implementer",
      token: "@implementer",
      agent: agents[1],
    };
    const value = defaultComposerTaskPacketValue({
      target,
      permissionMode: "supervised",
      pinnedArtifactIds: ["art-1"],
      draftAttachmentIds: [],
      inlineWorkerIds: [],
      workers: [worker()],
    });
    const { rerender } = render(
      <ComposerTaskPacketDrawer
        target={target}
        open
        onOpenChange={onOpenChange}
        value={value}
        onChange={vi.fn()}
        pinnedArtifacts={[artifact()]}
        workers={[worker()]}
        providers={descriptor().available_providers}
      />,
    );
    expect(screen.getByTestId("task-packet-drawer")).toBeVisible();
    await user.keyboard("{Escape}");
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    rerender(
      <ComposerTaskPacketDrawer
        target={target}
        open={false}
        onOpenChange={onOpenChange}
        value={value}
        onChange={vi.fn()}
        pinnedArtifacts={[artifact()]}
        workers={[worker()]}
        providers={descriptor().available_providers}
      />,
    );
    expect(screen.queryByTestId("task-packet-drawer")).toBeNull();
    expect(screen.getByTestId("task-packet-capsule")).toBeVisible();
  });

  it("does not submit from Enter inside the Task Packet drawer while keeping Escape and Enter send", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderDrawerComposer({
      text: "@reviewer review @worker:impl-2",
    });

    await user.click(await screen.findByTestId("task-packet-capsule"));
    const drawer = await screen.findByRole("dialog", { name: "Task Packet" });
    const provider = within(drawer).getByLabelText("Provider");
    await user.selectOptions(provider, "codex");
    provider.focus();
    await user.keyboard("{Enter}");
    expect(provider).toHaveValue("codex");
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByTestId("task-packet-drawer")).toBeVisible();

    const writeScope = within(drawer).getByLabelText("Write scope");
    await user.type(writeScope, "tests/export/**{Enter}");
    expect(writeScope).toHaveValue("tests/export/**");
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByTestId("task-packet-drawer")).toBeVisible();

    const verify = within(drawer).getByLabelText("Verify commands");
    await user.type(verify, "pnpm typecheck{Enter}cargo test -p order-export");
    expect(verify).toHaveValue("pnpm typecheck\ncargo test -p order-export");
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByTestId("task-packet-drawer")).toBeVisible();

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByTestId("task-packet-drawer")).toBeNull(),
    );
    const composer = screen.getByLabelText("Message");
    await user.click(composer);
    await user.keyboard("{Escape}{Enter}");
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft.agentTeamDispatch).toMatchObject({
      kind: "spawn",
      targets: [
        expect.objectContaining({
          agent_id: "reviewer",
          provider: "codex",
          task_packet: expect.objectContaining({
            write_scope: ["tests/export/**"],
            verify_commands: ["pnpm typecheck", "cargo test -p order-export"],
          }),
        }),
      ],
    });
  });

  it("keeps the Send button sending with the current packet while the drawer is open", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderDrawerComposer({
      text: "@reviewer review @worker:impl-2",
    });

    await user.click(await screen.findByTestId("task-packet-capsule"));
    const drawer = await screen.findByRole("dialog", { name: "Task Packet" });
    await user.type(
      within(drawer).getByLabelText("Write scope"),
      "tests/export/**",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft.agentTeamDispatch).toMatchObject({
      kind: "spawn",
      targets: [
        expect.objectContaining({
          agent_id: "reviewer",
          task_packet: expect.objectContaining({
            write_scope: ["tests/export/**"],
          }),
        }),
      ],
    });
  });
});

describe("Agent Team dual-semantic routing in useProjectActions", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function baseDraft(overrides: Partial<ComposerDraft> = {}): ComposerDraft {
    return {
      text: "@implementer ship it",
      provider: "codex",
      model: "codex-model-1",
      reasoningEffort: null,
      interactionMode: "normal",
      permissionMode: "supervised",
      dispatchMode: "start_immediately",
      deliveryIntent: "auto",
      attachments: ["att-1"],
      ...overrides,
    };
  }

  function setupActions(workers: AgentTeamWorkerSummary[] = [worker()]) {
    const runCommand = vi.fn(async () => ({ ok: true }));
    const queryClient = new TanStackQueryClient();
    const client = {
      hostId: "host-1",
      store: {
        getState: () => ({
          hosts: {
            "host-1": {
              agentTeamWorkers: { "thread-1": workers },
              threads: [],
            },
          },
        }),
        setThreads: vi.fn(),
      },
      http: {},
      submit: vi.fn(),
    };
    const setCommandError = vi.fn();
    const input = {
      client,
      queryClient,
      noProjectKey: ["no-project"],
      resolvedComposerDefaults: {
        providerId: "codex",
        modelId: "codex-model-1",
        reasoningEffort: null,
        permissionMode: "supervised",
      },
      newThreadProjectTarget: null,
      selectedThread: threadFixture(),
      projects: [],
      threadsByProject: {},
      turnsByThread: {},
      selectThread: vi.fn(),
      revealProject: vi.fn(),
      runCommand,
      setAtHome: vi.fn(),
      setNewThreadProjectId: vi.fn(),
      setExplicitProjectId: vi.fn(),
      setExplicitThreadId: vi.fn(),
      setCommandError,
      setNewProjectOpen: vi.fn(),
    } as unknown as Parameters<typeof useProjectActions>[0];
    const { result } = renderHook(() => useProjectActions(input));
    return { result, runCommand, setCommandError, queryClient };
  }

  it("routes line-start @agent spawns, playbooks and inline messages", async () => {
    const spawnPlan = buildAgentTeamDispatch({
      target: { kind: "agent", id: "implementer", token: "@implementer" },
      typedMessage: "@implementer ship it",
      goal: "ship it",
      permissionMode: "supervised",
      agents,
      workers: [worker()],
      taskPacketOptions: {
        includeRecentDigest: true,
        artifactRefs: ["art-1"],
        upstreamWorkerIds: [],
        attachmentIds: ["att-1"],
        provider: null,
        model: null,
        reasoningEffort: null,
        isolationMode: null,
        readScope: "",
        writeScope: "",
        verifyCommands: "",
        workspaceFromWorkerId: null,
      },
    });
    if (spawnPlan?.kind !== "spawn") {
      throw new Error("expected spawn plan");
    }
    const first = setupActions();
    const spawnDraft = baseDraft({
      agentTeamDispatch: spawnPlan,
      agentTeamTargets: spawnPlan.targets,
    });
    await act(async () => {
      expect(await first.result.current.submitMessage(spawnDraft)).toBe(true);
    });
    expect(first.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "agent_team_worker_spawn",
        thread_id: "thread-1",
        trigger_source: "user_mention",
        permission_mode: "supervised",
        targets: [
          expect.objectContaining({
            agent_id: "implementer",
            permission_policy: "isolated_write",
            isolation_mode: "isolated_worktree",
            task_packet: expect.objectContaining({
              goal: "ship it",
              artifact_refs: ["art-1"],
              attachment_ids: ["att-1"],
              parent_context_mode: "summary_and_pinned_artifacts",
            }),
          }),
        ],
      }),
    );

    const second = setupActions();
    await act(async () => {
      expect(
        await second.result.current.submitMessage(
          baseDraft({
            text: "@feature-flow ship it",
            agentTeamDispatch: {
              kind: "playbook",
              playbookId: "feature-flow",
              goal: "ship it",
            },
          }),
        ),
      ).toBe(true);
    });
    expect(second.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "agent_team_playbook_run_start",
        thread_id: "thread-1",
        playbook_id: "feature-flow",
        goal: "ship it",
        permission_mode: "supervised",
      }),
    );

    const third = setupActions();
    await act(async () => {
      expect(
        await third.result.current.submitMessage(
          baseDraft({
            text: "please ask @implementer to review",
            agentTeamDispatch: undefined,
          }),
        ),
      ).toBe(true);
    });
    expect(third.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "message_submit",
        message: {
          text: "please ask @implementer to review",
          attachments: ["att-1"],
        },
      }),
    );
  });

  it("steers an active worker and follows up a finished worker", async () => {
    const active = worker({ status: "running", finished_at: null });
    const activeSetup = setupActions([active]);
    await act(async () => {
      await activeSetup.result.current.submitMessage(
        baseDraft({
          text: "@worker:impl-2 keep going",
          agentTeamDispatch: {
            kind: "worker",
            shortId: "impl-2",
            workerId: "worker-2",
            text: "keep going",
          },
        }),
      );
    });
    expect(activeSetup.runCommand).toHaveBeenCalledWith({
      method: "agent_team_worker_steer",
      thread_id: "thread-1",
      worker_id: "worker-2",
      text: "keep going",
    });

    const finishedSetup = setupActions([worker()]);
    await act(async () => {
      await finishedSetup.result.current.submitMessage(
        baseDraft({
          text: "@worker:impl-2 fix the test",
          agentTeamDispatch: {
            kind: "worker",
            shortId: "impl-2",
            workerId: "worker-2",
            text: "fix the test",
          },
        }),
      );
    });
    expect(finishedSetup.runCommand).toHaveBeenCalledWith({
      method: "agent_team_worker_followup",
      thread_id: "thread-1",
      worker_id: "worker-2",
      text: "fix the test",
    });
  });

  it("intercepts line-start @agent as a core feature", async () => {
    const setup = setupActions();
    await act(async () => {
      await setup.result.current.submitMessage(
        baseDraft({
          text: "@implementer ship it",
          agentTeamDispatch: undefined,
        }),
      );
    });
    expect(setup.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "agent_team_worker_spawn",
        thread_id: "thread-1",
      }),
    );
  });

  it("dispatches multiple fallback agent mentions in one sibling spawn", async () => {
    const setup = setupActions();
    await act(async () => {
      expect(
        await setup.result.current.submitMessage(
          baseDraft({
            text: "@scout audit repo @implementer fix tests",
            agentTeamDispatch: undefined,
          }),
        ),
      ).toBe(true);
    });
    const calls = setup.runCommand.mock.calls as unknown as Array<
      Array<Record<string, unknown>>
    >;
    const spawnCall = calls.find(
      (call) => call[0]?.method === "agent_team_worker_spawn",
    );
    expect(spawnCall).toBeDefined();
    const command = spawnCall?.[0];
    const targets = (command?.targets ?? []) as Array<Record<string, unknown>>;
    expect(targets).toHaveLength(2);
    expect(targets[0]).toMatchObject({
      agent_id: "scout",
      permission_policy: "read_only",
      isolation_mode: "shared_read",
      task_packet: expect.objectContaining({ goal: "audit repo" }),
    });
    expect(targets[1]).toMatchObject({
      agent_id: "implementer",
      permission_policy: "isolated_write",
      isolation_mode: "isolated_worktree",
      task_packet: expect.objectContaining({ goal: "fix tests" }),
    });
    expect(
      String((targets[0]?.task_packet as Record<string, unknown>)?.goal ?? ""),
    ).not.toContain("@implementer");
  });

  it("keeps the draft agentTeamTargets path working with multiple targets", async () => {
    const options = {
      includeRecentDigest: true,
      artifactRefs: [],
      upstreamWorkerIds: [],
      attachmentIds: ["att-1"],
      readScope: "",
      writeScope: "",
      verifyCommands: "",
    };
    const scoutPlan = buildAgentTeamDispatch({
      target: { kind: "agent", id: "scout", token: "@scout" },
      typedMessage: "@scout audit repo @implementer fix tests",
      goal: "audit repo",
      permissionMode: "supervised",
      agents,
      workers: [worker()],
      taskPacketOptions: options,
    });
    const implementerPlan = buildAgentTeamDispatch({
      target: { kind: "agent", id: "implementer", token: "@implementer" },
      typedMessage: "@scout audit repo @implementer fix tests",
      goal: "fix tests",
      permissionMode: "supervised",
      agents,
      workers: [worker()],
      taskPacketOptions: options,
    });
    if (scoutPlan?.kind !== "spawn" || implementerPlan?.kind !== "spawn") {
      throw new Error("expected spawn plans");
    }
    const targets = [...scoutPlan.targets, ...implementerPlan.targets];
    const setup = setupActions();
    await act(async () => {
      expect(
        await setup.result.current.submitMessage(
          baseDraft({
            text: "@scout audit repo @implementer fix tests",
            agentTeamDispatch: undefined,
            agentTeamTargets: targets,
          }),
        ),
      ).toBe(true);
    });
    expect(setup.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "agent_team_worker_spawn",
        targets: [
          expect.objectContaining({
            agent_id: "scout",
            task_packet: expect.objectContaining({ goal: "audit repo" }),
          }),
          expect.objectContaining({
            agent_id: "implementer",
            task_packet: expect.objectContaining({ goal: "fix tests" }),
          }),
        ],
      }),
    );
  });

  it("reports mixed fallback targets without sending a spawn", async () => {
    const setup = setupActions();
    let accepted = true;
    await act(async () => {
      accepted = await setup.result.current.submitMessage(
        baseDraft({
          text: "@scout audit repo @feature-flow ship it",
          agentTeamDispatch: undefined,
        }),
      );
    });
    expect(accepted).toBe(false);
    expect(setup.setCommandError).toHaveBeenCalledWith(
      expect.stringContaining("@feature-flow"),
    );
    expect(setup.runCommand).not.toHaveBeenCalled();
  });

  it("reports a rejected spawn instead of swallowing it", async () => {
    const setup = setupActions();
    setup.runCommand.mockResolvedValueOnce({
      status: "rejected",
      error: { message: "spawn refused" },
    } as never);
    const plan = buildAgentTeamDispatch({
      target: { kind: "agent", id: "scout", token: "@scout" },
      typedMessage: "@scout audit",
      goal: "audit",
      permissionMode: "supervised",
      agents,
      workers: [],
      taskPacketOptions: {
        includeRecentDigest: true,
        artifactRefs: [],
        upstreamWorkerIds: [],
        attachmentIds: [],
        readScope: "",
        writeScope: "",
        verifyCommands: "",
      },
    });
    if (plan?.kind !== "spawn") {
      throw new Error("expected spawn plan");
    }
    let accepted = true;
    await act(async () => {
      accepted = await setup.result.current.submitMessage(
        baseDraft({ text: "@scout audit", agentTeamDispatch: plan }),
      );
    });
    expect(accepted).toBe(false);
    expect(setup.setCommandError).toHaveBeenCalled();
  });
});
