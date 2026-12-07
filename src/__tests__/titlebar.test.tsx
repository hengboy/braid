import { createBraidStore } from "@braid/client-runtime";
import type { HostDescriptor, Project } from "@braid/protocol-ts";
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

const platformHarness = vi.hoisted(() => ({
  mode: "web" as "tauri" | "web",
  environment: {
    os: "darwin",
    arch: "arm64",
    appleSilicon: true,
  } as DesktopEnvironment,
  rejectEnvironment: false,
  missingEnvironment: false,
  getDesktopEnvironment: vi.fn(async () => ({
    os: "darwin",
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
  return {
    host_id: HOST_ID,
    display_name: "Local Host",
    kind: "local_embedded",
    os,
    arch: "arm64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: 1,
    available_providers: [],
    capabilities: {
      supports_pty: false,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: false,
      supports_attachments: false,
      max_attachment_bytes: 0,
      supports_sdk_bridge: false,
      supports_remote_fs: false,
      supports_diagnostics: false,
      supports_pr_sync: false,
      supports_handoff: false,
      supports_issue_sync: false,
    },
  };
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

function createClient(os = "darwin"): AppClient {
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
  const home = within(side).getByRole("button", { name: "Braid home" });
  const bar = home.closest("header") ?? home.parentElement;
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
      os: "darwin",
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

  it("AC-019: Tauri macOS puts the host action bar in an inset drag region", async () => {
    platformHarness.mode = "tauri";
    const view = renderApp(createClient("darwin"));
    await sidebar();

    await waitFor(() =>
      expect(shellRoot(view.container)).toHaveAttribute(
        "data-titlebar",
        "macos",
      ),
    );
    expect(platformHarness.getDesktopEnvironment).toHaveBeenCalled();

    const bar = hostActionBar(sidebarSync());
    expect(bar).toHaveAttribute("data-tauri-drag-region");
    expect(hasTrafficLightInset(bar)).toBe(true);
    expect(
      within(bar).getByRole("button", { name: "Braid home" }),
    ).toBeEnabled();
    expect(
      within(bar).getByRole("button", { name: "Back" }),
    ).toBeInTheDocument();
    expect(
      within(bar).getByRole("button", { name: "Forward" }),
    ).toBeInTheDocument();
    expect(within(bar).getByText("Local Host")).toBeInTheDocument();
    for (const control of bar.querySelectorAll(
      "button,a,input,[role='button']",
    )) {
      expect(control).not.toHaveAttribute("data-tauri-drag-region");
    }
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

  it("AC-020: browser mode keeps native chrome even with a darwin descriptor", async () => {
    platformHarness.mode = "web";
    const view = renderApp(createClient("darwin"));
    await sidebar();

    expectNoMacTitlebar(view.container);
  });

  it("AC-019: a rejected environment read leaves no titlebar state", async () => {
    platformHarness.mode = "tauri";
    platformHarness.rejectEnvironment = true;
    const view = renderApp(createClient("darwin"));
    await sidebar();
    await waitFor(() =>
      expect(platformHarness.getDesktopEnvironment).toHaveBeenCalled(),
    );

    expectNoMacTitlebar(view.container);
  });

  it("AC-019: a missing environment method leaves no titlebar state", async () => {
    platformHarness.mode = "tauri";
    platformHarness.missingEnvironment = true;
    const view = renderApp(createClient("darwin"));
    await sidebar();
    await waitFor(() => expect(platformHarness.getPlatform).toHaveBeenCalled());

    expectNoMacTitlebar(view.container);
  });
});
