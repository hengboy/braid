import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import {
  createFakeClient,
  hostDescriptor,
  openThread,
  project,
  renderApp,
  thread,
} from "./support/app-flow-harness";

const ASK_PLACEHOLDER = "Ask anything, @ to mention, / for skills and commands";

/** The composer's Project control, which names the draft's target. */
function draftProjectText(): string {
  return screen.getByRole("button", { name: /^project$/i }).textContent ?? "";
}

async function openPicker(): Promise<HTMLElement> {
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: "New Thread" }));
  return screen.findByRole("dialog", { name: "Choose project" });
}

describe("project picker from New Thread", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("opens from the sidebar control with focus in the search field and No Project first", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    const picker = await openPicker();

    const search = within(picker).getByRole("combobox", {
      name: "Search projects",
    });
    await waitFor(() => expect(search).toHaveFocus());
    expect(
      within(picker).getByRole("listbox", { name: "Projects" }),
    ).toBeInTheDocument();

    // The section header carries the visible project count.
    const header = within(picker).getByText("Projects");
    expect(header.parentElement).toHaveTextContent("1");

    const options = within(picker).getAllByRole("option");
    expect(options[0]).toHaveTextContent("No Project");
    expect(options[0]).toHaveTextContent("Scratch workspace without a project");
    expect(options[1]).toHaveTextContent("braid");
    expect(options.at(-1)).toHaveTextContent("New project");
  });

  it("filters projects by name and hides No Project when it does not match", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([
      project(),
      { ...project(), project_id: "proj-2", name: "other" },
    ]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    const picker = await openPicker();
    const search = within(picker).getByRole("combobox", {
      name: "Search projects",
    });

    await user.type(search, "oth");
    await waitFor(() =>
      expect(
        within(picker).queryByRole("option", { name: /no project/i }),
      ).toBeNull(),
    );
    expect(
      within(picker).getByRole("option", { name: /other/i }),
    ).toBeInTheDocument();
    // The bottom row stays reachable for a filtered-out list.
    expect(
      within(picker).getByRole("option", { name: "New project" }),
    ).toBeInTheDocument();

    await user.type(search, "zzz");
    expect(
      await within(picker).findByText("No matching projects."),
    ).toBeInTheDocument();
    expect(within(picker).queryAllByRole("option")).toHaveLength(1);
  });

  it("the No Project row opens the scratch draft", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });

    const picker = await openPicker();
    expect(
      within(picker).getByRole("option", { name: /no project/i }),
    ).toBeInTheDocument();
    // Keyboard and pointer share the row highlight, so Enter picks it.
    await user.keyboard("{Enter}");

    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );
    expect(draftProjectText()).toContain("No Project");
    expect(
      within(workspace).getByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
  });

  it("a project row targets that project's draft", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([
      project(),
      { ...project(), project_id: "proj-2", name: "other" },
    ]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    const picker = await openPicker();
    await user.click(within(picker).getByRole("option", { name: /other/i }));

    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );
    expect(draftProjectText()).toContain("other");
    expect(screen.getByPlaceholderText(ASK_PLACEHOLDER)).toBeInTheDocument();
  });

  it("reopening highlights the associated project without a checkmark and arrows move the highlight", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([
      project(),
      { ...project(), project_id: "proj-2", name: "other" },
    ]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    let picker = await openPicker();
    await user.click(within(picker).getByRole("option", { name: /other/i }));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );

    picker = await openPicker();
    const other = within(picker).getByRole("option", { name: /other/i });
    expect(other).toHaveAttribute("aria-selected", "true");
    expect(other).toHaveClass("bg-surface-muted");
    expect(picker.querySelector(".lucide-check")).toBeNull();

    await user.keyboard("{ArrowDown}");
    expect(
      within(picker).getByRole("option", { name: "New project" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(other).toHaveAttribute("aria-selected", "false");
    expect(other).not.toHaveClass("bg-surface-muted");

    await user.keyboard("{ArrowUp}");
    expect(other).toHaveAttribute("aria-selected", "true");
    expect(other).toHaveClass("bg-surface-muted");
  });

  it("dismissing the picker leaves the open thread in place", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-1", title: "Open thread" }),
    ]);
    renderApp(client);
    await openThread("Open thread");

    const picker = await openPicker();
    expect(picker).toBeInTheDocument();
    // Nothing moves until a row is chosen, so cancelling is a no-op.
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );
    expect(
      screen.getByRole("heading", { name: "Open thread" }),
    ).toBeInTheDocument();
  });

  it("the New project row opens Add project and the created project becomes the target", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.createProject.mockResolvedValue({
      ...project(),
      project_id: "proj-new",
      name: "newproj",
      root_path: "/work/newproj",
    });
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    const picker = await openPicker();
    await user.click(
      within(picker).getByRole("option", { name: "New project" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/work/newproj",
    );
    await user.click(within(dialog).getByRole("button", { name: /create/i }));

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith({
        name: "newproj",
        root_path: "/work/newproj",
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    await waitFor(() => expect(draftProjectText()).toContain("newproj"));
  });
});
