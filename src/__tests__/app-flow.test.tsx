import { type BraidStoreApi, createBraidStore } from "@braid/client-runtime";
import type {
  ActionApprovalRespondResult,
  Activity,
  Approval,
  ApprovalOutcome,
  AttachmentInfo,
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
  PullRequestRecord,
  QueueReorderResult,
  QuickActionRunResult,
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
  TurnHotSnapshot,
  Workspace,
  WorkspaceCleanResult,
  WorkspaceMergeResult,
  WorktreeSetupAction,
  WorktreeSetupPayload,
} from "@braid/protocol-ts";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { type ReactNode, useEffect, useState } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  type Mock,
  vi,
} from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import { AgentLogo } from "../components/agentic/agent-logo";

const platformHarness = vi.hoisted(() => ({
  mode: "web" as "tauri" | "web",
  pickDirectory: vi.fn(async (): Promise<string | null> => null),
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
    openInExternalEditor: vi.fn(async () => undefined),
    revealInFileManager: vi.fn(async () => undefined),
    windowControl: vi.fn(async () => undefined),
    updateTrayBadge: vi.fn(async () => undefined),
    updateTrayMenu: vi.fn(async () => undefined),
    onTrayAction: vi.fn(async () => () => undefined),
  })),
}));

/** Derive the exact client type App expects without importing a brand name. */
type AppClient = Parameters<typeof App>[0]["client"];
type AnyRecord = Record<string, unknown>;

const HOST_ID = "local-host";

/** The nine host methods whose success payload is a bare domain DTO. */
const RESULT_DTO_METHODS = [
  "queued_turn_edit",
  "queued_turn_reorder",
  "queued_turn_promote_to_steer",
  "workspace_merge",
  "workspace_clean",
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
  return {
    host_id: HOST_ID,
    display_name: "Local Host",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: 1,
    available_providers: [
      providerSummary("codex"),
      providerSummary("claude"),
      opencode,
      acp,
    ],
    capabilities: {
      supports_pty: false,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: false,
      supports_attachments: false,
      max_attachment_bytes: 0,
      supports_sdk_bridge: false,
      supports_remote_fs: false,
      supports_diagnostics: false,
      supports_pr_sync: false,
      supports_handoff: false,
      supports_issue_sync: false,
    },
  };
}

/**
 * Descriptor for cascade tests: distinct provider and model labels make the
 * three columns and the composite selection key independently observable.
 */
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

/**
 * Descriptor for effort display tests: one model exposes all four lowercase
 * wire efforts and defaults to medium, so display and payload values differ.
 */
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

/**
 * Realistic bare DTO responses for the host's result-DTO methods. No receipt
 * envelope, so a consumer expecting `{ data }` cannot read them.
 */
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
    listFs: ReturnType<typeof vi.fn>;
    getBlob: ReturnType<typeof vi.fn>;
    pair: ReturnType<typeof vi.fn>;
  };
};

/** Protocol-shaped fake: a real Zustand store plus recorded RPC/HTTP calls. */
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
        async (file: File) =>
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

/** Selects an existing thread by its sidebar row title and waits for its detail. */
async function openThread(title: string) {
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: title }));
  await screen.findByRole("heading", { name: title });
}

/**
 * Unified Add Project modal contract: one dialog named `Add project` whose
 * `Sources` view offers `Search sources`, two source options and a keyboard
 * footer. These helpers assert the public boundary only.
 */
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

/**
 * The sidebar is always project-grouped. This helper remains for compatibility
 * with older test structure and is now a no-op.
 */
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
    ...overrides,
  };
}

function subagentSummary(
  overrides: Partial<SubagentSummary> = {},
): SubagentSummary {
  const summary: SubagentSummary & { prompt?: string } = {
    ...subagentRun(overrides),
  };
  delete summary.prompt;
  return summary;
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
  };
}

/** Locates the follow-up behavior toggle without depending on its UI primitive. */
function findFollowUpToggle(name: RegExp): HTMLElement | null {
  // The submit button can share the active mode label, so exclude submit
  // controls and keep the mode toggle (an aria-pressed button or checkbox).
  const buttons = screen
    .queryAllByRole("button", { name })
    .filter((element) => (element as HTMLButtonElement).type !== "submit");
  return (
    buttons[0] ??
    screen.queryByRole("checkbox", { name }) ??
    screen.queryByLabelText(name) ??
    null
  );
}

/** Locates a labelled composer control, native or Base UI, without a mode switch. */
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

/** The four aligned slots in fixed display order. */
function permissionSegments(): HTMLElement[] {
  return PERMISSION_MODE_NAMES.map((name) =>
    screen.getByRole("button", { name: namePattern(name) }),
  );
}

