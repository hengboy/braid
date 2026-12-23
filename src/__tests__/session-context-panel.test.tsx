import type {
  BackgroundTaskSummary,
  Thread,
  ToolTodoItem,
  Turn,
} from "@braid/protocol-ts";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { makeHostDescriptor } from "./host-fixtures";
import {
  backgroundTaskSummary,
  createFakeClient,
  dispatched,
  hostDescriptor,
  openThread,
  persistedTurn,
  project,
  renderApp,
  seedThread,
  snapshotFor,
  subagentHistoryResult,
  subagentItem,
  subagentRun,
  subagentSummary,
  thread,
  workspaceFixture,
} from "./support/app-flow-harness";

/** The card itself, rendered beside the conversation. */
function contextPanel(): HTMLElement {
  const panel = document.querySelector(
    '[data-testid="session-context-panel"]',
  ) as HTMLElement | null;
  if (!panel) {
    throw new Error("session context panel missing");
  }
  return panel;
}

/** A persisted turn carrying token usage. */
function usageTurn(overrides: Partial<Turn> = {}): Turn {
  return persistedTurn({
    usage: {
      input_tokens: 120,
      output_tokens: 80,
      total_tokens: 200,
      cost_usd: null,
    },
    ...overrides,
  });
}

/** A persisted turn whose planning tool wrote one todo list. */
function todoTurn(todos: ToolTodoItem[], overrides: Partial<Turn> = {}): Turn {
  return usageTurn({
    tool_calls: [
      {
        tool_call_id: "tool-todo",
        name: "todo_write",
        status: "completed",
        output_preview: null,
        blob_sha256: null,
        category: "todo_list",
        metadata: { files: [], todos },
      },
    ],
    ...overrides,
  });
}

/** A persisted turn whose completed write tool created one external document. */
function writeTurn(path: string, finishedAt: number): Turn {
  return persistedTurn({
    turn_id: `turn-${path}`,
    finished_at: finishedAt,
    tool_calls: [
      {
        tool_call_id: `write-${path}`,
        name: "write",
        status: "completed",
        output_preview: null,
        blob_sha256: null,
        category: "file_change",
        finished_at: finishedAt,
        metadata: { files: [{ path, is_new: true }], todos: [] },
      },
    ],
  });
}

function seedOpenThread(
  client: ReturnType<typeof createFakeClient>,
  options: {
    thread?: Partial<Thread>;
    turns?: Turn[];
    subagents?: ReturnType<typeof subagentSummary>[];
    backgroundTasks?: BackgroundTaskSummary[];
  } = {},
): Thread {
  const seeded = seedThread(client, options.thread ?? {}, {
    turns: options.turns ?? [],
    subagents: options.subagents ?? [],
    backgroundTasks: options.backgroundTasks ?? [],
  });
  client.http.listThreads.mockResolvedValue([seeded]);
  return seeded;
}

