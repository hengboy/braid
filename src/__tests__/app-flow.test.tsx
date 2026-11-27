import { type BraidStoreApi, createBraidStore } from "@braid/client-runtime";
import type {
  Approval,
  EventEnvelope,
  HostDescriptor,
  Project,
  ProviderSummary,
  Thread,
  ThreadSubscribeResult,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";

/** Derive the exact client type App expects without importing a brand name. */
type AppClient = Parameters<typeof App>[0]["client"];
type AnyRecord = Record<string, unknown>;

const HOST_ID = "local-host";

function asRecord(value: unknown): AnyRecord | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as AnyRecord)
    : null;
}

function providerSummary(providerId: string): ProviderSummary {
  return {
    provider_id: providerId,
    display_name: providerId,
    version: null,
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
    },
    models: [
      {
        model_id: `${providerId}-model-1`,
        display_name: `${providerId} model`,
        reasoning_efforts: ["low", "medium", "high"],
        default_reasoning_effort: "medium",
      },
    ],
  };
}

function hostDescriptor(): HostDescriptor {
  return {
    host_id: HOST_ID,
    display_name: "Local Host",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: 1,
    available_providers: [providerSummary("codex"), providerSummary("claude")],
    capabilities: {
      supports_pty: false,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: false,
      supports_attachments: false,
      max_attachment_bytes: 0,
      supports_sdk_bridge: false,
    },
  };
}

function project(): Project {
  return {
    project_id: "proj-1",
    name: "braid",
    root_path: "/work/braid",
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Auth refactor",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function turn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "running",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: "medium",
    user_message: { text: "hello", attachments: [] },
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: null,
    ...overrides,
  };
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval_id: "approval-1",
    thread_id: "thread-1",
    turn_id: "turn-1",
    kind: "tool_approval",
    status: "pending",
    request: {
      tool_name: "shell",
      command: "rm -rf /tmp/demo",
      payload: null,
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
    ...overrides,
  };
}

type FakeClient = {
  hostId: string;
  store: BraidStoreApi;
  submit: ReturnType<typeof vi.fn>;
  subscribeThread: ReturnType<typeof vi.fn>;
  reconnect: ReturnType<typeof vi.fn>;
  emit: (envelope: EventEnvelope) => void;
  onEvent?: (listener: (envelope: EventEnvelope) => void) => () => void;
  http: {
    health: ReturnType<typeof vi.fn>;
    listProjects: ReturnType<typeof vi.fn>;
    createProject: ReturnType<typeof vi.fn>;
    listThreads: ReturnType<typeof vi.fn>;
    listTurns: ReturnType<typeof vi.fn>;
    getBlob: ReturnType<typeof vi.fn>;
    pair: ReturnType<typeof vi.fn>;
  };
};

/** Protocol-shaped fake: a real Zustand store plus recorded RPC/HTTP calls. */
function createFakeClient(): FakeClient {
  const store = createBraidStore();
  const listeners = new Set<(envelope: EventEnvelope) => void>();

  const submit = vi.fn(async (command: unknown) => {
    const record = asRecord(command);
    if (record?.method === "thread_create") {
      const created = thread({
        project_id: String(record.project_id ?? "proj-1"),
        title: String(record.title ?? "Auth refactor"),
        provider: String(record.provider ?? "codex"),
        model: String(record.model ?? "codex-model-1"),
      });
      store.applyEvent(HOST_ID, {
        seq: 10,
        stream_id: HOST_ID,
        event: { type: "thread_created", thread: created },
      });
    }
    if (record?.method === "approval_respond") {
      store.applyEvent(HOST_ID, {
        seq: 11,
        stream_id: HOST_ID,
        event: {
          type: "approval_resolved",
          approval: approval({
            status: "approved",
            decision: {
              outcome: "approved",
              modified_input: null,
              answer: null,
            },
          }),
        },
      });
    }
    return {
      command_id: record?.command_id ?? "cmd-1",
      status: "accepted",
      data: null,
      error: null,
    };
  });

  return {
    hostId: HOST_ID,
    store,
    submit,
    subscribeThread: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    emit: (envelope) => {
      for (const listener of listeners) {
        listener(envelope);
      }
    },
    onEvent: (listener: (envelope: EventEnvelope) => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    http: {
      health: vi.fn(async () => ({
        status: "ok",
        version: "0.1.0",
        protocol_version: 1,
        host_id: HOST_ID,
      })),
      listProjects: vi.fn(async () => [] as Project[]),
      createProject: vi.fn(async () => project()),
      listThreads: vi.fn(async () => [] as Thread[]),
      listTurns: vi.fn(async () => [] as Turn[]),
      getBlob: vi.fn(async () => new Blob(["spilled blob content here"])),
      pair: vi.fn(async () => ({
        token: "super-secret-token",
        token_id: "tok-1",
        device_name: "browser",
      })),
    },
  };
}

function seedThread(
  client: FakeClient,
  overrides: Partial<Thread> = {},
  extra: {
    turns?: Turn[];
    queued?: Turn[];
    approvals?: Approval[];
    hot?: TurnHotSnapshot | null;
  } = {},
): Thread {
  const seeded = thread(overrides);
  client.store.applySnapshot(client.hostId, seeded.thread_id, {
    thread: seeded,
    turns: extra.turns ?? [],
    queued_turns: extra.queued ?? [],
    approvals: extra.approvals ?? [],
    action_approvals: [],
    attachments: [],
    committed_seq: 1,
    hot: extra.hot ?? null,
  });
  return seeded;
}

function dispatched(client: FakeClient, method: string): AnyRecord[] {
  return client.submit.mock.calls
    .map(([command]) => asRecord(command))
    .filter((record): record is AnyRecord => record?.method === method);
}

function renderApp(client: FakeClient) {
  return render(
    <AppProviders>
      <App client={client as unknown as AppClient} />
    </AppProviders>,
  );
}

function persistedTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    ...turn(),
    status: "completed",
    started_at: 1,
    finished_at: 2,
    assistant_message: "Three modules were refactored with rollback support.",
    reasoning_summary:
      "Chose the reversible design after comparing two options.",
    tool_calls: [],
    assistant_blob_sha256: null,
    ...overrides,
  };
}

