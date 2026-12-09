/// <reference types="node" />
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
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
import {
  ARCHIVED_INITIAL_COUNT,
  ARCHIVED_PAGE_SIZE,
} from "../features/thread/thread-sections";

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
      getProjectDefaults: vi.fn(async () => ({
        default_projects_dir: "/Users/dev/BraidProjects",
      })),
      initProject: vi.fn(async (request: { name: string }) =>
        project("proj-created", request.name),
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

/** Opens a seeded sidebar row so thread-only surfaces become reachable. */
async function openThread(
  user: ReturnType<typeof userEvent.setup>,
  title: string,
): Promise<void> {
  await user.click(await screen.findByRole("button", { name: title }));
  await screen.findByRole("region", { name: "Thread workspace" });
}

function homeButton(): HTMLElement {
  return screen.getByRole("button", { name: "Braid home" });
}

function sidebar(): Promise<HTMLElement> {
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

function archivedRegion(): HTMLElement {
  return screen.getByRole("region", { name: "Archived" });
}

/** Archived starts collapsed, so row assertions reveal it first. */
function expandArchived(): void {
  const header = within(archivedRegion()).getByRole("button", {
    name: /^Archived\b/,
  });
  if (header.getAttribute("aria-expanded") === "false") {
    fireEvent.click(header);
  }
}

function threadWorkspace(): HTMLElement {
  return screen.getByRole("region", { name: "Thread workspace" });
}

function card(id: string): HTMLElement {
  return document.querySelector(
    `[data-thread-card][data-thread-id="${id}"]`,
  ) as HTMLElement;
}

async function openFilter(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "Project filter" }));
  return screen.findByRole("dialog", { name: "Project filter" });
}

/** Unified Add Project modal boundary shared by the sidebar entry tests. */
async function expectSourcesModal(dialog: HTMLElement): Promise<void> {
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
  for (const label of [
    "↑ ↓ Navigate",
    "Enter Select",
    "Backspace Back",
    "Esc Close",
  ]) {
    expect(dialog, label).toHaveTextContent(label);
  }
}