function permissionsPopover(): HTMLElement {
  const heading = screen.getByText("Permissions");
  return (heading.parentElement ?? heading) as HTMLElement;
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

/** Opens the composer Permissions popover and activates one mode slot. */
async function choosePermissions(
  user: PermissionUser,
  optionName: RegExp | string,
): Promise<void> {
  await openPermissions(user);
  const entry = screen.getByRole("button", { name: namePattern(optionName) });
  await user.click(entry);
}

/** Clicks an action-menu entry regardless of the primitive that renders it. */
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

/** Starts a thread from the remaining project-row entry point. */
async function clickProjectNewThread(
  user: ReturnType<typeof userEvent.setup>,
  projectName: string,
): Promise<void> {
  await user.click(
    await screen.findByRole("button", {
      name: `New thread in ${projectName}`,
    }),
  );
}

/** The checked Current branch entry in either menu or listbox form. */
function checkedCurrentBranch(): HTMLElement | null {
  return (
    screen.queryByRole("menuitemcheckbox", {
      name: /current branch/i,
      checked: true,
    }) ??
    screen.queryByRole("menuitemradio", {
      name: /current branch/i,
      checked: true,
    }) ??
    screen.queryByRole("option", { name: /current branch/i, selected: true }) ??
    null
  );
}

describe("relative activity labels", () => {
  it("formats every boundary bucket with local-time dates", async () => {
    // A dynamic import keeps this module loadable while the helper is still
    // missing; an absent named export becomes the intended assertion failure.
    const { formatRelativeActivity } = (await import(
      "../features/thread/ThreadListColumn"
    )) as unknown as {
      formatRelativeActivity: (updatedAt: number, nowMs: number) => string;
    };
    expect(typeof formatRelativeActivity).toBe("function");

    const now = new Date(2026, 0, 15, 12, 0, 0).getTime();
    const at = (
      year: number,
      month: number,
      day: number,
      hour = 12,
      minute = 0,
    ) => new Date(year, month, day, hour, minute, 0).getTime();

    expect(formatRelativeActivity(0, now)).toBe("");
    expect(formatRelativeActivity(-1, now)).toBe("");
    expect(formatRelativeActivity(now + 30_000, now)).toBe("now");
    expect(formatRelativeActivity(now - 59_999, now)).toBe("now");
    expect(formatRelativeActivity(now - 60_000, now)).toBe("1m");
    expect(formatRelativeActivity(now - 5 * 60_000, now)).toBe("5m");
    expect(formatRelativeActivity(now - 3 * 3_600_000, now)).toBe("3h");
    expect(formatRelativeActivity(now - 2 * 86_400_000, now)).toBe("2d");
    expect(formatRelativeActivity(now - 6 * 86_400_000, now)).toBe("6d");
    expect(formatRelativeActivity(at(2026, 0, 5), at(2026, 0, 15))).toBe(
      "Jan 5",
    );
    expect(formatRelativeActivity(at(2025, 11, 31), at(2026, 0, 15))).toBe(
      "Dec 31, 2025",
    );
  });
});

/** Nearest element that contains every given node, such as one question panel. */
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

/** The pending tool approval surface, located by its heading. */
function approvalCard(): HTMLElement {
  const heading = screen.getByRole("heading", { name: /approval/i });
  const card = heading.parentElement?.parentElement;
  if (!card) {
    throw new Error("approval card container is missing");
  }
  return card as HTMLElement;
}

/** Visible "N of 2" progress for a two-field question panel. */
const FIELD_PROGRESS = /\d+\s*(?:of|\/)\s*2/i;

/** Text of the first visible field progress, when the panel is mounted. */
function fieldProgressText(): string | null {
  return screen.queryAllByText(FIELD_PROGRESS)[0]?.textContent ?? null;
}

/**
 * Selects one offered option with the keyboard only. The panel may render its
 * choices as buttons or radio inputs, so the helper activates whichever control
 * is actually present and verifies the field progress advanced.
 */
async function selectOptionWithKeyboard(
  user: ReturnType<typeof userEvent.setup>,
  container: HTMLElement,
  label: string,
  progressBefore: string,
): Promise<void> {
  const radio = within(container).queryByRole("radio", { name: label });
  const target =
    radio ??
    within(container)
      .getByText(label)
      .closest<HTMLElement>("button,[role='option'],[role='radio'],label") ??
    within(container).getByText(label);
  target.focus();
  await user.keyboard("{ }");
  if (fieldProgressText() === progressBefore) {
    target.focus();
    await user.keyboard("{Enter}");
  }
}

/** A two-field structured question: one choice field and one free-text field. */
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

/** The resolved history activity the host commits with an answered question. */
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

describe("Braid workbench app flow", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("renders host identity and readiness in the composer without provider names in the sidebar", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(within(sidebar).queryByText("Local Host")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("codex")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("claude")).not.toBeInTheDocument();

    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
  });

  it("removes workspace mode, host switch and the workspace strip in browser mode", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });

    expect(document.getElementById("sidebar-workspace-mode")).toBeNull();
    expect(
      within(sidebar).queryByRole("checkbox", { name: /auto worktree/i }),
    ).not.toBeInTheDocument();
    expect(
      within(sidebar).getByRole("button", { name: "Approvals" }),
    ).toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    expect(
      within(sidebar).getByRole("button", { name: /settings/i }),
    ).toBeInTheDocument();

    const hide = within(sidebar).getByRole("button", { name: "Hide sidebar" });
    const strip = hide.parentElement as HTMLElement;
    expect(within(strip).queryByText("Workspace")).not.toBeInTheDocument();

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({ workspace_mode: "auto" }),
      ]),
    );
  });

  it("keeps the browser host as non-interactive composer status without HostSwitcher", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const header = sidebar.querySelector("header");
    if (!(header instanceof HTMLElement)) {
      throw new Error("header missing");
    }
    expect(within(header).queryByText("Local Host")).not.toBeInTheDocument();
    expect(within(header).queryByText("Ready")).not.toBeInTheDocument();
    expect(
      within(header).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    expect(
      within(header).getByRole("button", { name: "Braid home" }),
    ).toBeInTheDocument();

    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const composer = workspace.querySelector("form");
    if (!(composer instanceof HTMLElement)) {
      throw new Error("composer missing");
    }
    expect(within(composer).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(composer).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
    expect(
      within(composer).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    expect(
      within(composer).queryByRole("listbox", { name: "Hosts" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("host-switcher")).not.toBeInTheDocument();
  });

  it("renders one grouped sidebar beside the workspace", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const projectB: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [thread({ thread_id: "thread-alpha", title: "Alpha thread" })]
        : [
            thread({
              thread_id: "thread-beta",
              project_id: "proj-2",
              title: "Beta thread",
            }),
          ],
    );

    renderApp(client);

    const sidebars = await screen.findAllByRole("complementary");
    expect(sidebars).toHaveLength(1);
    const sidebar = sidebars[0]!;
    await useFolderView(user, sidebar);
    expect(screen.getByRole("complementary", { name: /projects/i })).toBe(
      sidebar,
    );
    expect(within(sidebar).queryByText("Local Host")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Ready")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("codex")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("claude")).not.toBeInTheDocument();
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
    expect(sidebar).not.toContainElement(workspace);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();

    const otherRow = within(sidebar).getByRole("button", { name: "other" });
    await user.click(otherRow);
    expect(otherRow).toHaveAttribute("aria-expanded", "false");
    await user.click(otherRow);
    expect(otherRow).toHaveAttribute("aria-expanded", "true");
    expect(await within(sidebar).findByText("Beta thread")).toBeInTheDocument();
    expect(within(sidebar).getByText("Alpha thread")).toBeInTheDocument();

    const betaThreadButton = within(sidebar).getByRole("button", {
      name: "Beta thread",
    });
    await user.click(betaThreadButton);
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Beta thread"),
    ).toBeInTheDocument();
  });

  it("groups threads under projects with one card per thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alphaThreads = [
      thread({ thread_id: "thread-a1", title: "Alpha one", status: "idle" }),
      thread({ thread_id: "thread-a2", title: "Alpha two", status: "working" }),
    ];
    const betaThreads = [
      thread({
        thread_id: "thread-b1",
        project_id: "proj-2",
        title: "Beta one",
      }),
    ];
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? alphaThreads : betaThreads,
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);

    const braidRow = await within(sidebar).findByRole("button", {
      name: "braid",
    });
    const otherRow = await within(sidebar).findByRole("button", {
      name: "other",
    });
    expect(braidRow).toHaveAttribute("data-project-id", "proj-1");
    expect(otherRow).toHaveAttribute("data-project-id", "proj-2");
    expect(within(braidRow).queryByText("2")).not.toBeInTheDocument();
    expect(within(otherRow).queryByText("1")).not.toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("checkbox", { name: /auto worktree/i }),
    ).not.toBeInTheDocument();

    let cards = sidebar.querySelectorAll("[data-thread-card]");
    expect(cards).toHaveLength(3);
    expect([...cards].map((card) => card.getAttribute("aria-label"))).toEqual([
      "Alpha one",
      "Alpha two",
      "Beta one",
    ]);

    await user.click(braidRow);
    expect(braidRow).toHaveAttribute("aria-expanded", "false");
    cards = sidebar.querySelectorAll("[data-thread-card]");
    expect(cards).toHaveLength(1);
    expect(cards[0]).toHaveAttribute("aria-label", "Beta one");
    expect(within(sidebar).queryByText("Alpha one")).not.toBeInTheDocument();

    await user.click(braidRow);
    expect(braidRow).toHaveAttribute("aria-expanded", "true");
    expect(within(sidebar).getByText("Alpha one")).toBeInTheDocument();
    expect(within(sidebar).getByText("Beta one")).toBeInTheDocument();

    const settings = within(sidebar).getByRole("button", { name: /settings/i });
    expect(settings).toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
  });

  it("lets one project collapse without changing selection and expands on a second click", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [thread({ thread_id: "thread-a", title: "Alpha" })]
        : [
            thread({
              thread_id: "thread-b",
              project_id: "proj-2",
              title: "Beta",
            }),
          ],
    );

    renderApp(client);
    await openThread("Alpha");
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const braidRow = await within(sidebar).findByRole("button", {
      name: "braid",
    });
    const otherRow = await within(sidebar).findByRole("button", {
      name: "other",
    });
    const pane = () =>
      within(screen.getByRole("region", { name: /thread workspace/i }));
    expect(braidRow).toHaveAttribute("aria-expanded", "true");
    expect(otherRow).toHaveAttribute("aria-expanded", "true");
    expect(within(sidebar).getByText("Alpha")).toBeInTheDocument();
    expect(within(sidebar).getByText("Beta")).toBeInTheDocument();

    await user.click(braidRow);
    expect(braidRow).toHaveAttribute("aria-expanded", "false");
    expect(pane().getByText("Alpha")).toBeInTheDocument();
    expect(within(sidebar).queryByText("Alpha")).not.toBeInTheDocument();
    expect(within(sidebar).getByText("Beta")).toBeInTheDocument();

    await user.click(otherRow);
    expect(otherRow).toHaveAttribute("aria-expanded", "false");
    expect(pane().getByText("Alpha")).toBeInTheDocument();
    expect(within(sidebar).queryByText("Beta")).not.toBeInTheDocument();

    await user.click(otherRow);
    expect(otherRow).toHaveAttribute("aria-expanded", "true");
    expect(braidRow).toHaveAttribute("aria-expanded", "false");
    expect(pane().getByText("Alpha")).toBeInTheDocument();
    expect(pane().queryByText("Beta")).not.toBeInTheDocument();

    const betaThreadButton = within(sidebar).getByRole("button", {
      name: "Beta",
    });
    await user.click(betaThreadButton);
    expect(pane().getByText("Beta")).toBeInTheDocument();
  });

  it("selects both project and conversation from a card in another project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const beta = thread({
      thread_id: "thread-b",
      project_id: "proj-2",
      title: "Beta",
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [thread({ thread_id: "thread-a", title: "Alpha" })]
        : [beta],
    );
    seedThread(client, beta, {
      turns: [persistedTurn({ thread_id: "thread-b", status: "completed" })],
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const otherRow = await within(sidebar).findByRole("button", {
      name: "other",
    });
    const betaCard = within(sidebar)
      .getByText("Beta")
      .closest("[data-thread-card]") as HTMLElement | null;
    expect(betaCard).not.toBeNull();
    const betaButton = within(betaCard!).getByRole("button", { name: "Beta" });

    await user.click(betaButton);

    expect(otherRow).toHaveAttribute("aria-expanded", "true");
    expect(betaCard).toHaveAttribute("aria-current", "true");
    // AC-006: no composer project context control in a thread detail view;
    // the project breadcrumb carries the selected thread's project.
    expect(
      screen.queryByRole("button", { name: /^project$/i }),
    ).not.toBeInTheDocument();
    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(pane).getByText("Beta")).toBeInTheDocument();
    expect(within(pane).getByText("other")).toBeInTheDocument();
  });

  it("renders only the title and activity time even on a decorated conversation", async () => {
    const client = createFakeClient();
    const decorated = thread({
      thread_id: "thread-decorated",
      title: "Decorated",
      status: "working",
      queue_held: true,
      updated_at: Date.now(),
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([decorated]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ branch_name: "braid/decorated", status: "cleaned" }),
    ]);
    seedThread(client, decorated, {
      queued: [turn({ turn_id: "turn-queued", thread_id: "thread-decorated" })],
    });
    client.store.applyEvent(client.hostId, {
      seq: 2,
      stream_id: "thread-decorated",
      event: {
        type: "pull_requests_updated",
        thread_id: "thread-decorated",
        pull_requests: [
          {
            number: 7,
            title: "Decorated stack",
            state: "open",
            head_branch: "feat/a",
            base_branch: "main",
            stack_order: 1,
            url: "https://github.com/org/repo/pull/7",
          } satisfies PullRequestRecord,
        ],
      },
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const card = within(sidebar)
      .getByText("Decorated")
      .closest("[data-thread-card]") as HTMLElement | null;
    expect(card).not.toBeNull();
    expect(
      within(card!).getByRole("button", { name: "Decorated" }),
    ).toHaveAttribute("aria-label", "Decorated");
    expect(card).toHaveTextContent("now");
    expect(card!.textContent).not.toMatch(
      /working|queue held|queued|braid\/decorated|cleaned|#7|refresh/i,
    );
  });

  it("renders conversations newest first and selects the newest by default", async () => {
    const oldest = thread({
      thread_id: "thread-old",
      title: "Oldest",
      updated_at: 100,
    });
    const middle = thread({
      thread_id: "thread-middle",
      title: "Middle",
      updated_at: 200,
    });
    const newest = thread({
      thread_id: "thread-newest",
      title: "Newest",
      updated_at: 300,
    });
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([oldest, middle, newest]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const cards = sidebar.querySelectorAll("[data-thread-card]");
    expect([...cards].map((card) => card.getAttribute("aria-label"))).toEqual([
      "Newest",
      "Middle",
      "Oldest",
    ]);
    await openThread("Newest");
    expect(cards[0]).toHaveAttribute("aria-current", "true");

    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(pane).getByText("Newest")).toBeInTheDocument();
  });

  it("expands a collapsed selected project before showing a New Thread card", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-existing", title: "Existing" }),
    ]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const braidRow = await within(sidebar).findByRole("button", {
      name: "braid",
    });
    expect(braidRow).toHaveAttribute("aria-expanded", "true");
    await user.click(braidRow);
    expect(braidRow).toHaveAttribute("aria-expanded", "false");
    expect(within(sidebar).queryByText("Existing")).not.toBeInTheDocument();

    await clickProjectNewThread(user, "braid");

    expect(braidRow).toHaveAttribute("aria-expanded", "true");
    expect(
      await within(sidebar).findByText("Auth refactor"),
    ).toBeInTheDocument();
    expect(within(sidebar).getByText("Existing")).toBeInTheDocument();
  });

  it("Add project opens the keyboard-driven Sources modal instead of an inline form", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const addButton = within(sidebar).getByRole("button", {
      name: "Add project",
    });
    expect(document.getElementById("add-project-form")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();

    const dialog = await openSourcesModal(user, addButton);
    expect(
      within(dialog).queryByLabelText("Project name"),
    ).not.toBeInTheDocument();
    expect(
      within(dialog).queryByLabelText(/directory path/i),
    ).not.toBeInTheDocument();
    expect(document.getElementById("add-project-form")).toBeNull();
  });

  it("advances the relative label on the 60-second tick", async () => {
    const startMs = new Date(2026, 0, 15, 12, 0, 0).getTime();
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(startMs);
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      const client = createFakeClient();
      client.store.setHostDescriptor(client.hostId, hostDescriptor());
      client.http.listProjects.mockResolvedValue([project()]);
      client.http.listThreads.mockResolvedValue([
        thread({ updated_at: startMs }),
      ]);

      renderApp(client);
      const sidebar = await screen.findByRole("complementary", {
        name: /projects/i,
      });
      const card = (await within(sidebar).findByText("Auth refactor")).closest(
        "[data-thread-card]",
      ) as HTMLElement | null;
      expect(card).not.toBeNull();
      expect(within(card!).getByText("now")).toBeInTheDocument();

      act(() => {
        nowSpy.mockReturnValue(startMs + 60_000);
        vi.advanceTimersByTime(60_000);
      });
      expect(within(card!).getByText("1m")).toBeInTheDocument();
      expect(within(card!).queryByText("now")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
      nowSpy.mockRestore();
    }
  });

  it("sidebar toggle hides and restores navigation", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);

    renderApp(client);

    const navigation = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(navigation).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Hide sidebar" }));
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Show sidebar" }));
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
  });

  it("collapses the desktop sidebar, persists it and restores it on a fresh render", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    const mounted = renderApp(client);
    expect(
      await screen.findByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    const collapse = screen.getByRole("button", { name: "Collapse sidebar" });
    expect(collapse).toBeInTheDocument();
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).not.toMatchObject({
      layout: { sidebarCollapsed: true },
    });

    await user.click(collapse);
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Show sidebar" }),
    ).toBeInTheDocument();
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).toMatchObject({
      layout: { sidebarCollapsed: true },
    });
    expect(localStorage.getItem("braid.preferences") ?? "").not.toMatch(
      /token|secret/i,
    );

    mounted.unmount();
    const fresh = createFakeClient();
    fresh.store.setHostDescriptor(fresh.hostId, hostDescriptor());
    fresh.http.listProjects.mockResolvedValue([project()]);
    fresh.http.listThreads.mockResolvedValue([thread()]);
    renderApp(fresh);
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Show sidebar" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Show sidebar" }));
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    await user.keyboard("{Control>}b{/Control}");
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();
    await user.keyboard("{Control>}b{/Control}");
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
  });

  it("exposes a resizable sidebar separator whose double click resets the width", async () => {
    localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ layout: { sidebarPercent: 30 } }),
    );
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await screen.findByRole("complementary", { name: /projects/i });
    const separator = screen.getByRole("separator", { name: "Resize sidebar" });
    expect(separator).toHaveAttribute("data-sidebar-resize", "true");
    expect(
      (
        JSON.parse(localStorage.getItem("braid.preferences") ?? "{}").layout ??
        {}
      ).sidebarPercent,
    ).toBe(30);

    fireEvent.doubleClick(separator);
    await waitFor(() => {
      const percent = (
        JSON.parse(localStorage.getItem("braid.preferences") ?? "{}").layout ??
        {}
      ).sidebarPercent;
      // A reset either writes the default or clears the override; both restore
      // the default width. True pointer dragging belongs to the browser E2E.
      expect([19, undefined]).toContain(percent);
    });
  });

  it("drives Back, Forward, Braid home and Alt arrows over thread selections", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alpha = thread({
      thread_id: "thread-a",
      title: "Alpha thread",
      updated_at: 20,
    });
    const beta = thread({
      thread_id: "thread-b",
      project_id: "proj-2",
      title: "Beta thread",
      updated_at: 10,
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const back = screen.getByRole("button", { name: "Back" });
    const forward = screen.getByRole("button", { name: "Forward" });
    const home = screen.getByRole("button", { name: "Braid home" });
    const projectContext = async (name: string) => {
      const pane = await screen.findByRole("region", {
        name: /thread workspace/i,
      });
      expect(within(pane).getAllByText(name).length).toBeGreaterThan(0);
    };
    expect(back).toBeDisabled();
    expect(forward).toBeDisabled();
    expect(home).toBeInTheDocument();
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();
    await openThread("Alpha thread");

    await user.click(
      within(sidebar).getByRole("button", { name: "Beta thread" }),
    );
    const threadPane = () =>
      screen.findByRole("region", { name: /thread workspace/i });
    expect(
      await within(await threadPane()).findByText("Beta thread"),
    ).toBeInTheDocument();
    await projectContext("other");
    expect(back).toBeEnabled();

    await user.click(back);
    expect(
      await within(await threadPane()).findByText("Alpha thread"),
    ).toBeInTheDocument();
    await projectContext("braid");
    expect(client.subscribeThread).toHaveBeenCalledWith("thread-a");
    expect(forward).toBeEnabled();

    await user.keyboard("{Alt>}{ArrowRight}{/Alt}");
    expect(
      await within(await threadPane()).findByText("Beta thread"),
    ).toBeInTheDocument();
    await projectContext("other");

    await user.keyboard("{Alt>}{ArrowLeft}{/Alt}");
    expect(
      await within(await threadPane()).findByText("Alpha thread"),
    ).toBeInTheDocument();

    await user.click(home);
    expect(
      screen.getByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    expect(back).toBeEnabled();
  });

  it("exposes Settings and Approvals in the sidebar footer", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(
      within(sidebar).getByRole("button", { name: "Settings" }),
    ).toBeInTheDocument();
    await user.click(
      within(sidebar).getByRole("button", { name: "Approvals" }),
    );
    expect(
      await screen.findByRole("region", { name: "Approval inbox" }),
    ).toBeInTheDocument();
  });

  it("creates_project_and_thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    const addButton = await screen.findByRole("button", {
      name: "Add project",
    });
    const dialog = await openSourcesModal(user, addButton);
    await openExistingFolderView(user, dialog);
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/work/braid",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create project" }),
    );

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith(
        expect.objectContaining({ name: "braid", root_path: "/work/braid" }),
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    expect(screen.queryByLabelText("Project name")).not.toBeInTheDocument();

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(
      await screen.findByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
  });

  it("Add project dialog stays closed until activated even with no projects", async () => {
    const user = userEvent.setup();
    const withProject = createFakeClient();
    withProject.store.setHostDescriptor(withProject.hostId, hostDescriptor());
    withProject.http.listProjects.mockResolvedValue([project()]);
    withProject.http.listThreads.mockResolvedValue([thread()]);

    const mounted = renderApp(withProject);

    expect(
      await screen.findByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: /add project/i }),
    );
    expect(await screen.findByRole("dialog")).toBeInTheDocument();

    mounted.unmount();

    const empty = createFakeClient();
    empty.store.setHostDescriptor(empty.hostId, hostDescriptor());
    renderApp(empty);
    const emptySidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    await user.click(
      within(emptySidebar).getByRole("button", { name: /add project/i }),
    );
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  it("composer model list groups by agent tool and keeps the submit payload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = cascadeDescriptor();
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);

    const modelTrigger = screen.getByRole("button", { name: "Models" });
    expect(
      within(modelTrigger).getByRole("img", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(modelTrigger).toHaveTextContent("codex model");
    await user.click(modelTrigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    const models = screen.getByRole("listbox", { name: "Models" });
    // The Claude Code agent is a column-1 option, not a heading in a flat list.
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    expect(
      within(models).getByRole("option", { name: "Sonnet" }),
    ).toBeInTheDocument();
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));
    expect(
      within(modelTrigger).getByRole("img", { name: "Claude" }),
    ).toBeInTheDocument();
    expect(modelTrigger).toHaveTextContent("Sonnet");
    expect(modelTrigger).not.toHaveTextContent("Claude Code");
    // A model click loads that model's efforts and keeps the picker open.
    const openedEfforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    for (const label of ["Minimal", "High"]) {
      expect(
        within(openedEfforts).getByRole("option", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      within(openedEfforts).queryByRole("option", { name: "Default" }),
    ).not.toBeInTheDocument();
    // The provider's own default is annotated on its level, not a separate row.
    expect(
      within(
        within(openedEfforts).getByRole("option", { name: "Minimal" }),
      ).getByText("Default"),
    ).toBeInTheDocument();
    expect(
      within(openedEfforts).queryByRole("option", { name: "Medium" }),
    ).not.toBeInTheDocument();

    expect(modelTrigger).toHaveTextContent("Minimal");
    expect(document.getElementById("composer-reasoning")).toBeNull();

    // Choosing an effort closes the picker.
    await user.click(
      within(openedEfforts).getByRole("option", { name: "High" }),
    );
    expect(modelTrigger).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    const permissionsTrigger = screen.getByRole("button", {
      name: "Local Permissions",
    });
    expect(permissionsTrigger).toHaveTextContent("Supervised");
    await choosePermissions(user, "Full Access");
    expect(permissionsTrigger).toHaveTextContent("Full Access");
    expect(screen.queryByText("Permissions")).not.toBeInTheDocument();
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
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
        interaction_mode: "normal",
        permission_mode: "full_access",
      }),
    );
  });

  it("Agents column shows a brand mark per provider and a generic mark for ACP agents", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client);

    renderApp(client);
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });

    const logoOf = (optionName: string): Element => {
      const option = within(agents).getByRole("option", { name: optionName });
      const mark = option.querySelector("[data-agent-logo]");
      expect(
        mark,
        `${optionName} must expose a decorative brand mark`,
      ).not.toBeNull();
      return mark!;
    };

    const codex = logoOf("Codex");
    expect(codex).toHaveAttribute("data-agent-logo", "codex");
    expect(codex).toHaveAttribute("aria-hidden", "true");
    expect(logoOf("Claude")).toHaveAttribute("data-agent-logo", "claude");
    expect(logoOf("OpenCode")).toHaveAttribute("data-agent-logo", "opencode");
    const acp = logoOf("My ACP Agent");
    expect(acp).toHaveAttribute("data-agent-logo", "generic");
    expect(acp).toHaveAttribute("aria-hidden", "true");
  });

  it("composer trigger shows a labeled brand mark with the model name and follows provider changes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    codex.display_name = "Codex";
    codex.models = [
      {
        model_id: "codex-model-1",
        display_name: "GPT-6-Luna",
        reasoning_efforts: ["medium"],
        default_reasoning_effort: "medium",
      },
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);
    const trigger = document.getElementById("composer-model") as HTMLElement;

    expect(
      within(trigger).getByRole("img", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(trigger).toHaveTextContent("GPT-6-Luna");
    expect(trigger).not.toHaveTextContent("Codex");

    await user.click(trigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    expect(
      within(trigger).getByRole("img", { name: "Claude" }),
    ).toBeInTheDocument();
    expect(trigger).toHaveTextContent("Sonnet");
    expect(trigger).not.toHaveTextContent("GPT-6-Luna");
    expect(trigger).not.toHaveTextContent("Claude Code");
  });

  it("model cascade keeps its three regions mounted and steady across agent switches", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const longLabel =
      "Claude Sonnet 4.5 extended thinking with a very long display name for cascade";
    const descriptor = cascadeDescriptor();
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!claude) {
      throw new Error("fixture claude provider missing");
    }
    claude.models = [
      {
        model_id: "claude-model-long",
        display_name: longLabel,
        reasoning_efforts: ["minimal", "high"],
        default_reasoning_effort: "minimal",
      },
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);

    const modelTrigger = screen.getByRole("button", { name: "Models" });
    await user.click(modelTrigger);

    const agents = await screen.findByRole("listbox", { name: "Agents" });
    const models = screen.getByRole("listbox", { name: "Models" });
    const panel = agents.parentElement?.parentElement as HTMLElement;
    expect(panel).toBeTruthy();

    const effortPresent = () =>
      Boolean(
        within(panel).queryByRole("listbox", { name: "Thinking effort" }) ??
          within(panel).queryByRole("group", { name: "Thinking effort" }) ??
          within(panel).queryByText("Thinking effort"),
      );
    const heightDeclaration = () => {
      const inline = panel.style.height || "";
      const fixedClass =
        [...panel.classList].find((token) => /^h-(\d+|\[)/.test(token)) ?? "";
      return `${inline}|${fixedClass}`;
    };

    expect(
      effortPresent(),
      "Thinking effort region must be mounted when the picker opens with no model hovered",
    ).toBe(true);
    const heightAtOpen = heightDeclaration();

    await user.hover(
      within(agents).getByRole("option", { name: /Claude Code/ }),
    );
    expect(
      within(models).queryByRole("option", { name: longLabel }),
      "hovering an agent row must not swap the model rows",
    ).not.toBeInTheDocument();

    await user.click(within(agents).getByRole("option", { name: /Favorites/ }));
    expect(
      effortPresent(),
      "all three regions must stay mounted after switching to Favorites",
    ).toBe(true);
    expect(heightDeclaration()).toBe(heightAtOpen);

    await user.click(
      within(agents).getByRole("option", { name: /Claude Code/ }),
    );
    expect(
      effortPresent(),
      "all three regions must stay mounted after switching to another agent",
    ).toBe(true);
    expect(heightDeclaration()).toBe(heightAtOpen);

    const longRow = within(models).getByRole("option", { name: longLabel });
    expect(longRow).toHaveTextContent(longLabel);
    const exposesFullLabel = [
      longRow,
      ...Array.from(longRow.querySelectorAll("*")),
    ].some((element) => element.getAttribute("title") === longLabel);
    expect(
      exposesFullLabel,
      "the long model row must expose its complete label through a title attribute",
    ).toBe(true);

    await user.click(longRow);
    expect(modelTrigger).toHaveTextContent(longLabel);
  });

  it("workspace top bar shows the breadcrumb and actions without provider context", async () => {
    const client = createFakeClient();
    const longTitle =
      "Refactor every shared module and keep the rollback path intact";
    const renderWithTitle = (title: string) => {
      const seeded = createFakeClient();
      seeded.store.setHostDescriptor(seeded.hostId, hostDescriptor());
      seeded.http.listProjects.mockResolvedValue([project()]);
      seeded.http.listThreads.mockResolvedValue([
        thread({ title, status: "idle" }),
      ]);
      seeded.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
      return renderApp(seeded);
    };

    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Auth refactor", status: "idle" }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    const mounted = renderApp(client);
    await openThread("Auth refactor");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const breadcrumbProject = within(workspace).getAllByText("braid")[0]!;
    const breadcrumbTitle = within(workspace).getByText("Auth refactor");
    const status = within(workspace).getByText("Idle");
    expect(
      breadcrumbProject.compareDocumentPosition(breadcrumbTitle) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      breadcrumbTitle.compareDocumentPosition(status) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      within(workspace).queryByText("codex-model-1"),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: "Review" }),
    ).toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: /rename/i }),
    ).toBeInTheDocument();
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    expect(within(sidebar).queryByText("Local Host")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Ready")).not.toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();

    mounted.unmount();
    renderWithTitle(longTitle);
    await openThread(longTitle);
    const longWorkspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(
      within(longWorkspace).getByRole("button", { name: /review/i }),
    ).toBeInTheDocument();
    expect(
      within(longWorkspace).getByRole("button", { name: /rename/i }),
    ).toBeInTheDocument();
  });

  it("empty workspace offers the brand greeting and a new thread action", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);

    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(
      within(workspace).getByText(/what should we build today/i),
    ).toBeInTheDocument();
    const brand =
      within(workspace).queryByLabelText("Braid") ??
      within(workspace).queryByRole("img", { name: "Braid" }) ??
      within(workspace).queryByText("Braid");
    expect(brand).not.toBeNull();
    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
  });

  it("timeline separates user assistant and tool activity in one turn", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Hierarchy" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-hierarchy",
            user_message: { text: "please refactor", attachments: [] },
            assistant_message: "refactor done",
            tool_calls: [
              {
                tool_call_id: "tool-hierarchy",
                name: "shell",
                status: "completed",
                output_preview: "ran a command",
                blob_sha256: null,
              },
            ],
            checkpoint_id: null,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread({ title: "Hierarchy" })]);

    renderApp(client);
    await openThread("Hierarchy");
    expect(await screen.findByText("please refactor")).toBeInTheDocument();
    const turnRoot = document.querySelector('[data-turn-id="turn-hierarchy"]');
    expect(turnRoot).not.toBeNull();
    const root = turnRoot as HTMLElement;
    expect(root.querySelectorAll('[data-message-author="user"]')).toHaveLength(
      1,
    );
    const assistant = root.querySelectorAll(
      '[data-message-author="assistant"]',
    );
    expect(assistant).toHaveLength(1);
    expect(assistant[0]).toHaveTextContent("refactor done");
    expect(
      within(assistant[0] as HTMLElement).queryByText("please refactor"),
    ).not.toBeInTheDocument();
    // Tool evidence is collapsed behind a work-log summary by default; expand
    // it before asserting the individual tool preview is visible.
    const summary = within(root).getByRole("button", {
      name: /work log|work summary|tool activity|tool calls|tools|activities/i,
    });
    await user.click(summary);
    expect(within(root).getByText("ran a command")).toBeInTheDocument();
    const actions = root.querySelector("[data-turn-actions]");
    expect(actions).not.toBeNull();
    expect(
      within(actions as HTMLElement).getByRole("button", {
        name: /restore conversation to this turn/i,
      }),
    ).toBeInTheDocument();
  });

  it("composer project switch keeps each thread in its own project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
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
    client.http.listProjects.mockResolvedValue([project(), projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();

    const projectContext = (): string => {
      const control =
        screen.queryByRole("combobox", { name: /^project$/i }) ??
        screen.queryByRole("button", { name: /^project$/i }) ??
        screen.queryByLabelText(/^project$/i);
      if (!control) throw new Error("composer Project control is missing");
      return control instanceof HTMLSelectElement
        ? (control.selectedOptions[0]?.textContent ?? "")
        : (control.textContent ?? "");
    };

    // The project control belongs to the home draft composer (AC-007).
    await user.click(screen.getByRole("button", { name: "Braid home" }));
    await chooseLabelledOption(user, /^project$/i, /other/i);
    expect(await within(sidebar).findByText("Beta thread")).toBeInTheDocument();
    expect(within(sidebar).getByText("Alpha thread")).toBeInTheDocument();
    expect(projectContext()).toContain("other");

    await chooseLabelledOption(user, /^project$/i, /braid/i);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();
    expect(within(sidebar).getByText("Beta thread")).toBeInTheDocument();
    expect(projectContext()).toContain("braid");

    const commands = client.submit.mock.calls.map(
      ([command]) => asRecord(command) ?? {},
    );
    expect(
      commands.filter(
        (command) =>
          command.method === "thread_rename" ||
          command.method === "thread_create",
      ),
    ).toHaveLength(0);
    expect(
      commands.some(
        (command) =>
          typeof command.project_id === "string" && "thread_id" in command,
      ),
    ).toBe(false);
    const stored = client.store.getState().hosts[client.hostId];
    expect(
      stored?.threads.find((item) => item.thread_id === "thread-alpha")
        ?.project_id,
    ).toBe("proj-1");
    expect(
      stored?.threads.find((item) => item.thread_id === "thread-beta")
        ?.project_id,
    ).toBe("proj-2");
  });

  it("AC-006: thread detail hides the composer top context bar for existing and zero-turn threads", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    const existing = thread({
      thread_id: "thread-existing",
      title: "Existing work",
      updated_at: 2,
    });
    const fresh = thread({
      thread_id: "thread-fresh",
      title: "Fresh thread",
      updated_at: 3,
    });
    client.http.listThreads.mockResolvedValue([existing, fresh]);
    client.http.listTurns.mockImplementation(async (threadId: string) =>
      threadId === "thread-existing"
        ? [
            {
              ...turn(),
              turn_id: "turn-existing",
              thread_id: "thread-existing",
              status: "completed",
            },
          ]
        : [],
    );

    seedThread(client, existing, {
      turns: [
        persistedTurn({
          thread_id: "thread-existing",
          turn_id: "turn-existing",
        }),
      ],
    });
    // Zero turns but an active hot snapshot still makes the thread underway.
    seedThread(client, fresh, { hot: hotSnapshot({ turn_id: "turn-fresh" }) });

    renderApp(client);

    await openThread("Existing work");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(within(workspace).getByText("Existing work")).toBeInTheDocument(),
    );
    const composer = screen
      .getByPlaceholderText("Ask anything, @ to mention, / for actions")
      .closest("form") as HTMLElement;
    expect(within(composer).queryByLabelText("Host")).not.toBeInTheDocument();
    expect(within(composer).queryByText("Local Host")).not.toBeInTheDocument();
    expect(
      within(composer).queryByLabelText("Project"),
    ).not.toBeInTheDocument();
    expect(within(composer).queryByLabelText("Branch")).not.toBeInTheDocument();

    await openThread("Fresh thread");
    await waitFor(() =>
      expect(
        within(
          screen.getByRole("region", { name: /thread workspace/i }),
        ).getByText("Fresh thread"),
      ).toBeInTheDocument(),
    );
    const freshComposer = screen
      .getByPlaceholderText("Ask anything, @ to mention, / for actions")
      .closest("form") as HTMLElement;
    expect(
      within(freshComposer).queryByLabelText("Host"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByText("Local Host"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByLabelText("Project"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByLabelText("Branch"),
    ).not.toBeInTheDocument();
  });

  it("AC-007: home draft composer keeps Host/Project/Branch controls functional", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);

    expect(
      await screen.findByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    // Browser mode keeps the Host slot a non-interactive status display, but
    // the active name and readiness dot remain visible next to the other controls.
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
    expect(within(workspace).getByLabelText("Project")).toBeInTheDocument();
    // Branch is offered once the draft targets a registered project.
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    expect(within(workspace).getByLabelText("Branch")).toBeInTheDocument();

    const projectTrigger = await screen.findByLabelText("Project");
    await user.click(projectTrigger);
    const listbox = await screen.findByRole("listbox", { name: "Projects" });
    expect(
      within(listbox).getByRole("option", { name: /^No Project$/i }),
    ).toBeInTheDocument();
    expect(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    const branch = screen.getByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    await clickActionEntry(user, /start new thread in isolated worktree/i);
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({ workspace_mode: "worktree" }),
    );
  });

  it("branch action starts a new thread from home draft without mutating the current workspace", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ branch_name: "braid/review" }),
    ]);

    renderApp(client);
    await user.click(await screen.findByRole("button", { name: "Braid home" }));
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    expect(checkedCurrentBranch()).not.toBeNull();
    await clickActionEntry(user, /start new thread in isolated worktree/i);

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({ workspace_mode: "worktree" }),
    );
    expect(
      client.submit.mock.calls
        .map(([command]) => String(asRecord(command)?.method ?? ""))
        .filter((method) => method.startsWith("workspace_")),
    ).toHaveLength(0);
  });

  it("populated thread header names its branch and isolated worktree", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const populated = thread({ thread_id: "thread-1", title: "Busy" });
    seedThread(client, populated, { turns: [persistedTurn()] });
    client.http.listThreads.mockResolvedValue([populated]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "worktree",
        branch_name: "braid/isolated",
        worktree_path: "/worktrees/braid/braid-isolated-abcd1234",
      }),
    ]);

    renderApp(client);
    await openThread("Busy");

    expect(await screen.findByTestId("thread-branch")).toHaveTextContent(
      "braid/isolated",
    );
    expect(screen.getByTestId("thread-worktree")).toHaveTextContent(
      "braid-isolated-abcd1234",
    );
  });

  it("draft branch control names the target project's current main branch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "main",
        branch_name: "feature/current",
        worktree_path: "/work/braid",
      }),
    ]);

    renderApp(client);
    await user.click(await screen.findByRole("button", { name: "Braid home" }));
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    await waitFor(() => expect(branch).toHaveTextContent("feature/current"));
    await user.click(branch);
    const branchMenu = await screen.findByRole("menu", {
      name: "Branch actions",
    });
    expect(
      within(branchMenu).getByRole("menuitemradio", {
        name: /current branch/i,
      }),
    ).toHaveTextContent("feature/current");
  });

  it("running_turn_queues_by_default_and_steer_shortcut_inverts", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(
      client,
      { status: "working" },
      { turns: [turn()] },
    );
    client.http.listThreads.mockResolvedValue([seeded]);

    renderApp(client);
    await openThread("Auth refactor");

    const queue = (
      await screen.findAllByRole("button", { name: "Queue" })
    ).find((candidate) => candidate.getAttribute("type") === "submit");
    expect(queue).toBeDefined();
    expect(queue?.textContent).toBe("Queue");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "first follow up",
    );
    await user.click(queue as HTMLElement);
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "second follow up");
    fireEvent.keyDown(composer, { key: "Enter", ctrlKey: true });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        dispatch_mode: "steer_active",
        delivery_intent: "auto",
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
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);

    await openThread("Auth refactor");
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
    await waitFor(() => expect(document.body.textContent).toMatch(/approved/i));
  });

  it("AC-018 tool approval shows full evidence and round-trips a denial", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [
          approval({
            request: {
              tool_name: "shell",
              command: "rm -rf /tmp/demo\nmkdir -p /tmp/archive",
              payload: {
                reason: "The agent needs to rebuild the scratch workspace",
                argv: ["rm", "-rf", "/tmp/demo"],
              },
            },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const card = await waitFor(() => approvalCard());
    // The reader must see the whole request before deciding: the tool, every
    // command line, the payload reason and the pending status.
    expect(card.textContent).toContain("shell");
    expect(card.textContent).toContain("rm -rf /tmp/demo");
    expect(card.textContent).toContain("mkdir -p /tmp/archive");
    expect(card.textContent).toContain(
      "The agent needs to rebuild the scratch workspace",
    );
    expect(card.textContent).toMatch(/pending/i);

    await user.click(within(card).getByRole("button", { name: /deny/i }));
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({ outcome: "denied" }),
      }),
    );
    await waitFor(() => expect(document.body.textContent).toMatch(/denied/i));
  });

  it("AC-018 rejected approval RPC keeps the card pending with an error", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.failMethod = "approval_respond";
    client.failMessage = "Approval channel unavailable";
    seedThread(
      client,
      { status: "waiting_approval" },
      { approvals: [approval()] },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const card = await waitFor(() => approvalCard());
    await user.click(within(card).getByRole("button", { name: /deny/i }));
    await screen.findByText("Approval channel unavailable");

    // A rejected decision must keep the request actionable and must never show
    // a resolved or successful state as if the host had accepted it.
    const stillPending = await waitFor(() => approvalCard());
    expect(stillPending.textContent).toMatch(/pending/i);
    expect(
      within(stillPending).getByRole("button", { name: /deny/i }),
    ).toBeEnabled();
    expect(document.body.textContent).not.toMatch(/\bapproved\b/i);
    expect(document.body.textContent).not.toMatch(/\bsuccess/i);
  });

  it("AC-019 multi-question panel blocks blanks and submits ordered answers", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [twoFieldQuestionApproval()],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const first = await screen.findByText("Which environment should deploy?");
    const second = screen.getByText("Explain the rollout rationale");
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    // A pending question belongs in the sticky panel above the composer, not
    // in the inline timeline, and it must appear exactly once.
    expect(timeline.textContent).not.toContain(
      "Which environment should deploy?",
    );
    expect(timeline.textContent).not.toContain("Explain the rollout rationale");
    expect(
      screen.getAllByText("Which environment should deploy?"),
    ).toHaveLength(1);

    const progress = screen.getAllByText(FIELD_PROGRESS)[0] as HTMLElement;
    const progressBefore = progress.textContent ?? "";
    const panel = enclosingElement([progress, first, second]);
    expect(panel.textContent).toContain("Production");
    expect(panel.textContent).toContain("QA");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    expect(
      panel.compareDocumentPosition(composer) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    const freeText = within(panel)
      .getAllByRole("textbox")
      .at(-1) as HTMLElement;
    // The second required field counts as blank when it only holds whitespace.
    await user.type(freeText, "   ");
    await user.click(
      within(panel).getByRole("button", { name: /submit|answer|send/i }),
    );
    expect(dispatched(client, "approval_respond")).toHaveLength(0);

    await selectOptionWithKeyboard(user, panel, "Production", progressBefore);
    await waitFor(() => expect(fieldProgressText()).not.toBe(progressBefore));
    // Answering the first field must not resolve the question before the
    // second required answer exists.
    expect(dispatched(client, "approval_respond")).toHaveLength(0);

    const rationale = within(panel)
      .getAllByRole("textbox")
      .at(-1) as HTMLElement;
    await user.clear(rationale);
    await user.type(rationale, "because it is safe  ");
    await user.click(
      within(panel).getByRole("button", { name: /submit|answer|send/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({
          outcome: "answered",
          answers: ["prod", "because it is safe"],
        }),
      }),
    );
  });

  it("AC-020 answered questions leave one compact, expandable history row", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      {},
      {
        turns: [
          turn({
            status: "completed",
            assistant_message: "deployed",
            finished_at: 2,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    await screen.findByText("hello");
    act(() => {
      client.emit({
        seq: 40,
        stream_id: "thread:thread-1",
        event: { type: "activity", activity: questionHistoryActivity() },
      });
    });

    const summary = await screen.findByText("Answered 2 questions");
    expect(screen.getAllByText("Answered 2 questions")).toHaveLength(1);
    expect(document.body.textContent).toMatch(
      /2\s*(?:answers?|answered|of\s*2)/i,
    );
    // Compact: the per-question detail stays collapsed until the reader opens it.
    expect(screen.queryByText("Which environment should deploy?")).toBeNull();
    expect(screen.queryByText("because it is safe")).toBeNull();

    fireEvent.click(summary);
    expect(
      await screen.findByText("Which environment should deploy?"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Explain the rollout rationale"),
    ).toBeInTheDocument();
    expect(screen.getByText("prod")).toBeInTheDocument();
    expect(screen.getByText("because it is safe")).toBeInTheDocument();
    // Only submitted answers are shown; an unresolved draft never survives.
    expect(document.body.textContent).not.toContain("draft");
  });

  it("AC-020 external resolution closes the panel and adds one history row", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const pending = twoFieldQuestionApproval();
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [pending],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");
    await screen.findByText("Which environment should deploy?");
    expect(fieldProgressText()).not.toBeNull();

    act(() => {
      client.emit({
        seq: 50,
        stream_id: "thread:thread-1",
        event: {
          type: "approval_resolved",
          approval: {
            ...pending,
            status: "answered",
            decision: {
              outcome: "answered",
              modified_input: null,
              answer: null,
              answers: ["prod", "because it is safe"],
            },
            resolved_at: 4,
          },
        },
      });
      client.emit({
        seq: 51,
        stream_id: "thread:thread-1",
        event: { type: "activity", activity: questionHistoryActivity() },
      });
    });

    await waitFor(() => expect(fieldProgressText()).toBeNull());
    expect(screen.getAllByText("Answered 2 questions")).toHaveLength(1);
    // The panel's draft was never submitted: another client resolved it first.
    expect(dispatched(client, "approval_respond")).toHaveLength(0);
  });

  it("queue_held_and_interrupted_and_auth_alerts_render", async () => {
    const user = userEvent.setup();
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
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-queue",
        title: "Queued work",
        queue_held: true,
      }),
      thread({
        thread_id: "thread-stopped",
        title: "Stopped work",
        status: "interrupted",
      }),
      thread({
        thread_id: "thread-auth",
        title: "Auth work",
        status: "auth_required",
      }),
    ]);

    renderApp(client);

    await openThread("Queued work");
    expect(await screen.findByText("Queued")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Cancel" })).toHaveLength(2);
    expect(
      screen.getByRole("button", { name: "Resume queue" }),
    ).toBeInTheDocument();

    // Thread status now lives in the workspace top bar, not the sidebar card.
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    await user.click(
      within(sidebar).getByRole("button", { name: "Stopped work" }),
    );
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Interrupted"),
    ).toBeInTheDocument();
    await user.click(
      within(sidebar).getByRole("button", { name: "Auth work" }),
    );
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Authentication required"),
    ).toBeInTheDocument();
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
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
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
      await screen.findByRole("button", { name: "Beta thread" }),
    ).toBeInTheDocument();
    await openThread("Alpha thread");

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
    client.http.listThreads.mockResolvedValue([seeded]);

    renderApp(client);

    await openThread("History");
    expect(
      await screen.findByText(
        "Three modules were refactored with rollback support.",
      ),
    ).toBeInTheDocument();
    const reasoning = screen.getByText(
      "Chose the reversible design after comparing two options.",
    );
    expect(reasoning.closest("details")).not.toBeNull();
    // The work log is collapsed by default; expand it before the persisted
    // tool preview becomes visible.
    const historyRoot = document.querySelector(
      '[data-turn-id="turn-history"]',
    ) as HTMLElement | null;
    expect(historyRoot).not.toBeNull();
    const summary = within(historyRoot as HTMLElement).getByRole("button", {
      name: /work log|work summary|tool activity|tool calls|tools|activities/i,
    });
    await user.click(summary);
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
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-a", title: "Alpha", status: "idle" }),
      thread({ thread_id: "thread-b", title: "Beta", status: "idle" }),
    ]);

    const mounted = renderApp(client);
    await openThread("Alpha");
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();

    mounted.unmount();
    renderApp(client);
    await openThread("Alpha");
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

  it("keeps interaction mode normal across permission-mode changes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "idle" });

    renderApp(client);

    await choosePermissions(user, "Full Access");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "first message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "full_access",
      }),
    );

    // The first send opens the created conversation; return to the No Project
    // draft before submitting the second message. Plan mode is absent from the
    // combined composer, so mode changes keep interaction_mode normal.
    await screen.findByRole("heading", { name: "Auth refactor" });
    await user.click(screen.getByRole("button", { name: "Braid home" }));

    await choosePermissions(user, "Supervised");
    expect(
      screen.getByRole("button", { name: "Local Permissions" }),
    ).toHaveTextContent("Supervised");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "second message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "supervised",
      }),
    );
  });

  it("shows four permission slots with one detail block and submits the selected mode", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "idle" });

    renderApp(client);

    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    await openPermissions(user);

    expect(screen.getByText("Permissions")).toBeInTheDocument();
    // Every mode keeps its detail mounted in the shared cell, so hovering a
    // slot never changes the panel's height and cannot shift the slots out
    // from under the pointer.
    for (const name of PERMISSION_MODE_NAMES) {
      expect(permissionsPopover()).toHaveTextContent(
        PERMISSION_DESCRIPTIONS[name],
      );
    }
    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    const allButtons: HTMLElement[] = Array.from(
      document.querySelectorAll("button"),
    );
    const positions = segments.map((segment) => allButtons.indexOf(segment));
    expect(
      positions.every((position, index) =>
        index === 0 ? true : position > positions[index - 1],
      ),
    ).toBe(true);
    expectSelectedMode("Supervised");
    expectDetail("Supervised", PERMISSION_DESCRIPTIONS.Supervised);

    await user.hover(segments[1]);
    expectDetail(
      "Auto-Accept Edits",
      PERMISSION_DESCRIPTIONS["Auto-Accept Edits"],
    );
    await user.unhover(segments[1]);
    segments[2].focus();
    expect(document.activeElement).toBe(segments[2]);
    expectDetail("Auto", PERMISSION_DESCRIPTIONS.Auto);
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();

    await user.click(segments[1]);
    expect(trigger).toHaveTextContent("Auto-Accept Edits");
    expect(screen.queryByText("Permissions")).not.toBeInTheDocument();
    await openPermissions(user);
    expectSelectedMode("Auto-Accept Edits");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "mode one",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "auto_accept_edits",
        interaction_mode: "normal",
      }),
    );

    await screen.findByRole("heading", { name: "Auth refactor" });
    await user.click(screen.getByRole("button", { name: "Braid home" }));

    await choosePermissions(user, "Auto");
    expect(trigger).toHaveTextContent("Auto");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "mode two",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        permission_mode: "auto",
        interaction_mode: "normal",
      }),
    );
  });

  it("renders a focusable disabled Auto slot for a provider without Auto", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) {
      throw new Error("fixture opencode provider missing");
    }
    opencode.capabilities.permission_modes = [
      "supervised",
      "auto_accept_edits",
      "full_access",
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, { provider: "opencode", model: "opencode-model-1" });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    const auto = segments[2];
    expect(auto).toHaveAttribute("aria-disabled", "true");
    auto.focus();
    expect(document.activeElement).toBe(auto);
    expect(
      screen.getByText(/does not support|not supported|unavailable/i),
    ).toBeInTheDocument();
    await user.hover(auto);
    expect(
      screen.getByText(/does not support|not supported|unavailable/i),
    ).toBeInTheDocument();

    await tryActivate(user, auto);
    expectSelectedMode("Supervised");
    expect(trigger).toHaveTextContent("Supervised");

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "opencode submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("renders four focusable-disabled slots for an older peer without permission_modes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const acp = descriptor.available_providers.find(
      (provider) => provider.provider_id === "acp-custom",
    );
    if (!acp) {
      throw new Error("fixture acp provider missing");
    }
    delete (acp.capabilities as unknown as Record<string, unknown>)
      .permission_modes;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, {
      provider: "acp-custom",
      model: "acp-custom-model-1",
      permission_mode: "auto",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    for (const index of [1, 2]) {
      expect(segments[index]).toHaveAttribute("aria-disabled", "true");
      segments[index].focus();
      expect(document.activeElement).toBe(segments[index]);
      expect(
        screen.getAllByText(/does not support|not supported|unavailable/i)
          .length,
      ).toBeGreaterThan(0);
      await user.hover(segments[index]);
      expect(
        screen.getAllByText(/does not support|not supported|unavailable/i)
          .length,
      ).toBeGreaterThan(0);
      await tryActivate(user, segments[index]);
      expectSelectedMode("Supervised");
    }
    expect(segments[0]).not.toHaveAttribute("aria-disabled", "true");
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "fallback submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("falls back to two supported slots with a stored-mode notice on an empty declaration", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const acp = descriptor.available_providers.find(
      (provider) => provider.provider_id === "acp-custom",
    );
    if (!acp) {
      throw new Error("fixture acp provider missing");
    }
    acp.capabilities.permission_modes = [];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, {
      provider: "acp-custom",
      model: "acp-custom-model-1",
      permission_mode: "auto",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    expect(segments[1]).toHaveAttribute("aria-disabled", "true");
    expect(segments[2]).toHaveAttribute("aria-disabled", "true");
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");
    expect(permissionsPopover().textContent).toMatch(/does not support/i);
    expect(permissionsPopover().textContent).toMatch(/Supervised/);
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "empty declaration submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("treats unknown permission modes as Supervised and keeps four aligned slots", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    codex.capabilities.permission_modes = [
      "supervised",
      "future_mode",
    ] as unknown as typeof codex.capabilities.permission_modes;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, { provider: "codex", model: "codex-model-1" });

    renderApp(client);
    await openPermissions(user);
    expect(permissionSegments()).toHaveLength(4);
    expectSelectedMode("Supervised");
    expect(
      screen.queryByRole("button", { name: /future_mode/i }),
    ).not.toBeInTheDocument();

    // A declaration with no recognized mode still keeps Supervised + Full
    // access as the usable pair and preserves every slot.
    codex.capabilities.permission_modes = [
      "future_mode",
    ] as unknown as typeof codex.capabilities.permission_modes;
    client.store.setHostDescriptor(client.hostId, { ...descriptor });
    await user.keyboard("{Escape}");
    await openPermissions(user);
    expect(permissionSegments()).toHaveLength(4);
    expectSelectedMode("Supervised");
    expect(permissionSegments()[3]).not.toHaveAttribute(
      "aria-disabled",
      "true",
    );
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "unknown mode submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("initializes a stored supported mode and submits a persisted plan thread as normal", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, {
      status: "idle",
      permission_mode: "auto_accept_edits",
      interaction_mode: "plan",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Auto-Accept Edits");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);
    await openPermissions(user);
    expect(permissionsPopover().textContent).not.toMatch(/does not support/i);
    expectSelectedMode("Auto-Accept Edits");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "plan with auto edits",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "auto_accept_edits",
      }),
    );
  });

  it("defaults follow-up behavior to queue", () => {
    const client = createFakeClient();
    expect(client.store.getState().followUpBehavior).toBe("queue");
  });

  it("toggling follow-up to steer dispatches steered follow-ups and persists it", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    // The follow-up control names the active mode, so queueing is the toggle
    // label before the preference is changed.
    await openThread("Auth refactor");
    const toggle = findFollowUpToggle(/queue/i);
    expect(toggle).not.toBeNull();
    await user.click(toggle as HTMLElement);
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).toEqual(expect.objectContaining({ followUpBehavior: "steer" }));

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "steer this follow up");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "steer_active",
        delivery_intent: "auto",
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
      "Ask anything, @ to mention, / for actions",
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
    await user.click(await screen.findByRole("button", { name: /review/i }));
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

    await waitFor(() =>
      expect(client.http.listWorkspaces).toHaveBeenCalledTimes(1),
    );
    await clickProjectNewThread(user, "braid");

    expect(dispatched(client, "thread_create")).toEqual([
      expect.objectContaining({ workspace_mode: "auto" }),
    ]);

    // The project's workspace projection must refetch after creation, with no
    // manual page reload; a populated thread detail hides the context bar.
    await waitFor(() =>
      expect(client.http.listWorkspaces.mock.calls.length).toBeGreaterThan(1),
    );
    await openThread("Populated work");
    expect(screen.queryByLabelText("Branch")).not.toBeInTheDocument();
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    expect(
      within(sidebar).queryByText("braid/fresh-thread"),
    ).not.toBeInTheDocument();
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
      expect(
        within(timeline).getByRole("button", { name: /preview/i }),
      ).toBeInTheDocument(),
    );
    expect(screen.getByText(/files in context/i)).toBeInTheDocument();
    expect(screen.queryByText(/Enter to send/i)).not.toBeInTheDocument();
    expect(client.http.listThreads).toHaveBeenCalledTimes(before);
  });

  it("checkpoint_created enables that turn's timeline checkpoint restore", async () => {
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
      await screen.findByRole("button", { name: "Restore checkpoint" }),
    ).toBeInTheDocument();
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
    expect(screen.queryByText("queued only")).not.toBeInTheDocument();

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
    expect(screen.queryByText("queued only")).not.toBeInTheDocument();
  });

  it("follow-up control names the active mode and persists across remount", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });

    const mounted = renderApp(client);
    const queue = (
      await screen.findAllByRole("button", { name: /^queue$/i })
    ).find((candidate) => candidate.getAttribute("type") !== "submit");
    expect(queue).toBeDefined();
    await user.click(queue as HTMLElement);
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).toEqual(expect.objectContaining({ followUpBehavior: "steer" }));
    expect(
      screen.getAllByRole("button", { name: /^steer$/i }).length,
    ).toBeGreaterThan(0);

    mounted.unmount();
    renderApp(client);
    expect(
      (await screen.findAllByRole("button", { name: /^steer$/i })).length,
    ).toBeGreaterThan(0);
  });

  it("untitled threads show New thread and the workspace fills its height", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { title: "" });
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
    const worktree = await screen.findByRole("menuitem", {
      name: /isolated worktree/i,
    });
    await waitFor(() =>
      expect(worktree).toHaveAttribute("aria-disabled", "true"),
    );
    expect(worktree).toHaveTextContent(/requires git/i);
    await user.click(worktree);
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
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "this will fail");
    fireEvent.keyDown(composer, { key: "Enter" });

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/host rejected the follow-up/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });
});

