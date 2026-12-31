import type {
  Activity,
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AnyRecord } from "./support/app-flow-harness";
import {
  chooseLabelledOption,
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  hostDescriptor,
  openThread,
  persistedTurn,
  project,
  RESULT_DTO_METHODS,
  renderApp,
  seedThread,
  thread,
  turn,
  workspaceFixture,
} from "./support/app-flow-harness";

describe("Braid workbench app flow — part 4", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("removed follow-up toggle leaves running submissions queued", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    // No Queue/Steer toggle remains; the send slot is the stop control.
    expect(
      screen.queryByRole("button", { name: /^(queue|steer)$/i }),
    ).toBeNull();
    expect(screen.getByRole("button", { name: "Stop" })).toBeVisible();

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "queue this follow up");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );
  });

  it("falls back to queue_after_active when active steering is unsupported", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture provider missing");
    }
    codex.capabilities.supports_active_steering = false;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(
      client,
      { status: "working", provider: "codex" },
      { turns: [turn({ provider: "codex" })] },
    );
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "fallback submission");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );
  });

  it("exposes plain cancel and stop-and-hold-queue cancel", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(1),
    );
    expect(dispatched(client, "turn_cancel")[0]).toEqual(
      expect.objectContaining({ hold_queue: false }),
    );

    await user.click(
      screen.getByRole("button", { name: /stop\s*&\s*hold queue/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(2),
    );
    expect(dispatched(client, "turn_cancel")[1]).toEqual(
      expect.objectContaining({ hold_queue: true }),
    );
  });

  it("shows an interrupted notice after the primary stop and clears it on the next send", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(
      client,
      { status: "working" },
      { turns: [turn()] },
    );
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(1),
    );
    // The notice is an outcome, not a running status: the cancelled turn's
    // snapshot has to land first.
    expect(screen.queryByText("Run interrupted")).not.toBeInTheDocument();

    act(() => {
      client.store.applySnapshot(client.hostId, seeded.thread_id, {
        thread: thread({ status: "idle" }),
        turns: [turn({ status: "cancelled" })],
        queued_turns: [],
        approvals: [],
        action_approvals: [],
        attachments: [],
        subagents: [],
        background_tasks: [],
        activities: [],
        agent_team_workers: [],
        agent_team_playbook_runs: [],
        thread_artifacts: [],
        replay_truncated: false,
        turns_truncated: false,
        committed_seq: 2,
        hot: null,
      });
    });

    expect(await screen.findByText("Run interrupted")).toBeInTheDocument();
    expect(screen.getByText("Stopped by user")).toBeInTheDocument();

    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "carry on",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    await waitFor(() =>
      expect(screen.queryByText("Run interrupted")).not.toBeInTheDocument(),
    );
  });

  it("clears the interrupted notice when the queue starts the next turn", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(
      client,
      { status: "working" },
      { turns: [turn()] },
    );
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(1),
    );

    act(() => {
      client.store.applySnapshot(client.hostId, seeded.thread_id, {
        thread: thread({ status: "idle" }),
        turns: [turn({ status: "cancelled" })],
        queued_turns: [],
        approvals: [],
        action_approvals: [],
        attachments: [],
        subagents: [],
        background_tasks: [],
        activities: [],
        agent_team_workers: [],
        agent_team_playbook_runs: [],
        thread_artifacts: [],
        replay_truncated: false,
        turns_truncated: false,
        committed_seq: 2,
        hot: null,
      });
    });
    expect(await screen.findByText("Run interrupted")).toBeInTheDocument();

    // The host dispatches the queued follow-up the moment the cancelled turn
    // ends; the stale notice must not describe a conversation that runs again.
    act(() => {
      client.store.applySnapshot(client.hostId, seeded.thread_id, {
        thread: thread({ status: "working" }),
        turns: [
          turn({ status: "cancelled" }),
          turn({ turn_id: "turn-2", status: "running" }),
        ],
        queued_turns: [],
        approvals: [],
        action_approvals: [],
        attachments: [],
        subagents: [],
        background_tasks: [],
        activities: [],
        agent_team_workers: [],
        agent_team_playbook_runs: [],
        thread_artifacts: [],
        replay_truncated: false,
        turns_truncated: false,
        committed_seq: 3,
        hot: null,
      });
    });

    await waitFor(() =>
      expect(screen.queryByText("Run interrupted")).not.toBeInTheDocument(),
    );
    // The cleared notice comes from the new running turn, not from an empty
    // workspace: the merged control is the stop control again.
    expect(screen.getByRole("button", { name: "Stop" })).toBeVisible();
  });

  it("never attributes a stop to the thread the reader switched to", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    seedThread(client, {
      thread_id: "thread-2",
      title: "Other thread",
      status: "idle",
    });
    client.http.listThreads.mockResolvedValue([
      thread({ status: "working" }),
      thread({ thread_id: "thread-2", title: "Other thread", status: "idle" }),
    ]);

    renderApp(client);

    await openThread("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(1),
    );

    // The stopped turn's thread is left before its outcome arrives, so the
    // idle thread that takes its place must not inherit the notice.
    await openThread("Other thread");
    expect(screen.queryByText("Run interrupted")).not.toBeInTheDocument();
    expect(screen.queryByText("Stopped by user")).not.toBeInTheDocument();
  });

  it("reconnects after pairing without persisting a token", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();

    renderApp(client);

    await user.type(await screen.findByLabelText("Pairing code"), "ABCD-EFGH");
    await user.click(screen.getByRole("button", { name: "Pair" }));
    await waitFor(() => expect(client.reconnect).toHaveBeenCalledTimes(1));

    const stored = Array.from({ length: localStorage.length }, (_, index) =>
      localStorage.getItem(localStorage.key(index) ?? ""),
    );
    expect(stored.some((value) => value?.includes("super-secret-token"))).toBe(
      false,
    );
  });

  it("gates Agent Team queries until web pairing completes and fills the @ menu", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    let paired = false;
    const agent: AgentTeamAgentProfile = {
      agent_id: "scout",
      display_name: "Scout",
      builtin: true,
      provider: "opencode",
      model: "deepseek-v4.1-flash",
      reasoning_effort: "high",
      permission_policy: "read_only",
      prefer_heterogeneous: false,
      system_prompt: "Inspect the codebase.",
      updated_at: 1,
      can_delegate: false,
      max_child_depth: 0,
    };
    const playbook: AgentTeamPlaybookDefinition = {
      playbook_id: "feature-flow",
      display_name: "Feature Flow",
      description: "Scout, confirm plan, implement and review.",
      builtin: true,
      stages: [],
    };
    const listAgentTeamAgents = vi.fn(async () => {
      if (!paired) {
        throw new Error("401 Unauthorized");
      }
      return [agent];
    });
    const listAgentTeamPlaybooks = vi.fn(async () => {
      if (!paired) {
        throw new Error("401 Unauthorized");
      }
      return [playbook];
    });
    Object.assign(client.http, {
      listAgentTeamAgents,
      listAgentTeamPlaybooks,
    });
    client.http.pair.mockImplementation(async () => {
      paired = true;
      return {
        token: "super-secret-token",
        token_id: "tok-1",
        device_name: "browser",
      };
    });
    client.reconnect.mockImplementation(async () => {
      client.store.setHostDescriptor(client.hostId, hostDescriptor());
    });

    renderApp(client);

    await screen.findByLabelText("Pairing code");
    expect(listAgentTeamAgents).not.toHaveBeenCalled();
    expect(listAgentTeamPlaybooks).not.toHaveBeenCalled();

    await user.type(screen.getByLabelText("Pairing code"), "ABCD-EFGH");
    await user.click(screen.getByRole("button", { name: "Pair" }));
    await waitFor(() => expect(client.reconnect).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(listAgentTeamAgents).toHaveBeenCalled());
    await waitFor(() => expect(listAgentTeamPlaybooks).toHaveBeenCalled());

    const composer = await screen.findByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@");
    const menu = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const teamAgents = await within(menu).findByRole("group", {
      name: "Team Agents",
    });
    expect(
      within(teamAgents).getByRole("option", { name: /@scout/ }),
    ).toBeInTheDocument();
  });

  it("result DTO methods return bare payloads without a receipt envelope", async () => {
    const client = createFakeClient();
    for (const method of RESULT_DTO_METHODS) {
      const result = await (
        client.submit as (command: AnyRecord) => Promise<AnyRecord>
      )({ method, command_id: "cmd-contract" });
      expect(Object.keys(result).length).toBeGreaterThan(0);
      expect(result).not.toHaveProperty("data");
      expect(result).not.toHaveProperty("error");
    }
  });

  it("workspace badges reflect a clean without a manual reload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.http.listWorkspaces.mockImplementation(async () => {
      const state = client.store.getState().hosts[client.hostId];
      return state?.workspacesByProject["proj-1"] ?? [workspaceFixture()];
    });
    seedThread(client);

    renderApp(client);
    await openThread("Auth refactor");
    await user.click(await screen.findByTestId("session-context-changes-open"));
    const before = client.http.listWorkspaces.mock.calls.length;
    await user.click(await screen.findByRole("button", { name: /^clean$/i }));

    expect(dispatched(client, "workspace_clean")).toEqual([
      expect.objectContaining({ force: false }),
    ]);
    await waitFor(() =>
      expect(screen.getAllByText(/cleaned/i).length).toBeGreaterThan(0),
    );
    await waitFor(() =>
      expect(client.http.listWorkspaces.mock.calls.length).toBeGreaterThan(
        before,
      ),
    );
  });

  it("creating a worktree thread refreshes its branch badge without a reload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const createdWorkspace = workspaceFixture({
      workspace_id: "ws-1",
      branch_name: "braid/fresh-thread",
      kind: "worktree",
      status: "active",
    });
    // Empty projection on first load; after thread creation the host already
    // owns the new worktree row. Keyed on call count, so no timer is involved.
    client.http.listWorkspaces.mockImplementation(async () =>
      client.http.listWorkspaces.mock.calls.length === 1
        ? []
        : [createdWorkspace],
    );
    const populated = thread({
      thread_id: "thread-populated",
      title: "Populated work",
    });
    seedThread(client, populated, {
      turns: [persistedTurn({ thread_id: "thread-populated" })],
    });
    client.http.listThreads.mockResolvedValue([populated]);

    renderApp(client);

    await waitFor(() => expect(client.http.listWorkspaces).toHaveBeenCalled());
    const beforeCalls = client.http.listWorkspaces.mock.calls.length;
    await clickProjectNewThread(user, "braid");

    expect(dispatched(client, "thread_create")).toEqual([
      expect.objectContaining({ workspace_mode: "auto" }),
    ]);

    // The project's workspace projection must refetch after creation, with no
    // manual page reload; a populated thread detail hides the context bar.
    await waitFor(() =>
      expect(client.http.listWorkspaces.mock.calls.length).toBeGreaterThan(
        beforeCalls,
      ),
    );
    await openThread("Populated work");
    expect(screen.queryByLabelText("Branch")).not.toBeInTheDocument();
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    // The approved sidebar card shows the resolved workspace branch itself.
    expect(
      within(sidebar).getAllByText("braid/fresh-thread").length,
    ).toBeGreaterThan(0);
  });

  it("uploaded attachments appear immediately without refetching threads", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const capabilities = hostDescriptor();
    capabilities.capabilities.supports_attachments = true;
    capabilities.capabilities.max_attachment_bytes = 1_000_000;
    client.store.setHostDescriptor(client.hostId, capabilities);
    seedThread(
      client,
      { title: "Attachments" },
      {
        turns: [
          turn({
            status: "completed",
            user_message: { text: "look at this", attachments: ["att-1"] },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Attachments" }),
    ]);

    renderApp(client);
    await openThread("Attachments");
    expect(await screen.findByText("look at this")).toBeInTheDocument();
    const before = client.http.listThreads.mock.calls.length;

    await user.upload(
      screen.getByLabelText("Attach file to message"),
      new File(["body"], "notes.txt", { type: "text/plain" }),
    );
    expect(client.http.uploadAttachment).toHaveBeenCalledWith(
      "thread-1",
      expect.any(File),
    );
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    await waitFor(() =>
      expect(within(timeline).getByTitle("notes.txt")).toBeInTheDocument(),
    );
    expect(screen.queryByText(/Enter to send/i)).not.toBeInTheDocument();
    expect(client.http.listThreads).toHaveBeenCalledTimes(before);
  });

  it("pasted attachments upload from a threadless draft into the thread it creates", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const capabilities = hostDescriptor();
    capabilities.capabilities.supports_attachments = true;
    capabilities.capabilities.max_attachment_bytes = 1_000_000;
    client.store.setHostDescriptor(client.hostId, capabilities);
    client.http.listProjects.mockResolvedValue([project()]);

    renderApp(client);
    const field = await screen.findByRole("textbox", { name: "Message" });
    const file = new File(["image"], "shot.png", { type: "image/png" });
    fireEvent.paste(field, {
      clipboardData: {
        items: [{ kind: "file", getAsFile: () => file }],
        getData: () => "",
      },
    });

    await waitFor(() =>
      expect(client.http.uploadAttachment).toHaveBeenCalledWith(
        "thread-1",
        file,
      ),
    );
    expect(dispatched(client, "thread_create")).toHaveLength(1);
    expect(await screen.findByTitle("shot.png")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    await user.type(field, "see attachment");
    fireEvent.keyDown(field, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")).toHaveLength(1);
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        thread_id: "thread-1",
        message: expect.objectContaining({
          text: "see attachment",
          attachments: ["att-1"],
        }),
      }),
    );
  });

  it("checkpoint_created updates state without adding a timeline restore action", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Checkpoints" },
      {
        turns: [turn({ status: "completed", checkpoint_id: null })],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Checkpoints" }),
    ]);

    renderApp(client);
    await openThread("Checkpoints");
    expect(await screen.findByText("hello")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Restore checkpoint" }),
    ).not.toBeInTheDocument();

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "checkpoint_created",
          checkpoint: {
            checkpoint_id: "cp-20",
            thread_id: "thread-1",
            turn_id: "turn-1",
            kind: "turn",
            created_at: 20,
            skipped_files: [],
          },
        },
      });
    });

    expect(
      screen.queryByRole("button", { name: /restore/i }),
    ).not.toBeInTheDocument();
    expect(document.querySelector("[data-turn-actions]")).toBeNull();
  });

  it("timeline shows warning activities and never repeats queued turns", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Timeline" },
      {
        turns: [
          turn({
            status: "completed",
            user_message: { text: "kept turn", attachments: [] },
          }),
        ],
        queued: [
          turn({
            turn_id: "q-only",
            status: "queued",
            user_message: { text: "queued only", attachments: [] },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread({ title: "Timeline" })]);

    renderApp(client);
    await openThread("Timeline");
    expect(await screen.findByText("kept turn")).toBeInTheDocument();
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    const queue = screen.getByRole("region", { name: "Queued turns" });
    expect(within(timeline).queryByText("queued only")).not.toBeInTheDocument();
    expect(within(queue).getByText("queued only")).toBeInTheDocument();

    const activities: Activity[] = [
      {
        activity_id: "act-skip",
        thread_id: "thread-1",
        turn_id: "turn-1",
        kind: "checkpoint_skipped_files_warning",
        summary: "Skipped files were not captured",
        payload: {},
        created_at: 2,
      },
      {
        activity_id: "act-system",
        thread_id: "thread-1",
        turn_id: "turn-1",
        kind: "system",
        summary: "Checkpoint restored",
        payload: {},
        created_at: 3,
      },
    ];
    for (const [index, activity] of activities.entries()) {
      act(() => {
        client.emit({
          seq: 30 + index,
          stream_id: "thread:thread-1",
          event: { type: "activity", activity },
        });
      });
    }

    expect(
      await screen.findByText("Skipped files were not captured"),
    ).toBeInTheDocument();
    expect(screen.getByText("Checkpoint restored")).toBeInTheDocument();
    expect(within(timeline).queryByText("queued only")).not.toBeInTheDocument();
    expect(within(queue).getByText("queued only")).toBeInTheDocument();
  });

  it("keeps no follow-up mode toggle across remount", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });

    const mounted = renderApp(client);
    await openThread("Auth refactor");
    expect(await screen.findByRole("button", { name: "Stop" })).toBeVisible();
    expect(
      screen.queryByRole("button", { name: /^(queue|steer)$/i }),
    ).toBeNull();

    mounted.unmount();
    renderApp(client);
    await openThread("Auth refactor");
    expect(await screen.findByRole("button", { name: "Stop" })).toBeVisible();
    expect(
      screen.queryByRole("button", { name: /^(queue|steer)$/i }),
    ).toBeNull();
  });

  it("untitled threads show New thread and the workspace fills its height", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { title: "" }, { turns: [persistedTurn()] });
    client.http.listThreads.mockResolvedValue([thread({ title: "" })]);

    renderApp(client);
    const row = document.querySelector('[data-thread-id="thread-1"]');
    if (!(row instanceof HTMLElement)) {
      throw new Error("thread row missing");
    }
    await user.click(within(row).getByRole("button", { name: "New thread" }));
    await screen.findByRole("heading", { name: "New thread" });
    expect((await screen.findAllByText("New thread")).length).toBeGreaterThan(
      1,
    );
    expect(
      screen.getByRole("region", { name: /thread workspace/i }),
    ).toHaveClass("h-full");
  });

  it("thread creation failures render a dismissible alert", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.listProjects.mockResolvedValue([project()]);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.failMethod = "thread_create";
    client.failMessage = "host refused thread creation";

    renderApp(client);
    await clickProjectNewThread(user, "braid");

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/host refused thread creation/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("rejected thread creation renders the host's reason", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.listProjects.mockResolvedValue([project()]);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);
    client.submit.mockResolvedValueOnce({
      command_id: "cmd-rejected",
      status: "rejected",
      data: null,
      error: {
        code: "git_unavailable",
        message: "project root is not a Git repository",
        detail: null,
      },
    });
    await clickProjectNewThread(user, "braid");

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/not a git repository/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("non-Git draft disables the isolated worktree action", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: false,
    });

    renderApp(client);
    await screen.findByText("Hey, what should we build today?");
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    const picker = await screen.findByRole("dialog", {
      name: "Branch picker",
    });
    const worktree = within(picker).getByRole("menuitemcheckbox", {
      name: /isolated worktree/i,
    });
    await waitFor(() =>
      expect(worktree).toHaveAttribute("aria-disabled", "true"),
    );
    expect(worktree).toHaveTextContent(/requires git/i);
    await user.click(worktree);
    expect(worktree).toHaveAttribute("aria-checked", "false");
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("thread command failures render a dismissible alert", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    client.failMethod = "message_submit";
    client.failMessage = "host rejected the follow-up";

    renderApp(client);
    const composer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "this will fail");
    fireEvent.keyDown(composer, { key: "Enter" });

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/host rejected the follow-up/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });
});