async function openLocalFolderView(
  user: ReturnType<typeof userEvent.setup>,
  dialog: HTMLElement,
): Promise<void> {
  await user.click(
    within(dialog).getByRole("option", { name: "Local folder" }),
  );
  expect(
    await within(dialog).findByRole("heading", {
      name: "Add existing project",
    }),
  ).toBeInTheDocument();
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

/**
 * The project-grouped contract uses `data-folder-header` buttons named by the
 * project, `data-inbox-section` regions for Snoozed/Archived, and rows carrying
 * `[data-thread-card][data-thread-id]`. Archived sits outside the scroll area.
 */
describe("project-grouped sidebar search and filter", () => {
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
    await waitFor(() =>
      expect(
        within(root).getByRole("button", { name: /^Alpha$/ }),
      ).toBeInTheDocument(),
    );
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
    expect(within(listScroller()).queryByText("Alpha thread")).toBeNull();
    expect(
      within(listScroller()).queryByRole("button", { name: /^Alpha$/ }),
    ).toBeNull();
    expect(archivedRegion()).toBeInTheDocument();
  });

  it("ignores whitespace-only queries without requesting or replacing the list", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    const list = listScroller();
    await within(list).findByRole("button", { name: /^Alpha$/ });
    fireEvent.change(searchbox(), { target: { value: "   " } });
    await new Promise((resolve) => setTimeout(resolve, 400));

    expect(client.http.searchThreads).not.toHaveBeenCalled();
    expect(within(list).getByText("Alpha thread")).toBeInTheDocument();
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
    expect(within(listScroller()).getByText("First hit")).toBeInTheDocument();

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
    const list = listScroller();
    await waitFor(() =>
      expect(within(list).getByText("Quasar beta thread")).toBeInTheDocument(),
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
    const list = listScroller();
    await within(list).findByRole("button", { name: /^Alpha$/ });
    fireEvent.change(searchbox(), { target: { value: "boom" } });
    await waitFor(() => expect(client.http.searchThreads).toHaveBeenCalled());
    await waitFor(() =>
      expect(
        screen.queryByRole("listbox", { name: "Search results" }),
      ).toBeNull(),
    );
    expect(searchbox()).toBeEnabled();
    expect(within(list).getByText("Alpha thread")).toBeInTheDocument();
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
    const firstRow = rows[0];
    expect(firstRow).toBeTruthy();
    if (firstRow) {
      await user.click(firstRow);
    }

    expect(
      await screen.findByText("Persisted archived answer"),
    ).toBeInTheDocument();
    expect(dispatched(client, "thread_unarchive")).toEqual([]);
  });

  it("filters project groups by one or several projects", async () => {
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
    const list = listScroller();
    await waitFor(() => {
      expect(
        within(list).getByRole("button", { name: /^Alpha$/ }),
      ).toBeInTheDocument();
      expect(
        within(list).getByRole("button", { name: /^Beta$/ }),
      ).toBeInTheDocument();
      expect(
        within(list).getByRole("button", { name: /^Gamma$/ }),
      ).toBeInTheDocument();
    });
    expect(visibleThreadTitles(list)).toEqual(
      expect.arrayContaining(["Alpha thread", "Beta thread", "Gamma thread"]),
    );
    // No legacy arrangement controls remain.
    expect(screen.queryByRole("button", { name: "View options" })).toBeNull();
    expect(screen.queryByRole("menuitemradio", { name: "Folders" })).toBeNull();
    expect(screen.queryByText("Working shelf")).toBeNull();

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
      expect(within(list).queryByText("Beta thread")).toBeNull();
      expect(within(list).getByText("Alpha thread")).toBeInTheDocument();
      expect(within(list).getByText("Gamma thread")).toBeInTheDocument();
      expect(within(list).queryByRole("button", { name: /^Beta$/ })).toBeNull();
    });
    // Archived stays fixed while filtering.
    expect(archivedRegion()).toBeInTheDocument();
  });

  it("narrows the live Archived projection to filtered projects and restores it", async () => {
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
    const list = listScroller();
    await within(list).findByRole("button", { name: /^Alpha$/ });
    await waitFor(() => {
      expect(list.querySelectorAll("[data-thread-card]")).toHaveLength(3);
    });
    expandArchived();
    const archivedRows = () =>
      [...archivedRegion().querySelectorAll("[data-thread-card]")].map((row) =>
        row.getAttribute("data-thread-id"),
      );
    await waitFor(() => expect(archivedRows()).toHaveLength(3));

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

    await waitFor(() => {
      expect(list.querySelectorAll("[data-thread-card]")).toHaveLength(2);
    });
    expect(within(list).getByText("Alpha active")).toBeInTheDocument();
    expect(within(list).getByText("Gamma active")).toBeInTheDocument();
    expect(within(list).queryByText("Beta active")).toBeNull();

    await waitFor(() =>
      expect(archivedRows()).toEqual(
        expect.arrayContaining(["archived-a", "archived-c"]),
      ),
    );
    expect(archivedRows()).not.toContain("archived-b");
    const filteredArchivedRow = archivedRegion().querySelector(
      '[data-thread-id="archived-a"]',
    );
    expect(filteredArchivedRow?.textContent ?? "").toContain("Alpha archived");
    expect(filteredArchivedRow?.textContent ?? "").not.toContain(
      "Archived thread",
    );

    filter = await openFilter(user);
    await user.click(
      within(filter).getByRole("option", { name: "All projects" }),
    );
    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(list.querySelectorAll("[data-thread-card]")).toHaveLength(3);
    });
    expect(within(list).getByText("Beta active")).toBeInTheDocument();
    await waitFor(() =>
      expect(archivedRows()).toEqual(expect.arrayContaining(["archived-b"])),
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
    const region = archivedRegion();
    expandArchived();
    await waitFor(() =>
      expect(
        region.querySelector('[data-thread-id="archived-a"]'),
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
      region.querySelector('[data-thread-id="archived-a"]')?.textContent ?? "",
    ).toContain("Alpha archived");
    expect(region.querySelector('[data-thread-id="archived-b"]')).toBeNull();

    archiveViaEvent(client, live);

    await waitFor(() => {
      const row = region.querySelector('[data-thread-id="live-alpha"]');
      expect(row).not.toBeNull();
      expect(row?.textContent ?? "").toContain("Live alpha work");
    });
    expect(client.http.listArchivedThreads).toHaveBeenCalledTimes(1);
  });

  it("hides the No Project group when its thread list settles empty", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set(NO_PROJECT_ID, []);

    renderApp(client);
    const root = await sidebar();
    await waitFor(() =>
      expect(
        within(root).getByRole("button", { name: /^Alpha$/ }),
      ).toBeInTheDocument(),
    );
    await waitFor(() =>
      expect(client.http.listThreads).toHaveBeenCalledWith(NO_PROJECT_ID),
    );

    expect(
      within(root).queryByRole("button", { name: /^No Project$/ }),
    ).toBeNull();
    expect(
      within(root).queryByRole("button", {
        name: "New thread in No Project",
      }),
    ).toBeNull();
  });

  it("offers No Project only while that space owns a listed thread", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set(NO_PROJECT_ID, ["scratch-thread"]);

    renderApp(client);
    const list = listScroller();
    await waitFor(() =>
      expect(within(list).getByText("Scratch thread")).toBeInTheDocument(),
    );
    let filter = await openFilter(user);
    expect(
      within(filter).getByRole("option", { name: "No Project" }),
    ).toBeInTheDocument();
    await user.click(within(filter).getByRole("option", { name: "Alpha" }));
    expect(within(list).queryByText("Scratch thread")).toBeNull();
    await user.click(
      within(filter).getByRole("option", { name: "No Project" }),
    );
    expect(within(list).getByText("Scratch thread")).toBeInTheDocument();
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
    // The committed archive moves the row into the fixed Archived section, so
    // it leaves the project area rather than disappearing from the sidebar.
    await waitFor(() =>
      expect(within(list).queryByText("Scratch thread")).toBeNull(),
    );
    expandArchived();
    expect(
      within(archivedRegion()).getByText("Scratch thread"),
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
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await expectSourcesModal(dialog);
    await openLocalFolderView(user, dialog);
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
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
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    filter = await openFilter(user);
    expect(
      within(filter).getByRole("option", { name: "gamma" }),
    ).toBeInTheDocument();
  });

  it("creates in the current project from the project row action", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    await sidebar();
    const create = await screen.findByRole("button", {
      name: "New thread in Alpha",
    });
    fireEvent.click(create);
    fireEvent.click(create);
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(2),
    );
    expect(
      dispatched(client, "thread_create").map((entry) => entry.project_id),
    ).toEqual(["proj-a", "proj-a"]);
  });

  it("creates in the No Project space from the project row action", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    projectsByThread.set(NO_PROJECT_ID, ["scratch-thread"]);

    renderApp(client);
    await sidebar();
    await user.click(
      await screen.findByRole("button", { name: "New thread in No Project" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]?.project_id).toBe(
      NO_PROJECT_ID,
    );
  });

  it("ignores a stored sidebar preference and drops it on the next write", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      "braid.preferences",
      JSON.stringify({
        sidebar: { mode: "inbox", workingShelf: false },
        drawer: { open: true, tab: "diff" },
        followUpBehavior: "queue",
      }),
    );
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    await openThread(user, "Alpha thread");
    const list = listScroller();
    await within(list).findByRole("button", { name: /^Alpha$/ });
    expect(within(list).getByText("Alpha thread")).toBeInTheDocument();
    // The stored view mode never restores the flat inbox or its controls.
    expect(screen.queryByRole("button", { name: "View options" })).toBeNull();
    expect(screen.queryByRole("radio", { name: /inbox/i })).toBeNull();
    expect(screen.queryByRole("radio", { name: /folders/i })).toBeNull();

    // A later preference write drops the obsolete sidebar key but keeps the
    // other groups and never stores credentials.
    await user.click(screen.getByRole("button", { name: "Hide sidebar" }));
    await waitFor(() => {
      const stored = JSON.parse(
        localStorage.getItem("braid.preferences") ?? "{}",
      );
      expect(stored).not.toHaveProperty("sidebar");
      expect(stored.followUpBehavior).toBe("queue");
      expect(stored.drawer).toMatchObject({ open: true, tab: "diff" });
    });
    expect(localStorage.getItem("braid.preferences") ?? "").not.toMatch(
      /token|secret/i,
    );
  });

  it("keeps the search and filter controls fixed outside the scrolling thread list", async () => {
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
    expect(screen.queryByRole("button", { name: "View options" })).toBeNull();
    expect(scroller.querySelector("[data-thread-card]")).not.toBeNull();
    expect(fixed.contains(scroller)).toBe(false);
    expect(scroller.contains(archivedRegion())).toBe(false);
  });

  it("starts a No Project draft from the always-visible New thread control", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    await openThread(user, "Alpha thread");
    const fixed = toolbar();
    // The control lives in the fixed toolbar rather than a hover-only row.
    const newThread = within(fixed).getByRole("button", {
      name: "New thread",
    });
    await user.click(newThread);
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    expect(
      screen.queryByRole("heading", { name: "Alpha thread" }),
    ).not.toBeInTheDocument();
  });

  it("loads every project's threads and searches that full set", async () => {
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
    const list = listScroller();
    await waitFor(() => {
      expect(visibleThreadTitles(list)).toEqual(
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

const FOLDER_ICON_CLASS = "size-3.5";

function firstRawSource(sources: Record<string, string>): string {
  return Object.values(sources)[0] ?? "";
}

const CSS_SOURCE = readFileSync(
  resolve(process.cwd(), "src/__tests__", "../index.css"),
  "utf8",
);
const BUTTON_SOURCE = firstRawSource(
  import.meta.glob("../components/ui/button.tsx", {
    query: "?raw",
    import: "default",
    eager: true,
  }) as Record<string, string>,
);
const MENU_SOURCE = firstRawSource(
  import.meta.glob("../components/ui/menu.tsx", {
    query: "?raw",
    import: "default",
    eager: true,
  }) as Record<string, string>,
);

/** Newly grouped sidebar contract plus preserved row/section interactions. */
describe("project groups, sections and row interactions", () => {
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

  function inRegion(name: string, id: string): boolean {
    return section(name).contains(card(id));
  }

  async function openSnooze(row: HTMLElement): Promise<HTMLElement> {
    const trigger = within(row).getByRole("button", { name: "Snooze thread" });
    fireEvent.click(trigger);
    return screen.findByRole("dialog", { name: "Snooze thread" });
  }

  function transferred(ids: string[]): DataTransfer {
    return {
      setData: vi.fn(),
      getData: vi.fn((type: string) =>
        type === "application/x-braid-threads" ? JSON.stringify(ids) : "",
      ),
      clearData: vi.fn(),
      effectAllowed: "move",
      dropEffect: "move",
      types: ["application/x-braid-threads"],
      files: [],
      items: [],
    } as unknown as DataTransfer;
  }

  it("renders project groups in display order with No Project last and one disclosure chevron", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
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
      arranged({
        thread_id: "sz",
        project_id: "proj-a",
        snoozed_until: BASE + 60_000,
      }),
      ...Array.from({ length: 40 }, (_, index) =>
        arranged({
          thread_id: `archived-${index}`,
          archived_at: BASE,
          updated_at: index,
        }),
      ),
    ]);
    renderApp(client);
    const list = listScroller();
    // Wait for every header before the synchronous order assertions: a partial
    // render can otherwise resolve the query with only the last group present.
    await waitFor(() => {
      expect(
        within(list).getByRole("button", { name: /^Alpha$/ }),
      ).toBeInTheDocument();
      expect(
        within(list).getByRole("button", { name: /^Beta$/ }),
      ).toBeInTheDocument();
      expect(
        within(list).getByRole("button", { name: /^No Project$/ }),
      ).toBeInTheDocument();
    });
    const headers = within(list).getAllByRole("button", {
      name: /^(Alpha|Beta|No Project)$/,
    });

    // No Project is last and owned by a listed row; every group keeps its
    // highest-priority dot.
    expect(headers.map((header) => header.getAttribute("aria-label"))).toEqual([
      "Alpha",
      "Beta",
      "No Project",
    ]);
    expect(headers.at(-1)).toHaveAttribute("aria-label", "No Project");
    const alpha = within(list).getByRole("button", { name: /^Alpha$/ });
    expect(alpha).toHaveAttribute("data-status-dot", "danger");
    expect(
      within(list).getByRole("button", { name: /^Beta$/ }),
    ).toHaveAttribute("data-status-dot", "none");
    expect(
      [
        ...(alpha.parentElement?.querySelectorAll("[data-thread-card]") ?? []),
      ].map((row) => row.getAttribute("data-thread-id")),
    ).toEqual(["a1", "a2"]);

    // Old arrangement headings and controls are gone.
    for (const old of ["Pinned", "Active", "Working"]) {
      expect(screen.queryByRole("region", { name: old })).toBeNull();
    }
    expect(screen.queryByRole("button", { name: "View options" })).toBeNull();
    expect(screen.queryByText("Working shelf")).toBeNull();

    // Snoozed is one global section inside the scroll area, with no header
    // control or icon; its row is not in a project group.
    expect(inRegion("Snoozed", "sz")).toBe(true);
    expect(
      alpha.parentElement?.querySelector('[data-thread-id="sz"]'),
    ).toBeNull();
    const snoozedTitle = section("Snoozed").querySelector(
      "[data-section-title]",
    );
    expect(
      snoozedTitle?.parentElement?.querySelectorAll("button"),
    ).toHaveLength(0);
    expect(snoozedTitle?.parentElement?.querySelectorAll("svg")).toHaveLength(
      0,
    );

    // Archived is fixed outside the scroll area, with the disclosure chevron.
    expect(scrollerContains("Archived")).toBe(false);
    const archivedHeader = within(archivedRegion()).getByRole("button", {
      name: /^Archived\b/,
    });
    expect(archivedHeader).toHaveTextContent(/40/);
    // The footer starts collapsed, so its rows stay unrendered until opened.
    expect(archivedHeader).toHaveAttribute("aria-expanded", "false");
    expect(within(archivedRegion()).queryAllByRole("article")).toHaveLength(0);
    expect(
      list.querySelectorAll(".lucide-chevron-down, .lucide-chevron-right"),
    ).toHaveLength(0);
    expect(
      archivedRegion().querySelectorAll(
        ".lucide-chevron-down, .lucide-chevron-right",
      ),
    ).toHaveLength(1);

    const user = userEvent.setup();
    await user.click(archivedHeader);
    expect(
      await within(archivedRegion()).findAllByRole("article"),
    ).toHaveLength(ARCHIVED_INITIAL_COUNT);
    await user.click(
      within(archivedRegion()).getByRole("button", { name: "Show more" }),
    );
    expect(within(archivedRegion()).getAllByRole("article")).toHaveLength(
      ARCHIVED_INITIAL_COUNT + ARCHIVED_PAGE_SIZE,
    );
    expect(card("a2")).toHaveAttribute("data-status-dot", "danger");

    function scrollerContains(label: string): boolean {
      return Boolean(
        listScroller().querySelector(
          `[data-inbox-section="${label.toLowerCase()}"]`,
        ),
      );
    }
  });

  it("renders the empty Archived section as usable and preserves collapse/expand", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "a1",
        project_id: "proj-a",
        title: "Alpha active",
      }),
    ]);
    client.http.listArchivedThreads.mockResolvedValue([]);

    renderApp(client);
    const region = archivedRegion();
    const header = within(region).getByRole("button", { name: /^Archived\b/ });
    expect(header).toBeEnabled();
    // The footer starts collapsed.
    expect(header).toHaveAttribute("aria-expanded", "false");
    expect(within(region).queryByText("No archived threads.")).toBeNull();

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");
    expect(
      within(region).getByText("No archived threads."),
    ).toBeInTheDocument();
    expect(header).toBeEnabled();

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "false");
    expect(within(region).queryByText("No archived threads.")).toBeNull();
    expect(header).toBeEnabled();
  });

  it("preserves the revealed Archived count across a collapse and expand cycle", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    const archived = Array.from({ length: 40 }, (_, index) =>
      arranged({
        thread_id: `archived-${index}`,
        title: `Row ${index}`,
        archived_at: BASE,
        updated_at: BASE + index,
      }),
    );
    for (const row of archived) {
      seedThread(client, row);
    }
    client.http.listArchivedThreads.mockResolvedValue(archived);

    renderApp(client);
    const region = archivedRegion();
    const header = within(region).getByRole("button", { name: /^Archived\b/ });
    await user.click(header);
    await waitFor(() =>
      expect(within(region).getAllByRole("article")).toHaveLength(
        ARCHIVED_INITIAL_COUNT,
      ),
    );
    await user.click(within(region).getByRole("button", { name: "Show more" }));
    expect(within(region).getAllByRole("article")).toHaveLength(
      ARCHIVED_INITIAL_COUNT + ARCHIVED_PAGE_SIZE,
    );

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "false");
    expect(within(region).queryAllByRole("article")).toHaveLength(0);

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");
    expect(within(region).getAllByRole("article")).toHaveLength(
      ARCHIVED_INITIAL_COUNT + ARCHIVED_PAGE_SIZE,
    );
  });

  it("groups conversation rows newest-first under their project without project chips", async () => {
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
          arranged({
            thread_id: "a-new",
            project_id: "proj-a",
            title: "new-alpha",
            updated_at: BASE + 200,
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
    const list = listScroller();
    const alpha = await within(list).findByRole("button", { name: /^Alpha$/ });
    await within(list).findByRole("button", { name: /^Beta$/ });
    await within(list).findByRole("button", { name: /^Gamma$/ });

    // Each group holds its own rows in newest-first order; the project name is
    // only on the header, never a chip on a row.
    const groupRows = (header: HTMLElement) =>
      [
        ...(header.parentElement?.querySelectorAll("[data-thread-card]") ?? []),
      ].map((row) => row.getAttribute("data-thread-id"));
    expect(
      groupRows(within(list).getByRole("button", { name: /^Beta$/ })),
    ).toEqual(["b-new"]);
    expect(
      groupRows(within(list).getByRole("button", { name: /^Gamma$/ })),
    ).toEqual(["c-mid"]);
    expect(groupRows(alpha)).toEqual(["a-new", "a-old"]);
    for (const id of ["a-new", "a-old", "b-new", "c-mid"]) {
      expect(card(id).textContent).not.toMatch(/Alpha|Beta|Gamma/);
    }
    expect(
      alpha.parentElement?.parentElement?.querySelector("[data-folder-header]"),
    ).not.toBeNull();
  });

  it("keeps a project header with an empty state when it owns no listed rows", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.listThreads.mockImplementation(async (projectId: string) =>
      projectId === "proj-a"
        ? [arranged({ thread_id: "a1", project_id: "proj-a" })]
        : [],
    );
    renderApp(client);
    const root = await sidebar();
    await waitFor(() =>
      expect(
        within(root).getByRole("button", { name: /^Beta$/ }),
      ).toBeInTheDocument(),
    );
    const beta = within(root).getByRole("button", { name: /^Beta$/ });
    expect(beta).toHaveAttribute("aria-expanded", "true");
    expect(beta.parentElement?.textContent).toContain("No conversations yet.");
    expect(screen.queryByRole("button", { name: /^No Project$/ })).toBeNull();
  });

  it("renders one empty-state line for a host with no projects", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    renderApp(client);
    const list = listScroller();
    await waitFor(() =>
      expect(within(list).getByText("No projects yet.")).toBeInTheDocument(),
    );
    expect(list.querySelectorAll("[data-thread-card]")).toHaveLength(0);
    expect(archivedRegion()).toBeInTheDocument();
  });

  it("shows status dot and Snoozed marker but no project or archived badge", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "ar",
        project_id: "proj-a",
        archived_at: BASE,
        status: "working",
      }),
      arranged({
        thread_id: "sz",
        project_id: "proj-a",
        snoozed_until: BASE + 60_000,
      }),
    ]);
    renderApp(client);
    expandArchived();
    await waitFor(() => expect(card("ar")).not.toBeNull());

    expect(card("ar")).toHaveAttribute("data-archived", "true");
    expect(card("ar")).toHaveAttribute("data-status-dot", "accent");
    expect(card("ar").getAttribute("aria-label")).toBe("ar");
    expect(card("ar").textContent).not.toMatch(/Archived|Alpha/);
    expect(card("sz")).toHaveAttribute("data-snoozed", "true");
    expect(card("sz")).toHaveTextContent("Snoozed");
    expect(within(section("Archived")).getByText("ar")).toBeInTheDocument();
    for (const row of document.querySelectorAll("[data-thread-card]")) {
      expect(row.textContent ?? "").not.toMatch(/branch|pull request|issue/i);
    }
  });

  it("keeps the home workspace when a collapsed header is re-clicked and targets that project", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    projectsByThread.set("proj-a", ["alpha-row"]);
    projectsByThread.set("proj-b", ["beta-row"]);
    seedRows(client, [
      arranged({
        thread_id: "alpha-row",
        project_id: "proj-a",
        title: "Alpha thread",
      }),
      arranged({
        thread_id: "beta-row",
        project_id: "proj-b",
        title: "Beta thread",
      }),
    ]);

    renderApp(client);
    await sidebar();
    const list = listScroller();
    const alpha = await within(list).findByRole("button", { name: /^Alpha$/ });
    const home = homeButton();
    await user.click(home);
    expect(
      within(threadWorkspace()).getByText("Hey, what should we build today?"),
    ).toBeInTheDocument();

    await user.click(alpha);
    expect(alpha).toHaveAttribute("aria-expanded", "false");
    await user.click(alpha);
    expect(alpha).toHaveAttribute("aria-expanded", "true");

    const workspace = threadWorkspace();
    expect(
      within(workspace).getByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    expect(
      within(workspace).queryByRole("heading", { name: "Alpha thread" }),
    ).toBeNull();
    expect(within(workspace).getByText("New thread")).toBeInTheDocument();
    expect(dispatched(client, "thread_create")).toEqual([]);

    await user.click(
      await screen.findByRole("button", { name: "New thread in Alpha" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]?.project_id).toBe("proj-a");
  });

  it("keeps an explicit thread visible when a collapsed header is re-clicked but targets that project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient().client;
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    const beta = arranged({
      thread_id: "beta-row",
      project_id: "proj-b",
      title: "Beta thread",
    });
    const alpha = arranged({
      thread_id: "alpha-row",
      project_id: "proj-a",
      title: "Alpha thread",
    });
    client.http.listThreads.mockImplementation(async (projectId: string) =>
      projectId === "proj-a" ? [alpha] : [beta],
    );
    seedRows(client, [alpha]);
    seedThread(client, beta, [persistedTurn(beta.thread_id)]);

    renderApp(client);
    const list = listScroller();
    const alphaHeader = await within(list).findByRole("button", {
      name: /^Alpha$/,
    });
    await waitFor(() => expect(card(beta.thread_id)).not.toBeNull());
    fireEvent.click(
      within(card(beta.thread_id)).getByRole("button", { name: "Beta thread" }),
    );
    const workspace = threadWorkspace();
    expect(
      await within(workspace).findByText("Persisted archived answer"),
    ).toBeInTheDocument();

    await user.click(alphaHeader);
    expect(alphaHeader).toHaveAttribute("aria-expanded", "false");
    await user.click(alphaHeader);
    expect(alphaHeader).toHaveAttribute("aria-expanded", "true");

    expect(
      within(workspace).getByText("Persisted archived answer"),
    ).toBeInTheDocument();
    expect(
      within(workspace).getByRole("heading", { name: "Beta thread" }),
    ).toBeInTheDocument();

    await user.click(
      await screen.findByRole("button", { name: "New thread in Alpha" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]?.project_id).toBe("proj-a");
  });

  it("leaves the New Thread target unchanged when clicking an expanded header", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    projectsByThread.set("proj-a", ["alpha-row"]);
    projectsByThread.set("proj-b", ["beta-row"]);

    renderApp(client);
    const list = listScroller();
    const alpha = await within(list).findByRole("button", { name: /^Alpha$/ });
    const beta = within(list).getByRole("button", { name: /^Beta$/ });
    await user.click(alpha);
    expect(alpha).toHaveAttribute("aria-expanded", "false");
    await user.click(alpha);
    expect(alpha).toHaveAttribute("aria-expanded", "true");

    await user.click(beta);
    expect(beta).toHaveAttribute("aria-expanded", "false");
    expect(within(list).queryByText("Beta thread")).toBeNull();
    expect(screen.getByRole("button", { name: "Project" })).toHaveTextContent(
      "Alpha",
    );

    await user.click(
      await screen.findByRole("button", { name: "New thread in Alpha" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]?.project_id).toBe("proj-a");
  });

  it("opens on click, toggles on Cmd/Ctrl click and extends a Shift range", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "one", project_id: "proj-a" }),
      arranged({ thread_id: "two", project_id: "proj-a" }),
      arranged({ thread_id: "three", project_id: "proj-a" }),
      arranged({ thread_id: "four", project_id: "proj-a" }),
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

  it("offers Copy as a menuitem in the row's actions menu", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row", project_id: "proj-a" })]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    expect(screen.getByRole("menuitem", { name: "Copy" })).toBeInTheDocument();
  });

  it("exposes pin, snooze and archive actions on hover/focus and saves inline rename on Enter", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row", project_id: "proj-a" })]);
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
    // Pinned rows remain inside their project group.
    expect(within(listScroller()).getByText("row")).toBeInTheDocument();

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
      arranged({ thread_id: "one", project_id: "proj-a" }),
      arranged({ thread_id: "two", project_id: "proj-a" }),
      arranged({ thread_id: "three", project_id: "proj-a" }),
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

  it("archived row context menu offers Rename and Unarchive targeting that thread", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const archived = arranged({
      thread_id: "arch-row",
      project_id: "proj-a",
      title: "Archived row",
      archived_at: BASE,
    });
    seedRows(client, [archived]);
    client.http.listArchivedThreads.mockResolvedValue([archived]);
    renderApp(client);
    expandArchived();
    await waitFor(() => expect(inRegion("Archived", "arch-row")).toBe(true));

    // Rename is exercised first while the row is still archived.
    fireEvent.contextMenu(card("arch-row"));
    const menu = await screen.findByRole("menu", { name: "Thread actions" });
    await user.click(within(menu).getByRole("menuitem", { name: "Rename" }));
    const input = screen.getByRole("textbox", { name: "Thread title" });
    await user.clear(input);
    await user.type(input, "Renamed archive{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "thread_rename")[0]).toEqual(
        expect.objectContaining({
          thread_id: "arch-row",
          title: "Renamed archive",
        }),
      ),
    );

    // The same live row then offers Unarchive for its own id.
    await waitFor(() => expect(card("arch-row")).not.toBeNull());
    fireEvent.contextMenu(card("arch-row"));
    const menu2 = await screen.findByRole("menu", { name: "Thread actions" });
    expect(
      within(menu2).getByRole("menuitem", { name: "Unarchive" }),
    ).toBeInTheDocument();
    await user.click(
      within(menu2).getByRole("menuitem", { name: "Unarchive" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_unarchive")).toEqual([
        expect.objectContaining({ thread_id: "arch-row" }),
      ]),
    );
  });

  it("snooze accepts presets and future custom times, and rejects invalid times at the host", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "snooze", project_id: "proj-a" })]);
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
    expect(inRegion("Snoozed", "snooze")).toBe(true);

    // 11 years ahead is safely outside the ten-year bound; a 10-year+1ms value
    // truncates to the minute and lands inside it.
    for (const timestamp of [BASE, BASE - 1, BASE + 11 * 365 * 24 * 3600_000]) {
      client.submit.mockImplementationOnce(async () => {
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
      arranged({
        thread_id: "expiring",
        project_id: "proj-a",
        snoozed_until: BASE + 60_000,
      }),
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
      await waitFor(() => expect(inRegion("Snoozed", "expiring")).toBe(true));

      now.mockReturnValue(BASE + 60_000);
      act(() => tick?.());
      const alpha = within(listScroller()).getByRole("button", {
        name: /^Alpha$/,
      });
      expect(
        alpha.parentElement?.querySelector('[data-thread-id="expiring"]'),
      ).not.toBeNull();
      expect(screen.queryByRole("region", { name: "Snoozed" })).toBeNull();
      expect(dispatched(client, "thread_wake")).toEqual([]);
    } finally {
      intervals.mockRestore();
      now.mockRestore();
    }
  });

  it("drag to Archived archives the selected set and inert drops do nothing", async () => {
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "one", project_id: "proj-a" }),
      arranged({ thread_id: "two", project_id: "proj-a" }),
    ]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("two")).not.toBeNull());
    fireEvent.click(card("one"), { metaKey: true });
    fireEvent.click(card("two"), { metaKey: true });

    const transfer = transferred(["one", "two"]);
    fireEvent.dragStart(card("one"), { dataTransfer: transfer });
    fireEvent.dragOver(section("Archived"), { dataTransfer: transfer });
    fireEvent.drop(section("Archived"), { dataTransfer: transfer });
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toHaveLength(2),
    );
    expandArchived();
    expect(inRegion("Archived", "one")).toBe(true);
    expect(inRegion("Archived", "two")).toBe(true);

    const beforeInert = dispatched(client, "thread_archive").length;
    const inert = transferred(["one"]);
    fireEvent.dragStart(card("one"), { dataTransfer: inert });
    fireEvent.dragOver(listScroller(), { dataTransfer: inert });
    fireEvent.drop(listScroller(), { dataTransfer: inert });
    expect(dispatched(client, "thread_archive")).toHaveLength(beforeInert);
  });

  it("shows an undo notice after a pin and undoes it with the footer action", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row", project_id: "proj-a" })]);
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
    seedRows(client, [arranged({ thread_id: "row", project_id: "proj-a" })]);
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
    const alpha = within(listScroller()).getByRole("button", {
      name: /^Alpha$/,
    });
    expect(
      alpha.parentElement?.querySelector('[data-thread-id="row"]'),
    ).not.toBeNull();
    await waitFor(() => expect(within(root).queryByRole("status")).toBeNull());
  });

  it("undoes a snooze with the inverse wake command", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [arranged({ thread_id: "row", project_id: "proj-a" })]);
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
    seedRows(client, [arranged({ thread_id: "row", project_id: "proj-a" })]);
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
    seedRows(client, [arranged({ thread_id: "row", project_id: "proj-a" })]);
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