describe("composer model cascade", () => {
  type User = ReturnType<typeof userEvent.setup>;

  let restoreMatchMedia: (() => void) | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    restoreMatchMedia?.();
    restoreMatchMedia = null;
  });

  function renderCascade(
    options: {
      descriptor?: HostDescriptor;
      threadOverrides?: Partial<Thread>;
      favorites?: AnyRecord[];
    } = {},
  ): FakeClient {
    if (options.favorites) {
      const raw = localStorage.getItem("braid.preferences");
      const parsed = raw ? (JSON.parse(raw) as AnyRecord) : {};
      localStorage.setItem(
        "braid.preferences",
        JSON.stringify({ ...parsed, favoriteModels: options.favorites }),
      );
    }
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      options.descriptor ?? cascadeDescriptor(),
    );
    seedThread(client, options.threadOverrides);
    renderApp(client);
    return client;
  }

  function modelTrigger(): HTMLElement {
    return screen.getByRole("button", { name: "Models" });
  }

  function permissionsTrigger(): HTMLElement {
    return screen.getByRole("button", { name: "Local Permissions" });
  }

  async function openModels(user: User): Promise<{
    agents: HTMLElement;
    models: HTMLElement;
  }> {
    await user.click(modelTrigger());
    return {
      agents: await screen.findByRole("listbox", { name: "Agents" }),
      models: screen.getByRole("listbox", { name: "Models" }),
    };
  }

  function favoritesOption(agents: HTMLElement): HTMLElement {
    return within(agents).getByRole("option", { name: /favorites/i });
  }

  function readFavorites(): AnyRecord[] {
    const raw = localStorage.getItem("braid.preferences");
    const parsed = raw ? (JSON.parse(raw) as AnyRecord) : {};
    return Array.isArray(parsed.favoriteModels)
      ? (parsed.favoriteModels as AnyRecord[])
      : [];
  }

  function optionTitles(models: HTMLElement): (string | null)[] {
    return within(models)
      .getAllByRole("option")
      .map((option) => option.getAttribute("title"));
  }

  function sortLabelsFixture() {
    const model = (id: string, label: string) => ({
      model_id: id,
      display_name: label,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    });
    return [
      model("zulu", "Zulu"),
      model("alpha", "alpha"),
      model("beta10", "Beta 10"),
      model("beta2", "Beta 2"),
    ];
  }

  it("shows one compact model trigger with the active effort and popover titles only while open", async () => {
    const user = userEvent.setup();
    renderCascade();

    const model = document.getElementById("composer-model");
    expect(model?.tagName).toBe("BUTTON");
    expect(model).toHaveAttribute("aria-label", "Models");
    expect(model).toHaveAttribute("title", "Models");
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(model).toHaveTextContent("codex model");
    expect(model).toHaveTextContent("Medium");
    expect(permissionsTrigger().textContent?.replace(/\s+/g, " ").trim()).toBe(
      "Supervised",
    );

    for (const title of [
      "Agents",
      "Models",
      "Favorite Models",
      "Thinking effort",
      "Permissions",
    ]) {
      expect(screen.queryByText(title)).not.toBeInTheDocument();
    }

    await user.click(modelTrigger());
    expect(screen.getByText("Agents")).toBeInTheDocument();
    expect(screen.getByText("Models")).toBeInTheDocument();
    expect(screen.getByText("Thinking effort")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByText("Agents")).not.toBeInTheDocument();

    await user.click(permissionsTrigger());
    expect(screen.getByText("Permissions")).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await choosePermissions(user, "Full Access");
    expect(permissionsTrigger()).toHaveTextContent("Full Access");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);
  });

  it("shows the empty-favorites hint when no favorite is available", async () => {
    const user = userEvent.setup();
    renderCascade();
    const { agents } = await openModels(user);
    await user.click(favoritesOption(agents));

    const models = screen.getByRole("listbox", { name: "Models" });
    expect(within(models).queryAllByRole("option")).toHaveLength(0);
    expect(
      screen.getByText(
        "No favorite models yet. Click the star next to any model to pin it here.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("stars and unstars a model without selecting it or closing the picker", async () => {
    const user = userEvent.setup();
    renderCascade();
    await openModels(user);
    const trigger = modelTrigger();
    expect(trigger).toHaveTextContent("codex model");

    expect(
      screen.getByRole("button", { name: "Favorite Codex codex model" }),
    ).toHaveAttribute("aria-pressed", "false");
    await user.click(
      screen.getByRole("button", { name: "Favorite Codex codex model" }),
    );
    expect(
      screen.getByRole("button", { name: "Unfavorite Codex codex model" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(trigger).toHaveTextContent("codex model");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(readFavorites()).toEqual([
      { providerId: "codex", modelId: "codex-model-1" },
    ]);

    await user.click(
      screen.getByRole("button", { name: "Unfavorite Codex codex model" }),
    );
    expect(
      screen.getByRole("button", { name: "Favorite Codex codex model" }),
    ).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(readFavorites()).toEqual([]);
  });

  it("lists a favorite with its provider label in the Favorites group", async () => {
    const user = userEvent.setup();
    renderCascade({
      favorites: [{ providerId: "codex", modelId: "codex-model-1" }],
    });
    const { agents } = await openModels(user);
    await user.click(favoritesOption(agents));

    const models = screen.getByRole("listbox", { name: "Models" });
    const row = within(models)
      .getByText("codex model")
      .closest('[role="option"]') as HTMLElement | null;
    expect(row).not.toBeNull();
    expect(row).toHaveTextContent("Codex");
    expect(
      within(models).getByRole("button", {
        name: "Unfavorite Codex codex model",
      }),
    ).toBeInTheDocument();
  });

  it("keeps a favorite from an absent provider when another favorite is toggled off", async () => {
    const user = userEvent.setup();
    const ghost = { providerId: "ghost-provider", modelId: "ghost-model" };
    renderCascade({
      favorites: [ghost, { providerId: "codex", modelId: "codex-model-1" }],
    });
    const { agents } = await openModels(user);
    await user.click(favoritesOption(agents));

    expect(screen.queryByText("ghost-model")).not.toBeInTheDocument();
    const models = screen.getByRole("listbox", { name: "Models" });
    expect(within(models).getByText("codex model")).toBeInTheDocument();

    await user.click(within(agents).getByRole("option", { name: "Codex" }));
    await user.click(
      screen.getByRole("button", { name: "Unfavorite Codex codex model" }),
    );
    expect(readFavorites()).toEqual([ghost]);
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("opens on the active agent and switches models without closing the picker", async () => {
    const user = userEvent.setup();
    renderCascade();
    const { agents } = await openModels(user);

    expect(
      within(agents).getByRole("option", { name: "Codex" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(favoritesOption(agents)).not.toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      within(screen.getByRole("listbox", { name: "Models" })).getByRole(
        "option",
        { name: "codex model" },
      ),
    ).toBeInTheDocument();

    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    expect(
      within(screen.getByRole("listbox", { name: "Models" })).getByRole(
        "option",
        { name: "Sonnet" },
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("compares the selection by provider and model", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!codex || !claude) {
      throw new Error("fixture providers missing");
    }
    codex.models = [
      {
        model_id: "shared-model",
        display_name: "Shared Alpha",
        reasoning_efforts: ["low"],
        default_reasoning_effort: "low",
      },
    ];
    claude.models = [
      {
        model_id: "shared-model",
        display_name: "Shared Beta",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    renderCascade({
      descriptor,
      threadOverrides: { model: "shared-model", reasoning_effort: "low" },
    });

    const first = await openModels(user);
    expect(
      within(first.models).getByRole("option", { name: "Shared Alpha" }),
    ).toHaveAttribute("aria-selected", "true");
    await user.click(
      within(first.models).getByRole("option", { name: "Shared Alpha" }),
    );
    expect(modelTrigger()).toHaveTextContent("Shared Alpha");

    // The model click kept the picker open; switch agent in place.
    const second = {
      agents: screen.getByRole("listbox", { name: "Agents" }),
    };
    await user.click(
      within(second.agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    expect(
      within(models).getByRole("option", { name: "Shared Beta" }),
    ).toHaveAttribute("aria-selected", "false");
    await user.click(
      within(models).getByRole("option", { name: "Shared Beta" }),
    );
    expect(modelTrigger()).toHaveTextContent("Shared Beta");
  });

  it("applies a model's default reasoning effort when selecting it", async () => {
    const user = userEvent.setup();
    const client = renderCascade({
      favorites: [{ providerId: "codex", modelId: "codex-model-1" }],
    });
    const storedThread = () =>
      client.store
        .getState()
        .hosts[client.hostId]?.threads.find(
          (candidate) => candidate.thread_id === "thread-1",
        );
    const before = storedThread();
    const beforeFavorites = readFavorites();

    const first = await openModels(user);
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
    expect(storedThread()).toEqual(before);
    expect(readFavorites()).toEqual(beforeFavorites);

    const second = await openModels(user);
    expect(storedThread()).toEqual(before);
    expect(readFavorites()).toEqual(beforeFavorites);
    await user.click(
      within(second.agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    expect(modelTrigger()).toHaveTextContent("Sonnet");
    expect(modelTrigger()).toHaveTextContent("Minimal");
    // Selecting a model with efforts keeps the picker open for the next choice.
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(readFavorites()).toEqual(beforeFavorites);
    expect(storedThread()).toEqual(before);

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "use this model");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")[0]).toEqual(
        expect.objectContaining({
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "minimal",
        }),
      ),
    );
  });

  it("ac006_opening_the_picker_refreshes_the_catalog_for_the_issuing_host", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const refreshed = JSON.parse(JSON.stringify(descriptor)) as HostDescriptor;
    const codex = refreshed.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.models.push({
      model_id: "codex-model-2",
      display_name: "Fresh model",
      reasoning_efforts: ["high"],
      default_reasoning_effort: "high",
    });

    const client = renderCascade({ descriptor });
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      if (asRecord(command)?.method === "provider_refresh") {
        return { providers: refreshed.available_providers };
      }
      return original?.(command);
    });

    const { models } = await openModels(user);
    expect(dispatched(client, "provider_refresh")).toHaveLength(1);
    expect(
      await within(models).findByRole("option", { name: "Fresh model" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(
        client.store
          .getState()
          .hosts[client.hostId]?.descriptor?.available_providers.some(
            (provider) =>
              provider.models.some(
                (model) => model.model_id === "codex-model-2",
              ),
          ),
      ).toBe(true),
    );
  });

  it("ac006_a_rejected_refresh_keeps_the_catalog_and_the_picker_usable", async () => {
    const user = userEvent.setup();
    const client = renderCascade();
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      if (asRecord(command)?.method === "provider_refresh") {
        throw new Error("method not found");
      }
      return original?.(command);
    });

    const { models } = await openModels(user);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    expect(
      within(models).getByRole("option", { name: "codex model" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();

    await user.click(
      within(models).getByRole("option", { name: "codex model" }),
    );
    expect(modelTrigger()).toHaveTextContent("codex model");
    // A model WITH efforts stays open and shows that model's effort column.
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(
      screen.getByRole("listbox", { name: "Thinking effort" }),
    ).toBeInTheDocument();
  });

  it("AC-008: merged model trigger shows brand mark, model name, and active effort only when eligible", async () => {
    const user = userEvent.setup();
    const descriptor = effortDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.display_name = "Codex";
    renderCascade({ descriptor });

    const trigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(trigger.querySelector("[data-agent-logo]")).toHaveAttribute(
      "data-agent-logo",
      "codex",
    );
    expect(trigger).toHaveTextContent("Atlas");
    expect(trigger).toHaveTextContent("Medium");

    // supports_reasoning_effort === false => no effort text, no reasoning button.
    const noSupport = effortDescriptor();
    const noSupportCodex = noSupport.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!noSupportCodex || noSupportCodex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    noSupportCodex.capabilities.supports_reasoning_effort = false;
    noSupportCodex.models[0]!.reasoning_efforts = [];
    noSupportCodex.models[0]!.default_reasoning_effort = null;
    cleanup();
    renderCascade({
      descriptor: noSupport,
      threadOverrides: { reasoning_effort: null },
    });
    const noSupportTrigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(noSupportTrigger).toHaveTextContent("Atlas");
    expect(noSupportTrigger).not.toHaveTextContent("Medium");
    expect(noSupportTrigger).not.toHaveTextContent("Default");

    // supports_reasoning_effort !== false but active model efforts empty => omit effort text.
    const emptyEfforts = effortDescriptor();
    const emptyCodex = emptyEfforts.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!emptyCodex || emptyCodex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    emptyCodex.capabilities.supports_reasoning_effort = true;
    emptyCodex.models[0]!.reasoning_efforts = [];
    emptyCodex.models[0]!.default_reasoning_effort = null;
    cleanup();
    renderCascade({
      descriptor: emptyEfforts,
      threadOverrides: { reasoning_effort: null },
    });
    const emptyTrigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(emptyTrigger).toHaveTextContent("Atlas");
    expect(emptyTrigger).not.toHaveTextContent("Medium");
    expect(emptyTrigger).not.toHaveTextContent("Default");
  });

  it("AC-009: unified picker pre-displays current efforts and supports effort and model-row selection", async () => {
    const user = userEvent.setup();
    const descriptor = effortDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0)
      throw new Error("fixture codex model missing");
    codex.models[0]!.reasoning_efforts = ["low", "medium", "high"];
    codex.models[0]!.default_reasoning_effort = "medium";
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!claude || claude.models.length === 0)
      throw new Error("fixture claude model missing");
    claude.models[0]!.display_name = "Sonnet";
    claude.models[0]!.reasoning_efforts = ["minimal", "high"];
    claude.models[0]!.default_reasoning_effort = "minimal";
    renderCascade({ descriptor });

    // Open picker: effort options for current model are already visible (no hover).
    await openModels(user);
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    for (const label of ["Low", "Medium", "High"]) {
      expect(
        within(efforts).getByRole("option", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      within(efforts).queryByRole("option", { name: "Default" }),
    ).not.toBeInTheDocument();
    // "Medium" is this model's declared default, so it carries the annotation.
    expect(
      within(within(efforts).getByRole("option", { name: "Medium" })).getByText(
        "Default",
      ),
    ).toBeInTheDocument();
    expect(
      within(efforts).getByRole("option", { name: "Medium" }),
    ).toHaveAttribute("aria-selected", "true");

    // Clicking an effort updates merged trigger and closes picker.
    await user.click(within(efforts).getByRole("option", { name: "High" }));
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    // Reopen and click another agent's model row: applies that model's default
    // effort and loads its effort list without closing the picker.
    const second = await openModels(user);
    await user.click(
      within(second.agents).getByRole("option", { name: "Claude Code" }),
    );
    const claudeModels = screen.getByRole("listbox", { name: "Models" });
    await user.click(
      within(claudeModels).getByRole("option", { name: "Sonnet" }),
    );
    expect(modelTrigger()).toHaveTextContent("Sonnet");
    expect(modelTrigger()).toHaveTextContent("Minimal");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    const claudeEfforts = screen.getByRole("listbox", {
      name: "Thinking effort",
    });
    expect(
      within(claudeEfforts).getByRole("option", { name: "High" }),
    ).toBeInTheDocument();

    // Choosing an effort keeps the close behavior.
    await user.click(
      within(claudeEfforts).getByRole("option", { name: "High" }),
    );
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
  });

  it("orders efforts weakest first and annotates the provider default", async () => {
    const user = userEvent.setup();
    const descriptor = effortDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    // Reported out of order and with one unknown level: known levels sort by
    // strength, and an unknown level keeps its reported position after them.
    codex.models[0]!.reasoning_efforts = ["high", "turbo", "minimal", "medium"];
    codex.models[0]!.default_reasoning_effort = "medium";
    renderCascade({ descriptor, threadOverrides: { reasoning_effort: null } });

    await openModels(user);
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    const rowLabels = within(efforts)
      .getAllByRole("option")
      .map((option) =>
        (option.textContent ?? "").replace("Default", "").trim(),
      );
    expect(rowLabels).toEqual(["Minimal", "Medium", "High", "Turbo"]);

    // With no explicit effort the declared default reads as selected and its
    // annotation uses the muted tone instead of the row's foreground colour.
    const medium = within(efforts).getByRole("option", { name: "Medium" });
    expect(medium).toHaveAttribute("aria-selected", "true");
    expect(within(medium).getByText("Default")).toHaveClass(
      "text-muted-foreground",
    );
    expect(
      within(efforts).getByRole("option", { name: "Minimal" }),
    ).not.toHaveTextContent("Default");
  });

  it("loads efforts only on a model click, never on hover, and closes on an effort pick", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0) {
      throw new Error("fixture codex provider missing");
    }
    codex.models[0]!.reasoning_efforts = ["medium"];
    codex.models[0]!.default_reasoning_effort = "medium";
    codex.models = [
      ...codex.models,
      {
        model_id: "codex-prism",
        display_name: "Prism",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    renderCascade({ descriptor });
    const { models } = await openModels(user);

    // The picker opens on the active model's efforts.
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    expect(
      within(efforts).getByRole("option", { name: "Medium" }),
    ).toHaveAttribute("aria-selected", "true");

    // Hovering another model changes neither the trigger nor the effort list.
    await user.hover(within(models).getByRole("option", { name: "Prism" }));
    expect(
      within(efforts).getByRole("option", { name: "Medium" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(efforts).queryByRole("option", { name: "Low" }),
    ).not.toBeInTheDocument();
    expect(modelTrigger()).toHaveTextContent("Medium");

    // Clicking the model applies it, loads its efforts and leaves the picker open.
    await user.click(within(models).getByRole("option", { name: "Prism" }));
    expect(modelTrigger()).toHaveTextContent("Prism");
    expect(modelTrigger()).toHaveTextContent("Low");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    const prismEfforts = screen.getByRole("listbox", {
      name: "Thinking effort",
    });
    expect(
      within(prismEfforts).getByRole("option", { name: "High" }),
    ).toBeInTheDocument();
    expect(
      within(prismEfforts).queryByRole("option", { name: "Medium" }),
    ).not.toBeInTheDocument();

    // Choosing an effort closes the picker.
    await user.click(
      within(prismEfforts).getByRole("option", { name: "High" }),
    );
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
  });

  it("AC-010: effort labels are capitalized but message_submit carries raw lowercase values", async () => {
    const user = userEvent.setup();
    const client = renderCascade({ descriptor: effortDescriptor() });

    const trigger = modelTrigger();
    expect(trigger).toHaveTextContent("Medium");

    await openModels(user);
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    for (const label of ["Minimal", "Low", "Medium", "High"]) {
      expect(
        within(efforts).getByRole("option", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      within(efforts).queryByRole("option", { name: "Default" }),
    ).not.toBeInTheDocument();

    // Select High -> trigger shows High, submit sends raw "high".
    await user.click(within(efforts).getByRole("option", { name: "High" }));
    expect(modelTrigger()).toHaveTextContent("High");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "first");
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({ reasoning_effort: "high" }),
    );
    expect(dispatched(client, "message_submit")[0]?.reasoning_effort).not.toBe(
      "High",
    );

    await screen.findByRole("heading", { name: "Auth refactor" });
    await user.click(screen.getByRole("button", { name: "Braid home" }));

    // The level annotated Default still selects itself: the trigger reads
    // Medium and the submit carries the raw lowercase value.
    await openModels(user);
    const efforts2 = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    await user.click(within(efforts2).getByRole("option", { name: "Medium" }));
    expect(modelTrigger()).toHaveTextContent("Medium");
    const secondComposer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(secondComposer, "second");
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({ reasoning_effort: "medium" }),
    );
  });

  it("opens no effort column for a model without reasoning efforts", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    codex.capabilities.supports_reasoning_effort = false;
    codex.models[0]!.reasoning_efforts = [];
    codex.models[0]!.default_reasoning_effort = null;

    renderCascade({ descriptor, threadOverrides: { reasoning_effort: null } });
    const trigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(trigger).toHaveTextContent("codex model");
    expect(trigger).not.toHaveTextContent("Default");
    expect(trigger).not.toHaveTextContent("Medium");

    await openModels(user);
    expect(
      screen.queryByRole("listbox", { name: "Thinking effort" }),
    ).not.toBeInTheDocument();
  });

  it("supports arrow traversal, Enter and Space confirmation, and Escape", async () => {
    const user = userEvent.setup();
    renderCascade();
    const { agents, models } = await openModels(user);

    within(agents).getByRole("option", { name: "Codex" }).focus();
    await user.keyboard("{ArrowRight}");
    expect(models.contains(document.activeElement)).toBe(true);

    await user.keyboard("{ArrowRight}");
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    expect(efforts.contains(document.activeElement)).toBe(true);
    await user.keyboard("{ArrowLeft}");
    expect(models.contains(document.activeElement)).toBe(true);

    await user.keyboard("{ArrowRight}");
    within(efforts).getByRole("option", { name: "High" }).focus();
    await user.keyboard("{Enter}");
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    await openModels(user);
    const modelsAgain = screen.getByRole("listbox", { name: "Models" });
    within(modelsAgain).getByRole("option", { name: "codex model" }).focus();
    await user.keyboard(" ");
    expect(modelTrigger()).toHaveTextContent("codex model");
    // A keyboard model pick loads the effort column and keeps the picker open.
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(
      screen.getByRole("listbox", { name: "Thinking effort" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    await openModels(user);
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
  });

  it("renders efforts inline under the clicked model in a 390px viewport", async () => {
    if (typeof window.matchMedia !== "function") {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: () => ({ matches: false }) as MediaQueryList,
      });
      restoreMatchMedia = () => {
        delete (window as unknown as { matchMedia?: unknown }).matchMedia;
      };
    }
    const matchMedia = vi.spyOn(window, "matchMedia");
    matchMedia.mockImplementation(
      (query) =>
        ({
          matches: query.includes("max-width: 639px"),
          media: query,
          onchange: null,
          addListener: () => undefined,
          removeListener: () => undefined,
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
          dispatchEvent: () => false,
        }) as MediaQueryList,
    );

    const user = userEvent.setup();
    renderCascade();
    const { models } = await openModels(user);
    await user.click(
      within(models).getByRole("option", { name: "codex model" }),
    );

    const efforts = screen.getAllByRole("listbox", { name: "Thinking effort" });
    expect(efforts).toHaveLength(1);
    expect(models.contains(efforts[0]!)).toBe(true);
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("renders agent names in brand-aware title case", async () => {
    const user = userEvent.setup();
    const descriptor = hostDescriptor();
    const provider = (id: string) => {
      const found = descriptor.available_providers.find(
        (candidate) => candidate.provider_id === id,
      );
      if (!found) throw new Error(`fixture ${id} provider missing`);
      return found;
    };
    provider("codex").display_name = "codex";
    provider("claude").display_name = "claude";
    provider("opencode").display_name = "opencode";
    provider("acp-custom").display_name = "my acp agent";
    descriptor.available_providers.push({
      ...providerSummary("claude-code-alias"),
      display_name: "Claude Code",
    });

    renderCascade({ descriptor });
    const { agents } = await openModels(user);
    const names = within(agents)
      .getAllByRole("option")
      .map((option) => (option.textContent ?? "").trim());

    expect(names).toEqual(
      expect.arrayContaining([
        "Codex",
        "Claude",
        "OpenCode",
        "My Acp Agent",
        "Claude Code",
      ]),
    );
    expect(names).not.toContain("codex");
    expect(names).not.toContain("claude");
    expect(names).not.toContain("opencode");
    expect(names).not.toContain("my acp agent");
  });

  it("sorts models by display label case-insensitively with numeric awareness inside an agent", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.models = sortLabelsFixture();
    renderCascade({ descriptor });

    const { models } = await openModels(user);
    expect(optionTitles(models)).toEqual([
      "alpha",
      "Beta 2",
      "Beta 10",
      "Zulu",
    ]);
  });

  it("sorts favorite models by display label case-insensitively with numeric awareness", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.models = sortLabelsFixture();
    const favorites = codex.models.map((entry) => ({
      providerId: "codex",
      modelId: entry.model_id,
    }));
    renderCascade({ descriptor, favorites });

    const { agents, models } = await openModels(user);
    await user.click(favoritesOption(agents));
    expect(optionTitles(models)).toEqual([
      "alpha",
      "Beta 2",
      "Beta 10",
      "Zulu",
    ]);
  });

  it("resets the Models scroll position when the selected agent changes", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const provider = (id: string) => {
      const found = descriptor.available_providers.find(
        (candidate) => candidate.provider_id === id,
      );
      if (!found) throw new Error(`fixture ${id} provider missing`);
      return found;
    };
    provider("codex").models = [
      {
        model_id: "codex-only",
        display_name: "Codex Only",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    provider("opencode").models = [
      {
        model_id: "oc-one",
        display_name: "OpenCode One",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
      {
        model_id: "oc-two",
        display_name: "OpenCode Two",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    renderCascade({ descriptor });
    const { agents, models } = await openModels(user);

    await user.click(
      within(agents).getByRole("option", { name: /^opencode$/i }),
    );
    const labels = () =>
      within(models)
        .getAllByRole("option")
        .map((option) => option.getAttribute("title"));
    expect(labels()).toEqual(["OpenCode One", "OpenCode Two"]);

    models.scrollTop = 40;
    expect(models.scrollTop).toBeGreaterThan(0);

    await user.click(within(agents).getByRole("option", { name: /^codex$/i }));

    expect(models.scrollTop).toBe(0);
    expect(labels()).toEqual(["Codex Only"]);
    expect(within(models).queryByText("OpenCode One")).not.toBeInTheDocument();
    expect(within(models).queryByText("OpenCode Two")).not.toBeInTheDocument();
  });

  it("shows the upstream provider as secondary text for qualified OpenCode model ids", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) throw new Error("fixture opencode provider missing");
    opencode.models = [
      {
        model_id: "gateway/gpt-5",
        display_name: "GPT-5",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
      {
        model_id: "opencode/gpt-5",
        display_name: "GPT-5",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    renderCascade({ descriptor });
    const { agents, models } = await openModels(user);
    await user.click(
      within(agents).getByRole("option", { name: /^opencode$/i }),
    );

    const rows = within(models)
      .getAllByRole("option")
      .map((option) => option.textContent ?? "");
    expect(
      rows.some((text) => text.includes("GPT-5") && /gateway/i.test(text)),
    ).toBe(true);
    expect(
      rows.some((text) => text.includes("GPT-5") && /opencode/i.test(text)),
    ).toBe(true);
  });

  it("renders a repeated identical model id inside one agent only once", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) throw new Error("fixture opencode provider missing");
    const model = (id: string, label: string) => ({
      model_id: id,
      display_name: label,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    });
    opencode.models = [
      model("gateway/gpt-5", "GPT-5"),
      model("gateway/gpt-5", "GPT-5"),
      model("gateway/claude", "Claude"),
    ];
    renderCascade({ descriptor });
    const { agents, models } = await openModels(user);
    await user.click(
      within(agents).getByRole("option", { name: /^opencode$/i }),
    );

    expect(optionTitles(models)).toEqual(["Claude", "GPT-5"]);
  });
});

// Desktop bootstrap: a hanging remote start must not delay the local workbench,
// and every pooled host owns its event slice and listener lifetime.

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

async function importWorkbench(h: BootstrapHarness): Promise<void> {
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

    pendingApprovals(): unknown[] {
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
  vi.doMock("../platform", () => ({
    platformMode: "tauri",
    getPlatform: vi.fn(async () => ({
      mode: "tauri",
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

  await import("../main");
}

describe("desktop bootstrap and per-host event isolation", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    document.getElementById("root")?.remove();
    vi.doUnmock("../platform");
    vi.doUnmock("react-dom/client");
    vi.doUnmock("@braid/client-runtime");
  });

  it("bootstrap_renders_local_workbench_before_a_hanging_remote_start", async () => {
    const h = createBootstrapHarness("hanging");
    await importWorkbench(h);

    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    expect(h.startSettled).toBe(false);
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
  });

  it("inactive_remote_events_only_mutate_the_remote_host_slice", async () => {
    const h = createBootstrapHarness("immediate");
    await importWorkbench(h);
    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    const store =
      h.stores.find(
        (candidate) => candidate.getState().hosts["local-host"]?.descriptor,
      ) ?? h.stores[0];
    expect(store).toBeDefined();
    const localBefore = JSON.stringify(
      store.getState().hosts["local-host"]?.threads ?? [],
    );

    act(() => {
      h.emit("remote-1", {
        seq: 7,
        stream_id: "thread:remote-thread",
        event: {
          type: "thread_updated",
          thread: thread({
            thread_id: "remote-thread",
            title: "Remote thread",
          }),
        },
      });
      h.emit("remote-1", {
        seq: 8,
        stream_id: "thread:remote-thread",
        event: {
          type: "turn_completed",
          turn: turn({
            thread_id: "remote-thread",
            turn_id: "remote-turn",
            status: "completed",
          }),
        },
      });
    });

    const remote = store.getState().hosts["remote-1"];
    expect(remote?.threads.some((t) => t.thread_id === "remote-thread")).toBe(
      true,
    );
    expect(
      remote?.turnsByThread["remote-thread"]?.some(
        (t) => t.turn_id === "remote-turn",
      ),
    ).toBe(true);
    expect(
      JSON.stringify(store.getState().hosts["local-host"]?.threads ?? []),
    ).toBe(localBefore);
  });

  it("subscribe_thread_applies_its_snapshot_only_once", async () => {
    const h = createBootstrapHarness("immediate");
    await importWorkbench(h);
    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    const store =
      h.stores.find(
        (candidate) => candidate.getState().hosts["local-host"]?.descriptor,
      ) ?? h.stores[0];
    expect(store).toBeDefined();
    act(() => {
      store.setProjects("local-host", [project()]);
      store.applySnapshot(
        "local-host",
        "local-thread",
        snapshotFor(
          thread({ thread_id: "local-thread", title: "Local thread" }),
        ),
      );
    });
    const applySnapshot = vi.spyOn(store, "applySnapshot");
    const button = screen
      .getAllByRole("button")
      .find(
        (candidate) => candidate.getAttribute("aria-label") === "Local thread",
      );
    if (!button) {
      throw new Error("missing Local thread button for subscription");
    }
    fireEvent.click(button);

    await vi.waitFor(() => expect(applySnapshot).toHaveBeenCalled());
    await Promise.resolve();
    await Promise.resolve();
    expect(
      applySnapshot.mock.calls.filter(
        ([hostId, threadId]: [string, string, unknown]) =>
          hostId === "local-host" && threadId === "local-thread",
      ),
    ).toHaveLength(1);
  });

  it("replacing_and_removing_a_remote_host_disposes_its_old_listeners", async () => {
    const h = createBootstrapHarness("immediate");
    await importWorkbench(h);
    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    const countStatus = () =>
      h.unsubscribes.filter(
        (entry) => entry.hostId === "remote-1" && entry.kind === "status",
      ).length;

    const before = countStatus();
    act(() => {
      h.manager?.replaceRemote();
    });
    await vi.waitFor(() => expect(countStatus()).toBeGreaterThan(before));

    const afterReplace = countStatus();
    act(() => {
      h.manager?.removeRemote();
    });
    await vi.waitFor(() => expect(countStatus()).toBeGreaterThan(afterReplace));
  });
});

describe("REQ-007 stable directory, sidebar and workspace reset boundaries", () => {
  type AppManager = NonNullable<Parameters<typeof App>[0]["manager"]>;
  type SwitchManager = {
    hosts: () => AnyRecord[];
    totalPendingApprovals: () => number;
    onUpdate: (listener: () => void) => () => void;
    activeHostId: () => string;
    selectHost: (hostId: string) => void;
    pendingApprovals: () => unknown[];
    pendingActionApprovals: () => unknown[];
    authRequiredThreads: () => unknown[];
  };
  type SwitchHarness = {
    clients: Record<string, FakeClient>;
    manager: SwitchManager;
    select: (hostId: string) => void;
  };

  function remoteFsDescriptor(hostId: string): HostDescriptor {
    return {
      ...hostDescriptor(),
      host_id: hostId,
      display_name: hostId,
      kind: "remote_headless",
      capabilities: {
        ...hostDescriptor().capabilities,
        supports_remote_fs: true,
      },
    };
  }

  function fsListing(path?: string) {
    if (!path) {
      return {
        current_path: "",
        parent_path: null,
        roots: ["/a"],
        entries: [{ name: "/a", path: "/a", kind: "directory" }],
      };
    }
    return {
      current_path: path,
      parent_path: null,
      roots: ["/a"],
      entries: [{ name: "src", path: `${path}/src`, kind: "directory" }],
    };
  }

  function createSwitchHarness(
    clients: Record<string, FakeClient>,
  ): SwitchHarness {
    const listeners = new Set<() => void>();
    let active = Object.keys(clients)[0];
    const manager: SwitchManager = {
      hosts: () =>
        Object.keys(clients).map((hostId) => ({
          hostId,
          displayName: hostId,
          kind: "remote_headless",
          status: "connected",
          pendingApprovals: 0,
          enabled: true,
        })),
      totalPendingApprovals: () => 0,
      onUpdate: (listener: () => void) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      activeHostId: () => active,
      selectHost: (hostId: string) => {
        active = hostId;
        for (const listener of listeners) listener();
      },
      pendingApprovals: () => [],
      pendingActionApprovals: () => [],
      authRequiredThreads: () => [],
    };
    return {
      clients,
      manager,
      select: (hostId: string) => act(() => manager.selectHost(hostId)),
    };
  }

  function renderSwitching(h: SwitchHarness) {
    function HostAwareApp() {
      const [hostId, setHostId] = useState(() =>
        String(h.manager.activeHostId()),
      );
      useEffect(
        () =>
          h.manager.onUpdate(() => {
            setHostId(String(h.manager.activeHostId()));
          }),
        [h.manager],
      );
      return (
        <AppProviders>
          <App
            client={h.clients[hostId] as unknown as AppClient}
            manager={h.manager as unknown as AppManager}
          />
        </AppProviders>
      );
    }
    return render(<HostAwareApp />);
  }

  it("ac015_streaming_delta_keeps_remote_browser_in_subdir_without_refetch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      remoteFsDescriptor(client.hostId),
    );
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-alpha",
        title: "Alpha thread",
        status: "working",
      }),
    ]);
    const listFs = vi.fn(async (path?: string) => fsListing(path));
    Object.assign(client.http, { listFs });
    renderApp(client);

    await openThread("Alpha thread");
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: /add project/i }),
    );
    const addDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(addDialog).getByRole("option", { name: "Local folder" }),
    );
    await user.click(await screen.findByRole("button", { name: "Browse" }));
    const browser = await screen.findByRole("region", {
      name: /remote directories/i,
    });
    await user.click(within(browser).getByRole("button", { name: "/a" }));
    expect(await within(browser).findByRole("status")).toHaveTextContent("/a");
    const before = listFs.mock.calls.length;

    act(() => {
      client.emit({
        seq: 7,
        stream_id: "thread:thread-alpha",
        event: {
          type: "text_delta",
          thread_id: "thread-alpha",
          turn_id: "turn-1",
          delta_seq: 1,
          text: "live delta",
        },
      });
    });

    expect(await screen.findByText("live delta")).toBeInTheDocument();
    expect(within(browser).getByRole("status")).toHaveTextContent("/a");
    expect(listFs).toHaveBeenCalledTimes(before);
  });

  it("ac015_project_creation_failure_shows_the_backend_error_verbatim", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const backendError = "root path is outside allowed roots: /nope";
    client.http.createProject.mockRejectedValueOnce(new Error(backendError));
    renderApp(client);

    const dialog = await openSourcesModal(
      user,
      await screen.findByRole("button", { name: /add project/i }),
    );
    await openExistingFolderView(user, dialog);
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/nope",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create project" }),
    );

    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      backendError,
    );
  });

  it("ac015_same_host_thread_switch_resets_title_and_stop_but_keeps_sidebar_inputs", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-a", title: "Alpha", status: "working" },
      { turns: [turn({ thread_id: "thread-a", turn_id: "turn-a" })] },
    );
    seedThread(client, {
      thread_id: "thread-b",
      title: "Beta",
      status: "idle",
    });
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-a", title: "Alpha", status: "working" }),
      thread({ thread_id: "thread-b", title: "Beta", status: "idle" }),
    ]);
    renderApp(client);

    await openThread("Alpha");
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(
      screen.getByRole("button", { name: /stop\s*&\s*hold queue/i }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Rename thread" }));
    expect(screen.getByLabelText("Thread title")).toHaveValue("Alpha");
    const draftDialog = await openSourcesModal(
      user,
      await screen.findByRole("button", { name: /add project/i }),
    );
    await openExistingFolderView(user, draftDialog);
    fireEvent.change(
      within(draftDialog).getByRole("textbox", { name: "Directory path" }),
      {
        target: { value: "/kept/path" },
      },
    );
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );

    await user.click(screen.getByRole("button", { name: "Beta" }));
    expect(screen.queryByLabelText("Thread title")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /stop\s*&\s*hold queue/i }),
    ).not.toBeInTheDocument();
    const reopenedDialog = await openSourcesModal(
      user,
      await screen.findByRole("button", { name: /add project/i }),
    );
    await openExistingFolderView(user, reopenedDialog);
    expect(
      within(reopenedDialog).getByRole("textbox", { name: "Directory path" }),
    ).toHaveValue("/kept/path");
    await user.keyboard("{Escape}");

    await user.click(screen.getByRole("button", { name: "Alpha" }));
    expect(screen.getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /stop\s*&\s*hold queue/i }),
    ).not.toBeInTheDocument();
  });

  it("ac015_host_switch_keeps_app_and_registration_dialog_mounted", async () => {
    const clientA = createFakeClient();
    clientA.hostId = "host-a";
    clientA.store.setHostDescriptor("host-a", remoteFsDescriptor("host-a"));
    clientA.http.listProjects.mockResolvedValue([project()]);
    clientA.http.listThreads.mockResolvedValue([]);
    Object.assign(clientA.http, {
      listFs: vi.fn(async (path?: string) => fsListing(path)),
    });
    const clientB = createFakeClient();
    clientB.hostId = "host-b";
    clientB.store.setHostDescriptor("host-b", remoteFsDescriptor("host-b"));
    clientB.http.listProjects.mockResolvedValue([project()]);
    clientB.http.listThreads.mockResolvedValue([]);
    Object.assign(clientB.http, {
      listFs: vi.fn(async (path?: string) => fsListing(path)),
    });
    const h = createSwitchHarness({ "host-a": clientA, "host-b": clientB });
    renderSwitching(h);

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
      hidden: true,
    });
    await within(sidebar).findByRole("button", {
      name: /add project/i,
      hidden: true,
    });
    fireEvent.click(
      await within(sidebar).findByRole("button", {
        name: /add project/i,
        hidden: true,
      }),
    );
    const projectDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    fireEvent.click(
      within(projectDialog).getByRole("option", { name: "Local folder" }),
    );
    fireEvent.change(
      within(projectDialog).getByRole("textbox", { name: "Directory path" }),
      {
        target: { value: "/draft/path" },
      },
    );
    fireEvent.click(
      within(projectDialog).getByRole("button", { name: "Browse" }),
    );
    const browser = await screen.findByRole("region", {
      name: /remote directories/i,
      hidden: true,
    });
    fireEvent.click(
      within(browser).getByRole("button", { name: "/a", hidden: true }),
    );
    expect(
      within(browser).getByRole("status", { hidden: true }),
    ).toHaveTextContent("/a");

    h.select("host-b");

    const currentDialog = screen.getByRole("dialog", { name: "Settings" });
    expect(
      within(currentDialog).getByRole("heading", { name: "Devices" }),
    ).toBeInTheDocument();
    const currentSidebar = await screen.findByRole("complementary", {
      name: /projects/i,
      hidden: true,
    });
    await within(currentSidebar).findByRole("button", {
      name: /add project/i,
      hidden: true,
    });
    expect(
      screen.getByRole("region", {
        name: /remote directories/i,
        hidden: true,
      }),
    ).toBeInTheDocument();
    const reopened = screen.getByRole("dialog", {
      name: "Add project",
      hidden: true,
    });
    expect(
      within(reopened).getByRole("textbox", {
        name: "Directory path",
        hidden: true,
      }),
    ).toHaveValue("/draft/path");
  });

  it("ac015_host_switch_resets_title_and_stop_but_keeps_app_mounted", async () => {
    const makeClient = (hostId: string, title: string): FakeClient => {
      const client = createFakeClient();
      client.hostId = hostId;
      client.store.setHostDescriptor(hostId, hostDescriptor());
      client.http.listProjects.mockResolvedValue([project()]);
      client.http.listThreads.mockResolvedValue([
        thread({ thread_id: `thread-${hostId}`, title, status: "working" }),
      ]);
      seedThread(
        client,
        { thread_id: `thread-${hostId}`, title, status: "working" },
        {
          turns: [
            turn({
              thread_id: `thread-${hostId}`,
              turn_id: `turn-${hostId}`,
            }),
          ],
        },
      );
      return client;
    };
    const h = createSwitchHarness({
      "host-a": makeClient("host-a", "Alpha"),
      "host-b": makeClient("host-b", "Beta"),
    });
    renderSwitching(h);

    await openThread("Alpha");
    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    fireEvent.click(
      screen.getByRole("button", { name: "Cancel", hidden: true }),
    );
    expect(
      screen.getByRole("button", {
        name: /stop\s*&\s*hold queue/i,
        hidden: true,
      }),
    ).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: "Rename thread", hidden: true }),
    );
    expect(screen.getByLabelText("Thread title")).toHaveValue("Alpha");

    h.select("host-b");

    const currentDialog = screen.getByRole("dialog");
    expect(
      within(currentDialog).getByRole("heading", { name: "Devices" }),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Thread title")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: /stop\s*&\s*hold queue/i,
        hidden: true,
      }),
    ).not.toBeInTheDocument();

    h.select("host-a");
    fireEvent.click(
      await screen.findByRole("button", { name: "Alpha", hidden: true }),
    );
    expect(
      screen.getByRole("button", { name: "Cancel", hidden: true }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: /stop\s*&\s*hold queue/i,
        hidden: true,
      }),
    ).not.toBeInTheDocument();
  });
});

