import {
  type BraidStoreApi,
  createBraidStore,
  type PendingHostApproval,
} from "@braid/client-runtime";
import type {
  ActionApprovalRespondResult,
  Activity,
  AgentTeamPlaybookRun,
  AgentTeamPolicy,
  AgentTeamWorkerSummary,
  Approval,
  ApprovalOutcome,
  AttachmentInfo,
  BackgroundTaskSummary,
  CheckpointRecord,
  CheckpointRestoreResult,
  CheckpointUndoResult,
  EventEnvelope,
  HostDescriptor,
  PaginatedDiffResponse,
  Project,
  PromoteToSteerResult,
  ProviderSummary,
  PtySessionInfo,
  QueueReorderResult,
  QuickActionRunResult,
  QuickActionsResponse,
  SubagentCapabilities,
  SubagentHistoryResult,
  SubagentItem,
  SubagentRun,
  SubagentSummary,
  Thread,
  ThreadArtifact,
  ThreadSubscribeResult,
  Turn,
  TurnHotSnapshot,
  Workspace,
  WorkspaceCleanResult,
  WorkspaceMergeResult,
} from "@braid/protocol-ts";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { expect, type Mock, vi } from "vitest";
import { App } from "../../app/App";
import { AppProviders } from "../../app/providers";
import { makeHostDescriptor } from "../host-fixtures";

const platformHarness = vi.hoisted(() => ({
  mode: "web" as "desktop" | "web",
  pickDirectory: vi.fn(async (): Promise<string | null> => null),
}));

vi.mock("../../platform", () => ({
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
    openInExternalEditor: vi.fn(async () => undefined),
    revealInFileManager: vi.fn(async () => undefined),
    windowControl: vi.fn(async () => undefined),
    updateTrayBadge: vi.fn(async () => undefined),
    updateTrayMenu: vi.fn(async () => undefined),
    onTrayAction: vi.fn(async () => () => undefined),
    showApprovalPopover: vi.fn(async () => undefined),
    hideApprovalPopover: vi.fn(async () => undefined),
    holdApprovalPopover: vi.fn(async () => undefined),
    getApprovalPopoverState: vi.fn(async () => []),
    resizeApprovalPopover: vi.fn(async () => undefined),
    openApprovalPopoverEntry: vi.fn(async () => undefined),
    onApprovalOpen: vi.fn(async () => () => undefined),
  })),
}));

type AppClient = Parameters<typeof App>[0]["client"];

type AnyRecord = Record<string, unknown>;

const HOST_ID = "local-host";

const RESULT_DTO_METHODS = [
  "queued_turn_edit",
  "queued_turn_reorder",
  "queued_turn_promote_to_steer",
  "workspace_merge",
  "workspace_clean",
  "workspace_commit",
  "workspace_push",
  "checkpoint_restore",
  "checkpoint_undo_restore",
  "quick_action_run",
  "action_approval_respond",
] as const;

function asRecord(value: unknown): AnyRecord | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as AnyRecord)
    : null;
}

function providerSummary(providerId: string): ProviderSummary {
  const permission_modes =
    providerId === "codex" || providerId === "claude"
      ? ([
          "supervised",
          "auto_accept_edits",
          "auto",
          "full_access",
        ] as ProviderSummary["capabilities"]["permission_modes"])
      : providerId === "opencode"
        ? ([
            "supervised",
            "auto_accept_edits",
            "full_access",
          ] as ProviderSummary["capabilities"]["permission_modes"])
        : ([
            "supervised",
            "full_access",
          ] as ProviderSummary["capabilities"]["permission_modes"]);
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
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes,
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
  // Additive provider fixture: OpenCode and a generic ACP agent join Codex and
  // Claude so brand marks and the generic fallback are independently visible.
  // Raw host names intentionally include lowercase and brand-cased forms so
  // tests can specify the rendered agent title-casing contract.
  const opencode = providerSummary("opencode");
  opencode.display_name = "opencode";
  const acp = providerSummary("acp-custom");
  acp.display_name = "My ACP Agent";
  return makeHostDescriptor({
    host_id: HOST_ID,
    available_providers: [
      providerSummary("codex"),
      providerSummary("claude"),
      opencode,
      acp,
    ],
  });
}

function cascadeDescriptor(): HostDescriptor {
  const descriptor = hostDescriptor();
  const claude = descriptor.available_providers.find(
    (provider) => provider.provider_id === "claude",
  );
  if (!claude) {
    throw new Error("fixture claude provider missing");
  }
  claude.display_name = "Claude Code";
  claude.models = [
    {
      model_id: "claude-model-1",
      display_name: "Sonnet",
      reasoning_efforts: ["minimal", "high"],
      default_reasoning_effort: "minimal",
    },
  ];
  return descriptor;
}

