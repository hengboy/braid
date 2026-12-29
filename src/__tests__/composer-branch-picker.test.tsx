import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FakeClient } from "./support/app-flow-harness";
import {
  chooseLabelledOption,
  createFakeClient,
  dispatched,
  hostDescriptor,
  openThread,
  project,
  renderApp,
  seedThread,
  thread,
  workspaceFixture,
} from "./support/app-flow-harness";

type User = ReturnType<typeof userEvent.setup>;

const branchesFixture = {
  is_repository: true,
  default_branch: "main",
  branches: [
    {
      name: "feature/older",
      is_default: false,
      last_used_at: 200,
      last_used_source: "reflog",
    },
    {
      name: "main",
      is_default: true,
      last_used_at: 100,
      last_used_source: "reflog",
    },
    {
      name: "feature/new",
      is_default: false,
      last_used_at: 300,
      last_used_source: "reflog",
    },
    {
      name: "ancient",
      is_default: false,
      last_used_at: null,
      last_used_source: null,
    },
  ],
};

async function renderDraft(
  user: User,
  options: {
    branches?: typeof branchesFixture;
    autoWorktree?: boolean;
  } = {},
): Promise<FakeClient> {
  const client = createFakeClient();
  client.store.setHostDescriptor(client.hostId, hostDescriptor());
  client.http.listProjects.mockResolvedValue([
    { ...project(), ...(options.autoWorktree ? { auto_worktree: true } : {}) },
  ]);
  client.http.listThreads.mockResolvedValue([]);
  client.http.listWorkspaces.mockResolvedValue([
    workspaceFixture({ kind: "main", branch_name: "main" }),
  ]);
  if (options.branches) {
    client.http.getProjectBranches.mockResolvedValue(options.branches);
  }
  renderApp(client);
  await screen.findByText("Hey, what should we build today?");
  await chooseLabelledOption(user, /^project$/i, /braid/i);
  await screen.findByText("What should we build in braid?");
  return client;
}

async function openPicker(user: User): Promise<HTMLElement> {
  await user.click(await screen.findByLabelText("Branch"));
  return screen.findByRole("dialog", { name: "Branch picker" });
}

function branchOptions(): HTMLElement[] {
  return within(screen.getByRole("listbox", { name: "Branches" })).getAllByRole(
    "option",
  );
}

async function startWorktree(user: User, branch: string): Promise<HTMLElement> {
  const picker = await openPicker(user);
  await user.click(
    within(picker).getByRole("option", { name: new RegExp(branch, "i") }),
  );
  const reopened = await openPicker(user);
  await user.click(
    within(reopened).getByRole("menuitemcheckbox", {
      name: /start in a new isolated worktree/i,
    }),
  );
  return screen.getByRole("button", { name: "Start in New Worktree" });
}

