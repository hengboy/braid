import type {
  AgentTeamWorkerSummary,
  EventEnvelope,
  HostDescriptor,
  Project,
  Thread,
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
import { useEffect, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import type {
  AnyRecord,
  AppClient,
  FakeClient,
  SubmitImplementation,
} from "./support/app-flow-harness";
import {
  asRecord,
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  hostDescriptor,
  noProjectProject,
  openExistingFolderView,
  openSourcesModal,
  openThread,
  persistedTurn,
  project,
  renderApp,
  seedThread,
  thread,
  turn,
  useFolderView,
  workspaceFixture,
} from "./support/app-flow-harness";

describe("REQ-007 stable directory, sidebar and workspace reset boundaries", () => {
  type AppManager = NonNullable<Parameters<typeof App>[0]["manager"]>;
  type SwitchManager = {
    hosts: () => AnyRecord[];
    totalPendingApprovals: () => number;
    onUpdate: (listener: () => void) => () => void;
    activeHostId: () => string;
    selectHost: (hostId: string) => void;
    pendingApprovals: () => unknown[];
    pendingActionApprovals: () => unknown[];
    authRequiredThreads: () => unknown[];
  };
  type SwitchHarness = {
    clients: Record<string, FakeClient>;
    manager: SwitchManager;
    select: (hostId: string) => void;
  };

  function remoteFsDescriptor(hostId: string): HostDescriptor {
    return {
      ...hostDescriptor(),
      host_id: hostId,
      display_name: hostId,
      kind: "remote_headless",
      capabilities: {
        ...hostDescriptor().capabilities,
        supports_remote_fs: true,
      },
    };
  }

  function fsListing(path?: string) {
    if (!path) {
      return {
        current_path: "",
        parent_path: null,
        roots: ["/a"],
        entries: [{ name: "/a", path: "/a", kind: "directory" }],
      };
    }
    return {
      current_path: path,
      parent_path: null,
      roots: ["/a"],
      entries: [{ name: "src", path: `${path}/src`, kind: "directory" }],
    };
  }

  function createSwitchHarness(
    clients: Record<string, FakeClient>,
  ): SwitchHarness {
    const listeners = new Set<() => void>();
    let active = Object.keys(clients)[0];
    const manager: SwitchManager = {
      hosts: () =>
        Object.keys(clients).map((hostId) => ({
          hostId,
          displayName: hostId,
          kind: "remote_headless",
          status: "connected",
          pendingApprovals: 0,
          enabled: true,
        })),
      totalPendingApprovals: () => 0,
      onUpdate: (listener: () => void) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      activeHostId: () => active,
      selectHost: (hostId: string) => {
        active = hostId;
        for (const listener of listeners) listener();
      },
      pendingApprovals: () => [],
      pendingActionApprovals: () => [],
      authRequiredThreads: () => [],
    };
    return {
      clients,
      manager,
      select: (hostId: string) => act(() => manager.selectHost(hostId)),
    };
  }

  function renderSwitching(h: SwitchHarness) {
    function HostAwareApp() {
      const [hostId, setHostId] = useState(() =>
        String(h.manager.activeHostId()),
      );
      useEffect(
        () =>
          h.manager.onUpdate(() => {
            setHostId(String(h.manager.activeHostId()));
          }),
        [h.manager],
      );
      return (
        <AppProviders>
          <App
            client={h.clients[hostId] as unknown as AppClient}
            manager={h.manager as unknown as AppManager}
          />
        </AppProviders>
      );
    }
    return render(<HostAwareApp />);
  }

  it("ac015_streaming_delta_keeps_remote_browser_in_subdir_without_refetch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      remoteFsDescriptor(client.hostId),
    );
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-alpha",
        title: "Alpha thread",
        status: "working",
      }),
    ]);
    const listFs = vi.fn(async (path?: string) => fsListing(path));
    Object.assign(client.http, { listFs });
    renderApp(client);

    await openThread("Alpha thread");
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: /add project/i }),
    );
    const addDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(addDialog).getByRole("option", { name: "Local folder" }),
    );
    await user.click(await screen.findByRole("button", { name: "Browse" }));
    const browser = await screen.findByRole("region", {
      name: /remote directories/i,
    });
    await user.click(within(browser).getByRole("button", { name: "/a" }));
    expect(await within(browser).findByRole("status")).toHaveTextContent("/a");
    const before = listFs.mock.calls.length;

    act(() => {
      client.emit({
        seq: 7,
        stream_id: "thread:thread-alpha",
        event: {
          type: "text_delta",
          thread_id: "thread-alpha",
          turn_id: "turn-1",
          delta_seq: 1,
          text: "live delta",
        },
      });
    });

    expect(await screen.findByText("live delta")).toBeInTheDocument();
    expect(within(browser).getByRole("status")).toHaveTextContent("/a");
    expect(listFs).toHaveBeenCalledTimes(before);
  });

  it("ac015_project_creation_failure_shows_the_backend_error_verbatim", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const backendError = "root path is outside allowed roots: /nope";
    client.http.createProject.mockRejectedValueOnce(new Error(backendError));
    renderApp(client);

    const dialog = await openSourcesModal(
      user,
      await screen.findByRole("button", { name: /add project/i }),
    );
    await openExistingFolderView(user, dialog);
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/nope",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create project" }),
    );

    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      backendError,
    );
  });

  it("ac015_same_host_thread_switch_resets_title_and_stop_but_keeps_sidebar_inputs", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-a", title: "Alpha", status: "working" },
      { turns: [turn({ thread_id: "thread-a", turn_id: "turn-a" })] },
    );
    seedThread(client, {
      thread_id: "thread-b",
      title: "Beta",
      status: "idle",
    });
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-a", title: "Alpha", status: "working" }),
      thread({ thread_id: "thread-b", title: "Beta", status: "idle" }),
    ]);
    renderApp(client);

    await openThread("Alpha");
    fireEvent.click(await screen.findByRole("button", { name: "Stop" }));
    expect(
      screen.getByRole("button", { name: /stop\s*&\s*hold queue/i }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Rename thread" }));
    expect(screen.getByLabelText("Thread title")).toHaveValue("Alpha");
    const draftDialog = await openSourcesModal(
      user,
      await screen.findByRole("button", { name: /add project/i }),
    );
    await openExistingFolderView(user, draftDialog);
    fireEvent.change(
      within(draftDialog).getByRole("textbox", { name: "Directory path" }),
      {
        target: { value: "/kept/path" },
      },
    );
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );

    await user.click(screen.getByRole("button", { name: "Beta" }));
    expect(screen.queryByLabelText("Thread title")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /stop\s*&\s*hold queue/i }),
    ).not.toBeInTheDocument();
    const reopenedDialog = await openSourcesModal(
      user,
      await screen.findByRole("button", { name: /add project/i }),
    );
    await openExistingFolderView(user, reopenedDialog);
    expect(
      within(reopenedDialog).getByRole("textbox", { name: "Directory path" }),
    ).toHaveValue("/kept/path");
    await user.keyboard("{Escape}");

    await user.click(screen.getByRole("button", { name: "Alpha" }));
    expect(screen.getByRole("button", { name: "Stop" })).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /stop\s*&\s*hold queue/i }),
    ).not.toBeInTheDocument();
  });

  it("ac015_host_switch_keeps_app_and_registration_dialog_mounted", async () => {
    const clientA = createFakeClient();
    clientA.hostId = "host-a";
    clientA.store.setHostDescriptor("host-a", remoteFsDescriptor("host-a"));
    clientA.http.listProjects.mockResolvedValue([project()]);
    clientA.http.listThreads.mockResolvedValue([]);
    Object.assign(clientA.http, {
      listFs: vi.fn(async (path?: string) => fsListing(path)),
    });
    const clientB = createFakeClient();
    clientB.hostId = "host-b";
    clientB.store.setHostDescriptor("host-b", remoteFsDescriptor("host-b"));
    clientB.http.listProjects.mockResolvedValue([project()]);
    clientB.http.listThreads.mockResolvedValue([]);
    Object.assign(clientB.http, {
      listFs: vi.fn(async (path?: string) => fsListing(path)),
    });
    const h = createSwitchHarness({ "host-a": clientA, "host-b": clientB });
    renderSwitching(h);

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
      hidden: true,
    });
    await within(sidebar).findByRole("button", {
      name: /add project/i,
      hidden: true,
    });
    fireEvent.click(
      await within(sidebar).findByRole("button", {
        name: /add project/i,
        hidden: true,
      }),
    );
    const projectDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    fireEvent.click(
      within(projectDialog).getByRole("option", { name: "Local folder" }),
    );
    fireEvent.change(
      within(projectDialog).getByRole("textbox", { name: "Directory path" }),
      {
        target: { value: "/draft/path" },
      },
    );
    fireEvent.click(
      within(projectDialog).getByRole("button", { name: "Browse" }),
    );
    const browser = await screen.findByRole("region", {
      name: /remote directories/i,
      hidden: true,
    });
    fireEvent.click(
      within(browser).getByRole("button", { name: "/a", hidden: true }),
    );
    expect(
      within(browser).getByRole("status", { hidden: true }),
    ).toHaveTextContent("/a");

    h.select("host-b");

    const currentDialog = screen.getByRole("dialog", { name: "Settings" });
    fireEvent.click(
      within(currentDialog).getByRole("button", { name: "Devices" }),
    );
    expect(
      within(currentDialog).getByRole("heading", { name: "Devices" }),
    ).toBeInTheDocument();
    const currentSidebar = await screen.findByRole("complementary", {
      name: /projects/i,
      hidden: true,
    });
    await within(currentSidebar).findByRole("button", {
      name: /add project/i,
      hidden: true,
    });
    expect(
      screen.getByRole("region", {
        name: /remote directories/i,
        hidden: true,
      }),
    ).toBeInTheDocument();
    const reopened = screen.getByRole("dialog", {
      name: "Add project",
      hidden: true,
    });
    expect(
      within(reopened).getByRole("textbox", {
        name: "Directory path",
        hidden: true,
      }),
    ).toHaveValue("/draft/path");
  });

  it("ac015_host_switch_resets_title_and_stop_but_keeps_app_mounted", async () => {
    const makeClient = (hostId: string, title: string): FakeClient => {
      const client = createFakeClient();
      client.hostId = hostId;
      client.store.setHostDescriptor(hostId, hostDescriptor());
      client.http.listProjects.mockResolvedValue([project()]);
      client.http.listThreads.mockResolvedValue([
        thread({ thread_id: `thread-${hostId}`, title, status: "working" }),
      ]);
      seedThread(
        client,
        { thread_id: `thread-${hostId}`, title, status: "working" },
        {
          turns: [
            turn({
              thread_id: `thread-${hostId}`,
              turn_id: `turn-${hostId}`,
            }),
          ],
        },
      );
      return client;
    };
    const h = createSwitchHarness({
      "host-a": makeClient("host-a", "Alpha"),
      "host-b": makeClient("host-b", "Beta"),
    });
    renderSwitching(h);

    await openThread("Alpha");
    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    fireEvent.click(screen.getByRole("button", { name: "Stop", hidden: true }));
    expect(
      screen.getByRole("button", {
        name: /stop\s*&\s*hold queue/i,
        hidden: true,
      }),
    ).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: "Rename thread", hidden: true }),
    );
    expect(screen.getByLabelText("Thread title")).toHaveValue("Alpha");

    h.select("host-b");

    const currentDialog = screen.getByRole("dialog");
    fireEvent.click(
      within(currentDialog).getByRole("button", { name: "Devices" }),
    );
    expect(
      within(currentDialog).getByRole("heading", { name: "Devices" }),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Thread title")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: /stop\s*&\s*hold queue/i,
        hidden: true,
      }),
    ).not.toBeInTheDocument();

    h.select("host-a");
    fireEvent.click(
      await screen.findByRole("button", { name: "Alpha", hidden: true }),
    );
    expect(
      screen.getByRole("button", { name: "Stop", hidden: true }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: /stop\s*&\s*hold queue/i,
        hidden: true,
      }),
    ).not.toBeInTheDocument();
  });
});