function effortDescriptor(): HostDescriptor {
  const descriptor = hostDescriptor();
  const codex = descriptor.available_providers.find(
    (provider) => provider.provider_id === "codex",
  );
  if (!codex) {
    throw new Error("fixture codex provider missing");
  }
  codex.models = [
    {
      model_id: "codex-model-1",
      display_name: "Atlas",
      reasoning_efforts: ["minimal", "low", "medium", "high"],
      default_reasoning_effort: "medium",
    },
  ];
  const claude = descriptor.available_providers.find(
    (provider) => provider.provider_id === "claude",
  );
  if (!claude) {
    throw new Error("fixture claude provider missing");
  }
  claude.display_name = "Claude Code";
  return descriptor;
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

function noProjectProject(): Project {
  return {
    ...project(),
    project_id: "no-project",
    name: "No Project",
    root_path: "/work/no-project",
  };
}

function workspaceFixture(overrides: Partial<Workspace> = {}): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind: "worktree",
    status: "active",
    branch_name: "braid/review",
    worktree_path: "/worktrees/braid/review",
    base_branch: "main",
    created_at: 1,
    updated_at: 1,
    ...overrides,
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
    queued_count: 0,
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

function bareResult(method: string, command: AnyRecord): AnyRecord {
  const threadId = String(command.thread_id ?? "thread-1");
  const projectId = String(command.project_id ?? "proj-1");
  const workspaceId = String(command.workspace_id ?? "ws-1");
  switch (method) {
    case "queued_turn_edit":
    case "queued_turn_reorder": {
      const result: QueueReorderResult = {
        thread_id: threadId,
        queued_turns: [],
      };
      return result;
    }
    case "queued_turn_promote_to_steer": {
      const result: PromoteToSteerResult = {
        turn: turn({ thread_id: threadId, status: "running" }),
        dispatch: "steer_active",
        queue_held: false,
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_merge": {
      const result: WorkspaceMergeResult = {
        workspace: workspaceFixture({
          project_id: projectId,
          workspace_id: workspaceId,
        }),
        target_branch: "main",
        merged_commit_sha: "f".repeat(40),
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_clean": {
      const result: WorkspaceCleanResult = {
        workspace: workspaceFixture({
          project_id: projectId,
          workspace_id: workspaceId,
          status: "cleaned",
        }),
        cancelled_approval_ids: [],
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_commit": {
      const result = {
        workspace: workspaceFixture({
          project_id: projectId,
          workspace_id: workspaceId,
        }),
        commit_sha: "a".repeat(40),
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_push": {
      const result = {
        workspace: workspaceFixture({
          project_id: projectId,
          workspace_id: workspaceId,
        }),
        branch: "braid/review",
      };
      return result as unknown as AnyRecord;
    }
    case "checkpoint_restore": {
      const result: CheckpointRestoreResult = {
        confirmation_required: false,
        affected_skipped_files: [],
        pre_rollback_checkpoint_id: null,
        rolled_back_turn_ids: [],
      };
      return result;
    }
    case "checkpoint_undo_restore": {
      const result: CheckpointUndoResult = {
        thread_id: threadId,
        restored_pre_rollback_checkpoint_id: "cp-undo",
        restored_turn_ids: [],
      };
      return result;
    }
    case "quick_action_run": {
      const result: QuickActionRunResult = {
        outcome: "started",
        workspace_id: workspaceId,
        action_id: String(command.action_id ?? "act-1"),
        pty_session_id: "pty-1",
      };
      return result;
    }
    case "action_approval_respond": {
      const result: ActionApprovalRespondResult = {
        approval: {
          approval_id: String(command.approval_id ?? "appr-1"),
          workspace_id: workspaceId,
          thread_id: threadId,
          action_id: "act-1",
          command_sha256: "c".repeat(64),
          canonical_commands: ["npm run test"],
          status: "allowed_once",
        },
        workspace_id: workspaceId,
        pty_session_id: "pty-1",
      };
      return result as unknown as AnyRecord;
    }
    default:
      return {};
  }
}

type SubmitImplementation = (command: unknown) => Promise<unknown>;

type FakeClient = {
  hostId: string;
  store: BraidStoreApi;
  submit: Mock<SubmitImplementation>;
  subscribeThread: ReturnType<typeof vi.fn>;
  reconnect: ReturnType<typeof vi.fn>;
  emit: (envelope: EventEnvelope) => void;
  onEvent?: (listener: (envelope: EventEnvelope) => void) => () => void;
  /** Set to reject one RPC method so app-side error banners can be exercised. */
  failMethod: string | null;
  failMessage: string;
  /** Per-subagent history the fake host answers for a child-view read. */
  subagentHistories: Record<string, SubagentHistoryResult>;
  subagentHistory: ReturnType<typeof vi.fn>;
  http: {
    health: ReturnType<typeof vi.fn>;
    listProjects: ReturnType<typeof vi.fn>;
    createProject: ReturnType<typeof vi.fn>;
    getProjectDefaults: ReturnType<typeof vi.fn>;
    initProject: ReturnType<typeof vi.fn>;
    getNoProject: ReturnType<typeof vi.fn>;
    ensureNoProject: ReturnType<typeof vi.fn>;
    updateProject: ReturnType<typeof vi.fn>;
    listThreads: ReturnType<typeof vi.fn>;
    listWorkspaces: ReturnType<typeof vi.fn>;
    getProjectRepository: ReturnType<typeof vi.fn>;
    getProjectBranches: ReturnType<typeof vi.fn>;
    getPushPreview: ReturnType<typeof vi.fn>;
    listTurns: ReturnType<typeof vi.fn>;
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
    getProjectFile: ReturnType<typeof vi.fn>;
    getFsFile: ReturnType<typeof vi.fn>;
    listFs: ReturnType<typeof vi.fn>;
    getBlob: ReturnType<typeof vi.fn>;
    pair: ReturnType<typeof vi.fn>;
  };
};

function createFakeClient(): FakeClient {
  const store = createBraidStore();
  const listeners = new Set<(envelope: EventEnvelope) => void>();
  const config = {
    failMethod: null as string | null,
    failMessage: "RPC command failed",
  };
  let seq = 10;
  const subagentHistories: Record<string, SubagentHistoryResult> = {};
  const historyFor = (
    threadId: string,
    subagentId: string,
  ): SubagentHistoryResult =>
    subagentHistories[subagentId] ?? {
      run: subagentRun({ subagent_id: subagentId, thread_id: threadId }),
      items: [],
    };
  const subagentHistory = vi.fn(async (threadId: string, subagentId: string) =>
    historyFor(threadId, subagentId),
  );

  const submit = vi.fn(async (command: unknown) => {
    const record = asRecord(command);
    const method = String(record?.method ?? "");
    if (config.failMethod === method) {
      throw new Error(config.failMessage);
    }
    if (method === "subagent_history") {
      return historyFor(
        String(record?.thread_id ?? "thread-1"),
        String(record?.subagent_id ?? ""),
      );
    }
    if (method === "thread_create") {
      const created = thread({
        project_id: String(record?.project_id ?? "proj-1"),
        title: String(record?.title ?? "Auth refactor"),
        provider: String(record?.provider ?? "codex"),
        model: String(record?.model ?? "codex-model-1"),
      });
      store.applyEvent(HOST_ID, {
        seq: seq++,
        stream_id: HOST_ID,
        event: { type: "thread_created", thread: created },
      });
      return {
        command_id: String(record?.command_id ?? "cmd-1"),
        status: "accepted",
        data: created,
        error: null,
      };
    }
    if (method === "project_delete") {
      store.applyEvent(HOST_ID, {
        seq: seq++,
        stream_id: HOST_ID,
        event: {
          type: "project_deleted",
          project_id: String(record?.project_id ?? ""),
        } as unknown as EventEnvelope["event"],
      });
    }
    if (method === "approval_respond") {
      // The host commits the decision the client sent, so a denial must not
      // surface as an approval in the workbench.
      const decision = asRecord(record?.decision) ?? {};
      const requested = String(decision.outcome ?? "approved");
      const outcome: ApprovalOutcome =
        requested === "denied" ||
        requested === "answered" ||
        requested === "cancelled"
          ? requested
          : "approved";
      const threadId = String(record?.thread_id ?? "thread-1");
      const approvalId = String(record?.approval_id ?? "approval-1");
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
              answer:
                typeof decision.answer === "string" ? decision.answer : null,
              answers: Array.isArray(decision.answers)
                ? (decision.answers as string[])
                : null,
            },
            resolved_at: 2,
          }),
        },
      });
    }
    if (method === "workspace_clean" || method === "workspace_merge") {
      const result = bareResult(method, record ?? {});
      const workspace = (result as { workspace: Workspace }).workspace;
      store.applyEvent(HOST_ID, {
        seq: seq++,
        stream_id: HOST_ID,
        event: { type: "workspace_updated", workspace },
      });
      return result;
    }
    if ((RESULT_DTO_METHODS as readonly string[]).includes(method)) {
      return bareResult(method, record ?? {});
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
    subagentHistories,
    subagentHistory,
    subscribeThread: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    get failMethod() {
      return config.failMethod;
    },
    set failMethod(value: string | null) {
      config.failMethod = value;
    },
    get failMessage() {
      return config.failMessage;
    },
    set failMessage(value: string) {
      config.failMessage = value;
    },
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
      getProjectDefaults: vi.fn(async () => ({
        default_projects_dir: "/Users/dev/BraidProjects",
      })),
      initProject: vi.fn(
        async (request: { name: string; parent_dir?: string }) => ({
          ...project(),
          project_id: "proj-created",
          name: request.name,
          root_path: `${request.parent_dir ?? "/Users/dev/BraidProjects"}/${request.name}`,
        }),
      ),
      getNoProject: vi.fn(async () => null as Project | null),
      ensureNoProject: vi.fn(async () => noProjectProject()),
      updateProject: vi.fn(async (id: string, patch: AnyRecord) => ({
        ...project(),
        project_id: id,
        ...patch,
      })),
      listThreads: vi.fn(async () => [] as Thread[]),
      listWorkspaces: vi.fn(async () => [workspaceFixture()]),
      getProjectRepository: vi.fn(async () => ({ is_repository: true })),
      getProjectBranches: vi.fn(async () => ({
        is_repository: true,
        default_branch: "main",
        branches: [
          {
            name: "main",
            is_default: true,
            last_used_at: 1_000,
            last_used_source: "reflog",
          },
          {
            name: "feature/auth",
            is_default: false,
            last_used_at: 2_000,
            last_used_source: "reflog",
          },
        ],
      })),
      getPushPreview: vi.fn(async () => ({
        branch: "braid/review",
        ahead: 0,
        commits: [],
        has_more: false,
      })),
      listTurns: vi.fn(async () => [] as Turn[]),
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
            workspace_id: "ws-1",
            actions: [],
            warnings: [],
            pending_approvals: [],
          }) as QuickActionsResponse,
      ),
      createPtySession: vi.fn(
        async () =>
          ({
            session_id: "pty-1",
            status: "running",
          }) as PtySessionInfo,
      ),
      listAttachments: vi.fn(async () => [] as AttachmentInfo[]),
      uploadAttachment: vi.fn(
        async (_threadId: string, file: File) =>
          ({
            attachment_id: "att-1",
            thread_id: "thread-1",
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
          new Blob(["default preview"], { type: "text/plain; charset=utf-8" }),
      ),
      getProjectFile: vi.fn(
        async (_projectId: string, _path: string) =>
          new Blob(["project preview"], { type: "text/plain; charset=utf-8" }),
      ),
      getFsFile: vi.fn(
        async (_path: string) =>
          new Blob(["artifact preview"], {
            type: "text/plain; charset=utf-8",
          }),
      ),
      listFs: vi.fn(async (_path?: string) => ({
        current_path: "/work/braid",
        parent_path: null,
        roots: ["/work/braid"],
        entries: [],
      })),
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
    attachments?: AttachmentInfo[];
    subagents?: SubagentSummary[];
    backgroundTasks?: BackgroundTaskSummary[];
    agentTeamWorkers?: AgentTeamWorkerSummary[];
    agentTeamPolicy?: AgentTeamPolicy | null;
    playbookRuns?: AgentTeamPlaybookRun[];
    threadArtifacts?: ThreadArtifact[];
  } = {},
): Thread {
  const seeded = thread(overrides);
  client.store.applySnapshot(client.hostId, seeded.thread_id, {
    thread: seeded,
    turns: extra.turns ?? [],
    queued_turns: extra.queued ?? [],
    approvals: extra.approvals ?? [],
    action_approvals: [],
    attachments: extra.attachments ?? [],
    committed_seq: 1,
    hot: extra.hot ?? null,
    subagents: extra.subagents ?? [],
    background_tasks: extra.backgroundTasks ?? [],
    activities: [],
    agent_team_workers: extra.agentTeamWorkers ?? [],
    agent_team_policy: extra.agentTeamPolicy ?? null,
    agent_team_playbook_runs: extra.playbookRuns ?? [],
    thread_artifacts: extra.threadArtifacts ?? [],
    replay_truncated: false,
    turns_truncated: false,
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

async function openThread(title: string) {
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: title }));
  await screen.findByRole("heading", { name: title });
}

