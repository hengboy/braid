import { createBraidStore } from "@braid/client-runtime";
import type { HostDescriptor, Project, Thread } from "@braid/protocol-ts";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import type { DesktopEnvironment } from "../platform/types";
import { makeHostDescriptor } from "./host-fixtures";

const platformHarness = vi.hoisted(() => ({
  mode: "web" as "tauri" | "web",
  environment: {
    os: "macos",
    arch: "arm64",
    appleSilicon: true,
  } as DesktopEnvironment,
  rejectEnvironment: false,
  missingEnvironment: false,
  getDesktopEnvironment: vi.fn(async () => ({
    os: "macos",
    arch: "arm64",
    appleSilicon: true,
  })),
  getPlatform: vi.fn(async () => ({})),
}));

vi.mock("../platform", () => ({
  get platformMode() {
    return platformHarness.mode;
  },
  getPlatform: platformHarness.getPlatform,
}));

const HOST_ID = "local-host";

type AppClient = Parameters<typeof App>[0]["client"];
type AnyRecord = Record<string, unknown>;

function descriptor(os: string): HostDescriptor {
  return makeHostDescriptor({ host_id: HOST_ID, os });
}

function project(): Project {
  return {
    project_id: "proj-1",
    name: "braid",
    root_path: "/work/braid",
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function createClient(os = "macos"): AppClient {
  const store = createBraidStore();
  store.setHostDescriptor(HOST_ID, descriptor(os));
  const client: AnyRecord = {
    hostId: HOST_ID,
    store,
    submit: vi.fn(async () => ({
      command_id: "cmd-1",
      status: "accepted",
      data: null,
      error: null,
    })),
    subscribeThread: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    http: {
      health: vi.fn(async () => ({
        status: "ok",
        version: "0.1.0",
        protocol_version: 1,
        host_id: HOST_ID,
      })),
      listProjects: vi.fn(async () => [] as Project[]),
      listThreads: vi.fn(async () => []),
      listWorkspaces: vi.fn(async () => []),
      listTurns: vi.fn(async () => []),
      listCheckpoints: vi.fn(async () => []),
      getNoProject: vi.fn(async () => null),
      getBlob: vi.fn(async () => new Blob(["blob"])),
      listFs: vi.fn(async () => ({
        current_path: "/work/braid",
        parent_path: null,
        roots: ["/work/braid"],
        entries: [],
      })),
    },
  };
  return client as unknown as AppClient;
}

function renderApp(client: AppClient) {
  return render(
    <AppProviders>
      <App client={client} />
    </AppProviders>,
  );
}

function shellRoot(container: HTMLElement): HTMLElement {
  const root = container.firstElementChild;
  if (!(root instanceof HTMLElement)) {
    throw new Error("shell root is missing");
  }
  return root;
}

async function sidebar(): Promise<HTMLElement> {
  return screen.findByRole("complementary", { name: /projects/i });
}

function hostActionBar(side: HTMLElement): HTMLElement {
  const bar = side.querySelector("header");
  if (!(bar instanceof HTMLElement)) {
    throw new Error("host action bar is missing");
  }
  return bar;
}

function hasTrafficLightInset(bar: HTMLElement): boolean {
  const attribute = bar.getAttribute("data-traffic-light-inset");
  const style = bar.getAttribute("style") ?? "";
  return (
    attribute !== null ||
    /(?:^|;)\s*padding-left\s*:\s*(?!0\b)[^;]+/i.test(style)
  );
}

function expectNoMacTitlebar(container: HTMLElement): void {
  const root = shellRoot(container);
  expect(root).not.toHaveAttribute("data-titlebar");
  const bar = hostActionBar(sidebarSync());
  expect(bar).not.toHaveAttribute("data-tauri-drag-region");
  expect(hasTrafficLightInset(bar)).toBe(false);
  expect(bar.querySelector("[data-brand-lockup]")).not.toBeNull();
  expect(bar.querySelector("[data-window-title]")).toBeNull();
  const workspace = screen.getByRole("region", { name: "Thread workspace" });
  expect(workspace.querySelector("[data-tauri-drag-region]")).toBeNull();
}

function sidebarSync(): HTMLElement {
  const side = screen.queryByRole("complementary", { name: /projects/i });
  if (!(side instanceof HTMLElement)) {
    throw new Error("sidebar is missing");
  }
  return side;
}

describe("macOS titlebar row", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
    platformHarness.environment = {
      os: "macos",
      arch: "arm64",
      appleSilicon: true,
    };
    platformHarness.rejectEnvironment = false;
    platformHarness.missingEnvironment = false;
    platformHarness.getDesktopEnvironment.mockReset();
    platformHarness.getDesktopEnvironment.mockImplementation(async () => {
      if (platformHarness.rejectEnvironment) {
        throw new Error("desktop environment unavailable");
      }
      return platformHarness.environment;
    });
    platformHarness.getPlatform.mockReset();
    platformHarness.getPlatform.mockImplementation(async () => {
      const platform: AnyRecord = {
        mode: platformHarness.mode,
        getLocalHostEndpoint: vi.fn(async () => ({
          base_url: "http://127.0.0.1:1",
          ws_url: "ws://127.0.0.1:1/ws/rpc",
        })),
        pickDirectory: vi.fn(async () => null),
        openInExternalEditor: vi.fn(async () => undefined),
        revealInFileManager: vi.fn(async () => undefined),
        windowControl: vi.fn(async () => undefined),
        updateTrayBadge: vi.fn(async () => undefined),
        updateTrayMenu: vi.fn(async () => undefined),
        onTrayAction: vi.fn(async () => () => undefined),
      };
      if (!platformHarness.missingEnvironment) {
        platform.getDesktopEnvironment = platformHarness.getDesktopEnvironment;
      }
      return platform;
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("AC-002/AC-003: macOS deep drag regions (sidebar/workspace draft+detail/collapsed strip); header hostless; controls clickable", async () => {
    platformHarness.mode = "tauri";
    const client = createClient("macos");
    // seed a thread so we can assert thread-detail top bar
    client.store.setProjects(HOST_ID, [project()]);
    const seededThread: Thread = {
      thread_id: "t1",
      project_id: "proj-1",
      workspace_id: "ws-1",
      title: "T1",
      status: "idle",
      provider: "codex",
      provider_session_id: null,
      model: "codex-model-1",
      reasoning_effort: "medium",
      permission_mode: "supervised",
      interaction_mode: "normal",
      queue_held: false,
      queued_count: 0,
      last_event_seq: 0,
      updated_at: 2,
    };
    client.store.setThreads(HOST_ID, "proj-1", [seededThread]);
    const view = renderApp(client);
    await sidebar();
    await waitFor(() =>
      expect(shellRoot(view.container)).toHaveAttribute(
        "data-titlebar",
        "macos",
      ),
    );

    const bar = hostActionBar(sidebarSync());
    expect(bar).toHaveAttribute("data-tauri-drag-region", "deep");
    expect(hasTrafficLightInset(bar)).toBe(true);
    // The first row keeps a static Braid logo + wordmark lockup at the leading
    // edge, drops the centered window title and keeps only the collapse
    // control at the trailing edge.
    const brandLockup = bar.querySelector("[data-brand-lockup]");
    if (!(brandLockup instanceof HTMLElement)) {
      throw new Error("brand lockup is missing");
    }
    expect(brandLockup.querySelector("[data-brand-mark]")).not.toBeNull();
    expect(within(brandLockup).getByText("Braid")).toBeInTheDocument();
    expect(brandLockup.closest("button,a,[role='button']")).toBeNull();
    expect(brandLockup.querySelector("button,a,[role='button']")).toBeNull();
    expect(bar.querySelector("[data-window-title]")).toBeNull();
    // The brand lockup is display-only: collapse is the row's only button,
    // and there is no version or update badge in the first row.
    expect(bar.querySelectorAll("button")).toHaveLength(1);
    expect(bar.querySelector("a, [role='button'], [role='menu']")).toBeNull();
    expect(within(bar).queryByText(/v\d+\.\d+/)).not.toBeInTheDocument();
    const collapseButton = within(bar).getByRole("button", {
      name: "Collapse sidebar",
    });
    expect(
      brandLockup.compareDocumentPosition(collapseButton) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      within(bar).queryByRole("button", { name: "Search threads" }),
    ).toBeNull();
    // The search entry now sits full-width below the header in the sidebar.
    expect(
      within(sidebarSync()).getByRole("button", { name: "Search threads" }),
    ).toBeInTheDocument();
    // AC-003 no host capsule/readiness dot/badge/switcher in header
    expect(within(bar).queryByText("Local Host")).not.toBeInTheDocument();
    expect(
      within(bar).queryByTestId("host-readiness-dot"),
    ).not.toBeInTheDocument();
    expect(
      within(bar).queryByRole("button", { name: /switch host:/i }),
    ).not.toBeInTheDocument();
    for (const control of bar.querySelectorAll(
      "button,a,input,[role='button']",
    )) {
      expect(control).not.toHaveAttribute("data-tauri-drag-region");
    }
    // History navigation is keyboard-only; the sidebar footer has no history
    // buttons, so neither the footer nor the header offers Back/Forward.
    expect(
      within(sidebarSync()).queryByRole("button", { name: "Back" }),
    ).toBeNull();
    expect(
      within(sidebarSync()).queryByRole("button", { name: "Forward" }),
    ).toBeNull();
    expect(within(bar).queryByRole("button", { name: "Back" })).toBeNull();
    expect(within(bar).queryByRole("button", { name: "Forward" })).toBeNull();

    // draft workspace top bar drag region
    const ws = screen.getByRole("region", { name: "Thread workspace" });
    expect(ws.querySelector('[data-tauri-drag-region="deep"]')).not.toBeNull();

    // thread detail top bar drag region + controls clickable
    const threadBtn = within(sidebarSync()).getByRole("button", {
      name: "T1",
    });
    threadBtn.click();
    const workspace = screen.getByRole("region", { name: "Thread workspace" });
    await waitFor(() =>
      expect(
        within(workspace).getByRole("heading", { name: "T1" }),
      ).toBeInTheDocument(),
    );
    const detailBars = workspace.querySelectorAll(
      '[data-tauri-drag-region="deep"]',
    );
    expect(detailBars.length).toBeGreaterThan(0);
    // interactive controls in thread detail top bar remain clickable (no drag attr)
    for (const control of workspace.querySelectorAll(
      "button,a,input,[role='button']",
    )) {
      expect(control).not.toHaveAttribute("data-tauri-drag-region");
    }
    screen.getByRole("button", { name: "Session context" }).click(); // handler wired
    const rename = screen.getByRole("button", { name: /rename thread/i });
    rename.click();

    // collapsed-sidebar strip drag region
    cleanup();
    const c2 = createClient("macos");
    c2.store.setPreferences({ layout: { sidebarCollapsed: true } });
    const v2 = renderApp(c2);
    await waitFor(() =>
      expect(shellRoot(v2.container)).toHaveAttribute("data-titlebar", "macos"),
    );
    const collapsedStrip =
      v2.container.querySelector('[data-testid="collapsed-sidebar-strip"]') ??
      v2.container.querySelector("[data-collapsed-strip]");
    // collapsed strip must carry deep drag region
    const allDeep = Array.from(
      v2.container.querySelectorAll('[data-tauri-drag-region="deep"]'),
    );
    expect(allDeep.length).toBeGreaterThan(0);
    // and no interactive control inside it carries drag region
    const strip =
      collapsedStrip ??
      allDeep.find((el) =>
        el.querySelector('button[aria-label="Show sidebar"]'),
      ) ??
      null;
    expect(strip).not.toBeNull();
    for (const control of (strip as Element).querySelectorAll(
      "button,a,input,[role='button']",
    )) {
      expect(control).not.toHaveAttribute("data-tauri-drag-region");
    }
  });

  it("AC-002: the shell's reported `macos` OS value enables the window drag regions", async () => {
    platformHarness.mode = "tauri";
    platformHarness.environment = {
      os: "macos",
      arch: "arm64",
      appleSilicon: true,
    };
    const view = renderApp(createClient("macos"));
    await sidebar();
    await waitFor(() =>
      expect(shellRoot(view.container)).toHaveAttribute(
        "data-titlebar",
        "macos",
      ),
    );

    expect(hostActionBar(sidebarSync())).toHaveAttribute(
      "data-tauri-drag-region",
      "deep",
    );
    const workspace = screen.getByRole("region", { name: "Thread workspace" });
    expect(
      workspace.querySelector('[data-tauri-drag-region="deep"]'),
    ).not.toBeNull();
  });

  it("AC-020: non-macOS Tauri keeps native chrome", async () => {
    platformHarness.mode = "tauri";
    platformHarness.environment = {
      os: "linux",
      arch: "x86_64",
      appleSilicon: false,
    };
    const view = renderApp(createClient("linux"));
    await sidebar();

    expectNoMacTitlebar(view.container);
  });

  it("AC-020: browser mode keeps native chrome even when the host reports macOS", async () => {
    platformHarness.mode = "web";
    const view = renderApp(createClient("macos"));
    await sidebar();

    expectNoMacTitlebar(view.container);
  });

  it("AC-019: a rejected environment read leaves no titlebar state", async () => {
    platformHarness.mode = "tauri";
    platformHarness.rejectEnvironment = true;
    const view = renderApp(createClient("macos"));
    await sidebar();
    await waitFor(() =>
      expect(platformHarness.getDesktopEnvironment).toHaveBeenCalled(),
    );

    expectNoMacTitlebar(view.container);
  });

  it("AC-019: a missing environment method leaves no titlebar state", async () => {
    platformHarness.mode = "tauri";
    platformHarness.missingEnvironment = true;
    const view = renderApp(createClient("macos"));
    await sidebar();
    await waitFor(() => expect(platformHarness.getPlatform).toHaveBeenCalled());

    expectNoMacTitlebar(view.container);
  });
});
