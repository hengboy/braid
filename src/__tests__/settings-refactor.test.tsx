import type {
  AnalysisRunnerPreferences,
  ComposerDefaultPreferences,
  FavoriteModelPreference,
} from "@braid/client-runtime";
import type {
  AuthTokenInfo,
  HostDescriptor,
  ProviderSummary,
} from "@braid/protocol-ts";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  HostSettingsDialog,
  type HostSwitcherHost,
  NotificationsSettingsPanel,
} from "../features/hosts";
import { makeHostDescriptor } from "./host-fixtures";

type NotificationPreferences = {
  banners: boolean;
  sound: boolean;
  quietFocused: boolean;
};

/**
 * The desktop platform the panels read through `getPlatform`. Notification
 * preferences persist in the harness so a save reads back like the shell does,
 * while the updater resolves "up to date" unless a case overrides it.
 */
const platformHarness = vi.hoisted(() => {
  const harness = {
    mode: "desktop" as "desktop" | "web",
    notificationPreferences: {
      banners: true,
      sound: true,
      quietFocused: false,
    } as NotificationPreferences,
    getNotificationPreferences: vi.fn(),
    setNotificationPreferences: vi.fn(),
    checkAppUpdate: vi.fn(),
  };
  harness.getNotificationPreferences.mockImplementation(async () => ({
    ...harness.notificationPreferences,
  }));
  harness.setNotificationPreferences.mockImplementation(
    async (next: NotificationPreferences) => {
      harness.notificationPreferences = { ...next };
      return harness.notificationPreferences;
    },
  );
  harness.checkAppUpdate.mockImplementation(async () => null);
  return harness;
});

vi.mock("@/platform", () => ({
  get platformMode() {
    return platformHarness.mode;
  },
  getPlatform: vi.fn(async () => ({
    mode: platformHarness.mode,
    getNotificationPreferences: platformHarness.getNotificationPreferences,
    setNotificationPreferences: platformHarness.setNotificationPreferences,
    checkAppUpdate: platformHarness.checkAppUpdate,
    downloadAndInstallAppUpdate: vi.fn(async () => undefined),
    relaunchApp: vi.fn(async () => undefined),
  })),
}));

const CATEGORY_LABELS = [
  "Appearance",
  "Composer",
  "Shortcuts",
  "Notifications",
  "Network",
  "Projects",
  "Providers",
  "Collaboration",
  "Hosts",
  "CLI & Skills",
  "Devices",
  "About & Diagnostics",
] as const;

function descriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: "host-studio",
    display_name: "Studio Mac",
    server_version: "1.4.2",
  });
}

function tokenRow(tokenId: string, deviceName: string): AuthTokenInfo {
  return {
    token_id: tokenId,
    device_name: deviceName,
    created_at: 1,
    last_used_at: 2,
    revoked_at: null,
  };
}

function providerCapabilities(): ProviderSummary["capabilities"] {
  return {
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
    ],
  };
}

const PROVIDERS: ProviderSummary[] = [
  {
    provider_id: "codex",
    display_name: "Codex",
    version: null,
    health: { status: "ready", detail: null },
    capabilities: providerCapabilities(),
    models: [
      {
        model_id: "codex-max",
        display_name: "Codex Max",
        reasoning_efforts: ["low", "medium", "high"],
        default_reasoning_effort: "medium",
      },
    ],
  },
  {
    provider_id: "claude",
    display_name: "Claude",
    version: null,
    health: { status: "ready", detail: null },
    capabilities: providerCapabilities(),
    models: [
      {
        model_id: "claude-sonnet",
        display_name: "Claude Sonnet",
        reasoning_efforts: ["high"],
        default_reasoning_effort: "high",
      },
    ],
  },
];

const HOSTS: HostSwitcherHost[] = [
  {
    hostId: "host-studio",
    displayName: "Studio Mac",
    kind: "local_embedded",
    status: "connected",
    pendingApprovals: 0,
    enabled: true,
  },
  {
    hostId: "remote-peer",
    displayName: "Build Box",
    kind: "remote_headless",
    status: "connected",
    rttMs: 12,
    pendingApprovals: 0,
    enabled: true,
    baseUrl: "http://127.0.0.1:9101",
  },
  {
    hostId: "remote-off",
    displayName: "Spare Box",
    kind: "remote_headless",
    status: "offline",
    pendingApprovals: 0,
    enabled: false,
    baseUrl: "http://127.0.0.1:9102",
  },
];

