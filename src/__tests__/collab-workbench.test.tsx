import type {
  Approval,
  CollabRoleProfile,
  CollabRunItem,
  CollabRunSummary,
  HostDescriptor,
  ProviderSummary,
  Thread,
} from "@braid/protocol-ts";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ActivePluginCommand } from "../features/plugins";
import { collabTabId, upsertTab } from "../features/review/tabs";
import {
  CollabDiffPanel,
  CollabRunPanel,
} from "../features/thread/CollabRunPanel";
import { CollabRunRow } from "../features/thread/CollabRunRow";
import { Composer } from "../features/thread/Composer";
import { SessionContextPanel } from "../features/thread/SessionContextPanel";
import { ThreadRow } from "../features/thread/ThreadRow";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  dispatched,
  thread as harnessThread,
  hostDescriptor,
  openThread,
  project,
  renderApp,
  seedThread,
  workspaceFixture,
} from "./support/app-flow-harness";

function collabRun(
  overrides: Partial<CollabRunSummary> = {},
): CollabRunSummary {
  return {
    run_id: "run-1",
    parent_thread_id: "thread-1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    role_id: "reviewer",
    title: "Review auth flow",
    provider: "claude",
    provider_session_id: null,
    model: "claude-sonnet-4-20250514",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-child",
    worktree_branch: "braid/collab-run-1",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Review the auth flow for regressions",
      read_scope: ["src/auth"],
      write_scope: ["src/auth/fix.ts"],
      anchor_refs: ["src/auth/login.ts"],
      verify_commands: ["pnpm test auth"],
      expected_verdict: "approved",
    },
    status: "completed",
    verdict: "approved",
    result_summary: "Found one issue and fixed it.",
    error_code: null,
    error_message: null,
    usage: null,
    changed_files: [],
    review_round: 0,
    summarized_to_lead: false,
    item_count: 2,
    last_sequence: 2,
    created_at: 1_700_000_100_000,
    started_at: 1_700_000_110_000,
    finished_at: 1_700_000_200_000,
    parent_run_id: null,
    depth: 0,
    auto_feedback: false,
    ...overrides,
  };
}

function collabItem(
  sequence: number,
  overrides: Partial<CollabRunItem> = {},
): CollabRunItem {
  return {
    run_id: "run-1",
    sequence,
    kind: "assistant_text",
    text: `trace item ${sequence}`,
    tool_name: null,
    created_at: 1_700_000_100_000 + sequence,
    ...overrides,
  };
}

function collabApproval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval_id: "approval-collab",
    thread_id: "thread-1",
    turn_id: "turn-1",
    subagent_id: null,
    collab_run_id: "run-1",
    kind: "tool_approval",
    status: "pending",
    request: {
      tool_name: "write_file",
      command: "write src/auth/fix.ts",
      payload: { path: "src/auth/fix.ts" },
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1_700_000_120_000,
    resolved_at: null,
    ...overrides,
  };
}

function providerSummary(
  providerId: string,
  displayName: string,
): ProviderSummary {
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
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: ["supervised", "full_access"],
    },
    models: [
      {
        model_id: `${providerId}-model`,
        display_name: `${displayName} Model`,
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ],
  };
}

function composerDescriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: "host-1",
    display_name: "Local",
    available_providers: [
      providerSummary("codex", "Codex"),
      providerSummary("claude", "Claude"),
    ],
  });
}

function composerThread(): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Collab composer",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
  };
}

const scoutRole: CollabRoleProfile = {
  role_id: "scout",
  display_name: "Scout",
  builtin: true,
  provider: "claude",
  model: "claude-model",
  reasoning_effort: "high",
  permission_policy: "read_only",
  prefer_heterogeneous: true,
  system_prompt: "Scout the codebase.",
  prompt_source: "builtin",
  inherited_from: "builtin",
  updated_at: 1,
  can_delegate: false,
  max_child_depth: 0,
};

