import { createBraidStore } from "@braid/client-runtime";
import type {
  ActionApproval,
  Activity,
  Approval,
  AuthTokenInfo,
  CommitMessageResponse,
  EventEnvelope,
  FsListResponse,
  HealthResponse,
  HostCapabilities,
  HostDescriptor,
  Project,
  PullRequestRecord,
  Thread,
  Turn,
  Workspace,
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
import { type ComponentType, useEffect, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import type { HostApprovalItem, HostSwitcherHost } from "../features/hosts";
import { ProjectSidebar } from "../features/projects/ProjectSidebar";
import { TerminalPane, WorkbenchPanel } from "../features/review";
import { Composer } from "../features/thread/Composer";
import { ThreadListColumn } from "../features/thread/ThreadListColumn";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";
import { getPlatform, type TrayAction, type TrayMenuModel } from "../platform";

type AppProps = Parameters<typeof App>[0];
type HostsModule = typeof import("../features/hosts");

/** Probe the barrel at runtime so a missing feature fails its own test only. */
async function loadHosts(): Promise<HostsModule> {
  const glob = (
    import.meta as ImportMeta & {
      glob: (pattern: string) => Record<string, () => Promise<unknown>>;
    }
  ).glob("../features/hosts/index.ts");
  const load = glob["../features/hosts/index.ts"];
  if (!load) {
    throw new Error("hosts barrel is missing");
  }
  return (await load()) as HostsModule;
}

const platformHarness = vi.hoisted(() => ({
  mode: "tauri" as "tauri" | "web",
  pickDirectory: vi.fn(async (): Promise<string | null> => null),
  updateTrayBadge: vi.fn(),
  updateTrayMenu: vi.fn(async () => undefined),
  revealInFileManager: vi.fn(async () => undefined),
  onTrayAction: vi.fn(async (listener: (action: TrayAction) => void) => {
    platformHarness.trayListener = listener;
    return () => {
      platformHarness.trayListener = null;
    };
  }),
  trayListener: null as ((action: TrayAction) => void) | null,
}));

vi.mock("../platform", () => ({
  get platformMode() {
    return platformHarness.mode;
  },
  getPlatform: vi.fn(async () => ({
    mode: platformHarness.mode,
    getLocalHostEndpoint: vi.fn(async () => ({
      base_url: "http://127.0.0.1:1",
      ws_url: "ws://127.0.0.1:1",
    })),
    pickDirectory: platformHarness.pickDirectory,
    openInExternalEditor: vi.fn(async () => undefined),
    revealInFileManager: platformHarness.revealInFileManager,
    windowControl: vi.fn(async () => undefined),
    updateTrayBadge: platformHarness.updateTrayBadge,
    updateTrayMenu: platformHarness.updateTrayMenu,
    onTrayAction: platformHarness.onTrayAction,
  })),
}));

/** Accepts either `(hostId, approval)` or a single descriptor object. */
function callIdentifies(call: unknown[] | undefined, needle: string): boolean {
  return Boolean(
    call?.some((arg) => {
      if (typeof arg === "string") return arg.includes(needle);
      if (arg && typeof arg === "object") {
        return JSON.stringify(arg).includes(needle);
      }
      return false;
    }),
  );
}

/** Opens the composer Host popover from the Braid home draft. */
async function openHostPopover(): Promise<void> {
  const home = screen.queryByRole("button", { name: "Braid home" });
  if (home) fireEvent.click(home);
  const trigger = await screen.findByRole("button", { name: /switch host:/i });
  fireEvent.click(trigger);
}

/** Opens a seeded sidebar row so thread-only wiring becomes reachable. */
async function openThread(title: string): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: title }));
  await screen.findByRole("region", { name: "Thread workspace" });
}

function approval(approvalId: string): Approval {
  return {
    approval_id: approvalId,
    thread_id: "thread-1",
    turn_id: "turn-1",
    kind: "tool_approval",
    status: "pending",
    request: { tool_name: "shell", command: "echo ok", payload: null },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
  };
}

function token(tokenId: string, deviceName: string): AuthTokenInfo {
  return {
    token_id: tokenId,
    device_name: deviceName,
    created_at: 1,
    last_used_at: 2,
    revoked_at: null,
  };
}

function switcherHosts(): HostSwitcherHost[] {
  return [
    {
      hostId: "local-host",
      displayName: "Local Workstation",
      kind: "local_embedded",
      status: "connected",
      pendingApprovals: 0,
      enabled: true,
    },
    {
      hostId: "remote-1",
      displayName: "Remote One",
      kind: "remote_headless",
      status: "reconnecting",
      rttMs: 142,
      pendingApprovals: 1,
      enabled: true,
    },
    {
      hostId: "remote-2",
      displayName: "Remote Two",
      kind: "remote_headless",
      status: "incompatible",
      pendingApprovals: 3,
      enabled: true,
    },
  ];
}

function createFakeClient() {
  const store = createBraidStore();
  const listeners = new Set<(envelope: EventEnvelope) => void>();
  const health: HealthResponse = {
    status: "ok",
    version: "0.1.0",
    protocol_version: 1,
    host_id: "local-host",
  };
  return {
    hostId: "local-host",
    store,
    submit: vi.fn(async (_command: unknown) => ({
      command_id: "cmd-1",
      status: "accepted",
      data: null,
      error: null,
    })),
    subscribeThread: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    onEvent: (listener: (envelope: EventEnvelope) => void) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    http: {
      health: vi.fn(async () => health),
      listFs: vi.fn(
        async (_path?: string): Promise<FsListResponse> => ({
          current_path: "",
          roots: [],
          entries: [],
        }),
      ),
      listProjects: vi.fn(async () => [] as Project[]),
      createProject: vi.fn(async () => ({
        project_id: "proj-1",
        name: "braid",
        root_path: "/work/braid",
        default_branch: "main",
        created_at: 1,
        updated_at: 1,
      })),
      getProjectDefaults: vi.fn(async () => ({
        default_projects_dir: "/Users/dev/BraidProjects",
      })),
      initProject: vi.fn(async (request: { name: string }) => ({
        project_id: "proj-created",
        name: request.name,
        root_path: `/Users/dev/BraidProjects/${request.name}`,
        default_branch: "main",
        created_at: 1,
        updated_at: 1,
      })),
      listThreads: vi.fn(async () => [] as Thread[]),
      listWorkspaces: vi.fn(async () => []),
      listTurns: vi.fn(async () => [] as Turn[]),
      listCheckpoints: vi.fn(async () => []),
      getBlob: vi.fn(async () => new Blob(["blob"])),
      getDiff: vi.fn(async () => ({
        files: [],
        patches: [],
        next_cursor: null,
        has_more: false,
      })),
      listQuickActions: vi.fn(async () => ({
        workspace_id: "ws-1",
        actions: [],
        warnings: [],
        pending_approvals: [],
      })),
      createPtySession: vi.fn(async () => ({
        session_id: "pty-1",
        status: "running" as const,
      })),
      listAttachments: vi.fn(async () => []),
      uploadAttachment: vi.fn(async () => {
        throw new Error("unused");
      }),
      getAttachment: vi.fn(async () => new Blob(["attachment"])),
      listPtySessions: vi.fn(async () => []),
      closePtySession: vi.fn(async () => undefined),
      pair: vi.fn(async () => ({
        token: "unused",
        token_id: "tok-1",
        device_name: "browser",
      })),
    },
  };
}

describe("multi-host and phase 3 workbench", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
  });

  it("host_switcher_lists_local_and_remote_hosts_with_status_and_badges", async () => {
    const { HostSwitcher } = await loadHosts();
    const onSelect = vi.fn();
    const onAdd = vi.fn();
    const onEdit = vi.fn();
    const onToggle = vi.fn();
    const onRemove = vi.fn();

    render(
      <HostSwitcher
        hosts={switcherHosts()}
        activeHostId="local-host"
        onSelect={onSelect}
        onAdd={onAdd}
        onEdit={onEdit}
        onToggle={onToggle}
        onRemove={onRemove}
      />,
    );

    const switcher = screen.getByTestId("host-switcher");
    expect(within(switcher).getByText("Local Workstation")).toBeInTheDocument();
    expect(within(switcher).getByText("Local")).toBeInTheDocument();
    expect(within(switcher).getByText("Remote One")).toBeInTheDocument();
    expect(within(switcher).getAllByText("Remote").length).toBeGreaterThan(0);
    expect(within(switcher).getByText("Remote Two")).toBeInTheDocument();
    expect(within(switcher).getByText(/reconnecting/i)).toBeInTheDocument();
    expect(within(switcher).getByText(/incompatible/i)).toBeInTheDocument();
    expect(within(switcher).getByText(/142\s*ms/i)).toBeInTheDocument();
    expect(within(switcher).getByText(/upgrade/i)).toBeInTheDocument();
    expect(
      within(switcher).getAllByText(/3(\s+pending)?|pending[^\d]*3/i).length,
    ).toBeGreaterThan(0);

    fireEvent.click(within(switcher).getByText("Remote Two"));
    expect(onSelect).toHaveBeenCalled();
    expect(callIdentifies(onSelect.mock.calls[0], "remote-2")).toBe(true);

    fireEvent.click(within(switcher).getByRole("button", { name: /add/i }));
    expect(onAdd).toHaveBeenCalled();

    for (const [pattern, callback] of [
      [/edit/i, onEdit],
      [/toggle|enable|disable/i, onToggle],
      [/remove|delete/i, onRemove],
    ] as const) {
      const buttons = within(switcher).getAllByRole("button", {
        name: pattern,
      });
      fireEvent.click(buttons[1]);
      expect(callback).toHaveBeenCalled();
      expect(callIdentifies(callback.mock.calls[0], "remote-2")).toBe(true);
    }
  });

  it("global_approval_inbox_shows_total_and_actions", async () => {
    const { GlobalApprovalInbox } = await loadHosts();
    const onApprove = vi.fn();
    const onReject = vi.fn();
    const onJump = vi.fn();
    const approvals = [
      { hostId: "remote-alpha", approval: approval("approval-a") },
      { hostId: "remote-beta", approval: approval("approval-b") },
    ];

    render(
      <GlobalApprovalInbox
        approvals={approvals}
        onApprove={onApprove}
        onReject={onReject}
        onJump={onJump}
      />,
    );

    expect(
      screen
        .getAllByText(/approvals?/i)
        .some((element) => /2/.test(element.textContent ?? "")),
    ).toBe(true);
    expect(screen.getByText(/remote-alpha/i)).toBeInTheDocument();
    expect(screen.getByText(/remote-beta/i)).toBeInTheDocument();

    fireEvent.click(screen.getAllByRole("button", { name: /approve/i })[0]);
    expect(callIdentifies(onApprove.mock.calls[0], "remote-alpha")).toBe(true);
    expect(callIdentifies(onApprove.mock.calls[0], "approval-a")).toBe(true);

    fireEvent.click(screen.getAllByRole("button", { name: /reject/i })[1]);
    expect(callIdentifies(onReject.mock.calls[0], "remote-beta")).toBe(true);
    expect(callIdentifies(onReject.mock.calls[0], "approval-b")).toBe(true);

    fireEvent.click(screen.getAllByRole("button", { name: /jump/i })[1]);
    expect(callIdentifies(onJump.mock.calls[0], "remote-beta")).toBe(true);
    expect(callIdentifies(onJump.mock.calls[0], "approval-b")).toBe(true);
  });

  it("host_settings_lists_devices_and_exports_diagnostics", async () => {
    const { HostSettingsDialog } = await loadHosts();
    const onRevoke = vi.fn();
    const onExportDiagnostics = vi.fn();
    const onClose = vi.fn();

    render(
      <HostSettingsDialog
        open
        tokens={[token("token-1", "MacBook Pro"), token("token-2", "iPhone")]}
        onRevoke={onRevoke}
        onExportDiagnostics={onExportDiagnostics}
        onClose={onClose}
      />,
    );

    expect(screen.getByText("MacBook Pro")).toBeInTheDocument();
    expect(screen.getByText("iPhone")).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: /revoke/i })[1]);
    expect(onRevoke).toHaveBeenCalledWith("token-2");
    fireEvent.click(
      screen.getByRole("button", { name: /export diagnostics/i }),
    );
    expect(onExportDiagnostics).toHaveBeenCalled();
  });

  it("app_syncs_tray_badge_and_hides_multi_host_ui_in_browser_mode", async () => {
    const client = createFakeClient();
    const listeners = new Set<() => void>();
    let total = 2;
    const hosts = switcherHosts();
    const manager = {
      hosts: () => hosts,
      totalPendingApprovals: () => total,
      onUpdate: (listener: () => void) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    };
    const props = { client, manager } as unknown as AppProps;

    const mounted = render(
      <AppProviders>
        <App {...props} />
      </AppProviders>,
    );

    expect(await screen.findByTestId("host-switcher")).toBeInTheDocument();
    await waitFor(() =>
      expect(platformHarness.updateTrayBadge).toHaveBeenCalledWith(2),
    );

    total = 0;
    act(() => {
      for (const listener of listeners) listener();
    });
    await waitFor(() =>
      expect(platformHarness.updateTrayBadge).toHaveBeenCalledWith(null),
    );

    mounted.unmount();
    platformHarness.mode = "web";
    render(
      <AppProviders>
        <App {...props} />
      </AppProviders>,
    );
    expect(screen.queryByTestId("host-switcher")).not.toBeInTheDocument();
  });

  it("app_settings_button_revokes_devices_and_exports_diagnostics", async () => {
    const base = createFakeClient();
    const listTokens = vi.fn(async () => [
      token("token-1", "MacBook Pro"),
      token("token-2", "iPhone"),
    ]);
    const revokeToken = vi.fn(async () => undefined);
    const downloadDiagnostics = vi.fn(async () => ({
      blob: new Blob(["diagnostics"]),
      filename: "diagnostics.json",
    }));
    const client = {
      ...base,
      http: { ...base.http, listTokens, revokeToken, downloadDiagnostics },
    } as unknown as AppProps["client"];
    const manager = {
      hosts: () => [],
      totalPendingApprovals: () => 0,
      onUpdate: () => () => undefined,
    };
    const props = { client, manager } as unknown as AppProps;

    render(
      <AppProviders>
        <App {...props} />
      </AppProviders>,
    );

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    const settingsDialog = screen.getByRole("dialog");
    expect(
      within(settingsDialog).getByRole("heading", { name: "Devices" }),
    ).toBeInTheDocument();
    expect(
      within(settingsDialog).getByRole("heading", { name: "Diagnostics" }),
    ).toBeInTheDocument();
    expect(await screen.findByText("MacBook Pro")).toBeInTheDocument();
    expect(screen.getByText("iPhone")).toBeInTheDocument();

    fireEvent.click(screen.getAllByRole("button", { name: /revoke/i })[1]);
    await waitFor(() => expect(revokeToken).toHaveBeenCalledWith("token-2"));

    fireEvent.click(
      screen.getByRole("button", { name: /export diagnostics/i }),
    );
    await waitFor(() => expect(downloadDiagnostics).toHaveBeenCalled());
  });

  it("app_approval_inbox_approves_a_remote_host_approval", async () => {
    const client = createFakeClient();
    const item = { hostId: "remote-1", approval: approval("approval-r1") };
    const respondApproval = vi.fn(async () => undefined);
    const manager = {
      hosts: () => [
        {
          hostId: "remote-1",
          displayName: "Remote One",
          kind: "remote_headless",
          status: "connected",
          pendingApprovals: 1,
          enabled: true,
        },
      ],
      totalPendingApprovals: () => 1,
      onUpdate: () => () => undefined,
      pendingApprovals: () => [item],
      respondApproval,
      selectHost: vi.fn(),
    };
    const props = { client, manager } as unknown as AppProps;

    render(
      <AppProviders>
        <App {...props} />
      </AppProviders>,
    );

    await openHostPopover();
    const switcher = screen.getByTestId("host-switcher");
    fireEvent.click(
      await within(switcher).findByRole("button", { name: /approvals/i }),
    );
    expect(await screen.findByText(/remote-1/i)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /approve/i }));
    await waitFor(() =>
      expect(callIdentifies(respondApproval.mock.calls[0], "remote-1")).toBe(
        true,
      ),
    );
    expect(callIdentifies(respondApproval.mock.calls[0], "approval-r1")).toBe(
      true,
    );
  });
});