function hotSnapshot(
  overrides: Partial<TurnHotSnapshot> = {},
): TurnHotSnapshot {
  return {
    turn_id: "turn-1",
    delta_seq: 1,
    base_seq: 0,
    text: "",
    reasoning: "",
    active_tools: [],
    approx_bytes: 0,
    overflow_blob_sha256: null,
    overflow_truncated: false,
    ...overrides,
  };
}

function snapshotFor(
  seeded: Thread,
  extra: {
    turns?: Turn[];
    hot?: TurnHotSnapshot | null;
    committedSeq?: number;
  } = {},
): ThreadSubscribeResult {
  return {
    thread: seeded,
    turns: extra.turns ?? [],
    queued_turns: [],
    approvals: [],
    action_approvals: [],
    attachments: [],
    committed_seq: extra.committedSeq ?? 2,
    hot: extra.hot ?? null,
  };
}

/** Locates the follow-up behavior toggle without depending on its UI primitive. */
function findFollowUpToggle(name: RegExp): HTMLElement | null {
  return (
    screen.queryByRole("button", { name }) ??
    screen.queryByRole("checkbox", { name }) ??
    screen.queryByLabelText(name) ??
    null
  );
}

describe("Braid workbench app flow", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("renders_host_providers_and_status", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    expect(await screen.findByText("Ready")).toBeInTheDocument();
    expect(screen.getAllByText("codex").length).toBeGreaterThan(0);
    expect(screen.getAllByText("claude").length).toBeGreaterThan(0);
  });

  it("renders the three resizable panes with the thread list separated from the workspace", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client);

    renderApp(client);

    expect(
      await screen.findByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("complementary", { name: /threads/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("region", { name: /thread workspace/i }),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("separator").length).toBeGreaterThanOrEqual(2);
  });

  it("creates_project_and_thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    await user.type(screen.getByLabelText("Project name"), "braid");
    await user.type(screen.getByLabelText("Root path"), "/work/braid");
    await user.click(screen.getByRole("button", { name: "Create Project" }));

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith({
        name: "braid",
        root_path: "/work/braid",
        default_branch: "main",
      }),
    );

    await user.click(await screen.findByRole("button", { name: "New Thread" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(
      await screen.findByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
  });

  it("composer_selects_provider_model_effort_and_keeps_modes_orthogonal", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client);

    renderApp(client);

    const choose = async (triggerLabel: string, optionName: string) => {
      screen.getByLabelText(triggerLabel).focus();
      await user.keyboard("{Enter}");
      await user.click(await screen.findByRole("option", { name: optionName }));
    };

    await choose("Provider", "claude");
    await choose("Model", "claude model");
    await choose("Reasoning", "high");
    await user.click(screen.getByLabelText("Plan mode"));
    await user.click(screen.getByLabelText("Full access"));
    await user.type(
      screen.getByPlaceholderText("Message the agent"),
      "explain the change",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        provider: "claude",
        model: "claude-model-1",
        reasoning_effort: "high",
        interaction_mode: "plan",
        permission_mode: "full_access",
      }),
    );
  });

  it("running_turn_steers_by_default_and_queue_shortcut_inverts", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });

    renderApp(client);

    const steer = await screen.findByRole("button", { name: "Steer" });
    await user.type(
      screen.getByPlaceholderText("Message the agent"),
      "first follow up",
    );
    await user.click(steer);
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "steer_active",
        delivery_intent: "auto",
      }),
    );

    const composer = screen.getByPlaceholderText("Message the agent");
    await user.type(composer, "second follow up");
    fireEvent.keyDown(composer, { key: "Enter", ctrlKey: true });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );
  });

  it("approval_card_resolves_once", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      { approvals: [approval()] },
    );

    renderApp(client);

    expect(await screen.findByText("rm -rf /tmp/demo")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({ outcome: "approved" }),
      }),
    );
    await waitFor(() =>
      expect(screen.queryByText("rm -rf /tmp/demo")).not.toBeInTheDocument(),
    );
  });

  it("queue_held_and_interrupted_and_auth_alerts_render", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-queue", title: "Queued work", queue_held: true },
      {
        queued: [
          turn({
            thread_id: "thread-queue",
            turn_id: "q1",
            status: "queued",
            user_message: { text: "one", attachments: [] },
          }),
          turn({
            thread_id: "thread-queue",
            turn_id: "q2",
            status: "queued",
            user_message: { text: "two", attachments: [] },
          }),
        ],
      },
    );
    seedThread(client, {
      thread_id: "thread-stopped",
      title: "Stopped work",
      status: "interrupted",
    });
    seedThread(client, {
      thread_id: "thread-auth",
      title: "Auth work",
      status: "auth_required",
    });

    renderApp(client);

    expect(await screen.findByText("Queued")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Cancel" })).toHaveLength(2);
    expect(
      screen.getByRole("button", { name: "Resume queue" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Interrupted")).toBeInTheDocument();
    expect(screen.getByText("Authentication required")).toBeInTheDocument();
  });

  it("expands_spilled_blob_output", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const sha = "a".repeat(64);
    const tool: ToolCallProgress = {
      tool_call_id: "tool-1",
      name: "shell",
      status: "completed",
      output_preview: "long output truncated...",
      blob_sha256: sha,
    };
    const hot: TurnHotSnapshot = {
      turn_id: "turn-1",
      delta_seq: 1,
      base_seq: 0,
      text: "running command",
      reasoning: "",
      active_tools: [tool],
      approx_bytes: 100,
      overflow_blob_sha256: null,
      overflow_truncated: false,
    };
    seedThread(client, { status: "working" }, { turns: [turn()], hot });

    renderApp(client);

    await user.click(
      await screen.findByRole("button", { name: "Expand output" }),
    );
    await waitFor(() => expect(client.http.getBlob).toHaveBeenCalledWith(sha));
    expect(
      await screen.findByText("spilled blob content here"),
    ).toBeInTheDocument();
  });

  it("pair_dialog_pairs_on_web", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();

    renderApp(client);

    await user.type(await screen.findByLabelText("Pairing code"), "ABCD-EFGH");
    await user.click(screen.getByRole("button", { name: "Pair" }));

    await waitFor(() =>
      expect(client.http.pair).toHaveBeenCalledWith(
        expect.objectContaining({ pairing_code: "ABCD-EFGH" }),
      ),
    );
    const stored = Array.from({ length: localStorage.length }, (_, index) =>
      localStorage.getItem(localStorage.key(index) ?? ""),
    );
    expect(stored.some((value) => value?.includes("super-secret-token"))).toBe(
      false,
    );
  });

  it("loads projects and selected project threads without invalidating on streamed deltas", async () => {
    const client = createFakeClient();
    const projectA = project();
    const projectB: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alpha = thread({
      thread_id: "thread-alpha",
      project_id: "proj-1",
      title: "Alpha thread",
    });
    const beta = thread({
      thread_id: "thread-beta",
      project_id: "proj-2",
      title: "Beta thread",
    });
    client.http.listProjects.mockResolvedValue([projectA, projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    await waitFor(() => expect(client.http.listProjects).toHaveBeenCalled());
    await waitFor(() =>
      expect(client.http.listThreads).toHaveBeenCalledWith("proj-1"),
    );
    expect(
      await screen.findByRole("button", { name: "Alpha thread" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Beta thread" }),
    ).not.toBeInTheDocument();

    const projectFetches = client.http.listProjects.mock.calls.length;
    const threadFetches = client.http.listThreads.mock.calls.length;
    act(() => {
      client.emit({
        seq: 5,
        stream_id: "thread:thread-alpha",
        event: {
          type: "text_delta",
          thread_id: "thread-alpha",
          turn_id: "turn-1",
          delta_seq: 1,
          text: "streamed delta",
        },
      });
    });
    expect(await screen.findByText("streamed delta")).toBeInTheDocument();
    expect(client.http.listProjects).toHaveBeenCalledTimes(projectFetches);
    expect(client.http.listThreads).toHaveBeenCalledTimes(threadFetches);
  });

  it("hydrates a persisted historical turn from the subscribe snapshot", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(client, {
      thread_id: "thread-history",
      title: "History",
      status: "idle",
    });
    const toolSha = "b".repeat(64);
    const overflowSha = "c".repeat(64);
    const historical = persistedTurn({
      thread_id: "thread-history",
      turn_id: "turn-history",
      user_message: { text: "what changed?", attachments: [] },
      tool_calls: [
        {
          tool_call_id: "tool-preview",
          name: "read_file",
          status: "completed",
          output_preview: "first lines of the file",
          blob_sha256: null,
        },
        {
          tool_call_id: "tool-blob",
          name: "shell",
          status: "completed",
          output_preview: "truncated tool output",
          blob_sha256: toolSha,
        },
      ],
      assistant_blob_sha256: overflowSha,
    });
    client.subscribeThread.mockResolvedValue(
      snapshotFor(seeded, {
        turns: [historical],
        committedSeq: 3,
        hot: hotSnapshot({ turn_id: "turn-history" }),
      }),
    );

    renderApp(client);

    expect(
      await screen.findByText(
        "Three modules were refactored with rollback support.",
      ),
    ).toBeInTheDocument();
    const reasoning = screen.getByText(
      "Chose the reversible design after comparing two options.",
    );
    expect(reasoning.closest("details")).not.toBeNull();
    expect(screen.getByText("first lines of the file")).toBeInTheDocument();

    for (const button of screen
      .getAllByRole("button")
      .filter((candidate) =>
        /expand output|full output|overflow/i.test(candidate.textContent ?? ""),
      )) {
      await user.click(button);
    }
    await waitFor(() => {
      expect(client.http.getBlob).toHaveBeenCalledWith(toolSha);
      expect(client.http.getBlob).toHaveBeenCalledWith(overflowSha);
    });
  });

  it("keeps persisted assistant text across re-render and thread switches", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-a", title: "Alpha", status: "idle" },
      {
        turns: [
          persistedTurn({
            thread_id: "thread-a",
            turn_id: "turn-a",
            assistant_message: "Durable reply text survives reload.",
          }),
        ],
      },
    );
    seedThread(client, {
      thread_id: "thread-b",
      title: "Beta",
      status: "idle",
    });

    const mounted = renderApp(client);
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();

    mounted.unmount();
    renderApp(client);
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Beta" }));
    expect(
      screen.queryByText("Durable reply text survives reload."),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Alpha" }));
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();
  });

  it("leaves the other mode dimension unchanged when one is toggled", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "idle" });

    renderApp(client);

    await user.click(screen.getByLabelText("Plan mode"));
    await user.type(
      screen.getByPlaceholderText("Message the agent"),
      "first message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        interaction_mode: "plan",
        permission_mode: "supervised",
      }),
    );

    await user.click(screen.getByLabelText("Plan mode"));
    await user.click(screen.getByLabelText("Full access"));
    await user.type(
      screen.getByPlaceholderText("Message the agent"),
      "second message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "full_access",
      }),
    );
  });

  it("defaults follow-up behavior to steer", () => {
    const client = createFakeClient();
    expect(client.store.getState().followUpBehavior).toBe("steer");
  });

  it("toggling follow-up to queue dispatches queued follow-ups and persists it", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });

    renderApp(client);

    const toggle = findFollowUpToggle(/queue/i);
    expect(toggle).not.toBeNull();
    await user.click(toggle as HTMLElement);
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).toEqual(expect.objectContaining({ followUpBehavior: "queue" }));

    const composer = screen.getByPlaceholderText("Message the agent");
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

    renderApp(client);

    const composer = screen.getByPlaceholderText("Message the agent");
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

    renderApp(client);

    await user.click(screen.getByRole("button", { name: "Cancel" }));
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
});