/** The picker the New Thread control and its chord open before composing. */
function projectPicker(): Promise<HTMLElement> {
  return screen.findByRole("dialog", { name: "Choose project" });
}

/**
 * Clicks the sidebar New Thread control and picks the No Project row, the port
 * of the scratch draft that control used to open directly.
 */
async function startNoProjectDraft(
  user: ReturnType<typeof userEvent.setup>,
): Promise<void> {
  await user.click(await screen.findByRole("button", { name: "New Thread" }));
  const picker = await projectPicker();
  await user.click(within(picker).getByRole("option", { name: /no project/i }));
}

/** Picks one project row from the open New Thread picker. */
async function pickProjectRow(
  user: ReturnType<typeof userEvent.setup>,
  name: string,
): Promise<void> {
  const picker = await projectPicker();
  await user.click(
    within(picker).getByRole("option", { name: new RegExp(name, "i") }),
  );
}

const SOURCES_FOOTER = [
  "↑ ↓ Navigate",
  "Enter Select",
  "Backspace Back",
  "Esc Close",
] as const;

function expectSourcesModal(dialog: HTMLElement): HTMLElement {
  expect(
    within(dialog).getByRole("combobox", { name: "Search sources" }),
  ).toHaveAttribute("placeholder", "Search...");
  const sources = within(dialog).getByRole("listbox", { name: "Sources" });
  expect(
    within(sources).getByRole("option", { name: "New project" }),
  ).toBeInTheDocument();
  expect(
    within(sources).getByRole("option", { name: "Local folder" }),
  ).toBeInTheDocument();
  for (const label of SOURCES_FOOTER) {
    expect(dialog, label).toHaveTextContent(label);
  }
  return sources;
}

