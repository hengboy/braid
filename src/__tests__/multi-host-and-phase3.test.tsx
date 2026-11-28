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
import type { ComponentType } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import type { HostApprovalItem, HostSwitcherHost } from "../features/hosts";
import { ProjectSidebar } from "../features/projects/ProjectSidebar";
import { ReviewDrawer, TerminalPane } from "../features/review";
import { Composer } from "../features/thread/Composer";
import { ThreadListColumn } from "../features/thread/ThreadListColumn";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";
import { getPlatform } from "../platform";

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
  updateTrayBadge: vi.fn(),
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
    pickDirectory: vi.fn(async () => null),
    openInExternalEditor: vi.fn(async () => undefined),
    windowControl: vi.fn(async () => undefined),
    updateTrayBadge: platformHarness.updateTrayBadge,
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
    submit: vi.fn(async () => ({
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
      listProjects: vi.fn(async () => [] as Project[]),
      createProject: vi.fn(async () => ({
        project_id: "proj-1",
        name: "braid",
        root_path: "/work/braid",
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

    fireEvent.click(await screen.findByRole("button", { name: /approvals/i }));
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
      windowControl: vi.fn(async () => undefined),
      updateTrayBadge: vi.fn(async () => undefined),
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
  });

  it("composer_degrades_unavailable_provider_capabilities", () => {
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
    expect(screen.queryByLabelText(/reasoning/i)).not.toBeInTheDocument();
    expect(
      screen.queryByRole("checkbox", { name: /plan mode/i }),
    ).not.toBeInTheDocument();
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
      selectedThreadId: string | null;
      selectedProjectId: string | null;
      onSelectThread: (id: string) => void;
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

    const list = render(
      <List
        threads={[thread]}
        selectedThreadId="thread-1"
        selectedProjectId="proj-1"
        onSelectThread={vi.fn()}
        onNewThread={vi.fn()}
        workspaces={[phase3Workspace()]}
        pullRequestsByThread={pullRequestsByThread}
        onRefreshPullRequests={onRefreshPullRequests}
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
    expect(screen.getByRole("link", { name: /#7/ })).toHaveAttribute(
      "href",
      "https://github.com/org/repo/pull/7",
    );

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
      projectId: string;
      threadId: string;
      workspace: Workspace;
      tab: string;
      capabilities?: HostCapabilities;
      onGenerateCommitMessage?: (
        workspaceId?: string,
        threadId?: string,
      ) => Promise<CommitMessageResponse | null>;
    };
    const Drawer = ReviewDrawer as unknown as ComponentType<DrawerProps>;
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
  });

  it("app_wires_pr_badges_rename_commit_message_and_pty_capability", async () => {
    const h = createWiredHarness("thread-2");
    renderWiredApp(h);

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

    fireEvent.click(await screen.findByRole("button", { name: /approvals/i }));
    fireEvent.click(
      await screen.findByRole("button", {
        name: /jump approval-jump/i,
      }),
    );
    expect(h.selectHost).toHaveBeenCalledWith("remote-1");

    const pane = screen.getByRole("region", { name: "Thread workspace" });
    expect(within(pane).getByText("Approval thread")).toBeInTheDocument();
  });
});