describe("composer project registration and No Project context", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
    platformHarness.pickDirectory.mockReset();
    platformHarness.pickDirectory.mockResolvedValue(null);
  });

  afterEach(() => {
    platformHarness.mode = "web";
  });

  function fixtureClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "no-project"
        ? []
        : [thread({ thread_id: "thread-existing", title: "Existing work" })],
    );
    client.http.getNoProject.mockResolvedValue(null);
    client.http.ensureNoProject.mockResolvedValue(noProjectProject());
    return client;
  }

  function projectTriggerText(): string {
    const control = screen.getByRole("button", { name: /^project$/i });
    return control.textContent ?? "";
  }

  async function composerProjectOptions(
    user: ReturnType<typeof userEvent.setup>,
  ): Promise<HTMLElement> {
    const trigger = await screen.findByRole("button", { name: /^project$/i });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("aria-haspopup", "listbox"),
    );
    await user.click(trigger);
    return screen.findByRole("listbox");
  }

  async function selectNoProject(
    user: ReturnType<typeof userEvent.setup>,
  ): Promise<void> {
    const listbox = await composerProjectOptions(user);
    await user.click(
      within(listbox).getByRole("option", { name: /^No Project$/i }),
    );
  }

  it("offers New Project and No Project options and selecting No Project ensures the hidden project", async () => {
    const user = userEvent.setup();
    const client = fixtureClient();
    // The No Project group appears while that space owns a live thread, so
    // seed one to make its single merged group observable.
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "no-project"
        ? [
            thread({
              thread_id: "thread-scratch",
              project_id: "no-project",
              title: "Scratch thread",
            }),
          ]
        : [thread({ thread_id: "thread-existing", title: "Existing work" })],
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);

    await user.click(screen.getByRole("button", { name: "Braid home" }));
    const listbox = await composerProjectOptions(user);
    const optionNames = within(listbox)
      .queryAllByRole("option")
      .map((option) => (option.textContent ?? "").trim());
    expect(
      optionNames.some((name) => name.includes("New Project")),
      "composer project listbox offers New Project",
    ).toBe(true);
    expect(
      optionNames.some((name) => name.includes("No Project")),
      "composer project listbox offers No Project",
    ).toBe(true);

    await user.click(
      within(listbox).getByRole("option", { name: /^No Project$/i }),
    );
    await waitFor(() =>
      expect(client.http.ensureNoProject).toHaveBeenCalledTimes(1),
    );
    expect(client.http.getNoProject).toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Braid home" }));
    await waitFor(() => expect(projectTriggerText()).toContain("No Project"));

    await waitFor(() =>
      expect(
        within(sidebar).getAllByText(/^No Project$/i),
        "exactly one No Project group and no hidden row under Projects",
      ).toHaveLength(1),
    );
    expect(within(sidebar).getByText("braid")).toBeInTheDocument();
  });

  it("creates No Project threads with the hidden project id and hides Review and Branch", async () => {
    const user = userEvent.setup();
    const client = fixtureClient();
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "no-project"
        ? dispatched(client, "thread_create").length
          ? [
              thread({
                thread_id: "thread-1",
                project_id: "no-project",
                title: "Auth refactor",
              }),
            ]
          : []
        : [thread({ thread_id: "thread-existing", title: "Existing work" })],
    );
    renderApp(client);

    await user.click(screen.getByRole("button", { name: "Braid home" }));
    await selectNoProject(user);
    await waitFor(() =>
      expect(client.http.ensureNoProject).toHaveBeenCalledTimes(1),
    );

    await user.keyboard("{Control>}k{/Control}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.click(
      within(palette).getByRole("option", { name: "New thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({ project_id: "no-project" }),
    );

    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(
      await within(sidebar).findByText("Auth refactor"),
    ).toBeInTheDocument();
    const createdRow = await within(sidebar).findByRole("button", {
      name: "Auth refactor",
    });
    await user.click(createdRow);
    await waitFor(() =>
      expect(within(workspace).getByText("Auth refactor")).toBeInTheDocument(),
    );
    expect(
      within(workspace).queryByRole("button", { name: /^Review$/i }),
    ).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Branch")).not.toBeInTheDocument();
  });

  it("registers a project from the New Project dialog and reports rejection without adding it", async () => {
    const user = userEvent.setup();
    const client = fixtureClient();
    client.http.createProject.mockResolvedValue({
      ...project(),
      project_id: "proj-new",
      name: "newproj",
      root_path: "/work/newproj",
    });
    const mounted = renderApp(client);

    await user.click(screen.getByRole("button", { name: "Braid home" }));
    const listbox = await composerProjectOptions(user);
    await user.click(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/work/newproj",
    );
    await user.click(within(dialog).getByRole("button", { name: /create/i }));

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith({
        name: "newproj",
        root_path: "/work/newproj",
      }),
    );
    await waitFor(() =>
      expect(client.store.getState().hosts[client.hostId]?.projects).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            project_id: "proj-new",
            name: "newproj",
            root_path: "/work/newproj",
          }),
        ]),
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    await waitFor(() => expect(projectTriggerText()).toContain("newproj"));
    mounted.unmount();

    const rejected = fixtureClient();
    rejected.http.createProject.mockRejectedValue(new Error("403 Forbidden"));
    renderApp(rejected);
    await user.click(screen.getByRole("button", { name: "Braid home" }));
    const rejectedListbox = await composerProjectOptions(user);
    await user.click(
      within(rejectedListbox).getByRole("option", { name: /^New Project$/i }),
    );
    const rejectedDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(rejectedDialog).getByRole("option", { name: "Local folder" }),
    );
    await user.type(
      within(rejectedDialog).getByRole("textbox", { name: "Directory path" }),
      "/work/rejected",
    );
    await user.click(
      within(rejectedDialog).getByRole("button", { name: /create/i }),
    );

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/403 Forbidden/i);
    // A rejection never adopts the project: the store keeps only the seeded
    // project, so neither the registered row nor the selection changes.
    await waitFor(() =>
      expect(
        rejected.store.getState().hosts[rejected.hostId]?.projects,
      ).toEqual([
        expect.objectContaining({ project_id: "proj-1", name: "braid" }),
      ]),
    );
  });

  it("uses the native picker on a local desktop host and cancels without creating a project", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "tauri";
    platformHarness.pickDirectory.mockResolvedValueOnce(
      "/tmp/composer-native-project",
    );
    const client = fixtureClient();
    client.http.createProject.mockResolvedValue({
      ...project(),
      project_id: "proj-native",
      name: "composer-native-project",
      root_path: "/tmp/composer-native-project",
    });

    const mounted = renderApp(client);
    await user.click(screen.getByRole("button", { name: "Braid home" }));
    const listbox = await composerProjectOptions(user);
    await user.click(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith({
        name: "composer-native-project",
        root_path: "/tmp/composer-native-project",
      }),
    );
    expect(platformHarness.pickDirectory).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(client.store.getState().hosts[client.hostId]?.projects).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            project_id: "proj-native",
            name: "composer-native-project",
            root_path: "/tmp/composer-native-project",
          }),
        ]),
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    await waitFor(() =>
      expect(projectTriggerText()).toContain("composer-native-project"),
    );
    mounted.unmount();

    const cancelled = fixtureClient();
    platformHarness.pickDirectory.mockResolvedValueOnce(null);
    renderApp(cancelled);
    await waitFor(() =>
      expect(
        cancelled.store.getState().hosts[cancelled.hostId]?.projects,
      ).toEqual([
        expect.objectContaining({ project_id: "proj-1", name: "braid" }),
      ]),
    );
    await user.click(await screen.findByRole("button", { name: "Braid home" }));
    const cancelledListbox = await composerProjectOptions(user);
    await user.click(
      within(cancelledListbox).getByRole("option", { name: /^New Project$/i }),
    );
    const cancelledDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(cancelledDialog).getByRole("option", { name: "Local folder" }),
    );
    await waitFor(() =>
      expect(platformHarness.pickDirectory).toHaveBeenCalledTimes(2),
    );
    expect(cancelled.http.createProject).not.toHaveBeenCalled();
    expect(
      cancelled.store.getState().hosts[cancelled.hostId]?.projects,
    ).toEqual([
      expect.objectContaining({ project_id: "proj-1", name: "braid" }),
    ]);
  });
});

describe("thread row lifecycle actions", () => {
  function lifecycleClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-1", title: "Auth refactor", updated_at: 30 }),
      thread({
        thread_id: "thread-2",
        title: "Fallback thread",
        updated_at: 20,
      }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client, {
      thread_id: "thread-1",
      title: "Auth refactor",
      updated_at: 30,
    });
    seedThread(client, {
      thread_id: "thread-2",
      title: "Fallback thread",
      updated_at: 20,
    });
    return client;
  }

  function threadCard(title: string): HTMLElement {
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    const card = within(sidebar).getByText(title).closest("[data-thread-card]");
    expect(card, `${title} sidebar row`).not.toBeNull();
    return card as HTMLElement;
  }

  async function rowControls(
    user: ReturnType<typeof userEvent.setup>,
    card: HTMLElement,
    title: string,
  ): Promise<{ archive: HTMLElement; actions: HTMLElement }> {
    await user.hover(card);
    const titleButton = within(card).queryByRole("button", { name: title });
    if (titleButton) {
      titleButton.focus();
    }
    const archive =
      within(card).queryByRole("button", { name: "Archive thread" }) ??
      screen.queryByRole("button", { name: "Archive thread" });
    const actions =
      within(card).queryByRole("button", { name: "Thread actions" }) ??
      screen.queryByRole("button", { name: "Thread actions" });
    expect(archive, "Archive thread control on the hovered row").not.toBeNull();
    expect(actions, "Thread actions control on the hovered row").not.toBeNull();
    expect(archive?.parentElement).toBe(actions?.parentElement);
    expect(archive?.querySelector("button")).toBeNull();
    return { archive: archive as HTMLElement, actions: actions as HTMLElement };
  }

  function menuEntry(name: string): HTMLElement | null {
    return (
      screen.queryByRole("menuitem", { name }) ??
      screen.queryByRole("option", { name }) ??
      screen.queryByRole("button", { name }) ??
      screen.queryByText(name)
    );
  }

  async function chooseEntry(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ): Promise<void> {
    const entry = menuEntry(name);
    expect(entry, `${name} menu entry`).not.toBeNull();
    await user.click(entry as HTMLElement);
  }

  async function openActions(
    user: ReturnType<typeof userEvent.setup>,
    card: HTMLElement,
    title: string,
  ): Promise<void> {
    const { actions } = await rowControls(user, card, title);
    await user.click(actions);
  }

  function inlineTitle(): HTMLElement | null {
    return (
      screen.queryByRole("textbox", { name: "Thread title" }) ??
      screen.queryByLabelText("Thread title")
    );
  }

  it("hovered thread rows reveal archive and actions controls, and archive handles rejection", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
    renderApp(client);
    const sidebar = screen.getByRole("complementary", { name: /projects/i });

    const { archive } = await rowControls(
      user,
      threadCard("Auth refactor"),
      "Auth refactor",
    );
    await user.click(archive);
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toEqual([
        expect.objectContaining({
          method: "thread_archive",
          thread_id: "thread-1",
        }),
      ]),
    );

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_updated",
          thread: {
            ...thread({ thread_id: "thread-1", title: "Auth refactor" }),
            archived_at: 20,
          },
        } as unknown as EventEnvelope["event"],
      });
    });
    const braidGroup = within(sidebar)
      .getByRole("button", { name: /^braid$/ })
      .closest("li") as HTMLElement;
    const archivedSection = () =>
      within(sidebar).getByRole("region", { name: "Archived" });
    await user.click(
      within(archivedSection()).getByRole("button", { name: /^Archived\b/ }),
    );
    await waitFor(() => {
      expect(
        within(braidGroup).queryByText("Auth refactor"),
      ).not.toBeInTheDocument();
      expect(
        within(archivedSection()).getByText("Auth refactor"),
      ).toBeInTheDocument();
    });

    const rejectedRow = threadCard("Fallback thread");
    const rejected = await rowControls(user, rejectedRow, "Fallback thread");
    client.failMethod = "thread_archive";
    client.failMessage = "invalid_state: active work";
    await user.click(rejected.archive);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /invalid_state/i,
    );
    expect(within(sidebar).getByText("Fallback thread")).toBeInTheDocument();
  });

  it("thread actions rename submits inline, cancels on Escape and refuses blank titles", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
    renderApp(client);
    const sidebar = screen.getByRole("complementary", { name: /projects/i });

    await openActions(user, threadCard("Auth refactor"), "Auth refactor");
    await chooseEntry(user, "Rename");
    const textbox = inlineTitle();
    expect(textbox, "inline Thread title textbox").not.toBeNull();
    expect(textbox).toHaveValue("Auth refactor");
    await user.clear(textbox as HTMLElement);
    await user.type(textbox as HTMLElement, "Renamed title{Enter}");

    await waitFor(() =>
      expect(dispatched(client, "thread_rename")).toEqual([
        expect.objectContaining({
          method: "thread_rename",
          thread_id: "thread-1",
          title: "Renamed title",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_renamed",
          thread: {
            ...thread({ thread_id: "thread-1", title: "Renamed title" }),
          },
        } as unknown as EventEnvelope["event"],
      });
    });
    expect(
      await within(sidebar).findByText("Renamed title"),
    ).toBeInTheDocument();
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(workspace).getByText("Renamed title")).toBeInTheDocument();

    const renamedCard = threadCard("Renamed title");
    await openActions(user, renamedCard, "Renamed title");
    await chooseEntry(user, "Rename");
    const cancelled = inlineTitle();
    expect(cancelled, "inline Thread title textbox").not.toBeNull();
    await user.clear(cancelled as HTMLElement);
    await user.type(cancelled as HTMLElement, "Discarded{Escape}");
    expect(dispatched(client, "thread_rename")).toHaveLength(1);
    expect(within(sidebar).getByText("Renamed title")).toBeInTheDocument();

    await openActions(user, threadCard("Renamed title"), "Renamed title");
    await chooseEntry(user, "Rename");
    const blank = inlineTitle();
    expect(blank, "inline Thread title textbox").not.toBeNull();
    await user.clear(blank as HTMLElement);
    await user.type(blank as HTMLElement, "   {Enter}");
    expect(dispatched(client, "thread_rename")).toHaveLength(1);
  });

  it("thread actions copy submenu copies exact values and reports clipboard failures", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
    const writeText = vi.fn(async (_text: string): Promise<void> => {});
    const originalClipboard = Object.getOwnPropertyDescriptor(
      navigator,
      "clipboard",
    );
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      renderApp(client);
      const row = threadCard("Auth refactor");

      async function copyEntry(label: string): Promise<void> {
        if (!menuEntry(label)) {
          await openActions(user, row, "Auth refactor");
          await chooseEntry(user, "Copy");
        }
        await chooseEntry(user, label);
      }

      await copyEntry("Thread name");
      expect(writeText).toHaveBeenCalledWith("Auth refactor");
      await copyEntry("Thread ID");
      expect(writeText).toHaveBeenCalledWith("thread-1");
      await copyEntry("Project name");
      expect(writeText).toHaveBeenCalledWith("braid");
      await copyEntry("Project path");
      expect(writeText).toHaveBeenCalledWith("/work/braid");

      writeText.mockRejectedValueOnce(new Error("clipboard denied"));
      await copyEntry("Thread name");
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toMatch(/clipboard|copy|failed|could not/i);
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("thread actions delete requires confirmation and falls back to another thread", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
    renderApp(client);
    const sidebar = screen.getByRole("complementary", { name: /projects/i });

    await openActions(user, threadCard("Auth refactor"), "Auth refactor");
    await chooseEntry(user, "Delete");
    const dialog = await screen.findByRole("dialog", { name: "Delete thread" });
    const confirm =
      within(dialog).queryByRole("button", { name: /^delete thread$/i }) ??
      within(dialog).queryByRole("button", { name: /^delete$/i }) ??
      within(dialog).queryByRole("button", { name: /^confirm/i }) ??
      within(dialog).queryByRole("button", { name: /^remove/i });
    expect(confirm, "confirmed Delete thread action").not.toBeNull();
    await user.click(confirm as HTMLElement);

    await waitFor(() =>
      expect(dispatched(client, "thread_delete")).toEqual([
        expect.objectContaining({
          method: "thread_delete",
          thread_id: "thread-1",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 22,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_deleted",
          thread_id: "thread-1",
        } as unknown as EventEnvelope["event"],
      });
    });
    await waitFor(() =>
      expect(
        within(sidebar).queryByText("Auth refactor"),
      ).not.toBeInTheDocument(),
    );
    await openThread("Fallback thread");
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(workspace).getByText("Fallback thread")).toBeInTheDocument();

    await openActions(user, threadCard("Fallback thread"), "Fallback thread");
    await chooseEntry(user, "Delete");
    const secondDialog = await screen.findByRole("dialog", {
      name: "Delete thread",
    });
    await user.click(
      within(secondDialog).getByRole("button", { name: /cancel/i }),
    );
    expect(dispatched(client, "thread_delete")).toHaveLength(1);
    expect(within(sidebar).getByText("Fallback thread")).toBeInTheDocument();
  });
});

describe("project row lifecycle actions", () => {
  async function renderFolderApp(
    user: ReturnType<typeof userEvent.setup>,
    client: FakeClient,
  ): Promise<HTMLElement> {
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    return sidebar;
  }

  function twoProjectClient(): FakeClient {
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [
            thread({
              thread_id: "thread-1",
              title: "Auth refactor",
              updated_at: 30,
            }),
          ]
        : [
            thread({
              thread_id: "thread-b",
              project_id: "proj-2",
              title: "Beta thread",
              updated_at: 20,
            }),
          ],
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    return client;
  }

  async function projectRow(name: string): Promise<HTMLElement> {
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    const button = await within(sidebar).findByRole("button", {
      name,
    });
    const row = button.closest("li") as HTMLElement | null;
    expect(row, `${name} project row`).not.toBeNull();
    return row as HTMLElement;
  }

  async function projectControls(
    user: ReturnType<typeof userEvent.setup>,
    row: HTMLElement,
    name: string,
  ): Promise<{ actions: HTMLElement }> {
    await user.hover(row);
    within(row).getByRole("button", { name }).focus();
    const actions = within(row).queryByRole("button", {
      name: "Project actions",
    });
    expect(
      actions,
      "Project actions control on the project row",
    ).not.toBeNull();
    return { actions: actions as HTMLElement };
  }

  async function openProjectActions(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ): Promise<void> {
    const row = await projectRow(name);
    const { actions } = await projectControls(user, row, name);
    await user.click(actions);
  }

  function menuEntry(name: RegExp | string): HTMLElement | null {
    return (
      screen.queryByRole("menuitem", { name }) ??
      screen.queryByRole("option", { name }) ??
      screen.queryByRole("button", { name }) ??
      screen.queryByText(name)
    );
  }

  async function chooseEntry(
    user: ReturnType<typeof userEvent.setup>,
    name: RegExp | string,
  ): Promise<void> {
    const entry = menuEntry(name);
    expect(entry, `${String(name)} project menu entry`).not.toBeNull();
    await user.click(entry as HTMLElement);
  }

  function deleteConfirm(dialog: HTMLElement): HTMLElement | null {
    return (
      within(dialog).queryByRole("button", { name: /^delete project$/i }) ??
      within(dialog).queryByRole("button", { name: /^delete$/i }) ??
      within(dialog).queryByRole("button", { name: /^confirm/i }) ??
      within(dialog).queryByRole("button", { name: /^remove/i })
    );
  }

  it("project_row_exposes_project_actions_on_hover_and_focus", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
    await projectControls(user, await projectRow("braid"), "braid");
  });

  it("new_thread_menu_targets_the_selected_project_and_selects_created_thread", async () => {
    const user = userEvent.setup();
    const client = twoProjectClient();
    await renderFolderApp(user, client);
    await user.click(
      await screen.findByRole("button", { name: "Beta thread" }),
    );

    await clickProjectNewThread(user, "other");

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({
          project_id: "proj-2",
          workspace_mode: "auto",
        }),
      ]),
    );
    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(await within(pane).findByText("Auth refactor")).toBeInTheDocument();
  });

  it("project_actions_menu_groups_copy_settings_and_delete_and_alerts_copy_failure", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
    const writeText = vi.fn(async (_text: string): Promise<void> => {});
    const originalClipboard = Object.getOwnPropertyDescriptor(
      navigator,
      "clipboard",
    );
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      await openProjectActions(user, "other");
      const copy = menuEntry(/copy project name/i);
      const settings = menuEntry(/project settings/i);
      const remove = menuEntry(/delete project/i);
      expect(copy, "Copy Project Name menu entry").not.toBeNull();
      expect(settings, "Project Settings menu entry").not.toBeNull();
      expect(remove, "Delete Project menu entry").not.toBeNull();

      const groupOf = (entry: HTMLElement) =>
        entry.closest('[role="group"]') ?? entry.parentElement;
      const menuRoot =
        copy!.closest('[role="menu"]') ?? copy!.parentElement?.parentElement;
      const separator = menuRoot?.querySelector(
        '[role="separator"], hr, [data-separator]',
      );
      expect(groupOf(settings!)).toBe(groupOf(copy!));
      expect(
        groupOf(remove!) !== groupOf(copy!) || separator !== null,
        "Delete Project must be in a separate menu group",
      ).toBe(true);

      await user.click(copy as HTMLElement);
      expect(writeText).toHaveBeenCalledWith("other");

      writeText.mockRejectedValueOnce(new Error("clipboard denied"));
      await openProjectActions(user, "other");
      await user.click(menuEntry(/copy project name/i) as HTMLElement);
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toMatch(/clipboard|copy|failed|could not/i);
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("project_settings_focuses_the_chosen_project_card", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
    await openProjectActions(user, "other");
    await chooseEntry(user, /project settings/i);

    const dialog = await screen.findByRole("dialog", { name: /settings/i });
    const label = within(dialog).getByText("other");
    const card = label.closest("li") ?? label.closest("[data-project-id]");
    expect(card, "chosen project card in settings").not.toBeNull();
    await waitFor(() => {
      const active = document.activeElement;
      expect(card === active || card!.contains(active)).toBe(true);
    });
  });

  it("project_delete_confirmation_sends_payload_removes_rows_and_falls_back", async () => {
    const user = userEvent.setup();
    const client = twoProjectClient();
    const sidebar = await renderFolderApp(user, client);

    await openProjectActions(user, "braid");
    await chooseEntry(user, /delete project/i);
    const firstDialog = await screen.findByRole("dialog", {
      name: "Delete project",
    });
    await user.click(
      within(firstDialog).getByRole("button", { name: /cancel/i }),
    );
    expect(dispatched(client, "project_delete")).toHaveLength(0);
    expect(
      within(sidebar).getByRole("button", { name: "braid" }),
    ).toBeInTheDocument();

    await openProjectActions(user, "braid");
    await chooseEntry(user, /delete project/i);
    const dialog = await screen.findByRole("dialog", {
      name: "Delete project",
    });
    const confirm = deleteConfirm(dialog);
    expect(confirm, "confirmed Delete project action").not.toBeNull();
    await user.click(confirm as HTMLElement);

    await waitFor(() =>
      expect(dispatched(client, "project_delete")).toEqual([
        expect.objectContaining({
          method: "project_delete",
          project_id: "proj-1",
        }),
      ]),
    );
    await waitFor(() => {
      expect(
        within(sidebar).queryByRole("button", { name: /^braid$/ }),
      ).not.toBeInTheDocument();
      expect(
        within(sidebar).queryByText("Auth refactor"),
      ).not.toBeInTheDocument();
    });
    const host = client.store.getState().hosts[client.hostId];
    expect(host?.projects.map((item) => item.project_id)).not.toContain(
      "proj-1",
    );
    expect(host?.threads.map((item) => item.thread_id)).not.toContain(
      "thread-1",
    );
    expect(
      within(sidebar).getByRole("button", { name: /^other$/ }),
    ).toHaveAttribute("data-project-id", "proj-2");
    await openThread("Beta thread");
    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(await within(pane).findByText("Beta thread")).toBeInTheDocument();
  });

  it("rejected_project_delete_alerts_and_keeps_rows", async () => {
    const user = userEvent.setup();
    const client = twoProjectClient();
    client.failMethod = "project_delete";
    client.failMessage = "project delete refused";
    const sidebar = await renderFolderApp(user, client);

    await openProjectActions(user, "braid");
    await chooseEntry(user, /delete project/i);
    const dialog = await screen.findByRole("dialog", {
      name: "Delete project",
    });
    const confirm = deleteConfirm(dialog);
    expect(confirm, "confirmed Delete project action").not.toBeNull();
    await user.click(confirm as HTMLElement);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "project delete refused",
    );
    expect(
      within(sidebar).getByRole("button", { name: "braid" }),
    ).toBeInTheDocument();
    expect(
      within(sidebar).getByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
    const host = client.store.getState().hosts[client.hostId];
    expect(host?.projects.map((item) => item.project_id)).toContain("proj-1");
    expect(host?.threads.map((item) => item.thread_id)).toContain("thread-1");
  });

  it("project_actions_hides_reveal_in_finder_in_browser_mode", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
    await openProjectActions(user, "braid");
    expect(menuEntry(/copy project name/i)).not.toBeNull();
    expect(menuEntry(/project settings/i)).not.toBeNull();
    expect(menuEntry(/reveal in finder/i)).toBeNull();
  });
});

