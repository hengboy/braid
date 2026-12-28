import {
  type BraidStoreApi,
  createBraidStore,
  HttpClient,
  HttpError,
} from "@braid/client-runtime";
import type {
  ActionApproval,
  ActionApprovalRespondResult,
  Activity,
  AttachmentInfo,
  CheckpointRecord,
  CheckpointRestoreResult,
  CheckpointUndoResult,
  CommitMessageResponse,
  EventEnvelope,
  FsListResponse,
  HostCapabilities,
  HostDescriptor,
  PaginatedDiffResponse,
  Project,
  PromoteToSteerResult,
  PtySessionInfo,
  QueueReorderResult,
  QuickActionRunResult,
  QuickActionsResponse,
  Thread,
  ToolCallProgress,
  Turn,
  Workspace,
  WorkspaceCleanResult,
  WorkspaceMergeResult,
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
import { type ComponentType, useEffect, useState } from "react";
import { beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import { AttachmentChip } from "../components/agentic/attachment-chip";
import { MessageBubble } from "../components/agentic/message-bubble";
import {
  diffTabId,
  filesTabId,
  fileTabId,
  normalizeTabFilePath,
  removeTab,
  tabFileBaseName,
  upsertTab,
  WorkbenchPanel,
  type WorkbenchPanelProps,
  type WorkbenchTab,
} from "../features/review";
import { Composer, type ComposerProps } from "../features/thread/Composer";
import {
  readThreadInput,
  writeThreadInput,
} from "../features/thread/composer-drafts";
import { QueueBar } from "../features/thread/QueueBar";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";
import { makeHostDescriptor } from "./host-fixtures";

/** Public-surface contract tests for REQ-010 / REQ-011 (AC-017..AC-020). */
type AnyRecord = Record<string, unknown>;
type MockCall<A extends unknown[], R> = Mock<(...args: A) => R>;
type FakeClient = {
  hostId: string;
  wsUrl?: string;
  ptyToken?: string;
  store: BraidStoreApi;
  submit: MockCall<[AnyRecord], Promise<AnyRecord>>;
  emit: (envelope: EventEnvelope) => void;
  onEvent: (listener: (envelope: EventEnvelope) => void) => () => void;
  http: {
    health: MockCall<[], Promise<AnyRecord>>;
    listProjects: MockCall<[], Promise<Project[]>>;
    createProject: MockCall<[AnyRecord], Promise<Project>>;
    updateProject: MockCall<[string, AnyRecord], Promise<Project>>;
    listThreads: MockCall<[], Promise<Thread[]>>;
    listWorkspaces: MockCall<[string], Promise<Workspace[]>>;
    listTurns: MockCall<[], Promise<Turn[]>>;
    listCheckpoints: MockCall<[string], Promise<CheckpointRecord[]>>;
    listPtySessions: MockCall<[string], Promise<PtySessionInfo[]>>;
    closePtySession: MockCall<[string], Promise<void>>;
    getBlob: MockCall<[string], Promise<Blob>>;
    pair: MockCall<[AnyRecord], Promise<AnyRecord>>;
    getDiff: MockCall<[string, AnyRecord?], Promise<PaginatedDiffResponse>>;
    listQuickActions: MockCall<
      [string, string?],
      Promise<QuickActionsResponse>
    >;
    getAttachment: MockCall<[string], Promise<Blob>>;
    getWorkspaceFile: MockCall<[string, string], Promise<Blob>>;
    getProjectFile: MockCall<[string, string], Promise<Blob>>;
    listFs: MockCall<[string?], Promise<FsListResponse>>;
    uploadAttachment: MockCall<[File], Promise<AttachmentInfo>>;
    listAttachments: MockCall<[string], Promise<AttachmentInfo[]>>;
    createPtySession: MockCall<[string], Promise<PtySessionInfo>>;
  };
};

const HOST = "local-host";

/** The nine host methods whose success payload is a bare domain DTO. */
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

function bareResult(method: string, command: AnyRecord): AnyRecord {
  const threadId = String(command.thread_id ?? "thread-1");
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
        turn: turnFixture({ thread_id: threadId, status: "running" }),
        dispatch: "steer_active",
        queue_held: false,
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_merge": {
      const result: WorkspaceMergeResult = {
        workspace: workspaceFixture("worktree", "active"),
        target_branch: "main",
        merged_commit_sha: "f".repeat(40),
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_clean": {
      const result: WorkspaceCleanResult = {
        workspace: workspaceFixture("worktree", "cleaned"),
        cancelled_approval_ids: [],
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_commit": {
      const result = {
        workspace: workspaceFixture("worktree", "active"),
        commit_sha: "a".repeat(40),
      };
      return result as unknown as AnyRecord;
    }
    case "workspace_push": {
      const result = {
        workspace: workspaceFixture("worktree", "active"),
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
        action_id: String(command.action_id ?? "act-trusted"),
        pty_session_id: "pty-1",
      };
      return result;
    }
    case "action_approval_respond": {
      const result: ActionApprovalRespondResult = {
        approval: pendingApproval(),
        workspace_id: workspaceId,
        pty_session_id: "pty-1",
      };
      return result as unknown as AnyRecord;
    }
    default:
      return {};
  }
}

function descriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: HOST,
    display_name: "Local",
    server_version: "1",
    capabilities: {
      supports_pty: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
    },
  });
}

function projectFixture(overrides: Partial<Project> = {}): Project {
  return {
    project_id: "proj-1",
    name: "braid",
    root_path: "/work/braid",
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
    auto_worktree: false,
    ...overrides,
  };
}

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Queue audit",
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

/**
 * jsdom reports no layout, so a virtualized row would measure zero and every
 * row would collapse onto offset zero. Give each row a real height until the
 * returned restore function runs.
 */
function stubRowHeights(height = 120): () => void {
  const original = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "offsetHeight",
  );
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get(this: HTMLElement) {
      return this.hasAttribute("data-index") ? height : 0;
    },
  });
  return () => {
    if (original) {
      Object.defineProperty(HTMLElement.prototype, "offsetHeight", original);
    }
  };
}

/**
 * jsdom reports no element rects either, so the rail would read an empty
 * viewport. Report the timeline scroll container as a `viewportHeight` viewport
 * and every prompt bubble as a `promptHeight` band that starts at its row's
 * virtual offset (row index times `rowHeight`) less the live `scrollTop`, so a
 * scroll event moves the bubbles the way a laid-out conversation would.
 */
function stubPromptGeometry({
  viewportHeight = 120,
  promptHeight = 32,
  rowHeight = 120,
}: {
  viewportHeight?: number;
  promptHeight?: number;
  rowHeight?: number;
} = {}): () => void {
  const original = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "getBoundingClientRect",
  );
  const rect = (top: number, height: number) =>
    ({
      top,
      bottom: top + height,
      height,
      left: 0,
      right: 0,
      width: 0,
      x: 0,
      y: top,
      toJSON: () => ({}),
    }) as DOMRect;
  Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
    configurable: true,
    writable: true,
    value(this: HTMLElement) {
      if (this.getAttribute("data-testid") === "virtual-timeline-scroll") {
        return rect(0, viewportHeight);
      }
      if (!this.hasAttribute("data-prompt-turn-id")) {
        return rect(0, 0);
      }
      const row = this.closest("[data-index]");
      const rowIndex = Number(row?.getAttribute("data-index") ?? 0);
      const scroller = this.closest(
        '[data-testid="virtual-timeline-scroll"]',
      ) as HTMLElement | null;
      return rect(
        rowIndex * rowHeight - (scroller?.scrollTop ?? 0),
        promptHeight,
      );
    },
  });
  return () => {
    if (original) {
      Object.defineProperty(
        HTMLElement.prototype,
        "getBoundingClientRect",
        original,
      );
    }
  };
}

/**
 * jsdom does not scroll, so emulate the browser's own `scrollTo`: apply the
 * requested offset and record each call. The virtualizer's end-follow goes
 * through this method, so a test can observe the follow without a real viewport.
 */
function stubScrollTo(): {
  calls: ScrollToOptions[];
  restore: () => void;
} {
  const original = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "scrollTo",
  );
  const calls: ScrollToOptions[] = [];
  Object.defineProperty(HTMLElement.prototype, "scrollTo", {
    configurable: true,
    writable: true,
    value(this: HTMLElement, options?: ScrollToOptions) {
      calls.push(options ?? {});
      if (typeof options?.top === "number") {
        this.scrollTop = options.top;
      }
    },
  });
  return {
    calls,
    restore: () => {
      if (original) {
        Object.defineProperty(HTMLElement.prototype, "scrollTo", original);
      } else {
        Reflect.deleteProperty(HTMLElement.prototype, "scrollTo");
      }
    },
  };
}

function turnFixture(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: "medium",
    user_message: { text: "prompt 0", attachments: [] },
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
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

function workspaceFixture(
  kind: Workspace["kind"] = "worktree",
  status: Workspace["status"] = "active",
): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind,
    status,
    branch_name: "braid/review",
    worktree_path: "/worktrees/braid/review",
    created_at: 1,
    updated_at: 1,
  };
}

/** One whole-diff response: a current host never pages the review panel. */
function diffPage(): PaginatedDiffResponse {
  return {
    files: [{ path: "src/a.ts", additions: 2, deletions: 1 }],
    patches: [{ path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" }],
    next_cursor: null,
    has_more: false,
    total_files: 1,
    total_additions: 2,
    total_deletions: 1,
  };
}

/** An older host that still pages; each response names the next file offset. */
function legacyDiffPage(cursor: string | null): PaginatedDiffResponse {
  const first = cursor === null;
  const name = first ? "a" : "b";
  return {
    files: [{ path: `src/${name}.ts`, additions: 2, deletions: 1 }],
    patches: [
      {
        path: `src/${name}.ts`,
        patch: `@@ -1 +1 @@\n-old-${name}\n+new-${name}`,
      },
    ],
    next_cursor: first ? "1" : null,
    has_more: first,
    total_files: 2,
    total_additions: 4,
    total_deletions: 2,
  };
}

function pendingApproval(): ActionApproval {
  return {
    approval_id: "appr-1",
    workspace_id: "ws-1",
    thread_id: "thread-1",
    action_id: "act-untrusted",
    command_sha256: "c".repeat(64),
    canonical_commands: ["npm run test"],
    status: "pending",
  };
}

function quickActions(): QuickActionsResponse {
  return {
    workspace_id: "ws-1",
    actions: [
      {
        action_id: "act-trusted",
        title: "Run tests",
        description: "npm run test",
        commands: [],
        trust: "trusted",
      },
      {
        action_id: "act-untrusted",
        title: "Run deploy",
        description: "npm run deploy",
        commands: [],
        trust: "untrusted",
      },
      {
        action_id: "act-changed",
        title: "Run migrate",
        description: "npm run migrate",
        commands: [],
        trust: "hash_changed",
      },
    ],
    warnings: [
      {
        action_id: "act-untrusted",
        message: "Untrusted config: review before running",
      },
    ],
    pending_approvals: [pendingApproval()],
  };
}

function createFakeClient(store = createBraidStore()): FakeClient {
  const listeners = new Set<(envelope: EventEnvelope) => void>();
  const submit = vi.fn(async (command: AnyRecord) => {
    const method = String(command.method ?? "");
    if ((RESULT_DTO_METHODS as readonly string[]).includes(method)) {
      return bareResult(method, command);
    }
    return {
      command_id: String(command.command_id ?? "cmd-1"),
      status: "accepted",
      data: null,
      error: null,
    };
  });
  const ptySession: PtySessionInfo = { session_id: "pty-1", status: "running" };
  return {
    hostId: HOST,
    wsUrl: "ws://127.0.0.1:1/ws/rpc",
    ptyToken: "session-token",
    store,
    submit,
    emit: (envelope) => {
      store.applyEvent(HOST, envelope);
      for (const listener of listeners) listener(envelope);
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
        version: "1",
        protocol_version: 1,
        host_id: HOST,
      })),
      listProjects: vi.fn(async () => [projectFixture()]),
      createProject: vi.fn(async (_request: AnyRecord) => projectFixture()),
      updateProject: vi.fn(async (_id: string, patch: AnyRecord) => ({
        ...projectFixture(),
        ...patch,
      })),
      listThreads: vi.fn(async () => [threadFixture()]),
      listWorkspaces: vi.fn(async (_projectId: string) => [workspaceFixture()]),
      listTurns: vi.fn(async () => []),
      listCheckpoints: vi.fn(async (_threadId: string) => [
        {
          checkpoint_id: "cp-42",
          thread_id: _threadId,
          turn_id: "turn-1",
          kind: "turn",
          created_at: 4,
          skipped_files: [],
        } satisfies CheckpointRecord,
      ]),
      listPtySessions: vi.fn(
        async (_workspaceId: string) => [] as PtySessionInfo[],
      ),
      closePtySession: vi.fn(async (_sessionId: string) => undefined),
      getBlob: vi.fn(async (_sha: string) => new Blob(["spilled output"])),
      pair: vi.fn(async (_request: AnyRecord) => ({
        token: "secret-token",
        token_id: "tok-1",
        device_name: "browser",
      })),
      getDiff: vi.fn(async (_projectId: string, _params?: AnyRecord) =>
        diffPage(),
      ),
      listQuickActions: vi.fn(
        async (_projectId: string, _workspaceId?: string) => quickActions(),
      ),
      getAttachment: vi.fn(async (_id: string) => new Blob(["preview body"])),
      getWorkspaceFile: vi.fn(
        async (_workspaceId: string, _path: string) =>
          new Blob(["relative workspace preview body"], {
            type: "text/plain; charset=utf-8",
          }),
      ),
      getProjectFile: vi.fn(
        async (_projectId: string, _path: string) =>
          new Blob(["project preview body"], {
            type: "text/plain; charset=utf-8",
          }),
      ),
      listFs: vi.fn(async (_path?: string) => ({
        current_path: "/work/braid",
        parent_path: null,
        roots: ["/work/braid"],
        entries: [],
      })),
      uploadAttachment: vi.fn(async (_file: File) => attachmentFixture()),
      listAttachments: vi.fn(async (_threadId: string) => [
        attachmentFixture(),
      ]),
      createPtySession: vi.fn(async (_workspaceId: string) => ptySession),
    },
  };
}

function seed(
  client: FakeClient,
  thread = threadFixture(),
  turns: Turn[] = [],
): void {
  client.store.setHostDescriptor(HOST, descriptor());
  client.store.setProjects(HOST, [projectFixture()]);
  client.store.setThreads(HOST, "proj-1", [thread]);
  client.store.applySnapshot(HOST, thread.thread_id, {
    thread,
    turns,
    queued_turns: [],
    approvals: [],
    committed_seq: 1,
    hot: null,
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
  });
}

function dispatched(client: FakeClient, method: string): AnyRecord[] {
  return client.submit.mock.calls
    .map(([command]) => command as AnyRecord)
    .filter((command) => command.method === method);
}

function preferences(): AnyRecord {
  return JSON.parse(localStorage.getItem("braid.preferences") ?? "{}");
}

function storedHasToken(): boolean {
  return Array.from({ length: localStorage.length }, (_, index) =>
    localStorage.getItem(localStorage.key(index) ?? ""),
  ).some((value) => /secret-token|[0-9a-f]{64}/.test(value ?? ""));
}

type TimelineProps = {
  turns: Turn[];
  hasOlderTurns?: boolean;
  onLoadOlderTurns?: () => void;
  threadId?: string;
  scrollToBottomRequest?: number;
  approvals?: unknown[];
  hot?: unknown;
  onCommand?: (command: AnyRecord) => void;
  onGetBlob?: (sha: string) => Promise<Blob>;
  activities?: Activity[];
  workspace?: Workspace | null;
};
type QueueProps = {
  thread: Thread;
  queuedTurns: Turn[];
  onCommand: (command: AnyRecord) => void;
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (id: string) => Promise<Blob>;
  supportsActiveSteering?: boolean;
  runningSubagents?: number;
};
type AttachmentProps = {
  attachment: AttachmentInfo;
  getBlob?: (id: string) => Promise<Blob>;
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
  onRemove?: (attachment: AttachmentInfo) => void;
};
type DrawerProps = {
  open: boolean;
  client: FakeClient;
  projectId?: string;
  threadId?: string;
  workspace?: Workspace;
  tab: "diff" | "files";
  checkpointId?: string | null;
  workspaceExclusive?: boolean;
  checkpoints?: CheckpointRecord[];
  onTabChange?: (tab: string) => void;
  onClose?: () => void;
  onCommand?: (command: AnyRecord) => void;
  capabilities?: HostCapabilities;
  focusPath?: string | null;
  onGenerateCommitMessage?: (
    workspaceId: string,
    threadId: string,
  ) => Promise<CommitMessageResponse | null>;
  files?: {
    root: string;
    list: (path?: string) => Promise<FsListResponse>;
    read: (path: string) => Promise<Blob>;
    search?: (query: string) => Promise<{
      entries: Array<{ path: string; name: string }>;
      truncated: boolean;
    }>;
  };
};

const Timeline = VirtualTimeline as unknown as ComponentType<TimelineProps>;
const Queue = QueueBar as unknown as ComponentType<QueueProps>;
const Chip = AttachmentChip as unknown as ComponentType<AttachmentProps>;

function makeInitialTab(props: DrawerProps): WorkbenchTab {
  if (props.tab === "files") {
    const scope = props.workspace?.workspace_id ? "workspace" : "project";
    const scopeId =
      props.workspace?.workspace_id ?? props.projectId ?? "proj-1";
    return {
      id: filesTabId(scope, scopeId),
      kind: "files",
      scope,
      scopeId,
      title: "Files",
    };
  }
  const workspaceId = props.workspace?.workspace_id ?? "ws-1";
  return {
    id: diffTabId(workspaceId),
    kind: "diff",
    workspaceId,
    title: "Review",
    focusPath: props.focusPath ?? null,
    checkpointId: props.checkpointId ?? null,
  };
}

function Drawer(props: DrawerProps) {
  const [state, setState] = useState<{
    tabs: WorkbenchTab[];
    activeTabId: string | null;
  }>(() => {
    const initial = makeInitialTab(props);
    return { tabs: [initial], activeTabId: initial.id };
  });

  useEffect(() => {
    const next = makeInitialTab(props);
    setState((current) => upsertTab(current, next));
  }, [
    props.checkpointId,
    props.focusPath,
    props.projectId,
    props.tab,
    props.workspace?.workspace_id,
  ]);

  const workspaceId = props.workspace?.workspace_id ?? "ws-1";
  const fileScope = props.workspace?.workspace_id ? "workspace" : "project";
  const fileScopeId =
    props.workspace?.workspace_id ?? props.projectId ?? "proj-1";

  return (
    <WorkbenchPanel
      open={props.open && state.tabs.length > 0}
      tabs={state.tabs}
      activeTabId={state.activeTabId}
      client={props.client}
      projectId={props.projectId}
      threadId={props.threadId}
      workspace={props.workspace}
      checkpointId={props.checkpointId}
      workspaceExclusive={props.workspaceExclusive}
      checkpoints={props.checkpoints}
      onActivateTab={(id) =>
        setState((current) => ({ ...current, activeTabId: id }))
      }
      onCloseTab={(id) => setState((current) => removeTab(current, id))}
      onCloseAllTabs={() => {
        setState({ tabs: [], activeTabId: null });
        props.onClose?.();
      }}
      onOpenDiff={(path) => {
        setState((current) =>
          upsertTab(current, {
            id: diffTabId(workspaceId),
            kind: "diff",
            workspaceId,
            title: "Review",
            focusPath: path ?? null,
          }),
        );
        props.onTabChange?.("diff");
      }}
      onOpenFiles={() => {
        setState((current) =>
          upsertTab(current, {
            id: filesTabId(fileScope, fileScopeId),
            kind: "files",
            scope: fileScope,
            scopeId: fileScopeId,
            title: "Files",
          }),
        );
        props.onTabChange?.("files");
      }}
      onOpenFile={(rawPath) => {
        const normalized = normalizeTabFilePath(rawPath, props.files?.root);
        if (!normalized) {
          return;
        }
        setState((current) =>
          upsertTab(current, {
            id: fileTabId(fileScope, fileScopeId, normalized),
            kind: "file",
            scope: fileScope,
            scopeId: fileScopeId,
            path: normalized,
            title: tabFileBaseName(normalized),
          }),
        );
      }}
      onCommand={props.onCommand}
      onGenerateCommitMessage={props.onGenerateCommitMessage}
      files={props.files}
    />
  );
}
const ComposerWithContext = Composer as unknown as ComponentType<
  ComposerProps & {
    hosts?: { hostId: string; displayName: string }[];
    activeHostId?: string;
    onSelectHost?: (hostId: string) => void;
    projects?: Project[];
    selectedProjectId?: string | null;
    onSelectProject?: (projectId: string) => void;
    onStartThread?: (mode: "auto" | "worktree" | "main") => void;
  }
>;

function renderApp(client: FakeClient) {
  return render(
    <AppProviders>
      <App client={client as never} />
    </AppProviders>,
  );
}

/** Opens a seeded sidebar row so thread-only surfaces become reachable. */
async function openThread(
  user: ReturnType<typeof userEvent.setup>,
  title: string,
): Promise<void> {
  await user.click(await screen.findByRole("button", { name: title }));
  await screen.findByRole("region", { name: "Thread workspace" });
}

function renderDrawer(
  client: FakeClient,
  overrides: Partial<DrawerProps> = {},
) {
  return render(
    <AppProviders>
      <Drawer
        open
        client={client}
        projectId="proj-1"
        threadId="thread-1"
        workspace={workspaceFixture()}
        tab="diff"
        onCommand={(command) => client.submit(command)}
        {...overrides}
      />
    </AppProviders>,
  );
}