/** One host card inside the Hosts pane, located by its display name. */
function hostCard(container: HTMLElement, name: string): HTMLElement {
  const card = within(container)
    .getAllByText(name)
    .map((node) => node.closest("li"))
    .find((node): node is HTMLLIElement => node !== null);
  if (!card) {
    throw new Error(`no Hosts card for ${name}`);
  }
  return card;
}

/** The nav button for one Settings category. */
function categoryButton(label: string): HTMLElement {
  const nav = screen.getByRole("navigation", {
    name: "Settings categories",
  });
  return within(nav).getByRole("button", { name: label });
}

beforeEach(() => {
  platformHarness.mode = "desktop";
  platformHarness.notificationPreferences = {
    banners: true,
    sound: true,
    quietFocused: false,
  };
  platformHarness.getNotificationPreferences.mockClear();
  platformHarness.setNotificationPreferences.mockClear();
  platformHarness.checkAppUpdate.mockClear();
});

describe("two-pane Settings dialog", () => {
  it("lists every category and switches the content pane from the nav", () => {
    const onThemePreferenceChange = vi.fn();
    const onSeasonalEffectsChange = vi.fn();

    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        descriptor={descriptor()}
        projects={[
          {
            project_id: "proj-a",
            name: "Project A",
            root_path: "/work/project-a",
            default_branch: "main",
            created_at: 1,
            updated_at: 1,
            auto_worktree: false,
          },
        ]}
        tokens={[tokenRow("token-1", "MacBook Pro")]}
        themePreference="system"
        onThemePreferenceChange={onThemePreferenceChange}
        seasonalEffects
        onSeasonalEffectsChange={onSeasonalEffectsChange}
      />,
    );

    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(within(nav).getAllByRole("button")).toHaveLength(
      CATEGORY_LABELS.length,
    );
    for (const label of CATEGORY_LABELS) {
      expect(
        within(nav).getByRole("button", { name: label }),
      ).toBeInTheDocument();
    }

    // Appearance is the default pane and owns the theme toolbar.
    expect(
      screen.getByRole("heading", { level: 2, name: "Appearance" }),
    ).toBeInTheDocument();
    const appearanceNav = categoryButton("Appearance");
    expect(appearanceNav).toHaveAttribute("aria-current", "page");

    const toolbar = screen.getByRole("toolbar", { name: "Appearance" });
    expect(
      within(toolbar).getByRole("button", { name: "System" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(toolbar).getByRole("button", { name: "Light" }),
    ).toHaveAttribute("aria-pressed", "false");
    expect(
      within(toolbar).getByRole("button", { name: "Dark" }),
    ).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(within(toolbar).getByRole("button", { name: "Dark" }));
    expect(onThemePreferenceChange).toHaveBeenCalledWith("dark");

    const seasonal = screen.getByRole("button", { name: "Seasonal Effects" });
    expect(seasonal).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(seasonal);
    expect(onSeasonalEffectsChange).toHaveBeenCalledWith(false);

    fireEvent.click(categoryButton("Projects"));
    expect(
      screen.getByRole("heading", { level: 2, name: "Projects" }),
    ).toBeInTheDocument();
    expect(categoryButton("Projects")).toHaveAttribute("aria-current", "page");
    expect(appearanceNav).not.toHaveAttribute("aria-current");
    expect(
      screen.getByRole("checkbox", { name: "Auto worktree for Project A" }),
    ).toBeInTheDocument();

    fireEvent.click(categoryButton("Devices"));
    expect(
      screen.getByRole("heading", { level: 2, name: "Devices" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 3, name: "Paired devices" }),
    ).toBeInTheDocument();
    expect(categoryButton("Devices")).toHaveAttribute("aria-current", "page");

    fireEvent.click(categoryButton("About & Diagnostics"));
    expect(
      screen.getByRole("heading", { level: 2, name: "About & Diagnostics" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 3, name: "About Braid" }),
    ).toBeInTheDocument();
    expect(categoryButton("About & Diagnostics")).toHaveAttribute(
      "aria-current",
      "page",
    );
    // The nav stays a plain button list at every step.
    expect(within(nav).getAllByRole("button")).toHaveLength(
      CATEGORY_LABELS.length,
    );
  });
});

describe("Composer defaults category", () => {
  function renderComposerSettings(
    onChange: (defaults: ComposerDefaultPreferences) => void,
    onToggleFavoriteModel: (
      providerId: string,
      modelId: string,
    ) => void = vi.fn(),
  ) {
    const favorites: FavoriteModelPreference[] = [
      { providerId: "codex", modelId: "codex-max" },
    ];
    function Harness() {
      const [defaults, setDefaults] = useState<ComposerDefaultPreferences>({
        providerId: "codex",
        modelId: "codex-max",
        reasoningEffort: "medium",
        permissionMode: "supervised",
      });
      return (
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="composer"
          availableProviders={PROVIDERS}
          composerDefaults={defaults}
          onComposerDefaultsChange={(next) => {
            setDefaults(next);
            onChange(next);
          }}
          favoriteModels={favorites}
          onToggleFavoriteModel={onToggleFavoriteModel}
        />
      );
    }
    return render(<Harness />);
  }

  it("commits provider, permission mode and favorite changes", async () => {
    const onChange = vi.fn();
    const onToggleFavoriteModel = vi.fn();
    renderComposerSettings(onChange, onToggleFavoriteModel);

    const providerSelect = screen.getByLabelText("Provider");
    expect(providerSelect).toHaveValue("codex");
    fireEvent.change(providerSelect, { target: { value: "claude" } });

    expect(onChange).toHaveBeenCalledWith({
      providerId: "claude",
      modelId: "claude-sonnet",
      reasoningEffort: "high",
      permissionMode: "supervised",
    });
    await waitFor(() =>
      expect(screen.getByLabelText("Provider")).toHaveValue("claude"),
    );
    expect(screen.getByLabelText("Model")).toHaveValue("claude-sonnet");

    const permissionGroup = screen.getByRole("radiogroup", {
      name: "Default permission mode",
    });
    expect(
      within(permissionGroup).getByRole("radio", { name: "Supervised" }),
    ).toBeChecked();
    expect(
      within(permissionGroup).getByRole("radio", { name: "Full Access" }),
    ).not.toBeChecked();

    const fullAccess = screen.getByRole("radio", { name: "Full Access" });
    fireEvent.click(fullAccess);
    expect(onChange).toHaveBeenLastCalledWith({
      providerId: "claude",
      modelId: "claude-sonnet",
      reasoningEffort: "high",
      permissionMode: "full_access",
    });
    expect(
      await screen.findByText("Full Access skips all permission checks."),
    ).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Full Access" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Supervised" })).not.toBeChecked();

    fireEvent.click(
      screen.getByRole("button", {
        name: "Remove Codex Max from favorites",
      }),
    );
    expect(onToggleFavoriteModel).toHaveBeenCalledWith("codex", "codex-max");

    const addSelect = screen.getByLabelText("Add favorite model");
    expect(
      within(addSelect).getByRole("option", {
        name: "Claude · Claude Sonnet",
      }),
    ).toBeInTheDocument();
    fireEvent.change(addSelect, { target: { value: "0" } });
    fireEvent.click(screen.getByRole("button", { name: "Add favorite" }));
    expect(onToggleFavoriteModel).toHaveBeenCalledWith(
      "claude",
      "claude-sonnet",
    );
  });
});

