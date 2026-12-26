import {
  CONTEXT_PANEL_ITEMS,
  type ContextPanelItem,
} from "@braid/client-runtime";
import type {
  BackgroundTaskSummary,
  PluginSummary,
  SubagentSummary,
  Workspace,
} from "@braid/protocol-ts";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  SessionContextPanel,
  type SessionContextPanelProps,
} from "../features/thread/SessionContextPanel";

/** Renders the panel directly with the required host and subagent props. */
function renderPanel(extra: Partial<SessionContextPanelProps> = {}) {
  return render(
    <SessionContextPanel
      hostName="Local Host"
      hostStatus="connected"
      subagents={[]}
      onOpenSubagent={() => {}}
      {...extra}
    />,
  );
}

const workspace: Workspace = {
  workspace_id: "ws-1",
  project_id: "proj-1",
  kind: "main",
  status: "active",
  branch_name: "main",
  worktree_path: "/work/braid",
  base_branch: null,
  created_at: 1,
  updated_at: 2,
};

const subagent: SubagentSummary = {
  subagent_id: "sa-1",
  thread_id: "thread-1",
  provider: "provider",
  model: "model",
  title: "Audit",
  status: "running",
  started_at: 1,
  capabilities: {
    native_child_events: true,
    steer: false,
    cancel: false,
    child_approval: false,
    session_fork: false,
  },
  item_count: 0,
  last_sequence: 0,
  isolated_browser_only: false,
};

const backgroundTask: BackgroundTaskSummary = {
  task_id: "task-1",
  thread_id: "thread-1",
  turn_id: "turn-1",
  kind: "script",
  source: "provider_tool",
  status: "running",
  title: "Server",
  output_truncated: false,
  returned_to_session: false,
  can_cancel: false,
  class: "task",
  wake_policy: "on_completion",
  service_url: null,
  service_ready: false,
  started_at: 1,
  updated_at: 2,
};

/** Every optional section populated so visibility toggles are observable. */
const fullProps: Partial<SessionContextPanelProps> = {
  workspace,
  changes: { files: 1, additions: 2, deletions: 1 },
  push: { state: "ready", ahead: 0, commits: [], has_more: false },
  todos: [{ text: "First step", status: "in_progress" }],
  artifacts: [{ path: "notes.md", updatedAt: 1 }],
  subagents: [subagent],
  backgroundTasks: [backgroundTask],
  plugins: [
    {
      qualified_key: "acme.quick",
      name: "Quick Plugin",
      installed: true,
      enabled: true,
    } as PluginSummary,
  ],
};

/** Opens the customize popover through its header trigger. */
function openCustomize() {
  fireEvent.click(screen.getByTestId("session-context-customize"));
  return screen.getByRole("dialog", {
    name: "Customize session context",
  });
}