/** Selects a labelled composer context value across native and Base UI controls. */
async function chooseContextOption(
  user: ReturnType<typeof userEvent.setup>,
  label: RegExp,
  optionName: RegExp,
): Promise<void> {
  const control =
    screen.queryByRole("combobox", { name: label }) ??
    screen.queryByRole("button", { name: label }) ??
    screen.queryByLabelText(label);
  if (!control) {
    throw new Error(`composer context control ${String(label)} is missing`);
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

/** Clicks a Branch action entry regardless of the primitive that renders it. */
async function clickStartEntry(
  user: ReturnType<typeof userEvent.setup>,
  name: RegExp,
): Promise<void> {
  const entry =
    screen.queryByRole("menuitem", { name }) ??
    screen.queryByRole("option", { name }) ??
    screen.queryByRole("button", { name }) ??
    screen.queryByText(name);
  if (!entry) {
    throw new Error(`branch start entry ${String(name)} is missing`);
  }
  await user.click(entry as HTMLElement);
}

describe("review workbench, queue and attachments", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("unified sidebar and drawer/diff preferences persist without tokens", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seed(client);

    const mounted = renderApp(client);
    const sidebars = await screen.findAllByRole("complementary");
    expect(sidebars).toHaveLength(1);
    const sidebar = sidebars[0]!;
    expect(screen.getByRole("complementary", { name: /projects/i })).toBe(
      sidebar,
    );
    expect(sidebar.querySelectorAll("[data-thread-card]")).toHaveLength(1);
    const sidebarHeader = sidebar.querySelector("header");
    if (!(sidebarHeader instanceof HTMLElement)) {
      throw new Error("sidebar header is missing");
    }
    expect(
      within(sidebar).getByRole("button", { name: "Search threads" }),
    ).toBeInTheDocument();
    expect(within(sidebarHeader).queryByText("Local")).not.toBeInTheDocument();
    expect(
      within(sidebarHeader).queryByTestId("host-readiness-dot"),
    ).not.toBeInTheDocument();
    expect(
      within(sidebarHeader).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();

    await openThread(user, "Queue audit");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    await user.click(screen.getByTestId("session-context-changes-open"));
    expect(await screen.findByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await user.click(screen.getByRole("button", { name: /split/i }));
    const separators = screen.getAllByRole("separator");
    fireEvent.keyDown(separators[0] ?? document.body, { key: "ArrowRight" });

    const stored = preferences();
    expect(stored.diff).toEqual(expect.objectContaining({ view: "split" }));
    expect(stored.layout).toBeDefined();
    expect(storedHasToken()).toBe(false);

    mounted.unmount();
    const reloaded = createFakeClient(createBraidStore());
    seed(reloaded);
    renderApp(reloaded);
    await openThread(user, "Queue audit");
    // Dynamic tabs persist per scope, so a reload restores the open Review tab.
    expect(
      await screen.findByRole("region", { name: "Workbench panel" }),
    ).toBeInTheDocument();
    expect(await screen.findByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      await screen.findByRole("button", { name: /split/i, pressed: true }),
    ).toBeInTheDocument();
  });

  it("auto_worktree toggle calls updateProject", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seed(client);

    renderApp(client);
    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    fireEvent.click(within(settings).getByRole("button", { name: "Projects" }));
    const toggle = await within(settings).findByRole("checkbox", {
      name: /auto worktree/i,
    });
    await user.click(toggle);

    await waitFor(() =>
      expect(client.http.updateProject).toHaveBeenCalledWith("proj-1", {
        auto_worktree: true,
      }),
    );
  });

  it("virtualizer declares use no memo and renders only viewport items", async () => {
    const sources = import.meta.glob("../features/thread/VirtualTimeline.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>;
    const source = Object.values(sources)[0] ?? "";
    expect(source).toMatch(/(^|\n)\s*['"]use no memo['"];?/);
    expect(source).toContain("useVirtualizer");

    const turns = Array.from({ length: 120 }, (_, index) =>
      turnFixture({
        turn_id: `turn-${index}`,
        ordinal: index + 1,
        user_message: { text: `prompt ${index}`, attachments: [] },
      }),
    );
    const { container } = render(<Timeline turns={turns} />);

    expect(await screen.findByText("prompt 0")).toBeInTheDocument();
    expect(screen.queryByText("prompt 100")).not.toBeInTheDocument();
    expect(
      container.querySelectorAll('[data-testid="virtual-timeline-scroll"]'),
    ).toHaveLength(1);
    const scrollElement = screen.getByTestId("virtual-timeline-scroll");
    expect(
      scrollElement.className,
      "the timeline suppresses its own vertical edge bounce",
    ).toContain("overscroll-y-none");
    expect(
      scrollElement.className,
      "the timeline disables native scroll anchoring so the virtualizer owns the viewport",
    ).toContain("[overflow-anchor:none]");
  });

  it("keeps the virtualizer's scroll path non-blocking", () => {
    const sources = import.meta.glob("../features/thread/VirtualTimeline.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>;
    const source = Object.values(sources)[0] ?? "";
    expect(source).toContain("useFlushSync: false");
    expect(source).toContain("overscan: 3");
    expect(
      source,
      "scroll memory must not call the measurement-backed end check on every scroll event",
    ).not.toMatch(/virtualizer\.isAtEnd\s*\(/);
  });

  it("disables native scroll anchoring on both virtualized scroll containers", () => {
    const timelineSources = import.meta.glob(
      "../features/thread/VirtualTimeline.tsx",
      { query: "?raw", import: "default", eager: true },
    ) as Record<string, string>;
    const subagentSources = import.meta.glob(
      "../features/thread/SubagentPanel.tsx",
      { query: "?raw", import: "default", eager: true },
    ) as Record<string, string>;
    const timelineSource = Object.values(timelineSources)[0] ?? "";
    const subagentSource = Object.values(subagentSources)[0] ?? "";
    expect(
      timelineSource,
      "the main timeline scroll element opts out of browser scroll anchoring",
    ).toMatch(/overflow-y-auto[^"]*\[overflow-anchor:none\]/);
    expect(
      subagentSource,
      "the subagent scroll element opts out of browser scroll anchoring",
    ).toMatch(/overflow-y-auto[^"]*\[overflow-anchor:none\]/);
  });

  it("delegates following to the virtualizer instead of writing scrollTop", () => {
    const sources = import.meta.glob("../features/thread/VirtualTimeline.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>;
    const source = Object.values(sources)[0] ?? "";
    // The virtualizer is the only scroll authority: it follows while the
    // reader is at the end and leaves a reader who scrolled up alone. A second
    // per-render `scrollTop` writer raced these corrections and made the
    // timeline shake while output streamed.
    expect(source).toContain('anchorTo: "end"');
    expect(source).toContain("followOnAppend");
    expect(source).toContain("scrollToEnd");
    expect(source).not.toContain("useFollowLatest");
    expect(source).not.toMatch(/\.scrollTop\s*=/);
  });

  it("requests older turns when the timeline nears the top", async () => {
    const onLoadOlderTurns = vi.fn();
    const turns = [
      turnFixture({
        turn_id: "older-window-1",
        ordinal: 21,
        user_message: { text: "window prompt", attachments: [] },
      }),
      turnFixture({
        turn_id: "older-window-2",
        ordinal: 22,
        created_at: 2,
        user_message: { text: "newer prompt", attachments: [] },
      }),
    ];
    const { rerender } = render(
      <Timeline
        turns={turns}
        threadId="thread-older"
        hasOlderTurns
        onLoadOlderTurns={onLoadOlderTurns}
      />,
    );
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    Object.defineProperty(timeline, "scrollHeight", {
      configurable: true,
      value: 1000,
    });
    Object.defineProperty(timeline, "clientHeight", {
      configurable: true,
      value: 300,
    });
    await act(async () => {
      timeline.scrollTop = 10;
      fireEvent.scroll(timeline);
    });
    expect(onLoadOlderTurns).toHaveBeenCalledTimes(1);

    // Without an older page flag a scroll event requests nothing.
    onLoadOlderTurns.mockClear();
    rerender(
      <Timeline
        turns={turns}
        threadId="thread-older"
        hasOlderTurns={false}
        onLoadOlderTurns={onLoadOlderTurns}
      />,
    );
    await act(async () => {
      timeline.scrollTop = 10;
      fireEvent.scroll(timeline);
    });
    expect(onLoadOlderTurns).not.toHaveBeenCalled();
  });

  it("indexes user prompts in a rail, previews them and scrolls to the message", async () => {
    const user = userEvent.setup();
    // jsdom has no layout, so the browser's own `scrollTo` is emulated: it
    // applies the requested offset and reports the scroll the way a real
    // viewport would.
    const scrollTo = vi.fn(function (
      this: HTMLElement,
      options?: ScrollToOptions,
    ) {
      if (typeof options?.top === "number") {
        this.scrollTop = options.top;
        this.dispatchEvent(new Event("scroll"));
      }
    });
    const restoreHeights = stubRowHeights();
    const restoreGeometry = stubPromptGeometry();
    Object.defineProperty(HTMLElement.prototype, "scrollTo", {
      configurable: true,
      writable: true,
      value: scrollTo,
    });
    try {
      const turns = [
        turnFixture({
          turn_id: "rail-1",
          user_message: { text: "first rail prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "rail-2",
          ordinal: 2,
          created_at: 2,
          assistant_message: "second rail answer",
          user_message: {
            text: "second rail prompt",
            attachments: ["att-1"],
          },
        }),
      ];

      const mounted = render(<Timeline turns={[]} />);
      expect(
        screen.queryByRole("navigation", { name: /user message history/i }),
        "a thread without user messages keeps the rail hidden",
      ).toBeNull();

      mounted.rerender(<Timeline turns={turns} />);
      const rail = await screen.findByRole("navigation", {
        name: /user message history/i,
      });
      const dots = within(rail).getAllByRole("button", {
        name: /jump to message/i,
      });
      expect(dots).toHaveLength(2);
      expect(dots[0]).not.toHaveAttribute("data-muted");
      expect(dots[1]).toHaveAttribute("data-muted", "true");

      await user.hover(dots[1] as HTMLElement);
      const popup = await waitFor(
        () => {
          const element = document.querySelector(
            "[data-preview-card-popup]",
          ) as HTMLElement | null;
          expect(element, "the hover preview card opens").not.toBeNull();
          return element as HTMLElement;
        },
        { timeout: 2000 },
      );
      expect(popup.textContent).toContain("second rail prompt");
      expect(popup.textContent).toContain("second rail answer");
      expect(popup.textContent).not.toContain("User message");
      expect(popup.textContent).toContain("1 attachment");

      const scroller = screen.getByTestId("virtual-timeline-scroll");
      // jsdom reports no scroll height, which would clamp every jump to zero.
      Object.defineProperty(scroller, "scrollHeight", {
        configurable: true,
        value: 240,
      });
      await user.click(dots[1] as HTMLElement);
      await waitFor(() => expect(scrollTo).toHaveBeenCalled());
      await waitFor(() =>
        expect(
          scroller.scrollTop,
          "selecting the second prompt lands its row at the viewport top",
        ).toBe(120),
      );
      await waitFor(() =>
        expect(
          dots[1],
          "the jumped-to prompt becomes the active dot",
        ).toHaveAttribute("data-active", "true"),
      );
    } finally {
      restoreHeights();
      restoreGeometry();
      delete (HTMLElement.prototype as { scrollTo?: unknown }).scrollTo;
    }
  });

  it("highlights every prompt bubble in view and none once they all scroll away", async () => {
    const restoreHeights = stubRowHeights();
    // A 200px viewport covers the first two 120px rows' prompt bubbles but not
    // the third.
    const restoreGeometry = stubPromptGeometry({ viewportHeight: 200 });
    try {
      const turns = ["one", "two", "three"].map((name, index) =>
        turnFixture({
          turn_id: `rail-${name}`,
          ordinal: index + 1,
          created_at: index + 1,
          user_message: { text: `${name} rail prompt`, attachments: [] },
        }),
      );

      render(<Timeline turns={turns} />);
      const rail = await screen.findByRole("navigation", {
        name: /user message history/i,
      });
      const dots = within(rail).getAllByRole("button", {
        name: /jump to message/i,
      });
      expect(
        dots[0],
        "an unscrolled conversation highlights the prompts it shows",
      ).toHaveAttribute("data-active", "true");
      expect(dots[1]).toHaveAttribute("data-active", "true");
      expect(
        dots[2],
        "a prompt below the viewport stays muted",
      ).toHaveAttribute("data-muted", "true");

      // Two 120px rows down, only the third prompt bubble still overlaps.
      const scroller = screen.getByTestId("virtual-timeline-scroll");
      await act(async () => {
        scroller.scrollTop = 240;
        fireEvent.scroll(scroller);
      });
      await waitFor(() =>
        expect(dots[2]).toHaveAttribute("data-active", "true"),
      );
      expect(dots[1]).not.toHaveAttribute("data-active");
      expect(dots[0]).toHaveAttribute("data-muted", "true");

      // Past the last prompt: every bubble sits above the viewport, as when a
      // long final reply fills the screen, so no dot is highlighted at all.
      await act(async () => {
        scroller.scrollTop = 300;
        fireEvent.scroll(scroller);
      });
      await waitFor(() =>
        expect(
          rail.querySelectorAll('[data-active="true"]'),
          "a viewport without any prompt bubble leaves the strip muted",
        ).toHaveLength(0),
      );

      // The strip is its own scroll area, so the last visible dot below it is
      // brought back into view without touching the conversation.
      rail.getBoundingClientRect = () =>
        ({ top: 0, bottom: 32 }) as unknown as DOMRect;
      dots[1].getBoundingClientRect = () =>
        ({ top: 80, bottom: 96 }) as unknown as DOMRect;
      await act(async () => {
        scroller.scrollTop = 0;
        fireEvent.scroll(scroller);
      });
      await waitFor(() =>
        expect(dots[1]).toHaveAttribute("data-active", "true"),
      );
      await waitFor(() => expect(rail.scrollTop).toBe(64));
    } finally {
      restoreHeights();
      restoreGeometry();
    }
  });

  it("hides the dot strip for a single visible prompt and restores it once scrolled away", async () => {
    const restoreHeights = stubRowHeights();
    const restoreGeometry = stubPromptGeometry({ viewportHeight: 120 });
    try {
      const turns = [
        turnFixture({
          turn_id: "rail-solo",
          user_message: { text: "solo rail prompt", attachments: [] },
        }),
      ];

      render(<Timeline turns={turns} />);
      await screen.findByText("solo rail prompt");
      await waitFor(() =>
        expect(
          screen.queryByRole("navigation", { name: /user message history/i }),
          "a single visible prompt has nothing to navigate",
        ).toBeNull(),
      );
      expect(
        document.querySelector("div.w-8.shrink-0[aria-hidden='true']"),
        "the hidden strip keeps its gutter so the timeline cannot reflow",
      ).not.toBeNull();

      const scroller = screen.getByTestId("virtual-timeline-scroll");
      await act(async () => {
        scroller.scrollTop = 240;
        fireEvent.scroll(scroller);
      });
      const rail = await screen.findByRole("navigation", {
        name: /user message history/i,
      });
      const dots = within(rail).getAllByRole("button", {
        name: /jump to message/i,
      });
      expect(dots).toHaveLength(1);
      expect(
        dots[0],
        "a prompt scrolled out of view is reachable but not highlighted",
      ).toHaveAttribute("data-muted", "true");
    } finally {
      restoreHeights();
      restoreGeometry();
    }
  });

  it("keeps an answered question at the end of its turn, below the assistant output", () => {
    const answer: Activity = {
      activity_id: "act-answer",
      thread_id: "thread-1",
      turn_id: "turn-1",
      kind: "user_question",
      summary: "Answered 1 question",
      payload: {
        questions: [{ id: "env", text: "Which environment?", answer: "prod" }],
        answers: ["prod"],
      },
      created_at: 3,
    };

    const { rerender } = render(
      <Timeline
        turns={[turnFixture({ assistant_message: "deployed to prod" })]}
        activities={[answer]}
      />,
    );
    const reply = document.querySelector(
      "[data-question-reply]",
    ) as HTMLElement | null;
    expect(
      reply,
      "the answer renders as the reader's reply bubble",
    ).not.toBeNull();
    const prompt = screen.getByText("prompt 0");
    const assistant = screen.getByText("deployed to prod");
    // The answer is the reader's own message, so it comes after the prompt and
    // after the assistant output that asked the question, at the end of the
    // turn rather than inside the assistant bubble.
    expect(
      (reply as HTMLElement).compareDocumentPosition(prompt) &
        Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy();
    expect(
      (reply as HTMLElement).compareDocumentPosition(assistant) &
        Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy();

    // While the turn is still streaming the answer follows the live output
    // too, so it stays the last thing the reader sees after submitting it and
    // its place does not change when the turn completes.
    rerender(
      <Timeline
        turns={[
          turnFixture({
            status: "running",
            finished_at: null,
            assistant_message: null,
          }),
        ]}
        activities={[answer]}
        hot={{
          turn_id: "turn-1",
          delta_seq: 1,
          base_seq: 0,
          text: "working on it",
          reasoning: "",
          active_tools: [],
          approx_bytes: 10,
          overflow_blob_sha256: null,
          overflow_truncated: false,
        }}
      />,
    );
    const liveReply = document.querySelector(
      "[data-question-reply]",
    ) as HTMLElement | null;
    expect(liveReply).not.toBeNull();
    expect(
      (liveReply as HTMLElement).compareDocumentPosition(
        screen.getByText("working on it"),
      ) & Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy();
  });

  it("reveals the newest row on a thread switch or an accepted send", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = [
        turnFixture({
          turn_id: "scroll-1",
          user_message: { text: "first scroll prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "scroll-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second scroll prompt", attachments: [] },
        }),
      ];
      const { rerender } = render(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });

      // A reader who scrolled up keeps their position when output arrives.
      timeline.scrollTop = 300;
      fireEvent.scroll(timeline);
      rerender(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={[
            ...turns,
            turnFixture({
              turn_id: "scroll-3",
              ordinal: 3,
              created_at: 3,
              user_message: { text: "third scroll prompt", attachments: [] },
            }),
          ]}
        />,
      );
      expect(timeline.scrollTop).toBe(300);

      // Selecting another thread lands on its newest row through the
      // virtualizer's own scroll machine: the maximum offset, not the raw
      // scroll height.
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-b"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(
        calls.length,
        "the reveal goes through the virtualizer, not a raw scrollTop write",
      ).toBeGreaterThan(0);
      expect(
        calls.at(-1)?.behavior,
        "a thread switch glides to the newest row with a transition",
      ).toBe("smooth");
      expect(timeline.scrollTop).toBe(700);

      // A send lands on the newest row even after the reader scrolled up.
      timeline.scrollTop = 300;
      fireEvent.scroll(timeline);
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-b"
          scrollToBottomRequest={1}
          turns={turns}
        />,
      );
      expect(calls.length).toBeGreaterThan(0);
      expect(
        calls.at(-1)?.behavior,
        "an accepted send also glides to the newest row",
      ).toBe("smooth");
      expect(timeline.scrollTop).toBe(700);
    } finally {
      restore();
    }
  });

  it("stops an in-flight smooth scroll before restoring or revealing the switched thread", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = [
        turnFixture({
          turn_id: "stop-1",
          user_message: { text: "first stop prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "stop-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second stop prompt", attachments: [] },
        }),
      ];
      const { rerender } = render(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });

      timeline.scrollTop = 300;
      fireEvent.scroll(timeline);

      // First visit to another thread: the instant stop write at the tracked
      // offset supersedes the previous native glide, then the smooth reveal is
      // still the final write.
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-b"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(
        calls.length,
        "the switch issues an instant stop before the reveal",
      ).toBeGreaterThanOrEqual(2);
      expect(
        calls[0]?.behavior,
        "the first write after the switch stops a native smooth scroll",
      ).toBe("auto");
      expect(
        calls[0]?.top,
        "the stop write re-issues the virtualizer's tracked offset",
      ).toBe(300);
      expect(
        calls.at(-1)?.behavior,
        "a first visit still glides to the newest row",
      ).toBe("smooth");
      expect(timeline.scrollTop).toBe(700);

      // Returning to a remembered thread: the instant stop precedes the
      // instant restore, leaving `auto` as the final behavior.
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(
        calls.length,
        "the switch issues an instant stop before the restore",
      ).toBeGreaterThanOrEqual(2);
      expect(
        calls[0]?.behavior,
        "the first write after the switch stops a native smooth scroll",
      ).toBe("auto");
      expect(
        calls.at(-1)?.behavior,
        "a returning thread still restores instantly",
      ).toBe("auto");
      expect(timeline.scrollTop).toBe(300);
    } finally {
      restore();
    }
  });

  it("returns a thread left at the bottom to its newest output after it grew while away", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const first = [
        turnFixture({
          thread_id: "thread-grow-a",
          turn_id: "grow-a-1",
          user_message: { text: "first grow prompt", attachments: [] },
        }),
        turnFixture({
          thread_id: "thread-grow-a",
          turn_id: "grow-a-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second grow prompt", attachments: [] },
        }),
      ];
      const other = [
        turnFixture({
          thread_id: "thread-grow-b",
          turn_id: "grow-b-1",
          user_message: { text: "other grow prompt", attachments: [] },
        }),
      ];
      const { rerender } = render(
        <Timeline
          threadId="thread-grow-a"
          scrollToBottomRequest={0}
          turns={first}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      let scrollHeight = 1000;
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        get: () => scrollHeight,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });
      timeline.scrollTop = 700;
      fireEvent.scroll(timeline);

      // The next thread's taller rows replace the scroller's content in the
      // same commit that leaves the first thread.
      scrollHeight = 2000;
      rerender(
        <Timeline
          threadId="thread-grow-b"
          scrollToBottomRequest={0}
          turns={other}
        />,
      );
      expect(timeline.scrollTop).toBe(1700);

      // The first thread gained output while it was away; coming back to a
      // thread the reader left at the bottom must land on its newest row, not
      // the stale offset the next thread's rows made look like a mid-scroll
      // position.
      scrollHeight = 2200;
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-grow-a"
          scrollToBottomRequest={0}
          turns={[
            ...first,
            turnFixture({
              thread_id: "thread-grow-a",
              turn_id: "grow-a-3",
              ordinal: 3,
              created_at: 3,
              user_message: { text: "third grow prompt", attachments: [] },
            }),
          ]}
        />,
      );
      expect(calls.length).toBeGreaterThan(0);
      expect(
        calls.at(-1)?.behavior,
        "a thread left at the bottom restores to its end instantly",
      ).toBe("auto");
      expect(timeline.scrollTop).toBe(1900);
    } finally {
      restore();
    }
  });

  it("restores a visited thread after switching through an unloaded thread", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = Array.from({ length: 10 }, (_, index) =>
        turnFixture({
          thread_id: "thread-visit-a",
          turn_id: `visit-a-${index + 1}`,
          ordinal: index + 1,
          created_at: index + 1,
          user_message: { text: `visit prompt ${index}`, attachments: [] },
        }),
      );
      const { rerender } = render(
        <Timeline
          threadId="thread-visit-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 3000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });
      timeline.scrollTop = 2700;
      fireEvent.scroll(timeline);

      // Switching to a thread whose turns have not hydrated clears the
      // content, which lets the browser clamp the viewport to the top.
      rerender(
        <Timeline
          threadId="thread-visit-b"
          scrollToBottomRequest={0}
          turns={[]}
        />,
      );
      timeline.scrollTop = 0;
      fireEvent.scroll(timeline);
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-visit-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(calls.length).toBeGreaterThan(0);
      expect(calls.at(-1)?.behavior).toBe("auto");
      expect(timeline.scrollTop).toBe(2700);
    } finally {
      restore();
    }
  });

  it("restores a thread's own position when the reader comes back", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = [
        turnFixture({
          turn_id: "memory-1",
          user_message: { text: "first memory prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "memory-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second memory prompt", attachments: [] },
        }),
      ];
      const { rerender } = render(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });

      timeline.scrollTop = 300;
      fireEvent.scroll(timeline);

      // A thread visited for the first time still glides to its newest row.
      rerender(
        <Timeline
          threadId="thread-b"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(timeline.scrollTop).toBe(700);

      // Coming back must land on where the reader left off, not replay the
      // reveal and drop them at the bottom of the conversation.
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(timeline.scrollTop).toBe(300);
      expect(
        calls.length,
        "the restore goes through the virtualizer, not a raw scrollTop write",
      ).toBeGreaterThan(0);
      expect(
        calls.at(-1)?.behavior,
        "a returning thread lands instantly instead of gliding",
      ).toBe("auto");

      // Rows that later arrive for the same thread never reopen the restore.
      rerender(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(timeline.scrollTop).toBe(300);
    } finally {
      restore();
    }
  });

  it("returns to the bottom instantly when the reader left the thread at the bottom", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = [
        turnFixture({
          turn_id: "memory-end-1",
          user_message: { text: "first end prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "memory-end-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second end prompt", attachments: [] },
        }),
      ];
      const { rerender } = render(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });

      timeline.scrollTop = 700;
      fireEvent.scroll(timeline);

      rerender(
        <Timeline
          threadId="thread-b"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-a"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );

      expect(timeline.scrollTop).toBe(700);
      expect(
        calls.at(-1)?.behavior,
        "a reader already at the bottom is not glided there twice",
      ).toBe("auto");
    } finally {
      restore();
    }
  });

  it("rebuilds the scroll range from the selected thread's row heights", () => {
    const original = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "offsetHeight",
    );
    let rowHeight = 300;
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get(this: HTMLElement) {
        return this.hasAttribute("data-index") ? rowHeight : 0;
      },
    });
    try {
      const tall = Array.from({ length: 5 }, (_, index) =>
        turnFixture({
          thread_id: "thread-tall",
          turn_id: `tall-${index}`,
          ordinal: index + 1,
          created_at: index + 1,
          user_message: { text: `tall prompt ${index}`, attachments: [] },
        }),
      );
      const short = Array.from({ length: 3 }, (_, index) =>
        turnFixture({
          thread_id: "thread-short",
          turn_id: `short-${index}`,
          ordinal: index + 1,
          created_at: index + 1,
          user_message: { text: `short prompt ${index}`, attachments: [] },
        }),
      );
      const { rerender } = render(
        <Timeline threadId="thread-tall" turns={tall} />,
      );
      const content = screen.getByTestId("virtual-timeline-scroll")
        .firstElementChild as HTMLElement;
      expect(content.style.height, "the tall thread owns 5 x 300px").toBe(
        "1500px",
      );

      rowHeight = 90;
      // Switching to a thread with shorter rows rebuilds the scrollable range
      // instead of carrying the previous thread's measured heights over.
      rerender(<Timeline threadId="thread-short" turns={short} />);
      expect(content.style.height, "the short thread owns 3 x 90px").toBe(
        "270px",
      );
    } finally {
      if (original) {
        Object.defineProperty(HTMLElement.prototype, "offsetHeight", original);
      } else {
        Reflect.deleteProperty(HTMLElement.prototype, "offsetHeight");
      }
    }
  });

  it("keeps a reader who stopped near the bottom in place across renders", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = [
        turnFixture({
          turn_id: "near-1",
          user_message: { text: "first near prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "near-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second near prompt", attachments: [] },
        }),
      ];
      const { rerender } = render(
        <Timeline
          threadId="thread-near"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });

      // The reader stops 60px above the bottom, outside the end band.
      timeline.scrollTop = 637;
      fireEvent.scroll(timeline);
      calls.length = 0;
      // A render triggered by the virtualizer settling its scroll state must
      // not pull the viewport back down.
      rerender(
        <Timeline
          threadId="thread-near"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      expect(timeline.scrollTop).toBe(637);
      expect(
        calls.length,
        "no scroll write while the reader is outside the end band",
      ).toBe(0);
    } finally {
      restore();
    }
  });

  it("lets the virtualizer follow an append only while the reader is at the bottom", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = [
        turnFixture({
          turn_id: "follow-1",
          user_message: { text: "first follow prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "follow-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second follow prompt", attachments: [] },
        }),
      ];
      const appended = turnFixture({
        turn_id: "follow-3",
        ordinal: 3,
        created_at: 3,
        user_message: { text: "third follow prompt", attachments: [] },
      });
      const appendedAgain = turnFixture({
        turn_id: "follow-4",
        ordinal: 4,
        created_at: 4,
        user_message: { text: "fourth follow prompt", attachments: [] },
      });
      const { rerender } = render(
        <Timeline
          threadId="thread-follow"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });

      // At the true bottom, an appended turn follows through the virtualizer.
      timeline.scrollTop = 700;
      fireEvent.scroll(timeline);
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-follow"
          scrollToBottomRequest={0}
          turns={[...turns, appended]}
        />,
      );
      expect(
        calls.length,
        "followOnAppend moved the viewport through the virtualizer",
      ).toBeGreaterThan(0);
      expect(timeline.scrollTop).toBe(700);

      // After the reader moves up, a later append leaves them where they are.
      timeline.scrollTop = 300;
      fireEvent.scroll(timeline);
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-follow"
          scrollToBottomRequest={0}
          turns={[...turns, appended, appendedAgain]}
        />,
      );
      expect(timeline.scrollTop).toBe(300);
      expect(calls.length, "an append cannot drag a reader who moved up").toBe(
        0,
      );
    } finally {
      restore();
    }
  });

  it("resumes following once the reader returns to the bottom", () => {
    const { calls, restore } = stubScrollTo();
    try {
      const turns = [
        turnFixture({
          turn_id: "resume-1",
          user_message: { text: "first resume prompt", attachments: [] },
        }),
        turnFixture({
          turn_id: "resume-2",
          ordinal: 2,
          created_at: 2,
          user_message: { text: "second resume prompt", attachments: [] },
        }),
      ];
      const appended = turnFixture({
        turn_id: "resume-3",
        ordinal: 3,
        created_at: 3,
        user_message: { text: "third resume prompt", attachments: [] },
      });
      const resumed = turnFixture({
        turn_id: "resume-4",
        ordinal: 4,
        created_at: 4,
        user_message: { text: "fourth resume prompt", attachments: [] },
      });
      const { rerender } = render(
        <Timeline
          threadId="thread-resume"
          scrollToBottomRequest={0}
          turns={turns}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });

      // The reader is at the bottom, then leaves it: the next append must not
      // drag them back down.
      timeline.scrollTop = 700;
      fireEvent.scroll(timeline);
      timeline.scrollTop = 300;
      fireEvent.scroll(timeline);
      calls.length = 0;
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1200,
      });
      rerender(
        <Timeline
          threadId="thread-resume"
          scrollToBottomRequest={0}
          turns={[...turns, appended]}
        />,
      );
      expect(
        timeline.scrollTop,
        "a scrolled-up reader keeps their position",
      ).toBe(300);
      expect(calls.length, "the paused append writes no scroll").toBe(0);

      // Returning to the bottom resumes following, so the next append lands on
      // the newest row again.
      timeline.scrollTop = 900;
      fireEvent.scroll(timeline);
      calls.length = 0;
      rerender(
        <Timeline
          threadId="thread-resume"
          scrollToBottomRequest={0}
          turns={[...turns, appended, resumed]}
        />,
      );
      expect(
        calls.length,
        "reaching the bottom resumes followOnAppend",
      ).toBeGreaterThan(0);
      expect(timeline.scrollTop, "following lands on the newest row").toBe(900);
    } finally {
      restore();
    }
  });

  it("keeps the top of a barely scrollable conversation in place", () => {
    const turns = [
      turnFixture({
        turn_id: "barely-1",
        user_message: { text: "first barely prompt", attachments: [] },
      }),
    ];
    const { rerender } = render(
      <Timeline
        threadId="thread-barely"
        scrollToBottomRequest={0}
        turns={turns}
      />,
    );
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    Object.defineProperty(timeline, "scrollHeight", {
      configurable: true,
      value: 400,
    });
    Object.defineProperty(timeline, "clientHeight", {
      configurable: true,
      value: 300,
    });

    // Only 100px of content sits below the top, inside the old 120px band.
    timeline.scrollTop = 0;
    fireEvent.scroll(timeline);
    rerender(
      <Timeline
        threadId="thread-barely"
        scrollToBottomRequest={0}
        turns={turns}
      />,
    );
    expect(timeline.scrollTop).toBe(0);
  });

  it("an accepted send reveals the newest row of the thread", async () => {
    const user = userEvent.setup();
    const { restore } = stubScrollTo();
    try {
      const onSubmit = vi.fn(() => Promise.resolve(true));
      render(
        <ThreadWorkspace
          thread={threadFixture()}
          turns={[
            turnFixture({
              turn_id: "send-1",
              user_message: { text: "first send prompt", attachments: [] },
            }),
          ]}
          queuedTurns={[]}
          approvals={[]}
          onComposerSubmit={onSubmit}
          onCommand={() => undefined}
          onGetBlob={async () => new Blob()}
          reviewOpen={false}
          onToggleReview={() => undefined}
        />,
      );
      const timeline = screen.getByTestId("virtual-timeline-scroll");
      Object.defineProperty(timeline, "scrollHeight", {
        configurable: true,
        value: 1000,
      });
      Object.defineProperty(timeline, "clientHeight", {
        configurable: true,
        value: 300,
      });
      timeline.scrollTop = 300;
      fireEvent.scroll(timeline);

      const composer = screen.getByPlaceholderText(
        "Ask anything, @ for skills and commands",
      );
      await user.type(composer, "follow up{Enter}");
      await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
      await waitFor(() => expect(timeline.scrollTop).toBe(700));
    } finally {
      restore();
    }
  });

  it("a cleaned workspace explains auto reopen and offers an explicit action", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn();
    const capable = descriptor();
    capable.capabilities.supports_workspace_reopen = true;
    render(
      <ThreadWorkspace
        thread={threadFixture()}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        workspace={workspaceFixture("worktree", "cleaned")}
        descriptor={capable}
        projectId="proj-1"
        onComposerSubmit={vi.fn()}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );
    expect(
      screen.getByText(/reopens on the next message/i),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /reopen worktree/i }));
    expect(onCommand).toHaveBeenCalledWith({
      method: "workspace_reopen",
      project_id: "proj-1",
      workspace_id: "ws-1",
    });
  });

  it("timeline collapses rolled-back turns", async () => {
    render(
      <Timeline
        turns={[
          turnFixture({
            turn_id: "old",
            user_message: { text: "rolled prompt", attachments: [] },
          }),
          turnFixture({
            turn_id: "rolled",
            ordinal: 2,
            rolled_back_at: 5,
            user_message: { text: "hidden prompt", attachments: [] },
          }),
        ]}
      />,
    );
    expect(await screen.findByText("rolled prompt")).toBeInTheDocument();
    expect(screen.queryByText("hidden prompt")).not.toBeInTheDocument();
    expect(screen.getByText(/rolled back/i)).toBeInTheDocument();
  });

  it("keeps the queue bar visible for an idle unheld thread with queued turns", () => {
    const queued = turnFixture({
      turn_id: "q-idle",
      status: "queued",
      queue_position: 1,
      user_message: { text: "stranded queued prompt", attachments: [] },
    });
    const { rerender } = render(
      <ThreadWorkspace
        thread={threadFixture({ status: "idle", queue_held: false })}
        turns={[]}
        queuedTurns={[queued]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={vi.fn()}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );
    const queue = screen.getByRole("region", { name: "Queued turns" });
    expect(
      within(queue).getByText("stranded queued prompt"),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Resume queue" }),
    ).not.toBeInTheDocument();

    // A held queue keeps both the visible rows and its resume action.
    rerender(
      <ThreadWorkspace
        thread={threadFixture({ status: "idle", queue_held: true })}
        turns={[]}
        queuedTurns={[queued]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={vi.fn()}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );
    expect(
      screen.getByRole("region", { name: "Queued turns" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Resume queue" }),
    ).toBeInTheDocument();
  });

  it("persists and restores full composer input across remounts", async () => {
    const user = userEvent.setup();
    const richDescriptor = descriptor();
    richDescriptor.available_providers = [
      {
        provider_id: "codex",
        display_name: "Codex",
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
          supports_agent_extensions: true,
          supports_subagent_events: false,
          supports_subagent_steer: false,
          supports_subagent_cancel: false,
          supports_child_approval: false,
          supports_session_fork: false,
          permission_modes: ["supervised", "full_access"],
        },
        models: [
          {
            model_id: "codex-model-1",
            display_name: "Codex Model",
            reasoning_efforts: ["low", "high"],
            default_reasoning_effort: "low",
          },
        ],
      },
    ];
    const extension = {
      kind: "command" as const,
      name: "review",
      description: "Review code.",
      source: "project" as const,
      invocation: "/prompts:review",
    };
    const attachment = attachmentFixture("att-draft");
    const onUploadAttachment = vi.fn(async (_file: File) => attachment);
    const renderWorkspace = () =>
      render(
        <ThreadWorkspace
          thread={threadFixture({ status: "idle", queue_held: false })}
          turns={[]}
          queuedTurns={[]}
          approvals={[]}
          descriptor={richDescriptor}
          onUploadAttachment={onUploadAttachment}
          onGetAttachment={async () => new Blob(["body"])}
          onLoadAgentExtensions={async () => ({
            supported: true,
            extensions: [extension],
          })}
          onComposerSubmit={vi.fn()}
          onCommand={vi.fn()}
          onGetBlob={async () => new Blob()}
          reviewOpen={false}
          onToggleReview={() => undefined}
        />,
      );

    const first = renderWorkspace();
    const composer = screen.getByLabelText("Message");
    await user.type(composer, "keep this @rev");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await user.click(within(list).getByRole("option", { name: /review/i }));
    await user.upload(
      screen.getByLabelText("Attach file to message"),
      new File(["body"], "notes.txt", { type: "text/plain" }),
    );
    await user.click(screen.getByRole("button", { name: "Local Permissions" }));
    await user.click(screen.getByRole("button", { name: "Full Access" }));
    await waitFor(() => expect(screen.getByTitle("notes.txt")).toBeVisible());

    await waitFor(() =>
      expect(readThreadInput("thread-1")).toEqual(
        expect.objectContaining({
          text: expect.stringContaining("keep this"),
          attachments: [attachment],
          selectedExtensions: [extension],
          providerId: "codex",
          modelId: "codex-model-1",
          reasoningEffort: "medium",
          permissionMode: "full_access",
        }),
      ),
    );
    first.unmount();

    renderWorkspace();
    const restored = screen.getByLabelText("Message");
    await waitFor(() => expect(restored.textContent).toContain("keep this"));
    expect(screen.getByTitle("notes.txt")).toBeInTheDocument();
    expect(
      document.querySelector('[data-token="@command:review"]'),
    ).not.toBeNull();
    expect(
      screen.getByRole("button", { name: "Local Permissions" }),
    ).toHaveTextContent("Full Access");
  });

  it("round-trips seeded composer attachments, extensions and posture from storage", async () => {
    const attachment = attachmentFixture("att-seeded");
    const extension = {
      kind: "skill" as const,
      name: "bro",
      description: "Plain language.",
      source: "user" as const,
      invocation: "$bro",
    };
    writeThreadInput("thread-1", {
      text: "seeded draft @skill:bro",
      attachments: [attachment],
      selectedExtensions: [extension],
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: "high",
      permissionMode: "auto",
    });
    const richDescriptor = descriptor();
    richDescriptor.available_providers = [
      {
        provider_id: "codex",
        display_name: "Codex",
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
          supports_agent_extensions: true,
          supports_subagent_events: false,
          supports_subagent_steer: false,
          supports_subagent_cancel: false,
          supports_child_approval: false,
          supports_session_fork: false,
          permission_modes: ["supervised", "auto"],
        },
        models: [
          {
            model_id: "codex-model-1",
            display_name: "Codex Model",
            reasoning_efforts: ["low", "high"],
            default_reasoning_effort: "low",
          },
        ],
      },
    ];
    render(
      <ThreadWorkspace
        thread={threadFixture({
          status: "idle",
          queue_held: false,
          provider: "codex",
          model: "codex-model-1",
          reasoning_effort: "low",
          permission_mode: "supervised",
        })}
        turns={[
          turnFixture({
            turn_id: "prior",
            user_message: { text: "prior prompt", attachments: [] },
          }),
        ]}
        queuedTurns={[]}
        approvals={[]}
        descriptor={richDescriptor}
        onGetAttachment={async () => new Blob(["body"])}
        onComposerSubmit={vi.fn()}
        onCommand={vi.fn()}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );
    const restored = screen.getByLabelText("Message");
    await waitFor(() => expect(restored.textContent).toContain("seeded draft"));
    expect(screen.getByTitle("notes.txt")).toBeInTheDocument();
    expect(document.querySelector('[data-token="@skill:bro"]')).not.toBeNull();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Models" })).toHaveTextContent(
        "High",
      ),
    );
    expect(
      screen.getByRole("button", { name: "Local Permissions" }),
    ).toHaveTextContent("Auto");
  });

  it("queue bar edits, cancels, reorders, promotes and resumes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const q1 = turnFixture({
      turn_id: "q1",
      status: "queued",
      queue_position: 1,
      user_message: { text: "first queued", attachments: [] },
    });
    const q2 = turnFixture({
      turn_id: "q2",
      status: "queued",
      queue_position: 2,
      user_message: { text: "second queued", attachments: [] },
    });
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={[q1, q2]}
        onCommand={(command) => void client.submit(command)}
        onUploadAttachment={(file) => client.http.uploadAttachment(file)}
        onGetAttachment={async () => new Blob(["body"])}
      />,
    );

    expect(screen.getByText("first queued")).toBeInTheDocument();
    await user.click(screen.getAllByRole("button", { name: /edit/i })[0] ?? q1);
    const box = screen.getByRole("textbox", { name: /queued message/i });
    await user.clear(box);
    await user.type(box, "edited queued text");
    const file = new File(["body"], "notes.txt", { type: "text/plain" });
    await user.upload(screen.getByLabelText(/attach file/i), file);
    // The draft pill removes and re-adds the attachment before saving.
    await user.click(
      await screen.findByRole("button", { name: "Remove notes.txt" }),
    );
    expect(screen.queryByTitle("notes.txt")).toBeNull();
    await user.upload(screen.getByLabelText(/attach file/i), file);
    expect(await screen.findByTitle("notes.txt")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /save/i }));
    await waitFor(() =>
      expect(dispatched(client, "queued_turn_edit")[0]).toEqual(
        expect.objectContaining({
          turn_id: "q1",
          message: { text: "edited queued text", attachments: ["att-1"] },
        }),
      ),
    );

    const rowQ1 = () => {
      const row = document.querySelector<HTMLElement>(
        '[data-queue-turn-id="q1"]',
      );
      if (!row) {
        throw new Error("queued row q1 is missing");
      }
      return row;
    };
    await user.click(
      within(rowQ1()).getByRole("button", { name: /^delete$/i }),
    );
    expect(dispatched(client, "queued_turn_cancel")).toHaveLength(0);
    const deleteDialog = await screen.findByRole("dialog");
    expect(
      within(deleteDialog).getByText("Delete queued message"),
    ).toBeInTheDocument();
    expect(within(deleteDialog).getByText("first queued")).toBeInTheDocument();
    await user.click(
      within(deleteDialog).getByRole("button", { name: "Delete message" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );

    await user.click(
      within(rowQ1()).getByRole("button", { name: /move down/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "queued_turn_reorder")[0]).toEqual(
        expect.objectContaining({ ordered_turn_ids: ["q2", "q1"] }),
      ),
    );
    await user.click(
      within(rowQ1()).getByRole("button", { name: /promote to steer/i }),
    );
    await user.click(screen.getByRole("button", { name: /resume queue/i }));

    expect(dispatched(client, "queued_turn_cancel")[0]).toEqual(
      expect.objectContaining({ turn_id: "q1" }),
    );
    expect(dispatched(client, "queued_turn_reorder")[0]).toEqual(
      expect.objectContaining({ ordered_turn_ids: ["q2", "q1"] }),
    );
    expect(dispatched(client, "queued_turn_promote_to_steer")[0]).toEqual(
      expect.objectContaining({ turn_id: "q1" }),
    );
    expect(dispatched(client, "queue_resume")).toHaveLength(1);
  });

  it("user bubbles and queued rows copy their text", async () => {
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
      render(
        <>
          <Timeline
            turns={[
              turnFixture({
                user_message: { text: "copy this prompt", attachments: [] },
              }),
            ]}
            activities={[
              {
                activity_id: "act-answer",
                thread_id: "thread-1",
                turn_id: null,
                kind: "user_question",
                summary: "Answered the agent's question",
                payload: {
                  questions: [{ text: "Which environment?", answer: "prod" }],
                },
                created_at: 2,
              },
            ]}
          />
          <Queue
            thread={threadFixture()}
            queuedTurns={[
              turnFixture({
                turn_id: "q-copy",
                status: "queued",
                queue_position: 1,
                user_message: { text: "queued copy text", attachments: [] },
              }),
            ]}
            onCommand={vi.fn()}
          />
        </>,
      );

      // userEvent's setup() installs a clipboard stub once; this spy replaces it
      // so the clicks write through the observed mock.
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { writeText },
      });
      await user.click(
        screen.getByRole("button", { name: "Copy your message" }),
      );
      expect(writeText).toHaveBeenCalledWith("copy this prompt");

      await user.click(
        screen.getByRole("button", { name: "Copy queued message" }),
      );
      expect(writeText).toHaveBeenCalledWith("queued copy text");

      await user.click(
        screen.getByRole("button", { name: "Copy your answer" }),
      );
      expect(writeText).toHaveBeenCalledWith("prod");
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("user and agent messages reveal a clock beside an icon-only copy action", () => {
    const at = Date.UTC(2026, 0, 2, 9, 5);
    render(
      <Timeline
        turns={[
          turnFixture({
            user_message: { text: "prompt with a clock", attachments: [] },
            assistant_message: "answer with a clock",
            created_at: at,
            started_at: at,
            finished_at: at + 60_000,
          }),
        ]}
      />,
    );

    const userArticle = screen
      .getByText("prompt with a clock")
      .closest("article");
    const assistantArticle = screen
      .getByText("answer with a clock")
      .closest("article");
    expect(userArticle, "user article").not.toBeNull();
    expect(assistantArticle, "assistant article").not.toBeNull();

    const userCopy = within(userArticle as HTMLElement).getByRole("button", {
      name: "Copy your message",
    });
    const assistantCopy = within(assistantArticle as HTMLElement).getByRole(
      "button",
      { name: "Copy message" },
    );
    // Both bubbles use the same icon-only control, so neither spends its row
    // on a visible "Copy" label.
    expect(userCopy.textContent).toBe("");
    expect(assistantCopy.textContent).toBe("");

    const userTime = within(userArticle as HTMLElement).getByText(
      /^\d{2}:\d{2}$/,
    );
    const assistantTime = within(assistantArticle as HTMLElement).getByText(
      /^\d{2}:\d{2}$/,
    );
    expect(userTime.tagName).toBe("TIME");
    expect(assistantTime.tagName).toBe("TIME");
  });

  it("attachment chips render a compact type pill without preview or download controls", async () => {
    const user = userEvent.setup();
    const getBlob = vi.fn(async () => new Blob(["preview body"]));
    const onOpenAttachment = vi.fn();
    const attachment = attachmentFixture();
    render(
      <Chip
        attachment={attachment}
        getBlob={getBlob}
        onOpenAttachment={onOpenAttachment}
        onRemove={vi.fn()}
      />,
    );

    const pill = screen.getByTitle("notes.txt");
    expect(pill).toHaveTextContent("TXT");
    expect(pill).toHaveTextContent("notes.txt");
    expect(
      screen.queryByRole("button", { name: /preview/i }),
    ).not.toBeInTheDocument();
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
    expect(getBlob).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Open notes.txt" }));
    expect(onOpenAttachment).toHaveBeenCalledWith(attachment);
  });

  it("context references render as braid-ctx links in user messages", async () => {
    render(
      <MessageBubble
        author="user"
        text="See [Design doc](braid-ctx://v1/ctx-1) for details"
      />,
    );
    const link = await screen.findByRole("link", { name: "Design doc" });
    expect(link.getAttribute("href")).toBe("braid-ctx://v1/ctx-1");
  });

  it("diff tab shows every changed file without paging controls", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.getDiff.mockResolvedValue({
      files: [
        { path: "src/a.ts", additions: 2, deletions: 1 },
        { path: "src/b.ts", additions: 3, deletions: 0 },
      ],
      patches: [
        { path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" },
        { path: "src/b.ts", patch: "@@ -1 +1 @@\n-old-b\n+new-b" },
      ],
      next_cursor: null,
      has_more: false,
      total_files: 2,
      total_additions: 5,
      total_deletions: 1,
    });
    renderDrawer(client);

    expect(await screen.findByText("new-a")).toBeInTheDocument();
    expect(await screen.findByText("new-b")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /next page/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /previous page/i }),
    ).not.toBeInTheDocument();
    expect(screen.getAllByText("2 files").length).toBeGreaterThan(0);
    expect(client.http.getDiff).toHaveBeenCalledTimes(1);
    expect(client.http.getDiff.mock.calls[0]?.[1]).not.toHaveProperty("cursor");

    await user.click(screen.getByRole("button", { name: /split/i }));
    expect(preferences().diff).toEqual(
      expect.objectContaining({ view: "split" }),
    );

    const before = client.http.getDiff.mock.calls.length;
    act(() => {
      client.emit({
        seq: 2,
        stream_id: HOST,
        event: { type: "workspace_files_changed", workspace_id: "ws-1" },
      });
    });
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.length).toBeGreaterThan(before),
    );
    expect(screen.getByText(/the diff was refreshed/i)).toBeInTheDocument();
  });

  it("refreshes the diff list when a workspace rename changes its checkout", async () => {
    const client = createFakeClient();
    client.http.getDiff.mockResolvedValueOnce(diffPage()).mockResolvedValue({
      ...diffPage(),
      files: [
        { path: "src/a.ts", additions: 2, deletions: 1 },
        { path: "src/b.ts", additions: 3, deletions: 0 },
      ],
      patches: [
        { path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" },
        { path: "src/b.ts", patch: "@@ -1 +1 @@\n-old-b\n+new-b" },
      ],
      total_files: 2,
      total_additions: 5,
      total_deletions: 1,
    });
    renderDrawer(client);

    expect(await screen.findByText("new-a")).toBeInTheDocument();
    const before = client.http.getDiff.mock.calls.length;
    act(() => {
      client.emit({
        seq: 3,
        stream_id: HOST,
        event: {
          type: "workspace_updated",
          workspace: {
            ...workspaceFixture(),
            branch_name: "fix/sidebar-sync",
            worktree_path: "/worktrees/braid/fix-sidebar-sync",
            updated_at: 2,
          },
        },
      });
    });
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.length).toBeGreaterThan(before),
    );
    expect(await screen.findByText("new-b")).toBeInTheDocument();
  });

  it("coalesces a burst of workspace file changes into one diff refresh", async () => {
    const client = createFakeClient();
    client.http.getDiff.mockResolvedValue({
      files: [{ path: "src/a.ts", additions: 1, deletions: 1 }],
      patches: [{ path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" }],
      next_cursor: null,
      has_more: false,
      total_files: 1,
    });
    renderHarness(client, { tab: "diff" });

    expect(await screen.findByText("new-a")).toBeInTheDocument();
    const before = client.http.getDiff.mock.calls.length;
    for (let index = 0; index < 40; index += 1) {
      act(() => {
        client.emit({
          seq: 2,
          stream_id: HOST,
          event: { type: "workspace_files_changed", workspace_id: "ws-1" },
        });
      });
    }
    expect(client.http.getDiff).toHaveBeenCalledTimes(before);
    await waitFor(
      () => expect(client.http.getDiff).toHaveBeenCalledTimes(before + 1),
      { timeout: 2_000 },
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("retries a rate-limited diff read instead of reporting an error", async () => {
    const client = createFakeClient();
    const page: PaginatedDiffResponse = {
      files: [{ path: "src/a.ts", additions: 1, deletions: 1 }],
      patches: [{ path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" }],
      next_cursor: null,
      has_more: false,
      total_files: 1,
    };
    client.http.getDiff
      .mockResolvedValueOnce(page)
      .mockRejectedValueOnce(
        new HttpError(429, {
          code: "rate_limited",
          message: "too many requests to diff; retry shortly",
          detail: null,
        }),
      )
      .mockResolvedValue(page);
    renderHarness(client, { tab: "diff" });

    expect(await screen.findByText("new-a")).toBeInTheDocument();
    act(() => {
      client.emit({
        seq: 2,
        stream_id: HOST,
        event: { type: "workspace_files_changed", workspace_id: "ws-1" },
      });
    });
    await waitFor(() => expect(client.http.getDiff).toHaveBeenCalledTimes(3), {
      timeout: 3_000,
    });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("an older paged host is followed and merged in order", async () => {
    const client = createFakeClient();
    client.http.getDiff.mockImplementation(
      async (_projectId: string, params?: { cursor?: string }) =>
        legacyDiffPage(params?.cursor ?? null),
    );
    renderDrawer(client);

    expect(await screen.findByText("new-a")).toBeInTheDocument();
    expect(await screen.findByText("new-b")).toBeInTheDocument();
    expect(client.http.getDiff).toHaveBeenCalledTimes(2);
    expect(client.http.getDiff.mock.calls[1]?.[1]).toEqual(
      expect.objectContaining({ cursor: "1" }),
    );
    const rail = screen.getByRole("complementary", {
      name: "Agent Edit Files",
    });
    expect(
      within(rail)
        .getAllByRole("button")
        .map((row) => row.getAttribute("data-rail-file")),
    ).toEqual(["src/a.ts", "src/b.ts"]);
  });

  it("diff controls and rollback guards keep conversation-only available", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const { rerender } = renderDrawer(client);

    expect(
      screen.getByRole("button", { name: /^merge$/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /^clean$/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /^restore$/i }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^undo$/i })).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: /conversation.only/i }),
    );
    await user.click(screen.getByRole("button", { name: /^undo$/i }));
    expect(dispatched(client, "checkpoint_restore")[0]).toEqual(
      expect.objectContaining({ restore_mode: "conversation_only" }),
    );
    expect(dispatched(client, "checkpoint_undo_restore")).toHaveLength(1);

    rerender(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          threadId="thread-1"
          workspace={workspaceFixture("main", "active")}
          tab="diff"
        />
      </AppProviders>,
    );
    expect(
      screen.getByRole("button", { name: /restore files/i }),
    ).toBeDisabled();
    expect(
      screen.queryByText(
        /file restore.*not available|restoring files.*disabled/i,
      ),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: /conversation.only/i }),
    ).toBeEnabled();

    rerender(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          threadId="thread-1"
          workspace={workspaceFixture("worktree", "cleaned")}
          tab="diff"
          checkpointId="cp-1"
        />
      </AppProviders>,
    );
    expect(
      screen.getByText(/read.only|cleaned workspace/i),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(client.http.getDiff).toHaveBeenCalledWith(
        "proj-1",
        expect.objectContaining({ checkpoint_id: "cp-1" }),
      ),
    );
    expect(await screen.findByText(/new-a/)).toBeInTheDocument();
  });

  it("reopen is capability-gated and dispatches the exact command payload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const cleaned = workspaceFixture("worktree", "cleaned");
    const withoutCapability = renderDrawer(client, { workspace: cleaned });
    expect(screen.getByRole("button", { name: /^reopen$/i })).toBeDisabled();
    withoutCapability.unmount();

    const capable = descriptor();
    capable.capabilities.supports_workspace_reopen = true;
    client.store.setHostDescriptor(HOST, capable);
    renderDrawer(client, { workspace: cleaned });
    await user.click(screen.getByRole("button", { name: /^reopen$/i }));
    expect(dispatched(client, "workspace_reopen")).toEqual([
      {
        method: "workspace_reopen",
        project_id: "proj-1",
        workspace_id: "ws-1",
      },
    ]);
  });

  it("diff and worktree controls dispatch the exact command payloads", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    let cleanAttempts = 0;
    const onCommand = vi.fn(async (command: AnyRecord) => {
      if (command.method === "workspace_clean") {
        cleanAttempts += 1;
        if (cleanAttempts === 2) {
          return {
            ok: false,
            error: {
              code: "DirtyWorktree",
              message: "worktree has local changes",
            },
          };
        }
      }
      return client.submit(command);
    });
    renderDrawer(client, {
      workspace: { ...workspaceFixture(), base_branch: "main" },
      onCommand,
    });

    // Merge and Clean dispatch immediately; there is no generic Confirm step.
    await user.click(screen.getByRole("button", { name: /^merge$/i }));
    expect(dispatched(client, "workspace_merge")).toEqual([
      {
        method: "workspace_merge",
        project_id: "proj-1",
        workspace_id: "ws-1",
        merge_target_branch: "main",
      },
    ]);
    await user.click(screen.getByRole("button", { name: /^finish$/i }));
    expect(dispatched(client, "workspace_finish")).toEqual([
      {
        method: "workspace_finish",
        project_id: "proj-1",
        workspace_id: "ws-1",
      },
    ]);
    await user.click(screen.getByRole("button", { name: /^clean$/i }));
    expect(dispatched(client, "workspace_clean")).toEqual([
      {
        method: "workspace_clean",
        project_id: "proj-1",
        workspace_id: "ws-1",
        force: false,
      },
    ]);
    await user.click(screen.getByRole("button", { name: /^restore$/i }));
    expect(dispatched(client, "checkpoint_restore")).toEqual([
      {
        method: "checkpoint_restore",
        thread_id: "thread-1",
        target_turn_id: expect.any(String),
        restore_mode: "files_and_conversation",
        checkpoint_id: null,
        confirm_skipped_files: false,
      },
    ]);

    // Only a DirtyWorktree response opens a dialog; force:true follows its confirmation.
    await user.click(screen.getByRole("button", { name: /^clean$/i }));
    const dialog = await screen.findByRole("dialog");
    await user.click(
      within(dialog).getByRole("button", { name: /force clean/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "workspace_clean")).toEqual([
        {
          method: "workspace_clean",
          project_id: "proj-1",
          workspace_id: "ws-1",
          force: false,
        },
        {
          method: "workspace_clean",
          project_id: "proj-1",
          workspace_id: "ws-1",
          force: true,
        },
      ]),
    );
  });

  it("quick actions HTTP client targets the workspace-scoped endpoint", async () => {
    const fetchImpl = vi.fn(
      async (_url: string) =>
        new Response(JSON.stringify(quickActions()), { status: 200 }),
    );
    const http = new HttpClient({ baseUrl: "http://127.0.0.1:1", fetchImpl });
    await http.listQuickActions("proj-1", "ws-1");
    expect(fetchImpl.mock.calls[0]?.[0]).toBe(
      "http://127.0.0.1:1/api/projects/proj-1/quick-actions?workspace_id=ws-1",
    );
  });

  it("virtual timeline renders warning activities and excludes queued turns", async () => {
    const activities: Activity[] = [
      {
        activity_id: "act-skip",
        thread_id: "thread-1",
        turn_id: "turn-1",
        kind: "checkpoint_skipped_files_warning",
        summary: "skipped paths retained",
        payload: {},
        created_at: 2,
      },
      {
        activity_id: "act-system",
        thread_id: "thread-1",
        turn_id: "turn-1",
        kind: "system",
        summary: "system notice",
        payload: {},
        created_at: 3,
      },
    ];
    render(
      <Timeline
        turns={[
          turnFixture({
            turn_id: "kept",
            user_message: { text: "kept prompt", attachments: [] },
          }),
          turnFixture({
            turn_id: "q1",
            status: "queued",
            queue_position: 1,
            user_message: { text: "queued prompt", attachments: [] },
          }),
        ]}
        activities={activities}
        workspace={workspaceFixture()}
      />,
    );

    expect(await screen.findByText("kept prompt")).toBeInTheDocument();
    expect(screen.queryByText("queued prompt")).not.toBeInTheDocument();
    expect(screen.getByText("skipped paths retained")).toBeInTheDocument();
    expect(screen.getByText("system notice")).toBeInTheDocument();
  });

  it("the timeline exposes no checkpoint restore action even with a recorded checkpoint", async () => {
    render(
      <Timeline
        turns={[
          turnFixture({
            status: "completed",
            checkpoint_id: "cp-1",
            user_message: { text: "terminal prompt", attachments: [] },
          }),
        ]}
        workspace={workspaceFixture("worktree", "active")}
      />,
    );
    expect(await screen.findByText("terminal prompt")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /restore checkpoint/i }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", {
        name: /restore conversation to this turn/i,
      }),
    ).toBeNull();
    expect(document.querySelector("[data-turn-actions]")).toBeNull();
  });

  it("file restore requires an exclusive active worktree", async () => {
    const client = createFakeClient();
    const mounted = renderDrawer(client, {
      workspace: workspaceFixture("worktree", "active"),
      workspaceExclusive: true,
    });
    expect(
      await screen.findByRole("button", { name: /^restore$/i }),
    ).toBeEnabled();

    mounted.rerender(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          threadId="thread-1"
          workspace={workspaceFixture("worktree", "active")}
          tab="diff"
          workspaceExclusive={false}
        />
      </AppProviders>,
    );
    expect(
      screen.getByRole("button", { name: /restore files/i }),
    ).toBeDisabled();
    expect(
      screen.queryByText(/file restore needs|file restore is not available/i),
    ).toBeNull();
  });

  it("names the interrupt effect when the provider cannot steer into the running turn", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const queued = turnFixture({
      turn_id: "q1",
      status: "queued",
      queue_position: 1,
      user_message: { text: "queued behind turn", attachments: [] },
    });
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={[queued]}
        onCommand={(command) => void client.submit(command)}
        supportsActiveSteering={false}
        runningSubagents={2}
      />,
    );

    const promote = screen.getByRole("button", {
      name: /interrupt & run now/i,
    });
    expect(promote).toHaveAttribute(
      "title",
      expect.stringMatching(/stops the current turn and 2 running subagents/i),
    );
    expect(
      screen.queryByRole("button", { name: /promote to steer/i }),
    ).toBeNull();
    await user.click(promote);
    expect(dispatched(client, "queued_turn_promote_to_steer")[0]).toEqual(
      expect.objectContaining({ turn_id: "q1" }),
    );
  });

  it("interrupt-and-run copy mentions only the current turn when no subagent runs", () => {
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={[
          turnFixture({
            turn_id: "q1",
            status: "queued",
            queue_position: 1,
            user_message: { text: "queued behind turn", attachments: [] },
          }),
        ]}
        onCommand={() => {}}
        supportsActiveSteering={false}
        runningSubagents={0}
      />,
    );

    const promote = screen.getByRole("button", {
      name: /interrupt & run now/i,
    });
    expect(promote).toHaveAttribute(
      "title",
      "Interrupt & run now: stops the current turn",
    );
  });

  it("every queued turn offers promote to steer, including later positions", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const queued = [1, 2, 3].map((position) =>
      turnFixture({
        turn_id: `q${position}`,
        status: "queued",
        queue_position: position,
        user_message: { text: `queued ${position}`, attachments: [] },
      }),
    );
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={queued}
        onCommand={(command) => void client.submit(command)}
      />,
    );

    const promote = screen.getAllByRole("button", {
      name: /promote to steer/i,
    });
    expect(promote).toHaveLength(3);
    await user.click(promote[2] ?? queued[0]);
    expect(dispatched(client, "queued_turn_promote_to_steer")[0]).toEqual(
      expect.objectContaining({ turn_id: "q3" }),
    );
  });

  it("drag reorder submits the reordered queue ids", async () => {
    const client = createFakeClient();
    const queued = [1, 2, 3].map((position) =>
      turnFixture({
        turn_id: `q${position}`,
        status: "queued",
        queue_position: position,
        user_message: { text: `drag ${position}`, attachments: [] },
      }),
    );
    render(
      <Queue
        thread={threadFixture()}
        queuedTurns={queued}
        onCommand={(command) => void client.submit(command)}
      />,
    );

    const items = screen.getAllByRole("listitem");
    expect(items[0]).not.toHaveAttribute("draggable");
    const dataTransfer = {
      getData: () => "q3",
      setData: vi.fn(),
      clearData: vi.fn(),
      effectAllowed: "move",
      dropEffect: "move",
      types: ["text/plain"],
      files: [],
      items: [],
    } as unknown as DataTransfer;
    const handle = items[2]?.querySelector('[title="Drag to reorder"]');
    if (!handle) {
      throw new Error("the drag handle is missing");
    }
    fireEvent.dragStart(handle, { dataTransfer });
    fireEvent.dragOver(items[0], { dataTransfer });
    fireEvent.drop(items[0], { dataTransfer });

    await waitFor(() =>
      expect(dispatched(client, "queued_turn_reorder")[0]).toEqual(
        expect.objectContaining({ ordered_turn_ids: ["q3", "q1", "q2"] }),
      ),
    );
  });

  it("queue delete waits for the confirmation dialog and Cancel or Escape sends nothing", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const queued = [1, 2].map((position) =>
      turnFixture({
        turn_id: `q${position}`,
        status: "queued",
        queue_position: position,
        user_message: { text: `delete ${position}`, attachments: [] },
      }),
    );
    render(
      <Queue
        thread={threadFixture()}
        queuedTurns={queued}
        onCommand={onCommand}
      />,
    );

    const rowQ1 = () => {
      const row = document.querySelector<HTMLElement>(
        '[data-queue-turn-id="q1"]',
      );
      if (!row) {
        throw new Error("queued row q1 is missing");
      }
      return row;
    };
    await user.click(
      within(rowQ1()).getByRole("button", { name: /^delete$/i }),
    );
    const dialog = await screen.findByRole("dialog");
    expect(
      within(dialog).getByText("Delete queued message"),
    ).toBeInTheDocument();
    expect(within(dialog).getByText("delete 1")).toBeInTheDocument();
    expect(onCommand).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    expect(screen.getByText("delete 1")).toBeInTheDocument();
    expect(onCommand).not.toHaveBeenCalled();

    await user.click(
      within(rowQ1()).getByRole("button", { name: /^delete$/i }),
    );
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    expect(screen.getByText("delete 1")).toBeInTheDocument();
    expect(onCommand).not.toHaveBeenCalled();

    await user.click(
      within(rowQ1()).getByRole("button", { name: /^delete$/i }),
    );
    const confirmDialog = await screen.findByRole("dialog");
    await user.click(
      within(confirmDialog).getByRole("button", { name: "Delete message" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "queued_turn_cancel",
        thread_id: "thread-1",
        turn_id: "q1",
      }),
    );
    expect(onCommand).toHaveBeenCalledTimes(1);
  });

  it("Alt+Arrow reorders the focused queued row and keeps focus on it", async () => {
    const onCommand = vi.fn(async () => ({ ok: true }));
    const queued = [1, 2, 3].map((position) =>
      turnFixture({
        turn_id: `q${position}`,
        status: "queued",
        queue_position: position,
        user_message: { text: `keyboard ${position}`, attachments: [] },
      }),
    );
    render(
      <Queue
        thread={threadFixture()}
        queuedTurns={queued}
        onCommand={onCommand}
      />,
    );

    const rowIds = () =>
      Array.from(
        document.querySelectorAll<HTMLElement>("[data-queue-turn-id]"),
      ).map((row) => row.dataset.queueTurnId);
    const rows = screen.getAllByRole("listitem");
    const q3 = rows[2];
    if (!q3) {
      throw new Error("the third queued row is missing");
    }
    q3.focus();
    expect(document.activeElement).toBe(q3);

    fireEvent.keyDown(q3, { key: "ArrowUp", altKey: true });

    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "queued_turn_reorder",
        thread_id: "thread-1",
        ordered_turn_ids: ["q1", "q3", "q2"],
      }),
    );
    await waitFor(() => expect(rowIds()).toEqual(["q1", "q3", "q2"]));
    await waitFor(() =>
      expect(
        (document.activeElement as HTMLElement | null)?.dataset.queueTurnId,
      ).toBe("q3"),
    );
  });

  it("reorder applies optimistically and reports saving then saved", async () => {
    const user = userEvent.setup();
    let resolveReorder: ((value: unknown) => void) | undefined;
    const onCommand = vi.fn(
      () =>
        new Promise<unknown>((resolve) => {
          resolveReorder = resolve;
        }),
    );
    const queued = ["alpha", "bravo", "charlie"].map((text, index) =>
      turnFixture({
        turn_id: `q${index + 1}`,
        status: "queued",
        queue_position: index + 1,
        user_message: { text, attachments: [] },
      }),
    );
    render(
      <Queue
        thread={threadFixture()}
        queuedTurns={queued}
        onCommand={onCommand}
      />,
    );

    const rowIds = () =>
      Array.from(
        document.querySelectorAll<HTMLElement>("[data-queue-turn-id]"),
      ).map((row) => row.dataset.queueTurnId);
    const rows = screen.getAllByRole("listitem");
    await user.click(
      within(rows[0] as HTMLElement).getByRole("button", {
        name: "Move down",
      }),
    );

    expect(rowIds()).toEqual(["q2", "q1", "q3"]);
    expect(
      screen.getByRole("region", { name: "Queued turns" }),
    ).toHaveAttribute("aria-busy", "true");
    expect(screen.getByRole("status")).toHaveTextContent("Saving order…");
    expect(screen.getByRole("list")).toHaveClass("opacity-60");
    for (const button of screen.getAllByRole("button", {
      name: /^Move (up|down)$/,
    })) {
      expect(button).toBeDisabled();
    }

    await act(async () => {
      resolveReorder?.({ ok: true });
    });
    await waitFor(() =>
      expect(screen.getByRole("status")).toHaveTextContent("Order saved"),
    );
    expect(
      screen.getByRole("region", { name: "Queued turns" }),
    ).toHaveAttribute("aria-busy", "false");
    expect(rowIds()).toEqual(["q2", "q1", "q3"]);
  });

  it("failed reorder rolls back to host order and Retry resubmits the attempt", async () => {
    const user = userEvent.setup();
    const onCommand = vi
      .fn()
      .mockResolvedValueOnce({
        ok: false,
        error: { code: "invalid_state", message: "reorder rejected" },
      })
      .mockResolvedValue({ ok: true });
    const queued = ["alpha", "bravo", "charlie"].map((text, index) =>
      turnFixture({
        turn_id: `q${index + 1}`,
        status: "queued",
        queue_position: index + 1,
        user_message: { text, attachments: [] },
      }),
    );
    render(
      <Queue
        thread={threadFixture()}
        queuedTurns={queued}
        onCommand={onCommand}
      />,
    );

    const rowIds = () =>
      Array.from(
        document.querySelectorAll<HTMLElement>("[data-queue-turn-id]"),
      ).map((row) => row.dataset.queueTurnId);
    const rows = screen.getAllByRole("listitem");
    await user.click(
      within(rows[0] as HTMLElement).getByRole("button", {
        name: "Move down",
      }),
    );

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Order not saved: reorder rejected");
    expect(rowIds()).toEqual(["q1", "q2", "q3"]);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();

    await user.click(within(alert).getByRole("button", { name: "Retry" }));

    await waitFor(() =>
      expect(screen.queryByRole("alert")).not.toBeInTheDocument(),
    );
    await waitFor(() =>
      expect(
        onCommand.mock.calls.filter(
          ([command]) =>
            (command as AnyRecord).method === "queued_turn_reorder",
        ),
      ).toHaveLength(2),
    );
    expect(rowIds()).toEqual(["q2", "q1", "q3"]);
    const reorders = onCommand.mock.calls
      .map(([command]) => command as AnyRecord)
      .filter((command) => command.method === "queued_turn_reorder");
    expect(reorders[1]).toEqual({
      method: "queued_turn_reorder",
      thread_id: "thread-1",
      ordered_turn_ids: ["q2", "q1", "q3"],
    });
  });

  it("clears the optimistic order once the host confirms it alongside other queue changes", async () => {
    const user = userEvent.setup();
    let resolveReorder: ((value: unknown) => void) | undefined;
    const onCommand = vi.fn(
      () =>
        new Promise<unknown>((resolve) => {
          resolveReorder = resolve;
        }),
    );
    const makeTurn = (id: string, text: string, position: number) =>
      turnFixture({
        turn_id: id,
        status: "queued",
        queue_position: position,
        user_message: { text, attachments: [] },
      });
    const queued = [
      makeTurn("q1", "alpha", 1),
      makeTurn("q2", "bravo", 2),
      makeTurn("q3", "charlie", 3),
    ];
    const thread = threadFixture();
    const { rerender } = render(
      <Queue thread={thread} queuedTurns={queued} onCommand={onCommand} />,
    );

    const rowIds = () =>
      Array.from(
        document.querySelectorAll<HTMLElement>("[data-queue-turn-id]"),
      ).map((row) => row.dataset.queueTurnId);
    const rows = screen.getAllByRole("listitem");
    await user.click(
      within(rows[0] as HTMLElement).getByRole("button", {
        name: "Move down",
      }),
    );
    expect(rowIds()).toEqual(["q2", "q1", "q3"]);

    // The host applies the reorder and another queued turn arrives while the command is still pending.
    const q4 = makeTurn("q4", "delta", 4);
    rerender(
      <Queue
        thread={thread}
        queuedTurns={[
          queued[1] as Turn,
          queued[0] as Turn,
          queued[2] as Turn,
          q4,
        ]}
        onCommand={onCommand}
      />,
    );
    expect(rowIds()).toEqual(["q2", "q1", "q3", "q4"]);

    // Once confirmed, the display follows the host order instead of the stale optimistic permutation.
    rerender(
      <Queue
        thread={thread}
        queuedTurns={[
          queued[2] as Turn,
          queued[1] as Turn,
          queued[0] as Turn,
          q4,
        ]}
        onCommand={onCommand}
      />,
    );
    expect(rowIds()).toEqual(["q3", "q2", "q1", "q4"]);

    await act(async () => {
      resolveReorder?.({ ok: true });
    });
    await waitFor(() =>
      expect(screen.getByRole("status")).toHaveTextContent("Order saved"),
    );
  });

  it("clears a failed reorder alert when the queue shrinks below two rows", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn().mockResolvedValue({
      ok: false,
      error: { code: "invalid_state", message: "reorder rejected" },
    });
    const queued = ["alpha", "bravo", "charlie"].map((text, index) =>
      turnFixture({
        turn_id: `q${index + 1}`,
        status: "queued",
        queue_position: index + 1,
        user_message: { text, attachments: [] },
      }),
    );
    const thread = threadFixture();
    const { rerender } = render(
      <Queue thread={thread} queuedTurns={queued} onCommand={onCommand} />,
    );

    const rows = screen.getAllByRole("listitem");
    await user.click(
      within(rows[0] as HTMLElement).getByRole("button", {
        name: "Move down",
      }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Order not saved: reorder rejected",
    );

    rerender(
      <Queue
        thread={thread}
        queuedTurns={[queued[0] as Turn]}
        onCommand={onCommand}
      />,
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Retry" }),
    ).not.toBeInTheDocument();
  });

  it("uses the play icon for resume and corner-right-up for promote", () => {
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={[
          turnFixture({
            turn_id: "q1",
            status: "queued",
            queue_position: 1,
            user_message: { text: "icon row", attachments: [] },
          }),
        ]}
        onCommand={vi.fn()}
      />,
    );

    expect(
      screen
        .getByRole("button", { name: "Resume queue" })
        .querySelector(".lucide-play"),
    ).not.toBeNull();
    expect(
      screen
        .getByRole("button", { name: "Promote to steer" })
        .querySelector(".lucide-corner-right-up"),
    ).not.toBeNull();
  });

  it("attachment chip shows image thumbnails and type pills by media type", async () => {
    vi.mocked(URL.createObjectURL).mockReturnValue("blob:image-2");
    const revoke = vi.mocked(URL.revokeObjectURL);
    const getBlob = vi.fn(
      async () => new Blob(["preview body"], { type: "text/plain" }),
    );

    const image = render(
      <Chip
        attachment={{
          ...attachmentFixture("att-img"),
          name: "shot.png",
          mime_type: "image/png",
        }}
        getBlob={getBlob}
      />,
    );
    await waitFor(() =>
      expect(screen.getByRole("img", { name: "shot.png" })).toHaveAttribute(
        "src",
        "blob:image-2",
      ),
    );
    image.unmount();
    expect(revoke).toHaveBeenCalledWith("blob:image-2");

    render(
      <Chip
        attachment={{
          ...attachmentFixture("att-bin"),
          name: "blob.bin",
          mime_type: "application/octet-stream",
        }}
        getBlob={getBlob}
      />,
    );
    const pill = screen.getByTitle("blob.bin");
    expect(pill).toHaveTextContent("BIN");
    expect(pill).toHaveTextContent("blob.bin");
    expect(
      screen.queryByRole("button", { name: /preview/i }),
    ).not.toBeInTheDocument();
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
  });

  it("attachment upload gates on capabilities and the byte ceiling", async () => {
    const user = userEvent.setup();
    const onUpload = vi.fn(async () => attachmentFixture());
    const base = {
      thread: threadFixture(),
      running: false,
      onSubmit: () => {},
      onUploadAttachment: onUpload,
    };
    const withoutAttachments = descriptor();
    withoutAttachments.capabilities.supports_attachments = false;
    const unsupported = render(
      <ComposerWithContext {...base} descriptor={withoutAttachments} />,
    );
    expect(screen.queryByLabelText(/attach file/i)).toBeNull();
    unsupported.unmount();

    const limited = descriptor();
    limited.capabilities.max_attachment_bytes = 4;
    render(<ComposerWithContext {...base} descriptor={limited} />);
    await user.upload(
      screen.getByLabelText(/attach file/i),
      new File(["0123456789"], "big.txt", { type: "text/plain" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /4 bytes|limit|too large/i,
    );
    expect(onUpload).not.toHaveBeenCalled();
  });

  it("composer pastes clipboard files as removable pills", async () => {
    const user = userEvent.setup();
    const onUploadAttachment = vi.fn(async (file: File) => ({
      ...attachmentFixture(file.name),
      name: file.name,
    }));
    render(
      <ComposerWithContext
        thread={threadFixture()}
        descriptor={descriptor()}
        running={false}
        onSubmit={() => {}}
        onUploadAttachment={onUploadAttachment}
      />,
    );

    const field = screen.getByRole("textbox", { name: "Message" });
    const first = new File(["one"], "one.txt", { type: "text/plain" });
    const second = new File(["two"], "two.txt", { type: "text/plain" });
    fireEvent.paste(field, {
      clipboardData: {
        items: [
          { kind: "file", getAsFile: () => first },
          { kind: "file", getAsFile: () => second },
        ],
        getData: () => "",
      },
    });

    await waitFor(() => expect(onUploadAttachment).toHaveBeenCalledTimes(2));
    expect(onUploadAttachment).toHaveBeenCalledWith(first);
    expect(onUploadAttachment).toHaveBeenCalledWith(second);
    expect(await screen.findByTitle("one.txt")).toBeInTheDocument();
    expect(screen.getByTitle("two.txt")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Remove one.txt" }));
    expect(screen.queryByTitle("one.txt")).not.toBeInTheDocument();
    expect(screen.getByTitle("two.txt")).toBeInTheDocument();
  });

  it("keeps uploading the rest of a pasted batch after one rejected file", async () => {
    const onUploadAttachment = vi
      .fn()
      .mockRejectedValueOnce(new Error("upload refused"))
      .mockResolvedValueOnce({
        ...attachmentFixture("att-two"),
        name: "two.txt",
      });
    render(
      <ComposerWithContext
        thread={threadFixture()}
        descriptor={descriptor()}
        running={false}
        onSubmit={() => {}}
        onUploadAttachment={onUploadAttachment}
      />,
    );

    const field = screen.getByRole("textbox", { name: "Message" });
    const first = new File(["one"], "one.txt", { type: "text/plain" });
    const second = new File(["two"], "two.txt", { type: "text/plain" });
    fireEvent.paste(field, {
      clipboardData: {
        items: [
          { kind: "file", getAsFile: () => first },
          { kind: "file", getAsFile: () => second },
        ],
        getData: () => "",
      },
    });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      /could not upload/i,
    );
    expect(await screen.findByTitle("two.txt")).toBeInTheDocument();
    expect(screen.queryByTitle("one.txt")).not.toBeInTheDocument();
  });

  it("standalone composer keeps the legacy host listbox path for non-App callers", async () => {
    const user = userEvent.setup();
    const onSelectHost = vi.fn();

    render(
      <ComposerWithContext
        thread={threadFixture()}
        running={false}
        onSubmit={() => {}}
        hosts={[
          { hostId: "local", displayName: "Local host" },
          { hostId: "peer", displayName: "Peer host" },
        ]}
        activeHostId="local"
        onSelectHost={onSelectHost}
      />,
    );

    const hostTrigger = screen.getByRole("button", { name: /^host$/i });
    expect(hostTrigger).toHaveAttribute("aria-haspopup", "listbox");
    await user.click(hostTrigger);
    const hostList = await screen.findByRole("listbox", { name: "Hosts" });
    expect(
      within(hostList).getAllByRole("option", { selected: true }),
    ).toHaveLength(1);
    await user.click(
      within(hostList).getByRole("option", { name: /peer host/i }),
    );
    expect(onSelectHost).toHaveBeenCalledWith("peer");
  });

  it("composer context row selects host project and branch", async () => {
    const user = userEvent.setup();
    const onSelectHost = vi.fn();
    const onSelectProject = vi.fn();
    const onStartThread = vi.fn();
    const base = {
      thread: threadFixture(),
      descriptor: descriptor(),
      running: false,
      onSubmit: () => {},
      workspace: workspaceFixture(),
    };
    const hosts = [
      { hostId: "local", displayName: "Local host" },
      { hostId: "peer", displayName: "Peer host" },
    ];
    const projects = [
      projectFixture(),
      projectFixture({ project_id: "proj-2", name: "other" }),
    ];

    const mounted = render(
      <ComposerWithContext
        {...base}
        hosts={hosts}
        activeHostId="local"
        onSelectHost={onSelectHost}
        projects={projects}
        selectedProjectId="proj-1"
        onSelectProject={onSelectProject}
        onStartThread={onStartThread}
      />,
    );

    expect(
      screen.getByRole("button", { name: /^project$/i }),
    ).toHaveTextContent("braid");
    await chooseContextOption(user, /^host$/i, /peer/i);
    expect(onSelectHost).toHaveBeenCalledWith("peer");
    await chooseContextOption(user, /^project$/i, /other/i);
    expect(onSelectProject).toHaveBeenCalledWith("proj-2");

    const branch = screen.getByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    const modes = [
      [/start new thread in project default/i, "auto"],
      [/start new thread in isolated worktree/i, "worktree"],
      [/start new thread in main checkout/i, "main"],
    ] as const;
    for (const [index, [name, mode]] of modes.entries()) {
      if (index > 0) {
        await user.keyboard("{Escape}");
        branch.focus();
        await user.keyboard("{Enter}");
      }
      await clickStartEntry(user, name);
      expect(onStartThread).toHaveBeenLastCalledWith(mode);
    }

    mounted.unmount();
    render(
      <ComposerWithContext
        {...base}
        hosts={[hosts[0]!]}
        activeHostId="local"
      />,
    );
    expect(screen.getByText("Local host")).toBeInTheDocument();
    expect(screen.queryByRole("combobox", { name: /host/i })).toBeNull();
  });

  it("marks the isolated worktree entry as the default only when the project opted in", async () => {
    const user = userEvent.setup();
    const base = {
      thread: threadFixture(),
      descriptor: descriptor(),
      running: false,
      onSubmit: () => {},
      onStartThread: () => {},
      workspace: workspaceFixture(),
    };
    const openBranchMenu = async () => {
      await user.click(screen.getByLabelText("Branch"));
      return screen.findByRole("menu", { name: "Branch actions" });
    };

    const mounted = render(
      <ComposerWithContext
        {...base}
        projects={[projectFixture({ auto_worktree: true })]}
        selectedProjectId="proj-1"
      />,
    );
    const optedIn = await openBranchMenu();
    expect(
      within(optedIn).getByRole("menuitem", {
        name: "Start new thread in isolated worktree",
      }),
    ).toHaveAttribute("aria-current", "true");
    expect(
      within(optedIn).getByRole("menuitem", {
        name: "Start new thread in project default",
      }),
    ).not.toHaveAttribute("aria-current");

    mounted.unmount();
    render(
      <ComposerWithContext
        {...base}
        projects={[projectFixture({ auto_worktree: false })]}
        selectedProjectId="proj-1"
      />,
    );
    const optedOut = await openBranchMenu();
    expect(
      within(optedOut).getByRole("menuitem", {
        name: "Start new thread in isolated worktree",
      }),
    ).not.toHaveAttribute("aria-current");
  });

  it("composer sends on Enter and inserts a newline on Shift+Enter", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    render(
      <ComposerWithContext
        thread={threadFixture()}
        running={false}
        onSubmit={onSubmit}
      />,
    );
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ for skills and commands",
    );
    await user.type(composer, "first line{Shift>}{Enter}{/Shift}second line");
    expect(composer.textContent).toBe("first line\nsecond line");
    expect(onSubmit).not.toHaveBeenCalled();
    await user.type(composer, "{Enter}");
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "first line\nsecond line" }),
    );
  });

  it("composer blocks submission on an archived workspace", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    render(
      <ComposerWithContext
        thread={threadFixture()}
        running={false}
        onSubmit={onSubmit}
        workspace={workspaceFixture("worktree", "archived")}
      />,
    );
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ for skills and commands",
    );
    fireEvent.keyDown(composer, { key: "Enter" });
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("composer lets a cleaned workspace send, because the host reopens it", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    render(
      <ComposerWithContext
        thread={threadFixture()}
        running={false}
        onSubmit={onSubmit}
        workspace={workspaceFixture("worktree", "cleaned")}
      />,
    );
    expect(screen.getByRole("button", { name: "Send" })).toBeEnabled();
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ for skills and commands",
    );
    await user.type(composer, "continue after finish{Enter}");
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "continue after finish" }),
    );
  });

  it("keeps a cleaned workspace read-only when the host cannot reopen it", () => {
    render(
      <ComposerWithContext
        thread={threadFixture()}
        descriptor={descriptor()}
        running={false}
        onSubmit={vi.fn()}
        workspace={workspaceFixture("worktree", "cleaned")}
      />,
    );
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
  });

  it("AC-005/AC-007: standalone Composer keeps context bar and uses not-allowed (not pointer-events-none) attach label when read-only", async () => {
    const mounted = render(
      <ComposerWithContext
        thread={threadFixture()}
        descriptor={descriptor()}
        running={false}
        onSubmit={vi.fn()}
        onUploadAttachment={vi.fn(async () => attachmentFixture())}
        workspace={workspaceFixture("worktree", "active")}
        hosts={[{ hostId: "local-host", displayName: "Local host" }]}
        activeHostId="local-host"
        projects={[projectFixture()]}
        selectedProjectId="proj-1"
      />,
    );

    // Standalone Composer (no hideContextBar) keeps the top context controls.
    // Host is non-interactive with one host (rendered as text, not aria-label).
    expect(screen.getByText("Local host")).toBeInTheDocument();
    expect(screen.getByLabelText("Project")).toBeInTheDocument();
    expect(screen.getByLabelText("Branch")).toBeInTheDocument();

    // Active attach label is clickable.
    const label = document.querySelector(
      'label[for="composer-attach"]',
    ) as HTMLLabelElement | null;
    expect(label).not.toBeNull();
    expect(label?.className).toContain("cursor-pointer");

    mounted.unmount();
    const onUpload = vi.fn(async () => attachmentFixture());
    render(
      <ComposerWithContext
        thread={threadFixture()}
        descriptor={descriptor()}
        running={false}
        onSubmit={vi.fn()}
        onUploadAttachment={onUpload}
        workspace={workspaceFixture("worktree", "archived")}
        hosts={[{ hostId: "local-host", displayName: "Local host" }]}
        activeHostId="local-host"
        projects={[projectFixture()]}
        selectedProjectId="proj-1"
      />,
    );

    const readOnlyLabel = document.querySelector(
      'label[for="composer-attach"]',
    ) as HTMLLabelElement | null;
    expect(readOnlyLabel).not.toBeNull();
    expect(readOnlyLabel?.className).toContain("cursor-not-allowed");
    expect(readOnlyLabel?.className).not.toContain("pointer-events-none");
    // Read-only click must be prevented (no file activation).
    const click = new MouseEvent("click", { bubbles: true, cancelable: true });
    readOnlyLabel?.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
    expect(onUpload).not.toHaveBeenCalled();
  });
});