describe("thread row lifecycle actions", () => {
  function lifecycleClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-1", title: "Auth refactor", updated_at: 30 }),
      thread({
        thread_id: "thread-2",
        title: "Fallback thread",
        updated_at: 20,
      }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client, {
      thread_id: "thread-1",
      title: "Auth refactor",
      updated_at: 30,
    });
    seedThread(client, {
      thread_id: "thread-2",
      title: "Fallback thread",
      updated_at: 20,
    });
    return client;
  }

  function threadCard(title: string): HTMLElement {
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    const card = within(sidebar).getByText(title).closest("[data-thread-card]");
    expect(card, `${title} sidebar row`).not.toBeNull();
    return card as HTMLElement;
  }

  async function rowControls(
    user: ReturnType<typeof userEvent.setup>,
    card: HTMLElement,
    title: string,
  ): Promise<{ archive: HTMLElement; actions: HTMLElement }> {
    await user.hover(card);
    const titleButton = within(card).queryByRole("button", { name: title });
    if (titleButton) {
      titleButton.focus();
    }
    const archive =
      within(card).queryByRole("button", { name: "Archive thread" }) ??
      screen.queryByRole("button", { name: "Archive thread" });
    const actions =
      within(card).queryByRole("button", { name: "Thread actions" }) ??
      screen.queryByRole("button", { name: "Thread actions" });
    expect(archive, "Archive thread control on the hovered row").not.toBeNull();
    expect(actions, "Thread actions control on the hovered row").not.toBeNull();
    expect(archive?.parentElement).toBe(actions?.parentElement);
    expect(archive?.querySelector("button")).toBeNull();
    return { archive: archive as HTMLElement, actions: actions as HTMLElement };
  }

  function menuEntry(name: string): HTMLElement | null {
    return (
      screen.queryByRole("menuitem", { name }) ??
      screen.queryByRole("option", { name }) ??
      screen.queryByRole("button", { name }) ??
      screen.queryByText(name)
    );
  }

  async function chooseEntry(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ): Promise<void> {
    const entry = menuEntry(name);
    expect(entry, `${name} menu entry`).not.toBeNull();
    await user.click(entry as HTMLElement);
  }

  async function openActions(
    user: ReturnType<typeof userEvent.setup>,
    card: HTMLElement,
    title: string,
  ): Promise<void> {
    const { actions } = await rowControls(user, card, title);
    await user.click(actions);
  }

  function inlineTitle(): HTMLElement | null {
    return (
      screen.queryByRole("textbox", { name: "Thread title" }) ??
      screen.queryByLabelText("Thread title")
    );
  }

  it("hovered thread rows reveal archive and actions controls, and archive handles rejection", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
    renderApp(client);
    const sidebar = screen.getByRole("complementary", { name: /projects/i });

    const { archive } = await rowControls(
      user,
      threadCard("Auth refactor"),
      "Auth refactor",
    );
    await user.click(archive);
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toEqual([
        expect.objectContaining({
          method: "thread_archive",
          thread_id: "thread-1",
        }),
      ]),
    );

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_updated",
          thread: {
            ...thread({ thread_id: "thread-1", title: "Auth refactor" }),
            archived_at: 20,
          },
        } as unknown as EventEnvelope["event"],
      });
    });
    const scroller = within(sidebar).getByTestId("thread-list-scroll");
    const archivedSection = () =>
      within(sidebar).getByRole("region", { name: "Archived" });
    await user.click(
      within(archivedSection()).getByRole("button", { name: /^Archived\b/ }),
    );
    await waitFor(() => {
      expect(
        within(scroller).queryByText("Auth refactor"),
      ).not.toBeInTheDocument();
      expect(
        within(archivedSection()).getByText("Auth refactor"),
      ).toBeInTheDocument();
    });

    const rejectedRow = threadCard("Fallback thread");
    const rejected = await rowControls(user, rejectedRow, "Fallback thread");
    client.failMethod = "thread_archive";
    client.failMessage = "invalid_state: active work";
    await user.click(rejected.archive);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /invalid_state/i,
    );
    expect(within(sidebar).getByText("Fallback thread")).toBeInTheDocument();
  });

  it("thread actions rename submits inline, cancels on Escape and refuses blank titles", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
    renderApp(client);
    const sidebar = screen.getByRole("complementary", { name: /projects/i });

    await openActions(user, threadCard("Auth refactor"), "Auth refactor");
    await chooseEntry(user, "Rename");
    const textbox = inlineTitle();
    expect(textbox, "inline Thread title textbox").not.toBeNull();
    expect(textbox).toHaveValue("Auth refactor");
    await user.clear(textbox as HTMLElement);
    await user.type(textbox as HTMLElement, "Renamed title{Enter}");

    await waitFor(() =>
      expect(dispatched(client, "thread_rename")).toEqual([
        expect.objectContaining({
          method: "thread_rename",
          thread_id: "thread-1",
          title: "Renamed title",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_renamed",
          thread: {
            ...thread({ thread_id: "thread-1", title: "Renamed title" }),
          },
        } as unknown as EventEnvelope["event"],
      });
    });
    expect(
      await within(sidebar).findByText("Renamed title"),
    ).toBeInTheDocument();
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(workspace).getByText("Renamed title")).toBeInTheDocument();

    const renamedCard = threadCard("Renamed title");
    await openActions(user, renamedCard, "Renamed title");
    await chooseEntry(user, "Rename");
    const cancelled = inlineTitle();
    expect(cancelled, "inline Thread title textbox").not.toBeNull();
    await user.clear(cancelled as HTMLElement);
    await user.type(cancelled as HTMLElement, "Discarded{Escape}");
    expect(dispatched(client, "thread_rename")).toHaveLength(1);
    expect(within(sidebar).getByText("Renamed title")).toBeInTheDocument();

    await openActions(user, threadCard("Renamed title"), "Renamed title");
    await chooseEntry(user, "Rename");
    const blank = inlineTitle();
    expect(blank, "inline Thread title textbox").not.toBeNull();
    await user.clear(blank as HTMLElement);
    await user.type(blank as HTMLElement, "   {Enter}");
    expect(dispatched(client, "thread_rename")).toHaveLength(1);
  });

  it("thread actions copy submenu copies exact values and reports clipboard failures", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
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
      renderApp(client);
      const row = threadCard("Auth refactor");

      async function copyEntry(label: string): Promise<void> {
        if (!menuEntry(label)) {
          await openActions(user, row, "Auth refactor");
          await chooseEntry(user, "Copy");
        }
        await chooseEntry(user, label);
      }

      await copyEntry("Thread name");
      expect(writeText).toHaveBeenCalledWith("Auth refactor");
      await copyEntry("Thread ID");
      expect(writeText).toHaveBeenCalledWith("thread-1");
      await copyEntry("Project name");
      expect(writeText).toHaveBeenCalledWith("braid");
      await copyEntry("Project path");
      expect(writeText).toHaveBeenCalledWith("/work/braid");

      writeText.mockRejectedValueOnce(new Error("clipboard denied"));
      await copyEntry("Thread name");
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toMatch(/clipboard|copy|failed|could not/i);
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("thread actions delete requires confirmation and falls back to another thread", async () => {
    const user = userEvent.setup();
    const client = lifecycleClient();
    renderApp(client);
    const sidebar = screen.getByRole("complementary", { name: /projects/i });

    await openActions(user, threadCard("Auth refactor"), "Auth refactor");
    await chooseEntry(user, "Delete");
    const dialog = await screen.findByRole("dialog", { name: "Delete thread" });
    const confirm =
      within(dialog).queryByRole("button", { name: /^delete thread$/i }) ??
      within(dialog).queryByRole("button", { name: /^delete$/i }) ??
      within(dialog).queryByRole("button", { name: /^confirm/i }) ??
      within(dialog).queryByRole("button", { name: /^remove/i });
    expect(confirm, "confirmed Delete thread action").not.toBeNull();
    await user.click(confirm as HTMLElement);

    await waitFor(() =>
      expect(dispatched(client, "thread_delete")).toEqual([
        expect.objectContaining({
          method: "thread_delete",
          thread_id: "thread-1",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 22,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_deleted",
          thread_id: "thread-1",
        } as unknown as EventEnvelope["event"],
      });
    });
    await waitFor(() =>
      expect(
        within(sidebar).queryByText("Auth refactor"),
      ).not.toBeInTheDocument(),
    );
    await openThread("Fallback thread");
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(within(workspace).getByText("Fallback thread")).toBeInTheDocument();

    await openActions(user, threadCard("Fallback thread"), "Fallback thread");
    await chooseEntry(user, "Delete");
    const secondDialog = await screen.findByRole("dialog", {
      name: "Delete thread",
    });
    await user.click(
      within(secondDialog).getByRole("button", { name: /cancel/i }),
    );
    expect(dispatched(client, "thread_delete")).toHaveLength(1);
    expect(within(sidebar).getByText("Fallback thread")).toBeInTheDocument();
  });

  function viewedThreadClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-1", title: "Auth refactor", updated_at: 30 }),
      thread({
        thread_id: "thread-2",
        title: "Fallback thread",
        updated_at: 20,
      }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(
      client,
      { thread_id: "thread-1", title: "Auth refactor", updated_at: 30 },
      {
        turns: [persistedTurn({ thread_id: "thread-1", turn_id: "turn-1" })],
      },
    );
    seedThread(
      client,
      { thread_id: "thread-2", title: "Fallback thread", updated_at: 20 },
      {
        turns: [persistedTurn({ thread_id: "thread-2", turn_id: "turn-2" })],
      },
    );
    return client;
  }

  it("returns to the project New Thread draft when the viewed thread is archived", async () => {
    const user = userEvent.setup();
    const client = viewedThreadClient();
    renderApp(client);
    await openThread("Auth refactor");
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    const controls = await rowControls(
      user,
      threadCard("Auth refactor"),
      "Auth refactor",
    );
    await user.click(controls.archive);
    await waitFor(() =>
      expect(dispatched(client, "thread_archive")).toEqual([
        expect.objectContaining({
          method: "thread_archive",
          thread_id: "thread-1",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 23,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_updated",
          thread: {
            ...thread({
              thread_id: "thread-1",
              title: "Auth refactor",
              updated_at: 30,
            }),
            archived_at: 23,
          },
        } as unknown as EventEnvelope["event"],
      });
    });
    await waitFor(() =>
      expect(
        within(workspace).getByText("What should we build in braid?"),
      ).toBeInTheDocument(),
    );
    expect(
      within(workspace).queryByRole("heading", { name: "Auth refactor" }),
    ).toBeNull();
    expect(
      within(workspace).queryByRole("heading", { name: "Fallback thread" }),
    ).toBeNull();
  });

  it("returns to the project New Thread draft when the viewed thread is deleted", async () => {
    const user = userEvent.setup();
    const client = viewedThreadClient();
    renderApp(client);
    await openThread("Auth refactor");
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    await openActions(user, threadCard("Auth refactor"), "Auth refactor");
    await chooseEntry(user, "Delete");
    const dialog = await screen.findByRole("dialog", { name: "Delete thread" });
    await user.click(
      within(dialog).getByRole("button", { name: /^delete thread$/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_delete")).toEqual([
        expect.objectContaining({
          method: "thread_delete",
          thread_id: "thread-1",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 24,
        stream_id: "thread:thread-1",
        event: {
          type: "thread_deleted",
          thread_id: "thread-1",
        } as unknown as EventEnvelope["event"],
      });
    });
    await waitFor(() =>
      expect(
        within(workspace).getByText("What should we build in braid?"),
      ).toBeInTheDocument(),
    );
    expect(
      within(workspace).queryByRole("heading", { name: "Fallback thread" }),
    ).toBeNull();
  });

  it("returns to the No Project New Thread draft when a viewed No Project thread is deleted", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    client.http.listThreads.mockImplementation(async (projectId: string) =>
      projectId === "no-project"
        ? [
            thread({
              thread_id: "thread-scratch",
              project_id: "no-project",
              title: "Scratch work",
              updated_at: 30,
            }),
          ]
        : [],
    );
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ project_id: "no-project" }),
    ]);
    seedThread(
      client,
      {
        thread_id: "thread-scratch",
        project_id: "no-project",
        title: "Scratch work",
        updated_at: 30,
      },
      {
        turns: [
          persistedTurn({
            thread_id: "thread-scratch",
            turn_id: "turn-scratch",
          }),
        ],
      },
    );
    renderApp(client);
    await openThread("Scratch work");
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    await openActions(user, threadCard("Scratch work"), "Scratch work");
    await chooseEntry(user, "Delete");
    const dialog = await screen.findByRole("dialog", { name: "Delete thread" });
    await user.click(
      within(dialog).getByRole("button", { name: /^delete thread$/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_delete")).toEqual([
        expect.objectContaining({
          method: "thread_delete",
          thread_id: "thread-scratch",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 26,
        stream_id: "thread:thread-scratch",
        event: {
          type: "thread_deleted",
          thread_id: "thread-scratch",
        } as unknown as EventEnvelope["event"],
      });
    });
    await waitFor(() =>
      expect(
        within(workspace).getByText("Hey, what should we build today?"),
      ).toBeInTheDocument(),
    );
    expect(
      within(workspace).queryByRole("heading", { name: "Scratch work" }),
    ).toBeNull();
  });

  it("returns to the project New Thread draft when a viewed archived thread is deleted", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    const archived = {
      ...thread({
        thread_id: "thread-archived",
        title: "Archived braid thread",
        updated_at: 30,
      }),
      archived_at: 30,
    };
    Object.assign(client.http, {
      listArchivedThreads: vi.fn(async () => [archived]),
    });
    seedThread(client, archived, {
      turns: [
        persistedTurn({
          thread_id: "thread-archived",
          turn_id: "turn-archived",
        }),
      ],
    });
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const region = await within(sidebar).findByRole("region", {
      name: "Archived",
    });
    const header = within(region).getByRole("button", { name: "Archived" });
    if (header.getAttribute("aria-expanded") === "false") {
      await user.click(header);
    }
    const card = within(region)
      .getByText("Archived braid thread")
      .closest("[data-thread-card]") as HTMLElement;
    await user.click(
      within(card).getByRole("button", { name: "Archived braid thread" }),
    );
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    await within(workspace).findByRole("heading", {
      name: "Archived braid thread",
    });
    await user.hover(card);
    await user.click(
      within(card).getByRole("button", { name: "Thread actions" }),
    );
    await chooseEntry(user, "Delete");
    const dialog = await screen.findByRole("dialog", { name: "Delete thread" });
    await user.click(
      within(dialog).getByRole("button", { name: /^delete thread$/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_delete")).toEqual([
        expect.objectContaining({
          method: "thread_delete",
          thread_id: "thread-archived",
        }),
      ]),
    );
    act(() => {
      client.emit({
        seq: 25,
        stream_id: "thread:thread-archived",
        event: {
          type: "thread_deleted",
          thread_id: "thread-archived",
        } as unknown as EventEnvelope["event"],
      });
    });
    await waitFor(() =>
      expect(
        within(workspace).getByText("What should we build in braid?"),
      ).toBeInTheDocument(),
    );
    expect(
      within(workspace).queryByRole("heading", {
        name: "Archived braid thread",
      }),
    ).toBeNull();
  });
});

