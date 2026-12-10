import type {
  Activity,
  Project,
  Thread,
  Workspace,
  WorktreeSetupAction,
  WorktreeSetupPayload,
} from "@braid/protocol-ts";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { FakeClient } from "./support/app-flow-harness";
import {
  asRecord,
  chooseLabelledOption,
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  hostDescriptor,
  noProjectProject,
  openThread,
  persistedTurn,
  platformHarness,
  project,
  renderApp,
  seedThread,
  thread,
  turn,
  workspaceFixture,
} from "./support/app-flow-harness";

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
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);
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
      within(workspace).getByRole("button", { name: "Stop" }),
    ).toBeInTheDocument();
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