describe("global archived sidebar section", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  type ArchivedHttp = FakeClient["http"] & {
    listArchivedThreads?: () => Promise<Thread[]>;
  };

  function archivedThread(
    threadId: string,
    title: string,
    projectId: string,
    updatedAt: number,
  ): Thread {
    return thread({
      thread_id: threadId,
      title,
      project_id: projectId,
      workspace_id: `ws-${threadId}`,
      updated_at: updatedAt,
      archived_at: updatedAt,
    });
  }

  function defaultArchivedRows(): Thread[] {
    return [
      archivedThread(
        "thread-archived-project",
        "Archived braid thread",
        "proj-1",
        30,
      ),
      archivedThread(
        "thread-archived-scratch",
        "Archived scratch thread",
        "no-project",
        20,
      ),
      archivedThread(
        "thread-archived-extra",
        "Archived extra thread",
        "proj-1",
        10,
      ),
    ];
  }

  function archivedClient(rows: Thread[] = defaultArchivedRows()): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    client.http.listThreads.mockImplementation(async (projectId: string) =>
      projectId === "no-project"
        ? [
            thread({
              thread_id: "thread-scratch-active",
              title: "Active scratch thread",
              project_id: "no-project",
              updated_at: 40,
            }),
          ]
        : [
            thread({
              thread_id: "thread-braid-active",
              title: "Active braid thread",
              updated_at: 50,
            }),
          ],
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    (client.http as ArchivedHttp).listArchivedThreads = vi.fn(async () => rows);
    return client;
  }

  async function archivedGroup(sidebar: HTMLElement): Promise<{
    header: HTMLElement;
    section: HTMLElement;
  }> {
    const section = await within(sidebar).findByRole("region", {
      name: "Archived",
    });
    expect(section, "Archived region").toHaveAttribute(
      "data-inbox-section",
      "archived",
    );
    const header = within(section).getByRole("button", {
      name: "Archived",
    });
    expect(header, "Archived toggle").toHaveAttribute("aria-expanded");
    if (header.getAttribute("aria-expanded") === "false") {
      fireEvent.click(header);
      expect(header).toHaveAttribute("aria-expanded", "true");
    }
    return { header, section };
  }

  /** The Archived group stays global; project groups supply the listed rows. */
  function archivedCard(section: HTMLElement, title: string): HTMLElement {
    const card = within(section).getByText(title).closest("[data-thread-card]");
    expect(card, `${title} archived row`).not.toBeNull();
    return card as HTMLElement;
  }

  async function rowControls(
    user: ReturnType<typeof userEvent.setup>,
    card: HTMLElement,
    title: string,
  ): Promise<{ unarchive: HTMLElement; actions: HTMLElement }> {
    await user.hover(card);
    const titleButton = within(card).queryByRole("button", { name: title });
    titleButton?.focus();
    const unarchive = within(card).getByRole("button", {
      name: "Unarchive thread",
    });
    const actions = within(card).getByRole("button", {
      name: "Thread actions",
    });
    return { unarchive, actions };
  }

  function menuEntry(name: string): HTMLElement | null {
    return (
      screen.queryByRole("menuitem", { name }) ??
      screen.queryByRole("option", { name }) ??
      screen.queryByRole("button", { name }) ??
      screen.queryByText(name)
    );
  }

  async function chooseEntry(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ): Promise<void> {
    const entry = menuEntry(name);
    expect(entry, `${name} menu entry`).not.toBeNull();
    await user.click(entry as HTMLElement);
  }

  function archivedIds(section: HTMLElement): string[] {
    return [...section.querySelectorAll("[data-thread-card]")].map((card) =>
      String(card.getAttribute("data-thread-id")),
    );
  }

  it("opens an archived thread from its group without unarchiving it", async () => {
    const user = userEvent.setup();
    const client = archivedClient();
    const archived = defaultArchivedRows()[0]!;
    seedThread(client, archived, {
      turns: [persistedTurn({ thread_id: archived.thread_id })],
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    const card = archivedCard(section, "Archived braid thread");
    await user.click(
      within(card).getByRole("button", { name: "Archived braid thread" }),
    );

    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(
      await within(pane).findByText("Archived braid thread"),
    ).toBeInTheDocument();
    expect(
      within(pane).getByText(/Three modules were refactored/i),
    ).toBeInTheDocument();
    expect(card).toHaveAttribute("aria-current", "true");
    expect(dispatched(client, "thread_unarchive")).toEqual([]);
  });

  it("places one Archived group below projects and No Project and above Settings with archived scratch-space rows", async () => {
    const user = userEvent.setup();
    renderApp(archivedClient());

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const { section } = await archivedGroup(sidebar);
    const projectRows = [...sidebar.querySelectorAll("[data-project-id]")];
    const noProject = await within(sidebar).findByRole("button", {
      name: /^No Project$/,
    });
    const settings = within(sidebar).getByRole("button", {
      name: /settings/i,
    });
    expect(projectRows.length).toBeGreaterThan(0);

    expect(
      sidebar.querySelectorAll('[data-inbox-section="archived"]'),
    ).toHaveLength(1);
    expect(
      within(sidebar).getAllByRole("button", { name: "Archived" }),
    ).toHaveLength(1);

    for (const row of projectRows) {
      expect(
        row.compareDocumentPosition(section) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    }
    expect(
      noProject.compareDocumentPosition(section) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      section.compareDocumentPosition(settings) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    expect(
      within(section).getByText("Archived braid thread"),
    ).toBeInTheDocument();
    expect(
      within(section).getByText("Archived scratch thread"),
    ).toBeInTheDocument();
    expect(
      within(noProject.closest("li") as HTMLElement).queryByText(
        "Archived scratch thread",
      ),
    ).not.toBeInTheDocument();
  });

  it("collapses and expands Archived rows without losing or duplicating them", async () => {
    const user = userEvent.setup();
    renderApp(archivedClient());

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { header, section } = await archivedGroup(sidebar);
    const before = archivedIds(section).sort();
    expect(before).toEqual([
      "thread-archived-extra",
      "thread-archived-project",
      "thread-archived-scratch",
    ]);
    expect(header).toHaveAttribute("aria-expanded", "true");

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "false");
    expect(archivedIds(section)).toEqual([]);
    expect(
      within(sidebar).queryByText("Archived braid thread"),
    ).not.toBeInTheDocument();

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");
    const after = archivedIds(section).sort();
    expect(after).toEqual(before);
    expect(new Set(after).size).toBe(after.length);
  });

  it("reuses thread row actions on archived rows for unarchive rename delete and copy", async () => {
    const user = userEvent.setup();
    const client = archivedClient();
    const writeText = vi.fn(async (_text: string): Promise<void> => {});
    const originalClipboard = Object.getOwnPropertyDescriptor(
      navigator,
      "clipboard",
    );
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      renderApp(client);
      const sidebar = await screen.findByRole("complementary", {
        name: /projects/i,
      });
      await useFolderView(user, sidebar);
      const { section } = await archivedGroup(sidebar);

      const first = archivedCard(section, "Archived braid thread");
      const controls = await rowControls(user, first, "Archived braid thread");
      expect(controls.unarchive).toBeInTheDocument();
      expect(controls.actions).toBeInTheDocument();

      const scratch = archivedCard(section, "Archived scratch thread");
      const scratchControls = await rowControls(
        user,
        scratch,
        "Archived scratch thread",
      );
      await user.click(scratchControls.actions);
      expect(menuEntry("Rename")).not.toBeNull();
      expect(menuEntry("Copy")).not.toBeNull();
      expect(menuEntry("Delete")).not.toBeNull();
      await chooseEntry(user, "Copy");
      await chooseEntry(user, "Thread name");
      expect(writeText).toHaveBeenCalledWith("Archived scratch thread");

      await user.click(controls.actions);
      await chooseEntry(user, "Rename");
      const titleInput = screen.getByRole("textbox", {
        name: "Thread title",
      });
      await user.clear(titleInput);
      await user.type(titleInput, "Renamed archived thread{Enter}");
      await waitFor(() =>
        expect(dispatched(client, "thread_rename")).toEqual([
          expect.objectContaining({
            method: "thread_rename",
            thread_id: "thread-archived-project",
            title: "Renamed archived thread",
          }),
        ]),
      );
      act(() => {
        client.emit({
          seq: 100,
          stream_id: "thread:thread-archived-project",
          event: {
            type: "thread_renamed",
            thread: archivedThread(
              "thread-archived-project",
              "Renamed archived thread",
              "proj-1",
              30,
            ),
          } as unknown as EventEnvelope["event"],
        });
      });
      expect(
        await within(section).findByText("Renamed archived thread"),
      ).toBeInTheDocument();

      const renamedScratch = archivedCard(section, "Archived scratch thread");
      const unarchive = (
        await rowControls(user, renamedScratch, "Archived scratch thread")
      ).unarchive;
      await user.click(unarchive);
      await waitFor(() =>
        expect(dispatched(client, "thread_unarchive")).toEqual([
          expect.objectContaining({
            method: "thread_unarchive",
            thread_id: "thread-archived-scratch",
          }),
        ]),
      );
      act(() => {
        client.emit({
          seq: 101,
          stream_id: "thread:thread-archived-scratch",
          event: {
            type: "thread_updated",
            thread: {
              ...archivedThread(
                "thread-archived-scratch",
                "Archived scratch thread",
                "no-project",
                20,
              ),
              archived_at: null,
            },
          } as unknown as EventEnvelope["event"],
        });
      });
      await waitFor(() =>
        expect(
          within(section).queryByText("Archived scratch thread"),
        ).not.toBeInTheDocument(),
      );
      await waitFor(() => {
        const noProject = within(sidebar).getByRole("button", {
          name: /^No Project$/,
        });
        expect(
          within(noProject.closest("li") as HTMLElement).getByText(
            "Archived scratch thread",
          ),
        ).toBeInTheDocument();
      });

      const extra = archivedCard(section, "Archived extra thread");
      await user.click(
        (await rowControls(user, extra, "Archived extra thread")).actions,
      );
      await chooseEntry(user, "Delete");
      const dialog = await screen.findByRole("dialog", {
        name: "Delete thread",
      });
      await user.click(
        within(dialog).getByRole("button", { name: /^delete thread$/i }),
      );
      await waitFor(() =>
        expect(dispatched(client, "thread_delete")).toEqual([
          expect.objectContaining({
            method: "thread_delete",
            thread_id: "thread-archived-extra",
          }),
        ]),
      );
      act(() => {
        client.emit({
          seq: 102,
          stream_id: "thread:thread-archived-extra",
          event: {
            type: "thread_deleted",
            thread_id: "thread-archived-extra",
          } as unknown as EventEnvelope["event"],
        });
      });
      await waitFor(() =>
        expect(
          within(section).queryByText("Archived extra thread"),
        ).not.toBeInTheDocument(),
      );
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("pages more than ten archived rows through Show more", async () => {
    const user = userEvent.setup();
    const rows = Array.from({ length: 12 }, (_, index) =>
      archivedThread(
        `thread-archived-page-${index}`,
        `Archived thread ${index}`,
        "proj-1",
        100 - index,
      ),
    );
    renderApp(archivedClient(rows));

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    expect(archivedIds(section)).toHaveLength(10);
    await user.click(
      within(section).getByRole("button", { name: "Show more" }),
    );
    expect(archivedIds(section)).toHaveLength(12);
    expect(
      within(section).queryByRole("button", { name: "Show more" }),
    ).toBeNull();
  });

  it("shows an empty state when the archive is empty", async () => {
    renderApp(archivedClient([]));

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    expect(archivedIds(section)).toEqual([]);
    expect(
      within(section).getByText(
        /no archived|nothing archived|empty archive|archive is empty/i,
      ),
    ).toBeInTheDocument();
  });

  it("keeps archived rows after a project and thread refetch", async () => {
    const user = userEvent.setup();
    const client = archivedClient();
    renderApp(client);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    const before = archivedIds(section).sort();
    const beforeFetches = client.http.listThreads.mock.calls.length;

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(client.http.listThreads.mock.calls.length).toBeGreaterThan(
        beforeFetches,
      ),
    );
    await waitFor(() => expect(archivedIds(section).sort()).toEqual(before));
    for (const title of [
      "Archived braid thread",
      "Archived scratch thread",
      "Archived extra thread",
    ]) {
      expect(within(section).getByText(title)).toBeInTheDocument();
    }
  });
});

/** Step 8 App handlers: active-host commands, refreshed projections, existing flows. */
describe("Step 8 arrangement handlers at App level", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function arrangementClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    client.http.listTurns.mockResolvedValue([]);
    Object.assign(client.http, {
      listArchivedThreads: vi.fn(async () => [] as Thread[]),
    });
    seedThread(client, {
      thread_id: "arrange-one",
      title: "Arrange one",
      status: "idle",
      pinned_at: null,
      snoozed_until: null,
      archived_at: null,
    });
    seedThread(client, {
      thread_id: "arrange-two",
      title: "Arrange two",
      status: "waiting_approval",
      pinned_at: null,
      snoozed_until: null,
      archived_at: null,
    });
    return client;
  }

  function applyProjection(client: FakeClient, method: string): void {
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      const record = asRecord(command) ?? {};
      if (
        method === record.method &&
        [
          "thread_pin",
          "thread_unpin",
          "thread_snooze",
          "thread_wake",
          "thread_archive",
          "thread_unarchive",
        ].includes(method)
      ) {
        const id = String(record.thread_id ?? "");
        const current = client.store
          .getState()
          .hosts[client.hostId]?.threads.find((item) => item.thread_id === id);
        if (current) {
          client.emit({
            seq: 400 + client.submit.mock.calls.length,
            stream_id: `thread:${id}`,
            event: {
              type: "thread_updated",
              thread: {
                ...current,
                pinned_at: method === "thread_pin" ? 5 : current.pinned_at,
                snoozed_until:
                  method === "thread_snooze"
                    ? Number(record.snoozed_until)
                    : current.snoozed_until,
                archived_at:
                  method === "thread_archive" ? 5 : current.archived_at,
              },
            } as unknown as EventEnvelope["event"],
          });
        }
      }
      return original?.(command) ?? { status: "accepted", data: null };
    });
  }

  it("issues pin, unpin, snooze, wake and archive commands with explicit thread ids", async () => {
    const user = userEvent.setup();
    const client = arrangementClient();
    applyProjection(client, "thread_pin");
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const braidHeader = await within(sidebar).findByRole("button", {
      name: /^braid$/,
    });
    const braidGroup = braidHeader.closest("li") as HTMLElement;
    const row = within(braidGroup)
      .getByText("Arrange one")
      .closest("[data-thread-card]") as HTMLElement;
    await user.hover(row);
    const pin = within(row).getByRole("button", { name: "Pin thread" });
    await user.click(pin);

    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toEqual([
        expect.objectContaining({
          method: "thread_pin",
          thread_id: "arrange-one",
        }),
      ]),
    );
    const stored = client.store.getState().hosts[client.hostId];
    expect(
      stored?.threads.find((item) => item.thread_id === "arrange-one")
        ?.pinned_at,
    ).toBe(5);
    expect(within(braidGroup).getByText("Arrange one")).toBeInTheDocument();
    const pinnedRow = within(braidGroup)
      .getByText("Arrange one")
      .closest("[data-thread-card]") as HTMLElement;
    await user.hover(pinnedRow);
    expect(
      within(pinnedRow).getByRole("button", { name: "Unpin thread" }),
    ).toBeInTheDocument();
    expect(dispatched(client, "thread_pin")[0]).not.toHaveProperty("host_id");
  });

  it("keeps filter, collapse, history and approval flows working with section rows", async () => {
    const user = userEvent.setup();
    const client = arrangementClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "Other",
    };
    client.http.listProjects.mockResolvedValue([project(), other]);
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });

    await user.click(
      await within(sidebar).findByRole("button", { name: "Project filter" }),
    );
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    await user.click(within(filter).getByRole("option", { name: "Other" }));
    fireEvent.keyDown(filter, { key: "Escape" });
    expect(within(sidebar).queryByText("Arrange one")).toBeNull();

    const folder = await within(sidebar).findByRole("button", {
      name: "Other",
    });
    await user.click(folder);
    await user.click(folder);
    expect(folder).toHaveAttribute("aria-expanded", "true");

    await user.click(screen.getByRole("button", { name: /approvals/i }));
    const sheet = await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    expect(sheet).not.toBeInTheDocument();
    expect(dispatched(client, "approval_respond")).toEqual([]);
  });
});

// The browser build never mounts the desktop updater: no app update control,
// no architecture warning and no Update Everything entry, while the ordinary
// footer stays usable.
describe("browser app update boundary", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  it("renders no desktop app update surface in browser mode", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });

    expect(
      within(sidebar).queryByRole("button", { name: "App update" }),
    ).toBeNull();
    expect(
      within(sidebar).queryByRole("button", { name: "Update everything" }),
    ).toBeNull();
    expect(within(sidebar).queryByText(/apple silicon/i)).toBeNull();

    await user.click(within(sidebar).getByRole("button", { name: "Usage" }));
    expect(
      await screen.findByRole("region", { name: "Usage" }),
    ).toBeInTheDocument();
  });
});

describe("session detail work log and tool evidence", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  type User = ReturnType<typeof userEvent.setup>;

  function evidenceTool(
    seed: Partial<ToolCallProgress> &
      Pick<ToolCallProgress, "tool_call_id" | "name" | "category">,
  ): ToolCallProgress {
    return {
      status: "completed",
      output_preview: null,
      blob_sha256: null,
      ...seed,
    };
  }

  const WORK_LOG_NAME =
    /work log|work summary|tool activity|tool calls|\btools?\b|activities|entries|\bsteps?\b|expand work/i;

  function turnRoot(turnId: string): HTMLElement {
    const root = document.querySelector(
      `[data-turn-id="${turnId}"]`,
    ) as HTMLElement | null;
    expect(root, `turn row ${turnId}`).not.toBeNull();
    return root as HTMLElement;
  }

  function workLogSummary(root: HTMLElement): HTMLElement | null {
    return (
      within(root).queryByRole("button", { name: WORK_LOG_NAME }) ??
      (root.querySelector("[data-work-log-summary]") as HTMLElement | null)
    );
  }

  async function openWorkLog(user: User, turnId: string): Promise<HTMLElement> {
    const root = turnRoot(turnId);
    const summary = workLogSummary(root);
    expect(summary, `collapsed work log summary for ${turnId}`).not.toBeNull();
    await user.click(summary as HTMLElement);
    return root;
  }

  /** The nearest button that toggles one entry, or a nearby expand control. */
  function expandControlFor(title: string): HTMLElement | null {
    const label = screen.queryByText(title);
    if (!label) return null;
    let node: HTMLElement | null = label as HTMLElement;
    while (node && node !== document.body) {
      if (node.tagName === "BUTTON") return node;
      node = node.parentElement;
    }
    node = label as HTMLElement;
    while (node && node !== document.body) {
      const button = within(node).queryByRole("button", {
        name: /expand|details|show|view/i,
      });
      if (button) return button;
      node = node.parentElement;
    }
    return null;
  }

  async function expandEntry(user: User, title: string): Promise<void> {
    const control = expandControlFor(title);
    expect(control, `expand control for ${title}`).not.toBeNull();
    await user.click(control as HTMLElement);
  }

  function precedes(a: HTMLElement, b: HTMLElement): boolean {
    return (
      (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0
    );
  }

  function entryText(label: string): string {
    const element = screen.queryByText(label);
    if (!element) return "";
    const row = element.closest(
      "[data-tool-call-id], li",
    ) as HTMLElement | null;
    return ((row ?? element.parentElement)?.textContent ?? "").replace(
      /\s+/g,
      " ",
    );
  }

  function mentions(text: string, count: number, category: RegExp): boolean {
    const word: Record<number, string> = { 1: "one", 2: "two" };
    const number = `(?:\\b${count}\\b|\\b${word[count] ?? count}\\b)`;
    const countFirst = new RegExp(
      `${number}[^\\d]{0,40}(?:${category.source})`,
      "i",
    );
    const categoryFirst = new RegExp(
      `(?:${category.source})[^\\d]{0,40}${number}`,
      "i",
    );
    return countFirst.test(text) || categoryFirst.test(text);
  }

  function hasDuration(text: string): boolean {
    return (
      /\b\d+(?:\.\d+)?\s*(?:ms|s\b|sec\b|secs\b|seconds?\b|m\b|min\b|mins\b|minutes?\b|h\b|hours?\b)/i.test(
        text,
      ) || /\b\d+:\d{2}(?::\d{2})?\b/.test(text)
    );
  }

  function boundedCodeElement(text: string): HTMLElement | null {
    const label = screen.queryByText(text);
    if (!label) return null;
    let node: HTMLElement | null = label as HTMLElement;
    let monospace = false;
    let bounded = false;
    while (node && node !== document.body) {
      const className = String(node.className ?? "");
      if (className.includes("font-mono")) monospace = true;
      if (
        /overflow-(auto|x-auto|hidden)|max-w-|max-h-|truncate|break-all/.test(
          className,
        )
      ) {
        bounded = true;
      }
      node = node.parentElement;
    }
    return monospace && bounded ? (label as HTMLElement) : null;
  }

  function copyButtonNear(text: string): HTMLElement | null {
    const label = screen.queryByText(text);
    if (!label) return null;
    let node: HTMLElement | null = label as HTMLElement;
    while (node && node !== document.body) {
      const button = within(node).queryByRole("button", { name: /^copy\b/i });
      if (button) return button;
      node = node.parentElement;
    }
    return null;
  }

  async function seedCompletedTurn(
    tools: ToolCallProgress[],
    overrides: Partial<Turn> = {},
  ): Promise<FakeClient> {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Session detail" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-detail",
            user_message: { text: "do the work", attachments: [] },
            assistant_message: "done",
            tool_calls: tools,
            ...overrides,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Session detail" }),
    ]);
    renderApp(client);
    await openThread("Session detail");
    return client;
  }

  it("AC-005 collapses the work log and expands entries chronologically and independently", async () => {
    const user = userEvent.setup();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "read-1",
        name: "read_file",
        category: "file_read",
        title: "Read auth module",
        input: "src/auth.ts",
        started_at: 1000,
        finished_at: 1100,
      }),
      evidenceTool({
        tool_call_id: "read-2",
        name: "read_file",
        category: "file_read",
        title: "Read config module",
        input: "src/config.ts",
        started_at: 2000,
        finished_at: 2100,
      }),
      evidenceTool({
        tool_call_id: "edit-1",
        name: "apply_patch",
        category: "file_change",
        title: "Edit auth module",
        started_at: 3000,
        finished_at: 3200,
      }),
      evidenceTool({
        tool_call_id: "cmd-1",
        name: "shell",
        category: "command",
        title: "Run test suite",
        input: "cargo test",
        started_at: 4000,
        finished_at: 9000,
      }),
      evidenceTool({
        tool_call_id: "web-1",
        name: "web_search",
        category: "web_search",
        title: "Search the web",
        input: "rust ownership",
        started_at: 10000,
        finished_at: 10500,
        metadata: {
          files: [],
          todos: [],
          web: {
            query: "rust ownership",
            results: [
              {
                title: "Ownership chapter",
                url: "https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html",
                snippet: "ownership-snippet-only",
              },
            ],
          },
        },
      }),
    ]);

    const root = turnRoot("turn-detail");
    const summaries = within(root).getAllByRole("button", {
      name: WORK_LOG_NAME,
    });
    expect(summaries, "exactly one work-log summary").toHaveLength(1);
    const summaryText = summaries[0]!.textContent ?? "";
    expect(mentions(summaryText, 2, /read/i), "two reads").toBe(true);
    expect(mentions(summaryText, 1, /(change|edit)/i), "one edit").toBe(true);
    expect(mentions(summaryText, 1, /(command|shell)/i), "one command").toBe(
      true,
    );
    expect(mentions(summaryText, 1, /web/i), "one web search").toBe(true);
    expect(hasDuration(summaryText), "elapsed duration").toBe(true);

    const titles = [
      "Read auth module",
      "Read config module",
      "Edit auth module",
      "Run test suite",
      "Search the web",
    ];
    for (const hidden of titles) {
      expect(
        screen.queryByText(hidden),
        `${hidden} hidden while collapsed`,
      ).not.toBeInTheDocument();
    }

    await user.click(summaries[0]!);

    const nodes = titles.map((title) => {
      const node = screen.queryByText(title);
      expect(node, `${title} entry after expanding work log`).not.toBeNull();
      return node as HTMLElement;
    });
    for (let index = 1; index < nodes.length; index += 1) {
      expect(
        precedes(nodes[index - 1]!, nodes[index]!),
        `${titles[index - 1]} precedes ${titles[index]} by started_at`,
      ).toBe(true);
    }

    await expandEntry(user, "Run test suite");
    expect(await screen.findByText("cargo test")).toBeInTheDocument();
    expect(
      screen.queryByText("ownership-snippet-only"),
      "another entry stays collapsed",
    ).not.toBeInTheDocument();
    await expandEntry(user, "Search the web");
    expect(
      await screen.findByText("ownership-snippet-only"),
    ).toBeInTheDocument();
    expect(screen.getByText("cargo test")).toBeInTheDocument();
  });

  it("AC-006 shows command text, output, exit 1 in bounded monospace with a copy action", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async (_text: string): Promise<void> => {});
    const originalClipboard = Object.getOwnPropertyDescriptor(
      navigator,
      "clipboard",
    );
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      await seedCompletedTurn([
        evidenceTool({
          tool_call_id: "cmd-evidence",
          name: "shell",
          category: "command",
          title: "Run cargo test",
          input: "cargo test",
          input_truncated: false,
          status: "failed",
          output_preview: "1 test failed in main.rs",
          exit_code: 1,
          started_at: 1000,
          finished_at: 9000,
        }),
      ]);
      await openWorkLog(user, "turn-detail");
      await expandEntry(user, "Run cargo test");

      expect(await screen.findByText("cargo test")).toBeInTheDocument();
      expect(screen.getByText("1 test failed in main.rs")).toBeInTheDocument();
      expect(screen.getByText(/exit\s*1/i)).toBeInTheDocument();
      expect(
        boundedCodeElement("cargo test"),
        "command in bounded monospace area",
      ).not.toBeNull();
      expect(
        boundedCodeElement("1 test failed in main.rs"),
        "output in bounded monospace area",
      ).not.toBeNull();

      const copy =
        screen.queryByRole("button", { name: /^copy command$/i }) ??
        copyButtonNear("cargo test");
      expect(copy, "copy command action").not.toBeNull();
      // userEvent installs its own clipboard stub; restore the spy before the
      // copy click so the inspector writes through the observed mock.
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { writeText },
      });
      await user.click(copy as HTMLElement);
      expect(writeText).toHaveBeenCalledWith("cargo test");
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("AC-008 remaining categories expose their dedicated evidence", async () => {
    const user = userEvent.setup();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "read-evidence",
        name: "read_file",
        category: "file_read",
        title: "Read auth source",
        input: "src/lib/auth.ts",
        output_preview: "export function signIn() { return true; }",
        metadata: { files: [{ path: "src/lib/auth.ts" }], todos: [] },
      }),
      evidenceTool({
        tool_call_id: "search-evidence",
        name: "grep",
        category: "file_search",
        title: "Find TODOs",
        input: "TODO",
        metadata: {
          files: [],
          todos: [],
          search: { pattern: "TODO", matches: ["src/a.ts:12", "src/b.ts:30"] },
        },
      }),
      evidenceTool({
        tool_call_id: "web-search-evidence",
        name: "web_search",
        category: "web_search",
        title: "Web query",
        input: "rust ownership",
        metadata: {
          files: [],
          todos: [],
          web: {
            query: "rust ownership",
            results: [
              {
                title: "Ownership chapter",
                url: "https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html",
                snippet: "ownership-snippet-only",
              },
            ],
          },
        },
      }),
      evidenceTool({
        tool_call_id: "web-fetch-evidence",
        name: "web_fetch",
        category: "web_fetch",
        title: "Fetch docs",
        metadata: {
          files: [],
          todos: [],
          web: {
            url: "https://example.com/docs",
            results: [],
            content: "Fetched document body",
          },
        },
      }),
      evidenceTool({
        tool_call_id: "todo-evidence",
        name: "update_plan",
        category: "todo_list",
        title: "Plan steps",
        metadata: {
          files: [],
          todos: [
            { text: "Write tests", status: "completed" },
            { text: "Refactor parser", status: "in_progress" },
            { text: "Ship release", status: "pending" },
          ],
        },
      }),
      evidenceTool({
        tool_call_id: "dynamic-evidence",
        name: "mcp__custom_tool",
        category: "dynamic",
        title: "Dynamic tool",
        input: '{"query":"x","limit":5}',
      }),
      evidenceTool({
        tool_call_id: "skill-evidence",
        name: "Skill",
        category: "skill",
        title: "Run review skill",
        metadata: {
          files: [],
          todos: [],
          skill: { name: "review-skill", arguments: '{"scope":"auth"}' },
        },
      }),
    ]);
    await openWorkLog(user, "turn-detail");

    await expandEntry(user, "Read auth source");
    expect(await screen.findByText("src/lib/auth.ts")).toBeInTheDocument();
    expect(screen.getByText(/export function signIn\(\)/)).toBeInTheDocument();

    await expandEntry(user, "Find TODOs");
    expect(await screen.findByText("src/a.ts:12")).toBeInTheDocument();
    expect(screen.getByText("src/b.ts:30")).toBeInTheDocument();

    await expandEntry(user, "Web query");
    expect(await screen.findByText("rust ownership")).toBeInTheDocument();
    const resultLink = await screen.findByRole("link", {
      name: /Ownership chapter/i,
    });
    expect(resultLink).toHaveAttribute(
      "href",
      "https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html",
    );
    expect(resultLink.getAttribute("rel") ?? "").toMatch(/noopener/);

    await expandEntry(user, "Fetch docs");
    expect(
      await screen.findByText("Fetched document body"),
    ).toBeInTheDocument();
    expect(
      screen
        .getAllByRole("link")
        .some(
          (link) => link.getAttribute("href") === "https://example.com/docs",
        ),
    ).toBe(true);

    await expandEntry(user, "Plan steps");
    for (const text of ["Write tests", "Refactor parser", "Ship release"]) {
      expect(await screen.findByText(text)).toBeInTheDocument();
    }
    const planText = entryText("Plan steps");
    expect(planText).toMatch(/completed|done/i);
    expect(planText).toMatch(/in.progress|active|running/i);
    expect(planText).toMatch(/pending/i);

    await expandEntry(user, "Dynamic tool");
    expect(await screen.findByText("mcp__custom_tool")).toBeInTheDocument();
    const dynamicText = entryText("Dynamic tool").replace(/\s+/g, " ");
    expect(dynamicText).toMatch(/"query"\s*:\s*"x"/);
    expect(dynamicText).toMatch(/"limit"\s*:\s*5/);

    await expandEntry(user, "Run review skill");
    const skillText = entryText("Run review skill").replace(/\s+/g, " ");
    expect(skillText).toMatch(/skill/i);
    expect(skillText).toContain("review-skill");
    expect(skillText).toMatch(/"scope"\s*:\s*"auth"/);
  });

  it("AC-008 a missing optional field renders a neutral label rather than a broken panel", async () => {
    const user = userEvent.setup();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "fetch-empty",
        name: "web_fetch",
        category: "web_fetch",
        title: "Fetch without content",
        metadata: {
          files: [],
          todos: [],
          web: { url: "https://example.com/empty", results: [] },
        },
      }),
    ]);
    await openWorkLog(user, "turn-detail");
    await expandEntry(user, "Fetch without content");
    expect(
      await screen.findByText("https://example.com/empty"),
    ).toBeInTheDocument();
    const panel = entryText("Fetch without content");
    expect(panel).toMatch(
      /not provided|no content|unavailable|not available|none|unknown|empty/i,
    );
    expect(panel).not.toMatch(/undefined|\[object Object\]|NaN/);
  });

  function fileLightbox(): HTMLElement | null {
    return (document.querySelector('[role="dialog"]') ??
      document.querySelector("[data-testid*=lightbox]") ??
      document.querySelector("[data-testid*=Lightbox]") ??
      document.querySelector("dialog")) as HTMLElement | null;
  }

  function seedFileReadTurn(
    client: FakeClient,
    turnId: string,
    title: string,
    path: string,
  ): void {
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "File preview" },
      {
        turns: [
          persistedTurn({
            turn_id: turnId,
            tool_calls: [
              evidenceTool({
                tool_call_id: `read-${turnId}`,
                name: "read_file",
                category: "file_read",
                title,
                input: path,
                metadata: { files: [{ path }], todos: [] },
              }),
            ],
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "File preview" }),
    ]);
  }

  it("AC-009 PNG file read renders a bounded thumbnail that opens and dismisses the lightbox", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.getWorkspaceFile.mockResolvedValue(
      new Blob(["png-bytes"], { type: "image/png" }),
    );
    const path = "docs/shot.png";
    seedFileReadTurn(client, "turn-image", "Read screenshot", path);
    renderApp(client);
    await openThread("File preview");
    await openWorkLog(user, "turn-image");
    await expandEntry(user, "Read screenshot");

    await waitFor(() =>
      expect(client.http.getWorkspaceFile).toHaveBeenCalledWith("ws-1", path),
    );
    const root = turnRoot("turn-image");
    const thumbnail = await within(root).findByRole("img", {
      name: /shot\.png/i,
    });
    expect(
      thumbnail.getAttribute("alt") ?? "",
      "thumbnail names the workspace file",
    ).toContain("shot.png");
    expect(
      String(thumbnail.className),
      "thumbnail carries a sizing class",
    ).toMatch(/max-|w-|h-|size-|object-/i);

    fireEvent.click(thumbnail);
    const lightbox = fileLightbox();
    expect(lightbox, "thumbnail opens the accessible lightbox").not.toBeNull();
    expect(
      within(lightbox as HTMLElement).getByRole("img"),
      "lightbox shows the fetched image",
    ).toBeInTheDocument();
    await user.click(
      within(lightbox as HTMLElement).getByRole("button", { name: /close/i }),
    );
    expect(fileLightbox(), "close action dismisses the lightbox").toBeNull();

    fireEvent.click(thumbnail);
    expect(fileLightbox()).not.toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(fileLightbox(), "Escape dismisses the lightbox").toBeNull(),
    );
  });

  it("AC-009 UTF-8 text file is fetched on demand and rendered as selectable monospace", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const body = "export const answer = 42;\n// selectable text\n";
    client.http.getWorkspaceFile.mockResolvedValue(
      new Blob([body], { type: "text/plain; charset=utf-8" }),
    );
    const path = "src/answer.ts";
    seedFileReadTurn(client, "turn-text", "Read answer source", path);
    renderApp(client);
    await openThread("File preview");
    await openWorkLog(user, "turn-text");
    await expandEntry(user, "Read answer source");

    // On-demand fetch is satisfied either by an explicit load/preview action or
    // by an automatic fetch when the expanded entry mounts its file view.
    const root = turnRoot("turn-text");
    const load = within(root).queryByRole("button", {
      name: /load|preview|show file|fetch|open file/i,
    });
    if (load) await user.click(load);
    await waitFor(() =>
      expect(client.http.getWorkspaceFile).toHaveBeenCalledWith("ws-1", path),
    );

    const content = await within(root).findByText(/answer = 42/);
    expect(
      content,
      "fetched UTF-8 bytes are rendered as text",
    ).toBeInTheDocument();
    let node: HTMLElement | null = content as HTMLElement;
    let monospace = false;
    let bounded = false;
    while (node && node !== document.body) {
      const className = String(node.className ?? "");
      if (className.includes("font-mono") || node.tagName === "PRE")
        monospace = true;
      if (
        /overflow-(auto|x-auto|hidden)|max-w-|max-h-|truncate|break-all/.test(
          className,
        )
      ) {
        bounded = true;
      }
      node = node.parentElement;
    }
    expect(monospace, "text is selectable monospace content").toBe(true);
    expect(bounded, "text stays bounded so it cannot widen the pane").toBe(
      true,
    );
  });

  async function fallbackPanel(
    user: User,
    title: string,
    path: string,
    fetchImpl: () => Promise<Blob>,
  ): Promise<{ text: string; row: HTMLElement }> {
    const client = createFakeClient();
    client.http.getWorkspaceFile.mockImplementation(fetchImpl);
    seedFileReadTurn(client, "turn-fallback", title, path);
    const view = renderApp(client);
    try {
      await openThread("File preview");
      await openWorkLog(user, "turn-fallback");
      await expandEntry(user, title);
      const label = screen.getByText(title);
      const row = (label.closest("[data-tool-call-id], li") ??
        label.parentElement) as HTMLElement;
      return { text: (row.textContent ?? "").replace(/\s+/g, " "), row };
    } finally {
      view.unmount();
    }
  }

  it("AC-009 missing and oversize files show explicit non-crashing fallbacks", async () => {
    const user = userEvent.setup();
    const cases = [
      {
        label: "missing",
        title: "Read gone file",
        path: "docs/gone.png",
        fetch: () =>
          Promise.reject(
            Object.assign(new Error("Workspace file not found"), {
              code: "not_found",
              status: 404,
            }),
          ),
        reason:
          /not found|missing|unavailable|could not be found|does not exist/i,
      },
      {
        label: "oversize",
        title: "Read big file",
        path: "assets/big.png",
        fetch: () =>
          Promise.reject(
            Object.assign(new Error("preview is limited to 2097152 bytes"), {
              code: "payload_too_large",
              status: 413,
            }),
          ),
        reason:
          /too large|oversize|size limit|limited to|2\s*MiB|2\s*MB|exceeds/i,
      },
    ];
    for (const testCase of cases) {
      const { text, row } = await fallbackPanel(
        user,
        testCase.title,
        testCase.path,
        testCase.fetch,
      );
      expect(text, `${testCase.label} fallback names the reason`).toMatch(
        testCase.reason,
      );
      expect(
        text,
        `${testCase.label} fallback never leaks raw values`,
      ).not.toMatch(/undefined|\[object Object\]|NaN/);
      expect(
        within(row).queryByRole("img", {
          name: new RegExp(testCase.path.split("/").pop() ?? "$^"),
        }),
        `${testCase.label} must not render a broken image`,
      ).toBeNull();
    }
  });

  it("AC-009 binary and active HTML/SVG files show explicit non-crashing fallbacks", async () => {
    const user = userEvent.setup();
    const binary = new Blob([new Uint8Array([0x00, 0xff, 0x80])], {
      type: "application/octet-stream",
    });
    const activeSvg = new Blob(['<svg onload="alert(1)"></svg>'], {
      type: "application/octet-stream",
    });
    const activeHtml = new Blob(["<script>alert(1)</script>"], {
      type: "application/octet-stream",
    });
    const cases = [
      {
        label: "binary",
        title: "Read data file",
        path: "assets/blob.bin",
        blob: binary,
        reason:
          /binary|not previewable|cannot (?:be )?preview|unsupported|unsafe/i,
      },
      {
        label: "active SVG",
        title: "Read vector file",
        path: "assets/icon.svg",
        blob: activeSvg,
        reason:
          /unsafe|active|script|not previewable|cannot (?:be )?preview|unsupported|blocked|disallowed/i,
      },
      {
        label: "active HTML",
        title: "Read markup file",
        path: "assets/index.html",
        blob: activeHtml,
        reason:
          /unsafe|active|script|not previewable|cannot (?:be )?preview|unsupported|blocked|disallowed/i,
      },
    ];
    for (const testCase of cases) {
      const { text, row } = await fallbackPanel(
        user,
        testCase.title,
        testCase.path,
        async () => testCase.blob,
      );
      expect(text, `${testCase.label} fallback names the reason`).toMatch(
        testCase.reason,
      );
      expect(
        text,
        `${testCase.label} fallback never leaks raw values`,
      ).not.toMatch(/undefined|\[object Object\]|NaN/);
      expect(
        text,
        `${testCase.label} never echoes active markup`,
      ).not.toContain("alert(1)");
      expect(
        within(row).queryByRole("img", {
          name: new RegExp(
            (testCase.path.split("/").pop() ?? "$^").replace(".", "\\."),
          ),
        }),
        `${testCase.label} must not render a broken image`,
      ).toBeNull();
    }
  });

  it("AC-030 bounds the mounted work-log window and keeps one primary scroller", async () => {
    const user = userEvent.setup();
    const titles = Array.from(
      { length: 40 },
      (_, index) => `Bounded entry ${String(index).padStart(2, "0")}`,
    );
    await seedCompletedTurn(
      titles.map((title, index) =>
        evidenceTool({
          tool_call_id: `bounded-${index}`,
          name: "shell",
          category: "command",
          title,
          input: `echo ${index}`,
          started_at: index * 1000,
          finished_at: index * 1000 + 10,
        }),
      ),
    );
    await openWorkLog(user, "turn-detail");
    const mounted = () => titles.filter((title) => screen.queryByText(title));
    const initial = mounted();
    expect(initial.length).toBeGreaterThan(0);
    expect(
      initial.length,
      "mounted entries stay within the fixed window",
    ).toBeLessThanOrEqual(30);
    const control = screen.queryByRole("button", {
      name: /show\s*(more|earlier)|more entries|earlier entries|older entries|show previous|show next/i,
    });
    expect(control, "explicit Show more/earlier control").not.toBeNull();
    await user.click(control as HTMLElement);
    const changed = mounted();
    expect(
      changed.some((title) => !initial.includes(title)),
      "Show control changes the mounted window",
    ).toBe(true);

    const marked = Array.from(
      document.querySelectorAll('[data-primary-scroll="true"]'),
    ) as HTMLElement[];
    const scrollers =
      marked.length > 0
        ? marked
        : (Array.from(
            document.querySelectorAll(
              '[data-testid="virtual-timeline-scroll"]',
            ),
          ) as HTMLElement[]);
    expect(scrollers, "exactly one primary scroll container").toHaveLength(1);
  });

  it("AC-030 a long path and command stay inside bounded monospace areas", async () => {
    const user = userEvent.setup();
    const longPath = `src/${"very-long-nested-directory/".repeat(12)}Module.ts`;
    const longCommand =
      `cargo test --workspace ${"--feature long-feature-name ".repeat(10)}`.trim();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "long-read",
        name: "read_file",
        category: "file_read",
        title: "Read long path",
        input: longPath,
        metadata: { files: [{ path: longPath }], todos: [] },
      }),
      evidenceTool({
        tool_call_id: "long-command",
        name: "shell",
        category: "command",
        title: "Run long command",
        input: longCommand,
        started_at: 2000,
        finished_at: 3000,
      }),
    ]);
    await openWorkLog(user, "turn-detail");
    await expandEntry(user, "Read long path");
    await expandEntry(user, "Run long command");
    expect(
      boundedCodeElement(longPath),
      "long path stays in a bounded monospace area",
    ).not.toBeNull();
    expect(
      boundedCodeElement(longCommand),
      "long command stays in a bounded monospace area",
    ).not.toBeNull();
  });

  it("merges turn-linked activities into the turn row and orders unassigned activity by created_at", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const first = persistedTurn({
      turn_id: "turn-first",
      created_at: 10,
      user_message: { text: "first prompt", attachments: [] },
      assistant_message: "first done",
    });
    const second = persistedTurn({
      turn_id: "turn-second",
      ordinal: 2,
      created_at: 30,
      user_message: { text: "second prompt", attachments: [] },
      assistant_message: "second done",
    });
    seedThread(client, { title: "Ordering" }, { turns: [first, second] });
    client.http.listThreads.mockResolvedValue([thread({ title: "Ordering" })]);
    renderApp(client);
    await openThread("Ordering");
    expect(await screen.findByText("first prompt")).toBeInTheDocument();

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-linked",
            thread_id: "thread-1",
            turn_id: "turn-first",
            kind: "system",
            summary: "Linked notice",
            payload: {},
            created_at: 20,
          },
        },
      });
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-loose",
            thread_id: "thread-1",
            turn_id: null,
            kind: "system",
            summary: "Unassigned notice",
            payload: {},
            created_at: 25,
          },
        },
      });
    });

    const linked = await screen.findByText("Linked notice");
    const loose = await screen.findByText("Unassigned notice");
    const firstRoot = turnRoot("turn-first");
    const secondRoot = turnRoot("turn-second");
    expect(
      firstRoot.contains(linked),
      "turn-linked activity renders inside its turn row",
    ).toBe(true);
    expect(secondRoot.contains(linked)).toBe(false);
    expect(
      precedes(firstRoot, loose),
      "unassigned activity follows the earlier turn",
    ).toBe(true);
    expect(
      precedes(loose, secondRoot),
      "unassigned activity precedes the later turn",
    ).toBe(true);
  });
});

