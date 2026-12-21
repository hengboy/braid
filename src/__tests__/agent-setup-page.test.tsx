import type {
  AgentSessionProjectCandidate,
  AgentSessionsImportResult,
  AgentSessionsScanResult,
  Project,
  ProviderHealthStatus,
  ProviderSummary,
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
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentSetupPage,
  defaultHistorySelection,
  groupHistoryByRepo,
  HISTORY_ACTIVE_WINDOW_MS,
  MAX_HISTORY_IMPORT_PROJECTS,
  selectedThreadCount,
} from "../features/agent-setup";
import { makeHostDescriptor } from "./host-fixtures";
import type { FakeClient } from "./support/app-flow-harness";
import {
  asRecord,
  createFakeClient,
  dispatched,
  project,
  providerSummary,
  renderApp,
} from "./support/app-flow-harness";

const PREFERENCES_KEY = "braid.preferences";
const DAY_MS = 24 * 60 * 60 * 1000;

function providerRow(
  providerId: string,
  status: ProviderHealthStatus,
  detail: string | null = null,
  displayName?: string,
): ProviderSummary {
  const base = providerSummary(providerId);
  return {
    ...base,
    display_name:
      displayName ??
      (providerId === "claude"
        ? ""
        : providerId === "codex"
          ? "Codex"
          : providerId === "opencode"
            ? "OpenCode"
            : providerId === "antigravity"
              ? "Antigravity"
              : providerId),
    health: { status, detail },
  };
}

function descriptorFor(providers: ProviderSummary[]) {
  return makeHostDescriptor({
    host_id: "local-host",
    display_name: "Local Host",
    kind: "local_embedded",
    available_providers: providers,
  });
}

function candidate(
  overrides: Partial<AgentSessionProjectCandidate> & {
    path: string;
    title: string;
  },
): AgentSessionProjectCandidate {
  return {
    path: overrides.path,
    title: overrides.title,
    project_id: overrides.project_id ?? null,
    sources: overrides.sources ?? ["claude", "codex"],
    thread_count: overrides.thread_count ?? 1,
    last_active_at: overrides.last_active_at ?? null,
    already_imported: overrides.already_imported ?? false,
    repo: overrides.repo ?? null,
  };
}

function installRpc(
  client: FakeClient,
  handlers: {
    providers: () => ProviderSummary[];
    scan?: () => AgentSessionsScanResult;
    importSessions?: (paths: string[]) => AgentSessionsImportResult;
  },
) {
  client.submit.mockImplementation(async (command: unknown) => {
    const record = asRecord(command);
    const method = String(record?.method ?? "");
    if (method === "provider_refresh") {
      return { providers: handlers.providers() };
    }
    if (method === "agent_sessions_scan") {
      if (!handlers.scan) {
        throw new Error("scan handler missing");
      }
      return handlers.scan();
    }
    if (method === "agent_sessions_import") {
      if (!handlers.importSessions) {
        throw new Error("import handler missing");
      }
      return handlers.importSessions(
        Array.isArray(record?.paths) ? (record.paths as string[]) : [],
      );
    }
    return {
      command_id: "cmd-1",
      status: "accepted",
      data: null,
      error: null,
    };
  });
}