/** Dropdowns may be native selects or buttons opening an option list. */
async function chooseDropdownValue(
  user: ReturnType<typeof userEvent.setup>,
  name: RegExp,
  value: string,
): Promise<void> {
  const control =
    screen.queryByRole("combobox", { name }) ??
    screen.queryByRole("button", { name });
  expect(control).not.toBeNull();
  if ((control as HTMLElement).tagName === "SELECT") {
    await user.selectOptions(control as HTMLElement, value);
    return;
  }
  await user.click(control as HTMLElement);
  await user.click(
    await screen.findByRole("option", { name: new RegExp(value, "i") }),
  );
}

/** Keeps the controlled review tab in sync with drawer navigation callbacks. */
function DrawerHarness(props: DrawerProps) {
  const [tab, setTab] = useState<string>(props.tab);
  // The harness is controlled by its caller: a rerender with a new requested
  // surface must reach the drawer, as the App does through stored preferences.
  useEffect(() => {
    setTab(props.tab);
  }, [props.tab]);
  return (
    <Drawer
      {...props}
      tab={tab as DrawerProps["tab"]}
      onTabChange={(next) => {
        setTab(next);
        props.onTabChange?.(next);
      }}
    />
  );
}

function harnessElement(
  client: FakeClient,
  overrides: Partial<DrawerProps> = {},
) {
  return (
    <AppProviders>
      <DrawerHarness
        open
        client={client}
        projectId="proj-1"
        threadId="thread-1"
        workspace={workspaceFixture()}
        tab="diff"
        onCommand={(command) => client.submit(command)}
        {...overrides}
      />
    </AppProviders>
  );
}

