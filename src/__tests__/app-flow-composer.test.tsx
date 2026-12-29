import type { HostDescriptor, Project, Thread } from "@braid/protocol-ts";
import {
  act,
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { writeThreadDraft } from "../features/thread/composer-drafts";
import type {
  AnyRecord,
  FakeClient,
  SubmitImplementation,
} from "./support/app-flow-harness";
import {
  asRecord,
  cascadeDescriptor,
  chooseLabelledOption,
  choosePermissions,
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  effortDescriptor,
  hostDescriptor,
  noProjectProject,
  openThread,
  persistedTurn,
  platformHarness,
  project,
  providerSummary,
  renderApp,
  seedThread,
  startNoProjectDraft,
  thread,
  useFolderView,
  workspaceFixture,
} from "./support/app-flow-harness";

describe("composer model cascade", () => {
  type User = ReturnType<typeof userEvent.setup>;

  let restoreMatchMedia: (() => void) | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    restoreMatchMedia?.();
    restoreMatchMedia = null;
  });

  function renderCascade(
    options: {
      descriptor?: HostDescriptor;
      threadOverrides?: Partial<Thread>;
      favorites?: AnyRecord[];
    } = {},
  ): FakeClient {
    if (options.favorites) {
      const raw = localStorage.getItem("braid.preferences");
      const parsed = raw ? (JSON.parse(raw) as AnyRecord) : {};
      localStorage.setItem(
        "braid.preferences",
        JSON.stringify({ ...parsed, favoriteModels: options.favorites }),
      );
    }
    const client = createFakeClient();
    client.store.setHostDescriptor(
      client.hostId,
      options.descriptor ?? cascadeDescriptor(),
    );
    seedThread(client, options.threadOverrides);
    renderApp(client);
    return client;
  }

  function modelTrigger(): HTMLElement {
    return screen.getByRole("button", { name: "Models" });
  }

  function permissionsTrigger(): HTMLElement {
    return screen.getByRole("button", { name: "Local Permissions" });
  }

  async function openModels(user: User): Promise<{
    agents: HTMLElement;
    models: HTMLElement;
  }> {
    await user.click(modelTrigger());
    return {
      agents: await screen.findByRole("listbox", { name: "Agents" }),
      models: screen.getByRole("listbox", { name: "Models" }),
    };
  }

  function favoritesOption(agents: HTMLElement): HTMLElement {
    return within(agents).getByRole("option", { name: /favorites/i });
  }

  function readFavorites(): AnyRecord[] {
    const raw = localStorage.getItem("braid.preferences");
    const parsed = raw ? (JSON.parse(raw) as AnyRecord) : {};
    return Array.isArray(parsed.favoriteModels)
      ? (parsed.favoriteModels as AnyRecord[])
      : [];
  }

  function optionTitles(models: HTMLElement): (string | null)[] {
    return within(models)
      .getAllByRole("option")
      .map((option) => option.getAttribute("title"));
  }

  function sortLabelsFixture() {
    const model = (id: string, label: string) => ({
      model_id: id,
      display_name: label,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    });
    return [
      model("zulu", "Zulu"),
      model("alpha", "alpha"),
      model("beta10", "Beta 10"),
      model("beta2", "Beta 2"),
    ];
  }

  it("shows one compact model trigger with the active effort and popover titles only while open", async () => {
    const user = userEvent.setup();
    renderCascade();

    const model = document.getElementById("composer-model");
    expect(model?.tagName).toBe("BUTTON");
    expect(model).toHaveAttribute("aria-label", "Models");
    expect(model).toHaveAttribute("title", "Models");
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(model).toHaveTextContent("codex model");
    expect(model).toHaveTextContent("Medium");
    expect(permissionsTrigger().textContent?.replace(/\s+/g, " ").trim()).toBe(
      "Supervised",
    );

    for (const title of [
      "Agents",
      "Models",
      "Favorite Models",
      "Thinking effort",
      "Permissions",
    ]) {
      expect(screen.queryByText(title)).not.toBeInTheDocument();
    }

    await user.click(modelTrigger());
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(screen.getByRole("listbox", { name: "Models" })).toBeInTheDocument();
    expect(screen.getByText("Thinking effort")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    await user.click(permissionsTrigger());
    expect(screen.getByText("Local Permissions")).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await choosePermissions(user, "Full Access");
    expect(permissionsTrigger()).toHaveTextContent("Full Access");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);
  });

  it("searches the active group by label, id or provider, picks the first result on Enter, and resets on a group switch", async () => {
    const user = userEvent.setup();
    renderCascade({
      favorites: [
        { providerId: "codex", modelId: "codex-model-1" },
        { providerId: "claude", modelId: "claude-model-1" },
      ],
    });
    const { agents } = await openModels(user);
    const search = screen.getByRole("searchbox", { name: "Search models…" });
    expect(document.activeElement).toBe(search);

    await user.click(favoritesOption(agents));
    expect(search).toHaveValue("");
    expect(document.activeElement).toBe(search);
    const models = screen.getByRole("listbox", { name: "Models" });
    expect(optionTitles(models)).toEqual(["codex model", "Sonnet"]);

    // Provider name matches a favorite row from another agent.
    await user.type(search, "Claude Code");
    expect(optionTitles(models)).toEqual(["Sonnet"]);

    // Model id matches as well.
    await user.clear(search);
    await user.type(search, "codex-model-1");
    expect(optionTitles(models)).toEqual(["codex model"]);

    // Enter selects the first visible result; a model with efforts keeps the
    // picker open and applies its default effort.
    await user.keyboard("{Enter}");
    expect(modelTrigger()).toHaveTextContent("codex model");
    expect(modelTrigger()).toHaveTextContent("Medium");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();

    // Switching groups clears the query and returns focus to the search field.
    await user.type(search, "no-such-model");
    expect(within(models).queryAllByRole("option")).toHaveLength(0);
    expect(screen.getByText(/No models match/)).toBeInTheDocument();
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    expect(search).toHaveValue("");
    expect(document.activeElement).toBe(search);
    expect(optionTitles(models)).toEqual(["Sonnet"]);
  });

  it("shows the empty-favorites hint when no favorite is available", async () => {
    const user = userEvent.setup();
    renderCascade();
    const { agents } = await openModels(user);
    await user.click(favoritesOption(agents));

    const models = screen.getByRole("listbox", { name: "Models" });
    expect(within(models).queryAllByRole("option")).toHaveLength(0);
    expect(
      screen.getByText(
        "No favorite models yet. Click the star next to any model to pin it here.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("stars and unstars a model without selecting it or closing the picker", async () => {
    const user = userEvent.setup();
    renderCascade();
    await openModels(user);
    const trigger = modelTrigger();
    expect(trigger).toHaveTextContent("codex model");

    expect(
      screen.getByRole("button", { name: "Favorite Codex codex model" }),
    ).toHaveAttribute("aria-pressed", "false");
    await user.click(
      screen.getByRole("button", { name: "Favorite Codex codex model" }),
    );
    expect(
      screen.getByRole("button", { name: "Unfavorite Codex codex model" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(trigger).toHaveTextContent("codex model");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(readFavorites()).toEqual([
      { providerId: "codex", modelId: "codex-model-1" },
    ]);

    await user.click(
      screen.getByRole("button", { name: "Unfavorite Codex codex model" }),
    );
    expect(
      screen.getByRole("button", { name: "Favorite Codex codex model" }),
    ).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(readFavorites()).toEqual([]);
  });

  it("lists a favorite with its provider label in the Favorites group", async () => {
    const user = userEvent.setup();
    renderCascade({
      favorites: [{ providerId: "codex", modelId: "codex-model-1" }],
    });
    const { agents } = await openModels(user);
    await user.click(favoritesOption(agents));

    const models = screen.getByRole("listbox", { name: "Models" });
    const row = within(models)
      .getByText("codex model")
      .closest('[role="option"]') as HTMLElement | null;
    expect(row).not.toBeNull();
    expect(row).toHaveTextContent("Codex");
    expect(
      within(models).getByRole("button", {
        name: "Unfavorite Codex codex model",
      }),
    ).toBeInTheDocument();
  });

  it("keeps a favorite from an absent provider when another favorite is toggled off", async () => {
    const user = userEvent.setup();
    const ghost = { providerId: "ghost-provider", modelId: "ghost-model" };
    renderCascade({
      favorites: [ghost, { providerId: "codex", modelId: "codex-model-1" }],
    });
    const { agents } = await openModels(user);
    await user.click(favoritesOption(agents));

    expect(screen.queryByText("ghost-model")).not.toBeInTheDocument();
    const models = screen.getByRole("listbox", { name: "Models" });
    expect(within(models).getByText("codex model")).toBeInTheDocument();

    await user.click(within(agents).getByRole("option", { name: "Codex" }));
    await user.click(
      screen.getByRole("button", { name: "Unfavorite Codex codex model" }),
    );
    expect(readFavorites()).toEqual([ghost]);
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("opens on the active agent and switches models without closing the picker", async () => {
    const user = userEvent.setup();
    renderCascade();
    const { agents } = await openModels(user);

    expect(
      within(agents).getByRole("option", { name: "Codex" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(favoritesOption(agents)).not.toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      within(screen.getByRole("listbox", { name: "Models" })).getByRole(
        "option",
        { name: "codex model" },
      ),
    ).toBeInTheDocument();

    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    expect(
      within(screen.getByRole("listbox", { name: "Models" })).getByRole(
        "option",
        { name: "Sonnet" },
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("compares the selection by provider and model", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!codex || !claude) {
      throw new Error("fixture providers missing");
    }
    codex.models = [
      {
        model_id: "shared-model",
        display_name: "Shared Alpha",
        reasoning_efforts: ["low"],
        default_reasoning_effort: "low",
      },
    ];
    claude.models = [
      {
        model_id: "shared-model",
        display_name: "Shared Beta",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    renderCascade({
      descriptor,
      threadOverrides: { model: "shared-model", reasoning_effort: "low" },
    });

    const first = await openModels(user);
    expect(
      within(first.models).getByRole("option", { name: "Shared Alpha" }),
    ).toHaveAttribute("aria-selected", "true");
    await user.click(
      within(first.models).getByRole("option", { name: "Shared Alpha" }),
    );
    expect(modelTrigger()).toHaveTextContent("Shared Alpha");

    // The model click kept the picker open; switch agent in place.
    const second = {
      agents: screen.getByRole("listbox", { name: "Agents" }),
    };
    await user.click(
      within(second.agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    expect(
      within(models).getByRole("option", { name: "Shared Beta" }),
    ).toHaveAttribute("aria-selected", "false");
    await user.click(
      within(models).getByRole("option", { name: "Shared Beta" }),
    );
    expect(modelTrigger()).toHaveTextContent("Shared Beta");
  });

  it("applies a model's default reasoning effort when selecting it", async () => {
    const user = userEvent.setup();
    const client = renderCascade({
      favorites: [{ providerId: "codex", modelId: "codex-model-1" }],
    });
    const storedThread = () =>
      client.store
        .getState()
        .hosts[client.hostId]?.threads.find(
          (candidate) => candidate.thread_id === "thread-1",
        );
    const before = storedThread();
    const beforeFavorites = readFavorites();

    const _first = await openModels(user);
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
    expect(storedThread()).toEqual(before);
    expect(readFavorites()).toEqual(beforeFavorites);

    const second = await openModels(user);
    expect(storedThread()).toEqual(before);
    expect(readFavorites()).toEqual(beforeFavorites);
    await user.click(
      within(second.agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    expect(modelTrigger()).toHaveTextContent("Sonnet");
    expect(modelTrigger()).toHaveTextContent("Minimal");
    // Selecting a model with efforts keeps the picker open for the next choice.
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(readFavorites()).toEqual(beforeFavorites);
    expect(storedThread()).toEqual(before);

    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "use this model");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")[0]).toEqual(
        expect.objectContaining({
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "minimal",
        }),
      ),
    );
  });

  it("ac006_opening_the_picker_refreshes_the_catalog_for_the_issuing_host", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const refreshed = JSON.parse(JSON.stringify(descriptor)) as HostDescriptor;
    const codex = refreshed.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.models.push({
      model_id: "codex-model-2",
      display_name: "Fresh model",
      reasoning_efforts: ["high"],
      default_reasoning_effort: "high",
    });

    const client = renderCascade({ descriptor });
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      if (asRecord(command)?.method === "provider_refresh") {
        return { providers: refreshed.available_providers };
      }
      return original?.(command);
    });

    const { models } = await openModels(user);
    expect(dispatched(client, "provider_refresh")).toHaveLength(1);
    expect(
      await within(models).findByRole("option", { name: "Fresh model" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(
        client.store
          .getState()
          .hosts[client.hostId]?.descriptor?.available_providers.some(
            (provider) =>
              provider.models.some(
                (model) => model.model_id === "codex-model-2",
              ),
          ),
      ).toBe(true),
    );
  });

  it("ac006_a_rejected_refresh_keeps_the_catalog_and_the_picker_usable", async () => {
    const user = userEvent.setup();
    const client = renderCascade();
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      if (asRecord(command)?.method === "provider_refresh") {
        throw new Error("method not found");
      }
      return original?.(command);
    });

    const { models } = await openModels(user);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    expect(
      within(models).getByRole("option", { name: "codex model" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();

    await user.click(
      within(models).getByRole("option", { name: "codex model" }),
    );
    expect(modelTrigger()).toHaveTextContent("codex model");
    // A model WITH efforts stays open and shows that model's effort column.
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(
      screen.getByRole("listbox", { name: "Thinking effort" }),
    ).toBeInTheDocument();
  });

  it("updates an open picker in place from a deferred provider refresh and keeps the selected agent", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const client = renderCascade({
      descriptor,
      favorites: [{ providerId: "opencode", modelId: "opencode-model-42" }],
    });
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    let resolveRefresh: ((value: unknown) => void) | null = null;
    const refreshed = JSON.parse(JSON.stringify(descriptor)) as HostDescriptor;
    const opencode = refreshed.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) {
      throw new Error("fixture opencode provider missing");
    }
    opencode.catalog_is_authoritative = true;
    opencode.models = Array.from({ length: 95 }, (_, index) => ({
      model_id: `opencode-model-${index + 1}`,
      display_name: `OpenCode Model ${index + 1}`,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    }));
    client.submit.mockImplementation((command: unknown) => {
      if (asRecord(command)?.method === "provider_refresh") {
        return new Promise((resolve) => {
          resolveRefresh = resolve;
        });
      }
      return original?.(command) ?? Promise.resolve({});
    });

    const { agents } = await openModels(user);
    expect(dispatched(client, "provider_refresh")).toHaveLength(1);
    await user.click(within(agents).getByRole("option", { name: "OpenCode" }));
    expect(
      within(screen.getByRole("listbox", { name: "Agents" })).getByRole(
        "option",
        { name: "OpenCode" },
      ),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(
        favoritesOption(screen.getByRole("listbox", { name: "Agents" })),
      ).getByText("0"),
    ).toBeInTheDocument();

    await act(async () => {
      resolveRefresh?.({ providers: refreshed.available_providers });
      await Promise.resolve();
    });

    await waitFor(() =>
      expect(
        within(screen.getByRole("listbox", { name: "Models" }))
          .getAllByRole("option")
          .map((option) => option.getAttribute("title")),
      ).toHaveLength(95),
    );
    const openPickerAgents = screen.getByRole("listbox", { name: "Agents" });
    expect(
      within(openPickerAgents).getByRole("option", { name: "OpenCode" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(favoritesOption(openPickerAgents)).getByText("1"),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("listbox", { name: "Models" })).getByText(
        "OpenCode Model 95",
      ),
    ).toBeInTheDocument();
  });

  it("renders a background providers_updated push while the picker is open without resetting the selected agent", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const client = renderCascade({
      descriptor,
      favorites: [{ providerId: "opencode", modelId: "opencode-model-42" }],
    });
    const { agents } = await openModels(user);
    await user.click(within(agents).getByRole("option", { name: "OpenCode" }));

    const refreshed = JSON.parse(JSON.stringify(descriptor)) as HostDescriptor;
    const opencode = refreshed.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) {
      throw new Error("fixture opencode provider missing");
    }
    opencode.catalog_is_authoritative = true;
    opencode.models = Array.from({ length: 95 }, (_, index) => ({
      model_id: `opencode-model-${index + 1}`,
      display_name: `OpenCode Model ${index + 1}`,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    }));
    act(() => {
      client.store.applyEvent(client.hostId, {
        seq: 0,
        stream_id: `host:${client.hostId}`,
        event: {
          type: "providers_updated",
          providers: refreshed.available_providers,
        },
      });
    });

    await waitFor(() =>
      expect(
        within(screen.getByRole("listbox", { name: "Models" }))
          .getAllByRole("option")
          .map((option) => option.getAttribute("title")),
      ).toHaveLength(95),
    );
    const openPickerAgents = screen.getByRole("listbox", { name: "Agents" });
    expect(
      within(openPickerAgents).getByRole("option", { name: "OpenCode" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(favoritesOption(openPickerAgents)).getByText("1"),
    ).toBeInTheDocument();
  });

  it("a stale mount refresh cannot replace a newer authoritative catalog push", async () => {
    const client = createFakeClient();
    const makePlaceholder = (): HostDescriptor => {
      const descriptor = cascadeDescriptor();
      const opencode = descriptor.available_providers.find(
        (provider) => provider.provider_id === "opencode",
      );
      if (!opencode) {
        throw new Error("fixture opencode provider missing");
      }
      opencode.catalog_is_authoritative = false;
      opencode.models = [
        {
          model_id: "opencode/default",
          display_name: "OpenCode default",
          reasoning_efforts: ["low", "medium", "high"],
          default_reasoning_effort: "medium",
        },
      ];
      return descriptor;
    };
    client.store.setHostDescriptor(client.hostId, makePlaceholder());
    seedThread(client);
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    let resolveRefresh: ((value: unknown) => void) | null = null;
    client.submit.mockImplementation((command: unknown) => {
      if (asRecord(command)?.method === "provider_refresh") {
        return new Promise((resolve) => {
          resolveRefresh = resolve;
        });
      }
      return original?.(command) ?? Promise.resolve({});
    });
    renderApp(client);

    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    const repaired = makePlaceholder();
    const repairedOpencode = repaired.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!repairedOpencode) {
      throw new Error("fixture opencode provider missing");
    }
    repairedOpencode.catalog_is_authoritative = true;
    repairedOpencode.models = Array.from({ length: 95 }, (_, index) => ({
      model_id: `opencode-model-${index + 1}`,
      display_name: `OpenCode Model ${index + 1}`,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    }));
    act(() => {
      client.store.applyEvent(client.hostId, {
        seq: 0,
        stream_id: `host:${client.hostId}`,
        event: {
          type: "providers_updated",
          providers: repaired.available_providers,
        },
      });
    });

    await act(async () => {
      resolveRefresh?.({
        providers: makePlaceholder().available_providers,
      });
      await Promise.resolve();
    });
    await waitFor(() => {
      const opencode = client.store
        .getState()
        .hosts[client.hostId]?.descriptor?.available_providers.find(
          (provider) => provider.provider_id === "opencode",
        );
      expect(opencode?.models).toHaveLength(95);
      expect(opencode?.catalog_is_authoritative).toBe(true);
    });
    expect(dispatched(client, "provider_refresh")).toHaveLength(1);
  });

  it("ac009_a_stale_descriptor_converges_from_one_mount_refresh", async () => {
    const descriptor = JSON.parse(
      JSON.stringify(cascadeDescriptor()),
    ) as HostDescriptor;
    for (const provider of descriptor.available_providers) {
      provider.health = { status: "not_installed", detail: null };
    }
    const settled = hostDescriptor();
    const codex = settled.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.models.push({
      model_id: "codex-model-2",
      display_name: "Fresh model",
      reasoning_efforts: [],
      default_reasoning_effort: null,
    });

    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);
    const original = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      if (asRecord(command)?.method === "provider_refresh") {
        return { providers: settled.available_providers };
      }
      return original?.(command);
    });
    renderApp(client);

    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    await waitFor(() =>
      expect(
        client.store
          .getState()
          .hosts[client.hostId]?.descriptor?.available_providers.find(
            (provider) => provider.provider_id === "codex",
          )
          ?.models.map((model) => model.model_id),
      ).toContain("codex-model-2"),
    );
    const dot = screen.getByTestId("host-readiness-dot");
    expect(dot).toHaveClass("bg-success");
    expect(dot).not.toHaveClass("bg-warning");
    expect(dispatched(client, "provider_refresh")).toHaveLength(1);
  });

  it("ac009_a_ready_descriptor_dispatches_no_mount_refresh", async () => {
    const client = renderCascade();
    await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await act(async () => {
      await Promise.resolve();
    });
    expect(dispatched(client, "provider_refresh")).toHaveLength(0);
  });

  it("AC-008: merged model trigger shows brand mark, model name, and active effort only when eligible", async () => {
    const _user = userEvent.setup();
    const descriptor = effortDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.display_name = "Codex";
    renderCascade({ descriptor });

    const trigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(trigger.querySelector("[data-agent-logo]")).toHaveAttribute(
      "data-agent-logo",
      "codex",
    );
    expect(trigger).toHaveTextContent("Atlas");
    expect(trigger).toHaveTextContent("Medium");

    // supports_reasoning_effort === false => no effort text, no reasoning button.
    const noSupport = effortDescriptor();
    const noSupportCodex = noSupport.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!noSupportCodex || noSupportCodex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    noSupportCodex.capabilities.supports_reasoning_effort = false;
    noSupportCodex.models[0]!.reasoning_efforts = [];
    noSupportCodex.models[0]!.default_reasoning_effort = null;
    cleanup();
    renderCascade({
      descriptor: noSupport,
      threadOverrides: { reasoning_effort: null },
    });
    const noSupportTrigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(noSupportTrigger).toHaveTextContent("Atlas");
    expect(noSupportTrigger).not.toHaveTextContent("Medium");
    expect(noSupportTrigger).not.toHaveTextContent("Default");

    // supports_reasoning_effort !== false but active model efforts empty => omit effort text.
    const emptyEfforts = effortDescriptor();
    const emptyCodex = emptyEfforts.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!emptyCodex || emptyCodex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    emptyCodex.capabilities.supports_reasoning_effort = true;
    emptyCodex.models[0]!.reasoning_efforts = [];
    emptyCodex.models[0]!.default_reasoning_effort = null;
    cleanup();
    renderCascade({
      descriptor: emptyEfforts,
      threadOverrides: { reasoning_effort: null },
    });
    const emptyTrigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(emptyTrigger).toHaveTextContent("Atlas");
    expect(emptyTrigger).not.toHaveTextContent("Medium");
    expect(emptyTrigger).not.toHaveTextContent("Default");
  });

  it("AC-009: unified picker pre-displays current efforts and supports effort and model-row selection", async () => {
    const user = userEvent.setup();
    const descriptor = effortDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0)
      throw new Error("fixture codex model missing");
    codex.models[0]!.reasoning_efforts = ["low", "medium", "high"];
    codex.models[0]!.default_reasoning_effort = "medium";
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!claude || claude.models.length === 0)
      throw new Error("fixture claude model missing");
    claude.models[0]!.display_name = "Sonnet";
    claude.models[0]!.reasoning_efforts = ["minimal", "high"];
    claude.models[0]!.default_reasoning_effort = "minimal";
    renderCascade({ descriptor });

    // Open picker: effort options for current model are already visible (no hover).
    await openModels(user);
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    for (const label of ["Low", "Medium", "High"]) {
      expect(
        within(efforts).getByRole("option", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      within(efforts).queryByRole("option", { name: "Default" }),
    ).not.toBeInTheDocument();
    // "Medium" is this model's declared default, so it carries the annotation.
    expect(
      within(within(efforts).getByRole("option", { name: "Medium" })).getByText(
        "Default",
      ),
    ).toBeInTheDocument();
    expect(
      within(efforts).getByRole("option", { name: "Medium" }),
    ).toHaveAttribute("aria-selected", "true");

    // Clicking an effort updates merged trigger and closes picker.
    await user.click(within(efforts).getByRole("option", { name: "High" }));
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    // Reopen and click another agent's model row: applies that model's default
    // effort and loads its effort list without closing the picker.
    const second = await openModels(user);
    await user.click(
      within(second.agents).getByRole("option", { name: "Claude Code" }),
    );
    const claudeModels = screen.getByRole("listbox", { name: "Models" });
    await user.click(
      within(claudeModels).getByRole("option", { name: "Sonnet" }),
    );
    expect(modelTrigger()).toHaveTextContent("Sonnet");
    expect(modelTrigger()).toHaveTextContent("Minimal");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    const claudeEfforts = screen.getByRole("listbox", {
      name: "Thinking effort",
    });
    expect(
      within(claudeEfforts).getByRole("option", { name: "High" }),
    ).toBeInTheDocument();

    // Choosing an effort keeps the close behavior.
    await user.click(
      within(claudeEfforts).getByRole("option", { name: "High" }),
    );
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
  });

  it("orders efforts weakest first and annotates the provider default", async () => {
    const user = userEvent.setup();
    const descriptor = effortDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    // Reported out of order and with one unknown level: known levels sort by
    // strength, and an unknown level keeps its reported position after them.
    codex.models[0]!.reasoning_efforts = ["high", "turbo", "minimal", "medium"];
    codex.models[0]!.default_reasoning_effort = "medium";
    renderCascade({ descriptor, threadOverrides: { reasoning_effort: null } });

    await openModels(user);
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    const rowLabels = within(efforts)
      .getAllByRole("option")
      .map((option) =>
        (option.textContent ?? "").replace("Default", "").trim(),
      );
    expect(rowLabels).toEqual(["Minimal", "Medium", "High", "Turbo"]);

    // With no explicit effort the declared default reads as selected and its
    // annotation uses the muted tone instead of the row's foreground colour.
    const medium = within(efforts).getByRole("option", { name: "Medium" });
    expect(medium).toHaveAttribute("aria-selected", "true");
    expect(within(medium).getByText("Default")).toHaveClass(
      "text-muted-foreground",
    );
    expect(
      within(efforts).getByRole("option", { name: "Minimal" }),
    ).not.toHaveTextContent("Default");
  });

  it("loads efforts only on a model click, never on hover, and closes on an effort pick", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0) {
      throw new Error("fixture codex provider missing");
    }
    codex.models[0]!.reasoning_efforts = ["medium"];
    codex.models[0]!.default_reasoning_effort = "medium";
    codex.models = [
      ...codex.models,
      {
        model_id: "codex-prism",
        display_name: "Prism",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    renderCascade({ descriptor });
    const { models } = await openModels(user);

    // The picker opens on the active model's efforts.
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    expect(
      within(efforts).getByRole("option", { name: "Medium" }),
    ).toHaveAttribute("aria-selected", "true");

    // Hovering another model changes neither the trigger nor the effort list.
    await user.hover(within(models).getByRole("option", { name: "Prism" }));
    expect(
      within(efforts).getByRole("option", { name: "Medium" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(efforts).queryByRole("option", { name: "Low" }),
    ).not.toBeInTheDocument();
    expect(modelTrigger()).toHaveTextContent("Medium");

    // Clicking the model applies it, loads its efforts and leaves the picker open.
    await user.click(within(models).getByRole("option", { name: "Prism" }));
    expect(modelTrigger()).toHaveTextContent("Prism");
    expect(modelTrigger()).toHaveTextContent("Low");
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    const prismEfforts = screen.getByRole("listbox", {
      name: "Thinking effort",
    });
    expect(
      within(prismEfforts).getByRole("option", { name: "High" }),
    ).toBeInTheDocument();
    expect(
      within(prismEfforts).queryByRole("option", { name: "Medium" }),
    ).not.toBeInTheDocument();

    // Choosing an effort closes the picker.
    await user.click(
      within(prismEfforts).getByRole("option", { name: "High" }),
    );
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
  });

  it("AC-010: effort labels are capitalized but message_submit carries raw lowercase values", async () => {
    const user = userEvent.setup();
    const client = renderCascade({ descriptor: effortDescriptor() });

    const trigger = modelTrigger();
    expect(trigger).toHaveTextContent("Medium");

    await openModels(user);
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    for (const label of ["Minimal", "Low", "Medium", "High"]) {
      expect(
        within(efforts).getByRole("option", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      within(efforts).queryByRole("option", { name: "Default" }),
    ).not.toBeInTheDocument();

    // Select High -> trigger shows High, submit sends raw "high".
    await user.click(within(efforts).getByRole("option", { name: "High" }));
    expect(modelTrigger()).toHaveTextContent("High");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "first");
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({ reasoning_effort: "high" }),
    );
    expect(dispatched(client, "message_submit")[0]?.reasoning_effort).not.toBe(
      "High",
    );

    await screen.findByRole("heading", { name: "Auth refactor" });
    await startNoProjectDraft(user);

    // The level annotated Default still selects itself: the trigger reads
    // Medium and the submit carries the raw lowercase value.
    await openModels(user);
    const efforts2 = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    await user.click(within(efforts2).getByRole("option", { name: "Medium" }));
    expect(modelTrigger()).toHaveTextContent("Medium");
    const secondComposer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(secondComposer, "second");
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({ reasoning_effort: "medium" }),
    );
  });

  it("opens no effort column for a model without reasoning efforts", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex || codex.models.length === 0) {
      throw new Error("fixture codex model missing");
    }
    codex.capabilities.supports_reasoning_effort = false;
    codex.models[0]!.reasoning_efforts = [];
    codex.models[0]!.default_reasoning_effort = null;

    renderCascade({ descriptor, threadOverrides: { reasoning_effort: null } });
    const trigger = modelTrigger();
    expect(document.getElementById("composer-reasoning")).toBeNull();
    expect(trigger).toHaveTextContent("codex model");
    expect(trigger).not.toHaveTextContent("Default");
    expect(trigger).not.toHaveTextContent("Medium");

    await openModels(user);
    expect(
      screen.queryByRole("listbox", { name: "Thinking effort" }),
    ).not.toBeInTheDocument();
  });

  it("supports arrow traversal, Enter and Space confirmation, and Escape", async () => {
    const user = userEvent.setup();
    renderCascade();
    const { agents, models } = await openModels(user);

    within(agents).getByRole("option", { name: "Codex" }).focus();
    await user.keyboard("{ArrowRight}");
    expect(models.contains(document.activeElement)).toBe(true);

    await user.keyboard("{ArrowRight}");
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    expect(efforts.contains(document.activeElement)).toBe(true);
    await user.keyboard("{ArrowLeft}");
    expect(models.contains(document.activeElement)).toBe(true);

    await user.keyboard("{ArrowRight}");
    within(efforts).getByRole("option", { name: "High" }).focus();
    await user.keyboard("{Enter}");
    expect(modelTrigger()).toHaveTextContent("High");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    await openModels(user);
    const modelsAgain = screen.getByRole("listbox", { name: "Models" });
    within(modelsAgain).getByRole("option", { name: "codex model" }).focus();
    await user.keyboard(" ");
    expect(modelTrigger()).toHaveTextContent("codex model");
    // A keyboard model pick loads the effort column and keeps the picker open.
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    expect(
      screen.getByRole("listbox", { name: "Thinking effort" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();

    await openModels(user);
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("listbox", { name: "Agents" }),
    ).not.toBeInTheDocument();
  });

  it("renders efforts inline under the clicked model in a 390px viewport", async () => {
    if (typeof window.matchMedia !== "function") {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: () => ({ matches: false }) as MediaQueryList,
      });
      restoreMatchMedia = () => {
        delete (window as unknown as { matchMedia?: unknown }).matchMedia;
      };
    }
    const matchMedia = vi.spyOn(window, "matchMedia");
    matchMedia.mockImplementation(
      (query) =>
        ({
          matches: query.includes("max-width: 639px"),
          media: query,
          onchange: null,
          addListener: () => undefined,
          removeListener: () => undefined,
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
          dispatchEvent: () => false,
        }) as MediaQueryList,
    );

    const user = userEvent.setup();
    renderCascade();
    const { models } = await openModels(user);
    await user.click(
      within(models).getByRole("option", { name: "codex model" }),
    );

    const efforts = screen.getAllByRole("listbox", { name: "Thinking effort" });
    expect(efforts).toHaveLength(1);
    expect(models.contains(efforts[0]!)).toBe(true);
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("renders agent names in brand-aware title case", async () => {
    const user = userEvent.setup();
    const descriptor = hostDescriptor();
    const provider = (id: string) => {
      const found = descriptor.available_providers.find(
        (candidate) => candidate.provider_id === id,
      );
      if (!found) throw new Error(`fixture ${id} provider missing`);
      return found;
    };
    provider("codex").display_name = "codex";
    provider("claude").display_name = "claude";
    provider("opencode").display_name = "opencode";
    provider("acp-custom").display_name = "my acp agent";
    descriptor.available_providers.push({
      ...providerSummary("claude-code-alias"),
      display_name: "Claude Code",
    });

    renderCascade({ descriptor });
    const { agents } = await openModels(user);
    const names = within(agents)
      .getAllByRole("option")
      .map((option) => (option.textContent ?? "").trim());

    expect(names).toEqual(
      expect.arrayContaining([
        "Codex",
        "Claude",
        "OpenCode",
        "My Acp Agent",
        "Claude Code",
      ]),
    );
    expect(names).not.toContain("codex");
    expect(names).not.toContain("claude");
    expect(names).not.toContain("opencode");
    expect(names).not.toContain("my acp agent");
  });

  it("sorts models by display label case-insensitively with numeric awareness inside an agent", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.models = sortLabelsFixture();
    renderCascade({ descriptor });

    const { models } = await openModels(user);
    expect(optionTitles(models)).toEqual([
      "alpha",
      "Beta 2",
      "Beta 10",
      "Zulu",
    ]);
  });

  it("sorts favorite models by display label case-insensitively with numeric awareness", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) throw new Error("fixture codex provider missing");
    codex.models = sortLabelsFixture();
    const favorites = codex.models.map((entry) => ({
      providerId: "codex",
      modelId: entry.model_id,
    }));
    renderCascade({ descriptor, favorites });

    const { agents, models } = await openModels(user);
    await user.click(favoritesOption(agents));
    expect(optionTitles(models)).toEqual([
      "alpha",
      "Beta 2",
      "Beta 10",
      "Zulu",
    ]);
  });

  it("resets the Models scroll position when the selected agent changes", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const provider = (id: string) => {
      const found = descriptor.available_providers.find(
        (candidate) => candidate.provider_id === id,
      );
      if (!found) throw new Error(`fixture ${id} provider missing`);
      return found;
    };
    provider("codex").models = [
      {
        model_id: "codex-only",
        display_name: "Codex Only",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    provider("opencode").models = [
      {
        model_id: "oc-one",
        display_name: "OpenCode One",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
      {
        model_id: "oc-two",
        display_name: "OpenCode Two",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    renderCascade({ descriptor });
    const { agents, models } = await openModels(user);

    await user.click(
      within(agents).getByRole("option", { name: /^opencode$/i }),
    );
    const labels = () =>
      within(models)
        .getAllByRole("option")
        .map((option) => option.getAttribute("title"));
    expect(labels()).toEqual(["OpenCode One", "OpenCode Two"]);

    models.scrollTop = 40;
    expect(models.scrollTop).toBeGreaterThan(0);

    await user.click(within(agents).getByRole("option", { name: /^codex$/i }));

    expect(models.scrollTop).toBe(0);
    expect(labels()).toEqual(["Codex Only"]);
    expect(within(models).queryByText("OpenCode One")).not.toBeInTheDocument();
    expect(within(models).queryByText("OpenCode Two")).not.toBeInTheDocument();
  });

  it("shows the upstream provider as secondary text for qualified OpenCode model ids", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) throw new Error("fixture opencode provider missing");
    opencode.models = [
      {
        model_id: "gateway/gpt-5",
        display_name: "GPT-5",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
      {
        model_id: "opencode/gpt-5",
        display_name: "GPT-5",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ];
    renderCascade({ descriptor });
    const { agents, models } = await openModels(user);
    await user.click(
      within(agents).getByRole("option", { name: /^opencode$/i }),
    );

    const rows = within(models)
      .getAllByRole("option")
      .map((option) => option.textContent ?? "");
    expect(
      rows.some((text) => text.includes("GPT-5") && /gateway/i.test(text)),
    ).toBe(true);
    expect(
      rows.some((text) => text.includes("GPT-5") && /opencode/i.test(text)),
    ).toBe(true);
  });

  it("renders a repeated identical model id inside one agent only once", async () => {
    const user = userEvent.setup();
    const descriptor = cascadeDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) throw new Error("fixture opencode provider missing");
    const model = (id: string, label: string) => ({
      model_id: id,
      display_name: label,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    });
    opencode.models = [
      model("gateway/gpt-5", "GPT-5"),
      model("gateway/gpt-5", "GPT-5"),
      model("gateway/claude", "Claude"),
    ];
    renderCascade({ descriptor });
    const { agents, models } = await openModels(user);
    await user.click(
      within(agents).getByRole("option", { name: /^opencode$/i }),
    );

    expect(optionTitles(models)).toEqual(["Claude", "GPT-5"]);
  });
});

describe("composer project registration and No Project context", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
    platformHarness.pickDirectory.mockReset();
    platformHarness.pickDirectory.mockResolvedValue(null);
  });

  afterEach(() => {
    platformHarness.mode = "web";
  });

  function fixtureClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "no-project"
        ? []
        : [thread({ thread_id: "thread-existing", title: "Existing work" })],
    );
    client.http.getNoProject.mockResolvedValue(null);
    client.http.ensureNoProject.mockResolvedValue(noProjectProject());
    return client;
  }

  function projectTriggerText(): string {
    const control = screen.getByRole("button", { name: /^project$/i });
    return control.textContent ?? "";
  }

  async function composerProjectOptions(
    user: ReturnType<typeof userEvent.setup>,
  ): Promise<HTMLElement> {
    const trigger = await screen.findByRole("button", { name: /^project$/i });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("aria-haspopup", "listbox"),
    );
    await user.click(trigger);
    return screen.findByRole("listbox");
  }

  async function selectNoProject(
    user: ReturnType<typeof userEvent.setup>,
  ): Promise<void> {
    const listbox = await composerProjectOptions(user);
    await user.click(
      within(listbox).getByRole("option", { name: /^No Project$/i }),
    );
  }

  it("offers New Project and No Project options and selecting No Project ensures the hidden project", async () => {
    const user = userEvent.setup();
    const client = fixtureClient();
    // The No Project group appears while that space owns a live thread, so
    // seed one to make its single merged group observable.
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "no-project"
        ? [
            thread({
              thread_id: "thread-scratch",
              project_id: "no-project",
              title: "Scratch thread",
            }),
          ]
        : [thread({ thread_id: "thread-existing", title: "Existing work" })],
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await useFolderView(user, sidebar);

    await startNoProjectDraft(user);
    const listbox = await composerProjectOptions(user);
    const optionNames = within(listbox)
      .queryAllByRole("option")
      .map((option) => (option.textContent ?? "").trim());
    expect(
      optionNames.some((name) => name.includes("New Project")),
      "composer project listbox offers New Project",
    ).toBe(true);
    expect(
      optionNames.some((name) => name.includes("No Project")),
      "composer project listbox offers No Project",
    ).toBe(true);

    await user.click(
      within(listbox).getByRole("option", { name: /^No Project$/i }),
    );
    await waitFor(() =>
      expect(client.http.ensureNoProject).toHaveBeenCalledTimes(1),
    );
    expect(client.http.getNoProject).toHaveBeenCalled();
    await startNoProjectDraft(user);
    await waitFor(() => expect(projectTriggerText()).toContain("No Project"));

    await waitFor(() =>
      expect(
        within(sidebar).getAllByText(/^No Project$/i),
        "exactly one No Project group and no hidden row under Projects",
      ).toHaveLength(1),
    );
    expect(within(sidebar).getByText("braid")).toBeInTheDocument();
  });

  it("creates No Project threads with the hidden project id and hides Review and Branch", async () => {
    const user = userEvent.setup();
    const client = fixtureClient();
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "no-project"
        ? dispatched(client, "thread_create").length
          ? [
              thread({
                thread_id: "thread-1",
                project_id: "no-project",
                title: "Auth refactor",
              }),
            ]
          : []
        : [thread({ thread_id: "thread-existing", title: "Existing work" })],
    );
    renderApp(client);

    await startNoProjectDraft(user);
    await selectNoProject(user);
    await waitFor(() =>
      expect(client.http.ensureNoProject).toHaveBeenCalledTimes(1),
    );

    await user.keyboard("{Control>}k{/Control}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.click(
      within(palette).getByRole("option", { name: "New thread" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_create")[0]).toEqual(
      expect.objectContaining({ project_id: "no-project" }),
    );

    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    expect(
      await within(sidebar).findByText("Auth refactor"),
    ).toBeInTheDocument();
    const createdRow = await within(sidebar).findByRole("button", {
      name: "Auth refactor",
    });
    await user.click(createdRow);
    await waitFor(() =>
      expect(within(workspace).getByText("Auth refactor")).toBeInTheDocument(),
    );
    expect(
      within(workspace).queryByRole("button", { name: /^Review$/i }),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).queryByTestId("session-context-changes-open"),
    ).toBeNull();
    expect(screen.queryByLabelText("Branch")).not.toBeInTheDocument();
  });

  it("registers a project from the New Project dialog and reports rejection without adding it", async () => {
    const user = userEvent.setup();
    const client = fixtureClient();
    client.http.createProject.mockResolvedValue({
      ...project(),
      project_id: "proj-new",
      name: "newproj",
      root_path: "/work/newproj",
    });
    const mounted = renderApp(client);

    await startNoProjectDraft(user);
    const listbox = await composerProjectOptions(user);
    await user.click(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Directory path" }),
      "/work/newproj",
    );
    await user.click(within(dialog).getByRole("button", { name: /create/i }));

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith({
        name: "newproj",
        root_path: "/work/newproj",
      }),
    );
    await waitFor(() =>
      expect(client.store.getState().hosts[client.hostId]?.projects).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            project_id: "proj-new",
            name: "newproj",
            root_path: "/work/newproj",
          }),
        ]),
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    await waitFor(() => expect(projectTriggerText()).toContain("newproj"));
    mounted.unmount();

    const rejected = fixtureClient();
    rejected.http.createProject.mockRejectedValue(new Error("403 Forbidden"));
    renderApp(rejected);
    await startNoProjectDraft(user);
    const rejectedListbox = await composerProjectOptions(user);
    await user.click(
      within(rejectedListbox).getByRole("option", { name: /^New Project$/i }),
    );
    const rejectedDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(rejectedDialog).getByRole("option", { name: "Local folder" }),
    );
    await user.type(
      within(rejectedDialog).getByRole("textbox", { name: "Directory path" }),
      "/work/rejected",
    );
    await user.click(
      within(rejectedDialog).getByRole("button", { name: /create/i }),
    );

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/403 Forbidden/i);
    // A rejection never adopts the project: the store keeps only the seeded
    // project, so neither the registered row nor the selection changes.
    await waitFor(() =>
      expect(
        rejected.store.getState().hosts[rejected.hostId]?.projects,
      ).toEqual([
        expect.objectContaining({ project_id: "proj-1", name: "braid" }),
      ]),
    );
  });

  it("uses the native picker on a local desktop host and cancels without creating a project", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "desktop";
    platformHarness.pickDirectory.mockResolvedValueOnce(
      "/tmp/composer-native-project",
    );
    const client = fixtureClient();
    client.http.createProject.mockResolvedValue({
      ...project(),
      project_id: "proj-native",
      name: "composer-native-project",
      root_path: "/tmp/composer-native-project",
    });

    const mounted = renderApp(client);
    await startNoProjectDraft(user);
    const listbox = await composerProjectOptions(user);
    await user.click(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    await user.click(
      within(dialog).getByRole("option", { name: "Local folder" }),
    );

    await waitFor(() =>
      expect(client.http.createProject).toHaveBeenCalledWith({
        name: "composer-native-project",
        root_path: "/tmp/composer-native-project",
      }),
    );
    expect(platformHarness.pickDirectory).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(client.store.getState().hosts[client.hostId]?.projects).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            project_id: "proj-native",
            name: "composer-native-project",
            root_path: "/tmp/composer-native-project",
          }),
        ]),
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    await waitFor(() =>
      expect(projectTriggerText()).toContain("composer-native-project"),
    );
    mounted.unmount();

    const cancelled = fixtureClient();
    platformHarness.pickDirectory.mockResolvedValueOnce(null);
    renderApp(cancelled);
    await waitFor(() =>
      expect(
        cancelled.store.getState().hosts[cancelled.hostId]?.projects,
      ).toEqual([
        expect.objectContaining({ project_id: "proj-1", name: "braid" }),
      ]),
    );
    await startNoProjectDraft(user);
    const cancelledListbox = await composerProjectOptions(user);
    await user.click(
      within(cancelledListbox).getByRole("option", { name: /^New Project$/i }),
    );
    const cancelledDialog = await screen.findByRole("dialog", {
      name: "Add project",
    });
    await user.click(
      within(cancelledDialog).getByRole("option", { name: "Local folder" }),
    );
    await waitFor(() =>
      expect(platformHarness.pickDirectory).toHaveBeenCalledTimes(2),
    );
    expect(cancelled.http.createProject).not.toHaveBeenCalled();
    expect(
      cancelled.store.getState().hosts[cancelled.hostId]?.projects,
    ).toEqual([
      expect.objectContaining({ project_id: "proj-1", name: "braid" }),
    ]);
  });
});