// Tray menu publication and action routing: the workbench owns the bounded,
// credential-free model and maps shell actions onto existing workbench panes.

type TrayHarness = {
  client: AppProps["client"];
  manager: AppProps["manager"];
  selectHost: ReturnType<typeof vi.fn>;
  total: { value: number };
  notify: () => void;
  listRecentThreads: ReturnType<typeof vi.fn>;
  listTokens: ReturnType<typeof vi.fn>;
};

function trayProject(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function trayThread(
  threadId: string,
  projectId: string,
  title: string,
): Thread {
  return phase3Thread({ thread_id: threadId, project_id: projectId, title });
}

function lastTrayModel(): TrayMenuModel {
  const calls = platformHarness.updateTrayMenu.mock.calls as unknown[][];
  const last = calls[calls.length - 1];
  if (!last) {
    throw new Error("updateTrayMenu was never called");
  }
  return last[0] as TrayMenuModel;
}

function createTrayHarness(
  options: { recentReject?: boolean } = {},
): TrayHarness {
  const base = createFakeClient();
  const alpha = trayProject("p1", "Alpha");
  const beta = trayProject("p2", "Beta");
  const alphaThread = trayThread("thread-alpha", "p1", "Alpha thread");
  const betaThread = trayThread("thread-beta", "p2", "Beta thread");
  const longThread = trayThread("thread-long", "p2", "L".repeat(200));
  const listRecentThreads = vi.fn(async () => {
    if (options.recentReject) {
      throw new Error("404 recent threads unavailable");
    }
    return [alphaThread, longThread];
  });
  const listTokens = vi.fn(async () => [token("token-1", "MacBook Pro")]);
  const client = {
    ...base,
    http: {
      ...base.http,
      listProjects: vi.fn(async () => [alpha, beta]),
      listThreads: vi.fn(async (projectId: string) =>
        projectId === "p2" ? [betaThread, longThread] : [alphaThread],
      ),
      listRecentThreads,
      listTokens,
    },
  } as unknown as AppProps["client"];

  const listeners = new Set<() => void>();
  const total = { value: 2 };
  const selectHost = vi.fn();
  const manager = {
    hosts: () => [
      {
        hostId: "local-host",
        displayName: "Local Workstation",
        kind: "local_embedded",
        status: "connected",
        pendingApprovals: total.value,
        enabled: true,
      },
      {
        hostId: "remote-failed",
        displayName: "Failed Peer",
        kind: "remote_headless",
        status: "offline",
        pendingApprovals: 0,
        enabled: true,
        credentialError: "credential exchange failed",
      },
    ],
    totalPendingApprovals: () => total.value,
    onUpdate: (listener: () => void) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    activeHostId: () => "local-host",
    selectHost,
    pendingApprovals: () => [
      { hostId: "remote-1", approval: approval("approval-tray") },
    ],
  } as unknown as AppProps["manager"];

  return {
    client,
    manager,
    selectHost,
    total,
    notify: () => {
      for (const listener of listeners) listener();
    },
    listRecentThreads,
    listTokens,
  };
}

function renderTrayApp(h: TrayHarness) {
  return render(
    <AppProviders>
      <App client={h.client} manager={h.manager} />
    </AppProviders>,
  );
}

describe("workbench tray publication and action routing", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
  });

  it("app_publishes_bounded_tray_model_and_republishes_while_hidden", async () => {
    const h = createTrayHarness();
    renderTrayApp(h);

    await waitFor(() =>
      expect(platformHarness.updateTrayMenu).toHaveBeenCalled(),
    );
    const first = lastTrayModel();
    expect(first.totalPendingApprovals).toBe(2);
    expect(first.hosts.find((row) => row.hostId === "local-host")).toEqual(
      expect.objectContaining({ active: true, enabled: true }),
    );
    expect(first.hosts.find((row) => row.hostId === "remote-failed")).toEqual(
      expect.objectContaining({ enabled: false }),
    );
    expect(first.recentThreads).toHaveLength(2);
    expect(first.recentThreads.map((row) => row.projectName)).toEqual(
      expect.arrayContaining(["Alpha", "Beta"]),
    );
    const long = first.recentThreads.find(
      (row) => row.threadId === "thread-long",
    );
    expect(long?.title.length).toBeLessThanOrEqual(60);
    expect(long?.title.endsWith("…")).toBe(true);
    expect(h.listRecentThreads).toHaveBeenCalledWith(8);

    const before = platformHarness.updateTrayMenu.mock.calls.length;
    h.total.value = 1;
    act(() => {
      h.notify();
    });
    await waitFor(() => {
      const calls = platformHarness.updateTrayMenu.mock.calls as unknown[][];
      expect(calls.length).toBeGreaterThan(before);
      expect(
        (calls[calls.length - 1][0] as TrayMenuModel).totalPendingApprovals,
      ).toBe(1);
    });
  });

  it("app_routes_tray_actions_to_inbox_hosts_settings_add_host_and_thread", async () => {
    const h = createTrayHarness();
    renderTrayApp(h);
    await waitFor(() => expect(platformHarness.trayListener).not.toBeNull());

    act(() => {
      platformHarness.trayListener?.({ kind: "approvals_open" });
    });
    expect(
      await screen.findByRole("region", { name: "Approval inbox" }),
    ).toBeInTheDocument();
    expect(h.selectHost).not.toHaveBeenCalled();

    act(() => {
      platformHarness.trayListener?.({ kind: "host", hostId: "remote-1" });
    });
    expect(h.selectHost).toHaveBeenCalledWith("remote-1");

    act(() => {
      platformHarness.trayListener?.({ kind: "settings" });
    });
    expect(await screen.findByText("MacBook Pro")).toBeInTheDocument();
    expect(h.listTokens).toHaveBeenCalled();

    act(() => {
      platformHarness.trayListener?.({ kind: "add_host" });
    });
    const addDialog = (await screen.findAllByRole("dialog")).find((node) =>
      within(node).queryByLabelText(/pairing code/i),
    );
    expect(addDialog).toBeDefined();
    expect(
      within(addDialog as HTMLElement).getByText("Add remote host"),
    ).toBeInTheDocument();
    expect(
      within(addDialog as HTMLElement).getByLabelText(/pairing code/i),
    ).toBeInTheDocument();

    act(() => {
      platformHarness.trayListener?.({
        kind: "thread",
        hostId: "local-host",
        projectId: "p2",
        threadId: "thread-beta",
      });
    });
    const pane = screen.getByRole("region", { name: "Thread workspace" });
    await waitFor(() =>
      expect(within(pane).getByText("Beta thread")).toBeInTheDocument(),
    );

    const before = screen.getByRole("region", {
      name: "Thread workspace",
    }).textContent;
    act(() => {
      for (const kind of ["open", "about", "quit"] as const) {
        platformHarness.trayListener?.({ kind });
      }
    });
    expect(
      screen.getByRole("region", { name: "Thread workspace" }).textContent,
    ).toBe(before);
  });

  it("app_degrades_a_missing_recent_thread_route_to_an_empty_section", async () => {
    const h = createTrayHarness({ recentReject: true });
    renderTrayApp(h);

    await waitFor(() =>
      expect(platformHarness.updateTrayMenu).toHaveBeenCalled(),
    );
    expect(lastTrayModel().recentThreads).toEqual([]);
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

type RemoteBrowserProps = {
  http: { listFs(path?: string): Promise<FsListResponse> };
  onSelect(path: string): void;
  onClose(): void;
};

/** Probe the browser module at runtime so its absence fails only its own test. */
async function loadRemoteBrowser(): Promise<{
  RemoteDirectoryBrowser: ComponentType<RemoteBrowserProps>;
}> {
  const glob = (
    import.meta as ImportMeta & {
      glob: (pattern: string) => Record<string, () => Promise<unknown>>;
    }
  ).glob("../features/projects/RemoteDirectoryBrowser.tsx");
  const load = glob["../features/projects/RemoteDirectoryBrowser.tsx"];
  if (!load) {
    throw new Error("RemoteDirectoryBrowser is missing");
  }
  return (await load()) as {
    RemoteDirectoryBrowser: ComponentType<RemoteBrowserProps>;
  };
}

function hostCapabilities(
  overrides: Partial<HostCapabilities> = {},
): HostCapabilities {
  return {
    supports_pty: true,
    supports_steering: true,
    supports_queued_messages: true,
    supports_paginated_diff: true,
    supports_attachments: false,
    max_attachment_bytes: 0,
    supports_sdk_bridge: false,
    supports_remote_fs: false,
    supports_diagnostics: false,
    supports_pr_sync: false,
    supports_handoff: false,
    supports_issue_sync: false,
    ...overrides,
  };
}

function limitedDescriptor(): HostDescriptor {
  return {
    host_id: "remote-host",
    display_name: "Remote Host",
    kind: "remote_headless",
    os: "linux",
    arch: "x86_64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: 1,
    capabilities: hostCapabilities(),
    available_providers: [
      {
        provider_id: "limited",
        display_name: "Limited Agent",
        version: null,
        health: { status: "ready", detail: null },
        capabilities: {
          supports_active_steering: false,
          supports_queued_messages: true,
          supports_interrupt_restart: false,
          supports_active_approval: false,
          supports_reasoning_effort: false,
          supports_plan_mode: false,
          supports_session_resume: false,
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
            model_id: "limited-model",
            display_name: "Limited Model",
            reasoning_efforts: [],
            default_reasoning_effort: null,
          },
        ],
      },
    ],
  };
}

const PERMISSION_MODE_NAMES = [
  "Supervised",
  "Auto-Accept Edits",
  "Auto",
  "Full Access",
] as const;

function permissionNamePattern(name: string): RegExp {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`^${escaped}(?:\\s|$)`, "i");
}

function permissionSegments(): HTMLElement[] {
  return PERMISSION_MODE_NAMES.map((name) =>
    screen.getByRole("button", { name: permissionNamePattern(name) }),
  );
}

async function openPermissions(
  user: ReturnType<typeof userEvent.setup>,
): Promise<void> {
  const trigger =
    screen.queryByRole("button", { name: "Local Permissions" }) ??
    screen.queryByRole("button", {
      name: permissionNamePattern("Permissions"),
    });
  if (!trigger) {
    throw new Error("composer Permissions trigger is missing");
  }
  if (trigger.getAttribute("aria-expanded") !== "true") {
    await user.click(trigger);
  }
}

describe("remote filesystem browsing and capability degradation", () => {
  it("remote_directory_browser_navigates_multi_root_and_selects", async () => {
    const { RemoteDirectoryBrowser } = await loadRemoteBrowser();
    const listFs = vi.fn(async (path?: string): Promise<FsListResponse> => {
      if (!path) {
        return {
          current_path: "",
          parent_path: null,
          roots: ["/a", "/b"],
          entries: [
            { name: "/a", path: "/a", kind: "directory" },
            { name: "/b", path: "/b", kind: "directory" },
          ],
        };
      }
      if (path === "/a") {
        return {
          current_path: "/a",
          parent_path: null,
          roots: ["/a", "/b"],
          entries: [
            { name: "src", path: "/a/src", kind: "directory" },
            { name: "README.md", path: "/a/README.md", kind: "file" },
          ],
        };
      }
      return {
        current_path: path,
        parent_path: "/a",
        roots: ["/a", "/b"],
        entries: [{ name: "lib", path: `${path}/lib`, kind: "directory" }],
      };
    });
    const onSelect = vi.fn();
    const onClose = vi.fn();

    render(
      <RemoteDirectoryBrowser
        http={{ listFs }}
        onSelect={onSelect}
        onClose={onClose}
      />,
    );

    expect(listFs.mock.calls[0][0] ?? "").toBe("");
    expect(await screen.findByText("/a")).toBeInTheDocument();
    expect(screen.getByText("/b")).toBeInTheDocument();

    fireEvent.click(screen.getByText("/a"));
    expect(await screen.findByText("src")).toBeInTheDocument();
    expect(listFs).toHaveBeenCalledWith("/a");

    fireEvent.click(screen.getByText("src"));
    expect(listFs).toHaveBeenCalledWith("/a/src");
    expect(await screen.findByText("lib")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /select/i }));
    expect(onSelect).toHaveBeenCalledWith("/a/src");

    fireEvent.click(screen.getByRole("button", { name: /close/i }));
    expect(onClose).toHaveBeenCalled();
  });

  it("project_sidebar_uses_remote_browser_only_when_supported", async () => {
    const remoteListFs = vi.fn(
      async (path?: string): Promise<FsListResponse> => ({
        current_path: path ?? "",
        parent_path: null,
        roots: ["/web/project"],
        entries: path
          ? [{ name: "src", path: `${path}/src`, kind: "directory" }]
          : [{ name: "project", path: "/web/project", kind: "directory" }],
      }),
    );
    const baseProps = {
      projects: [],
      threadsByProject: {},
      selectedProjectId: null,
      onSelectProject: vi.fn(),
      onCreateProject: vi.fn(async () => undefined),
      mode: "tauri" as const,
    };

    const supported = render(
      <ProjectSidebar
        {...baseProps}
        hostKind="remote_headless"
        capabilities={hostCapabilities({ supports_remote_fs: true })}
        remoteFs={{ listFs: remoteListFs }}
        onSelectRemotePath={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /browse/i }));
    expect(await screen.findByText("project")).toBeInTheDocument();
    fireEvent.click(screen.getByText("project"));
    fireEvent.click(screen.getByRole("button", { name: /select/i }));
    await waitFor(() =>
      expect(
        (screen.getByLabelText(/root path/i) as HTMLInputElement).value,
      ).toBe("/web/project"),
    );
    supported.unmount();

    const unsupported = render(
      <ProjectSidebar
        {...baseProps}
        hostKind="remote_headless"
        capabilities={hostCapabilities({ supports_remote_fs: false })}
      />,
    );
    const browse = screen.queryByRole("button", { name: /browse/i });
    expect(browse === null || browse.hasAttribute("disabled")).toBe(true);
    expect(screen.getByLabelText(/root path/i)).toBeInTheDocument();
    unsupported.unmount();

    const pickDirectory = vi.fn(async () => "/local/checkout");
    vi.mocked(getPlatform).mockImplementationOnce(async () => ({
      mode: "tauri",
      getLocalHostEndpoint: vi.fn(async () => ({
        base_url: "http://127.0.0.1:1",
        ws_url: "ws://127.0.0.1:1",
      })),
      pickDirectory,
      openInExternalEditor: vi.fn(async () => undefined),
      revealInFileManager: vi.fn(async () => undefined),
      windowControl: vi.fn(async () => undefined),
      updateTrayBadge: vi.fn(async () => undefined),
      updateTrayMenu: vi.fn(async () => undefined),
      onTrayAction: vi.fn(async () => () => undefined),
    }));
    const local = render(
      <ProjectSidebar {...baseProps} hostKind="local_embedded" />,
    );
    fireEvent.click(screen.getByRole("button", { name: /browse/i }));
    await waitFor(() => expect(pickDirectory).toHaveBeenCalled());
    expect(
      (screen.getByLabelText(/root path/i) as HTMLInputElement).value,
    ).toBe("/local/checkout");
    local.unmount();

    const grouped = render(
      <ProjectSidebar
        {...baseProps}
        projects={[trayProject("proj-1", "braid")]}
        threadsByProject={{ "proj-1": [phase3Thread()] }}
        selectedProjectId="proj-1"
        hostKind="local_embedded"
      />,
    );
    expect(document.querySelector('[data-project-id="proj-1"]')).not.toBeNull();
    expect(document.querySelectorAll("[data-thread-card]")).toHaveLength(1);
    expect(
      screen.queryByRole("checkbox", { name: /auto worktree/i }),
    ).not.toBeInTheDocument();
    grouped.unmount();
  });

  it("composer_degrades_unavailable_provider_capabilities", async () => {
    const user = userEvent.setup();
    const thread: Thread = {
      thread_id: "thread-1",
      project_id: "proj-1",
      workspace_id: "ws-1",
      title: "Limited provider",
      status: "idle",
      provider: "limited",
      provider_session_id: null,
      model: "limited-model",
      reasoning_effort: null,
      permission_mode: "supervised",
      interaction_mode: "normal",
      queue_held: false,
      last_event_seq: 0,
      updated_at: 1,
    };
    render(
      <Composer
        thread={thread}
        descriptor={limitedDescriptor()}
        running={false}
        followUpBehavior="steer"
        onFollowUpChange={vi.fn()}
        onSubmit={vi.fn()}
      />,
    );

    expect(screen.getByRole("button", { name: /send/i })).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /^steer$/i }),
    ).not.toBeInTheDocument();
    expect(screen.getAllByText(/queue/i).length).toBeGreaterThan(0);
    expect(screen.queryByLabelText(/thinking effort/i)).not.toBeInTheDocument();
    await openPermissions(user);
    expect(screen.getByText("Permissions")).toBeInTheDocument();
    expect(permissionSegments()).toHaveLength(4);
    const auto = permissionSegments()[2];
    expect(auto).toHaveAttribute("aria-disabled", "true");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);
  });

  it("older_peer_permission_slots_are_focusable_disabled_and_submit_a_supported_mode", async () => {
    const user = userEvent.setup();
    const descriptor = limitedDescriptor();
    const provider = descriptor.available_providers[0];
    if (!provider) {
      throw new Error("limited provider fixture missing");
    }
    provider.capabilities.permission_modes = [];
    const thread: Thread = {
      thread_id: "remote-thread",
      project_id: "proj-1",
      workspace_id: "ws-1",
      title: "Older peer",
      status: "idle",
      provider: "limited",
      provider_session_id: null,
      model: "limited-model",
      reasoning_effort: null,
      permission_mode: "auto_accept_edits",
      interaction_mode: "plan",
      queue_held: false,
      last_event_seq: 0,
      updated_at: 1,
    };
    const onSubmit = vi.fn();
    render(
      <Composer
        thread={thread}
        descriptor={descriptor}
        running={false}
        followUpBehavior="steer"
        onFollowUpChange={vi.fn()}
        onSubmit={onSubmit}
      />,
    );

    const trigger = screen.getByRole("button", { name: /permissions/i });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);
    expect(screen.getByText("Permissions")).toBeInTheDocument();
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
      await user.click(segments[index]);
      await user.keyboard("{Enter}");
      await user.keyboard(" ");
      expect(segments[0]).toHaveAttribute("aria-pressed", "true");
    }
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);

    await user.type(
      screen.getByPlaceholderText("Ask anything, @ to mention, / for actions"),
      "remote submit",
    );
    await user.click(screen.getByRole("button", { name: /^send$/i }));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        permissionMode: "supervised",
        interactionMode: "normal",
      }),
    );
  });
});