function renderHarness(
  client: FakeClient,
  overrides: Partial<DrawerProps> = {},
) {
  return render(harnessElement(client, overrides));
}

function checkpointList(): CheckpointRecord[] {
  return [
    {
      checkpoint_id: "cp-old",
      thread_id: "thread-1",
      turn_id: "turn-1",
      kind: "turn",
      created_at: 3,
      skipped_files: [],
    },
    {
      checkpoint_id: "cp-latest",
      thread_id: "thread-1",
      turn_id: "turn-2",
      kind: "turn",
      created_at: 5,
      skipped_files: [],
    },
  ];
}

describe("WorkbenchPanel surfaces and Files (Step 4)", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function fsResponse(
    current: string,
    entries: Array<{ name: string; kind: "directory" | "file" }>,
    parent: string | null = "/work/braid",
  ) {
    return {
      current_path: current,
      parent_path: parent,
      roots: ["/work/braid"],
      entries: entries.map((e) => ({
        name: e.name,
        path: `${current.replace(/\/$/, "")}/${e.name}`,
        kind: e.kind,
      })),
    };
  }

  it("exports the WorkbenchPanel dynamic tab types and hides when empty", () => {
    const tab: WorkbenchTab = {
      id: filesTabId("project", "proj-1"),
      kind: "files",
      scope: "project",
      scopeId: "proj-1",
      title: "Files",
    };
    const props: Partial<WorkbenchPanelProps> = {
      open: true,
      tabs: [tab],
      activeTabId: tab.id,
    };
    expect(props.tabs?.[0]?.kind).toBe("files");

    const client = createFakeClient();
    render(
      <AppProviders>
        <WorkbenchPanel open tabs={[]} activeTabId={null} client={client} />
      </AppProviders>,
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
  });

  it("renders only opened dynamic tabs, supports close action and omits fixed tabs", async () => {
    const client = createFakeClient();
    const onClose = vi.fn();
    const { container } = renderHarness(client, {
      tab: "diff",
      onClose,
      capabilities: descriptor().capabilities,
    });

    expect(
      screen.getByRole("region", { name: "Workbench panel" }),
    ).toBeInTheDocument();
    const tablist = screen.getByRole("tablist", { name: "Workbench tabs" });
    const tabs = within(tablist)
      .getAllByRole("tab")
      .map((t) => t.textContent?.trim());
    expect(tabs).toEqual(["Review"]);
    expect(within(tablist).queryByRole("tab", { name: "Terminal" })).toBeNull();
    expect(
      within(tablist).queryByRole("tab", { name: "Quick actions" }),
    ).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Close panel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(
      container.querySelector('[aria-label="Workbench panel"]'),
    ).toBeNull();
  });

  it("keyboard shortcuts D/F open or focus dynamic tabs only when available and outside inputs", async () => {
    const client = createFakeClient();
    renderHarness(client, {
      tab: "diff",
      capabilities: descriptor().capabilities,
      files: {
        root: "/work/braid",
        list: vi.fn(async () => fsResponse("/work/braid", [])),
        read: vi.fn(async () => new Blob(["x"], { type: "text/plain" })),
      },
    });

    // Removed T/Q shortcuts are ignored and not prevented.
    expect(fireEvent.keyDown(window, { key: "q", cancelable: true })).toBe(
      true,
    );
    expect(fireEvent.keyDown(window, { key: "t", cancelable: true })).toBe(
      true,
    );

    expect(fireEvent.keyDown(window, { key: "f", cancelable: true })).toBe(
      false,
    );
    expect(screen.getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(fireEvent.keyDown(window, { key: "d", cancelable: true })).toBe(
      false,
    );
    expect(screen.getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // modifier chord ignored and not prevented
    expect(
      fireEvent.keyDown(window, { key: "f", ctrlKey: true, cancelable: true }),
    ).toBe(true);
    expect(screen.getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // editable focus ignored and not prevented
    const input = document.createElement("input");
    document.body.appendChild(input);
    input.focus();
    expect(fireEvent.keyDown(input, { key: "f", cancelable: true })).toBe(true);
    expect(screen.getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    input.remove();
  });

  it("Files lists root lazily, sorts dirs before files case-insensitively, and handles empty/loading/error+retry", async () => {
    const client = createFakeClient();
    const list = vi.fn(async (path?: string) => {
      if (!path || path === "/work/braid") {
        return fsResponse("/work/braid", [
          { name: "b.txt", kind: "file" },
          { name: "Alpha", kind: "directory" },
          { name: "a.txt", kind: "file" },
        ]);
      }
      if (path.endsWith("/Alpha")) return fsResponse(path, []);
      throw new Error("boom");
    });

    const { rerender } = render(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          tab="files"
          capabilities={{ ...descriptor().capabilities, supports_pty: false }}
          files={{
            root: "/work/braid",
            list,
            read: vi.fn(async () => new Blob(["hi"])),
          }}
        />
      </AppProviders>,
    );

    expect(await screen.findByText("Alpha")).toBeInTheDocument();
    const items = screen
      .getAllByRole("button", { name: /Alpha|a\.txt|b\.txt/ })
      .map((n) => n.textContent?.trim());
    expect(items).toEqual(["Alpha", "a.txt", "b.txt"]);
    expect(list).toHaveBeenCalledWith("/work/braid");
    expect(list).toHaveBeenCalledTimes(1);

    // expand empty dir lazily
    await userEvent.click(screen.getByText("Alpha"));
    expect(list).toHaveBeenCalledWith("/work/braid/Alpha");
    expect(
      await screen.findByText("This folder is empty."),
    ).toBeInTheDocument();

    // error + retry
    const listErr = vi
      .fn()
      .mockRejectedValueOnce(new Error("nope"))
      .mockResolvedValueOnce(
        fsResponse("/work/braid", [{ name: "ok.txt", kind: "file" }]),
      );
    rerender(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          tab="files"
          capabilities={{ ...descriptor().capabilities, supports_pty: false }}
          files={{
            root: "/work/braid",
            list: listErr,
            read: vi.fn(async () => new Blob(["hi"])),
          }}
        />
      </AppProviders>,
    );
    expect(
      await screen.findByText("Could not list this folder."),
    ).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("ok.txt")).toBeInTheDocument();
    expect(listErr).toHaveBeenCalledTimes(2);
  });

  it("Files shows a labelled loading state while the root listing is pending", async () => {
    const client = createFakeClient();
    let resolveListing!: (value: ReturnType<typeof fsResponse>) => void;
    const list = vi.fn(
      () =>
        new Promise<ReturnType<typeof fsResponse>>((resolve) => {
          resolveListing = resolve;
        }),
    );
    render(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          tab="files"
          capabilities={{ ...descriptor().capabilities, supports_pty: false }}
          files={{
            root: "/work/braid",
            list,
            read: vi.fn(async () => new Blob(["x"])),
          }}
        />
      </AppProviders>,
    );
    expect(await screen.findByText("Loading files…")).toBeInTheDocument();
    act(() =>
      resolveListing(
        fsResponse("/work/braid", [{ name: "a.txt", kind: "file" }], null),
      ),
    );
    expect(await screen.findByText("a.txt")).toBeInTheDocument();
    expect(screen.queryByText("Loading files…")).toBeNull();
  });

  it("Files preview: text renders pre, image renders img, octet-stream download only, 413 shows size limit", async () => {
    const client = createFakeClient();
    const read = vi.fn(async (path: string) => {
      if (path.endsWith("note.txt"))
        return new Blob(["hello text"], { type: "text/plain" });
      if (path.endsWith("pic.png"))
        return new Blob(["img"], { type: "image/png" });
      if (path.endsWith("bin.dat"))
        return new Blob(["bin"], { type: "application/octet-stream" });
      const err = new Error("payload_too_large");
      (err as Error & { status?: number }).status = 413;
      throw err;
    });
    const list = vi.fn(async () =>
      fsResponse(
        "/work/braid",
        [
          { name: "note.txt", kind: "file" },
          { name: "pic.png", kind: "file" },
          { name: "bin.dat", kind: "file" },
          { name: "big.txt", kind: "file" },
        ],
        null,
      ),
    );

    render(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          tab="files"
          capabilities={{ ...descriptor().capabilities, supports_pty: false }}
          files={{ root: "/work/braid", list, read }}
        />
      </AppProviders>,
    );

    await screen.findByText("note.txt");
    await userEvent.click(screen.getByText("note.txt"));
    expect(await screen.findByText("hello text")).toBeInTheDocument();
    expect(document.querySelector("pre")?.textContent).toContain("hello text");

    await userEvent.click(screen.getByRole("tab", { name: "Files" }));
    await userEvent.click(await screen.findByText("pic.png"));
    const img = await screen.findByRole("img", { name: "pic.png" });
    expect(img).toBeInTheDocument();

    await userEvent.click(screen.getByRole("tab", { name: "Files" }));
    await userEvent.click(await screen.findByText("bin.dat"));
    expect(
      await screen.findByText("Preview not available for this file type."),
    ).toBeInTheDocument();
    const downloads = screen.getAllByRole("link", { name: "Download bin.dat" });
    expect(downloads.length).toBeGreaterThan(0);
    // no pre/img for octet-stream preview
    expect(screen.queryByRole("img", { name: "bin.dat" })).toBeNull();

    await userEvent.click(screen.getByRole("tab", { name: "Files" }));
    await userEvent.click(await screen.findByText("big.txt"));
    expect(
      await screen.findByText("File is too large to preview (limit 2 MiB)."),
    ).toBeInTheDocument();
    expect(screen.queryByText("bin")).toBeNull();
  });

  it("compact header and panel width toggle", async () => {
    const client = createFakeClient();
    const onClose = vi.fn();
    renderHarness(client, {
      tab: "files",
      onClose,
      capabilities: descriptor().capabilities,
      files: {
        root: "/work/braid",
        list: vi.fn(async () => fsResponse("/work/braid", [])),
        read: vi.fn(async () => new Blob(["x"], { type: "text/plain" })),
      },
    });

    const panel = screen.getByRole("region", { name: "Workbench panel" });
    const header = within(panel).getByRole("toolbar", {
      name: "Workbench header",
    });
    expect(
      within(header).getByRole("tab", { name: "Files" }),
    ).toBeInTheDocument();
    expect(panel).toHaveAttribute("data-width", "compact");
    const expand = within(header).getByRole("button", { name: "Expand panel" });
    expect(expand).toHaveAttribute("aria-pressed", "false");
    expect(
      within(header).getByRole("button", { name: "Close panel" }),
    ).toBeInTheDocument();

    await userEvent.click(expand);
    expect(panel).toHaveAttribute("data-width", "expanded");
    const restore = within(header).getByRole("button", {
      name: "Restore panel",
    });
    expect(restore).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(restore);
    expect(panel).toHaveAttribute("data-width", "compact");
    expect(
      within(header).getByRole("button", { name: "Expand panel" }),
    ).toBeInTheDocument();

    await userEvent.click(
      within(header).getByRole("button", { name: "Close panel" }),
    );
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("Files toolbar controls", async () => {
    const client = createFakeClient();
    renderHarness(client, {
      tab: "files",
      files: {
        root: "/work/braid",
        list: vi.fn(async (path?: string) =>
          path && path !== "/work/braid"
            ? fsResponse(path, [])
            : fsResponse("/work/braid", [
                { name: "Alpha", kind: "directory" },
                { name: "notes.md", kind: "file" },
              ]),
        ),
        read: vi.fn(async () => new Blob(["x"], { type: "text/plain" })),
      },
    });

    const panel = screen.getByRole("region", { name: "Workbench panel" });
    await within(panel).findByText("notes.md");
    expect(
      within(panel).getByRole("button", { name: "Refresh files" }),
    ).toBeInTheDocument();
    const input = within(panel).getByRole("textbox", { name: "Search files" });
    expect(input).toBeInTheDocument();
    expect(
      within(panel).getAllByRole("button", { name: /all directories/i }),
    ).toHaveLength(1);
    expect(
      within(panel).getByRole("button", { name: "Expand all directories" }),
    ).toBeInTheDocument();
    await userEvent.type(input, "notes");
    expect(
      within(panel).getByRole("button", { name: "Clear search" }),
    ).toBeInTheDocument();
  });

  it("expand/collapse-all and refresh reloads", async () => {
    const client = createFakeClient();
    const list = vi.fn(async (path?: string) => {
      if (!path || path === "/work/braid") {
        return fsResponse("/work/braid", [
          { name: "Alpha", kind: "directory" },
          { name: "Beta", kind: "directory" },
          { name: "root.txt", kind: "file" },
        ]);
      }
      if (path.endsWith("/Alpha")) {
        return fsResponse(path, [
          { name: "Nested", kind: "directory" },
          { name: "a.rs", kind: "file" },
        ]);
      }
      if (path.endsWith("/Beta")) {
        return fsResponse(path, [{ name: "b.json", kind: "file" }]);
      }
      if (path.endsWith("/Nested")) {
        return fsResponse(path, [{ name: "deep.md", kind: "file" }]);
      }
      throw new Error(`unexpected listing ${path}`);
    });
    renderHarness(client, {
      tab: "files",
      files: {
        root: "/work/braid",
        list,
        read: vi.fn(async () => new Blob(["x"], { type: "text/plain" })),
      },
    });

    const panel = screen.getByRole("region", { name: "Workbench panel" });
    await within(panel).findByText("Alpha");
    await userEvent.click(
      within(panel).getByRole("button", { name: "Expand all directories" }),
    );
    expect(await within(panel).findByText("a.rs")).toBeInTheDocument();
    expect(within(panel).getByText("b.json")).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: /Alpha/ }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(list).toHaveBeenCalledWith("/work/braid/Alpha");
    expect(list).toHaveBeenCalledWith("/work/braid/Beta");
    expect(list).not.toHaveBeenCalledWith("/work/braid/Nested");

    const before = list.mock.calls.length;
    await userEvent.click(
      within(panel).getByRole("button", { name: "Refresh files" }),
    );
    await waitFor(() => expect(list.mock.calls.length).toBeGreaterThan(before));
    const calls = list.mock.calls.map(([path]) => path);
    expect(
      calls.filter((path) => path === "/work/braid/Alpha").length,
    ).toBeGreaterThan(1);
    expect(
      calls.filter((path) => path === "/work/braid/Beta").length,
    ).toBeGreaterThan(1);

    await userEvent.click(
      within(panel).getByRole("button", { name: "Collapse all directories" }),
    );
    expect(within(panel).queryByText("a.rs")).toBeNull();
    expect(within(panel).queryByText("b.json")).toBeNull();
    expect(
      within(panel).getByRole("button", { name: "Expand all directories" }),
    ).toBeInTheDocument();
  });

  it("file-type markers and read-only preview", async () => {
    const client = createFakeClient();
    const read = vi.fn(
      async (path: string) =>
        new Blob([`preview:${path}`], { type: "text/plain" }),
    );
    renderHarness(client, {
      tab: "files",
      files: {
        root: "/work/braid",
        list: vi.fn(async () =>
          fsResponse(
            "/work/braid",
            [
              { name: "README.md", kind: "file" },
              { name: "app.ts", kind: "file" },
              { name: "main.rs", kind: "file" },
              { name: "config.json", kind: "file" },
              { name: "shot.png", kind: "file" },
              { name: "notes.txt", kind: "file" },
            ],
            null,
          ),
        ),
        read,
      },
    });

    const panel = screen.getByRole("region", { name: "Workbench panel" });
    await within(panel).findByText("README.md");
    const kinds = [
      ["README.md", "markdown"],
      ["app.ts", "typescript"],
      ["main.rs", "rust"],
      ["config.json", "json"],
      ["shot.png", "image"],
      ["notes.txt", "file"],
    ] as const;
    for (const [name, kind] of kinds) {
      const row = within(panel).getByRole("button", { name });
      expect(row, `${name} row`).toHaveAttribute("data-file-kind", kind);
    }
    await userEvent.click(
      within(panel).getByRole("button", { name: "app.ts" }),
    );
    await waitFor(() => expect(read).toHaveBeenCalledWith("app.ts"));
    expect(within(panel).getByRole("tab", { name: "app.ts" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      await within(panel).findByText("preview:app.ts"),
    ).toBeInTheDocument();
  });

  it("Search files debounce", async () => {
    const client = createFakeClient();
    const search = vi.fn(async () => ({ entries: [], truncated: false }));
    renderHarness(client, {
      tab: "files",
      files: {
        root: "/work/braid",
        list: vi.fn(async () => fsResponse("/work/braid", [])),
        read: vi.fn(async () => new Blob(["x"])),
        search,
      },
    });

    const panel = screen.getByRole("region", { name: "Workbench panel" });
    const input = within(panel).getByRole("textbox", { name: "Search files" });
    vi.useFakeTimers();
    try {
      fireEvent.change(input, { target: { value: "re" } });
      fireEvent.change(input, { target: { value: "read" } });
      expect(search).not.toHaveBeenCalled();
      await act(async () => {
        vi.advanceTimersByTime(500);
      });
      expect(search).toHaveBeenCalledTimes(1);
      expect(search).toHaveBeenCalledWith("read");
    } finally {
      vi.useRealTimers();
    }
  });

  it("deep search matches and preview", async () => {
    const client = createFakeClient();
    const search = vi.fn(async (query: string) => ({
      entries:
        query === "hidden"
          ? [{ path: "src/deep/hidden.md", name: "hidden.md" }]
          : [],
      truncated: false,
    }));
    const read = vi.fn(
      async (path: string) =>
        new Blob([`deep preview:${path}`], { type: "text/plain" }),
    );
    renderHarness(client, {
      tab: "files",
      files: {
        root: "/work/braid",
        list: vi.fn(async () =>
          fsResponse("/work/braid", [{ name: "notes.md", kind: "file" }]),
        ),
        read,
        search,
      },
    });

    const panel = screen.getByRole("region", { name: "Workbench panel" });
    await userEvent.type(
      within(panel).getByRole("textbox", { name: "Search files" }),
      "hidden",
    );
    await waitFor(() => expect(search).toHaveBeenCalledWith("hidden"));
    const match = await within(panel).findByRole("button", {
      name: /hidden\.md/i,
    });
    expect(within(panel).getByText("src/deep/hidden.md")).toBeInTheDocument();
    await userEvent.click(match);
    await waitFor(() =>
      expect(read).toHaveBeenCalledWith("src/deep/hidden.md"),
    );
    expect(
      await within(panel).findByText("deep preview:src/deep/hidden.md"),
    ).toBeInTheDocument();
  });

  it("404/405 fallback filters loaded nodes", async () => {
    for (const status of [404, 405]) {
      const client = createFakeClient();
      const search = vi.fn(async () => {
        throw Object.assign(new Error("unsupported"), { status });
      });
      const mounted = renderHarness(client, {
        tab: "files",
        files: {
          root: "/work/braid",
          list: vi.fn(async () =>
            fsResponse("/work/braid", [
              { name: "notes.md", kind: "file" },
              { name: "other.txt", kind: "file" },
            ]),
          ),
          read: vi.fn(async () => new Blob(["x"], { type: "text/plain" })),
          search,
        },
      });

      const panel = screen.getByRole("region", { name: "Workbench panel" });
      await within(panel).findByText("notes.md");
      await userEvent.type(
        within(panel).getByRole("textbox", { name: "Search files" }),
        "notes",
      );
      expect(
        await within(panel).findByText(
          "Search unavailable; showing loaded files only.",
        ),
      ).toBeInTheDocument();
      expect(within(panel).queryByText("other.txt")).toBeNull();
      expect(within(panel).queryByRole("alert")).toBeNull();

      await userEvent.click(
        within(panel).getByRole("button", { name: "Clear search" }),
      );
      expect(await within(panel).findByText("other.txt")).toBeInTheDocument();
      expect(within(panel).queryByText(/Search unavailable/i)).toBeNull();
      mounted.unmount();
    }
  });
});

describe("review drawer diff behavior", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("a cleaned workspace waits for checkpoints and views history without live diff requests", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    seed(client);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture("worktree", "cleaned"),
    ]);
    client.http.listCheckpoints.mockResolvedValue(checkpointList());
    client.http.getDiff.mockResolvedValue(diffPage());
    renderApp(client);
    await openThread(user, "Queue audit");

    await waitFor(() =>
      expect(client.http.listCheckpoints).toHaveBeenCalledWith("thread-1"),
    );
    await user.click(await screen.findByTestId("session-context-changes-open"));
    await waitFor(() => expect(client.http.getDiff).toHaveBeenCalled());
    expect(
      client.http.getDiff.mock.calls.every(([, params]) =>
        Boolean(params?.checkpoint_id),
      ),
    ).toBe(true);
    expect(client.http.getDiff.mock.calls.at(-1)?.[1]).toEqual(
      expect.objectContaining({
        workspace_id: "ws-1",
        checkpoint_id: "cp-latest",
      }),
    );

    await chooseDropdownValue(user, /checkpoint/i, "cp-old");
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.at(-1)?.[1]).toEqual(
        expect.objectContaining({ checkpoint_id: "cp-old" }),
      ),
    );
    expect(
      client.http.getDiff.mock.calls.some(
        ([, params]) => !params?.checkpoint_id,
      ),
    ).toBe(false);
  });

  it("inactive workspaces with no checkpoints show a read-only notice and issue no diff calls", async () => {
    for (const status of ["cleaned", "archived"] as const) {
      const client = createFakeClient();
      const mounted = renderHarness(client, {
        tab: "diff",
        workspace: workspaceFixture("worktree", status),
        checkpoints: [],
      });
      expect(
        (await screen.findAllByText(/no checkpoints|no historical|read.only/i))
          .length,
      ).toBeGreaterThan(0);
      expect(client.http.getDiff).not.toHaveBeenCalled();
      mounted.unmount();
    }
  });

  it("conversation-only restore stays enabled on inactive, main and non-Git workspaces", async () => {
    for (const workspace of [
      workspaceFixture("worktree", "cleaned"),
      workspaceFixture("worktree", "archived"),
      workspaceFixture("main", "active"),
      workspaceFixture("unknown", "active"),
    ]) {
      const client = createFakeClient();
      const mounted = renderHarness(client, {
        tab: "diff",
        workspace,
        checkpoints: [],
      });
      expect(
        await screen.findByRole("button", { name: /conversation.only/i }),
      ).toBeEnabled();
      mounted.unmount();
    }
  });

  it("switching checkpoint reloads the whole diff from scratch", async () => {
    const client = createFakeClient();
    const mounted = renderHarness(client, {
      tab: "diff",
      checkpoints: checkpointList(),
    });

    expect(await screen.findByText("src/a.ts")).toBeInTheDocument();
    expect(client.http.getDiff.mock.calls[0]?.[1]).not.toHaveProperty("limit");
    act(() => {
      client.emit({
        seq: 2,
        stream_id: HOST,
        event: { type: "workspace_files_changed", workspace_id: "ws-1" },
      });
    });
    await waitFor(() =>
      expect(screen.getByText(/diff was refreshed/i)).toBeInTheDocument(),
    );

    mounted.rerender(
      harnessElement(client, {
        tab: "diff",
        checkpoints: checkpointList(),
        checkpointId: "cp-latest",
      }),
    );
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.at(-1)?.[1]).toEqual(
        expect.objectContaining({ checkpoint_id: "cp-latest" }),
      ),
    );
    const params = client.http.getDiff.mock.calls.at(-1)?.[1];
    expect(params).not.toHaveProperty("cursor");
    expect(params).not.toHaveProperty("limit");
    expect(screen.queryByText(/diff was refreshed/i)).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /previous page/i }),
    ).not.toBeInTheDocument();
    expect(await screen.findByText("src/a.ts")).toBeInTheDocument();
  });

  it("file sections fold one at a time and all at once", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.getDiff.mockResolvedValue({
      files: [
        { path: "src/a.ts", additions: 2, deletions: 1 },
        { path: "src/b.ts", additions: 3, deletions: 0 },
      ],
      patches: [
        { path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" },
        { path: "src/b.ts", patch: "@@ -1 +1 @@\n-old-b\n+new-b" },
      ],
      next_cursor: null,
      has_more: false,
      total_files: 2,
    });
    renderHarness(client, { tab: "diff" });

    expect(await screen.findByText("new-a")).toBeInTheDocument();
    expect(await screen.findByText("new-b")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Toggle diff for src/a.ts" }),
    );
    expect(screen.queryByText("new-a")).not.toBeInTheDocument();
    expect(screen.getByText("new-b")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Toggle diff for src/a.ts" }),
    ).toHaveAttribute("aria-expanded", "false");

    await user.click(
      screen.getByRole("button", { name: "Toggle diff for src/a.ts" }),
    );
    expect(await screen.findByText("new-a")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(screen.queryByText("new-a")).not.toBeInTheDocument();
    expect(screen.queryByText("new-b")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Expand all" }));
    expect(await screen.findByText("new-a")).toBeInTheDocument();
    expect(await screen.findByText("new-b")).toBeInTheDocument();
  });

  it("keeps offscreen diff bodies out of layout with a line-count placeholder", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.getDiff.mockResolvedValue({
      files: [{ path: "src/a.ts", additions: 1, deletions: 1 }],
      patches: [{ path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" }],
      next_cursor: null,
      has_more: false,
      total_files: 1,
    });
    renderHarness(client, { tab: "diff" });

    const newLine = await screen.findByText("new-a");
    const body = newLine.closest(".overflow-x-auto");
    expect(body?.getAttribute("style")).toContain("content-visibility: auto");
    expect(body?.getAttribute("style")).toContain(
      "contain-intrinsic-size: auto 48px",
    );

    await user.click(screen.getByRole("button", { name: "Split" }));
    const splitLine = await screen.findByText("new-a");
    expect(
      splitLine.closest(".overflow-x-auto")?.getAttribute("style"),
    ).toContain("contain-intrinsic-size: auto 32px");
  });

  it("the rail filters paths and opens a folded file when selected", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.getDiff.mockResolvedValue({
      files: [
        { path: "src/a.ts", additions: 2, deletions: 1 },
        { path: "src/b.ts", additions: 3, deletions: 0 },
      ],
      patches: [
        { path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" },
        { path: "src/b.ts", patch: "@@ -1 +1 @@\n-old-b\n+new-b" },
      ],
      next_cursor: null,
      has_more: false,
      total_files: 2,
    });
    renderHarness(client, { tab: "diff" });

    const rail = await screen.findByRole("complementary", {
      name: "Agent Edit Files",
    });
    const filter = within(rail).getByRole("searchbox", {
      name: "Filter Agent Edit Files",
    });
    await user.type(filter, "b.ts");
    expect(
      within(rail).queryByRole("button", { name: /a\.ts/ }),
    ).not.toBeInTheDocument();
    expect(
      within(rail).getByRole("button", { name: /b\.ts/ }),
    ).toBeInTheDocument();
    expect(within(rail).getByText("1/2")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Toggle diff for src/b.ts" }),
    );
    expect(screen.queryByText("new-b")).not.toBeInTheDocument();
    await user.click(within(rail).getByRole("button", { name: /b\.ts/ }));
    expect(await screen.findByText("new-b")).toBeInTheDocument();
    expect(
      document.querySelector('[data-diff-file-index="1"]'),
    ).toHaveAttribute("data-active", "true");

    await user.click(
      within(rail).getByRole("button", { name: /clear filter/i }),
    );
    expect(
      within(rail).getByRole("button", { name: /a\.ts/ }),
    ).toBeInTheDocument();
    expect(within(rail).getAllByText("2 files")).toHaveLength(2);
  });

  it("the diff drawer confirms affected skipped files and repeats the restore", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.submit.mockImplementationOnce(async () => ({
      confirmation_required: true,
      affected_skipped_files: ["assets/big.bin", "notes/draft.txt"],
      pre_rollback_checkpoint_id: null,
      rolled_back_turn_ids: [],
    }));
    renderHarness(client, {
      tab: "diff",
      workspaceExclusive: true,
      checkpoints: checkpointList(),
    });

    await user.click(screen.getByRole("button", { name: /^restore$/i }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("assets/big.bin");
    expect(dialog).toHaveTextContent("notes/draft.txt");
    expect(dialog).toHaveTextContent(/untouched|overwrite|undone/i);
    await user.click(within(dialog).getByRole("button", { name: /confirm/i }));
    await waitFor(() =>
      expect(
        dispatched(client, "checkpoint_restore").map(
          (command) => command.confirm_skipped_files,
        ),
      ).toEqual([false, true]),
    );
  });

  it("keeps checkpoint restore actions in the review drawer", async () => {
    const client = createFakeClient();
    renderHarness(client, {
      tab: "diff",
      workspaceExclusive: true,
      checkpoints: checkpointList(),
    });

    expect(
      await screen.findByRole("combobox", { name: /checkpoint/i }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^restore$/i })).toBeEnabled();
    expect(
      screen.getByRole("button", { name: /restore conversation only/i }),
    ).toBeEnabled();
    expect(screen.getByRole("button", { name: /^undo$/i })).toBeInTheDocument();
  });

  it("diff loading is deduplicated by the shared query cache", async () => {
    const client = createFakeClient();
    render(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          threadId="thread-1"
          workspace={workspaceFixture()}
          tab="diff"
          onCommand={(command) => client.submit(command)}
        />
        <Drawer
          open
          client={client}
          projectId="proj-1"
          threadId="thread-1"
          workspace={workspaceFixture()}
          tab="diff"
          onCommand={(command) => client.submit(command)}
        />
      </AppProviders>,
    );
    expect((await screen.findAllByText("src/a.ts")).length).toBeGreaterThan(1);
    expect(client.http.getDiff).toHaveBeenCalledTimes(1);
  });

  it("a failed diff request renders a dismissible alert", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.getDiff.mockRejectedValue(new Error("diff RPC failed"));
    renderHarness(client, { tab: "diff" });

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/diff/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() =>
      expect(screen.queryByRole("alert")).not.toBeInTheDocument(),
    );
  });

  it("cleaning a dirty worktree offers Force clean and submits force true", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    let cleanAttempts = 0;
    const onCommand = vi.fn(async (command: AnyRecord) => {
      if (command.method === "workspace_clean") {
        cleanAttempts += 1;
        if (cleanAttempts === 1) {
          return {
            ok: false,
            error: {
              code: "DirtyWorktree",
              message: "worktree has local changes",
            },
          };
        }
      }
      return client.submit(command);
    });
    renderHarness(client, { tab: "diff", onCommand });

    await user.click(screen.getByRole("button", { name: /^clean$/i }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent(/force clean/i);
    await user.click(
      within(dialog).getByRole("button", { name: /force clean/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "workspace_clean")).toEqual([
        expect.objectContaining({ force: true }),
      ]),
    );
    expect(onCommand.mock.calls.map(([command]) => command.force)).toEqual([
      false,
      true,
    ]);
  });

  it("the diff rail lists recognizable filenames with full-path tooltips", async () => {
    const client = createFakeClient();
    renderHarness(client, { tab: "diff" });

    const rail = await screen.findByRole("complementary", {
      name: "Agent Edit Files",
    });
    const entry = await within(rail).findByRole("button", { name: /a\.ts/ });
    expect(entry).toHaveTextContent(/a\.ts/);
    expect(entry).toHaveAttribute("title", "src/a.ts");
    expect(entry).toHaveAttribute("data-rail-file", "src/a.ts");
    expect(
      screen.queryByRole("navigation", { name: /changed files/i }),
    ).not.toBeInTheDocument();
  });

  it("clicking a rail row marks its diff file current", async () => {
    const client = createFakeClient();
    client.http.getDiff.mockResolvedValue({
      files: [
        { path: "src/a.ts", additions: 2, deletions: 1 },
        { path: "src/b.ts", additions: 3, deletions: 0 },
      ],
      patches: [
        { path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" },
        { path: "src/b.ts", patch: "@@ -1 +1 @@\n-old-b\n+new-b" },
      ],
      next_cursor: null,
      has_more: false,
    });
    const user = userEvent.setup();
    renderHarness(client, { tab: "diff" });

    const rail = await screen.findByRole("complementary", {
      name: "Agent Edit Files",
    });
    const rowB = await within(rail).findByRole("button", { name: /b\.ts/ });
    await user.click(rowB);

    expect(rowB).toHaveAttribute("aria-current", "true");
    expect(
      within(rail).getByRole("button", { name: /a\.ts/ }),
    ).not.toHaveAttribute("aria-current");
    expect(
      document.querySelector('[data-diff-file-index="1"]'),
    ).toHaveAttribute("data-active", "true");
    expect(
      document.querySelector('[data-diff-file-index="0"]'),
    ).not.toHaveAttribute("data-active");
  });

  it("a rail click stays current when its scroll settles at the column bottom", async () => {
    const client = createFakeClient();
    client.http.getDiff.mockResolvedValue({
      files: [
        { path: "src/a.ts", additions: 1, deletions: 0 },
        { path: "src/b.ts", additions: 1, deletions: 0 },
        { path: "src/c.ts", additions: 1, deletions: 0 },
      ],
      patches: [
        { path: "src/a.ts", patch: "@@ -1 +1 @@\n-old-a\n+new-a" },
        { path: "src/b.ts", patch: "@@ -1 +1 @@\n-old-b\n+new-b" },
        { path: "src/c.ts", patch: "@@ -1 +1 @@\n-old-c\n+new-c" },
      ],
      next_cursor: null,
      has_more: false,
    });
    const user = userEvent.setup();
    renderHarness(client, { tab: "diff" });

    const rail = await screen.findByRole("complementary", {
      name: "Agent Edit Files",
    });
    const rowB = await within(rail).findByRole("button", { name: /b\.ts/ });
    await user.click(rowB);
    const scrollColumn = document.querySelector("[data-diff-scroll]");
    if (!scrollColumn) {
      throw new Error("the diff scroll column is missing");
    }
    fireEvent.scroll(scrollColumn);

    expect(rowB).toHaveAttribute("aria-current", "true");
    expect(
      within(rail).getByRole("button", { name: /c\.ts/ }),
    ).not.toHaveAttribute("aria-current");
    expect(
      document.querySelector('[data-diff-file-index="1"]'),
    ).toHaveAttribute("data-active", "true");
    expect(
      document.querySelector('[data-diff-file-index="2"]'),
    ).not.toHaveAttribute("data-active");
  });

  it("a stored rail width restores and double-click resets it", async () => {
    localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ diff: { railWidth: 312 } }),
    );
    const client = createFakeClient();
    renderHarness(client, { tab: "diff" });

    const rail = await screen.findByRole("complementary", {
      name: "Agent Edit Files",
    });
    expect(rail.style.width).toBe("312px");
    fireEvent.doubleClick(
      screen.getByRole("separator", { name: /resize agent edit files/i }),
    );
    expect(preferences().diff).toEqual({ railWidth: null });
    expect(rail.style.width).toBe("clamp(180px, 28%, 340px)");
  });

  it("patch lines live in a horizontally scrollable container", async () => {
    const client = createFakeClient();
    renderHarness(client, { tab: "diff" });

    const line = await screen.findByText("new-a");
    expect(line.closest(".overflow-x-auto")).not.toBeNull();
  });

  it("Merge and Clean are enabled only on an active isolated worktree", async () => {
    const client = createFakeClient();
    const mounted = renderHarness(client, { tab: "diff" });
    expect(screen.getByRole("button", { name: /^merge$/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /^clean$/i })).toBeEnabled();

    mounted.rerender(
      harnessElement(client, {
        tab: "diff",
        workspace: workspaceFixture("main", "active"),
      }),
    );
    expect(screen.getByRole("button", { name: /^merge$/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /^clean$/i })).toBeDisabled();

    mounted.rerender(
      harnessElement(client, {
        tab: "diff",
        workspace: workspaceFixture("unknown", "active"),
      }),
    );
    expect(screen.getByRole("button", { name: /^merge$/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /^clean$/i })).toBeDisabled();
    expect(
      (await screen.findAllByText(/not a git|git unavailable|non.git|no git/i))
        .length,
    ).toBeGreaterThan(0);
  });

  it("file restoration requires an exclusive active worktree while conversation restore stays available", async () => {
    const client = createFakeClient();
    const mounted = renderHarness(client, {
      tab: "diff",
      workspaceExclusive: false,
    });
    expect(
      screen.getByRole("button", { name: /restore files/i }),
    ).toBeDisabled();
    expect(
      screen.getByRole("button", { name: /conversation.only/i }),
    ).toBeEnabled();

    mounted.rerender(
      harnessElement(client, { tab: "diff", workspaceExclusive: true }),
    );
    expect(screen.getByRole("button", { name: /^restore$/i })).toBeEnabled();
  });

  it("unsupported paginated diffs and non-Git responses show explicit notices", async () => {
    const gatedClient = createFakeClient();
    const gated = descriptor();
    gated.capabilities.supports_paginated_diff = false;
    gatedClient.store.setHostDescriptor(HOST, gated);
    const mounted = renderHarness(gatedClient, { tab: "diff" });
    expect(
      (
        await screen.findAllByText(
          /paginated diff|diff.*(unavailable|not supported)|cannot.*diff/i,
        )
      ).length,
    ).toBeGreaterThan(0);
    expect(gatedClient.http.getDiff).not.toHaveBeenCalled();
    mounted.unmount();

    const noGit = createFakeClient();
    noGit.http.getDiff.mockRejectedValue({
      error: { code: "GitUnavailable", message: "git unavailable" },
    });
    renderHarness(noGit, { tab: "diff" });
    expect(
      (await screen.findAllByText(/git.*unavailable|not a git|non.git/i))
        .length,
    ).toBeGreaterThan(0);
  });

  it("a failed diff command surfaces a dismissible alert", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    renderHarness(client, {
      tab: "diff",
      onCommand: async () => {
        throw new Error("workspace merge RPC failed");
      },
    });

    await user.click(screen.getByRole("button", { name: /^merge$/i }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/workspace merge RPC failed/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() =>
      expect(screen.queryByRole("alert")).not.toBeInTheDocument(),
    );
  });
});