describe("draft branch picker", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("lists the default branch first and the rest by last use", async () => {
    const user = userEvent.setup();
    await renderDraft(user, { branches: branchesFixture });

    await openPicker(user);
    const options = branchOptions();
    expect(options).toHaveLength(4);
    expect(options[0]).toHaveTextContent("main");
    expect(options[0]).toHaveTextContent("default");
    expect(options[1]).toHaveTextContent("feature/new");
    expect(options[2]).toHaveTextContent("feature/older");
    expect(options[3]).toHaveTextContent("ancient");
    // No recorded use leaves the age off the row.
    expect(options[3]).not.toHaveTextContent(/\bago\b/);

    // The name filter narrows the same ordered list.
    await user.type(
      screen.getByRole("searchbox", { name: "Search branches" }),
      "feature",
    );
    expect(branchOptions().map((option) => option.textContent)).toHaveLength(2);
  });

  it("sends the first message into a worktree forked from the picked branch", async () => {
    const user = userEvent.setup();
    const client = await renderDraft(user, { branches: branchesFixture });

    await startWorktree(user, "feature/new");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "start from the feature branch");
    await user.click(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    );

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({
        workspace_mode: "worktree",
        worktree_base_branch: "feature/new",
      }),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        message: expect.objectContaining({
          text: "start from the feature branch",
        }),
      }),
    );
  });

  it("selects and submits the real default branch when the declared default names no local branch", async () => {
    const user = userEvent.setup();
    const client = await renderDraft(user, {
      branches: {
        is_repository: true,
        default_branch: "main",
        branches: [
          {
            name: "develop",
            is_default: true,
            last_used_at: 200,
            last_used_source: "reflog",
          },
          {
            name: "ai-workflow/example",
            is_default: false,
            last_used_at: 100,
            last_used_source: "reflog",
          },
        ],
      },
    });

    const picker = await openPicker(user);
    await waitFor(() =>
      expect(
        within(picker).getByRole("option", { name: /develop/i }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    expect(within(picker).queryByRole("option", { name: /main/i })).toBeNull();
    await user.click(
      within(picker).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    );
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "use the develop branch");
    await user.click(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    );

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({
        workspace_mode: "worktree",
        worktree_base_branch: "develop",
      }),
    );
  });

  it("falls back to a real branch when the declared default is absent and none is marked", async () => {
    const user = userEvent.setup();
    await renderDraft(user, {
      branches: {
        is_repository: true,
        default_branch: "main",
        branches: [
          {
            name: "develop",
            is_default: false,
            last_used_at: 100,
            last_used_source: "reflog",
          },
        ],
      },
    });

    const picker = await openPicker(user);
    await waitFor(() =>
      expect(
        within(picker).getByRole("option", { name: /develop/i }),
      ).toHaveAttribute("aria-selected", "true"),
    );
  });

  it("resets the draft base to the new project's real branch when switching projects", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([
      project(),
      {
        ...project(),
        project_id: "proj-develop",
        name: "develop-only",
        root_path: "/work/develop-only",
        default_branch: "main",
      },
    ]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ kind: "main", branch_name: "main" }),
    ]);
    client.http.getProjectBranches.mockImplementation(
      async (projectId: string) =>
        projectId === "proj-develop"
          ? {
              is_repository: true,
              default_branch: "main",
              branches: [
                {
                  name: "develop",
                  is_default: true,
                  last_used_at: 200,
                  last_used_source: "reflog",
                },
                {
                  name: "ai-workflow/example",
                  is_default: false,
                  last_used_at: 100,
                  last_used_source: "reflog",
                },
              ],
            }
          : branchesFixture,
    );
    renderApp(client);
    await screen.findByText("Hey, what should we build today?");
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    await screen.findByText("What should we build in braid?");

    const primaryPicker = await openPicker(user);
    await waitFor(() =>
      expect(
        within(primaryPicker).getByRole("option", { name: /main/i }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    await user.click(screen.getByLabelText("Branch"));

    await chooseLabelledOption(user, /^project$/i, /develop-only/i);
    await screen.findByText("What should we build in develop-only?");
    const picker = await openPicker(user);
    await waitFor(() =>
      expect(
        within(picker).getByRole("option", { name: /develop/i }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    await user.click(
      within(picker).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    );
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "switch project branch");
    await user.click(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    );

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({
        workspace_mode: "worktree",
        worktree_base_branch: "develop",
      }),
    );
  });

  it("keeps the plain auto path when the worktree box stays unchecked", async () => {
    const user = userEvent.setup();
    const client = await renderDraft(user, { branches: branchesFixture });

    const picker = await openPicker(user);
    await user.click(
      within(picker).getByRole("option", { name: /feature\/new/i }),
    );
    // A picked base without the worktree box only seeds nothing; the muted
    // line says the conversation still starts in the main workspace.
    expect(screen.getByTestId("draft-branch-hint")).toHaveTextContent(
      "feature/new",
    );
    expect(screen.getByRole("button", { name: "Send" })).toBeInTheDocument();

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "plain draft");
    fireEvent.keyDown(composer, { key: "Enter" });

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    const create = dispatched(client, "thread_create")[0];
    expect(create).toEqual(expect.objectContaining({ workspace_mode: "auto" }));
    expect(create).not.toHaveProperty("worktree_base_branch");
  });

  it("checks the worktree box by default for an Auto worktree project", async () => {
    const user = userEvent.setup();
    const client = await renderDraft(user, {
      branches: branchesFixture,
      autoWorktree: true,
    });

    const picker = await openPicker(user);
    const checkbox = within(picker).getByRole("menuitemcheckbox", {
      name: /start in a new isolated worktree/i,
    });
    await waitFor(() =>
      expect(checkbox).toHaveAttribute("aria-checked", "true"),
    );
    expect(screen.getByTestId("draft-worktree-tag")).toBeInTheDocument();
    await user.click(screen.getByLabelText("Branch"));
    expect(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    ).toBeInTheDocument();

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "start in the project worktree");
    await user.click(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({
        workspace_mode: "worktree",
        worktree_base_branch: "main",
      }),
    );
  });

  it("lets a draft opt out to the main checkout and resets the default next time", async () => {
    const user = userEvent.setup();
    const client = await renderDraft(user, {
      branches: branchesFixture,
      autoWorktree: true,
    });

    const picker = await openPicker(user);
    const checkbox = within(picker).getByRole("menuitemcheckbox", {
      name: /start in a new isolated worktree/i,
    });
    await waitFor(() =>
      expect(checkbox).toHaveAttribute("aria-checked", "true"),
    );
    await user.click(checkbox);
    expect(screen.getByRole("button", { name: "Send" })).toBeInTheDocument();

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "keep this one in main");
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    const create = dispatched(client, "thread_create")[0];
    expect(create).toEqual(expect.objectContaining({ workspace_mode: "main" }));
    expect(create).not.toHaveProperty("worktree_base_branch");

    await screen.findByRole("button", { name: "Auth refactor" });
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: "New thread in braid" }),
    );
    await screen.findByText("What should we build in braid?");
    const nextPicker = await openPicker(user);
    expect(
      within(nextPicker).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("marks the checked button without adding a composer chip", async () => {
    const user = userEvent.setup();
    await renderDraft(user, { branches: branchesFixture });

    await startWorktree(user, "feature/older");

    const branchButton = screen.getByRole("button", { name: "Branch" });
    expect(branchButton).toHaveTextContent("new worktree");
    expect(screen.queryByTestId("draft-branch-hint")).toBeNull();
    expect(screen.queryByText(/only the base/i)).toBeNull();
    expect(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    ).toBeInTheDocument();
  });

  it("disables the worktree box on a non-Git project with its reason", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: false,
    });
    renderApp(client);
    await screen.findByText("Hey, what should we build today?");
    await chooseLabelledOption(user, /^project$/i, /braid/i);

    const picker = await openPicker(user);
    const checkbox = within(picker).getByRole("menuitemcheckbox", {
      name: /isolated worktree/i,
    });
    await waitFor(() =>
      expect(checkbox).toHaveAttribute("aria-disabled", "true"),
    );
    expect(checkbox).toHaveTextContent(/requires git/i);
  });

  it("disables the worktree box when the branch read failed and offers a retry", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    client.http.getProjectBranches.mockRejectedValue(new Error("offline"));
    renderApp(client);
    await screen.findByText("Hey, what should we build today?");
    await chooseLabelledOption(user, /^project$/i, /braid/i);

    const picker = await openPicker(user);
    const checkbox = within(picker).getByRole("menuitemcheckbox", {
      name: /isolated worktree/i,
    });
    await waitFor(() =>
      expect(checkbox).toHaveAttribute("aria-disabled", "true"),
    );
    expect(checkbox).toHaveTextContent(/branch list unavailable/i);
    expect(
      within(picker).getByRole("button", { name: "Retry" }),
    ).toBeInTheDocument();
  });

  it("disables the worktree box while the branch list is still loading", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    client.http.getProjectBranches.mockImplementation(
      () => new Promise(() => {}),
    );
    renderApp(client);
    await screen.findByText("Hey, what should we build today?");
    await chooseLabelledOption(user, /^project$/i, /braid/i);

    const picker = await openPicker(user);
    const checkbox = within(picker).getByRole("menuitemcheckbox", {
      name: /isolated worktree/i,
    });
    await waitFor(() =>
      expect(checkbox).toHaveAttribute("aria-disabled", "true"),
    );
    expect(checkbox).toHaveTextContent(/loading…/i);
  });

  it("disables the worktree box when the project has no branches yet", async () => {
    const user = userEvent.setup();
    await renderDraft(user, {
      branches: { is_repository: true, default_branch: "main", branches: [] },
    });

    const picker = await openPicker(user);
    const checkbox = within(picker).getByRole("menuitemcheckbox", {
      name: /isolated worktree/i,
    });
    await waitFor(() =>
      expect(checkbox).toHaveAttribute("aria-disabled", "true"),
    );
    expect(checkbox).toHaveTextContent(/no branches yet/i);
  });

  it("opens the same draft branch picker from the sidebar project-row New thread icon", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const existing = seedThread(
      client,
      thread({ thread_id: "thread-existing", title: "Auth refactor" }),
    );
    client.http.listThreads.mockResolvedValue([existing]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ kind: "main", branch_name: "main" }),
    ]);
    client.http.getProjectBranches.mockResolvedValue(branchesFixture);
    renderApp(client);
    await screen.findByText("Auth refactor");

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: "New thread in braid" }),
    );

    // The project-row icon lands on the same threadless draft as the top New
    // Thread picker instead of creating or resuming a bound thread.
    await screen.findByText("What should we build in braid?");
    expect(dispatched(client, "thread_create")).toHaveLength(0);
    const picker = await openPicker(user);
    expect(branchOptions().map((option) => option.textContent)).toEqual([
      expect.stringContaining("main"),
      expect.stringContaining("feature/new"),
      expect.stringContaining("feature/older"),
      expect.stringContaining("ancient"),
    ]);
    expect(
      within(picker).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    ).toBeInTheDocument();
  });

  it("keeps the bound-thread branch menu unchanged", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const fresh = seedThread(client, thread({ title: "Fresh thread" }));
    client.http.listThreads.mockResolvedValue([fresh]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    renderApp(client);

    await openThread("Fresh thread");
    await user.click(await screen.findByLabelText("Branch"));
    const menu = await screen.findByRole("menu", { name: "Branch actions" });
    expect(
      within(menu).getByRole("menuitemradio", { name: /current branch/i }),
    ).toBeInTheDocument();
    expect(
      within(menu).getByRole("menuitem", {
        name: "Start new thread in project default",
      }),
    ).toBeInTheDocument();
    expect(
      within(menu).getByRole("menuitem", {
        name: "Start new thread in isolated worktree",
      }),
    ).toBeInTheDocument();
    expect(
      within(menu).getByRole("menuitem", {
        name: "Start new thread in main checkout",
      }),
    ).toBeInTheDocument();
  });
});