// Public-surface contract: PR stack badges, handoff cards and commit-message UI.

type Phase3Client = {
  hostId: string;
  store: ReturnType<typeof createBraidStore>;
  http: {
    getDiff: () => Promise<{
      files: never[];
      patches: never[];
      next_cursor: null;
      has_more: boolean;
    }>;
  };
};

function phase3Client(): Phase3Client {
  return {
    hostId: "local-host",
    store: createBraidStore(),
    http: {
      getDiff: vi.fn(async () => ({
        files: [],
        patches: [],
        next_cursor: null,
        has_more: false,
      })),
    },
  };
}

function phase3Thread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Original thread",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function phase3Workspace(): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind: "worktree",
    status: "active",
    branch_name: "braid/review",
    worktree_path: "/worktrees/braid/review",
    created_at: 1,
    updated_at: 1,
  };
}

function phase3PullRequests(): PullRequestRecord[] {
  return [
    {
      number: 7,
      title: "Stack top",
      state: "open",
      head_branch: "feat/b",
      base_branch: "feat/a",
      stack_order: 2,
      url: "https://github.com/org/repo/pull/7",
    },
    {
      number: 6,
      title: "Stack base",
      state: "open",
      head_branch: "feat/a",
      base_branch: "main",
      stack_order: 1,
      url: "https://github.com/org/repo/pull/6",
    },
  ];
}

describe("PR stack badges, handoff cards and commit-message gating", () => {
  it("thread_list_and_workspace_show_pr_stack_badges_and_rename", () => {
    const thread = phase3Thread();
    const pullRequestsByThread = { "thread-1": phase3PullRequests() };
    const onRefreshPullRequests = vi.fn();
    const onRenameThread = vi.fn();
    type ListProps = {
      threads: Thread[];
      threadsByProject?: Record<string, Thread[]>;
      projects?: Project[];
      selectedThreadId: string | null;
      selectedProjectId: string | null;
      onSelectThread: (id: string) => void;
      onSelectProject?: (id: string) => void;
      onNewThread: (mode: string) => void;
      workspaces?: Workspace[];
      pullRequestsByThread?: Record<string, PullRequestRecord[]>;
      onRefreshPullRequests?: (id: string) => void;
    };
    type WorkspaceProps = {
      thread?: Thread;
      turns: Turn[];
      queuedTurns: Turn[];
      approvals: Approval[];
      followUpBehavior: "steer" | "queue";
      onFollowUpChange: () => void;
      onComposerSubmit: () => void;
      onCommand: () => unknown;
      onGetBlob: () => Promise<Blob>;
      reviewOpen: boolean;
      onToggleReview: () => void;
      pullRequestsByThread?: Record<string, PullRequestRecord[]>;
      onRefreshPullRequests?: (id: string) => void;
      onRenameThread?: (id: string, title: string) => void;
    };
    const List = ThreadListColumn as unknown as ComponentType<ListProps>;
    const WorkspacePane =
      ThreadWorkspace as unknown as ComponentType<WorkspaceProps>;

    const project: Project = {
      project_id: "proj-1",
      name: "braid",
      root_path: "/work/braid",
      default_branch: "main",
      created_at: 1,
      updated_at: 1,
    };
    const list = render(
      <List
        threads={[thread]}
        threadsByProject={{ "proj-1": [thread] }}
        projects={[project]}
        selectedThreadId="thread-1"
        selectedProjectId="proj-1"
        onSelectThread={vi.fn()}
        onSelectProject={vi.fn()}
        onNewThread={vi.fn()}
        workspaces={[phase3Workspace()]}
        pullRequestsByThread={pullRequestsByThread}
        onRefreshPullRequests={onRefreshPullRequests}
      />,
    );

    // One card element per thread carries only its title in the sidebar.
    const card = document.querySelector(
      "[data-thread-card]",
    ) as HTMLElement | null;
    expect(card).not.toBeNull();
    expect(card).toHaveTextContent("Original thread");
    expect(document.querySelectorAll("[data-thread-card]")).toHaveLength(1);
    expect(document.querySelector('[data-project-id="proj-1"]')).not.toBeNull();

    // The sidebar card carries no stack links, stack orders or refresh control.
    expect(within(card!).queryByText("#7")).not.toBeInTheDocument();
    expect(within(card!).queryByText("#6")).not.toBeInTheDocument();
    expect(
      within(card!).queryByRole("link", { name: /#7/ }),
    ).not.toBeInTheDocument();
    expect(
      within(card!).queryByRole("link", { name: /#6/ }),
    ).not.toBeInTheDocument();
    expect(
      within(card!).queryByRole("button", { name: /refresh/i }),
    ).not.toBeInTheDocument();
    list.unmount();

    render(
      <WorkspacePane
        thread={thread}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        followUpBehavior="steer"
        onFollowUpChange={vi.fn()}
        onComposerSubmit={vi.fn()}
        onCommand={vi.fn()}
        onGetBlob={vi.fn(async () => new Blob())}
        reviewOpen={false}
        onToggleReview={vi.fn()}
        pullRequestsByThread={pullRequestsByThread}
        onRefreshPullRequests={onRefreshPullRequests}
        onRenameThread={onRenameThread}
      />,
    );

    expect(screen.getByText("#7")).toBeInTheDocument();
    expect(screen.getByText("#6")).toBeInTheDocument();
    expect(screen.getAllByText(/open/i).length).toBeGreaterThan(0);
    expect(screen.getByRole("link", { name: /#7/ })).toHaveAttribute(
      "href",
      "https://github.com/org/repo/pull/7",
    );
    expect(screen.getByRole("link", { name: /#6/ })).toHaveAttribute(
      "href",
      "https://github.com/org/repo/pull/6",
    );
    expect(document.body.textContent).toMatch(/stack\s*(order\s*)?2/i);
    expect(document.body.textContent).toMatch(/stack\s*(order\s*)?1/i);
    fireEvent.click(screen.getByRole("button", { name: /refresh/i }));
    expect(onRefreshPullRequests).toHaveBeenCalledWith("thread-1");

    fireEvent.click(screen.getByRole("button", { name: /rename/i }));
    const input = screen.getByRole("textbox", { name: /title/i });
    fireEvent.change(input, { target: { value: "Renamed thread" } });
    fireEvent.keyDown(input, { key: "Enter", code: "Enter" });
    if (onRenameThread.mock.calls.length === 0) {
      const save = screen.queryByRole("button", { name: /save|rename/i });
      if (save) fireEvent.click(save);
    }
    expect(onRenameThread).toHaveBeenCalledWith("thread-1", "Renamed thread");
  });

  it("timeline_expands_handoff_card", async () => {
    const activity: Activity = {
      activity_id: "act-handoff",
      thread_id: "thread-1",
      turn_id: "turn-1",
      kind: "handoff",
      summary: "Provider handoff",
      payload: {
        previous_provider: "codex",
        next_provider: "claude",
        source: "provider_fast",
        summary: "Prior work summary",
      },
      created_at: 3,
    };
    type TimelineProps = { turns: Turn[]; activities?: Activity[] };
    const Timeline = VirtualTimeline as unknown as ComponentType<TimelineProps>;

    render(<Timeline turns={[]} activities={[activity]} />);

    expect(screen.getByText("codex")).toBeInTheDocument();
    expect(screen.getByText("claude")).toBeInTheDocument();
    expect(screen.getByText(/provider_fast/i)).toBeInTheDocument();
    expect(screen.queryByText("Prior work summary")).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: /expand|show summary|show details/i }),
    );
    expect(await screen.findByText("Prior work summary")).toBeInTheDocument();
  });

  it("review_drawer_generates_commit_message_and_gates_terminal", async () => {
    type DrawerProps = {
      open: boolean;
      client: Phase3Client;
      projectId?: string;
      threadId?: string;
      workspace?: Workspace;
      tab: string;
      capabilities?: HostCapabilities;
      onGenerateCommitMessage?: (
        workspaceId?: string,
        threadId?: string,
      ) => Promise<CommitMessageResponse | null>;
      files?: {
        root: string;
        list: (path?: string) => Promise<FsListResponse>;
        read: (path: string) => Promise<Blob>;
      };
      onClose?: () => void;
    };
    const Drawer = WorkbenchPanel as unknown as ComponentType<DrawerProps>;
    const renderDrawer = (props: DrawerProps) =>
      render(
        <AppProviders>
          <Drawer {...props} />
        </AppProviders>,
      );
    const base = {
      open: true,
      client: phase3Client(),
      projectId: "proj-1",
      threadId: "thread-1",
      workspace: phase3Workspace(),
      tab: "diff",
    };
    const generate = vi.fn(async () => ({
      message: "feat: add PR stack badges",
      source: "provider_fast" as const,
    }));

    const mounted = renderDrawer({
      ...base,
      capabilities: hostCapabilities({ supports_pty: false }),
      onGenerateCommitMessage: generate,
    });

    expect(
      screen.queryByRole("tab", { name: /terminal/i }),
    ).not.toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: /generate commit message/i }),
    );
    expect(
      await screen.findByText("feat: add PR stack badges"),
    ).toBeInTheDocument();
    expect(screen.getByText(/provider_fast/i)).toBeInTheDocument();
    expect(generate).toHaveBeenCalledWith("ws-1", "thread-1");
    mounted.unmount();

    const empty = renderDrawer({
      ...base,
      capabilities: hostCapabilities({ supports_pty: false }),
      onGenerateCommitMessage: vi.fn(async () => null),
    });
    fireEvent.click(
      screen.getByRole("button", { name: /generate commit message/i }),
    );
    expect(
      await screen.findByText(/no uncommitted changes/i),
    ).toBeInTheDocument();
    empty.unmount();

    renderDrawer({
      ...base,
      capabilities: hostCapabilities({ supports_pty: true }),
      onGenerateCommitMessage: generate,
    });
    expect(screen.getByRole("tab", { name: /terminal/i })).toBeInTheDocument();
  });

  it("terminal_pane_reports_unavailable_when_pty_unsupported", () => {
    type PaneProps = {
      client: Phase3Client;
      workspace: Workspace;
      active: boolean;
      supportsPty?: boolean;
    };
    const Pane = TerminalPane as unknown as ComponentType<PaneProps>;

    render(
      <Pane
        client={phase3Client()}
        workspace={phase3Workspace()}
        active
        supportsPty={false}
      />,
    );

    expect(screen.getByText(/unavailable/i)).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /new terminal/i }),
    ).not.toBeInTheDocument();
  });
});

// Real App wiring: no component casts. The root workbench itself must thread
// store projections, HTTP methods and manager callbacks into its feature panes.

function wiredDescriptor(supportsPty: boolean): HostDescriptor {
  return {
    ...limitedDescriptor(),
    host_id: "local-host",
    display_name: "Local Workstation",
    kind: "local_embedded",
    available_providers: [],
    capabilities: hostCapabilities({
      supports_pty: supportsPty,
      supports_pr_sync: true,
      supports_paginated_diff: true,
    }),
  };
}

type WiredHarness = {
  client: AppProps["client"];
  manager: AppProps["manager"];
  selectHost: ReturnType<typeof vi.fn>;
  syncThreadPullRequests: ReturnType<typeof vi.fn>;
  generateCommitMessage: ReturnType<typeof vi.fn>;
  projectRoot: string;
  setDescriptor: (supportsPty: boolean) => void;
};

