import type { Project } from "@braid/protocol-ts";
import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  SidebarProjectFilter,
  type SidebarProjectFilterHostGroup,
} from "../features/projects/SidebarProjectFilter";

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

function hostGroup(
  hostId: string,
  displayName: string,
  projects: Project[],
  overrides: Partial<SidebarProjectFilterHostGroup> = {},
): SidebarProjectFilterHostGroup {
  return {
    hostId,
    displayName,
    status: "connected",
    enabled: true,
    projects,
    ...overrides,
  };
}

function filterElement(
  props: Partial<Parameters<typeof SidebarProjectFilter>[0]> = {},
) {
  return (
    <SidebarProjectFilter
      projects={[]}
      selectedProjectIds={[]}
      showNoProject={false}
      onSelectionChange={() => undefined}
      onAddProject={() => undefined}
      {...props}
    />
  );
}

function renderFilter(
  props: Partial<Parameters<typeof SidebarProjectFilter>[0]> = {},
) {
  return render(filterElement(props));
}

async function openFilter(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "Project filter" }));
  return screen.findByRole("dialog", { name: "Project filter" });
}

function hostChip(dialog: HTMLElement, name: string | RegExp): HTMLElement {
  const group = within(dialog).getByRole("group", { name: "Filter by host" });
  return within(group).getByRole("button", { name });
}

function projectRow(dialog: HTMLElement, key: string): HTMLElement {
  const row = dialog.querySelector(`[data-project-key="${key}"]`);
  if (!(row instanceof HTMLElement)) {
    throw new Error(`Missing project row for ${key}`);
  }
  return row;
}

function projectRowButton(dialog: HTMLElement, key: string): HTMLElement {
  const button = projectRow(dialog, key).querySelector("button[aria-pressed]");
  if (!(button instanceof HTMLElement)) {
    throw new Error(`Missing project row button for ${key}`);
  }
  return button;
}

