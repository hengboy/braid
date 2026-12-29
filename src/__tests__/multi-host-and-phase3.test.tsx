import { createBraidStore } from "@braid/client-runtime";
import type {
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
import type { HostSwitcherHost } from "../features/hosts";
import { ProjectSidebar } from "../features/projects/ProjectSidebar";
import { diffTabId, WorkbenchPanel } from "../features/review";
import { Composer } from "../features/thread/Composer";
import { ThreadListColumn } from "../features/thread/ThreadListColumn";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";
import { getPlatform, type TrayAction, type TrayMenuModel } from "../platform";
import { defaultHostCapabilities, makeHostDescriptor } from "./host-fixtures";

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
  mode: "desktop" as "desktop" | "web",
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

/** Opens the composer Host popover from the No Project draft. */
async function openHostPopover(): Promise<void> {
  const newThread = screen.queryByRole("button", { name: "New Thread" });
  if (newThread) {
    fireEvent.click(newThread);
    // New Thread asks for a project first; No Project is the draft here.
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    fireEvent.click(
      within(picker).getByRole("option", { name: /no project/i }),
    );
  }
  const trigger = await screen.findByRole("button", { name: /switch host:/i });
  fireEvent.click(trigger);
}

/** Dismisses the composer Host popover so a modal Settings can take over. */
async function closeHostPopover(): Promise<void> {
  fireEvent.keyDown(document, { key: "Escape", code: "Escape" });
  await waitFor(() => {
    const switcher = screen.queryByTestId("host-switcher");
    expect(switcher === null || switcher.closest("[hidden]") !== null).toBe(
      true,
    );
  });
}

/** Opens Settings on the Hosts pane, which now owns peer administration. */
async function openHostsSettings(): Promise<HTMLElement> {
  fireEvent.click(await screen.findByRole("button", { name: /^settings$/i }));
  const settings = await screen.findByRole("dialog", { name: "Settings" });
  fireEvent.click(within(settings).getByRole("button", { name: "Hosts" }));
  await within(settings).findByRole("heading", { level: 3, name: "Hosts" });
  return settings;
}

/** The peer card one display name owns inside the Hosts settings pane. */
function settingsHostCard(settings: HTMLElement, name: string): HTMLElement {
  const card = within(settings)
    .getAllByText(name)
    .map((node) => node.closest("li"))
    .find((node): node is HTMLLIElement => node !== null);
  if (!card) {
    throw new Error(`no Hosts settings card for ${name}`);
  }
  return card;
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
    platformHarness.mode = "desktop";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
  });

  it("host_switcher_lists_local_and_remote_hosts_with_status_and_badges", async () => {
    const { HostSwitcher } = await loadHosts();
    const onSelect = vi.fn();

    render(
      <HostSwitcher
        hosts={switcherHosts()}
        activeHostId="local-host"
        onSelect={onSelect}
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

    // Peer management moved to Settings -> Hosts, so the switcher only
    // switches and offers no Add/Edit/Disable/Enable/Remove controls.
    for (const pattern of [/add/i, /edit/i, /disable|enable/i, /remove/i]) {
      expect(
        within(switcher).queryByRole("button", { name: pattern }),
      ).not.toBeInTheDocument();
    }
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

    const settings = screen.getByRole("dialog", { name: "Settings" });
    fireEvent.click(within(settings).getByRole("button", { name: "Devices" }));
    expect(
      within(settings).getByRole("heading", { name: "Paired devices" }),
    ).toBeInTheDocument();
    expect(within(settings).getByText("MacBook Pro")).toBeInTheDocument();
    expect(within(settings).getByText("iPhone")).toBeInTheDocument();

    // Revoking needs the inline confirmation before the callback runs.
    fireEvent.click(
      within(settings).getByRole("button", { name: "Revoke iPhone" }),
    );
    expect(onRevoke).not.toHaveBeenCalled();
    fireEvent.click(
      within(settings).getByRole("button", { name: "Revoke device" }),
    );
    expect(onRevoke).toHaveBeenCalledWith("token-2");

    fireEvent.click(
      within(settings).getByRole("button", { name: "About & Diagnostics" }),
    );
    expect(
      within(settings).getByRole("heading", { name: "Support bundle" }),
    ).toBeInTheDocument();
    fireEvent.click(
      within(settings).getByRole("button", { name: /export diagnostics/i }),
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
      pendingApprovals: () => [],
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

  it("app_project_filter_switches_active_host_from_host_pills", async () => {
    const client = createFakeClient();
    const selectHost = vi.fn();
    const manager = {
      hosts: () => [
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
          status: "connected",
          pendingApprovals: 0,
          enabled: true,
        },
      ],
      totalPendingApprovals: () => 0,
      pendingApprovals: () => [],
      onUpdate: () => () => undefined,
      activeHostId: () => "remote-1",
      selectHost,
    };
    const props = { client, manager } as unknown as AppProps;

    render(
      <AppProviders>
        <App {...props} />
      </AppProviders>,
    );

    fireEvent.click(
      await screen.findByRole("button", { name: "Project filter" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    const group = within(dialog).getByRole("group", { name: "Switch host" });
    // The manager's active host differs from the client host, so this also
    // proves the popup reads `activeHostId` instead of falling back to it.
    expect(
      within(group).getByRole("button", { name: /Remote One/ }),
    ).toHaveAttribute("aria-current", "true");

    fireEvent.click(
      within(group).getByRole("button", { name: /Local Workstation/ }),
    );
    expect(selectHost).toHaveBeenCalledWith("local-host");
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
      pendingApprovals: () => [],
      onUpdate: () => () => undefined,
    };
    const props = { client, manager } as unknown as AppProps;

    render(
      <AppProviders>
        <App {...props} />
      </AppProviders>,
    );

    fireEvent.click(await screen.findByRole("button", { name: /settings/i }));
    const settingsDialog = await screen.findByRole("dialog", {
      name: "Settings",
    });
    fireEvent.click(
      within(settingsDialog).getByRole("button", { name: "Devices" }),
    );
    expect(
      within(settingsDialog).getByRole("heading", { name: "Paired devices" }),
    ).toBeInTheDocument();
    expect(await screen.findByText("MacBook Pro")).toBeInTheDocument();
    expect(screen.getByText("iPhone")).toBeInTheDocument();

    fireEvent.click(
      within(settingsDialog).getByRole("button", { name: "Revoke iPhone" }),
    );
    expect(revokeToken).not.toHaveBeenCalled();
    fireEvent.click(
      within(settingsDialog).getByRole("button", { name: "Revoke device" }),
    );
    await waitFor(() => expect(revokeToken).toHaveBeenCalledWith("token-2"));

    fireEvent.click(
      within(settingsDialog).getByRole("button", {
        name: "About & Diagnostics",
      }),
    );
    fireEvent.click(
      within(settingsDialog).getByRole("button", {
        name: /export diagnostics/i,
      }),
    );
    await waitFor(() => expect(downloadDiagnostics).toHaveBeenCalled());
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
    platformHarness.mode = "desktop";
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

  it("app_routes_tray_actions_to_hosts_settings_add_host_and_thread", async () => {
    const h = createTrayHarness();
    renderTrayApp(h);
    await waitFor(() => expect(platformHarness.trayListener).not.toBeNull());

    act(() => {
      platformHarness.trayListener?.({ kind: "host", hostId: "remote-1" });
    });
    expect(h.selectHost).toHaveBeenCalledWith("remote-1");

    act(() => {
      platformHarness.trayListener?.({ kind: "settings" });
    });
    const traySettings = await screen.findByRole("dialog", {
      name: "Settings",
    });
    fireEvent.click(
      within(traySettings).getByRole("button", { name: "Devices" }),
    );
    expect(await screen.findByText("MacBook Pro")).toBeInTheDocument();
    expect(h.listTokens).toHaveBeenCalled();

    act(() => {
      platformHarness.trayListener?.({ kind: "add_host" });
    });
    // Settings syncs to Hosts in place, so the registry dialog mounts in the
    // same modal tree and stays reachable through accessible queries.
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
    ...defaultHostCapabilities,
    supports_pty: true,
    supports_paginated_diff: true,
    ...overrides,
  };
}

function limitedDescriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: "remote-host",
    display_name: "Remote Host",
    kind: "remote_headless",
    os: "linux",
    arch: "x86_64",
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
  });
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
      mode: "desktop" as const,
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
      mode: "desktop",
      getLocalHostEndpoint: vi.fn(async () => ({
        base_url: "http://127.0.0.1:1",
        ws_url: "ws://127.0.0.1:1",
      })),
      pickDirectory,
      pickExternalPath: vi.fn(async () => null),
      saveTextFile: vi.fn(async () => null),
      openInExternalEditor: vi.fn(async () => undefined),
      openExternalUrl: vi.fn(async () => undefined),
      revealInFileManager: vi.fn(async () => undefined),
      windowControl: vi.fn(async () => undefined),
      updateTrayBadge: vi.fn(async () => undefined),
      updateTrayMenu: vi.fn(async () => undefined),
      onTrayAction: vi.fn(async () => () => undefined),
      showApprovalPopover: vi.fn(async () => undefined),
      hideApprovalPopover: vi.fn(async () => undefined),
      holdApprovalPopover: vi.fn(async () => undefined),
      getApprovalPopoverState: vi.fn(async () => []),
      resizeApprovalPopover: vi.fn(async () => undefined),
      openApprovalPopoverEntry: vi.fn(async () => undefined),
      onApprovalOpen: vi.fn(async () => () => undefined),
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
      queued_count: 0,
      last_event_seq: 0,
      updated_at: 1,
    };
    render(
      <Composer
        thread={thread}
        descriptor={limitedDescriptor()}
        running={false}
        onSubmit={vi.fn()}
      />,
    );

    expect(screen.getByRole("button", { name: /send/i })).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /^(queue|steer)$/i }),
    ).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/thinking effort/i)).not.toBeInTheDocument();
    await openPermissions(user);
    expect(screen.getByText("Local Permissions")).toBeInTheDocument();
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
      queued_count: 0,
      last_event_seq: 0,
      updated_at: 1,
    };
    const onSubmit = vi.fn();
    render(
      <Composer
        thread={thread}
        descriptor={descriptor}
        running={false}
        onSubmit={onSubmit}
      />,
    );

    const trigger = screen.getByRole("button", { name: /permissions/i });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);
    expect(screen.getByText("Local Permissions")).toBeInTheDocument();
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
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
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
    queued_count: 0,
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