async function openSourcesModal(
  user: ReturnType<typeof userEvent.setup>,
  trigger: HTMLElement,
): Promise<HTMLElement> {
  await user.click(trigger);
  const dialog = await screen.findByRole("dialog", { name: "Add project" });
  expectSourcesModal(dialog);
  return dialog;
}

async function chooseSource(
  user: ReturnType<typeof userEvent.setup>,
  dialog: HTMLElement,
  name: "New project" | "Local folder",
): Promise<void> {
  const sources = within(dialog).getByRole("listbox", { name: "Sources" });
  await user.click(within(sources).getByRole("option", { name }));
}

async function startNewProject(
  user: ReturnType<typeof userEvent.setup>,
  dialog: HTMLElement,
): Promise<void> {
  await chooseSource(user, dialog, "New project");
  expect(
    await within(dialog).findByRole("heading", { name: "New project" }),
  ).toBeInTheDocument();
}

async function openExistingFolderView(
  user: ReturnType<typeof userEvent.setup>,
  dialog: HTMLElement,
): Promise<void> {
  await chooseSource(user, dialog, "Local folder");
  expect(
    await within(dialog).findByRole("heading", {
      name: "Add existing project",
    }),
  ).toBeInTheDocument();
  expect(
    within(dialog).getByRole("textbox", { name: "Directory path" }),
  ).toBeInTheDocument();
}

