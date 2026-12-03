import { createBraidStore } from "@braid/client-runtime";
import type {
  EventEnvelope,
  HostDescriptor,
  Project,
  Thread,
  ThreadSearchResult,
  Turn,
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
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";

const platformHarness = vi.hoisted(() => ({ mode: "web" as "tauri" | "web" }));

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
const NO_PROJECT_ID = "no-project";

function descriptor(): HostDescriptor {
  return {
    host_id: HOST_ID,
    display_name: "Local Host",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: 1,
    available_providers: [],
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

function noProjectProject(): Project {
  return {
    ...project(NO_PROJECT_ID, "No Project"),
    root_path: "/work/scratch",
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
    last_event_seq: 0,
    updated_at: 10,
    archived_at: null,
    ...overrides,
  };
}

function persistedTurn(threadId: string): Turn {
  return {
    turn_id: `turn-${threadId}`,
    thread_id: threadId,
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "codex-model",
    reasoning_effort: null,
    user_message: { text: "show the saved work", attachments: [] },
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
    assistant_message: "Persisted archived answer",
    reasoning_summary: null,
    tool_calls_summary: null,
    assistant_blob_sha256: null,
    overflow_blob_sha256: null,
  } as Turn;
}

function titleForThread(threadId: string, projectId: string): string {
  if (threadId === "thread-quasar") return "Quasar beta thread";
  if (threadId === "scratch-thread") return "Scratch thread";
  if (projectId === "proj-b") return "Beta thread";
  if (projectId === "proj-c") return "Gamma thread";
  return "Alpha thread";
}

function searchResult(
  threadId: string,
  projectId: string,
  title: string,
  matchKind: ThreadSearchResult["match_kind"],
  archivedAt: number | null = null,
): ThreadSearchResult {
  return {
    thread_id: threadId,
    project_id: projectId,
    title,
    match_kind: matchKind,
    archived_at: archivedAt,
    updated_at: 20,
  };
}

function createFakeClient() {
  const store = createBraidStore();
  const listeners = new Set<(envelope: EventEnvelope) => void>();
  const projectsByThread = new Map<string, string[]>();
  const submit = vi.fn(async (command: unknown) => {
    const record = command as Record<string, unknown>;
    if (record.method === "thread_create") {
      const created = thread({
        thread_id: `created-${submit.mock.calls.length}`,
        project_id: String(record.project_id),
        title: "Auth refactor",
      });
      store.applyEvent(HOST_ID, {
        seq: 100 + submit.mock.calls.length,
        stream_id: HOST_ID,
        event: { type: "thread_created", thread: created },
      });
      return {
        command_id: String(record.command_id ?? "cmd-1"),
        status: "accepted",
        data: created,
        error: null,
      };
    }
    return {
      command_id: String(record.command_id ?? "cmd-1"),
      status: "accepted",
      data: null,
      error: null,
    };
  });

  const client = {
    hostId: HOST_ID,
    store,
    submit,
    subscribeThread: vi.fn(async () => undefined),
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
      createProject: vi.fn(
        async (request: { name: string; root_path: string }) => ({
          ...project("proj-gamma", request.name),
          root_path: request.root_path,
        }),
      ),
      getNoProject: vi.fn(async () => null as Project | null),
      ensureNoProject: vi.fn(async () => noProjectProject()),
      listThreads: vi.fn(async (projectId: string) => {
        const rows = projectsByThread.get(projectId) ?? [];
        return rows.map((id) =>
          thread({
            thread_id: id,
            project_id: projectId,
            title: titleForThread(id, projectId),
          }),
        );
      }),
      listWorkspaces: vi.fn(async () => []),
      listTurns: vi.fn(async () => [] as Turn[]),
      listCheckpoints: vi.fn(async () => []),
      listArchivedThreads: vi.fn(async () => [] as Thread[]),
      searchThreads: vi.fn(
        async (_query: string, _projectIds?: string[], _limit?: number) => ({
          results: [] as ThreadSearchResult[],
        }),
      ),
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
  return { client, projectsByThread };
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
    committed_seq: 1,
    hot: null,
  });
}

function archiveViaEvent(client: FakeClient, row: Thread): void {
  act(() => {
    client.store.applyEvent(client.hostId, {
      seq: 500,
      stream_id: `thread:${row.thread_id}`,
      event: {
        type: "thread_updated",
        thread: { ...row, archived_at: 500 },
      },
    });
  });
}

function renderApp(client: FakeClient) {
  return render(
    <AppProviders>
      <App client={client as unknown as AppClient} />
    </AppProviders>,
  );
}

async function sidebar(): Promise<HTMLElement> {
  return screen.findByRole("complementary", { name: /projects/i });
}

function searchbox(): HTMLElement {
  return screen.getByRole("searchbox", { name: "Search threads" });
}

function toolbar(): HTMLElement {
  return screen.getByTestId("sidebar-toolbar");
}

function listScroller(): HTMLElement {
  return screen.getByTestId("thread-list-scroll");
}

async function openFilter(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "Project filter" }));
  return screen.findByRole("dialog", { name: "Project filter" });
}

async function openViewMenu(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "View options" }));
  return screen.findByRole("menu", { name: "View options" });
}

function visibleThreadTitles(root: HTMLElement): string[] {
  return [...root.querySelectorAll("[data-thread-card]")].map(
    (card) => card.getAttribute("aria-label") ?? card.textContent ?? "",
  );
}

async function searchRows(): Promise<HTMLElement[]> {
  const list = await screen.findByRole("listbox", { name: "Search results" });
  return within(list).getAllByRole("option");
}