describe("session detail live state and assistant output", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function nowRegion(): HTMLElement | null {
    const candidates = [
      ...document.querySelectorAll('[role="status"]'),
      ...document.querySelectorAll("[data-testid*=now]"),
      ...document.querySelectorAll(
        '[aria-label*="status"], [aria-label*="Status"], [aria-label*="live"], [aria-label*="Live"]',
      ),
    ] as HTMLElement[];
    return (
      candidates.find((element) =>
        /elapsed|running|tool|queue|approval|stop|working/i.test(
          element.textContent ?? "",
        ),
      ) ?? null
    );
  }

  function elapsedSeconds(text: string): number | null {
    const colon = /(\d{1,2}):(\d{2})\b/.exec(text);
    if (colon) {
      return Number(colon[1]) * 60 + Number(colon[2]);
    }
    const bare = /(\d+(?:\.\d+)?)\s*s\b/i.exec(text);
    return bare ? Number(bare[1]) : null;
  }

  function findLightbox(): HTMLElement | null {
    return (document.querySelector('[role="dialog"]') ??
      document.querySelector("[data-testid*=lightbox]") ??
      document.querySelector("[data-testid*=Lightbox]") ??
      document.querySelector("dialog")) as HTMLElement | null;
  }

  function hasGradient(root: HTMLElement): boolean {
    return [...root.querySelectorAll("*")].some(
      (element) =>
        /gradient/.test(String(element.className)) ||
        /gradient/.test(element.getAttribute("style") ?? ""),
    );
  }

  function hasCollapseStyle(root: HTMLElement): boolean {
    return [...root.querySelectorAll("*")].some((element) =>
      /line-clamp|max-h|overflow-hidden|truncate|collapsed/i.test(
        `${String(element.className)} ${element.getAttribute("style") ?? ""}`,
      ),
    );
  }

  function liveFixture(client: FakeClient, threadId = "thread-live"): void {
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const activeTool: ToolCallProgress = {
      tool_call_id: "live-tool",
      name: "shell",
      status: "running",
      output_preview: "running tests",
      blob_sha256: null,
    };
    seedThread(
      client,
      { thread_id: threadId, title: "Live status", status: "working" },
      {
        turns: [
          turn({
            thread_id: threadId,
            status: "running",
            started_at: 1,
          }),
        ],
        queued: [
          turn({
            thread_id: threadId,
            turn_id: "q1",
            status: "queued",
            user_message: { text: "first queued", attachments: [] },
          }),
          turn({
            thread_id: threadId,
            turn_id: "q2",
            status: "queued",
            user_message: { text: "second queued", attachments: [] },
          }),
        ],
        approvals: [approval({ thread_id: threadId, turn_id: "turn-1" })],
        hot: hotSnapshot({ turn_id: "turn-1", active_tools: [activeTool] }),
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: threadId, title: "Live status", status: "working" }),
    ]);
  }

  it("AC-012 live status shows elapsed time, active tool, queue count and approval above the composer", async () => {
    const base = new Date(2026, 0, 1, 0, 0, 0).getTime();
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(base);
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      const client = createFakeClient();
      liveFixture(client);

      renderApp(client);
      await openThread("Live status");
      await waitFor(() => expect(nowRegion()).not.toBeNull());
      const region = nowRegion() as HTMLElement;
      const composer = screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for actions",
      );
      expect(
        region.compareDocumentPosition(composer) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();

      const text = () => region.textContent ?? "";
      expect(text()).toMatch(/shell|thinking/i);
      expect(text()).toMatch(/\b2\b[^\n]{0,30}queue|queue[^\n]{0,30}\b2\b/i);
      expect(text()).toMatch(/approval/i);

      const first = elapsedSeconds(text());
      expect(first, "the status bar should show elapsed time").not.toBeNull();
      act(() => {
        nowSpy.mockReturnValue(base + 5000);
        vi.advanceTimersByTime(5000);
      });
      const second = elapsedSeconds(text());
      expect(second, "elapsed time should advance").not.toBeNull();
      expect(second as number).toBeGreaterThan(first as number);
    } finally {
      vi.useRealTimers();
      nowSpy.mockRestore();
    }
  });

  it("ThreadNow shows the active tool count and opens a waiting subagent child view", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const activeTools: ToolCallProgress[] = [
      {
        tool_call_id: "live-tool-a",
        name: "shell",
        status: "running",
        output_preview: "running tests",
        blob_sha256: null,
      },
      {
        tool_call_id: "live-tool-b",
        name: "read",
        status: "running",
        output_preview: "reading files",
        blob_sha256: null,
      },
    ];
    seedThread(
      client,
      { thread_id: "thread-live", title: "Live status", status: "working" },
      {
        turns: [
          turn({ thread_id: "thread-live", status: "running", started_at: 1 }),
        ],
        approvals: [
          approval({
            thread_id: "thread-live",
            turn_id: "turn-1",
            approval_id: "child-approval-1",
            subagent_id: "sa-wait",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-wait",
            thread_id: "thread-live",
            title: "Auth audit",
            status: "running",
            capabilities: subagentCapabilities({ child_approval: true }),
          }),
        ],
        hot: hotSnapshot({
          turn_id: "turn-1",
          active_tools: activeTools,
        }),
      },
    );
    client.subagentHistories["sa-wait"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-wait",
        thread_id: "thread-live",
        title: "Auth audit",
        status: "running",
        capabilities: subagentCapabilities({ child_approval: true }),
      }),
      [subagentItem(1, { text: "Waiting on the child approval" })],
    );

    renderApp(client);
    await openThread("Live status");
    await waitFor(() => expect(nowRegion()).not.toBeNull());
    const region = nowRegion() as HTMLElement;
    expect(region.textContent ?? "").toMatch(
      /2\s+(?:active\s+)?tools?\b|(?:active\s+)?tools?\s*[:=]?\s*2\b/i,
    );

    const waiting = within(region)
      .getAllByRole("button")
      .find((button) =>
        /auth audit|waiting|needs (you|approval|input)/i.test(
          `${button.getAttribute("aria-label") ?? ""} ${button.textContent ?? ""}`,
        ),
      );
    expect(waiting, "a waiting child subagent entry").toBeDefined();
    await user.click(waiting as HTMLElement);
    await waitFor(() =>
      expect(
        document.querySelector('[data-subagent-view="sa-wait"]'),
      ).not.toBeNull(),
    );
  });

  it("AC-012 stop controls stay actionable and the status explains stopping", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    liveFixture(client);

    renderApp(client);
    await openThread("Live status");
    await waitFor(() => expect(nowRegion()).not.toBeNull());
    const region = nowRegion() as HTMLElement;
    const stop =
      within(region).queryByRole("button", { name: /^stop$/i }) ??
      within(region).queryByRole("button", { name: /cancel/i }) ??
      screen.queryByRole("button", { name: /^cancel$/i });
    expect(stop, "the status area should keep a Stop action").not.toBeNull();

    await user.click(stop as HTMLElement);
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(1),
    );
    expect(dispatched(client, "turn_cancel")[0]).toEqual(
      expect.objectContaining({ hold_queue: false }),
    );

    const holds = screen.getAllByRole("button", {
      name: /stop\s*&\s*hold queue/i,
    });
    expect(holds.length).toBeGreaterThan(0);
    await user.click(holds[0]!);
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(2),
    );
    expect(dispatched(client, "turn_cancel")[1]).toEqual(
      expect.objectContaining({ hold_queue: true }),
    );
    expect(nowRegion()?.textContent).toMatch(/stopping|cancelling/i);
  });

  it("AC-013 live thinking caps the preview, marks it live and replaces it with full Markdown", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const markers = [
      "decision start",
      "line two alpha",
      "line three bravo",
      "line four charlie",
      "line five delta",
      "line six echo",
    ];
    const reasoning = ["**decision start**", ...markers.slice(1)].join("\n");
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-think", title: "Live thinking", status: "working" },
      {
        turns: [
          turn({
            thread_id: "thread-think",
            turn_id: "turn-think",
            status: "running",
          }),
        ],
        hot: hotSnapshot({ turn_id: "turn-think", reasoning }),
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-think",
        title: "Live thinking",
        status: "working",
      }),
    ]);

    renderApp(client);
    await openThread("Live thinking");
    const pane = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const countMarkers = () =>
      markers.filter((marker) => (pane.textContent ?? "").includes(marker))
        .length;

    expect(pane.textContent).toMatch(/live|streaming/i);
    expect(
      countMarkers(),
      "the live preview should show at most four lines",
    ).toBeLessThanOrEqual(4);

    const thinkingRow =
      within(pane).queryByRole("button", {
        name: /thinking|reasoning|live/i,
      }) ?? (pane.querySelector("summary") as HTMLElement | null);
    expect(
      thinkingRow,
      "the thinking preview should be activatable",
    ).not.toBeNull();
    await user.click(thinkingRow as HTMLElement);

    expect(countMarkers()).toBe(markers.length);
    expect(
      within(pane).getByText("decision start").closest("strong"),
    ).not.toBeNull();
    expect(
      ((pane.textContent ?? "").match(/line six echo/g) ?? []).length,
      "the preview must be replaced, not duplicated",
    ).toBe(1);
  });

  it("AC-013 persisted reasoning stays collapsed and expands through the Markdown renderer", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-done", title: "Done reasoning", status: "idle" },
      {
        turns: [
          persistedTurn({
            thread_id: "thread-done",
            turn_id: "turn-done",
            reasoning_summary: "**Chosen** design after review.\nsecond line",
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-done", title: "Done reasoning" }),
    ]);

    renderApp(client);
    await openThread("Done reasoning");
    const root = await waitFor(() => {
      const found = document.querySelector(
        '[data-turn-id="turn-done"]',
      ) as HTMLElement | null;
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });

    const collapsible: HTMLElement | null =
      root.querySelector("details") ??
      within(root).queryByRole("button", { name: /reasoning|thinking/i });
    expect(
      collapsible,
      "persisted reasoning should be collapsed",
    ).not.toBeNull();
    if (collapsible instanceof HTMLDetailsElement) {
      expect(collapsible).not.toHaveAttribute("open");
      await user.click(collapsible.querySelector("summary") as HTMLElement);
    } else {
      expect(collapsible).toHaveAttribute("aria-expanded", "false");
      await user.click(collapsible as HTMLElement);
    }

    expect(within(root).getByText("Chosen").closest("strong")).not.toBeNull();
    expect(within(root).getByText(/second line/)).toBeInTheDocument();
  });

  it("AC-017 attachment image opens a lightbox that closes on close and Escape", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    descriptor.capabilities.supports_attachments = true;
    descriptor.capabilities.max_attachment_bytes = 1_000_000;
    client.store.setHostDescriptor(client.hostId, descriptor);
    const picture: AttachmentInfo = {
      attachment_id: "att-img",
      thread_id: "thread-img",
      name: "shot.png",
      mime_type: "image/png",
      size_bytes: 128,
      sha256: "d".repeat(64),
      created_at: 1,
    };
    client.http.getAttachment.mockResolvedValue(
      new Blob(["png-bytes"], { type: "image/png" }),
    );
    seedThread(
      client,
      { thread_id: "thread-img", title: "Image attachment", status: "idle" },
      {
        turns: [
          turn({
            thread_id: "thread-img",
            turn_id: "turn-img",
            status: "completed",
            user_message: { text: "look at this", attachments: ["att-img"] },
          }),
        ],
        attachments: [picture],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-img", title: "Image attachment" }),
    ]);

    renderApp(client);
    await openThread("Image attachment");
    await user.click(
      await screen.findByRole("button", { name: "Preview shot.png" }),
    );
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    const image = await within(timeline).findByRole("img", {
      name: "shot.png",
    });
    fireEvent.click(image);

    const lightbox = findLightbox();
    expect(
      lightbox,
      "the attachment image should open a lightbox",
    ).not.toBeNull();
    expect(
      within(lightbox as HTMLElement).getByRole("img"),
      "the lightbox should show the attachment image",
    ).toBeInTheDocument();
    await user.click(
      within(lightbox as HTMLElement).getByRole("button", { name: /close/i }),
    );
    expect(findLightbox()).toBeNull();

    fireEvent.click(image);
    expect(findLightbox()).not.toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(findLightbox()).toBeNull());
  });

  it("AC-017 long user message starts collapsed with a gradient and keeps attachments", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    descriptor.capabilities.supports_attachments = true;
    descriptor.capabilities.max_attachment_bytes = 1_000_000;
    client.store.setHostDescriptor(client.hostId, descriptor);
    const tail = "TAILMARKER-complete-message-ends-here";
    const note: AttachmentInfo = {
      attachment_id: "att-note",
      thread_id: "thread-long",
      name: "note.txt",
      mime_type: "text/plain",
      size_bytes: 32,
      sha256: "e".repeat(64),
      created_at: 1,
    };
    seedThread(
      client,
      { thread_id: "thread-long", title: "Long message", status: "idle" },
      {
        turns: [
          turn({
            thread_id: "thread-long",
            turn_id: "turn-long",
            status: "completed",
            user_message: {
              text: `${"BEGIN-LONG ".repeat(200)}${tail}`,
              attachments: ["att-note"],
            },
          }),
        ],
        attachments: [note],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-long", title: "Long message" }),
    ]);

    renderApp(client);
    await openThread("Long message");
    const root = await waitFor(() => {
      const found = document.querySelector(
        '[data-turn-id="turn-long"]',
      ) as HTMLElement | null;
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });

    const reveal = within(root).queryByRole("button", {
      name: /show full message/i,
    });
    expect(
      reveal,
      "a collapsed long message needs a Show full message control",
    ).not.toBeNull();
    expect(
      !(root.textContent ?? "").includes(tail) || hasCollapseStyle(root),
      "the long message should start collapsed",
    ).toBe(true);
    expect(
      hasGradient(root),
      "the collapsed message should show a gradient fade",
    ).toBe(true);
    expect(
      within(root).getByRole("button", { name: "Preview note.txt" }),
    ).toBeInTheDocument();

    await user.click(reveal as HTMLElement);
    expect((root.textContent ?? "").includes(tail)).toBe(true);
    expect(
      within(root).getByRole("button", { name: "Preview note.txt" }),
    ).toBeInTheDocument();
  });
});

// Subagent rows, the child pane and child approvals. The expected markup
// contract reuses the existing `data-agent-logo` marks and adds:
// `[data-subagent-id]` rows, `[data-subagent-status]`/`[data-subagent-elapsed]`
// inside a row or group, `[data-subagent-group]` for a stacked group,
// `[data-subagent-completion]` for a finished-run activity,
// `[data-subagent-view="<id>"]` for the child pane and `[data-subagent-item]`
// for each rendered child evidence item.
describe("subagent rows and child view", () => {
  afterEach(() => {
    platformHarness.mode = "web";
  });

  type DesktopManager = {
    hosts: () => AnyRecord[];
    totalPendingApprovals: () => number;
    onUpdate: (listener: () => void) => () => void;
    activeHostId: () => string;
    selectHost: (hostId: string) => void;
    pendingApprovals: () => Array<{
      hostId: string;
      hostName?: string;
      approval: Approval;
    }>;
    pendingActionApprovals: () => unknown[];
    authRequiredThreads: () => unknown[];
    respondApproval: (
      hostId: string,
      threadId: string,
      approvalId: string,
      decision: unknown,
    ) => Promise<unknown>;
    notify: () => void;
  };

  function createDesktopManager(client: FakeClient): DesktopManager {
    const listeners = new Set<() => void>();
    const pendingApprovals = () =>
      Object.values(
        client.store.getState().hosts[client.hostId]?.approvalsByThread ?? {},
      )
        .flat()
        .filter((item) => item.status === "pending")
        .map((item) => ({
          hostId: client.hostId,
          hostName: "Local Host",
          approval: item,
        }));
    return {
      hosts: () => [
        {
          hostId: client.hostId,
          displayName: "Local Host",
          kind: "local_embedded",
          status: "connected",
          pendingApprovals: pendingApprovals().length,
          enabled: true,
        },
      ],
      totalPendingApprovals: () => pendingApprovals().length,
      onUpdate: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      activeHostId: () => client.hostId,
      selectHost: () => undefined,
      pendingApprovals,
      pendingActionApprovals: () => [],
      authRequiredThreads: () => [],
      respondApproval: (_hostId, threadId, approvalId, decision) =>
        client.submit({
          method: "approval_respond",
          thread_id: threadId,
          approval_id: approvalId,
          decision,
          command_id: "cmd-approval",
        }),
      notify: () => {
        for (const listener of listeners) listener();
      },
    };
  }

  function renderDesktop(client: FakeClient, manager: DesktopManager) {
    return render(
      <AppProviders>
        <App
          client={client as unknown as AppClient}
          manager={
            manager as unknown as NonNullable<
              Parameters<typeof App>[0]["manager"]
            >
          }
        />
      </AppProviders>,
    );
  }

  async function findRow(subagentId: string): Promise<HTMLElement> {
    return waitFor(() => {
      const row = document.querySelector(`[data-subagent-id="${subagentId}"]`);
      expect(row, `subagent row ${subagentId}`).not.toBeNull();
      return row as HTMLElement;
    });
  }

  function rowAction(row: HTMLElement): HTMLElement {
    const action = within(row)
      .getAllByRole("button")
      .find((button) =>
        /open|view/i.test(
          `${button.getAttribute("aria-label") ?? ""} ${button.textContent ?? ""}`,
        ),
      );
    if (!action) throw new Error("subagent row open action is missing");
    return action;
  }

  async function openChildView(
    user: ReturnType<typeof userEvent.setup>,
    subagentId: string,
  ): Promise<HTMLElement> {
    const row = await findRow(subagentId);
    await user.click(rowAction(row));
    return waitFor(() => {
      const view = document.querySelector(
        `[data-subagent-view="${subagentId}"]`,
      );
      expect(view, `child view ${subagentId}`).not.toBeNull();
      return view as HTMLElement;
    });
  }

  async function openApprovals(
    user: ReturnType<typeof userEvent.setup>,
  ): Promise<HTMLElement> {
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: "Approvals" }),
    );
    return waitFor(() => {
      const inbox = document.querySelector(
        'section[aria-label="Approval inbox"]',
      );
      expect(inbox).not.toBeNull();
      return inbox as HTMLElement;
    });
  }

  it("AC-024 renders one subagent row and a stacked group that expands", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const progressTail = "and never repeating the trailing fragment";
    const longProgress = `Reading every auth call site ${progressTail} ${"detail ".repeat(40)}`;
    seedThread(
      client,
      { title: "Subagent turns" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-1",
            ordinal: 1,
            assistant_message: "Parent one done",
          }),
          persistedTurn({
            turn_id: "turn-2",
            ordinal: 2,
            assistant_message: "Parent two done",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-1",
            parent_turn_id: "turn-1",
            status: "running",
            progress: longProgress,
          }),
          subagentSummary({
            subagent_id: "sa-2",
            parent_turn_id: "turn-2",
            provider: "codex",
            status: "running",
          }),
          subagentSummary({
            subagent_id: "sa-3",
            parent_turn_id: "turn-2",
            provider: "claude",
            status: "completed",
            finished_at: 61_000,
          }),
          subagentSummary({
            subagent_id: "sa-4",
            parent_turn_id: "turn-2",
            provider: "opencode",
            status: "running",
          }),
          subagentSummary({
            subagent_id: "sa-5",
            parent_turn_id: "turn-2",
            provider: "acp-custom",
            status: "failed",
            error_code: "child_failed",
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Subagent turns" }),
    ]);
    renderApp(client);
    await openThread("Subagent turns");
    expect(await screen.findByText("Parent one done")).toBeInTheDocument();

    const single = await findRow("sa-1");
    expect(single.closest('[data-turn-id="turn-1"]')).not.toBeNull();
    expect(single.querySelectorAll("[data-agent-logo]")).toHaveLength(1);
    expect(single.querySelector("[data-subagent-status]")).not.toBeNull();
    expect(single).toHaveTextContent("Auth audit");
    expect(
      single.querySelector("[data-subagent-elapsed]")?.textContent ?? "",
    ).toMatch(/\d/);
    const visible = single.textContent ?? "";
    const titled = Array.from(single.querySelectorAll("[title]")).some(
      (element) => (element.getAttribute("title") ?? "").includes(progressTail),
    );
    expect(
      !visible.includes(progressTail) || titled,
      "progress stays truncated with the full text addressable",
    ).toBe(true);
    expect(within(single).getAllByRole("button").length).toBeGreaterThan(0);

    const group = await waitFor(() => {
      const element = document.querySelector("[data-subagent-group]");
      expect(element, "subagent group").not.toBeNull();
      return element as HTMLElement;
    });
    expect(group.closest('[data-turn-id="turn-2"]')).not.toBeNull();
    expect(group.querySelectorAll("[data-agent-logo]")).toHaveLength(3);
    expect(group.textContent ?? "").toContain("+1");
    expect(group.querySelector("[data-subagent-status]")).not.toBeNull();
    expect(
      group.querySelector("[data-subagent-elapsed]")?.textContent ?? "",
    ).toMatch(/\d/);
    expect(document.querySelectorAll("[data-subagent-id]")).toHaveLength(1);

    const expand = within(group)
      .getAllByRole("button")
      .find((button) =>
        /expand|show|subagents?/i.test(
          `${button.getAttribute("aria-label") ?? ""} ${button.textContent ?? ""}`,
        ),
      );
    expect(expand, "group expand action").toBeDefined();
    await user.click(expand as HTMLElement);
    await waitFor(() =>
      expect(document.querySelectorAll("[data-subagent-id]")).toHaveLength(5),
    );

    const card = await findRow("sa-2");
    await user.click(rowAction(card));
    await waitFor(() =>
      expect(
        document.querySelector('[data-subagent-view="sa-2"]'),
      ).not.toBeNull(),
    );
  });

  it("AC-024 opens a child view with a back action and its own timeline", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Child views" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-1",
            ordinal: 1,
            assistant_message: "Parent one",
          }),
          persistedTurn({
            turn_id: "turn-2",
            ordinal: 2,
            assistant_message: "Parent two",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-steer",
            parent_turn_id: "turn-1",
            title: "Steerable child",
            status: "running",
            capabilities: subagentCapabilities({
              steer: true,
              cancel: true,
              child_approval: false,
            }),
          }),
          subagentSummary({
            subagent_id: "sa-readonly",
            parent_turn_id: "turn-2",
            title: "Read only child",
            status: "completed",
            finished_at: 61_000,
            capabilities: subagentCapabilities({ native_child_events: false }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-steer"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-steer",
        title: "Steerable child",
        capabilities: subagentCapabilities({ steer: true, cancel: true }),
      }),
      [
        subagentItem(1, { kind: "reasoning", text: "Child reasoning summary" }),
        subagentItem(2, { kind: "tool", text: "Ran cargo test" }),
      ],
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Child views" }),
    ]);
    renderApp(client);
    await openThread("Child views");
    expect(await screen.findByText("Parent one")).toBeInTheDocument();

    const view = await openChildView(user, "sa-steer");
    expect(within(view).getByRole("button", { name: /back/i })).toBeVisible();
    expect(
      within(view).getByText("Child reasoning summary"),
    ).toBeInTheDocument();
    expect(within(view).getByText("Ran cargo test")).toBeInTheDocument();
    const steer =
      within(view).queryByRole("textbox", { name: /steer/i }) ??
      within(view).queryByPlaceholderText(/steer/i);
    expect(steer, "steer composer").not.toBeNull();
    expect(
      within(view).getByRole("button", { name: /cancel/i }),
    ).toBeInTheDocument();
    expect(within(view).queryByRole("button", { name: /approve/i })).toBeNull();
    expect(
      within(view).getByText(
        /no child approval|approvals? (are )?(not )?(available|supported)|child approval.*(disabled|unavailable)/i,
      ),
    ).toBeInTheDocument();

    await user.click(within(view).getByRole("button", { name: /back/i }));
    await waitFor(() =>
      expect(document.querySelector("[data-subagent-view]")).toBeNull(),
    );
    expect(screen.getByText("Parent one")).toBeInTheDocument();

    const readonly = await openChildView(user, "sa-readonly");
    expect(within(readonly).getByText(/read-only/i)).toBeInTheDocument();
    expect(within(readonly).queryByRole("textbox")).toBeNull();
    expect(
      within(readonly).queryByRole("button", { name: /cancel/i }),
    ).toBeNull();
    expect(
      within(readonly).queryByRole("button", { name: /approve/i }),
    ).toBeNull();
  });

  it("AC-024 a child with an already-applied delta still loads full ordered history once and expands a truncated item", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Hydrated child" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-hydrate",
            title: "Hydrated child",
            status: "running",
            item_count: 3,
            last_sequence: 3,
          }),
        ],
      },
    );
    const ordered = [
      subagentItem(1, { text: "Child item 001" }),
      subagentItem(2, { text: "Already streamed item two" }),
      subagentItem(3, {
        text: "Truncated child preview",
        text_truncated: true,
        blob_sha256: "blob-hydrate-3",
      }),
    ];
    // The parent stream already applied one delta before the pane was opened.
    client.store.applyEvent(client.hostId, {
      seq: 20,
      stream_id: "thread:thread-1",
      event: {
        type: "subagent_delta",
        thread_id: "thread-1",
        subagent_id: "sa-hydrate",
        item: ordered[1] as SubagentItem,
      },
    });
    client.subagentHistories["sa-hydrate"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-hydrate",
        title: "Hydrated child",
        status: "running",
        item_count: ordered.length,
        last_sequence: ordered.length,
      }),
      ordered,
    );
    client.http.getBlob.mockResolvedValue(
      new Blob(["complete truncated child text marker"]),
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Hydrated child" }),
    ]);

    renderApp(client);
    await openThread("Hydrated child");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    const view = await openChildView(user, "sa-hydrate");

    await waitFor(() =>
      expect(client.subagentHistory).toHaveBeenCalledWith(
        "thread-1",
        "sa-hydrate",
      ),
    );
    await waitFor(() =>
      expect(within(view).getByText("Child item 001")).toBeInTheDocument(),
    );
    expect(
      within(view).getByText("Truncated child preview"),
    ).toBeInTheDocument();
    expect(
      (view.textContent ?? "").match(/Already streamed item two/g) ?? [],
      "a replayed delta is merged by sequence instead of duplicated",
    ).toHaveLength(1);
    const mounted = Array.from(
      view.querySelectorAll("[data-subagent-item]"),
    ).map((item) => item.textContent ?? "");
    expect(mounted.join("\n")).toMatch(
      /Child item 001[\s\S]*Already streamed item two[\s\S]*Truncated child preview/,
    );

    const expand = within(view)
      .getAllByRole("button")
      .find((button) =>
        /show full|expand|full text|view full/i.test(
          `${button.getAttribute("aria-label") ?? ""} ${button.textContent ?? ""}`,
        ),
      );
    expect(
      expand,
      "a truncated item expands through the blob reader",
    ).toBeDefined();
    await user.click(expand as HTMLElement);
    await waitFor(() =>
      expect(client.http.getBlob).toHaveBeenCalledWith("blob-hydrate-3"),
    );
    expect(
      await within(view).findByText(/complete truncated child text marker/i),
    ).toBeInTheDocument();
  });

  it("AC-023 unsupported steer and cancel leave the read-only run unchanged", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Read only run" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-readonly",
            title: "Read only child",
            status: "completed",
            finished_at: 61_000,
            capabilities: subagentCapabilities({ native_child_events: false }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-readonly"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-readonly",
        title: "Read only child",
        status: "completed",
        finished_at: 61_000,
        capabilities: subagentCapabilities({ native_child_events: false }),
        item_count: 1,
        last_sequence: 1,
      }),
      [subagentItem(1, { text: "Final child result" })],
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Read only run" }),
    ]);

    renderApp(client);
    await openThread("Read only run");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    const before = JSON.stringify(
      client.store.getState().hosts[client.hostId]?.subagentRunsByThread?.[
        "thread-1"
      ],
    );

    const view = await openChildView(user, "sa-readonly");
    expect(within(view).getByText(/read-only/i)).toBeInTheDocument();
    expect(within(view).getByText("Final child result")).toBeInTheDocument();
    expect(within(view).queryByRole("textbox")).toBeNull();
    expect(
      within(view).queryByRole("button", { name: /cancel|steer|approve/i }),
    ).toBeNull();

    const host = client.store.getState().hosts[client.hostId];
    expect(
      host?.subagentRunsByThread?.["thread-1"]?.find(
        (run) => run.subagent_id === "sa-readonly",
      )?.status,
    ).toBe("completed");
    expect(JSON.stringify(host?.subagentRunsByThread?.["thread-1"])).toBe(
      before,
    );
    const controlMethods = client.submit.mock.calls
      .map(([command]) => String(asRecord(command)?.method ?? ""))
      .filter(
        (method) =>
          method.startsWith("subagent_steer") ||
          method.startsWith("subagent_cancel"),
      );
    expect(controlMethods).toHaveLength(0);
  });

  it("AC-023 a capable child dispatches steer with trimmed text and cancel without fabricating unsupported controls", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Steerable child" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-steer",
            title: "Steerable child",
            status: "running",
            capabilities: subagentCapabilities({ steer: true, cancel: true }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-steer"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-steer",
        title: "Steerable child",
        capabilities: subagentCapabilities({ steer: true, cancel: true }),
      }),
      [subagentItem(1, { text: "Child is running the tests" })],
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Steerable child" }),
    ]);
    renderApp(client);
    const row = document.querySelector('[data-thread-id="thread-1"]');
    if (!(row instanceof HTMLElement)) {
      throw new Error("thread row missing");
    }
    await user.click(
      within(row).getByRole("button", { name: "Steerable child" }),
    );
    expect(await screen.findByText("Parent")).toBeInTheDocument();

    const view = await openChildView(user, "sa-steer");
    const steerBox =
      within(view).queryByRole("textbox", { name: /steer/i }) ??
      within(view).queryByPlaceholderText(/steer/i);
    expect(steerBox, "steer composer").not.toBeNull();
    await user.type(
      steerBox as HTMLElement,
      "   focus on the parser boundary  ",
    );

    const send = within(view)
      .getAllByRole("button")
      .find((button) =>
        /send|steer/i.test(
          `${button.getAttribute("aria-label") ?? ""} ${button.textContent ?? ""}`,
        ),
      );
    if (send) {
      await user.click(send);
    } else {
      await user.keyboard("{Enter}");
    }

    await waitFor(() => {
      const steer = client.submit.mock.calls
        .map(([command]) => asRecord(command))
        .find((command) => command?.method === "subagent_steer");
      expect(steer, "subagent_steer dispatch").toMatchObject({
        thread_id: "thread-1",
        subagent_id: "sa-steer",
        text: "focus on the parser boundary",
      });
    });

    await user.click(within(view).getByRole("button", { name: /cancel/i }));
    await waitFor(() => {
      const cancel = client.submit.mock.calls
        .map(([command]) => asRecord(command))
        .find((command) => command?.method === "subagent_cancel");
      expect(cancel, "subagent_cancel dispatch").toMatchObject({
        thread_id: "thread-1",
        subagent_id: "sa-steer",
      });
    });
  });

  it("AC-024 completion notifications name Finished, Failed and Stopped and open the child view", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Completions" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-1",
            ordinal: 1,
            assistant_message: "One",
          }),
          persistedTurn({
            turn_id: "turn-2",
            ordinal: 2,
            assistant_message: "Two",
          }),
          persistedTurn({
            turn_id: "turn-3",
            ordinal: 3,
            assistant_message: "Three",
          }),
        ],
        subagents: [
          subagentSummary({ subagent_id: "sa-done", parent_turn_id: "turn-1" }),
          subagentSummary({
            subagent_id: "sa-failed",
            parent_turn_id: "turn-2",
          }),
          subagentSummary({
            subagent_id: "sa-stopped",
            parent_turn_id: "turn-3",
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Completions" }),
    ]);
    renderApp(client);
    await openThread("Completions");
    expect(await screen.findByText("One")).toBeInTheDocument();

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-done",
            status: "completed",
            finished_at: 2_000,
            result_preview: "done",
            item_count: 1,
            last_sequence: 1,
          }),
        },
      });
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-failed",
            status: "failed",
            finished_at: 2_000,
            error_code: "provider_failed",
          }),
        },
      });
      client.emit({
        seq: 22,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-stopped",
            status: "cancelled",
            finished_at: 2_000,
          }),
        },
      });
    });

    await waitFor(() =>
      expect(
        document.querySelectorAll("[data-subagent-completion]"),
      ).toHaveLength(3),
    );
    const completions = Array.from(
      document.querySelectorAll("[data-subagent-completion]"),
    ) as HTMLElement[];
    const text = completions.map((row) => row.textContent ?? "").join(" ");
    expect(text).toMatch(/Finished/);
    expect(text).toMatch(/Failed/);
    expect(text).toMatch(/Stopped/);

    const finished = completions.find((row) =>
      (row.textContent ?? "").includes("Finished"),
    );
    expect(finished).toBeDefined();
    await user.click(within(finished as HTMLElement).getAllByRole("button")[0]);
    await waitFor(() =>
      expect(
        document.querySelector('[data-subagent-view="sa-done"]'),
      ).not.toBeNull(),
    );
  });

  it("AC-033 a child approval appears once in the inbox and the child view and resolves in both", async () => {
    platformHarness.mode = "tauri";
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Child approval" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        approvals: [
          approval({
            approval_id: "child-approval-1",
            subagent_id: "sa-1",
            status: "pending",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-1",
            status: "running",
            capabilities: subagentCapabilities({ child_approval: true }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-1"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-1",
        capabilities: subagentCapabilities({ child_approval: true }),
      }),
      [subagentItem(1, { text: "Child asks to run the migration" })],
    );
    const manager = createDesktopManager(client);
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Child approval" }),
    ]);
    renderDesktop(client, manager);
    await openThread("Child approval");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Approve child-approval-1/i }),
      "a child approval stays out of the parent inline path",
    ).toBeNull();

    const inbox = await openApprovals(user);
    expect(within(inbox).getAllByText(/child-approval-1/)).toHaveLength(1);
    expect(inbox.textContent ?? "").toContain("sa-1");
    await user.click(screen.getByRole("button", { name: "Close approvals" }));

    const view = await openChildView(user, "sa-1");
    expect(
      within(view).getByText("Child asks to run the migration"),
    ).toBeInTheDocument();
    const approve = within(view).getAllByRole("button", {
      name: /Approve child-approval-1/i,
    });
    expect(approve).toHaveLength(1);
    await user.click(approve[0] as HTMLElement);

    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toMatchObject({
      thread_id: "thread-1",
      approval_id: "child-approval-1",
      decision: { outcome: "approved" },
    });
    await waitFor(() =>
      expect(
        within(view).queryAllByRole("button", {
          name: /Approve child-approval-1/i,
        }),
      ).toHaveLength(0),
    );
    expect(view.textContent ?? "").toMatch(/approved/i);

    act(() => manager.notify());
    const resolvedInbox = await openApprovals(user);
    expect(within(resolvedInbox).queryByText(/child-approval-1/)).toBeNull();
  });

  it("AC-033 a late child approval is no longer actionable without changing the run", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Late child approval" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-1",
            status: "running",
            capabilities: subagentCapabilities({ child_approval: true }),
          }),
        ],
      },
    );
    const items = [
      subagentItem(1, { text: "Child started the migration" }),
      subagentItem(2, { text: "Child stopped before the commit" }),
    ];
    client.subagentHistories["sa-1"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-1",
        capabilities: subagentCapabilities({ child_approval: true }),
        item_count: items.length,
        last_sequence: items.length,
      }),
      items,
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Late child approval" }),
    ]);
    renderApp(client);
    await openThread("Late child approval");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    const view = await openChildView(user, "sa-1");
    const itemsBefore = JSON.stringify(
      client.store.getState().hosts[client.hostId]?.subagentItemsByRun?.[
        "sa-1"
      ],
    );

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-1",
            status: "cancelled",
            finished_at: 5_000,
            capabilities: subagentCapabilities({ child_approval: true }),
            item_count: items.length,
            last_sequence: items.length,
          }),
        },
      });
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "approval_requested",
          approval: approval({
            approval_id: "child-late",
            subagent_id: "sa-1",
            status: "pending",
          }),
        },
      });
    });

    await waitFor(() =>
      expect(
        within(view).getByText(
          /no longer actionable|run (has )?(already )?ended|no longer pending/i,
        ),
      ).toBeInTheDocument(),
    );
    expect(
      within(view).queryByRole("button", { name: /Approve child-late/i }),
    ).toBeNull();
    const host = client.store.getState().hosts[client.hostId];
    expect(
      host?.subagentRunsByThread?.["thread-1"]?.find(
        (run) => run.subagent_id === "sa-1",
      )?.status,
    ).toBe("cancelled");
    expect(JSON.stringify(host?.subagentItemsByRun?.["sa-1"])).toBe(
      itemsBefore,
    );
  });

  it("AC-024 the child view keeps one primary scroller and a bounded item window", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Long child history" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [subagentSummary({ subagent_id: "sa-long" })],
      },
    );
    const items = Array.from({ length: 200 }, (_, index) =>
      subagentItem(index + 1),
    );
    client.subagentHistories["sa-long"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-long",
        item_count: items.length,
        last_sequence: items.length,
      }),
      items,
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Long child history" }),
    ]);
    renderApp(client);
    await openThread("Long child history");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    await openChildView(user, "sa-long");

    await waitFor(() =>
      expect(
        document.querySelectorAll("[data-subagent-item]").length,
      ).toBeGreaterThan(0),
    );
    const mounted = document.querySelectorAll("[data-subagent-item]").length;
    expect(mounted, "virtualized or bounded child items").toBeLessThan(200);
    const scrollers = document.querySelectorAll(
      '[data-primary-scroll="true"], [data-testid="virtual-timeline-scroll"]',
    );
    expect(scrollers, "exactly one primary scroll container").toHaveLength(1);
  });
});