/** Step 1 sidebar behavior: compact project headers, section disclosure and quick creation. */
describe("sidebar project navigation polish", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  it("renders each compact project header with a decorative folder icon and no thread count", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-empty", "Gamma"),
    ]);
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set("proj-empty", []);

    renderApp(client);
    const root = await sidebar();
    const alpha = await within(root).findByRole("button", { name: "Alpha" });
    const gamma = within(root).getByRole("button", { name: "Gamma" });

    for (const [header, id, name] of [
      [alpha, "proj-a", "Alpha"],
      [gamma, "proj-empty", "Gamma"],
    ] as const) {
      expect(header).toHaveAttribute("data-folder-header");
      expect(header).toHaveAttribute("data-project-id", id);
      expect(header).toHaveAttribute("aria-label", name);
      expect(header.className.split(/\s+/)).toContain("text-xs");
      expect(header.textContent).not.toMatch(/\d/);
      const icon = header.querySelector("[data-project-folder-icon]");
      expect(icon?.getAttribute("aria-hidden")).toBe("true");
      expect(icon?.getAttribute("class")?.split(/\s+/)).toContain(
        FOLDER_ICON_CLASS,
      );
      expect(
        (icon?.compareDocumentPosition(header.firstChild ?? header) ?? 0) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBe(0);
    }
    expect(alpha).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(alpha);
    expect(alpha).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(alpha);
    expect(alpha).toHaveAttribute("aria-expanded", "true");
  });

  it("collapses and expands the project list without hiding Archived or active search results", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    const root = await sidebar();
    const toggle = await within(root).findByRole("button", {
      name: "PROJECTS",
    });
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(
      within(listScroller()).getByRole("button", { name: "Alpha" }),
    ).toBeInTheDocument();
    expect(archivedRegion()).toBeInTheDocument();

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      within(listScroller()).queryByRole("button", { name: "Alpha" }),
    ).toBeNull();
    expect(archivedRegion()).toBeInTheDocument();

    client.http.searchThreads.mockResolvedValue({
      results: [searchResult("thread-q", "proj-a", "Quasar ledger", "title")],
    });
    fireEvent.change(searchbox(), { target: { value: "quasar" } });
    expect(await searchRows()).toHaveLength(1);
    expect(toggle).toHaveAttribute("aria-expanded", "false");

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    await user.click(screen.getByRole("button", { name: "Clear search" }));
    expect(
      await within(listScroller()).findByRole("button", { name: "Alpha" }),
    ).toBeInTheDocument();
    expect(toggle).toHaveAttribute("aria-expanded", "true");
  });

  it("reveals a folder-add control on the PROJECTS header that still opens registration", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);

    renderApp(client);
    const root = await sidebar();
    const add = await within(root).findByRole("button", {
      name: "Add project",
    });
    const icon = add.querySelector("svg");
    expect(icon?.classList.contains("lucide-folder-plus")).toBe(true);
    for (const cls of [
      "opacity-0",
      "group-hover:opacity-100",
      "group-focus-within:opacity-100",
    ]) {
      expect(
        add.className.split(/\s+/).includes(cls) ||
          add.parentElement?.className.split(/\s+/).includes(cls),
      ).toBe(true);
    }

    await user.click(add);
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await expectSourcesModal(dialog);
  });

  it("dispatches thread_create from each hover-revealed row action without toggling its group", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    projectsByThread.set("proj-a", ["a1"]);
    projectsByThread.set("proj-b", ["b1"]);
    projectsByThread.set(NO_PROJECT_ID, ["s1"]);

    renderApp(client);
    const root = await sidebar();
    const alpha = await within(root).findByRole("button", { name: "Alpha" });
    const noProject = await within(root).findByRole("button", {
      name: "No Project",
    });
    const alphaGroup = alpha.parentElement as HTMLElement;
    const noProjectGroup = noProject.parentElement as HTMLElement;
    fireEvent.mouseEnter(alphaGroup);
    fireEvent.mouseEnter(noProjectGroup);

    expect(alpha).toHaveAttribute("aria-expanded", "true");
    await user.click(
      within(alphaGroup).getByRole("button", {
        name: "New thread in Alpha",
      }),
    );
    expect(alpha).toHaveAttribute("aria-expanded", "true");
    expect(dispatched(client, "thread_create")[0]?.project_id).toBe("proj-a");

    const scratch = within(noProjectGroup).getByRole("button", {
      name: "New thread in No Project",
    });
    expect(scratch).toHaveAttribute("title", "New Thread");
    await user.click(scratch);
    expect(noProject).toHaveAttribute("aria-expanded", "true");
    expect(
      dispatched(client, "thread_create").map((entry) => entry.project_id),
    ).toEqual(["proj-a", "no-project"]);
  });
});

