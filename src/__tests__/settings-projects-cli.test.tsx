import type {
  BraidSkillTarget,
  CliControlStatus,
  Project,
  QuickActionSummary,
  QuickActionTrustStatus,
  WorktreeConfigResponse,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { CliControlSettingsPanel } from "../features/hosts/CliControlSettingsPanel";
import { ProjectsSettingsPanel } from "../features/hosts/ProjectsSettingsPanel";
import { I18nProvider } from "../lib/i18n";

type Deferred<T> = {
  promise: Promise<T>;
  resolve: (value: T) => void;
};

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((next) => {
    resolve = next;
  });
  return { promise, resolve };
}

function project(overrides: Partial<Project> = {}): Project {
  return {
    project_id: "proj-a",
    name: "Alpha",
    root_path: "/work/alpha",
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
    auto_worktree: false,
    ...overrides,
  };
}

function actionSummary(
  actionId: string,
  command: string,
  trust: QuickActionTrustStatus = "trusted",
  args: string[] = [],
): QuickActionSummary {
  return {
    action_id: actionId,
    title: actionId,
    description: "",
    commands: [{ action_id: actionId, command, args, cwd: ".", env: {} }],
    trust,
  };
}

function worktreeConfig(
  overrides: Partial<WorktreeConfigResponse> = {},
): WorktreeConfigResponse {
  return {
    project_id: "proj-a",
    copy: [],
    shared_directories: [],
    setup_startup: "wait",
    setup_actions: [],
    archive_actions: [],
    warnings: [],
    editable: true,
    ...overrides,
  };
}

function skillTarget(
  overrides: Partial<BraidSkillTarget> = {},
): BraidSkillTarget {
  return {
    target: "claude",
    path: "/Users/dev/.claude/skills/braid/SKILL.md",
    installed: true,
    up_to_date: true,
    ...overrides,
  };
}

function cliStatus(
  overrides: Partial<CliControlStatus> = {},
): CliControlStatus {
  return {
    available: true,
    enabled: false,
    url: null,
    skill_targets: [
      skillTarget(),
      skillTarget({
        target: "codex",
        path: "/Users/dev/.codex/skills/braid/SKILL.md",
        installed: true,
        up_to_date: false,
      }),
      skillTarget({
        target: "opencode",
        path: "/Users/dev/.config/opencode/skills/braid/SKILL.md",
        installed: false,
        up_to_date: false,
      }),
    ],
    ...overrides,
  };
}

function installedCliStatus(
  overrides: Partial<CliControlStatus> = {},
): CliControlStatus {
  return cliStatus({
    skill_targets: [
      skillTarget(),
      skillTarget({
        target: "codex",
        path: "/Users/dev/.codex/skills/braid/SKILL.md",
      }),
      skillTarget({
        target: "opencode",
        path: "/Users/dev/.config/opencode/skills/braid/SKILL.md",
      }),
    ],
    ...overrides,
  });
}

function projectCard(projectId: string): HTMLElement {
  const card = document.querySelector(`[data-project-card="${projectId}"]`);
  if (!(card instanceof HTMLElement)) {
    throw new Error(`missing project card for ${projectId}`);
  }
  return card;
}

function sectionForHeading(name: string): HTMLElement {
  const heading = screen.getByRole("heading", { name });
  const section = heading.closest("section");
  if (!(section instanceof HTMLElement)) {
    throw new Error(`no section for heading ${name}`);
  }
  return section;
}

