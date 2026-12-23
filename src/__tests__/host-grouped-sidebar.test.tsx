import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread } from "@braid/protocol-ts";
import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ThreadListColumn } from "../features/thread/ThreadListColumn";
import { THREAD_DRAG_MIME } from "../features/thread/thread-drag";
import type { SidebarHostGroup } from "../features/thread/thread-sections";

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

function thread(
  threadId: string,
  projectId: string,
  overrides: Partial<Thread> = {},
): Thread {
  return {
    thread_id: threadId,
    project_id: projectId,
    workspace_id: `ws-${threadId}`,
    title: `${threadId} title`,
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
    updated_at: 100,
    archived_at: null,
    pinned_at: null,
    ...overrides,
  };
}

function hostGroup(
  hostId: string,
  overrides: Partial<SidebarHostGroup> = {},
): SidebarHostGroup {
  const remote = hostId.includes("remote");
  return {
    hostId,
    displayName: remote ? "Remote Box" : "This Mac",
    kind: remote ? "remote" : "local",
    kindLabel: remote ? "Remote" : "Local",
    status: "connected",
    statusLabel: "Connected",
    projects: [],
    threads: [],
    ...overrides,
  };
}

function renderList(
  props: Partial<Parameters<typeof ThreadListColumn>[0]> = {},
) {
  return render(
    <ThreadListColumn
      selectedProjectId={null}
      selectedThreadId={null}
      {...props}
    />,
  );
}

function hostSection(hostId: string): HTMLElement {
  const section = document.querySelector(
    `[data-host-group][data-host-id="${hostId}"]`,
  );
  if (!(section instanceof HTMLElement)) {
    throw new Error(`Missing host section for ${hostId}`);
  }
  return section;
}

function hostHeader(hostId: string): HTMLElement {
  const header = hostSection(hostId).querySelector("[data-host-header]");
  if (!(header instanceof HTMLElement)) {
    throw new Error(`Missing host header for ${hostId}`);
  }
  return header;
}

function card(threadId: string, scope?: HTMLElement): HTMLElement | null {
  const root: ParentNode = scope ?? document;
  return root.querySelector(`[data-thread-card][data-thread-id="${threadId}"]`);
}

function dragTransfer(): DataTransfer {
  const values = new Map<string, string>();
  return {
    setData: (type: string, value: string) => {
      values.set(type, value);
    },
    getData: (type: string) => values.get(type) ?? "",
    clearData: () => {
      values.clear();
    },
    effectAllowed: "none",
    dropEffect: "none",
    files: [],
    items: [],
    types: [],
  } as unknown as DataTransfer;
}

function archivedSection(hostId: string): HTMLElement {
  const section = hostSection(hostId).querySelector(
    '[data-inbox-section="archived"]',
  );
  if (!(section instanceof HTMLElement)) {
    throw new Error(`Missing archived section for ${hostId}`);
  }
  return section;
}

