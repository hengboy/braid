import { type BraidStoreApi, createBraidStore } from "@braid/client-runtime";
import type {
  AttachmentInfo,
  CheckpointRecord,
  EventEnvelope,
  HostDescriptor,
  PaginatedDiffResponse,
  Project,
  ProviderSummary,
  PtySessionInfo,
  QuickActionsResponse,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import { buildPaletteItems, CommandPalette } from "../features/command-palette";

vi.mock("../platform", () => ({
  get platformMode() {
    return "web" as const;
  },
  getPlatform: vi.fn(async () => ({
    mode: "web" as const,
    getLocalHostEndpoint: vi.fn(async () => ({
      base_url: "http://127.0.0.1:1",
      ws_url: "ws://127.0.0.1:1/ws/rpc",
    })),
    pickDirectory: vi.fn(async () => null),
    openInExternalEditor: vi.fn(async () => undefined),
    revealInFileManager: vi.fn(async () => undefined),
    windowControl: vi.fn(async () => undefined),
    updateTrayBadge: vi.fn(async () => undefined),
    updateTrayMenu: vi.fn(async () => undefined),
    onTrayAction: vi.fn(async () => () => undefined),
  })),
}));

type AppClient = Parameters<typeof App>[0]["client"];
type AnyRecord = Record<string, unknown>;
const HOST_ID = "local-host";
const asRecord = (v: unknown): AnyRecord | null =>
  typeof v === "object" && v !== null && !Array.isArray(v)
    ? (v as AnyRecord)
    : null;

function providerSummary(providerId: string): ProviderSummary {
  return {
    provider_id: providerId,
    display_name: providerId,
    version: null,
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: ["supervised", "full_access"],
    },
    models: [
      {
        model_id: `${providerId}-m1`,
        display_name: `${providerId} model`,
        reasoning_efforts: ["medium"],
        default_reasoning_effort: "medium",
      },
    ],
  };
}
function hostDescriptor(): HostDescriptor {
  return {
    host_id: HOST_ID,
    display_name: "Local Host",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: 1,
    available_providers: [providerSummary("codex")],
    capabilities: {
      supports_pty: false,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: false,
      supports_attachments: false,
      max_attachment_bytes: 0,
      supports_sdk_bridge: false,
      supports_remote_fs: false,
      supports_diagnostics: false,
      supports_pr_sync: true,
      supports_handoff: false,
      supports_issue_sync: false,
    },
  };
}
const project = (o: Partial<Project> = {}): Project => ({
  project_id: "proj-1",
  name: "braid",
  root_path: "/work/braid",
  default_branch: "main",
  created_at: 1,
  updated_at: 1,
  ...o,
});
const workspace = (): Workspace => ({
  workspace_id: "ws-1",
  project_id: "proj-1",
  kind: "worktree",
  status: "active",
  branch_name: "b",
  worktree_path: "/wt/b",
  base_branch: "main",
  created_at: 1,
  updated_at: 1,
});
const thread = (o: Partial<Thread> = {}): Thread => ({
  thread_id: "thread-1",
  project_id: "proj-1",
  workspace_id: "ws-1",
  title: "Auth refactor",
  status: "idle",
  provider: "codex",
  provider_session_id: null,
  model: "codex-m1",
  reasoning_effort: "medium",
  permission_mode: "supervised",
  interaction_mode: "normal",
  queue_held: false,
  last_event_seq: 0,
  updated_at: 1,
  ...o,
});