async function useFolderView(
  _user: ReturnType<typeof userEvent.setup>,
  _sidebar: HTMLElement,
): Promise<void> {
  // No-op: the View menu is removed and the sidebar is project-grouped.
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

function subagentCapabilities(
  overrides: Partial<SubagentCapabilities> = {},
): SubagentCapabilities {
  return {
    native_child_events: true,
    steer: false,
    cancel: false,
    child_approval: false,
    session_fork: false,
    ...overrides,
  };
}

function subagentRun(overrides: Partial<SubagentRun> = {}): SubagentRun {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: "tool-1",
    provider: "codex",
    model: "codex-model-1",
    title: "Auth audit",
    prompt: "audit the auth module",
    status: "running",
    progress: "Reading the auth module",
    result_preview: null,
    error_code: null,
    started_at: 1_000,
    finished_at: null,
    capabilities: subagentCapabilities(),
    item_count: 0,
    last_sequence: 0,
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

function backgroundTaskSummary(
  overrides: Partial<BackgroundTaskSummary> = {},
): BackgroundTaskSummary {
  return {
    task_id: "bg-1",
    thread_id: "thread-1",
    turn_id: "turn-1",
    turn_ordinal: 1,
    kind: "verification",
    source: "provider_tool",
    status: "running",
    title: "Verify · pkg",
    badge: "Verify · pkg",
    command: "pnpm test",
    cwd: "/work/braid",
    output_preview: null,
    output_blob_sha256: null,
    output_truncated: false,
    exit_code: null,
    returned_to_session: false,
    can_cancel: false,
    class: "task",
    wake_policy: "on_completion",
    service_url: null,
    service_ready: false,
    started_at: 1_000,
    finished_at: null,
    updated_at: 1_000,
    ...overrides,
  };
}

function subagentItem(
  sequence: number,
  overrides: Partial<SubagentItem> = {},
): SubagentItem {
  return {
    item_id: `item-${sequence}`,
    ordinal: sequence,
    sequence,
    kind: "message",
    text: `Child item ${String(sequence).padStart(3, "0")}`,
    text_truncated: false,
    blob_sha256: null,
    created_at: 1_000 + sequence,
    ...overrides,
  };
}

function subagentHistoryResult(
  run: SubagentRun,
  items: SubagentItem[],
): SubagentHistoryResult {
  return { run, items };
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
    agentTeamWorkers?: AgentTeamWorkerSummary[];
    agentTeamPolicy?: AgentTeamPolicy | null;
    playbookRuns?: AgentTeamPlaybookRun[];
    threadArtifacts?: ThreadArtifact[];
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
    subagents: [],
    background_tasks: [],
    activities: [],
    agent_team_workers: extra.agentTeamWorkers ?? [],
    agent_team_policy: extra.agentTeamPolicy ?? null,
    agent_team_playbook_runs: extra.playbookRuns ?? [],
    thread_artifacts: extra.threadArtifacts ?? [],
    replay_truncated: false,
    turns_truncated: false,
  };
}

async function chooseLabelledOption(
  user: ReturnType<typeof userEvent.setup>,
  label: RegExp | string,
  optionName: RegExp | string,
): Promise<void> {
  const control =
    screen.queryByRole("combobox", { name: label }) ??
    screen.queryByRole("button", { name: label }) ??
    screen.queryByLabelText(label);
  if (!control) {
    throw new Error(`composer control ${String(label)} is missing`);
  }
  const element = control as HTMLElement;
  if (element.tagName === "SELECT") {
    const option = within(element).getByRole("option", {
      name: optionName,
    }) as HTMLOptionElement;
    await user.selectOptions(element, option.value);
    return;
  }
  element.focus();
  await user.keyboard("{Enter}");
  const listbox = await screen.findByRole("listbox");
  await user.click(within(listbox).getByRole("option", { name: optionName }));
}

type PermissionUser = ReturnType<typeof userEvent.setup>;

const PERMISSION_MODE_NAMES = [
  "Supervised",
  "Auto-Accept Edits",
  "Auto",
  "Full Access",
] as const;

const PERMISSION_DESCRIPTIONS: Record<string, string> = {
  Supervised: "Ask before every tool action.",
  "Auto-Accept Edits": "Allow file edits without asking.",
  Auto: "Allow tool actions without asking, with workspace safeguards.",
  "Full Access": "Skip all permission checks.",
};

function namePattern(name: string | RegExp): RegExp {
  if (name instanceof RegExp) return name;
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`^${escaped}(?:\\s|$)`, "i");
}