describe("thread workspace header and rename", () => {
  it("thread_list_and_workspace_header_stay_lean_and_rename", () => {
    const thread = phase3Thread();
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
    };
    type WorkspaceProps = {
      thread?: Thread;
      turns: Turn[];
      queuedTurns: Turn[];
      approvals: Approval[];
      onComposerSubmit: () => void;
      onCommand: () => unknown;
      onGetBlob: () => Promise<Blob>;
      reviewOpen: boolean;
      onToggleReview: () => void;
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
      within(card!).queryByRole("button", { name: /refresh/i }),
    ).not.toBeInTheDocument();
    list.unmount();

    render(
      <WorkspacePane
        thread={thread}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={vi.fn()}
        onGetBlob={vi.fn(async () => new Blob())}
        reviewOpen={false}
        onToggleReview={vi.fn()}
        onRenameThread={onRenameThread}
      />,
    );

    // The thread header leaves branch, worktree, pull-request and fork
    // decoration out; only Review and Rename remain beside the title.
    expect(screen.queryByText("#7")).not.toBeInTheDocument();
    expect(screen.queryByText("#6")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Fork conversation" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /refresh pull requests/i }),
    ).not.toBeInTheDocument();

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

  it("review_drawer_commits_and_pushes_in_dynamic_diff_tab", async () => {
    const diffTab = {
      id: diffTabId("ws-1"),
      kind: "diff" as const,
      workspaceId: "ws-1",
      title: "Review",
    };
    type DrawerProps = {
      onGenerateCommitMessage?: (
        workspaceId: string,
        threadId: string,
      ) => Promise<CommitMessageResponse | null>;
      onCommand?: (command: Record<string, unknown>) => unknown;
    };
    const renderDrawer = (props: DrawerProps = {}) =>
      render(
        <AppProviders>
          <WorkbenchPanel
            open
            tabs={[diffTab]}
            activeTabId={diffTab.id}
            client={phase3Client()}
            projectId="proj-1"
            threadId="thread-1"
            workspace={phase3Workspace()}
            {...props}
          />
        </AppProviders>,
      );

    const generatedMessage = "feat: add PR stack badges\n\nExplain the change.";
    const openCommitDialog = async () => {
      fireEvent.click(screen.getByRole("button", { name: "Commit" }));
      return await screen.findByRole("dialog", { name: "Commit changes" });
    };

    // No top commit bar and no generation on mount: the commit dialog owns both.
    let resolveGeneration: (value: CommitMessageResponse) => void = () => {};
    const pendingGeneration = new Promise<CommitMessageResponse>((resolve) => {
      resolveGeneration = resolve;
    });
    const slowGenerate = vi.fn(() => pendingGeneration);
    const onCommand = vi.fn(async (_command: Record<string, unknown>) => ({
      ok: true,
    }));

    const mounted = renderDrawer({
      onGenerateCommitMessage: slowGenerate,
      onCommand,
    });
    expect(
      screen.queryByRole("tab", { name: /terminal/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /generate commit message/i }),
    ).toBeNull();
    expect(
      screen.queryByRole("textbox", { name: "Commit message" }),
    ).toBeNull();
    expect(slowGenerate).not.toHaveBeenCalled();

    const dialog = await openCommitDialog();
    expect(
      screen.queryByRole("button", { name: /generate commit message/i }),
    ).toBeNull();
    const input = within(dialog).getByRole("textbox", {
      name: "Commit message",
    });
    expect(slowGenerate).toHaveBeenCalledTimes(1);
    expect(slowGenerate).toHaveBeenCalledWith("ws-1", "thread-1");
    expect(input).toBeDisabled();
    expect(input).toHaveAttribute("placeholder", "Generating commit message…");
    resolveGeneration({
      message: generatedMessage,
      source: "provider_fast",
    });
    await waitFor(() => expect(input).toHaveValue(generatedMessage));
    await waitFor(() => expect(input).toBeEnabled());
    expect(input).toHaveAttribute("placeholder", "Commit message");
    expect(onCommand).not.toHaveBeenCalled();

    // The generated message stays editable; the dialog commits the edited text
    // and closes on success without requesting another message.
    fireEvent.change(input, {
      target: { value: "fix: edited commit message" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Commit" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "workspace_commit",
        project_id: "proj-1",
        workspace_id: "ws-1",
        message: "fix: edited commit message",
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Commit changes" }),
      ).not.toBeInTheDocument(),
    );
    expect(slowGenerate).toHaveBeenCalledTimes(1);
    mounted.unmount();

    // Regenerate requests a fresh message, replaces the textarea and keeps the
    // dialog open.
    const regenerate = vi
      .fn()
      .mockResolvedValueOnce({
        message: generatedMessage,
        source: "provider_fast" as const,
      })
      .mockResolvedValueOnce({
        message: "chore: regenerated message",
        source: "provider_fast" as const,
      });
    const regeneratedCommand = vi.fn(
      async (_command: Record<string, unknown>) => ({
        ok: true,
      }),
    );
    const regenerating = renderDrawer({
      onGenerateCommitMessage: regenerate,
      onCommand: regeneratedCommand,
    });
    const regenerateDialog = await openCommitDialog();
    const regenerateInput = within(regenerateDialog).getByRole("textbox", {
      name: "Commit message",
    });
    await waitFor(() => expect(regenerateInput).toHaveValue(generatedMessage));
    fireEvent.click(
      within(regenerateDialog).getByRole("button", { name: "Regenerate" }),
    );
    await waitFor(() =>
      expect(regenerateInput).toHaveValue("chore: regenerated message"),
    );
    expect(regenerate).toHaveBeenCalledTimes(2);
    expect(
      screen.getByRole("dialog", { name: "Commit changes" }),
    ).toBeInTheDocument();
    expect(regeneratedCommand).not.toHaveBeenCalled();
    regenerating.unmount();

    // Clearing an edited message and pressing Commit must still surface an
    // empty-diff notice or a generation error instead of becoming a no-op.
    const clearedEmptyCommand = vi.fn(
      async (_command: Record<string, unknown>) => ({ ok: true }),
    );
    const clearedEmptyGenerate = vi
      .fn()
      .mockResolvedValueOnce({
        message: generatedMessage,
        source: "provider_fast" as const,
      })
      .mockResolvedValueOnce(null);
    const clearedEmpty = renderDrawer({
      onGenerateCommitMessage: clearedEmptyGenerate,
      onCommand: clearedEmptyCommand,
    });
    const clearedEmptyDialog = await openCommitDialog();
    const clearedEmptyInput = within(clearedEmptyDialog).getByRole("textbox", {
      name: "Commit message",
    });
    await waitFor(() =>
      expect(clearedEmptyInput).toHaveValue(generatedMessage),
    );
    fireEvent.change(clearedEmptyInput, { target: { value: "" } });
    fireEvent.click(
      within(clearedEmptyDialog).getByRole("button", { name: "Commit" }),
    );
    expect(
      await within(clearedEmptyDialog).findByText(
        "No uncommitted changes to summarize.",
      ),
    ).toBeInTheDocument();
    expect(clearedEmptyGenerate).toHaveBeenCalledTimes(2);
    expect(
      within(clearedEmptyDialog).getByRole("button", { name: "Commit" }),
    ).toBeDisabled();
    expect(clearedEmptyCommand).not.toHaveBeenCalled();
    clearedEmpty.unmount();

    const clearedErrorCommand = vi.fn(
      async (_command: Record<string, unknown>) => ({ ok: true }),
    );
    const clearedErrorGenerate = vi
      .fn()
      .mockResolvedValueOnce({
        message: generatedMessage,
        source: "provider_fast" as const,
      })
      .mockRejectedValueOnce(new Error("generator offline"));
    const clearedError = renderDrawer({
      onGenerateCommitMessage: clearedErrorGenerate,
      onCommand: clearedErrorCommand,
    });
    const clearedErrorDialog = await openCommitDialog();
    const clearedErrorInput = within(clearedErrorDialog).getByRole("textbox", {
      name: "Commit message",
    });
    await waitFor(() =>
      expect(clearedErrorInput).toHaveValue(generatedMessage),
    );
    fireEvent.change(clearedErrorInput, { target: { value: "" } });
    fireEvent.click(
      within(clearedErrorDialog).getByRole("button", { name: "Commit" }),
    );
    expect(
      await within(clearedErrorDialog).findByRole("alert"),
    ).toHaveTextContent("generator offline");
    expect(clearedErrorCommand).not.toHaveBeenCalled();
    clearedError.unmount();

    // An empty diff reports the copy, disables the dialog Commit and dispatches
    // no commit.
    const emptyCommand = vi.fn(async (_command: Record<string, unknown>) => ({
      ok: true,
    }));
    const emptyGenerate = vi.fn(async () => null);
    const empty = renderDrawer({
      onGenerateCommitMessage: emptyGenerate,
      onCommand: emptyCommand,
    });
    expect(emptyGenerate).not.toHaveBeenCalled();
    const emptyDialog = await openCommitDialog();
    expect(
      await within(emptyDialog).findByText(
        "No uncommitted changes to summarize.",
      ),
    ).toBeInTheDocument();
    expect(emptyGenerate).toHaveBeenCalledTimes(1);
    expect(emptyGenerate).toHaveBeenCalledWith("ws-1", "thread-1");
    expect(
      within(emptyDialog).getByRole("button", { name: "Commit" }),
    ).toBeDisabled();
    expect(emptyCommand).not.toHaveBeenCalled();
    fireEvent.click(
      within(emptyDialog).getByRole("button", { name: "Cancel" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Commit changes" }),
      ).not.toBeInTheDocument(),
    );
    expect(emptyCommand).not.toHaveBeenCalled();
    empty.unmount();

    // A rejected Push result renders the panel alert.
    const rejected = renderDrawer({
      onGenerateCommitMessage: vi.fn(async () => ({
        message: generatedMessage,
        source: "provider_fast" as const,
      })),
      onCommand: vi.fn(async () => ({
        ok: false,
        error: { code: "NothingToPush", message: "nothing to push" },
      })),
    });
    fireEvent.click(
      screen.getByRole("button", { name: "More commit actions" }),
    );
    fireEvent.click(await screen.findByRole("menuitem", { name: "Push" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "nothing to push",
    );
    rejected.unmount();

    // Blank input with no message generator reports the copy and dispatches nothing.
    const noGeneratorCommand = vi.fn(
      async (_command: Record<string, unknown>) => ({
        ok: true,
      }),
    );
    const noGenerator = renderDrawer({ onCommand: noGeneratorCommand });
    const noGeneratorDialog = await openCommitDialog();
    const noGeneratorInput = within(noGeneratorDialog).getByRole("textbox", {
      name: "Commit message",
    });
    expect(noGeneratorInput).toBeEnabled();
    expect(
      within(noGeneratorDialog).queryByRole("button", { name: /regenerate/i }),
    ).toBeNull();
    fireEvent.click(
      within(noGeneratorDialog).getByRole("button", { name: "Commit" }),
    );
    expect(
      await within(noGeneratorDialog).findByRole("alert"),
    ).toHaveTextContent("Enter a commit message.");
    expect(noGeneratorCommand).not.toHaveBeenCalled();
    noGenerator.unmount();

    // Push via the caret menu dispatches the workspace_push command.
    const pushCommand = vi.fn(async (_command: Record<string, unknown>) => ({
      ok: true,
    }));
    const pushed = renderDrawer({ onCommand: pushCommand });
    fireEvent.click(
      screen.getByRole("button", { name: "More commit actions" }),
    );
    fireEvent.click(await screen.findByRole("menuitem", { name: "Push" }));
    await waitFor(() =>
      expect(pushCommand).toHaveBeenCalledWith({
        method: "workspace_push",
        project_id: "proj-1",
        workspace_id: "ws-1",
      }),
    );
    pushed.unmount();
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
  generateCommitMessage: ReturnType<typeof vi.fn>;
  getDiff: ReturnType<typeof vi.fn>;
  getPushPreview: ReturnType<typeof vi.fn>;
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

  store.setHostDescriptor("local-host", wiredDescriptor(false));
  store.setProjects("local-host", [project]);
  store.setThreads("local-host", "proj-1", [first, second]);
  store.applyEvent("local-host", {
    seq: 1,
    stream_id: "thread-1",
    event: { type: "workspace_updated", workspace },
  });
  const generateCommitMessage = vi.fn(async () => ({
    message: "feat: add PR stack badges",
    source: "provider_fast" as const,
  }));
  const getDiff = vi.fn(async () => ({
    files: [],
    patches: [],
    next_cursor: null,
    has_more: false,
  }));
  const getPushPreview = vi.fn(async () => ({
    branch: "braid/review",
    ahead: 0,
    commits: [],
    has_more: false,
  }));
  const http = {
    ...base.http,
    listProjects: vi.fn(async () => [project]),
    listThreads: vi.fn(async () => [first, second]),
    listWorkspaces: vi.fn(async () => [workspace]),
    getProjectRepository: vi.fn(async () => ({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    })),
    getDiff,
    getPushPreview,
    generateCommitMessage,
  };
  const client: AppProps["client"] = { ...base, http };
  const selectHost = vi.fn();
  const manager: AppProps["manager"] = {
    hosts: () => switcherHosts(),
    totalPendingApprovals: () => 1,
    pendingApprovals: () => [],
    onUpdate: () => () => undefined,
    selectHost,
  };

  return {
    client,
    manager,
    selectHost,
    generateCommitMessage,
    getDiff,
    getPushPreview,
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
    platformHarness.mode = "desktop";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
  });

  it("app_wires_rename_and_commit_message_without_terminal", async () => {
    const h = createWiredHarness("thread-2");
    renderWiredApp(h);
    await openThread("Original thread");

    // The thread header carries no branch, pull-request or fork decoration.
    expect(screen.queryByText("#7")).not.toBeInTheDocument();
    expect(screen.queryByText("#6")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Fork conversation" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /refresh pull requests/i }),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /rename thread/i }));
    const titleInput = screen.getByRole("textbox", { name: /thread title/i });
    fireEvent.change(titleInput, { target: { value: "Renamed thread" } });
    fireEvent.keyDown(titleInput, { key: "Enter", code: "Enter" });
    await waitFor(() =>
      expect(h.client.submit).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "thread_rename",
          thread_id: "thread-1",
          title: "Renamed thread",
        }),
      ),
    );

    fireEvent.click(screen.getByTestId("session-context-changes-open"));
    expect(
      screen.queryByRole("button", { name: /generate commit message/i }),
    ).toBeNull();
    await waitFor(() => expect(h.getPushPreview).toHaveBeenCalledWith("ws-1"));
    await waitFor(() => expect(h.getDiff).toHaveBeenCalled());
    expect(h.generateCommitMessage).not.toHaveBeenCalled();
    expect(
      screen.queryByRole("textbox", { name: "Commit message" }),
    ).toBeNull();

    fireEvent.click(await screen.findByRole("button", { name: "Commit" }));
    const commitDialog = await screen.findByRole("dialog", {
      name: "Commit changes",
    });
    expect(commitDialog).toHaveClass("fixed");
    expect(commitDialog).not.toHaveClass("relative");
    await waitFor(() =>
      expect(
        within(commitDialog).getByRole("textbox", { name: "Commit message" }),
      ).toHaveValue("feat: add PR stack badges"),
    );
    expect(h.generateCommitMessage).toHaveBeenCalledWith("proj-1", {
      workspace_id: "ws-1",
      thread_id: "thread-1",
    });
    expect(h.generateCommitMessage).toHaveBeenCalledTimes(1);
    const diffCallsBeforeCommit = h.getDiff.mock.calls.length;
    const pushCallsBeforeCommit = h.getPushPreview.mock.calls.length;
    fireEvent.click(
      within(commitDialog).getByRole("button", { name: "Commit" }),
    );
    await waitFor(() =>
      expect(h.client.submit).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "workspace_commit",
          project_id: "proj-1",
          workspace_id: "ws-1",
          message: "feat: add PR stack badges",
        }),
      ),
    );
    await waitFor(() => {
      expect(h.getDiff.mock.calls.length).toBeGreaterThan(
        diffCallsBeforeCommit,
      );
      expect(h.getPushPreview.mock.calls.length).toBeGreaterThan(
        pushCallsBeforeCommit,
      );
    });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Commit changes" }),
      ).not.toBeInTheDocument(),
    );

    const diffCallsBeforePush = h.getDiff.mock.calls.length;
    const pushCallsBeforePush = h.getPushPreview.mock.calls.length;
    fireEvent.click(
      await screen.findByRole("button", { name: "More commit actions" }),
    );
    fireEvent.click(await screen.findByRole("menuitem", { name: "Push" }));
    await waitFor(() =>
      expect(h.client.submit).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "workspace_push",
          project_id: "proj-1",
          workspace_id: "ws-1",
        }),
      ),
    );
    await waitFor(() => {
      expect(h.getDiff.mock.calls.length).toBeGreaterThan(diffCallsBeforePush);
      expect(h.getPushPreview.mock.calls.length).toBeGreaterThan(
        pushCallsBeforePush,
      );
    });

    expect(
      screen.queryByRole("tab", { name: /terminal/i }),
    ).not.toBeInTheDocument();
    h.setDescriptor(true);
    expect(
      screen.queryByRole("tab", { name: /terminal/i }),
    ).not.toBeInTheDocument();
  });

  it("AC-004: composer Host trigger opens upward switcher, shows pending badge, and closes on Escape/outside/host switch", async () => {
    const h = createWiredHarness("thread-2");
    renderWiredApp(h);
    fireEvent.click(screen.getByRole("button", { name: "New Thread" }));
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    fireEvent.click(
      within(picker).getByRole("option", { name: /no project/i }),
    );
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
    expect(
      within(switcher).queryByRole("button", { name: /approvals/i }),
    ).toBeNull();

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
  });

  it("AC-005: browser composer Host is static status text without host switcher or listbox", async () => {
    platformHarness.mode = "web";
    const client = createFakeClient();
    client.store.setHostDescriptor("local-host", wiredDescriptor(false));
    const manager = {
      hosts: () => switcherHosts(),
      totalPendingApprovals: () => 1,
      pendingApprovals: () => [],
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
    pendingApprovals: () => [],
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
  const found = screen.queryByRole("dialog", { name: /remote host$/i });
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
    platformHarness.mode = "desktop";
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
    expect(within(disabled).getAllByText(/disabled/i).length).toBeGreaterThan(
      0,
    );
    expect(
      within(disabled).queryByRole("button", { name: /edit|remove|enable/i }),
    ).toBeNull();

    const failed = within(switcher)
      .getByText("Failed Peer")
      .closest("li") as HTMLElement;
    expect(
      within(failed).getByText(/credential|failed|error/i),
    ).toBeInTheDocument();
    expect(
      within(failed).queryByRole("button", { name: /edit|remove|enable/i }),
    ).toBeNull();

    // Settings -> Hosts keeps every peer row actionable, including a disabled
    // or credential-failed one.
    await closeHostPopover();
    const settings = await openHostsSettings();
    for (const [name, toggle] of [
      ["Disabled Peer", "Enable"],
      ["Failed Peer", "Disable"],
    ] as const) {
      const card = settingsHostCard(settings, name);
      expect(
        within(card).getByRole("button", { name: "Edit" }),
      ).toBeInTheDocument();
      expect(
        within(card).getByRole("button", { name: toggle }),
      ).toBeInTheDocument();
      expect(
        within(card).getByRole("button", { name: "Remove" }),
      ).toBeInTheDocument();
    }
  });

  it("add_host_with_pairing_code_posts_registry_and_refreshes", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    const settings = await openHostsSettings();
    fireEvent.click(
      within(settings).getByRole("button", { name: /add remote host/i }),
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
    const settings = await openHostsSettings();
    fireEvent.click(
      within(settings).getByRole("button", { name: /add remote host/i }),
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
    const settings = await openHostsSettings();
    fireEvent.click(
      within(settingsHostCard(settings, "Same Origin Peer")).getByRole(
        "button",
        {
          name: "Edit",
        },
      ),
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
    const settings = await openHostsSettings();
    fireEvent.click(
      within(settingsHostCard(settings, "Failed Peer")).getByRole("button", {
        name: "Edit",
      }),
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

    // The switcher picks up the repaired peer once Settings closes.
    fireEvent.click(
      within(settings).getByRole("button", { name: "Close settings" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull(),
    );
    await openHostPopover();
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
    const settings = await openHostsSettings();
    fireEvent.click(
      within(settingsHostCard(settings, "Cross Origin Peer")).getByRole(
        "button",
        { name: "Edit" },
      ),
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
    expect(dialog()).toBeInTheDocument();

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
    const settings = await openHostsSettings();
    fireEvent.click(
      within(settings).getByRole("button", { name: /add remote host/i }),
    );
    const form = dialog();
    fillDialogField(form, [/pairing code/i], "BAD-PAIR");
    submitDialog(form, /add|save|create|apply/i);

    await waitFor(() =>
      expect(
        within(dialog()).getByText(/registry rejected the peer/i),
      ).toBeInTheDocument(),
    );
    expect(dialog()).toBeInTheDocument();
  });

  it("remove_requires_confirmation_before_deleting_the_peer", async () => {
    const h = createAdminHarness();
    renderAdmin(h);
    const settings = await openHostsSettings();
    fireEvent.click(
      within(settingsHostCard(settings, "Removable Peer")).getByRole("button", {
        name: "Remove",
      }),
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

function deferred<T>(): { promise: Promise<T>; resolve: (value: T) => void } {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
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

type MultiHostHarness = {
  manager: AppProps["manager"];
  clients: Record<string, AppProps["client"]>;
  selectHost: ReturnType<typeof vi.fn>;
};

function createMultiHostHarness(): MultiHostHarness {
  const hosts: HostSwitcherHost[] = [
    {
      hostId: "local-host",
      displayName: "Local Workstation",
      kind: "local_embedded",
      status: "connected",
      pendingApprovals: 0,
      enabled: true,
    },
    {
      hostId: "remote-b",
      displayName: "Build Peer",
      kind: "remote_headless",
      status: "connected",
      pendingApprovals: 0,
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

  let activeHostId = "local-host";
  const listeners = new Set<() => void>();
  const selectHost = vi.fn((hostId: string) => {
    activeHostId = hostId;
    for (const listener of listeners) listener();
  });
  const manager = {
    hosts: () => hosts.map((row) => ({ ...row })),
    totalPendingApprovals: () => 0,
    onUpdate: (listener: () => void) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    activeHostId: () => activeHostId,
    selectHost,
    pendingApprovals: () => [],
    pendingActionApprovals: () => [],
    authRequiredThreads: () => [],
    respondApproval: vi.fn(async () => undefined),
    respondActionApproval: vi.fn(async () => undefined),
  } as unknown as AppProps["manager"];

  return {
    manager,
    clients: {
      "local-host": local as unknown as AppProps["client"],
      "remote-b": remote as unknown as AppProps["client"],
    },
    selectHost,
  };
}

/** Re-renders App against the manager's active host, as the desktop shell does. */
function SwitchingApp({ harness }: { harness: MultiHostHarness }) {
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

function questionApproval(id: string, payload: unknown): Approval {
  return {
    ...approval(id),
    kind: "user_input_question",
    thread_id: `thread-${id}`,
    request: { tool_name: null, command: null, payload },
  };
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
const COMPOSER_PLACEHOLDER =
  "Ask anything, @ to mention, / for skills and commands";

/**
 * The pending-question surface above the composer. It is located from the
 * question text, which must not live inside the timeline scroll container, and
 * must carry its own submit control. A question still rendered inline has no
 * panel outside the timeline, so the lookup throws with that observation.
 */
function pendingQuestionPanel(text: string): HTMLElement {
  const timeline = screen.getByTestId("virtual-timeline-scroll");
  const label = screen
    .getAllByText(text)
    .find((candidate) => !timeline.contains(candidate));
  if (!label) {
    throw new Error(
      `pending question "${text}" has no panel outside the timeline`,
    );
  }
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

describe("timeline questionnaire answering", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "desktop";
    platformHarness.updateTrayBadge.mockClear();
    platformHarness.updateTrayMenu.mockClear();
    platformHarness.onTrayAction.mockClear();
    platformHarness.trayListener = null;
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
        onComposerSubmit={vi.fn()}
        onCommand={submit}
        onGetBlob={vi.fn(async () => new Blob())}
        reviewOpen={false}
        onToggleReview={vi.fn()}
      />,
    );

    // The timeline shows read-only waiting rows while the sticky panel above
    // the composer owns the interactive form.
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    expect(timeline.querySelectorAll("[data-user-input-pending]")).toHaveLength(
      2,
    );
    expect(timeline).toHaveTextContent("Waiting for your input");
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

  it("ac013_timeline_submits_trimmed_free_text", async () => {
    const submit = vi.fn(async () => undefined);
    const timeline = render(
      <ThreadWorkspace
        thread={phase3Thread({ thread_id: "thread-approval-question-b" })}
        turns={[]}
        queuedTurns={[]}
        approvals={[questionApproval("approval-question-b", QUESTION_B)]}
        onComposerSubmit={vi.fn()}
        onCommand={submit}
        onGetBlob={vi.fn(async () => new Blob())}
        reviewOpen={false}
        onToggleReview={vi.fn()}
      />,
    );
    // The timeline shows a read-only waiting row while the sticky panel above
    // the composer owns the interactive form.
    const scroll = screen.getByTestId("virtual-timeline-scroll");
    expect(scroll.querySelector("[data-user-input-pending]")).not.toBeNull();
    expect(scroll).toHaveTextContent("Waiting for your input");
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
      pendingApprovals: () => [],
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
    const firstSettings = await screen.findByRole("dialog", {
      name: "Settings",
    });
    fireEvent.click(
      within(firstSettings).getByRole("button", { name: "Devices" }),
    );

    select("host-b");
    fireEvent.click(screen.getByRole("button", { name: "Close settings" }));
    fireEvent.click(screen.getByRole("button", { name: /settings/i }));
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    fireEvent.click(within(settings).getByRole("button", { name: "Devices" }));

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
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    fireEvent.click(within(settings).getByRole("button", { name: "Devices" }));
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
    expect(revokeToken).not.toHaveBeenCalled();
    fireEvent.click(
      within(settings).getByRole("button", { name: "Revoke device" }),
    );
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
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Devices" }));
    expect(await screen.findByText("Active Laptop")).toBeInTheDocument();

    revokeToken.mockRejectedValueOnce(new Error("revoke exploded"));
    fireEvent.click(
      within(dialog).getByRole("button", { name: /revoke active laptop/i }),
    );
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Revoke device" }),
    );
    expect(
      await within(dialog).findByText("revoke exploded"),
    ).toBeInTheDocument();

    downloadDiagnostics.mockRejectedValueOnce(new Error("export exploded"));
    fireEvent.click(
      within(dialog).getByRole("button", { name: "About & Diagnostics" }),
    );
    fireEvent.click(
      within(dialog).getByRole("button", { name: /export diagnostics/i }),
    );
    expect(
      await within(dialog).findByText("export exploded"),
    ).toBeInTheDocument();

    listTokens.mockRejectedValueOnce(new Error("load exploded"));
    revokeToken.mockResolvedValueOnce(undefined);
    fireEvent.click(within(dialog).getByRole("button", { name: "Devices" }));
    fireEvent.click(
      within(dialog).getByRole("button", { name: /revoke active laptop/i }),
    );
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Revoke device" }),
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
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    fireEvent.click(
      within(dialog).getByRole("button", { name: "About & Diagnostics" }),
    );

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
    initialCategory?: "projects";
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
      initialCategory: "projects",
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
      within(dialog).getByRole("heading", { level: 2, name: /projects/i }),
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
    platformHarness.mode = "desktop";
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
    fireEvent.click(screen.getByRole("button", { name: "Project filter" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    const row = dialog.querySelector(
      '[data-option-value="proj-1"]',
    ) as HTMLElement | null;
    expect(row, "project row in project filter").not.toBeNull();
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

    platformHarness.mode = "desktop";
    const remote = createWiredHarness("thread-2");
    remote.client.store.setHostDescriptor(remote.client.hostId, {
      ...(remote.client.store.getState().hosts[remote.client.hostId]
        ?.descriptor as HostDescriptor),
      kind: "remote_headless",
    });
    render(
      <AppProviders>
        <App client={remote.client} manager={remote.manager} />
      </AppProviders>,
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
      pendingApprovals: () => [],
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
    platformHarness.mode = "desktop";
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
    expect(screen.getByText("Local Permissions")).toBeInTheDocument();
  });
});

/** Step 8 arrangement commands target only the active host's rows. */
describe("Step 8 arrangement on the active host", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "desktop";
  });

  it("dispatches pin with the active host's thread id and no host override", async () => {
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
      background_tasks: [],
      activities: [],
      agent_team_workers: [],
      agent_team_playbook_runs: [],
      thread_artifacts: [],
      replay_truncated: false,
      turns_truncated: false,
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
        { name: "Thread actions" },
      ),
    );
    fireEvent.click(await screen.findByRole("menuitem", { name: "Pin" }));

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
    platformHarness.mode = "desktop";
  });

  it("checks the active host only and applies the behind result after a switch", async () => {
    const harness = createMultiHostHarness();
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
      await screen.findByRole("button", { name: "Updates" }),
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
      pendingApprovals: () => [],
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
    platformHarness.mode = "desktop";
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
