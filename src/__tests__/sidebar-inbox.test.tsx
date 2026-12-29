/// <reference types="node" />
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createBraidStore } from "@braid/client-runtime";
import type {
  BackgroundTaskSummary,
  EventEnvelope,
  HostDescriptor,
  Project,
  Thread,
  ThreadSearchResult,
  Turn,
  Workspace,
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
import { writeThreadDraft } from "../features/thread/composer-drafts";
import {
  ARCHIVED_INITIAL_COUNT,
  ARCHIVED_PAGE_SIZE,
} from "../features/thread/thread-sections";
import { makeHostDescriptor } from "./host-fixtures";

const platformHarness = vi.hoisted(() => ({
  mode: "web" as "desktop" | "web",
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
    queued_count: 0,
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
      listWorkspaces: vi.fn(async () => [] as Workspace[]),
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

function newThreadButton(): HTMLElement {
  return screen.getByRole("button", { name: "New Thread" });
}

/**
 * Clicks New Thread and picks the No Project row, the scratch draft that
 * control opened directly before it asked for a project.
 */
async function startNoProjectDraft(
  user: ReturnType<typeof userEvent.setup>,
): Promise<void> {
  await user.click(newThreadButton());
  const picker = await screen.findByRole("dialog", {
    name: "Choose project",
  });
  await user.click(within(picker).getByRole("option", { name: /no project/i }));
}

function sidebar(): Promise<HTMLElement> {
  return screen.findByRole("complementary", { name: /projects/i });
}

function searchbox(): HTMLElement {
  return screen.getByRole("searchbox", { name: "Search threads" });
}

/** The header search entry opens the one modal conversation-search surface. */
async function openSearchDialog(): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole("button", { name: "Search threads" }));
  return screen.findByRole("dialog", { name: "Search threads" });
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
  await waitFor(() => {
    const list = screen.getByRole("listbox", { name: "Search results" });
    expect(within(list).getAllByRole("option").length).toBeGreaterThan(0);
  });
  const list = screen.getByRole("listbox", { name: "Search results" });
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
 * project, `data-inbox-section` regions for Pinned/Archived, and rows
 * carrying `[data-thread-card][data-thread-id]`. Archived sits outside the
 * scroll area.
 */
describe("project-grouped sidebar search and filter", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  it("debounces a trimmed query into one bounded host search", async () => {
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
    await sidebar();
    await waitFor(() =>
      expect(
        within(listScroller()).getByText("Alpha thread"),
      ).toBeInTheDocument(),
    );
    await openSearchDialog();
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
    expect(
      within(listScroller()).getByText("Alpha thread"),
    ).toBeInTheDocument();
    expect(
      document.querySelector('[data-inbox-section="archived"]'),
    ).not.toBeNull();
  });

  it("ignores whitespace-only queries without requesting or replacing the list", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    const list = listScroller();
    await within(list).findByText("Alpha thread");
    await openSearchDialog();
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
    await openSearchDialog();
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
    await openSearchDialog();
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
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Search threads" }),
      ).toBeNull(),
    );

    await openSearchDialog();
    const reopened = searchbox();
    fireEvent.change(reopened, { target: { value: "again" } });
    rows = await searchRows();
    await user.click(screen.getByRole("button", { name: "Clear search" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("listbox", { name: "Search results" }),
      ).toBeNull(),
    );
    expect(rows).toHaveLength(2);
    fireEvent.keyDown(searchbox(), { key: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Search threads" }),
      ).toBeNull(),
    );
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
    await openSearchDialog();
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
    await openSearchDialog();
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
    await within(list).findByText("Alpha thread");
    await openSearchDialog();
    fireEvent.change(searchbox(), { target: { value: "boom" } });
    await waitFor(() => expect(client.http.searchThreads).toHaveBeenCalled());
    const results = screen.getByRole("listbox", { name: "Search results" });
    await waitFor(() =>
      expect(
        within(results).getByText("Search is unavailable on this host."),
      ).toBeInTheDocument(),
    );
    expect(within(results).queryAllByRole("option")).toHaveLength(0);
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
    await openSearchDialog();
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
      expect(within(list).getByText("Alpha thread")).toBeInTheDocument();
      expect(within(list).getByText("Beta thread")).toBeInTheDocument();
      expect(within(list).getByText("Gamma thread")).toBeInTheDocument();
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
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    projectsByThread.set("proj-a", ["thread-a"]);
    projectsByThread.set(NO_PROJECT_ID, []);

    renderApp(client);
    await sidebar();
    await waitFor(() =>
      expect(
        within(listScroller()).getByText("Alpha thread"),
      ).toBeInTheDocument(),
    );
    await waitFor(() =>
      expect(client.http.listThreads).toHaveBeenCalledWith(NO_PROJECT_ID),
    );

    const filter = await openFilter(user);
    expect(
      within(filter).queryByRole("option", { name: "No Project" }),
    ).toBeNull();
    expect(
      within(filter).queryByRole("button", {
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
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    await sidebar();
    await waitFor(() =>
      expect(
        within(listScroller()).getByText("Alpha thread"),
      ).toBeInTheDocument(),
    );
    for (let index = 0; index < 2; index += 1) {
      const filter = await openFilter(user);
      const create = await within(filter).findByRole("button", {
        name: "New thread in Alpha",
      });
      fireEvent.click(create);
    }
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
    await waitFor(() =>
      expect(
        within(listScroller()).getByText("Scratch thread"),
      ).toBeInTheDocument(),
    );
    const filter = await openFilter(user);
    await user.click(
      await within(filter).findByRole("button", {
        name: "New thread in No Project",
      }),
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

  it("keeps the New Thread and filter controls fixed outside the scrolling thread list", async () => {
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    const aside = await sidebar();
    const fixed = toolbar();
    const scroller = listScroller();
    expect(fixed).toHaveAttribute("data-fixed", "true");
    expect(scroller).toHaveAttribute("data-scroll", "true");
    expect(
      within(fixed).getByRole("button", { name: "New Thread" }),
    ).toBeInTheDocument();
    expect(within(fixed).queryByRole("searchbox")).toBeNull();
    expect(
      within(aside).getByRole("button", { name: "Project filter" }),
    ).toBeInTheDocument();
    expect(
      within(scroller).queryByRole("button", { name: "Project filter" }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Search threads" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "View options" })).toBeNull();
    expect(scroller.querySelector("[data-thread-card]")).not.toBeNull();
    expect(fixed.contains(scroller)).toBe(false);
    expect(scroller.contains(archivedRegion())).toBe(false);
  });

  it("keeps the project filter popup clear of the clipping sidebar edge", async () => {
    const user = userEvent.setup();
    const { client, projectsByThread } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    projectsByThread.set("proj-a", ["thread-a"]);

    renderApp(client);
    const aside = await sidebar();
    const trigger = within(aside).getByRole("button", {
      name: "Project filter",
    });
    // In a narrow sidebar the trigger sits close to the sidebar's left edge,
    // so a 256px popup left of the button no longer fits: it renders in a
    // portal and stops at the viewport padding instead of being clipped.
    const anchor = trigger.parentElement as HTMLElement;
    anchor.getBoundingClientRect = () =>
      ({
        x: 192,
        y: 100,
        top: 100,
        left: 192,
        right: 220,
        bottom: 120,
        width: 28,
        height: 20,
        toJSON: () => ({}),
      }) as DOMRect;

    await user.click(trigger);
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    expect(aside.contains(filter)).toBe(false);
    expect(filter).toHaveClass("fixed");
    expect(filter).toHaveStyle({ left: "8px", top: "124px" });
  });

  it("starts a No Project draft from the always-visible New Thread control", async () => {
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
      name: "New Thread",
    });
    await user.click(newThread);
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    await user.click(
      within(picker).getByRole("option", { name: /no project/i }),
    );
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
    await openSearchDialog();
    fireEvent.change(searchbox(), { target: { value: "needle" } });
    const rows = await searchRows();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-thread-id", "thread-c");
    expect(rows[0]).toHaveTextContent("Gamma");
  });
});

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
const THREAD_LIST_SOURCE = firstRawSource(
  import.meta.glob("../features/thread/ThreadListColumn.tsx", {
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
      title: String(overrides.thread_id ?? "row"),
      ...overrides,
    });
  }

  function conflictWorkspace(
    workspaceId: string,
    overrides: Partial<Workspace> = {},
  ): Workspace {
    return {
      workspace_id: workspaceId,
      project_id: "proj-a",
      kind: "worktree",
      status: "active",
      branch_name: `braid/${workspaceId}`,
      worktree_path: `/worktrees/braid/${workspaceId}`,
      created_at: 1,
      updated_at: 1,
      ...overrides,
    };
  }

  function applyWorkspaceConflict(
    client: FakeClient,
    workspaceId: string,
    seq: number,
  ): void {
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq,
        stream_id: `workspace:${workspaceId}`,
        event: {
          type: "workspace_updated",
          workspace: conflictWorkspace(workspaceId, {
            merge_conflict: { target_branch: "main", at: 2 },
          }),
        },
      });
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

  function archiveNotice(root: HTMLElement): HTMLElement | null {
    return root.querySelector<HTMLElement>("[data-archive-notice]");
  }

  async function waitForArchiveNotice(root: HTMLElement): Promise<HTMLElement> {
    await waitFor(() => {
      expect(archiveNotice(root)).not.toBeNull();
    });
    return archiveNotice(root) as HTMLElement;
  }

  function archiveNoticeRows(notice: HTMLElement): HTMLElement[] {
    return [...notice.querySelectorAll<HTMLElement>("[data-archive-row]")];
  }

  function ghostLayers(notice: HTMLElement): Element[] {
    return [...notice.children].filter(
      (child) =>
        child.tagName === "DIV" && child.getAttribute("aria-hidden") === "true",
    );
  }

  async function archiveRow(
    user: ReturnType<typeof userEvent.setup>,
    client: FakeClient,
    id: string,
  ): Promise<void> {
    const row = card(id);
    fireEvent.mouseEnter(row);
    const before = dispatched(client, "thread_archive").length;
    await user.click(
      within(row).getByRole("button", { name: "Archive thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toHaveLength(before + 1),
    );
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

  it("renders project-grouped collapsible cards with fixed Archived", async () => {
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
        updated_at: BASE + 300,
      }),
      arranged({
        thread_id: "a2",
        project_id: "proj-a",
        status: "auth_required",
        updated_at: BASE + 200,
      }),
      arranged({
        thread_id: "b1",
        project_id: "proj-b",
        updated_at: BASE + 100,
      }),
      arranged({
        thread_id: "s1",
        project_id: NO_PROJECT_ID,
        updated_at: BASE,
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
    await waitFor(() => {
      expect(card("a1")).not.toBeNull();
      expect(card("a2")).not.toBeNull();
      expect(card("b1")).not.toBeNull();
      expect(card("s1")).not.toBeNull();
    });

    const headers = [...list.querySelectorAll("[data-folder-header]")];
    expect(headers.map((el) => el.getAttribute("data-project-id"))).toEqual([
      "proj-a",
      "proj-b",
      NO_PROJECT_ID,
    ]);
    expect(headers[0]).toHaveAttribute("aria-expanded", "true");
    expect(headers[0]).toHaveAttribute("data-status-dot", "danger");

    const activeIds = [
      ...list.querySelectorAll("#sidebar-threads-list [data-thread-card]"),
    ].map((row) => row.getAttribute("data-thread-id"));
    // In-flight rows stay under their project header in creation order.
    expect(activeIds).toEqual(["a1", "a2", "b1", "s1"]);
    expect(screen.queryByRole("region", { name: "Working" })).toBeNull();
    expect(
      list.querySelector('#project-threads-proj-a [data-thread-id="a1"]'),
    ).not.toBeNull();
    // Grouped active cards omit the redundant project header badge/label while
    // also dropping the per-card host footer.
    expect(card("a2")).toHaveClass("cursor-pointer");
    expect(card("a2").querySelector("[data-project-badge]")).toBeNull();
    expect(card("a2")).not.toHaveTextContent("Local Host");
    expect(card("a2").querySelector("[data-agent-logo]")).not.toBeNull();
    expect(card("a1").querySelector("[data-project-badge]")).toBeNull();
    // The running card carries the shared spinning status ring in its leading
    // status slot.
    const runCardMarker = card("a1").querySelector("[data-running-marker]");
    expect(runCardMarker).toHaveAttribute("data-status-ring", "running");
    expect(runCardMarker?.parentElement?.getAttribute("class")).toContain(
      "w-2",
    );
    expect(runCardMarker?.parentElement?.getAttribute("class")).not.toContain(
      "absolute",
    );

    // The hidden scratch space header renders a dashed folder outline, not a monogram.
    const scratchHeader = list.querySelector(
      `[data-folder-header][data-project-id="${NO_PROJECT_ID}"]`,
    ) as HTMLElement;
    const scratchBadge = scratchHeader.querySelector(
      `[data-project-badge="${NO_PROJECT_ID}"]`,
    );
    expect(scratchBadge?.tagName.toLowerCase()).toBe("svg");
    expect(scratchBadge).toHaveAttribute("data-scratch", "true");
    // Real project rows now use the Orca folder icon plus the project name.
    const projectIcon = headers[0]?.querySelector(
      '[data-project-badge="proj-a"]',
    );
    expect(projectIcon?.tagName.toLowerCase()).toBe("svg");
    expect(projectIcon?.getAttribute("class")).toContain("lucide-folder");

    // The old Active arrangement heading is gone.
    expect(screen.queryByRole("region", { name: "Active" })).toBeNull();
    expect(screen.queryByRole("button", { name: "View options" })).toBeNull();
    expect(screen.queryByText("Working shelf")).toBeNull();

    // Archived is fixed outside the scroll area, with the disclosure chevron.
    expect(scrollerContains("Archived")).toBe(false);
    const archivedHeader = within(archivedRegion()).getByRole("button", {
      name: /^Archived\b/,
    });
    expect(archivedHeader).toHaveTextContent(/40/);
    // The footer starts collapsed, so its rows stay unrendered until opened.
    expect(archivedHeader).toHaveAttribute("aria-expanded", "false");
    expect(within(archivedRegion()).queryAllByRole("article")).toHaveLength(0);
    // Every project header carries its own disclosure chevron, while the
    // Archived toggle keeps the only chevron outside the list header rows.
    const folderHeaders = [...list.querySelectorAll("[data-folder-header]")];
    expect(folderHeaders.length).toBeGreaterThan(0);
    for (const header of folderHeaders) {
      expect(header.querySelector(".lucide-chevron-right")).not.toBeNull();
    }
    expect(
      archivedRegion().querySelectorAll(
        ".lucide-chevron-down, .lucide-chevron-right",
      ),
    ).toHaveLength(1);
    expect(
      listScroller().querySelectorAll(
        "[data-inbox-section] .lucide-chevron-down, [data-inbox-section] .lucide-chevron-right",
      ),
    ).toHaveLength(0);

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

  it("collects pinned conversations into one fixed Pinned section above the project groups", async () => {
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    seedRows(client, [
      arranged({
        thread_id: "alpha-pinned",
        project_id: "proj-a",
        title: "Alpha pinned",
        pinned_at: BASE + 200,
      }),
      arranged({
        thread_id: "beta-pinned",
        project_id: "proj-b",
        title: "Beta pinned",
        pinned_at: BASE + 300,
      }),
      arranged({
        thread_id: "beta-pinned-run",
        project_id: "proj-b",
        title: "Beta pinned run",
        status: "interrupted",
        pinned_at: BASE + 400,
      }),
      arranged({
        thread_id: "alpha-live",
        project_id: "proj-a",
        title: "Alpha live",
        updated_at: BASE + 400,
      }),
    ]);
    renderApp(client);
    await waitFor(() => expect(card("alpha-pinned")).not.toBeNull());

    // Pinned is one fixed cross-project section outside the scroller, above
    // the Projects heading row.
    const pinned = section("Pinned");
    expect(pinned).toHaveAttribute("data-inbox-section", "pinned");
    expect(listScroller()).not.toContainElement(pinned);
    const projectsHeading = within(await sidebar()).getByRole("heading", {
      name: "Projects",
    });
    expect(
      pinned.compareDocumentPosition(projectsHeading) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      [...pinned.querySelectorAll("[data-thread-card]")].map((row) =>
        row.getAttribute("data-thread-id"),
      ),
    ).toEqual(["beta-pinned-run", "beta-pinned", "alpha-pinned"]);
    // Cross-project Pinned cards keep the project name but no project icon.
    expect(
      card("alpha-pinned").querySelector("[data-project-badge]"),
    ).toBeNull();
    expect(card("alpha-pinned")).toHaveTextContent("Alpha");
    // Pinned rows leave their project group while in-flight rows stay there.
    const alphaGroup = listScroller().querySelector("#project-threads-proj-a");
    expect(
      alphaGroup?.querySelector('[data-thread-id="alpha-pinned"]'),
    ).toBeNull();
    expect(
      alphaGroup?.querySelector('[data-thread-id="alpha-live"]'),
    ).not.toBeNull();
    // A pinned interrupted row keeps its run chip in Pinned; unpinned rows
    // rejoin their own project groups.
    expect(
      card("beta-pinned-run").querySelector(
        '[data-thread-run-state="interrupted"]',
      ),
    ).not.toBeNull();
    expect(screen.queryByRole("region", { name: "Working" })).toBeNull();

    // Unpinning returns a row to its project group, and unpinning the last row
    // removes the now-empty Pinned section.
    const user = userEvent.setup();
    const unpin = async (id: string) => {
      fireEvent.mouseEnter(card(id));
      await user.click(
        within(card(id)).getByRole("button", { name: "Thread actions" }),
      );
      await user.click(await screen.findByRole("menuitem", { name: "Unpin" }));
    };
    await unpin("alpha-pinned");
    await waitFor(() =>
      expect(
        listScroller().querySelector(
          '#project-threads-proj-a [data-thread-id="alpha-pinned"]',
        ),
      ).not.toBeNull(),
    );
    // An unpinned interrupted row rejoins its project group instead.
    await unpin("beta-pinned-run");
    await waitFor(() =>
      expect(
        listScroller().querySelector(
          '#project-threads-proj-b [data-thread-id="beta-pinned-run"]',
        ),
      ).not.toBeNull(),
    );
    await unpin("beta-pinned");
    await waitFor(() =>
      expect(
        listScroller().querySelector(
          '#project-threads-proj-b [data-thread-id="beta-pinned"]',
        ),
      ).not.toBeNull(),
    );
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Pinned" })).toBeNull(),
    );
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

  it("marks a running archived conversation on its compact card", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    const archived = [
      arranged({
        thread_id: "archived-running",
        title: "Running archive",
        archived_at: BASE + 20,
        status: "working",
        updated_at: BASE + 20,
      }),
      arranged({
        thread_id: "archived-idle",
        title: "Idle archive",
        archived_at: BASE + 10,
        updated_at: BASE + 10,
      }),
    ];
    seedRows(client, archived);
    client.http.listArchivedThreads.mockResolvedValue(archived);

    renderApp(client);
    expandArchived();
    await waitFor(() => expect(card("archived-running")).not.toBeNull());

    // An archived conversation keeps running, so its compact card carries the
    // breathing bars rather than dropping the run signal.
    const runMarker = card("archived-running").querySelector(
      "[data-running-marker]",
    );
    expect(runMarker).toHaveAttribute("data-status-ring", "running");
    expect(
      card("archived-idle").querySelector("[data-running-marker]"),
    ).toBeNull();
  });

  it("orders cross-project flat cards newest-first with project badges and agent marks", async () => {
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
            thread_id: "018f0b6e-1c00-7000-8000-000000000001",
            project_id: "proj-a",
            title: "old-one",
            updated_at: BASE - 200,
          }),
          arranged({
            thread_id: "018f0b6e-1c01-7000-8000-000000000002",
            project_id: "proj-a",
            title: "new-alpha",
            updated_at: BASE + 200,
          }),
        ];
      }
      if (projectId === "proj-b") {
        return [
          arranged({
            thread_id: "018f0b6e-1c02-7000-8000-000000000003",
            project_id: "proj-b",
            title: "new-one",
            updated_at: BASE,
          }),
        ];
      }
      if (projectId === "proj-c") {
        return [
          arranged({
            thread_id: "018f0b6e-1c03-7000-8000-000000000004",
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
    await waitFor(() =>
      expect(list.querySelectorAll("[data-thread-card]")).toHaveLength(4),
    );

    const renderedOrder = [
      ...list.querySelectorAll("#sidebar-threads-list [data-thread-card]"),
    ].map((row) => row.getAttribute("data-thread-id"));
    expect(renderedOrder).toEqual([
      "018f0b6e-1c01-7000-8000-000000000002",
      "018f0b6e-1c00-7000-8000-000000000001",
      "018f0b6e-1c02-7000-8000-000000000003",
      "018f0b6e-1c03-7000-8000-000000000004",
    ]);
    const headerNames = [...list.querySelectorAll("[data-folder-header]")].map(
      (header) => header.getAttribute("aria-label"),
    );
    expect(headerNames).toEqual(["Alpha", "Beta", "Gamma"]);
    for (const projectId of ["proj-a", "proj-b", "proj-c"]) {
      const header = list.querySelector(
        `[data-folder-header][data-project-id="${projectId}"]`,
      );
      expect(
        header?.querySelector(`[data-project-badge="${projectId}"]`),
      ).not.toBeNull();
    }
    for (const id of [
      "018f0b6e-1c01-7000-8000-000000000002",
      "018f0b6e-1c00-7000-8000-000000000001",
      "018f0b6e-1c02-7000-8000-000000000003",
      "018f0b6e-1c03-7000-8000-000000000004",
    ]) {
      expect(card(id).querySelector("[data-project-badge]")).toBeNull();
      expect(card(id)).not.toHaveTextContent("Local Host");
      expect(card(id).querySelector("[data-agent-logo]")).not.toBeNull();
    }
  });

  it("keeps in-flight cards in their project group and marks completed runs Done", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "run",
        project_id: "proj-a",
        title: "Working row",
        status: "working",
        updated_at: BASE + 300,
      }),
      arranged({
        thread_id: "ask",
        project_id: "proj-a",
        title: "Approval row",
        status: "waiting_approval",
        updated_at: BASE + 200,
      }),
      arranged({
        thread_id: "idle",
        project_id: "proj-a",
        title: "Idle row",
        updated_at: BASE + 100,
      }),
    ]);
    renderApp(client);
    await waitFor(() => {
      expect(card("run")).not.toBeNull();
      expect(card("ask")).not.toBeNull();
      expect(card("idle")).not.toBeNull();
    });

    const list = listScroller();
    expect(screen.queryByRole("region", { name: "Working" })).toBeNull();
    expect(list.querySelector('[data-inbox-section="working"]')).toBeNull();
    expect(
      [
        ...list.querySelectorAll("#project-threads-proj-a [data-thread-card]"),
      ].map((row) => row.getAttribute("data-thread-id")),
    ).toEqual(["run", "ask", "idle"]);

    // A plain working run carries no card chip; the Waiting approval card
    // shows the amber waiting ring instead of a duplicate status dot.
    expect(card("run").querySelector("[data-thread-run-state]")).toBeNull();

    // The running row marks itself with the shared spinning status ring.
    const runMarker = card("run").querySelector("[data-running-marker]");
    expect(runMarker).toHaveAttribute("data-status-ring", "running");
    const waitingChip = card("ask").querySelector(
      '[data-thread-run-state="waiting_approval"]',
    );
    expect(waitingChip).not.toBeNull();
    expect(waitingChip).toHaveTextContent("Waiting approval");
    expect(waitingChip?.className).toContain("text-warning");
    expect(card("ask").querySelector("[data-status-signal]")).toBeNull();

    // A finished run stays in its project group and shows the Done ring.
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 750,
        stream_id: "thread:run",
        event: {
          type: "thread_updated",
          thread: arranged({
            thread_id: "run",
            project_id: "proj-a",
            title: "Working row",
            status: "idle",
            updated_at: BASE + 400,
          }),
        },
      });
    });
    await waitFor(() =>
      expect(
        card("run").querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull(),
    );
    expect(
      list.querySelector('#project-threads-proj-a [data-thread-id="run"]'),
    ).not.toBeNull();
    expect(
      [
        ...list.querySelectorAll("#project-threads-proj-a [data-thread-card]"),
      ].map((row) => row.getAttribute("data-thread-id")),
    ).toEqual(["ask", "idle", "run"]);
    const doneChip = card("run").querySelector(
      '[data-thread-run-state="done"]',
    );
    expect(doneChip).not.toBeNull();
    expect(doneChip).toHaveTextContent("Done");
    expect(doneChip?.className).toContain("text-success");
    const unreadDot = card("run").querySelector("[data-thread-unread-dot]");
    expect(unreadDot).not.toBeNull();
    expect(unreadDot).toHaveClass("bg-unread", "size-1.5", "rounded-full");
    expect(unreadDot).toHaveAttribute("title", "Completed, unread");
    expect(card("idle").querySelector("[data-thread-unread-dot]")).toBeNull();

    // Opening the conversation clears the mark and the unread dot.
    await user.click(card("run").querySelector("button") as HTMLElement);
    await waitFor(() => {
      expect(card("run").querySelector("[data-thread-run-state]")).toBeNull();
      expect(card("run").querySelector("[data-thread-unread-dot]")).toBeNull();
    });
  });

  it("keeps a finished run's card running while background tasks still run", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "idle",
        project_id: "proj-a",
        title: "Idle row",
      }),
      arranged({
        thread_id: "run",
        project_id: "proj-a",
        title: "Background row",
        status: "working",
      }),
    ]);
    renderApp(client);
    await waitFor(() => expect(card("run")).not.toBeNull());
    const projectRows = () =>
      [
        ...listScroller().querySelectorAll(
          "#project-threads-proj-a [data-thread-card]",
        ),
      ].map((row) => row.getAttribute("data-thread-id"));
    expect(projectRows()).toEqual(["run", "idle"]);
    const header = listScroller().querySelector(
      '[data-folder-header][data-project-id="proj-a"]',
    );
    expect(header).not.toBeNull();
    expect(header?.querySelector("[data-running-marker]")).toBeNull();
    expect(header?.querySelector("[data-status-signal]")).toBeNull();

    const task = (
      status: BackgroundTaskSummary["status"],
    ): BackgroundTaskSummary => ({
      task_id: "task-1",
      thread_id: "run",
      turn_id: "turn-1",
      turn_ordinal: 1,
      kind: "provider_job",
      source: "provider_job",
      status,
      title: "pnpm verify",
      badge: "Background",
      command: "pnpm verify",
      cwd: null,
      output_preview: null,
      output_blob_sha256: null,
      output_truncated: false,
      exit_code: status === "completed" ? 0 : null,
      returned_to_session: false,
      can_cancel: false,
      class: "task",
      wake_policy: "on_completion",
      service_url: null,
      service_ready: false,
      started_at: BASE,
      finished_at: status === "completed" ? BASE + 200 : null,
      updated_at: BASE + 100,
    });

    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 770,
        stream_id: "thread:run",
        event: { type: "background_task_updated", task: task("running") },
      });
    });
    // The turn finishes while the background task keeps running: the row
    // rejoins its project group and keeps its running mark instead of Done.
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 771,
        stream_id: "thread:run",
        event: {
          type: "thread_updated",
          thread: arranged({
            thread_id: "run",
            project_id: "proj-a",
            title: "Background row",
            status: "idle",
            updated_at: BASE + 300,
          }),
        },
      });
    });
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Working" })).toBeNull(),
    );
    expect(
      listScroller().querySelector(
        '#sidebar-threads-list [data-thread-id="run"]',
      ),
    ).not.toBeNull();
    expect(card("run")).toHaveAttribute("data-status-dot", "accent");
    expect(card("run").querySelector("[data-running-marker]")).not.toBeNull();
    expect(card("run").querySelector("[data-thread-run-state]")).toBeNull();
    expect(card("run").querySelector("[data-thread-unread-dot]")).toBeNull();
    expect(projectRows()).toEqual(["run", "idle"]);

    // Once the last task ends the card shows its normal Done mark.
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 772,
        stream_id: "thread:run",
        event: {
          type: "background_task_updated",
          task: task("completed"),
        },
      });
    });
    await waitFor(() =>
      expect(
        card("run").querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull(),
    );
    expect(card("run")).toHaveAttribute("data-status-dot", "none");
    expect(card("run").querySelector("[data-running-marker]")).toBeNull();
    expect(
      card("run").querySelector("[data-thread-unread-dot]"),
    ).not.toBeNull();
  });

  it("keeps a restart-interrupted card under its project with its own chip", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "stopped",
        project_id: "proj-a",
        title: "Stopped row",
        status: "interrupted",
        updated_at: BASE + 200,
      }),
      arranged({
        thread_id: "idle",
        project_id: "proj-a",
        title: "Idle row",
        updated_at: BASE + 100,
      }),
    ]);
    renderApp(client);
    await waitFor(() => {
      expect(card("stopped")).not.toBeNull();
      expect(card("idle")).not.toBeNull();
    });

    expect(screen.queryByRole("region", { name: "Working" })).toBeNull();
    expect(
      listScroller().querySelector(
        '#project-threads-proj-a [data-thread-id="stopped"]',
      ),
    ).not.toBeNull();
    expect(
      [
        ...listScroller().querySelectorAll(
          "#project-threads-proj-a [data-thread-card]",
        ),
      ].map((row) => row.getAttribute("data-thread-id")),
    ).toEqual(["stopped", "idle"]);

    // The card names the restart instead of quietly looking like a finished run,
    // and the paused ring replaces the redundant warning dot.
    const chip = card("stopped").querySelector(
      '[data-thread-run-state="interrupted"]',
    );
    expect(chip).not.toBeNull();
    expect(chip).toHaveTextContent("Interrupted");
    expect(chip?.getAttribute("title")).toBe("Host restarted during this run");
    expect(card("stopped").querySelector("[data-status-signal]")).toBeNull();

    // Sending the next message swaps the chip for the running ring while the
    // conversation stays under the same project.
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 770,
        stream_id: "thread:stopped",
        event: {
          type: "thread_updated",
          thread: arranged({
            thread_id: "stopped",
            project_id: "proj-a",
            title: "Stopped row",
            status: "working",
            updated_at: BASE + 300,
          }),
        },
      });
    });
    await waitFor(() =>
      expect(
        card("stopped").querySelector('[data-thread-run-state="interrupted"]'),
      ).toBeNull(),
    );
    expect(
      listScroller().querySelector(
        '#project-threads-proj-a [data-thread-id="stopped"]',
      ),
    ).not.toBeNull();
    expect(
      card("stopped").querySelector("[data-running-marker]"),
    ).toHaveAttribute("data-status-ring", "running");
  });

  it("renders one card mark by conflict, queue, draft, done and interruption priority", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    writeThreadDraft("draft-row", "half typed");
    seedRows(client, [
      arranged({
        thread_id: "queued-row",
        project_id: "proj-a",
        workspace_id: "ws-queued",
        title: "Queued row",
        status: "working",
        queued_count: 2,
        updated_at: BASE + 300,
      }),
      arranged({
        thread_id: "draft-row",
        project_id: "proj-a",
        workspace_id: "ws-draft",
        title: "Draft row",
        status: "idle",
        updated_at: BASE + 200,
      }),
      arranged({
        thread_id: "conflict-row",
        project_id: "proj-a",
        workspace_id: "ws-conflict",
        title: "Conflict row",
        status: "working",
        updated_at: BASE + 100,
      }),
    ]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("queued-row")).not.toBeNull());

    // A queued follow-up shows its count and keeps the breathing dot beside it.
    const queuedChip = card("queued-row").querySelector(
      '[data-thread-run-state="queued"]',
    );
    expect(queuedChip).not.toBeNull();
    expect(queuedChip).toHaveTextContent("Queued 2");
    expect(queuedChip?.className).toContain("text-muted-foreground");
    expect(
      queuedChip?.querySelector('[data-status-ring="queued"]'),
    ).not.toBeNull();
    expect(
      card("queued-row").querySelector("[data-running-marker]"),
    ).not.toBeNull();
    expect(
      card("queued-row").querySelector("[data-thread-unread-dot]"),
    ).toBeNull();

    // A stored draft marks an idle conversation that holds unsent text.
    const draftChip = card("draft-row").querySelector(
      '[data-thread-run-state="draft"]',
    );
    expect(draftChip).not.toBeNull();
    expect(draftChip).toHaveTextContent("Draft");
    expect(draftChip?.getAttribute("title")).toBe("Unsent draft");
    expect(
      card("draft-row").querySelector("[data-thread-unread-dot]"),
    ).toBeNull();

    // The finished run marks Done until a recorded conflict outranks it.
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 980,
        stream_id: "thread:conflict-row",
        event: {
          type: "thread_updated",
          thread: arranged({
            thread_id: "conflict-row",
            project_id: "proj-a",
            workspace_id: "ws-conflict",
            title: "Conflict row",
            status: "idle",
            updated_at: BASE + 400,
          }),
        },
      });
    });
    await waitFor(() =>
      expect(
        card("conflict-row").querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull(),
    );
    expect(
      card("conflict-row").querySelector("[data-thread-unread-dot]"),
    ).not.toBeNull();

    applyWorkspaceConflict(client, "ws-conflict", 981);
    await waitFor(() =>
      expect(
        card("conflict-row").querySelector(
          '[data-thread-run-state="conflict"]',
        ),
      ).not.toBeNull(),
    );
    const conflictChip = card("conflict-row").querySelector(
      '[data-thread-run-state="conflict"]',
    );
    expect(conflictChip).toHaveTextContent("Conflict");
    expect(conflictChip?.className).toContain("text-danger");
    expect(conflictChip?.getAttribute("title")).toBe("Merge conflict on main");
    // Conflict suppresses Done and its unread dot, and the card still renders
    // exactly one mark.
    expect(
      card("conflict-row").querySelector('[data-thread-run-state="done"]'),
    ).toBeNull();
    expect(
      card("conflict-row").querySelector("[data-thread-unread-dot]"),
    ).toBeNull();
    expect(
      card("conflict-row").querySelectorAll("[data-thread-run-state]"),
    ).toHaveLength(1);

    // Hovering reports the mark, not the thread's own idle status.
    const trigger = card("conflict-row").parentElement as HTMLElement;
    fireEvent.mouseMove(trigger);
    fireEvent.pointerMove(trigger);
    fireEvent.mouseEnter(trigger);
    fireEvent.pointerEnter(trigger);
    const preview = await waitFor(
      () => {
        const el = document.querySelector(
          '[data-thread-preview-card="conflict-row"]',
        ) as HTMLElement | null;
        expect(el).not.toBeNull();
        return el as HTMLElement;
      },
      { timeout: 1500 },
    );
    expect(preview).toHaveTextContent("Merge conflict");
    fireEvent.keyDown(document, { key: "Escape" });

    // Opening the conversation keeps the single mark; a conflict is not the
    // opened-run completion mark the sidebar clears.
    await user.click(
      card("conflict-row").querySelector("button") as HTMLElement,
    );
    await waitFor(() =>
      expect(
        card("conflict-row").querySelectorAll("[data-thread-run-state]"),
      ).toHaveLength(1),
    );
    expect(
      card("conflict-row").querySelector('[data-thread-run-state="conflict"]'),
    ).not.toBeNull();
  });

  it("offers Ignore merge conflict on a single conflicted row and dispatches the dismiss command", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "locked-row",
        project_id: "proj-a",
        title: "Locked row",
      }),
    ]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("locked-row")).not.toBeNull());

    applyWorkspaceConflict(client, "ws-1", 982);
    await waitFor(() =>
      expect(
        card("locked-row").querySelector('[data-thread-run-state="conflict"]'),
      ).not.toBeNull(),
    );

    fireEvent.contextMenu(card("locked-row"));
    const menu = await screen.findByRole("menu", { name: "Thread actions" });
    await user.click(
      within(menu).getByRole("menuitem", { name: "Ignore merge conflict" }),
    );
    await waitFor(() =>
      expect(
        dispatched(client, "workspace_dismiss_merge_conflict"),
      ).toHaveLength(1),
    );
    expect(dispatched(client, "workspace_dismiss_merge_conflict")[0]).toEqual(
      expect.objectContaining({ project_id: "proj-a", workspace_id: "ws-1" }),
    );
  });

  it("keeps project cards in newest-creation order when a run refreshes or is opened", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const newerId = "018f0b6e-1c01-7000-8000-000000000002";
    const olderId = "018f0b6e-1c00-7000-8000-000000000001";
    seedRows(client, [
      arranged({
        thread_id: newerId,
        project_id: "proj-a",
        title: "Newer row",
        status: "working",
        updated_at: BASE + 300,
      }),
      arranged({
        thread_id: olderId,
        project_id: "proj-a",
        title: "Older row",
        status: "working",
        updated_at: BASE + 200,
      }),
    ]);
    // A real subscription answers with the host's row, whose activity time has
    // advanced with the events the run committed while the card sat unopened.
    client.subscribeThread.mockImplementation(async (threadId: string) => ({
      thread: arranged({
        thread_id: threadId,
        project_id: "proj-a",
        title: threadId === olderId ? "Older row" : "Newer row",
        status: "working",
        updated_at: BASE + 900,
      }),
      turns: [],
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      subagents: [],
      committed_seq: 10,
      hot: null,
    }));
    renderApp(client);
    await waitFor(() => expect(card(olderId)).not.toBeNull());
    const order = () =>
      [
        ...listScroller().querySelectorAll(
          "#project-threads-proj-a [data-thread-card]",
        ),
      ].map((row) => row.getAttribute("data-thread-id"));
    expect(order()).toEqual([newerId, olderId]);

    await user.click(
      within(card(olderId)).getByRole("button", { name: "Older row" }),
    );
    await waitFor(() =>
      expect(
        card(olderId)
          .closest("[data-thread-card]")
          ?.getAttribute("aria-current"),
      ).toBe("true"),
    );
    // The refreshed activity does not move the older run: project cards keep
    // their creation order while the conversation is opened.
    expect(order()).toEqual([newerId, olderId]);

    // A conversation created afterwards sorts ahead by its UUIDv7 time.
    const freshId = "018f0b6e-1c02-7000-8000-000000000003";
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 780,
        stream_id: `thread:${freshId}`,
        event: {
          type: "thread_updated",
          thread: arranged({
            thread_id: freshId,
            project_id: "proj-a",
            title: "Fresh row",
            status: "working",
            updated_at: BASE + 950,
          }),
        },
      });
    });
    await waitFor(() => expect(order()).toEqual([freshId, newerId, olderId]));
  });

  it("keeps a Done mark across a remount until the row is opened", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "run",
        project_id: "proj-a",
        title: "Working row",
        status: "working",
      }),
    ]);
    const first = renderApp(client);
    await waitFor(() => expect(card("run")).not.toBeNull());

    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 760,
        stream_id: "thread:run",
        event: {
          type: "thread_updated",
          thread: arranged({
            thread_id: "run",
            project_id: "proj-a",
            title: "Working row",
            status: "idle",
            updated_at: BASE + 100,
          }),
        },
      });
    });
    await waitFor(() =>
      expect(
        card("run").querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull(),
    );

    first.unmount();
    renderApp(client);
    await waitFor(() => expect(card("run")).not.toBeNull());
    expect(
      card("run").querySelector('[data-thread-run-state="done"]'),
    ).not.toBeNull();
  });

  it("orders done cards after active ones by newest completion time", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const activeOlder = "018f0b6e-1c00-7000-8000-000000000001";
    const activeNewer = "018f0b6e-1c01-7000-8000-000000000002";
    const doneEarly = "018f0b6e-1c02-7000-8000-000000000003";
    const doneLate = "018f0b6e-1c03-7000-8000-000000000004";
    localStorage.setItem(
      "braid.thread-run-completions",
      JSON.stringify({
        [HOST_ID]: {
          [doneEarly]: BASE + 100,
          [doneLate]: BASE + 500,
        },
      }),
    );
    seedRows(client, [
      arranged({ thread_id: doneEarly, project_id: "proj-a" }),
      arranged({ thread_id: activeOlder, project_id: "proj-a" }),
      arranged({ thread_id: doneLate, project_id: "proj-a" }),
      arranged({ thread_id: activeNewer, project_id: "proj-a" }),
    ]);
    renderApp(client);
    await waitFor(() => {
      expect(card(activeOlder)).not.toBeNull();
      expect(card(activeNewer)).not.toBeNull();
      expect(card(doneEarly)).not.toBeNull();
      expect(card(doneLate)).not.toBeNull();
    });

    expect(
      [
        ...listScroller().querySelectorAll(
          "#project-threads-proj-a [data-thread-card]",
        ),
      ].map((row) => row.getAttribute("data-thread-id")),
    ).toEqual([activeNewer, activeOlder, doneLate, doneEarly]);
  });

  it("marks offline-completed threads Done and orders them by host completion time", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const activeOlder = "018f0b6e-1c00-7000-8000-000000000001";
    const activeNewer = "018f0b6e-1c01-7000-8000-000000000002";
    const doneEarly = "018f0b6e-1c02-7000-8000-000000000003";
    const doneLate = "018f0b6e-1c03-7000-8000-000000000004";
    seedRows(client, [
      arranged({
        thread_id: doneEarly,
        project_id: "proj-a",
        title: "Done early",
        completed_at: BASE + 100,
      }),
      arranged({
        thread_id: activeOlder,
        project_id: "proj-a",
        title: "Active older",
      }),
      arranged({
        thread_id: doneLate,
        project_id: "proj-a",
        title: "Done late",
        completed_at: BASE + 500,
      }),
      arranged({
        thread_id: activeNewer,
        project_id: "proj-a",
        title: "Active newer",
      }),
    ]);
    renderApp(client);
    await waitFor(() => {
      expect(card(activeOlder)).not.toBeNull();
      expect(card(activeNewer)).not.toBeNull();
      expect(card(doneEarly)).not.toBeNull();
      expect(card(doneLate)).not.toBeNull();
    });

    expect(
      card(doneEarly).querySelector('[data-thread-run-state="done"]'),
    ).not.toBeNull();
    expect(
      card(doneLate).querySelector('[data-thread-run-state="done"]'),
    ).not.toBeNull();
    expect(
      card(activeNewer).querySelector("[data-thread-run-state]"),
    ).toBeNull();
    expect(
      card(activeOlder).querySelector("[data-thread-run-state]"),
    ).toBeNull();
    expect(
      [
        ...listScroller().querySelectorAll(
          "#project-threads-proj-a [data-thread-card]",
        ),
      ].map((row) => row.getAttribute("data-thread-id")),
    ).toEqual([activeNewer, activeOlder, doneLate, doneEarly]);
  });

  it("orders opened completed rows by host completion time and hides unstarted drafts", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const doneEarly = "018f0b6e-1c00-7000-8000-000000000001";
    const doneLate = "018f0b6e-1c02-7000-8000-000000000003";
    const draftId = "018f0b6e-1c03-7000-8000-000000000004";
    localStorage.setItem(
      "braid.thread-run-completions-seen",
      JSON.stringify({
        [HOST_ID]: {
          [doneEarly]: BASE + 100,
          [doneLate]: BASE + 500,
        },
      }),
    );
    seedRows(client, [
      arranged({
        thread_id: doneEarly,
        project_id: "proj-a",
        title: "Done early",
        completed_at: BASE + 100,
      }),
      arranged({
        thread_id: doneLate,
        project_id: "proj-a",
        title: "Done late",
        completed_at: BASE + 500,
      }),
      arranged({
        thread_id: draftId,
        project_id: "proj-a",
        title: "New Thread",
      }),
    ]);
    renderApp(client);
    await waitFor(() => {
      expect(card(doneEarly)).not.toBeNull();
      expect(card(doneLate)).not.toBeNull();
    });
    expect(card(draftId)).toBeNull();
    expect(
      [
        ...listScroller().querySelectorAll(
          "#project-threads-proj-a [data-thread-card]",
        ),
      ].map((row) => row.getAttribute("data-thread-id")),
    ).toEqual([doneLate, doneEarly]);
  });

  it("keeps an unstarted draft hidden while only a client-local optimistic turn exists", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Draft Only"),
    ]);
    seedRows(client, [
      arranged({ thread_id: "visible", project_id: "proj-a" }),
      arranged({
        thread_id: "draft-row",
        project_id: "proj-b",
        title: "New Thread",
      }),
    ]);
    renderApp(client);
    await waitFor(() => expect(card("visible")).not.toBeNull());
    expect(card("draft-row")).toBeNull();

    act(() => {
      client.store.beginOptimisticMessage(HOST_ID, "draft-row", {
        text: "hello",
        attachments: [],
      });
    });

    expect(
      client.store.getState().hosts[HOST_ID]?.turnsByThread["draft-row"],
    ).toHaveLength(1);
    expect(card("draft-row")).toBeNull();
    expect(within(listScroller()).queryByText("Draft Only")).toBeNull();
  });

  it("clears a host-completed thread's Done mark and remembers the seen timestamp across remounts", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const threadId = "completed-row";
    seedRows(client, [
      arranged({
        thread_id: threadId,
        project_id: "proj-a",
        title: "Completed row",
        status: "idle",
        completed_at: BASE + 300,
      }),
    ]);
    const first = renderApp(client);
    await waitFor(() =>
      expect(
        card(threadId).querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull(),
    );

    await user.click(card(threadId).querySelector("button") as HTMLElement);
    await waitFor(() =>
      expect(
        card(threadId).querySelector("[data-thread-run-state]"),
      ).toBeNull(),
    );
    expect(
      JSON.parse(
        localStorage.getItem("braid.thread-run-completions-seen") ?? "null",
      ),
    ).toEqual({ [HOST_ID]: { [threadId]: BASE + 300 } });
    expect(localStorage.getItem("braid.thread-run-completions")).toBeNull();

    first.unmount();
    renderApp(client);
    await waitFor(() => expect(card(threadId)).not.toBeNull());
    expect(
      card(threadId).querySelector('[data-thread-run-state="done"]'),
    ).toBeNull();

    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 810,
        stream_id: `thread:${threadId}`,
        event: {
          type: "thread_updated",
          thread: arranged({
            thread_id: threadId,
            project_id: "proj-a",
            title: "Completed row",
            status: "idle",
            completed_at: BASE + 600,
          }),
        },
      });
    });
    await waitFor(() =>
      expect(
        card(threadId).querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull(),
    );
  });

  it("does not evict an older seen completion behind many newer seen entries", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const threadId = "older-completed-row";
    const seen: Record<string, number> = {};
    for (let index = 0; index < 520; index += 1) {
      seen[`newer-${index}`] = BASE + 10_000 + index;
    }
    localStorage.setItem(
      "braid.thread-run-completions-seen",
      JSON.stringify({ [HOST_ID]: seen }),
    );
    seedRows(client, [
      arranged({
        thread_id: threadId,
        project_id: "proj-a",
        title: "Older completed row",
        status: "idle",
        completed_at: BASE + 100,
      }),
    ]);
    const first = renderApp(client);
    await waitFor(() =>
      expect(
        card(threadId).querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull(),
    );

    await user.click(card(threadId).querySelector("button") as HTMLElement);
    await waitFor(() =>
      expect(
        card(threadId).querySelector("[data-thread-run-state]"),
      ).toBeNull(),
    );
    const storedSeen = JSON.parse(
      localStorage.getItem("braid.thread-run-completions-seen") ?? "null",
    ) as Record<string, Record<string, number>>;
    expect(storedSeen[HOST_ID]?.[threadId]).toBe(BASE + 100);
    expect(Object.keys(storedSeen[HOST_ID] ?? {})).toHaveLength(521);

    first.unmount();
    renderApp(client);
    await waitFor(() => expect(card(threadId)).not.toBeNull());
    expect(
      card(threadId).querySelector('[data-thread-run-state="done"]'),
    ).toBeNull();
  });

  it("clears local completion marks when a thread fails or requires authentication", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const errorRow = "error-row";
    const authRow = "auth-row";
    seedRows(client, [
      arranged({
        thread_id: errorRow,
        project_id: "proj-a",
        title: "Error row",
        status: "working",
      }),
      arranged({
        thread_id: authRow,
        project_id: "proj-a",
        title: "Auth row",
        status: "working",
      }),
    ]);
    renderApp(client);
    await waitFor(() => {
      expect(card(errorRow)).not.toBeNull();
      expect(card(authRow)).not.toBeNull();
    });

    let seq = 900;
    const update = (threadId: string, status: Thread["status"]) => {
      seq += 1;
      act(() => {
        client.store.applyEvent(HOST_ID, {
          seq,
          stream_id: `thread:${threadId}`,
          event: {
            type: "thread_updated",
            thread: arranged({
              thread_id: threadId,
              project_id: "proj-a",
              title: threadId === errorRow ? "Error row" : "Auth row",
              status,
            }),
          },
        });
      });
    };

    update(errorRow, "idle");
    update(authRow, "idle");
    await waitFor(() => {
      expect(
        card(errorRow).querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull();
      expect(
        card(authRow).querySelector('[data-thread-run-state="done"]'),
      ).not.toBeNull();
    });

    update(errorRow, "error");
    update(authRow, "auth_required");
    await waitFor(() => {
      const stored = JSON.parse(
        localStorage.getItem("braid.thread-run-completions") ?? "{}",
      ) as Record<string, Record<string, number>>;
      expect(stored[HOST_ID]?.[errorRow]).toBeUndefined();
      expect(stored[HOST_ID]?.[authRow]).toBeUndefined();
    });

    update(errorRow, "idle");
    update(authRow, "idle");
    await waitFor(() => {
      expect(card(errorRow)).not.toBeNull();
      expect(card(authRow)).not.toBeNull();
    });
    expect(
      card(errorRow).querySelector('[data-thread-run-state="done"]'),
    ).toBeNull();
    expect(
      card(authRow).querySelector('[data-thread-run-state="done"]'),
    ).toBeNull();
  });

  it("keeps brand colors on the card agent marks", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({
        thread_id: "codex-run",
        project_id: "proj-a",
        provider: "codex",
      }),
      arranged({
        thread_id: "claude-run",
        project_id: "proj-a",
        provider: "claude",
      }),
    ]);
    renderApp(client);
    await waitFor(() => expect(card("codex-run")).not.toBeNull());

    const codexMark = card("codex-run").querySelector(
      '[data-agent-logo="codex"]',
    );
    expect(codexMark?.querySelector("linearGradient")).not.toBeNull();
    const claudePath = card("claude-run")
      .querySelector('[data-agent-logo="claude"]')
      ?.querySelector("path");
    expect(claudePath?.getAttribute("fill")?.toUpperCase()).toContain(
      "#D97757",
    );
  });

  it("hides projects without unarchived conversations", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
      project("proj-c", "Gamma"),
    ]);
    client.http.listThreads.mockResolvedValue([]);
    seedRows(client, [
      arranged({
        thread_id: "alpha-live",
        project_id: "proj-a",
        title: "Alpha live",
      }),
      arranged({
        thread_id: "beta-archived",
        project_id: "proj-b",
        title: "Beta archived",
        archived_at: BASE,
      }),
    ]);
    renderApp(client);
    const list = listScroller();
    await waitFor(() => expect(card("alpha-live")).not.toBeNull());
    expect(list.querySelectorAll("[data-folder-header]")).toHaveLength(1);
    expect(
      list.querySelector('[data-folder-header][data-project-id="proj-a"]'),
    ).not.toBeNull();
    expect(
      list.querySelector('[data-folder-header][data-project-id="proj-b"]'),
    ).toBeNull();
    expect(
      list.querySelector('[data-folder-header][data-project-id="proj-c"]'),
    ).toBeNull();
  });

  it("hides empty projects and shows one empty state when none has conversations", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    const list = listScroller();
    await waitFor(() =>
      expect(
        within(list).getByText("No conversations yet."),
      ).toBeInTheDocument(),
    );
    expect(list.querySelectorAll("[data-folder-header]")).toHaveLength(0);
    expect(list.querySelectorAll("[data-thread-card]")).toHaveLength(0);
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

  it("shows project badge, agent marks and status dot on an active row and one compact archived row", async () => {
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
        thread_id: "ac",
        project_id: "proj-a",
        status: "working",
      }),
    ]);
    renderApp(client);
    expandArchived();
    await waitFor(() => expect(card("ar")).not.toBeNull());

    expect(card("ar")).toHaveAttribute("data-archived", "true");
    expect(card("ar")).toHaveAttribute("data-status-dot", "accent");
    expect(card("ar").getAttribute("aria-label")).toBe("ar");
    expect(card("ar").querySelector("[data-project-badge]")).toBeNull();
    expect(card("ar").querySelector("[data-thread-host]")).toBeNull();
    // The archived row stays compact but never drops a live run signal.
    expect(card("ar").querySelector("[data-running-marker]")).toHaveAttribute(
      "data-status-ring",
      "running",
    );
    expect(
      card("ar").querySelector("[data-compact-project]"),
    ).toHaveTextContent("Alpha");
    expect(card("ar").querySelector("[data-compact-meta]")).not.toBeNull();
    expect(card("ar").querySelector("[data-agent-line]")).toBeNull();
    expect(card("ar").querySelector("[data-agent-logo]")).not.toBeNull();
    expect(card("ar").textContent).not.toMatch(/\bArchived\b/);
    expect(
      within(card("ar")).queryByRole("button", { name: "Archive thread" }),
    ).toBeNull();
    expect(card("ac").querySelector("[data-project-badge]")).toBeNull();
    expect(card("ac")).not.toHaveTextContent("Alpha");
    expect(card("ac").querySelector("[data-thread-host]")).toBeNull();
    expect(card("ac").querySelector("[data-agent-logo]")).not.toBeNull();
    expect(within(section("Archived")).getByText("ar")).toBeInTheDocument();
    for (const row of document.querySelectorAll("[data-thread-card]")) {
      expect(row.textContent ?? "").not.toMatch(/branch|pull request|issue/i);
    }
  });

  it("renders hover preview card with full title, project, host, branch, model and handoff metadata", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      display_name: "于起宇 的MacBook Pro",
      available_providers: [
        {
          provider_id: "codex",
          display_name: "Codex",
          version: "1.0.0",
          health: { status: "ready", detail: null },
          models: [
            {
              model_id: "gpt-5.6-luna",
              display_name: "5.6 Luna",
              reasoning_efforts: ["high"],
              default_reasoning_effort: "high",
            },
          ],
          capabilities: {
            supports_active_steering: true,
            supports_queued_messages: true,
            supports_interrupt_restart: false,
            supports_active_approval: true,
            supports_reasoning_effort: true,
            supports_plan_mode: false,
            supports_session_resume: true,
            supports_session_fork: false,
            supports_subagent_events: false,
            supports_subagent_steer: false,
            supports_subagent_cancel: false,
            supports_child_approval: false,
            supports_agent_extensions: false,
            permission_modes: ["supervised", "full_access"],
          },
        },
        {
          provider_id: "claude",
          display_name: "Claude",
          version: "1.0.0",
          health: { status: "ready", detail: null },
          models: [],
          capabilities: {
            supports_active_steering: false,
            supports_queued_messages: true,
            supports_interrupt_restart: false,
            supports_active_approval: true,
            supports_reasoning_effort: false,
            supports_plan_mode: false,
            supports_session_resume: true,
            supports_session_fork: false,
            supports_subagent_events: false,
            supports_subagent_steer: false,
            supports_subagent_cancel: false,
            supports_child_approval: false,
            supports_agent_extensions: false,
            permission_modes: ["supervised", "full_access"],
          },
        },
      ],
    });
    client.http.listProjects.mockResolvedValue([
      project("proj-tu", "t3-ui-demo"),
    ]);
    client.http.listWorkspaces.mockResolvedValue([
      {
        workspace_id: "ws-tu",
        project_id: "proj-tu",
        kind: "main",
        status: "active",
        branch_name: "feat/sidebar-card",
        worktree_path: "/work/t3-ui-demo",
        created_at: 1,
        updated_at: 1,
        base_branch: "main",
      },
    ]);
    seedRows(client, [
      arranged({
        thread_id: "preview-row",
        project_id: "proj-tu",
        workspace_id: "ws-tu",
        title: "Unspecified Thread Subject",
        provider: "codex",
        model: "gpt-5.6-luna",
        status: "working",
      }),
    ]);
    act(() => {
      client.store.applyEvent(HOST_ID, {
        seq: 10,
        stream_id: "thread:preview-row",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-1",
            thread_id: "preview-row",
            turn_id: null,
            kind: "handoff",
            summary: "Handed off from Claude",
            payload: {
              previous_provider: "claude",
              next_provider: "codex",
            },
            created_at: BASE,
          },
        },
      });
    });

    renderApp(client);
    await waitFor(() => expect(card("preview-row")).not.toBeNull());

    const row = card("preview-row");
    const header = listScroller().querySelector(
      '[data-folder-header][data-project-id="proj-tu"]',
    ) as HTMLElement;
    const projectHeaderIcon = header.querySelector(
      '[data-project-badge="proj-tu"]',
    );
    expect(projectHeaderIcon).not.toBeNull();
    expect(projectHeaderIcon?.getAttribute("class")).toContain("lucide-folder");
    // An in-flight row stays under its project group, so it omits the
    // redundant project badge on the card while the preview still names it.
    expect(row.querySelector('[data-project-badge="proj-tu"]')).toBeNull();
    expect(row.querySelector("[data-thread-host]")).toBeNull();
    expect(row).not.toHaveTextContent("于起宇 的MacBook Pro");
    // Multi-agent sessions show overlapping title avatars plus one agent line
    // per involved real provider (handoff origin first, current last).
    expect(row.querySelectorAll("[data-multi-avatar]")).toHaveLength(2);
    expect(row.querySelectorAll("[data-agent-line]")).toHaveLength(2);
    expect(
      row.querySelector(
        '[data-agent-line="claude"] [data-agent-logo="claude"]',
      ),
    ).not.toBeNull();
    expect(
      row.querySelector('[data-agent-line="codex"] [data-agent-logo="codex"]'),
    ).not.toBeNull();

    const trigger = row.parentElement as HTMLElement;
    fireEvent.mouseMove(trigger);
    fireEvent.pointerMove(trigger);
    fireEvent.mouseEnter(trigger);
    fireEvent.pointerEnter(trigger);

    const popup = await waitFor(
      () => {
        const el = document.querySelector(
          '[data-thread-preview-card="preview-row"]',
        ) as HTMLElement | null;
        expect(el).not.toBeNull();
        return el as HTMLElement;
      },
      { timeout: 1500 },
    );

    expect(popup).toHaveTextContent("Unspecified Thread Subject");
    expect(popup).toHaveTextContent("t3-ui-demo");
    expect(popup).toHaveTextContent("于起宇 的MacBook Pro");
    expect(
      popup.querySelector('[data-preview-field="branch"]'),
    ).toHaveTextContent("feat/sidebar-card");
    expect(
      popup.querySelector('[data-preview-field="base-branch"]'),
    ).toHaveTextContent("From main");
    expect(
      popup.querySelector('[data-preview-field="model"]'),
    ).toHaveTextContent("5.6 Luna");
    expect(
      popup.querySelector('[data-preview-field="model"]'),
    ).not.toHaveTextContent("high");
    expect(
      popup.querySelector('[data-preview-field="reasoning-effort"]'),
    ).toHaveTextContent("High");
    expect(popup).toHaveTextContent("Handed off from Claude");
    expect(
      popup.querySelector('[data-preview-field="agents"]'),
    ).toHaveTextContent("Claude");
    expect(
      popup.querySelector('[data-preview-field="agents"]'),
    ).toHaveTextContent("Codex");
    expect(popup).toHaveTextContent("Working");

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(
        document.querySelector('[data-thread-preview-card="preview-row"]'),
      ).toBeNull(),
    );
  });

  it("omits the source branch row when the workspace has no base branch", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.listWorkspaces.mockResolvedValue([
      {
        workspace_id: "ws-main",
        project_id: "proj-a",
        kind: "main",
        status: "active",
        branch_name: "main",
        worktree_path: "/work/proj-a",
        created_at: 1,
        updated_at: 1,
        base_branch: null,
      },
    ]);
    seedRows(client, [
      arranged({
        thread_id: "no-base-preview",
        project_id: "proj-a",
        workspace_id: "ws-main",
        title: "No base branch",
      }),
    ]);

    renderApp(client);
    await waitFor(() => expect(card("no-base-preview")).not.toBeNull());

    const row = card("no-base-preview");
    const trigger = row.parentElement as HTMLElement;
    fireEvent.mouseMove(trigger);
    fireEvent.pointerMove(trigger);
    fireEvent.mouseEnter(trigger);
    fireEvent.pointerEnter(trigger);

    const popup = await waitFor(
      () => {
        const el = document.querySelector(
          '[data-thread-preview-card="no-base-preview"]',
        ) as HTMLElement | null;
        expect(el).not.toBeNull();
        return el as HTMLElement;
      },
      { timeout: 1500 },
    );

    expect(
      popup.querySelector('[data-preview-field="branch"]'),
    ).toHaveTextContent("main");
    expect(
      popup.querySelector('[data-preview-field="base-branch"]'),
    ).toBeNull();
  });

  it("shows branch and separate model and reasoning effort rows for No Project hover previews", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    client.http.listWorkspaces.mockResolvedValue([
      {
        workspace_id: "ws-no-project",
        project_id: NO_PROJECT_ID,
        kind: "main",
        status: "active",
        branch_name: "scratch-branch",
        worktree_path: "/tmp/no-project",
        created_at: 1,
        updated_at: 1,
        base_branch: "main",
      },
    ]);
    seedRows(client, [
      arranged({
        thread_id: "scratch-preview",
        project_id: NO_PROJECT_ID,
        workspace_id: "ws-no-project",
        title: "Scratch inspection",
        provider: "codex",
        model: "codex/gpt-5",
        reasoning_effort: "xhigh",
      }),
    ]);

    renderApp(client);
    await waitFor(() => expect(card("scratch-preview")).not.toBeNull());

    const row = card("scratch-preview");
    const trigger = row.parentElement as HTMLElement;
    fireEvent.mouseMove(trigger);
    fireEvent.pointerMove(trigger);
    fireEvent.mouseEnter(trigger);
    fireEvent.pointerEnter(trigger);

    const popup = await waitFor(
      () => {
        const el = document.querySelector(
          '[data-thread-preview-card="scratch-preview"]',
        ) as HTMLElement | null;
        expect(el).not.toBeNull();
        return el as HTMLElement;
      },
      { timeout: 1500 },
    );

    expect(
      popup.querySelector('[data-preview-field="branch"]'),
    ).toHaveTextContent("scratch-branch");
    expect(
      popup.querySelector('[data-preview-field="model"]'),
    ).toHaveTextContent("gpt-5");
    expect(
      popup.querySelector('[data-preview-field="reasoning-effort"]'),
    ).toHaveTextContent("Xhigh");
  });

  it("derives involved agents from loaded turns and copies the branch with error feedback", async () => {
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
      const { client } = createFakeClient();
      client.store.setHostDescriptor(HOST_ID, descriptor());
      client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
      client.http.listWorkspaces.mockResolvedValue([
        {
          workspace_id: "ws-1",
          project_id: "proj-a",
          kind: "main",
          status: "active",
          branch_name: "feat/card-branch",
          worktree_path: "/work/proj-a",
          created_at: 1,
          updated_at: 1,
          base_branch: "main",
        },
      ]);
      const row = arranged({
        thread_id: "multi-turn",
        project_id: "proj-a",
        workspace_id: "ws-1",
        title: "Multi turn",
        provider: "codex",
        model: "gpt-5",
      });
      seedThread(client, row, [
        {
          ...persistedTurn("multi-turn"),
          turn_id: "turn-1",
          ordinal: 1,
          provider: "claude",
          model: "claude-sonnet-4",
        },
        {
          ...persistedTurn("multi-turn"),
          turn_id: "turn-2",
          ordinal: 2,
          provider: "codex",
          model: "codex-model",
        },
      ]);

      renderApp(client);
      await waitFor(() => expect(card("multi-turn")).not.toBeNull());
      const cardEl = card("multi-turn");
      // Distinct providers observed in loaded turns drive the multi-agent card;
      // the current provider is listed last and nothing is invented.
      const lines = [...cardEl.querySelectorAll("[data-agent-line]")].map(
        (line) => line.getAttribute("data-agent-line"),
      );
      expect(lines).toEqual(["claude", "codex"]);
      expect(cardEl.querySelectorAll("[data-multi-avatar]")).toHaveLength(2);
      expect(
        cardEl.querySelector('[data-agent-line="claude"]')?.textContent,
      ).toContain("claude-sonnet-4");
      expect(
        cardEl.querySelector('[data-agent-line="codex"]')?.textContent,
      ).toContain("gpt-5");

      await user.hover(cardEl);
      await user.click(
        within(cardEl).getByRole("button", { name: "Copy branch name" }),
      );
      expect(writeText).toHaveBeenCalledWith("feat/card-branch");

      writeText.mockRejectedValueOnce(new Error("denied"));
      await user.click(
        within(cardEl).getByRole("button", { name: "Copy branch name" }),
      );
      expect(await within(cardEl).findByRole("alert")).toHaveTextContent(
        "Could not copy the thread details to the clipboard.",
      );
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("does not fabricate a branch or copy control when no branch is known", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      { ...project("proj-a", "Alpha"), default_branch: "" },
    ]);
    client.http.listWorkspaces.mockResolvedValue([]);
    const row = arranged({
      thread_id: "no-branch",
      project_id: "proj-a",
      workspace_id: "ws-missing",
      title: "No branch row",
    });
    seedThread(client, row);

    renderApp(client);
    await waitFor(() => expect(card("no-branch")).not.toBeNull());
    const cardEl = card("no-branch");
    expect(cardEl).toHaveTextContent("No branch");
    expect(cardEl).not.toHaveTextContent(/\bmain\b/);
    expect(
      within(cardEl).queryByRole("button", { name: "Copy branch name" }),
    ).toBeNull();
  });

  it("persists collapsed project groups across reloads and auto-expands on thread selection", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    seedRows(client, [
      arranged({ thread_id: "a1", project_id: "proj-a", title: "Alpha task" }),
      arranged({ thread_id: "b1", project_id: "proj-b", title: "Beta task" }),
    ]);

    const first = renderApp(client);
    await waitFor(() => expect(card("a1")).not.toBeNull());

    const alphaHeader = listScroller().querySelector(
      '[data-folder-header][data-project-id="proj-a"]',
    ) as HTMLButtonElement;
    await user.click(alphaHeader);
    expect(alphaHeader).toHaveAttribute("aria-expanded", "false");
    expect(listScroller().querySelector('[data-thread-id="a1"]')).toBeNull();

    const stored = JSON.parse(
      localStorage.getItem("braid.preferences") ?? "{}",
    );
    expect(stored.sidebar?.collapsedProjects).toEqual(["proj-a"]);
    first.unmount();

    // Re-mounting restores the persisted collapsed state from localStorage.
    const { client: reloaded } = createFakeClient();
    reloaded.store.setHostDescriptor(HOST_ID, descriptor());
    reloaded.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    seedRows(reloaded, [
      arranged({ thread_id: "a1", project_id: "proj-a", title: "Alpha task" }),
      arranged({ thread_id: "b1", project_id: "proj-b", title: "Beta task" }),
    ]);
    renderApp(reloaded);
    await waitFor(() => expect(card("b1")).not.toBeNull());
    const reloadedHeader = listScroller().querySelector(
      '[data-folder-header][data-project-id="proj-a"]',
    ) as HTMLButtonElement;
    expect(reloadedHeader).toHaveAttribute("aria-expanded", "false");
    expect(listScroller().querySelector('[data-thread-id="a1"]')).toBeNull();

    // Expanding a collapsed header reveals its threads without opening one.
    await user.click(reloadedHeader);
    expect(reloadedHeader).toHaveAttribute("aria-expanded", "true");
    expect(card("a1")).not.toBeNull();
    expect(card("a1")).not.toHaveAttribute("aria-current", "true");
  });

  it("keeps Shift range selection scoped to one project group and disambiguates duplicate project names", async () => {
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      { ...project("proj-work", "web"), root_path: "/Users/dev/work/web" },
      {
        ...project("proj-personal", "web"),
        root_path: "/Users/dev/personal/web",
      },
    ]);
    seedRows(client, [
      arranged({
        thread_id: "w1",
        project_id: "proj-work",
        updated_at: BASE + 300,
      }),
      arranged({
        thread_id: "w2",
        project_id: "proj-work",
        updated_at: BASE + 200,
      }),
      arranged({
        thread_id: "p1",
        project_id: "proj-personal",
        updated_at: BASE + 100,
      }),
    ]);

    renderApp(client);
    await waitFor(() => {
      expect(card("w1")).not.toBeNull();
      expect(card("p1")).not.toBeNull();
    });

    expect(
      listScroller().querySelector('[data-project-disambiguator="proj-work"]'),
    ).toHaveTextContent("work");
    expect(
      listScroller().querySelector(
        '[data-project-disambiguator="proj-personal"]',
      ),
    ).toHaveTextContent("personal");

    // Anchor in proj-work, Shift-click w2 selects range within proj-work.
    fireEvent.click(card("w1"), { ctrlKey: true });
    fireEvent.click(card("w2"), { shiftKey: true });
    expect(card("w1")).toHaveAttribute("data-selected", "true");
    expect(card("w2")).toHaveAttribute("data-selected", "true");

    // Shift-clicking across to proj-personal collapses to a single selection in proj-personal.
    fireEvent.click(card("p1"), { shiftKey: true });
    expect(card("p1")).toHaveAttribute("data-selected", "true");
    expect(card("w1")).not.toHaveAttribute("data-selected", "true");
    expect(card("w2")).not.toHaveAttribute("data-selected", "true");
  });

  it("keeps home workspace and opens explicit thread cleanly from flat cards", async () => {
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
    await sidebar();
    await waitFor(() => expect(card(beta.thread_id)).not.toBeNull());
    await startNoProjectDraft(user);
    expect(
      within(threadWorkspace()).getByText("Hey, what should we build today?"),
    ).toBeInTheDocument();

    fireEvent.click(
      within(card(beta.thread_id)).getByRole("button", { name: "Beta thread" }),
    );
    const workspace = threadWorkspace();
    await waitFor(() =>
      expect(
        within(workspace).getByText("Persisted archived answer"),
      ).toBeInTheDocument(),
    );
    expect(
      within(workspace).getByRole("heading", { name: "Beta thread" }),
    ).toBeInTheDocument();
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
        "Ask anything, @ to mention, / for skills and commands",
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

  it("expands the Copy submenu on hover and copies the branch and thread reference", async () => {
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
      const client = projectionClient(createFakeClient().client);
      client.store.setHostDescriptor(HOST_ID, descriptor());
      client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
      seedRows(client, [
        arranged({
          thread_id: "row",
          project_id: "proj-a",
          title: "Hover row",
        }),
      ]);
      renderApp(client);
      await sidebar();
      await waitFor(() => expect(card("row")).not.toBeNull());

      fireEvent.mouseEnter(card("row"));
      await user.click(
        within(card("row")).getByRole("button", { name: "Thread actions" }),
      );
      expect(
        screen.queryByRole("menuitem", { name: "Thread name" }),
      ).toBeNull();
      await user.hover(screen.getByRole("menuitem", { name: "Copy" }));
      const threadName = await screen.findByRole("menuitem", {
        name: "Thread name",
      });
      expect(threadName).toBeInTheDocument();
      expect(
        screen.getByRole("menuitem", { name: "Branch" }),
      ).toBeInTheDocument();

      await user.click(
        screen.getByRole("menuitem", { name: "Thread reference" }),
      );
      expect(writeText).toHaveBeenCalledWith("braid-ctx://v1/thread/row");
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("offers fork and merge-conflict ignore actions in the card actions menu", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "row", project_id: "proj-a", title: "Action row" }),
    ]);
    renderApp(client);
    await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());
    applyWorkspaceConflict(client, "ws-1", 983);
    await waitFor(() =>
      expect(
        card("row").querySelector('[data-thread-run-state="conflict"]'),
      ).not.toBeNull(),
    );

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Ignore merge conflict" }),
    );
    await waitFor(() =>
      expect(
        dispatched(client, "workspace_dismiss_merge_conflict"),
      ).toHaveLength(1),
    );

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Fork conversation" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_fork")).toEqual([
        expect.objectContaining({ thread_id: "row" }),
      ]),
    );
  });

  it("exposes archive and overflow actions on hover/focus, pins via menu and saves inline rename on Enter", async () => {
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
      within(card("row")).queryByRole("button", { name: "Pin thread" }),
    ).toBeNull();
    const archiveButton = within(card("row")).getByRole("button", {
      name: "Archive thread",
    });
    expect(archiveButton.textContent).toBe("");

    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Pin" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toHaveLength(1),
    );
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    expect(
      within(screen.getByRole("region", { name: "Pinned" })).getByText("row"),
    ).toBeInTheDocument();

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const input = await screen.findByRole("textbox", { name: "Thread title" });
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
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Pin" }));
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

  it("keeps an active pin notice when a later archive is rejected", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "row", project_id: "proj-a" }),
      arranged({ thread_id: "other", project_id: "proj-a" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("other")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Pin" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toHaveLength(1),
    );
    const pinned = await within(root).findByRole("status");
    expect(pinned).toHaveTextContent(/pinned 1 thread/i);
    expect(archiveNotice(root)).toBeNull();

    client.submit.mockImplementationOnce(async () => {
      throw new Error("archive denied");
    });
    await archiveRow(user, client, "other");

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "archive denied",
    );
    await waitFor(() => {
      const status = within(root).queryByRole("status");
      expect(status).not.toBeNull();
      expect(status).toHaveTextContent("Pinned 1 thread");
    });
    expect(archiveNotice(root)).toBeNull();
    expect(within(root).getAllByRole("status")).toHaveLength(1);
    expect(within(root).queryByText(/archiving/i)).toBeNull();
    expect(
      listScroller().querySelector(
        '#sidebar-threads-list [data-thread-id="other"]',
      ),
    ).not.toBeNull();

    const restored = within(root).getByRole("status");
    await user.click(within(restored).getByRole("button", { name: "Undo" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_unpin")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_unpin")[0]).toEqual(
      expect.objectContaining({ thread_id: "row" }),
    );
    await waitFor(() => expect(within(root).queryByRole("status")).toBeNull());
  });

  it("replaces an active pin notice only after an archive is accepted", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "row", project_id: "proj-a" }),
      arranged({ thread_id: "other", project_id: "proj-a" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("other")).not.toBeNull());

    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Pin" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toHaveLength(1),
    );
    expect(await within(root).findByRole("status")).toHaveTextContent(
      /pinned 1 thread/i,
    );

    await archiveRow(user, client, "other");
    const archive = await waitForArchiveNotice(root);
    await waitFor(() => expect(archive).toHaveTextContent("Archived 1 thread"));
    await waitFor(() => {
      const statuses = within(root).getAllByRole("status");
      expect(statuses).toHaveLength(1);
      expect(statuses[0]).toBe(archiveNotice(root));
      expect(within(root).queryByText(/Pinned 1 thread/i)).toBeNull();
    });
    expect(
      listScroller().querySelector(
        '#sidebar-threads-list [data-thread-id="other"]',
      ),
    ).toBeNull();

    await user.click(within(archive).getByRole("button", { name: "Undo" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_unarchive")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_unarchive")[0]).toEqual(
      expect.objectContaining({ thread_id: "other" }),
    );
    expect(dispatched(client, "thread_unpin")).toHaveLength(0);
    await waitFor(() => {
      const confirmation = archiveNotice(root);
      expect(confirmation).not.toBeNull();
      expect(confirmation).toHaveTextContent("Archive undone");
      expect(confirmation).toHaveTextContent(/other/i);
    });
    await waitFor(() =>
      expect(
        listScroller().querySelector(
          '#sidebar-threads-list [data-thread-id="other"]',
        ),
      ).not.toBeNull(),
    );
  });

  it("replaces an active archive notice when a later pin is accepted", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "row", project_id: "proj-a" }),
      arranged({ thread_id: "other", project_id: "proj-a" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("other")).not.toBeNull());

    await archiveRow(user, client, "row");
    const archive = await waitForArchiveNotice(root);
    await waitFor(() => expect(archive).toHaveTextContent("Archived 1 thread"));

    fireEvent.mouseEnter(card("other"));
    await user.click(
      within(card("other")).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Pin" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toHaveLength(1),
    );
    await waitFor(() => {
      expect(archiveNotice(root)).toBeNull();
      const status = within(root).queryByRole("status");
      expect(status).not.toBeNull();
      expect(status).toHaveTextContent("Pinned 1 thread");
    });
    expect(within(root).getAllByRole("status")).toHaveLength(1);
  });

  it("undoes an archived thread with Mod+Z and shows the confirmation", async () => {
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
    expect(
      listScroller().querySelector(
        '#sidebar-threads-list [data-thread-id="row"]',
      ),
    ).not.toBeNull();
    const confirmation = await within(root).findByRole("status");
    expect(confirmation).toHaveTextContent(/archive undone/i);
    expect(confirmation).toHaveTextContent(/row/i);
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
    await waitFor(() => {
      const activeNotice = archiveNotice(root);
      expect(activeNotice).not.toBeNull();
      expect(activeNotice).toHaveTextContent("Archived 1 thread");
      expect(
        within(activeNotice as HTMLElement).getByRole("button", {
          name: "Undo",
        }),
      ).toBeEnabled();
    });
    expect(within(root).queryByText(/unarchived/i)).toBeNull();
    expect(within(root).queryByText(/archive undone/i)).toBeNull();
  });

  it("shows the stacked archive notice with expand, collapse and Escape", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "row", project_id: "proj-a", title: "Row one" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    await archiveRow(user, client, "row");

    let notice = await waitForArchiveNotice(root);
    expect(notice).toHaveAttribute("role", "status");
    expect(notice).toHaveTextContent("Archived 1 thread");
    const collapsedProgress = notice.querySelector<HTMLElement>(
      "[data-archive-progress]",
    );
    expect(collapsedProgress).not.toBeNull();
    expect(collapsedProgress?.style.width).toMatch(/%$/);
    expect(ghostLayers(notice)).toHaveLength(0);
    expect(notice).not.toHaveClass("pt-[26px]");
    expect(
      within(notice).queryByRole("button", { name: "Undo all" }),
    ).toBeNull();
    expect(
      within(notice).getByRole("button", { name: "Undo" }),
    ).toBeInTheDocument();
    expect(notice.querySelectorAll("[data-archive-row]")).toHaveLength(0);

    await user.click(
      within(notice).getByRole("button", {
        name: "Click to expand archived list",
      }),
    );
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(
        within(notice).queryByRole("button", { name: "Undo all" }),
      ).not.toBeNull();
    });
    expect(
      within(notice).getByRole("button", { name: "Collapse archived list" }),
    ).toBeInTheDocument();
    expect(within(notice).queryByText(/Undo within/i)).toBeNull();
    const rows = archiveNoticeRows(notice);
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-archive-row", "row");
    expect(within(rows[0]).getByText("Row one")).toBeInTheDocument();
    expect(
      within(rows[0]).getByRole("button", {
        name: "Undo archive of “Row one”",
      }),
    ).toBeInTheDocument();
    expect(within(rows[0]).getAllByRole("button")).toHaveLength(1);
    expect(rows[0]).not.toHaveTextContent(/Alpha|8s|Undo within/i);
    const expandedProgress = notice.querySelector<HTMLElement>(
      "[data-archive-progress]",
    );
    expect(expandedProgress).not.toBeNull();
    expect(expandedProgress?.style.width).toMatch(/%$/);
    expect(notice.querySelectorAll("[data-archive-progress]")).toHaveLength(1);
    expect(within(notice).queryByText(/list shows about 3 rows/i)).toBeNull();
    expect(within(notice).queryByText(/Scroll to see all/i)).toBeNull();

    await user.click(
      within(notice).getByRole("button", { name: "Collapse archived list" }),
    );
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(
        within(notice).queryByRole("button", {
          name: "Click to expand archived list",
        }),
      ).not.toBeNull();
    });
    expect(
      within(notice).queryByRole("button", { name: "Undo all" }),
    ).toBeNull();
    expect(notice.querySelectorAll("[data-archive-row]")).toHaveLength(0);
    expect(
      within(notice).getByRole("button", { name: "Undo" }),
    ).toBeInTheDocument();
    expect(ghostLayers(notice)).toHaveLength(0);

    await user.click(
      within(notice).getByRole("button", {
        name: "Click to expand archived list",
      }),
    );
    await waitFor(() =>
      expect(
        within(archiveNotice(root) as HTMLElement).queryByRole("button", {
          name: "Undo all",
        }),
      ).not.toBeNull(),
    );
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(
        within(notice).queryByRole("button", {
          name: "Click to expand archived list",
        }),
      ).not.toBeNull();
    });
    expect(
      within(notice).queryByRole("button", { name: "Undo all" }),
    ).toBeNull();
  });

  it("caps the expanded list, undoes a single row and undoes all with a confirmation", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(
      client,
      [1, 2, 3, 4, 5].map((index) =>
        arranged({
          thread_id: `t${index}`,
          project_id: "proj-a",
          title: `Thread ${index}`,
        }),
      ),
    );
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("t5")).not.toBeNull());

    for (const id of ["t1", "t2", "t3"]) {
      await archiveRow(user, client, id);
    }
    let notice = await waitForArchiveNotice(root);
    await waitFor(() => expect(notice).toHaveTextContent("Archived 3 threads"));
    expect(ghostLayers(notice)).toHaveLength(2);

    for (const id of ["t4", "t5"]) {
      await archiveRow(user, client, id);
    }
    notice = await waitForArchiveNotice(root);
    await waitFor(() => expect(notice).toHaveTextContent("Archived 5 threads"));
    expect(ghostLayers(notice)).toHaveLength(2);
    expect(notice.querySelectorAll("[data-archive-row]")).toHaveLength(0);

    await user.click(
      within(notice).getByRole("button", {
        name: "Click to expand archived list",
      }),
    );
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(notice.querySelectorAll("[data-archive-row]")).toHaveLength(5);
    });
    const list = notice.querySelector<HTMLElement>("[data-archive-list]");
    expect(list).not.toBeNull();
    expect(list).toHaveClass("max-h-[138px]");
    expect(list).toHaveClass("overflow-y-auto");
    expect(
      within(notice).getByText("5 archived · list shows about 3 rows"),
    ).toBeInTheDocument();
    expect(within(notice).getByText("Scroll to see all")).toBeInTheDocument();
    const itemRows = archiveNoticeRows(notice);
    expect(itemRows.map((row) => row.getAttribute("data-archive-row"))).toEqual(
      expect.arrayContaining(["t1", "t2", "t3", "t4", "t5"]),
    );
    for (const row of itemRows) {
      const id = row.getAttribute("data-archive-row") as string;
      const title = `Thread ${id.slice(1)}`;
      expect(within(row).getByText(title)).toBeInTheDocument();
      expect(within(row).getAllByRole("button")).toHaveLength(1);
      expect(
        within(row).getByRole("button", {
          name: `Undo archive of “${title}”`,
        }),
      ).toBeInTheDocument();
      expect(row).not.toHaveTextContent(/Alpha|8s|Undo within/i);
    }

    const thirdRow = notice.querySelector<HTMLElement>(
      '[data-archive-row="t3"]',
    );
    expect(thirdRow).not.toBeNull();
    await user.click(
      within(thirdRow as HTMLElement).getByRole("button", {
        name: "Undo archive of “Thread 3”",
      }),
    );
    await waitFor(() =>
      expect(
        dispatched(client, "thread_unarchive").map(
          (command) => command.thread_id,
        ),
      ).toEqual(["t3"]),
    );
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(notice.querySelector('[data-archive-row="t3"]')).toBeNull();
    });
    expect(notice.querySelectorAll("[data-archive-row]")).toHaveLength(4);
    expect(
      within(notice).getByRole("button", { name: "Undo all" }),
    ).toBeInTheDocument();
    expect(
      within(notice).getByRole("button", { name: "Collapse archived list" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(
        listScroller().querySelector(
          '#sidebar-threads-list [data-thread-id="t3"]',
        ),
      ).not.toBeNull(),
    );

    await user.click(within(notice).getByRole("button", { name: "Undo all" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_unarchive")).toHaveLength(5),
    );
    expect(
      dispatched(client, "thread_unarchive").map(
        (command) => command.thread_id,
      ),
    ).toEqual(expect.arrayContaining(["t1", "t2", "t3", "t4", "t5"]));
    await waitFor(() => {
      const confirmation = archiveNotice(root);
      expect(confirmation).not.toBeNull();
      expect(confirmation).toHaveTextContent("Archive undone");
      expect(confirmation).toHaveTextContent(
        "4 conversations moved back to their projects",
      );
    });
    const confirmation = archiveNotice(root) as HTMLElement;
    expect(
      within(confirmation).queryByRole("button", { name: "Undo" }),
    ).toBeNull();
    expect(
      within(confirmation).queryByRole("button", { name: "Undo all" }),
    ).toBeNull();
    expect(within(confirmation).queryAllByRole("button")).toHaveLength(0);
    for (const id of ["t1", "t2", "t3", "t4", "t5"]) {
      await waitFor(() =>
        expect(
          listScroller().querySelector(
            `#sidebar-threads-list [data-thread-id="${id}"]`,
          ),
        ).not.toBeNull(),
      );
    }

    await waitFor(() => expect(archiveNotice(root)).toBeNull(), {
      timeout: 3_500,
    });
  }, 10_000);

  it("merges sequential archives, keeps both rows and refreshes the deadline", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    seedRows(client, [
      arranged({ thread_id: "a", project_id: "proj-a", title: "Alpha one" }),
      arranged({ thread_id: "b", project_id: "proj-b", title: "Beta one" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("b")).not.toBeNull());

    await archiveRow(user, client, "a");
    let notice = await waitForArchiveNotice(root);
    await waitFor(() => expect(notice).toHaveTextContent("Archived 1 thread"));

    const realNow = Date.now();
    const clock = vi.spyOn(Date, "now");
    clock.mockReturnValue(realNow + 5_000);
    try {
      await archiveRow(user, client, "b");
      await waitFor(() => {
        notice = archiveNotice(root) as HTMLElement;
        expect(notice).toHaveTextContent("Archived 2 threads");
      });
      expect(ghostLayers(notice)).toHaveLength(1);
      expect(root.querySelectorAll("[data-archive-notice]")).toHaveLength(1);

      await user.click(
        within(notice).getByRole("button", {
          name: "Click to expand archived list",
        }),
      );
      await waitFor(() => {
        notice = archiveNotice(root) as HTMLElement;
        expect(archiveNoticeRows(notice)).toHaveLength(2);
      });
      const mergedRows = archiveNoticeRows(notice);
      expect(
        mergedRows.map((row) => row.getAttribute("data-archive-row")),
      ).toEqual(expect.arrayContaining(["a", "b"]));
      expect(within(notice).getByText("Alpha one")).toBeInTheDocument();
      expect(within(notice).getByText("Beta one")).toBeInTheDocument();

      // Past the first archive's eight-second deadline, the merged notice is
      // still active because the second archive refreshed the deadline.
      clock.mockReturnValue(realNow + 9_000);
      await user.click(
        within(notice).getByRole("button", { name: "Undo all" }),
      );
      await waitFor(() =>
        expect(dispatched(client, "thread_unarchive")).toHaveLength(2),
      );
      expect(
        dispatched(client, "thread_unarchive").map(
          (command) => command.thread_id,
        ),
      ).toEqual(expect.arrayContaining(["a", "b"]));
      await waitFor(() => {
        const confirmation = archiveNotice(root);
        expect(confirmation).not.toBeNull();
        expect(confirmation).toHaveTextContent("Archive undone");
        expect(confirmation).toHaveTextContent(
          "2 conversations moved back to their projects",
        );
      });
    } finally {
      clock.mockRestore();
    }
  });

  it("counts concurrent pending archives in one loading card and merges them on accept", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "p1", project_id: "proj-a", title: "Pending one" }),
      arranged({ thread_id: "p2", project_id: "proj-a", title: "Pending two" }),
    ]);
    type SubmitResult = Awaited<ReturnType<FakeClient["submit"]>>;
    const original = client.submit.getMockImplementation();
    if (!original) {
      throw new Error("projection submit implementation is missing");
    }
    const pending: Array<() => Promise<void>> = [];
    client.submit.mockImplementation((command: unknown) => {
      const record = command as Record<string, unknown>;
      if (record.method === "thread_archive") {
        return new Promise<SubmitResult>((resolve, reject) => {
          pending.push(async () => {
            try {
              resolve(await original(command));
            } catch (error) {
              reject(error);
            }
          });
        });
      }
      return original(command);
    });
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("p2")).not.toBeNull());

    await archiveRow(user, client, "p1");
    await archiveRow(user, client, "p2");
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toHaveLength(2),
    );
    expect(pending).toHaveLength(2);

    const loading = await waitForArchiveNotice(root);
    await waitFor(() =>
      expect(loading).toHaveTextContent("Archiving 2 threads…"),
    );
    expect(ghostLayers(loading)).toHaveLength(1);
    expect(loading).toHaveAttribute("role", "status");
    expect(within(loading).queryByRole("button", { name: "Undo" })).toBeNull();
    expect(
      within(loading).queryByRole("button", {
        name: "Click to expand archived list",
      }),
    ).toBeNull();
    expect(within(loading).queryAllByRole("button")).toHaveLength(0);

    await act(async () => {
      for (const resolve of pending) {
        await resolve();
      }
    });

    let notice = await waitForArchiveNotice(root);
    await waitFor(() => expect(notice).toHaveTextContent("Archived 2 threads"));
    await waitFor(() => {
      expect(
        listScroller().querySelector(
          '#sidebar-threads-list [data-thread-id="p1"]',
        ),
      ).toBeNull();
      expect(
        listScroller().querySelector(
          '#sidebar-threads-list [data-thread-id="p2"]',
        ),
      ).toBeNull();
    });

    await user.click(
      within(notice).getByRole("button", {
        name: "Click to expand archived list",
      }),
    );
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(archiveNoticeRows(notice)).toHaveLength(2);
    });
    expect(
      archiveNoticeRows(notice).map((row) =>
        row.getAttribute("data-archive-row"),
      ),
    ).toEqual(expect.arrayContaining(["p1", "p2"]));

    await user.click(within(notice).getByRole("button", { name: "Undo all" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_unarchive")).toHaveLength(2),
    );
    expect(
      dispatched(client, "thread_unarchive").map(
        (command) => command.thread_id,
      ),
    ).toEqual(expect.arrayContaining(["p1", "p2"]));
    for (const id of ["p1", "p2"]) {
      await waitFor(() =>
        expect(
          listScroller().querySelector(
            `#sidebar-threads-list [data-thread-id="${id}"]`,
          ),
        ).not.toBeNull(),
      );
    }
  });

  it("clears a rejected archive notice and leaves the thread active", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "row", project_id: "proj-a", title: "Row one" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("row")).not.toBeNull());

    client.submit.mockImplementationOnce(async () => {
      throw new Error("archive denied");
    });
    fireEvent.mouseEnter(card("row"));
    await user.click(
      within(card("row")).getByRole("button", { name: "Archive thread" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "archive denied",
    );
    await waitFor(() => expect(archiveNotice(root)).toBeNull());
    expect(within(root).queryByRole("status")).toBeNull();
    expect(
      listScroller().querySelector(
        '#sidebar-threads-list [data-thread-id="row"]',
      ),
    ).not.toBeNull();
  });

  it("keeps an existing archive notice when a later archive is rejected", async () => {
    const user = userEvent.setup();
    const client = projectionClient(createFakeClient().client);
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    seedRows(client, [
      arranged({ thread_id: "a", project_id: "proj-a", title: "Alpha one" }),
      arranged({ thread_id: "b", project_id: "proj-a", title: "Beta one" }),
    ]);
    renderApp(client);
    const root = await sidebar();
    await waitFor(() => expect(card("b")).not.toBeNull());

    await archiveRow(user, client, "a");
    let notice = await waitForArchiveNotice(root);
    await waitFor(() => expect(notice).toHaveTextContent("Archived 1 thread"));

    client.submit.mockImplementationOnce(async () => {
      throw new Error("archive denied");
    });
    fireEvent.mouseEnter(card("b"));
    await user.click(
      within(card("b")).getByRole("button", { name: "Archive thread" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "archive denied",
    );
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(notice).not.toBeNull();
      expect(notice).toHaveTextContent("Archived 1 thread");
      expect(notice).not.toHaveTextContent("Archiving");
    });
    expect(notice).not.toHaveTextContent("Archived 2 threads");
    expect(
      listScroller().querySelector(
        '#sidebar-threads-list [data-thread-id="b"]',
      ),
    ).not.toBeNull();

    await user.click(
      within(notice).getByRole("button", {
        name: "Click to expand archived list",
      }),
    );
    await waitFor(() => {
      notice = archiveNotice(root) as HTMLElement;
      expect(archiveNoticeRows(notice)).toHaveLength(1);
    });
    expect(notice.querySelector('[data-archive-row="a"]')).not.toBeNull();
    expect(notice.querySelector('[data-archive-row="b"]')).toBeNull();
  });
});

