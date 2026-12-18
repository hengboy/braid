import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentLogo } from "../components/agentic/agent-logo";
import type { FakeClient } from "./support/app-flow-harness";
import {
  chooseSource,
  createBootstrapHarness,
  createFakeClient,
  expectSourcesModal,
  hostDescriptor,
  importWorkbench,
  openSourcesModal,
  platformHarness,
  project,
  renderApp,
  seedThread,
  snapshotFor,
  startNewProject,
  startNoProjectDraft,
  thread,
  turn,
} from "./support/app-flow-harness";

describe("relative activity labels", () => {
  it("formats every boundary bucket with local-time dates", async () => {
    // A dynamic import keeps this module loadable while the helper is still
    // missing; an absent named export becomes the intended assertion failure.
    const { formatRelativeActivity } = (await import(
      "../features/thread/ThreadListColumn"
    )) as unknown as {
      formatRelativeActivity: (updatedAt: number, nowMs: number) => string;
    };
    expect(typeof formatRelativeActivity).toBe("function");

    const now = new Date(2026, 0, 15, 12, 0, 0).getTime();
    const at = (
      year: number,
      month: number,
      day: number,
      hour = 12,
      minute = 0,
    ) => new Date(year, month, day, hour, minute, 0).getTime();

    expect(formatRelativeActivity(0, now)).toBe("");
    expect(formatRelativeActivity(-1, now)).toBe("");
    expect(formatRelativeActivity(now + 30_000, now)).toBe("now");
    expect(formatRelativeActivity(now - 59_999, now)).toBe("now");
    expect(formatRelativeActivity(now - 60_000, now)).toBe("1m");
    expect(formatRelativeActivity(now - 5 * 60_000, now)).toBe("5m");
    expect(formatRelativeActivity(now - 3 * 3_600_000, now)).toBe("3h");
    expect(formatRelativeActivity(now - 2 * 86_400_000, now)).toBe("2d");
    expect(formatRelativeActivity(now - 6 * 86_400_000, now)).toBe("6d");
    expect(formatRelativeActivity(at(2026, 0, 5), at(2026, 0, 15))).toBe(
      "Jan 5",
    );
    expect(formatRelativeActivity(at(2025, 11, 31), at(2026, 0, 15))).toBe(
      "Dec 31, 2025",
    );
  });
});

