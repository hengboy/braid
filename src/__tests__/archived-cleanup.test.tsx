/** @vitest-environment jsdom */

import type {
  ArchivedSessionCleanupItem,
  ArchivedSessionCleanupResponse,
  ArchivedSessionCleanupRules,
  Thread,
  UpdateArchivedSessionCleanupRulesRequest,
} from "@braid/protocol-ts";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ArchivedCleanupHttp } from "../features/thread/ArchivedCleanupDialog";
import { ThreadListColumn } from "../features/thread/ThreadListColumn";
import type { SidebarHostGroup } from "../features/thread/thread-sections";
import {
  createFakeClient,
  type FakeClient,
  hostDescriptor,
  noProjectProject,
  project,
  renderApp,
  thread,
  workspaceFixture,
} from "./support/app-flow-harness";

const DAY_MS = 86_400_000;

type CleanupHttp = {
  listArchivedThreads?: () => Promise<Thread[]>;
  getArchivedSessionCleanupRules?: () => Promise<ArchivedSessionCleanupRules>;
  updateArchivedSessionCleanupRules?: (
    rules: UpdateArchivedSessionCleanupRulesRequest,
  ) => Promise<ArchivedSessionCleanupRules>;
  cleanupExpiredArchivedSessions?: () => Promise<ArchivedSessionCleanupResponse>;
  cleanupArchivedSession?: (
    threadId: string,
  ) => Promise<ArchivedSessionCleanupResponse>;
};

function cleanupRules(
  overrides: Partial<ArchivedSessionCleanupRules> = {},
): ArchivedSessionCleanupRules {
  return { enabled: false, retention_days: 30, updated_at: 100, ...overrides };
}

function cleanupItem(
  overrides: Partial<ArchivedSessionCleanupItem> = {},
): ArchivedSessionCleanupItem {
  return {
    thread_id: "thread-clean",
    title: "Cleaned thread",
    provider: "codex",
    provider_session_id: "provider-session",
    provider_status: "deleted",
    provider_detail: null,
    worktree_status: "deleted",
    worktree_detail: null,
    thread_deleted: true,
    error: null,
    ...overrides,
  };
}

function projectNamed(projectId: string, name: string) {
  return {
    ...project(),
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
  };
}

function archivedThread(
  threadId: string,
  title: string,
  archivedAt: number,
): Thread {
  return thread({
    thread_id: threadId,
    title,
    project_id: "proj-1",
    workspace_id: `ws-${threadId}`,
    updated_at: archivedAt,
    archived_at: archivedAt,
  });
}

function cleanupClient(options: {
  rows: Thread[];
  rules?: ArchivedSessionCleanupRules;
  update?: CleanupHttp["updateArchivedSessionCleanupRules"];
  expired?: CleanupHttp["cleanupExpiredArchivedSessions"];
  single?: CleanupHttp["cleanupArchivedSession"];
}): { client: FakeClient; http: CleanupHttp } {
  const client = createFakeClient();
  client.store.setHostDescriptor(client.hostId, hostDescriptor());
  client.http.listProjects.mockResolvedValue([project()]);
  client.http.getNoProject.mockResolvedValue(noProjectProject());
  client.http.listThreads.mockResolvedValue([]);
  client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
  const http = client.http as unknown as CleanupHttp;
  http.listArchivedThreads = vi.fn(async () => options.rows);
  http.getArchivedSessionCleanupRules = vi.fn(
    async () => options.rules ?? cleanupRules(),
  );
  if (options.update) {
    http.updateArchivedSessionCleanupRules = options.update;
  }
  if (options.expired) {
    http.cleanupExpiredArchivedSessions = options.expired;
  }
  if (options.single) {
    http.cleanupArchivedSession = options.single;
  }
  return { client, http };
}

async function expandArchived(
  user: ReturnType<typeof userEvent.setup>,
  sidebar: HTMLElement,
): Promise<HTMLElement> {
  const section = await within(sidebar).findByRole("region", {
    name: "Archived",
  });
  const toggle = within(section).getByRole("button", { name: "Archived" });
  if (toggle.getAttribute("aria-expanded") === "false") {
    await user.click(toggle);
  }
  return section;
}

function hostGroup(
  hostId: string,
  overrides: Partial<SidebarHostGroup> = {},
): SidebarHostGroup {
  return {
    hostId,
    displayName: hostId,
    kindLabel: "Local",
    status: "connected",
    statusLabel: "Connected",
    projects: [],
    threads: [],
    ...overrides,
  };
}