describe("project row lifecycle actions", () => {
  async function renderFolderApp(
    user: ReturnType<typeof userEvent.setup>,
    client: FakeClient,
  ): Promise<HTMLElement> {
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    return sidebar;
  }

  function twoProjectClient(): FakeClient {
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
        ? [
            thread({
              thread_id: "thread-1",
              title: "Auth refactor",
              updated_at: 30,
            }),
          ]
        : [
            thread({
              thread_id: "thread-b",
              project_id: "proj-2",
              title: "Beta thread",
              updated_at: 20,
            }),
          ],
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    return client;
  }

  async function projectRow(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ): Promise<HTMLElement> {
    let filter = screen.queryByRole("dialog", { name: "Project filter" });
    if (!filter) {
      await user.click(screen.getByRole("button", { name: "Project filter" }));
      filter = await screen.findByRole("dialog", { name: "Project filter" });
    }
    const option = await within(filter).findByRole("option", { name });
    const row = option.closest("[data-option-value]") as HTMLElement | null;
    expect(row, `${name} project row`).not.toBeNull();
    return row as HTMLElement;
  }

  async function projectControls(
    user: ReturnType<typeof userEvent.setup>,
    row: HTMLElement,
    name: string,
  ): Promise<{ actions: HTMLElement }> {
    await user.hover(row);
    within(row).getByRole("option", { name }).focus();
    const actions = within(row).queryByRole("button", {
      name: "Project actions",
    });
    expect(
      actions,
      "Project actions control on the project row",
    ).not.toBeNull();
    return { actions: actions as HTMLElement };
  }

  async function openProjectActions(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ): Promise<void> {
    const row = await projectRow(user, name);
    const { actions } = await projectControls(user, row, name);
    await user.click(actions);
  }

  function menuEntry(name: RegExp | string): HTMLElement | null {
    return (
      screen.queryByRole("menuitem", { name }) ??
      screen.queryByRole("option", { name }) ??
      screen.queryByRole("button", { name }) ??
      screen.queryByText(name)
    );
  }

  async function chooseEntry(
    user: ReturnType<typeof userEvent.setup>,
    name: RegExp | string,
  ): Promise<void> {
    const entry = menuEntry(name);
    expect(entry, `${String(name)} project menu entry`).not.toBeNull();
    await user.click(entry as HTMLElement);
  }

  function deleteConfirm(dialog: HTMLElement): HTMLElement | null {
    return (
      within(dialog).queryByRole("button", { name: /^delete project$/i }) ??
      within(dialog).queryByRole("button", { name: /^delete$/i }) ??
      within(dialog).queryByRole("button", { name: /^confirm/i }) ??
      within(dialog).queryByRole("button", { name: /^remove/i })
    );
  }

  it("project_row_exposes_project_actions_on_hover_and_focus", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
    await projectControls(user, await projectRow(user, "braid"), "braid");
  });

  it("new_thread_menu_targets_the_selected_project_and_selects_created_thread", async () => {
    const user = userEvent.setup();
    const client = twoProjectClient();
    await renderFolderApp(user, client);
    await user.click(
      await screen.findByRole("button", { name: "Beta thread" }),
    );

    await clickProjectNewThread(user, "other");

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({
          project_id: "proj-2",
          workspace_mode: "auto",
        }),
      ]),
    );
    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(await within(pane).findByText("Auth refactor")).toBeInTheDocument();
  });

  it("project_actions_menu_groups_copy_settings_and_delete_and_alerts_copy_failure", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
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
      await openProjectActions(user, "other");
      const copy = menuEntry(/copy project name/i);
      const settings = menuEntry(/project settings/i);
      const remove = menuEntry(/delete project/i);
      expect(copy, "Copy Project Name menu entry").not.toBeNull();
      expect(settings, "Project Settings menu entry").not.toBeNull();
      expect(remove, "Delete Project menu entry").not.toBeNull();

      const groupOf = (entry: HTMLElement) =>
        entry.closest('[role="group"]') ?? entry.parentElement;
      const menuRoot =
        copy?.closest('[role="menu"]') ?? copy?.parentElement?.parentElement;
      const separator = menuRoot?.querySelector(
        '[role="separator"], hr, [data-separator]',
      );
      expect(groupOf(settings!)).toBe(groupOf(copy!));
      expect(
        groupOf(remove!) !== groupOf(copy!) || separator !== null,
        "Delete Project must be in a separate menu group",
      ).toBe(true);

      await user.click(copy as HTMLElement);
      expect(writeText).toHaveBeenCalledWith("other");

      writeText.mockRejectedValueOnce(new Error("clipboard denied"));
      await openProjectActions(user, "other");
      await user.click(menuEntry(/copy project name/i) as HTMLElement);
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toMatch(/clipboard|copy|failed|could not/i);
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("project_settings_focuses_the_chosen_project_card", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
    await openProjectActions(user, "other");
    await chooseEntry(user, /project settings/i);

    const dialog = await screen.findByRole("dialog", { name: /settings/i });
    const label = within(dialog).getByText("other");
    const card = label.closest("li") ?? label.closest("[data-project-id]");
    expect(card, "chosen project card in settings").not.toBeNull();
    await waitFor(() => {
      const active = document.activeElement;
      expect(card === active || card?.contains(active)).toBe(true);
    });
  });

  it("project_delete_confirmation_sends_payload_removes_rows_and_falls_back", async () => {
    const user = userEvent.setup();
    const client = twoProjectClient();
    const sidebar = await renderFolderApp(user, client);

    await openProjectActions(user, "braid");
    await chooseEntry(user, /delete project/i);
    const firstDialog = await screen.findByRole("dialog", {
      name: "Delete project",
    });
    await user.click(
      within(firstDialog).getByRole("button", { name: /cancel/i }),
    );
    expect(dispatched(client, "project_delete")).toHaveLength(0);
    expect(within(sidebar).getByText("Auth refactor")).toBeInTheDocument();

    await openProjectActions(user, "braid");
    await chooseEntry(user, /delete project/i);
    const dialog = await screen.findByRole("dialog", {
      name: "Delete project",
    });
    const confirm = deleteConfirm(dialog);
    expect(confirm, "confirmed Delete project action").not.toBeNull();
    await user.click(confirm as HTMLElement);

    await waitFor(() =>
      expect(dispatched(client, "project_delete")).toEqual([
        expect.objectContaining({
          method: "project_delete",
          project_id: "proj-1",
        }),
      ]),
    );
    await waitFor(() => {
      expect(
        within(sidebar).queryByText("Auth refactor"),
      ).not.toBeInTheDocument();
    });
    const host = client.store.getState().hosts[client.hostId];
    expect(host?.projects.map((item) => item.project_id)).not.toContain(
      "proj-1",
    );
    expect(host?.threads.map((item) => item.thread_id)).not.toContain(
      "thread-1",
    );
    expect(
      sidebar.querySelector('[data-thread-card][data-project-id="proj-2"]'),
    ).not.toBeNull();
    await openThread("Beta thread");
    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(await within(pane).findByText("Beta thread")).toBeInTheDocument();
  });

  it("rejected_project_delete_alerts_and_keeps_rows", async () => {
    const user = userEvent.setup();
    const client = twoProjectClient();
    client.failMethod = "project_delete";
    client.failMessage = "project delete refused";
    const sidebar = await renderFolderApp(user, client);

    await openProjectActions(user, "braid");
    await chooseEntry(user, /delete project/i);
    const dialog = await screen.findByRole("dialog", {
      name: "Delete project",
    });
    const confirm = deleteConfirm(dialog);
    expect(confirm, "confirmed Delete project action").not.toBeNull();
    await user.click(confirm as HTMLElement);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "project delete refused",
    );
    expect(
      sidebar.querySelector('[data-thread-card][data-project-id="proj-1"]'),
    ).not.toBeNull();
    expect(
      within(sidebar).getByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
    const host = client.store.getState().hosts[client.hostId];
    expect(host?.projects.map((item) => item.project_id)).toContain("proj-1");
    expect(host?.threads.map((item) => item.thread_id)).toContain("thread-1");
  });

  it("project_actions_hides_reveal_in_finder_in_browser_mode", async () => {
    const user = userEvent.setup();
    await renderFolderApp(user, twoProjectClient());
    await openProjectActions(user, "braid");
    expect(menuEntry(/copy project name/i)).not.toBeNull();
    expect(menuEntry(/project settings/i)).not.toBeNull();
    expect(menuEntry(/reveal in finder/i)).toBeNull();
  });
});