/** Public behavior for guarded queue edits and undo feedback. */
describe("queued edits and undo feedback", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  const queuedEditTurn = () =>
    turnFixture({
      turn_id: "q-edit",
      status: "queued",
      queue_position: 1,
      user_message: { text: "original queued text", attachments: [] },
    });

  it("a failing undo is announced through the drawer error banner", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    const onCommand = vi.fn(async (command: AnyRecord) =>
      command.method === "checkpoint_undo_restore"
        ? {
            ok: false,
            error: { code: "invalid_state", message: "undo was refused" },
          }
        : client.submit(command),
    );
    renderHarness(client, { tab: "diff", onCommand });

    await user.click(screen.getByRole("button", { name: /^undo$/i }));
    expect(
      onCommand.mock.calls.filter(
        ([command]) => command.method === "checkpoint_undo_restore",
      ),
    ).toHaveLength(1);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/undo was refused/i);
  });

  it("a blank queued-turn edit is blocked", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn();
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={[queuedEditTurn()]}
        onCommand={onCommand}
      />,
    );
    await user.click(await screen.findByRole("button", { name: /^edit$/i }));
    const box = screen.getByRole("textbox", { name: /queued message/i });
    await user.clear(box);
    await user.click(screen.getByRole("button", { name: /^save$/i }));

    expect(onCommand).not.toHaveBeenCalled();
    expect(
      screen.getByRole("textbox", { name: /queued message/i }),
    ).toBeInTheDocument();
  });

  it("a failing queued-turn edit keeps the draft and error with edit mode open", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({
      ok: false,
      error: { code: "invalid_state", message: "queued edit was refused" },
    }));
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={[queuedEditTurn()]}
        onCommand={onCommand}
      />,
    );
    await user.click(await screen.findByRole("button", { name: /^edit$/i }));
    const box = screen.getByRole("textbox", { name: /queued message/i });
    await user.clear(box);
    await user.type(box, "draft survives failure");
    await user.click(screen.getByRole("button", { name: /^save$/i }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/queued edit was refused/i);
    expect(
      screen.getByRole("textbox", { name: /queued message/i }),
    ).toHaveValue("draft survives failure");
  });

  it("a successful queued-turn edit exits edit mode", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({
      thread_id: "thread-1",
      queued_turns: [],
    }));
    render(
      <Queue
        thread={threadFixture({ queue_held: true })}
        queuedTurns={[queuedEditTurn()]}
        onCommand={onCommand}
      />,
    );
    await user.click(await screen.findByRole("button", { name: /^edit$/i }));
    const box = screen.getByRole("textbox", { name: /queued message/i });
    await user.clear(box);
    await user.type(box, "accepted draft");
    await user.click(screen.getByRole("button", { name: /^save$/i }));

    await waitFor(() =>
      expect(
        screen.queryByRole("textbox", { name: /queued message/i }),
      ).not.toBeInTheDocument(),
    );
    expect(onCommand).toHaveBeenCalledTimes(1);
  });
});