describe("Analysis runner category", () => {
  function AnalysisHarness({
    onChange,
  }: {
    onChange: (runner: AnalysisRunnerPreferences) => void;
  }) {
    const [runner, setRunner] = useState<AnalysisRunnerPreferences>({
      mode: "follow",
    });
    return (
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="composer"
        availableProviders={PROVIDERS}
        composerDefaults={{
          providerId: "codex",
          modelId: "codex-max",
          reasoningEffort: "medium",
          permissionMode: "supervised",
        }}
        analysisRunner={runner}
        onAnalysisRunnerChange={(next) => {
          setRunner(next);
          onChange(next);
        }}
      />
    );
  }

  it("follows draft defaults or commits a custom analysis runner", async () => {
    const onChange = vi.fn();
    render(<AnalysisHarness onChange={onChange} />);
    expect(
      screen.getByRole("heading", {
        name: "Analysis tasks (pre-review / research)",
      }),
    ).toBeInTheDocument();
    const follow = screen.getByRole("button", {
      name: "Follow new draft defaults",
    });
    const custom = screen.getByRole("button", { name: "Custom" });
    expect(follow).toHaveAttribute("aria-pressed", "true");
    expect(custom).toHaveAttribute("aria-pressed", "false");

    const providerSelect = screen.getByLabelText("Analysis provider");
    const modelSelect = screen.getByLabelText("Analysis model");
    const effortSelect = screen.getByLabelText("Analysis reasoning effort");
    expect(providerSelect).toBeDisabled();
    expect(modelSelect).toBeDisabled();
    expect(effortSelect).toBeDisabled();
    expect(screen.getByText(/Codex · Codex Max · medium/)).toBeInTheDocument();
    expect(
      screen.getByText(/always read-only and ignore permission modes/),
    ).toBeInTheDocument();

    fireEvent.click(custom);
    expect(onChange).toHaveBeenLastCalledWith({
      mode: "custom",
      providerId: "codex",
      modelId: "codex-max",
      reasoningEffort: "medium",
    });
    await waitFor(() => expect(providerSelect).not.toBeDisabled());

    fireEvent.change(effortSelect, { target: { value: "high" } });
    expect(onChange).toHaveBeenLastCalledWith({
      mode: "custom",
      providerId: "codex",
      modelId: "codex-max",
      reasoningEffort: "high",
    });
    await waitFor(() => expect(effortSelect).toHaveValue("high"));

    fireEvent.change(providerSelect, { target: { value: "claude" } });
    expect(onChange).toHaveBeenLastCalledWith({
      mode: "custom",
      providerId: "claude",
      modelId: "claude-sonnet",
      reasoningEffort: "high",
    });
    await waitFor(() =>
      expect(screen.getByLabelText("Analysis provider")).toHaveValue("claude"),
    );
    expect(
      screen.getByText(/Claude · Claude Sonnet · high/),
    ).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "Follow new draft defaults" }),
    );
    expect(onChange).toHaveBeenLastCalledWith(
      expect.objectContaining({ mode: "follow" }),
    );
    await waitFor(() =>
      expect(screen.getByLabelText("Analysis provider")).toBeDisabled(),
    );
  });
});