describe("Step 3 draft landing and composer context", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("startup lands on No Project draft with no historical thread selected", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-old", title: "Old thread" }),
    ]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    expect(
      screen.queryAllByRole("button", { name: "Old thread", current: true }),
    ).toHaveLength(0);
    expect(within(workspace).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(workspace).getByRole("button", { name: /^project$/i }),
    ).toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: /^branch$/i }),
    ).not.toBeInTheDocument();
  });

  it("zero-project host lands on the No Project draft", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    expect(
      within(workspace).queryByRole("button", { name: "New Thread" }),
    ).not.toBeInTheDocument();
  });

  it("New Thread returns to the No Project draft from an open thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-1", title: "Open thread" }),
    ]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    await openThread("Open thread");
    expect(
      await screen.findByRole("heading", { name: "Open thread" }),
    ).toBeInTheDocument();
    await startNoProjectDraft(user);
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    expect(
      screen.queryByRole("heading", { name: "Open thread" }),
    ).not.toBeInTheDocument();
  });

  it("draft submit reuses cached No Project then creates thread then submits message", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    const composer = within(workspace).getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "hello from draft");
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(client.http.ensureNoProject).not.toHaveBeenCalled();
    const createIdx = client.submit.mock.calls.findIndex(
      (call) => asRecord(call[0])?.method === "thread_create",
    );
    const msgIdx = client.submit.mock.calls.findIndex(
      (call) => asRecord(call[0])?.method === "message_submit",
    );
    expect(createIdx).toBeGreaterThan(-1);
    expect(createIdx).toBeLessThan(msgIdx);
    const msg = dispatched(client, "message_submit")[0] as AnyRecord;
    expect((msg.message as AnyRecord).text).toBe("hello from draft");
    const createdThread = (
      client.store.getState().hosts[client.hostId]?.threads ?? []
    ).find((t: Thread) => t.project_id === "no-project");
    expect(msg.thread_id).toBe(createdThread?.thread_id);
    // A successful first message opens the created conversation's detail.
    const detailWorkspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await within(detailWorkspace).findByRole("heading", {
      name: createdThread?.title ?? "Auth refactor",
    });
    const detailComposer = within(detailWorkspace)
      .getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      )
      .closest("form") as HTMLElement;
    // The fake host does not persist a turn for the first message, so the
    // created detail is still a fresh thread: its context bar stays visible,
    // with Branch hidden while No Project is selected.
    expect(within(detailComposer).getByText("Local Host")).toBeInTheDocument();
    expect(
      within(detailComposer).getByLabelText("Project"),
    ).toBeInTheDocument();
    expect(
      within(detailComposer).queryByLabelText("Branch"),
    ).not.toBeInTheDocument();
  });

  it("draft submit keeps text and shows a dismissible alert when message_submit is rejected", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    const defaultSubmit = client.submit.getMockImplementation();
    client.submit.mockImplementation(async (command: unknown) => {
      if (asRecord(command)?.method === "message_submit") {
        return { ok: false, error: new Error("host rejected the message") };
      }
      return await defaultSubmit?.(command);
    });
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    const composer = within(workspace).getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "keep this text");
    fireEvent.keyDown(composer, { key: "Enter" });
    const alert = await screen.findByRole("alert");
    expect(dispatched(client, "message_submit")).toHaveLength(1);
    expect(composer.textContent).toBe("keep this text");
    expect(
      within(alert).getByRole("button", { name: "Dismiss" }),
    ).toBeEnabled();
  });

  it("command palette New thread awaits No Project ensure before creating in No Project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    let resolveEnsure: (project: Project) => void = () => undefined;
    client.http.ensureNoProject.mockImplementation(
      () =>
        new Promise<Project>((resolve) => {
          resolveEnsure = resolve;
        }),
    );
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });
    await user.keyboard("{Control>}k{/Control}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.click(
      within(palette).getByRole("option", { name: "New thread" }),
    );
    await waitFor(() =>
      expect(client.http.ensureNoProject).toHaveBeenCalledTimes(1),
    );
    // A create dispatched while the ensure is still pending races the hidden
    // project row and is refused by the host.
    expect(dispatched(client, "thread_create")).toHaveLength(0);
    await act(async () => {
      resolveEnsure(noProjectProject());
    });
    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({ project_id: "no-project" }),
      ]),
    );
    const createIdx = client.submit.mock.calls.findIndex(
      (call) => asRecord(call[0])?.method === "thread_create",
    );
    expect(createIdx).toBeGreaterThan(-1);
    expect(
      client.submit.mock.invocationCallOrder[createIdx] ?? -1,
    ).toBeGreaterThan(
      client.http.ensureNoProject.mock.invocationCallOrder[0] ?? -1,
    );
  });

  it("draft submit keeps text and shows dismissible alert when ensureNoProject fails", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    client.http.ensureNoProject.mockRejectedValue(new Error("nope"));
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("No Project"),
    );
    const composer = within(workspace).getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "keep me");
    fireEvent.keyDown(composer, { key: "Enter" });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/nope/i);
    expect(dispatched(client, "thread_create")).toHaveLength(0);
    expect(dispatched(client, "message_submit")).toHaveLength(0);
    expect(composer.textContent).toBe("keep me");
    expect(
      within(alert).getByRole("button", { name: "Dismiss" }),
    ).toBeEnabled();
  });

  it("keeps the sidebar-toolbar New thread entry beside project, palette and Branch entry points", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.store.setPreferences({ layout: { sidebarCollapsed: true } });
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    // The hero button's visible text is "New Thread" while its accessible name
    // is "Start a new thread"; a name-only query misses it, so cover both.
    expect(
      within(workspace).queryByRole("button", { name: "New Thread" }),
    ).not.toBeInTheDocument();
    expect(within(workspace).queryByText("New Thread")).not.toBeInTheDocument();
    expect(
      within(workspace).queryByRole("button", { name: "Start a new thread" }),
    ).not.toBeInTheDocument();
    expect(
      within(workspace).queryByText("Start a new thread"),
    ).not.toBeInTheDocument();
    // Collapsed rail keeps New Thread, Search and Settings reachable while
    // the workspace itself still owns no new-thread entry.
    expect(
      within(screen.getByTestId("collapsed-sidebar-strip")).getByRole(
        "button",
        { name: "New Thread" },
      ),
    ).toBeInTheDocument();
    client.store.setPreferences({ layout: { sidebarCollapsed: false } });
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(
      within(sidebar).getByRole("button", { name: "New Thread" }),
    ).toBeInTheDocument();
    await user.click(
      within(sidebar).getByRole("button", { name: "Project filter" }),
    );
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    expect(
      within(filter).getByRole("button", { name: "New thread in braid" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await user.keyboard("{Control>}k{/Control}");
    const dialog = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    expect(
      within(dialog).getByRole("option", { name: "New thread" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await openThread("Auth refactor");
    const branch = await screen.findByLabelText("Branch");
    await user.click(branch);
    const branchMenu = await screen.findByRole("menu", {
      name: "Branch actions",
    });
    expect(
      within(branchMenu).getByRole("menuitem", {
        name: "Start new thread in project default",
      }),
    ).toBeInTheDocument();
    expect(
      within(branchMenu).getByRole("menuitem", {
        name: "Start new thread in isolated worktree",
      }),
    ).toBeInTheDocument();
    expect(
      within(branchMenu).getByRole("menuitem", {
        name: "Start new thread in main checkout",
      }),
    ).toBeInTheDocument();
  });

  it("empty thread shows context bar and project switch moves to draft without mutating thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([
      project(),
      {
        ...project(),
        project_id: "proj-2",
        name: "other",
        root_path: "/work/other",
      },
    ]);
    const empty = thread({
      thread_id: "thread-empty",
      title: "Empty",
      project_id: "proj-1",
    });
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [empty] : [],
    );
    seedThread(client, empty);
    renderApp(client);
    await openThread("Empty");
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    const composer = workspace.querySelector("form");
    if (!(composer instanceof HTMLElement)) {
      throw new Error("composer missing");
    }
    expect(within(composer).getByText("Local Host")).toBeInTheDocument();
    const projectBtn = within(composer).getByRole("button", {
      name: /^project$/i,
    });
    expect(projectBtn).toBeInTheDocument();
    expect(
      within(composer).getByRole("button", { name: /^branch$/i }),
    ).toBeInTheDocument();
    await user.click(projectBtn);
    await user.click(await screen.findByRole("option", { name: "other" }));
    await waitFor(() =>
      expect(
        within(
          screen.getByRole("region", { name: /thread workspace/i }),
        ).getByRole("button", { name: /^project$/i }),
      ).toHaveTextContent("other"),
    );
    expect(
      screen.queryByRole("heading", { name: "Empty" }),
    ).not.toBeInTheDocument();
    const stored = (
      client.store.getState().hosts[client.hostId]?.threads ?? []
    ).find((t: Thread) => t.thread_id === "thread-empty");
    expect(stored?.project_id).toBe("proj-1");
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("populated thread hides Host, Project and Branch from composer", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-1", title: "Busy" },
      { turns: [persistedTurn()] },
    );
    client.http.listThreads.mockResolvedValue([thread({ title: "Busy" })]);
    renderApp(client);
    await openThread("Busy");
    const workspace = screen.getByRole("region", { name: /thread workspace/i });
    const composer = workspace.querySelector("form");
    if (!(composer instanceof HTMLElement)) {
      throw new Error("composer missing");
    }
    expect(
      within(composer).queryByRole("button", { name: /^host$/i }),
    ).not.toBeInTheDocument();
    expect(
      within(composer).queryByRole("button", { name: /^project$/i }),
    ).not.toBeInTheDocument();
    expect(
      within(composer).queryByRole("button", { name: /^branch$/i }),
    ).not.toBeInTheDocument();
    expect(within(composer).queryByText("Local Host")).not.toBeInTheDocument();
  });
});