/** Step 8 composer drop and per-thread batch application at the App boundary. */
describe("Step 8 composer references and partial batch results", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  const composerPlaceholder = "Ask anything, @ for skills and commands";

  function arrangementRow(
    threadId: string,
    overrides: Partial<Thread> = {},
  ): Thread {
    return threadFixture({
      thread_id: threadId,
      project_id: "proj-1",
      title: `${threadId} title`,
      pinned_at: null,
      archived_at: null,
      ...overrides,
    });
  }

  function dropTransfer(ids: string[]): DataTransfer {
    return {
      getData: vi.fn((type: string) =>
        type === "application/x-braid-threads" ? JSON.stringify(ids) : "",
      ),
      setData: vi.fn(),
      clearData: vi.fn(),
      effectAllowed: "move",
      dropEffect: "move",
      types: ["application/x-braid-threads"],
      files: [],
      items: [],
    } as unknown as DataTransfer;
  }

  it("dropping a thread selection on the composer inserts one braid-ctx reference per thread", async () => {
    const client = createFakeClient();
    const rows = [arrangementRow("ctx-one"), arrangementRow("ctx-two")];
    client.store.setHostDescriptor(HOST, descriptor());
    client.store.setProjects(HOST, [projectFixture()]);
    client.store.setThreads(HOST, "proj-1", rows);
    for (const row of rows) {
      client.store.applySnapshot(HOST, row.thread_id, {
        thread: row,
        turns: [],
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
        committed_seq: 1,
        hot: null,
      });
    }
    client.http.listTurns.mockResolvedValue([]);

    renderApp(client);
    const composer = await screen.findByPlaceholderText(composerPlaceholder);
    const transfer = dropTransfer(["ctx-one", "ctx-two"]);
    fireEvent.dragOver(composer, { dataTransfer: transfer });
    fireEvent.drop(composer, { dataTransfer: transfer });

    await waitFor(() => {
      expect(composer.textContent).toContain("braid-ctx://v1/thread/ctx-one");
      expect(composer.textContent).toContain("braid-ctx://v1/thread/ctx-two");
    });
  });

  it("a rejected archive member is reported without rolling back accepted members", async () => {
    const client = createFakeClient();
    const accepted = arrangementRow("accepted");
    const queued = arrangementRow("queued");
    client.store.setHostDescriptor(HOST, descriptor());
    client.store.setProjects(HOST, [projectFixture()]);
    client.store.setThreads(HOST, "proj-1", [accepted, queued]);
    for (const row of [accepted, queued]) {
      client.store.applySnapshot(HOST, row.thread_id, {
        thread: row,
        turns: [],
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
        committed_seq: 1,
        hot: null,
      });
    }
    client.http.listTurns.mockResolvedValue([]);
    client.submit.mockImplementation(async (command: AnyRecord) => {
      if (
        command.method === "thread_archive" &&
        command.thread_id === "queued"
      ) {
        throw new Error("thread has a queued turn");
      }
      if (command.method === "thread_archive") {
        const current = client.store
          .getState()
          .hosts[HOST]?.threads.find(
            (item) => item.thread_id === command.thread_id,
          );
        client.store.applyEvent(HOST, {
          seq: 20,
          stream_id: `thread:${String(command.thread_id)}`,
          event: {
            type: "thread_updated",
            thread: { ...(current as Thread), archived_at: 50 },
          },
        });
      }
      return {
        command_id: String(command.command_id ?? "cmd-1"),
        status: "accepted",
        data: null,
        error: null,
      };
    });

    renderApp(client);
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    await waitFor(() =>
      expect(
        sidebar.querySelector('[data-thread-card][data-thread-id="accepted"]'),
      ).not.toBeNull(),
    );
    const first = document.querySelector(
      '[data-thread-card][data-thread-id="accepted"]',
    ) as HTMLElement;
    const second = document.querySelector(
      '[data-thread-card][data-thread-id="queued"]',
    ) as HTMLElement;
    expect(first).not.toBeNull();
    expect(second).not.toBeNull();
    fireEvent.click(first, { metaKey: true });
    fireEvent.click(second, { metaKey: true });

    const transfer = dropTransfer(["accepted", "queued"]);
    const archived = screen.getByRole("region", { name: "Archived" });
    fireEvent.dragStart(first, { dataTransfer: transfer });
    fireEvent.dragOver(archived, { dataTransfer: transfer });
    fireEvent.drop(archived, { dataTransfer: transfer });

    await waitFor(() =>
      expect(
        dispatched(client, "thread_archive").map((entry) => entry.thread_id),
      ).toEqual(expect.arrayContaining(["accepted", "queued"])),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(/queued/i);
    fireEvent.click(
      within(archived).getByRole("button", { name: /^Archived\b/ }),
    );
    const acceptedRow = document.querySelector(
      '[data-thread-card][data-thread-id="accepted"]',
    ) as HTMLElement;
    expect(acceptedRow).toHaveAttribute("data-archived", "true");
    const archivedSection = within(sidebar).getByRole("region", {
      name: "Archived",
    });
    const scroller = within(sidebar).getByTestId("thread-list-scroll");
    await waitFor(() => {
      expect(
        within(archivedSection).getByText("accepted title"),
      ).toBeInTheDocument();
      expect(within(scroller).queryByText("accepted title")).toBeNull();
    });
    const queuedRow = document.querySelector(
      '[data-thread-card][data-thread-id="queued"]',
    ) as HTMLElement;
    expect(queuedRow).not.toHaveAttribute("data-archived", "true");
  });
});