describe("archived session cleanup", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("edits automatic cleanup rules and confirms a manual expired cleanup", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const rows = [
      archivedThread("thread-old", "Old archived thread", now - 40 * DAY_MS),
      archivedThread(
        "thread-medium",
        "Medium archived thread",
        now - 10 * DAY_MS,
      ),
      archivedThread(
        "thread-recent",
        "Recent archived thread",
        now - 2 * DAY_MS,
      ),
    ];
    const updateRules = vi.fn(
      async (
        rules: UpdateArchivedSessionCleanupRulesRequest,
      ): Promise<ArchivedSessionCleanupRules> => ({
        ...rules,
        updated_at: 200,
      }),
    );
    let cleanedUp = false;
    const cleanupExpired = vi.fn(
      async (): Promise<ArchivedSessionCleanupResponse> => {
        cleanedUp = true;
        return {
          deleted_threads: 1,
          failed_threads: 1,
          items: [
            cleanupItem({
              thread_id: "thread-old",
              title: "Old archived thread",
            }),
            cleanupItem({
              thread_id: "thread-medium",
              title: "Stuck archived thread",
              provider: "claude",
              provider_status: "failed",
              provider_detail: "agent session timeout",
              worktree_status: "failed",
              worktree_detail: "worktree dirty",
              thread_deleted: false,
              error: "Could not delete thread",
            }),
          ],
        };
      },
    );
    const { client, http } = cleanupClient({
      rows,
      rules: cleanupRules({ enabled: false, retention_days: 30 }),
      update: updateRules,
      expired: cleanupExpired,
    });
    const listArchivedThreads = vi.fn(async () => (cleanedUp ? [] : rows));
    http.listArchivedThreads = listArchivedThreads;

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const section = await expandArchived(user, sidebar);
    await within(section).findByText("Old archived thread");
    await user.click(
      within(section).getByRole("button", {
        name: "Clean up archived sessions",
      }),
    );

    const dialog = await screen.findByRole("dialog", {
      name: "Clean up archived sessions",
    });
    await waitFor(() =>
      expect(http.getArchivedSessionCleanupRules).toHaveBeenCalledTimes(1),
    );
    const checkbox = await within(dialog).findByTestId(
      "archived-cleanup-enabled",
    );
    expect(checkbox).not.toBeChecked();
    expect(
      await within(dialog).findByText(
        "1 archived sessions on this host are past the retention period.",
      ),
    ).toBeInTheDocument();
    expect(within(dialog).queryByText(/2 archived sessions/)).toBeNull();

    await user.click(checkbox);
    expect(checkbox).toBeChecked();
    fireEvent.change(within(dialog).getByTestId("archived-cleanup-retention"), {
      target: { value: "7" },
    });
    expect(
      within(dialog).getByText(
        "1 archived sessions on this host are past the retention period.",
      ),
    ).toBeInTheDocument();
    expect(within(dialog).queryByText(/2 archived sessions/)).toBeNull();
    await user.click(within(dialog).getByTestId("archived-cleanup-save"));
    await waitFor(() =>
      expect(updateRules).toHaveBeenCalledWith({
        enabled: true,
        retention_days: 7,
      }),
    );
    expect(
      (
        within(dialog).getByTestId(
          "archived-cleanup-retention",
        ) as HTMLInputElement
      ).value,
    ).toBe("7");
    expect(
      await within(dialog).findByText(
        "2 archived sessions on this host are past the retention period.",
      ),
    ).toBeInTheDocument();

    await user.click(within(dialog).getByTestId("archived-cleanup-expired"));
    expect(
      within(dialog).getByText("Clean up expired archived sessions?"),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        /permanently deletes archived Braid sessions, their matching agent tool sessions and subagent sessions, and their Braid worktrees/,
      ),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(/This cannot be undone\./),
    ).toBeInTheDocument();
    const listCallsBeforeCleanup = listArchivedThreads.mock.calls.length;
    await user.click(
      within(dialog).getByRole("button", { name: "Confirm cleanup" }),
    );
    await waitFor(() => expect(cleanupExpired).toHaveBeenCalledTimes(1));
    expect(
      await within(dialog).findByText("Deleted 1 archived sessions, 1 failed."),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(listArchivedThreads.mock.calls.length).toBeGreaterThan(
        listCallsBeforeCleanup,
      ),
    );
    expect(
      await within(dialog).findByText(
        "0 archived sessions on this host are past the retention period.",
      ),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByTestId("archived-cleanup-expired"),
    ).toBeDisabled();
    expect(
      within(dialog).getByText("Stuck archived thread"),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(/Agent session: failed/),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(/agent session timeout/),
    ).toBeInTheDocument();
    expect(within(dialog).getByText(/Worktree: failed/)).toBeInTheDocument();
    expect(within(dialog).getByText(/worktree dirty/)).toBeInTheDocument();
    expect(
      within(dialog).getByText("Braid session was not deleted."),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText("Could not delete thread"),
    ).toBeInTheDocument();
  });

  it("previews and cleans host-wide archived sessions regardless of project filtering", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const filteredOld = archivedThread(
      "filtered-old",
      "Filtered old thread",
      now - 40 * DAY_MS,
    );
    const hostRows = [
      filteredOld,
      archivedThread("host-old-2", "Host old thread 2", now - 50 * DAY_MS),
      archivedThread("host-old-3", "Host old thread 3", now - 60 * DAY_MS),
    ];
    const cleanupExpired = vi.fn(
      async (): Promise<ArchivedSessionCleanupResponse> => ({
        deleted_threads: 3,
        failed_threads: 0,
        items: hostRows.map((row) =>
          cleanupItem({ thread_id: row.thread_id, title: row.title }),
        ),
      }),
    );
    const listArchivedThreads = vi.fn(async () => hostRows);
    const cleanupHttp: ArchivedCleanupHttp = {
      listArchivedThreads,
      getArchivedSessionCleanupRules: vi.fn(async () =>
        cleanupRules({ retention_days: 30 }),
      ),
      cleanupExpiredArchivedSessions: cleanupExpired,
    };
    render(
      <ThreadListColumn
        selectedProjectId="proj-1"
        selectedThreadId={null}
        projects={[project()]}
        threads={[]}
        archivedThreads={[filteredOld]}
        archivedCleanupHttp={cleanupHttp}
      />,
    );
    await user.click(
      screen.getByRole("button", { name: "Clean up archived sessions" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Clean up archived sessions",
    });
    expect(
      await within(dialog).findByText(
        "3 archived sessions on this host are past the retention period.",
      ),
    ).toBeInTheDocument();
    expect(listArchivedThreads).toHaveBeenCalledTimes(1);
    await user.click(within(dialog).getByTestId("archived-cleanup-expired"));
    await user.click(
      within(dialog).getByRole("button", { name: "Confirm cleanup" }),
    );
    await waitFor(() => expect(cleanupExpired).toHaveBeenCalledTimes(1));
    expect(
      await within(dialog).findByText("Deleted 3 archived sessions, 0 failed."),
    ).toBeInTheDocument();
    await waitFor(() => expect(listArchivedThreads).toHaveBeenCalledTimes(2));
  });

  it("clears the previous rules snapshot when reopening after a load failure", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const rows = [
      archivedThread("thread-old", "Old archived thread", now - 40 * DAY_MS),
    ];
    const getRules = vi.fn(
      async (): Promise<ArchivedSessionCleanupRules> =>
        cleanupRules({ retention_days: 30 }),
    );
    const listArchivedThreads = vi.fn(async () => rows);
    const cleanupHttp: ArchivedCleanupHttp = {
      listArchivedThreads,
      getArchivedSessionCleanupRules: getRules,
    };
    render(
      <ThreadListColumn
        selectedProjectId={null}
        selectedThreadId={null}
        projects={[project()]}
        archivedThreads={rows}
        archivedCleanupHttp={cleanupHttp}
      />,
    );
    await user.click(
      screen.getByRole("button", { name: "Clean up archived sessions" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Clean up archived sessions",
    });
    expect(
      await within(dialog).findByText(
        "1 archived sessions on this host are past the retention period.",
      ),
    ).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Clean up archived sessions" }),
      ).toBeNull(),
    );

    getRules.mockRejectedValueOnce(new Error("rules unavailable"));
    await user.click(
      screen.getByRole("button", { name: "Clean up archived sessions" }),
    );
    const reopened = await screen.findByRole("dialog", {
      name: "Clean up archived sessions",
    });
    expect(
      await within(reopened).findByText("rules unavailable"),
    ).toBeInTheDocument();
    expect(
      within(reopened).queryByTestId("archived-cleanup-retention"),
    ).toBeNull();
    expect(
      within(reopened).queryByRole("button", { name: "Save rules" }),
    ).toBeNull();
    expect(
      within(reopened).getByTestId("archived-cleanup-expired"),
    ).toBeDisabled();
    expect(
      within(reopened).queryByText(
        /archived sessions on this host are past the retention period/,
      ),
    ).toBeNull();
  });

  it("cleans up one archived thread from the row menu and reports failures", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const row = archivedThread(
      "thread-archived",
      "Archived braid thread",
      now - 40 * DAY_MS,
    );
    const cleanupSingle = vi.fn(
      async (threadId: string): Promise<ArchivedSessionCleanupResponse> => ({
        deleted_threads: 0,
        failed_threads: 1,
        items: [
          cleanupItem({
            thread_id: threadId,
            title: "Archived braid thread",
            provider_status: "failed",
            provider_detail: "agent offline",
            worktree_status: "failed",
            worktree_detail: "worktree missing",
            thread_deleted: false,
            error: "Failed to remove archived session",
          }),
        ],
      }),
    );
    const { client } = cleanupClient({ rows: [row], single: cleanupSingle });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const section = await expandArchived(user, sidebar);
    const card = (
      await within(section).findByText("Archived braid thread")
    ).closest("[data-thread-card]") as HTMLElement | null;
    expect(card).not.toBeNull();
    await user.hover(card as HTMLElement);
    await user.click(
      within(card as HTMLElement).getByRole("button", {
        name: "Thread actions",
      }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Clean up now" }),
    );

    const dialog = await screen.findByRole("dialog", {
      name: "Clean up archived session",
    });
    expect(
      within(dialog).getByText(
        'Permanently delete "Archived braid thread" from Braid, its matching agent tool session and subagent sessions, and its Braid worktree? This cannot be undone.',
      ),
    ).toBeInTheDocument();
    await user.click(
      within(dialog).getByRole("button", { name: "Clean up now" }),
    );
    await waitFor(() =>
      expect(cleanupSingle).toHaveBeenCalledWith("thread-archived"),
    );
    expect(
      await within(dialog).findByText("Deleted 0 archived sessions, 1 failed."),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(/Agent session: failed/),
    ).toBeInTheDocument();
    expect(within(dialog).getByText(/agent offline/)).toBeInTheDocument();
    expect(within(dialog).getByText(/Worktree: failed/)).toBeInTheDocument();
    expect(within(dialog).getByText(/worktree missing/)).toBeInTheDocument();
    expect(
      within(dialog).getByText("Braid session was not deleted."),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText("Failed to remove archived session"),
    ).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Done" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Clean up archived session" }),
      ).toBeNull(),
    );
  });

  it("does not offer cleanup on non-archived rows", async () => {
    const user = userEvent.setup();
    const cleanupHttp: ArchivedCleanupHttp = {
      cleanupArchivedSession: vi.fn(
        async (): Promise<ArchivedSessionCleanupResponse> => ({
          items: [],
          deleted_threads: 0,
          failed_threads: 0,
        }),
      ),
    };
    const active = thread({
      thread_id: "thread-active",
      title: "Active braid thread",
      project_id: "proj-1",
      updated_at: 50,
      archived_at: null,
    });
    render(
      <ThreadListColumn
        selectedProjectId={null}
        selectedThreadId={null}
        projects={[project()]}
        threads={[active]}
        archivedCleanupHttp={cleanupHttp}
      />,
    );
    const card = document.querySelector(
      '[data-thread-card][data-thread-id="thread-active"]',
    ) as HTMLElement | null;
    expect(card).not.toBeNull();
    await user.hover(card as HTMLElement);
    await user.click(
      within(card as HTMLElement).getByRole("button", {
        name: "Thread actions",
      }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Delete" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Clean up now" })).toBeNull();
  });

  it("hides the archived cleanup entry without an http surface or for non-current hosts", async () => {
    const archived = archivedThread(
      "thread-archived",
      "Archived braid thread",
      Date.now() - 40 * DAY_MS,
    );
    const withoutHttp = render(
      <ThreadListColumn
        selectedProjectId={null}
        selectedThreadId={null}
        projects={[project()]}
        archivedThreads={[archived]}
      />,
    );
    expect(
      screen.queryByRole("button", { name: "Clean up archived sessions" }),
    ).toBeNull();
    withoutHttp.unmount();

    const cleanupHttp: ArchivedCleanupHttp = {
      getArchivedSessionCleanupRules: vi.fn(async () => cleanupRules()),
    };
    const local = hostGroup("host-local", {
      projects: [projectNamed("proj-a", "Alpha")],
      archivedThreads: [
        thread({
          thread_id: "local-archived",
          title: "Local archived",
          project_id: "proj-a",
          archived_at: 100,
        }),
      ],
    });
    const remote = hostGroup("host-remote", {
      projects: [projectNamed("proj-b", "Beta")],
      archivedThreads: [
        thread({
          thread_id: "remote-archived",
          title: "Remote archived",
          project_id: "proj-b",
          archived_at: 100,
        }),
      ],
    });
    render(
      <ThreadListColumn
        selectedProjectId={null}
        selectedHostId="host-local"
        hostGroups={[local, remote]}
        archivedCleanupHttp={cleanupHttp}
      />,
    );
    const localSection = document.querySelector(
      '[data-host-group][data-host-id="host-local"]',
    ) as HTMLElement | null;
    const remoteSection = document.querySelector(
      '[data-host-group][data-host-id="host-remote"]',
    ) as HTMLElement | null;
    expect(localSection).not.toBeNull();
    expect(remoteSection).not.toBeNull();
    expect(
      within(localSection as HTMLElement).getByRole("button", {
        name: "Clean up archived sessions",
      }),
    ).toBeInTheDocument();
    expect(
      within(remoteSection as HTMLElement).queryByRole("button", {
        name: "Clean up archived sessions",
      }),
    ).toBeNull();
  });
});