describe("desktop bootstrap and per-host event isolation", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    document.getElementById("root")?.remove();
    vi.doUnmock("../platform");
    vi.doUnmock("react-dom/client");
    vi.doUnmock("@braid/client-runtime");
  });

  it("bootstrap_renders_local_workbench_before_a_hanging_remote_start", async () => {
    const h = createBootstrapHarness("hanging");
    await importWorkbench(h);

    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    expect(h.startSettled).toBe(false);
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
  });

  it("inactive_remote_events_only_mutate_the_remote_host_slice", async () => {
    const h = createBootstrapHarness("immediate");
    await importWorkbench(h);
    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    const store =
      h.stores.find(
        (candidate) => candidate.getState().hosts["local-host"]?.descriptor,
      ) ?? h.stores[0];
    expect(store).toBeDefined();
    const localBefore = JSON.stringify(
      store.getState().hosts["local-host"]?.threads ?? [],
    );

    act(() => {
      h.emit("remote-1", {
        seq: 7,
        stream_id: "thread:remote-thread",
        event: {
          type: "thread_updated",
          thread: thread({
            thread_id: "remote-thread",
            title: "Remote thread",
          }),
        },
      });
      h.emit("remote-1", {
        seq: 8,
        stream_id: "thread:remote-thread",
        event: {
          type: "turn_completed",
          turn: turn({
            thread_id: "remote-thread",
            turn_id: "remote-turn",
            status: "completed",
          }),
        },
      });
    });

    await vi.waitFor(() => {
      const remote = store.getState().hosts["remote-1"];
      expect(remote?.threads.some((t) => t.thread_id === "remote-thread")).toBe(
        true,
      );
      expect(
        remote?.turnsByThread["remote-thread"]?.some(
          (t) => t.turn_id === "remote-turn",
        ),
      ).toBe(true);
    });
    expect(
      JSON.stringify(store.getState().hosts["local-host"]?.threads ?? []),
    ).toBe(localBefore);
  });

  it("subscribe_thread_applies_its_snapshot_only_once", async () => {
    const h = createBootstrapHarness("immediate");
    await importWorkbench(h);
    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    const store =
      h.stores.find(
        (candidate) => candidate.getState().hosts["local-host"]?.descriptor,
      ) ?? h.stores[0];
    expect(store).toBeDefined();
    act(() => {
      store.setProjects("local-host", [project()]);
      store.applySnapshot(
        "local-host",
        "local-thread",
        snapshotFor(
          thread({ thread_id: "local-thread", title: "Local thread" }),
        ),
      );
    });
    const applySnapshot = vi.spyOn(store, "applySnapshot");
    const button = screen
      .getAllByRole("button")
      .find(
        (candidate) => candidate.getAttribute("aria-label") === "Local thread",
      );
    if (!button) {
      throw new Error("missing Local thread button for subscription");
    }
    fireEvent.click(button);

    await vi.waitFor(() => expect(applySnapshot).toHaveBeenCalled());
    await Promise.resolve();
    await Promise.resolve();
    expect(
      applySnapshot.mock.calls.filter(
        ([hostId, threadId]: [string, string, ...unknown[]]) =>
          hostId === "local-host" && threadId === "local-thread",
      ),
    ).toHaveLength(1);
  });

  it("replacing_and_removing_a_remote_host_disposes_its_old_listeners", async () => {
    const h = createBootstrapHarness("immediate");
    await importWorkbench(h);
    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });
    const countStatus = () =>
      h.unsubscribes.filter(
        (entry) => entry.hostId === "remote-1" && entry.kind === "status",
      ).length;

    const before = countStatus();
    act(() => {
      h.manager?.replaceRemote();
    });
    await vi.waitFor(() => expect(countStatus()).toBeGreaterThan(before));

    const afterReplace = countStatus();
    act(() => {
      h.manager?.removeRemote();
    });
    await vi.waitFor(() => expect(countStatus()).toBeGreaterThan(afterReplace));
  });
});