describe("SidebarProjectFilter multi-host mode", () => {
  it("renders host chips with aria-pressed and replaces selection on plain click", async () => {
    const user = userEvent.setup();
    const onHostSelectionChange = vi.fn();
    const groups = [
      hostGroup("host-a", "Host A", [project("proj-a", "Alpha")]),
      hostGroup("host-b", "Host B", [project("proj-b", "Beta")]),
    ];
    const view = renderFilter({
      hostGroups: groups,
      selectedHostIds: [],
      onHostSelectionChange,
    });

    const dialog = await openFilter(user);
    expect(dialog).toHaveStyle({ width: "288px" });
    expect(
      within(dialog).getByRole("heading", { name: "Hosts" }),
    ).toBeInTheDocument();
    const allHosts = hostChip(dialog, "All hosts");
    const hostA = hostChip(dialog, "Host A");
    const hostB = hostChip(dialog, "Host B");
    expect(allHosts).toHaveAttribute("aria-pressed", "true");
    expect(hostA).toHaveAttribute("aria-pressed", "false");
    expect(hostB).toHaveAttribute("aria-pressed", "false");

    await user.click(hostA);
    expect(onHostSelectionChange).toHaveBeenLastCalledWith(["host-a"]);

    view.rerender(
      filterElement({
        hostGroups: groups,
        selectedHostIds: ["host-a"],
        onHostSelectionChange,
      }),
    );
    expect(allHosts).toHaveAttribute("aria-pressed", "false");
    expect(hostA).toHaveAttribute("aria-pressed", "true");

    // Clicking the already selected host keeps it selected instead of clearing.
    await user.click(hostA);
    expect(onHostSelectionChange).toHaveBeenLastCalledWith(["host-a"]);
    await user.click(hostB);
    expect(onHostSelectionChange).toHaveBeenLastCalledWith(["host-b"]);

    await user.click(allHosts);
    expect(onHostSelectionChange).toHaveBeenLastCalledWith([]);
  });

  it("toggles host membership with Meta/Ctrl-click", async () => {
    const user = userEvent.setup();
    const onHostSelectionChange = vi.fn();
    const groups = [
      hostGroup("host-a", "Host A", []),
      hostGroup("host-b", "Host B", []),
    ];
    const view = renderFilter({
      hostGroups: groups,
      selectedHostIds: ["host-a"],
      onHostSelectionChange,
    });
    const dialog = await openFilter(user);
    fireEvent.click(hostChip(dialog, "Host B"), { metaKey: true });
    expect(onHostSelectionChange).toHaveBeenLastCalledWith([
      "host-a",
      "host-b",
    ]);

    view.rerender(
      filterElement({
        hostGroups: groups,
        selectedHostIds: ["host-a", "host-b"],
        onHostSelectionChange,
      }),
    );
    fireEvent.click(hostChip(dialog, "Host A"), { ctrlKey: true });
    expect(onHostSelectionChange).toHaveBeenLastCalledWith(["host-b"]);
  });

  it("disables unselectable hosts with a reason while keeping offline selectable", async () => {
    const user = userEvent.setup();
    const onHostSelectionChange = vi.fn();
    const groups = [
      hostGroup("host-ok", "Healthy Host", []),
      hostGroup("host-disabled", "Disabled Host", [], { enabled: false }),
      hostGroup("host-failed", "Failed Host", [], {
        credentialError: "token rejected",
      }),
      hostGroup("host-incompatible", "Incompatible Host", [], {
        status: "incompatible",
      }),
      hostGroup("host-reconnecting", "Reconnecting Host", [], {
        status: "reconnecting",
      }),
      hostGroup("host-connecting", "Connecting Host", [], {
        status: "connecting",
      }),
      hostGroup("host-offline", "Offline Host", [], { status: "offline" }),
    ];
    renderFilter({ hostGroups: groups, onHostSelectionChange });
    const dialog = await openFilter(user);

    const disabled = hostChip(dialog, "Disabled Host");
    expect(disabled).toHaveAttribute("aria-disabled", "true");
    expect(disabled).toHaveAttribute("title", "Disabled");
    fireEvent.click(disabled);
    expect(onHostSelectionChange).not.toHaveBeenCalled();

    const failed = hostChip(dialog, "Failed Host");
    expect(failed).toHaveAttribute("aria-disabled", "true");
    expect(failed).toHaveAttribute("title", "token rejected");
    fireEvent.click(failed);

    const incompatible = hostChip(dialog, "Incompatible Host");
    expect(incompatible).toHaveAttribute("aria-disabled", "true");
    expect(incompatible).toHaveAttribute("title", "Incompatible");
    fireEvent.click(incompatible);

    const reconnecting = hostChip(dialog, "Reconnecting Host");
    expect(reconnecting).toHaveAttribute("aria-disabled", "true");
    expect(reconnecting).toHaveAttribute("title", "Reconnecting");
    fireEvent.click(reconnecting);

    const connecting = hostChip(dialog, "Connecting Host");
    expect(connecting).toHaveAttribute("aria-disabled", "true");
    expect(connecting).toHaveAttribute("title", "Connecting");
    fireEvent.click(connecting);
    expect(onHostSelectionChange).not.toHaveBeenCalled();

    const offline = hostChip(dialog, "Offline Host");
    expect(offline).not.toHaveAttribute("aria-disabled");
    expect(offline).toHaveAttribute("title", "Offline");
    expect(offline.querySelector("span")?.className ?? "").toContain(
      "bg-warning",
    );
    fireEvent.click(offline);
    expect(onHostSelectionChange).toHaveBeenCalledWith(["host-offline"]);
  });

  it("groups projects by host and selects composite keys with replace and toggle", async () => {
    const user = userEvent.setup();
    const onProjectSelectionChange = vi.fn();
    const onCreateThread = vi.fn();
    const groups = [
      hostGroup("host-a", "Host A", [project("proj-1", "Alpha")]),
      hostGroup("host-b", "Host B", [project("proj-1", "Alpha")]),
    ];
    const view = renderFilter({
      hostGroups: groups,
      selectedProjectKeys: ["host-a:proj-1"],
      onProjectSelectionChange,
      onCreateThread,
    });
    const dialog = await openFilter(user);

    const groupA = dialog.querySelector(
      '[data-host-project-group="host-a"]',
    ) as HTMLElement;
    const groupB = dialog.querySelector(
      '[data-host-project-group="host-b"]',
    ) as HTMLElement;
    expect(within(groupA).getByText("Host A")).toBeInTheDocument();
    expect(within(groupB).getByText("Host B")).toBeInTheDocument();
    expect(within(groupA).queryByRole("button", { name: "Host A" })).toBeNull();
    const rowA = projectRowButton(dialog, "host-a:proj-1");
    const rowB = projectRowButton(dialog, "host-b:proj-1");
    expect(rowA).toHaveAttribute("aria-pressed", "true");
    expect(rowB).toHaveAttribute("aria-pressed", "false");

    await user.click(rowB);
    expect(onProjectSelectionChange).toHaveBeenLastCalledWith([
      "host-b:proj-1",
    ]);
    fireEvent.click(rowB, { ctrlKey: true });
    expect(onProjectSelectionChange).toHaveBeenLastCalledWith([
      "host-a:proj-1",
      "host-b:proj-1",
    ]);
    view.rerender(
      filterElement({
        hostGroups: groups,
        selectedProjectKeys: ["host-a:proj-1", "host-b:proj-1"],
        onProjectSelectionChange,
        onCreateThread,
      }),
    );
    fireEvent.click(projectRowButton(dialog, "host-a:proj-1"), {
      metaKey: true,
    });
    expect(onProjectSelectionChange).toHaveBeenLastCalledWith([
      "host-b:proj-1",
    ]);

    const newThreadButton = within(
      projectRow(dialog, "host-a:proj-1"),
    ).getByRole("button", { name: "New thread in Alpha" });
    fireEvent.click(newThreadButton);
    expect(onCreateThread).toHaveBeenCalledWith("proj-1");
    expect(
      screen.queryByRole("dialog", { name: "Project filter" }),
    ).not.toBeInTheDocument();
  });

  it("clears selected project keys with All projects and preserves hidden selection across host chip changes", async () => {
    const user = userEvent.setup();
    const onProjectSelectionChange = vi.fn();
    const onHostSelectionChange = vi.fn();
    const groups = [
      hostGroup("host-a", "Host A", [project("proj-a", "Alpha")]),
      hostGroup("host-b", "Host B", [project("proj-b", "Beta")]),
    ];
    renderFilter({
      hostGroups: groups,
      selectedHostIds: ["host-b"],
      selectedProjectKeys: ["host-a:proj-a"],
      onProjectSelectionChange,
      onHostSelectionChange,
    });
    const dialog = await openFilter(user);

    const rowA = projectRowButton(dialog, "host-a:proj-a");
    expect(rowA).toHaveAttribute("aria-pressed", "true");
    await user.click(hostChip(dialog, "Host B"));
    expect(onHostSelectionChange).toHaveBeenCalledWith(["host-b"]);
    expect(onProjectSelectionChange).not.toHaveBeenCalled();
    expect(rowA).toHaveAttribute("aria-pressed", "true");

    const allProjects = within(dialog).getByRole("button", {
      name: "All projects",
    });
    expect(allProjects).toHaveAttribute("aria-pressed", "false");
    await user.click(allProjects);
    expect(onProjectSelectionChange).toHaveBeenCalledWith([]);
  });

  it("filters project names across hosts and renders host/project empty states", async () => {
    const user = userEvent.setup();
    const groups = [
      hostGroup("host-a", "Host A", [
        project("proj-a", "Alpha"),
        project("proj-b", "Beta"),
      ]),
      hostGroup("host-b", "Host B", [project("proj-g", "Gamma")]),
      hostGroup("host-empty", "Empty Host", []),
    ];
    renderFilter({ hostGroups: groups });
    const dialog = await openFilter(user);

    expect(
      within(dialog).getByText("No projects on this host."),
    ).toBeInTheDocument();
    const search = within(dialog).getByRole("searchbox", {
      name: "Search projects",
    });
    fireEvent.change(search, { target: { value: "gam" } });
    expect(
      dialog.querySelector('[data-project-key="host-b:proj-g"]'),
    ).not.toBeNull();
    expect(
      dialog.querySelector('[data-project-key="host-a:proj-a"]'),
    ).toBeNull();
    expect(
      dialog.querySelector('[data-project-key="host-a:proj-b"]'),
    ).toBeNull();
    expect(
      dialog.querySelector('[data-host-project-group="host-empty"]'),
    ).toBeNull();

    fireEvent.change(search, { target: { value: "zzz" } });
    expect(within(dialog).getByText("No matches.")).toBeInTheDocument();
    expect(dialog.querySelectorAll("[data-project-key]")).toHaveLength(0);
  });

  it("keeps the Add project button and closes the popup when clicked", async () => {
    const user = userEvent.setup();
    const onAddProject = vi.fn();
    const groups = [
      hostGroup("host-a", "Host A", [project("proj-a", "Alpha")]),
      hostGroup("host-b", "Host B", []),
    ];
    renderFilter({ hostGroups: groups, onAddProject });
    const dialog = await openFilter(user);

    await user.click(
      within(dialog).getByRole("button", { name: "Add project" }),
    );
    expect(onAddProject).toHaveBeenCalledTimes(1);
    expect(
      screen.queryByRole("dialog", { name: "Project filter" }),
    ).not.toBeInTheDocument();
  });
});