function createWiredHarness(approvalThreadId: string): WiredHarness {
  const base = createFakeClient();
  const store = base.store;
  const project: Project = {
    project_id: "proj-1",
    name: "braid",
    root_path: "/work/braid",
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
  const first = phase3Thread();
  const second = phase3Thread({
    thread_id: "thread-2",
    title: "Approval thread",
    workspace_id: "ws-2",
  });
  const workspace = phase3Workspace();
  const pullRequests = phase3PullRequests();

  store.setHostDescriptor("local-host", wiredDescriptor(false));
  store.setProjects("local-host", [project]);
  store.setThreads("local-host", "proj-1", [first, second]);
  store.applyEvent("local-host", {
    seq: 1,
    stream_id: "thread-1",
    event: { type: "workspace_updated", workspace },
  });
  store.applyEvent("local-host", {
    seq: 2,
    stream_id: "thread-1",
    event: {
      type: "pull_requests_updated",
      thread_id: "thread-1",
      pull_requests: pullRequests,
    },
  } satisfies EventEnvelope);

  const listThreadPullRequests = vi.fn(async () => pullRequests);
  const syncThreadPullRequests = vi.fn(async () => undefined);
  const generateCommitMessage = vi.fn(async () => ({
    message: "feat: add PR stack badges",
    source: "provider_fast" as const,
  }));
  const http = {
    ...base.http,
    listProjects: vi.fn(async () => [project]),
    listThreads: vi.fn(async () => [first, second]),
    listWorkspaces: vi.fn(async () => [workspace]),
    listThreadPullRequests,
    syncThreadPullRequests,
    generateCommitMessage,
  };
  const client: AppProps["client"] = { ...base, http };
  const selectHost = vi.fn();
  const jumpApproval = {
    ...approval("approval-jump"),
    thread_id: approvalThreadId,
  };
  const pending: HostApprovalItem[] = [
    { hostId: "remote-1", approval: jumpApproval },
  ];
  const manager: AppProps["manager"] = {
    hosts: () => switcherHosts(),
    totalPendingApprovals: () => pending.length,
    onUpdate: () => () => undefined,
    pendingApprovals: () => pending,
    selectHost,
  };

  return {
    client,
    manager,
    selectHost,
    syncThreadPullRequests,
    generateCommitMessage,
    projectRoot: project.root_path,
    setDescriptor: (supportsPty: boolean) => {
      act(() => {
        store.setHostDescriptor("local-host", wiredDescriptor(supportsPty));
      });
    },
  };
}

function renderWiredApp(harness: WiredHarness) {
  return render(
    <AppProviders>
      <App client={harness.client} manager={harness.manager} />
    </AppProviders>,
  );
}

describe("real App workbench wiring", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
  });

  it("app_wires_pr_badges_rename_commit_message_and_pty_capability", async () => {
    const h = createWiredHarness("thread-2");
    renderWiredApp(h);
    await openThread("Original thread");

    expect(await screen.findAllByText("#7")).not.toHaveLength(0);
    expect(screen.getAllByText("#6").length).toBeGreaterThan(0);
    expect(screen.getAllByText(/open/i).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/stack order 2/i).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/stack order 1/i).length).toBeGreaterThan(0);

    fireEvent.click(
      screen.getAllByRole("button", { name: /refresh pull requests/i })[0],
    );
    expect(h.syncThreadPullRequests).toHaveBeenCalledWith("thread-1");

    fireEvent.click(screen.getByRole("button", { name: /rename thread/i }));
    fireEvent.change(screen.getByRole("textbox", { name: /thread title/i }), {
      target: { value: "Renamed thread" },
    });
    fireEvent.click(screen.getByRole("button", { name: /^save$/i }));
    await waitFor(() =>
      expect(h.client.submit).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "thread_rename",
          thread_id: "thread-1",
          title: "Renamed thread",
        }),
      ),
    );

    fireEvent.click(screen.getByRole("button", { name: /^review$/i }));
    fireEvent.click(
      await screen.findByRole("button", { name: /generate commit message/i }),
    );
    expect(
      await screen.findByText("feat: add PR stack badges"),
    ).toBeInTheDocument();
    expect(screen.getByText(/provider_fast/i)).toBeInTheDocument();
    expect(h.generateCommitMessage).toHaveBeenCalledWith("proj-1", {
      workspace_id: "ws-1",
      thread_id: "thread-1",
    });

    expect(
      screen.queryByRole("tab", { name: /terminal/i }),
    ).not.toBeInTheDocument();
    h.setDescriptor(true);
    expect(
      await screen.findByRole("tab", { name: /terminal/i }),
    ).toBeInTheDocument();
  });

  it("app_approval_jump_selects_host_and_approval_thread", async () => {
    const h = createWiredHarness("thread-2");
    renderWiredApp(h);

    await openHostPopover();
    const switcher = screen.getByTestId("host-switcher");
    fireEvent.click(
      await within(switcher).findByRole("button", { name: /approvals/i }),
    );
    fireEvent.click(
      await screen.findByRole("button", {
        name: /jump approval-jump/i,
      }),
    );
    expect(h.selectHost).toHaveBeenCalledWith("remote-1");

    const pane = screen.getByRole("region", { name: "Thread workspace" });
    expect(within(pane).getByText("Approval thread")).toBeInTheDocument();
  });

  it("approval_inbox_jump_expands_a_collapsed_target_project", async () => {
    const h = createWiredHarness("thread-2");
    renderWiredApp(h);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const braidRow = within(sidebar).getByRole("button", {
      name: "braid",
    });
    expect(braidRow).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(braidRow);
    expect(braidRow).toHaveAttribute("aria-expanded", "false");
    expect(
      within(sidebar).queryByText("Approval thread"),
    ).not.toBeInTheDocument();

    await openHostPopover();
    const switcher = screen.getByTestId("host-switcher");
    fireEvent.click(
      await within(switcher).findByRole("button", { name: /approvals/i }),
    );
    fireEvent.click(
      await screen.findByRole("button", { name: /jump approval-jump/i }),
    );

    expect(
      await within(sidebar).findByText("Approval thread"),
    ).toBeInTheDocument();
    expect(braidRow).toHaveAttribute("aria-expanded", "true");
    expect(
      sidebar.querySelector('[data-thread-id="thread-2"]'),
    ).toHaveAttribute("aria-current", "true");
    const pane = screen.getByRole("region", { name: "Thread workspace" });
    expect(within(pane).getByText("Approval thread")).toBeInTheDocument();
  });

  it("AC-004: composer Host trigger opens upward switcher, shows pending badge, and closes on Escape/outside/host switch/Approvals", async () => {
    const h = createWiredHarness("thread-2");
    renderWiredApp(h);
    fireEvent.click(screen.getByRole("button", { name: "Braid home" }));
    const pane = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    const switcher = await screen.findByTestId("host-switcher");
    expect(switcher.closest("[hidden]")).not.toBeNull();

    const trigger = await within(pane).findByRole("button", {
      name: "Switch host: Local Workstation",
    });
    expect(trigger).toHaveAttribute("aria-haspopup", "dialog");
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(trigger).toHaveTextContent("1"); // aggregated pending approvals
    expect(
      within(trigger).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();

    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(switcher.closest("[hidden]")).toBeNull();
    expect(switcher.parentElement?.className).toContain("bottom-full");
    expect(switcher.parentElement?.className).toContain("left-0");
    expect(switcher).toHaveAttribute("aria-label", "Hosts");
    expect(within(switcher).getByText("Remote One")).toBeVisible();

    fireEvent.click(
      within(switcher).getByText("Remote One").closest("button") as HTMLElement,
    );
    expect(h.selectHost).toHaveBeenCalledWith("remote-1");
    expect(switcher.closest("[hidden]")).not.toBeNull();

    fireEvent.click(trigger);
    expect(switcher.closest("[hidden]")).toBeNull();
    fireEvent.pointerDown(document.body, { button: 0 });
    expect(switcher.closest("[hidden]")).not.toBeNull();
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(trigger);
    expect(switcher.closest("[hidden]")).toBeNull();
    fireEvent.keyDown(document, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(switcher.closest("[hidden]")).not.toBeNull());

    fireEvent.click(trigger);
    expect(switcher.closest("[hidden]")).toBeNull();
    fireEvent.click(
      within(switcher).getByRole("button", { name: /approvals/i }),
    );
    expect(switcher.closest("[hidden]")).not.toBeNull();
    expect(
      screen.getByRole("region", { name: "Approval inbox" }),
    ).toBeInTheDocument();
  });

  it("AC-005: browser composer Host is static status text without host switcher or listbox", async () => {
    platformHarness.mode = "web";
    const client = createFakeClient();
    client.store.setHostDescriptor("local-host", wiredDescriptor(false));
    const manager = {
      hosts: () => switcherHosts(),
      totalPendingApprovals: () => 1,
      onUpdate: () => () => undefined,
      activeHostId: () => "local-host",
      selectHost: vi.fn(),
    } as unknown as AppProps["manager"];
    render(
      <AppProviders>
        <App
          client={client as unknown as AppProps["client"]}
          manager={manager}
        />
      </AppProviders>,
    );
    const pane = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    expect(screen.queryByTestId("host-switcher")).not.toBeInTheDocument();
    expect(
      within(pane).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    expect(
      within(pane).queryByRole("listbox", { name: "Hosts" }),
    ).not.toBeInTheDocument();
    expect(within(pane).getByTestId("host-readiness-dot")).toBeInTheDocument();
    expect(within(pane).getByText("Local Workstation")).toBeInTheDocument();
  });

  it("switcher approvals entry closes the panel and opens the approval inbox", async () => {
    const h = createInboxHarness({
      tools: [
        toolApproval(
          "approval-switcher",
          "local-host",
          "shell",
          "echo ok",
          "thread-local",
        ),
      ],
    });
    render(<SwitchingApp harness={h} />);

    await openHostPopover();
    const switcher = screen.getByTestId("host-switcher");
    fireEvent.click(
      within(switcher).getByRole("button", { name: /approvals, 1 pending/i }),
    );

    expect(switcher.closest("[hidden]")).not.toBeNull();
    expect(
      await screen.findByRole("region", { name: "Approval inbox" }),
    ).toBeInTheDocument();
  });

  it("switcher approvals entry reads Approvals when nothing is pending", async () => {
    const h = createInboxHarness();
    render(<SwitchingApp harness={h} />);

    await openHostPopover();
    const switcher = screen.getByTestId("host-switcher");
    expect(
      within(switcher).getByRole("button", { name: "Approvals" }),
    ).toBeInTheDocument();
  });
});

// Desktop host administration: the real workbench against a fake registry
// transport. The manager callbacks perform the HTTP calls the shell owns and
// record every request, so the dialog must reach the public callback boundary.

type AdminHostRow = HostSwitcherHost & {
  baseUrl?: string;
  credentialError?: string | null;
};

type HttpCall = { method: string; url: string; body: Record<string, unknown> };

type AdminHarness = {
  client: AppProps["client"];
  manager: AppProps["manager"];
  httpCalls: HttpCall[];
  selectHost: ReturnType<typeof vi.fn>;
  addHost: ReturnType<typeof vi.fn>;
  editHost: ReturnType<typeof vi.fn>;
  toggleHost: ReturnType<typeof vi.fn>;
  removeHost: ReturnType<typeof vi.fn>;
  refreshHosts: ReturnType<typeof vi.fn>;
  setRefresh: (update: (rows: AdminHostRow[]) => AdminHostRow[]) => void;
  setFailure: (message: string | null) => void;
};

function adminRows(): AdminHostRow[] {
  const remote = (
    hostId: string,
    displayName: string,
    overrides: Partial<AdminHostRow> = {},
  ): AdminHostRow => ({
    hostId,
    displayName,
    kind: "remote_headless",
    status: "connected",
    pendingApprovals: 0,
    enabled: true,
    baseUrl: "http://127.0.0.1:1",
    ...overrides,
  });
  return [
    {
      hostId: "local-host",
      displayName: "Local Workstation",
      kind: "local_embedded",
      status: "connected",
      pendingApprovals: 0,
      enabled: true,
    },
    remote("peer-same", "Same Origin Peer"),
    remote("peer-failed", "Failed Peer", {
      status: "offline",
      credentialError: "credential exchange failed",
    }),
    remote("peer-disabled", "Disabled Peer", { enabled: false }),
    remote("peer-remote", "Cross Origin Peer", {
      baseUrl: "https://peer.example",
    }),
    remote("peer-remove", "Removable Peer"),
  ];
}

function adminPayload(args: unknown[]): Record<string, unknown> {
  for (const arg of args) {
    if (arg && typeof arg === "object" && !Array.isArray(arg)) {
      return arg as Record<string, unknown>;
    }
  }
  return {};
}