describe("Devices and diagnostics categories", () => {
  it("requires a confirmation before revoking and exports diagnostics", async () => {
    const onRevoke = vi.fn();
    const onExportDiagnostics = vi.fn();

    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="devices"
        descriptor={descriptor()}
        tokens={[
          tokenRow("token-1", "MacBook Pro"),
          tokenRow("token-2", "iPhone"),
        ]}
        onRevoke={onRevoke}
        onExportDiagnostics={onExportDiagnostics}
      />,
    );

    expect(
      screen.getByRole("heading", { level: 2, name: "Devices" }),
    ).toBeInTheDocument();
    expect(screen.getByText("MacBook Pro")).toBeInTheDocument();
    expect(screen.getByText("iPhone")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Revoke iPhone" }));
    expect(onRevoke).not.toHaveBeenCalled();
    expect(
      screen.getByText(/Revoke “iPhone”\? It will need to pair again\./),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Revoke device" }));
    expect(onRevoke).toHaveBeenCalledWith("token-2");

    fireEvent.click(categoryButton("About & Diagnostics"));
    expect(
      screen.getByRole("heading", { level: 3, name: "About Braid" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Host")).toBeInTheDocument();
    expect(screen.getByText("Host version")).toBeInTheDocument();
    expect(screen.getByText("Host ID")).toBeInTheDocument();
    expect(screen.getByText("1.4.2")).toBeInTheDocument();
    expect(screen.getByText("host-studio")).toBeInTheDocument();
    expect(screen.getAllByText("Studio Mac").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "Export diagnostics" }));
    expect(onExportDiagnostics).toHaveBeenCalled();
  });
});

describe("Hosts and Notifications categories", () => {
  it("keeps desktop peer administration in Settings -> Hosts", () => {
    const onAddHost = vi.fn();
    const onEditHost = vi.fn();
    const onToggleHost = vi.fn();
    const onRemoveHost = vi.fn();

    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="hosts"
        descriptor={descriptor()}
        hosts={HOSTS}
        activeHostId="host-studio"
        onAddHost={onAddHost}
        onEditHost={onEditHost}
        onToggleHost={onToggleHost}
        onRemoveHost={onRemoveHost}
      />,
    );

    expect(
      screen.getByRole("heading", { level: 3, name: "Hosts" }),
    ).toBeInTheDocument();
    expect(hostCard(document.body, "Studio Mac")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Add remote host" }));
    expect(onAddHost).toHaveBeenCalled();

    const peer = hostCard(document.body, "Build Box");
    fireEvent.click(within(peer).getByRole("button", { name: "Edit" }));
    expect(onEditHost).toHaveBeenCalledWith("remote-peer");
    fireEvent.click(within(peer).getByRole("button", { name: "Disable" }));
    expect(onToggleHost).toHaveBeenCalledWith("remote-peer", false);
    fireEvent.click(within(peer).getByRole("button", { name: "Remove" }));
    expect(onRemoveHost).toHaveBeenCalledWith("remote-peer");

    const disabled = hostCard(document.body, "Spare Box");
    fireEvent.click(within(disabled).getByRole("button", { name: "Enable" }));
    expect(onToggleHost).toHaveBeenCalledWith("remote-off", true);
  });

  it("shows a desktop-only notice without a peer registry", () => {
    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="hosts"
        descriptor={descriptor()}
      />,
    );

    expect(
      screen.getByText(/Remote host management is desktop-only/i),
    ).toBeInTheDocument();
    expect(screen.getAllByText("Studio Mac").length).toBeGreaterThan(0);
    expect(
      screen.queryByRole("button", { name: "Add remote host" }),
    ).not.toBeInTheDocument();
  });

  it("loads desktop notification switches and saves a toggle", async () => {
    render(<NotificationsSettingsPanel />);

    const banners = await screen.findByRole("switch", {
      name: "Show desktop notifications",
    });
    expect(banners).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("switch", { name: "Alert sound" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(
      screen.getByRole("switch", { name: "Quiet while Braid is focused" }),
    ).toHaveAttribute("aria-checked", "false");
    expect(platformHarness.getNotificationPreferences).toHaveBeenCalled();

    fireEvent.click(screen.getByRole("switch", { name: "Alert sound" }));
    await waitFor(() =>
      expect(platformHarness.setNotificationPreferences).toHaveBeenCalledWith({
        banners: true,
        sound: false,
        quietFocused: false,
      }),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Alert sound" }),
      ).toHaveAttribute("aria-checked", "false"),
    );

    // The fixed rules stay documented under the switches.
    expect(screen.getByText("Authentication required")).toBeInTheDocument();
    expect(screen.getByText("Turn failed")).toBeInTheDocument();
    expect(screen.getByText("Approvals & questions")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Tool approvals and questions use the menu-bar popover; browser approvals stay in their thread card. No desktop banner.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("In-app, no banner")).toBeInTheDocument();
    expect(screen.queryByText("Popover only")).not.toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "When Braid notifies you" }),
    ).toBeInTheDocument();
  });

  it("checks for desktop updates from About & Diagnostics", async () => {
    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="about"
        descriptor={descriptor()}
      />,
    );

    expect(
      await screen.findByRole("heading", { level: 3, name: "Desktop update" }),
    ).toBeInTheDocument();
    const check = await screen.findByRole("button", {
      name: "Check for updates",
    });
    fireEvent.click(check);

    expect(await screen.findByText("Braid is up to date")).toBeInTheDocument();
    expect(platformHarness.checkAppUpdate).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole("button", { name: "Check again" }),
    ).toBeInTheDocument();
  });

  it("treats browser notifications as desktop-only with no switches", () => {
    platformHarness.mode = "web";
    render(<NotificationsSettingsPanel />);

    expect(screen.getByText(/Desktop app only\./)).toBeInTheDocument();
    expect(
      screen.getByText(/built-in consumer of the local embedded host/i),
    ).toBeInTheDocument();
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "When Braid notifies you" }),
    ).toBeInTheDocument();
  });
});