function dispatched(
  client: FakeClient,
  method: string,
): Record<string, unknown>[] {
  return client.submit.mock.calls
    .map(([command]) => command as Record<string, unknown>)
    .filter((record) => record.method === method);
}

async function lastSearchCall(client: FakeClient): Promise<unknown[]> {
  await waitFor(() => expect(client.http.searchThreads).toHaveBeenCalled());
  return client.http.searchThreads.mock.calls.at(-1) ?? [];
}

describe("Step 7 sidebar inbox search, filter and toolbar", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  it("debounces a trimmed query into one bounded host search and replaces the regular list", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set("proj-b", ["thread-b"]);
    client.http.searchThreads.mockResolvedValue({ results: [] });

    renderApp(client);
    const root = await sidebar();
    const input = searchbox();
    fireEvent.change(input, { target: { value: "q" } });
    fireEvent.change(input, { target: { value: "qu" } });
    fireEvent.change(input, { target: { value: "  quasar ledger  " } });

    const call = await lastSearchCall(client);
    expect(call[0]).toBe("quasar ledger");
    expect(call[2]).toBe(50);
    expect(client.http.searchThreads).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      const list = screen.getByRole("listbox", { name: "Search results" });
      expect(within(list).queryAllByRole("option")).toHaveLength(0);
      expect(
        within(list).getByText("No matching threads."),
      ).toBeInTheDocument();
    });
    expect(within(root).queryByText("Alpha thread")).toBeNull();
  });

  it("ignores whitespace-only queries without requesting or replacing the list", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    const root = await sidebar();
    fireEvent.change(searchbox(), { target: { value: "   " } });
    await new Promise((resolve) => setTimeout(resolve, 400));

    expect(client.http.searchThreads).not.toHaveBeenCalled();
    expect(within(root).getByText("Alpha thread")).toBeInTheDocument();
    expect(
      screen.queryByRole("listbox", { name: "Search results" }),
    ).toBeNull();
  });

  it("labels title and message matches, archived rows and projects, and caps results at 50", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.searchThreads.mockResolvedValue({
      results: [
        searchResult("title-1", "proj-a", "Title hit", "title"),
        searchResult("message-1", NO_PROJECT_ID, "Scratch hit", "message", 30),
        ...Array.from({ length: 58 }, (_, index) =>
          searchResult(`extra-${index}`, "proj-a", `Extra ${index}`, "message"),
        ),
      ],
    });

    renderApp(client);
    await sidebar();
    fireEvent.change(searchbox(), { target: { value: "quasar" } });
    const rows = await searchRows();

    expect(rows).toHaveLength(50);
    expect(rows[0]).toHaveAttribute("data-match-kind", "title");
    expect(rows[0]).toHaveAttribute("data-project-id", "proj-a");
    expect(rows[0]).toHaveTextContent("Alpha");
    expect(rows[1]).toHaveAttribute("data-match-kind", "message");
    expect(rows[1]).toHaveAttribute("data-archived", "true");
    expect(rows[1]).toHaveTextContent("No Project");
    expect(rows[1]).toHaveTextContent("Archived");
  });

  it("moves the highlight with arrows, opens with Enter and restores with Escape or clear", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.searchThreads.mockResolvedValue({
      results: [
        searchResult("first", "proj-a", "First hit", "title"),
        searchResult("second", "proj-a", "Second hit", "message"),
      ],
    });

    renderApp(client);
    await sidebar();
    const input = searchbox();
    fireEvent.change(input, { target: { value: "quasar" } });
    let rows = await searchRows();
    fireEvent.keyDown(input, { key: "ArrowDown" });
    await waitFor(() =>
      expect(rows[1]).toHaveAttribute("aria-selected", "true"),
    );
    fireEvent.keyDown(input, { key: "ArrowUp" });
    await waitFor(() =>
      expect(rows[0]).toHaveAttribute("aria-selected", "true"),
    );
    fireEvent.keyDown(input, { key: "Enter" });
    expect(within(await sidebar()).getByText("First hit")).toBeInTheDocument();

    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByRole("listbox", { name: "Search results" }),
      ).toBeNull(),
    );
    fireEvent.change(input, { target: { value: "again" } });
    rows = await searchRows();
    await user.click(screen.getByRole("button", { name: "Clear search" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("listbox", { name: "Search results" }),
      ).toBeNull(),
    );
    expect(rows).toHaveLength(2);
  });

  it("never lets a delayed older answer overwrite the newer query result", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    let resolveSlow:
      | ((value: { results: ThreadSearchResult[] }) => void)
      | null = null;
    client.http.searchThreads.mockImplementation(
      async (query: string, _projectIds?: string[], _limit?: number) => {
        if (query === "slow") {
          return new Promise((resolve) => {
            resolveSlow = resolve;
          });
        }
        return {
          results: [searchResult("fast-hit", "proj-a", "Fast hit", "title")],
        };
      },
    );

    renderApp(client);
    await sidebar();
    fireEvent.change(searchbox(), { target: { value: "slow" } });
    await waitFor(() => expect(client.http.searchThreads).toHaveBeenCalled());
    fireEvent.change(searchbox(), { target: { value: "fast" } });
    await waitFor(() =>
      expect(screen.getAllByText("Fast hit")).toHaveLength(1),
    );
    expect(resolveSlow).not.toBeNull();
    await act(async () => {
      resolveSlow?.({
        results: [searchResult("slow-hit", "proj-a", "Slow hit", "title")],
      });
    });

    await waitFor(() => expect(screen.queryByText("Slow hit")).toBeNull());
    expect(screen.getAllByText("Fast hit")).toHaveLength(1);
  });

  it("falls back to loaded titles on a peer without the search route", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    projectsByThread.set("proj-a", ["thread-alpha"]);
    projectsByThread.set("proj-b", ["thread-quasar"]);
    delete (client.http as Partial<typeof client.http>).searchThreads;

    renderApp(client);
    const root = await sidebar();
    await waitFor(() =>
      expect(within(root).getByText("Quasar beta thread")).toBeInTheDocument(),
    );
    fireEvent.change(searchbox(), { target: { value: "quasar" } });
    const rows = await searchRows();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-thread-id", "thread-quasar");
    expect(rows[0]).toHaveAttribute("data-match-kind", "title");
  });

  it("keeps the sidebar usable with no stale results when search is rejected", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);
    client.http.searchThreads.mockRejectedValue(new Error("404"));

    renderApp(client);
    const root = await sidebar();
    fireEvent.change(searchbox(), { target: { value: "boom" } });
    await waitFor(() => expect(client.http.searchThreads).toHaveBeenCalled());
    await waitFor(() =>
      expect(
        screen.queryByRole("listbox", { name: "Search results" }),
      ).toBeNull(),
    );
    expect(searchbox()).toBeEnabled();
    expect(within(root).getByText("Alpha thread")).toBeInTheDocument();
  });

  it("opens an archived search result's stored turns without unarchiving it", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    const archived = thread({
      thread_id: "archived-hit",
      project_id: "proj-a",
      title: "Archived quasar",
      archived_at: 30,
    });
    seedThread(client, archived, [persistedTurn("archived-hit")]);
    client.http.listArchivedThreads.mockResolvedValue([archived]);
    client.http.searchThreads.mockResolvedValue({
      results: [
        searchResult("archived-hit", "proj-a", "Archived quasar", "title", 30),
      ],
    });

    renderApp(client);
    await sidebar();
    fireEvent.change(searchbox(), { target: { value: "quasar" } });
    const rows = await searchRows();
    await user.click(rows[0]!);

    expect(
      await screen.findByText("Persisted archived answer"),
    ).toBeInTheDocument();
    expect(dispatched(client, "thread_unarchive")).toEqual([]);
  });

  it("filters inbox and folder views by one or several projects", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
      project("proj-c", "Gamma"),
    ]);
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set("proj-b", ["thread-b"]);
    projectsByThread.set("proj-c", ["thread-c"]);

    renderApp(client);
    const root = await sidebar();
    expect(visibleThreadTitles(root)).toEqual(
      expect.arrayContaining(["Alpha thread", "Beta thread", "Gamma thread"]),
    );
    const filter = await openFilter(user);
    expect(
      within(filter).getByRole("searchbox", { name: "Search projects" }),
    ).toBeInTheDocument();
    expect(
      within(filter).getByRole("option", { name: "All projects" }),
    ).toBeInTheDocument();
    await user.click(within(filter).getByRole("option", { name: "Alpha" }));
    fireEvent.click(within(filter).getByRole("option", { name: "Gamma" }), {
      metaKey: true,
    });

    expect(
      within(filter).getByRole("option", { name: "Alpha" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(filter).getByRole("option", { name: "Gamma" }),
    ).toHaveAttribute("aria-selected", "true");
    await waitFor(() => {
      expect(within(root).queryByText("Beta thread")).toBeNull();
      expect(within(root).getByText("Alpha thread")).toBeInTheDocument();
      expect(within(root).getByText("Gamma thread")).toBeInTheDocument();
    });

    const menu = await openViewMenu(user);
    await user.click(
      within(menu).getByRole("menuitemradio", { name: "Folders" }),
    );
    expect(within(root).queryByText("Beta thread")).toBeNull();
    expect(within(root).getByText("Alpha thread")).toBeInTheDocument();
  });

  it("narrows Archived to the filtered projects and restores it when cleared", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
      project("proj-c", "Gamma"),
    ]);
    const active = [
      thread({
        thread_id: "active-a",
        project_id: "proj-a",
        title: "Alpha active",
      }),
      thread({
        thread_id: "active-b",
        project_id: "proj-b",
        title: "Beta active",
      }),
      thread({
        thread_id: "active-c",
        project_id: "proj-c",
        title: "Gamma active",
      }),
    ];
    const archived = [
      thread({
        thread_id: "archived-a",
        project_id: "proj-a",
        title: "Alpha archived",
        archived_at: 40,
        updated_at: 40,
      }),
      thread({
        thread_id: "archived-b",
        project_id: "proj-b",
        title: "Beta archived",
        archived_at: 30,
        updated_at: 30,
      }),
      thread({
        thread_id: "archived-c",
        project_id: "proj-c",
        title: "Gamma archived",
        archived_at: 20,
        updated_at: 20,
      }),
    ];
    for (const row of [...active, ...archived]) {
      seedThread(client, row);
    }
    client.http.listArchivedThreads.mockResolvedValue(archived);

    renderApp(client);
    const root = await sidebar();
    const activeSection = await screen.findByRole("region", { name: "Active" });
    await waitFor(() =>
      expect(within(activeSection).getAllByRole("article")).toHaveLength(3),
    );
    expect(
      within(screen.getByRole("region", { name: "Archived" })).getAllByRole(
        "article",
      ),
    ).toHaveLength(3);

    let filter = await openFilter(user);
    await user.click(within(filter).getByRole("option", { name: "Alpha" }));
    fireEvent.click(within(filter).getByRole("option", { name: "Gamma" }), {
      metaKey: true,
    });
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Project filter" }),
      ).toBeNull(),
    );

    await waitFor(() =>
      expect(within(activeSection).getAllByRole("article")).toHaveLength(2),
    );
    expect(within(activeSection).getByText("Alpha active")).toBeInTheDocument();
    expect(within(activeSection).getByText("Gamma active")).toBeInTheDocument();
    expect(within(activeSection).queryByText("Beta active")).toBeNull();

    const filteredArchived = screen.getByRole("region", { name: "Archived" });
    const filteredArchivedIds = [
      ...filteredArchived.querySelectorAll("[data-thread-card]"),
    ].map((row) => row.getAttribute("data-thread-id"));
    expect(filteredArchivedIds).toEqual(
      expect.arrayContaining(["archived-a", "archived-c"]),
    );
    expect(filteredArchivedIds).not.toContain("archived-b");
    const filteredArchivedRow = filteredArchived.querySelector(
      '[data-thread-id="archived-a"]',
    );
    expect(filteredArchivedRow?.textContent ?? "").toContain("Alpha archived");
    expect(filteredArchivedRow?.textContent ?? "").not.toContain(
      "Archived thread",
    );
    expect(within(root).queryByText("Beta archived")).toBeNull();

    filter = await openFilter(user);
    await user.click(
      within(filter).getByRole("option", { name: "All projects" }),
    );
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(within(activeSection).getAllByRole("article")).toHaveLength(3),
    );
    expect(within(activeSection).getByText("Beta active")).toBeInTheDocument();
    const restoredArchived = screen.getByRole("region", { name: "Archived" });
    await waitFor(() =>
      expect(
        [...restoredArchived.querySelectorAll("[data-thread-card]")].map(
          (row) => row.getAttribute("data-thread-id"),
        ),
      ).toEqual(expect.arrayContaining(["archived-b"])),
    );
  });

  it("reflects a committed archive in a filtered Archived projection", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    const live = thread({
      thread_id: "live-alpha",
      project_id: "proj-a",
      title: "Live alpha work",
    });
    const archived = [
      thread({
        thread_id: "archived-a",
        project_id: "proj-a",
        title: "Alpha archived",
        archived_at: 40,
        updated_at: 40,
      }),
      thread({
        thread_id: "archived-b",
        project_id: "proj-b",
        title: "Beta archived",
        archived_at: 30,
        updated_at: 30,
      }),
    ];
    seedThread(client, live);
    for (const row of archived) {
      seedThread(client, row);
    }
    client.http.listArchivedThreads.mockResolvedValue(archived);

    renderApp(client);
    await sidebar();
    const archivedRegion = await screen.findByRole("region", {
      name: "Archived",
    });
    await waitFor(() =>
      expect(
        archivedRegion.querySelector('[data-thread-id="archived-a"]'),
      ).not.toBeNull(),
    );

    const filter = await openFilter(user);
    await user.click(within(filter).getByRole("option", { name: "Alpha" }));
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Project filter" }),
      ).toBeNull(),
    );
    expect(
      archivedRegion.querySelector('[data-thread-id="archived-a"]')
        ?.textContent ?? "",
    ).toContain("Alpha archived");
    expect(
      archivedRegion.querySelector('[data-thread-id="archived-b"]'),
    ).toBeNull();

    archiveViaEvent(client, live);

    await waitFor(() => {
      const row = archivedRegion.querySelector('[data-thread-id="live-alpha"]');
      expect(row).not.toBeNull();
      expect(row?.textContent ?? "").toContain("Live alpha work");
    });
    expect(client.http.listArchivedThreads).toHaveBeenCalledTimes(1);
  });

  it("offers No Project only while that space has active threads", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set(NO_PROJECT_ID, ["scratch-thread"]);

    renderApp(client);
    const root = await sidebar();
    await waitFor(() =>
      expect(within(root).getByText("Scratch thread")).toBeInTheDocument(),
    );
    let filter = await openFilter(user);
    expect(
      within(filter).getByRole("option", { name: "No Project" }),
    ).toBeInTheDocument();
    await user.click(within(filter).getByRole("option", { name: "Alpha" }));
    expect(within(root).queryByText("Scratch thread")).toBeNull();
    await user.click(
      within(filter).getByRole("option", { name: "No Project" }),
    );
    expect(within(root).getByText("Scratch thread")).toBeInTheDocument();
    await user.keyboard("{Escape}");

    filter = await openFilter(user);
    await user.click(
      within(filter).getByRole("option", { name: "All projects" }),
    );
    await user.keyboard("{Escape}");

    archiveViaEvent(
      client,
      thread({
        thread_id: "scratch-thread",
        project_id: NO_PROJECT_ID,
        title: "Scratch thread",
      }),
    );
    projectsByThread.set(NO_PROJECT_ID, []);
    // The committed archive moves the row into the live Archived projection, so
    // it leaves the Active list instead of disappearing from the sidebar.
    const activeRegion = screen.getByRole("region", { name: "Active" });
    await waitFor(() =>
      expect(within(activeRegion).queryByText("Scratch thread")).toBeNull(),
    );
    expect(
      within(screen.getByRole("region", { name: "Archived" })).getByText(
        "Scratch thread",
      ),
    ).toBeInTheDocument();
    filter = await openFilter(user);
    expect(
      within(filter).queryByRole("option", { name: "No Project" }),
    ).toBeNull();
  });

  it("opens the existing registration dialog from the filter and shows the new project", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);

    renderApp(client);
    await sidebar();
    let filter = await openFilter(user);
    await user.click(
      within(filter).getByRole("button", { name: "Add project" }),
    );
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("New project")).toBeInTheDocument();
    await user.type(
      within(dialog).getByLabelText(/directory path/i),
      "/work/gamma",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create project" }),
    );

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith(
        expect.objectContaining({ name: "gamma", root_path: "/work/gamma" }),
      ),
    );
    filter = await openFilter(user);
    expect(
      within(filter).getByRole("option", { name: "gamma" }),
    ).toBeInTheDocument();
  });

  it("creates in the current project on plain and Shift clicks of New Thread", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    await sidebar();
    const create = screen.getByRole("button", { name: "New Thread" });
    expect(create).toBeEnabled();
    fireEvent.click(create);
    fireEvent.click(create, { shiftKey: true });
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(2),
    );
    expect(
      dispatched(client, "thread_create").map((entry) => entry.project_id),
    ).toEqual(["proj-a", "proj-a"]);
  });

  it("opens a project chooser when no project is current and creates in the chosen space", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    projectsByThread.set(NO_PROJECT_ID, ["scratch-thread"]);

    renderApp(client);
    await sidebar();
    await user.click(screen.getByRole("button", { name: "New Thread" }));
    const chooser = await screen.findByRole("dialog", {
      name: "Choose a project",
    });
    await user.click(
      within(chooser).getByRole("option", { name: "No Project" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]?.project_id).toBe(
      NO_PROJECT_ID,
    );
  });

  it("persists the view and Working shelf choices and restores them on a fresh render", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);

    const mounted = renderApp(client);
    await sidebar();
    let menu = await openViewMenu(user);
    await user.click(
      within(menu).getByRole("menuitemradio", { name: "Folders" }),
    );
    menu = await openViewMenu(user);
    await user.click(
      within(menu).getByRole("menuitemcheckbox", { name: "Working shelf" }),
    );

    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).toEqual(
      expect.objectContaining({
        sidebar: { mode: "folders", workingShelf: false },
      }),
    );
    mounted.unmount();
    renderApp(client);
    await sidebar();
    menu = await openViewMenu(user);
    expect(
      within(menu).getByRole("menuitemradio", { name: "Folders" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(menu).getByRole("menuitemcheckbox", { name: "Working shelf" }),
    ).toHaveAttribute("aria-checked", "false");
  });

  it("keeps search, filter and view controls fixed outside the scrolling thread list", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    await sidebar();
    const fixed = toolbar();
    const scroller = listScroller();
    expect(fixed).toHaveAttribute("data-fixed", "true");
    expect(scroller).toHaveAttribute("data-scroll", "true");
    expect(
      within(fixed).getByRole("searchbox", { name: "Search threads" }),
    ).toBeInTheDocument();
    expect(
      within(fixed).getByRole("button", { name: "Project filter" }),
    ).toBeInTheDocument();
    expect(
      within(fixed).getByRole("button", { name: "View options" }),
    ).toBeInTheDocument();
    expect(scroller.querySelector("[data-thread-card]")).not.toBeNull();
    expect(fixed.contains(scroller)).toBe(false);
  });

  it("loads every project's active threads and searches that full set", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
      project("proj-c", "Gamma"),
    ]);
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set("proj-b", ["thread-b"]);
    projectsByThread.set("proj-c", ["thread-c"]);
    client.http.searchThreads.mockResolvedValue({
      results: [searchResult("thread-c", "proj-c", "Gamma thread", "message")],
    });

    renderApp(client);
    const root = await sidebar();
    await waitFor(() => {
      expect(visibleThreadTitles(root)).toEqual(
        expect.arrayContaining(["Alpha thread", "Beta thread", "Gamma thread"]),
      );
    });
    expect(client.http.listThreads).toHaveBeenCalledWith("proj-a");
    expect(client.http.listThreads).toHaveBeenCalledWith("proj-b");
    expect(client.http.listThreads).toHaveBeenCalledWith("proj-c");
    fireEvent.change(searchbox(), { target: { value: "needle" } });
    const rows = await searchRows();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-thread-id", "thread-c");
    expect(rows[0]).toHaveTextContent("Gamma");
  });
});