/** Step 1 sidebar behavior: flat card layout, toolbar Add project and project filter quick creation. */
describe("sidebar project navigation polish", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  it("exposes a toolbar folder-add control that opens the unified Add project modal", async () => {
    const user = userEvent.setup();
    const { client } = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);

    renderApp(client);
    const add = within(await sidebar()).getByRole("button", {
      name: "Add project",
    });
    const icon = add.querySelector("svg");
    expect(icon?.classList.contains("lucide-folder-plus")).toBe(true);

    await user.click(add);
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await expectSourcesModal(dialog);
  });

  it("dispatches thread_create from project rows inside the project filter popup", async () => {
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
    await sidebar();
    await waitFor(() =>
      expect(
        listScroller().querySelectorAll("[data-thread-card]"),
      ).toHaveLength(3),
    );

    let filter = await openFilter(user);
    await user.click(
      within(filter).getByRole("button", {
        name: "New thread in Alpha",
      }),
    );
    expect(dispatched(client, "thread_create")[0]?.project_id).toBe("proj-a");

    filter = await openFilter(user);
    const scratch = within(filter).getByRole("button", {
      name: "New thread in No Project",
    });
    expect(scratch).toHaveAttribute("title", "New Thread");
    await user.click(scratch);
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

/** Edge overscroll: the shell stays static and panes stop their own bounce. */
describe("overscroll containment", () => {
  it("keeps the document shell from scrolling or rubber-banding", () => {
    const css = CSS_SOURCE;
    expect(css).toMatch(/html,\s*body,\s*#root\s*\{[^}]*height:\s*100%/);
    expect(css).toMatch(/\n\s*body\s*\{[^}]*overflow:\s*hidden/s);
    expect(css).toMatch(/\n\s*body\s*\{[^}]*overscroll-behavior-y:\s*none/s);
  });

  it("stops the thread list panes from bouncing at their edges", () => {
    // The project list, the bounded Pinned block and the Archived list each
    // own one scroll pane.
    expect(
      THREAD_LIST_SOURCE.match(/overflow-y-auto overscroll-y-none/g),
    ).toHaveLength(3);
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
