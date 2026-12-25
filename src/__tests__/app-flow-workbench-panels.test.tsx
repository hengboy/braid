import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  Activity,
  Project,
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

async function openFilesFromPalette(user: ReturnType<typeof userEvent.setup>) {
  await user.keyboard("{Meta>}k{/Meta}");
  const dialog = await screen.findByRole("dialog", {
    name: "Command palette",
  });
  await user.type(
    within(dialog).getByRole("combobox", { name: "Search commands" }),
    "open files",
  );
  await user.keyboard("{Enter}");
}

describe("WorkbenchPanel App integration (Step 4)", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("draft header omits Files and Workbench controls while command palette opens dynamic Files tab", async () => {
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

    // Files is offered for a draft targeting a registered project; right panel stays hidden until opened.
    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByRole("button", { name: "Files" })).toBeNull();
    expect(
      screen.queryByRole("button", { name: "New workbench tab" }),
    ).toBeNull();
    await openFilesFromPalette(user);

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

  it("isolates dynamic tabs per thread and restores each thread's tabs on return", async () => {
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
    await user.click(screen.getByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Switching to thread Two (which has no open tabs) hides the panel automatically.
    await user.click(screen.getByRole("button", { name: "Two" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );

    // Switching back to thread One restores its in-memory tabs.
    await user.click(screen.getByRole("button", { name: "One" }));
    const restored = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(restored).getByRole("tab", { name: "Files" }),
    ).toHaveAttribute("aria-selected", "true");
  });

  it("draft uses getProjectFile and thread uses getWorkspaceFile for single-file tabs", async () => {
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
    await openFilesFromPalette(user);
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await user.click(await within(panel).findByText("README.md"));
    expect(
      within(panel).getByRole("tab", { name: "README.md" }),
    ).toHaveAttribute("aria-selected", "true");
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
    // A thread workspace lists its worktree checkout, not the project root.
    client.http.listFs = vi.fn(async () => ({
      current_path: "/worktrees/braid/review",
      parent_path: null,
      roots: ["/worktrees/braid/review"],
      entries: [
        {
          name: "README.md",
          path: "/worktrees/braid/review/README.md",
          kind: "file",
        },
      ],
    }));
    await user.click(await screen.findByRole("button", { name: "One" }));
    // Thread One starts with no open tabs; open Files dynamically.
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    await user.click(await screen.findByRole("button", { name: "Files" }));
    const panel2 = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel2).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    // click file in thread context -> opens single-file tab backed by getWorkspaceFile
    const fileBtn = await within(panel2).findByText("README.md");
    await user.click(fileBtn);
    expect(
      within(panel2).getByRole("tab", { name: "README.md" }),
    ).toHaveAttribute("aria-selected", "true");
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

  it("AC-025 worktree setup card shows branch, base, path and every action status, and cancels the running action without a terminal tab", async () => {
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
        await screen.findByText(/npm install --frozen-lockfile/),
        "setup action commands",
      ).toBeInTheDocument();
      expect(
        screen.queryByText("braid/setup-card-4f2b"),
        "the timeline does not repeat the setup branch",
      ).toBeNull();
      expect(
        screen.queryByText(/\/worktrees\/braid\/setup-card-4f2b/),
        "the timeline does not repeat the worktree path",
      ).toBeNull();
      expect(screen.getByText(/pending approval/i)).toBeInTheDocument();
      expect(screen.getByText(/^succeeded$/i)).toBeInTheDocument();
      expect(screen.getByText(/^failed$/i)).toBeInTheDocument();
      expect(
        screen.getByText(/permission denied while preparing toolcache/i),
      ).toBeInTheDocument();
      expect(
        screen.queryByRole("button", { name: /open terminal/i }),
      ).toBeNull();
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

  it("AC-025 a worktree setup without actions leaves the timeline untouched", async () => {
    const client = createFakeClient();
    seedSetupThread(client);
    renderApp(client);
    await openThread("Worktree setup");
    expect(await screen.findByText("source ready")).toBeInTheDocument();
    act(() => {
      client.emit({
        seq: 24,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: worktreeSetupActivity([]),
        },
      });
      client.emit({
        seq: 25,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-settled",
            thread_id: "thread-1",
            turn_id: null,
            kind: "system",
            summary: "setup row settled",
            payload: null,
            created_at: 11,
          },
        },
      });
    });

    await screen.findByText("setup row settled");
    const timeline = document.querySelector(
      '[data-testid="virtual-timeline-scroll"]',
    ) as HTMLElement;
    expect(within(timeline).queryByText("Worktree setup")).toBeNull();
    expect(within(timeline).queryByText(/\/worktrees\//)).toBeNull();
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

      expect(await screen.findByText(/npm run verify/)).toBeInTheDocument();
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

  it("AC-025 Show tail toggles and closes the retained setup PTY socket cleanly", async () => {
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

      const showTail = await screen.findByRole("button", {
        name: /show tail/i,
      });
      await user.click(showTail);
      await waitFor(() =>
        expect(
          RecordingWebSocket.instances.some((socket) =>
            socket.url.includes("/ws/pty/pty-setup-run"),
          ),
        ).toBe(true),
      );
      const firstSocket = RecordingWebSocket.instances.find((socket) =>
        socket.url.includes("/ws/pty/pty-setup-run"),
      );
      await user.click(screen.getByRole("button", { name: /hide tail/i }));
      expect(firstSocket?.readyState).toBe(3);
    } finally {
      vi.stubGlobal("WebSocket", originalWebSocket);
    }
  });

  it("AC-028 the source-side fork divider reopens the forked conversation", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const source = thread({ thread_id: "thread-1", title: "Auth refactor" });
    const target = thread({
      thread_id: "thread-fork",
      title: "Auth refactor (fork)",
      updated_at: 11,
      forked_from_thread_id: "thread-1",
    });
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([source, target]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "main",
        branch_name: "main",
        worktree_path: "/work/braid",
      }),
    ]);
    seedThread(client, source, {
      turns: [persistedTurn({ assistant_message: "source done" })],
    });

    renderApp(client);
    await openThread("Auth refactor");
    expect(await screen.findByText("source done")).toBeInTheDocument();

    client.emit({
      seq: 60,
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

    const openFork = await screen.findByRole("button", {
      name: /open fork/i,
    });
    await user.click(openFork);
    await waitFor(() =>
      expect(
        screen.getByRole("heading", { name: "Auth refactor (fork)" }),
      ).toBeInTheDocument(),
    );
  });
});

describe("home and thread shell", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("AC-013: home keeps the mark and copy and chooses a project from the picker", async () => {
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
        "Choose a project, describe the task, and let the agents work.",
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
    const chooseProject = within(workspace).getByRole("button", {
      name: /^choose project$/i,
    });
    expect(chooseProject).toBeEnabled();
    await user.click(chooseProject);

    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    expect(
      within(picker).getByRole("listbox", { name: "Projects" }),
    ).toBeInTheDocument();
    expect(
      within(picker).getByRole("option", { name: /^braid/ }),
    ).toBeInTheDocument();
    const search = within(picker).getByRole("combobox", {
      name: "Search projects",
    });
    await waitFor(() => expect(search).toHaveFocus());
    // The scratch No Project row leads the list, so the project is one down.
    await user.keyboard("{ArrowDown}{Enter}");

    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("braid"),
    );
    expect(
      within(workspace).getByText("What should we build in braid?"),
    ).toBeInTheDocument();
    expect(
      within(workspace).getByText(
        "Describe the task below and the agent will work in this project.",
      ),
    ).toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: /^choose project$/i }),
    ).toBeNull();

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
  });

  it("AC-013: home without projects makes Choose project primary and No Project secondary", async () => {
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
      name: /^choose project$/i,
    });
    // The empty-state entry is exactly `No Project`; the header's dashed
    // breadcrumb is `New thread in No Project`.
    const secondary = within(workspace).getByRole("button", {
      name: /^no project$/i,
    });
    expect(primary).toBeEnabled();
    expect(secondary).toBeEnabled();

    await user.click(primary);
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    expect(within(picker).getByText("No projects yet.")).toBeInTheDocument();
    expect(
      within(picker).getByRole("option", { name: "New project" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );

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
      await within(workspace).findByRole("button", { name: /^no project$/i }),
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
    expect(projectName.className.split(/\s+/)).not.toContain("hidden");
    expect(
      within(workspace).queryByRole("button", { name: "Fork conversation" }),
    ).toBeNull();
    expect(within(workspace).queryByTestId("thread-branch")).toBeNull();
    expect(within(workspace).queryByTestId("thread-worktree")).toBeNull();

    // The project entry shows the project name without a directory badge.
    const projectEntry = within(workspace).getByRole("button", {
      name: "New thread in braid",
    });
    expect(projectEntry.querySelector("[data-project-badge]")).toBeNull();
    expect(projectEntry.className.split(/\s+/)).toEqual(
      expect.arrayContaining(["text-sm", "text-muted-foreground"]),
    );

    expect(
      within(workspace).queryByTestId("session-context-shortcut-review"),
    ).toBeNull();
    expect(
      within(workspace).queryByRole("button", { name: "Review" }),
    ).toBeNull();
    const changesRow = within(workspace).getByTestId(
      "session-context-changes-open",
    );
    expect(changesRow).toHaveAttribute(
      "title",
      expect.stringContaining("Open in Review"),
    );
    // The title itself owns the rename action; the pencil button is gone.
    expect(
      within(workspace).getByRole("button", { name: "Rename thread" }),
    ).toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: "Stop" }),
    ).toBeInTheDocument();
  });

  it("AC-014: the title itself opens inline rename and Enter, Escape and blur decide the outcome", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client, { title: "Auth refactor" });

    renderApp(client);
    await openThread("Auth refactor");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });

    // A click on the heading's own button opens the editor; no separate pencil
    // control exists beside it.
    await user.click(
      within(workspace).getByRole("button", { name: "Rename thread" }),
    );
    const input = within(workspace).getByRole("textbox", {
      name: "Thread title",
    });
    expect(input).toHaveFocus();
    expect(
      within(workspace).queryByRole("button", { name: /^save$/i }),
    ).toBeNull();
    expect(
      within(workspace).queryByRole("button", { name: /^cancel$/i }),
    ).toBeNull();

    // Escape abandons the edit without a rename.
    await user.clear(input);
    await user.type(input, "Discarded{Escape}");
    expect(
      within(workspace).queryByRole("textbox", { name: "Thread title" }),
    ).toBeNull();
    expect(dispatched(client, "thread_rename")).toHaveLength(0);

    // Enter commits the new title.
    await user.click(
      within(workspace).getByRole("button", { name: "Rename thread" }),
    );
    await user.clear(
      within(workspace).getByRole("textbox", { name: "Thread title" }),
    );
    await user.type(
      within(workspace).getByRole("textbox", { name: "Thread title" }),
      "Renamed header{Enter}",
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_rename")).toEqual([
        expect.objectContaining({
          method: "thread_rename",
          title: "Renamed header",
        }),
      ]),
    );

    // Moving focus away commits too, and a blank or unchanged title sends
    // nothing.
    await user.click(
      within(workspace).getByRole("button", { name: "Rename thread" }),
    );
    const blurInput = within(workspace).getByRole("textbox", {
      name: "Thread title",
    });
    await user.clear(blurInput);
    await user.type(blurInput, "Renamed by blur");
    await user.click(
      within(workspace).getByTestId("session-context-host-status"),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_rename")).toHaveLength(2),
    );
    expect(dispatched(client, "thread_rename")[1]).toEqual(
      expect.objectContaining({ title: "Renamed by blur" }),
    );
  });

  it("AC-014: the draft top bar names the pending New Thread target, matching the composer below", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);

    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });

    // A startup draft targets No Project even though the navigation selection
    // falls back to the first known project; the bar must agree with the
    // composer's own project control and name the scratch space without a
    // directory badge.
    const projectEntry = await within(workspace).findByRole("button", {
      name: "New thread in No Project",
    });
    expect(
      within(workspace).queryByRole("button", {
        name: "New thread in braid",
      }),
    ).toBeNull();
    expect(projectEntry.querySelector("[data-project-badge]")).toBeNull();
  });

  it("AC-014: a sidebar project header click moves the draft top bar to that project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const active = thread();
    client.http.listThreads.mockResolvedValue([active]);
    seedThread(client, active);

    renderApp(client);
    // Collapsing the only project group through its header names that project
    // as the pending New Thread target without opening a conversation.
    const header = await waitFor(() => {
      const found = document.querySelector(
        '[data-folder-header][data-project-id="proj-1"]',
      );
      if (!(found instanceof HTMLElement)) {
        throw new Error("project header missing");
      }
      return found;
    });
    await user.click(header);
    await user.click(header);

    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: "New thread in braid" }),
      ).toBeInTheDocument(),
    );
  });

  it("AC-014: the hidden No Project space names the project without a folder icon in the header and the project name starts a new thread there", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockImplementation(async (projectId: string) =>
      projectId === NO_PROJECT_ID
        ? [thread({ project_id: NO_PROJECT_ID, title: "Scratch work" })]
        : [],
    );
    seedThread(
      client,
      { project_id: NO_PROJECT_ID, title: "Scratch work" },
      { turns: [persistedTurn()] },
    );

    renderApp(client);
    await openThread("Scratch work");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const projectEntry = within(workspace).getByRole("button", {
      name: "New thread in No Project",
    });
    expect(projectEntry).toHaveTextContent("No Project");
    expect(projectEntry.querySelector("[data-project-badge]")).toBeNull();

    // The project name is the sidebar project-group New Thread action.
    await user.click(projectEntry);
    await waitFor(() =>
      expect(dispatched(client, "thread_create")[0]?.project_id).toBe(
        NO_PROJECT_ID,
      ),
    );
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
    await openFilesFromPalette(user);
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(panel).toHaveAttribute("data-width", "expanded");
    await user.click(
      within(panel).getByRole("button", { name: "Restore panel" }),
    );
    expect(panel).toHaveAttribute("data-width", "compact");
    await user.click(
      within(panel).getByRole("button", { name: "Expand panel" }),
    );
    expect(panel).toHaveAttribute("data-width", "expanded");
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
    await openFilesFromPalette(user);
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
      within(panel).getByRole("tab", { name: "readme.md" }),
    ).toHaveAttribute("aria-selected", "true");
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

    await user.click(await screen.findByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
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
    expect(
      within(panel).getByRole("tab", { name: "hidden.rs" }),
    ).toHaveAttribute("aria-selected", "true");
  });
});