describe("composer defaults restore and persistence", () => {
  const PREFERENCES = "braid.preferences";

  type Seed = {
    providerId?: string;
    modelId?: string;
    reasoningEffort?: string | null;
    permissionMode?: string;
  };

  beforeEach(() => {
    localStorage.clear();
  });

  function seedDefaults(defaults: Seed): void {
    localStorage.setItem(
      PREFERENCES,
      JSON.stringify({ composerDefaults: defaults }),
    );
  }

  function storedDefaults(): AnyRecord | null {
    const raw = localStorage.getItem(PREFERENCES);
    return raw
      ? asRecord((JSON.parse(raw) as AnyRecord).composerDefaults)
      : null;
  }

  function defaultsDescriptor(): HostDescriptor {
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!codex || !claude) {
      throw new Error("fixture providers missing");
    }
    codex.models = [
      {
        model_id: "codex-prime",
        display_name: "Prime",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    codex.capabilities.permission_modes = ["supervised", "auto"];
    claude.models = [
      {
        model_id: "claude-sonnet",
        display_name: "Sonnet",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "high",
      },
      {
        model_id: "claude-opus",
        display_name: "Opus",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    return descriptor;
  }

  function renderDraft(
    defaults: Seed,
    descriptor = defaultsDescriptor(),
  ): FakeClient {
    seedDefaults(defaults);
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, descriptor);
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    return client;
  }

  async function modelLabel(): Promise<string> {
    const trigger = await screen.findByRole("button", { name: "Models" });
    return trigger.textContent?.replace(/\s+/g, " ").trim() ?? "";
  }

  function modeLabel(): string {
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    return trigger.textContent?.replace(/\s+/g, " ").trim() ?? "";
  }

  async function chooseModelAndEffort(
    user: ReturnType<typeof userEvent.setup>,
    agentName: string,
    modelName: string,
    effortName: string,
  ): Promise<void> {
    const trigger = await screen.findByRole("button", { name: "Models" });
    await user.click(trigger);
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: agentName }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: modelName }));
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    await user.click(within(efforts).getByRole("option", { name: effortName }));
  }

  it("restores matching stored provider, model, effort and mode", async () => {
    renderDraft({
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "high",
      permissionMode: "auto",
    });
    const label = await modelLabel();
    expect(label).toContain("Prime");
    expect(label).toContain("High");
    expect(modeLabel()).toContain("Auto");
  });

  it("falls back to first ready provider and its default effort", async () => {
    const descriptor = defaultsDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!codex || !claude) {
      throw new Error("fixture providers missing");
    }
    codex.health = { status: "error", detail: null };
    claude.models = [
      {
        model_id: "claude-sonnet",
        display_name: "Sonnet",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "low",
      },
    ];
    renderDraft(
      {
        providerId: "retired-provider",
        modelId: "gone",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      descriptor,
    );
    const label = await modelLabel();
    expect(label).toContain("Sonnet");
    expect(label).toContain("Low");
    expect(modeLabel()).toContain("Supervised");
  });

  it("falls back to provider's first model and its default effort", async () => {
    renderDraft({
      providerId: "codex",
      modelId: "missing-model",
      reasoningEffort: "high",
      permissionMode: "auto",
    });
    const label = await modelLabel();
    expect(label).toContain("Prime");
    expect(label).toContain("Low");
    expect(modeLabel()).toContain("Auto");
  });

  it("restores stored null effort for a matching model", async () => {
    const descriptor = defaultsDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    const prime = codex.models[0];
    if (!prime) {
      throw new Error("fixture codex model missing");
    }
    prime.default_reasoning_effort = "high";
    renderDraft(
      {
        providerId: "codex",
        modelId: "codex-prime",
        reasoningEffort: null,
        permissionMode: "supervised",
      },
      descriptor,
    );
    const label = await modelLabel();
    expect(label).toContain("Default");
    expect(label).not.toContain("High");
  });

  it("clamps unsupported stored mode to supervised", async () => {
    const descriptor = defaultsDescriptor();
    const claude = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!claude) {
      throw new Error("fixture claude provider missing");
    }
    claude.capabilities.permission_modes = ["supervised"];
    renderDraft(
      {
        providerId: "claude",
        modelId: "claude-sonnet",
        reasoningEffort: "low",
        permissionMode: "full_access",
      },
      descriptor,
    );
    expect(await modelLabel()).toContain("Sonnet");
    expect(modeLabel()).toContain("Supervised");
  });

  it("stores explicit model and effort choices", async () => {
    const user = userEvent.setup();
    renderDraft({
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "low",
      permissionMode: "supervised",
    });
    await chooseModelAndEffort(user, "Claude", "Opus", "High");
    await waitFor(() =>
      expect(storedDefaults()).toEqual(
        expect.objectContaining({
          providerId: "claude",
          modelId: "claude-opus",
          reasoningEffort: "high",
        }),
      ),
    );
  });

  it("stores active defaults on draft submission", async () => {
    const user = userEvent.setup();
    const client = renderDraft({
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "low",
      permissionMode: "supervised",
    });
    await chooseModelAndEffort(user, "Claude", "Sonnet", "High");
    await choosePermissions(user, "Auto");
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await user.click(
      within(workspace).getByRole("button", { name: /^project$/i }),
    );
    await user.click(await screen.findByRole("option", { name: "braid" }));
    const input = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(input, "persist my posture");
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(storedDefaults()).toEqual(
      expect.objectContaining({
        providerId: "claude",
        modelId: "claude-sonnet",
        reasoningEffort: "high",
        permissionMode: "auto",
      }),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        provider: "claude",
        model: "claude-sonnet",
        reasoning_effort: "high",
        permission_mode: "auto",
      }),
    );
  });

  it("historical thread reopen keeps defaults and thread settings", async () => {
    const defaults: Seed = {
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "low",
      permissionMode: "supervised",
    };
    seedDefaults(defaults);
    const before = storedDefaults();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, defaultsDescriptor());
    const historical = thread({
      thread_id: "thread-old",
      title: "Old run",
      provider: "claude",
      model: "claude-sonnet",
      reasoning_effort: "high",
      permission_mode: "full_access",
    });
    seedThread(client, historical, {
      turns: [persistedTurn({ thread_id: historical.thread_id })],
    });
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([historical]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    await openThread("Old run");
    const label = await modelLabel();
    expect(label).toContain("Sonnet");
    expect(label).toContain("High");
    expect(modeLabel()).toContain("Full Access");
    expect(storedDefaults()).toEqual(before);
  });

  function placeholderDescriptor(): HostDescriptor {
    const descriptor = defaultsDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) {
      throw new Error("fixture opencode provider missing");
    }
    opencode.catalog_is_authoritative = false;
    opencode.models = [
      {
        model_id: "opencode/default",
        display_name: "OpenCode default",
        reasoning_efforts: ["low", "medium", "high"],
        default_reasoning_effort: "medium",
      },
    ];
    return descriptor;
  }

  it("keeps the remembered posture while the catalog is a placeholder and adopts the repaired one", async () => {
    const client = renderDraft(
      {
        providerId: "opencode",
        modelId: "gateway/deepseek-v4.1-flash",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      placeholderDescriptor(),
    );
    const before = await modelLabel();
    expect(before).toContain("gateway/deepseek-v4.1-flash");
    expect(before).toContain("High");
    expect(before).not.toContain("OpenCode default");
    expect(
      dispatched(client, "provider_refresh").length,
    ).toBeGreaterThanOrEqual(1);

    const repaired = defaultsDescriptor();
    const opencode = repaired.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) {
      throw new Error("fixture opencode provider missing");
    }
    opencode.models = [
      {
        model_id: "gateway/deepseek-v4.1-flash",
        display_name: "DeepSeek V4.1 Flash",
        reasoning_efforts: ["low", "high"],
        default_reasoning_effort: "high",
      },
    ];
    act(() => {
      client.store.setHostDescriptor(client.hostId, repaired);
    });
    await waitFor(async () => {
      expect(await modelLabel()).toContain("DeepSeek V4.1 Flash");
    });
    expect(await modelLabel()).toContain("High");
  });

  it("a threadless new draft takes the latest posture instead of the startup draft snapshot", async () => {
    const user = userEvent.setup();
    seedDefaults({
      providerId: "codex",
      modelId: "codex-prime",
      reasoningEffort: "low",
      permissionMode: "supervised",
    });
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, defaultsDescriptor());
    const live = thread({
      thread_id: "thread-live",
      title: "Live run",
      provider: "claude",
      model: "claude-sonnet",
      reasoning_effort: "medium",
      permission_mode: "supervised",
    });
    seedThread(client, live, {
      turns: [persistedTurn({ thread_id: live.thread_id })],
    });
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([live]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    renderApp(client);
    const startupDraft = await modelLabel();
    expect(startupDraft).toContain("Prime");
    expect(startupDraft).toContain("Low");
    await openThread("Live run");
    await chooseModelAndEffort(user, "Claude", "Opus", "High");
    await startNoProjectDraft(user);
    await waitFor(async () => {
      const label = await modelLabel();
      expect(label).toContain("Opus");
      expect(label).toContain("High");
    });
  });
});