function createAdminHarness(rows = adminRows()): AdminHarness {
  let current = rows.map((row) => ({ ...row }));
  let refreshUpdate: ((rows: AdminHostRow[]) => AdminHostRow[]) | null = null;
  let failure: string | null = null;
  let activeHostId = "local-host";
  const httpCalls: HttpCall[] = [];
  const listeners = new Set<() => void>();
  const selectHost = vi.fn();
  const fetchImpl = vi.fn(async (input: unknown, init?: RequestInit) => {
    const url = typeof input === "string" ? input : String(input);
    let body: Record<string, unknown> = {};
    try {
      body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
    } catch {
      body = {};
    }
    httpCalls.push({ method: init?.method ?? "GET", url, body });
    if (failure) {
      const message = failure;
      failure = null;
      return {
        ok: false,
        status: 500,
        headers: { get: () => "application/json" },
        json: async () => ({ message }),
      } as unknown as Response;
    }
    return {
      ok: true,
      status: 200,
      headers: { get: () => "application/json" },
      json: async () => ({}),
    } as unknown as Response;
  });
  vi.stubGlobal("fetch", fetchImpl);

  const request = async (
    method: string,
    url: string,
    body: Record<string, unknown>,
  ): Promise<void> => {
    const response = await fetchImpl(url, {
      method,
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!response.ok) {
      const payload = (await response.json().catch(() => ({}))) as {
        message?: string;
      };
      throw new Error(payload.message ?? `registry ${method} failed`);
    }
  };
  const notify = (): void => {
    for (const listener of listeners) listener();
  };
  const refreshHosts = vi.fn(async () => {
    if (refreshUpdate) {
      current = refreshUpdate(current);
      refreshUpdate = null;
    }
    notify();
  });
  const addHost = vi.fn(async (...args: unknown[]) => {
    await request("POST", "/api/hosts", adminPayload(args));
    await refreshHosts();
  });
  const editHost = vi.fn(async (hostId: string, ...args: unknown[]) => {
    await request("PATCH", `/api/hosts/${hostId}`, adminPayload(args));
    await refreshHosts();
  });
  const toggleHost = vi.fn(async (hostId: string, enabled: boolean) => {
    await request("PATCH", `/api/hosts/${hostId}`, { enabled });
    await refreshHosts();
  });
  const removeHost = vi.fn(async (hostId: string) => {
    await request("DELETE", `/api/hosts/${hostId}`, {});
    await refreshHosts();
  });
  const manager = {
    hosts: () => current.map((row) => ({ ...row })),
    totalPendingApprovals: () => 0,
    onUpdate: (listener: () => void) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    activeHostId: () => activeHostId,
    selectHost: (hostId: string) => {
      selectHost(hostId);
      const row = current.find((candidate) => candidate.hostId === hostId);
      if (row?.enabled && !row.credentialError && row.status === "connected") {
        activeHostId = hostId;
        notify();
      }
    },
    addHost,
    editHost,
    toggleHost,
    removeHost,
    refreshHosts,
    pendingApprovals: () => [],
  } as unknown as AppProps["manager"];

  const base = createFakeClient();
  base.store.setHostDescriptor("local-host", wiredDescriptor(false));
  return {
    client: base as unknown as AppProps["client"],
    manager,
    httpCalls,
    selectHost,
    addHost,
    editHost,
    toggleHost,
    removeHost,
    refreshHosts,
    setRefresh: (update) => {
      refreshUpdate = update;
    },
    setFailure: (message) => {
      failure = message;
    },
  };
}

function renderAdmin(h: AdminHarness) {
  return render(
    <AppProviders>
      <App client={h.client} manager={h.manager} />
    </AppProviders>,
  );
}

function dialog(): HTMLElement {
  const found = screen.queryByRole("dialog");
  if (!found) {
    throw new Error("expected an add/edit/remove host dialog to be open");
  }
  return found;
}

function fillDialogField(
  container: HTMLElement,
  patterns: RegExp[],
  value: string,
): void {
  for (const pattern of patterns) {
    const field = within(container).queryByLabelText(pattern);
    if (field) {
      fireEvent.change(field, { target: { value } });
      return;
    }
  }
  throw new Error(`host dialog is missing a field matching ${patterns[0]}`);
}

function fillOptionalField(
  container: HTMLElement,
  patterns: RegExp[],
  value: string,
): void {
  for (const pattern of patterns) {
    const field = within(container).queryByLabelText(pattern);
    if (field) {
      fireEvent.change(field, { target: { value } });
      return;
    }
  }
}

function submitDialog(container: HTMLElement, pattern: RegExp): void {
  const buttons = within(container)
    .getAllByRole("button")
    .filter((button) => pattern.test(button.textContent ?? ""));
  if (buttons.length === 0) {
    throw new Error(`host dialog has no button matching ${pattern}`);
  }
  fireEvent.click(buttons[buttons.length - 1]);
}

function httpCalls(
  h: AdminHarness,
  method: string,
  urlPart: string,
): HttpCall[] {
  return h.httpCalls.filter(
    (call) => call.method === method && call.url.includes(urlPart),
  );
}

let adminOriginalFetch: typeof fetch;

describe("desktop remote host administration", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
    adminOriginalFetch = globalThis.fetch;
  });

  afterEach(() => {
    vi.stubGlobal("fetch", adminOriginalFetch);
  });

  it("disabled_and_credential_failed_rows_never_change_active_host_but_keep_controls", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    await openHostPopover();
    const switcher = await screen.findByTestId("host-switcher");

    fireEvent.click(within(switcher).getByText("Disabled Peer"));
    fireEvent.click(within(switcher).getByText("Failed Peer"));

    expect(h.selectHost).not.toHaveBeenCalled();
    expect(
      within(switcher).getByText("Local Workstation").closest("button"),
    ).toHaveAttribute("aria-current", "true");

    const disabled = within(switcher)
      .getByText("Disabled Peer")
      .closest("li") as HTMLElement;
    expect(
      within(disabled).getByRole("button", { name: /edit/i }),
    ).toBeInTheDocument();
    expect(
      within(disabled).getByRole("button", { name: /enable/i }),
    ).toBeInTheDocument();
    expect(
      within(disabled).getByRole("button", { name: /remove/i }),
    ).toBeInTheDocument();

    const failed = within(switcher)
      .getByText("Failed Peer")
      .closest("li") as HTMLElement;
    expect(
      within(failed).getByText(/credential|failed|error/i),
    ).toBeInTheDocument();
    expect(
      within(failed).getByRole("button", { name: /edit/i }),
    ).toBeInTheDocument();
    expect(
      within(failed).getByRole("button", { name: /disable/i }),
    ).toBeInTheDocument();
    expect(
      within(failed).getByRole("button", { name: /remove/i }),
    ).toBeInTheDocument();
  });

  it("add_host_with_pairing_code_posts_registry_and_refreshes", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    await openHostPopover();
    fireEvent.click(
      await screen.findByRole("button", { name: /add remote host|add host/i }),
    );
    const form = dialog();
    fillOptionalField(form, [/display name|name/i], "Paired Peer");
    fillDialogField(form, [/pairing code/i], "PAIR-123");
    submitDialog(form, /add|save|create|apply/i);

    await waitFor(() =>
      expect(httpCalls(h, "POST", "/api/hosts")).toHaveLength(1),
    );
    expect(
      JSON.stringify(httpCalls(h, "POST", "/api/hosts")[0]?.body),
    ).toContain("PAIR-123");
    expect(h.refreshHosts).toHaveBeenCalled();
  });

  it("add_host_with_token_posts_registry_and_refreshes", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    await openHostPopover();
    fireEvent.click(
      await screen.findByRole("button", { name: /add remote host|add host/i }),
    );
    const form = dialog();
    fillOptionalField(form, [/display name|name/i], "Token Peer");
    fillDialogField(form, [/token/i], "TOKEN-123");
    submitDialog(form, /add|save|create|apply/i);

    await waitFor(() =>
      expect(httpCalls(h, "POST", "/api/hosts")).toHaveLength(1),
    );
    expect(
      JSON.stringify(httpCalls(h, "POST", "/api/hosts")[0]?.body),
    ).toContain("TOKEN-123");
    expect(h.refreshHosts).toHaveBeenCalled();
  });

  it("same_origin_metadata_edit_patches_without_credential_fields", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    await openHostPopover();
    fireEvent.click(
      await screen.findByRole("button", { name: /edit same origin peer/i }),
    );
    const form = dialog();
    fillDialogField(form, [/display name|name/i], "Renamed Peer");
    submitDialog(form, /save|apply|edit|update/i);

    await waitFor(() =>
      expect(httpCalls(h, "PATCH", "/api/hosts/peer-same")).toHaveLength(1),
    );
    const body = httpCalls(h, "PATCH", "/api/hosts/peer-same")[0]?.body ?? {};
    expect(JSON.stringify(body)).toContain("Renamed Peer");
    expect(body).not.toHaveProperty("token");
    expect(body).not.toHaveProperty("pairing_code");
    expect(h.refreshHosts).toHaveBeenCalled();
  });

  it("credential_failed_repair_sends_token_and_becomes_selectable_after_refresh", async () => {
    const h = createAdminHarness();
    h.setRefresh((rows) =>
      rows.map((row) =>
        row.hostId === "peer-failed"
          ? { ...row, status: "connected", credentialError: null }
          : row,
      ),
    );
    renderAdmin(h);
    await openHostPopover();
    fireEvent.click(
      await screen.findByRole("button", { name: /edit failed peer/i }),
    );
    const form = dialog();
    fillDialogField(form, [/token|pairing code/i], "REPAIR-TOKEN");
    submitDialog(form, /save|apply|edit|update/i);

    await waitFor(() =>
      expect(httpCalls(h, "PATCH", "/api/hosts/peer-failed")).toHaveLength(1),
    );
    expect(
      JSON.stringify(httpCalls(h, "PATCH", "/api/hosts/peer-failed")[0]?.body),
    ).toContain("REPAIR-TOKEN");
    expect(h.refreshHosts).toHaveBeenCalled();

    const switcher = await screen.findByTestId("host-switcher");
    await waitFor(() =>
      expect(
        within(switcher).getByText("Failed Peer").closest("li"),
      ).toHaveTextContent(/connected/i),
    );
    fireEvent.click(within(switcher).getByText("Failed Peer"));
    expect(h.selectHost).toHaveBeenCalledWith("peer-failed");
  });

  it("cross_origin_base_url_edit_requires_a_credential_and_sends_it", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    await openHostPopover();
    fireEvent.click(
      await screen.findByRole("button", { name: /edit cross origin peer/i }),
    );
    const form = dialog();
    fillOptionalField(form, [/base url|url/i], "https://other.example");
    submitDialog(form, /save|apply|edit|update/i);

    await waitFor(() =>
      expect(
        within(dialog()).getByText(/credential|token|pairing|required/i),
      ).toBeInTheDocument(),
    );
    expect(httpCalls(h, "PATCH", "/api/hosts/peer-remote")).toHaveLength(0);
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    fillDialogField(form, [/token|pairing code/i], "CROSS-TOKEN");
    submitDialog(form, /save|apply|edit|update/i);
    await waitFor(() =>
      expect(httpCalls(h, "PATCH", "/api/hosts/peer-remote")).toHaveLength(1),
    );
    expect(
      JSON.stringify(httpCalls(h, "PATCH", "/api/hosts/peer-remote")[0]?.body),
    ).toContain("CROSS-TOKEN");
  });

  it("inline_registry_errors_keep_the_dialog_open", async () => {
    const h = createAdminHarness();
    h.setFailure("registry rejected the peer");
    renderAdmin(h);
    await openHostPopover();
    fireEvent.click(
      await screen.findByRole("button", { name: /add remote host|add host/i }),
    );
    const form = dialog();
    fillDialogField(form, [/pairing code/i], "BAD-PAIR");
    submitDialog(form, /add|save|create|apply/i);

    await waitFor(() =>
      expect(
        within(dialog()).getByText(/registry rejected the peer/i),
      ).toBeInTheDocument(),
    );
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("remove_requires_confirmation_before_deleting_the_peer", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    await openHostPopover();
    fireEvent.click(
      await screen.findByRole("button", { name: /remove removable peer/i }),
    );
    expect(httpCalls(h, "DELETE", "/api/hosts/peer-remove")).toHaveLength(0);

    const form = dialog();
    submitDialog(form, /remove|delete|confirm/i);
    await waitFor(() =>
      expect(httpCalls(h, "DELETE", "/api/hosts/peer-remove")).toHaveLength(1),
    );
    expect(h.refreshHosts).toHaveBeenCalled();
  });
});

// Complete cross-host approval inbox and questionnaire answering. The fake
// manager owns the same blocker projections as the real desktop pool, while two
// fake clients model Host A active and Host B hydrating after a jump.

type InboxActionItem = { hostId: string; approval: ActionApproval };
type InboxAuthItem = { hostId: string; threadId: string };
type ReplyCall = unknown[] | undefined;