describe("WorkbenchPanel App integration (Step 4)", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("draft header (selected project, no thread) shows Review toggle and opens Files surface", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listFs = vi.fn(async (path?: string) => ({
      current_path: path ?? "/work/braid",
      parent_path: path ? "/work/braid" : null,
      roots: ["/work/braid"],
      entries:
        path && path !== "/work/braid"
          ? []
          : [
              {
                name: "README.md",
                path: "/work/braid/README.md",
                kind: "file",
              },
              { name: "src", path: "/work/braid/src", kind: "directory" },
            ],
    }));
    client.http.getProjectFile = vi.fn(
      async () => new Blob(["# hello"], { type: "text/plain" }),
    );

    renderApp(client);

    // Review is offered for a draft targeting a registered project.
    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const toggle = await screen.findByRole("button", { name: "Review" });
    expect(toggle).toBeInTheDocument();
    await user.click(toggle);

    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(await within(panel).findByText("README.md")).toBeInTheDocument();
    expect(client.http.listFs).toHaveBeenCalled();
  });

  it("switching threads keeps panel open and keeps stored surface", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const p = project();
    const t1 = thread({
      thread_id: "thread-1",
      title: "One",
      project_id: p.project_id,
    });
    const t2 = thread({
      thread_id: "thread-2",
      title: "Two",
      project_id: p.project_id,
    });
    client.http.listProjects.mockResolvedValue([p]);
    client.http.listThreads.mockResolvedValue([t1, t2]);
    seedThread(client, t1);
    seedThread(client, t2);
    client.http.listFs = vi.fn(async () => ({
      current_path: "/work/braid",
      parent_path: null,
      roots: ["/work/braid"],
      entries: [{ name: "a.txt", path: "/work/braid/a.txt", kind: "file" }],
    }));

    renderApp(client);
    await openThread("One");
    await screen.findByRole("button", { name: "One" });
    await user.click(screen.getByRole("button", { name: "Review" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    // switch to Files surface explicitly
    await user.click(within(panel).getByRole("tab", { name: "Files" }));
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(client.store.getState().preferences.drawer?.tab).toBe("files");

    await user.click(screen.getByRole("button", { name: "Two" }));
    expect(
      await screen.findByRole("region", { name: "Workbench panel" }),
    ).toBeInTheDocument();
    const panel2 = screen.getByRole("region", { name: "Workbench panel" });
    expect(within(panel2).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("draft uses getProjectFile and thread uses getWorkspaceFile for previews", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const p = project();
    const t1 = thread({
      thread_id: "thread-1",
      title: "One",
      project_id: p.project_id,
    });
    client.http.listProjects.mockResolvedValue([p]);
    // start with no threads (draft)
    client.http.listThreads.mockResolvedValue([]);
    client.http.listFs = vi.fn(async () => ({
      current_path: "/work/braid",
      parent_path: null,
      roots: ["/work/braid"],
      entries: [
        { name: "README.md", path: "/work/braid/README.md", kind: "file" },
      ],
    }));
    client.http.getProjectFile = vi.fn(
      async () => new Blob(["draft-preview"], { type: "text/plain" }),
    );
    client.http.getWorkspaceFile = vi.fn(
      async () => new Blob(["thread-preview"], { type: "text/plain" }),
    );

    renderApp(client);
    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    await user.click(await screen.findByRole("button", { name: "Review" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await user.click(await within(panel).findByText("README.md"));
    expect(await within(panel).findByText("draft-preview")).toBeInTheDocument();
    expect(client.http.getProjectFile).toHaveBeenCalled();
    const projectCall = (client.http.getProjectFile as Mock).mock.calls[0];
    expect(projectCall[0]).toBe(p.project_id);
    expect(String(projectCall[1])).toContain("README.md");

    // now switch to a thread context by hydrating the store, without a refetch
    await act(async () => {
      seedThread(client, t1);
      client.store.setThreads(client.hostId, p.project_id, [t1]);
    });
    await user.click(await screen.findByRole("button", { name: "One" }));
    const panel2 = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    // files tab should remain active
    expect(within(panel2).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    // click file again in thread context
    const fileBtn = await within(panel2).findByText("README.md");
    await user.click(fileBtn);
    expect(
      await within(panel2).findByText("thread-preview"),
    ).toBeInTheDocument();
    expect(client.http.getWorkspaceFile).toHaveBeenCalled();
  });
});

describe("session boundary worktree setup and fork", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  type User = ReturnType<typeof userEvent.setup>;

  function setupCommand(
    actionId: string,
    command: string,
  ): WorktreeSetupAction["commands"][number] {
    return { action_id: actionId, command, args: [], cwd: ".", env: {} };
  }

  function setupAction(
    overrides: Partial<WorktreeSetupAction> = {},
  ): WorktreeSetupAction {
    const actionId = overrides.action_id ?? "install";
    return {
      action_id: actionId,
      commands: [setupCommand(actionId, `run ${actionId}`)],
      status: "running",
      pty_session_id: null,
      output_available: true,
      reason: null,
      ...overrides,
    };
  }

  function worktreeSetupActivity(actions: WorktreeSetupAction[]): Activity {
    const payload: WorktreeSetupPayload = {
      branch: "braid/setup-card-4f2b",
      base_branch: "release-base-7f3a",
      path: "/worktrees/braid/setup-card-4f2b",
      setup_actions: actions,
    };
    return {
      activity_id: "act-worktree-setup",
      thread_id: "thread-1",
      turn_id: null,
      kind: "worktree_setup",
      summary: "Worktree setup",
      payload,
      created_at: 10,
    };
  }

  function seedSetupThread(client: FakeClient): void {
    const descriptor = hostDescriptor();
    descriptor.capabilities.supports_pty = true;
    client.store.setHostDescriptor(client.hostId, descriptor);
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Worktree setup" }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(
      client,
      { title: "Worktree setup" },
      { turns: [persistedTurn({ assistant_message: "source ready" })] },
    );
  }

  function setForkSupport(client: FakeClient, supportsFork: boolean): void {
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    codex.capabilities.supports_session_fork = supportsFork;
    client.store.setHostDescriptor(client.hostId, descriptor);
  }

  function seedForkSource(
    client: FakeClient,
    overrides: {
      status?: Thread["status"];
      supportsFork?: boolean;
      workspace?: Workspace;
    } = {},
  ): void {
    setForkSupport(client, overrides.supportsFork ?? true);
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Auth refactor", status: overrides.status ?? "idle" }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([
      overrides.workspace ??
        workspaceFixture({
          kind: "main",
          branch_name: "main",
          worktree_path: "/work/braid",
        }),
    ]);
    seedThread(
      client,
      { title: "Auth refactor", status: overrides.status ?? "idle" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-1",
            assistant_message: "source done",
          }),
        ],
      },
    );
  }

  /** Clicks Fork conversation and confirms a dialog when one opens. */
  async function requestFork(user: User): Promise<boolean> {
    const action = screen.queryByRole("button", {
      name: /fork conversation/i,
    }) as HTMLButtonElement | null;
    if (!action) {
      return false;
    }
    if (action.disabled || action.getAttribute("aria-disabled") === "true") {
      return false;
    }
    await user.click(action);
    const dialog = screen.queryByRole("dialog");
    if (dialog) {
      const confirm = within(dialog).queryByRole("button", {
        name: /^(confirm|create|fork|fork conversation|create fork)$/i,
      });
      if (confirm) {
        await user.click(confirm);
      }
    }
    return true;
  }

  function workspaceSurfaceText(): string {
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    const titled = Array.from(workspace.querySelectorAll("[title]"))
      .map((element) => element.getAttribute("title") ?? "")
      .join(" ");
    return `${workspace.textContent ?? ""} ${titled}`;
  }

  it("AC-025 worktree setup card shows branch, base, path and every action status, and opens the running action's PTY", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seedSetupThread(client);
    const originalWebSocket = globalThis.WebSocket;
    class FakeWebSocket {
      readyState = 0;
      binaryType = "arraybuffer";
      onopen: (() => void) | null = null;
      onmessage: ((event: { data: unknown }) => void) | null = null;
      onerror: (() => void) | null = null;
      onclose: (() => void) | null = null;
      constructor(readonly url: string) {}
      send(): void {}
      close(): void {}
    }
    vi.stubGlobal("WebSocket", FakeWebSocket);
    try {
      renderApp(client);
      await openThread("Worktree setup");
      expect(await screen.findByText("source ready")).toBeInTheDocument();
      act(() => {
        client.emit({
          seq: 20,
          stream_id: "thread:thread-1",
          event: {
            type: "activity",
            activity: worktreeSetupActivity([
              setupAction({
                action_id: "install",
                commands: [
                  setupCommand("install", "npm install --frozen-lockfile"),
                ],
                status: "running",
                pty_session_id: "pty-setup-run",
                output_available: true,
              }),
              setupAction({
                action_id: "build",
                commands: [setupCommand("build", "npm run build")],
                status: "succeeded",
                pty_session_id: "pty-setup-build",
                output_available: true,
              }),
              setupAction({
                action_id: "migrate",
                commands: [setupCommand("migrate", "npm run migrate")],
                status: "pending_approval",
                pty_session_id: null,
                output_available: false,
              }),
              setupAction({
                action_id: "lint",
                commands: [setupCommand("lint", "npm run lint")],
                status: "failed",
                pty_session_id: "pty-setup-lint",
                output_available: true,
                reason: "permission denied while preparing toolcache",
              }),
            ]),
          },
        });
      });

      expect(
        await screen.findByText("braid/setup-card-4f2b"),
        "setup branch",
      ).toBeInTheDocument();
      expect(screen.getByText("release-base-7f3a")).toBeInTheDocument();
      expect(
        screen.getByText(/\/worktrees\/braid\/setup-card-4f2b/),
      ).toBeInTheDocument();
      expect(
        screen.getByText(/npm install --frozen-lockfile/),
      ).toBeInTheDocument();
      expect(screen.getByText(/pending approval/i)).toBeInTheDocument();
      expect(screen.getByText(/^succeeded$/i)).toBeInTheDocument();
      expect(screen.getByText(/^failed$/i)).toBeInTheDocument();
      expect(
        screen.getByText(/permission denied while preparing toolcache/i),
      ).toBeInTheDocument();

      await user.click(screen.getByRole("button", { name: /open terminal/i }));
      const drawer = await screen.findByRole("region", {
        name: "Workbench panel",
      });
      expect(
        within(drawer).getByRole("tab", { name: /terminal/i }),
        "review drawer on the Terminal tab",
      ).toHaveAttribute("aria-selected", "true");
      await waitFor(() =>
        expect(screen.getByLabelText("Terminal session")).toHaveValue(
          "pty-setup-run",
        ),
      );
      expect(
        document.querySelectorAll('[data-testid="virtual-timeline-scroll"]'),
        "exactly one primary scroll container",
      ).toHaveLength(1);

      await user.click(screen.getByRole("button", { name: /^cancel$/i }));
      await waitFor(() =>
        expect(client.http.closePtySession).toHaveBeenCalledWith(
          "pty-setup-run",
        ),
      );
    } finally {
      vi.stubGlobal("WebSocket", originalWebSocket);
    }
  });

  it("AC-025 a purged worktree terminal explains that the tail is unavailable", async () => {
    const client = createFakeClient();
    seedSetupThread(client);
    renderApp(client);
    await openThread("Worktree setup");
    expect(await screen.findByText("source ready")).toBeInTheDocument();
    act(() => {
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: worktreeSetupActivity([
            setupAction({
              action_id: "install",
              commands: [setupCommand("install", "npm install")],
              status: "running",
              pty_session_id: "pty-purged",
              output_available: false,
              reason: "terminal output expired with the workspace purge",
            }),
          ]),
        },
      });
    });

    expect(
      await screen.findByText(
        /tail.*(unavailable|expired|gone)|output.*(unavailable|expired|no longer)/i,
      ),
      "explanation for a purged terminal",
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /open terminal/i }),
      "no Open terminal for a purged session",
    ).toBeNull();
  });

  /** Records the WebSockets a terminal surface opens, including setup tails. */
  class RecordingWebSocket {
    static instances: RecordingWebSocket[] = [];
    readyState = 0;
    binaryType = "arraybuffer";
    onopen: (() => void) | null = null;
    onmessage: ((event: { data: unknown }) => void) | null = null;
    onerror: (() => void) | null = null;
    onclose: (() => void) | null = null;
    constructor(readonly url: string) {
      RecordingWebSocket.instances.push(this);
      queueMicrotask(() => {
        this.readyState = 1;
        this.onopen?.();
      });
    }
    send(): void {}
    close(): void {
      this.readyState = 3;
      this.onclose?.();
    }
  }

  /** Finds the disclosure control owned by one setup action row. */
  function setupActionToggle(actionId: string): HTMLElement | null {
    const label = screen.getByText(new RegExp(`^${actionId}$`, "i"));
    let node: HTMLElement | null = label as HTMLElement;
    while (node && node !== document.body) {
      if (node.tagName === "BUTTON" || node.tagName === "SUMMARY") {
        return node;
      }
      const button = within(node).queryByRole("button", {
        name: /expand|show|tail|output|details/i,
      });
      if (button) {
        return button;
      }
      node = node.parentElement;
    }
    return null;
  }

  it("AC-025 a purged or quick-exited setup action reports unavailable while a retained action expands its tail", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seedSetupThread(client);
    const originalWebSocket = globalThis.WebSocket;
    RecordingWebSocket.instances = [];
    vi.stubGlobal("WebSocket", RecordingWebSocket);
    try {
      renderApp(client);
      await openThread("Worktree setup");
      expect(await screen.findByText("source ready")).toBeInTheDocument();
      act(() => {
        client.emit({
          seq: 22,
          stream_id: "thread:thread-1",
          event: {
            type: "activity",
            activity: worktreeSetupActivity([
              setupAction({
                action_id: "install",
                commands: [setupCommand("install", "npm install")],
                status: "running",
                pty_session_id: "pty-setup-run",
                output_available: true,
              }),
              setupAction({
                action_id: "verify",
                commands: [setupCommand("verify", "npm run verify")],
                status: "succeeded",
                pty_session_id: "pty-setup-quick",
                output_available: false,
                reason:
                  "the setup terminal is no longer running and its output is unavailable",
              }),
              setupAction({
                action_id: "purge",
                commands: [setupCommand("purge", "npm run purge")],
                status: "running",
                pty_session_id: "pty-purged",
                output_available: false,
                reason: "terminal output expired with the workspace purge",
              }),
            ]),
          },
        });
      });

      expect(
        await screen.findByText("braid/setup-card-4f2b"),
      ).toBeInTheDocument();
      expect(
        screen.queryAllByText(/^Running$/i),
        "an exited or purged setup terminal is not an empty running state",
      ).toHaveLength(0);
      expect(
        screen.queryAllByText(/^Succeeded$/i),
        "a quick-exited action is not permanently reported as succeeded",
      ).toHaveLength(0);
      expect(
        screen.getAllByText(/unavailable|no longer running|expired/i).length,
      ).toBeGreaterThan(0);

      const toggle = setupActionToggle("install");
      expect(toggle, "retained setup action expand control").not.toBeNull();
      await user.click(toggle as HTMLElement);
      await waitFor(() =>
        expect(
          RecordingWebSocket.instances.some((socket) =>
            socket.url.includes("/ws/pty/pty-setup-run"),
          ),
        ).toBe(true),
      );
      const socket = RecordingWebSocket.instances.find((candidate) =>
        candidate.url.includes("/ws/pty/pty-setup-run"),
      );
      act(() => {
        socket?.onmessage?.({
          data: new TextEncoder().encode("tail-line-from-replay").buffer,
        });
      });
      expect(
        await screen.findByText(/tail-line-from-replay/),
        "the retained action streams its tail",
      ).toBeInTheDocument();
      expect(
        RecordingWebSocket.instances.some((candidate) =>
          candidate.url.includes("pty-purged"),
        ),
        "a purged action opens no tail socket",
      ).toBe(false);
    } finally {
      vi.stubGlobal("WebSocket", originalWebSocket);
    }
  });

  it("AC-025 Open terminal reopens the retained setup PTY after the drawer switched sessions", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seedSetupThread(client);
    const originalWebSocket = globalThis.WebSocket;
    RecordingWebSocket.instances = [];
    vi.stubGlobal("WebSocket", RecordingWebSocket);
    try {
      renderApp(client);
      await openThread("Worktree setup");
      expect(await screen.findByText("source ready")).toBeInTheDocument();
      act(() => {
        client.emit({
          seq: 23,
          stream_id: "thread:thread-1",
          event: {
            type: "activity",
            activity: worktreeSetupActivity([
              setupAction({
                action_id: "install",
                commands: [setupCommand("install", "npm install")],
                status: "running",
                pty_session_id: "pty-setup-run",
                output_available: true,
              }),
            ]),
          },
        });
      });

      await user.click(
        await screen.findByRole("button", { name: /open terminal/i }),
      );
      await waitFor(() =>
        expect(screen.getByLabelText("Terminal session")).toHaveValue(
          "pty-setup-run",
        ),
      );

      client.http.createPtySession.mockResolvedValue({
        session_id: "pty-new",
        status: "running",
      });
      await user.click(screen.getByRole("button", { name: /new terminal/i }));
      await waitFor(() =>
        expect(screen.getByLabelText("Terminal session")).toHaveValue(
          "pty-new",
        ),
      );

      await user.click(screen.getByRole("button", { name: /open terminal/i }));
      await waitFor(() =>
        expect(
          screen.getByLabelText("Terminal session"),
          "re-requesting the setup PTY restores the retained session",
        ).toHaveValue("pty-setup-run"),
      );
    } finally {
      vi.stubGlobal("WebSocket", originalWebSocket);
    }
  });

  it("AC-028 fork conversation dispatches thread_fork, selects the fork, and the source divider reopens it", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seedForkSource(client);
    const target = thread({
      thread_id: "thread-fork",
      title: "Auth refactor (fork)",
      updated_at: 11,
      forked_from_thread_id: "thread-1",
    });
    const baseSubmit = client.submit.getMockImplementation();
    if (!baseSubmit) {
      throw new Error("fake submit implementation missing");
    }
    client.submit.mockImplementation(async (command: unknown) => {
      const record = asRecord(command);
      if (record?.method === "thread_fork") {
        client.emit({
          seq: 60,
          stream_id: "thread:thread-fork",
          event: { type: "thread_created", thread: target },
        });
        client.emit({
          seq: 61,
          stream_id: "thread:thread-1",
          event: {
            type: "activity",
            activity: {
              activity_id: "act-fork",
              thread_id: "thread-1",
              turn_id: null,
              kind: "fork",
              summary: "Conversation forked to Auth refactor (fork)",
              payload: { target_thread_id: "thread-fork" },
              created_at: 61,
            },
          },
        });
        return target;
      }
      return baseSubmit(command);
    });

    renderApp(client);
    await openThread("Auth refactor");
    expect(await screen.findByText("source done")).toBeInTheDocument();
    const forkAction = await screen.findByRole("button", {
      name: /fork conversation/i,
    });
    await user.click(forkAction);
    const dialog = screen.queryByRole("dialog");
    if (dialog) {
      const confirm = within(dialog).queryByRole("button", {
        name: /^(confirm|create|fork|fork conversation|create fork)$/i,
      });
      if (confirm) {
        await user.click(confirm);
      }
    }

    await waitFor(() =>
      expect(dispatched(client, "thread_fork")).toEqual([
        expect.objectContaining({
          method: "thread_fork",
          thread_id: "thread-1",
        }),
      ]),
    );
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getAllByText("Auth refactor (fork)").length,
      ).toBeGreaterThan(0),
    );

    const sidebar = screen.getByRole("complementary", {
      name: /projects/i,
    });
    await user.click(within(sidebar).getByText("Auth refactor"));
    await waitFor(() =>
      expect(
        within(workspace).getAllByText("Auth refactor").length,
      ).toBeGreaterThan(0),
    );
    const openFork = await screen.findByRole("button", {
      name: /open fork/i,
    });
    await user.click(openFork);
    await waitFor(() =>
      expect(
        within(workspace).getAllByText("Auth refactor (fork)").length,
      ).toBeGreaterThan(0),
    );
  });

  type ForkRefusalCase = {
    label: string;
    status: Thread["status"];
    supportsFork: boolean;
    workspace: Workspace;
    reason: string;
    pattern: RegExp;
  };

  const forkRefusalCases: ForkRefusalCase[] = [
    {
      label: "an isolated worktree",
      status: "idle",
      supportsFork: true,
      workspace: workspaceFixture(),
      reason:
        "forks require a shared main workspace; an isolated worktree cannot be forked",
      pattern: /shared main workspace|isolated worktree|cannot be forked/i,
    },
    {
      label: "a running source",
      status: "working",
      supportsFork: true,
      workspace: workspaceFixture({
        kind: "main",
        branch_name: "main",
        worktree_path: "/work/braid",
      }),
      reason:
        "a thread with a queued, running or approval-waiting turn cannot be forked",
      pattern:
        /queued|running|approval-waiting|active turn|finish.*turn|cannot be forked/i,
    },
    {
      label: "a non-forkable provider",
      status: "idle",
      supportsFork: false,
      workspace: workspaceFixture({
        kind: "main",
        branch_name: "main",
        worktree_path: "/work/braid",
      }),
      reason: "provider `codex` does not support forking this conversation",
      pattern: /does not support forking|unsupported|not support.*fork/i,
    },
  ];

  it.each(forkRefusalCases)(
    "AC-029 a fork refusal for $label surfaces the reason and creates nothing",
    async (refusal) => {
      const user = userEvent.setup();
      const client = createFakeClient();
      seedForkSource(client, {
        status: refusal.status,
        supportsFork: refusal.supportsFork,
        workspace: refusal.workspace,
      });
      client.failMethod = "thread_fork";
      client.failMessage = refusal.reason;
      renderApp(client);
      await openThread("Auth refactor");
      expect(await screen.findByText("source done")).toBeInTheDocument();

      const requested = await requestFork(user);
      if (requested) {
        const alert = await screen.findByRole("alert");
        expect(alert).toHaveTextContent(refusal.pattern);
      } else {
        expect(
          workspaceSurfaceText(),
          "the unavailable fork action explains its canonical reason",
        ).toMatch(refusal.pattern);
      }

      const sidebar = screen.getByRole("complementary", {
        name: /projects/i,
      });
      expect(within(sidebar).queryByText(/\(fork\)/)).toBeNull();
      const workspace = screen.getByRole("region", {
        name: /thread workspace/i,
      });
      expect(workspace).not.toHaveTextContent(/\(fork\)/);
      expect(
        within(workspace).getAllByText("Auth refactor").length,
        "the source thread stays selected",
      ).toBeGreaterThan(0);
    },
  );
});