function permissionSegments(): HTMLElement[] {
  return PERMISSION_MODE_NAMES.map((name) =>
    screen.getByRole("button", { name: namePattern(name) }),
  );
}

function permissionsPopover(): HTMLElement {
  return screen.getByRole("dialog", { name: "Permissions" });
}

function expectSelectedMode(name: string): void {
  for (const mode of PERMISSION_MODE_NAMES) {
    expect(
      screen.getByRole("button", { name: namePattern(mode) }),
      mode,
    ).toHaveAttribute("aria-pressed", mode === name ? "true" : "false");
  }
}

function expectDetail(name: string, description: string): void {
  expect(permissionsPopover()).toHaveTextContent(name);
  const escaped = description.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  expect(
    screen.queryAllByText(new RegExp(escaped, "i")),
    description,
  ).toHaveLength(1);
}

async function openPermissions(user: PermissionUser): Promise<void> {
  const trigger =
    screen.queryByRole("button", { name: "Local Permissions" }) ??
    screen.queryByRole("button", { name: namePattern("Permissions") });
  if (!trigger) {
    throw new Error("composer Permissions trigger is missing");
  }
  if (trigger.getAttribute("aria-expanded") !== "true") {
    await user.click(trigger);
  }
}

async function tryActivate(
  user: PermissionUser,
  entry: HTMLElement,
): Promise<void> {
  await user.click(entry);
  entry.focus();
  await user.keyboard("{Enter}");
  await user.keyboard(" ");
}

async function choosePermissions(
  user: PermissionUser,
  optionName: RegExp | string,
): Promise<void> {
  await openPermissions(user);
  const entry = screen.getByRole("button", { name: namePattern(optionName) });
  await user.click(entry);
}

async function clickActionEntry(
  user: ReturnType<typeof userEvent.setup>,
  name: RegExp,
): Promise<void> {
  const entry =
    screen.queryByRole("menuitem", { name }) ??
    screen.queryByRole("option", { name }) ??
    screen.queryByRole("button", { name }) ??
    screen.queryByText(name);
  if (!entry) {
    throw new Error(`action entry ${String(name)} is missing`);
  }
  await user.click(entry as HTMLElement);
}

async function clickProjectNewThread(
  user: ReturnType<typeof userEvent.setup>,
  projectName: string,
): Promise<void> {
  if (!screen.queryByRole("dialog", { name: "Project filter" })) {
    await user.click(screen.getByRole("button", { name: "Project filter" }));
  }
  const filter = await screen.findByRole("dialog", { name: "Project filter" });
  await user.click(
    await within(filter).findByRole("button", {
      name: `New thread in ${projectName}`,
    }),
  );
}

function enclosingElement(nodes: Array<Element | null>): HTMLElement {
  let candidate = nodes[0] as HTMLElement | null;
  while (candidate) {
    const current: HTMLElement = candidate;
    if (nodes.every((node) => node !== null && current.contains(node))) {
      return current;
    }
    candidate = current.parentElement;
  }
  throw new Error("no element contains the requested nodes");
}

function approvalCard(): HTMLElement {
  const heading = screen.getByRole("heading", { name: /approval/i });
  const card = heading.parentElement?.parentElement;
  if (!card) {
    throw new Error("approval card container is missing");
  }
  return card as HTMLElement;
}

const FIELD_PROGRESS = /^Question \d+ of \d+$/i;

/** The one questionnaire currently rendered, located by its own wrapper. */
function questionnairePanel(): HTMLElement {
  const panel = document.querySelector("[data-questionnaire]");
  if (!panel) {
    throw new Error("questionnaire panel is missing");
  }
  return panel as HTMLElement;
}

/** The current step label, or null for a single-question request. */
function fieldProgressText(): string | null {
  return screen.queryAllByText(FIELD_PROGRESS)[0]?.textContent ?? null;
}

/** Picks one offered option with the keyboard, as a reader would. */
async function selectOptionWithKeyboard(
  user: ReturnType<typeof userEvent.setup>,
  container: HTMLElement,
  label: string,
): Promise<void> {
  const target =
    within(container).queryByRole("button", { name: label }) ??
    within(container).getByText(label).closest<HTMLElement>("button,label");
  if (!target) {
    throw new Error(`option "${label}" is not an interactive row`);
  }
  target.focus();
  await user.keyboard("{ }");
  if (target.getAttribute("aria-pressed") !== "true") {
    await user.keyboard("{Enter}");
  }
}