describe("settings projects panel", () => {
  it("loads one summary per project and expands one card without reloading", async () => {
    const alpha = project();
    const beta = project({
      project_id: "proj-b",
      name: "Beta",
      root_path: "/work/beta",
      auto_worktree: true,
    });
    const configs: Record<string, WorktreeConfigResponse> = {
      "proj-a": worktreeConfig({
        copy: ["a", "b"],
        shared_directories: ["node_modules"],
        setup_actions: [actionSummary("setup-1", "pnpm")],
        archive_actions: [actionSummary("archive-1", "git")],
      }),
      "proj-b": worktreeConfig({ project_id: "proj-b" }),
    };
    const loadConfig = vi.fn(async (projectId: string) =>
      projectId === "proj-b"
        ? (configs["proj-b"] ?? worktreeConfig())
        : (configs["proj-a"] ?? worktreeConfig()),
    );
    const saveConfig = vi.fn(async () => worktreeConfig());

    render(
      <ProjectsSettingsPanel
        projects={[alpha, beta]}
        onLoadWorktreeConfig={loadConfig}
        onSaveWorktreeConfig={saveConfig}
        editableByHost
      />,
    );

    const overview = screen.getByRole("region", {
      name: "Projects overview",
    });
    expect(within(overview).getByText("Projects")).toBeInTheDocument();
    expect(
      within(overview).getByText("Registered on this host"),
    ).toBeInTheDocument();
    expect(within(overview).getByText("1 / 2 enabled")).toBeInTheDocument();
    expect(
      within(overview).getAllByText("Auto worktree").length,
    ).toBeGreaterThanOrEqual(1);
    expect(
      within(overview).getAllByText("Worktree cold start").length,
    ).toBeGreaterThanOrEqual(1);
    expect(
      await within(overview).findByText("1 / 2 configured"),
    ).toBeInTheDocument();
    expect(
      within(overview).getByText("Startup order, paths and actions."),
    ).toBeInTheDocument();

    await waitFor(() => expect(loadConfig).toHaveBeenCalledTimes(2));
    expect(loadConfig).toHaveBeenCalledWith("proj-a");
    expect(loadConfig).toHaveBeenCalledWith("proj-b");

    for (const toggle of screen.getAllByRole("button", {
      name: "Configure",
    })) {
      expect(toggle).toHaveAttribute("aria-expanded", "false");
    }
    expect(
      screen.queryByTestId("worktree-config-panel"),
    ).not.toBeInTheDocument();

    const alphaCard = projectCard("proj-a");
    expect(
      await within(alphaCard).findByText(
        "2 copied · 1 shared · 1 setup · 1 archive",
      ),
    ).toBeInTheDocument();
    expect(within(alphaCard).getByText("Configured")).toBeInTheDocument();
    expect(
      within(projectCard("proj-b")).getByText("Not configured"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-a"));
    const panel = screen.getByTestId("worktree-config-panel");
    expect(
      within(panel).getByRole("heading", {
        level: 4,
        name: "Worktree cold start",
      }),
    ).toBeInTheDocument();
    expect(within(panel).getByText("Saved")).toBeInTheDocument();
    expect(within(panel).getByText("node_modules")).toBeInTheDocument();
    expect(
      within(panel)
        .getAllByLabelText("Command")
        .map((input) => (input as HTMLInputElement).value),
    ).toEqual(["pnpm", "git"]);
    expect(
      within(panel).getByRole("button", {
        name: /Wait for setup before starting the agent/,
      }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByTestId("worktree-config-toggle-proj-a"),
    ).toHaveTextContent("Collapse");
    expect(loadConfig).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-b"));
    expect(screen.getAllByTestId("worktree-config-panel")).toHaveLength(1);
    expect(
      screen.getByTestId("worktree-config-toggle-proj-a"),
    ).toHaveTextContent("Configure");
    expect(screen.getByTestId("worktree-config-toggle-proj-a")).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    expect(screen.getByTestId("worktree-config-toggle-proj-b")).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    expect(loadConfig).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-b"));
    expect(
      screen.queryByTestId("worktree-config-panel"),
    ).not.toBeInTheDocument();
  });

  it("focuses the focused project card through data-project-card", async () => {
    render(
      <ProjectsSettingsPanel
        projects={[
          project(),
          project({
            project_id: "proj-b",
            name: "Beta",
            root_path: "/work/beta",
          }),
        ]}
        focusedProjectId="proj-b"
        editableByHost={false}
      />,
    );

    await waitFor(() =>
      expect(document.activeElement).toBe(projectCard("proj-b")),
    );
  });

  it("saves edited startup, copy and action values and updates the summary", async () => {
    const initial = worktreeConfig({
      copy: ["a"],
      setup_actions: [actionSummary("setup-1", "pnpm", "trusted", ["install"])],
    });
    const saved = worktreeConfig({
      copy: ["a", ".env.local"],
      setup_startup: "immediate",
      setup_actions: [
        actionSummary("setup-1", "npm", "untrusted", ["install"]),
      ],
    });
    const loadConfig = vi.fn(async () => initial);
    const saveConfig = vi.fn(async () => saved);

    render(
      <ProjectsSettingsPanel
        projects={[project()]}
        onLoadWorktreeConfig={loadConfig}
        onSaveWorktreeConfig={saveConfig}
        editableByHost
      />,
    );

    await screen.findByText("1 copied · 1 setup");
    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-a"));
    const panel = screen.getByTestId("worktree-config-panel");
    expect(within(panel).getByText("Saved")).toBeInTheDocument();
    const saveButton = within(panel).getByRole("button", {
      name: "Save changes",
    });
    expect(saveButton).toBeDisabled();

    fireEvent.click(
      within(panel).getByRole("button", {
        name: /Start the agent immediately/,
      }),
    );
    expect(within(panel).getByText("Unsaved changes")).toBeInTheDocument();
    expect(saveButton).toBeEnabled();

    fireEvent.change(within(panel).getByLabelText("Copy path"), {
      target: { value: ".env.local" },
    });
    fireEvent.click(within(panel).getByRole("button", { name: "Add copy" }));
    expect(within(panel).getByText(".env.local")).toBeInTheDocument();

    fireEvent.change(within(panel).getByLabelText("Command"), {
      target: { value: "npm" },
    });
    expect(
      within(panel).getByText("Untrusted · asks before first run"),
    ).toBeInTheDocument();

    fireEvent.click(saveButton);
    await waitFor(() =>
      expect(saveConfig).toHaveBeenCalledWith("proj-a", {
        copy: ["a", ".env.local"],
        shared_directories: [],
        setup_startup: "immediate",
        setup_actions: [
          {
            action_id: "setup-1",
            command: "npm",
            args: ["install"],
            cwd: ".",
            env: {},
          },
        ],
        archive_actions: [],
      }),
    );
    expect(
      await within(panel).findByText(
        "Saved .braid/config.toml. Edited commands require approval again.",
      ),
    ).toBeInTheDocument();
    expect(
      await within(projectCard("proj-a")).findByText("2 copied · 1 setup"),
    ).toBeInTheDocument();
    expect(
      within(
        screen.getByRole("region", { name: "Projects overview" }),
      ).getByText("1 / 1 configured"),
    ).toBeInTheDocument();
    expect(within(panel).getByText("Saved")).toBeInTheDocument();
    expect(
      within(panel).queryByText("Unsaved changes"),
    ).not.toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "Save changes" }),
    ).toBeDisabled();
  });

  it("keeps unsaved changes and shows an alert when saving fails", async () => {
    const loadConfig = vi.fn(async () =>
      worktreeConfig({ setup_startup: "wait" }),
    );
    const saveConfig = vi.fn(async () => {
      throw new Error("disk full");
    });

    render(
      <ProjectsSettingsPanel
        projects={[project()]}
        onLoadWorktreeConfig={loadConfig}
        onSaveWorktreeConfig={saveConfig}
        editableByHost
      />,
    );

    await screen.findByText("Not configured");
    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-a"));
    const panel = screen.getByTestId("worktree-config-panel");
    fireEvent.click(
      within(panel).getByRole("button", {
        name: /Start the agent immediately/,
      }),
    );
    fireEvent.click(
      within(panel).getByRole("button", { name: "Save changes" }),
    );

    const alert = await within(panel).findByRole("alert");
    expect(alert).toHaveTextContent("disk full");
    expect(within(panel).getByText("Unsaved changes")).toBeInTheDocument();
    expect(
      within(panel).queryByText(/Saved \.braid\/config\.toml/),
    ).not.toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "Save changes" }),
    ).toBeEnabled();
  });

  it("shows Failed to load for a summary rejection and loads the editor on expand", async () => {
    let calls = 0;
    const loadConfig = vi.fn(
      async (_projectId: string): Promise<WorktreeConfigResponse> => {
        calls += 1;
        if (calls === 1) {
          throw new Error("summary down");
        }
        return worktreeConfig({ setup_startup: "immediate" });
      },
    );
    const saveConfig = vi.fn(async () => worktreeConfig());

    render(
      <ProjectsSettingsPanel
        projects={[project()]}
        onLoadWorktreeConfig={loadConfig}
        onSaveWorktreeConfig={saveConfig}
        editableByHost
      />,
    );

    const card = projectCard("proj-a");
    expect(await within(card).findByText("Failed to load")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-a"));
    expect(loadConfig).toHaveBeenCalledTimes(2);
    const panel = screen.getByTestId("worktree-config-panel");
    await waitFor(() =>
      expect(
        within(panel).getByRole("button", {
          name: /Start the agent immediately/,
        }),
      ).toHaveAttribute("aria-pressed", "true"),
    );
    expect(within(panel).queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows the editor load error alert and no editable groups when config loading fails", async () => {
    const loadConfig = vi.fn(
      async (_projectId: string): Promise<WorktreeConfigResponse> => {
        throw new Error("config unreadable");
      },
    );
    const saveConfig = vi.fn(async () => worktreeConfig());

    render(
      <ProjectsSettingsPanel
        projects={[project()]}
        onLoadWorktreeConfig={loadConfig}
        onSaveWorktreeConfig={saveConfig}
        editableByHost
      />,
    );

    await within(projectCard("proj-a")).findByText("Failed to load");
    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-a"));
    expect(loadConfig).toHaveBeenCalledTimes(2);
    const panel = screen.getByTestId("worktree-config-panel");
    const alert = await within(panel).findByRole("alert");
    expect(alert).toHaveTextContent("config unreadable");
    expect(
      within(panel).queryByRole("group", { name: "Startup order" }),
    ).not.toBeInTheDocument();
    expect(
      within(panel).queryByText("Files and directories"),
    ).not.toBeInTheDocument();
    expect(
      within(panel).queryByRole("button", { name: "Save changes" }),
    ).not.toBeInTheDocument();
    expect(within(panel).queryByText("Saved")).not.toBeInTheDocument();
  });

  it("renders loading, error, empty and stale-list states", () => {
    const loadingView = render(
      <ProjectsSettingsPanel projects={[]} editableByHost loading />,
    );
    const loadingText = screen.getByText("Loading projects…");
    expect(loadingText.closest("[aria-busy='true']")).not.toBeNull();
    loadingView.unmount();

    const errorView = render(
      <ProjectsSettingsPanel projects={[]} editableByHost error />,
    );
    const alert = screen.getByRole("alert");
    expect(
      within(alert).getByText("Could not load projects"),
    ).toBeInTheDocument();
    expect(
      within(alert).getByText(
        "Could not read the project list for this host. Check the host connection and try again.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("No projects registered on this host."),
    ).not.toBeInTheDocument();
    errorView.unmount();

    const emptyView = render(
      <ProjectsSettingsPanel projects={[]} editableByHost />,
    );
    const status = screen.getByRole("status");
    expect(
      within(status).getByText("No projects registered on this host."),
    ).toBeInTheDocument();
    expect(
      within(status).getByText(
        "Add a project from the main view first, then come back to configure auto worktree and cold start behavior.",
      ),
    ).toBeInTheDocument();
    emptyView.unmount();

    const staleView = render(
      <ProjectsSettingsPanel
        projects={[project()]}
        onLoadWorktreeConfig={vi.fn(async () => worktreeConfig())}
        onSaveWorktreeConfig={vi.fn(async () => worktreeConfig())}
        editableByHost
        error
      />,
    );
    expect(
      screen.queryByText("Could not load projects"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("region", { name: "Projects overview" }),
    ).toBeInTheDocument();
    expect(
      within(projectCard("proj-a")).getByText("Alpha"),
    ).toBeInTheDocument();
    staleView.unmount();
  });

  it("shows the read-only banner and disables saving on hosts without worktree bootstrap", async () => {
    const loadConfig = vi.fn(async () => worktreeConfig({ copy: ["a"] }));
    const saveConfig = vi.fn(async () => worktreeConfig());

    render(
      <ProjectsSettingsPanel
        projects={[project()]}
        onLoadWorktreeConfig={loadConfig}
        onSaveWorktreeConfig={saveConfig}
        editableByHost={false}
      />,
    );

    await screen.findByText("1 copied");
    fireEvent.click(screen.getByTestId("worktree-config-toggle-proj-a"));
    const panel = screen.getByTestId("worktree-config-panel");
    expect(
      within(panel).getByText(
        "Worktree settings are unavailable on this host version.",
      ),
    ).toBeInTheDocument();
    expect(
      within(panel).getByText("Read-only: changes cannot be saved."),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "Save changes" }),
    ).toBeDisabled();
    expect(
      within(panel).getByRole("button", { name: "Add copy" }),
    ).toBeDisabled();
    expect(within(panel).getByLabelText("Copy path")).toBeDisabled();
  });

  it("updates the overview enabled count after project rerender", () => {
    const view = render(
      <ProjectsSettingsPanel
        projects={[project(), project({ project_id: "proj-b", name: "Beta" })]}
        editableByHost={false}
      />,
    );
    expect(screen.getByText("0 / 2 enabled")).toBeInTheDocument();

    view.rerender(
      <ProjectsSettingsPanel
        projects={[
          project({ auto_worktree: true }),
          project({ project_id: "proj-b", name: "Beta", auto_worktree: true }),
        ]}
        editableByHost={false}
      />,
    );
    expect(screen.getByText("2 / 2 enabled")).toBeInTheDocument();
  });
});