describe("global archived sidebar section", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  type ArchivedHttp = FakeClient["http"] & {
    listArchivedThreads?: () => Promise<Thread[]>;
  };

  function archivedThread(
    threadId: string,
    title: string,
    projectId: string,
    updatedAt: number,
  ): Thread {
    return thread({
      thread_id: threadId,
      title,
      project_id: projectId,
      workspace_id: `ws-${threadId}`,
      updated_at: updatedAt,
      archived_at: updatedAt,
    });
  }

  function defaultArchivedRows(): Thread[] {
    return [
      archivedThread(
        "thread-archived-project",
        "Archived braid thread",
        "proj-1",
        30,
      ),
      archivedThread(
        "thread-archived-scratch",
        "Archived scratch thread",
        "no-project",
        20,
      ),
      archivedThread(
        "thread-archived-extra",
        "Archived extra thread",
        "proj-1",
        10,
      ),
    ];
  }

  function archivedClient(rows: Thread[] = defaultArchivedRows()): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    client.http.listThreads.mockImplementation(async (projectId: string) =>
      projectId === "no-project"
        ? [
            thread({
              thread_id: "thread-scratch-active",
              title: "Active scratch thread",
              project_id: "no-project",
              updated_at: 40,
            }),
          ]
        : [
            thread({
              thread_id: "thread-braid-active",
              title: "Active braid thread",
              updated_at: 50,
            }),
          ],
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    (client.http as ArchivedHttp).listArchivedThreads = vi.fn(async () => rows);
    return client;
  }

  async function archivedGroup(sidebar: HTMLElement): Promise<{
    header: HTMLElement;
    section: HTMLElement;
  }> {
    const section = await within(sidebar).findByRole("region", {
      name: "Archived",
    });
    expect(section, "Archived region").toHaveAttribute(
      "data-inbox-section",
      "archived",
    );
    const header = within(section).getByRole("button", {
      name: "Archived",
    });
    expect(header, "Archived toggle").toHaveAttribute("aria-expanded");
    if (header.getAttribute("aria-expanded") === "false") {
      fireEvent.click(header);
      expect(header).toHaveAttribute("aria-expanded", "true");
    }
    return { header, section };
  }

  /** The Archived group stays global; project groups supply the listed rows. */
  function archivedCard(section: HTMLElement, title: string): HTMLElement {
    const card = within(section).getByText(title).closest("[data-thread-card]");
    expect(card, `${title} archived row`).not.toBeNull();
    return card as HTMLElement;
  }

  async function rowControls(
    user: ReturnType<typeof userEvent.setup>,
    card: HTMLElement,
    title: string,
  ): Promise<{ unarchive: HTMLElement; actions: HTMLElement }> {
    await user.hover(card);
    const titleButton = within(card).queryByRole("button", { name: title });
    titleButton?.focus();
    const unarchive = within(card).getByRole("button", {
      name: "Unarchive thread",
    });
    const actions = within(card).getByRole("button", {
      name: "Thread actions",
    });
    return { unarchive, actions };
  }

  function menuEntry(name: string): HTMLElement | null {
    return (
      screen.queryByRole("menuitem", { name }) ??
      screen.queryByRole("option", { name }) ??
      screen.queryByRole("button", { name }) ??
      screen.queryByText(name)
    );
  }

  async function chooseEntry(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ): Promise<void> {
    const entry = menuEntry(name);
    expect(entry, `${name} menu entry`).not.toBeNull();
    await user.click(entry as HTMLElement);
  }

  function archivedIds(section: HTMLElement): string[] {
    return [...section.querySelectorAll("[data-thread-card]")].map((card) =>
      String(card.getAttribute("data-thread-id")),
    );
  }

  it("opens an archived thread from its group without unarchiving it", async () => {
    const user = userEvent.setup();
    const client = archivedClient();
    const archived = defaultArchivedRows()[0]!;
    seedThread(client, archived, {
      turns: [persistedTurn({ thread_id: archived.thread_id })],
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    const card = archivedCard(section, "Archived braid thread");
    await user.click(
      within(card).getByRole("button", { name: "Archived braid thread" }),
    );

    const pane = screen.getByRole("region", { name: /thread workspace/i });
    expect(
      await within(pane).findByText("Archived braid thread"),
    ).toBeInTheDocument();
    expect(
      within(pane).getByText(/Three modules were refactored/i),
    ).toBeInTheDocument();
    expect(card).toHaveAttribute("aria-current", "true");
    expect(dispatched(client, "thread_unarchive")).toEqual([]);
  });

  it("renders archived rows as compact two-line cards with hover detail", async () => {
    renderApp(archivedClient());

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    const card = archivedCard(section, "Archived scratch thread");

    expect(card.querySelector("[data-project-badge]")).toBeNull();
    expect(card.querySelector("[data-thread-host]")).toBeNull();
    expect(card.querySelector("[data-status-signal]")).toBeNull();
    const meta = card.querySelector("[data-compact-meta]");
    expect(meta).not.toBeNull();
    expect(card.querySelector("[data-compact-project]")).toHaveTextContent(
      "No Project",
    );
    expect(card.querySelector("[data-compact-branch]")).not.toBeNull();
    expect(card.querySelector("[data-agent-line]")).toBeNull();
    expect(card.querySelector("[data-agent-team-agent-lines]")).toBeNull();
    expect(
      card.querySelector(
        '[data-compact-agent="codex"] [data-agent-logo="codex"]',
      ),
    ).not.toBeNull();

    const trigger = card.parentElement as HTMLElement;
    fireEvent.mouseMove(trigger);
    fireEvent.pointerMove(trigger);
    fireEvent.mouseEnter(trigger);
    fireEvent.pointerEnter(trigger);

    const popup = await waitFor(
      () => {
        const el = document.querySelector(
          '[data-thread-preview-card="thread-archived-scratch"]',
        );
        expect(el).not.toBeNull();
        return el as HTMLElement;
      },
      { timeout: 1500 },
    );
    expect(popup).toHaveTextContent("Archived scratch thread");
    expect(popup).toHaveTextContent("No Project");
    expect(popup).toHaveTextContent("Local Host");
  });

  it("places one Archived group below projects and No Project and above Settings with archived scratch-space rows", async () => {
    const user = userEvent.setup();
    renderApp(archivedClient());

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    const { section } = await archivedGroup(sidebar);
    const scroller = within(sidebar).getByTestId("thread-list-scroll");
    const activeCards = [...scroller.querySelectorAll("[data-thread-card]")];
    const settings = within(sidebar).getByRole("button", {
      name: /settings/i,
    });
    expect(activeCards.length).toBeGreaterThan(0);

    expect(
      sidebar.querySelectorAll('[data-inbox-section="archived"]'),
    ).toHaveLength(1);
    expect(
      within(sidebar).getAllByRole("button", { name: "Archived" }),
    ).toHaveLength(1);

    for (const row of activeCards) {
      expect(
        row.compareDocumentPosition(section) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    }
    expect(
      section.compareDocumentPosition(settings) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    expect(
      within(section).getByText("Archived braid thread"),
    ).toBeInTheDocument();
    expect(
      within(section).getByText("Archived scratch thread"),
    ).toBeInTheDocument();
    expect(
      within(scroller).queryByText("Archived scratch thread"),
    ).not.toBeInTheDocument();
  });

  it("collapses and expands Archived rows without losing or duplicating them", async () => {
    const user = userEvent.setup();
    renderApp(archivedClient());

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { header, section } = await archivedGroup(sidebar);
    const before = archivedIds(section).sort();
    expect(before).toEqual([
      "thread-archived-extra",
      "thread-archived-project",
      "thread-archived-scratch",
    ]);
    expect(header).toHaveAttribute("aria-expanded", "true");

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "false");
    expect(archivedIds(section)).toEqual([]);
    expect(
      within(sidebar).queryByText("Archived braid thread"),
    ).not.toBeInTheDocument();

    await user.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");
    const after = archivedIds(section).sort();
    expect(after).toEqual(before);
    expect(new Set(after).size).toBe(after.length);
  });

  it("reuses thread row actions on archived rows for unarchive rename delete and copy", async () => {
    const user = userEvent.setup();
    const client = archivedClient();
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
      renderApp(client);
      const sidebar = await screen.findByRole("complementary", {
        name: /projects/i,
      });
      await useFolderView(user, sidebar);
      const { section } = await archivedGroup(sidebar);

      const first = archivedCard(section, "Archived braid thread");
      const controls = await rowControls(user, first, "Archived braid thread");
      expect(controls.unarchive).toBeInTheDocument();
      expect(controls.actions).toBeInTheDocument();

      const scratch = archivedCard(section, "Archived scratch thread");
      const scratchControls = await rowControls(
        user,
        scratch,
        "Archived scratch thread",
      );
      await user.click(scratchControls.actions);
      expect(menuEntry("Rename")).not.toBeNull();
      expect(menuEntry("Copy")).not.toBeNull();
      expect(menuEntry("Delete")).not.toBeNull();
      await chooseEntry(user, "Copy");
      await chooseEntry(user, "Thread name");
      expect(writeText).toHaveBeenCalledWith("Archived scratch thread");

      await user.click(controls.actions);
      await chooseEntry(user, "Rename");
      const titleInput = screen.getByRole("textbox", {
        name: "Thread title",
      });
      await user.clear(titleInput);
      await user.type(titleInput, "Renamed archived thread{Enter}");
      await waitFor(() =>
        expect(dispatched(client, "thread_rename")).toEqual([
          expect.objectContaining({
            method: "thread_rename",
            thread_id: "thread-archived-project",
            title: "Renamed archived thread",
          }),
        ]),
      );
      act(() => {
        client.emit({
          seq: 100,
          stream_id: "thread:thread-archived-project",
          event: {
            type: "thread_renamed",
            thread: archivedThread(
              "thread-archived-project",
              "Renamed archived thread",
              "proj-1",
              30,
            ),
          } as unknown as EventEnvelope["event"],
        });
      });
      expect(
        await within(section).findByText("Renamed archived thread"),
      ).toBeInTheDocument();

      const renamedScratch = archivedCard(section, "Archived scratch thread");
      const unarchive = (
        await rowControls(user, renamedScratch, "Archived scratch thread")
      ).unarchive;
      await user.click(unarchive);
      await waitFor(() =>
        expect(dispatched(client, "thread_unarchive")).toEqual([
          expect.objectContaining({
            method: "thread_unarchive",
            thread_id: "thread-archived-scratch",
          }),
        ]),
      );
      act(() => {
        client.emit({
          seq: 101,
          stream_id: "thread:thread-archived-scratch",
          event: {
            type: "thread_updated",
            thread: {
              ...archivedThread(
                "thread-archived-scratch",
                "Archived scratch thread",
                "no-project",
                20,
              ),
              archived_at: null,
            },
          } as unknown as EventEnvelope["event"],
        });
      });
      await waitFor(() =>
        expect(
          within(section).queryByText("Archived scratch thread"),
        ).not.toBeInTheDocument(),
      );
      await waitFor(() => {
        const scroller = within(sidebar).getByTestId("thread-list-scroll");
        expect(
          within(scroller).getByText("Archived scratch thread"),
        ).toBeInTheDocument();
      });

      const extra = archivedCard(section, "Archived extra thread");
      await user.click(
        (await rowControls(user, extra, "Archived extra thread")).actions,
      );
      await chooseEntry(user, "Delete");
      const dialog = await screen.findByRole("dialog", {
        name: "Delete thread",
      });
      await user.click(
        within(dialog).getByRole("button", { name: /^delete thread$/i }),
      );
      await waitFor(() =>
        expect(dispatched(client, "thread_delete")).toEqual([
          expect.objectContaining({
            method: "thread_delete",
            thread_id: "thread-archived-extra",
          }),
        ]),
      );
      act(() => {
        client.emit({
          seq: 102,
          stream_id: "thread:thread-archived-extra",
          event: {
            type: "thread_deleted",
            thread_id: "thread-archived-extra",
          } as unknown as EventEnvelope["event"],
        });
      });
      await waitFor(() =>
        expect(
          within(section).queryByText("Archived extra thread"),
        ).not.toBeInTheDocument(),
      );
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("pages more than ten archived rows through Show more", async () => {
    const user = userEvent.setup();
    const rows = Array.from({ length: 12 }, (_, index) =>
      archivedThread(
        `thread-archived-page-${index}`,
        `Archived thread ${index}`,
        "proj-1",
        100 - index,
      ),
    );
    renderApp(archivedClient(rows));

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    expect(archivedIds(section)).toHaveLength(10);
    await user.click(
      within(section).getByRole("button", { name: "Show more" }),
    );
    expect(archivedIds(section)).toHaveLength(12);
    expect(
      within(section).queryByRole("button", { name: "Show more" }),
    ).toBeNull();
  });

  it("shows an empty state when the archive is empty", async () => {
    renderApp(archivedClient([]));

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    expect(archivedIds(section)).toEqual([]);
    expect(
      within(section).getByText(
        /no archived|nothing archived|empty archive|archive is empty/i,
      ),
    ).toBeInTheDocument();
  });

  it("keeps archived rows after a project and thread refetch", async () => {
    const user = userEvent.setup();
    const client = archivedClient();
    renderApp(client);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const { section } = await archivedGroup(sidebar);
    const before = archivedIds(section).sort();
    const beforeFetches = client.http.listThreads.mock.calls.length;

    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(client.http.listThreads.mock.calls.length).toBeGreaterThan(
        beforeFetches,
      ),
    );
    await waitFor(() => expect(archivedIds(section).sort()).toEqual(before));
    for (const title of [
      "Archived braid thread",
      "Archived scratch thread",
      "Archived extra thread",
    ]) {
      expect(within(section).getByText(title)).toBeInTheDocument();
    }
  });
});

describe("Agent Team worker sidebar running projection", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function worker(
    overrides: Partial<AgentTeamWorkerSummary> = {},
  ): AgentTeamWorkerSummary {
    return {
      worker_id: "worker-scout",
      short_id: "scout-1",
      parent_thread_id: "thread-1",
      parent_turn_id: "turn-1",
      trigger_source: "user_mention",
      agent_id: "scout",
      title: "Research export bottleneck",
      provider: "opencode",
      provider_session_id: null,
      model: "deepseek-v4.1-flash",
      reasoning_effort: "high",
      permission_policy: "read_only",
      isolation_mode: "shared_read",
      workspace_id: "ws-1",
      worktree_branch: null,
      worktree_merge_state: "none",
      merge_conflict: null,
      task_packet: {
        goal: "Research",
        read_scope: [],
        write_scope: [],
        anchor_refs: [],
        verify_commands: [],
        expected_verdict: null,
        upstream_worker_ids: [],
        parent_context_mode: "none",
        handoff_digest: null,
        artifact_refs: [],
        attachment_ids: [],
        workspace_from_worker_id: null,
      },
      status: "running",
      verdict: null,
      result_summary: null,
      error_code: null,
      error_message: null,
      usage: null,
      total_usage: null,
      changed_files: [],
      verification_results: [],
      routing_note: null,
      review_round: 0,
      summarized_to_lead: false,
      consumed_by_wait: false,
      item_count: 0,
      turn_count: 1,
      last_sequence: 0,
      created_at: 1,
      started_at: 1,
      finished_at: null,
      parent_worker_id: null,
      depth: 1,
      auto_feedback: true,
      playbook_run_id: null,
      ...overrides,
    };
  }

  it("presents an idle delegated conversation as running while its worker is active", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const activeThread = thread({
      thread_id: "thread-1",
      title: "Delegated scout",
      status: "idle",
      completed_at: 100,
      updated_at: 20,
    });
    const completedThread = thread({
      thread_id: "thread-2",
      title: "Finished worker",
      status: "idle",
      completed_at: 200,
      updated_at: 10,
    });
    client.http.listThreads.mockResolvedValue([activeThread, completedThread]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client, activeThread, {
      agentTeamWorkers: [
        worker({
          worker_id: "worker-scout",
          status: "running",
          title: "Research export bottleneck",
        }),
      ],
    });
    seedThread(client, completedThread, {
      agentTeamWorkers: [
        worker({ worker_id: "worker-done", status: "completed" }),
      ],
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });

    const activeCard = await waitFor(() => {
      const card = sidebar.querySelector(
        '[data-thread-card][data-thread-id="thread-1"]',
      );
      expect(card).not.toBeNull();
      return card as HTMLElement;
    });
    expect(activeCard).toHaveAttribute("data-status-dot", "accent");
    expect(
      activeCard.querySelector('[data-thread-run-state="done"]'),
    ).toBeNull();
    expect(activeCard.querySelector("[data-thread-unread-dot]")).toBeNull();
    expect(activeCard.querySelector("[data-running-marker]")).toHaveAttribute(
      "data-status-ring",
      "running",
    );
    expect(
      activeCard.querySelector("[data-agent-team-agent-lines]"),
    ).not.toBeNull();
    expect(
      activeCard.querySelector('[data-agent-team-agent-line="main"]'),
    ).not.toBeNull();
    const workerLine = activeCard.querySelector(
      '[data-agent-team-worker-id="worker-scout"]',
    ) as HTMLElement | null;
    expect(workerLine).not.toBeNull();
    expect(
      (workerLine as HTMLElement).querySelector('[data-status-ring="running"]'),
    ).not.toBeNull();
    expect(
      within(workerLine as HTMLElement).getByRole("img", { name: "Running" }),
    ).toBeInTheDocument();

    const doneCard = await waitFor(() => {
      const card = sidebar.querySelector(
        '[data-thread-card][data-thread-id="thread-2"]',
      );
      expect(card).not.toBeNull();
      return card as HTMLElement;
    });
    expect(
      doneCard.querySelector('[data-thread-run-state="done"]'),
    ).not.toBeNull();
    expect(doneCard).toHaveAttribute("data-status-dot", "none");
    expect(doneCard.querySelector("[data-running-marker]")).toBeNull();
  });
});

describe("Step 8 arrangement handlers at App level", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function arrangementClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    client.http.listTurns.mockResolvedValue([]);
    Object.assign(client.http, {
      listArchivedThreads: vi.fn(async () => [] as Thread[]),
    });
    seedThread(client, {
      thread_id: "arrange-one",
      title: "Arrange one",
      status: "idle",
      pinned_at: null,
      archived_at: null,
    });
    seedThread(client, {
      thread_id: "arrange-two",
      title: "Arrange two",
      status: "waiting_approval",
      pinned_at: null,
      archived_at: null,
    });
    return client;
  }

  function applyProjection(client: FakeClient, method: string): void {
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      const record = asRecord(command) ?? {};
      if (
        method === record.method &&
        [
          "thread_pin",
          "thread_unpin",
          "thread_archive",
          "thread_unarchive",
        ].includes(method)
      ) {
        const id = String(record.thread_id ?? "");
        const current = client.store
          .getState()
          .hosts[client.hostId]?.threads.find((item) => item.thread_id === id);
        if (current) {
          client.emit({
            seq: 400 + client.submit.mock.calls.length,
            stream_id: `thread:${id}`,
            event: {
              type: "thread_updated",
              thread: {
                ...current,
                pinned_at: method === "thread_pin" ? 5 : current.pinned_at,
                archived_at:
                  method === "thread_archive" ? 5 : current.archived_at,
              },
            } as unknown as EventEnvelope["event"],
          });
        }
      }
      return original?.(command) ?? { status: "accepted", data: null };
    });
  }

  it("issues pin and unpin commands with explicit thread ids", async () => {
    const user = userEvent.setup();
    const client = arrangementClient();
    applyProjection(client, "thread_pin");
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const scroller = within(sidebar).getByTestId("thread-list-scroll");
    const row = (await within(scroller).findByText("Arrange one")).closest(
      "[data-thread-card]",
    ) as HTMLElement;
    await user.hover(row);
    await user.click(
      within(row).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "Pin" }));

    await waitFor(() =>
      expect(dispatched(client, "thread_pin")).toEqual([
        expect.objectContaining({
          method: "thread_pin",
          thread_id: "arrange-one",
        }),
      ]),
    );
    const stored = client.store.getState().hosts[client.hostId];
    expect(
      stored?.threads.find((item) => item.thread_id === "arrange-one")
        ?.pinned_at,
    ).toBe(5);
    const pinned = within(sidebar).getByRole("region", { name: "Pinned" });
    expect(within(pinned).getByText("Arrange one")).toBeInTheDocument();
    const pinnedRow = within(pinned)
      .getByText("Arrange one")
      .closest("[data-thread-card]") as HTMLElement;
    expect(pinnedRow).toHaveAttribute("data-pinned", "true");
    await user.hover(pinnedRow);
    await user.click(
      within(pinnedRow).getByRole("button", { name: "Thread actions" }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Unpin" }),
    ).toBeInTheDocument();
    expect(dispatched(client, "thread_pin")[0]).not.toHaveProperty("host_id");
  });

  it("keeps filter, collapse and history working with section rows", async () => {
    const user = userEvent.setup();
    const client = arrangementClient();
    const other: Project = {
      ...project(),
      project_id: "proj-2",
      name: "Other",
    };
    client.http.listProjects.mockResolvedValue([project(), other]);
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });

    await user.click(
      await within(sidebar).findByRole("button", { name: "Project filter" }),
    );
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    await user.click(within(filter).getByRole("option", { name: "Other" }));
    fireEvent.keyDown(filter, { key: "Escape" });
    expect(within(sidebar).queryByText("Arrange one")).toBeNull();
    expect(
      within(sidebar).getByText("No conversations yet."),
    ).toBeInTheDocument();
  });
});