function twoFieldQuestionApproval(): Approval {
  return approval({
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
            options: [{ id: "prod", label: "Production", value: "prod" }, "QA"],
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

function questionHistoryActivity(): Activity {
  return {
    activity_id: "act-question",
    thread_id: "thread-1",
    turn_id: "turn-1",
    kind: "user_question",
    summary: "Answered 2 questions",
    payload: {
      questions: [
        {
          id: "env",
          text: "Which environment should deploy?",
          answer: "prod",
        },
        {
          id: "why",
          text: "Explain the rollout rationale",
          answer: "because it is safe",
        },
      ],
      answers: ["prod", "because it is safe"],
    },
    created_at: 4,
  };
}

type FakeConnection = {
  hostId: string;
  status: string;
  descriptor: HostDescriptor;
  rpc: {
    status: string;
    descriptor: HostDescriptor;
    onEvent(listener: (frame: unknown) => void): () => void;
    onStatus(listener: (status: string) => void): () => void;
    connect(): Promise<HostDescriptor>;
    subscribeThread(threadId: string): Promise<unknown>;
    request(command: unknown): Promise<unknown>;
    respondApproval(...args: unknown[]): Promise<unknown>;
    respondActionApproval(...args: unknown[]): Promise<unknown>;
    close(): void;
    emit(frame: unknown): void;
  };
  http: FakeClient["http"];
  wsUrl: string;
};

type BootstrapHarness = {
  startMode: "hanging" | "immediate";
  rendered: boolean;
  startSettled: boolean;
  stores: BraidStoreApi[];
  connections: Map<string, FakeConnection>;
  unsubscribes: Array<{ hostId: string; kind: "event" | "status" }>;
  manager?: { replaceRemote(): void; removeRemote(): void };
  emit(hostId: string, frame: unknown): void;
};

function createBootstrapHarness(
  startMode: "hanging" | "immediate",
): BootstrapHarness {
  const h = {} as BootstrapHarness;
  Object.assign(h, {
    startMode,
    rendered: false,
    startSettled: false,
    stores: [],
    connections: new Map<string, FakeConnection>(),
    unsubscribes: [],
    emit: (hostId: string, frame: unknown) => {
      h.connections.get(hostId)?.rpc.emit(frame);
    },
  });
  return h;
}

function makeFakeConnection(
  h: BootstrapHarness,
  hostId: string,
): FakeConnection {
  const listeners = new Set<(frame: unknown) => void>();
  const statuses = new Set<(status: string) => void>();
  const descriptor: HostDescriptor = {
    ...hostDescriptor(),
    host_id: hostId,
    display_name: hostId,
    kind: hostId === "local-host" ? "local_embedded" : "remote_headless",
  };
  const base = createFakeClient();
  const http: FakeClient["http"] = {
    ...base.http,
    listProjects: vi.fn(async () => [project()]),
    listThreads: vi.fn(async () => [
      thread({
        thread_id: hostId === "local-host" ? "local-thread" : "remote-thread",
        title: hostId === "local-host" ? "Local thread" : "Remote thread",
      }),
    ]),
  };
  const rpc = {
    status: "connected",
    descriptor,
    onEvent: (listener: (frame: unknown) => void) => {
      listeners.add(listener);
      return () => {
        h.unsubscribes.push({ hostId, kind: "event" });
        listeners.delete(listener);
      };
    },
    onStatus: (listener: (status: string) => void) => {
      statuses.add(listener);
      return () => {
        h.unsubscribes.push({ hostId, kind: "status" });
        statuses.delete(listener);
      };
    },
    connect: vi.fn(async () => descriptor),
    subscribeThread: vi.fn(async (threadId: string) =>
      snapshotFor(thread({ thread_id: threadId, title: "Subscribed thread" })),
    ),
    request: vi.fn(async () => ({ status: "accepted", data: null })),
    respondApproval: vi.fn(async () => undefined),
    respondActionApproval: vi.fn(async () => undefined),
    close: vi.fn(() => {
      statuses.clear();
    }),
    emit: (frame: unknown) => {
      for (const listener of listeners) listener(frame);
    },
  };
  return {
    hostId,
    status: "connected",
    descriptor,
    rpc,
    http,
    wsUrl: `ws://${hostId}.test/ws/rpc`,
  };
}

async function importWorkbench(
  h: BootstrapHarness,
  options: { onboarded?: boolean } = {},
): Promise<void> {
  if (options.onboarded !== false) {
    // Existing workbench flows start on a device that already finished the
    // first-run agent guide; fresh-gate tests opt out with `onboarded: false`.
    let stored: Record<string, unknown> = {};
    try {
      const parsed: unknown = JSON.parse(
        window.localStorage.getItem("braid.preferences") ?? "{}",
      );
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        stored = parsed as Record<string, unknown>;
      }
    } catch {
      stored = {};
    }
    const currentSetup =
      stored.agentSetup &&
      typeof stored.agentSetup === "object" &&
      !Array.isArray(stored.agentSetup)
        ? (stored.agentSetup as Record<string, unknown>)
        : {};
    const completedAt = currentSetup.completedAt;
    if (
      typeof completedAt !== "number" ||
      !Number.isFinite(completedAt) ||
      completedAt <= 0
    ) {
      stored.agentSetup = { ...currentSetup, completedAt: 1 };
      window.localStorage.setItem("braid.preferences", JSON.stringify(stored));
    }
  }
  vi.resetModules();
  const root = document.createElement("div");
  root.id = "root";
  document.body.appendChild(root);

  class FakeManager {
    activeHost = "local-host";
    private readonly connections: Map<string, FakeConnection>;
    private readonly listeners = new Set<() => void>();

    constructor(_options?: unknown) {
      this.connections = new Map([
        ["local-host", makeFakeConnection(h, "local-host")],
        ["remote-1", makeFakeConnection(h, "remote-1")],
      ]);
      h.connections = this.connections;
      h.manager = this as unknown as NonNullable<BootstrapHarness["manager"]>;
    }

    get activeHostId(): string {
      return this.activeHost;
    }

    hosts(): FakeConnection[] {
      return [...this.connections.values()];
    }

    get(hostId: string): FakeConnection | undefined {
      return this.connections.get(hostId);
    }

    onUpdate(listener: () => void): () => void {
      this.listeners.add(listener);
      return () => {
        this.listeners.delete(listener);
      };
    }

    private notify(): void {
      for (const listener of this.listeners) listener();
    }

    select(hostId: string): boolean {
      if (!this.connections.has(hostId)) return false;
      this.activeHost = hostId;
      this.notify();
      return true;
    }

    async start(): Promise<void> {
      if (h.startMode === "hanging") {
        await new Promise<void>(() => undefined);
      }
      h.startSettled = true;
    }

    async refreshHosts(): Promise<void> {}

    pendingApprovals(): PendingHostApproval[] {
      return [];
    }

    pendingActionApprovals(): unknown[] {
      return [];
    }

    totalPendingApprovals(): number {
      return 0;
    }

    stop(): void {}

    replaceRemote(): void {
      const old = this.connections.get("remote-1");
      old?.rpc.close();
      this.connections.set("remote-1", makeFakeConnection(h, "remote-1"));
      this.notify();
    }

    removeRemote(): void {
      this.connections.get("remote-1")?.rpc.close();
      this.connections.delete("remote-1");
      this.notify();
    }
  }

  vi.doMock("react-dom/client", () => ({
    createRoot: () => ({
      render: (node: ReactNode) => {
        render(node);
        h.rendered = true;
      },
    }),
  }));
  vi.doMock("../../platform", () => ({
    platformMode: "desktop",
    getPlatform: vi.fn(async () => ({
      mode: "desktop",
      getLocalHostEndpoint: vi.fn(async () => ({
        host_id: "local-host",
        base_url: "http://127.0.0.1:1",
        ws_url: "ws://127.0.0.1:1",
      })),
      pickDirectory: vi.fn(async () => null),
      openInExternalEditor: vi.fn(async () => undefined),
      revealInFileManager: vi.fn(async () => undefined),
      windowControl: vi.fn(async () => undefined),
      updateTrayBadge: vi.fn(async () => undefined),
      updateTrayMenu: vi.fn(async () => undefined),
      onTrayAction: vi.fn(async () => () => undefined),
      showApprovalPopover: vi.fn(async () => undefined),
      hideApprovalPopover: vi.fn(async () => undefined),
      holdApprovalPopover: vi.fn(async () => undefined),
      getApprovalPopoverState: vi.fn(async () => []),
      resizeApprovalPopover: vi.fn(async () => undefined),
      openApprovalPopoverEntry: vi.fn(async () => undefined),
      onApprovalOpen: vi.fn(async () => () => undefined),
    })),
  }));
  vi.doMock("@braid/client-runtime", async (importOriginal) => {
    const actual =
      await importOriginal<typeof import("@braid/client-runtime")>();
    return {
      ...actual,
      createBraidStore: (...args: unknown[]) => {
        const store = (
          actual.createBraidStore as (...a: unknown[]) => BraidStoreApi
        )(...args);
        h.stores.push(store);
        return store;
      },
      HostManager: FakeManager,
    };
  });

  await import("../../main");
}

export type {
  AnyRecord,
  AppClient,
  BootstrapHarness,
  FakeClient,
  FakeConnection,
  PermissionUser,
  SubmitImplementation,
};
export {
  approval,
  approvalCard,
  asRecord,
  backgroundTaskSummary,
  bareResult,
  cascadeDescriptor,
  chooseLabelledOption,
  choosePermissions,
  chooseSource,
  clickActionEntry,
  clickProjectNewThread,
  createBootstrapHarness,
  createFakeClient,
  dispatched,
  effortDescriptor,
  enclosingElement,
  expectDetail,
  expectSelectedMode,
  expectSourcesModal,
  FIELD_PROGRESS,
  fieldProgressText,
  HOST_ID,
  hostDescriptor,
  hotSnapshot,
  importWorkbench,
  makeFakeConnection,
  namePattern,
  noProjectProject,
  openExistingFolderView,
  openPermissions,
  openSourcesModal,
  openThread,
  PERMISSION_DESCRIPTIONS,
  PERMISSION_MODE_NAMES,
  permissionSegments,
  permissionsPopover,
  persistedTurn,
  pickProjectRow,
  platformHarness,
  project,
  projectPicker,
  providerSummary,
  questionHistoryActivity,
  questionnairePanel,
  RESULT_DTO_METHODS,
  renderApp,
  SOURCES_FOOTER,
  seedThread,
  selectOptionWithKeyboard,
  snapshotFor,
  startNewProject,
  startNoProjectDraft,
  subagentCapabilities,
  subagentHistoryResult,
  subagentItem,
  subagentRun,
  subagentSummary,
  thread,
  tryActivate,
  turn,
  twoFieldQuestionApproval,
  useFolderView,
  workspaceFixture,
};
