import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { ThreadArtifact, ToolCallProgress } from "@braid/protocol-ts";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  createFakeClient,
  dispatched,
  hostDescriptor,
  noProjectProject,
  openThread,
  persistedTurn,
  project,
  renderApp,
  seedThread,
  thread,
  workspaceFixture,
} from "./support/app-flow-harness";

vi.mock("../features/browser", async () => {
  const { createElement } = await import("react");
  const { SiteFavicon } = await import("../features/browser/SiteFavicon");
  const { BrowserInlineNotice } = await import(
    "../features/browser/BrowserInlineNotice"
  );
  return {
    SiteFavicon,
    BrowserInlineNotice,
    BrowserPanel: () =>
      createElement("div", { "data-testid": "browser-panel-stub" }),
  };
});

const WORKTREE_ROOT = "/worktrees/braid/review";

function makeToolCall(
  overrides: Partial<ToolCallProgress> = {},
): ToolCallProgress {
  return {
    tool_call_id: "tool-1",
    name: "shell",
    category: "command",
    status: "completed",
    title: "Run action",
    input: "echo ok",
    output_preview: "ok",
    blob_sha256: null,
    exit_code: 0,
    started_at: 10,
    finished_at: 20,
    metadata: { files: [], todos: [] },
    ...overrides,
  };
}

function cardDocumentArtifact(): ThreadArtifact {
  return {
    artifact_id: "artifact-card-plan",
    thread_id: "thread-1",
    path: "/Users/me/Library/Application Support/Braid/session-documents/thread-1/turn-content.md",
    title: "实施方案",
    kind: "plan",
    source: "card_document",
    source_worker_id: null,
    pinned: false,
    created_at: 100,
    updated_at: 100,
  };
}

function setupThreadClient(
  defaultTurns = [persistedTurn()],
  threadArtifacts: ThreadArtifact[] = [],
) {
  const client = createFakeClient();
  client.store.setHostDescriptor(client.hostId, hostDescriptor());
  client.http.listProjects.mockResolvedValue([project()]);
  client.http.listThreads.mockResolvedValue([thread()]);
  client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
  client.http.listFs = vi.fn(async (path?: string) => ({
    current_path: path ?? WORKTREE_ROOT,
    parent_path: path && path !== WORKTREE_ROOT ? WORKTREE_ROOT : null,
    roots: [WORKTREE_ROOT],
    entries: [
      {
        name: "README.md",
        path: `${WORKTREE_ROOT}/README.md`,
        kind: "file" as const,
      },
    ],
  }));
  seedThread(
    client,
    { title: "Auth refactor" },
    { turns: defaultTurns, threadArtifacts },
  );
  return client;
}

function storedContextPanelHidden(): unknown {
  const raw = localStorage.getItem("braid.preferences");
  if (!raw) {
    return undefined;
  }
  const parsed = JSON.parse(raw) as {
    contextPanel?: { hidden?: unknown };
  };
  return parsed.contextPanel?.hidden;
}

