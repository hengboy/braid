import { type BraidStoreApi, createBraidStore } from "@braid/client-runtime";
import type {
  Approval,
  ApprovalDecision,
  AttachmentInfo,
  CheckpointRecord,
  EventEnvelope,
  HostDescriptor,
  PaginatedDiffResponse,
  Project,
  ProviderSummary,
  PtySessionInfo,
  QuickActionsResponse,
  SubagentCapabilities,
  SubagentHistoryResult,
  SubagentItem,
  SubagentRun,
  SubagentSummary,
  Thread,
  ThreadSubscribeResult,
  ToolCallProgress,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import { makeHostDescriptor } from "./host-fixtures";

/**
 * The integration suite drives the ordinary workbench against the established app-level fake
 * client shape: a real client store plus recorded RPC/HTTP calls. No component is mounted in
 * isolation and no second harness is introduced.
 */
const platformHarness = vi.hoisted(() => ({
  /** Switched to `desktop` only by the external-open case, restored afterwards. */
  mode: "web" as "desktop" | "web",
  pickDirectory: vi.fn(async (): Promise<string | null> => null),
  openInExternalEditor: vi.fn(async (): Promise<void> => undefined),
}));

vi.mock("../platform", () => ({
  get platformMode() {
    return platformHarness.mode;
  },
  getPlatform: vi.fn(async () => ({
    mode: platformHarness.mode,
    getLocalHostEndpoint: vi.fn(async () => ({
      base_url: "http://127.0.0.1:1",
      ws_url: "ws://127.0.0.1:1/ws/rpc",
    })),
    pickDirectory: platformHarness.pickDirectory,
    openInExternalEditor: platformHarness.openInExternalEditor,
    revealInFileManager: vi.fn(async () => undefined),
    windowControl: vi.fn(async () => undefined),
    updateTrayBadge: vi.fn(async () => undefined),
    updateTrayMenu: vi.fn(async () => undefined),
    onTrayAction: vi.fn(async () => () => undefined),
  })),
}));

type AppClient = Parameters<typeof App>[0]["client"];
type AnyRecord = Record<string, unknown>;

const HOST_ID = "local-host";
const THREAD_ID = "thread-detail";
const TURN_ID = "turn-detail";
const CHILD_ID = "sa-detail";
const PREVIEW_TEXT = "PREVIEW SAMPLE TEXT FROM THE WORKSPACE";
const PREVIEW_SOURCE = /work log/i;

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
      supports_agent_extensions: false,
      supports_subagent_events: true,
      supports_subagent_steer: true,
      supports_subagent_cancel: true,
      supports_child_approval: true,
      supports_session_fork: true,
      permission_modes: [],
    },
    models: [
      {
        model_id: "gpt-6-luna",
        display_name: "GPT-6-Luna",
        reasoning_efforts: ["low", "medium", "high"],
        default_reasoning_effort: "medium",
      },
    ],
  };
}

function hostDescriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: HOST_ID,
    available_providers: [providerSummary("codex")],
  });
}