describe("brand marks and provider health indicators", () => {
  function CodexPair({ showFirst }: { showFirst: boolean }) {
    return (
      <div>
        {showFirst ? <AgentLogo providerId="codex" labeled /> : null}
        <AgentLogo providerId="codex" labeled />
      </div>
    );
  }

  function codexMarks(container: HTMLElement): Element[] {
    return Array.from(container.querySelectorAll('[data-agent-logo="codex"]'));
  }

  function gradientId(mark: Element): string | null {
    return mark.outerHTML.match(/url\(#([^)]+)\)/)?.[1] ?? null;
  }

  function normalizedOffset(value: string | null): string | null {
    if (value === "0") return "0%";
    if (value === "0.5") return "50%";
    if (value === "1") return "100%";
    return value;
  }

  it("Codex mark uses cloud prompt path and three-stop unique gradient", () => {
    const view = render(<CodexPair showFirst />);
    const marks = codexMarks(view.container);
    const first = marks[0];
    const second = marks[1];
    if (!first || !second) {
      throw new Error("two concurrent Codex marks expected");
    }
    expect(marks).toHaveLength(2);
    const path = first.querySelector("path");
    const shape = path?.getAttribute("d") ?? "";
    expect(shape).toContain("l1.694 2.965-1.688 2.848");
    expect(shape).toContain("h4.848");
    const stops = Array.from(first.querySelectorAll("stop"));
    expect(stops).toHaveLength(3);
    expect(
      stops.map((stop) => normalizedOffset(stop.getAttribute("offset"))),
    ).toEqual(["0%", "50%", "100%"]);
    expect(
      stops.map((stop) =>
        (
          stop.getAttribute("stop-color") ??
          stop.getAttribute("style") ??
          ""
        ).toUpperCase(),
      ),
    ).toEqual(["#B1A7FF", "#7A9DFF", "#5B6BFF"]);
    const firstId = gradientId(first);
    const secondId = gradientId(second);
    expect(firstId).toBeTruthy();
    expect(secondId).toBeTruthy();
    expect(firstId).not.toBe(secondId);
    view.rerender(<CodexPair showFirst={false} />);
    const survivors = codexMarks(view.container);
    const survivor = survivors[0];
    if (!survivor) {
      throw new Error("remaining Codex mark missing");
    }
    expect(survivors).toHaveLength(1);
    const remainingId = gradientId(survivor);
    expect(remainingId).toBe(secondId);
    expect(
      remainingId ? document.getElementById(remainingId) : null,
    ).not.toBeNull();
  });

  it("Antigravity mark masks the official arch and lights it with blobs", () => {
    const view = render(
      <>
        <AgentLogo providerId="antigravity" labeled />
        <AgentLogo providerId="antigravity" labeled />
      </>,
    );
    const marks = Array.from(
      view.container.querySelectorAll('[data-agent-logo="antigravity"]'),
    );
    expect(marks).toHaveLength(2);

    for (const mark of marks) {
      expect(mark).toHaveAttribute("role", "img");
      expect(mark).toHaveAttribute("aria-label", "Antigravity");
    }

    const [first, second] = marks;
    if (!first || !second) throw new Error("two Antigravity marks expected");
    const arch = first.querySelector("mask path")?.getAttribute("d") ?? "";
    expect(arch.startsWith("M20.19 20.61")).toBe(true);
    expect(arch.trim().endsWith("Z")).toBe(true);

    const filters = Array.from(first.querySelectorAll("filter feGaussianBlur"));
    expect(filters).toHaveLength(6);
    expect(filters.map((blur) => blur.getAttribute("stdDeviation"))).toEqual([
      "18.8078",
      "15.9884",
      "13.7698",
      "12.297",
      "9.29385",
      "11.5027",
    ]);

    const blobFills = Array.from(first.querySelectorAll("g[filter] > *")).map(
      (shape) => shape.getAttribute("fill"),
    );
    expect(blobFills).toEqual([
      "#FC413D",
      "#00B95C",
      "#FBBC04",
      "#3186FF",
      "#FC413D",
      "#FFEE48",
    ]);

    const maskId = (element: Element) =>
      element
        .querySelector("g[mask]")
        ?.getAttribute("mask")
        ?.match(/url\(#([^)]+)\)/)?.[1] ?? null;
    expect(maskId(first)).toBeTruthy();
    expect(maskId(second)).toBeTruthy();
    expect(maskId(first)).not.toBe(maskId(second));

    view.rerender(<AgentLogo providerId="antigravity" labeled />);
    const survivor = view.container.querySelector(
      '[data-agent-logo="antigravity"]',
    );
    expect(survivor).not.toBeNull();
    const survivorMask = survivor ? maskId(survivor) : null;
    expect(
      survivorMask ? document.getElementById(survivorMask) : null,
    ).not.toBeNull();
  });

  it("Claude mark uses terracotta fill with labeled image role", () => {
    const view = render(<AgentLogo providerId="claude" labeled />);
    const mark = view.container.querySelector('[data-agent-logo="claude"]');
    if (!(mark instanceof Element)) {
      throw new Error("Claude mark missing");
    }
    expect(mark).toHaveAttribute("role", "img");
    expect(mark).toHaveAttribute("aria-label", "Claude");
    const path = mark.querySelector("path");
    const fill =
      path?.getAttribute("fill") ??
      mark.getAttribute("fill") ??
      path?.getAttribute("style") ??
      mark.getAttribute("style") ??
      "";
    expect(fill.toUpperCase()).toContain("#D97757");
  });

  it("recognized ACP agent brands render distinct inline marks", () => {
    const cases = [
      ["gemini-cli", "gemini", "Gemini"],
      ["cursor-agent", "cursor", "Cursor"],
      ["qwen-code", "qwen", "Qwen"],
      ["kimi-cli", "kimi", "Kimi"],
      ["github-copilot", "copilot", "GitHub Copilot"],
      ["amp", "amp", "Amp"],
      ["cline", "cline", "Cline"],
      ["windsurf", "windsurf", "Windsurf"],
      ["zed", "zed", "Zed"],
      ["trae", "trae", "Trae"],
    ] as const;
    const shapes = new Set<string>();
    for (const [providerId, brand, name] of cases) {
      const view = render(<AgentLogo providerId={providerId} labeled />);
      const mark = view.container.querySelector(`[data-agent-logo="${brand}"]`);
      expect(
        mark,
        `${providerId} must render the ${brand} mark`,
      ).not.toBeNull();
      if (!(mark instanceof Element)) {
        throw new Error(`${providerId} mark missing`);
      }
      expect(mark).toHaveAttribute("role", "img");
      expect(mark).toHaveAttribute("aria-label", name);
      const path = mark.querySelector("path");
      const shape = path?.getAttribute("d") ?? "";
      expect(shape.length).toBeGreaterThan(20);
      expect(path?.getAttribute("fill")).toBe("currentColor");
      shapes.add(shape);
      view.unmount();
    }
    expect(shapes.size).toBe(cases.length);

    const fallback = render(<AgentLogo providerId="acp-unknown" labeled />);
    const generic = fallback.container.querySelector(
      '[data-agent-logo="generic"]',
    );
    expect(generic).toHaveAttribute("aria-label", "Agent");
  });

  it("monochrome keeps coloured marks on currentColor", () => {
    const view = render(
      <>
        <AgentLogo providerId="codex" labeled monochrome />
        <AgentLogo providerId="claude" labeled monochrome />
      </>,
    );
    const codex = view.container.querySelector('[data-agent-logo="codex"]');
    if (!(codex instanceof Element)) {
      throw new Error("Codex mark missing");
    }
    expect(codex.querySelector("linearGradient")).toBeNull();
    expect(codex.querySelector("path")?.getAttribute("fill")).toBe(
      "currentColor",
    );
    const claude = view.container.querySelector('[data-agent-logo="claude"]');
    expect(claude?.querySelector("path")?.getAttribute("fill")).toBe(
      "currentColor",
    );
  });

  it("unauthenticated and error agents show a health error indicator", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const needsLogin = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    const broken = descriptor.available_providers.find(
      (provider) => provider.provider_id === "claude",
    );
    if (!needsLogin || !broken) {
      throw new Error("fixture providers missing");
    }
    needsLogin.display_name = "Needs Login";
    needsLogin.health = { status: "unauthenticated", detail: null };
    broken.display_name = "Broken Claude";
    broken.health = { status: "error", detail: null };
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client);
    renderApp(client);
    await user.click(await screen.findByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    for (const name of ["Needs Login", "Broken Claude"]) {
      const row = within(agents).getByRole("option", { name });
      expect(row.querySelector('[data-agent-health="error"]')).not.toBeNull();
      expect(row.querySelector("[data-agent-logo]")).not.toBeNull();
    }
  });
});

describe("Step 4 unified Add Project modal entries and Sources navigation", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  function projectClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    return client;
  }

  function sidebarAdd(): Promise<HTMLElement> {
    return screen
      .findByRole("complementary", { name: /projects/i })
      .then((navigation) =>
        within(navigation).findByRole("button", { name: "Add project" }),
      );
  }

  it("home empty-state Choose project reaches Sources through the picker", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);

    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    await user.click(
      await within(workspace).findByRole("button", { name: "Choose project" }),
    );
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    const newProject = within(picker).getByRole("option", {
      name: "New project",
    });
    expect(newProject).toBeInTheDocument();
    await user.click(newProject);

    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    expectSourcesModal(dialog);
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );
    expect(
      within(dialog).queryByRole("textbox", { name: "Directory path" }),
    ).toBeNull();
  });

  it("composer project dropdown New Project opens the same Sources modal", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    renderApp(client);
    await startNoProjectDraft(user);
    const trigger = await screen.findByRole("button", { name: /^project$/i });
    await user.click(trigger);
    const listbox = await screen.findByRole("listbox");
    await user.click(
      within(listbox).getByRole("option", { name: /^New Project$/i }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Add project" });
    expectSourcesModal(dialog);
  });

  it("Sources filters, arrow-highlights, Enter activates and Escape closes", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    renderApp(client);
    const dialog = await openSourcesModal(user, await sidebarAdd());
    const search = within(dialog).getByRole("combobox", {
      name: "Search sources",
    });

    await user.type(search, "Local");
    expect(
      within(dialog).getByRole("option", { name: "Local folder" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("option", { name: "New project" }),
    ).toBeNull();

    await user.clear(search);
    expectSourcesModal(dialog);
    const local = within(dialog).getByRole("option", { name: "Local folder" });
    fireEvent.keyDown(search, { key: "ArrowDown" });
    await waitFor(() => expect(local).toHaveAttribute("aria-selected", "true"));
    fireEvent.keyDown(search, { key: "ArrowUp" });
    await waitFor(() =>
      expect(
        within(dialog).getByRole("option", { name: "New project" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    await user.keyboard("{Enter}");
    expect(
      await within(dialog).findByRole("heading", { name: "New project" }),
    ).toBeInTheDocument();

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    expect(
      await openSourcesModal(user, await sidebarAdd()),
    ).toBeInTheDocument();
  });
});

describe("Step 4 New project view states and submission", () => {
  const DEFAULT_PARENT = "/Users/dev/BraidProjects";

  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  function projectClient(): FakeClient {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    return client;
  }

  async function openCreateView(
    user: ReturnType<typeof userEvent.setup>,
    client: FakeClient,
  ): Promise<HTMLElement> {
    renderApp(client);
    const navigation = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    const dialog = await openSourcesModal(
      user,
      within(navigation).getByRole("button", { name: "Add project" }),
    );
    await startNewProject(user, dialog);
    return dialog;
  }

  it("probes defaults once and shows live preview,parent override and both back paths", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    const dialog = await openCreateView(user, client);

    await waitFor(() =>
      expect(client.http.getProjectDefaults).toHaveBeenCalledTimes(1),
    );
    expect(dialog).toHaveTextContent(`Goes in ${DEFAULT_PARENT}`);
    const create = within(dialog).getByRole("button", { name: "Create" });
    expect(create).toBeDisabled();

    const nameInput = within(dialog).getByRole("textbox", {
      name: "Project name",
    });
    await user.type(nameInput, "t3-ui-demo");
    expect(
      within(dialog).getByRole("heading", { name: "t3-ui-demo" }),
    ).toBeInTheDocument();
    expect(dialog).toHaveTextContent(`Creates ${DEFAULT_PARENT}/t3-ui-demo`);
    expect(create).toBeEnabled();

    await user.click(
      within(dialog).getByRole("button", { name: "Change parent directory" }),
    );
    const parentInput = within(dialog).getByRole("textbox", {
      name: "Parent directory",
    });
    await user.clear(parentInput);
    await user.type(parentInput, "/Users/dev/Work");
    expect(dialog).toHaveTextContent("Creates /Users/dev/Work/t3-ui-demo");

    await user.clear(nameInput);
    await user.type(nameInput, "{Backspace}");
    expectSourcesModal(dialog);

    await chooseSource(user, dialog, "New project");
    await user.click(
      within(dialog).getByRole("button", { name: "Back to sources" }),
    );
    expectSourcesModal(dialog);
  });

  it("null default prompts for a parent and keeps Create disabled until parent and name are set", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    client.http.getProjectDefaults.mockResolvedValue({
      default_projects_dir: null,
    });
    const dialog = await openCreateView(user, client);
    const create = within(dialog).getByRole("button", { name: "Create" });

    expect(dialog).toHaveTextContent(/choose a parent directory/i);
    expect(create).toBeDisabled();
    await user.type(
      within(dialog).getByRole("textbox", { name: "Project name" }),
      "t3-ui-demo",
    );
    expect(create).toBeDisabled();

    await user.click(
      within(dialog).getByRole("button", { name: "Change parent directory" }),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Parent directory" }),
      "/Users/dev/Work",
    );
    expect(dialog).toHaveTextContent("Creates /Users/dev/Work/t3-ui-demo");
    expect(create).toBeEnabled();
  });

  it.each([404, 405])(
    "defaults status %i keeps Create disabled while Add existing project stays usable",
    async (status) => {
      const user = userEvent.setup();
      const client = projectClient();
      client.http.getProjectDefaults.mockRejectedValue(
        new Error(`${status} projects defaults unavailable`),
      );
      const dialog = await openCreateView(user, client);

      expect(await within(dialog).findByRole("status")).toHaveTextContent(
        /unsupported|not supported/i,
      );
      const create = within(dialog).getByRole("button", { name: "Create" });
      await user.type(
        within(dialog).getByRole("textbox", { name: "Project name" }),
        "t3-ui-demo",
      );
      expect(create).toBeDisabled();

      const options = within(dialog).getByRole("group", { name: "Options" });
      await user.click(
        within(options).getByRole("button", { name: "Add existing project" }),
      );
      expect(
        await within(dialog).findByRole("heading", {
          name: "Add existing project",
        }),
      ).toBeInTheDocument();
    },
  );

  it("Create calls initProject with name and effective parent, closes and selects the project", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    const dialog = await openCreateView(user, client);
    await waitFor(() =>
      expect(client.http.getProjectDefaults).toHaveBeenCalledTimes(1),
    );
    await user.type(
      within(dialog).getByRole("textbox", { name: "Project name" }),
      "t3-ui-demo",
    );
    await user.click(within(dialog).getByRole("button", { name: "Create" }));

    await waitFor(() =>
      expect(client.http.initProject).toHaveBeenCalledWith({
        name: "t3-ui-demo",
        parent_dir: DEFAULT_PARENT,
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Add project" })).toBeNull(),
    );
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    await user.click(
      within(sidebar).getByRole("button", { name: "Project filter" }),
    );
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    expect(
      await within(filter).findByRole("option", { name: "t3-ui-demo" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /^project$/i }),
    ).toHaveTextContent("t3-ui-demo");
  });

  it("Enter submits the same initProject payload", async () => {
    const user = userEvent.setup();
    const client = projectClient();
    const dialog = await openCreateView(user, client);
    const nameInput = within(dialog).getByRole("textbox", {
      name: "Project name",
    });
    await user.type(nameInput, "t3-ui-demo{Enter}");

    await waitFor(() =>
      expect(client.http.initProject).toHaveBeenCalledWith({
        name: "t3-ui-demo",
        parent_dir: DEFAULT_PARENT,
      }),
    );
  });

  it.each([400, 403, 409, 404, 405, 500])(
    "initProject status %i keeps the modal open, shows the message verbatim and preserves store state",
    async (status) => {
      const user = userEvent.setup();
      const client = projectClient();
      const message = `${status}: backend rejected the new project`;
      client.http.initProject.mockRejectedValueOnce(new Error(message));
      const dialog = await openCreateView(user, client);
      await user.type(
        within(dialog).getByRole("textbox", { name: "Project name" }),
        "t3-ui-demo",
      );
      await user.click(within(dialog).getByRole("button", { name: "Create" }));

      expect(await within(dialog).findByRole("alert")).toHaveTextContent(
        message,
      );
      expect(screen.getByRole("dialog", { name: "Add project" })).toBe(dialog);
      // A rejection never adopts the project: the store keeps only the seeded
      // project, so neither the registered row nor the selection changes.
      await waitFor(() =>
        expect(client.store.getState().hosts[client.hostId]?.projects).toEqual([
          expect.objectContaining({ project_id: "proj-1", name: "braid" }),
        ]),
      );
    },
  );
});