function markOnboarded() {
  window.localStorage.setItem(
    PREFERENCES_KEY,
    JSON.stringify({ agentSetup: { completedAt: 1234 } }),
  );
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("agent history selection helpers", () => {
  const now = 1_800_000_000_000;

  it("preselects recent projects with at least three threads", () => {
    const rows = [
      candidate({
        path: "/a",
        title: "A",
        thread_count: 3,
        last_active_at: now - DAY_MS,
      }),
      candidate({
        path: "/b",
        title: "B",
        thread_count: 2,
        last_active_at: now - DAY_MS,
      }),
      candidate({
        path: "/c",
        title: "C",
        thread_count: 8,
        last_active_at: now - 40 * DAY_MS,
      }),
      candidate({
        path: "/d",
        title: "D",
        thread_count: 12,
        last_active_at: now - DAY_MS,
        already_imported: true,
      }),
      candidate({
        path: "/e",
        title: "E",
        thread_count: 5,
        last_active_at: now - HISTORY_ACTIVE_WINDOW_MS,
      }),
    ];
    expect(defaultHistorySelection(rows, now)).toEqual(["/a", "/e"]);
  });

  it("falls back to all not-imported and then all candidates", () => {
    const notImported = [
      candidate({
        path: "/b",
        title: "B",
        thread_count: 2,
        last_active_at: now - DAY_MS,
      }),
      candidate({
        path: "/c",
        title: "C",
        thread_count: 1,
        already_imported: true,
      }),
    ];
    expect(defaultHistorySelection(notImported, now)).toEqual(["/b"]);
    const allImported = [
      candidate({ path: "/x", title: "X", already_imported: true }),
      candidate({ path: "/y", title: "Y", already_imported: true }),
    ];
    expect(defaultHistorySelection(allImported, now)).toEqual(["/x", "/y"]);
  });

  it("groups repos and counts selected threads", () => {
    const rows = [
      candidate({ path: "/1", title: "One", repo: "braid", thread_count: 4 }),
      candidate({ path: "/2", title: "Two", repo: null, thread_count: 2 }),
      candidate({
        path: "/3",
        title: "Three",
        repo: "braid",
        thread_count: 6,
      }),
    ];
    expect(groupHistoryByRepo(rows).map((group) => group.repo)).toEqual([
      "braid",
    ]);
    expect(groupHistoryByRepo(rows)[0]?.candidates).toHaveLength(2);
    expect(selectedThreadCount(rows, new Set(["/1", "/3"]))).toBe(10);
  });
});

describe("AgentSetupPage component", () => {
  it("advances from install to sign-in guidance when status becomes unauthenticated", async () => {
    const onRefreshProviders = vi.fn();
    const claudeInstalled = providerRow("claude", "not_installed");
    const claudeNeedsLogin = providerRow("claude", "unauthenticated", "1.2.3");
    const codexReady = providerRow("codex", "ready");
    const view = render(
      <AgentSetupPage
        providers={[claudeInstalled, codexReady]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onImportAgentSessions={vi.fn()}
      />,
    );

    expect(screen.getByText("You're set.")).toBeInTheDocument();
    expect(screen.getByText("1 agent ready.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));

    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(
      screen.getByText("npm install -g @anthropic-ai/claude-code"),
    ).toBeInTheDocument();
    expect(screen.getByText("Sign in to Claude Code")).toBeInTheDocument();
    const recheck = screen.getByRole("button", { name: "Re-check" });
    fireEvent.click(recheck);
    expect(onRefreshProviders).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Re-check" }),
      ).toBeInTheDocument(),
    );

    view.rerender(
      <AgentSetupPage
        providers={[claudeNeedsLogin, codexReady]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onImportAgentSessions={vi.fn()}
      />,
    );

    expect(screen.getByText("Step 2 of 2")).toBeInTheDocument();
    expect(screen.getByText("Installed · 1.2.3")).toBeInTheDocument();
    expect(screen.getByText("claude auth login")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Re-check" }),
    ).toBeInTheDocument();
  });

  it("queues providers with Set up all and advances when one becomes ready", () => {
    const claudeMissing = providerRow("claude", "not_installed");
    const codexLogin = providerRow("codex", "unauthenticated", "2.0.0");
    const opencodeMissing = providerRow("opencode", "not_installed");
    const claudeReady = providerRow("claude", "ready");

    const view = render(
      <AgentSetupPage
        providers={[claudeMissing, codexLogin, opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={vi.fn()}
        onScanAgentSessions={vi.fn()}
        onImportAgentSessions={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Set up all" }));
    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(screen.getByText("Installed · up next")).toBeInTheDocument();
    expect(screen.getByText("Up next")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Queued" })).toHaveLength(2);

    view.rerender(
      <AgentSetupPage
        providers={[claudeReady, codexLogin, opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={vi.fn()}
        onScanAgentSessions={vi.fn()}
        onImportAgentSessions={vi.fn()}
      />,
    );

    expect(screen.getByText("Step 2 of 2")).toBeInTheDocument();
    expect(screen.getByText("Installed · 2.0.0")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Queued" })).toBeInTheDocument();
  });
});

describe("first-run gate in the App", () => {
  it("shows onboarding for a fresh local host and hides it once completed", async () => {
    const client = createFakeClient();
    const providers = [providerRow("claude", "not_installed")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("heading", { name: "Set up your agents." }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Install, sign in, then start."),
    ).toBeInTheDocument();
    expect(screen.getByTestId("agent-setup-page")).toBeInTheDocument();
  });

  it("shows the workbench when the device already completed first-run setup", async () => {
    markOnboarded();
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("complementary", { name: "Projects" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument();
  });
});

describe("first-run guide completion", () => {
  it("selects a ready default, persists provider/model/completion and shows the summary", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [
      providerRow("claude", "ready"),
      providerRow("codex", "ready"),
    ];
    client.store.setHostDescriptor(
      client.hostId,
      descriptorFor(
        providers.map((provider) => ({
          ...provider,
          health: { ...provider.health },
        })),
      ),
    );
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("heading", { name: "You're set." }),
    ).toBeInTheDocument();
    expect(screen.getByText("2 agents ready.")).toBeInTheDocument();
    const codexRow = document.querySelector(
      '[data-provider-id="codex"]',
    ) as HTMLElement;
    await user.click(
      within(codexRow).getByRole("button", { name: "Set as default" }),
    );
    expect(codexRow).toHaveAttribute("data-default", "true");
    await user.click(screen.getByRole("button", { name: "Start with Codex" }));

    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    const preferences = client.store.getState().preferences;
    expect(preferences.agentSetup?.completedAt).toEqual(expect.any(Number));
    expect(preferences.composerDefaults).toMatchObject({
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: "medium",
    });
    expect(
      JSON.parse(window.localStorage.getItem(PREFERENCES_KEY) ?? "{}"),
    ).toMatchObject({
      agentSetup: { completedAt: preferences.agentSetup?.completedAt },
      composerDefaults: {
        providerId: "codex",
        modelId: "codex-model-1",
        reasoningEffort: "medium",
      },
    });
    expect(
      await screen.findByText(
        "Setup complete — Codex is ready and set as the default agent.",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(
      screen.queryByText(
        "Setup complete — Codex is ready and set as the default agent.",
      ),
    ).not.toBeInTheDocument();
  });

  it("keeps the original completion timestamp when the guide is reopened later", async () => {
    const user = userEvent.setup();
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ agentSetup: { completedAt: 555 } }),
    );
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: "Projects",
    });
    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    const dialog = await screen.findByRole("dialog");
    const nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(within(nav).getByRole("button", { name: "Providers" }));
    await user.click(
      await within(dialog).findByRole("button", {
        name: "Open first-run guide",
      }),
    );

    expect(await screen.findByTestId("agent-setup-page")).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "You're set." }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Start with Codex" }));
    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    expect(client.store.getState().preferences.agentSetup?.completedAt).toBe(
      555,
    );
  });

  it("confirms skipping with Stay on setup and Enter without an agent", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [
      providerRow("claude", "not_installed"),
      providerRow("codex", "not_installed"),
    ];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByText("Projects · after your first agent is ready"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("Bring in your projects"),
    ).not.toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Start without an agent" }),
    );
    let dialog = await screen.findByRole("dialog", {
      name: "Start without an agent?",
    });
    await user.click(
      within(dialog).getByRole("button", { name: "Stay on setup" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Start without an agent?" }),
      ).not.toBeInTheDocument(),
    );
    expect(screen.getByTestId("agent-setup-page")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Start without an agent" }),
    );
    dialog = await screen.findByRole("dialog", {
      name: "Start without an agent?",
    });
    await user.click(
      within(dialog).getByRole("button", { name: "Enter without an agent" }),
    );

    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    const preferences = client.store.getState().preferences;
    expect(preferences.agentSetup?.completedAt).toEqual(expect.any(Number));
    expect(preferences.composerDefaults).toBeUndefined();
  });

  it("shows the Projects history section only after a provider is ready", async () => {
    const client = createFakeClient();
    const missing = providerRow("claude", "not_installed");
    const ready = providerRow("claude", "ready");
    let providers = [missing];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("heading", { name: "Set up your agents." }),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("Bring in your projects"),
    ).not.toBeInTheDocument();

    providers = [ready];
    act(() => {
      client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    });
    expect(
      await screen.findByText("Bring in your projects"),
    ).toBeInTheDocument();
  });
});

describe("Projects history import", () => {
  it("scans, defaults the selection, supports select all/none and imports on start", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const scan: AgentSessionsScanResult = {
      candidates: [
        candidate({
          path: "/work/alpha",
          title: "Alpha",
          sources: ["claude", "codex"],
          thread_count: 5,
          last_active_at: now - DAY_MS,
          repo: "braid",
        }),
        candidate({
          path: "/work/beta",
          title: "Beta",
          sources: ["claude"],
          thread_count: 2,
          last_active_at: now - 2 * DAY_MS,
          repo: "braid",
        }),
        candidate({
          path: "/work/gamma",
          title: "Gamma",
          sources: ["codex"],
          thread_count: 4,
          last_active_at: now - 40 * DAY_MS,
          repo: null,
        }),
        candidate({
          path: "/work/delta",
          title: "Delta",
          sources: ["codex"],
          thread_count: 10,
          last_active_at: now - DAY_MS,
          already_imported: true,
          repo: null,
        }),
      ],
      truncated: false,
    };
    const importedProjects: Project[] = [
      {
        ...project(),
        project_id: "proj-alpha",
        name: "Alpha",
        root_path: "/work/alpha",
      },
      {
        ...project(),
        project_id: "proj-beta",
        name: "Beta",
        root_path: "/work/beta",
      },
    ];
    const importResult: AgentSessionsImportResult = {
      projects: importedProjects,
      imported_projects: 2,
      imported_threads: 5,
      skipped_threads: 1,
    };
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    client.http.listProjects.mockResolvedValue(importedProjects);
    installRpc(client, {
      providers: () => providers,
      scan: () => scan,
      importSessions: () => importResult,
    });

    renderApp(client);

    expect(
      await screen.findByRole("heading", { name: "You're set." }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Find my projects" }));

    expect(
      await screen.findByText("Import 1 project and its threads"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "From your Claude Code and Codex history · 5 threads selected",
      ),
    ).toBeInTheDocument();
    expect(dispatched(client, "agent_sessions_scan")).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "Review all 4" }));
    expect(screen.getByText("1 of 4 selected")).toBeInTheDocument();
    const otherFolders = screen.getByRole("button", {
      name: "Other folders (2) · 0 selected",
    });
    await user.click(otherFolders);
    expect(screen.getByRole("checkbox", { name: "Alpha" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByRole("checkbox", { name: "Beta" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(screen.getByRole("checkbox", { name: "Gamma" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(screen.getByRole("checkbox", { name: "Delta" })).toHaveAttribute(
      "aria-checked",
      "false",
    );

    await user.click(screen.getByRole("button", { name: "Select all" }));
    expect(
      screen.getByText("Import 4 projects and their threads"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "From your Claude Code and Codex history · 21 threads selected",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Import 4 projects and start" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Select none" }));
    expect(
      screen.getByText("Import projects and their threads"),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Start with Codex" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("checkbox", { name: "Alpha" }));
    await user.click(screen.getByRole("checkbox", { name: "Beta" }));
    expect(
      screen.getByRole("button", { name: "Import 2 projects and start" }),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Import 2 projects and start" }),
    );

    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    expect(dispatched(client, "agent_sessions_import")).toEqual([
      expect.objectContaining({
        method: "agent_sessions_import",
        paths: ["/work/alpha", "/work/beta"],
      }),
    ]);
    expect(
      await screen.findByText("Imported 2 projects · 5 threads"),
    ).toBeInTheDocument();
    expect(client.store.getState().preferences.composerDefaults).toMatchObject({
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: "medium",
    });
    expect(
      client.store
        .getState()
        .hosts[client.hostId]?.projects.map((entry) => entry.project_id),
    ).toEqual(expect.arrayContaining(["proj-alpha", "proj-beta"]));
  });

  it("shows an inline error and keeps the guide open when import fails", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, {
      providers: () => providers,
      scan: () => ({
        candidates: [
          candidate({
            path: "/work/alpha",
            title: "Alpha",
            thread_count: 4,
            last_active_at: Date.now() - DAY_MS,
          }),
        ],
        truncated: false,
      }),
      importSessions: () => {
        throw new Error("disk is busy");
      },
    });

    renderApp(client);
    await screen.findByRole("heading", { name: "You're set." });
    await user.click(screen.getByRole("button", { name: "Find my projects" }));
    await screen.findByText("Import 1 project and its threads");
    await user.click(
      screen.getByRole("button", { name: "Import 1 project and start" }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent("disk is busy");
    expect(screen.getByTestId("agent-setup-page")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Import 1 project and start" }),
    ).not.toBeDisabled();
  });

  it("shows the no-project-history state with a rescan action", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    let scans = 0;
    installRpc(client, {
      providers: () => providers,
      scan: () => {
        scans += 1;
        return { candidates: [], truncated: false };
      },
    });

    renderApp(client);
    await screen.findByRole("heading", { name: "You're set." });
    await user.click(screen.getByRole("button", { name: "Find my projects" }));
    expect(
      await screen.findByText("No project history found"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Scan again" }));
    await waitFor(() => expect(scans).toBe(2));
  });
});

describe("settings and workbench integration", () => {
  it("opens the first-run guide from Settings → Providers and from a provider row", async () => {
    const user = userEvent.setup();
    markOnboarded();
    const client = createFakeClient();
    const providers = [
      providerRow("claude", "ready"),
      providerRow("codex", "not_installed"),
      providerRow("opencode", "unauthenticated", "0.9.0"),
      providerRow("antigravity", "unknown"),
    ];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: "Projects",
    });
    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    let dialog = await screen.findByRole("dialog");
    let nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(within(nav).getByRole("button", { name: "Providers" }));

    expect(
      await within(dialog).findByRole("heading", { name: "Agent setup" }),
    ).toBeInTheDocument();
    const setupSection = within(dialog).getByRole("region", {
      name: "Agent setup",
    });
    expect(within(setupSection).getByText("Ready")).toBeInTheDocument();
    const codexRow = setupSection.querySelector(
      '[data-setup-provider-id="codex"]',
    ) as HTMLElement;
    expect(
      within(codexRow).getByRole("button", { name: "Set up" }),
    ).toBeInTheDocument();
    const opencodeRow = setupSection.querySelector(
      '[data-setup-provider-id="opencode"]',
    ) as HTMLElement;
    expect(
      within(opencodeRow).getByRole("button", { name: "Sign in" }),
    ).toBeInTheDocument();
    const antigravityRow = setupSection.querySelector(
      '[data-setup-provider-id="antigravity"]',
    ) as HTMLElement;
    expect(within(antigravityRow).getByText("Checking…")).toBeInTheDocument();

    await user.click(
      within(setupSection).getByRole("button", {
        name: "Open first-run guide",
      }),
    );
    const page = await screen.findByTestId("agent-setup-page");
    expect(page).toBeInTheDocument();
    await user.click(within(page).getByRole("button", { name: "Back" }));
    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );

    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    dialog = await screen.findByRole("dialog");
    nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(within(nav).getByRole("button", { name: "Providers" }));
    const reopenedSection = await within(dialog).findByRole("region", {
      name: "Agent setup",
    });
    const reopenedCodexRow = reopenedSection.querySelector(
      '[data-setup-provider-id="codex"]',
    ) as HTMLElement;
    await user.click(
      within(reopenedCodexRow).getByRole("button", { name: "Set up" }),
    );
    expect(await screen.findByTestId("agent-setup-page")).toBeInTheDocument();
    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(screen.getByText("Install Codex")).toBeInTheDocument();
  });

  it("shows the no-ready-agent workbench banner and opens agent settings", async () => {
    const user = userEvent.setup();
    markOnboarded();
    const client = createFakeClient();
    const providers = [
      providerRow("codex", "not_installed"),
      providerRow("claude", "unauthenticated"),
    ];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Open settings" }));
    const dialog = await screen.findByRole("dialog");
    expect(
      await within(dialog).findByRole("heading", {
        name: "Providers",
        level: 2,
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("region", { name: "Agent setup" }),
    ).toBeInTheDocument();
  });
});

describe("adversarial review repairs", () => {
  it("caps default history selection and select-all at 100 projects", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const candidates = Array.from(
      { length: MAX_HISTORY_IMPORT_PROJECTS + 5 },
      (_, index) =>
        candidate({
          path: `/work/project-${index + 1}`,
          title: `Project ${index + 1}`,
          thread_count: 4,
          last_active_at: now - DAY_MS,
          repo: "braid",
        }),
    );
    expect(defaultHistorySelection(candidates, now)).toHaveLength(
      MAX_HISTORY_IMPORT_PROJECTS,
    );
    expect(defaultHistorySelection(candidates, now)[0]).toBe("/work/project-1");
    expect(defaultHistorySelection(candidates, now).at(-1)).toBe(
      `/work/project-${MAX_HISTORY_IMPORT_PROJECTS}`,
    );

    const allImported = candidates.map((entry) => ({
      ...entry,
      already_imported: true,
    }));
    expect(defaultHistorySelection(allImported, now)).toHaveLength(
      MAX_HISTORY_IMPORT_PROJECTS,
    );

    render(
      <AgentSetupPage
        providers={[providerRow("codex", "ready")]}
        onComplete={vi.fn()}
        onRefreshProviders={vi.fn()}
        onScanAgentSessions={() => ({ candidates, truncated: false })}
        onImportAgentSessions={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Find my projects" }));
    expect(
      await screen.findByText("Import 100 projects and their threads"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "Only the first 100 projects can be imported at a time.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Import 100 projects and start" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Review all 105" }));
    expect(screen.getByText("100 of 105 selected")).toBeInTheDocument();

    const overflow = screen.getByRole("checkbox", { name: "Project 101" });
    expect(overflow).toHaveAttribute("aria-checked", "false");
    await user.click(overflow);
    expect(overflow).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText("100 of 105 selected")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Select none" }));
    expect(screen.getByText("0 of 105 selected")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Select all" }));
    expect(screen.getByText("100 of 105 selected")).toBeInTheDocument();

    await user.click(screen.getByRole("checkbox", { name: "Project 1" }));
    expect(screen.getByText("99 of 105 selected")).toBeInTheDocument();
    await user.click(screen.getByRole("checkbox", { name: "Project 101" }));
    expect(screen.getByText("100 of 105 selected")).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Project 101" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("includes error providers in Set up all and advances after retry succeeds", async () => {
    const onRefreshProviders = vi.fn();
    const codexError = providerRow("codex", "error", "probe failed");
    const opencodeMissing = providerRow("opencode", "not_installed");
    const view = render(
      <AgentSetupPage
        providers={[codexError, opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onImportAgentSessions={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Set up all" }));
    expect(screen.getByText("Could not check Codex")).toBeInTheDocument();
    expect(screen.getByText("probe failed")).toBeInTheDocument();
    expect(screen.getByText("Up next")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Queued" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(onRefreshProviders).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument(),
    );

    view.rerender(
      <AgentSetupPage
        providers={[providerRow("codex", "ready"), opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onImportAgentSessions={vi.fn()}
      />,
    );

    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(screen.getByText("Install OpenCode")).toBeInTheDocument();
  });

  it("hides the no-ready banner for unknown provider health", async () => {
    markOnboarded();
    const client = createFakeClient();
    const providers = [providerRow("codex", "unknown")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    expect(
      screen.queryByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).not.toBeInTheDocument();
  });

  it("hides the no-ready banner while the initial provider probe is pending", async () => {
    markOnboarded();
    const client = createFakeClient();
    const providers = [providerRow("codex", "not_installed")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    let resolveRefresh: (value: unknown) => void = () => {};
    client.submit.mockImplementation((command: unknown) => {
      const record = asRecord(command);
      if (record?.method === "provider_refresh") {
        return new Promise((resolve) => {
          resolveRefresh = resolve;
        });
      }
      return Promise.resolve({
        command_id: "cmd-1",
        status: "accepted",
        data: null,
        error: null,
      });
    });

    renderApp(client);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    expect(
      screen.queryByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).not.toBeInTheDocument();

    await act(async () => {
      resolveRefresh({ providers });
      await Promise.resolve();
    });
    expect(
      await screen.findByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).toBeInTheDocument();
  });

  it("uses singular project and thread copy for one imported item", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    const importedProject: Project = {
      ...project(),
      project_id: "proj-solo",
      name: "Solo",
      root_path: "/work/solo",
    };
    client.http.listProjects.mockResolvedValue([importedProject]);
    installRpc(client, {
      providers: () => providers,
      scan: () => ({
        candidates: [
          candidate({
            path: "/work/solo",
            title: "Solo",
            thread_count: 1,
            last_active_at: Date.now() - DAY_MS,
            repo: "solo",
          }),
        ],
        truncated: false,
      }),
      importSessions: () => ({
        projects: [importedProject],
        imported_projects: 1,
        imported_threads: 1,
        skipped_threads: 0,
      }),
    });

    renderApp(client);
    await screen.findByRole("heading", { name: "You're set." });
    await user.click(screen.getByRole("button", { name: "Find my projects" }));
    expect(
      await screen.findByText("Import 1 project and its threads"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "From your Claude Code and Codex history · 1 thread selected",
      ),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Import 1 project and start" }),
    );
    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    expect(
      await screen.findByText("Imported 1 project · 1 thread"),
    ).toBeInTheDocument();
  });

  it("does not auto-open first-run onboarding for a remote host", async () => {
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, {
      ...descriptorFor(providers),
      kind: "remote_headless",
    });
    installRpc(client, { providers: () => providers });

    renderApp(client);
    expect(
      await screen.findByRole("complementary", { name: "Projects" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument();
  });
});