function project(): Project {
  return {
    project_id: "proj-detail",
    name: "braid",
    root_path: "/work/braid",
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function workspace(): Workspace {
  return {
    workspace_id: "ws-detail",
    project_id: "proj-detail",
    kind: "main",
    status: "active",
    branch_name: "main",
    worktree_path: "/work/braid",
    base_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(): Thread {
  return {
    thread_id: THREAD_ID,
    project_id: "proj-detail",
    workspace_id: "ws-detail",
    title: "Session detail thread",
    status: "idle",
    provider: "codex",
    provider_session_id: "session-detail",
    model: "gpt-6-luna",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
  };
}

function turn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: TURN_ID,
    thread_id: THREAD_ID,
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "gpt-6-luna",
    reasoning_effort: "medium",
    user_message: { text: "do the session detail work", attachments: [] },
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1000,
    finished_at: 7000,
    assistant_message: "Session detail answer",
    reasoning_summary: null,
    assistant_blob_sha256: null,
    ...overrides,
  };
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval_id: "approval-question",
    thread_id: THREAD_ID,
    turn_id: TURN_ID,
    subagent_id: null,
    kind: "tool_approval",
    status: "pending",
    request: {
      tool_name: "shell",
      command: "rm -rf build",
      payload: null,
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
    ...overrides,
  };
}

function twoFieldQuestion(): Approval {
  return approval({
    approval_id: "approval-question",
    kind: "user_input_question",
    request: {
      tool_name: null,
      command: null,
      payload: {
        questions: [
          {
            id: "env",
            text: "Which environment should deploy?",
            required: true,
            options: [
              { id: "prod", label: "Production", value: "prod" },
              { id: "qa", label: "QA", value: "qa" },
            ],
          },
          {
            id: "why",
            text: "Explain the rollout rationale",
            required: true,
          },
        ],
      },
    },
  });
}

function tool(overrides: Partial<ToolCallProgress>): ToolCallProgress {
  return {
    tool_call_id: "call-filler",
    name: "shell",
    status: "completed",
    output_preview: null,
    blob_sha256: null,
    ...overrides,
  };
}

function toolCalls(): ToolCallProgress[] {
  const fillers = Array.from({ length: 198 }, (_, index) =>
    tool({
      tool_call_id: `call-filler-${index}`,
      name: "shell",
      category: "command",
      title: `Filler command ${String(index).padStart(3, "0")}`,
      input: `echo ${index}`,
      input_truncated: false,
      started_at: 1000 + index,
      finished_at: 1010 + index,
    }),
  );
  return [
    ...fillers,
    tool({
      tool_call_id: "call-read",
      name: "read_file",
      category: "file_read",
      title: "Read notes.txt",
      input: "notes.txt",
      input_truncated: false,
      output_preview: "file content preview",
      started_at: 1159,
      finished_at: 1165,
    }),
    tool({
      tool_call_id: "call-command",
      name: "shell",
      category: "command",
      title: "cargo test",
      input: "cargo test",
      input_truncated: false,
      output_preview: "test run output",
      exit_code: 1,
      started_at: 6000,
      finished_at: 6900,
    }),
  ];
}

function subagentCapabilities(
  overrides: Partial<SubagentCapabilities> = {},
): SubagentCapabilities {
  return {
    native_child_events: true,
    steer: true,
    cancel: true,
    child_approval: true,
    session_fork: false,
    ...overrides,
  };
}

function subagentRun(overrides: Partial<SubagentRun> = {}): SubagentRun {
  return {
    subagent_id: CHILD_ID,
    thread_id: THREAD_ID,
    parent_turn_id: TURN_ID,
    parent_tool_call_id: "call-read",
    provider: "codex",
    model: "gpt-6-luna",
    title: "Explore the workspace",
    prompt: "Inspect the workspace",
    status: "running",
    progress: "Reading the workspace",
    result_preview: null,
    error_code: null,
    started_at: 4000,
    finished_at: null,
    capabilities: subagentCapabilities(),
    item_count: 2,
    last_sequence: 2,
    isolated_browser_only: false,
    ...overrides,
  };
}

function subagentSummary(
  overrides: Partial<SubagentSummary> = {},
): SubagentSummary {
  const { prompt, ...rest } = overrides;
  const summary: SubagentSummary = {
    ...subagentRun(rest),
    prompt: prompt ?? null,
  };
  return summary;
}

function subagentItem(sequence: number, text: string): SubagentItem {
  return {
    item_id: `child-item-${sequence}`,
    ordinal: sequence - 1,
    sequence,
    kind: "message",
    text,
    text_truncated: false,
    blob_sha256: null,
    created_at: 4000 + sequence,
  };
}

type FakeClient = {
  hostId: string;
  store: BraidStoreApi;
  submit: Mock<(command: unknown) => Promise<unknown>>;
  subscribeThread: ReturnType<typeof vi.fn>;
  reconnect: ReturnType<typeof vi.fn>;
  emit: (envelope: EventEnvelope) => void;
  onEvent?: (listener: (envelope: EventEnvelope) => void) => () => void;
  subagentHistories: Record<string, SubagentHistoryResult>;
  subagentHistory: ReturnType<typeof vi.fn>;
  http: {
    health: ReturnType<typeof vi.fn>;
    listProjects: ReturnType<typeof vi.fn>;
    createProject: ReturnType<typeof vi.fn>;
    getNoProject: ReturnType<typeof vi.fn>;
    ensureNoProject: ReturnType<typeof vi.fn>;
    updateProject: ReturnType<typeof vi.fn>;
    listThreads: ReturnType<typeof vi.fn>;
    listWorkspaces: ReturnType<typeof vi.fn>;
    listTurns: ReturnType<typeof vi.fn>;
    listFs: ReturnType<typeof vi.fn>;
    listCheckpoints: ReturnType<typeof vi.fn>;
    listPtySessions: ReturnType<typeof vi.fn>;
    closePtySession: ReturnType<typeof vi.fn>;
    getDiff: ReturnType<typeof vi.fn>;
    listQuickActions: ReturnType<typeof vi.fn>;
    createPtySession: ReturnType<typeof vi.fn>;
    listAttachments: ReturnType<typeof vi.fn>;
    uploadAttachment: ReturnType<typeof vi.fn>;
    getAttachment: ReturnType<typeof vi.fn>;
    getWorkspaceFile: ReturnType<typeof vi.fn>;
    getBlob: ReturnType<typeof vi.fn>;
    pair: ReturnType<typeof vi.fn>;
  };
};

function createFakeClient(turns: Turn[]): FakeClient {
  const store = createBraidStore();
  const listeners = new Set<(envelope: EventEnvelope) => void>();
  const subagentHistories: Record<string, SubagentHistoryResult> = {};
  let seq = 20;

  const historyFor = (threadId: string, subagentId: string) =>
    subagentHistories[subagentId] ?? {
      run: subagentRun({ subagent_id: subagentId, thread_id: threadId }),
      items: [],
    };

  const submit = vi.fn(async (command: unknown) => {
    const record = asRecord(command);
    const method = String(record?.method ?? "");
    if (method === "subagent_history") {
      return historyFor(
        String(record?.thread_id ?? THREAD_ID),
        String(record?.subagent_id ?? ""),
      );
    }
    if (method === "approval_respond") {
      const decision = (asRecord(record?.decision) ?? {}) as ApprovalDecision;
      const outcome = decision.outcome ?? "approved";
      const threadId = String(record?.thread_id ?? THREAD_ID);
      const approvalId = String(record?.approval_id ?? "approval-question");
      const existing = (
        store.getState().hosts[HOST_ID]?.approvalsByThread[threadId] ?? []
      ).find((item) => item.approval_id === approvalId);
      store.applyEvent(HOST_ID, {
        seq: seq++,
        stream_id: HOST_ID,
        event: {
          type: "approval_resolved",
          approval: approval({
            ...existing,
            approval_id: approvalId,
            thread_id: threadId,
            status: outcome,
            decision: {
              outcome,
              modified_input: null,
              answer: decision.answer ?? null,
              answers: decision.answers ?? null,
            },
            resolved_at: 2,
          }),
        },
      });
      return {
        command_id: String(record?.command_id ?? "cmd-1"),
        status: "accepted",
        data: { status: outcome, already_resolved: false },
        error: null,
      };
    }
    return {
      command_id: String(record?.command_id ?? "cmd-1"),
      status: "accepted",
      data: null,
      error: null,
    };
  });

  return {
    hostId: HOST_ID,
    store,
    submit,
    subagentHistories,
    subagentHistory: vi.fn(async (threadId: string, subagentId: string) =>
      historyFor(threadId, subagentId),
    ),
    subscribeThread: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    emit: (envelope) => {
      for (const listener of listeners) {
        listener(envelope);
      }
    },
    onEvent: (listener) => {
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
      listProjects: vi.fn(async () => [project()]),
      createProject: vi.fn(async () => project()),
      getNoProject: vi.fn(async () => null as Project | null),
      ensureNoProject: vi.fn(async () => project()),
      updateProject: vi.fn(async () => project()),
      listThreads: vi.fn(async () => [thread()]),
      listWorkspaces: vi.fn(async () => [workspace()]),
      listTurns: vi.fn(async () => turns),
      listFs: vi.fn(async (path?: string) => ({
        current_path: path ?? "/work/braid",
        parent_path: null,
        roots: ["/work/braid"],
        entries: [],
      })),
      listCheckpoints: vi.fn(async () => [] as CheckpointRecord[]),
      listPtySessions: vi.fn(async () => [] as PtySessionInfo[]),
      closePtySession: vi.fn(async () => undefined),
      getDiff: vi.fn(
        async () =>
          ({
            files: [],
            patches: [],
            next_cursor: null,
            has_more: false,
          }) as PaginatedDiffResponse,
      ),
      listQuickActions: vi.fn(
        async () =>
          ({
            workspace_id: "ws-detail",
            actions: [],
            warnings: [],
            pending_approvals: [],
          }) as QuickActionsResponse,
      ),
      createPtySession: vi.fn(
        async () =>
          ({ session_id: "pty-1", status: "running" }) as PtySessionInfo,
      ),
      listAttachments: vi.fn(async () => [] as AttachmentInfo[]),
      uploadAttachment: vi.fn(
        async (file: File) =>
          ({
            attachment_id: "att-1",
            thread_id: THREAD_ID,
            name: file.name,
            mime_type: file.type || "application/octet-stream",
            size_bytes: file.size,
            sha256: "a".repeat(64),
            created_at: 1,
          }) as AttachmentInfo,
      ),
      getAttachment: vi.fn(async () => new Blob(["attachment body"])),
      getWorkspaceFile: vi.fn(
        async (_workspaceId: string, _path: string) =>
          new Blob([PREVIEW_TEXT], { type: "text/plain; charset=utf-8" }),
      ),
      getBlob: vi.fn(async () => new Blob(["blob body"])),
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
  turns: Turn[],
  approvals: Approval[],
  subagents: SubagentSummary[],
): Thread {
  const seeded = thread();
  const snapshot: ThreadSubscribeResult = {
    thread: seeded,
    turns,
    queued_turns: [],
    approvals,
    action_approvals: [],
    attachments: [],
    committed_seq: 5,
    hot: null,
    subagents,
    background_tasks: [],
    activities: [],
    agent_team_workers: [],
    agent_team_playbook_runs: [],
    thread_artifacts: [],
    replay_truncated: false,
    turns_truncated: false,
  };
  client.store.applySnapshot(client.hostId, seeded.thread_id, snapshot);
  return seeded;
}

function renderApp(client: FakeClient) {
  return render(
    <AppProviders>
      <App client={client as unknown as AppClient} />
    </AppProviders>,
  );
}

/** Mounted work-log entry rows, whatever their category. */
function mountedEntries(): HTMLElement[] {
  return Array.from(
    document.querySelectorAll("[data-tool-call-id]"),
  ) as HTMLElement[];
}

/** The single primary scroll container the workspace may own. */
function primaryScrollers(): HTMLElement[] {
  return Array.from(
    document.querySelectorAll(
      '[data-primary-scroll="true"], [data-testid="virtual-timeline-scroll"]',
    ),
  ) as HTMLElement[];
}

/** Selects the seeded thread by its sidebar row and waits for its detail. */
async function openSeededThread(
  user: ReturnType<typeof userEvent.setup>,
  title: string,
): Promise<void> {
  const sidebar = await screen.findByRole("complementary", {
    name: /projects/i,
  });
  await user.click(within(sidebar).getByRole("button", { name: title }));
  await screen.findByRole("heading", { name: title });
}

function entryButton(title: string): HTMLElement {
  const label = screen.getByText(title);
  const button = label.closest("button");
  expect(button, `expand control for ${title}`).not.toBeNull();
  return button as HTMLElement;
}

describe("session detail integration", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("renders the persisted snapshot, previews a file, answers a question and opens a child", async () => {
    const user = userEvent.setup();
    const turns = [turn({ tool_calls: toolCalls() })];
    const childApproval = approval({
      approval_id: "child-approval-1",
      subagent_id: CHILD_ID,
    });
    const client = createFakeClient(turns);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(
      client,
      turns,
      [twoFieldQuestion(), childApproval],
      [subagentSummary()],
    );
    client.subagentHistories[CHILD_ID] = {
      run: subagentRun(),
      items: [
        subagentItem(1, "Child inspected the workspace"),
        subagentItem(2, "Child ran the file search"),
      ],
    };

    renderApp(client);
    await openSeededThread(user, seeded.title);
    expect(
      await screen.findByText("Session detail answer"),
    ).toBeInTheDocument();
    expect(
      primaryScrollers(),
      "the workspace owns exactly one primary scroll container",
    ).toHaveLength(1);

    // A long history mounts a bounded window of work-log entries behind Show earlier.
    const summary = await screen.findByRole("button", { name: PREVIEW_SOURCE });
    expect(summary).toHaveAttribute("aria-expanded", "false");
    await user.click(summary);
    const initial = mountedEntries();
    expect(initial.length).toBeGreaterThan(0);
    expect(
      initial.length,
      "the mounted work-log window stays bounded",
    ).toBeLessThanOrEqual(30);
    const earlier = screen.getByRole("button", {
      name: /show earlier entries/i,
    });
    await user.click(earlier);
    const afterEarlier = mountedEntries();
    expect(
      afterEarlier.length,
      "the earlier page stays inside the same bounded window",
    ).toBeLessThanOrEqual(30);
    expect(
      afterEarlier.some((row) =>
        row.getAttribute("data-tool-call-id")?.startsWith("call-filler-16"),
      ),
      "Show earlier entries advances the mounted window",
    ).toBe(true);

    // The file-read entry fetches the workspace file on demand and renders it as text.
    await user.click(entryButton("Read notes.txt"));
    const loadPreview = await screen.findByRole("button", {
      name: /load preview/i,
    });
    await user.click(loadPreview);
    expect(
      await screen.findByText(PREVIEW_TEXT),
      "the preview is the fetched workspace text",
    ).toBeInTheDocument();
    expect(client.http.getWorkspaceFile).toHaveBeenCalledWith(
      seeded.workspace_id,
      "notes.txt",
    );

    // A two-field question answers from the sticky panel above the composer,
    // one question at a time.
    const firstQuestion = await screen.findByText(
      "Which environment should deploy?",
    );
    const panel = firstQuestion.closest("[data-questionnaire]") as HTMLElement;
    expect(panel).not.toBeNull();
    expect(screen.queryByText("Explain the rollout rationale")).toBeNull();
    expect(panel.textContent).toContain("Production");
    await user.click(within(panel).getByRole("button", { name: "Production" }));
    await user.click(within(panel).getByRole("button", { name: /next/i }));
    await screen.findByText("Explain the rollout rationale");
    const rationale = within(panel).getByRole("textbox");
    await user.type(rationale, "because it is safe");
    await user.click(within(panel).getByRole("button", { name: /submit/i }));

    await waitFor(() =>
      expect(
        client.submit.mock.calls
          .map(([command]) => asRecord(command))
          .filter((record) => record?.method === "approval_respond"),
      ).toHaveLength(1),
    );
    const questionAnswer = client.submit.mock.calls
      .map(([command]) => asRecord(command))
      .find((record) => record?.method === "approval_respond");
    expect(questionAnswer).toMatchObject({
      thread_id: THREAD_ID,
      approval_id: "approval-question",
      decision: expect.objectContaining({
        outcome: "answered",
        answers: ["prod", "because it is safe"],
      }),
    });
    await waitFor(() =>
      expect(screen.queryByText("Which environment should deploy?")).toBeNull(),
    );

    // The timeline renders no subagent rows; the session card opens the child.
    for (const attribute of [
      "data-subagent-id",
      "data-subagent-group",
      "data-subagent-completion",
    ]) {
      expect(
        document.querySelector(`[${attribute}]`),
        `the timeline must not render ${attribute}`,
      ).toBeNull();
    }
    const row = await waitFor(() => {
      const element = document.querySelector(
        `[data-session-context-running-run="${CHILD_ID}"]`,
      );
      expect(
        element,
        "the running run must be listed in the session card",
      ).not.toBeNull();
      return element as HTMLElement;
    });
    await user.click(row);
    const childView = await waitFor(() => {
      const view = document.querySelector(`[data-subagent-view="${CHILD_ID}"]`);
      expect(view, "the child view must open").not.toBeNull();
      return view as HTMLElement;
    });
    expect(
      document.querySelector(
        `[data-workbench-tab-id="subagent:${THREAD_ID}:${CHILD_ID}"]`,
      ),
      "the child opens its own workbench tab",
    ).not.toBeNull();
    expect(
      within(childView).getByText(/Child inspected the workspace/),
    ).toBeInTheDocument();
    expect(
      within(childView).getByText(/Child ran the file search/),
    ).toBeInTheDocument();
    expect(
      primaryScrollers(),
      "the child view keeps one primary scroll container",
    ).toHaveLength(1);

    // The child approval resolves from the child view and updates that surface.
    const approve = within(childView).getAllByRole("button", {
      name: /approve child-approval-1/i,
    });
    expect(approve).toHaveLength(1);
    await user.click(approve[0] as HTMLElement);
    await waitFor(() =>
      expect(
        client.submit.mock.calls
          .map(([command]) => asRecord(command))
          .filter(
            (record) =>
              record?.method === "approval_respond" &&
              record?.approval_id === "child-approval-1",
          ),
      ).toHaveLength(1),
    );
    const childDecision = client.submit.mock.calls
      .map(([command]) => asRecord(command))
      .find((record) => record?.approval_id === "child-approval-1");
    expect(childDecision).toMatchObject({
      thread_id: THREAD_ID,
      approval_id: "child-approval-1",
      decision: expect.objectContaining({ outcome: "approved" }),
    });
    await waitFor(() =>
      expect(
        within(childView).queryAllByRole("button", {
          name: /approve child-approval-1/i,
        }),
      ).toHaveLength(0),
    );
    expect(childView.textContent ?? "").toMatch(/approved/i);

    // The earlier answer survived independently of the child decision.
    act(() => {
      client.emit({
        seq: 90,
        stream_id: `thread:${THREAD_ID}`,
        event: {
          type: "thread_updated",
          thread: { ...seeded, status: "idle" },
        },
      });
    });
    expect(
      client.submit.mock.calls
        .map(([command]) => asRecord(command))
        .filter((record) => record?.method === "approval_respond"),
    ).toHaveLength(2);
  });

  it("keeps a legacy work-log row readable without a preview fetch", async () => {
    const user = userEvent.setup();
    const legacyTurn = turn({
      tool_calls: [
        tool({
          tool_call_id: "legacy-row",
          name: "mystery",
          title: null,
          category: null,
          input: null,
          output_preview: "legacy preview body",
        }),
      ],
    });
    const client = createFakeClient([legacyTurn]);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, [legacyTurn], [], []);

    renderApp(client);
    await openSeededThread(user, "Session detail thread");
    const summary = await screen.findByRole("button", { name: PREVIEW_SOURCE });
    await user.click(summary);
    expect(await screen.findByText("legacy preview body")).toBeInTheDocument();
    expect(client.http.getWorkspaceFile).not.toHaveBeenCalled();
    expect(screen.queryByText(/file preview/i)).toBeNull();
  });

  it("opens a path externally on Cmd click and keeps the tab on a plain click", async () => {
    const user = userEvent.setup();
    const turns = [
      turn({ assistant_message: "See src/app/App.tsx for details." }),
    ];
    const client = createFakeClient(turns);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, turns, [], []);
    platformHarness.openInExternalEditor.mockClear();
    platformHarness.mode = "desktop";

    try {
      renderApp(client);
      await openSeededThread(user, "Session detail thread");
      const pill = await screen.findByRole("button", {
        name: "Open src/app/App.tsx in a tab",
      });

      fireEvent.click(pill, { metaKey: true });
      await waitFor(() =>
        expect(platformHarness.openInExternalEditor).toHaveBeenCalledWith(
          "/work/braid/src/app/App.tsx",
        ),
      );
      expect(
        document.querySelector('[data-workbench-tab-id^="file:"]'),
        "a Cmd click must not open the file tab",
      ).toBeNull();

      fireEvent.click(pill);
      await waitFor(() =>
        expect(
          document.querySelector(
            '[data-workbench-tab-id="file:workspace:ws-detail:src/app/App.tsx"]',
          ),
          "a plain click still opens the file tab",
        ).not.toBeNull(),
      );
      expect(platformHarness.openInExternalEditor).toHaveBeenCalledTimes(1);
    } finally {
      platformHarness.mode = "web";
    }
  });

  it("routes a Cmd click on an HTML path to the host preview in the built-in browser", async () => {
    const user = userEvent.setup();
    const turns = [
      turn({
        assistant_message: "See public/index.html and src/app/App.tsx.",
      }),
    ];
    const client = createFakeClient(turns);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, turns, [], []);
    const preview = {
      url: "http://127.0.0.1:4321/preview/tok/public/index.html",
      origin: "http://127.0.0.1:4321",
      port: 4321,
    };
    const openFilePreview = vi.fn(async () => preview);
    Object.assign(client.http, { openFilePreview });
    platformHarness.openInExternalEditor.mockClear();
    platformHarness.mode = "desktop";

    try {
      renderApp(client);
      await openSeededThread(user, "Session detail thread");
      const htmlPill = await screen.findByRole("button", {
        name: "Open public/index.html in a tab",
      });

      fireEvent.click(htmlPill, { metaKey: true });
      await waitFor(() =>
        expect(openFilePreview).toHaveBeenCalledWith({
          workspace_id: "ws-detail",
          project_id: null,
          thread_id: THREAD_ID,
          path: "public/index.html",
        }),
      );
      await waitFor(() =>
        expect(
          document.querySelector('[data-workbench-tab-kind="browser"]'),
          "the preview URL opens in the built-in browser tab",
        ).not.toBeNull(),
      );
      expect(
        document.querySelector('[data-workbench-tab-id^="file:"]'),
        "a Cmd click on HTML must not open the file tab",
      ).toBeNull();
      expect(platformHarness.openInExternalEditor).not.toHaveBeenCalled();

      const sourcePill = await screen.findByRole("button", {
        name: "Open src/app/App.tsx in a tab",
      });
      fireEvent.click(sourcePill, { metaKey: true });
      await waitFor(() =>
        expect(platformHarness.openInExternalEditor).toHaveBeenCalledWith(
          "/work/braid/src/app/App.tsx",
        ),
      );
      expect(openFilePreview).toHaveBeenCalledTimes(1);
    } finally {
      platformHarness.mode = "web";
    }
  });
});
