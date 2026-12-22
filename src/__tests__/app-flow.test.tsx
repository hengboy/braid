import type { Project, PullRequestRecord } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  hostDescriptor,
  openExistingFolderView,
  openSourcesModal,
  openThread,
  persistedTurn,
  project,
  renderApp,
  seedThread,
  startNoProjectDraft,
  thread,
  turn,
  useFolderView,
  workspaceFixture,
} from "./support/app-flow-harness";

describe("Braid workbench app flow — part 1", () => {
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
    expect(within(header).getByText("Braid")).toBeInTheDocument();
    expect(
      within(header).getByRole("button", { name: "Collapse sidebar" }),
    ).toBeInTheDocument();
    expect(
      within(sidebar).getByRole("button", { name: "Search threads" }),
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
    // The in-flight row stays under its own project group in the same
    // newest-creation order as every other project conversation.
    expect([...cards].map((card) => card.getAttribute("aria-label"))).toEqual([
      "Alpha one",
      "Alpha two",
      "Beta one",
    ]);
    expect(cards[0]).toHaveAttribute("data-project-id", "proj-1");
    expect(cards[1]).toHaveAttribute("data-project-id", "proj-1");
    expect(cards[2]).toHaveAttribute("data-project-id", "proj-2");
    expect(cards[1]?.closest('[data-inbox-section="working"]')).toBeNull();
    expect(
      within(sidebar).queryByRole("region", { name: "Working" }),
    ).toBeNull();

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
    // The approved card shows the branch and agent line but never the old
    // workspace status, queue-held, pull-request or refresh decorations.
    expect(card).toHaveTextContent("braid/decorated");
    expect(card).toHaveTextContent("now");
    expect(
      within(card!).getByRole("button", { name: "Copy branch name" }),
    ).toBeInTheDocument();
    expect(card!.querySelector("[data-agent-logo]")).not.toBeNull();
    expect(card?.textContent).not.toMatch(
      /working|queue held|queued|cleaned|#7|refresh/i,
    );
  });

  it("renders conversations newest-created first and selects the newest by default", async () => {
    const oldest = thread({
      thread_id: "018f0b6e-1c00-7000-8000-000000000001",
      title: "Oldest",
      updated_at: 100,
    });
    const middle = thread({
      thread_id: "018f0b6e-1c01-7000-8000-000000000002",
      title: "Middle",
      updated_at: 200,
    });
    const newest = thread({
      thread_id: "018f0b6e-1c02-7000-8000-000000000003",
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
    // A conversation that already has history never takes focus on open.
    expect(screen.getByRole("textbox", { name: "Message" })).not.toHaveFocus();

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

    // The control asks for a project before composing; No Project is the
    // scratch draft it used to open directly.
    await user.click(newThread);
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    await user.click(
      within(picker).getByRole("option", { name: /no project/i }),
    );
    expect(
      screen.getByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus();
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
});
