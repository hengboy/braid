import {
  type BraidStoreApi,
  createBraidStore,
  HttpClient,
  type PtySocket,
} from "@braid/client-runtime";
import type {
  ActionApproval,
  AttachmentInfo,
  EventEnvelope,
  HostDescriptor,
  PaginatedDiffResponse,
  Project,
  PtySessionInfo,
  QuickActionsResponse,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ComponentType } from "react";
import { beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import { AttachmentChip } from "../components/agentic/attachment-chip";
import { MessageBubble } from "../components/agentic/message-bubble";
import { ReviewDrawer } from "../features/review";
import { Composer, type ComposerProps } from "../features/thread/Composer";
import { QueueBar } from "../features/thread/QueueBar";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";

/** Public-surface contract tests for REQ-010 / REQ-011 (AC-017..AC-020). */
type AnyRecord = Record<string, unknown>;
type MockCall<A extends unknown[], R> = Mock<(...args: A) => R>;
type FakeClient = {
  hostId: string;
  wsUrl?: string;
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
    listTurns: MockCall<[], Promise<Turn[]>>;
    getBlob: MockCall<[string], Promise<Blob>>;
    pair: MockCall<[AnyRecord], Promise<AnyRecord>>;
    getDiff: MockCall<[string, AnyRecord?], Promise<PaginatedDiffResponse>>;
    listQuickActions: MockCall<
      [string, string?],
      Promise<QuickActionsResponse>
    >;
    getAttachment: MockCall<[string], Promise<Blob>>;
    uploadAttachment: MockCall<[File], Promise<AttachmentInfo>>;
    listAttachments: MockCall<[string], Promise<AttachmentInfo[]>>;
    createPtySession: MockCall<[string], Promise<PtySessionInfo>>;
  };
};

const HOST = "local-host";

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
  const submit = vi.fn(async (command: AnyRecord) => ({
    command_id: String(command.command_id ?? "cmd-1"),
    status: "accepted",
    data: null,
    error: null,
  }));
  const ptySession: PtySessionInfo = { session_id: "pty-1", status: "running" };
  return {
    hostId: HOST,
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
      listTurns: vi.fn(async () => []),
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
      uploadAttachment: vi.fn(async (_file: File) => attachmentFixture()),
      listAttachments: vi.fn(async (_threadId: string) => [
        attachmentFixture(),
      ]),
      createPtySession: vi.fn(async (_workspaceId: string) => ptySession),
    },
  };
}

function seed(client: FakeClient, thread = threadFixture()): void {
  client.store.setHostDescriptor(HOST, descriptor());
  client.store.setProjects(HOST, [projectFixture()]);
  client.store.setThreads(HOST, "proj-1", [thread]);
  client.store.applySnapshot(HOST, thread.thread_id, {
    thread,
    turns: [],
    queued_turns: [],
    approvals: [],
    committed_seq: 1,
    hot: null,
    action_approvals: [],
    attachments: [],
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
  projectId: string;
  threadId: string;
  workspace: Workspace;
  tab: "diff" | "terminal" | "quick-actions";
  checkpointId?: string | null;
  makeSocket?: (url: string, protocols: string[]) => PtySocket;
  onTabChange?: (tab: string) => void;
  onCommand?: (command: AnyRecord) => void;
};

const Timeline = VirtualTimeline as unknown as ComponentType<TimelineProps>;
const Queue = QueueBar as unknown as ComponentType<QueueProps>;
const Chip = AttachmentChip as unknown as ComponentType<AttachmentProps>;
const Drawer = ReviewDrawer as unknown as ComponentType<DrawerProps>;
const ComposerWithContext = Composer as unknown as ComponentType<
  ComposerProps & { contextChips?: { label: string; uri: string }[] }
>;

function renderApp(client: FakeClient) {
  return render(
    <AppProviders>
      <App client={client as never} />
    </AppProviders>,
  );
}

function renderDrawer(
  client: FakeClient,
  overrides: Partial<DrawerProps> = {},
) {
  return render(
    <Drawer
      open
      client={client}
      projectId="proj-1"
      threadId="thread-1"
      workspace={workspaceFixture()}
      tab="diff"
      onCommand={(command) => void client.submit(command)}
      {...overrides}
    />,
  );
}

describe("review workbench, queue and attachments", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("three-pane layout and drawer/diff preferences persist without tokens", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seed(client);

    const mounted = renderApp(client);
    expect(
      await screen.findByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("complementary", { name: /threads/i }),
    ).toBeInTheDocument();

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
    expect(
      await screen.findByRole("button", { name: /split/i, pressed: true }),
    ).toBeInTheDocument();
  });

  it("auto_worktree toggle calls updateProject", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    seed(client);

    renderApp(client);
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
    await user.click(screen.getByRole("button", { name: /promote to steer/i }));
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
        followUpBehavior="steer"
        onFollowUpChange={() => {}}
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
      <Drawer
        open
        client={client}
        projectId="proj-1"
        threadId="thread-1"
        workspace={workspaceFixture("main", "active")}
        tab="diff"
      />,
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
      <Drawer
        open
        client={client}
        projectId="proj-1"
        threadId="thread-1"
        workspace={workspaceFixture("worktree", "cleaned")}
        tab="diff"
        checkpointId="cp-1"
      />,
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
    renderDrawer(client, {
      workspace: { ...workspaceFixture(), base_branch: "main" },
    });

    await user.click(screen.getByRole("button", { name: /^merge$/i }));
    await user.click(screen.getByRole("button", { name: /^confirm$/i }));
    await user.click(screen.getByRole("button", { name: /^clean$/i }));
    await user.click(screen.getByRole("button", { name: /^confirm$/i }));
    await user.click(screen.getByRole("button", { name: /^restore$/i }));

    expect(dispatched(client, "workspace_merge")).toEqual([
      {
        method: "workspace_merge",
        project_id: "proj-1",
        workspace_id: "ws-1",
        merge_target_branch: "main",
      },
    ]);
    expect(dispatched(client, "workspace_clean")).toEqual([
      {
        method: "workspace_clean",
        project_id: "proj-1",
        workspace_id: "ws-1",
        force: false,
      },
    ]);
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
});