describe("host-grouped sidebar", () => {
  it("renders host headers with a status dot beside the name and no new-thread button", async () => {
    const user = userEvent.setup();
    const onSelectThread = vi.fn();
    const onCreateThread = vi.fn();
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [
        thread("pinned", "proj-a", { pinned_at: 100 }),
        thread("active", "proj-a"),
      ],
      archivedThreads: [thread("archived", "proj-a", { archived_at: 100 })],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-b", "Beta")],
      threads: [thread("remote-thread", "proj-b")],
    });
    renderList({
      hostGroups: [local, remote],
      onSelectThread,
      onCreateThread,
    });

    const localHeader = hostHeader("host-local");
    expect(localHeader).toHaveAttribute("data-host-id", "host-local");
    expect(localHeader).toHaveAttribute("aria-expanded", "true");
    expect(localHeader).toHaveTextContent("This Mac");
    expect(localHeader).not.toHaveTextContent("Connected");
    expect(within(localHeader).queryByText("Local")).toBeNull();
    expect(within(localHeader).queryByText("Connected")).toBeNull();
    expect(localHeader.querySelector("[data-host-count]")).toBeNull();
    const localDot = localHeader.querySelector("[data-host-status-dot]");
    expect(localDot).toHaveAttribute("aria-label", "Connected");
    expect(
      localHeader.querySelector("[data-host-status-dot]")?.parentElement,
    ).toHaveTextContent("This Mac");
    // Pinned + project rows count; archived rows do not.
    expect(localHeader.querySelectorAll("button")).toHaveLength(0);
    expect(
      within(localHeader).queryByRole("button", { name: /new thread/i }),
    ).toBeNull();

    const remoteHeader = hostHeader("host-remote");
    expect(remoteHeader).toHaveTextContent("Remote Box");
    expect(within(remoteHeader).queryByText("Remote")).toBeNull();
    expect(within(remoteHeader).queryByText("Connected")).toBeNull();
    expect(remoteHeader.querySelector("[data-host-count]")).toBeNull();
    expect(
      remoteHeader.querySelector("[data-host-status-dot]"),
    ).toHaveAttribute("aria-label", "Connected");

    await user.click(card("active") as HTMLElement);
    expect(onSelectThread).toHaveBeenCalledWith(
      "active",
      "proj-a",
      "host-local",
    );
    expect(onCreateThread).not.toHaveBeenCalled();
  });

  it("places Pinned, project groups and Archived inside their own host", () => {
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [
        thread("lp", "proj-a", { pinned_at: 100 }),
        thread("la", "proj-a"),
      ],
      archivedThreads: [thread("lz", "proj-a", { archived_at: 100 })],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-b", "Beta")],
      threads: [
        thread("rp", "proj-b", { pinned_at: 100 }),
        thread("ra", "proj-b"),
      ],
      archivedThreads: [thread("rz", "proj-b", { archived_at: 100 })],
    });
    renderList({ hostGroups: [local, remote] });

    const scroller = screen.getByTestId("thread-list-scroll");
    expect(scroller.querySelectorAll("[data-host-group]")).toHaveLength(2);

    const localSection = hostSection("host-local");
    expect(
      within(localSection).getByRole("region", { name: "Pinned" }),
    ).toHaveTextContent("lp title");
    expect(
      within(localSection).getByRole("region", { name: "Pinned" }),
    ).toHaveTextContent("Alpha");
    expect(
      localSection.querySelector(
        '[data-folder-header][data-project-id="proj-a"]',
      ),
    ).not.toBeNull();
    expect(card("la", localSection)).not.toBeNull();
    expect(card("rp", localSection)).toBeNull();
    expect(card("ra", localSection)).toBeNull();

    const remoteSection = hostSection("host-remote");
    expect(
      within(remoteSection).getByRole("region", { name: "Pinned" }),
    ).toHaveTextContent("rp title");
    expect(
      remoteSection.querySelector(
        '[data-folder-header][data-project-id="proj-b"]',
      ),
    ).not.toBeNull();
    expect(card("ra", remoteSection)).not.toBeNull();

    // No global Pinned or Archived section outside the host groups.
    expect(
      document.querySelectorAll('[data-inbox-section="pinned"]'),
    ).toHaveLength(2);
    expect(
      document.querySelectorAll('[data-inbox-section="archived"]'),
    ).toHaveLength(2);
  });

  it("keeps Archived collapsed by default per host and expands one host at a time", async () => {
    const user = userEvent.setup();
    const onSelectThread = vi.fn();
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      archivedThreads: [thread("lz", "proj-a", { archived_at: 100 })],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-b", "Beta")],
      archivedThreads: [thread("rz", "proj-b", { archived_at: 100 })],
    });
    renderList({ hostGroups: [local, remote], onSelectThread });

    const localToggle = hostSection("host-local").querySelector(
      '[data-host-archived="host-local"]',
    ) as HTMLElement;
    const remoteToggle = hostSection("host-remote").querySelector(
      '[data-host-archived="host-remote"]',
    ) as HTMLElement;
    expect(localToggle).toHaveAttribute("aria-expanded", "false");
    expect(remoteToggle).toHaveAttribute("aria-expanded", "false");
    expect(card("lz")).toBeNull();
    expect(card("rz")).toBeNull();

    await user.click(localToggle);
    expect(localToggle).toHaveAttribute("aria-expanded", "true");
    expect(remoteToggle).toHaveAttribute("aria-expanded", "false");
    expect(card("lz", hostSection("host-local"))).not.toBeNull();
    expect(card("rz")).toBeNull();
    // In grouped mode the header sits above its expanded rows (project-like
    // accordion) instead of staying pinned below them at the host's bottom.
    const expandedArchived = card(
      "lz",
      hostSection("host-local"),
    ) as HTMLElement;
    expect(
      localToggle.compareDocumentPosition(expandedArchived) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    fireEvent.click(card("lz", hostSection("host-local")) as HTMLElement);
    expect(onSelectThread).toHaveBeenCalledWith("lz", "proj-a", "host-local");
  });

  it("separates same-named projects and same-id threads between hosts", async () => {
    const user = userEvent.setup();
    const onSelectThread = vi.fn();
    const local = hostGroup("host-local", {
      projects: [project("proj-x", "Shared")],
      threads: [thread("ta", "proj-x")],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-x", "Shared")],
      threads: [thread("tb", "proj-x")],
    });
    renderList({ hostGroups: [local, remote], onSelectThread });

    const localHeader = hostSection("host-local").querySelector(
      '[data-folder-header][data-project-id="proj-x"]',
    ) as HTMLElement;
    const remoteHeader = hostSection("host-remote").querySelector(
      '[data-folder-header][data-project-id="proj-x"]',
    ) as HTMLElement;
    expect(localHeader).not.toBeNull();
    expect(remoteHeader).not.toBeNull();
    expect(localHeader.getAttribute("aria-controls")).not.toBe(
      remoteHeader.getAttribute("aria-controls"),
    );
    expect(
      document.getElementById(localHeader.getAttribute("aria-controls") ?? ""),
    ).not.toBeNull();
    expect(
      document.getElementById(remoteHeader.getAttribute("aria-controls") ?? ""),
    ).not.toBeNull();
    expect(card("ta", hostSection("host-local"))).not.toBeNull();
    expect(card("ta", hostSection("host-remote"))).toBeNull();
    expect(card("tb", hostSection("host-remote"))).not.toBeNull();
    expect(card("tb", hostSection("host-local"))).toBeNull();

    await user.click(card("tb", hostSection("host-remote")) as HTMLElement);
    expect(onSelectThread).toHaveBeenCalledWith("tb", "proj-x", "host-remote");
  });

  it("renders No Project rows last inside each host", () => {
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [thread("na", NO_PROJECT_ID), thread("aa", "proj-a")],
    });
    const remote = hostGroup("host-remote", {
      threads: [thread("nb", NO_PROJECT_ID)],
    });
    renderList({ hostGroups: [local, remote] });

    const localHeaders = [
      ...hostSection("host-local").querySelectorAll("[data-folder-header]"),
    ].map((header) => header.getAttribute("data-project-id"));
    expect(localHeaders).toEqual(["proj-a", NO_PROJECT_ID]);
    expect(card("na", hostSection("host-local"))).not.toBeNull();
    expect(card("aa", hostSection("host-local"))).not.toBeNull();

    const remoteHeaders = [
      ...hostSection("host-remote").querySelectorAll("[data-folder-header]"),
    ].map((header) => header.getAttribute("data-project-id"));
    expect(remoteHeaders).toEqual([NO_PROJECT_ID]);
    expect(card("nb", hostSection("host-remote"))).not.toBeNull();
  });

  it("collapses a host body from its header", async () => {
    const user = userEvent.setup();
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [thread("la", "proj-a")],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-b", "Beta")],
      threads: [thread("ra", "proj-b")],
    });
    renderList({ hostGroups: [local, remote] });

    await user.click(hostHeader("host-local"));
    expect(hostHeader("host-local")).toHaveAttribute("aria-expanded", "false");
    expect(card("la")).toBeNull();
    expect(
      hostSection("host-local").querySelector("[data-folder-header]"),
    ).toBeNull();
    expect(card("ra")).not.toBeNull();
    expect(hostHeader("host-remote")).toHaveAttribute("aria-expanded", "true");

    await user.click(hostHeader("host-local"));
    expect(hostHeader("host-local")).toHaveAttribute("aria-expanded", "true");
    expect(card("la")).not.toBeNull();
  });

  it("uses composite project collapse keys and routes callbacks with host id", async () => {
    const user = userEvent.setup();
    const onToggleProjectCollapsed = vi.fn();
    const onSelectProject = vi.fn();
    const onCreateThread = vi.fn();
    const local = hostGroup("host-local", {
      projects: [project("proj-x", "Shared")],
      threads: [thread("ta", "proj-x")],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-x", "Shared")],
      threads: [thread("tb", "proj-x")],
    });
    const view = renderList({
      hostGroups: [local, remote],
      collapsedProjectIds: { "host-remote:proj-x": true },
      onToggleProjectCollapsed,
      onSelectProject,
      onCreateThread,
    });

    const localHeader = hostSection("host-local").querySelector(
      '[data-folder-header][data-project-id="proj-x"]',
    ) as HTMLElement;
    const remoteHeader = hostSection("host-remote").querySelector(
      '[data-folder-header][data-project-id="proj-x"]',
    ) as HTMLElement;
    expect(localHeader).toHaveAttribute("aria-expanded", "true");
    expect(remoteHeader).toHaveAttribute("aria-expanded", "false");
    expect(card("ta", hostSection("host-local"))).not.toBeNull();
    expect(card("tb", hostSection("host-remote"))).toBeNull();

    await user.click(localHeader);
    expect(onToggleProjectCollapsed).toHaveBeenCalledWith(
      "proj-x",
      true,
      "host-local",
    );

    await user.click(remoteHeader);
    expect(onSelectProject).toHaveBeenCalledWith("proj-x", "host-remote");
    expect(onToggleProjectCollapsed).toHaveBeenCalledWith(
      "proj-x",
      false,
      "host-remote",
    );

    const newThreadButtons = within(hostSection("host-local")).getAllByRole(
      "button",
      { name: "New thread in Shared" },
    );
    fireEvent.click(newThreadButtons[0] as HTMLElement);
    expect(onCreateThread).toHaveBeenCalledWith("proj-x", "host-local");

    // Re-rendering with the toggled composite key collapses only the local host.
    view.rerender(
      <ThreadListColumn
        selectedProjectId={null}
        selectedThreadId={null}
        hostGroups={[local, remote]}
        collapsedProjectIds={{ "host-local:proj-x": true }}
        onToggleProjectCollapsed={onToggleProjectCollapsed}
        onSelectProject={onSelectProject}
        onCreateThread={onCreateThread}
      />,
    );
    expect(
      hostSection("host-local").querySelector(
        '[data-folder-header][data-project-id="proj-x"]',
      ),
    ).toHaveAttribute("aria-expanded", "false");
    expect(
      hostSection("host-remote").querySelector(
        '[data-folder-header][data-project-id="proj-x"]',
      ),
    ).toHaveAttribute("aria-expanded", "true");
  });

  it("renders the unavailable reason with no rows and no add button", () => {
    const unavailable = hostGroup("host-remote", {
      status: "offline",
      statusLabel: "Offline",
      unavailableReason: "Credential rejected on this host",
      projects: [project("proj-b", "Beta")],
      threads: [thread("rb", "proj-b")],
    });
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [thread("la", "proj-a")],
    });
    renderList({
      hostGroups: [local, unavailable],
      onCreateThread: vi.fn(),
    });

    const remoteSection = hostSection("host-remote");
    expect(hostHeader("host-remote")).toHaveAttribute(
      "data-host-status",
      "offline",
    );
    expect(
      hostHeader("host-remote").querySelector("[data-host-status-dot]"),
    ).toHaveAttribute("aria-label", "Offline");
    expect(
      hostHeader("host-remote").querySelector("[data-host-count]"),
    ).toBeNull();
    expect(remoteSection).toHaveTextContent("Credential rejected on this host");
    expect(remoteSection.querySelectorAll("[data-thread-card]")).toHaveLength(
      0,
    );
    expect(remoteSection.querySelectorAll("[data-folder-header]")).toHaveLength(
      0,
    );
    expect(remoteSection.querySelector("[data-host-archived]")).toBeNull();
    expect(card("la", hostSection("host-local"))).not.toBeNull();
  });

  it("scopes selected state by selectedHostId and keeps selection per host", () => {
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [thread("dup", "proj-a")],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-b", "Beta")],
      threads: [thread("dup", "proj-b"), thread("other", "proj-b")],
    });
    renderList({
      hostGroups: [local, remote],
      selectedThreadId: "dup",
      selectedHostId: "host-remote",
    });

    const localRow = card("dup", hostSection("host-local")) as HTMLElement;
    const remoteRow = card("dup", hostSection("host-remote")) as HTMLElement;
    expect(localRow).not.toHaveAttribute("aria-current", "true");
    expect(remoteRow).toHaveAttribute("aria-current", "true");

    // Multi-selection keys include the host, so the same thread id in another
    // host never reflects this host's selection.
    fireEvent.click(remoteRow, { metaKey: true });
    expect(remoteRow).toHaveAttribute("data-selected", "true");
    expect(localRow).not.toHaveAttribute("data-selected", "true");
  });

  it("keeps host headers visible for a single host group", () => {
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [thread("la", "proj-a")],
      archivedThreads: [thread("lz", "proj-a", { archived_at: 100 })],
    });
    renderList({ hostGroups: [local] });

    expect(hostHeader("host-local")).toHaveTextContent("This Mac");
    expect(document.querySelectorAll("[data-host-group]")).toHaveLength(1);
    expect(card("la", hostSection("host-local"))).not.toBeNull();
    expect(
      hostSection("host-local").querySelector(
        '[data-host-archived="host-local"]',
      ),
    ).not.toBeNull();
  });

  it("renders an empty state inside the grouped scroller when no host group matches", () => {
    const view = renderList({ hostGroups: [] });

    const scroller = screen.getByTestId("thread-list-scroll");
    expect(scroller).toHaveTextContent("No matches.");
    expect(document.querySelector("[data-host-group]")).toBeNull();

    view.unmount();
    renderList({
      hostGroups: [],
      groupedEmptyState: (
        <div>
          <p>Nothing matches this filter.</p>
          <button type="button">Clear filters</button>
        </div>
      ),
    });
    expect(screen.getByTestId("thread-list-scroll")).toHaveTextContent(
      "Nothing matches this filter.",
    );
    expect(
      screen.getByRole("button", { name: "Clear filters" }),
    ).toBeInTheDocument();
  });

  it("rejects a cross-host drag onto another host's Archived and archives same-host rows with their host id", () => {
    const onArchiveThread = vi.fn();
    const local = hostGroup("host-local", {
      projects: [project("proj-a", "Alpha")],
      threads: [thread("local-row", "proj-a")],
    });
    const remote = hostGroup("host-remote", {
      projects: [project("proj-b", "Beta")],
      threads: [thread("remote-row", "proj-b")],
    });
    renderList({
      hostGroups: [local, remote],
      onArchiveThread,
    });

    const transfer = dragTransfer();
    fireEvent.dragStart(
      card("remote-row", hostSection("host-remote")) as HTMLElement,
      {
        dataTransfer: transfer,
      },
    );
    expect(JSON.parse(transfer.getData(THREAD_DRAG_MIME))).toEqual({
      hostId: "host-remote",
      threadIds: ["remote-row"],
    });

    const localArchived = archivedSection("host-local");
    expect(fireEvent.dragOver(localArchived, { dataTransfer: transfer })).toBe(
      true,
    );
    expect(fireEvent.drop(localArchived, { dataTransfer: transfer })).toBe(
      true,
    );
    expect(onArchiveThread).not.toHaveBeenCalled();

    const remoteArchived = archivedSection("host-remote");
    expect(fireEvent.dragOver(remoteArchived, { dataTransfer: transfer })).toBe(
      false,
    );
    expect(fireEvent.drop(remoteArchived, { dataTransfer: transfer })).toBe(
      false,
    );
    expect(onArchiveThread).toHaveBeenCalledTimes(1);
    expect(onArchiveThread).toHaveBeenCalledWith("remote-row", "host-remote");
  });

  it("still accepts legacy single-host drag payloads without a host id", () => {
    const onArchiveThread = vi.fn();
    renderList({
      projects: [project("proj-a", "Alpha")],
      threads: [thread("legacy-row", "proj-a")],
      onArchiveThread,
    });

    const transfer = dragTransfer();
    fireEvent.dragStart(card("legacy-row") as HTMLElement, {
      dataTransfer: transfer,
    });
    expect(JSON.parse(transfer.getData(THREAD_DRAG_MIME))).toEqual([
      "legacy-row",
    ]);

    const archived = screen.getByRole("region", { name: "Archived" });
    expect(fireEvent.dragOver(archived, { dataTransfer: transfer })).toBe(
      false,
    );
    expect(fireEvent.drop(archived, { dataTransfer: transfer })).toBe(false);
    expect(onArchiveThread).toHaveBeenCalledWith("legacy-row");
  });
});