/** Step 1 shared cursor styling for interactive buttons and menu triggers. */
describe("pointer cursor styling", () => {
  it("declares scoped button cursor rules without a generic label rule", () => {
    const css = CSS_SOURCE;
    expect(css).toMatch(/button:not\(:disabled\)/);
    expect(css).toMatch(/\[role="button"\]:not\(\[aria-disabled="true"\]\)/);
    expect(css).toMatch(/cursor:\s*pointer/);
    expect(css).toMatch(/button:disabled/);
    expect(css).toMatch(/\[role="button"\]\[aria-disabled="true"\]/);
    expect(css).toMatch(/cursor:\s*not-allowed/);
    expect(css).not.toMatch(/label\[for[^\]]*\][^{]*\{[^}]*cursor:\s*pointer/);
  });

  it("styles Button and Menu triggers as pointers while disabled buttons stay visible", () => {
    const button = BUTTON_SOURCE;
    expect(button).toContain("cursor-pointer");
    expect(button).toContain("disabled:cursor-not-allowed");
    expect(button).not.toContain("disabled:pointer-events-none");
    const menu = MENU_SOURCE;
    expect(menu).toContain("cursor-pointer");
    expect(menu).toContain("disabled:cursor-not-allowed");
  });
});

describe("Step 4 sidebar Add Project entries", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  function clientWithProjects(): FakeClient {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    return client;
  }

  it("project filter footer Add project opens the Sources modal with filter and Escape", async () => {
    const user = userEvent.setup();
    const client = clientWithProjects();
    renderApp(client);
    await sidebar();
    const filter = await openFilter(user);
    await user.click(
      within(filter).getByRole("button", { name: "Add project" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await expectSourcesModal(dialog);
    const search = within(dialog).getByRole("combobox", {
      name: "Search sources",
    });
    await user.type(search, "New");
    expect(
      within(dialog).getByRole("option", { name: "New project" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("option", { name: "Local folder" }),
    ).toBeNull();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
  });

  it("PROJECTS header Add project and filter footer open the same modal", async () => {
    const user = userEvent.setup();
    const client = clientWithProjects();
    renderApp(client);
    const root = await sidebar();

    await user.click(within(root).getByRole("button", { name: "Add project" }));
    const first = await screen.findByRole("dialog", { name: "Add project" });
    await expectSourcesModal(first);
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );

    const filter = await openFilter(user);
    await user.click(
      within(filter).getByRole("button", { name: "Add project" }),
    );
    const second = await screen.findByRole("dialog", { name: "Add project" });
    await expectSourcesModal(second);
  });

  it("browser Local folder keeps the registration error in the modal without adding a project", async () => {
    const user = userEvent.setup();
    const client = clientWithProjects();
    const message = "403 root outside allowed roots";
    client.http.createProject.mockRejectedValueOnce(new Error(message));
    renderApp(client);
    const root = await sidebar();

    await user.click(within(root).getByRole("button", { name: "Add project" }));
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await openLocalFolderView(user, dialog);
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/outside",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create project" }),
    );

    expect(await within(dialog).findByRole("alert")).toHaveTextContent(message);
    await waitFor(() =>
      expect(client.store.getState().hosts[client.hostId]?.projects).toEqual([
        expect.objectContaining({ project_id: "proj-a", name: "Alpha" }),
        expect.objectContaining({ project_id: "proj-b", name: "Beta" }),
      ]),
    );
  });
});
