import { createBraidStore } from "@braid/client-runtime";
import type {
  EventEnvelope,
  HostDescriptor,
  Project,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import { makeHostDescriptor } from "./host-fixtures";

vi.mock("../platform", () => ({
  platformMode: "web",
  getPlatform: vi.fn(async () => ({
    mode: "web",
    getLocalHostEndpoint: vi.fn(async () => ({
      base_url: "http://127.0.0.1:1",
      ws_url: "ws://127.0.0.1:1/ws/rpc",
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

type AppClient = Parameters<typeof App>[0]["client"];
const HOST_ID = "local-host";

function descriptor(): HostDescriptor {
  return makeHostDescriptor({ host_id: HOST_ID });
}

function project(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-a",
    workspace_id: "ws-1",
    title: "Alpha thread",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 10,
    archived_at: null,
    ...overrides,
  };
}

function makeTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "failed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    reasoning_effort: null,
    user_message: { text: "Run the task", attachments: [] },
    usage: null,
    error_code: "provider_error",
    error_message: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: 1_700_000_012_000,
    assistant_message: null,
    reasoning_summary: null,
    assistant_blob_sha256: null,
    checkpoint_id: null,
    tool_calls: [],
    items: [],
    rolled_back_at: null,
    rolled_back_by_checkpoint_id: null,
    ...overrides,
  };
}

function createFakeClient() {
  const store = createBraidStore();
  const listeners = new Set<(envelope: EventEnvelope) => void>();
  const client = {
    hostId: HOST_ID,
    store,
    submit: vi.fn(async (command: Record<string, unknown>) => ({
      command_id: String(command.command_id ?? "cmd-1"),
      status: "accepted",
      data: null,
      error: null,
    })),
    subscribeThread: vi.fn(
      async (_threadId: string): Promise<unknown> => undefined,
    ),
    reconnect: vi.fn(async () => undefined),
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
      getProjectDefaults: vi.fn(async () => ({
        default_projects_dir: "/Users/dev/BraidProjects",
      })),
      getNoProject: vi.fn(async () => null as Project | null),
      ensureNoProject: vi.fn(async () => project("no-project", "No Project")),
      listThreads: vi.fn(async () => [] as Thread[]),
      listWorkspaces: vi.fn(async () => [] as Workspace[]),
      listTurns: vi.fn(async () => [] as Turn[]),
      listCheckpoints: vi.fn(async () => []),
      listArchivedThreads: vi.fn(async () => [] as Thread[]),
      searchThreads: vi.fn(async () => ({ results: [] })),
      listPtySessions: vi.fn(async () => []),
      closePtySession: vi.fn(async () => undefined),
      getDiff: vi.fn(async () => ({
        files: [],
        patches: [],
        next_cursor: null,
        has_more: false,
      })),
      listQuickActions: vi.fn(async () => ({
        workspace_id: "ws-1",
        actions: [],
        warnings: [],
        pending_approvals: [],
      })),
      createPtySession: vi.fn(async () => ({
        session_id: "pty-1",
        status: "running",
      })),
      listAttachments: vi.fn(async () => []),
      uploadAttachment: vi.fn(async () => {
        throw new Error("unused");
      }),
      getAttachment: vi.fn(async () => new Blob(["attachment"])),
      getBlob: vi.fn(async () => new Blob(["blob"])),
      pair: vi.fn(async () => ({
        token: "unused",
        token_id: "tok-1",
        device_name: "browser",
      })),
    },
  };
  return { client };
}

type FakeClient = ReturnType<typeof createFakeClient>["client"];

function seedThread(client: FakeClient, row: Thread, turns: Turn[] = []): void {
  client.store.applySnapshot(client.hostId, row.thread_id, {
    thread: row,
    turns,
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

function renderApp(client: FakeClient) {
  return render(
    <AppProviders>
      <App client={client as unknown as AppClient} />
    </AppProviders>,
  );
}

function card(id: string): HTMLElement {
  return document.querySelector(
    `[data-thread-card][data-thread-id="${id}"]`,
  ) as HTMLElement;
}

function stubClipboard() {
  const writeText = vi.fn(async (_text: string): Promise<void> => {});
  const original = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  return {
    writeText,
    restore: () => {
      if (original) {
        Object.defineProperty(navigator, "clipboard", original);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    },
  };
}

describe("sidebar error peek", () => {
  it("opens the peek from the error dot and supports enter, copy, Escape and outside click", async () => {
    const user = userEvent.setup();
    const clipboard = stubClipboard();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const finishedAt = 1_700_000_012_000;
    const failed = thread({
      thread_id: "err-thread",
      project_id: "proj-a",
      title: "Broken thread",
      status: "error",
    });
    seedThread(client, failed, [
      makeTurn({
        turn_id: "turn-1",
        thread_id: "err-thread",
        ordinal: 1,
        error_code: "provider_error",
        error_message: "Older failure that should not be shown",
        finished_at: 1_700_000_001_000,
      }),
      makeTurn({
        turn_id: "turn-2",
        thread_id: "err-thread",
        ordinal: 2,
        error_code: "provider_error",
        error_message: "Rate limit exceeded: retry later\nSecond line details",
        finished_at: finishedAt,
      }),
    ]);

    try {
      renderApp(client);
      await waitFor(() => expect(card("err-thread")).not.toBeNull());
      const row = card("err-thread");
      expect(screen.queryByTestId("thread-error-peek")).toBeNull();

      const dot = screen.getByRole("button", {
        name: /failure reason|error reason/i,
      });
      expect(dot).toHaveAttribute("data-testid", "thread-error-dot");
      // The affordance is a sibling button, not nested in the card's select button.
      expect(
        screen.getByRole("button", { name: "Broken thread" }).contains(dot),
      ).toBe(false);

      await user.click(dot);
      const peek = screen.getByTestId("thread-error-peek");
      expect(peek.textContent).toContain("Broken thread");
      expect(screen.getByTestId("thread-error-peek-reason").textContent).toBe(
        "Rate limit exceeded: retry later",
      );
      expect(screen.getByTestId("thread-error-peek-meta").textContent).toBe(
        `provider_error · Turn 2 · ${new Date(finishedAt).toISOString()}`,
      );
      expect(peek.textContent).not.toContain("Older failure");
      expect(peek.textContent).not.toContain("Second line details");
      // Opening the peek never selects the thread.
      expect(row).not.toHaveAttribute("aria-current", "true");

      await user.click(screen.getByRole("button", { name: "Copy reason" }));
      expect(clipboard.writeText).toHaveBeenLastCalledWith(
        "Rate limit exceeded: retry later",
      );

      await user.keyboard("{Escape}");
      await waitFor(() =>
        expect(screen.queryByTestId("thread-error-peek")).toBeNull(),
      );

      await user.click(dot);
      expect(screen.getByTestId("thread-error-peek")).toBeInTheDocument();
      await user.click(document.body);
      await waitFor(() =>
        expect(screen.queryByTestId("thread-error-peek")).toBeNull(),
      );

      await user.click(dot);
      expect(screen.getByTestId("thread-error-peek")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Open thread" }));
      await waitFor(() =>
        expect(screen.queryByTestId("thread-error-peek")).toBeNull(),
      );
      await waitFor(() =>
        expect(card("err-thread")).toHaveAttribute("aria-current", "true"),
      );
    } finally {
      clipboard.restore();
    }
  });

  it("renders no error peek affordance for non-error threads or error threads without a failed turn", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedThread(
      client,
      thread({
        thread_id: "idle-thread",
        project_id: "proj-a",
        title: "Healthy thread",
        status: "idle",
      }),
      [
        makeTurn({
          turn_id: "old-failed",
          thread_id: "idle-thread",
          ordinal: 1,
          error_message: "An old failure",
        }),
        makeTurn({
          turn_id: "ok-turn",
          thread_id: "idle-thread",
          ordinal: 2,
          status: "completed",
          error_code: null,
          error_message: null,
        }),
      ],
    );
    seedThread(
      client,
      thread({
        thread_id: "error-no-hint",
        project_id: "proj-a",
        title: "Bare error thread",
        status: "error",
      }),
      [
        makeTurn({
          turn_id: "completed-turn",
          thread_id: "error-no-hint",
          ordinal: 1,
          status: "completed",
          error_code: null,
          error_message: null,
        }),
      ],
    );

    renderApp(client);
    await waitFor(() => {
      expect(card("idle-thread")).not.toBeNull();
      expect(card("error-no-hint")).not.toBeNull();
    });

    expect(screen.queryByTestId("thread-error-dot")).toBeNull();
    expect(
      screen.queryByRole("button", { name: /failure reason|error reason/i }),
    ).toBeNull();
    expect(screen.queryByTestId("thread-error-peek")).toBeNull();

    const bareCard = card("error-no-hint");
    expect(bareCard).toHaveAttribute("data-status-dot", "danger");
    const signal = bareCard.querySelector('[data-status-signal="danger"]');
    expect(signal?.tagName).toBe("SPAN");
  });

  it("localizes the error peek fallback and updates when the language switches", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedThread(
      client,
      thread({
        thread_id: "err-thread",
        project_id: "proj-a",
        title: "Broken thread",
        status: "error",
      }),
      [
        makeTurn({
          turn_id: "turn-1",
          thread_id: "err-thread",
          ordinal: 1,
          error_code: null,
          error_message: null,
        }),
      ],
    );

    renderApp(client);
    await waitFor(() => expect(card("err-thread")).not.toBeNull());
    await user.click(screen.getByTestId("thread-error-dot"));
    expect(screen.getByTestId("thread-error-peek-reason").textContent).toBe(
      "The provider did not report a specific reason.",
    );

    act(() => {
      client.store.setPreferences({ language: "zh" });
    });
    await waitFor(() =>
      expect(screen.getByTestId("thread-error-peek-reason").textContent).toBe(
        "提供方未返回具体原因。",
      ),
    );
  });
});