type FakeClient = {
  hostId: string;
  store: BraidStoreApi;
  submit: Mock<(c: unknown) => Promise<unknown>>;
  subscribeThread: ReturnType<typeof vi.fn>;
  reconnect: ReturnType<typeof vi.fn>;
  http: Record<string, ReturnType<typeof vi.fn>>;
};
function createFakeClient(): FakeClient {
  const store = createBraidStore();
  let seq = 10;
  const submit = vi.fn(async (command: unknown) => {
    const r = asRecord(command);
    const method = String(r?.method ?? "");
    if (method === "thread_create") {
      const created = thread({
        project_id: String(r?.project_id ?? "proj-1"),
        title: String(r?.title ?? "Auth refactor"),
        provider: "codex",
        model: "codex-m1",
      });
      store.applyEvent(HOST_ID, {
        seq: seq++,
        stream_id: HOST_ID,
        event: {
          type: "thread_created",
          thread: created,
        } as EventEnvelope["event"],
      });
      return {
        command_id: String(r?.command_id ?? "cmd-1"),
        status: "accepted",
        data: created,
        error: null,
      };
    }
    return {
      command_id: r?.command_id ?? "cmd-1",
      status: "accepted",
      data: null,
      error: null,
    };
  });
  return {
    hostId: HOST_ID,
    store,
    submit,
    subscribeThread: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    http: {
      health: vi.fn(async () => ({
        status: "ok",
        version: "0.1.0",
        protocol_version: 1,
        host_id: HOST_ID,
      })),
      listProjects: vi.fn(async () => [] as Project[]),
      createProject: vi.fn(async () => project()),
      getProjectDefaults: vi.fn(async () => ({
        default_projects_dir: "/Users/dev/BraidProjects",
      })),
      initProject: vi.fn(async (request: { name: string }) =>
        project({ project_id: "proj-created", name: request.name }),
      ),
      getNoProject: vi.fn(async () => null as Project | null),
      ensureNoProject: vi.fn(async () =>
        project({
          project_id: "no-project",
          name: "No Project",
          root_path: "/work/no-project",
        }),
      ),
      updateProject: vi.fn(async (id: string, patch: AnyRecord) => ({
        ...project(),
        project_id: id,
        ...patch,
      })),
      listThreads: vi.fn(async () => [] as Thread[]),
      listWorkspaces: vi.fn(async () => [workspace()]),
      listTurns: vi.fn(async () => [] as Turn[]),
      listCheckpoints: vi.fn(async () => [] as CheckpointRecord[]),
      listPtySessions: vi.fn(async () => [] as PtySessionInfo[]),
      closePtySession: vi.fn(async () => undefined),
      getDiff: vi.fn(
        async () =>
          ({
            files: [],
            patches: [],
            next_cursor: null,
            has_more: false,
          }) as PaginatedDiffResponse,
      ),
      listQuickActions: vi.fn(
        async () =>
          ({
            workspace_id: "ws-1",
            actions: [],
            warnings: [],
            pending_approvals: [],
          }) as QuickActionsResponse,
      ),
      createPtySession: vi.fn(
        async () =>
          ({ session_id: "pty-1", status: "running" }) as PtySessionInfo,
      ),
      listAttachments: vi.fn(async () => [] as AttachmentInfo[]),
      uploadAttachment: vi.fn(
        async (file: File) =>
          ({
            attachment_id: "att-1",
            thread_id: "thread-1",
            name: file.name,
            mime_type: file.type || "application/octet-stream",
            size_bytes: file.size,
            sha256: "a".repeat(64),
            created_at: 1,
          }) as AttachmentInfo,
      ),
      getAttachment: vi.fn(async () => new Blob(["x"])),
      getWorkspaceFile: vi.fn(async () => new Blob(["x"])),
      getProjectFile: vi.fn(async () => new Blob(["x"])),
      listFs: vi.fn(async () => ({
        current_path: "/work/braid",
        parent_path: null,
        roots: ["/work/braid"],
        entries: [],
      })),
      getBlob: vi.fn(async () => new Blob(["x"])),
      pair: vi.fn(async () => ({
        token: "t",
        token_id: "t1",
        device_name: "browser",
      })),
    },
  };
}
const renderApp = (client: FakeClient) =>
  render(
    <AppProviders>
      <App client={client as unknown as AppClient} />
    </AppProviders>,
  );

