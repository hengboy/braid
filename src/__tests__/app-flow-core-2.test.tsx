import type { Project } from "@braid/protocol-ts";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import {
  approval,
  approvalCard,
  asRecord,
  cascadeDescriptor,
  chooseLabelledOption,
  choosePermissions,
  clickActionEntry,
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  hostDescriptor,
  hotSnapshot,
  openThread,
  persistedTurn,
  pickProjectRow,
  project,
  renderApp,
  seedThread,
  startNoProjectDraft,
  thread,
  turn,
  useFolderView,
  workspaceFixture,
} from "./support/app-flow-harness";

describe("Braid workbench app flow — part 2", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("Add project dialog stays closed until activated even with no projects", async () => {
    const user = userEvent.setup();
    const withProject = createFakeClient();
    withProject.store.setHostDescriptor(withProject.hostId, hostDescriptor());
    withProject.http.listProjects.mockResolvedValue([project()]);
    withProject.http.listThreads.mockResolvedValue([thread()]);

    const mounted = renderApp(withProject);

    expect(
      await screen.findByRole("button", { name: "Auth refactor" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(
      within(sidebar).getByRole("button", { name: /add project/i }),
    );
    expect(await screen.findByRole("dialog")).toBeInTheDocument();

    mounted.unmount();

    const empty = createFakeClient();
    empty.store.setHostDescriptor(empty.hostId, hostDescriptor());
    renderApp(empty);
    const emptySidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    await user.click(
      within(emptySidebar).getByRole("button", { name: /add project/i }),
    );
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  it("composer model list groups by agent tool and keeps the submit payload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = cascadeDescriptor();
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);

    const modelTrigger = screen.getByRole("button", { name: "Models" });
    expect(
      within(modelTrigger).getByRole("img", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(modelTrigger).toHaveTextContent("codex model");
    await user.click(modelTrigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    const models = screen.getByRole("listbox", { name: "Models" });
    // The Claude Code agent is a column-1 option, not a heading in a flat list.
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    expect(
      within(models).getByRole("option", { name: "Sonnet" }),
    ).toBeInTheDocument();
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));
    expect(
      within(modelTrigger).getByRole("img", { name: "Claude" }),
    ).toBeInTheDocument();
    expect(modelTrigger).toHaveTextContent("Sonnet");
    expect(modelTrigger).not.toHaveTextContent("Claude Code");
    // A model click loads that model's efforts and keeps the picker open.
    const openedEfforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    for (const label of ["Minimal", "High"]) {
      expect(
        within(openedEfforts).getByRole("option", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      within(openedEfforts).queryByRole("option", { name: "Default" }),
    ).not.toBeInTheDocument();
    // The provider's own default is annotated on its level, not a separate row.
    expect(
      within(
        within(openedEfforts).getByRole("option", { name: "Minimal" }),
      ).getByText("Default"),
    ).toBeInTheDocument();
    expect(
      within(openedEfforts).queryByRole("option", { name: "Medium" }),
    ).not.toBeInTheDocument();

    expect(modelTrigger).toHaveTextContent("Minimal");
    expect(document.getElementById("composer-reasoning")).toBeNull();

    // Choosing an effort closes the picker.
    await user.click(
      within(openedEfforts).getByRole("option", { name: "High" }),
    );
    expect(modelTrigger).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    const permissionsTrigger = screen.getByRole("button", {
      name: "Local Permissions",
    });
    expect(permissionsTrigger).toHaveTextContent("Supervised");
    await choosePermissions(user, "Full Access");
    expect(permissionsTrigger).toHaveTextContent("Full Access");
    expect(screen.queryByText("Local Permissions")).not.toBeInTheDocument();
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();
    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "explain the change",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        provider: "claude",
        model: "claude-model-1",
        reasoning_effort: "high",
        interaction_mode: "normal",
        permission_mode: "full_access",
      }),
    );
  });

  it("Agents column shows a brand mark per provider and a generic mark for ACP agents", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client);

    renderApp(client);
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });

    const logoOf = (optionName: string): Element => {
      const option = within(agents).getByRole("option", { name: optionName });
      const mark = option.querySelector("[data-agent-logo]");
      expect(
        mark,
        `${optionName} must expose a decorative brand mark`,
      ).not.toBeNull();
      return mark!;
    };

    const codex = logoOf("Codex");
    expect(codex).toHaveAttribute("data-agent-logo", "codex");
    expect(codex).toHaveAttribute("aria-hidden", "true");
    expect(logoOf("Claude")).toHaveAttribute("data-agent-logo", "claude");
    expect(logoOf("OpenCode")).toHaveAttribute("data-agent-logo", "opencode");
    const acp = logoOf("My ACP Agent");
    expect(acp).toHaveAttribute("data-agent-logo", "generic");
    expect(acp).toHaveAttribute("aria-hidden", "true");
  });

  it("Favorites row centres its star in the same leading slot as an agent brand mark", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client);

    renderApp(client);
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });

    const favorites = within(agents).getByRole("option", { name: /Favorites/ });
    const star = favorites.querySelector("svg");
    const slot = star?.parentElement;
    const mark = within(agents)
      .getByRole("option", { name: "Codex" })
      .querySelector("[data-agent-logo]");
    // The star sits in a box the size of a brand mark, so the icon column stays
    // centred instead of pulling the Favorites label to the left.
    expect(slot).not.toBeNull();
    expect(slot?.classList.contains("size-5")).toBe(true);
    expect(slot?.classList.contains("items-center")).toBe(true);
    expect(slot?.classList.contains("justify-center")).toBe(true);
    expect(mark?.classList.contains("size-5")).toBe(true);
  });

  it("composer trigger shows a labeled brand mark with the model name and follows provider changes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    codex.display_name = "Codex";
    codex.models = [
      {
        model_id: "codex-model-1",
        display_name: "GPT-6-Luna",
        reasoning_efforts: ["medium"],
        default_reasoning_effort: "medium",
      },
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);
    const trigger = document.getElementById("composer-model") as HTMLElement;

    expect(
      within(trigger).getByRole("img", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(trigger).toHaveTextContent("GPT-6-Luna");
    expect(trigger).not.toHaveTextContent("Codex");

    await user.click(trigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    expect(
      within(trigger).getByRole("img", { name: "Claude" }),
    ).toBeInTheDocument();
    expect(trigger).toHaveTextContent("Sonnet");
    expect(trigger).not.toHaveTextContent("GPT-6-Luna");
    expect(trigger).not.toHaveTextContent("Claude Code");
  });

  it("model cascade keeps its three regions mounted and steady across agent switches", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const longLabel =
      "Claude Sonnet 4.5 extended thinking with a very long display name for cascade";
    const descriptor = cascadeDescriptor();
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!claude) {
      throw new Error("fixture claude provider missing");
    }
    claude.models = [
      {
        model_id: "claude-model-long",
        display_name: longLabel,
        reasoning_efforts: ["minimal", "high"],
        default_reasoning_effort: "minimal",
      },
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);

    renderApp(client);

    const modelTrigger = screen.getByRole("button", { name: "Models" });
    await user.click(modelTrigger);

    const agents = await screen.findByRole("listbox", { name: "Agents" });
    const models = screen.getByRole("listbox", { name: "Models" });
    const panel = agents.parentElement?.parentElement as HTMLElement;
    expect(panel).toBeTruthy();

    const effortPresent = () =>
      Boolean(
        within(panel).queryByRole("listbox", { name: "Thinking effort" }) ??
          within(panel).queryByRole("group", { name: "Thinking effort" }) ??
          within(panel).queryByText("Thinking effort"),
      );
    const heightDeclaration = () => {
      const inline = panel.style.height || "";
      const fixedClass =
        [...panel.classList].find((token) => /^h-(\d+|\[)/.test(token)) ?? "";
      return `${inline}|${fixedClass}`;
    };

    expect(
      effortPresent(),
      "Thinking effort region must be mounted when the picker opens with no model hovered",
    ).toBe(true);
    const heightAtOpen = heightDeclaration();

    await user.hover(
      within(agents).getByRole("option", { name: /Claude Code/ }),
    );
    expect(
      within(models).queryByRole("option", { name: longLabel }),
      "hovering an agent row must not swap the model rows",
    ).not.toBeInTheDocument();

    await user.click(within(agents).getByRole("option", { name: /Favorites/ }));
    expect(
      effortPresent(),
      "all three regions must stay mounted after switching to Favorites",
    ).toBe(true);
    expect(heightDeclaration()).toBe(heightAtOpen);

    await user.click(
      within(agents).getByRole("option", { name: /Claude Code/ }),
    );
    expect(
      effortPresent(),
      "all three regions must stay mounted after switching to another agent",
    ).toBe(true);
    expect(heightDeclaration()).toBe(heightAtOpen);

    const longRow = within(models).getByRole("option", { name: longLabel });
    expect(longRow).toHaveTextContent(longLabel);
    const exposesFullLabel = [
      longRow,
      ...Array.from(longRow.querySelectorAll("*")),
    ].some((element) => element.getAttribute("title") === longLabel);
    expect(
      exposesFullLabel,
      "the long model row must expose its complete label through a title attribute",
    ).toBe(true);

    await user.click(longRow);
    expect(modelTrigger).toHaveTextContent(longLabel);
  });

  it("workspace top bar shows the breadcrumb and actions without provider context", async () => {
    const client = createFakeClient();
    const longTitle =
      "Refactor every shared module and keep the rollback path intact";
    const renderWithTitle = (title: string) => {
      const seeded = createFakeClient();
      seeded.store.setHostDescriptor(seeded.hostId, hostDescriptor());
      seeded.http.listProjects.mockResolvedValue([project()]);
      seeded.http.listThreads.mockResolvedValue([
        thread({ title, status: "idle" }),
      ]);
      seeded.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
      return renderApp(seeded);
    };

    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Auth refactor", status: "idle" }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    const mounted = renderApp(client);
    await openThread("Auth refactor");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const breadcrumbProject = within(workspace).getAllByText("braid")[0]!;
    const breadcrumbTitle = within(workspace).getByText("Auth refactor");
    expect(
      breadcrumbProject.compareDocumentPosition(breadcrumbTitle) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      within(workspace).queryByText("codex-model-1"),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).getByTestId("session-context-changes-open"),
    ).toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: /rename/i }),
    ).toBeInTheDocument();
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    const sidebarHeader = sidebar.querySelector("header") as HTMLElement;
    expect(
      within(sidebarHeader).queryByText("Local Host"),
    ).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Ready")).not.toBeInTheDocument();
    expect(
      within(sidebar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();

    mounted.unmount();
    renderWithTitle(longTitle);
    await openThread(longTitle);
    const longWorkspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(
      within(longWorkspace).getByTestId("session-context-changes-open"),
    ).toBeInTheDocument();
    expect(
      within(longWorkspace).getByRole("button", { name: /rename/i }),
    ).toBeInTheDocument();
  });

  it("empty workspace offers the brand greeting and a new thread action", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);

    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    expect(
      within(workspace).getByText(/what should we build today/i),
    ).toBeInTheDocument();
    const brand =
      within(workspace).queryByLabelText("Braid") ??
      within(workspace).queryByRole("img", { name: "Braid" }) ??
      within(workspace).queryByText("Braid");
    expect(brand).not.toBeNull();
    await clickProjectNewThread(user, "braid");
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(
      await within(workspace).findByText("What should we build in braid?"),
    ).toBeInTheDocument();
    expect(
      within(workspace).getByText(
        "Describe the task below and the agent will work in this project.",
      ),
    ).toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: /^choose project$/i }),
    ).toBeNull();
  });

  it("timeline separates user assistant and tool activity in one turn", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Hierarchy" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-hierarchy",
            user_message: { text: "please refactor", attachments: [] },
            assistant_message: "refactor done",
            tool_calls: [
              {
                tool_call_id: "tool-hierarchy",
                name: "shell",
                status: "completed",
                output_preview: "ran a command",
                blob_sha256: null,
              },
            ],
            checkpoint_id: null,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread({ title: "Hierarchy" })]);

    renderApp(client);
    await openThread("Hierarchy");
    expect(await screen.findByText("please refactor")).toBeInTheDocument();
    const turnRoot = document.querySelector('[data-turn-id="turn-hierarchy"]');
    expect(turnRoot).not.toBeNull();
    const root = turnRoot as HTMLElement;
    expect(root.querySelectorAll('[data-message-author="user"]')).toHaveLength(
      1,
    );
    const assistant = root.querySelectorAll(
      '[data-message-author="assistant"]',
    );
    expect(assistant).toHaveLength(1);
    expect(assistant[0]).toHaveTextContent("refactor done");
    expect(
      within(assistant[0] as HTMLElement).queryByText("please refactor"),
    ).not.toBeInTheDocument();
    // Tool evidence is collapsed behind a work-log summary by default; expand
    // it before asserting the individual tool preview is visible.
    const summary = within(root).getByRole("button", {
      name: /work log|work summary|tool activity|tool calls|tools|activities/i,
    });
    await user.click(summary);
    expect(within(root).getByText("ran a command")).toBeInTheDocument();
    expect(
      within(root).queryByRole("button", {
        name: /restore conversation to this turn/i,
      }),
    ).toBeNull();
  });

  it("composer project switch keeps each thread in its own project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const projectB: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alpha = thread({
      thread_id: "thread-alpha",
      project_id: "proj-1",
      title: "Alpha thread",
    });
    const beta = thread({
      thread_id: "thread-beta",
      project_id: "proj-2",
      title: "Beta thread",
    });
    client.http.listProjects.mockResolvedValue([project(), projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();

    const projectContext = (): string => {
      const control =
        screen.queryByRole("combobox", { name: /^project$/i }) ??
        screen.queryByRole("button", { name: /^project$/i }) ??
        screen.queryByLabelText(/^project$/i);
      if (!control) throw new Error("composer Project control is missing");
      return control instanceof HTMLSelectElement
        ? (control.selectedOptions[0]?.textContent ?? "")
        : (control.textContent ?? "");
    };

    // The project control belongs to the home draft composer (AC-007).
    await startNoProjectDraft(user);
    await chooseLabelledOption(user, /^project$/i, /other/i);
    expect(await within(sidebar).findByText("Beta thread")).toBeInTheDocument();
    expect(within(sidebar).getByText("Alpha thread")).toBeInTheDocument();
    expect(projectContext()).toContain("other");

    await chooseLabelledOption(user, /^project$/i, /braid/i);
    expect(
      await within(sidebar).findByText("Alpha thread"),
    ).toBeInTheDocument();
    expect(within(sidebar).getByText("Beta thread")).toBeInTheDocument();
    expect(projectContext()).toContain("braid");

    const commands = client.submit.mock.calls.map(
      ([command]) => asRecord(command) ?? {},
    );
    expect(
      commands.filter(
        (command) =>
          command.method === "thread_rename" ||
          command.method === "thread_create",
      ),
    ).toHaveLength(0);
    expect(
      commands.some(
        (command) =>
          typeof command.project_id === "string" && "thread_id" in command,
      ),
    ).toBe(false);
    const stored = client.store.getState().hosts[client.hostId];
    expect(
      stored?.threads.find((item) => item.thread_id === "thread-alpha")
        ?.project_id,
    ).toBe("proj-1");
    expect(
      stored?.threads.find((item) => item.thread_id === "thread-beta")
        ?.project_id,
    ).toBe("proj-2");
  });

  it("AC-006: thread detail hides the composer top context bar for existing and zero-turn threads", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    const existing = thread({
      thread_id: "thread-existing",
      title: "Existing work",
      updated_at: 2,
    });
    const fresh = thread({
      thread_id: "thread-fresh",
      title: "Fresh thread",
      updated_at: 3,
    });
    client.http.listThreads.mockResolvedValue([existing, fresh]);
    client.http.listTurns.mockImplementation(async (threadId: string) =>
      threadId === "thread-existing"
        ? [
            {
              ...turn(),
              turn_id: "turn-existing",
              thread_id: "thread-existing",
              status: "completed",
            },
          ]
        : [],
    );

    seedThread(client, existing, {
      turns: [
        persistedTurn({
          thread_id: "thread-existing",
          turn_id: "turn-existing",
        }),
      ],
    });
    // Zero turns but an active hot snapshot still makes the thread underway.
    seedThread(client, fresh, { hot: hotSnapshot({ turn_id: "turn-fresh" }) });

    renderApp(client);

    await openThread("Existing work");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(within(workspace).getByText("Existing work")).toBeInTheDocument(),
    );
    const composer = screen
      .getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      )
      .closest("form") as HTMLElement;
    expect(within(composer).queryByLabelText("Host")).not.toBeInTheDocument();
    expect(within(composer).queryByText("Local Host")).not.toBeInTheDocument();
    expect(
      within(composer).queryByLabelText("Project"),
    ).not.toBeInTheDocument();
    expect(within(composer).queryByLabelText("Branch")).not.toBeInTheDocument();

    await openThread("Fresh thread");
    await waitFor(() =>
      expect(
        within(
          screen.getByRole("region", { name: /thread workspace/i }),
        ).getByText("Fresh thread"),
      ).toBeInTheDocument(),
    );
    const freshComposer = screen
      .getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      )
      .closest("form") as HTMLElement;
    expect(
      within(freshComposer).queryByLabelText("Host"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByText("Local Host"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByLabelText("Project"),
    ).not.toBeInTheDocument();
    expect(
      within(freshComposer).queryByLabelText("Branch"),
    ).not.toBeInTheDocument();
  });

  it("AC-007: home draft composer keeps Host/Project/Branch controls functional", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);

    renderApp(client);

    expect(
      await screen.findByText("Hey, what should we build today?"),
    ).toBeInTheDocument();
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    // Browser mode keeps the Host slot a non-interactive status display, but
    // the active name and readiness dot remain visible next to the other controls.
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByTestId("host-readiness-dot"),
    ).toBeInTheDocument();
    expect(within(workspace).getByLabelText("Project")).toBeInTheDocument();
    // Branch is offered once the draft targets a registered project.
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    expect(within(workspace).getByLabelText("Branch")).toBeInTheDocument();
    await waitFor(() =>
      expect(
        within(workspace).getByText("What should we build in braid?"),
      ).toBeInTheDocument(),
    );
    expect(
      within(workspace).getByText(
        "Describe the task below and the agent will work in this project.",
      ),
    ).toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: /^choose project$/i }),
    ).toBeNull();

    const projectTrigger = await screen.findByLabelText("Project");
    await user.click(projectTrigger);
    const listbox = await screen.findByRole("listbox", { name: "Projects" });
    expect(
      within(listbox).getByRole("option", { name: /^No Project$/i }),
    ).toBeInTheDocument();
    expect(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    const branch = screen.getByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    const branchPicker = await screen.findByRole("dialog", {
      name: "Branch picker",
    });
    expect(
      within(branchPicker).getByRole("listbox", { name: "Branches" }),
    ).toBeInTheDocument();
    await user.click(
      within(branchPicker).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    );
    const draft = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(draft, "start in a worktree");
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

  it("branch action starts a new thread from home draft without mutating the current workspace", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ branch_name: "braid/review" }),
    ]);

    renderApp(client);
    await startNoProjectDraft(user);
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    const picker = await screen.findByRole("dialog", {
      name: "Branch picker",
    });
    await user.click(
      within(picker).getByRole("option", { name: /feature\/auth/i }),
    );
    await user.click(await screen.findByLabelText("Branch"));
    const reopened = await screen.findByRole("dialog", {
      name: "Branch picker",
    });
    await user.click(
      within(reopened).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    );
    const draft = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(draft, "start from a feature branch");
    await user.click(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    );

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({
        workspace_mode: "worktree",
        worktree_base_branch: "feature/auth",
      }),
    );
    expect(
      client.submit.mock.calls
        .map(([command]) => String(asRecord(command)?.method ?? ""))
        .filter((method) => method.startsWith("workspace_")),
    ).toHaveLength(0);
  });

  it("keeps the draft visible while an isolated worktree thread is created", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const existing = seedThread(
      client,
      {
        thread_id: "thread-old",
        title: "Old session",
        updated_at: 10,
      },
      {
        turns: [
          persistedTurn({
            thread_id: "thread-old",
            user_message: {
              text: "OLD SESSION MARKER",
              attachments: [],
            },
          }),
        ],
      },
    );
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([existing]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ kind: "main", branch_name: "main" }),
    ]);

    const originalSubmit = client.submit.getMockImplementation();
    expect(originalSubmit).toBeTruthy();
    let releaseCreate: () => void = () => {};
    const createGate = new Promise<void>((resolve) => {
      releaseCreate = resolve;
    });
    client.submit.mockImplementation(async (command) => {
      if (asRecord(command)?.method === "thread_create") {
        await createGate;
      }
      return originalSubmit?.(command);
    });

    renderApp(client);
    await user.click(await screen.findByRole("button", { name: "New Thread" }));
    await pickProjectRow(user, "braid");
    await waitFor(() =>
      expect(
        screen.getByText("What should we build in braid?"),
      ).toBeInTheDocument(),
    );

    const branch = await screen.findByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    const picker = await screen.findByRole("dialog", {
      name: "Branch picker",
    });
    await user.click(
      within(picker).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    );
    const draft = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(draft, "still drafting");
    await user.click(
      screen.getByRole("button", { name: "Start in New Worktree" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );

    // The create command is still pending, so the draft keeps the pane. The
    // project's newest conversation must not take over the timeline.
    expect(
      screen.getByText("What should we build in braid?"),
    ).toBeInTheDocument();
    expect(screen.queryByText("OLD SESSION MARKER")).toBeNull();

    releaseCreate();
    await waitFor(() =>
      expect(
        screen.getByRole("heading", { name: "Auth refactor" }),
      ).toBeInTheDocument(),
    );
    expect(screen.queryByText("OLD SESSION MARKER")).toBeNull();
  });

  it("switches an unstarted conversation to an isolated worktree in place", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-draft", title: "New Thread" }),
    ]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ kind: "main", branch_name: "main" }),
    ]);

    renderApp(client);
    await clickProjectNewThread(user, "braid");
    // The host keeps the `New Thread` placeholder until a real title arrives, so
    // the project action resumes this empty conversation instead of adding one.
    const branch = await screen.findByLabelText("Branch");
    branch.focus();
    await user.keyboard("{Enter}");
    await clickActionEntry(user, /start new thread in isolated worktree/i);

    await waitFor(() =>
      expect(dispatched(client, "thread_isolate")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_isolate")[0]).toEqual(
      expect.objectContaining({ thread_id: "thread-draft" }),
    );
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("populated thread header keeps the project name left-aligned and omits removed context sections", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const populated = thread({ thread_id: "thread-1", title: "Busy" });
    seedThread(client, populated, { turns: [persistedTurn()] });
    client.http.listThreads.mockResolvedValue([populated]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "worktree",
        branch_name: "braid/isolated",
        worktree_path: "/worktrees/braid/braid-isolated-abcd1234",
      }),
    ]);

    renderApp(client);
    await openThread("Busy");

    expect(screen.queryByTestId("thread-branch")).toBeNull();
    expect(screen.queryByTestId("thread-worktree")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Fork conversation" }),
    ).toBeNull();
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    const projectName = within(workspace).getByText("braid");
    expect(projectName.className.split(/\s+/)).not.toContain("hidden");
    const heading = within(workspace).getByRole("heading", { name: "Busy" });
    expect(
      projectName.compareDocumentPosition(heading) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // The top bar carries no decoration and the context panel no longer
    // renders the removed branch, workspace-kind or push sections.
    const panel = screen.getByTestId("session-context-panel");
    expect(within(panel).queryByTestId("session-context-workspace")).toBeNull();
    expect(within(panel).queryByTestId("session-context-branch")).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-base-branch"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-workspace-kind"),
    ).toBeNull();
    expect(within(panel).queryByTestId("session-context-push")).toBeNull();
    expect(within(panel).queryByTestId("session-context-worktree")).toBeNull();
  });

  it("draft branch control names the target project's current main branch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({
        kind: "main",
        branch_name: "feature/current",
        worktree_path: "/work/braid",
      }),
    ]);

    renderApp(client);
    await startNoProjectDraft(user);
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const branch = await screen.findByLabelText("Branch");
    await waitFor(() => expect(branch).toHaveTextContent("feature/current"));
    await user.click(branch);
    const branchPicker = await screen.findByRole("dialog", {
      name: "Branch picker",
    });
    expect(
      within(branchPicker).getByRole("listbox", { name: "Branches" }),
    ).toBeInTheDocument();
    expect(
      within(branchPicker).getByRole("menuitemcheckbox", {
        name: /start in a new isolated worktree/i,
      }),
    ).toHaveAttribute("aria-checked", "false");
  });

  it("running_turn_queues_enter_and_ctrl_enter_follow_ups", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(
      client,
      { status: "working" },
      { turns: [turn()] },
    );
    client.http.listThreads.mockResolvedValue([seeded]);

    renderApp(client);
    await openThread("Auth refactor");

    // The send control is the stop control while the turn runs.
    expect(await screen.findByRole("button", { name: "Stop" })).toBeVisible();
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "first follow up");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );

    await user.type(composer, "second follow up");
    fireEvent.keyDown(composer, { key: "Enter", ctrlKey: true });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        dispatch_mode: "queue_after_active",
        delivery_intent: "explicit",
      }),
    );
  });

  it("approval_card_resolves_once", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      { approvals: [approval()] },
    );
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);

    await openThread("Auth refactor");
    expect(await screen.findByText("rm -rf /tmp/demo")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({ outcome: "approved" }),
      }),
    );
    await waitFor(() => expect(document.body.textContent).toMatch(/approved/i));
  });

  it("AC-018 tool approval shows full evidence and round-trips a denial", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [
          approval({
            request: {
              tool_name: "shell",
              command: "rm -rf /tmp/demo\nmkdir -p /tmp/archive",
              payload: {
                reason: "The agent needs to rebuild the scratch workspace",
                argv: ["rm", "-rf", "/tmp/demo"],
              },
            },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const card = await waitFor(() => approvalCard());
    // The reader must see the whole request before deciding: the tool, every
    // command line, the payload reason and the pending status.
    expect(card.textContent).toContain("shell");
    expect(card.textContent).toContain("rm -rf /tmp/demo");
    expect(card.textContent).toContain("mkdir -p /tmp/archive");
    expect(card.textContent).toContain(
      "The agent needs to rebuild the scratch workspace",
    );
    expect(card.textContent).toMatch(/pending/i);

    await user.click(within(card).getByRole("button", { name: /deny/i }));
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({ outcome: "denied" }),
      }),
    );
    await waitFor(() => expect(document.body.textContent).toMatch(/denied/i));
  });

  it("AC-018 rejected approval RPC keeps the card pending with an error", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.failMethod = "approval_respond";
    client.failMessage = "Approval channel unavailable";
    seedThread(
      client,
      { status: "waiting_approval" },
      { approvals: [approval()] },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const card = await waitFor(() => approvalCard());
    await user.click(within(card).getByRole("button", { name: /deny/i }));
    await screen.findByText("Approval channel unavailable");

    // A rejected decision must keep the request actionable and must never show
    // a resolved or successful state as if the host had accepted it.
    const stillPending = await waitFor(() => approvalCard());
    expect(stillPending.textContent).toMatch(/pending/i);
    expect(
      within(stillPending).getByRole("button", { name: /deny/i }),
    ).toBeEnabled();
    expect(document.body.textContent).not.toMatch(/\bapproved\b/i);
    expect(document.body.textContent).not.toMatch(/\bsuccess/i);
  });
});