function deferred<T>(): { promise: Promise<T>; resolve: (value: T) => void } {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

/** Accepts the manager's positional and object-shaped action reply forms. */
function actionWirePayload(
  call: ReplyCall,
): { approval_id: string; outcome: string } | null {
  if (!call) return null;
  for (const arg of call) {
    if (
      arg &&
      typeof arg === "object" &&
      !Array.isArray(arg) &&
      "approval_id" in arg &&
      "outcome" in arg
    ) {
      const payload = arg as { approval_id: unknown; outcome: unknown };
      expect(Object.keys(payload).sort()).toEqual(["approval_id", "outcome"]);
      if (
        typeof payload.approval_id === "string" &&
        typeof payload.outcome === "string"
      ) {
        return payload as { approval_id: string; outcome: string };
      }
    }
  }
  const [, approvalId, outcome] = call;
  return typeof approvalId === "string" && typeof outcome === "string"
    ? { approval_id: approvalId, outcome }
    : null;
}

function rawDecision(call: ReplyCall): Record<string, unknown> | null {
  for (const arg of call ?? []) {
    if (
      arg &&
      typeof arg === "object" &&
      !Array.isArray(arg) &&
      "outcome" in arg
    ) {
      return arg as Record<string, unknown>;
    }
  }
  return null;
}

function toolApproval(
  id: string,
  hostId: string,
  toolName: string,
  command: string,
  threadId = `thread-${id}`,
): HostApprovalItem {
  return {
    hostId,
    approval: {
      ...approval(id),
      thread_id: threadId,
      request: { tool_name: toolName, command, payload: null },
    },
  };
}

function questionApproval(id: string, payload: unknown): Approval {
  return {
    ...approval(id),
    kind: "user_input_question",
    thread_id: `thread-${id}`,
    request: { tool_name: null, command: null, payload },
  };
}

function actionApproval(
  id: string,
  actionId: string,
  command: string,
  threadId: string | null,
  sha256: string,
): InboxActionItem {
  return {
    hostId: "remote-b",
    approval: {
      approval_id: id,
      workspace_id: "ws-build",
      thread_id: threadId,
      action_id: actionId,
      command_sha256: sha256,
      canonical_commands: [command],
      status: "pending",
    },
  };
}

function remoteProject(projectId: string): Project {
  return {
    project_id: projectId,
    name: projectId,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function remoteThread(id: string, title: string): Thread {
  return phase3Thread({
    thread_id: id,
    project_id: "proj-build",
    workspace_id: "ws-build",
    title,
  });
}

type InboxHarness = {
  manager: AppProps["manager"];
  clients: Record<string, AppProps["client"]>;
  respondApproval: ReturnType<typeof vi.fn>;
  respondActionApproval: ReturnType<typeof vi.fn>;
  selectHost: ReturnType<typeof vi.fn>;
  resolveRemote: (threads: Thread[]) => void;
};

function createInboxHarness(
  blockers: {
    tools?: HostApprovalItem[];
    actions?: InboxActionItem[];
    auth?: InboxAuthItem[];
  } = {},
): InboxHarness {
  const tools = blockers.tools ?? [];
  const actions = blockers.actions ?? [];
  const auth = blockers.auth ?? [];
  const localPending = tools.filter(
    (item) => item.hostId === "local-host",
  ).length;
  const remotePending =
    tools.filter((item) => item.hostId === "remote-b").length +
    actions.filter((item) => item.hostId === "remote-b").length;
  const hosts: HostSwitcherHost[] = [
    {
      hostId: "local-host",
      displayName: "Local Workstation",
      kind: "local_embedded",
      status: "connected",
      pendingApprovals: localPending,
      enabled: true,
    },
    {
      hostId: "remote-b",
      displayName: "Build Peer",
      kind: "remote_headless",
      status: "connected",
      pendingApprovals: remotePending,
      enabled: true,
    },
  ];

  const local = createFakeClient();
  local.store.setHostDescriptor("local-host", wiredDescriptor(false));
  local.store.setProjects("local-host", [remoteProject("proj-local")]);
  local.store.setThreads("local-host", "proj-local", [
    phase3Thread({ thread_id: "thread-local", title: "Local thread" }),
  ]);

  const remote = { ...createFakeClient(), hostId: "remote-b" };
  const projects = deferred<Project[]>();
  const threads = deferred<Thread[]>();
  remote.http.listProjects = vi.fn(() => projects.promise);
  remote.http.listThreads = vi.fn(() => threads.promise);
  const resolveRemote = (threadRows: Thread[]) => {
    projects.resolve([
      remoteProject("proj-other"),
      remoteProject("proj-build"),
    ]);
    threads.resolve(threadRows);
  };

  let activeHostId = "local-host";
  const listeners = new Set<() => void>();
  const respondApproval = vi.fn(async () => undefined);
  const respondActionApproval = vi.fn(async () => undefined);
  const selectHost = vi.fn((hostId: string) => {
    activeHostId = hostId;
    for (const listener of listeners) listener();
  });
  const manager = {
    hosts: () => hosts.map((row) => ({ ...row })),
    totalPendingApprovals: () => tools.length + actions.length,
    onUpdate: (listener: () => void) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    activeHostId: () => activeHostId,
    selectHost,
    pendingApprovals: () => tools,
    pendingActionApprovals: () => actions,
    authRequiredThreads: () => auth,
    respondApproval,
    respondActionApproval,
  } as unknown as AppProps["manager"];

  return {
    manager,
    clients: {
      "local-host": local as unknown as AppProps["client"],
      "remote-b": remote as unknown as AppProps["client"],
    },
    respondApproval,
    respondActionApproval,
    selectHost,
    resolveRemote,
  };
}

/** Re-renders App against the manager's active host, as the desktop shell does. */
function SwitchingApp({ harness }: { harness: InboxHarness }) {
  const [hostId, setHostId] = useState(
    () => harness.manager?.activeHostId?.() ?? "local-host",
  );
  useEffect(
    () =>
      harness.manager?.onUpdate(() => {
        setHostId(harness.manager?.activeHostId?.() ?? "local-host");
      }),
    [harness.manager],
  );
  return (
    <AppProviders>
      <App
        client={harness.clients[hostId] ?? harness.clients["local-host"]}
        manager={harness.manager}
      />
    </AppProviders>
  );
}

/** Opens approvals via sidebar footer (works from thread detail where composer host is hidden). */
async function openApprovals(): Promise<void> {
  const footer = await screen.findByRole("button", { name: /^Approvals/i });
  fireEvent.click(footer);
}

async function openInbox(): Promise<HTMLElement> {
  await openApprovals();
  const inbox = document.querySelector('section[aria-label="Approval inbox"]');
  if (!inbox) {
    throw new Error('inbox section[aria-label="Approval inbox"] is missing');
  }
  return inbox as HTMLElement;
}

function inboxRow(inbox: HTMLElement, needle: string): HTMLElement {
  const row = within(inbox)
    .getAllByRole("listitem")
    .find((candidate) => candidate.textContent?.includes(needle));
  if (!row) {
    throw new Error(`inbox has no row containing ${needle}`);
  }
  return row;
}

const QUESTION_A = {
  question: "Pick target",
  options: [
    "staging",
    { id: "prod-id", label: "Production", value: "prod-val" },
    { id: "qa-id", label: "QA" },
  ],
};
const QUESTION_B = { prompt: "Explain rationale" };

/** Placeholder of the thread composer input, used to locate its position. */
const COMPOSER_PLACEHOLDER = "Ask anything, @ to mention, / for actions";

/**
 * The pending-question surface above the composer. It is located from the
 * question text, which must not live inside the timeline scroll container, and
 * must carry its own submit control. A question still rendered inline has no
 * panel outside the timeline, so the lookup throws with that observation.
 */
function pendingQuestionPanel(text: string): HTMLElement {
  const label = screen.getByText(text);
  const timeline = screen.getByTestId("virtual-timeline-scroll");
  let node: HTMLElement | null = label as HTMLElement;
  while (node && node !== document.body) {
    if (node.contains(timeline)) {
      break;
    }
    if (!timeline.contains(node)) {
      const submits = within(node)
        .queryAllByRole("button")
        .some((candidate) =>
          /^(send|submit|answer|respond|confirm)$/i.test(
            candidate.textContent?.trim() ?? "",
          ),
        );
      if (submits) {
        return node;
      }
    }
    node = node.parentElement;
  }
  throw new Error(
    `pending question "${text}" has no panel outside the timeline`,
  );
}

/** A pending question panel that sits above, and outside, the composer. */
function panelAboveComposer(text: string): HTMLElement {
  const panel = pendingQuestionPanel(text);
  const composer = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER);
  expect(panel.contains(composer)).toBe(false);
  expect(
    panel.compareDocumentPosition(composer) & Node.DOCUMENT_POSITION_FOLLOWING,
  ).toBeTruthy();
  return panel;
}

function submitButton(card: HTMLElement): HTMLElement {
  const button = within(card)
    .getAllByRole("button")
    .find((candidate) =>
      /^(send|submit|answer|respond|confirm)$/i.test(
        candidate.textContent?.trim() ?? "",
      ),
    );
  if (!button) {
    throw new Error("questionnaire has no submit control");
  }
  return button;
}

function timelineAnswers(
  submit: ReturnType<typeof vi.fn>,
  approvalId: string,
): Record<string, unknown>[] {
  return submit.mock.calls
    .map(([command]) => command as Record<string, unknown> | undefined)
    .filter(
      (command): command is Record<string, unknown> =>
        command?.method === "approval_respond" &&
        command.approval_id === approvalId,
    );
}

describe("complete approval inbox and questionnaire answering", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
  });

  it("inbox_preserves_the_e2e_selectors", async () => {
    const { GlobalApprovalInbox } = await loadHosts();
    const mounted = render(
      <GlobalApprovalInbox approvals={[]} onApprove={vi.fn()} />,
    );
    expect(
      document.querySelector('section[aria-label="Approval inbox"]'),
    ).not.toBeNull();
    expect(screen.getByText("No pending approvals.")).toBeInTheDocument();
    mounted.unmount();

    render(
      <GlobalApprovalInbox
        approvals={[
          toolApproval("approval-sel", "local-host", "shell", "echo hi"),
        ]}
        onApprove={vi.fn()}
      />,
    );
    const inbox = document.querySelector(
      'section[aria-label="Approval inbox"]',
    ) as HTMLElement;
    expect(within(inbox).getAllByRole("listitem")).toHaveLength(1);
    expect(
      screen.getByRole("button", { name: "Approve approval-sel" }),
    ).toBeInTheDocument();
  });

  it("approval sheet overlays the workspace and closes from close escape and backdrop", async () => {
    const h = createInboxHarness({
      tools: [
        toolApproval(
          "approval-sheet",
          "local-host",
          "shell",
          "echo ok",
          "thread-local",
        ),
      ],
    });
    render(<SwitchingApp harness={h} />);
    expect((await screen.findAllByText("Local thread")).length).toBeGreaterThan(
      0,
    );

    await openApprovals();
    const sheet = screen.getByRole("dialog", { name: /approval inbox/i });
    const inbox = within(sheet).getByRole("region", {
      name: /approval inbox/i,
    });
    fireEvent.click(
      within(inbox).getByRole("button", { name: /approve approval-sheet/i }),
    );
    await waitFor(() =>
      expect(
        callIdentifies(h.respondApproval.mock.calls[0], "approval-sheet"),
      ).toBe(true),
    );

    const pane = screen.getByRole("region", {
      name: "Thread workspace",
      hidden: true,
    });
    // openApprovals() navigates to Braid home draft to reach composer Host trigger.
    expect(pane).toBeInTheDocument();

    fireEvent.click(
      within(sheet).getByRole("button", { name: "Close approvals" }),
    );
    expect(
      screen.queryByRole("dialog", { name: /approval inbox/i }),
    ).toBeNull();

    await openApprovals();
    fireEvent.keyDown(document, { key: "Escape", code: "Escape" });
    expect(
      screen.queryByRole("dialog", { name: /approval inbox/i }),
    ).toBeNull();

    await openApprovals();
    const currentSheet = screen.getByRole("dialog", {
      name: /approval inbox/i,
    });
    const backdrop = Array.from(
      document.querySelectorAll('[role="presentation"]'),
    ).find((node) => !currentSheet.contains(node));
    if (!backdrop) {
      throw new Error("approval sheet is missing its presentation backdrop");
    }
    fireEvent.pointerDown(backdrop, { button: 0 });
    fireEvent.click(backdrop);
    expect(
      screen.queryByRole("dialog", { name: /approval inbox/i }),
    ).toBeNull();
  });

  it("ac012_inbox_previews_every_blocker_and_syncs_header_switcher_tray_counts", async () => {
    const h = createInboxHarness({
      tools: [
        toolApproval("approval-a", "local-host", "shell", "echo hi"),
        toolApproval("approval-b", "remote-b", "bash", "rm -rf build"),
      ],
      actions: [
        actionApproval(
          "approval-act-build",
          "act-build",
          "npm run build",
          "thread-action",
          "a".repeat(64),
        ),
        actionApproval(
          "approval-act-clean",
          "act-clean",
          "rm -rf dist",
          null,
          "b".repeat(64),
        ),
      ],
      auth: [{ hostId: "remote-b", threadId: "thread-auth" }],
    });
    render(<SwitchingApp harness={h} />);
    await openHostPopover();
    const switcher = screen.getByTestId("host-switcher");
    const approvalsTrigger = within(switcher).getByRole("button", {
      name: /approvals, 4 pending/i,
    });
    fireEvent.click(approvalsTrigger);
    const inbox = document.querySelector(
      'section[aria-label="Approval inbox"]',
    ) as HTMLElement;

    expect(within(inbox).getAllByRole("listitem")).toHaveLength(5);
    for (const text of [
      "Local Workstation",
      "local-host",
      "Build Peer",
      "remote-b",
      "shell",
      "echo hi",
      "bash",
      "rm -rf build",
      "act-build",
      "npm run build",
      "a".repeat(64),
      "act-clean",
      "rm -rf dist",
      "b".repeat(64),
      "thread-auth",
    ]) {
      expect(inbox.textContent).toContain(text);
    }
    expect(inbox.textContent).toMatch(/auth[_ -]?required/i);

    expect(approvalsTrigger.textContent).toMatch(/4/);
    expect(within(switcher).getByText(/1\s*pending/i)).toBeInTheDocument();
    expect(within(switcher).getByText(/3\s*pending/i)).toBeInTheDocument();
    await waitFor(() =>
      expect(platformHarness.updateTrayBadge).toHaveBeenCalledWith(4),
    );

    fireEvent.click(
      within(inboxRow(inbox, "act-build")).getByRole("button", {
        name: /run once/i,
      }),
    );
    fireEvent.click(
      within(inboxRow(inbox, "act-clean")).getByRole("button", {
        name: /always trust/i,
      }),
    );
    fireEvent.click(
      within(inboxRow(inbox, "act-build")).getByRole("button", {
        name: /deny/i,
      }),
    );
    expect(h.respondActionApproval).toHaveBeenCalledTimes(3);
    for (const [index, expected] of [
      { approval_id: "approval-act-build", outcome: "allow_once" },
      { approval_id: "approval-act-clean", outcome: "trust_always" },
      { approval_id: "approval-act-build", outcome: "denied" },
    ].entries()) {
      const call = h.respondActionApproval.mock.calls[index];
      expect(call?.some((arg) => arg === "remote-b")).toBe(true);
      expect(actionWirePayload(call)).toEqual(expected);
    }
  });

  async function jumpAndHydrate(
    h: InboxHarness,
    needle: string,
    targetTitle: string,
  ): Promise<void> {
    render(<SwitchingApp harness={h} />);
    const inbox = await openInbox();
    fireEvent.click(
      within(inboxRow(inbox, needle)).getByRole("button", { name: /^jump/i }),
    );
    expect(h.selectHost).toHaveBeenCalledWith("remote-b");
    await act(async () => {
      h.resolveRemote([remoteThread("thread-build", targetTitle)]);
    });
    expect((await screen.findAllByText(targetTitle)).length).toBeGreaterThan(0);
    const switcher = screen.getByTestId("host-switcher");
    expect(
      within(switcher).getByText("Build Peer").closest("button"),
    ).toHaveAttribute("aria-current", "true");
  }

  it("ac012_tool_jump_persists_across_host_switch_until_remote_threads_hydrate", async () => {
    const h = createInboxHarness({
      tools: [
        toolApproval("approval-a", "local-host", "shell", "echo hi"),
        toolApproval(
          "approval-b",
          "remote-b",
          "bash",
          "rm -rf build",
          "thread-build",
        ),
      ],
    });
    await jumpAndHydrate(h, "rm -rf build", "Build thread");
  });

  it("ac012_threaded_quick_action_jump_selects_its_thread_after_hydration", async () => {
    const h = createInboxHarness({
      actions: [
        actionApproval(
          "approval-act-build",
          "act-build",
          "npm run build",
          "thread-build",
          "a".repeat(64),
        ),
      ],
    });
    await jumpAndHydrate(h, "act-build", "Build thread");
  });

  it("ac012_workspace_only_action_jump_opens_the_quick_actions_tab", async () => {
    const h = createInboxHarness({
      actions: [
        actionApproval(
          "approval-act-clean",
          "act-clean",
          "rm -rf dist",
          null,
          "b".repeat(64),
        ),
      ],
    });
    await jumpAndHydrate(h, "act-clean", "Build thread");
    expect(screen.getByRole("tab", { name: /quick actions/i })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      h.clients["remote-b"].store.getState().preferences.drawer?.open,
    ).toBe(true);
  });

  it("ac012_auth_required_jump_selects_the_blocked_thread_after_hydration", async () => {
    const h = createInboxHarness({
      auth: [{ hostId: "remote-b", threadId: "thread-build" }],
    });
    await jumpAndHydrate(h, "thread-build", "Build thread");
  });

  it("ac013_timeline_questionnaire_blocks_blank_answers_and_submits_object_options", async () => {
    const submit = vi.fn(async () => undefined);
    render(
      <ThreadWorkspace
        thread={phase3Thread({ thread_id: "thread-approval-question-a" })}
        turns={[]}
        queuedTurns={[]}
        approvals={[
          questionApproval("approval-question-a", QUESTION_A),
          questionApproval("approval-question-b", QUESTION_B),
        ]}
        followUpBehavior="steer"
        onFollowUpChange={vi.fn()}
        onComposerSubmit={vi.fn()}
        onCommand={submit}
        onGetBlob={vi.fn(async () => new Blob())}
        reviewOpen={false}
        onToggleReview={vi.fn()}
      />,
    );

    // The pending question belongs to the sticky panel above the composer, not
    // to the inline timeline, and it must appear exactly once.
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    expect(timeline).not.toHaveTextContent("Pick target");
    expect(screen.getAllByText("Pick target")).toHaveLength(1);
    const card = panelAboveComposer("Pick target");
    expect(timeline.contains(card)).toBe(false);
    expect(card.textContent).toContain("Production");
    expect(card.textContent).toContain("QA");
    expect(card.textContent).toContain("staging");

    const input = within(card).getByRole("textbox");
    fireEvent.change(input, { target: { value: "" } });
    fireEvent.click(submitButton(card));
    fireEvent.change(input, { target: { value: "   " } });
    fireEvent.click(submitButton(card));
    expect(timelineAnswers(submit, "approval-question-a")).toHaveLength(0);

    for (const [label, answer] of [
      ["Production", "prod-val"],
      ["QA", "qa-id"],
    ] as const) {
      const count = timelineAnswers(submit, "approval-question-a").length;
      fireEvent.click(within(card).getByText(label));
      if (timelineAnswers(submit, "approval-question-a").length === count) {
        fireEvent.click(submitButton(card));
      }
      expect(timelineAnswers(submit, "approval-question-a")).toHaveLength(
        count + 1,
      );
      expect(
        timelineAnswers(submit, "approval-question-a")[count]?.decision,
      ).toEqual({ outcome: "answered", modified_input: null, answer });
    }
  });

  it("ac013_timeline_and_inbox_submit_trimmed_free_text", async () => {
    const submit = vi.fn(async () => undefined);
    const timeline = render(
      <ThreadWorkspace
        thread={phase3Thread({ thread_id: "thread-approval-question-b" })}
        turns={[]}
        queuedTurns={[]}
        approvals={[questionApproval("approval-question-b", QUESTION_B)]}
        followUpBehavior="steer"
        onFollowUpChange={vi.fn()}
        onComposerSubmit={vi.fn()}
        onCommand={submit}
        onGetBlob={vi.fn(async () => new Blob())}
        reviewOpen={false}
        onToggleReview={vi.fn()}
      />,
    );
    // The pending question lives only in the sticky panel above the composer.
    expect(screen.getByTestId("virtual-timeline-scroll")).not.toHaveTextContent(
      "Explain rationale",
    );
    expect(screen.getAllByText("Explain rationale")).toHaveLength(1);
    const card = panelAboveComposer("Explain rationale");
    fireEvent.change(within(card).getByRole("textbox"), {
      target: { value: "  because it is safe  " },
    });
    fireEvent.click(submitButton(card));
    expect(timelineAnswers(submit, "approval-question-b")[0]?.decision).toEqual(
      {
        outcome: "answered",
        modified_input: null,
        answer: "because it is safe",
      },
    );
    timeline.unmount();

    const h = createInboxHarness({
      tools: [
        {
          hostId: "remote-b",
          approval: questionApproval("approval-question-b", QUESTION_B),
        },
      ],
    });
    render(<SwitchingApp harness={h} />);
    const inbox = await openInbox();
    const row = inboxRow(inbox, "approval-question-b");
    fireEvent.change(within(row).getByRole("textbox"), {
      target: { value: "  remote answer  " },
    });
    fireEvent.click(submitButton(row));
    expect(rawDecision(h.respondApproval.mock.calls[0])).toEqual({
      outcome: "answered",
      modified_input: null,
      answer: "remote answer",
    });
  });

  it("ac013_inbox_questionnaire_keeps_host_identity_and_jump_and_reject", async () => {
    const h = createInboxHarness({
      tools: [
        {
          hostId: "remote-b",
          approval: questionApproval("approval-question-a", QUESTION_A),
        },
      ],
    });
    render(<SwitchingApp harness={h} />);
    const inbox = await openInbox();
    const row = inboxRow(inbox, "approval-question-a");

    expect(inbox.textContent).toContain("Build Peer");
    expect(inbox.textContent).toContain("remote-b");
    expect(row.textContent).toContain("Pick target");
    expect(
      within(row).getByRole("button", { name: /^jump/i }),
    ).toBeInTheDocument();
    const reject = within(row).getByRole("button", { name: /^reject/i });
    fireEvent.click(reject);
    expect(rawDecision(h.respondApproval.mock.calls[0])?.outcome).toBe(
      "denied",
    );

    const input = within(row).getByRole("textbox");
    fireEvent.change(input, { target: { value: " " } });
    fireEvent.click(submitButton(row));
    expect(h.respondApproval).toHaveBeenCalledTimes(1);

    const count = h.respondApproval.mock.calls.length;
    fireEvent.click(within(row).getByText("Production"));
    if (h.respondApproval.mock.calls.length === count) {
      fireEvent.click(submitButton(row));
    }
    expect(rawDecision(h.respondApproval.mock.calls[count])).toEqual({
      outcome: "answered",
      modified_input: null,
      answer: "prod-val",
    });

    fireEvent.click(within(row).getByRole("button", { name: /^jump/i }));
    expect(h.selectHost).toHaveBeenCalledWith("remote-b");
  });
});