describe("CommandPalette component", () => {
  afterEach(() => cleanup());

  it("opens with focused input, shows groups, filters case-insensitively, ArrowDown+Enter runs highlighted once and closes", async () => {
    const user = userEvent.setup();
    const runA = vi.fn();
    const runB = vi.fn();
    const items = [
      { id: "new-thread", label: "New thread", group: "Actions", run: runA },
      {
        id: "open-settings",
        label: "Open settings",
        group: "Actions",
        keywords: ["preferences"],
        run: runB,
      },
      {
        id: "open-project",
        label: "Open project braid",
        group: "Projects",
        run: vi.fn(),
      },
    ];
    const onOpenChange = vi.fn();
    const { rerender } = render(
      <div>
        <button type="button">Outside</button>
        <CommandPalette
          open={false}
          onOpenChange={onOpenChange}
          items={items}
        />
      </div>,
    );
    const outside = screen.getByRole("button", { name: "Outside" });
    act(() => {
      outside.focus();
    });
    rerender(
      <div>
        <button type="button">Outside</button>
        <CommandPalette open={true} onOpenChange={onOpenChange} items={items} />
      </div>,
    );

    const dialog = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    const input = within(dialog).getByRole("combobox", {
      name: "Search commands",
    });
    await waitFor(() => expect(input).toHaveFocus());
    expect(input).toHaveAttribute("aria-autocomplete", "list");
    expect(input).toHaveAttribute("aria-controls", "command-palette-list");
    const listbox = within(dialog).getByRole("listbox", { name: "Commands" });
    expect(listbox).toHaveAttribute("id", "command-palette-list");
    // visible groups and options
    expect(within(dialog).getByText("Actions")).toBeInTheDocument();
    expect(within(dialog).getByText("Projects")).toBeInTheDocument();
    expect(
      within(dialog).getByRole("option", { name: "New thread" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("option", { name: "Open project braid" }),
    ).toBeInTheDocument();

    // case-insensitive filter: SET matches Open settings
    await user.type(input, "SET");
    expect(
      within(dialog).getByRole("option", { name: "Open settings" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("option", { name: "New thread" }),
    ).not.toBeInTheDocument();
    expect(within(dialog).queryByText("Projects")).not.toBeInTheDocument();

    // ArrowDown+Enter executes exactly one highlighted item and closes
    await user.keyboard("{ArrowDown}{Enter}");
    expect(runB).toHaveBeenCalledTimes(1);
    expect(runA).not.toHaveBeenCalled();
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("Escape closes and restores focus; click executes once", async () => {
    const user = userEvent.setup();
    const run = vi.fn();
    const items = [{ id: "s", label: "Open settings", group: "Actions", run }];
    const onOpenChange = vi.fn();
    const { rerender } = render(
      <div>
        <button type="button">Trigger</button>
        <CommandPalette
          open={false}
          onOpenChange={onOpenChange}
          items={items}
        />
      </div>,
    );
    const trigger = screen.getByRole("button", { name: "Trigger" });
    act(() => {
      trigger.focus();
    });

    // open then click
    rerender(
      <div>
        <button type="button">Trigger</button>
        <CommandPalette open={true} onOpenChange={onOpenChange} items={items} />
      </div>,
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.click(
      within(dialog).getByRole("option", { name: "Open settings" }),
    );
    expect(run).toHaveBeenCalledTimes(1);
    expect(onOpenChange).toHaveBeenCalledWith(false);

    // open then Escape restores focus
    onOpenChange.mockClear();
    rerender(
      <div>
        <button type="button">Trigger</button>
        <CommandPalette open={true} onOpenChange={onOpenChange} items={items} />
      </div>,
    );
    const dialog2 = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    expect(
      within(dialog2).getByRole("combobox", { name: "Search commands" }),
    ).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(onOpenChange).toHaveBeenCalledWith(false);
    rerender(
      <div>
        <button type="button">Trigger</button>
        <CommandPalette
          open={false}
          onOpenChange={onOpenChange}
          items={items}
        />
      </div>,
    );
    expect(trigger).toHaveFocus();
  });

  it("shows No results with no options and Enter executes nothing", async () => {
    const user = userEvent.setup();
    const run = vi.fn();
    render(
      <CommandPalette
        open={true}
        onOpenChange={vi.fn()}
        items={[{ id: "a", label: "Alpha", group: "Actions", run }]}
      />,
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(dialog).getByRole("combobox", { name: "Search commands" }),
      "zzz",
    );
    expect(within(dialog).getByText("No results")).toBeVisible();
    expect(within(dialog).queryAllByRole("option")).toHaveLength(0);
    await user.keyboard("{Enter}");
    expect(run).not.toHaveBeenCalled();
  });
});

describe("buildPaletteItems", () => {
  it("returns representative grouped items with gating and each run calls its injected handler once", () => {
    const calls: string[] = [];
    const handlers: Record<string, () => void> = new Proxy(
      {} as Record<string, () => void>,
      {
        get: (_t, prop) => () => {
          calls.push(String(prop));
        },
      },
    );
    const items = buildPaletteItems({
      capabilities: { supports_pr_sync: true, supports_issue_sync: false },
      projects: [{ project_id: "p1", name: "braid" }],
      threads: [{ thread_id: "t1", title: "Auth refactor" }],
      hosts: [{ hostId: "h1", displayName: "Mac Studio" }],
      handlers,
    });
    const byLabel = new Map(items.map((i) => [i.label, i]));

    for (const name of [
      "New thread",
      "Add project",
      "Open settings",
      "Open approvals",
    ]) {
      expect(byLabel.get(name)?.group).toBe("Actions");
    }
    expect(byLabel.get("Usage")?.group).toBe("Navigate");
    expect(byLabel.get("Pull requests")?.group).toBe("Navigate");
    expect(byLabel.has("Issues")).toBe(false); // capability gated
    expect(byLabel.has("Open Terminal")).toBe(false); // no PTY -> gated/absent in this context
    expect(byLabel.get("Open Files")?.group).toBe("Navigate");
    expect(byLabel.get("Open Diff")?.group).toBe("Navigate");
    expect(byLabel.get("Open Quick actions")?.group).toBe("Navigate");
    expect(byLabel.get("Open project braid")?.group).toBe("Projects");
    expect(byLabel.get("Open thread Auth refactor")?.group).toBe("Threads");
    expect(byLabel.get("Switch to Mac Studio")?.group).toBe("Hosts");

    const before = calls.length;
    for (const item of items) item.run();
    expect(calls.length - before).toBe(items.length);
    expect(new Set(calls).size).toBe(calls.length);
  });
});

describe("App command palette integration", () => {
  afterEach(() => cleanup());

  it("Mod+K opens with input focused (including editable focus); settings+Enter opens Settings; zzz+Enter does nothing", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    const composer = await screen.findByRole("textbox", { name: "Message" });
    act(() => {
      composer.focus();
    });

    await user.keyboard("{Meta>}k{/Meta}");
    const dialog = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    const input = within(dialog).getByRole("combobox", {
      name: "Search commands",
    });
    expect(input).toHaveFocus();

    await user.type(input, "settings");
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(
        screen.getByRole("dialog", { name: "Settings" }),
      ).toBeInTheDocument(),
    );
    expect(
      screen.queryByRole("dialog", { name: "Command palette" }),
    ).not.toBeInTheDocument();

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Settings" }),
      ).not.toBeInTheDocument(),
    );

    await user.keyboard("{Meta>}k{/Meta}");
    const dialog2 = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    const input2 = within(dialog2).getByRole("combobox", {
      name: "Search commands",
    });
    const submitCount = client.submit.mock.calls.length;
    await user.type(input2, "zzz");
    await user.keyboard("{Enter}");
    expect(client.submit.mock.calls.length).toBe(submitCount);
    expect(
      screen.getByRole("dialog", { name: "Command palette" }),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("dialog", { name: "Command palette" })).getByText(
        "No results",
      ),
    ).toBeVisible();
  });

  it("Mod+K does nothing while Settings, Approvals or New Project dialog is open", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });

    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    await screen.findByRole("dialog", { name: "Settings" });
    await user.keyboard("{Meta>}k{/Meta}");
    expect(
      screen.queryByRole("dialog", { name: "Command palette" }),
    ).not.toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Settings" }),
      ).not.toBeInTheDocument(),
    );

    await user.click(
      within(sidebar).getByRole("button", { name: "Approvals" }),
    );
    await screen.findByRole("dialog", { name: "Approval inbox" });
    await user.keyboard("{Meta>}k{/Meta}");
    expect(
      screen.queryByRole("dialog", { name: "Command palette" }),
    ).not.toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Approval inbox" }),
      ).not.toBeInTheDocument(),
    );

    await user.click(
      within(sidebar).getByRole("button", { name: "Add project" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    expect(
      within(dialog).getByRole("listbox", { name: "Sources" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("option", { name: "New project" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("option", { name: "Local folder" }),
    ).toBeInTheDocument();
    await user.keyboard("{Meta>}k{/Meta}");
    expect(
      screen.queryByRole("dialog", { name: "Command palette" }),
    ).not.toBeInTheDocument();
  });

  it("project/thread items navigate and NEW THREAD matches case-insensitively creating exactly one thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([
      project(),
      project({
        project_id: "proj-2",
        name: "other",
        root_path: "/work/other",
      }),
    ]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1"
        ? [thread({ thread_id: "thread-a", title: "Alpha" })]
        : [
            thread({
              thread_id: "thread-b",
              project_id: "proj-2",
              workspace_id: "ws-2",
              title: "Beta",
            }),
          ],
    );
    renderApp(client);
    await screen.findByRole("complementary", { name: /projects/i });

    await user.keyboard("{Meta>}k{/Meta}");
    let dialog = await screen.findByRole("dialog", { name: "Command palette" });
    await user.type(
      within(dialog).getByRole("combobox", { name: "Search commands" }),
      "Beta",
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Command palette" }),
      ).not.toBeInTheDocument(),
    );
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Beta"),
    ).toBeInTheDocument();

    // Project item navigates home with that project as the composer target.
    await user.keyboard("{Meta>}k{/Meta}");
    dialog = await screen.findByRole("dialog", { name: "Command palette" });
    await user.type(
      within(dialog).getByRole("combobox", { name: "Search commands" }),
      "Open project other",
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Command palette" }),
      ).not.toBeInTheDocument(),
    );
    expect(
      screen.getByRole("button", { name: /^project$/i }).textContent,
    ).toContain("other");

    const before = client.submit.mock.calls.filter(
      (c) => (c[0] as AnyRecord)?.method === "thread_create",
    ).length;
    await user.keyboard("{Meta>}k{/Meta}");
    dialog = await screen.findByRole("dialog", { name: "Command palette" });
    await user.type(
      within(dialog).getByRole("combobox", { name: "Search commands" }),
      "NEW THREAD",
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(
        client.submit.mock.calls.filter(
          (c) => (c[0] as AnyRecord)?.method === "thread_create",
        ).length,
      ).toBe(before + 1),
    );
    expect(
      client.submit.mock.calls.filter(
        (c) => (c[0] as AnyRecord)?.method === "thread_create",
      ).length,
    ).toBe(before + 1);
  });
});

describe("Step 4 command palette Add project entry", () => {
  afterEach(() => cleanup());

  it("Add project option opens the unified Sources modal on the Sources view", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);

    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "Search commands" }),
      "Add project",
    );
    await user.keyboard("{Enter}");

    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    expect(
      within(dialog).getByRole("combobox", { name: "Search sources" }),
    ).toHaveAttribute("placeholder", "Search...");
    const sources = within(dialog).getByRole("listbox", { name: "Sources" });
    expect(
      within(sources).getByRole("option", { name: "New project" }),
    ).toBeInTheDocument();
    expect(
      within(sources).getByRole("option", { name: "Local folder" }),
    ).toBeInTheDocument();
    for (const label of [
      "↑ ↓ Navigate",
      "Enter Select",
      "Backspace Back",
      "Esc Close",
    ]) {
      expect(dialog, label).toHaveTextContent(label);
    }
    expect(
      screen.queryByRole("dialog", { name: "Command palette" }),
    ).toBeNull();
  });
});