describe("home and thread shell", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("AC-013: home keeps the mark and copy without a hero New Thread button", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);

    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(
      await within(workspace).findByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    expect(within(workspace).getByAltText("Braid")).toBeInTheDocument();
    expect(
      within(workspace).getByText(
        "Pick a project, describe the task, and let the agents work.",
      ),
    ).toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: "New Thread" }),
    ).not.toBeInTheDocument();
    expect(within(workspace).queryByText("New Thread")).not.toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", {
        name: "Start a new thread",
      }),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).queryByText("Start a new thread"),
    ).not.toBeInTheDocument();
    const addProject = within(workspace).getByRole("button", {
      name: /^add project$/i,
    });
    expect(addProject).toBeEnabled();
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
  });

  it("AC-013: home without projects makes Add project primary and No Project secondary", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);

    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const primary = await within(workspace).findByRole("button", {
      name: /^add project$/i,
    });
    const secondary = within(workspace).getByRole("button", {
      name: /no project|start a no project/i,
    });
    expect(primary).toBeEnabled();
    expect(secondary).toBeEnabled();

    await user.click(secondary);
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({ project_id: "no-project" }),
      ]),
    );
  });

  it("AC-013: the No Project entry waits for the hidden space before starting a thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    let resolveEnsure: (project: Project) => void = () => undefined;
    // The first ensure selects the draft; starting the thread ensures the
    // hidden space once more before creating. Only the first call gates the
    // create below, so the repeat resolves immediately.
    client.http.ensureNoProject
      .mockImplementationOnce(
        () =>
          new Promise<Project>((resolve) => {
            resolveEnsure = resolve;
          }),
      )
      .mockResolvedValue(noProjectProject());

    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await user.click(
      await within(workspace).findByRole("button", { name: /no project/i }),
    );
    await waitFor(() =>
      expect(client.http.ensureNoProject).toHaveBeenCalledTimes(1),
    );
    // The host rejects a create for a project row that does not exist yet, so
    // nothing may be dispatched while the ensure is still in flight.
    expect(dispatched(client, "thread_create")).toHaveLength(0);

    await act(async () => {
      resolveEnsure(noProjectProject());
    });
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({ project_id: "no-project" }),
      ]),
    );
    // The hidden space must be ensured before the create that binds it.
    const createIdx = client.submit.mock.calls.findIndex(
      (call) => asRecord(call[0])?.method === "thread_create",
    );
    expect(createIdx).toBeGreaterThan(-1);
    expect(
      client.http.ensureNoProject.mock.invocationCallOrder[0],
    ).toBeLessThan(client.submit.mock.invocationCallOrder[createIdx]!);
  });

  it("AC-014: one compact header carries context, actions, status and running controls", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(
      client,
      { title: "Auth refactor", status: "working" },
      { turns: [turn({ turn_id: "turn-running", status: "running" })] },
    );

    renderApp(client);
    await openThread("Auth refactor");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const projectName = await within(workspace).findByText("braid");
    expect(
      within(workspace).getByRole("heading", { name: "Auth refactor" }),
    ).toBeInTheDocument();
    expect(projectName.className).toMatch(
      /min-\[\d+px\]|@min-\[[\d.]+px\]|container|sr-only/,
    );
    expect(within(workspace).getByTestId("thread-status-dot")).toBeVisible();

    const reviews = within(workspace).getAllByRole("button", {
      name: "Review",
    });
    expect(reviews).toHaveLength(1);
    expect(reviews[0]).toHaveAttribute("aria-expanded");
    expect(
      within(workspace).getByRole("button", { name: "Rename thread" }),
    ).toBeInTheDocument();
    const fork = within(workspace).getByRole("button", {
      name: "Fork conversation",
    });
    expect(
      (fork as HTMLButtonElement).disabled ||
        fork.getAttribute("aria-disabled") === "true",
    ).toBe(true);
    expect(
      within(workspace).getByRole("button", { name: "Cancel" }),
    ).toBeInTheDocument();
  });
});

describe("Step 3 draft landing and composer context", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("startup lands on No Project draft with no historical thread selected", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-old", title: "Old thread" }),
    ]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    expect(
      screen.queryAllByRole("button", { name: "Old thread", current: true }),
    ).toHaveLength(0);
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: /^project$/i }),
    ).toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: /^branch$/i }),
    ).not.toBeInTheDocument();
  });

  it("zero-project host lands on the No Project draft", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    expect(
      within(workspace).queryByRole("button", { name: "New Thread" }),
    ).not.toBeInTheDocument();
  });

  it("Braid home returns to the No Project draft from an open thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-1", title: "Open thread" }),
    ]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    await openThread("Open thread");
    expect(
      await screen.findByRole("heading", { name: "Open thread" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Braid home" }));
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    expect(
      screen.queryByRole("heading", { name: "Open thread" }),
    ).not.toBeInTheDocument();
  });

  it("draft submit reuses cached No Project then creates thread then submits message", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    const composer = within(workspace).getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "hello from draft");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(client.http.ensureNoProject).not.toHaveBeenCalled();
    const createIdx = client.submit.mock.calls.findIndex(
      (call) => asRecord(call[0])?.method === "thread_create",
    );
    const msgIdx = client.submit.mock.calls.findIndex(
      (call) => asRecord(call[0])?.method === "message_submit",
    );
    expect(createIdx).toBeGreaterThan(-1);
    expect(createIdx).toBeLessThan(msgIdx);
    const msg = dispatched(client, "message_submit")[0] as AnyRecord;
    expect((msg.message as AnyRecord).text).toBe("hello from draft");
    const createdThread = (
      client.store.getState().hosts[client.hostId]?.threads ?? []
    ).find((t: Thread) => t.project_id === "no-project");
    expect(msg.thread_id).toBe(createdThread?.thread_id);
    // A successful first message opens the created conversation's detail.
    const detailWorkspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await within(detailWorkspace).findByRole("heading", {
      name: createdThread?.title ?? "Auth refactor",
    });
    const detailComposer = within(detailWorkspace)
      .getByPlaceholderText("Ask anything, @ to mention, / for actions")
      .closest("form") as HTMLElement;
    // The fake host does not persist a turn for the first message, so the
    // created detail is still a fresh thread: its context bar stays visible,
    // with Branch hidden while No Project is selected.
    expect(within(detailComposer).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(detailComposer).getByLabelText("Project"),
    ).toBeInTheDocument();
    expect(
      within(detailComposer).queryByLabelText("Branch"),
    ).not.toBeInTheDocument();
  });

  it("draft submit keeps text and shows a dismissible alert when message_submit is rejected", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    const defaultSubmit = client.submit.getMockImplementation();
    client.submit.mockImplementation(async (command: unknown) => {
      if (asRecord(command)?.method === "message_submit") {
        return { ok: false, error: new Error("host rejected the message") };
      }
      return await defaultSubmit?.(command);
    });
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    const composer = within(workspace).getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "keep this text");
    fireEvent.keyDown(composer, { key: "Enter" });
    const alert = await screen.findByRole("alert");
    expect(dispatched(client, "message_submit")).toHaveLength(1);
    expect(composer).toHaveValue("keep this text");
    expect(
      within(alert).getByRole("button", { name: "Dismiss" }),
    ).toBeEnabled();
  });

  it("command palette New thread awaits No Project ensure before creating in No Project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    let resolveEnsure: (project: Project) => void = () => undefined;
    client.http.ensureNoProject.mockImplementation(
      () =>
        new Promise<Project>((resolve) => {
          resolveEnsure = resolve;
        }),
    );
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });
    await user.keyboard("{Control>}k{/Control}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.click(
      within(palette).getByRole("option", { name: "New thread" }),
    );
    await waitFor(() =>
      expect(client.http.ensureNoProject).toHaveBeenCalledTimes(1),
    );
    // A create dispatched while the ensure is still pending races the hidden
    // project row and is refused by the host.
    expect(dispatched(client, "thread_create")).toHaveLength(0);
    await act(async () => {
      resolveEnsure(noProjectProject());
    });
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({ project_id: "no-project" }),
      ]),
    );
    const createIdx = client.submit.mock.calls.findIndex(
      (call) => asRecord(call[0])?.method === "thread_create",
    );
    expect(createIdx).toBeGreaterThan(-1);
    expect(
      client.submit.mock.invocationCallOrder[createIdx] ?? -1,
    ).toBeGreaterThan(
      client.http.ensureNoProject.mock.invocationCallOrder[0] ?? -1,
    );
  });

  it("draft submit keeps text and shows dismissible alert when ensureNoProject fails", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    client.http.ensureNoProject.mockRejectedValue(new Error("nope"));
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    const composer = within(workspace).getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "keep me");
    fireEvent.keyDown(composer, { key: "Enter" });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/nope/i);
    expect(dispatched(client, "thread_create")).toHaveLength(0);
    expect(dispatched(client, "message_submit")).toHaveLength(0);
    expect(composer).toHaveValue("keep me");
    expect(
      within(alert).getByRole("button", { name: "Dismiss" }),
    ).toBeEnabled();
  });

  it("keeps the sidebar-toolbar New thread entry beside project, palette and Branch entry points", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.store.setPreferences({ layout: { sidebarCollapsed: true } });
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    // The hero button's visible text is "New Thread" while its accessible name
    // is "Start a new thread"; a name-only query misses it, so cover both.
    expect(
      within(workspace).queryByRole("button", { name: "New Thread" }),
    ).not.toBeInTheDocument();
    expect(within(workspace).queryByText("New Thread")).not.toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: "Start a new thread" }),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).queryByText("Start a new thread"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "New thread" }),
    ).not.toBeInTheDocument();
    client.store.setPreferences({ layout: { sidebarCollapsed: false } });
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(
      within(sidebar).getByRole("button", { name: "New thread" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "New thread in braid" }),
    ).toBeInTheDocument();
    await user.keyboard("{Control>}k{/Control}");
    const dialog = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    expect(
      within(dialog).getByRole("option", { name: "New thread" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    await user.click(branch);
    const branchMenu = await screen.findByRole("menu", {
      name: "Branch actions",
    });
    expect(
      within(branchMenu).getByRole("menuitem", {
        name: "Start new thread in project default",
      }),
    ).toBeInTheDocument();
    expect(
      within(branchMenu).getByRole("menuitem", {
        name: "Start new thread in isolated worktree",
      }),
    ).toBeInTheDocument();
    expect(
      within(branchMenu).getByRole("menuitem", {
        name: "Start new thread in main checkout",
      }),
    ).toBeInTheDocument();
  });

  it("empty thread shows context bar and project switch moves to draft without mutating thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([
      project(),
      {
        ...project(),
        project_id: "proj-2",
        name: "other",
        root_path: "/work/other",
      },
    ]);
    const empty = thread({
      thread_id: "thread-empty",
      title: "Empty",
      project_id: "proj-1",
    });
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [empty] : [],
    );
    seedThread(client, empty);
    renderApp(client);
    await openThread("Empty");
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    const projectBtn = within(workspace).getByRole("button", {
      name: /^project$/i,
    });
    expect(projectBtn).toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: /^branch$/i }),
    ).toBeInTheDocument();
    await user.click(projectBtn);
    await user.click(await screen.findByRole("option", { name: "other" }));
    await waitFor(() =>
      expect(
        within(
          screen.getByRole("region", { name: /thread workspace/i }),
        ).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("other"),
    );
    expect(
      screen.queryByRole("heading", { name: "Empty" }),
    ).not.toBeInTheDocument();
    const stored = (
      client.store.getState().hosts[client.hostId]?.threads ?? []
    ).find((t: Thread) => t.thread_id === "thread-empty");
    expect(stored?.project_id).toBe("proj-1");
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("populated thread hides Host, Project and Branch from composer", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-1", title: "Busy" },
      { turns: [persistedTurn()] },
    );
    client.http.listThreads.mockResolvedValue([thread({ title: "Busy" })]);
    renderApp(client);
    await openThread("Busy");
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(
      within(workspace).queryByRole("button", { name: /^host$/i }),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: /^project$/i }),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: /^branch$/i }),
    ).not.toBeInTheDocument();
    expect(within(workspace).queryByText("Local Host")).not.toBeInTheDocument();
  });
});

describe("composer defaults restore and persistence", () => {
  const PREFERENCES = "braid.preferences";

  type Seed = {
    providerId?: string;
    modelId?: string;
    reasoningEffort?: string | null;
    permissionMode?: string;
  };

  beforeEach(() => {
    localStorage.clear();
  });

  function seedDefaults(defaults: Seed): void {
    localStorage.setItem(
      PREFERENCES,
      JSON.stringify({ composerDefaults: defaults }),
    );
  }

  function storedDefaults(): AnyRecord | null {
    const raw = localStorage.getItem(PREFERENCES);
    return raw
      ? asRecord((JSON.parse(raw) as AnyRecord).composerDefaults)
      : null;
  }

  function defaultsDescriptor(): HostDescriptor {
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!codex || !claude) {
      throw new Error("fixture providers missing");
    }
    codex.models = [
      {
        model_id: "codex-prime",
        display_name: "Prime",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    codex.capabilities.permission_modes = ["supervised", "auto"];
    claude.models = [
      {
        model_id: "claude-sonnet",
        display_name: "Sonnet",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "high",
      },
      {
        model_id: "claude-opus",
        display_name: "Opus",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    return descriptor;
  }

  function renderDraft(
    defaults: Seed,
    descriptor = defaultsDescriptor(),
  ): FakeClient {
    seedDefaults(defaults);
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, descriptor);
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    return client;
  }

  async function modelLabel(): Promise<string> {
    const trigger = await screen.findByRole("button", { name: "Models" });
    return trigger.textContent?.replace(/\s+/g, " ").trim() ?? "";
  }

  function modeLabel(): string {
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    return trigger.textContent?.replace(/\s+/g, " ").trim() ?? "";
  }

  async function chooseModelAndEffort(
    user: ReturnType<typeof userEvent.setup>,
    agentName: string,
    modelName: string,
    effortName: string,
  ): Promise<void> {
    const trigger = await screen.findByRole("button", { name: "Models" });
    await user.click(trigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: agentName }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: modelName }));
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    await user.click(within(efforts).getByRole("option", { name: effortName }));
  }

  it("restores matching stored provider, model, effort and mode", async () => {
    renderDraft({
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "high",
      permissionMode: "auto",
    });
    const label = await modelLabel();
    expect(label).toContain("Prime");
    expect(label).toContain("High");
    expect(modeLabel()).toContain("Auto");
  });

  it("falls back to first ready provider and its default effort", async () => {
    const descriptor = defaultsDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!codex || !claude) {
      throw new Error("fixture providers missing");
    }
    codex.health = { status: "error", detail: null };
    claude.models = [
      {
        model_id: "claude-sonnet",
        display_name: "Sonnet",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    renderDraft(
      {
        providerId: "retired-provider",
        modelId: "gone",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      descriptor,
    );
    const label = await modelLabel();
    expect(label).toContain("Sonnet");
    expect(label).toContain("Low");
    expect(modeLabel()).toContain("Supervised");
  });

  it("falls back to provider's first model and its default effort", async () => {
    renderDraft({
      providerId: "codex",
      modelId: "missing-model",
      reasoningEffort: "high",
      permissionMode: "auto",
    });
    const label = await modelLabel();
    expect(label).toContain("Prime");
    expect(label).toContain("Low");
    expect(modeLabel()).toContain("Auto");
  });

  it("restores stored null effort for a matching model", async () => {
    const descriptor = defaultsDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    const prime = codex.models[0];
    if (!prime) {
      throw new Error("fixture codex model missing");
    }
    prime.default_reasoning_effort = "high";
    renderDraft(
      {
        providerId: "codex",
        modelId: "codex-prime",
        reasoningEffort: null,
        permissionMode: "supervised",
      },
      descriptor,
    );
    const label = await modelLabel();
    expect(label).toContain("Default");
    expect(label).not.toContain("High");
  });

  it("clamps unsupported stored mode to supervised", async () => {
    const descriptor = defaultsDescriptor();
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!claude) {
      throw new Error("fixture claude provider missing");
    }
    claude.capabilities.permission_modes = ["supervised"];
    renderDraft(
      {
        providerId: "claude",
        modelId: "claude-sonnet",
        reasoningEffort: "low",
        permissionMode: "full_access",
      },
      descriptor,
    );
    expect(await modelLabel()).toContain("Sonnet");
    expect(modeLabel()).toContain("Supervised");
  });

  it("stores explicit model and effort choices", async () => {
    const user = userEvent.setup();
    renderDraft({
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "low",
      permissionMode: "supervised",
    });
    await chooseModelAndEffort(user, "Claude", "Opus", "High");
    await waitFor(() =>
      expect(storedDefaults()).toEqual(
        expect.objectContaining({
          providerId: "claude",
          modelId: "claude-opus",
          reasoningEffort: "high",
        }),
      ),
    );
  });

  it("stores active defaults on draft submission", async () => {
    const user = userEvent.setup();
    const client = renderDraft({
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "low",
      permissionMode: "supervised",
    });
    await chooseModelAndEffort(user, "Claude", "Sonnet", "High");
    await choosePermissions(user, "Auto");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await user.click(
      within(workspace).getByRole("button", { name: /^project$/i }),
    );
    await user.click(await screen.findByRole("option", { name: "braid" }));
    const input = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(input, "persist my posture");
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(storedDefaults()).toEqual(
      expect.objectContaining({
        providerId: "claude",
        modelId: "claude-sonnet",
        reasoningEffort: "high",
        permissionMode: "auto",
      }),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        provider: "claude",
        model: "claude-sonnet",
        reasoning_effort: "high",
        permission_mode: "auto",
      }),
    );
  });

  it("historical thread reopen keeps defaults and thread settings", async () => {
    const defaults: Seed = {
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "low",
      permissionMode: "supervised",
    };
    seedDefaults(defaults);
    const before = storedDefaults();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, defaultsDescriptor());
    const historical = thread({
      thread_id: "thread-old",
      title: "Old run",
      provider: "claude",
      model: "claude-sonnet",
      reasoning_effort: "high",
      permission_mode: "full_access",
    });
    seedThread(client, historical, {
      turns: [persistedTurn({ thread_id: historical.thread_id })],
    });
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([historical]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    await openThread("Old run");
    const label = await modelLabel();
    expect(label).toContain("Sonnet");
    expect(label).toContain("High");
    expect(modeLabel()).toContain("Full Access");
    expect(storedDefaults()).toEqual(before);
  });
});

describe("brand marks and provider health indicators", () => {
  function CodexPair({ showFirst }: { showFirst: boolean }) {
    return (
      <div>
        {showFirst ? <AgentLogo providerId="codex" labeled /> : null}
        <AgentLogo providerId="codex" labeled />
      </div>
    );
  }

  function codexMarks(container: HTMLElement): Element[] {
    return Array.from(container.querySelectorAll('[data-agent-logo="codex"]'));
  }

  function gradientId(mark: Element): string | null {
    return mark.outerHTML.match(/url\(#([^)]+)\)/)?.[1] ?? null;
  }

  function normalizedOffset(value: string | null): string | null {
    if (value === "0") return "0%";
    if (value === "0.5") return "50%";
    if (value === "1") return "100%";
    return value;
  }

  it("Codex mark uses cloud prompt path and three-stop unique gradient", () => {
    const view = render(<CodexPair showFirst />);
    const marks = codexMarks(view.container);
    const first = marks[0];
    const second = marks[1];
    if (!first || !second) {
      throw new Error("two concurrent Codex marks expected");
    }
    expect(marks).toHaveLength(2);
    const path = first.querySelector("path");
    const shape = path?.getAttribute("d") ?? "";
    expect(shape).toContain("l1.694 2.965-1.688 2.848");
    expect(shape).toContain("h4.848");
    const stops = Array.from(first.querySelectorAll("stop"));
    expect(stops).toHaveLength(3);
    expect(
      stops.map((stop) => normalizedOffset(stop.getAttribute("offset"))),
    ).toEqual(["0%", "50%", "100%"]);
    expect(
      stops.map((stop) =>
        (
          stop.getAttribute("stop-color") ??
          stop.getAttribute("style") ??
          ""
        ).toUpperCase(),
      ),
    ).toEqual(["#B1A7FF", "#7A9DFF", "#5B6BFF"]);
    const firstId = gradientId(first);
    const secondId = gradientId(second);
    expect(firstId).toBeTruthy();
    expect(secondId).toBeTruthy();
    expect(firstId).not.toBe(secondId);
    view.rerender(<CodexPair showFirst={false} />);
    const survivors = codexMarks(view.container);
    const survivor = survivors[0];
    if (!survivor) {
      throw new Error("remaining Codex mark missing");
    }
    expect(survivors).toHaveLength(1);
    const remainingId = gradientId(survivor);
    expect(remainingId).toBe(secondId);
    expect(
      remainingId ? document.getElementById(remainingId) : null,
    ).not.toBeNull();
  });

  it("Claude mark uses terracotta fill with labeled image role", () => {
    const view = render(<AgentLogo providerId="claude" labeled />);
    const mark = view.container.querySelector('[data-agent-logo="claude"]');
    if (!(mark instanceof Element)) {
      throw new Error("Claude mark missing");
    }
    expect(mark).toHaveAttribute("role", "img");
    expect(mark).toHaveAttribute("aria-label", "Claude");
    const path = mark.querySelector("path");
    const fill =
      path?.getAttribute("fill") ??
      mark.getAttribute("fill") ??
      path?.getAttribute("style") ??
      mark.getAttribute("style") ??
      "";
    expect(fill.toUpperCase()).toContain("#D97757");
  });

  it("unauthenticated and error agents show a health error indicator", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const needsLogin = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const broken = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!needsLogin || !broken) {
      throw new Error("fixture providers missing");
    }
    needsLogin.display_name = "Needs Login";
    needsLogin.health = { status: "unauthenticated", detail: null };
    broken.display_name = "Broken Claude";
    broken.health = { status: "error", detail: null };
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);
    renderApp(client);
    await user.click(await screen.findByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    for (const name of ["Needs Login", "Broken Claude"]) {
      const row = within(agents).getByRole("option", { name });
      expect(row.querySelector('[data-agent-health="error"]')).not.toBeNull();
      expect(row.querySelector("[data-agent-logo]")).not.toBeNull();
    }
  });
});

describe("WorkbenchPanel width and file-search wiring", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  function withFileSource(
    client: FakeClient,
    entries: Array<{ name: string; path: string; kind: "file" | "directory" }>,
  ) {
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listFs = vi.fn(async (path?: string) => ({
      current_path: path ?? "/work/braid",
      parent_path: path ? "/work/braid" : null,
      roots: ["/work/braid"],
      entries:
        path && path !== "/work/braid"
          ? []
          : entries.map((entry) => ({ ...entry })),
    }));
    client.http.getProjectFile = vi.fn(
      async (_id: string, path: string) =>
        new Blob([`project preview:${path}`], { type: "text/plain" }),
    );
    client.http.getWorkspaceFile = vi.fn(
      async (_id: string, path: string) =>
        new Blob([`workspace preview:${path}`], { type: "text/plain" }),
    );
  }

  it("App panel width toggle", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    withFileSource(client, []);
    renderApp(client);

    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    await user.click(await screen.findByRole("button", { name: "Review" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(panel).toHaveAttribute("data-width", "compact");
    await user.click(
      within(panel).getByRole("button", { name: "Expand panel" }),
    );
    expect(panel).toHaveAttribute("data-width", "expanded");
    await user.click(
      within(panel).getByRole("button", { name: "Restore panel" }),
    );
    expect(panel).toHaveAttribute("data-width", "compact");
  });

  it("draft searchProjectFiles wiring", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    withFileSource(client, [
      { name: "README.md", path: "/work/braid/README.md", kind: "file" },
    ]);
    const searchProjectFiles = vi.fn(async (_id: string, query: string) => ({
      entries:
        query === "readme"
          ? [{ path: "docs/deep/readme.md", name: "readme.md" }]
          : [],
      truncated: false,
    }));
    Object.assign(client.http, { searchProjectFiles });
    renderApp(client);

    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    await user.click(await screen.findByRole("button", { name: "Review" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(await within(panel).findByText("README.md")).toBeInTheDocument();
    await user.type(
      within(panel).getByRole("textbox", { name: "Search files" }),
      "readme",
    );
    await waitFor(() =>
      expect(searchProjectFiles).toHaveBeenCalledWith("proj-1", "readme"),
    );
    expect(
      await within(panel).findByText("docs/deep/readme.md"),
    ).toBeInTheDocument();
    await user.click(
      within(panel).getByRole("button", { name: /readme\.md/i }),
    );
    await waitFor(() =>
      expect(client.http.getProjectFile).toHaveBeenCalledWith(
        "proj-1",
        "docs/deep/readme.md",
      ),
    );
    expect(
      await within(panel).findByText("project preview:docs/deep/readme.md"),
    ).toBeInTheDocument();
  });

  it("thread searchWorkspaceFiles wiring", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    withFileSource(client, [
      { name: "README.md", path: "/work/braid/README.md", kind: "file" },
    ]);
    const activeThread = thread();
    client.http.listThreads.mockResolvedValue([activeThread]);
    seedThread(client, activeThread);
    const searchWorkspaceFiles = vi.fn(async (_id: string, _query: string) => ({
      entries: [{ path: "src/lib/deep/hidden.rs", name: "hidden.rs" }],
      truncated: false,
    }));
    Object.assign(client.http, { searchWorkspaceFiles });
    renderApp(client);
    await openThread("Auth refactor");

    await screen.findByRole("button", { name: "Review" });
    await user.click(screen.getByRole("button", { name: "Review" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await user.click(within(panel).getByRole("tab", { name: "Files" }));
    await user.type(
      within(panel).getByRole("textbox", { name: "Search files" }),
      "hidden",
    );
    await waitFor(() =>
      expect(searchWorkspaceFiles).toHaveBeenCalledWith("ws-1", "hidden"),
    );
    expect(
      await within(panel).findByText("src/lib/deep/hidden.rs"),
    ).toBeInTheDocument();
    await user.click(
      within(panel).getByRole("button", { name: /hidden\.rs/i }),
    );
    await waitFor(() =>
      expect(client.http.getWorkspaceFile).toHaveBeenCalledWith(
        "ws-1",
        "src/lib/deep/hidden.rs",
      ),
    );
  });
});

describe("Step 4 unified Add Project modal entries and Sources navigation", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  function projectClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    return client;
  }

  function sidebarAdd(): Promise<HTMLElement> {
    return screen
      .findByRole("complementary", { name: /projects/i })
      .then((navigation) =>
        within(navigation).findByRole("button", { name: "Add project" }),
      );
  }

  it("home empty-state Add project opens the Sources modal", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);

    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const dialog = await openSourcesModal(
      user,
      await within(workspace).findByRole("button", { name: "Add project" }),
    );
    expect(
      within(dialog).queryByRole("textbox", { name: "Directory path" }),
    ).toBeNull();
  });

  it("composer project dropdown New Project opens the same Sources modal", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    renderApp(client);
    await user.click(screen.getByRole("button", { name: "Braid home" }));
    const trigger = await screen.findByRole("button", { name: /^project$/i });
    await user.click(trigger);
    const listbox = await screen.findByRole("listbox");
    await user.click(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    expectSourcesModal(dialog);
  });

  it("Sources filters, arrow-highlights, Enter activates and Escape closes", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    renderApp(client);
    const dialog = await openSourcesModal(user, await sidebarAdd());
    const search = within(dialog).getByRole("combobox", {
      name: "Search sources",
    });

    await user.type(search, "Local");
    expect(
      within(dialog).getByRole("option", { name: "Local folder" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("option", { name: "New project" }),
    ).toBeNull();

    await user.clear(search);
    expectSourcesModal(dialog);
    const local = within(dialog).getByRole("option", { name: "Local folder" });
    fireEvent.keyDown(search, { key: "ArrowDown" });
    await waitFor(() => expect(local).toHaveAttribute("aria-selected", "true"));
    fireEvent.keyDown(search, { key: "ArrowUp" });
    await waitFor(() =>
      expect(
        within(dialog).getByRole("option", { name: "New project" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    await user.keyboard("{Enter}");
    expect(
      await within(dialog).findByRole("heading", { name: "New project" }),
    ).toBeInTheDocument();

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    expect(
      await openSourcesModal(user, await sidebarAdd()),
    ).toBeInTheDocument();
  });
});

describe("Step 4 New project view states and submission", () => {
  const DEFAULT_PARENT = "/Users/dev/BraidProjects";

  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  function projectClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    return client;
  }

  async function openCreateView(
    user: ReturnType<typeof userEvent.setup>,
    client: FakeClient,
  ): Promise<HTMLElement> {
    renderApp(client);
    const navigation = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const dialog = await openSourcesModal(
      user,
      within(navigation).getByRole("button", { name: "Add project" }),
    );
    await startNewProject(user, dialog);
    return dialog;
  }

  it("probes defaults once and shows live preview,parent override and both back paths", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    const dialog = await openCreateView(user, client);

    await waitFor(() =>
      expect(client.http.getProjectDefaults).toHaveBeenCalledTimes(1),
    );
    expect(dialog).toHaveTextContent(`Goes in ${DEFAULT_PARENT}`);
    const create = within(dialog).getByRole("button", { name: "Create" });
    expect(create).toBeDisabled();

    const nameInput = within(dialog).getByRole("textbox", {
      name: "Project name",
    });
    await user.type(nameInput, "t3-ui-demo");
    expect(
      within(dialog).getByRole("heading", { name: "t3-ui-demo" }),
    ).toBeInTheDocument();
    expect(dialog).toHaveTextContent(`Creates ${DEFAULT_PARENT}/t3-ui-demo`);
    expect(create).toBeEnabled();

    await user.click(
      within(dialog).getByRole("button", { name: "Change parent directory" }),
    );
    const parentInput = within(dialog).getByRole("textbox", {
      name: "Parent directory",
    });
    await user.clear(parentInput);
    await user.type(parentInput, "/Users/dev/Work");
    expect(dialog).toHaveTextContent("Creates /Users/dev/Work/t3-ui-demo");

    await user.clear(nameInput);
    await user.type(nameInput, "{Backspace}");
    expectSourcesModal(dialog);

    await chooseSource(user, dialog, "New project");
    await user.click(
      within(dialog).getByRole("button", { name: "Back to sources" }),
    );
    expectSourcesModal(dialog);
  });

  it("null default prompts for a parent and keeps Create disabled until parent and name are set", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    client.http.getProjectDefaults.mockResolvedValue({
      default_projects_dir: null,
    });
    const dialog = await openCreateView(user, client);
    const create = within(dialog).getByRole("button", { name: "Create" });

    expect(dialog).toHaveTextContent(/choose a parent directory/i);
    expect(create).toBeDisabled();
    await user.type(
      within(dialog).getByRole("textbox", { name: "Project name" }),
      "t3-ui-demo",
    );
    expect(create).toBeDisabled();

    await user.click(
      within(dialog).getByRole("button", { name: "Change parent directory" }),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Parent directory" }),
      "/Users/dev/Work",
    );
    expect(dialog).toHaveTextContent("Creates /Users/dev/Work/t3-ui-demo");
    expect(create).toBeEnabled();
  });

  it.each([404, 405])(
    "defaults status %i keeps Create disabled while Add existing project stays usable",
    async (status) => {
      const user = userEvent.setup();
      const client = projectClient();
      client.http.getProjectDefaults.mockRejectedValue(
        new Error(`${status} projects defaults unavailable`),
      );
      const dialog = await openCreateView(user, client);

      expect(await within(dialog).findByRole("status")).toHaveTextContent(
        /unsupported|not supported/i,
      );
      const create = within(dialog).getByRole("button", { name: "Create" });
      await user.type(
        within(dialog).getByRole("textbox", { name: "Project name" }),
        "t3-ui-demo",
      );
      expect(create).toBeDisabled();

      const options = within(dialog).getByRole("group", { name: "Options" });
      await user.click(
        within(options).getByRole("button", { name: "Add existing project" }),
      );
      expect(
        await within(dialog).findByRole("heading", {
          name: "Add existing project",
        }),
      ).toBeInTheDocument();
    },
  );

  it("Create calls initProject with name and effective parent, closes and selects the project", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    const dialog = await openCreateView(user, client);
    await waitFor(() =>
      expect(client.http.getProjectDefaults).toHaveBeenCalledTimes(1),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Project name" }),
      "t3-ui-demo",
    );
    await user.click(within(dialog).getByRole("button", { name: "Create" }));

    await waitFor(() =>
      expect(client.http.initProject).toHaveBeenCalledWith({
        name: "t3-ui-demo",
        parent_dir: DEFAULT_PARENT,
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    expect(
      await within(sidebar).findByRole("button", { name: "t3-ui-demo" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /^project$/i }),
    ).toHaveTextContent("t3-ui-demo");
  });

  it("Enter submits the same initProject payload", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    const dialog = await openCreateView(user, client);
    const nameInput = within(dialog).getByRole("textbox", {
      name: "Project name",
    });
    await user.type(nameInput, "t3-ui-demo{Enter}");

    await waitFor(() =>
      expect(client.http.initProject).toHaveBeenCalledWith({
        name: "t3-ui-demo",
        parent_dir: DEFAULT_PARENT,
      }),
    );
  });

  it.each([400, 403, 409, 404, 405, 500])(
    "initProject status %i keeps the modal open, shows the message verbatim and preserves store state",
    async (status) => {
      const user = userEvent.setup();
      const client = projectClient();
      const message = `${status}: backend rejected the new project`;
      client.http.initProject.mockRejectedValueOnce(new Error(message));
      const dialog = await openCreateView(user, client);
      await user.type(
        within(dialog).getByRole("textbox", { name: "Project name" }),
        "t3-ui-demo",
      );
      await user.click(within(dialog).getByRole("button", { name: "Create" }));

      expect(await within(dialog).findByRole("alert")).toHaveTextContent(
        message,
      );
      expect(screen.getByRole("dialog", { name: "Add project" })).toBe(dialog);
      // A rejection never adopts the project: the store keeps only the seeded
      // project, so neither the registered row nor the selection changes.
      await waitFor(() =>
        expect(client.store.getState().hosts[client.hostId]?.projects).toEqual([
          expect.objectContaining({ project_id: "proj-1", name: "braid" }),
        ]),
      );
    },
  );
});