describe("REQ-007 scoped device settings and diagnostics download", () => {
  type SettingsClient = ReturnType<typeof createFakeClient>;

  function settingsManager() {
    const listeners = new Set<() => void>();
    let activeHostId = "host-a";
    const manager = {
      hosts: () => [
        {
          hostId: "host-a",
          displayName: "Host A",
          kind: "local_embedded",
          status: "connected",
          enabled: true,
        },
        {
          hostId: "host-b",
          displayName: "Host B",
          kind: "local_embedded",
          status: "connected",
          enabled: true,
        },
      ],
      totalPendingApprovals: () => 0,
      onUpdate: (listener: () => void) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      activeHostId: () => activeHostId,
      selectHost: (hostId: string) => {
        activeHostId = hostId;
        for (const listener of listeners) listener();
      },
    } as unknown as AppProps["manager"];
    const select = (hostId: string) => act(() => manager?.selectHost?.(hostId));
    return { manager, select };
  }

  function renderSettingsApp(
    clients: Record<string, SettingsClient>,
    manager?: AppProps["manager"],
  ) {
    const typed = Object.fromEntries(
      Object.entries(clients).map(([id, client]) => [
        id,
        client as unknown as AppProps["client"],
      ]),
    );
    if (!manager) {
      return render(
        <AppProviders>
          <App client={typed["host-a"] ?? Object.values(typed)[0]} />
        </AppProviders>,
      );
    }
    function HostAwareApp() {
      const [hostId, setHostId] = useState(
        () => manager?.activeHostId?.() ?? "host-a",
      );
      useEffect(
        () =>
          manager?.onUpdate?.(() => {
            setHostId(manager?.activeHostId?.() ?? "host-a");
          }),
        [manager],
      );
      return (
        <AppProviders>
          <App client={typed[hostId] ?? typed["host-a"]} manager={manager} />
        </AppProviders>
      );
    }
    return render(<HostAwareApp />);
  }

  it("ac014_settings_ignores_a_late_token_list_from_the_previous_host", async () => {
    const slow = deferred<ReturnType<typeof token>[]>();
    const clientA = createFakeClient();
    clientA.hostId = "host-a";
    Object.assign(clientA.http, { listTokens: vi.fn(() => slow.promise) });
    const clientB = createFakeClient();
    clientB.hostId = "host-b";
    Object.assign(clientB.http, {
      listTokens: vi.fn(async () => [
        { ...token("b-revoked", "B Revoked Phone"), revoked_at: 9 },
        token("b-active", "B Active Laptop"),
      ]),
    });
    const { manager, select } = settingsManager();
    renderSettingsApp({ "host-a": clientA, "host-b": clientB }, manager);

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    select("host-b");
    fireEvent.click(screen.getByRole("button", { name: /^done$/i }));
    fireEvent.click(screen.getByRole("button", { name: /settings/i }));

    expect(await screen.findByText("B Active Laptop")).toBeInTheDocument();
    expect(screen.getByText("B Revoked Phone")).toBeInTheDocument();

    await act(async () => {
      slow.resolve([token("a-late", "A Late Device")]);
      await slow.promise;
    });

    expect(screen.queryByText("A Late Device")).not.toBeInTheDocument();
    expect(screen.getByText("B Active Laptop")).toBeInTheDocument();
  });

  it("ac014_revoked_revoke_is_disabled_and_successful_revoke_refreshes", async () => {
    const client = createFakeClient();
    client.hostId = "host-a";
    const listTokens = vi
      .fn(async () => [
        { ...token("rev-1", "Revoked Phone"), revoked_at: 5 },
        token("act-1", "Active Laptop"),
      ])
      .mockResolvedValueOnce([
        { ...token("rev-1", "Revoked Phone"), revoked_at: 5 },
        token("act-1", "Active Laptop"),
      ])
      .mockResolvedValueOnce([
        { ...token("rev-1", "Revoked Phone"), revoked_at: 5 },
        { ...token("act-1", "Active Laptop"), revoked_at: 7 },
      ]);
    const revokeToken = vi.fn(async () => undefined);
    Object.assign(client.http, { listTokens, revokeToken });
    renderSettingsApp({ "host-a": client });

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    expect(await screen.findByText("Active Laptop")).toBeInTheDocument();

    const revokedButton = screen.getByRole("button", {
      name: /revoke revoked phone/i,
    });
    const activeButton = screen.getByRole("button", {
      name: /revoke active laptop/i,
    });
    expect(revokedButton).toBeDisabled();
    expect(activeButton).toBeEnabled();

    fireEvent.click(activeButton);
    await waitFor(() => expect(revokeToken).toHaveBeenCalledWith("act-1"));
    await waitFor(() => expect(listTokens).toHaveBeenCalledTimes(2));
    expect(screen.getByText("Revoked")).toBeInTheDocument();
  });

  it("ac014_settings_load_revoke_and_export_failures_render_inline", async () => {
    const client = createFakeClient();
    client.hostId = "host-a";
    const listTokens = vi.fn(async () => [token("act-1", "Active Laptop")]);
    const revokeToken = vi.fn(async () => undefined);
    const downloadDiagnostics = vi.fn(async () => ({
      blob: new Blob(["diagnostics"]),
      filename: "diagnostics.json",
    }));
    Object.assign(client.http, {
      listTokens,
      revokeToken,
      downloadDiagnostics,
    });
    renderSettingsApp({ "host-a": client });

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    expect(await screen.findByText("Active Laptop")).toBeInTheDocument();
    const dialog = screen.getByRole("dialog");

    revokeToken.mockRejectedValueOnce(new Error("revoke exploded"));
    fireEvent.click(
      within(dialog).getByRole("button", { name: /revoke active laptop/i }),
    );
    expect(
      await within(dialog).findByText("revoke exploded"),
    ).toBeInTheDocument();

    downloadDiagnostics.mockRejectedValueOnce(new Error("export exploded"));
    fireEvent.click(
      within(dialog).getByRole("button", { name: /export diagnostics/i }),
    );
    expect(
      await within(dialog).findByText("export exploded"),
    ).toBeInTheDocument();

    listTokens.mockRejectedValueOnce(new Error("load exploded"));
    revokeToken.mockResolvedValueOnce(undefined);
    fireEvent.click(
      within(dialog).getByRole("button", { name: /revoke active laptop/i }),
    );
    expect(
      await within(dialog).findByText("load exploded"),
    ).toBeInTheDocument();
  });

  it("ac014_export_diagnostics_attaches_anchor_and_defers_url_revocation", async () => {
    const client = createFakeClient();
    client.hostId = "host-a";
    const downloadDiagnostics = vi.fn(async () => ({
      blob: new Blob(["diagnostics"]),
      filename: "diagnostics.json",
    }));
    Object.assign(client.http, { downloadDiagnostics });
    renderSettingsApp({ "host-a": client });

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    const dialog = screen.getByRole("dialog");

    const events: string[] = [];
    const revoke = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {
      events.push("revoke");
    });
    const create = vi
      .spyOn(URL, "createObjectURL")
      .mockReturnValue("blob:diagnostics-url");
    const originalAppend = document.body.appendChild.bind(document.body);
    let revokeCountAtAppend: number | null = null;
    const append = vi.spyOn(document.body, "appendChild").mockImplementation(((
      node: Node,
    ) => {
      if (
        node instanceof HTMLAnchorElement &&
        node.download === "diagnostics.json"
      ) {
        events.push("append");
        revokeCountAtAppend = revoke.mock.calls.length;
      }
      return originalAppend(node);
    }) as typeof document.body.appendChild);

    fireEvent.click(
      within(dialog).getByRole("button", { name: /export diagnostics/i }),
    );
    await waitFor(() => expect(create).toHaveBeenCalled());

    expect(events).toContain("append");
    expect(revokeCountAtAppend).toBe(0);
    expect(revoke).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(revoke).toHaveBeenCalledWith("blob:diagnostics-url"),
    );

    append.mockRestore();
    create.mockRestore();
    revoke.mockRestore();
  });
});

describe("settings project policy", () => {
  type ProjectPolicyDialogProps = {
    open: boolean;
    hostId?: string;
    projects?: Project[];
    onToggleAutoWorktree?: (
      projectId: string,
      enabled: boolean,
    ) => Promise<void>;
  };

  async function renderProjectSettings(
    overrides: Partial<ProjectPolicyDialogProps> = {},
  ) {
    const { HostSettingsDialog } = await loadHosts();
    const Dialog =
      HostSettingsDialog as unknown as ComponentType<ProjectPolicyDialogProps>;
    const props: ProjectPolicyDialogProps = {
      open: true,
      hostId: "host-a",
      projects: [
        { ...trayProject("proj-a", "Project A"), auto_worktree: false },
        { ...trayProject("proj-b", "Project B"), auto_worktree: true },
      ],
      onToggleAutoWorktree: vi.fn(async () => undefined),
      ...overrides,
    };
    const view = render(<Dialog {...props} />);
    return { Dialog, view, dialog: screen.getByRole("dialog") };
  }

  it("ac009_settings_toggles_one_project_without_touching_another", async () => {
    const pending = deferred<void>();
    const onToggleAutoWorktree = vi.fn(() => pending.promise);
    const { dialog } = await renderProjectSettings({ onToggleAutoWorktree });

    expect(
      within(dialog).getByRole("heading", { name: /projects/i }),
    ).toBeInTheDocument();
    const a = within(dialog).getByRole("checkbox", {
      name: /project a/i,
    });
    const b = within(dialog).getByRole("checkbox", {
      name: /project b/i,
    });
    expect(a).not.toBeChecked();
    expect(b).toBeChecked();

    fireEvent.click(a);
    expect(onToggleAutoWorktree).toHaveBeenCalledWith("proj-a", true);
    expect(a).toBeDisabled();
    expect(b).toBeEnabled();
    expect(b).toBeChecked();

    await act(async () => {
      pending.resolve();
      await pending.promise;
    });
    expect(a).toBeEnabled();
  });

  it("ac009_settings_failure_alerts_only_the_failed_project", async () => {
    const onToggleAutoWorktree = vi.fn(async () => {
      throw new Error("policy rejected");
    });
    const { dialog } = await renderProjectSettings({ onToggleAutoWorktree });
    const a = within(dialog).getByRole("checkbox", {
      name: /project a/i,
    });
    const b = within(dialog).getByRole("checkbox", {
      name: /project b/i,
    });

    fireEvent.click(a);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "policy rejected",
    );
    expect(
      within(dialog).getByRole("checkbox", { name: /project a/i }),
    ).not.toBeChecked();
    expect(b).toBeChecked();
    expect(a).toBeEnabled();
  });

  it("ac009_settings_clears_projects_and_errors_on_host_switch", async () => {
    const onToggleAutoWorktree = vi.fn(async () => {
      throw new Error("policy rejected");
    });
    const { Dialog, view } = await renderProjectSettings({
      projects: [
        { ...trayProject("proj-a", "Project A"), auto_worktree: false },
      ],
      onToggleAutoWorktree,
    });

    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("checkbox", {
        name: /project a/i,
      }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "policy rejected",
    );

    view.rerender(
      <Dialog
        open
        hostId="host-b"
        projects={[
          { ...trayProject("proj-b", "Project B"), auto_worktree: true },
        ]}
        onToggleAutoWorktree={vi.fn(async () => undefined)}
      />,
    );

    expect(screen.queryByText("Project A")).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(
      within(screen.getByRole("dialog")).getByRole("checkbox", {
        name: /project b/i,
      }),
    ).toBeChecked();
  });
});

describe("project actions reveal visibility by host", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
    platformHarness.revealInFileManager.mockClear();
    // Project headers are the only sidebar arrangement; groups render by default.
  });

  function menuEntry(name: RegExp): HTMLElement | null {
    return (
      screen.queryByRole("menuitem", { name }) ??
      screen.queryByRole("option", { name }) ??
      screen.queryByRole("button", { name }) ??
      screen.queryByText(name)
    );
  }

  function menuHas(name: RegExp): boolean {
    return menuEntry(name) !== null;
  }

  async function openActions(): Promise<void> {
    const header = document.querySelector('[data-project-id="proj-1"]');
    expect(header, "project header in the grouped list").not.toBeNull();
    const row = (header as HTMLElement).closest("div") as HTMLElement | null;
    expect(row, "project row").not.toBeNull();
    fireEvent.mouseEnter(row as HTMLElement);
    const trigger = within(row as HTMLElement).queryByRole("button", {
      name: "Project actions",
    });
    expect(
      trigger,
      "Project actions control on the project row",
    ).not.toBeNull();
    fireEvent.click(trigger as HTMLElement);
  }

  it("reveal_in_finder_is_shown_only_for_local_desktop_hosts", async () => {
    const wired = createWiredHarness("thread-2");
    const local = render(
      <AppProviders>
        <App client={wired.client} manager={wired.manager} />
      </AppProviders>,
    );
    await openActions();
    expect(menuHas(/copy project name/i)).toBe(true);
    expect(menuHas(/reveal in finder/i)).toBe(true);
    fireEvent.click(menuEntry(/reveal in finder/i) as HTMLElement);
    await waitFor(() =>
      expect(platformHarness.revealInFileManager).toHaveBeenCalledWith(
        wired.projectRoot,
      ),
    );
    local.unmount();

    platformHarness.mode = "web";
    const web = render(
      <AppProviders>
        <App client={wired.client} manager={wired.manager} />
      </AppProviders>,
    );
    await openActions();
    expect(menuHas(/reveal in finder/i)).toBe(false);
    web.unmount();

    platformHarness.mode = "tauri";
    const Sidebar = ProjectSidebar as unknown as ComponentType<
      Record<string, unknown>
    >;
    render(
      <Sidebar
        projects={[trayProject("proj-1", "braid")]}
        threadsByProject={{ "proj-1": [] }}
        selectedProjectId="proj-1"
        mode="tauri"
        hostKind="remote_headless"
        onCreateProject={vi.fn(async () => undefined)}
      />,
    );
    await openActions();
    expect(menuHas(/copy project name/i)).toBe(true);
    expect(menuHas(/reveal in finder/i)).toBe(false);
  });
});