describe("collaborative workbench UI", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("renders one flat agent session row per involved collab child", async () => {
    const user = userEvent.setup();
    const onOpenCollabRun = vi.fn();
    const now = 1_700_000_260_000;
    const { container } = render(
      <ThreadRow
        thread={harnessThread({
          thread_id: "thread-1",
          title: "Lead session",
          updated_at: now - 60_000,
        })}
        projectId="proj-1"
        projectName="braid"
        projectPath="/work/braid"
        branchName="braid/review"
        modelLabel="Codex Model"
        collabRuns={[
          collabRun({
            run_id: "run-1",
            title: "Review auth flow",
            status: "running",
            started_at: now - 120_000,
            finished_at: null,
          }),
          collabRun({
            run_id: "run-2",
            title: "Scout routes",
            provider: "codex",
            model: "codex-model",
            status: "completed",
            finished_at: now - 90_000,
          }),
        ]}
        onOpenCollabRun={onOpenCollabRun}
        selected={false}
        nowMs={now}
      />,
    );

    const lines = container.querySelectorAll("[data-collab-agent-line]");
    expect(lines).toHaveLength(3);
    const linesRoot = container.querySelector("[data-collab-agent-lines]");
    expect(linesRoot).not.toBeNull();
    expect(linesRoot?.textContent).toContain("Lead session");
    expect(linesRoot?.textContent).toContain("Review auth flow");
    expect(linesRoot?.textContent).toContain("Scout routes");
    expect(
      linesRoot?.querySelectorAll("[data-status-ring]").length,
    ).toBeGreaterThanOrEqual(3);
    expect(
      linesRoot?.querySelectorAll("[data-agent-logo]").length,
    ).toBeGreaterThanOrEqual(3);

    const child = container.querySelector(
      '[data-collab-agent-line="run-1"]',
    ) as HTMLElement | null;
    expect(child).not.toBeNull();
    expect(child?.textContent).toContain("claude-sonnet-4-20250514");
    await user.click(child as HTMLElement);
    expect(onOpenCollabRun).toHaveBeenCalledWith(
      "thread-1",
      "run-1",
      "Review auth flow",
    );
  });

  it("keeps the ordinary single-agent ThreadRow rendering unchanged", () => {
    const { container } = render(
      <ThreadRow
        thread={harnessThread({ title: "Solo thread" })}
        projectId="proj-1"
        projectName="braid"
        projectPath="/work/braid"
        branchName="braid/review"
        modelLabel="Codex Model"
        selected={false}
        nowMs={1_700_000_260_000}
      />,
    );
    expect(container.querySelector("[data-collab-agent-lines]")).toBeNull();
    expect(container.querySelector('[data-agent-line="codex"]')).not.toBeNull();
    expect(
      container.querySelectorAll("[data-agent-lines] [data-agent-line]"),
    ).toHaveLength(1);
  });

  it("folds an archived multi-agent card into two lines with a capped icon stack and full hover detail", async () => {
    const now = 1_700_000_260_000;
    const { container } = render(
      <ThreadRow
        thread={harnessThread({
          thread_id: "archived-multi",
          title: "Archived multi-agent thread",
          archived_at: now - 60_000,
          updated_at: now - 60_000,
          provider: "codex",
          model: "codex-model",
          reasoning_effort: "high",
          forked_from_thread_id: "source-thread",
        })}
        projectId="proj-1"
        projectName="braid"
        projectPath="/work/braid"
        branchName="fix/ci-flaky"
        modelLabel="Codex Model"
        reasoningEffortLabel="High"
        hostName="Build Mac"
        handedOffFromProvider="claude"
        handedOffFromLabel="Claude Code"
        forkSourceTitle="Refactor pipeline"
        involvedAgents={[
          {
            providerId: "claude",
            modelLabel: "Claude Sonnet 4.6",
            displayName: "Claude Code",
            current: false,
          },
          {
            providerId: "gemini",
            modelLabel: "Gemini 3 Pro",
            displayName: "Gemini CLI",
            current: false,
          },
          {
            providerId: "opencode",
            modelLabel: "Qwen Coder",
            displayName: "OpenCode",
            current: false,
          },
          {
            providerId: "codex",
            modelLabel: "Codex Model",
            displayName: "Codex",
            current: true,
          },
        ]}
        collabRuns={[
          collabRun({
            run_id: "run-antigravity",
            provider: "antigravity",
            model: "antigravity-model",
            title: "Audit the retry queue",
          }),
        ]}
        compact
        selected={false}
        nowMs={now}
      />,
    );

    const card = container.querySelector(
      '[data-thread-id="archived-multi"]',
    ) as HTMLElement;
    expect(card).toHaveAttribute("data-archived", "true");
    expect(card.querySelector("[data-agent-line]")).toBeNull();
    expect(card.querySelector("[data-collab-agent-lines]")).toBeNull();
    expect(card).not.toHaveTextContent("Claude Sonnet 4.6");
    expect(card).not.toHaveTextContent("Codex Model");
    expect(card.querySelector("[data-compact-project]")).toHaveTextContent(
      "braid",
    );
    expect(card.querySelector("[data-compact-branch]")).toHaveTextContent(
      "fix/ci-flaky",
    );
    expect(card.querySelector("[data-compact-time]")).toHaveTextContent("1m");

    const stack = card.querySelector("[data-compact-agents]") as HTMLElement;
    expect(stack.getAttribute("aria-label")).toContain("Involves 5 agents");
    expect(
      [...stack.querySelectorAll("[data-compact-agent]")].map((node) =>
        node.getAttribute("data-compact-agent"),
      ),
    ).toEqual(["codex", "claude", "gemini"]);
    expect(
      stack.querySelector(
        '[data-compact-agent="codex"] [data-agent-logo="codex"]',
      ),
    ).not.toBeNull();
    expect(
      stack.querySelector("[data-compact-agent-overflow]"),
    ).toHaveTextContent("+2");

    const trigger = card.parentElement as HTMLElement;
    fireEvent.mouseMove(trigger);
    fireEvent.pointerMove(trigger);
    fireEvent.mouseEnter(trigger);
    fireEvent.pointerEnter(trigger);

    const popup = await waitFor(
      () => {
        const el = document.querySelector(
          '[data-thread-preview-card="archived-multi"]',
        ) as HTMLElement | null;
        expect(el).not.toBeNull();
        return el as HTMLElement;
      },
      { timeout: 1500 },
    );
    expect(
      popup.querySelector('[data-preview-field="model"]'),
    ).toHaveTextContent("Codex Model");
    expect(
      popup.querySelector('[data-preview-field="reasoning-effort"]'),
    ).toHaveTextContent("High");
    expect(
      popup.querySelector('[data-preview-field="archived-at"]'),
    ).toHaveTextContent("Archived");
    expect(
      popup.querySelector('[data-preview-field="agents"]'),
    ).toHaveTextContent("Claude Sonnet 4.6");
    expect(
      popup.querySelector('[data-preview-field="agents"]'),
    ).toHaveTextContent("Gemini 3 Pro");
    expect(
      popup.querySelector('[data-preview-field="agents"]'),
    ).toHaveTextContent("Qwen Coder");
    expect(popup.querySelectorAll("[data-preview-agent]")).toHaveLength(5);
    expect(
      popup.querySelector(
        '[data-preview-agent="antigravity"] [data-preview-agent-model]',
      ),
    ).toHaveTextContent("antigravity-model");
    expect(
      popup.querySelector(
        '[data-preview-agent="codex"] [data-preview-current]',
      ),
    ).toHaveTextContent("Current");
    expect(
      popup.querySelector(
        '[data-preview-agent="claude"] [data-preview-current]',
      ),
    ).toBeNull();
    expect(popup).toHaveTextContent("Handed off from Claude Code");
    expect(popup).toHaveTextContent("Forked from Refactor pipeline");
  });

  it("shows the localized no-branch label on a compact archived card", () => {
    const now = 1_700_000_260_000;
    const { container } = render(
      <ThreadRow
        thread={harnessThread({
          thread_id: "archived-no-branch",
          title: "Archived no-branch thread",
          archived_at: now - 60_000,
          updated_at: now - 60_000,
        })}
        projectId="proj-1"
        projectName="braid"
        projectPath="/work/braid"
        branchName={null}
        modelLabel="Codex Model"
        compact
        selected={false}
        nowMs={now}
      />,
    );

    const card = container.querySelector(
      '[data-thread-id="archived-no-branch"]',
    ) as HTMLElement;
    expect(card.querySelector("[data-compact-project]")).toHaveTextContent(
      "braid",
    );
    expect(card.querySelector("[data-compact-branch]")).toHaveTextContent(
      "No branch",
    );
    expect(card.querySelector("[data-agent-line]")).toBeNull();
    expect(
      card.querySelector(
        '[data-compact-agent="codex"] [data-agent-logo="codex"]',
      ),
    ).not.toBeNull();
    expect(card.querySelector("[data-compact-agent-overflow]")).toBeNull();
  });

  it("answers collaborative approvals and merges, discards or hands off a run", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onOpenTrace = vi.fn();
    const onOpenDiff = vi.fn();
    const approval = collabApproval();
    const { rerender } = render(
      <CollabRunRow
        run={collabRun({ status: "waiting_approval", finished_at: null })}
        approvals={[approval]}
        onOpenTrace={onOpenTrace}
        onOpenDiff={onOpenDiff}
        onCommand={onCommand}
      />,
    );
    expect(screen.getByRole("button", { name: "Open trace" })).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "approval_respond",
          approval_id: "approval-collab",
          decision: expect.objectContaining({ outcome: "approved" }),
        }),
      ),
    );
    await user.click(screen.getByRole("button", { name: "Open trace" }));
    expect(onOpenTrace).toHaveBeenCalledWith("run-1", "Review auth flow");

    rerender(<div />);
    const completed = collabRun();
    const completedView = render(
      <CollabRunRow
        run={completed}
        approvals={[]}
        onOpenTrace={onOpenTrace}
        onOpenDiff={onOpenDiff}
        onCommand={onCommand}
      />,
    );
    const scope = within(completedView.container);
    await user.click(
      scope.getByRole("button", { name: "Expand collaboration details" }),
    );
    expect(
      scope.getByText("Review the auth flow for regressions"),
    ).toBeVisible();
    expect(screen.getByText("Found one issue and fixed it.")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "View diff" }));
    expect(onOpenDiff).toHaveBeenCalledWith("run-1", "Review auth flow");
    await user.click(
      screen.getByRole("button", { name: "Merge to workspace" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "collab_worktree_merge",
          thread_id: "thread-1",
          run_id: "run-1",
        }),
      ),
    );
    await user.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "collab_worktree_discard",
          run_id: "run-1",
        }),
      ),
    );
    await user.click(
      screen.getByRole("button", { name: "Send summary to lead" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "collab_run_handoff",
          thread_id: "thread-1",
          run_id: "run-1",
        }),
      ),
    );
  });

  it("inserts @agent and @role inline pills and extracts spawn targets on submit", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn(() => true);
    const { container } = render(
      <Composer
        thread={composerThread()}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={onSubmit}
        workspace={workspaceFixture()}
        collabRoles={[scoutRole]}
      />,
    );
    const composer = screen.getByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@");
    const agentList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(
      within(agentList).getByRole("group", { name: "Agents" }),
    ).toBeVisible();
    expect(
      within(agentList).getByRole("group", { name: "Roles" }),
    ).toBeVisible();
    await user.keyboard("agent:claude");
    await user.click(
      within(agentList).getByRole("option", { name: /@agent:claude/ }),
    );
    const agentPill = composer.querySelector('[data-token="@agent:claude"]');
    expect(agentPill).not.toBeNull();
    expect(agentPill).toHaveAttribute("data-extension-kind", "agent");

    await user.keyboard("@role:scout");
    const roleList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await user.click(
      within(roleList).getByRole("option", { name: /@role:scout/ }),
    );
    const rolePill = composer.querySelector('[data-token="@role:scout"]');
    expect(rolePill).not.toBeNull();
    expect(rolePill).toHaveAttribute("data-extension-kind", "role");

    await user.keyboard("audit auth{Enter}");
    expect(onSubmit).toHaveBeenCalledTimes(1);
    const draft = (
      onSubmit.mock.calls as unknown as Array<
        [{ text: string; collabTargets?: Array<Record<string, unknown>> }]
      >
    )[0]?.[0];
    expect(draft?.text).toContain("@agent:claude");
    expect(draft?.text).toContain("@role:scout");
    expect(draft?.text).toContain("audit auth");
    expect(draft?.collabTargets).toHaveLength(2);
    expect(draft?.collabTargets?.[0]).toMatchObject({
      provider: "claude",
      permission_policy: "read_only",
      task_packet: expect.objectContaining({ goal: "audit auth" }),
    });
    expect(draft?.collabTargets?.[1]).toMatchObject({
      role_id: "scout",
      permission_policy: "read_only",
    });
    expect(container.querySelectorAll("[data-extension-kind]")).toHaveLength(0);
  });

  it("dispatches collab_run_spawn from the App composer instead of message_submit", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    (
      client.http as unknown as {
        listCollabRoles: ReturnType<typeof vi.fn>;
      }
    ).listCollabRoles = vi.fn(async () => [scoutRole]);
    seedThread(client, {}, { turns: [] });
    renderApp(client);
    await openThread("Auth refactor");

    const composer = screen.getByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@agent:claude");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await user.click(
      within(list).getByRole("option", { name: /@agent:claude/ }),
    );
    await user.keyboard(" audit auth{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "collab_run_spawn")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")).toHaveLength(0);
    expect(dispatched(client, "collab_run_spawn")[0]).toMatchObject({
      method: "collab_run_spawn",
      thread_id: "thread-1",
      trigger_source: "user_mention",
      targets: [
        expect.objectContaining({
          provider: "claude",
          permission_policy: "read_only",
        }),
      ],
    });
  });

  it("reports a rejected collab_run_spawn instead of swallowing it", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    (
      client.http as unknown as {
        listCollabRoles: ReturnType<typeof vi.fn>;
      }
    ).listCollabRoles = vi.fn(async () => [scoutRole]);
    seedThread(client, {}, { turns: [] });
    renderApp(client);
    await openThread("Auth refactor");
    client.failMethod = "collab_run_spawn";
    client.failMessage = "collab host refused";

    const composer = screen.getByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@agent:claude");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await user.click(
      within(list).getByRole("option", { name: /@agent:claude/ }),
    );
    await user.keyboard(" audit auth{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "collab_run_spawn")).toHaveLength(1),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "collab host refused",
    );
  });

  it("steers, cancels, follows up and retries a run from CollabRunPanel", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onLoadHistory = vi.fn(async () => ({ items: [] }));
    const running = collabRun({
      status: "running",
      finished_at: null,
      item_count: 2,
      last_sequence: 2,
    });
    const { container, rerender } = render(
      <CollabRunPanel
        threadId="thread-1"
        runId="run-1"
        run={running}
        items={[collabItem(1, { text: "Reading auth files" })]}
        approvals={[]}
        roles={[scoutRole]}
        onCommand={onCommand}
        onLoadHistory={onLoadHistory}
      />,
    );
    await waitFor(() =>
      expect(onLoadHistory).toHaveBeenCalledWith("thread-1", "run-1"),
    );
    expect(screen.getByText("Reading auth files")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Task Packet" }));
    expect(
      screen.getByText("Review the auth flow for regressions"),
    ).toBeVisible();
    expect(container.querySelector('[data-primary-scroll="true"]')).toBeNull();
    await user.type(
      screen.getByLabelText("Steer collaborative run"),
      "focus on tests",
    );
    await user.click(screen.getByRole("button", { name: "Send steer" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "collab_run_steer",
          thread_id: "thread-1",
          run_id: "run-1",
          text: "focus on tests",
        }),
      ),
    );
    await user.click(
      screen.getByRole("button", { name: "Cancel collaborative run" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({ method: "collab_run_cancel" }),
      ),
    );

    const completed = collabRun({
      status: "completed",
      item_count: 2,
      last_sequence: 2,
    });
    rerender(
      <CollabRunPanel
        threadId="thread-1"
        runId="run-1"
        run={completed}
        items={[collabItem(1), collabItem(2, { text: "Final answer" })]}
        approvals={[]}
        roles={[scoutRole]}
        onCommand={onCommand}
      />,
    );
    await user.type(
      screen.getByLabelText("Follow up with collaborative run"),
      "verify the fix",
    );
    await user.click(screen.getByRole("button", { name: "Send follow-up" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "collab_run_followup",
          text: "verify the fix",
        }),
      ),
    );

    const failed = collabRun({
      status: "failed",
      finished_at: 1_700_000_200_000,
    });
    rerender(
      <CollabRunPanel
        threadId="thread-1"
        runId="run-1"
        run={failed}
        items={[collabItem(1), collabItem(2)]}
        approvals={[]}
        roles={[scoutRole]}
        onCommand={onCommand}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({ method: "collab_run_retry" }),
      ),
    );
    await user.click(screen.getByRole("button", { name: "Switch agent" }));
    await user.click(screen.getByRole("button", { name: /Scout/ }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "collab_run_retry",
          provider: "claude",
          model: "claude-model",
          reasoning_effort: "high",
        }),
      ),
    );
  });

  it("loads and merges an isolated worktree diff in the collab diff tab", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const getCollabRunDiff = vi.fn(async () => ({
      files: [{ path: "src/auth/fix.ts", additions: 2, deletions: 1 }],
      patches: [
        {
          path: "src/auth/fix.ts",
          patch: "@@ -1 +1 @@\n-old\n+new",
        },
      ],
      has_more: false,
    }));
    const { container } = render(
      <CollabDiffPanel
        threadId="thread-1"
        runId="run-1"
        title="Review auth flow"
        client={{ http: { getCollabRunDiff } }}
        onCommand={onCommand}
      />,
    );
    expect(
      await screen.findByText("src/auth/fix.ts", { selector: "span" }),
    ).toBeVisible();
    expect(screen.getByText(/\+new/)).toBeVisible();
    expect(getCollabRunDiff).toHaveBeenCalledWith("thread-1", "run-1");
    expect(container.querySelector('[data-primary-scroll="true"]')).toBeNull();
    await user.click(
      screen.getByRole("button", { name: "Confirm & Merge (with Checkpoint)" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "collab_worktree_merge",
          thread_id: "thread-1",
          run_id: "run-1",
        }),
      ),
    );
    await user.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({ method: "collab_worktree_discard" }),
      ),
    );
  });

  it("merges collab runs into SessionContextPanel with slots and plugin commands", async () => {
    const user = userEvent.setup();
    const onOpenCollabRun = vi.fn();
    const onPluginCommand = vi.fn();
    const collabCommand: ActivePluginCommand = {
      plugin: {
        qualified_key: "braid.collaboration",
      } as ActivePluginCommand["plugin"],
      command: {
        id: "collaboration.open_roles",
        title: "Collaboration roles...",
        surfaces: ["thread_actions", "session_context"],
      },
    };
    render(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        collabRuns={[
          collabRun({
            run_id: "run-1",
            title: "Review auth flow",
            status: "running",
            finished_at: null,
          }),
        ]}
        collabPolicy={{
          max_concurrency: 4,
          auto_merge_if_clean: false,
          review_rounds_used: 0,
          review_rounds_limit: 2,
        }}
        onOpenCollabRun={onOpenCollabRun}
        pluginCommands={[collabCommand]}
        onPluginCommand={onPluginCommand}
      />,
    );
    expect(screen.getByText("Subagents")).toBeVisible();
    expect(
      screen.getByTestId("session-context-collab-slots"),
    ).toHaveTextContent("1/4");
    await user.click(
      screen.getByRole("button", { name: "Collaboration roles..." }),
    );
    expect(onPluginCommand).toHaveBeenCalledWith(collabCommand);
    await user.click(screen.getByRole("button", { name: /Review auth flow/ }));
    expect(onOpenCollabRun).toHaveBeenCalledWith("run-1", "Review auth flow");
  });

  it("offers plugin commands for an ordinary thread with no child runs", async () => {
    const user = userEvent.setup();
    const onPluginCommand = vi.fn();
    const collabCommand: ActivePluginCommand = {
      plugin: {
        qualified_key: "braid.collaboration",
      } as ActivePluginCommand["plugin"],
      command: {
        id: "collaboration.open_roles",
        title: "Collaboration roles...",
        surfaces: ["thread_actions", "session_context"],
      },
    };
    render(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        collabRuns={[]}
        pluginCommands={[collabCommand]}
        onPluginCommand={onPluginCommand}
      />,
    );
    expect(screen.queryByText("Subagents")).toBeNull();
    expect(screen.queryByText("No subagents")).toBeNull();
    expect(screen.getByText("Plugin actions")).toBeVisible();
    await user.click(
      screen.getByRole("button", { name: "Collaboration roles..." }),
    );
    expect(onPluginCommand).toHaveBeenCalledWith(collabCommand);
  });

  it("renders collaboration commands from pluginCommands in the top-bar overflow menu", async () => {
    const user = userEvent.setup();
    const onPluginThreadAction = vi.fn();
    const collabCommand: ActivePluginCommand = {
      plugin: {
        qualified_key: "braid.collaboration",
      } as ActivePluginCommand["plugin"],
      command: {
        id: "collaboration.open_roles",
        title: "Collaboration roles...",
        surfaces: ["thread_actions"],
      },
    };
    render(
      <ThreadWorkspace
        thread={composerThread()}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={vi.fn()}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        pluginThreadActionCommands={[collabCommand]}
        onPluginThreadAction={onPluginThreadAction}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Thread actions" }));
    const item = await screen.findByRole("menuitem", {
      name: "Collaboration roles...",
    });
    await user.click(item);
    expect(onPluginThreadAction).toHaveBeenCalledWith(
      "braid.collaboration",
      "collaboration.open_roles",
    );
  });

  it("deduplicates collab tabs by deterministic id", () => {
    const id = collabTabId("thread-1", "run-1");
    const first = upsertTab(
      { tabs: [], activeTabId: null },
      {
        id,
        kind: "collab",
        threadId: "thread-1",
        runId: "run-1",
        title: "Review auth flow",
      },
    );
    const second = upsertTab(first, {
      id,
      kind: "collab",
      threadId: "thread-1",
      runId: "run-1",
      title: "Updated title",
    });
    expect(second.tabs).toHaveLength(1);
    expect(second.tabs[0]?.title).toBe("Updated title");
  });
});
