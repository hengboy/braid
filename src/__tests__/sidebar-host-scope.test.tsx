import type { Project } from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  SidebarProjectFilter,
  type SidebarProjectFilterHost,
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

function host(
  hostId: string,
  displayName: string,
  overrides: Partial<SidebarProjectFilterHost> = {},
): SidebarProjectFilterHost {
  return {
    hostId,
    displayName,
    status: "connected",
    enabled: true,
    ...overrides,
  };
}

const PROJECTS = [project("proj-a", "Alpha"), project("proj-b", "Beta")];

function renderFilter(
  props: Partial<Parameters<typeof SidebarProjectFilter>[0]> = {},
) {
  return render(
    <SidebarProjectFilter
      projects={PROJECTS}
      selectedProjectIds={[]}
      showNoProject={false}
      onSelectionChange={() => undefined}
      onAddProject={() => undefined}
      {...props}
    />,
  );
}

async function openFilter(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "Project filter" }));
  return screen.findByRole("dialog", { name: "Project filter" });
}

describe("SidebarProjectFilter host scope", () => {
  it("renders a single-select host group and switches on click", async () => {
    const user = userEvent.setup();
    const onSelectHost = vi.fn();
    renderFilter({
      hosts: [host("host-a", "Host A"), host("host-b", "Host B")],
      activeHostId: "host-a",
      onSelectHost,
    });

    const dialog = await openFilter(user);
    const group = within(dialog).getByRole("group", { name: "Switch host" });
    const buttons = within(group).getAllByRole("button");
    expect(buttons).toHaveLength(2);
    expect(
      within(dialog).getByRole("heading", { name: "Hosts" }),
    ).toBeInTheDocument();

    const current = within(group).getByRole("button", { name: /Host A/ });
    expect(current).toHaveAttribute("aria-current", "true");
    const other = within(group).getByRole("button", { name: /Host B/ });
    expect(other).not.toHaveAttribute("aria-current");

    await user.click(other);
    expect(onSelectHost).toHaveBeenCalledWith("host-b");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Project filter" }),
      ).not.toBeInTheDocument(),
    );
  });

  it("hides the host group when only one host is present", async () => {
    const user = userEvent.setup();
    renderFilter({
      hosts: [host("host-a", "Host A")],
      activeHostId: "host-a",
    });

    const dialog = await openFilter(user);
    expect(
      within(dialog).queryByRole("group", { name: "Switch host" }),
    ).not.toBeInTheDocument();
    expect(within(dialog).queryByText("Hosts")).not.toBeInTheDocument();
  });

  it("does not switch to a host that is offline or disabled", async () => {
    const user = userEvent.setup();
    const onSelectHost = vi.fn();
    renderFilter({
      hosts: [
        host("host-a", "Host A"),
        host("host-offline", "Offline Peer", { status: "offline" }),
        host("host-disabled", "Disabled Peer", { enabled: false }),
      ],
      activeHostId: "host-a",
      onSelectHost,
    });

    const dialog = await openFilter(user);
    const group = within(dialog).getByRole("group", { name: "Switch host" });

    const offline = within(group).getByRole("button", { name: /Offline Peer/ });
    expect(offline).toHaveAttribute("aria-disabled", "true");
    expect(offline).toHaveAttribute("title", "Offline");
    await user.click(offline);

    const disabled = within(group).getByRole("button", {
      name: /Disabled Peer/,
    });
    expect(disabled).toHaveAttribute("aria-disabled", "true");
    expect(disabled).toHaveAttribute("title", "Disabled");
    await user.click(disabled);

    expect(onSelectHost).not.toHaveBeenCalled();
  });

  it("keeps a credential-failed host disabled with its error reason", async () => {
    const user = userEvent.setup();
    const onSelectHost = vi.fn();
    renderFilter({
      hosts: [
        host("host-a", "Host A"),
        host("host-failed", "Failed Peer", {
          credentialError: "token rejected",
        }),
      ],
      activeHostId: "host-a",
      onSelectHost,
    });

    const dialog = await openFilter(user);
    const group = within(dialog).getByRole("group", { name: "Switch host" });
    const failed = within(group).getByRole("button", { name: /Failed Peer/ });
    expect(failed).toHaveAttribute("aria-disabled", "true");
    expect(failed).toHaveAttribute("title", "token rejected");
    await user.click(failed);
    expect(onSelectHost).not.toHaveBeenCalled();
  });

  it("uses the widened popup width", async () => {
    const user = userEvent.setup();
    renderFilter({
      hosts: [host("host-a", "Host A"), host("host-b", "Host B")],
      activeHostId: "host-a",
    });

    const dialog = await openFilter(user);
    expect(dialog).toHaveStyle({ width: "288px" });
  });
});