describe("provider refresh across hosts", () => {
  type RefreshHarness = {
    clients: Record<string, AppProps["client"]>;
    manager: NonNullable<AppProps["manager"]>;
    resolveA: (providers: HostDescriptor["available_providers"]) => void;
    refreshCalls: (hostId: string) => number;
  };

  function refreshDescriptor(
    hostId: string,
    refreshed: boolean,
  ): HostDescriptor {
    const provider = {
      provider_id: "codex",
      display_name: "Codex",
      version: null,
      health: { status: "ready" as const, detail: null },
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
        permission_modes: [
          "supervised",
          "auto_accept_edits",
          "auto",
          "full_access",
        ] as HostDescriptor["available_providers"][number]["capabilities"]["permission_modes"],
      },
      models: [
        {
          model_id: "codex-model-1",
          display_name: "Codex model",
          reasoning_efforts: ["medium"],
          default_reasoning_effort: "medium",
        },
      ],
    };
    if (refreshed) {
      provider.models.push({
        model_id: "refreshed-model",
        display_name: "Refreshed model",
        reasoning_efforts: ["high"],
        default_reasoning_effort: "high",
      });
    }
    return {
      host_id: hostId,
      display_name: hostId,
      kind: hostId === "host-a" ? "local_embedded" : "remote_headless",
      os: "darwin",
      arch: "arm64",
      server_version: "0.1.0",
      protocol_version: 1,
      min_compatible_protocol: 1,
      available_providers: [provider],
      capabilities: hostCapabilities(),
    };
  }

  function makeHarness(): RefreshHarness {
    const clients: Record<
      string,
      ReturnType<typeof createFakeClient> & {
        hostId: string;
      }
    > = {};
    for (const hostId of ["host-a", "host-b"]) {
      const client = createFakeClient();
      client.hostId = hostId;
      client.store.setHostDescriptor(hostId, refreshDescriptor(hostId, false));
      const project: Project = {
        project_id: "proj-1",
        name: "braid",
        root_path: `/work/${hostId}`,
        default_branch: "main",
        created_at: 1,
        updated_at: 1,
      };
      const thread = phase3Thread({
        thread_id: `thread-${hostId}`,
        project_id: "proj-1",
      });
      client.store.setProjects(hostId, [project]);
      client.store.setThreads(hostId, "proj-1", [thread]);
      client.http.listProjects = vi.fn(async () => [project]);
      client.http.listThreads = vi.fn(async () => [thread]);
      client.http.listWorkspaces = vi.fn(async () => []);
      clients[hostId] = client;
    }

    const pending = deferred<HostDescriptor["available_providers"]>();
    const originalSubmit = clients["host-a"]!.submit.getMockImplementation() as
      | ((command: unknown) => Promise<unknown>)
      | undefined;
    (clients["host-a"]!.submit as ReturnType<typeof vi.fn>).mockImplementation(
      async (command: unknown) => {
        const method = (command as { method?: string } | null)?.method;
        if (method === "provider_refresh") {
          return { providers: await pending.promise };
        }
        return originalSubmit?.(command);
      },
    );

    let activeHostId = "host-a";
    const listeners = new Set<() => void>();
    const manager = {
      hosts: () => [
        {
          hostId: "host-a",
          displayName: "Host A",
          kind: "local_embedded",
          status: "connected",
          pendingApprovals: 0,
          enabled: true,
        },
        {
          hostId: "host-b",
          displayName: "Host B",
          kind: "remote_headless",
          status: "connected",
          pendingApprovals: 0,
          enabled: true,
        },
      ],
      totalPendingApprovals: () => 0,
      onUpdate: (listener: () => void) => {
        listeners.add(listener);
        return () => {
          listeners.delete(listener);
        };
      },
      activeHostId: () => activeHostId,
      selectHost: (hostId: string) => {
        activeHostId = hostId;
        for (const listener of listeners) listener();
      },
    } as unknown as NonNullable<AppProps["manager"]>;

    return {
      clients: clients as Record<string, AppProps["client"]>,
      manager,
      resolveA: (providers) => pending.resolve(providers),
      refreshCalls: (hostId) =>
        (clients[hostId]!.submit as ReturnType<typeof vi.fn>).mock.calls.filter(
          ([command]) =>
            (command as { method?: string } | null)?.method ===
            "provider_refresh",
        ).length,
    };
  }

  function RefreshSwitchingApp({ harness }: { harness: RefreshHarness }) {
    const [hostId, setHostId] = useState(
      () => harness.manager.activeHostId?.() ?? "host-a",
    );
    useEffect(
      () =>
        harness.manager.onUpdate(() => {
          setHostId(harness.manager.activeHostId?.() ?? "host-a");
        }),
      [harness.manager],
    );
    return (
      <AppProviders>
        <App
          client={harness.clients[hostId] ?? harness.clients["host-a"]!}
          manager={harness.manager}
        />
      </AppProviders>
    );
  }

  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
  });

  it("ac006_a_refresh_resolved_after_a_host_switch_updates_only_the_issuing_host", async () => {
    const h = makeHarness();
    render(<RefreshSwitchingApp harness={h} />);

    fireEvent.click(await screen.findByRole("button", { name: "Models" }));
    expect(
      await screen.findByRole("listbox", { name: "Agents" }),
    ).toBeInTheDocument();
    expect(h.refreshCalls("host-a")).toBe(1);

    act(() => {
      h.manager.selectHost?.("host-b");
    });
    await act(async () => {
      h.resolveA(refreshDescriptor("host-a", true).available_providers);
    });

    const modelIds = (hostId: string): string[] =>
      h.clients[hostId]!.store.getState().hosts[
        hostId
      ]?.descriptor?.available_providers.flatMap((provider) =>
        provider.models.map((model) => model.model_id),
      ) ?? [];
    await waitFor(() =>
      expect(modelIds("host-a")).toContain("refreshed-model"),
    );
    expect(modelIds("host-b")).not.toContain("refreshed-model");
    expect(h.refreshCalls("host-b")).toBe(0);
  });

  it("ac010_permission_slots_are_rederived_when_the_active_host_switches", async () => {
    const user = userEvent.setup();
    const h = makeHarness();
    // Host A's provider advertises four modes; Host B's older provider only
    // advertises Supervised and Full Access.
    const hostB = h.clients["host-b"]!;
    const descriptorB = hostB.store.getState().hosts["host-b"]!.descriptor!;
    const providerB = descriptorB.available_providers[0]!;
    providerB.capabilities.permission_modes = ["supervised", "full_access"];
    hostB.store.setHostDescriptor("host-b", { ...descriptorB });

    render(<RefreshSwitchingApp harness={h} />);

    await openPermissions(user);
    expect(permissionSegments()).toHaveLength(4);
    for (const segment of permissionSegments()) {
      expect(segment).not.toHaveAttribute("aria-disabled", "true");
    }

    act(() => {
      h.manager.selectHost?.("host-b");
    });

    await openPermissions(user);
    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    expect(segments[1]).toHaveAttribute("aria-disabled", "true");
    expect(segments[2]).toHaveAttribute("aria-disabled", "true");
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");
    expect(segments[0]).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("Permissions")).toBeInTheDocument();
  });
});

/** Step 8 arrangement commands target only the active host's rows. */
describe("Step 8 arrangement on the active host", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
  });

  it("dispatches pin and snooze with the active host's thread id and no host override", async () => {
    const client = createFakeClient();
    const projectRow: Project = {
      project_id: "proj-1",
      name: "braid",
      root_path: "/work/braid",
      default_branch: "main",
      created_at: 1,
      updated_at: 1,
    };
    const row: Thread = {
      ...phase3Thread(),
      thread_id: "active-row",
      title: "Active row",
      status: "idle",
      pinned_at: null,
      snoozed_until: null,
      archived_at: null,
      updated_at: 10,
    };
    client.store.setHostDescriptor(client.hostId, wiredDescriptor(false));
    client.store.setProjects(client.hostId, [projectRow]);
    client.store.applySnapshot(client.hostId, row.thread_id, {
      thread: row,
      turns: [],
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      subagents: [],
      committed_seq: 1,
      hot: null,
    });
    client.http.listProjects.mockResolvedValue([projectRow]);
    client.http.listThreads.mockResolvedValue([row]);

    render(
      <AppProviders>
        <App client={client as never} />
      </AppProviders>,
    );
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const card = await within(sidebar).findByRole("button", {
      name: "Active row",
    });
    fireEvent.mouseEnter(card.closest("[data-thread-card]") as HTMLElement);
    fireEvent.click(
      within(card.closest("[data-thread-card]") as HTMLElement).getByRole(
        "button",
        { name: "Pin thread" },
      ),
    );

    await waitFor(() =>
      expect(
        client.submit.mock.calls
          .map(([command]) => command as Record<string, unknown>)
          .filter((command) => command.method === "thread_pin"),
      ).toEqual([
        expect.objectContaining({
          method: "thread_pin",
          thread_id: "active-row",
        }),
      ]),
    );
    expect(
      client.submit.mock.calls
        .map(([command]) => command as Record<string, unknown>)
        .every((command) => !("host_id" in command)),
    ).toBe(true);
  });
});

// Provider maintenance belongs to the active host only: a connected peer that
// is not selected must neither be checked nor apply its behind result.

type UpdateMockClient = {
  store: AppProps["client"]["store"];
  submit: {
    getMockImplementation: () => ((command: unknown) => unknown) | undefined;
    mockImplementation: (fn: (command: unknown) => unknown) => void;
    mock: { calls: unknown[][] };
  };
};

function updateProviderSummary(
  providerId: string,
  displayName: string,
): import("@braid/protocol-ts").ProviderSummary {
  return {
    provider_id: providerId,
    display_name: displayName,
    version: "1.0.0",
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
      permission_modes:
        providerId === "codex" || providerId === "claude"
          ? ([
              "supervised",
              "auto_accept_edits",
              "auto",
              "full_access",
            ] as import("@braid/protocol-ts").ProviderSummary["capabilities"]["permission_modes"])
          : providerId === "opencode"
            ? ([
                "supervised",
                "auto_accept_edits",
                "full_access",
              ] as import("@braid/protocol-ts").ProviderSummary["capabilities"]["permission_modes"])
            : ([
                "supervised",
                "full_access",
              ] as import("@braid/protocol-ts").ProviderSummary["capabilities"]["permission_modes"]),
    },
    models: [],
  };
}

function wireProviderCheck(
  client: UpdateMockClient,
  result: { providers: import("@braid/protocol-ts").ProviderUpdateCheck[] },
): void {
  const original = client.submit.getMockImplementation();
  client.submit.mockImplementation(async (command: unknown) => {
    const record = command as Record<string, unknown>;
    if (record.method === "provider_update_check") {
      return result;
    }
    return original?.(command);
  });
}

function updateCalls(client: UpdateMockClient): number {
  return client.submit.mock.calls.filter(([command]) => {
    return (
      (command as Record<string, unknown> | undefined)?.method ===
      "provider_update_check"
    );
  }).length;
}

describe("provider update host isolation", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "tauri";
  });

  it("checks the active host only and applies the behind result after a switch", async () => {
    const harness = createInboxHarness();
    const local = harness.clients["local-host"] as unknown as UpdateMockClient;
    const remote = harness.clients["remote-b"] as unknown as UpdateMockClient;
    for (const [client, hostId, providerId, name] of [
      [local, "local-host", "codex", "Codex"],
      [remote, "remote-b", "opencode", "OpenCode"],
    ] as const) {
      const existing = client.store.getState().hosts[hostId]?.descriptor;
      client.store.setHostDescriptor(hostId, {
        ...(existing ?? { ...wiredDescriptor(false), host_id: hostId }),
        host_id: hostId,
        available_providers: [updateProviderSummary(providerId, name)],
      });
    }
    wireProviderCheck(local, {
      providers: [
        {
          provider_id: "codex",
          installed_version: "1.0.0",
          latest_version: "2.0.0",
          availability: "available",
          command: "codex update",
          command_digest: "a".repeat(64),
        },
      ],
    });
    wireProviderCheck(remote, {
      providers: [
        {
          provider_id: "opencode",
          installed_version: "1.0.0",
          latest_version: "2.0.0",
          availability: "available",
          command: "opencode upgrade",
          command_digest: "b".repeat(64),
        },
      ],
    });

    render(<SwitchingApp harness={harness} />);
    await waitFor(() => expect(updateCalls(local)).toBe(1));
    expect(updateCalls(remote)).toBe(0);
    expect(
      await screen.findByRole("button", { name: "Provider updates" }),
    ).toBeInTheDocument();

    act(() => {
      (harness.selectHost as unknown as (hostId: string) => void)("remote-b");
    });
    await waitFor(() => expect(updateCalls(remote)).toBe(1));
    expect(updateCalls(local)).toBe(1);
  });
});

describe("Step 4 local-folder flow across hosts", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.pickDirectory.mockReset();
    platformHarness.pickDirectory.mockResolvedValue(null);
  });

  function modalClient(
    descriptor: HostDescriptor,
    listFs?: (path?: string) => Promise<FsListResponse>,
  ) {
    const client = createFakeClient();
    client.store.setHostDescriptor("local-host", descriptor);
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);
    if (listFs) {
      client.http.listFs = vi.fn(listFs);
    }
    const manager = {
      hosts: () => [],
      totalPendingApprovals: () => 0,
      onUpdate: () => () => undefined,
    } as unknown as AppProps["manager"];
    render(
      <AppProviders>
        <App
          client={client as unknown as AppProps["client"]}
          manager={manager}
        />
      </AppProviders>,
    );
    return client;
  }

  async function openSources(user: ReturnType<typeof userEvent.setup>) {
    const navigation = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(navigation).getByRole("button", { name: "Add project" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    expect(
      within(dialog).getByRole("listbox", { name: "Sources" }),
    ).toBeInTheDocument();
    return dialog;
  }

  it("local desktop Local folder picks a directory natively and registers it", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "tauri";
    platformHarness.pickDirectory.mockResolvedValueOnce("/local/checkout");
    const client = modalClient(wiredDescriptor(false));
    client.http.createProject.mockResolvedValueOnce({
      project_id: "proj-native",
      name: "checkout",
      root_path: "/local/checkout",
      default_branch: "main",
      created_at: 1,
      updated_at: 1,
    });

    const dialog = await openSources(user);
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );

    await waitFor(() =>
      expect(platformHarness.pickDirectory).toHaveBeenCalled(),
    );
    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith({
        name: "checkout",
        root_path: "/local/checkout",
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    expect(client.store.getState().hosts[client.hostId]?.projects).toEqual([
      expect.objectContaining({
        project_id: "proj-native",
        name: "checkout",
        root_path: "/local/checkout",
      }),
    ]);
  });

  it("browser remote Local folder offers manual path and the remote browser", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "web";
    const descriptor = {
      ...wiredDescriptor(false),
      kind: "remote_headless" as const,
      capabilities: hostCapabilities({ supports_remote_fs: true }),
    };
    const client = modalClient(
      descriptor,
      async (path?: string): Promise<FsListResponse> => ({
        current_path: path ?? "",
        parent_path: null,
        roots: ["/web"],
        entries: path
          ? []
          : [{ name: "project", path: "/web/project", kind: "directory" }],
      }),
    );

    const dialog = await openSources(user);
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );
    expect(
      await within(dialog).findByRole("heading", {
        name: "Add existing project",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
    ).toBeInTheDocument();
    expect(platformHarness.pickDirectory).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "Browse" }));
    const browser = await screen.findByRole("region", {
      name: /remote directories/i,
    });
    await user.click(within(browser).getByRole("button", { name: "project" }));
    await user.click(
      within(browser).getByRole("button", { name: "Select this folder" }),
    );
    expect(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
    ).toHaveValue("/web/project");
  });

  it("New project Options Add existing project follows the same remote branch", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "web";
    const descriptor = {
      ...wiredDescriptor(false),
      kind: "remote_headless" as const,
      capabilities: hostCapabilities({ supports_remote_fs: false }),
    };
    modalClient(descriptor);

    const dialog = await openSources(user);
    await user.click(
      within(dialog).getByRole("option", { name: "New project" }),
    );
    await within(dialog).findByRole("heading", { name: "New project" });
    const options = within(dialog).getByRole("group", { name: "Options" });
    await user.click(
      within(options).getByRole("button", { name: "Add existing project" }),
    );

    expect(
      await within(dialog).findByRole("heading", {
        name: "Add existing project",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
    ).toBeInTheDocument();
  });

  it("remote registration errors stay verbatim inside the modal", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "web";
    const descriptor = {
      ...wiredDescriptor(false),
      kind: "remote_headless" as const,
      capabilities: hostCapabilities({ supports_remote_fs: false }),
    };
    const client = modalClient(descriptor);
    const message = "403 path outside allowed roots";
    client.http.createProject.mockRejectedValueOnce(new Error(message));

    const dialog = await openSources(user);
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/outside",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create project" }),
    );

    expect(await within(dialog).findByRole("alert")).toHaveTextContent(message);
    expect(screen.getByRole("dialog", { name: "Add project" })).toBe(dialog);
  });
});