describe("project New Thread draft reuse", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function unstarted(overrides: Partial<Thread> = {}): Thread {
    return thread({ title: "", status: "idle", ...overrides });
  }

  async function chooseClaudeSonnetHigh(
    user: ReturnType<typeof userEvent.setup>,
  ): Promise<void> {
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(agents).getByRole("option", { name: "Claude Code" }),
    );
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));
    const efforts = await screen.findByRole("listbox", {
      name: "Thinking effort",
    });
    await user.click(within(efforts).getByRole("option", { name: "High" }));
  }

  it("resumes the newest unstarted conversation from the project row action", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-started",
        title: "Auth refactor",
        updated_at: 1,
      }),
      unstarted({ thread_id: "thread-draft-old", updated_at: 2 }),
      unstarted({ thread_id: "thread-draft-new", updated_at: 3 }),
    ]);
    writeThreadDraft("thread-draft-old", "older draft");
    writeThreadDraft("thread-draft-new", "newer draft");
    renderApp(client);
    await screen.findByText("Auth refactor");
    expect(
      document.querySelector('[data-thread-id="thread-draft-new"]'),
    ).toBeNull();

    await clickProjectNewThread(user, "braid");

    expect(dispatched(client, "thread_create")).toHaveLength(0);
    await waitFor(() =>
      expect(
        screen.getByPlaceholderText(
          "Ask anything, @ to mention, / for skills and commands",
        ).textContent,
      ).toBe("newer draft"),
    );
  });

  it("restores the draft's text, model, effort, permission and branch after a switch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, cascadeDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([
      unstarted({ thread_id: "thread-draft", updated_at: 2 }),
      thread({
        thread_id: "thread-started",
        title: "Auth refactor",
        updated_at: 1,
      }),
    ]);
    renderApp(client);
    await screen.findByText("Auth refactor");
    expect(
      document.querySelector('[data-thread-id="thread-draft"]'),
    ).toBeNull();

    await clickProjectNewThread(user, "braid");
    const composer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "keep this draft");
    await chooseClaudeSonnetHigh(user);
    await choosePermissions(user, "Full Access");

    await openThread("Auth refactor");
    await clickProjectNewThread(user, "braid");

    const restored = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(restored.textContent).toBe("keep this draft");
    const model = screen.getByRole("button", { name: "Models" });
    expect(model).toHaveTextContent("Sonnet");
    expect(model).toHaveTextContent("High");
    expect(
      screen.getByRole("button", { name: "Local Permissions" }),
    ).toHaveTextContent("Full Access");
    expect(screen.getByRole("button", { name: "Branch" })).toHaveTextContent(
      "braid/review",
    );
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });
});