describe("session detail file-change evidence and Open diff", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  type User = ReturnType<typeof userEvent.setup>;

  const WORK_LOG_NAME =
    /work log|work summary|tool activity|tool calls|\btools?\b|activities|entries|\bsteps?\b|expand work/i;

  function fileChangeTool(
    overrides: Partial<ToolCallProgress> = {},
  ): ToolCallProgress {
    return {
      tool_call_id: "change-1",
      name: "apply_patch",
      category: "file_change",
      title: "Edit src/app.ts",
      status: "completed",
      output_preview: null,
      blob_sha256: null,
      started_at: 1000,
      finished_at: 1100,
      metadata: {
        files: [
          {
            path: "src/app.ts",
            additions: 2,
            deletions: 1,
            diff: "@@ -1 +1 @@\n-old-line\n+new-line diff-marker-7f3a",
          },
        ],
        todos: [],
      },
      ...overrides,
    };
  }

  /** Adapts the shared diff fixture so the focused path is present. */
  function diffIncluding(path: string): PaginatedDiffResponse {
    const base = diffPage();
    return {
      ...base,
      files: base.files.map((file) => ({ ...file, path })),
      patches: base.patches.map((patch) => ({
        ...patch,
        path,
        patch: "@@ -1 +1 @@\n-old-line\n+new-line diff-marker-7f3a",
      })),
      has_more: false,
      next_cursor: null,
    };
  }

  function persistedTurn(overrides: Partial<Turn> = {}): Turn {
    return turnFixture({
      turn_id: "turn-file-change",
      status: "completed",
      started_at: 1,
      finished_at: 2,
      assistant_message: "done",
      ...overrides,
    });
  }

  function seedThread(tools: ToolCallProgress[]): FakeClient {
    const client = createFakeClient();
    seed(client, threadFixture({ title: "Session detail" }), [
      persistedTurn({ tool_calls: tools }),
    ]);
    return client;
  }

  function turnRoot(turnId: string): HTMLElement {
    const root = document.querySelector(
      `[data-turn-id="${turnId}"]`,
    ) as HTMLElement | null;
    expect(root, `turn row ${turnId}`).not.toBeNull();
    return root as HTMLElement;
  }

  function workLogSummaries(root: HTMLElement): HTMLElement[] {
    const byRole = within(root).queryAllByRole("button", {
      name: WORK_LOG_NAME,
    });
    if (byRole.length > 0) {
      return byRole;
    }
    return Array.from(
      root.querySelectorAll<HTMLElement>("[data-work-log-summary]"),
    );
  }

  async function openWorkLog(user: User, turnId: string): Promise<HTMLElement> {
    const root = turnRoot(turnId);
    const summaries = workLogSummaries(root);
    expect(
      summaries.length,
      `collapsed work-log summary for ${turnId}`,
    ).toBeGreaterThan(0);
    for (const summary of summaries) {
      await user.click(summary);
    }
    return root;
  }

  async function expandFileDiffRow(
    user: User,
    root: HTMLElement,
    path: string,
  ): Promise<void> {
    const editGroup = root.querySelector<HTMLElement>(
      '[data-tool-group="edit"]',
    );
    expect(editGroup, `edit group for ${path}`).not.toBeNull();
    const pathNode = (editGroup as HTMLElement).querySelector<HTMLElement>(
      `[title="${path}"]`,
    );
    expect(pathNode, `changed file row for ${path}`).not.toBeNull();
    const button = pathNode?.closest("button");
    expect(button, `expand button for ${path}`).not.toBeNull();
    await user.click(button as HTMLElement);
  }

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

  /** Accepts aria-current or an equivalent accessible current state on the row. */
  function focusedFileRow(
    drawer: HTMLElement,
    path: string,
  ): HTMLElement | null {
    const mentionsPath = (element: Element): boolean =>
      (element.getAttribute("aria-label") ?? "").includes(path) ||
      (element.getAttribute("title") ?? "").includes(path) ||
      (element.textContent ?? "").includes(path);
    const current = Array.from(
      drawer.querySelectorAll('[aria-current="true"]'),
    ).find(mentionsPath);
    if (current) return current as HTMLElement;
    const selected = Array.from(
      drawer.querySelectorAll('[aria-selected="true"]'),
    ).find(mentionsPath);
    return (selected as HTMLElement) ?? null;
  }

  it("AC-007 file-change evidence is inspectable and Open diff focuses the matching file row", async () => {
    const user = userEvent.setup();
    const client = seedThread([fileChangeTool()]);
    client.http.getDiff.mockResolvedValue(diffIncluding("src/app.ts"));

    renderApp(client);

    await openThread(user, "Session detail");
    const root = turnRoot("turn-file-change");
    expect(
      root,
      "diff text hidden while the work log is collapsed",
    ).not.toHaveTextContent(/diff-marker-7f3a/);
    await openWorkLog(user, "turn-file-change");
    await expandFileDiffRow(user, root, "src/app.ts");

    expect(root, "workspace-relative path").toHaveTextContent(/src\/app\.ts/);
    expect(root, "addition count").toHaveTextContent(/\+2/);
    expect(root, "deletion count").toHaveTextContent(/-1/);
    expect(root, "diff text").toHaveTextContent(/diff-marker-7f3a/);

    const openDiff = within(
      root.querySelector('[data-tool-group="edit"]') as HTMLElement,
    ).queryByRole("button", {
      name: /open diff/i,
    });
    expect(openDiff, "Open diff control").not.toBeNull();
    await user.click(openDiff as HTMLElement);

    const drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(drawer).getByRole("tab", { name: /review/i }),
      "review drawer on the Review tab",
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(drawer).getAllByText(/src\/app\.ts/).length,
      "file path in the diff surface",
    ).toBeGreaterThan(0);
    expect(
      focusedFileRow(drawer, "src/app.ts"),
      "focused file row",
    ).not.toBeNull();
  });

  it("AC-007 Open diff reports a file absent from the current diff", async () => {
    const user = userEvent.setup();
    const client = seedThread([
      fileChangeTool({
        tool_call_id: "change-missing",
        title: "Edit src/missing.ts",
        metadata: {
          files: [
            {
              path: "src/missing.ts",
              additions: 1,
              deletions: 0,
              diff: "@@ -0 +0 @@\n+absent-marker-9d2e",
            },
          ],
          todos: [],
        },
      }),
    ]);
    client.http.getDiff.mockResolvedValue(diffPage());

    renderApp(client);

    await openThread(user, "Session detail");
    const root = turnRoot("turn-file-change");
    await openWorkLog(user, "turn-file-change");
    await expandFileDiffRow(user, root, "src/missing.ts");

    const openDiff = within(
      root.querySelector('[data-tool-group="edit"]') as HTMLElement,
    ).queryByRole("button", {
      name: /open diff/i,
    });
    expect(openDiff, "Open diff control").not.toBeNull();
    await user.click(openDiff as HTMLElement);

    const drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(drawer).getByRole("tab", { name: /review/i }),
      "review drawer on the Review tab",
    ).toHaveAttribute("aria-selected", "true");
    expect(
      drawer,
      "explicit absent-from-current-diff message instead of an empty drawer",
    ).toHaveTextContent(
      /not in the current diff|absent from the (current )?diff|not found in the (current )?diff/i,
    );
  });

  it("REQ-006 a read tool's provider path renders workspace-relative and fetches that relative path", async () => {
    const user = userEvent.setup();
    const workspaceRoot = "/worktrees/braid/review";
    const client = seedThread([
      {
        tool_call_id: "read-file-path",
        name: "read",
        category: "file_read",
        title: "Read src/app.ts",
        status: "completed",
        output_preview: "file-path read content",
        blob_sha256: null,
        input: JSON.stringify({ file_path: `${workspaceRoot}/src/app.ts` }),
        metadata: { files: [], todos: [] },
      },
      {
        tool_call_id: "read-path",
        name: "read",
        category: "file_read",
        title: "Read src/util.ts",
        status: "completed",
        output_preview: "path read content",
        blob_sha256: null,
        input: JSON.stringify({ path: `${workspaceRoot}/src/util.ts` }),
        metadata: { files: [], todos: [] },
      },
    ]);

    renderApp(client);
    await openThread(user, "Session detail");
    const root = turnRoot("turn-file-change");
    await openWorkLog(user, "turn-file-change");

    for (const [title, relative] of [
      ["Read src/app.ts", "src/app.ts"],
      ["Read src/util.ts", "src/util.ts"],
    ] as const) {
      await expandEntry(user, title);
      expect(
        root.textContent ?? "",
        `${title} shows the workspace-relative path`,
      ).not.toContain(workspaceRoot);
      expect(root).toHaveTextContent(relative);
    }

    const firstEntry = root.querySelector(
      '[data-tool-call-id="read-file-path"]',
    ) as HTMLElement;
    await user.click(
      within(firstEntry).getByRole("button", { name: /load preview/i }),
    );
    await waitFor(() =>
      expect(client.http.getWorkspaceFile).toHaveBeenCalledWith(
        "ws-1",
        "src/app.ts",
      ),
    );
    expect(
      await within(firstEntry).findByText(/relative workspace preview body/i),
    ).toBeInTheDocument();

    const secondEntry = root.querySelector(
      '[data-tool-call-id="read-path"]',
    ) as HTMLElement;
    await user.click(
      within(secondEntry).getByRole("button", { name: /load preview/i }),
    );
    await waitFor(() =>
      expect(client.http.getWorkspaceFile).toHaveBeenCalledWith(
        "ws-1",
        "src/util.ts",
      ),
    );
  });

  it("AC-007 an edit tool's absolute provider path focuses the matching workspace-relative diff row", async () => {
    const user = userEvent.setup();
    const workspaceRoot = "/worktrees/braid/review";
    const client = seedThread([
      fileChangeTool({
        tool_call_id: "change-absolute",
        title: "Edit src/app.ts",
        input: JSON.stringify({ path: `${workspaceRoot}/src/app.ts` }),
        metadata: {
          files: [
            {
              path: `${workspaceRoot}/src/app.ts`,
              additions: 2,
              deletions: 1,
              diff: "@@ -1 +1 @@\n-old-line\n+new-line absolute-diff-marker",
            },
          ],
          todos: [],
        },
      }),
    ]);
    client.http.getDiff.mockResolvedValue(diffIncluding("src/app.ts"));

    renderApp(client);
    await openThread(user, "Session detail");
    const root = turnRoot("turn-file-change");
    await openWorkLog(user, "turn-file-change");
    await expandFileDiffRow(user, root, "src/app.ts");

    expect(root.textContent ?? "").not.toContain(workspaceRoot);
    expect(root, "workspace-relative changed path").toHaveTextContent(
      /src\/app\.ts/,
    );
    const openDiff = within(
      root.querySelector('[data-tool-group="edit"]') as HTMLElement,
    ).queryByRole("button", {
      name: /open diff/i,
    });
    expect(openDiff, "Open diff control").not.toBeNull();
    await user.click(openDiff as HTMLElement);

    const drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      focusedFileRow(drawer, "src/app.ts"),
      "focused workspace-relative file row",
    ).not.toBeNull();
    expect(drawer).not.toHaveTextContent(/not in the current diff/i);
  });

  it("REQ-005 expanded category rows show bounded preview or blob evidence without losing dedicated evidence", async () => {
    const user = userEvent.setup();
    const client = seedThread([
      {
        tool_call_id: "evidence-file-change",
        name: "edit",
        category: "file_change",
        title: "Evidence file change",
        status: "completed",
        output_preview: "file-change-output-marker",
        blob_sha256: null,
        metadata: { files: [], todos: [] },
      },
      {
        tool_call_id: "evidence-file-search",
        name: "search",
        category: "file_search",
        title: "Evidence file search",
        status: "completed",
        output_preview: "file-search-output-marker",
        blob_sha256: null,
        metadata: {
          search: { pattern: "needle-pattern", matches: [] },
          files: [],
          todos: [],
        },
      },
      {
        tool_call_id: "evidence-web-search",
        name: "web_search",
        category: "web_search",
        title: "Evidence web search",
        status: "completed",
        output_preview: "web-search-output-marker",
        blob_sha256: null,
        metadata: {
          web: { query: "web-query-marker", results: [] },
          files: [],
          todos: [],
        },
      },
      {
        tool_call_id: "evidence-web-fetch",
        name: "web_fetch",
        category: "web_fetch",
        title: "Evidence web fetch",
        status: "completed",
        output_preview: "web-fetch-output-marker",
        blob_sha256: null,
        metadata: {
          web: {
            url: "https://example.com/fetched",
            content: "dedicated fetched content",
            results: [],
          },
          files: [],
          todos: [],
        },
      },
      {
        tool_call_id: "evidence-todo",
        name: "todo",
        category: "todo_list",
        title: "Evidence todo list",
        status: "completed",
        output_preview: "todo-output-marker",
        blob_sha256: null,
        metadata: {
          files: [],
          todos: [{ text: "step one", status: "completed" }],
        },
      },
      {
        tool_call_id: "evidence-blob",
        name: "search",
        category: "file_search",
        title: "Evidence blob search",
        status: "completed",
        output_preview: null,
        blob_sha256: "blob-evidence-1",
        metadata: {
          search: { pattern: "blob-pattern", matches: [] },
          files: [],
          todos: [],
        },
      },
    ]);
    client.http.getBlob.mockResolvedValue(
      new Blob(["blob-evidence-result-marker"]),
    );

    renderApp(client);
    await openThread(user, "Session detail");
    const root = turnRoot("turn-file-change");
    await openWorkLog(user, "turn-file-change");

    for (const [title, marker] of [
      ["Evidence file change", "file-change-output-marker"],
      ["Evidence file search", "file-search-output-marker"],
      ["Evidence web search", "web-search-output-marker"],
      ["Evidence web fetch", "web-fetch-output-marker"],
      ["Evidence todo list", "todo-output-marker"],
    ] as const) {
      await expandEntry(user, title);
      expect(
        root,
        `${title} keeps its bounded output preview`,
      ).toHaveTextContent(marker);
    }

    // The dedicated typed evidence stays alongside the generic preview.
    expect(root).toHaveTextContent(/needle-pattern/);
    expect(root).toHaveTextContent(/web-query-marker/);
    expect(root).toHaveTextContent(/https:\/\/example\.com\/fetched/);
    expect(root).toHaveTextContent(/dedicated fetched content/);
    expect(root).toHaveTextContent(/step one/);

    await expandEntry(user, "Evidence blob search");
    const blobEntry = root.querySelector(
      '[data-tool-call-id="evidence-blob"]',
    ) as HTMLElement;
    await user.click(
      within(blobEntry).getByRole("button", { name: /expand output/i }),
    );
    await waitFor(() =>
      expect(client.http.getBlob).toHaveBeenCalledWith("blob-evidence-1"),
    );
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      await within(panel).findByText(/blob-evidence-result-marker/i),
    ).toBeInTheDocument();
  });
});