describe("session context customize", () => {
  it("renders Files and Browser shortcuts in order and invokes their callbacks", () => {
    const onOpenFiles = vi.fn();
    const onOpenBrowser = vi.fn();
    renderPanel({ onOpenFiles, onOpenBrowser });

    const shortcuts = screen.getByTestId("session-context-shortcuts");
    const buttons = within(shortcuts).getAllByRole("button");
    expect(buttons.map((button) => button.getAttribute("aria-label"))).toEqual([
      "Files",
      "Browser",
    ]);
    expect(
      buttons.map((button) => button.querySelector("span")?.textContent),
    ).toEqual(["Files", "Browser"]);
    expect(
      within(screen.getByTestId("session-context-panel")).getByRole("button", {
        name: "Files",
      }),
    ).toBe(buttons[0]);
    expect(
      within(screen.getByTestId("session-context-panel")).queryByRole(
        "button",
        {
          name: "Review",
        },
      ),
    ).toBeNull();

    fireEvent.click(buttons[0] as HTMLElement);
    fireEvent.click(buttons[1] as HTMLElement);
    expect(onOpenFiles).toHaveBeenCalledTimes(1);
    expect(onOpenBrowser).toHaveBeenCalledTimes(1);
  });

  it("disables a shortcut when its capability is false and shows why", () => {
    const onOpenFiles = vi.fn();
    const onOpenBrowser = vi.fn();
    renderPanel({
      onOpenFiles,
      canOpenFiles: false,
      onOpenBrowser,
      canOpenBrowser: false,
    });

    const shortcuts = screen.getByTestId("session-context-shortcuts");
    const files = within(shortcuts).getByRole("button", { name: "Files" });
    const browser = within(shortcuts).getByRole("button", { name: "Browser" });
    expect(files).toBeDisabled();
    expect(browser).toBeDisabled();
    expect(
      within(shortcuts).getByText("Files need a project workspace."),
    ).toBeInTheDocument();
    expect(
      within(shortcuts).getByText("Browser is unavailable on this host."),
    ).toBeInTheDocument();

    fireEvent.click(files);
    fireEvent.click(browser);
    expect(onOpenFiles).not.toHaveBeenCalled();
    expect(onOpenBrowser).not.toHaveBeenCalled();
  });

  it("renders only the shortcuts whose callbacks were passed", () => {
    renderPanel({ onOpenBrowser: () => {} });
    const shortcuts = screen.getByTestId("session-context-shortcuts");
    expect(within(shortcuts).getAllByRole("button")).toHaveLength(1);
    expect(
      within(shortcuts).getByRole("button", { name: "Browser" }),
    ).toBeInTheDocument();
    expect(
      within(shortcuts).queryByRole("button", { name: "Files" }),
    ).toBeNull();
    expect(
      within(shortcuts).queryByRole("button", { name: "Review" }),
    ).toBeNull();
  });

  it("omits the shortcut section when files and browser are hidden", () => {
    renderPanel({
      onOpenFiles: () => {},
      onOpenBrowser: () => {},
      hiddenItems: ["files", "browser"],
    });
    expect(screen.queryByTestId("session-context-shortcuts")).toBeNull();
  });

  it("toggles Steps from the customize dialog and resets to defaults", () => {
    const onHiddenItemsChange = vi.fn<(hidden: ContextPanelItem[]) => void>();
    renderPanel({ ...fullProps, onHiddenItemsChange });

    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
    const dialog = openCustomize();
    const panel = screen.getByTestId("session-context-panel");
    expect(panel.contains(dialog)).toBe(false);
    expect(dialog.parentElement).toBe(document.body);

    const hostRow = within(dialog).getByRole("checkbox", {
      name: "Host and connection status",
    });
    expect(hostRow).toBeChecked();
    expect(hostRow).toBeDisabled();
    expect(within(dialog).getAllByRole("checkbox")).toHaveLength(
      1 + CONTEXT_PANEL_ITEMS.length,
    );
    const itemLabels: Record<ContextPanelItem, string> = {
      files: "Files",
      browser: "Browser",
      reviewChanges: "Review and changes summary",
      steps: "Steps",
      artifacts: "Artifacts",
      subagents: "Subagents",
      backgroundTasks: "Background Tasks",
      plugins: "Plugins",
    };
    for (const item of CONTEXT_PANEL_ITEMS) {
      expect(
        within(dialog).getByRole("checkbox", { name: itemLabels[item] }),
      ).toBeChecked();
    }
    expect(
      within(dialog)
        .getAllByRole("checkbox")
        .slice(1)
        .map((box) => box.closest("label")?.textContent?.trim()),
    ).toEqual(CONTEXT_PANEL_ITEMS.map((item) => itemLabels[item]));
    expect(
      within(dialog).queryByRole("checkbox", { name: "Push Repository" }),
    ).toBeNull();
    expect(
      within(dialog).queryByRole("checkbox", { name: "Workspace" }),
    ).toBeNull();
    expect(
      within(dialog).getByText("Display preferences are saved on this device."),
    ).toBeInTheDocument();

    const steps = within(dialog).getByRole("checkbox", { name: "Steps" });
    expect(steps).toBeChecked();
    fireEvent.click(steps);
    expect(steps).not.toBeChecked();
    expect(screen.queryByTestId("session-context-tasks")).toBeNull();
    expect(onHiddenItemsChange).toHaveBeenLastCalledWith(["steps"]);

    fireEvent.click(steps);
    expect(steps).toBeChecked();
    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
    expect(onHiddenItemsChange).toHaveBeenLastCalledWith([]);

    // Hide two items in fixed order, then reset clears both.
    fireEvent.click(
      within(dialog).getByRole("checkbox", {
        name: "Review and changes summary",
      }),
    );
    fireEvent.click(steps);
    expect(onHiddenItemsChange).toHaveBeenLastCalledWith([
      "reviewChanges",
      "steps",
    ]);
    expect(screen.queryByTestId("session-context-changes")).toBeNull();
    expect(screen.queryByTestId("session-context-tasks")).toBeNull();
    expect(
      screen.getByTestId("session-context-host-status"),
    ).toBeInTheDocument();

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Reset to defaults" }),
    );
    expect(onHiddenItemsChange).toHaveBeenLastCalledWith([]);
    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
    expect(screen.getByTestId("session-context-changes")).toBeInTheDocument();
    expect(
      within(dialog).getByRole("checkbox", { name: "Steps" }),
    ).toBeChecked();
    expect(
      within(dialog).getByRole("checkbox", {
        name: "Review and changes summary",
      }),
    ).toBeChecked();
  });

  it("hides every section whose item is in hiddenItems but keeps the host row", () => {
    renderPanel({
      ...fullProps,
      onOpenFiles: () => {},
      onOpenBrowser: () => {},
      hiddenItems: [...CONTEXT_PANEL_ITEMS],
    });
    const panel = screen.getByTestId("session-context-panel");
    expect(within(panel).queryByTestId("session-context-changes")).toBeNull();
    expect(within(panel).queryByTestId("session-context-tasks")).toBeNull();
    expect(within(panel).queryByTestId("session-context-artifacts")).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-background-tasks"),
    ).toBeNull();
    expect(within(panel).queryByTestId("session-context-plugins")).toBeNull();
    expect(within(panel).queryByText("Subagents")).toBeNull();
    expect(within(panel).queryByTestId("session-context-shortcuts")).toBeNull();
    // Host name, status dot and the customize trigger stay.
    expect(within(panel).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-host-status"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByTestId("session-context-customize"),
    ).toBeInTheDocument();
  });

  it("toggles the Plugins section from the customize dialog", () => {
    const onHiddenItemsChange = vi.fn<(hidden: ContextPanelItem[]) => void>();
    renderPanel({ ...fullProps, onHiddenItemsChange });
    expect(screen.getByTestId("session-context-plugins")).toBeInTheDocument();

    const dialog = openCustomize();
    const plugins = within(dialog).getByRole("checkbox", { name: "Plugins" });
    expect(plugins).toBeChecked();
    fireEvent.click(plugins);
    expect(plugins).not.toBeChecked();
    expect(screen.queryByTestId("session-context-plugins")).toBeNull();
    expect(onHiddenItemsChange).toHaveBeenLastCalledWith(["plugins"]);

    fireEvent.click(plugins);
    expect(plugins).toBeChecked();
    expect(screen.getByTestId("session-context-plugins")).toBeInTheDocument();
    expect(onHiddenItemsChange).toHaveBeenLastCalledWith([]);
  });

  it("hides the merged Changes row when reviewChanges is hidden", () => {
    renderPanel({
      ...fullProps,
      onOpenChanges: () => {},
      hiddenItems: ["reviewChanges"],
    });
    expect(screen.queryByTestId("session-context-changes")).toBeNull();
  });

  it("applies local visibility preferences when hiddenItems is not passed", () => {
    renderPanel(fullProps);
    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
    const dialog = openCustomize();
    const steps = within(dialog).getByRole("checkbox", { name: "Steps" });
    fireEvent.click(steps);
    expect(steps).not.toBeChecked();
    expect(screen.queryByTestId("session-context-tasks")).toBeNull();
    fireEvent.click(steps);
    expect(screen.getByTestId("session-context-tasks")).toBeInTheDocument();
  });

  it("closes the customize dialog on Escape and on outside pointerdown", async () => {
    renderPanel(fullProps);
    openCustomize();
    expect(
      screen.getByRole("dialog", { name: "Customize session context" }),
    ).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Customize session context" }),
      ).toBeNull(),
    );
    expect(screen.getByTestId("session-context-customize")).toHaveAttribute(
      "aria-expanded",
      "false",
    );

    openCustomize();
    expect(screen.getByTestId("session-context-customize")).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    fireEvent.pointerDown(document.body);
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Customize session context" }),
      ).toBeNull(),
    );
  });
});