describe("per-conversation composer retention", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("keeps each started conversation's unsent input when switching between them", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-a", title: "Alpha", status: "idle" },
      {
        turns: [persistedTurn({ thread_id: "thread-a", turn_id: "turn-a" })],
      },
    );
    seedThread(
      client,
      { thread_id: "thread-b", title: "Beta", status: "idle" },
      {
        turns: [persistedTurn({ thread_id: "thread-b", turn_id: "turn-b" })],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-a", title: "Alpha", status: "idle" }),
      thread({ thread_id: "thread-b", title: "Beta", status: "idle" }),
    ]);
    renderApp(client);

    await openThread("Alpha");
    const alpha = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(alpha, "unsent alpha");

    await user.click(screen.getByRole("button", { name: "Beta" }));
    const beta = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(beta.textContent).toBe("");
    await user.type(beta, "unsent beta");

    await user.click(screen.getByRole("button", { name: "Alpha" }));
    const restoredAlpha = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(restoredAlpha.textContent).toBe("unsent alpha");

    await user.click(screen.getByRole("button", { name: "Beta" }));
    const restoredBeta = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(restoredBeta.textContent).toBe("unsent beta");
  });

  it("keeps the threadless New Thread draft input across a conversation switch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-1", title: "Auth refactor" }),
    ]);
    seedThread(
      client,
      { thread_id: "thread-1", title: "Auth refactor" },
      { turns: [persistedTurn({ thread_id: "thread-1", turn_id: "turn-1" })] },
    );
    renderApp(client);

    const draft = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(draft, "unsent home draft");

    await openThread("Auth refactor");
    await startNoProjectDraft(user);

    const restored = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(restored.textContent).toBe("unsent home draft");
  });

  it("starts a home draft's first message in the worktree branched from a picked branch", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getProjectRepository.mockResolvedValue({
      is_repository: true,
      remote_url: "git@github.com:o/r.git",
    });
    // The project starts with only its main checkout. The worktree row the
    // host persists with `thread_create` is absent from the first projection,
    // so a stale workspace cache leaves the new thread on an unknown checkout.
    const mainWorkspace = workspaceFixture({
      workspace_id: "ws-main",
      kind: "main",
      branch_name: "main",
      worktree_path: "/work/braid",
      base_branch: null,
    });
    const worktreeWorkspace = workspaceFixture({
      workspace_id: "ws-worktree",
      kind: "worktree",
      status: "active",
      branch_name: "braid/isolated-auth",
      worktree_path: "/worktrees/braid/braid-isolated-auth",
      base_branch: "feature/auth",
    });
    let worktreeCreated = false;
    let releaseMessageSubmit: () => void = () => {};
    const messageSubmitGate = new Promise<void>((resolve) => {
      releaseMessageSubmit = resolve;
    });
    let messageSubmitSettled = false;
    client.http.listWorkspaces.mockImplementation(async () =>
      worktreeCreated ? [mainWorkspace, worktreeWorkspace] : [mainWorkspace],
    );
    const originalSubmit = client.submit.getMockImplementation() as
      | SubmitImplementation
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      const record = asRecord(command);
      if (record?.method === "thread_create") {
        worktreeCreated = true;
        const created = thread({
          thread_id: "thread-worktree",
          project_id: "proj-1",
          workspace_id: "ws-worktree",
          title: "Auth refactor",
        });
        client.store.applyEvent(client.hostId, {
          seq: 99,
          stream_id: client.hostId,
          event: { type: "thread_created", thread: created },
        });
        return {
          command_id: String(record.command_id ?? "cmd-1"),
          status: "accepted",
          data: created,
          error: null,
        };
      }
      if (record?.method === "message_submit") {
        await messageSubmitGate;
        messageSubmitSettled = true;
      }
      return originalSubmit?.(command);
    });
    renderApp(client);

    await screen.findByLabelText("Project");
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const draft = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(draft, "unsent branch draft");

    await user.click(await screen.findByLabelText("Branch"));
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

    await waitFor(() => expect(client.http.listWorkspaces).toHaveBeenCalled());
    const workspaceReadsBeforeStart =
      client.http.listWorkspaces.mock.calls.length;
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

    // The workspace projection has to refetch for the row the host committed
    // with the thread; an unrefreshed list keeps the card on an unknown
    // checkout and hides its Git rows. It refreshes as soon as the create
    // succeeds, not after the first message is accepted.
    await waitFor(() =>
      expect(client.http.listWorkspaces.mock.calls.length).toBeGreaterThan(
        workspaceReadsBeforeStart,
      ),
    );
    expect(messageSubmitSettled).toBe(false);
    releaseMessageSubmit();
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        message: expect.objectContaining({ text: "unsent branch draft" }),
      }),
    );
    await screen.findByRole("heading", { name: "Auth refactor" });

    const panel = await screen.findByTestId("session-context-panel");
    // The push preview only reads once the derived workspace is a real active
    // checkout with a remote, so the read proves the workspace was repaired.
    await waitFor(() =>
      expect(client.http.getPushPreview).toHaveBeenCalledWith("ws-worktree"),
    );
    expect(
      within(panel).getByTestId("session-context-changes"),
    ).toBeInTheDocument();
    expect(within(panel).queryByTestId("session-context-push")).toBeNull();
    expect(within(panel).queryByTestId("session-context-workspace")).toBeNull();
    expect(within(panel).queryByTestId("session-context-branch")).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-base-branch"),
    ).toBeNull();
    expect(
      within(panel).queryByTestId("session-context-workspace-kind"),
    ).toBeNull();
    expect(within(panel).queryByTestId("session-context-worktree")).toBeNull();
  });

  it("moves an empty conversation's typed input into the main-checkout thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const empty = thread({
      thread_id: "thread-empty",
      title: "Empty draft",
      project_id: "proj-1",
    });
    client.http.listThreads.mockResolvedValue([empty]);
    seedThread(client, empty);
    renderApp(client);

    await openThread("Empty draft");
    const composer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "unsent empty thread");

    await user.click(await screen.findByLabelText("Branch"));
    const branchMenu = await screen.findByRole("menu", {
      name: "Branch actions",
    });
    await user.click(
      within(branchMenu).getByRole("menuitem", {
        name: "Start new thread in main checkout",
      }),
    );

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toHaveLength(1),
    );
    await screen.findByRole("heading", { name: "Auth refactor" });
    const moved = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await waitFor(() => expect(moved.textContent).toBe("unsent empty thread"));

    await user.click(
      await screen.findByRole("button", { name: "Empty draft" }),
    );
    const emptied = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await waitFor(() => expect(emptied.textContent).toBe(""));
  });

  it("restores an unsent draft after a full remount and keeps the card's Draft mark", async () => {
    const user = userEvent.setup();
    const seed = (client: FakeClient) => {
      client.store.setHostDescriptor(client.hostId, hostDescriptor());
      seedThread(
        client,
        { thread_id: "thread-a", title: "Alpha", status: "idle" },
        {
          turns: [persistedTurn({ thread_id: "thread-a", turn_id: "turn-a" })],
        },
      );
      client.http.listThreads.mockResolvedValue([
        thread({ thread_id: "thread-a", title: "Alpha", status: "idle" }),
      ]);
    };
    const first = createFakeClient();
    seed(first);
    const mounted = renderApp(first);
    await openThread("Alpha");
    const composer = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(composer, "unsent draft");

    await waitFor(() =>
      expect(
        document.querySelector(
          '[data-thread-card][data-thread-id="thread-a"] [data-thread-run-state="draft"]',
        ),
      ).not.toBeNull(),
    );
    mounted.unmount();

    // A reload keeps the same localStorage but rebuilds the client and store.
    const second = createFakeClient();
    seed(second);
    renderApp(second);
    await openThread("Alpha");
    const restored = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(restored.textContent).toBe("unsent draft");
    expect(
      document.querySelector(
        '[data-thread-card][data-thread-id="thread-a"] [data-thread-run-state="draft"]',
      ),
    ).not.toBeNull();
  });
});