describe("settings CLI and Skills panel", () => {
  it("shows the loading state, overview, enable confirmation, URL and disable flow", async () => {
    const loadStep = deferred<CliControlStatus>();
    const enableStep = deferred<CliControlStatus>();
    const disableStep = deferred<CliControlStatus>();
    const loadStatus = vi.fn(() => loadStep.promise);
    const setEnabled = vi.fn((enabled: boolean) =>
      enabled ? enableStep.promise : disableStep.promise,
    );
    const installSkill = vi.fn(async () => installedCliStatus());

    render(
      <CliControlSettingsPanel
        loadStatus={loadStatus}
        setEnabled={setEnabled}
        installSkill={installSkill}
      />,
    );

    const loadingText = screen.getByText("Loading CLI settings…");
    expect(loadingText.closest("[aria-busy='true']")).not.toBeNull();
    await act(async () => {
      loadStep.resolve(cliStatus());
      await loadStep.promise;
    });

    const root = await screen.findByTestId("cli-control-settings");
    expect(within(root).getByText("Local CLI control")).toBeInTheDocument();
    expect(within(root).getByText("Not enabled")).toBeInTheDocument();
    expect(
      within(root).getByText("Off by default, enable when needed."),
    ).toBeInTheDocument();
    expect(
      within(root).getAllByText("Braid skill").length,
    ).toBeGreaterThanOrEqual(2);
    expect(within(root).getAllByText("1 / 3 up to date")).toHaveLength(2);
    expect(
      within(root).getByText("1 update available · 1 not installed"),
    ).toBeInTheDocument();
    expect(
      within(root).getByText("/Users/dev/.claude/skills/braid/SKILL.md"),
    ).toBeInTheDocument();
    expect(
      within(root).getByText("/Users/dev/.codex/skills/braid/SKILL.md"),
    ).toBeInTheDocument();
    expect(
      within(root).getByText(
        "/Users/dev/.config/opencode/skills/braid/SKILL.md",
      ),
    ).toBeInTheDocument();
    expect(within(root).getByText("Installed")).toBeInTheDocument();
    expect(within(root).getByText("Update available")).toBeInTheDocument();
    expect(within(root).getByText("Not installed")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "Enable local CLI control" }),
    );
    expect(setEnabled).not.toHaveBeenCalled();
    expect(
      screen.getByText("Confirm enabling local CLI control?"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "Only processes running as the same OS user on this machine can use the local control file. They can read projects, threads and diffs, create threads/worktrees and send messages, but cannot approve tool permissions or read unpaired peer credentials.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByTestId("cli-control-enable")).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.queryByText("Confirm enabling local CLI control?"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("cli-control-enable")).toBeEnabled();

    fireEvent.click(
      screen.getByRole("button", { name: "Enable local CLI control" }),
    );
    fireEvent.click(screen.getByTestId("cli-control-confirm"));
    expect(setEnabled).toHaveBeenCalledWith(true);
    expect(
      within(screen.getByTestId("cli-control-confirm")).getByText("Enabling…"),
    ).toBeInTheDocument();
    await act(async () => {
      enableStep.resolve(
        cliStatus({ enabled: true, url: "http://127.0.0.1:9123/cli" }),
      );
      await enableStep.promise;
    });

    expect(
      await screen.findByText("Local CLI control enabled."),
    ).toBeInTheDocument();
    const url = "http://127.0.0.1:9123/cli";
    expect(screen.getByText(url)).toBeInTheDocument();
    expect(screen.getAllByText("Enabled").length).toBeGreaterThan(0);
    expect(
      screen.queryByText("Confirm enabling local CLI control?"),
    ).not.toBeInTheDocument();
    expect(
      within(sectionForHeading("CLI control channel")).getByRole("status"),
    ).toHaveTextContent("Local CLI control enabled.");

    fireEvent.click(
      screen.getByRole("button", { name: "Disable CLI control" }),
    );
    expect(setEnabled).toHaveBeenCalledWith(false);
    expect(screen.getByText("Disabling…")).toBeInTheDocument();
    await act(async () => {
      disableStep.resolve(cliStatus({ enabled: false, url: null }));
      await disableStep.promise;
    });

    expect(
      await screen.findByText("Local CLI control disabled."),
    ).toBeInTheDocument();
    expect(screen.queryByText(url)).not.toBeInTheDocument();
    expect(
      within(sectionForHeading("CLI control channel")).getByRole("status"),
    ).toHaveTextContent("Local CLI control disabled.");
    expect(screen.getByText("Not enabled")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Enable local CLI control" }),
    ).toBeInTheDocument();
  });

  it("keeps the enable confirmation and shows a scoped control error on rejection", async () => {
    const loadStatus = vi.fn(async () => cliStatus());
    const setEnabled = vi.fn(async () => {
      throw new Error("permission denied");
    });

    render(
      <CliControlSettingsPanel
        loadStatus={loadStatus}
        setEnabled={setEnabled}
      />,
    );

    await screen.findByTestId("cli-control-settings");
    fireEvent.click(
      screen.getByRole("button", { name: "Enable local CLI control" }),
    );
    fireEvent.click(screen.getByTestId("cli-control-confirm"));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("permission denied");
    expect(
      screen.getByText("Confirm enabling local CLI control?"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("cli-control-enable")).toBeDisabled();
    expect(
      within(sectionForHeading("CLI control channel")).getByRole("alert"),
    ).toHaveTextContent("permission denied");
    expect(
      within(sectionForHeading("Braid skill")).queryByRole("alert"),
    ).not.toBeInTheDocument();
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(
      screen.queryByText("Local CLI control enabled."),
    ).not.toBeInTheDocument();
  });

  it("installs and refreshes skill targets with overview counts and scoped success feedback", async () => {
    const loadStatus = vi.fn(async () => cliStatus());
    const installStep = deferred<CliControlStatus>();
    const installSkill = vi.fn(() => installStep.promise);

    render(
      <CliControlSettingsPanel
        loadStatus={loadStatus}
        setEnabled={vi.fn(async () => cliStatus())}
        installSkill={installSkill}
      />,
    );

    await screen.findByTestId("cli-control-settings");
    fireEvent.click(screen.getByTestId("braid-skill-install"));
    expect(installSkill).toHaveBeenCalledTimes(1);
    expect(
      within(screen.getByTestId("braid-skill-install")).getByText(
        "Installing…",
      ),
    ).toBeInTheDocument();
    await act(async () => {
      installStep.resolve(installedCliStatus());
      await installStep.promise;
    });

    expect(
      await screen.findByText(
        "Braid skill installed or refreshed: 3 targets are up to date.",
      ),
    ).toBeInTheDocument();
    expect(screen.getAllByText("3 / 3 up to date")).toHaveLength(2);
    expect(
      screen.getByText("All installed and up to date."),
    ).toBeInTheDocument();
    expect(screen.getAllByText("Installed")).toHaveLength(3);
    expect(screen.queryByText("Update available")).not.toBeInTheDocument();
    expect(screen.queryByText("Not installed")).not.toBeInTheDocument();
    expect(
      within(sectionForHeading("Braid skill")).getByRole("status"),
    ).toHaveTextContent(
      "Braid skill installed or refreshed: 3 targets are up to date.",
    );
    expect(
      within(sectionForHeading("CLI control channel")).queryByRole("status"),
    ).not.toBeInTheDocument();
  });

  it("shows a scoped skill error only when installing the skill fails", async () => {
    const loadStatus = vi.fn(async () => cliStatus());
    const installSkill = vi.fn(async () => {
      throw new Error("skill install failed");
    });

    render(
      <CliControlSettingsPanel
        loadStatus={loadStatus}
        installSkill={installSkill}
      />,
    );

    await screen.findByTestId("cli-control-settings");
    fireEvent.click(screen.getByTestId("braid-skill-install"));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("skill install failed");
    expect(
      within(sectionForHeading("Braid skill")).getByRole("alert"),
    ).toHaveTextContent("skill install failed");
    expect(
      within(sectionForHeading("CLI control channel")).queryByRole("alert"),
    ).not.toBeInTheDocument();
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.getAllByText("1 / 3 up to date")).toHaveLength(2);
  });

  it("shows the load-error state when CLI status cannot be read", async () => {
    const loadStatus = vi.fn(async () => {
      throw new Error("offline");
    });

    render(<CliControlSettingsPanel loadStatus={loadStatus} />);

    const alert = await screen.findByRole("alert");
    expect(
      within(alert).getByRole("heading", {
        level: 3,
        name: "Could not read CLI settings.",
      }),
    ).toBeInTheDocument();
    expect(
      within(alert).getByText(
        "The local CLI control status and Braid skill installation could not be read. Check the host connection and try again.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("cli-control-settings"),
    ).not.toBeInTheDocument();
  });

  it("shows the host-version unavailable state when the host does not support CLI settings", async () => {
    const loadStatus = vi.fn(async () => ({
      available: false,
      enabled: false,
      skill_targets: [],
    }));

    render(<CliControlSettingsPanel loadStatus={loadStatus} />);

    const status = await screen.findByRole("status");
    expect(
      within(status).getByRole("heading", {
        level: 3,
        name: "CLI and Skills settings unavailable",
      }),
    ).toBeInTheDocument();
    expect(
      within(status).getByText(
        "CLI control settings are unavailable on this host version.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows an empty target row and disables install when no CLI targets exist", async () => {
    const loadStatus = vi.fn(async () => cliStatus({ skill_targets: [] }));

    render(
      <CliControlSettingsPanel
        loadStatus={loadStatus}
        installSkill={vi.fn(async () => cliStatus())}
      />,
    );

    const root = await screen.findByTestId("cli-control-settings");
    expect(within(root).getAllByText("No targets")).toHaveLength(2);
    expect(
      within(root).getAllByText("No installable CLI targets detected."),
    ).toHaveLength(2);
    expect(screen.getByTestId("braid-skill-install")).toBeDisabled();
    const rows = within(root).getAllByRole("listitem");
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveTextContent("No installable CLI targets detected.");
    expect(within(root).getByText("Not enabled")).toBeInTheDocument();
  });
});

describe("settings panels in Chinese", () => {
  it("translates Projects overview, card controls and editor labels", async () => {
    const loadConfig = vi.fn(async () =>
      worktreeConfig({
        copy: ["a", "b"],
        shared_directories: ["c"],
        setup_actions: [actionSummary("setup-1", "pnpm")],
        archive_actions: [actionSummary("archive-1", "git")],
      }),
    );
    const saveConfig = vi.fn(async () => worktreeConfig());

    render(
      <I18nProvider language="zh">
        <ProjectsSettingsPanel
          projects={[
            project(),
            project({
              project_id: "proj-b",
              name: "Beta",
              root_path: "/work/beta",
              auto_worktree: true,
            }),
          ]}
          onLoadWorktreeConfig={loadConfig}
          onSaveWorktreeConfig={saveConfig}
          editableByHost
        />
      </I18nProvider>,
    );

    const overview = screen.getByRole("region", { name: "项目列表" });
    expect(within(overview).getByText("项目")).toBeInTheDocument();
    expect(within(overview).getByText("此主机已注册")).toBeInTheDocument();
    expect(within(overview).getByText("1 / 2 已开启")).toBeInTheDocument();
    expect(
      await within(overview).findByText("2 / 2 已配置"),
    ).toBeInTheDocument();
    expect(
      within(overview).getByText("启动顺序、路径与操作。"),
    ).toBeInTheDocument();

    const card = projectCard("proj-a");
    expect(
      await within(card).findByText("2 复制 · 1 共享 · 1 Setup · 1 Archive"),
    ).toBeInTheDocument();
    expect(within(card).getByText("已配置")).toBeInTheDocument();
    expect(within(card).getByText("Worktree 冷启动")).toBeInTheDocument();
    expect(
      within(card).queryByRole("button", { name: "Configure" }),
    ).not.toBeInTheDocument();

    fireEvent.click(within(card).getByRole("button", { name: "配置" }));
    const panel = screen.getByTestId("worktree-config-panel");
    expect(
      within(card).getByRole("button", { name: "收起" }),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("heading", {
        level: 4,
        name: "Worktree 冷启动",
      }),
    ).toBeInTheDocument();
    expect(within(panel).getByText("已保存")).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "保存更改" }),
    ).toBeDisabled();
    expect(
      within(panel).getByRole("heading", { level: 5, name: "启动顺序" }),
    ).toBeInTheDocument();
    expect(within(panel).getByText("文件与目录同步")).toBeInTheDocument();
    expect(within(panel).getByText("复制 gitignored 文件")).toBeInTheDocument();
    expect(within(panel).getByText("共享目录")).toBeInTheDocument();
    expect(
      within(panel).getByRole("heading", { level: 5, name: /Setup 操作/ }),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("heading", { level: 5, name: /Archive 操作/ }),
    ).toBeInTheDocument();
    expect(within(panel).getAllByText("操作 ID")).toHaveLength(2);
    expect(within(panel).getAllByText("已受信任")).toHaveLength(2);
    expect(screen.queryByText("Worktree cold start")).not.toBeInTheDocument();
    expect(
      screen.queryByText(
        "Copy ignored files or share directories with new worktrees.",
      ),
    ).not.toBeInTheDocument();
  });

  it("translates CLI overview, controls, confirmation and target statuses", async () => {
    const loadStatus = vi.fn(async () => cliStatus());

    render(
      <I18nProvider language="zh">
        <CliControlSettingsPanel
          loadStatus={loadStatus}
          setEnabled={vi.fn(async (enabled: boolean) => cliStatus({ enabled }))}
          installSkill={vi.fn(async () => cliStatus())}
        />
      </I18nProvider>,
    );

    const root = await screen.findByTestId("cli-control-settings");
    expect(within(root).getByText("本地 CLI 控制")).toBeInTheDocument();
    expect(within(root).getByText("未开启")).toBeInTheDocument();
    expect(
      within(root).getByText("默认关闭，需要时再开启。"),
    ).toBeInTheDocument();
    expect(within(root).getByText("本地 CLI 控制通道")).toBeInTheDocument();
    expect(within(root).getByText("默认关闭")).toBeInTheDocument();
    expect(within(root).getAllByText("1 / 3 已是最新")).toHaveLength(2);
    expect(
      within(root).getByText("1 个可更新 · 1 个未安装"),
    ).toBeInTheDocument();
    expect(within(root).getByText("已安装")).toBeInTheDocument();
    expect(within(root).getByText("有可用更新")).toBeInTheDocument();
    expect(within(root).getByText("未安装")).toBeInTheDocument();
    expect(
      within(root).getAllByText("Braid skill").length,
    ).toBeGreaterThanOrEqual(2);
    expect(
      screen.getByRole("button", { name: "安装 / 刷新 skill" }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "启用本地 CLI 控制" }));
    expect(screen.getByText("确认在本机开放 CLI 控制？")).toBeInTheDocument();
    expect(
      screen.getByText(
        "仅以同一 OS 用户身份在本机运行的进程可以使用本地控制文件。它们可以读取项目、会话和差异，创建会话/worktree 并发送消息，但无法批准工具权限，也无法读取未配对的对端凭据。",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "确认启用" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(
      screen.queryByText("确认在本机开放 CLI 控制？"),
    ).not.toBeInTheDocument();

    for (const raw of [
      "Local CLI control",
      "Not enabled",
      "Off by default",
      "CLI control channel",
      "Enable local CLI control",
      "Install / refresh skill",
    ]) {
      expect(screen.queryByText(raw)).not.toBeInTheDocument();
    }
  });
});
