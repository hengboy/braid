import type {
  Activity,
  Project,
  PullRequestRecord,
  ToolCallProgress,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AnyRecord } from "./support/app-flow-harness";
import {
  approval,
  approvalCard,
  asRecord,
  cascadeDescriptor,
  checkedCurrentBranch,
  chooseLabelledOption,
  choosePermissions,
  clickActionEntry,
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  expectDetail,
  expectSelectedMode,
  fieldProgressText,
  hostDescriptor,
  hotSnapshot,
  openExistingFolderView,
  openPermissions,
  openSourcesModal,
  openThread,
  PERMISSION_DESCRIPTIONS,
  PERMISSION_MODE_NAMES,
  permissionSegments,
  permissionsPopover,
  persistedTurn,
  project,
  questionHistoryActivity,
  questionnairePanel,
  RESULT_DTO_METHODS,
  renderApp,
  seedThread,
  selectOptionWithKeyboard,
  snapshotFor,
  thread,
  tryActivate,
  turn,
  twoFieldQuestionApproval,
  useFolderView,
  workspaceFixture,
} from "./support/app-flow-harness";

describe("Braid workbench app flow", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("renders host identity and readiness in the composer without provider names in the sidebar", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(within(sidebar).queryByText("Local Host")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("codex")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("claude")).not.toBeInTheDocument();

    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
  });

  it("removes workspace mode, host switch and the workspace strip in browser mode", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });

    expect(document.getElementById("sidebar-workspace-mode")).toBeNull();
    expect(
      within(sidebar).queryByRole("checkbox", { name: /auto worktree/i }),
    ).not.toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: "Approvals" }),
    ).toBeNull();
    expect(
      within(sidebar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    expect(
      within(sidebar).getByRole("button", { name: /settings/i }),
    ).toBeInTheDocument();

    const hide = within(sidebar).getByRole("button", { name: "Hide sidebar" });
    const strip = hide.parentElement as HTMLElement;
    expect(within(strip).queryByText("Workspace")).not.toBeInTheDocument();

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({ workspace_mode: "auto" }),
      ]),
    );
  });

  it("keeps the browser host as non-interactive composer status without HostSwitcher", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const header = sidebar.querySelector("header");
    if (!(header instanceof HTMLElement)) {
      throw new Error("header missing");
    }
    expect(within(header).queryByText("Local Host")).not.toBeInTheDocument();
    expect(within(header).queryByText("Ready")).not.toBeInTheDocument();
    expect(
      within(header).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    expect(
      within(header).getByRole("button", { name: "Search threads" }),
    ).toBeInTheDocument();

    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const composer = workspace.querySelector("form");
    if (!(composer instanceof HTMLElement)) {
      throw new Error("composer missing");
    }
    expect(within(composer).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(composer).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
    expect(
      within(composer).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    expect(
      within(composer).queryByRole("listbox", { name: "Hosts" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("host-switcher")).not.toBeInTheDocument();
  });

  it("renders one grouped sidebar beside the workspace", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const projectB: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [thread({ thread_id: "thread-alpha", title: "Alpha thread" })]
        : [
            thread({
              thread_id: "thread-beta",
              project_id: "proj-2",
              title: "Beta thread",
            }),
          ],
    );

    renderApp(client);

    const sidebars = await screen.findAllByRole("complementary");
    expect(sidebars).toHaveLength(1);
    const sidebar = sidebars[0]!;
    await useFolderView(user, sidebar);
    expect(screen.getByRole("complementary", { name: /projects/i })).toBe(
      sidebar,
    );
    const header = sidebar.querySelector("header") as HTMLElement;
    expect(within(header).queryByText("Local Host")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Ready")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("codex")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("claude")).not.toBeInTheDocument();
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
    expect(sidebar).not.toContainElement(workspace);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();
    expect(await within(sidebar).findByText("Beta thread")).toBeInTheDocument();

    const betaThreadButton = within(sidebar).getByRole("button", {
      name: "Beta thread",
    });
    await user.click(betaThreadButton);
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Beta thread"),
    ).toBeInTheDocument();
  });

  it("renders flat cards across projects with one card per thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alphaThreads = [
      thread({
        thread_id: "thread-a1",
        title: "Alpha one",
        status: "idle",
        updated_at: 30,
      }),
      thread({
        thread_id: "thread-a2",
        title: "Alpha two",
        status: "working",
        updated_at: 20,
      }),
    ];
    const betaThreads = [
      thread({
        thread_id: "thread-b1",
        project_id: "proj-2",
        title: "Beta one",
        updated_at: 10,
      }),
    ];
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? alphaThreads : betaThreads,
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    expect(
      within(sidebar).queryByRole("checkbox", { name: /auto worktree/i }),
    ).not.toBeInTheDocument();

    await waitFor(() =>
      expect(sidebar.querySelectorAll("[data-thread-card]")).toHaveLength(3),
    );
    const cards = sidebar.querySelectorAll("[data-thread-card]");
    expect([...cards].map((card) => card.getAttribute("aria-label"))).toEqual([
      "Alpha one",
      "Beta one",
      "Alpha two",
    ]);
    expect(cards[0]).toHaveAttribute("data-project-id", "proj-1");
    expect(cards[1]).toHaveAttribute("data-project-id", "proj-2");
    // The in-flight row leaves its project group for the bottom Working section.
    expect(cards[2]).toHaveAttribute("data-project-id", "proj-1");
    expect(cards[2]?.closest('[data-inbox-section="working"]')).not.toBeNull();

    await user.click(
      within(sidebar).getByRole("button", { name: "Project filter" }),
    );
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    await user.click(within(filter).getByRole("option", { name: "other" }));
    expect(sidebar.querySelectorAll("[data-thread-card]")).toHaveLength(1);
    expect(sidebar.querySelector("[data-thread-card]")).toHaveAttribute(
      "aria-label",
      "Beta one",
    );
    expect(within(sidebar).queryByText("Alpha one")).not.toBeInTheDocument();

    await user.click(
      within(filter).getByRole("option", { name: "All projects" }),
    );
    expect(within(sidebar).getByText("Alpha one")).toBeInTheDocument();
    expect(within(sidebar).getByText("Beta one")).toBeInTheDocument();

    const settings = within(sidebar).getByRole("button", { name: /settings/i });
    expect(settings).toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
  });

  it("filters projects without changing the active workspace selection", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [thread({ thread_id: "thread-a", title: "Alpha" })]
        : [
            thread({
              thread_id: "thread-b",
              project_id: "proj-2",
              title: "Beta",
            }),
          ],
    );

    renderApp(client);
    await openThread("Alpha");
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const pane = () =>
      within(screen.getByRole("region", { name: /thread workspace/i }));
    expect(within(sidebar).getByText("Alpha")).toBeInTheDocument();
    expect(within(sidebar).getByText("Beta")).toBeInTheDocument();

    await user.click(
      within(sidebar).getByRole("button", { name: "Project filter" }),
    );
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    await user.click(within(filter).getByRole("option", { name: "other" }));
    await user.keyboard("{Escape}");
    expect(pane().getByText("Alpha")).toBeInTheDocument();
    expect(within(sidebar).queryByText("Alpha")).not.toBeInTheDocument();
    expect(within(sidebar).getByText("Beta")).toBeInTheDocument();

    const betaThreadButton = within(sidebar).getByRole("button", {
      name: "Beta",
    });
    await user.click(betaThreadButton);
    expect(pane().getByText("Beta")).toBeInTheDocument();
  });

  it("selects both project and conversation from a card in another project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const beta = thread({
      thread_id: "thread-b",
      project_id: "proj-2",
      title: "Beta",
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [thread({ thread_id: "thread-a", title: "Alpha" })]
        : [beta],
    );
    seedThread(client, beta, {
      turns: [persistedTurn({ thread_id: "thread-b", status: "completed" })],
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const betaCard = (await within(sidebar).findByText("Beta")).closest(
      "[data-thread-card]",
    ) as HTMLElement | null;
    expect(betaCard).not.toBeNull();
    const betaButton = within(betaCard!).getByRole("button", { name: "Beta" });

    await user.click(betaButton);

    expect(betaCard).toHaveAttribute("aria-current", "true");
    // AC-006: no composer project context control in a thread detail view;
    // the project breadcrumb carries the selected thread's project.
    expect(
      screen.queryByRole("button", { name: /^project$/i }),
    ).not.toBeInTheDocument();
    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(pane).getByText("Beta")).toBeInTheDocument();
    expect(within(pane).getByText("other")).toBeInTheDocument();
  });

  it("renders only the title and activity time even on a decorated conversation", async () => {
    const client = createFakeClient();
    const decorated = thread({
      thread_id: "thread-decorated",
      title: "Decorated",
      status: "working",
      queue_held: true,
      updated_at: Date.now(),
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([decorated]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ branch_name: "braid/decorated", status: "cleaned" }),
    ]);
    seedThread(client, decorated, {
      queued: [turn({ turn_id: "turn-queued", thread_id: "thread-decorated" })],
    });
    client.store.applyEvent(client.hostId, {
      seq: 2,
      stream_id: "thread-decorated",
      event: {
        type: "pull_requests_updated",
        thread_id: "thread-decorated",
        pull_requests: [
          {
            number: 7,
            title: "Decorated stack",
            state: "open",
            head_branch: "feat/a",
            base_branch: "main",
            stack_order: 1,
            url: "https://github.com/org/repo/pull/7",
          } satisfies PullRequestRecord,
        ],
      },
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const card = within(sidebar)
      .getByText("Decorated")
      .closest("[data-thread-card]") as HTMLElement | null;
    expect(card).not.toBeNull();
    expect(
      within(card!).getByRole("button", { name: "Decorated" }),
    ).toHaveAttribute("aria-label", "Decorated");
    expect(card).toHaveTextContent("now");
    expect(card?.textContent).not.toMatch(
      /working|queue held|queued|braid\/decorated|cleaned|#7|refresh/i,
    );
  });

  it("renders conversations newest first and selects the newest by default", async () => {
    const oldest = thread({
      thread_id: "thread-old",
      title: "Oldest",
      updated_at: 100,
    });
    const middle = thread({
      thread_id: "thread-middle",
      title: "Middle",
      updated_at: 200,
    });
    const newest = thread({
      thread_id: "thread-newest",
      title: "Newest",
      updated_at: 300,
    });
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([oldest, middle, newest]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const cards = sidebar.querySelectorAll("[data-thread-card]");
    expect([...cards].map((card) => card.getAttribute("aria-label"))).toEqual([
      "Newest",
      "Middle",
      "Oldest",
    ]);
    await openThread("Newest");
    expect(cards[0]).toHaveAttribute("aria-current", "true");

    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(pane).getByText("Newest")).toBeInTheDocument();
  });

  it("shows a newly created thread card in the flat list", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-existing", title: "Existing" }),
    ]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(await within(sidebar).findByText("Existing")).toBeInTheDocument();

    await clickProjectNewThread(user, "braid");

    expect(
      await within(sidebar).findByText("Auth refactor"),
    ).toBeInTheDocument();
    expect(within(sidebar).getByText("Existing")).toBeInTheDocument();
  });

  it("Add project opens the keyboard-driven Sources modal instead of an inline form", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const addButton = within(sidebar).getByRole("button", {
      name: "Add project",
    });
    expect(document.getElementById("add-project-form")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();

    const dialog = await openSourcesModal(user, addButton);
    expect(
      within(dialog).queryByLabelText("Project name"),
    ).not.toBeInTheDocument();
    expect(
      within(dialog).queryByLabelText(/directory path/i),
    ).not.toBeInTheDocument();
    expect(document.getElementById("add-project-form")).toBeNull();
  });

  it("advances the relative label on the 60-second tick", async () => {
    const startMs = new Date(2026, 0, 15, 12, 0, 0).getTime();
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(startMs);
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      const client = createFakeClient();
      client.store.setHostDescriptor(client.hostId, hostDescriptor());
      client.http.listProjects.mockResolvedValue([project()]);
      client.http.listThreads.mockResolvedValue([
        thread({ updated_at: startMs }),
      ]);

      renderApp(client);
      const sidebar = await screen.findByRole("complementary", {
        name: /projects/i,
      });
      const card = (await within(sidebar).findByText("Auth refactor")).closest(
        "[data-thread-card]",
      ) as HTMLElement | null;
      expect(card).not.toBeNull();
      expect(within(card!).getByText("now")).toBeInTheDocument();

      act(() => {
        nowSpy.mockReturnValue(startMs + 60_000);
        vi.advanceTimersByTime(60_000);
      });
      expect(within(card!).getByText("1m")).toBeInTheDocument();
      expect(within(card!).queryByText("now")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
      nowSpy.mockRestore();
    }
  });

  it("sidebar toggle hides and restores navigation", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);

    renderApp(client);

    const navigation = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(navigation).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Hide sidebar" }));
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Show sidebar" }));
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
  });

  it("collapses the desktop sidebar, persists it and restores it on a fresh render", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    const mounted = renderApp(client);
    expect(
      await screen.findByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    const collapse = screen.getByRole("button", { name: "Collapse sidebar" });
    expect(collapse).toBeInTheDocument();
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).not.toMatchObject({
      layout: { sidebarCollapsed: true },
    });

    await user.click(collapse);
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Show sidebar" }),
    ).toBeInTheDocument();
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}"),
    ).toMatchObject({
      layout: { sidebarCollapsed: true },
    });
    expect(localStorage.getItem("braid.preferences") ?? "").not.toMatch(
      /token|secret/i,
    );

    mounted.unmount();
    const fresh = createFakeClient();
    fresh.store.setHostDescriptor(fresh.hostId, hostDescriptor());
    fresh.http.listProjects.mockResolvedValue([project()]);
    fresh.http.listThreads.mockResolvedValue([thread()]);
    renderApp(fresh);
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Show sidebar" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Show sidebar" }));
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    await user.keyboard("{Control>}b{/Control}");
    expect(
      screen.queryByRole("complementary", { name: /projects/i }),
    ).not.toBeInTheDocument();
    await user.keyboard("{Control>}b{/Control}");
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
  });

  it("exposes a resizable sidebar separator whose double click resets the width", async () => {
    localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ layout: { sidebarPercent: 30 } }),
    );
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await screen.findByRole("complementary", { name: /projects/i });
    const separator = screen.getByRole("separator", { name: "Resize sidebar" });
    expect(separator).toHaveAttribute("data-sidebar-resize", "true");
    expect(
      JSON.parse(localStorage.getItem("braid.preferences") ?? "{}").layout
        ?.sidebarPercent,
    ).toBe(30);

    fireEvent.doubleClick(separator);
    await waitFor(() => {
      const percent = JSON.parse(
        localStorage.getItem("braid.preferences") ?? "{}",
      ).layout?.sidebarPercent;
      // A reset either writes the default or clears the override; both restore
      // the default width. True pointer dragging belongs to the browser E2E.
      expect([19, undefined]).toContain(percent);
    });
  });

  it("drives Back, Forward, New Thread and Alt arrows over thread selections", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alpha = thread({
      thread_id: "thread-a",
      title: "Alpha thread",
      updated_at: 20,
    });
    const beta = thread({
      thread_id: "thread-b",
      project_id: "proj-2",
      title: "Beta thread",
      updated_at: 10,
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project(), other]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const back = screen.getByRole("button", { name: "Back" });
    const forward = screen.getByRole("button", { name: "Forward" });
    const newThread = screen.getByRole("button", { name: "New Thread" });
    const projectContext = async (name: string) => {
      const pane = await screen.findByRole("region", {
        name: /thread workspace/i,
      });
      expect(within(pane).getAllByText(name).length).toBeGreaterThan(0);
    };
    expect(back).toBeDisabled();
    expect(forward).toBeDisabled();
    expect(newThread).toBeInTheDocument();
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();
    await openThread("Alpha thread");

    await user.click(
      within(sidebar).getByRole("button", { name: "Beta thread" }),
    );
    const threadPane = () =>
      screen.findByRole("region", { name: /thread workspace/i });
    expect(
      await within(await threadPane()).findByText("Beta thread"),
    ).toBeInTheDocument();
    await projectContext("other");
    expect(back).toBeEnabled();

    await user.click(back);
    expect(
      await within(await threadPane()).findByText("Alpha thread"),
    ).toBeInTheDocument();
    await projectContext("braid");
    expect(client.subscribeThread).toHaveBeenCalledWith("thread-a");
    expect(forward).toBeEnabled();

    await user.keyboard("{Alt>}{ArrowRight}{/Alt}");
    expect(
      await within(await threadPane()).findByText("Beta thread"),
    ).toBeInTheDocument();
    await projectContext("other");

    await user.keyboard("{Alt>}{ArrowLeft}{/Alt}");
    expect(
      await within(await threadPane()).findByText("Alpha thread"),
    ).toBeInTheDocument();

    await user.click(newThread);
    expect(
      screen.getByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    expect(back).toBeEnabled();
  });

  it("keeps Settings in the sidebar footer and leaves approvals to the host switcher", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(
      within(sidebar).getByRole("button", { name: "Settings" }),
    ).toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: "Approvals" }),
    ).toBeNull();
  });

  it("creates_project_and_thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    const addButton = await screen.findByRole("button", {
      name: "Add project",
    });
    const dialog = await openSourcesModal(user, addButton);
    await openExistingFolderView(user, dialog);
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/work/braid",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create project" }),
    );

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith(
        expect.objectContaining({ name: "braid", root_path: "/work/braid" }),
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    expect(screen.queryByLabelText("Project name")).not.toBeInTheDocument();

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(
      await screen.findByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
  });

  it("Add project dialog stays closed until activated even with no projects", async () => {
    const user = userEvent.setup();
    const withProject = createFakeClient();
    withProject.store.setHostDescriptor(withProject.hostId, hostDescriptor());
    withProject.http.listProjects.mockResolvedValue([project()]);
    withProject.http.listThreads.mockResolvedValue([thread()]);

    const mounted = renderApp(withProject);

    expect(
      await screen.findByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: /add project/i }),
    );
    expect(await screen.findByRole("dialog")).toBeInTheDocument();

    mounted.unmount();

    const empty = createFakeClient();
    empty.store.setHostDescriptor(empty.hostId, hostDescriptor());
    renderApp(empty);
    const emptySidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    await user.click(
      within(emptySidebar).getByRole("button", { name: /add project/i }),
    );
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  it("composer model list groups by agent tool and keeps the submit payload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = cascadeDescriptor();
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);

    const modelTrigger = screen.getByRole("button", { name: "Models" });
    expect(
      within(modelTrigger).getByRole("img", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(modelTrigger).toHaveTextContent("codex model");
    await user.click(modelTrigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    const models = screen.getByRole("listbox", { name: "Models" });
    // The Claude Code agent is a column-1 option, not a heading in a flat list.
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    expect(
      within(models).getByRole("option", { name: "Sonnet" }),
    ).toBeInTheDocument();
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));
    expect(
      within(modelTrigger).getByRole("img", { name: "Claude" }),
    ).toBeInTheDocument();
    expect(modelTrigger).toHaveTextContent("Sonnet");
    expect(modelTrigger).not.toHaveTextContent("Claude Code");
    // A model click loads that model's efforts and keeps the picker open.
    const openedEfforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    for (const label of ["Minimal", "High"]) {
      expect(
        within(openedEfforts).getByRole("option", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      within(openedEfforts).queryByRole("option", { name: "Default" }),
    ).not.toBeInTheDocument();
    // The provider's own default is annotated on its level, not a separate row.
    expect(
      within(
        within(openedEfforts).getByRole("option", { name: "Minimal" }),
      ).getByText("Default"),
    ).toBeInTheDocument();
    expect(
      within(openedEfforts).queryByRole("option", { name: "Medium" }),
    ).not.toBeInTheDocument();

    expect(modelTrigger).toHaveTextContent("Minimal");
    expect(document.getElementById("composer-reasoning")).toBeNull();

    // Choosing an effort closes the picker.
    await user.click(
      within(openedEfforts).getByRole("option", { name: "High" }),
    );
    expect(modelTrigger).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    const permissionsTrigger = screen.getByRole("button", {
      name: "Local Permissions",
    });
    expect(permissionsTrigger).toHaveTextContent("Supervised");
    await choosePermissions(user, "Full Access");
    expect(permissionsTrigger).toHaveTextContent("Full Access");
    expect(screen.queryByText("Permissions")).not.toBeInTheDocument();
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "explain the change",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        provider: "claude",
        model: "claude-model-1",
        reasoning_effort: "high",
        interaction_mode: "normal",
        permission_mode: "full_access",
      }),
    );
  });

  it("Agents column shows a brand mark per provider and a generic mark for ACP agents", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client);

    renderApp(client);
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });

    const logoOf = (optionName: string): Element => {
      const option = within(agents).getByRole("option", { name: optionName });
      const mark = option.querySelector("[data-agent-logo]");
      expect(
        mark,
        `${optionName} must expose a decorative brand mark`,
      ).not.toBeNull();
      return mark!;
    };

    const codex = logoOf("Codex");
    expect(codex).toHaveAttribute("data-agent-logo", "codex");
    expect(codex).toHaveAttribute("aria-hidden", "true");
    expect(logoOf("Claude")).toHaveAttribute("data-agent-logo", "claude");
    expect(logoOf("OpenCode")).toHaveAttribute("data-agent-logo", "opencode");
    const acp = logoOf("My ACP Agent");
    expect(acp).toHaveAttribute("data-agent-logo", "generic");
    expect(acp).toHaveAttribute("aria-hidden", "true");
  });

  it("composer trigger shows a labeled brand mark with the model name and follows provider changes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    codex.display_name = "Codex";
    codex.models = [
      {
        model_id: "codex-model-1",
        display_name: "GPT-6-Luna",
        reasoning_efforts: ["medium"],
        default_reasoning_effort: "medium",
      },
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);
    const trigger = document.getElementById("composer-model") as HTMLElement;

    expect(
      within(trigger).getByRole("img", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(trigger).toHaveTextContent("GPT-6-Luna");
    expect(trigger).not.toHaveTextContent("Codex");

    await user.click(trigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    expect(
      within(trigger).getByRole("img", { name: "Claude" }),
    ).toBeInTheDocument();
    expect(trigger).toHaveTextContent("Sonnet");
    expect(trigger).not.toHaveTextContent("GPT-6-Luna");
    expect(trigger).not.toHaveTextContent("Claude Code");
  });

  it("model cascade keeps its three regions mounted and steady across agent switches", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const longLabel =
      "Claude Sonnet 4.5 extended thinking with a very long display name for cascade";
    const descriptor = cascadeDescriptor();
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!claude) {
      throw new Error("fixture claude provider missing");
    }
    claude.models = [
      {
        model_id: "claude-model-long",
        display_name: longLabel,
        reasoning_efforts: ["minimal", "high"],
        default_reasoning_effort: "minimal",
      },
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);

    const modelTrigger = screen.getByRole("button", { name: "Models" });
    await user.click(modelTrigger);

    const agents = await screen.findByRole("listbox", { name: "Agents" });
    const models = screen.getByRole("listbox", { name: "Models" });
    const panel = agents.parentElement?.parentElement as HTMLElement;
    expect(panel).toBeTruthy();

    const effortPresent = () =>
      Boolean(
        within(panel).queryByRole("listbox", { name: "Thinking effort" }) ??
          within(panel).queryByRole("group", { name: "Thinking effort" }) ??
          within(panel).queryByText("Thinking effort"),
      );
    const heightDeclaration = () => {
      const inline = panel.style.height || "";
      const fixedClass =
        [...panel.classList].find((token) => /^h-(\d+|\[)/.test(token)) ?? "";
      return `${inline}|${fixedClass}`;
    };

    expect(
      effortPresent(),
      "Thinking effort region must be mounted when the picker opens with no model hovered",
    ).toBe(true);
    const heightAtOpen = heightDeclaration();

    await user.hover(
      within(agents).getByRole("option", { name: /Claude Code/ }),
    );
    expect(
      within(models).queryByRole("option", { name: longLabel }),
      "hovering an agent row must not swap the model rows",
    ).not.toBeInTheDocument();

    await user.click(within(agents).getByRole("option", { name: /Favorites/ }));
    expect(
      effortPresent(),
      "all three regions must stay mounted after switching to Favorites",
    ).toBe(true);
    expect(heightDeclaration()).toBe(heightAtOpen);

    await user.click(
      within(agents).getByRole("option", { name: /Claude Code/ }),
    );
    expect(
      effortPresent(),
      "all three regions must stay mounted after switching to another agent",
    ).toBe(true);
    expect(heightDeclaration()).toBe(heightAtOpen);

    const longRow = within(models).getByRole("option", { name: longLabel });
    expect(longRow).toHaveTextContent(longLabel);
    const exposesFullLabel = [
      longRow,
      ...Array.from(longRow.querySelectorAll("*")),
    ].some((element) => element.getAttribute("title") === longLabel);
    expect(
      exposesFullLabel,
      "the long model row must expose its complete label through a title attribute",
    ).toBe(true);

    await user.click(longRow);
    expect(modelTrigger).toHaveTextContent(longLabel);
  });

  it("workspace top bar shows the breadcrumb and actions without provider context", async () => {
    const client = createFakeClient();
    const longTitle =
      "Refactor every shared module and keep the rollback path intact";
    const renderWithTitle = (title: string) => {
      const seeded = createFakeClient();
      seeded.store.setHostDescriptor(seeded.hostId, hostDescriptor());
      seeded.http.listProjects.mockResolvedValue([project()]);
      seeded.http.listThreads.mockResolvedValue([
        thread({ title, status: "idle" }),
      ]);
      seeded.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
      return renderApp(seeded);
    };

    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Auth refactor", status: "idle" }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    const mounted = renderApp(client);
    await openThread("Auth refactor");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const breadcrumbProject = within(workspace).getAllByText("braid")[0]!;
    const breadcrumbTitle = within(workspace).getByText("Auth refactor");
    expect(
      breadcrumbProject.compareDocumentPosition(breadcrumbTitle) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      within(workspace).queryByText("codex-model-1"),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: "Review" }),
    ).toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: /rename/i }),
    ).toBeInTheDocument();
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    const sidebarHeader = sidebar.querySelector("header") as HTMLElement;
    expect(
      within(sidebarHeader).queryByText("Local Host"),
    ).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Ready")).not.toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();

    mounted.unmount();
    renderWithTitle(longTitle);
    await openThread(longTitle);
    const longWorkspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(
      within(longWorkspace).getByRole("button", { name: /review/i }),
    ).toBeInTheDocument();
    expect(
      within(longWorkspace).getByRole("button", { name: /rename/i }),
    ).toBeInTheDocument();
  });

  it("empty workspace offers the brand greeting and a new thread action", async () => {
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
      within(workspace).getByText(/what should we build today/i),
    ).toBeInTheDocument();
    const brand =
      within(workspace).queryByLabelText("Braid") ??
      within(workspace).queryByRole("img", { name: "Braid" }) ??
      within(workspace).queryByText("Braid");
    expect(brand).not.toBeNull();
    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
  });

  it("timeline separates user assistant and tool activity in one turn", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Hierarchy" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-hierarchy",
            user_message: { text: "please refactor", attachments: [] },
            assistant_message: "refactor done",
            tool_calls: [
              {
                tool_call_id: "tool-hierarchy",
                name: "shell",
                status: "completed",
                output_preview: "ran a command",
                blob_sha256: null,
              },
            ],
            checkpoint_id: null,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread({ title: "Hierarchy" })]);

    renderApp(client);
    await openThread("Hierarchy");
    expect(await screen.findByText("please refactor")).toBeInTheDocument();
    const turnRoot = document.querySelector('[data-turn-id="turn-hierarchy"]');
    expect(turnRoot).not.toBeNull();
    const root = turnRoot as HTMLElement;
    expect(root.querySelectorAll('[data-message-author="user"]')).toHaveLength(
      1,
    );
    const assistant = root.querySelectorAll(
      '[data-message-author="assistant"]',
    );
    expect(assistant).toHaveLength(1);
    expect(assistant[0]).toHaveTextContent("refactor done");
    expect(
      within(assistant[0] as HTMLElement).queryByText("please refactor"),
    ).not.toBeInTheDocument();
    // Tool evidence is collapsed behind a work-log summary by default; expand
    // it before asserting the individual tool preview is visible.
    const summary = within(root).getByRole("button", {
      name: /work log|work summary|tool activity|tool calls|tools|activities/i,
    });
    await user.click(summary);
    expect(within(root).getByText("ran a command")).toBeInTheDocument();
    expect(
      within(root).queryByRole("button", {
        name: /restore conversation to this turn/i,
      }),
    ).toBeNull();
  });

  it("composer project switch keeps each thread in its own project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const projectB: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alpha = thread({
      thread_id: "thread-alpha",
      project_id: "proj-1",
      title: "Alpha thread",
    });
    const beta = thread({
      thread_id: "thread-beta",
      project_id: "proj-2",
      title: "Beta thread",
    });
    client.http.listProjects.mockResolvedValue([project(), projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();

    const projectContext = (): string => {
      const control =
        screen.queryByRole("combobox", { name: /^project$/i }) ??
        screen.queryByRole("button", { name: /^project$/i }) ??
        screen.queryByLabelText(/^project$/i);
      if (!control) throw new Error("composer Project control is missing");
      return control instanceof HTMLSelectElement
        ? (control.selectedOptions[0]?.textContent ?? "")
        : (control.textContent ?? "");
    };

    // The project control belongs to the home draft composer (AC-007).
    await user.click(screen.getByRole("button", { name: "New Thread" }));
    await chooseLabelledOption(user, /^project$/i, /other/i);
    expect(await within(sidebar).findByText("Beta thread")).toBeInTheDocument();
    expect(within(sidebar).getByText("Alpha thread")).toBeInTheDocument();
    expect(projectContext()).toContain("other");

    await chooseLabelledOption(user, /^project$/i, /braid/i);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();
    expect(within(sidebar).getByText("Beta thread")).toBeInTheDocument();
    expect(projectContext()).toContain("braid");

    const commands = client.submit.mock.calls.map(
      ([command]) => asRecord(command) ?? {},
    );
    expect(
      commands.filter(
        (command) =>
          command.method === "thread_rename" ||
          command.method === "thread_create",
      ),
    ).toHaveLength(0);
    expect(
      commands.some(
        (command) =>
          typeof command.project_id === "string" && "thread_id" in command,
      ),
    ).toBe(false);
    const stored = client.store.getState().hosts[client.hostId];
    expect(
      stored?.threads.find((item) => item.thread_id === "thread-alpha")
        ?.project_id,
    ).toBe("proj-1");
    expect(
      stored?.threads.find((item) => item.thread_id === "thread-beta")
        ?.project_id,
    ).toBe("proj-2");
  });

  it("AC-006: thread detail hides the composer top context bar for existing and zero-turn threads", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    const existing = thread({
      thread_id: "thread-existing",
      title: "Existing work",
      updated_at: 2,
    });
    const fresh = thread({
      thread_id: "thread-fresh",
      title: "Fresh thread",
      updated_at: 3,
    });
    client.http.listThreads.mockResolvedValue([existing, fresh]);
    client.http.listTurns.mockImplementation(async (threadId: string) =>
      threadId === "thread-existing"
        ? [
            {
              ...turn(),
              turn_id: "turn-existing",
              thread_id: "thread-existing",
              status: "completed",
            },
          ]
        : [],
    );

    seedThread(client, existing, {
      turns: [
        persistedTurn({
          thread_id: "thread-existing",
          turn_id: "turn-existing",
        }),
      ],
    });
    // Zero turns but an active hot snapshot still makes the thread underway.
    seedThread(client, fresh, { hot: hotSnapshot({ turn_id: "turn-fresh" }) });

    renderApp(client);

    await openThread("Existing work");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(within(workspace).getByText("Existing work")).toBeInTheDocument(),
    );
    const composer = screen
      .getByPlaceholderText("Ask anything, @ to mention, / for actions")
      .closest("form") as HTMLElement;
    expect(within(composer).queryByLabelText("Host")).not.toBeInTheDocument();
    expect(within(composer).queryByText("Local Host")).not.toBeInTheDocument();
    expect(
      within(composer).queryByLabelText("Project"),
    ).not.toBeInTheDocument();
    expect(within(composer).queryByLabelText("Branch")).not.toBeInTheDocument();

    await openThread("Fresh thread");
    await waitFor(() =>
      expect(
        within(
          screen.getByRole("region", { name: /thread workspace/i }),
        ).getByText("Fresh thread"),
      ).toBeInTheDocument(),
    );
    const freshComposer = screen
      .getByPlaceholderText("Ask anything, @ to mention, / for actions")
      .closest("form") as HTMLElement;
    expect(
      within(freshComposer).queryByLabelText("Host"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByText("Local Host"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByLabelText("Project"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByLabelText("Branch"),
    ).not.toBeInTheDocument();
  });

  it("AC-007: home draft composer keeps Host/Project/Branch controls functional", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);

    expect(
      await screen.findByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    // Browser mode keeps the Host slot a non-interactive status display, but
    // the active name and readiness dot remain visible next to the other controls.
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
    expect(within(workspace).getByLabelText("Project")).toBeInTheDocument();
    // Branch is offered once the draft targets a registered project.
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    expect(within(workspace).getByLabelText("Branch")).toBeInTheDocument();

    const projectTrigger = await screen.findByLabelText("Project");
    await user.click(projectTrigger);
    const listbox = await screen.findByRole("listbox", { name: "Projects" });
    expect(
      within(listbox).getByRole("option", { name: /^No Project$/i }),
    ).toBeInTheDocument();
    expect(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    const branch = screen.getByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    await clickActionEntry(user, /start new thread in isolated worktree/i);
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({ workspace_mode: "worktree" }),
    );
  });

  it("branch action starts a new thread from home draft without mutating the current workspace", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ branch_name: "braid/review" }),
    ]);

    renderApp(client);
    await user.click(await screen.findByRole("button", { name: "New Thread" }));
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    expect(checkedCurrentBranch()).not.toBeNull();
    await clickActionEntry(user, /start new thread in isolated worktree/i);

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({ workspace_mode: "worktree" }),
    );
    expect(
      client.submit.mock.calls
        .map(([command]) => String(asRecord(command)?.method ?? ""))
        .filter((method) => method.startsWith("workspace_")),
    ).toHaveLength(0);
  });

  it("populated thread header keeps the project name left-aligned and drops branch, worktree and fork decoration", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const populated = thread({ thread_id: "thread-1", title: "Busy" });
    seedThread(client, populated, { turns: [persistedTurn()] });
    client.http.listThreads.mockResolvedValue([populated]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "worktree",
        branch_name: "braid/isolated",
        worktree_path: "/worktrees/braid/braid-isolated-abcd1234",
      }),
    ]);

    renderApp(client);
    await openThread("Busy");

    expect(screen.queryByTestId("thread-branch")).toBeNull();
    expect(screen.queryByTestId("thread-worktree")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Fork conversation" }),
    ).toBeNull();
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    const projectName = within(workspace).getByText("braid");
    expect(projectName.className.split(/\s+/)).not.toContain("hidden");
    const heading = within(workspace).getByRole("heading", { name: "Busy" });
    expect(
      projectName.compareDocumentPosition(heading) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      within(workspace).queryByText(/braid\/isolated|braid-isolated-abcd1234/),
    ).toBeNull();
  });

  it("draft branch control names the target project's current main branch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "main",
        branch_name: "feature/current",
        worktree_path: "/work/braid",
      }),
    ]);

    renderApp(client);
    await user.click(await screen.findByRole("button", { name: "New Thread" }));
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    await waitFor(() => expect(branch).toHaveTextContent("feature/current"));
    await user.click(branch);
    const branchMenu = await screen.findByRole("menu", {
      name: "Branch actions",
    });
    expect(
      within(branchMenu).getByRole("menuitemradio", {
        name: /current branch/i,
      }),
    ).toHaveTextContent("feature/current");
  });

  it("running_turn_queues_enter_and_ctrl_enter_follow_ups", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(
      client,
      { status: "working" },
      { turns: [turn()] },
    );
    client.http.listThreads.mockResolvedValue([seeded]);

    renderApp(client);
    await openThread("Auth refactor");

    // The send control is the stop control while the turn runs.
    expect(await screen.findByRole("button", { name: "Stop" })).toBeVisible();
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "first follow up");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );

    await user.type(composer, "second follow up");
    fireEvent.keyDown(composer, { key: "Enter", ctrlKey: true });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );
  });

  it("approval_card_resolves_once", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      { approvals: [approval()] },
    );
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);

    await openThread("Auth refactor");
    expect(await screen.findByText("rm -rf /tmp/demo")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({ outcome: "approved" }),
      }),
    );
    await waitFor(() => expect(document.body.textContent).toMatch(/approved/i));
  });

  it("AC-018 tool approval shows full evidence and round-trips a denial", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [
          approval({
            request: {
              tool_name: "shell",
              command: "rm -rf /tmp/demo\nmkdir -p /tmp/archive",
              payload: {
                reason: "The agent needs to rebuild the scratch workspace",
                argv: ["rm", "-rf", "/tmp/demo"],
              },
            },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const card = await waitFor(() => approvalCard());
    // The reader must see the whole request before deciding: the tool, every
    // command line, the payload reason and the pending status.
    expect(card.textContent).toContain("shell");
    expect(card.textContent).toContain("rm -rf /tmp/demo");
    expect(card.textContent).toContain("mkdir -p /tmp/archive");
    expect(card.textContent).toContain(
      "The agent needs to rebuild the scratch workspace",
    );
    expect(card.textContent).toMatch(/pending/i);

    await user.click(within(card).getByRole("button", { name: /deny/i }));
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({ outcome: "denied" }),
      }),
    );
    await waitFor(() => expect(document.body.textContent).toMatch(/denied/i));
  });

  it("AC-018 rejected approval RPC keeps the card pending with an error", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.failMethod = "approval_respond";
    client.failMessage = "Approval channel unavailable";
    seedThread(
      client,
      { status: "waiting_approval" },
      { approvals: [approval()] },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const card = await waitFor(() => approvalCard());
    await user.click(within(card).getByRole("button", { name: /deny/i }));
    await screen.findByText("Approval channel unavailable");

    // A rejected decision must keep the request actionable and must never show
    // a resolved or successful state as if the host had accepted it.
    const stillPending = await waitFor(() => approvalCard());
    expect(stillPending.textContent).toMatch(/pending/i);
    expect(
      within(stillPending).getByRole("button", { name: /deny/i }),
    ).toBeEnabled();
    expect(document.body.textContent).not.toMatch(/\bapproved\b/i);
    expect(document.body.textContent).not.toMatch(/\bsuccess/i);
  });

  it("AC-019 multi-question panel blocks blanks and submits ordered answers", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [twoFieldQuestionApproval()],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const first = await screen.findByText("Which environment should deploy?");
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    // A pending question belongs in the sticky panel above the composer, not
    // in the inline timeline, and it must appear exactly once.
    expect(timeline.textContent).not.toContain(
      "Which environment should deploy?",
    );
    expect(
      screen.getAllByText("Which environment should deploy?"),
    ).toHaveLength(1);

    const panel = questionnairePanel();
    expect(panel.contains(first)).toBe(true);
    expect(panel.textContent).toContain("Production");
    expect(panel.textContent).toContain("QA");
    // Only the current question is shown; the second step arrives later.
    expect(panel.textContent).not.toContain("Explain the rollout rationale");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    expect(
      panel.compareDocumentPosition(composer) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // A blank required answer never advances to the next question.
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    expect(dispatched(client, "approval_respond")).toHaveLength(0);
    expect(panel.textContent).toContain("Which environment should deploy?");

    await selectOptionWithKeyboard(user, panel, "Production");
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    // Answering the first question must not resolve the whole request before
    // the second one is answered.
    expect(dispatched(client, "approval_respond")).toHaveLength(0);
    expect(
      await screen.findByText("Explain the rollout rationale"),
    ).toBeInTheDocument();

    const rationale = within(panel).getByRole("textbox");
    // A whitespace-only free-text answer is still blank and never submits.
    await user.type(rationale, "   ");
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    expect(dispatched(client, "approval_respond")).toHaveLength(0);

    await user.clear(rationale);
    await user.type(rationale, "because it is safe  ");
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({
          outcome: "answered",
          answers: ["prod", "because it is safe"],
        }),
      }),
    );
  });

  it("AC-019 a multi-select field submits every toggled option as one group", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [
          approval({
            kind: "user_input_question",
            request: {
              tool_name: null,
              command: null,
              payload: {
                questions: [
                  {
                    id: "hooks",
                    text: "Which hook families should apply?",
                    required: true,
                    multiSelect: true,
                    options: [
                      { label: "Session", value: "session" },
                      { label: "Turn", value: "turn" },
                      { label: "Git", value: "git" },
                    ],
                  },
                ],
              },
            },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const question = await screen.findByText(
      "Which hook families should apply?",
    );
    expect(question).toBeInTheDocument();
    const panel = questionnairePanel();
    const scope = within(panel);
    // Toggling two options keeps both, and a third click on one of them removes only that one.
    await user.click(scope.getByRole("button", { name: "Session" }));
    await user.click(scope.getByRole("button", { name: "Turn" }));
    await user.click(scope.getByRole("button", { name: "Session" }));
    await user.click(scope.getByRole("button", { name: "Session" }));
    await user.click(
      scope.getByRole("button", { name: /submit|answer|send/i }),
    );

    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({
          outcome: "answered",
          answers: ["session"],
          answers_grouped: [["session", "turn"]],
        }),
      }),
    );
  });

  it("AC-020 answered questions appear as the reader's reply bubble", async () => {
    const _user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      {},
      {
        turns: [
          turn({
            status: "completed",
            assistant_message: "deployed",
            finished_at: 2,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    await screen.findByText("hello");
    act(() => {
      client.emit({
        seq: 40,
        stream_id: "thread:thread-1",
        event: { type: "activity", activity: questionHistoryActivity() },
      });
    });

    // A resolved question is the reader's own reply, so it is a user bubble in
    // the conversation rather than a separate question widget.
    const reply = await waitFor(() => {
      const node = document.querySelector("[data-question-reply]");
      expect(node).not.toBeNull();
      return node as HTMLElement;
    });
    expect(reply.getAttribute("data-message-author")).toBe("user");
    expect(document.querySelectorAll("[data-question-reply]")).toHaveLength(1);
    expect(reply.textContent).toContain("Which environment should deploy?");
    expect(reply.textContent).toContain("Explain the rollout rationale");
    expect(reply.textContent).toContain("prod");
    expect(reply.textContent).toContain("because it is safe");
    // Only submitted answers are shown; an unresolved draft never survives.
    expect(document.body.textContent).not.toContain("draft");
  });

  it("AC-020 external resolution closes the panel and adds one reply bubble", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const pending = twoFieldQuestionApproval();
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [pending],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");
    await screen.findByText("Which environment should deploy?");
    expect(fieldProgressText()).not.toBeNull();

    act(() => {
      client.emit({
        seq: 50,
        stream_id: "thread:thread-1",
        event: {
          type: "approval_resolved",
          approval: {
            ...pending,
            status: "answered",
            decision: {
              outcome: "answered",
              modified_input: null,
              answer: null,
              answers: ["prod", "because it is safe"],
            },
            resolved_at: 4,
          },
        },
      });
      client.emit({
        seq: 51,
        stream_id: "thread:thread-1",
        event: { type: "activity", activity: questionHistoryActivity() },
      });
    });

    await waitFor(() => expect(fieldProgressText()).toBeNull());
    // The answer appears once, as the reader's own reply bubble.
    const reply = await waitFor(() => {
      const node = document.querySelector("[data-question-reply]");
      expect(node).not.toBeNull();
      return node as HTMLElement;
    });
    expect(document.querySelectorAll("[data-question-reply]")).toHaveLength(1);
    expect(reply.textContent).toContain("because it is safe");
    // The panel's draft was never submitted: another client resolved it first.
    expect(dispatched(client, "approval_respond")).toHaveLength(0);
  });

  it("queue_held_and_interrupted_and_auth_alerts_render", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-queue", title: "Queued work", queue_held: true },
      {
        queued: [
          turn({
            thread_id: "thread-queue",
            turn_id: "q1",
            status: "queued",
            user_message: { text: "one", attachments: [] },
          }),
          turn({
            thread_id: "thread-queue",
            turn_id: "q2",
            status: "queued",
            user_message: { text: "two", attachments: [] },
          }),
        ],
      },
    );
    seedThread(client, {
      thread_id: "thread-stopped",
      title: "Stopped work",
      status: "interrupted",
    });
    seedThread(client, {
      thread_id: "thread-auth",
      title: "Auth work",
      status: "auth_required",
    });
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-queue",
        title: "Queued work",
        queue_held: true,
      }),
      thread({
        thread_id: "thread-stopped",
        title: "Stopped work",
        status: "interrupted",
      }),
      thread({
        thread_id: "thread-auth",
        title: "Auth work",
        status: "auth_required",
      }),
    ]);

    renderApp(client);

    await openThread("Queued work");
    expect(await screen.findByText("Queued")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Cancel" })).toHaveLength(2);
    expect(
      screen.getByRole("button", { name: "Resume queue" }),
    ).toBeInTheDocument();

    // Selecting a sidebar thread swaps the workspace to that thread.
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    await user.click(
      within(sidebar).getByRole("button", { name: "Stopped work" }),
    );
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Turn interrupted"),
    ).toBeInTheDocument();
    await user.click(
      within(sidebar).getByRole("button", { name: "Auth work" }),
    );
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Provider sign-in required"),
    ).toBeInTheDocument();
  });

  it("expands_spilled_blob_output", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const sha = "a".repeat(64);
    const tool: ToolCallProgress = {
      tool_call_id: "tool-1",
      name: "shell",
      status: "completed",
      output_preview: "long output truncated...",
      blob_sha256: sha,
    };
    const hot: TurnHotSnapshot = {
      turn_id: "turn-1",
      delta_seq: 1,
      base_seq: 0,
      text: "running command",
      reasoning: "",
      active_tools: [tool],
      approx_bytes: 100,
      overflow_blob_sha256: null,
      overflow_truncated: false,
    };
    seedThread(client, { status: "working" }, { turns: [turn()], hot });
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    await user.click(
      await screen.findByRole("button", { name: "Expand output" }),
    );
    await waitFor(() => expect(client.http.getBlob).toHaveBeenCalledWith(sha));
    expect(
      await screen.findByText("spilled blob content here"),
    ).toBeInTheDocument();
  });

  it("pair_dialog_pairs_on_web", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();

    renderApp(client);

    await user.type(await screen.findByLabelText("Pairing code"), "ABCD-EFGH");
    await user.click(screen.getByRole("button", { name: "Pair" }));

    await waitFor(() =>
      expect(client.http.pair).toHaveBeenCalledWith(
        expect.objectContaining({ pairing_code: "ABCD-EFGH" }),
      ),
    );
    const stored = Array.from({ length: localStorage.length }, (_, index) =>
      localStorage.getItem(localStorage.key(index) ?? ""),
    );
    expect(stored.some((value) => value?.includes("super-secret-token"))).toBe(
      false,
    );
  });

  it("loads projects and selected project threads without invalidating on streamed deltas", async () => {
    const client = createFakeClient();
    const projectA = project();
    const projectB: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alpha = thread({
      thread_id: "thread-alpha",
      project_id: "proj-1",
      title: "Alpha thread",
    });
    const beta = thread({
      thread_id: "thread-beta",
      project_id: "proj-2",
      title: "Beta thread",
    });
    client.http.listProjects.mockResolvedValue([projectA, projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    await waitFor(() => expect(client.http.listProjects).toHaveBeenCalled());
    await waitFor(() =>
      expect(client.http.listThreads).toHaveBeenCalledWith("proj-1"),
    );
    expect(
      await screen.findByRole("button", { name: "Alpha thread" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("button", { name: "Beta thread" }),
    ).toBeInTheDocument();
    await openThread("Alpha thread");

    const projectFetches = client.http.listProjects.mock.calls.length;
    const threadFetches = client.http.listThreads.mock.calls.length;
    act(() => {
      client.emit({
        seq: 5,
        stream_id: "thread:thread-alpha",
        event: {
          type: "text_delta",
          thread_id: "thread-alpha",
          turn_id: "turn-1",
          delta_seq: 1,
          text: "streamed delta",
        },
      });
    });
    expect(await screen.findByText("streamed delta")).toBeInTheDocument();
    expect(client.http.listProjects).toHaveBeenCalledTimes(projectFetches);
    expect(client.http.listThreads).toHaveBeenCalledTimes(threadFetches);
  });

  it("hydrates a persisted historical turn from the subscribe snapshot", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(client, {
      thread_id: "thread-history",
      title: "History",
      status: "idle",
    });
    const toolSha = "b".repeat(64);
    const overflowSha = "c".repeat(64);
    const historical = persistedTurn({
      thread_id: "thread-history",
      turn_id: "turn-history",
      user_message: { text: "what changed?", attachments: [] },
      tool_calls: [
        {
          tool_call_id: "tool-preview",
          name: "read_file",
          status: "completed",
          output_preview: "first lines of the file",
          blob_sha256: null,
        },
        {
          tool_call_id: "tool-blob",
          name: "shell",
          status: "completed",
          output_preview: "truncated tool output",
          blob_sha256: toolSha,
        },
      ],
      assistant_blob_sha256: overflowSha,
    });
    client.subscribeThread.mockResolvedValue(
      snapshotFor(seeded, {
        turns: [historical],
        committedSeq: 3,
        hot: hotSnapshot({ turn_id: "turn-history" }),
      }),
    );
    client.http.listThreads.mockResolvedValue([seeded]);

    renderApp(client);

    await openThread("History");
    expect(
      await screen.findByText(
        "Three modules were refactored with rollback support.",
      ),
    ).toBeInTheDocument();
    // Both reasoning and the work log stay folded inside the "Worked for"
    // disclosure until expanded.
    expect(
      screen.queryByText(
        "Chose the reversible design after comparing two options.",
      ),
    ).not.toBeInTheDocument();
    const historyRoot = document.querySelector(
      '[data-turn-id="turn-history"]',
    ) as HTMLElement | null;
    expect(historyRoot).not.toBeNull();
    const summary = within(historyRoot as HTMLElement).getByRole("button", {
      name: /work log|work summary|tool activity|tool calls|tools|activities/i,
    });
    await user.click(summary);
    const reasoning = screen.getByText(
      "Chose the reversible design after comparing two options.",
    );
    expect(reasoning.closest("details")).not.toBeNull();
    expect(screen.getByText("first lines of the file")).toBeInTheDocument();

    for (const button of screen
      .getAllByRole("button")
      .filter((candidate) =>
        /expand output|full output|overflow/i.test(candidate.textContent ?? ""),
      )) {
      await user.click(button);
    }
    await waitFor(() => {
      expect(client.http.getBlob).toHaveBeenCalledWith(toolSha);
      expect(client.http.getBlob).toHaveBeenCalledWith(overflowSha);
    });
  });

  it("keeps persisted assistant text across re-render and thread switches", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-a", title: "Alpha", status: "idle" },
      {
        turns: [
          persistedTurn({
            thread_id: "thread-a",
            turn_id: "turn-a",
            assistant_message: "Durable reply text survives reload.",
          }),
        ],
      },
    );
    seedThread(client, {
      thread_id: "thread-b",
      title: "Beta",
      status: "idle",
    });
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-a", title: "Alpha", status: "idle" }),
      thread({ thread_id: "thread-b", title: "Beta", status: "idle" }),
    ]);

    const mounted = renderApp(client);
    await openThread("Alpha");
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();

    mounted.unmount();
    renderApp(client);
    await openThread("Alpha");
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Beta" }));
    expect(
      screen.queryByText("Durable reply text survives reload."),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Alpha" }));
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();
  });

  it("keeps interaction mode normal across permission-mode changes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "idle" });

    renderApp(client);

    await choosePermissions(user, "Full Access");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "first message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "full_access",
      }),
    );

    // The first send opens the created conversation; return to the No Project
    // draft before submitting the second message. Plan mode is absent from the
    // combined composer, so mode changes keep interaction_mode normal.
    await screen.findByRole("heading", { name: "Auth refactor" });
    await user.click(screen.getByRole("button", { name: "New Thread" }));

    await choosePermissions(user, "Supervised");
    expect(
      screen.getByRole("button", { name: "Local Permissions" }),
    ).toHaveTextContent("Supervised");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "second message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "supervised",
      }),
    );
  });

  it("shows four permission slots with one detail block and submits the selected mode", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "idle" });

    renderApp(client);

    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    await openPermissions(user);

    expect(screen.getByText("Permissions")).toBeInTheDocument();
    // Every mode keeps its detail mounted in the shared cell, so hovering a
    // slot never changes the panel's height and cannot shift the slots out
    // from under the pointer.
    for (const name of PERMISSION_MODE_NAMES) {
      expect(permissionsPopover()).toHaveTextContent(
        PERMISSION_DESCRIPTIONS[name],
      );
    }
    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    const allButtons: HTMLElement[] = Array.from(
      document.querySelectorAll("button"),
    );
    const positions = segments.map((segment) => allButtons.indexOf(segment));
    expect(
      positions.every((position, index) =>
        index === 0 ? true : position > positions[index - 1],
      ),
    ).toBe(true);
    expectSelectedMode("Supervised");
    expectDetail("Supervised", PERMISSION_DESCRIPTIONS.Supervised);

    await user.hover(segments[1]);
    expectDetail(
      "Auto-Accept Edits",
      PERMISSION_DESCRIPTIONS["Auto-Accept Edits"],
    );
    await user.unhover(segments[1]);
    segments[2].focus();
    expect(document.activeElement).toBe(segments[2]);
    expectDetail("Auto", PERMISSION_DESCRIPTIONS.Auto);
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();

    await user.click(segments[1]);
    expect(trigger).toHaveTextContent("Auto-Accept Edits");
    expect(screen.queryByText("Permissions")).not.toBeInTheDocument();
    await openPermissions(user);
    expectSelectedMode("Auto-Accept Edits");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "mode one",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "auto_accept_edits",
        interaction_mode: "normal",
      }),
    );

    await screen.findByRole("heading", { name: "Auth refactor" });
    await user.click(screen.getByRole("button", { name: "New Thread" }));

    await choosePermissions(user, "Auto");
    expect(trigger).toHaveTextContent("Auto");
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "mode two",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        permission_mode: "auto",
        interaction_mode: "normal",
      }),
    );
  });

  it("renders a focusable disabled Auto slot for a provider without Auto", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) {
      throw new Error("fixture opencode provider missing");
    }
    opencode.capabilities.permission_modes = [
      "supervised",
      "auto_accept_edits",
      "full_access",
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, { provider: "opencode", model: "opencode-model-1" });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    const auto = segments[2];
    expect(auto).toHaveAttribute("aria-disabled", "true");
    auto.focus();
    expect(document.activeElement).toBe(auto);
    expect(screen.getByText(/does not offer Auto/i)).toBeInTheDocument();
    await user.hover(auto);
    expect(screen.getByText(/does not offer Auto/i)).toBeInTheDocument();

    await tryActivate(user, auto);
    expectSelectedMode("Supervised");
    expect(trigger).toHaveTextContent("Supervised");

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "opencode submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("renders four focusable-disabled slots for an older peer without permission_modes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const acp = descriptor.available_providers.find(
      (provider) => provider.provider_id === "acp-custom",
    );
    if (!acp) {
      throw new Error("fixture acp provider missing");
    }
    delete (acp.capabilities as unknown as Record<string, unknown>)
      .permission_modes;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, {
      provider: "acp-custom",
      model: "acp-custom-model-1",
      permission_mode: "auto",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    for (const index of [1, 2]) {
      expect(segments[index]).toHaveAttribute("aria-disabled", "true");
      segments[index].focus();
      expect(document.activeElement).toBe(segments[index]);
      expect(
        screen.getAllByText(/does not support|not supported|unavailable/i)
          .length,
      ).toBeGreaterThan(0);
      await user.hover(segments[index]);
      expect(
        screen.getAllByText(/does not support|not supported|unavailable/i)
          .length,
      ).toBeGreaterThan(0);
      await tryActivate(user, segments[index]);
      expectSelectedMode("Supervised");
    }
    expect(segments[0]).not.toHaveAttribute("aria-disabled", "true");
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "fallback submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("falls back to two supported slots with a stored-mode notice on an empty declaration", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const acp = descriptor.available_providers.find(
      (provider) => provider.provider_id === "acp-custom",
    );
    if (!acp) {
      throw new Error("fixture acp provider missing");
    }
    acp.capabilities.permission_modes = [];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, {
      provider: "acp-custom",
      model: "acp-custom-model-1",
      permission_mode: "auto",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    expect(segments[1]).toHaveAttribute("aria-disabled", "true");
    expect(segments[2]).toHaveAttribute("aria-disabled", "true");
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");
    expect(permissionsPopover().textContent).toMatch(/does not support/i);
    expect(permissionsPopover().textContent).toMatch(/Supervised/);
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "empty declaration submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("treats unknown permission modes as Supervised and keeps four aligned slots", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    codex.capabilities.permission_modes = [
      "supervised",
      "future_mode",
    ] as unknown as typeof codex.capabilities.permission_modes;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, { provider: "codex", model: "codex-model-1" });

    renderApp(client);
    await openPermissions(user);
    expect(permissionSegments()).toHaveLength(4);
    expectSelectedMode("Supervised");
    expect(
      screen.queryByRole("button", { name: /future_mode/i }),
    ).not.toBeInTheDocument();

    // A declaration with no recognized mode still keeps Supervised + Full
    // access as the usable pair and preserves every slot.
    codex.capabilities.permission_modes = [
      "future_mode",
    ] as unknown as typeof codex.capabilities.permission_modes;
    client.store.setHostDescriptor(client.hostId, { ...descriptor });
    await user.keyboard("{Escape}");
    await openPermissions(user);
    expect(permissionSegments()).toHaveLength(4);
    expectSelectedMode("Supervised");
    expect(permissionSegments()[3]).not.toHaveAttribute(
      "aria-disabled",
      "true",
    );
    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "unknown mode submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("initializes a stored supported mode and submits a persisted plan thread as normal", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, {
      status: "idle",
      permission_mode: "auto_accept_edits",
      interaction_mode: "plan",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Auto-Accept Edits");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);
    await openPermissions(user);
    expect(permissionsPopover().textContent).not.toMatch(/does not support/i);
    expectSelectedMode("Auto-Accept Edits");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "plan with auto edits",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "auto_accept_edits",
      }),
    );
  });

  it("defaults follow-up behavior to queue", () => {
    const client = createFakeClient();
    expect(client.store.getState().followUpBehavior).toBe("queue");
  });

  it("removed follow-up toggle leaves running submissions queued", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    // No Queue/Steer toggle remains; the send slot is the stop control.
    expect(
      screen.queryByRole("button", { name: /^(queue|steer)$/i }),
    ).toBeNull();
    expect(screen.getByRole("button", { name: "Stop" })).toBeVisible();

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "queue this follow up");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );
  });

  it("falls back to queue_after_active when active steering is unsupported", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture provider missing");
    }
    codex.capabilities.supports_active_steering = false;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(
      client,
      { status: "working", provider: "codex" },
      { turns: [turn({ provider: "codex" })] },
    );
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "fallback submission");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );
  });

  it("exposes plain cancel and stop-and-hold-queue cancel", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(1),
    );
    expect(dispatched(client, "turn_cancel")[0]).toEqual(
      expect.objectContaining({ hold_queue: false }),
    );

    await user.click(
      screen.getByRole("button", { name: /stop\s*&\s*hold queue/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(2),
    );
    expect(dispatched(client, "turn_cancel")[1]).toEqual(
      expect.objectContaining({ hold_queue: true }),
    );
  });

  it("reconnects after pairing without persisting a token", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();

    renderApp(client);

    await user.type(await screen.findByLabelText("Pairing code"), "ABCD-EFGH");
    await user.click(screen.getByRole("button", { name: "Pair" }));
    await waitFor(() => expect(client.reconnect).toHaveBeenCalledTimes(1));

    const stored = Array.from({ length: localStorage.length }, (_, index) =>
      localStorage.getItem(localStorage.key(index) ?? ""),
    );
    expect(stored.some((value) => value?.includes("super-secret-token"))).toBe(
      false,
    );
  });

  it("result DTO methods return bare payloads without a receipt envelope", async () => {
    const client = createFakeClient();
    for (const method of RESULT_DTO_METHODS) {
      const result = await (
        client.submit as (command: AnyRecord) => Promise<AnyRecord>
      )({ method, command_id: "cmd-contract" });
      expect(Object.keys(result).length).toBeGreaterThan(0);
      expect(result).not.toHaveProperty("data");
      expect(result).not.toHaveProperty("error");
    }
  });

  it("workspace badges reflect a clean without a manual reload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.http.listWorkspaces.mockImplementation(async () => {
      const state = client.store.getState().hosts[client.hostId];
      return state?.workspacesByProject["proj-1"] ?? [workspaceFixture()];
    });
    seedThread(client);

    renderApp(client);
    await openThread("Auth refactor");
    await user.click(await screen.findByRole("button", { name: /review/i }));
    const before = client.http.listWorkspaces.mock.calls.length;
    await user.click(await screen.findByRole("button", { name: /^clean$/i }));

    expect(dispatched(client, "workspace_clean")).toEqual([
      expect.objectContaining({ force: false }),
    ]);
    await waitFor(() =>
      expect(screen.getAllByText(/cleaned/i).length).toBeGreaterThan(0),
    );
    await waitFor(() =>
      expect(client.http.listWorkspaces.mock.calls.length).toBeGreaterThan(
        before,
      ),
    );
  });

  it("creating a worktree thread refreshes its branch badge without a reload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const createdWorkspace = workspaceFixture({
      workspace_id: "ws-1",
      branch_name: "braid/fresh-thread",
      kind: "worktree",
      status: "active",
    });
    // Empty projection on first load; after thread creation the host already
    // owns the new worktree row. Keyed on call count, so no timer is involved.
    client.http.listWorkspaces.mockImplementation(async () =>
      client.http.listWorkspaces.mock.calls.length === 1
        ? []
        : [createdWorkspace],
    );
    const populated = thread({
      thread_id: "thread-populated",
      title: "Populated work",
    });
    seedThread(client, populated, {
      turns: [persistedTurn({ thread_id: "thread-populated" })],
    });
    client.http.listThreads.mockResolvedValue([populated]);

    renderApp(client);

    await waitFor(() => expect(client.http.listWorkspaces).toHaveBeenCalled());
    const beforeCalls = client.http.listWorkspaces.mock.calls.length;
    await clickProjectNewThread(user, "braid");

    expect(dispatched(client, "thread_create")).toEqual([
      expect.objectContaining({ workspace_mode: "auto" }),
    ]);

    // The project's workspace projection must refetch after creation, with no
    // manual page reload; a populated thread detail hides the context bar.
    await waitFor(() =>
      expect(client.http.listWorkspaces.mock.calls.length).toBeGreaterThan(
        beforeCalls,
      ),
    );
    await openThread("Populated work");
    expect(screen.queryByLabelText("Branch")).not.toBeInTheDocument();
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    expect(
      within(sidebar).queryByText("braid/fresh-thread"),
    ).not.toBeInTheDocument();
  });

  it("uploaded attachments appear immediately without refetching threads", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const capabilities = hostDescriptor();
    capabilities.capabilities.supports_attachments = true;
    capabilities.capabilities.max_attachment_bytes = 1_000_000;
    client.store.setHostDescriptor(client.hostId, capabilities);
    seedThread(
      client,
      { title: "Attachments" },
      {
        turns: [
          turn({
            status: "completed",
            user_message: { text: "look at this", attachments: ["att-1"] },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Attachments" }),
    ]);

    renderApp(client);
    await openThread("Attachments");
    expect(await screen.findByText("look at this")).toBeInTheDocument();
    const before = client.http.listThreads.mock.calls.length;

    await user.upload(
      screen.getByLabelText("Attach file to message"),
      new File(["body"], "notes.txt", { type: "text/plain" }),
    );
    expect(client.http.uploadAttachment).toHaveBeenCalledWith(
      "thread-1",
      expect.any(File),
    );
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    await waitFor(() =>
      expect(
        within(timeline).getByRole("button", { name: /preview/i }),
      ).toBeInTheDocument(),
    );
    expect(screen.getByText(/files in context/i)).toBeInTheDocument();
    expect(screen.queryByText(/Enter to send/i)).not.toBeInTheDocument();
    expect(client.http.listThreads).toHaveBeenCalledTimes(before);
  });

  it("checkpoint_created enables that turn's timeline checkpoint restore", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Checkpoints" },
      {
        turns: [turn({ status: "completed", checkpoint_id: null })],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Checkpoints" }),
    ]);

    renderApp(client);
    await openThread("Checkpoints");
    expect(await screen.findByText("hello")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Restore checkpoint" }),
    ).not.toBeInTheDocument();

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "checkpoint_created",
          checkpoint: {
            checkpoint_id: "cp-20",
            thread_id: "thread-1",
            turn_id: "turn-1",
            kind: "turn",
            created_at: 20,
            skipped_files: [],
          },
        },
      });
    });

    expect(
      await screen.findByRole("button", { name: "Restore checkpoint" }),
    ).toBeInTheDocument();
  });

  it("timeline shows warning activities and never repeats queued turns", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Timeline" },
      {
        turns: [
          turn({
            status: "completed",
            user_message: { text: "kept turn", attachments: [] },
          }),
        ],
        queued: [
          turn({
            turn_id: "q-only",
            status: "queued",
            user_message: { text: "queued only", attachments: [] },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread({ title: "Timeline" })]);

    renderApp(client);
    await openThread("Timeline");
    expect(await screen.findByText("kept turn")).toBeInTheDocument();
    expect(screen.queryByText("queued only")).not.toBeInTheDocument();

    const activities: Activity[] = [
      {
        activity_id: "act-skip",
        thread_id: "thread-1",
        turn_id: "turn-1",
        kind: "checkpoint_skipped_files_warning",
        summary: "Skipped files were not captured",
        payload: {},
        created_at: 2,
      },
      {
        activity_id: "act-system",
        thread_id: "thread-1",
        turn_id: "turn-1",
        kind: "system",
        summary: "Checkpoint restored",
        payload: {},
        created_at: 3,
      },
    ];
    for (const [index, activity] of activities.entries()) {
      act(() => {
        client.emit({
          seq: 30 + index,
          stream_id: "thread:thread-1",
          event: { type: "activity", activity },
        });
      });
    }

    expect(
      await screen.findByText("Skipped files were not captured"),
    ).toBeInTheDocument();
    expect(screen.getByText("Checkpoint restored")).toBeInTheDocument();
    expect(screen.queryByText("queued only")).not.toBeInTheDocument();
  });

  it("keeps no follow-up mode toggle across remount", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });

    const mounted = renderApp(client);
    await openThread("Auth refactor");
    expect(await screen.findByRole("button", { name: "Stop" })).toBeVisible();
    expect(
      screen.queryByRole("button", { name: /^(queue|steer)$/i }),
    ).toBeNull();

    mounted.unmount();
    renderApp(client);
    await openThread("Auth refactor");
    expect(await screen.findByRole("button", { name: "Stop" })).toBeVisible();
    expect(
      screen.queryByRole("button", { name: /^(queue|steer)$/i }),
    ).toBeNull();
  });

  it("untitled threads show New thread and the workspace fills its height", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { title: "" });
    client.http.listThreads.mockResolvedValue([thread({ title: "" })]);

    renderApp(client);
    const row = document.querySelector('[data-thread-id="thread-1"]');
    if (!(row instanceof HTMLElement)) {
      throw new Error("thread row missing");
    }
    await user.click(within(row).getByRole("button", { name: "New thread" }));
    await screen.findByRole("heading", { name: "New thread" });
    expect((await screen.findAllByText("New thread")).length).toBeGreaterThan(
      1,
    );
    expect(
      screen.getByRole("region", { name: /thread workspace/i }),
    ).toHaveClass("h-full");
  });

  it("thread creation failures render a dismissible alert", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.listProjects.mockResolvedValue([project()]);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.failMethod = "thread_create";
    client.failMessage = "host refused thread creation";

    renderApp(client);
    await clickProjectNewThread(user, "braid");

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/host refused thread creation/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("rejected thread creation renders the host's reason", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.listProjects.mockResolvedValue([project()]);
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);
    client.submit.mockResolvedValueOnce({
      command_id: "cmd-rejected",
      status: "rejected",
      data: null,
      error: {
        code: "git_unavailable",
        message: "project root is not a Git repository",
        detail: null,
      },
    });
    await clickProjectNewThread(user, "braid");

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/not a git repository/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("non-Git draft disables the isolated worktree action", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: false,
    });

    renderApp(client);
    await screen.findByText("Hey, what should we build today?");
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    const worktree = await screen.findByRole("menuitem", {
      name: /isolated worktree/i,
    });
    await waitFor(() =>
      expect(worktree).toHaveAttribute("aria-disabled", "true"),
    );
    expect(worktree).toHaveTextContent(/requires git/i);
    await user.click(worktree);
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("thread command failures render a dismissible alert", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "working" }, { turns: [turn()] });
    client.failMethod = "message_submit";
    client.failMessage = "host rejected the follow-up";

    renderApp(client);
    const composer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for actions",
    );
    await user.type(composer, "this will fail");
    fireEvent.keyDown(composer, { key: "Enter" });

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/host rejected the follow-up/i);
    await user.click(within(alert).getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });
});