describe("session context integration", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("thread title bar keeps only Session context and one Thread actions menu", async () => {
    const user = userEvent.setup();
    const client = setupThreadClient();
    renderApp(client);
    await openThread("Auth refactor");

    const workspace = screen.getByRole("region", {
      name: "Thread workspace",
    });
    const heading = within(workspace).getByRole("heading", {
      name: "Auth refactor",
    });
    const titleBar = heading.parentElement?.parentElement as HTMLElement;
    expect(
      within(titleBar).queryByRole("button", { name: "Files" }),
    ).toBeNull();
    expect(
      within(titleBar).queryByRole("button", { name: "Review" }),
    ).toBeNull();
    expect(
      within(titleBar).queryByRole("button", { name: "New workbench tab" }),
    ).toBeNull();
    expect(
      within(titleBar).queryByRole("button", { name: "Archive thread" }),
    ).toBeNull();
    expect(
      within(titleBar).queryByRole("button", { name: "Unarchive thread" }),
    ).toBeNull();
    expect(
      within(titleBar).getByRole("button", { name: "Session context" }),
    ).toBeInTheDocument();

    const actions = within(titleBar).getAllByRole("button", {
      name: "Thread actions",
    });
    expect(actions).toHaveLength(1);

    // Rename in the menu starts the inline title editor.
    await user.click(actions[0] as HTMLElement);
    await user.click(screen.getByRole("menuitem", { name: "Rename" }));
    const input = within(workspace).getByRole("textbox", {
      name: "Thread title",
    });
    await waitFor(() => expect(input).toHaveFocus());
    await user.keyboard("{Escape}");

    // Archive in the menu sends thread_archive.
    await user.click(
      within(titleBar).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Archive" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toEqual([
        expect.objectContaining({
          method: "thread_archive",
          thread_id: "thread-1",
        }),
      ]),
    );
  });

  it("opens Files, Browser and Review tabs from the context panel and yields while the drawer is open", async () => {
    const user = userEvent.setup();
    const client = setupThreadClient();
    renderApp(client);
    await openThread("Auth refactor");

    const panelWrapper = screen.getByTestId("session-context-panel")
      .parentElement as HTMLElement;
    const shortcuts = screen.getByTestId("session-context-shortcuts");
    expect(panelWrapper.className).toContain("@min-[720px]:block");
    expect(
      within(shortcuts)
        .getAllByRole("button")
        .map((button) => button.getAttribute("aria-label")),
      "Review is not a shortcut; the Changes row owns it",
    ).toEqual(["Files", "Browser"]);
    expect(
      within(screen.getByTestId("session-context-panel")).queryByRole(
        "button",
        { name: "Review" },
      ),
    ).toBeNull();

    await user.click(within(shortcuts).getByRole("button", { name: "Files" }));
    let drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(drawer).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(panelWrapper.className).toContain("@min-[720px]:hidden");

    await user.click(
      within(drawer).getByRole("button", { name: "Close Files" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    expect(panelWrapper.className).toContain("@min-[720px]:block");

    await user.click(
      within(shortcuts).getByRole("button", { name: "Browser" }),
    );
    drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      drawer.querySelector('[data-workbench-tab-kind="browser"]'),
    ).not.toBeNull();
    expect(await screen.findByTestId("browser-panel-stub")).toBeInTheDocument();
    expect(panelWrapper.className).toContain("@min-[720px]:hidden");

    await user.click(
      within(drawer).getByRole("button", { name: /^Close Browser/ }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    expect(panelWrapper.className).toContain("@min-[720px]:block");

    await user.click(screen.getByTestId("session-context-changes-open"));
    drawer = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(drawer).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(panelWrapper.className).toContain("@min-[720px]:hidden");

    await user.click(
      within(drawer).getByRole("button", { name: "Close Review" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    expect(panelWrapper.className).toContain("@min-[720px]:block");
  });

  it("persists hidden context panel items across a reload and resets to defaults", async () => {
    const user = userEvent.setup();
    const turn = persistedTurn({
      turn_id: "turn-content",
      tool_calls: [
        makeToolCall({
          tool_call_id: "todo-1",
          metadata: {
            files: [],
            todos: [
              { text: "Inspect the panel", status: "in_progress" as const },
            ],
          },
        }),
        makeToolCall({
          tool_call_id: "write-1",
          name: "write_file",
          category: "file_change",
          metadata: {
            files: [{ path: "/Users/me/Documents/notes.md", is_new: true }],
            todos: [],
          },
        }),
      ],
    });
    const threadArtifacts = [cardDocumentArtifact()];
    const client = setupThreadClient([turn], threadArtifacts);
    const first = renderApp(client);
    await openThread("Auth refactor");

    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
    expect(screen.getByTestId("session-context-artifacts")).toBeInTheDocument();
    expect(screen.getByTestId("session-context-changes")).toBeInTheDocument();

    await user.click(screen.getByTestId("session-context-customize"));
    const dialog = screen.getByRole("dialog", {
      name: "Customize session context",
    });
    await user.click(
      within(dialog).getByRole("checkbox", {
        name: "Review and changes summary",
      }),
    );
    await user.click(within(dialog).getByRole("checkbox", { name: "Steps" }));
    await user.click(
      within(dialog).getByRole("checkbox", { name: "Artifacts" }),
    );
    expect(screen.queryByTestId("session-context-changes")).toBeNull();
    expect(screen.queryByTestId("session-context-tasks")).toBeNull();
    expect(screen.queryByTestId("session-context-artifacts")).toBeNull();
    await waitFor(() =>
      expect(storedContextPanelHidden()).toEqual([
        "reviewChanges",
        "steps",
        "artifacts",
      ]),
    );

    // Simulate a refresh: a new store reads the persisted preferences back.
    first.unmount();
    const reloaded = setupThreadClient([turn], threadArtifacts);
    renderApp(reloaded);
    await openThread("Auth refactor");
    expect(screen.queryByTestId("session-context-changes")).toBeNull();
    expect(screen.queryByTestId("session-context-tasks")).toBeNull();
    expect(screen.queryByTestId("session-context-artifacts")).toBeNull();

    await user.click(screen.getByTestId("session-context-customize"));
    const reloadedDialog = screen.getByRole("dialog", {
      name: "Customize session context",
    });
    await user.click(
      within(reloadedDialog).getByRole("button", {
        name: "Reset to defaults",
      }),
    );
    expect(screen.getByTestId("session-context-changes")).toBeInTheDocument();
    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
    expect(screen.getByTestId("session-context-artifacts")).toBeInTheDocument();
    await waitFor(() => expect(storedContextPanelHidden()).toBeUndefined());
  });

  it("dismisses the narrow context overlay when a shortcut opens the workbench", async () => {
    const user = userEvent.setup();
    const client = setupThreadClient();
    renderApp(client);
    await openThread("Auth refactor");

    const workspace = screen.getByRole("region", {
      name: "Thread workspace",
    });
    const trigger = within(workspace).getByRole("button", {
      name: "Session context",
    });
    const column = screen.getByTestId("session-context-panel")
      .parentElement as HTMLElement;
    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
    ).not.toBeNull();
    expect(column.className.split(/\s+/)).toContain("absolute");

    await user.click(
      within(screen.getByTestId("session-context-shortcuts")).getByRole(
        "button",
        { name: "Files" },
      ),
    );
    expect(
      await screen.findByRole("region", { name: "Workbench panel" }),
    ).toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(
      document.querySelector("[data-session-context-backdrop]"),
    ).toBeNull();
    expect(column.className.split(/\s+/)).not.toContain("absolute");
  });

  it("hides context panel shortcuts for No Project threads", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const scratch = noProjectProject();
    const scratchThread = thread({
      thread_id: "thread-scratch",
      project_id: NO_PROJECT_ID,
      workspace_id: "ws-scratch",
      title: "Scratchpad run",
    });
    client.http.listProjects.mockResolvedValue([scratch]);
    client.http.listThreads.mockResolvedValue([scratchThread]);
    client.http.listWorkspaces.mockResolvedValue([]);
    seedThread(client, scratchThread, { turns: [persistedTurn()] });

    renderApp(client);
    await openThread("Scratchpad run");

    expect(screen.queryByTestId("session-context-shortcuts")).toBeNull();
    expect(screen.queryByRole("button", { name: "Files" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Browser" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Review" })).toBeNull();
    const workspace = screen.getByRole("region", {
      name: "Thread workspace",
    });
    expect(
      within(workspace).getByRole("button", { name: "Thread actions" }),
    ).toBeInTheDocument();
  });
});