describe("session boundary dividers", () => {
  function timelineText(): string {
    return screen.getByTestId("virtual-timeline-scroll").textContent ?? "";
  }

  function commandTool(): ToolCallProgress {
    return {
      tool_call_id: "tool-command",
      name: "shell",
      category: "command",
      title: "Run tests",
      status: "completed",
      output_preview: null,
      blob_sha256: null,
      started_at: 1,
      finished_at: 2,
      metadata: null,
    };
  }

  function compactionActivity(
    overrides: Partial<Activity> & { payload?: unknown } = {},
  ): Activity {
    return {
      activity_id: "act-compaction",
      thread_id: "thread-1",
      turn_id: "turn-1",
      kind: "context_compaction",
      summary: "Context compacted",
      payload: {
        before_tokens: 120000,
        after_tokens: 24000,
        failed: false,
        reason: null,
      },
      created_at: 2,
      ...overrides,
    };
  }

  function handoffActivity(): Activity {
    return {
      activity_id: "act-handoff",
      thread_id: "thread-1",
      turn_id: "turn-2",
      kind: "handoff",
      summary: "Continuing from the portable summary",
      payload: {
        previous_provider: "codex",
        next_provider: "claude",
        source: "provider_fast",
        summary: "Portable summary of the prior turn",
      },
      created_at: 3,
    };
  }

  /** Whether an ancestor paints the divider in a centered layout. */
  function centered(element: HTMLElement): boolean {
    let node: HTMLElement | null = element;
    while (node) {
      const classes = typeof node.className === "string" ? node.className : "";
      if (/justify-center|items-center|text-center|mx-auto/.test(classes)) {
        return true;
      }
      node = node.parentElement;
    }
    return false;
  }

  /** Whether an ancestor paints a failure/danger tone. */
  function failureTone(element: HTMLElement): boolean {
    let node: HTMLElement | null = element;
    while (node) {
      const classes = typeof node.className === "string" ? node.className : "";
      if (/danger|destructive|error/i.test(classes)) {
        return true;
      }
      const tone =
        node.getAttribute("data-tone") ?? node.getAttribute("data-status");
      if (tone && /danger|error|failed/i.test(tone)) {
        return true;
      }
      node = node.parentElement;
    }
    return false;
  }

  it("AC-026 compaction renders a centered divider and stays out of the work summary", async () => {
    const { container } = render(
      <Timeline
        turns={[turnFixture({ tool_calls: [commandTool()] })]}
        activities={[compactionActivity()]}
        workspace={workspaceFixture()}
      />,
    );

    expect(await screen.findByText("prompt 0")).toBeInTheDocument();
    const text = timelineText();
    expect(text, "compaction summary").toMatch(/context compacted/i);
    expect(text, "before and after tokens").toMatch(
      /120000\s*(?:→|->)\s*24000/,
    );
    const compactionLabel = screen.getByText(/context compacted/i);
    expect(compactionLabel, "centered divider").toBeTruthy();
    expect(centered(compactionLabel), "centered layout").toBe(true);

    const summary = screen.getByRole("button", { name: /work log/i });
    const label = summary.getAttribute("aria-label") ?? "";
    expect(label, "the turn still counts one command").toContain("1 command");
    expect(label, "compaction adds no work category").not.toMatch(
      /compact|context/i,
    );
    expect(
      within(screen.getByTestId("virtual-timeline-scroll")).queryByRole(
        "button",
        { name: /compact|context/i },
      ),
      "no expand action on the compaction divider",
    ).toBeNull();
    expect(
      container.querySelectorAll('[data-testid="virtual-timeline-scroll"]'),
      "exactly one primary scroll container",
    ).toHaveLength(1);
  });

  it("AC-026 a failed compaction shows a failure tone with the reason", async () => {
    render(
      <Timeline
        turns={[turnFixture()]}
        activities={[
          compactionActivity({
            summary: "Context compaction failed",
            payload: {
              before_tokens: 120000,
              after_tokens: null,
              failed: true,
              reason: "Provider context window exceeded",
            },
          }),
        ]}
        workspace={workspaceFixture()}
      />,
    );

    expect(await screen.findByText("prompt 0")).toBeInTheDocument();
    expect(timelineText()).toMatch(/context compaction failed/i);
    const reason = await screen.findByText(/provider context window exceeded/i);
    expect(failureTone(reason), "failure tone on the divider").toBe(true);
    expect(
      screen.queryByRole("button", { name: /compact|context/i }),
      "no expand action on the failed divider",
    ).toBeNull();
  });

  it("AC-027 consecutive turns with a different model show an A → B divider", async () => {
    render(
      <Timeline
        turns={[
          turnFixture({
            turn_id: "turn-a",
            ordinal: 1,
            provider: "codex",
            model: "codex-model-A",
            reasoning_effort: "medium",
            user_message: { text: "first prompt", attachments: [] },
          }),
          turnFixture({
            turn_id: "turn-b",
            ordinal: 2,
            provider: "codex",
            model: "codex-model-B",
            reasoning_effort: "high",
            user_message: { text: "second prompt", attachments: [] },
          }),
        ]}
      />,
    );

    expect(await screen.findByText("first prompt")).toBeInTheDocument();
    expect(timelineText()).toMatch(
      /codex-model-A[\s\S]*?(?:→|->)[\s\S]*?codex-model-B/i,
    );
  });

  it("AC-027 a provider change keeps the existing handoff card", async () => {
    render(
      <Timeline
        turns={[
          turnFixture({
            turn_id: "turn-1",
            ordinal: 1,
            provider: "codex",
            model: "codex-model-1",
            user_message: { text: "first prompt", attachments: [] },
          }),
          turnFixture({
            turn_id: "turn-2",
            ordinal: 2,
            provider: "claude",
            model: "claude-model-1",
            user_message: { text: "second prompt", attachments: [] },
          }),
        ]}
        activities={[handoffActivity()]}
      />,
    );

    expect(await screen.findByText("first prompt")).toBeInTheDocument();
    expect(await screen.findByText("Provider handoff")).toBeInTheDocument();
    expect(timelineText()).toMatch(/codex[\s\S]*?(?:→|->)[\s\S]*?claude/i);
  });

  it("AC-027 identical provider, model and effort add no divider", async () => {
    render(
      <Timeline
        turns={[
          turnFixture({
            turn_id: "turn-1",
            ordinal: 1,
            provider: "codex",
            model: "codex-model-1",
            reasoning_effort: "medium",
            user_message: { text: "first prompt", attachments: [] },
          }),
          turnFixture({
            turn_id: "turn-2",
            ordinal: 2,
            provider: "codex",
            model: "codex-model-1",
            reasoning_effort: "medium",
            user_message: { text: "second prompt", attachments: [] },
          }),
        ]}
      />,
    );

    expect(await screen.findByText("first prompt")).toBeInTheDocument();
    expect(timelineText(), "no model-switch divider").not.toMatch(/→|->/);
  });
});

describe("large diff protection", () => {
  it("starts a >50 file changeset collapsed so only headers mount until expanded", async () => {
    const client = createFakeClient();
    const count = 60;
    client.http.getDiff.mockResolvedValue({
      files: Array.from({ length: count }, (_, index) => ({
        path: `src/file-${index}.ts`,
        additions: 1,
        deletions: 0,
      })),
      patches: Array.from({ length: count }, (_, index) => ({
        path: `src/file-${index}.ts`,
        patch: `@@ -1 +1,2 @@\n line\n+added ${index}`,
      })),
      next_cursor: null,
      has_more: false,
      total_files: count,
      total_additions: count,
      total_deletions: 0,
    });
    renderHarness(client);
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.length).toBeGreaterThan(0),
    );
    const toggles = await screen.findAllByRole("button", {
      name: /Toggle diff for src\/file-/,
    });
    expect(toggles).toHaveLength(count);
    expect(
      toggles.every(
        (toggle) => toggle.getAttribute("aria-expanded") === "false",
      ),
    ).toBe(true);
    expect(screen.queryByText("added 0")).toBeNull();

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Expand all" }));
    expect(screen.getByText("added 0")).toBeInTheDocument();
  });

  it("renders a >2000 line file in bounded chunks with a show-next control", async () => {
    const client = createFakeClient();
    const lineCount = 2100;
    const patch = [
      `@@ -1,${lineCount} +1,${lineCount} @@`,
      ...Array.from({ length: lineCount }, (_, index) => ` line ${index}`),
    ].join("\n");
    client.http.getDiff.mockResolvedValue({
      files: [{ path: "src/huge.ts", additions: 0, deletions: 0 }],
      patches: [{ path: "src/huge.ts", patch }],
      next_cursor: null,
      has_more: false,
      total_files: 1,
      total_additions: 0,
      total_deletions: 0,
    });
    renderHarness(client);
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.length).toBeGreaterThan(0),
    );
    expect(
      await screen.findByText("Showing 400 of 2100 lines"),
    ).toBeInTheDocument();
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: /Show next 400 lines/i }),
    );
    expect(
      await screen.findByText("Showing 800 of 2100 lines"),
    ).toBeInTheDocument();
  });
});
