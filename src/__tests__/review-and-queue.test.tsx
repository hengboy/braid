import {
  type BraidStoreApi,
  createBraidStore,
  HttpClient,
  type PtySocket,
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
  PullRequestRecord,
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
import { Terminal } from "@xterm/xterm";
import { type ComponentType, useEffect, useState } from "react";
import { beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import { AttachmentChip } from "../components/agentic/attachment-chip";
import { MessageBubble } from "../components/agentic/message-bubble";
import {
  WorkbenchPanel,
  type WorkbenchPanelProps,
  type WorkbenchSurface,
} from "../features/review";
import { Composer, type ComposerProps } from "../features/thread/Composer";
import { QueueBar } from "../features/thread/QueueBar";
import { PullRequestBadges } from "../features/thread/ThreadWorkspace";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";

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
  return {
    host_id: HOST,
    display_name: "Local",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "1",
    protocol_version: 1,
    min_compatible_protocol: 1,
    available_providers: [],
    capabilities: {
      supports_pty: true,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
      supports_sdk_bridge: false,
      supports_remote_fs: false,
      supports_diagnostics: false,
      supports_pr_sync: false,
      supports_handoff: false,
      supports_issue_sync: false,
    },
  };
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
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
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

function diffPage(after: string | null): PaginatedDiffResponse {
  const second = after !== null;
  return {
    files: [
      {
        path: second ? "src/b.ts" : "src/a.ts",
        additions: 2,
        deletions: 1,
      },
    ],
    patches: [
      {
        path: second ? "src/b.ts" : "src/a.ts",
        patch: `@@ -1 +1 @@\n-${second ? "old-b" : "old-a"}\n+${second ? "new-b" : "new-a"}`,
      },
    ],
    next_cursor: second ? null : "2",
    has_more: !second,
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
        diffPage(null),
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
  approvals?: unknown[];
  hot?: unknown;
  onCommand?: (command: AnyRecord) => void;
  onGetBlob?: (sha: string) => Promise<Blob>;
  activities?: Activity[];
  workspace?: Workspace | null;
  workspaceExclusive?: boolean;
};
type QueueProps = {
  thread: Thread;
  queuedTurns: Turn[];
  onCommand: (command: AnyRecord) => void;
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (id: string) => Promise<Blob>;
};
type AttachmentProps = {
  attachment: AttachmentInfo;
  getBlob: (id: string) => Promise<Blob>;
};
type DrawerProps = {
  open: boolean;
  client: FakeClient;
  projectId?: string;
  threadId?: string;
  workspace?: Workspace;
  tab: "diff" | "terminal" | "quick-actions" | "files";
  checkpointId?: string | null;
  workspaceExclusive?: boolean;
  checkpoints?: CheckpointRecord[];
  makeSocket?: (url: string, protocols: string[]) => PtySocket;
  onTabChange?: (tab: string) => void;
  onClose?: () => void;
  onCommand?: (command: AnyRecord) => void;
  capabilities?: HostCapabilities;
  focusPath?: string | null;
  terminalSessionId?: string | null;
  onTerminalSessionApplied?: () => void;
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
const Drawer = WorkbenchPanel as unknown as ComponentType<DrawerProps>;
const ComposerWithContext = Composer as unknown as ComponentType<
  ComposerProps & {
    contextChips?: { label: string; uri: string }[];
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
    const sidebarHeader = within(sidebar)
      .getByRole("button", { name: "Search threads" })
      .closest("header");
    if (!(sidebarHeader instanceof HTMLElement)) {
      throw new Error("sidebar header is missing");
    }
    expect(within(sidebarHeader).queryByText("Local")).not.toBeInTheDocument();
    expect(
      within(sidebarHeader).queryByTestId("host-readiness-dot"),
    ).not.toBeInTheDocument();
    expect(
      within(sidebarHeader).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();

    await openThread(user, "Queue audit");
    await user.click(screen.getByRole("button", { name: /review/i }));
    await user.click(await screen.findByRole("tab", { name: /diff/i }));
    await user.click(screen.getByRole("button", { name: /split/i }));
    const separators = screen.getAllByRole("separator");
    fireEvent.keyDown(separators[0] ?? document.body, { key: "ArrowRight" });

    const stored = preferences();
    expect(stored.drawer).toEqual(
      expect.objectContaining({ open: true, tab: "diff" }),
    );
    expect(stored.diff).toEqual(expect.objectContaining({ view: "split" }));
    expect(stored.layout).toBeDefined();
    expect(storedHasToken()).toBe(false);

    mounted.unmount();
    const reloaded = createFakeClient(createBraidStore());
    seed(reloaded);
    renderApp(reloaded);
    await openThread(user, "Queue audit");
    await user.click(await screen.findByRole("tab", { name: /diff/i }));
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
    const toggle = await screen.findByRole("checkbox", {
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
  });

  it("indexes user prompts in a rail, previews them and scrolls to the message", async () => {
    const user = userEvent.setup();
    const scrollTo = vi.fn();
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
      expect(popup.textContent).toContain("1 attachment");

      await user.click(dots[1] as HTMLElement);
      await waitFor(() => expect(scrollTo).toHaveBeenCalled());
    } finally {
      delete (HTMLElement.prototype as { scrollTo?: unknown }).scrollTo;
    }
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
      />,
    );

    expect(screen.getByText("first queued")).toBeInTheDocument();
    await user.click(screen.getAllByRole("button", { name: /edit/i })[0] ?? q1);
    const box = screen.getByRole("textbox", { name: /queued message/i });
    await user.clear(box);
    await user.type(box, "edited queued text");
    const file = new File(["body"], "notes.txt", { type: "text/plain" });
    await user.upload(screen.getByLabelText(/attach file/i), file);
    await user.click(screen.getByRole("button", { name: /save/i }));
    await waitFor(() =>
      expect(dispatched(client, "queued_turn_edit")[0]).toEqual(
        expect.objectContaining({
          turn_id: "q1",
          message: { text: "edited queued text", attachments: ["att-1"] },
        }),
      ),
    );

    await user.click(
      screen.getAllByRole("button", { name: /^cancel$/i })[0] ?? q1,
    );
    await user.click(screen.getByRole("button", { name: /move down/i }));
    await user.click(
      screen.getAllByRole("button", { name: /promote to steer/i })[0] ?? q1,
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

  it("attachment chips preview and download, revoking the object URL", async () => {
    const user = userEvent.setup();
    const getBlob = vi.fn(async () => new Blob(["preview body"]));
    const create = vi
      .mocked(URL.createObjectURL)
      .mockReturnValue("blob:preview-1");
    const revoke = vi.mocked(URL.revokeObjectURL);
    const mounted = render(
      <Chip attachment={attachmentFixture()} getBlob={getBlob} />,
    );

    await user.click(screen.getByRole("button", { name: /preview/i }));
    expect(await screen.findByText("preview body")).toBeInTheDocument();
    expect(getBlob).toHaveBeenCalledWith("att-1");
    expect(create).toHaveBeenCalled();
    expect(
      screen.getByRole("link", { name: /download/i }).getAttribute("download"),
    ).toBe("notes.txt");

    mounted.unmount();
    expect(revoke).toHaveBeenCalledWith("blob:preview-1");
  });

  it("context chips serialize as braid-ctx links in both directions", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    render(
      <ComposerWithContext
        thread={threadFixture()}
        running={false}
        onSubmit={onSubmit}
        contextChips={[{ label: "Design doc", uri: "braid-ctx://v1/ctx-1" }]}
      />,
    );
    await user.click(screen.getByRole("button", { name: /add context/i }));
    await user.click(
      await screen.findByRole("option", { name: /design doc/i }),
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: expect.stringContaining("[Design doc](braid-ctx://v1/ctx-1)"),
      }),
    );

    render(
      <MessageBubble
        author="user"
        text="See [Design doc](braid-ctx://v1/ctx-1) for details"
      />,
    );
    const link = await screen.findByRole("link", { name: "Design doc" });
    expect(link.getAttribute("href")).toBe("braid-ctx://v1/ctx-1");
  });

  it("diff tab paginates, toggles view and refreshes on file changes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.getDiff
      .mockResolvedValueOnce(diffPage(null))
      .mockResolvedValueOnce(diffPage("2"));
    renderDrawer(client);

    expect(await screen.findByText("src/a.ts")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /next page/i }));
    await waitFor(() =>
      expect(client.http.getDiff).toHaveBeenCalledWith(
        "proj-1",
        expect.objectContaining({ cursor: "2" }),
      ),
    );
    expect(await screen.findByText("src/b.ts")).toBeInTheDocument();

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
      screen.getByText(
        /file restore.*not available|restoring files.*disabled/i,
      ),
    ).toBeInTheDocument();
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

  it("terminal attaches the pty session and handles resize, exit and error", async () => {
    const client = createFakeClient();
    client.wsUrl = "ws://127.0.0.1:1/ws/rpc";
    const sent: string[] = [];
    let socket: PtySocket | null = null;
    const makeSocket = vi.fn((url: string): PtySocket => {
      expect(url).toBe("ws://127.0.0.1:1/ws/pty/pty-1");
      const stub: PtySocket = {
        readyState: 1,
        send: (data) => sent.push(String(data)),
        close: () => {},
      };
      stub.onopen?.();
      socket = stub;
      return stub;
    });
    renderDrawer(client, { tab: "terminal", makeSocket });

    await waitFor(() =>
      expect(client.http.createPtySession).toHaveBeenCalledWith("ws-1"),
    );
    expect(makeSocket.mock.calls[0]?.[0]).toBe("ws://127.0.0.1:1/ws/pty/pty-1");
    expect(
      document.querySelector(".xterm") !== null ||
        screen.queryByText(/terminal unavailable/i),
    ).toBeTruthy();

    fireEvent(window, new Event("resize"));
    await waitFor(() =>
      expect(
        sent.some((frame) => {
          try {
            return JSON.parse(frame).type === "resize";
          } catch {
            return false;
          }
        }),
      ).toBe(true),
    );

    act(() => {
      socket?.onmessage?.({
        data: JSON.stringify({ type: "exit", exit_code: 0 }),
      });
    });
    expect(await screen.findByText(/exited|exit code 0/i)).toBeInTheDocument();
    act(() => {
      socket?.onmessage?.({
        data: JSON.stringify({
          type: "error",
          code: "internal_error",
          message: "pty failed",
        }),
      });
    });
    expect(await screen.findByText(/pty failed/i)).toBeInTheDocument();
  });

  it("quick actions show trust badges, approvals and three-way responses", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const onTabChange = vi.fn();
    renderDrawer(client, { tab: "quick-actions", onTabChange });

    await waitFor(() =>
      expect(client.http.listQuickActions).toHaveBeenCalledWith(
        "proj-1",
        "ws-1",
      ),
    );
    expect(await screen.findByText(/untrusted config/i)).toBeInTheDocument();
    expect(screen.getAllByText(/trusted/i).length).toBeGreaterThan(0);
    expect(screen.getByText(/hash changed|hash_changed/i)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /run once/i }));
    await user.click(screen.getByRole("button", { name: /always trust/i }));
    await user.click(screen.getByRole("button", { name: /deny/i }));
    expect(
      dispatched(client, "action_approval_respond").map(
        (command) => command.outcome,
      ),
    ).toEqual(expect.arrayContaining(["allow_once", "trust_always", "denied"]));

    await user.click(screen.getByRole("button", { name: /^run tests$/i }));
    expect(dispatched(client, "quick_action_run")[0]).toEqual(
      expect.objectContaining({
        action_id: "act-trusted",
        workspace_id: "ws-1",
      }),
    );
    expect(onTabChange).toHaveBeenCalledWith("terminal");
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
        workspaceExclusive
      />,
    );

    expect(await screen.findByText("kept prompt")).toBeInTheDocument();
    expect(screen.queryByText("queued prompt")).not.toBeInTheDocument();
    expect(screen.getByText("skipped paths retained")).toBeInTheDocument();
    expect(screen.getByText("system notice")).toBeInTheDocument();
  });

  it("the timeline omits conversation-only restore without a checkpoint", async () => {
    render(
      <Timeline
        turns={[
          turnFixture({
            status: "completed",
            checkpoint_id: null,
            user_message: { text: "terminal prompt", attachments: [] },
          }),
        ]}
        workspace={workspaceFixture("worktree", "active")}
        workspaceExclusive={false}
      />,
    );
    expect(await screen.findByText("terminal prompt")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: /restore conversation to this turn/i,
      }),
    ).toBeNull();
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
      screen.getByText(/not available|exclusive|disabled/i),
    ).toBeInTheDocument();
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
    fireEvent.dragStart(items[2], { dataTransfer });
    fireEvent.dragOver(items[0], { dataTransfer });
    fireEvent.drop(items[0], { dataTransfer });

    await waitFor(() =>
      expect(dispatched(client, "queued_turn_reorder")[0]).toEqual(
        expect.objectContaining({ ordered_turn_ids: ["q3", "q1", "q2"] }),
      ),
    );
  });

  it("add context aggregates changed files, workspace and checkpoints with the drawer closed", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seed(client);
    client.http.getDiff.mockResolvedValue(diffPage(null));

    renderApp(client);
    await openThread(user, "Queue audit");
    const composer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    const insert = async (pattern: RegExp) => {
      await user.click(screen.getByRole("button", { name: /add context/i }));
      const option = (await screen.findAllByRole("option")).find((candidate) =>
        pattern.test(candidate.textContent ?? ""),
      );
      expect(option).toBeDefined();
      await user.click(option as HTMLElement);
    };
    await insert(/src\/a\.ts/);
    await insert(/ws-1|braid\/review/);
    await insert(/cp-42/);

    const value = (composer as HTMLTextAreaElement).value;
    expect(value).toContain("braid-ctx://v1/file/src/a.ts");
    expect(value).toContain("braid-ctx://v1/workspace/ws-1");
    expect(value).toContain("braid-ctx://v1/checkpoint/cp-42");
    expect(
      client.http.getDiff.mock.calls.some(
        ([, params]) => String(params?.workspace_id ?? "") === "ws-1",
      ),
    ).toBe(true);
  });

  it("add context validates manual paths and disables on inactive workspaces", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seed(client);
    client.http.getDiff.mockResolvedValue(diffPage(null));

    const mounted = renderApp(client);
    await openThread(user, "Queue audit");
    await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.click(
      await screen.findByRole("button", { name: /add context/i }),
    );
    const pathInput = await screen.findByLabelText(
      /relative path|context path|manual path/i,
    );
    for (const invalid of ["", "/etc/passwd", "../secret.txt"]) {
      await user.clear(pathInput);
      if (invalid) {
        await user.type(pathInput, invalid);
      }
      fireEvent.keyDown(pathInput, { key: "Enter" });
      expect(await screen.findByRole("alert")).toHaveTextContent(
        /relative|invalid|absolute/i,
      );
    }

    await user.clear(pathInput);
    await user.type(pathInput, "src/custom.ts");
    fireEvent.keyDown(pathInput, { key: "Enter" });
    expect(
      (
        screen.getByPlaceholderText(
          "Ask anything, @ to mention, / for actions",
        ) as HTMLTextAreaElement
      ).value,
    ).toContain("[src/custom.ts](braid-ctx://v1/file/src/custom.ts)");

    mounted.unmount();
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture("worktree", "cleaned"),
    ]);
    renderApp(client);
    await openThread(user, "Queue audit");
    expect(
      await screen.findByRole("button", { name: /add context/i }),
    ).toBeDisabled();
  });

  it("attachment chip downloads directly and previews by media type", async () => {
    const user = userEvent.setup();
    const create = vi
      .mocked(URL.createObjectURL)
      .mockReturnValue("blob:preview-1");
    const revoke = vi.mocked(URL.revokeObjectURL);
    const getBlob = vi.fn(
      async () => new Blob(["preview body"], { type: "text/plain" }),
    );

    const mounted = render(
      <Chip attachment={attachmentFixture()} getBlob={getBlob} />,
    );
    const download = screen.getByRole("link", { name: /download/i });
    expect(download).toHaveAttribute("download", "notes.txt");
    await user.click(download);
    expect(getBlob).toHaveBeenCalledWith("att-1");
    expect(create).toHaveBeenCalled();
    mounted.unmount();
    expect(revoke).toHaveBeenCalledWith("blob:preview-1");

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
    await user.click(screen.getByRole("button", { name: /preview/i }));
    expect(
      await screen.findByRole("img", { name: "shot.png" }),
    ).toHaveAttribute("src", "blob:preview-1");
    image.unmount();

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
    await user.click(screen.getByRole("button", { name: /preview/i }));
    expect(
      await screen.findByText(/cannot preview|not previewable/i),
    ).toBeInTheDocument();
    expect(screen.queryByText("preview body")).not.toBeInTheDocument();
    expect(screen.getByRole("link", { name: /download/i })).toBeInTheDocument();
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
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "first line{Shift>}{Enter}{/Shift}second line");
    expect(composer).toHaveValue("first line\nsecond line");
    expect(onSubmit).not.toHaveBeenCalled();
    await user.type(composer, "{Enter}");
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "first line\nsecond line" }),
    );
  });

  it("composer blocks submission on a read-only workspace", async () => {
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
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    fireEvent.keyDown(composer, { key: "Enter" });
    expect(onSubmit).not.toHaveBeenCalled();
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
        workspace={workspaceFixture("worktree", "cleaned")}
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

type SocketRecord = { url: string; protocols: string[] };

function socketHarness(records: SocketRecord[]) {
  const sockets: PtySocket[] = [];
  const makeSocket = vi.fn((url: string, protocols: string[]): PtySocket => {
    records.push({ url, protocols });
    const socket: PtySocket = {
      readyState: 1,
      send: () => {},
      close: () => {},
    };
    sockets.push(socket);
    return socket;
  });
  return { makeSocket, sockets };
}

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

  it("exports the WorkbenchPanel public surface types", () => {
    const surface: WorkbenchSurface = "files";
    const props: Partial<WorkbenchPanelProps> = { open: true, tab: surface };
    expect(props.tab).toBe("files");
  });

  it("renders workbench labels, tab order, and close action", async () => {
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
    const tablist = screen.getByRole("tablist", { name: "Workbench surfaces" });
    const tabs = within(tablist)
      .getAllByRole("tab")
      .map((t) => t.textContent?.trim());
    expect(tabs).toEqual(["Files", "Diff", "Terminal", "Quick actions"]);
    await userEvent.click(screen.getByRole("button", { name: "Close panel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    // section landmark exists
    expect(
      container.querySelector('[aria-label="Workbench panel"]'),
    ).not.toBeNull();
  });

  it("no thread: Files active, Diff/Quick actions disabled with explanation, Terminal disabled when PTY supported", async () => {
    const client = createFakeClient();
    render(
      <AppProviders>
        <Drawer
          open
          client={client}
          projectId="proj-1"
          tab="diff"
          capabilities={descriptor().capabilities}
          files={{
            root: "/work/braid",
            list: vi.fn(async () => fsResponse("/work/braid", [])),
            read: vi.fn(async () => new Blob(["x"], { type: "text/plain" })),
          }}
        />
      </AppProviders>,
    );

    const files = screen.getByRole("tab", { name: "Files" });
    const diff = screen.getByRole("tab", { name: "Diff" });
    const quick = screen.getByRole("tab", { name: "Quick actions" });
    const terminal = screen.getByRole("tab", { name: "Terminal" });
    expect(files).toHaveAttribute("aria-selected", "true");
    expect(diff).toHaveAttribute("aria-disabled", "true");
    expect(quick).toHaveAttribute("aria-disabled", "true");
    expect(terminal).toHaveAttribute("aria-disabled", "true");
    await userEvent.click(diff);
    expect(files).toHaveAttribute("aria-selected", "true");
    expect(
      screen.getByText("Diff and Quick actions need a thread."),
    ).toBeInTheDocument();
  });

  it("no thread and no PTY: Terminal absent, thread-only tabs still present but disabled", async () => {
    const client = createFakeClient();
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
            list: vi.fn(async () => fsResponse("/work/braid", [])),
            read: vi.fn(async () => new Blob(["x"], { type: "text/plain" })),
          }}
        />
      </AppProviders>,
    );
    expect(screen.queryByRole("tab", { name: "Terminal" })).toBeNull();
    expect(screen.getByRole("tab", { name: "Diff" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    expect(screen.getByRole("tab", { name: "Quick actions" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  it("with thread: activates requested available tab else Diff; stored terminal without PTY falls back to Diff", async () => {
    const client = createFakeClient();
    const { rerender } = renderHarness(client, {
      tab: "terminal",
      capabilities: { ...descriptor().capabilities, supports_pty: false },
    });
    expect(screen.getByRole("tab", { name: "Diff" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.queryByRole("tab", { name: "Terminal" })).toBeNull();

    rerender(
      harnessElement(client, {
        tab: "quick-actions",
        capabilities: descriptor().capabilities,
      }),
    );
    expect(screen.getByRole("tab", { name: "Quick actions" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("keyboard shortcuts D/T/Q/F switch only when available and focus not editable", async () => {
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

    const q = fireEvent.keyDown(window, { key: "q", cancelable: true });
    expect(q, "accepted shortcut prevents default").toBe(false);
    expect(screen.getByRole("tab", { name: "Quick actions" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(fireEvent.keyDown(window, { key: "t", cancelable: true })).toBe(
      false,
    );
    expect(screen.getByRole("tab", { name: "Terminal" })).toHaveAttribute(
      "aria-selected",
      "true",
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
    expect(screen.getByRole("tab", { name: "Diff" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // modifier chord ignored and not prevented
    expect(
      fireEvent.keyDown(window, { key: "f", ctrlKey: true, cancelable: true }),
    ).toBe(true);
    expect(screen.getByRole("tab", { name: "Diff" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // editable focus ignored and not prevented
    const input = document.createElement("input");
    document.body.appendChild(input);
    input.focus();
    expect(fireEvent.keyDown(input, { key: "f", cancelable: true })).toBe(true);
    expect(screen.getByRole("tab", { name: "Diff" })).toHaveAttribute(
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

    await userEvent.click(screen.getByText("pic.png"));
    const img = await screen.findByRole("img", { name: "pic.png" });
    expect(img).toBeInTheDocument();

    await userEvent.click(screen.getByText("bin.dat"));
    expect(
      await screen.findByText("Preview not available for this file type."),
    ).toBeInTheDocument();
    const download =
      screen.queryByRole("link", { name: "Download bin.dat" }) ??
      screen.queryByRole("button", { name: "Download bin.dat" });
    expect(download, "download control for opaque file").not.toBeNull();
    // no pre/img for octet-stream preview
    expect(screen.queryByRole("img", { name: "bin.dat" })).toBeNull();

    await userEvent.click(screen.getByText("big.txt"));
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
    for (const name of ["Files", "Diff", "Terminal", "Quick actions"]) {
      expect(within(header).getByRole("tab", { name })).toBeInTheDocument();
    }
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
    await waitFor(() =>
      expect(read).toHaveBeenCalledWith("/work/braid/app.ts"),
    );
    expect(
      await within(panel).findByText("preview:/work/braid/app.ts"),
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

describe("review drawer terminal, quick action and diff behavior", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("terminal forwards the pty token and reuses a running session without creating one", async () => {
    const client = createFakeClient();
    client.http.listPtySessions.mockResolvedValue([
      { session_id: "pty-retained", status: "running" },
    ]);
    const records: SocketRecord[] = [];
    renderHarness(client, {
      tab: "terminal",
      makeSocket: socketHarness(records).makeSocket,
    });

    await waitFor(() =>
      expect(client.http.listPtySessions).toHaveBeenCalledWith("ws-1"),
    );
    expect(client.http.createPtySession).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(
        records.some((record) => record.url.endsWith("/ws/pty/pty-retained")),
      ).toBe(true),
    );
    const retained = records.find((record) =>
      record.url.endsWith("pty-retained"),
    );
    expect(retained?.protocols).toEqual(
      expect.arrayContaining(["braid.v1", "auth.session-token"]),
    );
  });

  it("terminal session switcher attaches a chosen retained session including a quick action session", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.listPtySessions.mockResolvedValue([
      { session_id: "pty-shell", status: "running" },
      { session_id: "pty-action", status: "running" },
    ]);
    const records: SocketRecord[] = [];
    renderHarness(client, {
      tab: "terminal",
      makeSocket: socketHarness(records).makeSocket,
    });

    await waitFor(() =>
      expect(records.some((record) => record.url.endsWith("pty-shell"))).toBe(
        true,
      ),
    );
    await chooseDropdownValue(user, /session/i, "pty-action");
    await waitFor(() =>
      expect(records.some((record) => record.url.endsWith("pty-action"))).toBe(
        true,
      ),
    );
  });

  it("New terminal opens and attaches a fresh interactive shell", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.listPtySessions.mockResolvedValue([
      { session_id: "pty-old", status: "running" },
    ]);
    client.http.createPtySession.mockResolvedValue({
      session_id: "pty-fresh",
      status: "running",
    });
    const records: SocketRecord[] = [];
    renderHarness(client, {
      tab: "terminal",
      makeSocket: socketHarness(records).makeSocket,
    });

    await waitFor(() =>
      expect(records.some((record) => record.url.endsWith("pty-old"))).toBe(
        true,
      ),
    );
    await user.click(screen.getByRole("button", { name: /new terminal/i }));
    await waitFor(() =>
      expect(client.http.createPtySession).toHaveBeenCalledWith("ws-1"),
    );
    await waitFor(() =>
      expect(records.some((record) => record.url.endsWith("pty-fresh"))).toBe(
        true,
      ),
    );
  });

  it("Close terminal closes the attached pty session through the host", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.listPtySessions.mockResolvedValue([
      { session_id: "pty-close", status: "running" },
    ]);
    const records: SocketRecord[] = [];
    renderHarness(client, {
      tab: "terminal",
      makeSocket: socketHarness(records).makeSocket,
    });

    await waitFor(() =>
      expect(records.some((record) => record.url.endsWith("pty-close"))).toBe(
        true,
      ),
    );
    await user.click(screen.getByRole("button", { name: /close terminal/i }));
    await waitFor(() =>
      expect(client.http.closePtySession).toHaveBeenCalledWith("pty-close"),
    );
  });

  it("changing workspace and thread clears a stale quick action terminal session", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    const records: SocketRecord[] = [];
    const mounted = renderHarness(client, {
      tab: "quick-actions",
      makeSocket: socketHarness(records).makeSocket,
    });

    await user.click(
      await screen.findByRole("button", { name: /^run tests$/i }),
    );
    await waitFor(() =>
      expect(records.some((record) => record.url.endsWith("pty-1"))).toBe(true),
    );

    client.http.listPtySessions.mockResolvedValue([
      { session_id: "pty-next", status: "running" },
    ]);
    mounted.rerender(
      harnessElement(client, {
        tab: "terminal",
        threadId: "thread-2",
        workspace: { ...workspaceFixture(), workspace_id: "ws-2" },
        makeSocket: socketHarness(records).makeSocket,
      }),
    );

    const before = records.length;
    await waitFor(() =>
      expect(client.http.listPtySessions).toHaveBeenCalledWith("ws-2"),
    );
    await waitFor(() =>
      expect(
        records.slice(before).some((record) => record.url.endsWith("pty-next")),
      ).toBe(true),
    );
    expect(
      records.slice(before).some((record) => record.url.endsWith("pty-1")),
    ).toBe(false);
  });

  it("terminal stays read-only without creating a pty on gated workspaces", async () => {
    const cleanedClient = createFakeClient();
    const cleaned = renderHarness(cleanedClient, {
      tab: "terminal",
      workspace: workspaceFixture("worktree", "cleaned"),
      makeSocket: socketHarness([]).makeSocket,
    });
    expect(
      (await screen.findAllByText(/read.only|unavailable|disabled/i)).length,
    ).toBeGreaterThan(0);
    expect(cleanedClient.http.createPtySession).not.toHaveBeenCalled();
    cleaned.unmount();

    const noPtyClient = createFakeClient();
    const gated = descriptor();
    gated.capabilities.supports_pty = false;
    noPtyClient.store.setHostDescriptor(HOST, gated);
    renderHarness(noPtyClient, {
      tab: "terminal",
      makeSocket: socketHarness([]).makeSocket,
    });
    expect(
      (await screen.findAllByText(/pty|terminal/i)).length,
    ).toBeGreaterThan(0);
    expect(screen.getAllByText(/unavailable|disabled/i).length).toBeGreaterThan(
      0,
    );
    expect(noPtyClient.http.createPtySession).not.toHaveBeenCalled();
  });

  it("an approval-required action keeps Quick actions open with its pending card", async () => {
    const client = createFakeClient();
    client.http.listQuickActions.mockResolvedValue({
      ...quickActions(),
      pending_approvals: [],
    });
    client.submit.mockImplementationOnce(async (command) =>
      command.method === "quick_action_run"
        ? ({
            outcome: "approval_required",
            workspace_id: "ws-1",
            approval: pendingApproval(),
          } as unknown as AnyRecord)
        : bareResult(String(command.method), command),
    );
    const user = userEvent.setup();
    renderHarness(client, { tab: "quick-actions" });

    await user.click(
      await screen.findByRole("button", { name: /^run deploy$/i }),
    );
    expect(await screen.findByText("npm run test")).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /quick actions/i })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("Deny submits denied, drops the card on a store event and never opens Terminal", async () => {
    const client = createFakeClient();
    client.submit.mockImplementationOnce(async () => ({
      approval: { ...pendingApproval(), status: "denied" },
      workspace_id: "ws-1",
      pty_session_id: null,
    }));
    const onTabChange = vi.fn();
    const user = userEvent.setup();
    renderHarness(client, { tab: "quick-actions", onTabChange });

    await user.click(await screen.findByRole("button", { name: /^deny$/i }));
    await waitFor(() =>
      expect(dispatched(client, "action_approval_respond")[0]).toEqual(
        expect.objectContaining({ outcome: "denied" }),
      ),
    );
    act(() => {
      client.emit({
        seq: 3,
        stream_id: HOST,
        event: {
          type: "action_approval_resolved",
          approval: { ...pendingApproval(), status: "denied" },
          workspace_id: "ws-1",
          pty_session_id: null,
        },
      });
    });
    await waitFor(() =>
      expect(screen.queryByText("npm run test")).not.toBeInTheDocument(),
    );
    expect(onTabChange).not.toHaveBeenCalledWith("terminal");
  });

  it("approval responses attach the returned pty session and show its output", async () => {
    for (const [button, outcome] of [
      [/run once/i, "allow_once"],
      [/always trust/i, "trust_always"],
    ] as const) {
      const client = createFakeClient();
      const user = userEvent.setup();
      const records: SocketRecord[] = [];
      const sockets = socketHarness(records);
      const write = vi.spyOn(Terminal.prototype, "write");
      client.http.createPtySession.mockResolvedValue({
        session_id: "pty-fallback",
        status: "running",
      });
      client.submit.mockImplementationOnce(async () => ({
        approval: {
          ...pendingApproval(),
          status:
            outcome === "trust_always" ? "trusted_always" : "allowed_once",
        },
        workspace_id: "ws-1",
        pty_session_id: "pty-action-output",
      }));
      renderHarness(client, {
        tab: "quick-actions",
        makeSocket: sockets.makeSocket,
      });

      await user.click(await screen.findByRole("button", { name: button }));
      await waitFor(() =>
        expect(dispatched(client, "action_approval_respond")[0]).toEqual(
          expect.objectContaining({ outcome }),
        ),
      );
      await waitFor(() =>
        expect(
          records.some((record) => record.url.endsWith("pty-action-output")),
        ).toBe(true),
      );
      expect(client.http.createPtySession).not.toHaveBeenCalled();
      expect(
        records.some((record) => record.url.endsWith("pty-fallback")),
      ).toBe(false);
      act(() => {
        sockets.sockets.at(-1)?.onmessage?.({
          data: new Uint8Array(new TextEncoder().encode("action output\r\n")),
        });
      });
      await waitFor(() =>
        expect(
          write.mock.calls.some(([data]) =>
            new TextDecoder()
              .decode(data as Uint8Array)
              .includes("action output"),
          ),
        ).toBe(true),
      );
      write.mockRestore();
    }
  });

  it("an approval response without a pty session id stays on Quick actions", async () => {
    const client = createFakeClient();
    client.submit.mockImplementationOnce(async () => ({
      approval: { ...pendingApproval(), status: "allowed_once" },
      workspace_id: "ws-1",
      pty_session_id: null,
    }));
    const onTabChange = vi.fn();
    const user = userEvent.setup();
    renderHarness(client, { tab: "quick-actions", onTabChange });

    await user.click(await screen.findByRole("button", { name: /run once/i }));
    await waitFor(() =>
      expect(dispatched(client, "action_approval_respond")).toHaveLength(1),
    );
    expect(onTabChange).not.toHaveBeenCalledWith("terminal");
    expect(screen.getByRole("tab", { name: /quick actions/i })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("quick action trust badges refresh from store version updates without reload", async () => {
    const client = createFakeClient();
    renderHarness(client, { tab: "quick-actions" });
    expect(await screen.findByText(/hash changed/i)).toBeInTheDocument();

    const updated = quickActions();
    updated.actions = updated.actions.map((action) =>
      action.action_id === "act-changed"
        ? { ...action, trust: "trusted" }
        : action,
    );
    client.http.listQuickActions.mockResolvedValue(updated);
    act(() => {
      client.emit({
        seq: 4,
        stream_id: HOST,
        event: { type: "quick_actions_updated", workspace_id: "ws-1" },
      });
    });
    await waitFor(() =>
      expect(screen.queryByText(/hash changed/i)).not.toBeInTheDocument(),
    );
    expect(screen.getAllByText(/trusted/i).length).toBeGreaterThan(0);
  });

  it("a cleaned workspace waits for checkpoints and views history without live diff requests", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    seed(client);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture("worktree", "cleaned"),
    ]);
    client.http.listCheckpoints.mockResolvedValue(checkpointList());
    client.http.getDiff.mockResolvedValue(diffPage(null));
    renderApp(client);
    await openThread(user, "Queue audit");

    await waitFor(() =>
      expect(client.http.listCheckpoints).toHaveBeenCalledWith("thread-1"),
    );
    await user.click(await screen.findByRole("button", { name: /review/i }));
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

  it("switching checkpoint resets paging state and starts from the first page", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.http.getDiff
      .mockResolvedValueOnce(diffPage(null))
      .mockResolvedValueOnce(diffPage("2"));
    const mounted = renderHarness(client, {
      tab: "diff",
      checkpoints: checkpointList(),
    });

    expect(await screen.findByText("src/a.ts")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /next page/i }));
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.at(-1)?.[1]).toEqual(
        expect.objectContaining({ cursor: "2" }),
      ),
    );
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
    expect(client.http.getDiff.mock.calls.at(-1)?.[1]).not.toHaveProperty(
      "cursor",
    );
    expect(screen.queryByText(/diff was refreshed/i)).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /previous page/i }),
    ).toBeDisabled();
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

  it("the timeline restore trigger confirms affected skipped files and repeats the restore", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.submit.mockImplementationOnce(async () => ({
      confirmation_required: true,
      affected_skipped_files: ["assets/big.bin"],
      pre_rollback_checkpoint_id: null,
      rolled_back_turn_ids: [],
    }));
    render(
      <Timeline
        turns={[
          turnFixture({
            checkpoint_id: "cp-1",
            user_message: { text: "restore prompt", attachments: [] },
          }),
        ]}
        workspace={workspaceFixture()}
        workspaceExclusive
        onCommand={(command) => client.submit(command)}
      />,
    );

    await user.click(
      await screen.findByRole("button", { name: /restore checkpoint/i }),
    );
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("assets/big.bin");
    expect(dialog).toHaveTextContent(/untouched|overwrite|undone/i);
    await user.click(
      within(dialog).getByRole("button", { name: /confirm restore/i }),
    );
    await waitFor(() =>
      expect(
        dispatched(client, "checkpoint_restore").map(
          (command) => command.confirm_skipped_files,
        ),
      ).toEqual([false, true]),
    );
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

  it("diff file navigation shows recognizable filenames with full-path tooltips", async () => {
    const client = createFakeClient();
    renderHarness(client, { tab: "diff" });

    const nav = await screen.findByRole("navigation", {
      name: /changed files/i,
    });
    const entry = within(nav).getByRole("button", { name: /src\/a\.ts/i });
    expect(entry).toHaveTextContent(/a\.ts/i);
    expect(entry).toHaveAttribute("title", "src/a.ts");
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

  it("a failed quick action command surfaces a dismissible alert", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    client.submit.mockImplementationOnce(async () => {
      throw new Error("quick action RPC failed");
    });
    renderHarness(client, { tab: "quick-actions" });

    await user.click(
      await screen.findByRole("button", { name: /^run tests$/i }),
    );
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/quick action RPC failed/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() =>
      expect(screen.queryByRole("alert")).not.toBeInTheDocument(),
    );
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

/** Public behavior for linked Quick Actions, guarded queue edits and safe PR links. */
describe("quick actions, queued edits, undo feedback and safe PR links", () => {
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

  const unsafePr = (): PullRequestRecord => ({
    number: 1,
    title: "Unsafe PR",
    state: "open",
    head_branch: "feature",
    base_branch: "main",
    stack_order: 1,
    url: "javascript:alert(1)",
  });

  const safePr = (): PullRequestRecord => ({
    ...unsafePr(),
    number: 2,
    stack_order: 2,
    url: "https://github.com/org/repo/pull/1",
  });

  it("workspace switch drops stale quick actions before the new load settles", async () => {
    const client = createFakeClient();
    client.http.listQuickActions.mockResolvedValueOnce(quickActions());
    const mounted = renderHarness(client, { tab: "quick-actions" });
    expect(
      await screen.findByRole("button", { name: /^run tests$/i }),
    ).toBeInTheDocument();

    let settleNext: ((response: QuickActionsResponse) => void) | undefined;
    client.http.listQuickActions.mockImplementationOnce(
      () =>
        new Promise<QuickActionsResponse>((resolve) => {
          settleNext = resolve;
        }),
    );
    mounted.rerender(
      harnessElement(client, {
        tab: "quick-actions",
        workspace: { ...workspaceFixture(), workspace_id: "ws-2" },
      }),
    );
    await waitFor(() =>
      expect(client.http.listQuickActions).toHaveBeenCalledWith(
        "proj-1",
        "ws-2",
      ),
    );
    expect(
      screen.queryByRole("button", { name: /^run tests$/i }),
    ).not.toBeInTheDocument();
    settleNext?.({
      workspace_id: "ws-2",
      actions: [],
      warnings: [],
      pending_approvals: [],
    });
  });

  it("workspace switch clears a stale quick actions error", async () => {
    const client = createFakeClient();
    client.http.listQuickActions
      .mockRejectedValueOnce(new Error("workspace-one failed to load"))
      .mockResolvedValueOnce(quickActions());
    const mounted = renderHarness(client, { tab: "quick-actions" });
    expect(
      await screen.findByText("workspace-one failed to load"),
    ).toBeInTheDocument();
    mounted.rerender(
      harnessElement(client, {
        tab: "quick-actions",
        workspace: { ...workspaceFixture(), workspace_id: "ws-2" },
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByText("workspace-one failed to load"),
      ).not.toBeInTheDocument(),
    );
  });

  it("quick_action_run carries the selected thread id", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    renderHarness(client, { tab: "quick-actions" });
    await user.click(
      await screen.findByRole("button", { name: /^run tests$/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "quick_action_run")).toHaveLength(1),
    );
    expect(dispatched(client, "quick_action_run")[0]).toEqual(
      expect.objectContaining({
        method: "quick_action_run",
        project_id: "proj-1",
        workspace_id: "ws-1",
        thread_id: "thread-1",
        action_id: "act-trusted",
      }),
    );
  });

  it("disables an in-flight quick action so a double click dispatches once", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    let settleRun: ((value: AnyRecord) => void) | undefined;
    const inFlight = new Promise<AnyRecord>((resolve) => {
      settleRun = resolve;
    });
    const onCommand = vi.fn((command: AnyRecord) =>
      command.method === "quick_action_run" ? inFlight : client.submit(command),
    );
    const runCalls = () =>
      onCommand.mock.calls.filter(
        ([command]) => command.method === "quick_action_run",
      );
    renderHarness(client, { tab: "quick-actions", onCommand });

    await user.click(
      await screen.findByRole("button", { name: /^run tests$/i }),
    );
    expect(runCalls()).toHaveLength(1);
    expect(screen.getByRole("button", { name: /^run tests$/i })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: /^run tests$/i }));
    expect(runCalls()).toHaveLength(1);
    settleRun?.({});
  });

  it("action_approval_respond sends exactly approval_id and outcome", async () => {
    const client = createFakeClient();
    const user = userEvent.setup();
    renderHarness(client, { tab: "quick-actions" });
    await user.click(await screen.findByRole("button", { name: /^deny$/i }));
    await waitFor(() =>
      expect(dispatched(client, "action_approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "action_approval_respond")[0]).toEqual({
      method: "action_approval_respond",
      approval_id: "appr-1",
      outcome: "denied",
    });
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

  it("a javascript PR URL renders plain text without an anchor", () => {
    const { container } = render(
      <PullRequestBadges pullRequests={[unsafePr()]} onRefresh={() => {}} />,
    );
    expect(container.querySelector('a[href^="javascript:"]')).toBeNull();
    expect(screen.queryByRole("link", { name: "#1 open" })).toBeNull();
    expect(container).toHaveTextContent(/javascript:alert\(1\)|#1/);
  });

  it("an https PR URL renders an anchor with noopener noreferrer", () => {
    render(<PullRequestBadges pullRequests={[safePr()]} />);
    const link = screen.getByRole("link", { name: "#2 open" });
    expect(link).toHaveAttribute("href", "https://github.com/org/repo/pull/1");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
  });
});

/** Step 8 composer drop and per-thread batch application at the App boundary. */
describe("Step 8 composer references and partial batch results", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  const composerPlaceholder = "Ask anything, @ to mention, / for actions";

  function arrangementRow(
    threadId: string,
    overrides: Partial<Thread> = {},
  ): Thread {
    return threadFixture({
      thread_id: threadId,
      project_id: "proj-1",
      title: `${threadId} title`,
      pinned_at: null,
      snoozed_until: null,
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
        committed_seq: 1,
        hot: null,
      });
    }
    client.http.listTurns.mockResolvedValue([]);

    renderApp(client);
    const composer = (await screen.findByPlaceholderText(
      composerPlaceholder,
    )) as HTMLTextAreaElement;
    const transfer = dropTransfer(["ctx-one", "ctx-two"]);
    fireEvent.dragOver(composer, { dataTransfer: transfer });
    fireEvent.drop(composer, { dataTransfer: transfer });

    await waitFor(() => {
      expect(composer.value).toContain("braid-ctx://v1/thread/ctx-one");
      expect(composer.value).toContain("braid-ctx://v1/thread/ctx-two");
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
    const base = diffPage(null);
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

  function workLogSummary(root: HTMLElement): HTMLElement | null {
    return (
      within(root).queryByRole("button", { name: WORK_LOG_NAME }) ??
      (root.querySelector("[data-work-log-summary]") as HTMLElement | null)
    );
  }

  async function openWorkLog(user: User, turnId: string): Promise<HTMLElement> {
    const root = turnRoot(turnId);
    const summary = workLogSummary(root);
    expect(summary, `collapsed work-log summary for ${turnId}`).not.toBeNull();
    await user.click(summary as HTMLElement);
    return root;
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

    expect(
      await screen.findByText("Edit src/app.ts"),
      "file-change entry after expanding the work log",
    ).toBeInTheDocument();
    await expandEntry(user, "Edit src/app.ts");

    expect(root, "workspace-relative path").toHaveTextContent(/src\/app\.ts/);
    expect(root, "addition count").toHaveTextContent(/\+2/);
    expect(root, "deletion count").toHaveTextContent(/-1/);
    expect(root, "diff text").toHaveTextContent(/diff-marker-7f3a/);

    const openDiff = within(root).queryByRole("button", {
      name: /open diff/i,
    });
    expect(openDiff, "Open diff control").not.toBeNull();
    await user.click(openDiff as HTMLElement);

    const drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(drawer).getByRole("tab", { name: /diff/i }),
      "review drawer on the Diff tab",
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
    client.http.getDiff.mockResolvedValue(diffPage(null));

    renderApp(client);

    await openThread(user, "Session detail");
    const root = turnRoot("turn-file-change");
    await openWorkLog(user, "turn-file-change");
    await expandEntry(user, "Edit src/missing.ts");

    const openDiff = within(root).queryByRole("button", {
      name: /open diff/i,
    });
    expect(openDiff, "Open diff control").not.toBeNull();
    await user.click(openDiff as HTMLElement);

    const drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(drawer).getByRole("tab", { name: /diff/i }),
      "review drawer on the Diff tab",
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
    await expandEntry(user, "Edit src/app.ts");

    expect(root.textContent ?? "").not.toContain(workspaceRoot);
    expect(root, "workspace-relative changed path").toHaveTextContent(
      /src\/app\.ts/,
    );
    const openDiff = within(root).queryByRole("button", {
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
    expect(
      await within(blobEntry).findByText(/blob-evidence-result-marker/i),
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