describe("session context panel", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("names the host and reports its connection state in a read-only dot", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    expect(within(panel).getByText("Local Host")).toHaveAttribute(
      "title",
      "Local Host",
    );
    const status = within(panel).getByTestId("session-context-host-status");
    expect(status).toHaveAttribute("aria-label", "Connected");
    expect(status).toHaveClass("bg-success");
    // The read-only dot never reuses the composer's readiness marker.
    expect(within(panel).queryByTestId("host-readiness-dot")).toBeNull();
  });

  it("names an isolated worktree by its branch, base and status icon", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "worktree",
        branch_name: "braid/isolated-3916a3",
        worktree_path: "/worktrees/braid/braid-isolated-3916a3",
        base_branch: "main",
      }),
    ]);
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const branch = within(panel).getByTestId("session-context-branch");
    expect(branch).toHaveTextContent("braid/isolated-3916a3");
    expect(branch).toHaveClass("flex-1", "min-w-0");
    const base = within(panel).getByTestId("session-context-base-branch");
    expect(base.textContent?.replace(/\s+/g, " ").trim()).toBe("← main");
    expect(base).toHaveAttribute("aria-label", "From main");
    expect(base).toHaveClass("shrink-0", "max-w-[55%]");
    const kind = within(panel).getByTestId("session-context-workspace-kind");
    expect(kind).toHaveAttribute("aria-label", "Isolated worktree");
    expect(kind).toHaveAttribute(
      "title",
      "braid/isolated-3916a3 ← main · Isolated worktree · /worktrees/braid/braid-isolated-3916a3",
    );
    expect(kind).toHaveClass("text-accent");
    const icon = kind.querySelector(".lucide-git-fork");
    expect(icon).not.toBeNull();
    expect(icon).toHaveAttribute("aria-hidden", "true");
    expect(within(panel).queryByTestId("session-context-worktree")).toBeNull();
  });

  it("names a main checkout by its branch and status icon", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "main",
        branch_name: "feature/current",
        worktree_path: "/work/braid",
        base_branch: null,
      }),
    ]);
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    expect(
      within(panel).getByTestId("session-context-branch"),
    ).toHaveTextContent("feature/current");
    const kind = within(panel).getByTestId("session-context-workspace-kind");
    expect(kind).toHaveAttribute("aria-label", "Main checkout");
    expect(kind).toHaveAttribute("title", "feature/current · Main checkout");
    expect(kind).toHaveClass("text-muted-foreground");
    expect(kind.querySelector(".lucide-folder")).not.toBeNull();
    expect(within(panel).queryByTestId("session-context-worktree")).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-base-branch"),
    ).toBeNull();
  });

  it("folds the origin URL and the commits to push into one disclosure", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    const now = Date.now();
    client.http.getPushPreview.mockResolvedValue({
      branch: "braid/review",
      ahead: 5,
      commits: [
        {
          sha: "a1b2c3d",
          subject: "feat(thread): one line card",
          committed_at: now - 2 * 60_000,
        },
        {
          sha: "9f8e7d6",
          subject: "feat(git): read the origin remote",
          committed_at: now - 60 * 60_000,
        },
        {
          sha: "3c2b1a0",
          subject: "merge(runtime): reconcile worktrees",
          committed_at: now - 3 * 60 * 60_000,
        },
      ],
      has_more: true,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(client.http.getPushPreview).toHaveBeenCalledWith("ws-1"),
    );
    expect(
      within(panel).queryByTestId("session-context-push-ahead"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-push-panel"),
    ).toBeNull();

    await user.click(within(panel).getByTestId("session-context-push-toggle"));

    const url = within(panel).getByTestId("session-context-push-url");
    expect(url).toHaveTextContent("git@github.com:o/r.git");
    expect(url).toHaveAttribute("title", "git@github.com:o/r.git");
    expect(
      within(panel).getByRole("button", { name: "Copy remote URL" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(
        within(panel).getByText("To push · 5 commits"),
      ).toBeInTheDocument(),
    );
    const commits = within(panel).getByTestId("session-context-push-commits");
    expect(within(commits).getByText("a1b2c3d")).toBeInTheDocument();
    expect(
      within(commits).getByText("feat(thread): one line card"),
    ).toBeInTheDocument();
    expect(within(commits).getByText("2m")).toBeInTheDocument();
    expect(within(panel).getByText("+2 more")).toBeInTheDocument();

    await user.click(within(panel).getByTestId("session-context-push-toggle"));
    expect(
      within(panel).queryByTestId("session-context-push-panel"),
    ).toBeNull();
  });

  it("shows an up-to-date push preview without a commit list", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    client.http.getPushPreview.mockResolvedValue({
      branch: "braid/review",
      ahead: 0,
      commits: [],
      has_more: false,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-push-toggle"),
      ).toBeInTheDocument(),
    );

    await user.click(within(panel).getByTestId("session-context-push-toggle"));

    await waitFor(() =>
      expect(
        within(panel).getByText("Everything up to date."),
      ).toBeInTheDocument(),
    );
    expect(
      within(panel).queryByTestId("session-context-push-commits"),
    ).toBeNull();
  });

  it("reports a failed push preview and keeps the row expandable", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    client.http.getPushPreview.mockRejectedValue(new Error("git failed"));
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-push-toggle"),
      ).toBeInTheDocument(),
    );

    await user.click(within(panel).getByTestId("session-context-push-toggle"));

    await waitFor(() =>
      expect(
        within(panel).getByText("Could not read the push preview."),
      ).toBeInTheDocument(),
    );
    expect(
      within(panel).queryByTestId("session-context-push-commits"),
    ).toBeNull();
  });

  it("hides the Push Repository row when the project has no origin", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    expect(
      within(contextPanel()).queryByTestId("session-context-push"),
    ).toBeNull();
    expect(client.http.getPushPreview).not.toHaveBeenCalled();
  });

  it("hides the Push Repository row for a cleaned workspace and issues no push call", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ status: "cleaned" }),
    ]);
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    expect(
      within(contextPanel()).queryByTestId("session-context-push"),
    ).toBeNull();
    expect(client.http.getPushPreview).not.toHaveBeenCalled();
  });

  it("keeps a cleaned checkout's branch, base and status icon", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ status: "cleaned", base_branch: "main" }),
    ]);
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    expect(
      within(panel).getByTestId("session-context-branch"),
    ).toHaveTextContent("braid/review");
    const base = within(panel).getByTestId("session-context-base-branch");
    expect(base.textContent?.replace(/\s+/g, " ").trim()).toBe("← main");
    expect(base).toHaveAttribute("aria-label", "From main");
    const kind = within(panel).getByTestId("session-context-workspace-kind");
    expect(kind).toHaveAttribute("aria-label", "Cleaned");
    expect(kind).toHaveAttribute("title", "braid/review ← main · Cleaned");
    expect(kind).toHaveClass("text-warning");
    expect(kind.querySelector(".lucide-eraser")).not.toBeNull();
    expect(within(panel).queryByTestId("session-context-worktree")).toBeNull();
  });

  it("keeps an archived checkout's branch, base and status icon", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        status: "archived",
        kind: "worktree",
        branch_name: "feature/archive-me",
        base_branch: "release/1.3",
      }),
    ]);
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    expect(
      within(panel).getByTestId("session-context-branch"),
    ).toHaveTextContent("feature/archive-me");
    const base = within(panel).getByTestId("session-context-base-branch");
    expect(base.textContent?.replace(/\s+/g, " ").trim()).toBe("← release/1.3");
    expect(base).toHaveAttribute("aria-label", "From release/1.3");
    const kind = within(panel).getByTestId("session-context-workspace-kind");
    expect(kind).toHaveAttribute("aria-label", "Archived");
    expect(kind).toHaveAttribute(
      "title",
      "feature/archive-me ← release/1.3 · Archived",
    );
    expect(kind).toHaveClass("text-warning");
    expect(kind.querySelector(".lucide-archive")).not.toBeNull();
    expect(within(panel).queryByTestId("session-context-worktree")).toBeNull();
  });

  it("labels a branchless main checkout as No branch", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "main",
        branch_name: "",
        worktree_path: "/work/braid",
        base_branch: null,
      }),
    ]);
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const branch = within(panel).getByTestId("session-context-branch");
    expect(branch).toHaveTextContent("No branch");
    expect(branch).toHaveClass("italic", "text-muted-foreground");
    expect(
      within(panel).queryByTestId("session-context-base-branch"),
    ).toBeNull();
    const kind = within(panel).getByTestId("session-context-workspace-kind");
    expect(kind).toHaveAttribute("aria-label", "No branch");
    expect(kind).toHaveAttribute("title", "No branch · Main checkout");
    expect(kind).toHaveClass("text-muted-foreground");
    expect(kind.querySelector(".lucide-circle-slash")).not.toBeNull();
  });

  it("lays running subagents out directly and folds finished ones behind History", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, {
      turns: [usageTurn()],
      subagents: [
        subagentSummary({
          subagent_id: "sa-run",
          title: "Deploy audit",
          status: "running",
          progress: "Reading deployment routes",
          started_at: 1_000,
        }),
        subagentSummary({
          subagent_id: "sa-done",
          title: "Finished check",
          status: "completed",
          started_at: 2_000,
          finished_at: 5_000,
        }),
        subagentSummary({
          subagent_id: "sa-failed",
          title: "Broken check",
          status: "failed",
          started_at: 3_000,
          finished_at: 9_000,
        }),
        subagentSummary({
          subagent_id: "sa-stopped",
          title: "Stopped check",
          status: "cancelled",
          started_at: 4_000,
          finished_at: 7_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const runningRow = panel.querySelector(
      '[data-session-context-running-run="sa-run"]',
    );
    expect(runningRow).not.toBeNull();
    expect(runningRow).toHaveTextContent("Deploy audit");
    expect(runningRow).toHaveTextContent("Reading deployment routes");

    const toggle = within(panel).getByRole("button", {
      name: /history \(3\)/i,
    });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      panel.querySelectorAll("[data-session-context-history-run]"),
      "history rows stay collapsed by default",
    ).toHaveLength(0);

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const rows = Array.from(
      panel.querySelectorAll("[data-session-context-history-run]"),
    ).map((row) => row.getAttribute("data-session-context-history-run"));
    // Newest finish first: failed (9s) → cancelled (7s) → completed (5s).
    expect(rows).toEqual(["sa-failed", "sa-stopped", "sa-done"]);
    expect(panel.querySelector("[data-session-context-history]")).toHaveClass(
      "max-h-60",
      "overflow-y-auto",
      "overscroll-y-none",
    );

    await user.click(toggle);
    expect(
      panel.querySelectorAll("[data-session-context-history-run]"),
    ).toHaveLength(0);
  });

  it("keeps a compact Subagents roles entry without subagent history", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");
    const panel = contextPanel();
    expect(within(panel).getByText("Subagents")).toBeVisible();
    expect(within(panel).getByRole("button", { name: "Roles" })).toBeVisible();
    expect(within(panel).queryByText("No subagents")).toBeNull();
    expect(
      panel.querySelectorAll("[data-session-context-history-run]"),
    ).toHaveLength(0);
    expect(
      panel.querySelectorAll("[data-session-context-running-run]"),
    ).toHaveLength(0);
  });

  it("renders the latest todo list with a progress count and per-step status", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, {
      turns: [
        usageTurn({ tool_calls: [] }),
        todoTurn([
          { text: "Read the projection", status: "completed" },
          { text: "Add the Tasks section", status: "in_progress" },
          { text: "Cover the selector", status: "pending" },
        ]),
        usageTurn({
          tool_calls: [
            {
              tool_call_id: "tool-later",
              name: "shell",
              status: "completed",
              output_preview: null,
              blob_sha256: null,
              category: "command",
            },
          ],
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const section = within(panel).getByTestId("session-context-tasks");
    expect(within(section).getByText("Steps")).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("1/3");
    expect(
      within(panel).getByTestId("session-context-tasks-progress"),
    ).toHaveStyle({ width: "33%" });
    const list = within(panel).getByTestId("session-context-tasks-list");
    expect(list).toHaveClass("max-h-[176px]");
    const completedText = within(section).getByText("Read the projection");
    expect(completedText).toHaveClass("text-xs", "font-medium");
    expect(completedText).toHaveClass("line-through");
    const activeText = within(section).getByText("Add the Tasks section");
    expect(activeText).toHaveClass("text-xs", "font-medium");
    expect(activeText).not.toHaveClass("line-through");
    const activeTodoIcon = within(section).getByRole("img", {
      name: "in progress",
    });
    expect(activeTodoIcon).toHaveAttribute("data-status-ring", "running");
    expect(activeTodoIcon.querySelector(".braid-status-spin")).not.toBeNull();
    // The per-row status badges are gone; the icon and label carry the status.
    expect(within(section).queryByText("in progress")).toBeNull();
    expect(within(section).queryByText("pending")).toBeNull();
  });

  it("keeps a completed list in the card with a finished progress bar", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, {
      turns: [
        todoTurn([
          { text: "Read the projection", status: "completed" },
          { text: "Add the Tasks section", status: "completed" },
        ]),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    expect(
      within(panel).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("2/2");
    expect(
      within(panel).getByTestId("session-context-tasks-progress"),
    ).toHaveClass("bg-success");
  });

  it("hides the Steps section until a planning tool writes a list", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    expect(
      within(contextPanel()).queryByTestId("session-context-tasks"),
    ).toBeNull();
  });

  it("shows a loading skeleton until the first selected-thread snapshot settles", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const previewThread = thread({ title: "Auth refactor" });
    client.http.listThreads.mockResolvedValue([previewThread]);
    let resolveSubscribe: ((value: unknown) => void) | undefined;
    client.subscribeThread.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveSubscribe = resolve;
        }),
    );
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const loading = within(panel).getByTestId("session-context-tasks-loading");
    expect(loading).toHaveAttribute("aria-busy", "true");
    expect(loading.children).toHaveLength(3);
    expect(
      within(panel).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("—/—");
    expect(within(panel).getByText("Reading steps…")).toBeInTheDocument();
    expect(
      within(panel).queryByTestId("session-context-tasks-list"),
    ).toBeNull();

    await act(async () => {
      resolveSubscribe?.(
        snapshotFor(previewThread, {
          turns: [
            todoTurn([
              { text: "Read the projection", status: "completed" },
              { text: "Add the Tasks section", status: "in_progress" },
              { text: "Cover the selector", status: "pending" },
            ]),
          ],
        }),
      );
    });

    await waitFor(() =>
      expect(
        within(contextPanel()).queryByTestId("session-context-tasks-loading"),
      ).toBeNull(),
    );
    const list = within(contextPanel()).getByTestId(
      "session-context-tasks-list",
    );
    expect(within(list).getByText("Add the Tasks section")).toBeInTheDocument();
    expect(
      within(contextPanel()).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("1/3");
  });

  it("offers a working retry when an uncached thread's first subscription rejects", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const previewThread = thread({ title: "Auth refactor" });
    client.http.listThreads.mockResolvedValue([previewThread]);
    client.subscribeThread
      .mockRejectedValueOnce(new Error("sync failed"))
      .mockResolvedValueOnce(
        snapshotFor(previewThread, {
          turns: [
            todoTurn([
              { text: "Read the projection", status: "completed" },
              { text: "Add the Steps section", status: "in_progress" },
              { text: "Cover the selector", status: "pending" },
            ]),
          ],
        }),
      );
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const stale = await within(panel).findByTestId(
      "session-context-tasks-stale",
    );
    expect(stale).toHaveAttribute("role", "alert");
    expect(
      within(panel).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("—/—");
    expect(
      within(panel).queryByTestId("session-context-tasks-list"),
    ).toBeNull();
    const retry = within(panel).getByTestId("session-context-tasks-retry");
    expect(retry).toHaveTextContent("Retry");

    await user.click(retry);
    await waitFor(() =>
      expect(
        within(contextPanel()).queryByTestId("session-context-tasks-stale"),
      ).toBeNull(),
    );
    const list = within(contextPanel()).getByTestId(
      "session-context-tasks-list",
    );
    expect(within(list).getByText("Add the Steps section")).toBeInTheDocument();
    expect(
      within(contextPanel()).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("1/3");
    expect(client.subscribeThread).toHaveBeenCalledTimes(2);
  });

  it("marks the steps stale after a failed sync and retries through the subscription", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, {
      turns: [
        todoTurn([
          { text: "Step 1", status: "completed" },
          { text: "Step 2", status: "completed" },
          { text: "Step 3", status: "completed" },
          { text: "Step 4", status: "completed" },
          { text: "Step 5", status: "in_progress" },
          { text: "Step 6", status: "pending" },
        ]),
      ],
    });
    let resolveRetry: ((value: unknown) => void) | undefined;
    client.subscribeThread
      .mockRejectedValueOnce(new Error("sync failed"))
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveRetry = resolve;
          }),
      );
    const href = window.location.href;
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const stale = await within(panel).findByTestId(
      "session-context-tasks-stale",
    );
    expect(stale).toHaveAttribute("role", "alert");
    expect(stale).toHaveTextContent("Steps may be out of date.");
    expect(
      within(panel).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("4/6");

    const list = within(panel).getByTestId("session-context-tasks-list");
    const staleActiveRow = list.querySelector(
      '[data-session-context-step="4"]',
    ) as HTMLElement;
    expect(staleActiveRow).toHaveAttribute(
      "data-session-context-step-status",
      "unknown",
    );
    expect(
      within(staleActiveRow).getByRole("img", { name: "unknown" }),
    ).toHaveAttribute("data-status-ring", "unknown");
    expect(
      within(panel).queryByRole("img", { name: "in progress" }),
    ).toBeNull();

    await user.click(within(panel).getByTestId("session-context-tasks-retry"));
    await waitFor(() =>
      expect(client.subscribeThread).toHaveBeenCalledTimes(2),
    );
    // The retry is still in flight: the stale strip and Retry stay visible
    // and the active row stays unknown until the request settles.
    expect(
      within(contextPanel()).getByTestId("session-context-tasks-stale"),
    ).toBeInTheDocument();
    expect(
      within(contextPanel()).getByTestId("session-context-tasks-retry"),
    ).toBeInTheDocument();
    const pendingList = within(contextPanel()).getByTestId(
      "session-context-tasks-list",
    );
    const pendingActiveRow = pendingList.querySelector(
      '[data-session-context-step="4"]',
    ) as HTMLElement;
    expect(pendingActiveRow).toHaveAttribute(
      "data-session-context-step-status",
      "unknown",
    );

    await act(async () => {
      resolveRetry?.(undefined);
    });
    await waitFor(() =>
      expect(
        within(contextPanel()).queryByTestId("session-context-tasks-stale"),
      ).toBeNull(),
    );

    const retriedList = within(contextPanel()).getByTestId(
      "session-context-tasks-list",
    );
    const activeRow = retriedList.querySelector(
      '[data-session-context-step="4"]',
    ) as HTMLElement;
    expect(activeRow).toHaveAttribute(
      "data-session-context-step-status",
      "in_progress",
    );
    const retriedActiveIcon = within(activeRow).getByRole("img", {
      name: "in progress",
    });
    expect(retriedActiveIcon).toHaveAttribute("data-status-ring", "running");
    expect(
      retriedActiveIcon.querySelector(".braid-status-spin"),
    ).not.toBeNull();
    // The last good list stays visible and the retry never navigates away.
    expect(
      within(contextPanel()).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("4/6");
    expect(window.location.href).toBe(href);
  });

  it("clears a stale phase when a fresh snapshot replaces the turns slice", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seededThread = seedOpenThread(client, {
      turns: [
        todoTurn([
          { text: "Step 1", status: "completed" },
          { text: "Step 2", status: "completed" },
          { text: "Step 3", status: "completed" },
          { text: "Step 4", status: "completed" },
          { text: "Step 5", status: "in_progress" },
          { text: "Step 6", status: "pending" },
        ]),
      ],
    });
    client.subscribeThread.mockRejectedValueOnce(new Error("sync failed"));
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await within(panel).findByTestId("session-context-tasks-stale");
    const staleList = within(panel).getByTestId("session-context-tasks-list");
    const staleActiveRow = staleList.querySelector(
      '[data-session-context-step="4"]',
    ) as HTMLElement;
    expect(staleActiveRow).toHaveAttribute(
      "data-session-context-step-status",
      "unknown",
    );

    act(() => {
      client.store.applySnapshot(
        client.hostId,
        seededThread.thread_id,
        snapshotFor(seededThread, {
          turns: [
            todoTurn([
              { text: "Step 1", status: "completed" },
              { text: "Step 2", status: "completed" },
              { text: "Step 3", status: "completed" },
              { text: "Step 4", status: "completed" },
              { text: "Step 5", status: "completed" },
              { text: "Step 6 running", status: "in_progress" },
            ]),
          ],
        }),
      );
    });

    await waitFor(() =>
      expect(
        within(contextPanel()).queryByTestId("session-context-tasks-stale"),
      ).toBeNull(),
    );
    expect(
      within(contextPanel()).getByTestId("session-context-tasks-count"),
    ).toHaveTextContent("5/6");
    const refreshedList = within(contextPanel()).getByTestId(
      "session-context-tasks-list",
    );
    const activeRow = refreshedList.querySelector(
      '[data-session-context-step="5"]',
    ) as HTMLElement;
    expect(activeRow).toHaveAttribute(
      "data-session-context-step-status",
      "in_progress",
    );
    const refreshedActiveIcon = within(activeRow).getByRole("img", {
      name: "in progress",
    });
    expect(refreshedActiveIcon).toHaveAttribute("data-status-ring", "running");
    expect(
      refreshedActiveIcon.querySelector(".braid-status-spin"),
    ).not.toBeNull();
    expect(within(activeRow).getByText("Step 6 running")).toBeInTheDocument();
    expect(
      within(contextPanel()).queryByTestId("session-context-tasks-retry"),
    ).toBeNull();
    expect(client.subscribeThread).toHaveBeenCalledTimes(1);
  });

  it("opens a running subagent in the right-hand workbench tab on click", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const run = subagentRun({
      subagent_id: "sa-running",
      title: "Live audit",
      status: "running",
    });
    client.subagentHistories["sa-running"] = subagentHistoryResult(run, [
      subagentItem(1, { text: "Child evidence" }),
    ]);
    seedOpenThread(client, {
      turns: [usageTurn()],
      subagents: [
        subagentSummary({
          subagent_id: "sa-running",
          title: "Live audit",
          status: "running",
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const row = contextPanel().querySelector(
      '[data-session-context-running-run="sa-running"]',
    );
    expect(row).not.toBeNull();
    await user.click(row as HTMLElement);
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    const tab = within(panel).getByRole("tab", { name: "Live audit" });
    expect(tab).toBeInTheDocument();
    expect(
      tab.querySelector('[data-status-ring="running"][data-running-marker]'),
    ).not.toBeNull();
    expect(screen.getByText("Child evidence")).toBeInTheDocument();
  });

  it("opens a historical subagent in the right-hand workbench tab on click", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const run = subagentRun({
      subagent_id: "sa-history",
      title: "Archived audit",
      status: "completed",
      finished_at: 5_000,
    });
    client.subagentHistories["sa-history"] = subagentHistoryResult(run, [
      subagentItem(1, { text: "Historic evidence" }),
    ]);
    seedOpenThread(client, {
      turns: [usageTurn()],
      subagents: [
        subagentSummary({
          subagent_id: "sa-history",
          title: "Archived audit",
          status: "completed",
          finished_at: 5_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await user.click(
      within(panel).getByRole("button", { name: /history \(1\)/i }),
    );
    const row = panel.querySelector(
      '[data-session-context-history-run="sa-history"]',
    );
    expect(row).not.toBeNull();
    await user.click(row as HTMLElement);
    const workbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(workbench).getByRole("tab", { name: "Archived audit" }),
    ).toBeInTheDocument();
    expect(await screen.findByText("Historic evidence")).toBeInTheDocument();
  });

  it("stays hidden for an unsent draft", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });
    expect(
      document.querySelector('[data-testid="session-context-panel"]'),
      "the draft composer has no session context yet",
    ).toBeNull();
  });

  it("renders the compact Subagents roles entry without history for a zero-turn conversation", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { thread: { title: "Empty chat" } });
    renderApp(client);
    await openThread("Empty chat");

    const panel = contextPanel();
    expect(panel).toBeInTheDocument();
    expect(within(panel).getByText("Subagents")).toBeVisible();
    expect(within(panel).getByRole("button", { name: "Roles" })).toBeVisible();
    expect(within(panel).queryByText("No subagents")).toBeNull();
    expect(
      panel.querySelectorAll("[data-session-context-history-run]"),
    ).toHaveLength(0);
  });

  it("keeps the composer on the workspace axis, outside the context column", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const column = contextPanel().parentElement as HTMLElement;
    const row = column.parentElement as HTMLElement;
    const message = screen.getByRole("textbox", { name: "Message" });
    expect(
      row.contains(message),
      "the composer must not sit in the row the context column narrows",
    ).toBe(false);
    expect(message.closest(".mx-auto.max-w-3xl")).not.toBeNull();
  });

  it("hides with a narrow conversation and returns to the right column from 720px", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const column = contextPanel().parentElement as HTMLElement;
    expect(column.className.split(/\s+/)).toEqual(
      expect.arrayContaining(["hidden", "@min-[720px]:block"]),
    );
    expect(column.className).toContain("@min-[720px]:w-[256px]");
    // The card never shifts above the conversation in the narrow layout.
    expect(column.className.split(/\s+/)).not.toContain("order-1");
  });

  it("yields the wide context column and composer gutter to the workbench drawer", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const column = contextPanel().parentElement as HTMLElement;
    expect(column.className.split(/\s+/)).toContain("@min-[720px]:block");
    expect(column.className.split(/\s+/)).not.toContain("@min-[720px]:hidden");

    await user.click(screen.getByTestId("session-context-changes-open"));
    await screen.findByRole("region", { name: "Workbench panel" });

    expect(column.className.split(/\s+/)).toContain("@min-[720px]:hidden");
    expect(column.className.split(/\s+/)).not.toContain("@min-[720px]:block");
    expect(
      document.querySelector('[class~="@min-[720px]:pr-[17rem]"]'),
      "the composer drops the context column reservation while the drawer is open",
    ).toBeNull();

    await user.click(
      within(
        await screen.findByRole("region", { name: "Workbench panel" }),
      ).getByRole("button", { name: "Close panel" }),
    );
    await waitFor(() =>
      expect(column.className.split(/\s+/)).toContain("@min-[720px]:block"),
    );
    expect(column.className.split(/\s+/)).not.toContain("@min-[720px]:hidden");
  });

  it("suppresses the narrow context trigger and overlay while the workbench drawer is open", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const trigger = screen.getByRole("button", { name: "Session context" });
    const column = contextPanel().parentElement as HTMLElement;
    expect(trigger.className.split(/\s+/)).not.toContain("hidden");

    await user.click(screen.getByTestId("session-context-changes-open"));
    await screen.findByRole("region", { name: "Workbench panel" });

    expect(trigger.className.split(/\s+/)).toContain("hidden");
    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
    ).toBeNull();
    expect(column.className.split(/\s+/)).toContain("hidden");
    expect(column.className.split(/\s+/)).not.toContain("absolute");

    await user.click(
      within(
        await screen.findByRole("region", { name: "Workbench panel" }),
      ).getByRole("button", { name: "Close panel" }),
    );
    await waitFor(() =>
      expect(trigger.className.split(/\s+/)).not.toContain("hidden"),
    );
  });

  it("opens the single context card as a narrow overlay and dismisses it", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const trigger = screen.getByRole("button", { name: "Session context" });
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(trigger).toHaveClass("@min-[720px]:hidden");
    const column = contextPanel().parentElement as HTMLElement;
    expect(column.className.split(/\s+/)).toContain("hidden");
    expect(column.className.split(/\s+/)).not.toContain("absolute");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
      "the closed overlay has no scrim",
    ).toBeNull();

    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
    ).not.toBeNull();
    expect(column.className.split(/\s+/)).toContain("absolute");
    expect(column.className.split(/\s+/)).not.toContain("hidden");
    expect(
      document.querySelectorAll('[data-testid="session-context-panel"]'),
      "the overlay reuses the one card instance",
    ).toHaveLength(1);

    await user.keyboard("{Escape}");
    await waitFor(
      () => expect(column.className.split(/\s+/)).toContain("hidden"),
      { timeout: 1_000 },
    );
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
    ).toBeNull();

    await user.click(trigger);
    const scrim = document.querySelector(
      "[data-session-context-backdrop]",
    ) as HTMLElement | null;
    expect(scrim).not.toBeNull();
    await user.click(scrim as HTMLElement);
    expect(column.className.split(/\s+/)).toContain("hidden");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
    ).toBeNull();
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    // A second press of the trigger also closes it, like the other bar toggles.
    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(column.className.split(/\s+/)).toContain("hidden");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
    ).toBeNull();
  });

  it("keeps the timeline the only primary scroll container", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, {
      turns: [usageTurn()],
      subagents: [
        subagentSummary({
          subagent_id: "sa-run",
          title: "Running audit",
          status: "running",
        }),
        subagentSummary({
          subagent_id: "sa-done",
          title: "Completed audit",
          status: "completed",
          started_at: 2_000,
          finished_at: 4_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");
    await user.click(
      within(contextPanel()).getByRole("button", { name: /history \(1\)/i }),
    );

    const panel = contextPanel();
    expect(panel.querySelector("[data-primary-scroll]")).toBeNull();
    expect(
      panel.querySelector('[data-testid="virtual-timeline-scroll"]'),
    ).toBeNull();
    expect(
      document.querySelectorAll(
        '[data-primary-scroll="true"], [data-testid="virtual-timeline-scroll"]',
      ),
      "exactly one primary scroll container",
    ).toHaveLength(1);
  });

  it("totals the workspace diff into one clickable changes line", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff.mockResolvedValue({
      files: [
        { path: "a.ts", additions: 12, deletions: 3 },
        { path: "b.ts", additions: 4, deletions: 0 },
      ],
      patches: [],
      has_more: false,
      next_cursor: null,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+16"),
    );
    expect(
      within(panel).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-3");
    expect(within(panel).getByText("2 files")).toBeInTheDocument();
    expect(within(panel).getByText("Changes")).toBeInTheDocument();
    const status = within(panel).getByTestId("session-context-changes-status");
    expect(status).toHaveAttribute("aria-label", "Uncommitted");
    expect(status).toHaveAttribute("title", "Uncommitted · 2 files");
    expect(status).toHaveClass("text-warning");
    expect(status.querySelector(".lucide-pencil")).not.toBeNull();
    expect(
      within(panel)
        .getByTestId("session-context-changes-open")
        .querySelector(".lucide-chevron-right"),
    ).not.toBeNull();
    expect(within(panel).queryByText("Uncommitted")).toBeNull();
    expect(client.http.getDiff).toHaveBeenCalledWith(
      "proj-1",
      expect.objectContaining({ workspace_id: "ws-1", limit: 100 }),
    );
  });

  it("marks a rejected merge with a danger Conflict icon instead of a change state", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        merge_conflict: { target_branch: "main", at: 2 },
      }),
    ]);
    client.http.getDiff.mockResolvedValue({
      files: [{ path: "a.ts", additions: 3, deletions: 1 }],
      patches: [],
      has_more: false,
      next_cursor: null,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const status = within(panel).getByTestId("session-context-changes-status");
    expect(status).toHaveAttribute("aria-label", "Conflict");
    expect(status).toHaveAttribute("title", "Merge conflict on main");
    expect(status).toHaveClass("text-danger");
    expect(status.querySelector(".lucide-triangle-alert")).not.toBeNull();
    expect(
      within(panel).getByTestId("session-context-changes-open"),
    ).toHaveAttribute("title", "Merge conflict on main · Open in Review");
    expect(within(panel).queryByText("conflict on main")).toBeNull();
    // The totals stay in place beside the conflict summary.
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+3"),
    );
    expect(within(panel).getByText("1 file")).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-1");
    expect(within(panel).queryByText("Conflict")).toBeNull();
    expect(within(panel).queryByText("Uncommitted")).toBeNull();
    expect(within(panel).queryByText("Committed")).toBeNull();
    expect(within(panel).queryByText("Pushed")).toBeNull();
  });

  it("opens the Review tab when the Changes block is clicked", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff.mockResolvedValue({
      files: [{ path: "a.ts", additions: 2, deletions: 1 }],
      patches: [],
      has_more: false,
      next_cursor: null,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+2"),
    );

    await user.click(within(panel).getByTestId("session-context-changes-open"));

    expect(await screen.findByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("trusts the host-reported whole-diff totals over one page", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff.mockResolvedValue({
      files: Array.from({ length: 100 }, (_, index) => ({
        path: `src/file-${index}.ts`,
        additions: 1,
        deletions: 0,
      })),
      patches: [],
      has_more: true,
      next_cursor: "100",
      total_files: 2107,
      total_additions: 2115,
      total_deletions: 3,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-status"),
      ).toHaveAttribute("aria-label", "Uncommitted"),
    );
    const fileCount = within(panel).getByText("2107 files");
    expect(fileCount).toBeInTheDocument();
    expect(fileCount).not.toHaveClass("truncate");
    expect(fileCount).toHaveClass("whitespace-nowrap");
    expect(
      within(panel).getByTestId("session-context-changes-additions"),
    ).toHaveTextContent("+2115");
    expect(
      within(panel).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-3");
    expect(client.http.getDiff).toHaveBeenCalledTimes(1);
    expect(client.http.getDiff.mock.calls[0]?.[1]).toEqual({
      workspace_id: "ws-1",
      limit: 100,
      include_patches: false,
    });
  });

  it("follows diff pages", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff.mockImplementation(
      async (_projectId: string, params?: { cursor?: string }) =>
        params?.cursor === "100"
          ? {
              files: [{ path: "b.ts", additions: 2, deletions: 7 }],
              patches: [],
              has_more: false,
              next_cursor: null,
            }
          : {
              files: [{ path: "a.ts", additions: 5, deletions: 1 }],
              patches: [],
              has_more: true,
              next_cursor: "100",
            },
    );
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+7"),
    );
    expect(
      within(panel).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-8");
    expect(within(panel).getByText("2 files")).toBeInTheDocument();
  });

  it("stops a totals-less host at the page-following bound", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    // Every page claims another one, so only the bound stops the walk.
    client.http.getDiff.mockImplementation(
      async (_projectId: string, params?: { cursor?: string }) => {
        const page = params?.cursor ? Number(params.cursor) / 100 : 0;
        return {
          files: [{ path: `file-${page}.ts`, additions: 1, deletions: 0 }],
          patches: [],
          has_more: true,
          next_cursor: String((page + 1) * 100),
        };
      },
    );
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-status"),
      ).toHaveAttribute("aria-label", "Uncommitted"),
    );
    expect(within(panel).getByText("20 files")).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-changes-additions"),
    ).toHaveTextContent("+20");
    // The first page counts against MAX_PAGES instead of sitting on top of it.
    expect(client.http.getDiff).toHaveBeenCalledTimes(20);
  });

  it("refreshes the totals when the host reports workspace file changes", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff
      .mockResolvedValueOnce({
        files: [{ path: "a.ts", additions: 2, deletions: 1 }],
        patches: [],
        has_more: false,
        next_cursor: null,
      })
      .mockResolvedValue({
        files: [
          { path: "a.ts", additions: 2, deletions: 1 },
          { path: "subagent/b.ts", additions: 5, deletions: 0 },
        ],
        patches: [],
        has_more: false,
        next_cursor: null,
      });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+2"),
    );

    // A subagent writes into the same checkout; the host announces it per
    // workspace and the card must re-read the live diff instead of staying stale.
    act(() => {
      client.emit({
        seq: 0,
        stream_id: client.hostId,
        event: { type: "workspace_files_changed", workspace_id: "ws-1" },
      });
    });

    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+7"),
    );
    expect(within(panel).getByText("2 files")).toBeInTheDocument();
  });

  it("labels a clean checkout with no origin as committed", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-status"),
      ).toHaveAttribute("aria-label", "Committed"),
    );
    const status = within(panel).getByTestId("session-context-changes-status");
    expect(status).toHaveAttribute("title", "Committed · 0 files");
    expect(status).toHaveClass("text-accent");
    expect(
      status.querySelector(".lucide-git-commit-horizontal"),
    ).not.toBeNull();
    // No origin means no push preview to read, so the checkpoint is committed.
    expect(client.http.getPushPreview).not.toHaveBeenCalled();
  });

  it("switches a clean checkout to pushed when a host file change lands the commit", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    client.http.getPushPreview
      .mockResolvedValueOnce({
        branch: "braid/review",
        ahead: 5,
        commits: [],
        has_more: false,
      })
      .mockResolvedValue({
        branch: "braid/review",
        ahead: 0,
        commits: [],
        has_more: false,
      });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-status"),
      ).toHaveAttribute("aria-label", "Committed"),
    );

    // The operator pushes outside Braid; the host announces the checkout
    // changed and the card re-reads the preview instead of staying stale.
    act(() => {
      client.emit({
        seq: 0,
        stream_id: client.hostId,
        event: { type: "workspace_files_changed", workspace_id: "ws-1" },
      });
    });

    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-status"),
      ).toHaveAttribute("aria-label", "Pushed"),
    );
    const pushed = within(panel).getByTestId("session-context-changes-status");
    expect(pushed).toHaveAttribute("title", "Pushed · 0 files");
    expect(pushed).toHaveClass("text-success");
    expect(pushed.querySelector(".lucide-cloud-upload")).not.toBeNull();
    expect(
      client.http.getPushPreview.mock.calls.length,
      "the preview was read again after the file change",
    ).toBeGreaterThan(1);
  });

  it("labels a clean, fully pushed checkout as pushed with a success tone", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    client.http.getPushPreview.mockResolvedValue({
      branch: "braid/review",
      ahead: 0,
      commits: [],
      has_more: false,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-status"),
      ).toHaveAttribute("aria-label", "Pushed"),
    );
    const status = within(panel).getByTestId("session-context-changes-status");
    expect(status).toHaveClass("text-success");
    expect(status.querySelector(".lucide-cloud-upload")).not.toBeNull();
  });

  it("shows a loading Changes row without claiming pushed before diff totals arrive", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    // The push preview answers first; the diff read stays pending, so the card
    // cannot yet know whether the checkout is clean.
    client.http.getDiff.mockImplementation(() => new Promise<never>(() => {}));
    client.http.getPushPreview.mockResolvedValue({
      branch: "braid/review",
      ahead: 0,
      commits: [],
      has_more: false,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(client.http.getPushPreview).toHaveBeenCalledWith("ws-1"),
    );
    expect(
      within(panel).getByTestId("session-context-changes-loading"),
    ).toBeInTheDocument();
    expect(within(panel).getByText("Reading changes…")).toBeInTheDocument();
    expect(
      within(panel).queryByTestId("session-context-changes-status"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-changes-additions"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-changes-deletions"),
    ).toBeNull();
    expect(within(panel).queryByText("0 files")).toBeNull();
    expect(within(panel).queryByText("Pushed")).toBeNull();

    // The loading row still opens the Review tab.
    await user.click(within(panel).getByTestId("session-context-changes-open"));
    expect(await screen.findByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("reports a failed diff read and restores totals when Retry succeeds", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff
      .mockRejectedValueOnce(new Error("merge in progress"))
      .mockResolvedValue({
        files: [{ path: "a.ts", additions: 4, deletions: 2 }],
        patches: [],
        has_more: false,
        next_cursor: null,
      });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const retry = await within(panel).findByTestId(
      "session-context-changes-retry",
    );
    const open = within(panel).getByTestId("session-context-changes-open");
    expect(retry).toHaveTextContent("Retry");
    expect(open.contains(retry)).toBe(false);
    expect(
      within(panel).getByText("Could not read changes."),
    ).toBeInTheDocument();
    expect(open.querySelector(".lucide-triangle-alert")).not.toBeNull();
    expect(
      within(panel).queryByTestId("session-context-changes-status"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-changes-additions"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-changes-deletions"),
    ).toBeNull();
    expect(within(panel).queryByText("0 files")).toBeNull();

    await user.click(retry);
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+4"),
    );
    expect(
      within(panel).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-2");
    expect(within(panel).getByText("1 file")).toBeInTheDocument();
    expect(
      within(panel).queryByTestId("session-context-changes-retry"),
    ).toBeNull();
    expect(
      screen.queryByRole("tab", { name: "Review" }),
      "Retry does not open Review",
    ).toBeNull();
  });

  it("opens Review from an error Changes row", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff.mockRejectedValue(new Error("merge in progress"));
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await within(panel).findByTestId("session-context-changes-retry");
    await user.click(within(panel).getByTestId("session-context-changes-open"));
    expect(await screen.findByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("retains prior totals when a background refetch fails", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff
      .mockResolvedValueOnce({
        files: [{ path: "a.ts", additions: 2, deletions: 1 }],
        patches: [],
        has_more: false,
        next_cursor: null,
      })
      .mockRejectedValueOnce(new Error("merge in progress"));
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+2"),
    );

    act(() => {
      client.emit({
        seq: 0,
        stream_id: client.hostId,
        event: { type: "workspace_files_changed", workspace_id: "ws-1" },
      });
    });
    await waitFor(() => expect(client.http.getDiff).toHaveBeenCalledTimes(2));
    await act(async () => {});

    expect(
      within(panel).getByTestId("session-context-changes-additions"),
    ).toHaveTextContent("+2");
    expect(
      within(panel).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-1");
    expect(
      within(panel).getByTestId("session-context-changes-status"),
    ).toHaveAttribute("aria-label", "Uncommitted");
    expect(within(panel).getByText("1 file")).toBeInTheDocument();
    expect(within(panel).queryByText("Could not read changes.")).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-changes-retry"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-changes-loading"),
    ).toBeNull();
  });

  it("keeps the Changes row at zero when the checkout has an empty diff", async () => {
    const user = userEvent.setup();
    let settled = false;
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff.mockImplementation(async () => {
      settled = true;
      return {
        files: [],
        patches: [],
        has_more: false,
        next_cursor: null,
      };
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() => expect(settled).toBe(true));
    await act(async () => {});
    expect(
      within(panel).getByTestId("session-context-changes"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-changes-status"),
    ).toHaveAttribute("aria-label", "Committed");
    expect(within(panel).getByText("0 files")).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-changes-additions"),
    ).toHaveTextContent("+0");
    expect(
      within(panel).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-0");

    // A clean checkout's row is still the Review entry.
    await user.click(within(panel).getByTestId("session-context-changes-open"));
    expect(await screen.findByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("updates the branch and re-reads Changes when the worktree is renamed", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    const original = workspaceFixture({
      kind: "worktree",
      status: "active",
      branch_name: "other/abc123",
      worktree_path: "/worktrees/braid/other-abc123",
      base_branch: "main",
    });
    client.http.listWorkspaces.mockResolvedValue([original]);
    client.http.getDiff
      .mockResolvedValueOnce({
        files: [{ path: "a.ts", additions: 2, deletions: 1 }],
        patches: [],
        has_more: false,
        next_cursor: null,
        total_files: 1,
        total_additions: 2,
        total_deletions: 1,
      })
      .mockResolvedValue({
        files: [
          { path: "a.ts", additions: 2, deletions: 1 },
          { path: "b.ts", additions: 5, deletions: 0 },
        ],
        patches: [],
        has_more: false,
        next_cursor: null,
        total_files: 2,
        total_additions: 7,
        total_deletions: 1,
      });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+2"),
    );
    expect(
      within(panel).getByTestId("session-context-branch"),
    ).toHaveTextContent("other/abc123");

    const before = client.http.getDiff.mock.calls.length;
    act(() => {
      client.emit({
        seq: 100,
        stream_id: client.hostId,
        event: {
          type: "workspace_updated",
          workspace: {
            ...original,
            branch_name: "fix/sidebar-sync",
            worktree_path: "/worktrees/braid/fix-sidebar-sync",
            updated_at: 2,
          },
        },
      });
    });

    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-branch"),
      ).toHaveTextContent("fix/sidebar-sync"),
    );
    await waitFor(() =>
      expect(client.http.getDiff.mock.calls.length).toBeGreaterThan(before),
    );
    await waitFor(() =>
      expect(
        within(panel).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+7"),
    );
    expect(within(panel).getByText("2 files")).toBeInTheDocument();
  });

  it("keeps a zeroed Changes row for a cleaned workspace and issues no diff call", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ status: "cleaned" }),
    ]);
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    expect(
      within(panel).getByTestId("session-context-changes"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-changes-additions"),
    ).toHaveTextContent("+0");
    expect(client.http.getDiff).not.toHaveBeenCalled();
  });

  it("drops the totals to zero when the checkout is cleaned after they load", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      makeHostDescriptor({
        host_id: client.hostId,
        capabilities: { supports_paginated_diff: true },
      }),
    );
    client.http.getDiff.mockResolvedValue({
      files: [{ path: "a.ts", additions: 9, deletions: 2 }],
      patches: [],
      has_more: false,
      next_cursor: null,
    });
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    await waitFor(() =>
      expect(
        within(contextPanel()).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+9"),
    );

    act(() => {
      client.store.applyEvent(client.hostId, {
        seq: 99,
        stream_id: client.hostId,
        event: {
          type: "workspace_updated",
          workspace: workspaceFixture({ status: "cleaned" }),
        },
      });
    });

    await waitFor(() =>
      expect(
        within(contextPanel()).getByTestId("session-context-changes-additions"),
      ).toHaveTextContent("+0"),
    );
    expect(
      within(contextPanel()).getByTestId("session-context-changes-deletions"),
    ).toHaveTextContent("-0");
  });

  it("shows background tasks with a running badge, folds history and opens task tabs", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const now = Date.now();
    const runningTask = backgroundTaskSummary({
      task_id: "bg-run",
      title: "Verify · pkg",
      badge: "Verify · pkg",
      command: "pnpm test",
      status: "running",
      started_at: now - 5_000,
    });
    const completedTask = backgroundTaskSummary({
      task_id: "bg-review",
      kind: "cli_delegation",
      title: "Codex review",
      badge: "CLI · codex",
      command: "codex review --check",
      cwd: "/worktrees/braid/review",
      status: "completed",
      exit_code: 0,
      output_preview: "## Verdict\n\nLooks good to ship.",
      returned_to_session: true,
      turn_ordinal: 2,
      started_at: now - 12_000,
      finished_at: now - 7_000,
    });
    const failedTask = backgroundTaskSummary({
      task_id: "bg-fail",
      title: "Build script",
      badge: "Script · sh",
      command: "./scripts/build.sh",
      status: "failed",
      exit_code: 2,
      started_at: now - 20_000,
      finished_at: now - 1_000,
    });
    const cancelledTask = backgroundTaskSummary({
      task_id: "bg-stop",
      title: "Long task",
      badge: "Shell",
      command: "sleep 60",
      status: "cancelled",
      started_at: now - 30_000,
      finished_at: now - 15_000,
    });
    seedOpenThread(client, {
      turns: [usageTurn()],
      backgroundTasks: [runningTask, completedTask, failedTask, cancelledTask],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const toggle = within(panel).getByTestId(
      "session-context-background-tasks-toggle",
    );
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveTextContent("Background Tasks");
    const runningBadge = within(panel).getByTestId(
      "session-context-background-tasks-running",
    );
    expect(runningBadge).toHaveTextContent("1 running");
    const runningBadgeRing = runningBadge.querySelector(
      '[data-status-ring="running"]',
    );
    expect(runningBadgeRing).not.toBeNull();
    expect(
      runningBadgeRing?.querySelector(".braid-status-spin"),
    ).not.toBeNull();

    const body = within(panel).getByTestId(
      "session-context-background-tasks-body",
    );
    expect(body).toHaveClass(
      "max-h-[240px]",
      "overflow-y-auto",
      "overscroll-y-none",
    );
    const runningRow = panel.querySelector(
      '[data-session-context-running-bg-task="bg-run"]',
    ) as HTMLElement | null;
    expect(runningRow).not.toBeNull();
    expect(runningRow).toHaveTextContent("Verify · pkg");
    expect(runningRow).toHaveTextContent("pnpm test");

    const historyToggle = panel.querySelector(
      "[data-session-context-bg-history-toggle]",
    ) as HTMLElement | null;
    expect(historyToggle).not.toBeNull();
    expect(historyToggle).toHaveTextContent("History (3)");
    expect(historyToggle).toHaveAttribute("aria-expanded", "false");
    expect(
      panel.querySelectorAll("[data-session-context-history-bg-task]"),
    ).toHaveLength(0);

    await user.click(historyToggle as HTMLElement);
    expect(historyToggle).toHaveAttribute("aria-expanded", "true");
    const historyIds = Array.from(
      panel.querySelectorAll("[data-session-context-history-bg-task]"),
    ).map((row) => row.getAttribute("data-session-context-history-bg-task"));
    expect(historyIds).toEqual(["bg-fail", "bg-review", "bg-stop"]);

    // Collapsing the section keeps the running badge visible in the header.
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      within(panel).queryByTestId("session-context-background-tasks-body"),
    ).toBeNull();
    expect(
      within(panel).getByTestId("session-context-background-tasks-running"),
    ).toHaveTextContent("1 running");
    await user.click(toggle);
    const reopenedRunningRow = panel.querySelector(
      '[data-session-context-running-bg-task="bg-run"]',
    ) as HTMLElement | null;
    expect(reopenedRunningRow).not.toBeNull();

    await user.click(reopenedRunningRow as HTMLElement);
    const workbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(workbench).getByRole("tab", { name: "Verify · pkg" }),
    ).toHaveAttribute("aria-selected", "true");
    const scroll = within(workbench).getByTestId("background-task-tab-scroll");
    expect(scroll).toHaveClass("overflow-y-auto", "overscroll-y-none");
    expect(scroll).not.toHaveAttribute("data-primary-scroll");
    expect(
      within(scroll).getByTestId("background-task-status"),
    ).toHaveTextContent("Running");
    const runningPaneRing = scroll.querySelector(
      '[data-status-ring="running"]',
    );
    expect(runningPaneRing).not.toBeNull();
    expect(runningPaneRing?.querySelector(".braid-status-spin")).not.toBeNull();
    expect(scroll).toHaveTextContent("$ pnpm test");

    // The completed CLI delegation defaults to the rendered Markdown view.
    const reviewRow = panel.querySelector(
      '[data-session-context-history-bg-task="bg-review"]',
    ) as HTMLElement | null;
    expect(reviewRow).not.toBeNull();
    await user.click(reviewRow as HTMLElement);
    expect(
      await within(workbench).findByRole("tab", { name: "Codex review" }),
    ).toHaveAttribute("aria-selected", "true");
    const reviewScroll = within(workbench).getByTestId(
      "background-task-tab-scroll",
    );
    expect(
      within(reviewScroll).getByRole("button", { name: "Rendered" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(reviewScroll).getByTestId("background-task-returned"),
    ).toHaveTextContent("Returned to session · turn #2");
    expect(
      within(reviewScroll).getByTestId("background-task-status"),
    ).toHaveTextContent("Completed · exit 0");
    expect(reviewScroll).toHaveTextContent("$ codex review --check");
    expect(reviewScroll).toHaveTextContent("/worktrees/braid/review");
    expect(
      within(reviewScroll).getByRole("heading", { name: "Verdict" }),
    ).toBeInTheDocument();
    expect(reviewScroll).toHaveTextContent("Looks good to ship.");

    await user.click(
      within(reviewScroll).getByRole("button", { name: "Raw Output" }),
    );
    expect(
      within(reviewScroll).getByRole("button", { name: "Raw Output" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(reviewScroll).getByTestId("background-task-output"),
    ).toHaveTextContent("## Verdict");
    expect(
      within(reviewScroll).getByRole("button", { name: "Copy output" }),
    ).toBeInTheDocument();
  });

  it("keeps truncated raw output behind the shared blob loader", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const now = Date.now();
    seedOpenThread(client, {
      turns: [usageTurn()],
      backgroundTasks: [
        backgroundTaskSummary({
          task_id: "bg-truncated",
          title: "Long verification",
          command: "pnpm test",
          status: "completed",
          exit_code: 0,
          output_preview: "partial output",
          output_blob_sha256: "a".repeat(64),
          output_truncated: true,
          started_at: now - 10_000,
          finished_at: now - 2_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const historyToggle = panel.querySelector(
      "[data-session-context-bg-history-toggle]",
    ) as HTMLElement;
    await user.click(historyToggle);
    const row = panel.querySelector(
      '[data-session-context-history-bg-task="bg-truncated"]',
    ) as HTMLElement;
    await user.click(row);

    const workbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    const scroll = within(workbench).getByTestId("background-task-tab-scroll");
    expect(
      within(scroll).getByRole("button", { name: "Raw Output" }),
    ).toHaveAttribute("aria-pressed", "true");
    await user.click(
      within(scroll).getByRole("button", { name: "Load full output" }),
    );
    expect(
      await within(workbench).findByTestId("blob-viewer-pane"),
    ).toBeInTheDocument();
  });

  it("labels local service background tasks through the kind fallback", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const now = Date.now();
    seedOpenThread(client, {
      turns: [usageTurn()],
      backgroundTasks: [
        backgroundTaskSummary({
          task_id: "bg-local",
          kind: "local_service",
          class: "service",
          wake_policy: "notify_only",
          title: "Service · dev",
          badge: null,
          command: "pnpm dev",
          status: "running",
          started_at: now - 5_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const row = contextPanel().querySelector(
      '[data-session-context-running-bg-task="bg-local"]',
    ) as HTMLElement | null;
    expect(row).not.toBeNull();
    expect(row).toHaveTextContent("Service · dev");
    expect(row).toHaveTextContent("Local service");
    expect(row).toHaveTextContent("pnpm dev");
    await user.click(row as HTMLElement);

    const workbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    const scroll = within(workbench).getByTestId("background-task-tab-scroll");
    expect(
      within(scroll).getByTestId("background-task-category"),
    ).toHaveTextContent("Local service");
    expect(scroll).toHaveTextContent("$ pnpm dev");
  });

  it("folds host services behind a collapsed group and opens them in the workbench", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const now = Date.now();
    seedOpenThread(client, {
      turns: [usageTurn()],
      backgroundTasks: [
        backgroundTaskSummary({
          task_id: "bg-host-service",
          kind: "local_service",
          class: "host_service",
          source: "host_service",
          wake_policy: "notify_only",
          service_ready: true,
          service_url: "http://127.0.0.1:4311",
          title: "Host service · api",
          badge: null,
          command: "pnpm api",
          status: "running",
          started_at: now - 5_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const group = within(panel).getByTestId("session-context-host-services");
    expect(group).toHaveClass("border-t");
    const toggle = within(panel).getByTestId(
      "session-context-host-services-toggle",
    );
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveTextContent("Host services (1)");
    expect(
      panel.querySelector(
        '[data-session-context-running-bg-task="bg-host-service"]',
      ),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-host-services-list"),
    ).toBeNull();

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const list = within(panel).getByTestId(
      "session-context-host-services-list",
    );
    expect(list).toHaveAttribute("aria-label", "Host services");
    const row = list.querySelector(
      '[data-session-context-running-bg-task="bg-host-service"]',
    ) as HTMLElement | null;
    expect(row).not.toBeNull();
    expect(row).toHaveTextContent("Host service · api");
    expect(row).toHaveTextContent("pnpm api");

    await user.click(row as HTMLElement);
    const workbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    const scroll = within(workbench).getByTestId("background-task-tab-scroll");
    expect(
      within(scroll).getByTestId("background-task-class"),
    ).toHaveTextContent("Host service");
    expect(
      within(scroll).getByTestId("background-task-wake-policy"),
    ).toHaveTextContent("Notify only");
    expect(
      within(scroll).getByTestId("background-task-service-url"),
    ).toHaveTextContent("http://127.0.0.1:4311");
  });

  it("stops one cancellable running task without cancelling the turn", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const now = Date.now();
    seedOpenThread(client, {
      turns: [usageTurn()],
      backgroundTasks: [
        backgroundTaskSummary({
          task_id: "bg-run",
          title: "Dev server",
          status: "running",
          can_cancel: true,
          started_at: now - 6_000,
        }),
        backgroundTaskSummary({
          task_id: "bg-fixed",
          title: "Provider job",
          status: "running",
          can_cancel: false,
          started_at: now - 4_000,
        }),
        backgroundTaskSummary({
          task_id: "bg-done",
          title: "Finished build",
          status: "completed",
          exit_code: 0,
          can_cancel: true,
          started_at: now - 30_000,
          finished_at: now - 20_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const stop = panel.querySelector(
      '[data-session-context-bg-task-stop="bg-run"]',
    ) as HTMLButtonElement | null;
    expect(stop).not.toBeNull();
    expect(stop?.getAttribute("aria-label")).toBe("Stop Dev server");
    expect(stop?.getAttribute("title")).toContain(
      "stops only this background task",
    );
    // The row that opens the task stays its own sibling control.
    expect(
      panel.querySelector('[data-session-context-running-bg-task="bg-run"]'),
    ).not.toBeNull();
    expect(
      panel.querySelector('[data-session-context-bg-task-stop="bg-fixed"]'),
      "a task the host cannot stop offers no control",
    ).toBeNull();

    await user.click(
      panel.querySelector(
        "[data-session-context-bg-history-toggle]",
      ) as HTMLElement,
    );
    expect(
      panel.querySelector('[data-session-context-history-bg-task="bg-done"]'),
    ).not.toBeNull();
    expect(
      panel.querySelector('[data-session-context-bg-task-stop="bg-done"]'),
      "a terminal row offers no control even when flagged",
    ).toBeNull();
    expect(
      panel.querySelectorAll("[data-session-context-bg-task-stop]"),
    ).toHaveLength(1);

    await user.click(stop as HTMLElement);

    // The one click sends the per-task command and nothing else: no turn stop.
    const cancels = dispatched(client, "background_task_cancel");
    expect(cancels).toHaveLength(1);
    expect(cancels[0]).toMatchObject({
      thread_id: "thread-1",
      task_id: "bg-run",
    });
    expect(dispatched(client, "turn_cancel")).toHaveLength(0);
    // The control stays disabled until the projected task reports a new state.
    expect(stop).toBeDisabled();
  });

  it("re-enables the stop control when the host refuses the stop", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, {
      turns: [usageTurn()],
      backgroundTasks: [
        backgroundTaskSummary({
          task_id: "bg-run",
          title: "Dev server",
          status: "running",
          can_cancel: true,
          started_at: Date.now() - 6_000,
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    const stopButton = () =>
      panel.querySelector(
        '[data-session-context-bg-task-stop="bg-run"]',
      ) as HTMLButtonElement | null;
    expect(stopButton()).not.toBeNull();

    // The host rejects the command itself, so the task list never changes and
    // only the settled refusal can hand the control back.
    client.failMethod = "background_task_cancel";
    await user.click(stopButton() as HTMLElement);
    await waitFor(() => expect(stopButton()).toBeEnabled());
    expect(dispatched(client, "background_task_cancel")).toHaveLength(1);

    // A settled rejected status does the same.
    client.failMethod = null;
    client.submit.mockResolvedValueOnce({
      command_id: "cmd-stop",
      status: "rejected",
      data: null,
      error: "task is no longer running",
    });
    await user.click(stopButton() as HTMLElement);
    await waitFor(() => expect(stopButton()).toBeEnabled());
    expect(dispatched(client, "background_task_cancel")).toHaveLength(2);
  });

  it("hides the whole Background Tasks section for a thread with no tasks", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, { turns: [usageTurn()] });
    renderApp(client);
    await openThread("Auth refactor");

    const panel = contextPanel();
    // The host still advertises background task projection, but a thread with
    // no projected task renders neither the section nor empty-state copy.
    expect(
      within(panel).queryByTestId("session-context-background-tasks"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-background-tasks-toggle"),
    ).toBeNull();
    expect(within(panel).queryByText("No background tasks")).toBeNull();
  });
});

describe("artifacts", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("renders no Artifacts section when the conversation wrote no markdown", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedOpenThread(client, {
      turns: [
        usageTurn({
          tool_calls: [
            {
              tool_call_id: "tool-code",
              name: "edit",
              status: "completed",
              output_preview: null,
              blob_sha256: null,
              category: "file_change",
              metadata: { files: [{ path: "src/app.ts" }], todos: [] },
            },
          ],
        }),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    expect(
      within(contextPanel()).queryByTestId("session-context-artifacts"),
    ).toBeNull();
  });

  it("lists newly created external documents collapsed, newest first once expanded", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const now = Date.now();
    seedOpenThread(client, {
      // The older write leads the turns, so only the write time can order them.
      turns: [
        writeTurn("/Users/me/Documents/a.md", now - 3 * 60_000),
        writeTurn("/Users/me/Documents/b.md", now - 2 * 60_000),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    const section = within(contextPanel()).getByTestId(
      "session-context-artifacts",
    );
    const toggle = within(section).getByTestId(
      "session-context-artifacts-toggle",
    );
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      within(section).getByTestId("session-context-artifacts-count"),
    ).toHaveTextContent("(2)");
    expect(
      within(section).queryByTestId("session-context-artifacts-list"),
    ).toBeNull();

    await user.click(toggle);

    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const list = within(section).getByTestId("session-context-artifacts-list");
    expect(list).toHaveClass(
      "max-h-[176px]",
      "overflow-y-auto",
      "overscroll-y-none",
    );
    const rows = Array.from(
      list.querySelectorAll("[data-session-context-artifact]"),
    );
    expect(
      rows.map((row) => row.getAttribute("data-session-context-artifact")),
    ).toEqual(["/Users/me/Documents/b.md", "/Users/me/Documents/a.md"]);

    const older = list.querySelector(
      '[data-session-context-artifact="/Users/me/Documents/a.md"]',
    ) as HTMLElement | null;
    expect(older).not.toBeNull();
    expect(older).toHaveAttribute("title", "/Users/me/Documents/a.md");
    expect(within(older as HTMLElement).getByText("a.md")).toBeInTheDocument();
    expect(
      within(older as HTMLElement).getByText("/Users/me/Documents"),
    ).toBeInTheDocument();
    expect(
      within(rows[0] as HTMLElement).getByText("2m"),
      "the newest write carries a relative time",
    ).toBeInTheDocument();
  });

  it("opens a clicked external artifact in the right-hand workbench file tab", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const getFsFile = vi.fn(
      async () => new Blob(["# report"], { type: "text/plain" }),
    );
    Object.assign(client.http, { getFsFile });
    const now = Date.now();
    seedOpenThread(client, {
      turns: [
        writeTurn("/Users/me/Documents/a.md", now - 3 * 60_000),
        writeTurn("/Users/me/Documents/b.md", now - 2 * 60_000),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    expect(
      document.querySelector('[data-workbench-tab-id^="file:"]'),
      "no file tab before a row is clicked",
    ).toBeNull();

    await user.click(
      within(contextPanel()).getByTestId("session-context-artifacts-toggle"),
    );
    const row = contextPanel().querySelector(
      '[data-session-context-artifact="/Users/me/Documents/a.md"]',
    );
    expect(row).not.toBeNull();
    await user.click(row as HTMLElement);

    await waitFor(() =>
      expect(
        document.querySelector(
          '[data-workbench-tab-id="file:workspace:ws-1:/Users/me/Documents/a.md"]',
        ),
        "the clicked artifact opens its own file tab",
      ).not.toBeNull(),
    );
    expect(
      document.querySelector(
        '[data-workbench-tab-id="file:workspace:ws-1:/Users/me/Documents/a.md"]',
      ),
    ).toHaveAttribute("data-workbench-tab-kind", "file");
    await waitFor(() =>
      expect(getFsFile).toHaveBeenCalledWith("/Users/me/Documents/a.md"),
    );
  });

  it("focuses the existing right-hand dynamic tab on re-click and reopens it after close", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    Object.assign(client.http, {
      getFsFile: vi.fn(
        async () => new Blob(["# report"], { type: "text/plain" }),
      ),
    });
    const now = Date.now();
    seedOpenThread(client, {
      turns: [
        writeTurn("/Users/me/Documents/a.md", now - 3 * 60_000),
        writeTurn("/Users/me/Documents/b.md", now - 2 * 60_000),
      ],
    });
    renderApp(client);
    await openThread("Auth refactor");

    await user.click(
      within(contextPanel()).getByTestId("session-context-artifacts-toggle"),
    );
    const clickArtifact = async (path: string) => {
      const row = contextPanel().querySelector(
        `[data-session-context-artifact="${path}"]`,
      );
      expect(row).not.toBeNull();
      await user.click(row as HTMLElement);
    };
    const tab = (path: string) =>
      document.querySelector(
        `[data-workbench-tab-id="file:workspace:ws-1:${path}"] [role="tab"]`,
      );

    await clickArtifact("/Users/me/Documents/a.md");
    await waitFor(() => expect(tab("/Users/me/Documents/a.md")).not.toBeNull());
    expect(tab("/Users/me/Documents/a.md")).toHaveAttribute(
      "aria-selected",
      "true",
    );

    await clickArtifact("/Users/me/Documents/b.md");
    await waitFor(() => expect(tab("/Users/me/Documents/b.md")).not.toBeNull());
    expect(tab("/Users/me/Documents/b.md")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(tab("/Users/me/Documents/a.md")).toHaveAttribute(
      "aria-selected",
      "false",
    );

    // Re-clicking an already open artifact focuses its existing tab instead of duplicating it.
    await clickArtifact("/Users/me/Documents/a.md");
    expect(
      document.querySelectorAll('[data-workbench-tab-id^="file:"]'),
    ).toHaveLength(2);
    expect(tab("/Users/me/Documents/a.md")).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Closing the dynamic tab and clicking the artifact again reopens it as the active tab.
    await user.click(screen.getByRole("button", { name: "Close a.md" }));
    await waitFor(() => expect(tab("/Users/me/Documents/a.md")).toBeNull());
    await clickArtifact("/Users/me/Documents/a.md");
    await waitFor(() => expect(tab("/Users/me/Documents/a.md")).not.toBeNull());
    expect(tab("/Users/me/Documents/a.md")).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });
});