/**
 * Step 8 observable contracts. The section containers use role `region` with
 * labels Pinned/Active/Working/Snoozed/Archived and `data-inbox-section`;
 * folder headers are buttons named `<project> folder` with `data-folder-header`
 * and `data-status-dot`; rows keep `[data-thread-card][data-thread-id]` and add
 * `data-status-dot`, `data-archived`, `data-snoozed` and `data-selected`.
 */
describe("Step 8 inbox sections, row interactions and snooze", () => {
  const BASE = 1_000_000;

  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  function arranged(overrides: Partial<Thread> = {}): Thread {
    return thread({
      updated_at: BASE,
      pinned_at: null,
      snoozed_until: null,
      title: String(overrides.thread_id ?? "row"),
      ...overrides,
    });
  }

  function seedRows(client: FakeClient, rows: Thread[]): void {
    for (const row of rows) {
      seedThread(client, row);
    }
  }

  function projectionClient(client: FakeClient): FakeClient {
    client.submit.mockImplementation(async (command: unknown) => {
      const record = command as Record<string, unknown>;
      const method = String(record.method ?? "");
      const id = String(record.thread_id ?? "");
      const arrangement = [
        "thread_pin",
        "thread_unpin",
        "thread_snooze",
        "thread_wake",
        "thread_archive",
        "thread_unarchive",
      ];
      if (arrangement.includes(method) && id) {
        const current = client.store
          .getState()
          .hosts[client.hostId]?.threads.find((item) => item.thread_id === id);
        if (current) {
          const updated: Thread = {
            ...current,
            pinned_at:
              method === "thread_pin"
                ? BASE
                : method === "thread_unpin"
                  ? null
                  : (current.pinned_at ?? null),
            snoozed_until:
              method === "thread_snooze"
                ? Number(record.snoozed_until)
                : method === "thread_wake"
                  ? null
                  : (current.snoozed_until ?? null),
            archived_at:
              method === "thread_archive"
                ? BASE
                : method === "thread_unarchive"
                  ? null
                  : (current.archived_at ?? null),
          };
          client.store.applyEvent(client.hostId, {
            seq: 900 + client.submit.mock.calls.length,
            stream_id: `thread:${id}`,
            event: { type: "thread_updated", thread: updated },
          });
        }
      }
      return {
        command_id: String(record.command_id ?? "cmd-1"),
        status: "accepted",
        data: null,
        error: null,
      };
    });
    return client;
  }

  function section(name: string): HTMLElement {
    return screen.getByRole("region", { name });
  }

  function card(id: string): HTMLElement {
    return document.querySelector(
      `[data-thread-card][data-thread-id="${id}"]`,
    ) as HTMLElement;
  }

  function inSection(name: string, id: string): boolean {
    return section(name).contains(card(id));
  }

  async function openSnooze(row: HTMLElement): Promise<HTMLElement> {
    const trigger = within(row).getByRole("button", { name: "Snooze thread" });
    fireEvent.click(trigger);
    return screen.findByRole("dialog", { name: "Snooze thread" });
  }

  it("renders named sections with counts and dots, and Archived reveals 10 then 25", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const rows = [
      arranged({ thread_id: "pinned", pinned_at: BASE }),
      arranged({ thread_id: "active" }),
      arranged({ thread_id: "working", status: "auth_required" }),
      arranged({ thread_id: "snoozed", snoozed_until: BASE + 60_000 }),
      ...Array.from({ length: 40 }, (_, index) =>
        arranged({
          thread_id: `archived-${index}`,
          archived_at: BASE,
          updated_at: index,
        }),
      ),
    ];
    seedRows(client, rows);
    renderApp(client);
    await sidebar();

    expect(section("Pinned")).toHaveAttribute("data-inbox-section", "pinned");
    expect(inSection("Pinned", "pinned")).toBe(true);
    expect(inSection("Active", "active")).toBe(true);
    expect(inSection("Working", "working")).toBe(true);
    expect(inSection("Snoozed", "snoozed")).toBe(true);
    expect(within(section("Working")).getByText(/1/)).toBeInTheDocument();
    expect(within(section("Archived")).getAllByRole("article")).toHaveLength(
      10,
    );
    expect(
      within(section("Archived")).getByRole("button", { name: "Archived" }),
    ).toHaveTextContent(/40/);
    expect(card("working")).toHaveAttribute("data-status-dot", "danger");

    await userEvent
      .setup()
      .click(
        within(section("Archived")).getByRole("button", { name: "Show more" }),
      );
    expect(within(section("Archived")).getAllByRole("article")).toHaveLength(
      35,
    );
  });

  it("renders the inbox as one flat newest-first list naming each row's project", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
      project("proj-c", "Gamma"),
    ]);
    client.http.listThreads.mockImplementation(async (projectId: string) => {
      if (projectId === "proj-a") {
        return [
          arranged({
            thread_id: "a-old",
            project_id: "proj-a",
            title: "old-one",
            updated_at: BASE - 200,
          }),
        ];
      }
      if (projectId === "proj-b") {
        return [
          arranged({
            thread_id: "b-new",
            project_id: "proj-b",
            title: "new-one",
            updated_at: BASE,
          }),
        ];
      }
      if (projectId === "proj-c") {
        return [
          arranged({
            thread_id: "c-mid",
            project_id: "proj-c",
            title: "mid-one",
            updated_at: BASE - 100,
          }),
        ];
      }
      return [];
    });

    renderApp(client);
    const active = await screen.findByRole("region", { name: "Active" });
    await waitFor(() =>
      expect(within(active).getAllByRole("article")).toHaveLength(3),
    );
    expect(
      within(active)
        .getAllByRole("article")
        .map((row) => row.getAttribute("data-thread-id")),
    ).toEqual(["b-new", "c-mid", "a-old"]);
    expect(card("b-new")).toHaveTextContent("Beta");
    expect(card("c-mid")).toHaveTextContent("Gamma");
    expect(card("a-old")).toHaveTextContent("Alpha");
    expect(active.querySelectorAll("[data-folder-header]")).toHaveLength(0);
    expect(
      within(active).queryByRole("button", { name: / folder$/ }),
    ).toBeNull();

    await user.click(screen.getByRole("button", { name: "View options" }));
    await user.click(
      within(
        await screen.findByRole("menu", { name: "View options" }),
      ).getByRole("menuitemradio", { name: "Folders" }),
    );
    expect(
      screen.getByRole("button", { name: "Alpha folder" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Beta folder" }),
    ).toBeInTheDocument();
  });

  it("folder headers report counts and the highest-priority dot with No Project last", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.getNoProject.mockResolvedValue({
      ...project(NO_PROJECT_ID, "No Project"),
    });
    seedRows(client, [
      arranged({
        thread_id: "a1",
        project_id: "proj-a",
        status: "working",
        updated_at: BASE + 200,
      }),
      arranged({
        thread_id: "a2",
        project_id: "proj-a",
        status: "auth_required",
        updated_at: BASE + 100,
      }),
      arranged({ thread_id: "b1", project_id: "proj-b" }),
      arranged({ thread_id: "s1", project_id: NO_PROJECT_ID }),
    ]);
    renderApp(client);
    await sidebar();
    await user.click(screen.getByRole("button", { name: "View options" }));
    await user.click(
      within(
        await screen.findByRole("menu", { name: "View options" }),
      ).getByRole("menuitemradio", { name: "Folders" }),
    );

    const alpha = screen.getByRole("button", { name: "Alpha folder" });
    expect(alpha).toHaveAttribute("data-status-dot", "danger");
    expect(alpha).toHaveTextContent("2");
    await waitFor(() => {
      const rows = [
        ...(alpha.parentElement?.querySelectorAll("[data-thread-card]") ?? []),
      ];
      expect(rows.map((row) => row.getAttribute("data-thread-id"))).toEqual([
        "a1",
        "a2",
      ]);
    });
    expect(screen.getByRole("button", { name: "Beta folder" })).toHaveAttribute(
      "data-status-dot",
      "none",
    );
    const headers = [...document.querySelectorAll("[data-folder-header]")];
    expect(headers.at(-1)).toHaveAttribute("aria-label", "No Project folder");
    expect(screen.queryByRole("region", { name: "Working" })).toBeNull();
  });

  it("shows project, status dot and markers without branch, PR or issue badges", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "ar", archived_at: BASE }),
      arranged({ thread_id: "sz", snoozed_until: BASE + 60_000 }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("ar")).not.toBeNull());

    expect(card("ar")).toHaveAttribute("data-archived", "true");
    expect(card("ar")).toHaveTextContent("Archived");
    expect(card("sz")).toHaveAttribute("data-snoozed", "true");
    expect(card("sz")).toHaveTextContent("Snoozed");
    expect(within(root).getAllByText("Alpha").length).toBeGreaterThan(0);
    expect(root.textContent).not.toMatch(/branch|pull request|issue/i);
  });

  it("opens on click, toggles on Cmd/Ctrl click and extends a Shift range", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "one" }),
      arranged({ thread_id: "two" }),
      arranged({ thread_id: "three" }),
      arranged({ thread_id: "four" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("four")).not.toBeNull());

    fireEvent.click(within(card("one")).getByRole("button", { name: "one" }));
    expect(within(root).getAllByText("one").length).toBeGreaterThan(0);
    expect(
      await screen.findByPlaceholderText(
        "Ask anything, @ to mention, / for actions",
      ),
    ).toBeInTheDocument();

    fireEvent.click(card("two"), { metaKey: true });
    expect(card("two")).toHaveAttribute("data-selected", "true");
    fireEvent.click(card("four"), { shiftKey: true });
    for (const id of ["two", "three", "four"]) {
      expect(card(id)).toHaveAttribute("data-selected", "true");
    }
    expect(card("one")).not.toHaveAttribute("data-selected", "true");
  });

  it("exposes pin, snooze and archive actions on hover/focus and saves inline rename on Enter", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row" })]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    expect(
      within(card("row")).getByRole("button", { name: "Pin thread" }),
    ).toBeInTheDocument();
    expect(
      within(card("row")).getByRole("button", { name: "Snooze thread" }),
    ).toBeInTheDocument();
    expect(
      within(card("row")).getByRole("button", { name: "Archive thread" }),
    ).toBeInTheDocument();
    await user.click(
      within(card("row")).getByRole("button", { name: "Pin thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toHaveLength(1),
    );
    expect(inSection("Pinned", "row")).toBe(true);

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const input = screen.getByRole("textbox", { name: "Thread title" });
    await user.clear(input);
    await user.type(input, "Renamed title{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "thread_rename")[0]).toEqual(
        expect.objectContaining({ thread_id: "row", title: "Renamed title" }),
      ),
    );
  });

  it("right-click selects only an unselected row and offers batch actions for a selection", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "one" }),
      arranged({ thread_id: "two" }),
      arranged({ thread_id: "three" }),
    ]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("three")).not.toBeNull());

    fireEvent.click(card("one"), { metaKey: true });
    fireEvent.click(card("two"), { metaKey: true });
    fireEvent.contextMenu(card("two"));
    const batch = await screen.findByRole("menu", {
      name: "2 threads selected",
    });
    expect(
      within(batch).getByRole("menuitem", { name: /snooze/i }),
    ).toBeInTheDocument();
    expect(
      within(batch).getByRole("menuitem", { name: /archive/i }),
    ).toBeInTheDocument();
    fireEvent.keyDown(batch, { key: "Escape" });

    fireEvent.contextMenu(card("three"));
    const single = await screen.findByRole("menu", { name: "Thread actions" });
    expect(
      within(single).getByRole("menuitem", { name: "Rename" }),
    ).toBeInTheDocument();
    expect(card("three")).toHaveAttribute("data-selected", "true");
    expect(card("one")).not.toHaveAttribute("data-selected", "true");
    expect(card("two")).not.toHaveAttribute("data-selected", "true");
  });

  it("snooze accepts presets and future custom times, and rejects invalid times at the host", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "snooze" })]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("snooze")).not.toBeNull());

    let dialog = await openSnooze(card("snooze"));
    expect(
      within(dialog).getByRole("button", { name: "Tomorrow" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "Next week" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByLabelText("Custom wake time"),
    ).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Snooze" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_snooze")).toHaveLength(1),
    );
    expect(inSection("Snoozed", "snooze")).toBe(true);

    for (const timestamp of [
      BASE,
      BASE - 1,
      BASE + 10 * 365 * 24 * 3600_000 + 1,
    ]) {
      client.submit.mockImplementationOnce(async (command: unknown) => {
        throw new Error(
          "snooze time must be in the future and within ten years",
        );
      });
      dialog = await openSnooze(card("snooze"));
      fireEvent.change(within(dialog).getByLabelText("Custom wake time"), {
        target: { value: new Date(timestamp).toISOString().slice(0, 16) },
      });
      await user.click(within(dialog).getByRole("button", { name: "Snooze" }));
      expect(await screen.findByRole("alert")).toHaveTextContent(
        /future|ten years/i,
      );
    }
    expect(dispatched(client, "thread_snooze")).toHaveLength(1);
  });

  it("reclassifies an expired snooze on the minute tick without a wake command", async () => {
    const client = createFakeClient().client;
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "expiring", snoozed_until: BASE + 60_000 }),
    ]);
    const now = vi.spyOn(Date, "now").mockReturnValue(BASE);
    const realSetInterval = globalThis.setInterval;
    let tick: (() => void) | null = null;
    const intervals = vi
      .spyOn(globalThis, "setInterval")
      .mockImplementation((callback, ms, ...args) => {
        tick = callback as () => void;
        return realSetInterval(callback, ms, ...args);
      });
    try {
      renderApp(client);
      await sidebar();
      await waitFor(() => expect(inSection("Snoozed", "expiring")).toBe(true));

      now.mockReturnValue(BASE + 60_000);
      act(() => tick?.());
      expect(inSection("Active", "expiring")).toBe(true);
      expect(dispatched(client, "thread_wake")).toEqual([]);
    } finally {
      intervals.mockRestore();
      now.mockRestore();
    }
  });

  it("drag to Pinned pins and drag to Archived archives the selected set", async () => {
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "one" }),
      arranged({ thread_id: "two" }),
    ]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("two")).not.toBeNull());
    fireEvent.click(card("one"), { metaKey: true });
    fireEvent.click(card("two"), { metaKey: true });

    const transfer = () =>
      ({
        setData: vi.fn(),
        getData: vi.fn((type: string) =>
          type === "application/x-braid-threads"
            ? JSON.stringify(["one", "two"])
            : "",
        ),
        clearData: vi.fn(),
        effectAllowed: "move",
        dropEffect: "move",
        types: ["application/x-braid-threads"],
        files: [],
        items: [],
      }) as unknown as DataTransfer;
    const first = transfer();
    fireEvent.dragStart(card("one"), { dataTransfer: first });
    fireEvent.dragOver(section("Pinned"), { dataTransfer: first });
    fireEvent.drop(section("Pinned"), { dataTransfer: first });
    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toHaveLength(2),
    );
    expect(inSection("Pinned", "one")).toBe(true);
    expect(inSection("Pinned", "two")).toBe(true);

    const second = transfer();
    fireEvent.dragStart(card("one"), { dataTransfer: second });
    fireEvent.dragOver(section("Archived"), { dataTransfer: second });
    fireEvent.drop(section("Archived"), { dataTransfer: second });
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toHaveLength(2),
    );
    expect(inSection("Archived", "one")).toBe(true);
    expect(inSection("Archived", "two")).toBe(true);

    const beforeInert = dispatched(client, "thread_archive").length;
    const inert = transfer();
    fireEvent.dragStart(card("one"), { dataTransfer: inert });
    fireEvent.dragOver(section("Active"), { dataTransfer: inert });
    fireEvent.drop(section("Active"), { dataTransfer: inert });
    expect(dispatched(client, "thread_archive")).toHaveLength(beforeInert);
    expect(dispatched(client, "thread_pin")).toHaveLength(2);
  });

  it("shows an undo notice after a pin and undoes it with the footer action", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row" })]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Pin thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toHaveLength(1),
    );

    const notice = await within(root).findByRole("status");
    expect(notice).toHaveTextContent(/pinned 1 thread/i);
    await user.click(within(notice).getByRole("button", { name: "Undo" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_unpin")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_unpin")[0]).toEqual(
      expect.objectContaining({ thread_id: "row" }),
    );
    await waitFor(() => expect(within(root).queryByRole("status")).toBeNull());
  });

  it("undoes an archived thread with Mod+Z and clears the notice", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row" })]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Archive thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toHaveLength(1),
    );
    const notice = await within(root).findByRole("status");
    expect(notice).toHaveTextContent(/archived 1 thread/i);

    fireEvent.keyDown(document, { key: "z", metaKey: true });
    await waitFor(() =>
      expect(dispatched(client, "thread_unarchive")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_unarchive")[0]).toEqual(
      expect.objectContaining({ thread_id: "row" }),
    );
    expect(inSection("Active", "row")).toBe(true);
    await waitFor(() => expect(within(root).queryByRole("status")).toBeNull());
  });

  it("undoes a snooze with the inverse wake command", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row" })]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    const dialog = await openSnooze(card("row"));
    await user.click(within(dialog).getByRole("button", { name: "Snooze" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_snooze")).toHaveLength(1),
    );
    const notice = await within(root).findByRole("status");
    expect(notice).toHaveTextContent(/snoozed 1 thread/i);

    await user.click(within(notice).getByRole("button", { name: "Undo" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_wake")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_wake")[0]).toEqual(
      expect.objectContaining({ thread_id: "row" }),
    );
  });

  it("does not undo anything from an expired notice", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row" })]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Archive thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toHaveLength(1),
    );
    expect(await within(root).findByRole("status")).toHaveTextContent(
      /archived 1 thread/i,
    );

    const realNow = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(realNow + 9_000);
    try {
      fireEvent.keyDown(document, { key: "z", metaKey: true });
      expect(dispatched(client, "thread_unarchive")).toHaveLength(0);
      const stale = within(root).queryByRole("status");
      if (stale) {
        await user.click(within(stale).getByRole("button", { name: "Undo" }));
      }
      expect(dispatched(client, "thread_unarchive")).toHaveLength(0);
    } finally {
      clock.mockRestore();
    }
  });

  it("reports a rejected inverse instead of claiming the undo succeeded", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row" })]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Archive thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toHaveLength(1),
    );
    const notice = await within(root).findByRole("status");

    client.submit.mockImplementationOnce(async () => {
      throw new Error("thread is gone");
    });
    await user.click(within(notice).getByRole("button", { name: "Undo" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      /thread is gone/i,
    );
    expect(dispatched(client, "thread_unarchive")).toHaveLength(1);
    expect(within(root).queryByText(/unarchived/i)).toBeNull();
  });
});
