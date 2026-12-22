import type {
  HostDescriptor,
  ProviderQuotaSnapshot,
  ProviderQuotasResponse,
  ProviderQuotaWindow,
} from "@braid/protocol-ts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  fireEvent,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  compactQuotaSummary,
  compactQuotaWindowLabel,
  compactQuotaWindows,
  formatNextRefreshClock,
  formatQuotaPlan,
  quotaLastUpdatedAge,
  quotaPickerHasDetails,
  quotaPickerPlanLabel,
  quotaPickerStaleInlineNote,
  quotaStaleNote,
  quotaStaleWarningCopy,
  quotaTone,
  useProviderQuotas,
} from "../features/provider-quota";
import { type Translate, translate } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  dispatched,
  type FakeClient,
  HOST_ID,
  hostDescriptor,
  project,
  providerSummary,
  renderApp,
  seedThread,
} from "./support/app-flow-harness";

type User = ReturnType<typeof userEvent.setup>;

beforeEach(() => {
  localStorage.clear();
});

afterEach(() => {
  vi.restoreAllMocks();
});

function quotaDescriptor(
  kind: HostDescriptor["kind"] = "local_embedded",
): HostDescriptor {
  const base = hostDescriptor();
  for (const provider of base.available_providers) {
    if (provider.provider_id === "claude") {
      provider.display_name = "Claude Code";
    } else if (provider.provider_id === "codex") {
      provider.display_name = "Codex";
    } else if (provider.provider_id === "opencode") {
      provider.display_name = "OpenCode";
    }
  }
  const antigravity = providerSummary("antigravity");
  antigravity.display_name = "Antigravity";
  return makeHostDescriptor({
    host_id: HOST_ID,
    kind,
    available_providers: [
      ...base.available_providers.filter(
        (provider) => provider.provider_id !== "acp-custom",
      ),
      antigravity,
    ],
  });
}

function windowFixture(window: ProviderQuotaWindow): ProviderQuotaWindow {
  return window;
}

function snapshotFixture(
  snapshot: Pick<
    ProviderQuotaSnapshot,
    "provider_id" | "display_name" | "status"
  > &
    Partial<ProviderQuotaSnapshot>,
): ProviderQuotaSnapshot {
  return {
    source: `${snapshot.provider_id} quota source`,
    groups: [],
    stale: false,
    consecutive_failures: 0,
    ...snapshot,
  };
}

function baseSnapshots(nowMs: number): ProviderQuotaSnapshot[] {
  return [
    snapshotFixture({
      provider_id: "claude",
      display_name: "Claude Code",
      status: "api_key_only",
      source: "claude -p /usage",
      message: "Claude CLI is configured with an API key",
      updated_at: nowMs - 30_000,
    }),
    snapshotFixture({
      provider_id: "codex",
      display_name: "Codex",
      status: "ready",
      plan: "Plus",
      source: "codex app-server account/rateLimits/read",
      groups: [
        {
          id: "codex",
          name: "Codex",
          windows: [
            windowFixture({
              id: "5h",
              window_minutes: 300,
              remaining_percent: 84,
              used_percent: 16,
              resets_at: Math.floor((nowMs + 3_600_000) / 1000),
            }),
            windowFixture({
              id: "weekly",
              window_minutes: 10_080,
              remaining_percent: 78,
              used_percent: 22,
              reset_text: "Mon 9:00",
            }),
          ],
        },
      ],
      raw_output: "raw-codex-quota-output",
      duration_ms: 123,
      exit_code: 0,
      updated_at: nowMs - 120_000,
      last_attempt_at: nowMs - 30_000,
    }),
    snapshotFixture({
      provider_id: "opencode",
      display_name: "OpenCode",
      status: "unsupported",
      source: "opencode",
      message: "no official quota command",
    }),
    snapshotFixture({
      provider_id: "antigravity",
      display_name: "Antigravity",
      status: "ready",
      plan: "Pro",
      source: "agy usage --json",
      groups: [
        {
          id: "claude",
          name: "Claude",
          windows: [
            windowFixture({
              id: "ag-5h",
              window_minutes: 300,
              remaining_percent: 64,
              used_percent: 36,
              resets_at: Math.floor((nowMs + 7_200_000) / 1000),
            }),
          ],
        },
        {
          id: "gemini",
          name: "Gemini",
          windows: [
            windowFixture({
              id: "ag-weekly",
              window_minutes: 10_080,
              remaining_percent: 86,
              used_percent: 14,
              reset_text: "next week",
            }),
          ],
        },
      ],
      updated_at: nowMs - 20_000,
    }),
  ];
}

function quotaResponse(
  nowMs: number,
  snapshots: ProviderQuotaSnapshot[] = baseSnapshots(nowMs),
  overrides: Partial<ProviderQuotasResponse> = {},
): ProviderQuotasResponse {
  return {
    generated_at: nowMs,
    manual_cooldown_secs: 60,
    auto_refresh_secs: 300,
    cache_ttl_secs: 60,
    snapshots,
    ...overrides,
  };
}

type QuotaFakes = {
  getProviderQuotas: ReturnType<
    typeof vi.fn<() => Promise<ProviderQuotasResponse>>
  >;
  refreshProviderQuotas: ReturnType<
    typeof vi.fn<(providerId?: string) => Promise<ProviderQuotasResponse>>
  >;
};

function attachQuota(
  client: FakeClient,
  get: () => Promise<ProviderQuotasResponse>,
  refresh: () => Promise<ProviderQuotasResponse> = get,
): QuotaFakes {
  const fakes: QuotaFakes = {
    getProviderQuotas: vi.fn<() => Promise<ProviderQuotasResponse>>(get),
    refreshProviderQuotas:
      vi.fn<(providerId?: string) => Promise<ProviderQuotasResponse>>(refresh),
  };
  Object.assign(client.http, fakes);
  return fakes;
}

function mountApp({
  descriptor = quotaDescriptor(),
  response = quotaResponse(Date.now()),
  seed = true,
}: {
  descriptor?: HostDescriptor;
  response?: ProviderQuotasResponse | (() => Promise<ProviderQuotasResponse>);
  seed?: boolean;
} = {}): { client: FakeClient; fakes: QuotaFakes } {
  const client = createFakeClient();
  client.store.setHostDescriptor(HOST_ID, descriptor);
  client.http.listProjects.mockResolvedValue([project()]);
  if (seed) {
    seedThread(client);
  }
  const fakes = attachQuota(
    client,
    typeof response === "function" ? response : async () => response,
  );
  renderApp(client);
  return { client, fakes };
}

async function openUsage(user: User): Promise<HTMLElement> {
  const sidebar = await screen.findByRole("complementary", {
    name: /projects/i,
  });
  await user.click(within(sidebar).getByRole("button", { name: "Usage" }));
  return screen.findByRole("region", { name: "Usage" });
}

async function openModels(user: User): Promise<HTMLElement> {
  await user.click(await screen.findByRole("button", { name: "Models" }));
  return screen.findByRole("listbox", { name: "Agents" });
}

async function selectQuotaAgent(
  user: User,
  name: string,
): Promise<HTMLElement> {
  const agents = screen.getByRole("listbox", { name: "Agents" });
  await user.click(within(agents).getByRole("option", { name }));
  const footer = document.querySelector<HTMLElement>(
    "[data-picker-quota-footer]",
  );
  if (!footer) {
    throw new Error("picker quota footer is missing");
  }
  return footer;
}

function commandMethod(command: unknown): string | undefined {
  const record = command as { method?: unknown } | null;
  return typeof record?.method === "string" ? record.method : undefined;
}

describe("provider official-plan quota section", () => {
  it("renders each provider's official quota, reasons and real logos", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const { fakes } = mountApp({ response: quotaResponse(now) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );

    expect(
      within(section).getByRole("heading", { name: "Official plan quotas" }),
    ).toBeInTheDocument();
    expect(within(section).getByText("Local host only")).toBeInTheDocument();

    const claude = within(section).getByRole("article", {
      name: "Claude Code",
    });
    expect(
      within(claude).getByText("Currently using API key"),
    ).toBeInTheDocument();
    expect(
      within(claude).getByText(/Only estimated cost is available/),
    ).toBeInTheDocument();
    expect(
      within(claude).getByText(
        "Sign in with a Claude subscription account to read official 5-hour and weekly windows.",
      ),
    ).toBeInTheDocument();
    expect(within(claude).queryByText(/Backend message/)).toBeNull();
    expect(
      within(claude).queryByText("Claude CLI is configured with an API key"),
    ).toBeNull();
    expect(
      within(claude).queryByRole("button", { name: /Refresh|Retry/i }),
    ).toBeNull();
    expect(
      within(claude).queryByRole("button", { name: /Sign in|Install|Copy/i }),
    ).toBeNull();
    expect(
      within(claude).getByRole("button", { name: "View details" }),
    ).toBeInTheDocument();
    expect(claude.querySelector('[data-agent-logo="claude"]')).not.toBeNull();

    const codex = within(section).getByRole("article", { name: "Codex" });
    expect(within(codex).getByText("5-hour window")).toBeInTheDocument();
    expect(within(codex).getByText("Weekly window")).toBeInTheDocument();
    expect(within(codex).getByText("Remaining 84%")).toBeInTheDocument();
    expect(within(codex).getByText("Remaining 78%")).toBeInTheDocument();
    expect(within(codex).getByText(/Used 16% · Resets in/)).toBeInTheDocument();
    expect(within(codex).getByText(/Used 22% · Mon 9:00/)).toBeInTheDocument();
    expect(within(codex).getByText("Plus")).toBeInTheDocument();
    expect(within(codex).getByText("Normal")).toBeInTheDocument();
    expect(
      within(codex).getByRole("button", { name: "Refresh" }),
    ).toBeInTheDocument();
    expect(
      within(codex).getByRole("button", { name: "View details" }),
    ).toBeInTheDocument();
    expect(codex.querySelector('[data-agent-logo="codex"]')).not.toBeNull();

    const opencode = within(section).getByRole("article", {
      name: "OpenCode",
    });
    expect(
      within(opencode).getByText("No official plan quota"),
    ).toBeInTheDocument();
    expect(
      within(opencode).getByText(/only API or Zen billing is available/),
    ).toBeInTheDocument();
    expect(
      within(opencode).queryByRole("button", { name: /Refresh|Retry/i }),
    ).toBeNull();
    expect(
      within(opencode).getByRole("button", { name: "View note" }),
    ).toBeInTheDocument();
    expect(
      opencode.querySelector('[data-agent-logo="opencode"]'),
    ).not.toBeNull();

    const antigravity = within(section).getByRole("article", {
      name: "Antigravity",
    });
    expect(
      within(antigravity).getByRole("heading", { name: "Claude" }),
    ).toBeInTheDocument();
    expect(
      within(antigravity).getByRole("heading", { name: "Gemini" }),
    ).toBeInTheDocument();
    expect(within(antigravity).getByText("Remaining 64%")).toBeInTheDocument();
    expect(within(antigravity).getByText("Remaining 86%")).toBeInTheDocument();
    expect(
      antigravity.querySelector('[data-agent-logo="antigravity"]'),
    ).not.toBeNull();
  });

  it("shows the Antigravity unauthenticated reason with no refresh or login action", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "antigravity"
        ? {
            ...snapshot,
            status: "auth_required" as const,
            groups: [],
            updated_at: null,
            message:
              "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.",
            hint: "Run the agy CLI sign-in flow to create local credentials.",
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const antigravity = within(section).getByRole("article", {
      name: "Antigravity",
    });
    expect(
      within(antigravity).getAllByText("Not signed in").length,
    ).toBeGreaterThan(0);
    expect(
      within(antigravity).getByText(/missing credentials/),
    ).toBeInTheDocument();
    expect(
      within(antigravity).getByText(
        "Run the agy CLI sign-in flow to create local credentials.",
      ),
    ).toBeInTheDocument();
    expect(
      within(antigravity).queryByText(/Launch the CLI without arguments/),
    ).toBeNull();
    expect(within(antigravity).queryByText(/Backend message/)).toBeNull();
    expect(
      within(antigravity).queryByRole("button", { name: /Refresh|Retry/i }),
    ).toBeNull();
    expect(
      within(antigravity).queryByRole("button", {
        name: /Sign in|Login|Install|Copy/i,
      }),
    ).toBeNull();
  });

  it("does not disable refresh controls during the server cooldown and refreshes immediately", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? { ...snapshot, refresh_allowed_at: now + 42_000 }
        : snapshot,
    );
    const { fakes } = mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const codex = await within(section).findByRole("article", {
      name: "Codex",
    });
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    const cardRefresh = within(codex).getByRole("button", { name: "Refresh" });
    expect(cardRefresh).toBeEnabled();
    const refreshAll = within(section).getByRole("button", {
      name: "Refresh all",
    });
    expect(refreshAll).toBeEnabled();
    expect(within(section).queryByText(/Refresh in \d+s/)).toBeNull();
    await user.click(cardRefresh);
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(2),
    );
    expect(fakes.refreshProviderQuotas).toHaveBeenLastCalledWith("codex");
  });

  it("refreshes all providers and applies the returned response without a cooldown lock", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const initial = quotaResponse(now);
    const refreshed = quotaResponse(
      now + 100,
      baseSnapshots(now + 100).map((snapshot) =>
        snapshot.provider_id === "codex"
          ? {
              ...snapshot,
              refresh_allowed_at: now + 60_000,
              groups: [
                {
                  id: "codex",
                  name: "Codex",
                  windows: [
                    windowFixture({
                      id: "5h",
                      window_minutes: 300,
                      remaining_percent: 50,
                      used_percent: 50,
                    }),
                  ],
                },
              ],
            }
          : snapshot,
      ),
    );
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, quotaDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    let refreshCalls = 0;
    const fakes = attachQuota(
      client,
      async () => initial,
      async () => {
        refreshCalls += 1;
        return refreshCalls === 1 ? initial : refreshed;
      },
    );
    renderApp(client);
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    await act(async () => {
      await Promise.resolve();
    });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const codex = await within(section).findByRole("article", {
      name: "Codex",
    });
    expect(within(codex).getByText("Remaining 84%")).toBeInTheDocument();

    await user.click(
      within(section).getByRole("button", { name: "Refresh all" }),
    );
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(2),
    );
    expect(fakes.refreshProviderQuotas).toHaveBeenLastCalledWith(undefined);
    expect(await within(codex).findByText("Remaining 50%")).toBeInTheDocument();
    const cardRefresh = within(codex).getByRole("button", { name: "Refresh" });
    expect(cardRefresh).toBeEnabled();
    expect(within(section).queryByText(/Refresh in \d+s/)).toBeNull();
  });

  it("shows Refreshing… on usage refresh buttons while pending", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const response = quotaResponse(now);
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, quotaDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    let calls = 0;
    let resolveRefresh: ((value: ProviderQuotasResponse) => void) | null = null;
    const fakes = attachQuota(
      client,
      async () => response,
      () => {
        calls += 1;
        if (calls === 1) {
          return Promise.resolve(response);
        }
        return new Promise<ProviderQuotasResponse>((resolve) => {
          resolveRefresh = resolve;
        });
      },
    );
    renderApp(client);
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    await act(async () => {
      await Promise.resolve();
    });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const codex = await within(section).findByRole("article", {
      name: "Codex",
    });
    await user.click(
      within(section).getByRole("button", { name: "Refresh all" }),
    );
    const refreshingButtons = within(section).getAllByRole("button", {
      name: "Refreshing…",
    });
    expect(refreshingButtons.length).toBeGreaterThanOrEqual(2);
    for (const button of refreshingButtons) {
      expect(button).toBeDisabled();
    }
    expect(
      within(codex).getByRole("button", { name: "Refreshing…" }),
    ).toBeDisabled();
    await act(async () => {
      resolveRefresh?.(response);
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(
        within(section).queryByRole("button", { name: "Refreshing…" }),
      ).toBeNull(),
    );
    expect(
      within(section).getByRole("button", { name: "Refresh all" }),
    ).toBeEnabled();
    expect(
      within(codex).getByRole("button", { name: "Refresh" }),
    ).toBeEnabled();
  });

  it("opens the details modal with source, field notes, raw output and copy feedback", async () => {
    const user = userEvent.setup();
    const originalClipboard = Object.getOwnPropertyDescriptor(
      navigator,
      "clipboard",
    );
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
      writable: true,
    });
    try {
      mountApp({ response: quotaResponse(Date.now()) });
      const usage = await openUsage(user);
      const section = await within(usage).findByRole("region", {
        name: "Official plan quotas",
      });
      const codex = await within(section).findByRole("article", {
        name: "Codex",
      });
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(within(codex).queryByText("raw-codex-quota-output")).toBeNull();
      await user.click(
        within(codex).getByRole("button", { name: "View details" }),
      );
      const dialog = await screen.findByRole("dialog", {
        name: "Codex · Quota read details",
      });
      expect(within(dialog).getByText(/Read succeeded/)).toBeInTheDocument();
      expect(within(dialog).getByText(/Plan Plus/)).toBeInTheDocument();
      expect(
        within(dialog).getByText("Source command / RPC"),
      ).toBeInTheDocument();
      expect(
        within(dialog).getByText("codex app-server account/rateLimits/read"),
      ).toBeInTheDocument();
      expect(within(dialog).getByText("123 ms")).toBeInTheDocument();
      expect(
        within(dialog).getByText("Exit code").nextElementSibling,
      ).toHaveTextContent("0");
      expect(within(dialog).getByText("Field notes")).toBeInTheDocument();
      expect(
        within(dialog).getByText(/rateLimits\.primary/),
      ).toBeInTheDocument();
      expect(
        within(dialog).getByText("Raw output (redacted, read-only)"),
      ).toBeInTheDocument();
      expect(
        within(dialog).getByText("Read-only · no credentials"),
      ).toBeInTheDocument();
      expect(
        within(dialog).getByText("raw-codex-quota-output"),
      ).toBeInTheDocument();
      expect(
        within(dialog).getByText(
          "Local host only; actual fields and commands depend on the local CLI version.",
        ),
      ).toBeInTheDocument();
      expect(
        within(dialog).queryByRole("button", { name: "Close and retry" }),
      ).toBeNull();
      const copyButton = within(dialog).getByRole("button", {
        name: "Copy raw output",
      });
      expect(copyButton).toBeEnabled();
      await user.click(copyButton);
      await waitFor(() =>
        expect(writeText).toHaveBeenCalledWith("raw-codex-quota-output"),
      );
      expect(
        await within(dialog).findByText("Copied raw output"),
      ).toBeInTheDocument();
      writeText.mockRejectedValueOnce(new Error("clipboard denied"));
      await user.click(copyButton);
      expect(
        await within(dialog).findByText("Could not copy to clipboard."),
      ).toBeInTheDocument();
      await user.click(within(dialog).getByRole("button", { name: "Close" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      await user.click(
        within(codex).getByRole("button", { name: "View details" }),
      );
      await screen.findByRole("dialog", {
        name: "Codex · Quota read details",
      });
      await user.keyboard("{Escape}");
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("offers close-and-retry only for error details and retries that provider", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? { ...snapshot, status: "error" as const, message: "codex timed out" }
        : snapshot,
    );
    const { fakes } = mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const codex = await within(section).findByRole("article", {
      name: "Codex",
    });
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    await user.click(
      within(codex).getByRole("button", { name: "View details" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Codex · Quota read details",
    });
    expect(within(dialog).getByText(/Read failed/)).toBeInTheDocument();
    await user.click(
      within(dialog).getByRole("button", { name: "Close and retry" }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(2),
    );
    expect(fakes.refreshProviderQuotas).toHaveBeenLastCalledWith("codex");

    const claude = await within(section).findByRole("article", {
      name: "Claude Code",
    });
    await user.click(
      within(claude).getByRole("button", { name: "View details" }),
    );
    const authDialog = await screen.findByRole("dialog", {
      name: "Claude Code · Quota read details",
    });
    expect(
      within(authDialog).queryByRole("button", { name: "Close and retry" }),
    ).toBeNull();
    expect(within(authDialog).getByText("No raw output")).toBeInTheDocument();
    expect(
      within(authDialog).getByRole("button", { name: "Copy raw output" }),
    ).toBeDisabled();
    await user.click(within(authDialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("renders one empty state when every snapshot is not installed or unsupported", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = [
      snapshotFixture({
        provider_id: "claude",
        display_name: "Claude Code",
        status: "not_installed",
        message: "Claude Code is not installed",
        hint: "Install Claude Code and make sure `claude` is on PATH.",
      }),
      snapshotFixture({
        provider_id: "opencode",
        display_name: "OpenCode",
        status: "unsupported",
        message: "no official quota command",
      }),
    ];
    mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    expect(
      await within(section).findByText(
        "No local agent CLI quota sources were found.",
      ),
    ).toBeInTheDocument();
    expect(
      within(section).getByText(
        "Check the local agent CLIs on this host, then refresh.",
      ),
    ).toBeInTheDocument();
    expect(within(section).queryAllByRole("article")).toHaveLength(0);
    expect(
      within(section).getByRole("button", { name: "Refresh all" }),
    ).toBeInTheDocument();
    expect(within(section).queryByText(/Install Claude Code/)).toBeNull();
    expect(within(section).queryByText(/not installed/)).toBeNull();
  });

  it("does not render raw backend install or sign-in hints in cards", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) => {
      if (snapshot.provider_id === "claude") {
        return {
          ...snapshot,
          status: "not_installed" as const,
          message: "Claude Code is not installed",
          hint: "Install Claude Code and make sure `claude` is on PATH.",
        };
      }
      if (snapshot.provider_id === "codex") {
        return {
          ...snapshot,
          status: "auth_required" as const,
          message: "Sign in with ChatGPT to continue",
          hint: "Run codex login --device-auth",
        };
      }
      return snapshot;
    });
    mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const claude = await within(section).findByRole("article", {
      name: "Claude Code",
    });
    expect(
      within(claude).getByText("Local CLI not detected"),
    ).toBeInTheDocument();
    expect(
      within(claude).getByText(
        "The local CLI for this provider was not found on this host.",
      ),
    ).toBeInTheDocument();
    expect(
      within(claude).getByText(
        "Check the local install and sign-in for this CLI, then refresh.",
      ),
    ).toBeInTheDocument();
    expect(within(claude).queryByText(/Install Claude Code/)).toBeNull();
    expect(
      within(claude).queryByText(/Claude Code is not installed/),
    ).toBeNull();
    expect(within(claude).queryByText(/Backend message/)).toBeNull();
    expect(within(claude).queryByText(/Backend hint/)).toBeNull();
    const codex = within(section).getByRole("article", { name: "Codex" });
    expect(within(codex).getAllByText("Not signed in").length).toBeGreaterThan(
      0,
    );
    expect(within(codex).queryByText(/Run codex login/)).toBeNull();
    expect(
      within(codex).queryByText(/Sign in with ChatGPT to continue/),
    ).toBeNull();
  });

  it("shows the next automatic refresh as a local clock time", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const nextAt = now + 300_000;
    const snapshots = baseSnapshots(now).map((snapshot) => ({
      ...snapshot,
      next_refresh_at: nextAt,
    }));
    mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const subtitle = await within(section).findByText(
      /Auto refresh every 5 min while visible/,
    );
    expect(subtitle).toHaveTextContent(
      ` · next auto refresh at ${formatNextRefreshClock(nextAt)}`,
    );
  });

  it("marks remaining below 15 percent as danger and 15 to 29 percent as warning", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            groups: [
              {
                id: "codex",
                name: "Codex",
                windows: [
                  windowFixture({
                    id: "5h",
                    window_minutes: 300,
                    remaining_percent: 15,
                    used_percent: 85,
                  }),
                  windowFixture({
                    id: "weekly",
                    window_minutes: 10_080,
                    remaining_percent: 14,
                    used_percent: 86,
                  }),
                ],
              },
            ],
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const codex = await within(section).findByRole("article", {
      name: "Codex",
    });
    const warningText = within(codex).getByText("Remaining 15%");
    expect(warningText).toHaveClass("text-warning");
    expect(warningText).not.toHaveClass("text-danger");
    expect(within(codex).getByText("Remaining 14%")).toHaveClass("text-danger");
    expect(warningText.closest("li")).toHaveAttribute(
      "data-quota-tone",
      "warning",
    );
    expect(
      within(codex).getByText("Remaining 14%").closest("li"),
    ).toHaveAttribute("data-quota-tone", "danger");
    const warningBar = within(codex).getByRole("progressbar", {
      name: "Remaining quota for 5-hour window",
    });
    const dangerBar = within(codex).getByRole("progressbar", {
      name: "Remaining quota for Weekly window",
    });
    expect(warningBar.querySelector("span")).toHaveClass("bg-warning");
    expect(warningBar.querySelector("span")).not.toHaveClass("bg-danger");
    expect(dangerBar.querySelector("span")).toHaveClass("bg-danger");
  });

  it("keeps stale cached windows dimmed behind an error reason panel", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            status: "error" as const,
            stale: true,
            consecutive_failures: 2,
            message: "codex timed out",
            groups: [
              {
                id: "codex",
                name: "Codex",
                windows: [
                  windowFixture({
                    id: "5h",
                    window_minutes: 300,
                    remaining_percent: 70,
                    used_percent: 30,
                  }),
                ],
              },
            ],
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const codex = await within(section).findByRole("article", {
      name: "Codex",
    });
    expect(within(codex).getByText("Read failed")).toBeInTheDocument();
    expect(
      within(codex).getByText(/Backend message: codex timed out/),
    ).toBeInTheDocument();
    expect(
      within(codex).getByText(
        /Last successful read: 2 min ago, reusing cached result/,
      ),
    ).toBeInTheDocument();
    expect(within(codex).getByText("Remaining 70%")).toBeInTheDocument();
    expect(
      within(codex).getByRole("button", { name: "Retry" }),
    ).toBeInTheDocument();
  });

  it("hides the quota section on a remote host", async () => {
    const user = userEvent.setup();
    const { fakes } = mountApp({
      descriptor: quotaDescriptor("remote_headless"),
      response: quotaResponse(Date.now()),
    });
    const usage = await openUsage(user);
    expect(
      within(usage).queryByRole("region", { name: "Official plan quotas" }),
    ).toBeNull();
    expect(fakes.getProviderQuotas).not.toHaveBeenCalled();
    expect(fakes.refreshProviderQuotas).not.toHaveBeenCalled();
  });
});

describe("provider quota in the composer model picker", () => {
  it("shows compact quota meters, plan labels, refreshes, and opens full usage", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? { ...snapshot, refresh_allowed_at: now + 42_000 }
        : snapshot,
    );
    const { fakes } = mountApp({ response: quotaResponse(now, snapshots) });
    const agents = await openModels(user);
    // The Orca picker keeps the 54px icon rail while showing the selected
    // agent's remaining quota in the footer's left block.
    expect(agents).toHaveClass("w-[54px]");
    const panel = agents.parentElement?.parentElement;
    expect(panel).toHaveClass("w-[640px]");
    expect(panel).not.toHaveClass("h-80");

    const claudeFooter = await selectQuotaAgent(user, "Claude Code");
    expect(claudeFooter).toHaveTextContent("API key only");
    expect(
      within(claudeFooter).queryByRole("button", {
        name: "More quota details",
      }),
    ).toBeNull();
    const claudeLine = claudeFooter.querySelector(
      '[data-picker-quota-summary="api_key_only"]',
    );
    expect(claudeLine).toHaveClass("whitespace-normal");
    expect(claudeLine).toHaveAttribute(
      "title",
      "Claude CLI is configured with an API key",
    );
    const claudeDot = claudeFooter.querySelector(
      '[data-picker-quota-dot="warning"]',
    );
    expect(claudeDot).not.toBeNull();
    expect(claudeDot).toHaveClass("bg-warning");
    expect(claudeFooter.querySelector("[data-picker-plan-label]")).toBeNull();

    const codexFooter = await selectQuotaAgent(user, "Codex");
    expect(codexFooter).toHaveTextContent("Codex");
    const codexSummary = codexFooter.querySelector(
      '[data-picker-quota-summary="ready"]',
    );
    expect(codexSummary).not.toBeNull();
    const codexWindows = codexFooter.querySelectorAll(
      "[data-picker-quota-window]",
    );
    expect(codexWindows).toHaveLength(2);
    expect(codexWindows[0]).toHaveTextContent("5h");
    expect(codexWindows[0]).toHaveTextContent("84%");
    expect(codexWindows[0]).toHaveAttribute("data-quota-tone", "ok");
    expect(codexWindows[1]).toHaveTextContent("Weekly");
    expect(codexWindows[1]).toHaveTextContent("78%");
    expect(codexWindows[1]).toHaveAttribute("data-quota-tone", "ok");
    expect(codexFooter).not.toHaveTextContent("Remaining ");
    expect(
      codexFooter.querySelector("[data-picker-plan-label]"),
    ).toHaveTextContent("Plus");
    expect(codexSummary?.querySelector("[data-picker-quota-dot]")).toBeNull();
    const codexTrigger = within(codexFooter).getByRole("button", {
      name: "More quota details",
    });
    expect(codexTrigger).toHaveAttribute("data-picker-quota-info");
    expect(codexSummary).not.toHaveClass("truncate");

    const antigravityFooter = await selectQuotaAgent(user, "Antigravity");
    const agWindows = antigravityFooter.querySelectorAll(
      "[data-picker-quota-window]",
    );
    expect(agWindows).toHaveLength(1);
    expect(agWindows[0]).toHaveTextContent("Weekly");
    expect(agWindows[0]).toHaveTextContent("86%");
    expect(antigravityFooter).not.toHaveTextContent("Claude");
    expect(antigravityFooter).not.toHaveTextContent("64%");

    const opencodeFooter = await selectQuotaAgent(user, "OpenCode");
    expect(opencodeFooter).toHaveTextContent("No official plan quota");
    expect(opencodeFooter.querySelector("[data-picker-plan-label]")).toBeNull();
    const opencodeLine = opencodeFooter.querySelector(
      '[data-picker-quota-summary="unsupported"]',
    );
    expect(opencodeLine).toHaveAttribute("title", "no official quota command");
    const opencodeDot = opencodeFooter.querySelector(
      '[data-picker-quota-dot="muted"]',
    );
    expect(opencodeDot).not.toBeNull();
    expect(opencodeDot).toHaveClass("bg-muted-foreground/40");
    expect(
      within(opencodeFooter).queryByRole("button", {
        name: "More quota details",
      }),
    ).toBeNull();

    const footer = document.querySelector<HTMLElement>(
      "[data-picker-quota-footer]",
    );
    expect(footer).not.toBeNull();
    if (!footer) {
      return;
    }
    expect(
      within(footer).getByText(
        "Reuses cache for 1 min · checks every 5 min while open",
      ),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    const refresh = within(footer).getByRole("button", {
      name: "Refresh quota",
    });
    expect(refresh).toBeEnabled();
    await user.click(refresh);
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(2),
    );
    await user.click(
      within(footer).getByRole("button", { name: "Full usage →" }),
    );
    expect(screen.queryByRole("listbox", { name: "Agents" })).toBeNull();
    expect(
      await screen.findByRole("region", { name: "Usage" }),
    ).toBeInTheDocument();
  });

  it("marks a compact picker line below 15 percent as danger", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            groups: [
              {
                id: "codex",
                name: "Codex",
                windows: [
                  windowFixture({
                    id: "5h",
                    window_minutes: 300,
                    remaining_percent: 14,
                    used_percent: 86,
                  }),
                ],
              },
            ],
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const footer = await selectQuotaAgent(user, "Codex");
    const line = footer.querySelector('[data-picker-quota-summary="ready"]');
    expect(line).not.toBeNull();
    const meter = footer.querySelector<HTMLElement>(
      "[data-picker-quota-window]",
    );
    expect(meter).not.toBeNull();
    if (!meter) {
      return;
    }
    expect(meter).toHaveTextContent("5h");
    expect(meter).toHaveAttribute("data-quota-low", "true");
    expect(meter).toHaveAttribute("data-quota-tone", "danger");
    expect(within(meter).getByText("14%")).toHaveClass("text-danger");
    expect(meter.querySelector('[data-picker-quota-track=""]')).toHaveClass(
      "h-1",
      "bg-border",
    );
    expect(meter.querySelector('[data-picker-quota-fill=""]')).toHaveClass(
      "bg-danger",
    );
  });

  it("shows per-window warning and danger tones and capitalizes lowercase plans", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            plan: "plus",
            groups: [
              {
                id: "codex",
                name: "Codex",
                windows: [
                  windowFixture({
                    id: "5h",
                    window_minutes: 300,
                    remaining_percent: 20,
                    used_percent: 80,
                  }),
                ],
              },
            ],
          }
        : snapshot.provider_id === "antigravity"
          ? {
              ...snapshot,
              plan: null,
              groups: [
                {
                  id: "gemini",
                  name: "Gemini",
                  windows: [
                    windowFixture({
                      id: "ag-5h",
                      window_minutes: 300,
                      remaining_percent: 10,
                      used_percent: 90,
                    }),
                  ],
                },
              ],
            }
          : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const codexFooter = await selectQuotaAgent(user, "Codex");
    expect(
      codexFooter.querySelector("[data-picker-plan-label]"),
    ).toHaveTextContent("Plus");
    const codexMeter = codexFooter.querySelector<HTMLElement>(
      "[data-picker-quota-window]",
    );
    expect(codexMeter).not.toBeNull();
    if (!codexMeter) {
      return;
    }
    expect(codexMeter).toHaveAttribute("data-quota-tone", "warning");
    expect(codexMeter).toHaveAttribute("data-quota-warning", "true");
    expect(codexMeter).not.toHaveAttribute("data-quota-low");
    expect(within(codexMeter).getByText("20%")).toHaveClass("text-warning");
    expect(codexMeter.querySelector('[data-picker-quota-fill=""]')).toHaveClass(
      "bg-warning",
    );
    const antigravityFooter = await selectQuotaAgent(user, "Antigravity");
    const agMeter = antigravityFooter.querySelector<HTMLElement>(
      "[data-picker-quota-window]",
    );
    expect(agMeter).not.toBeNull();
    if (!agMeter) {
      return;
    }
    expect(agMeter).toHaveAttribute("data-quota-tone", "danger");
    expect(agMeter).toHaveAttribute("data-quota-low", "true");
    expect(within(agMeter).getByText("10%")).toHaveClass("text-danger");
    expect(agMeter.querySelector('[data-picker-quota-fill=""]')).toHaveClass(
      "bg-danger",
    );
  });

  it("shows error and not-installed picker dots and detail titles", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) => {
      if (snapshot.provider_id === "claude") {
        return { ...snapshot, status: "not_installed" as const, message: null };
      }
      if (snapshot.provider_id === "codex") {
        return {
          ...snapshot,
          status: "error" as const,
          message: "codex timed out",
        };
      }
      return snapshot;
    });
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const claudeFooter = await selectQuotaAgent(user, "Claude Code");
    const claudeLine = claudeFooter.querySelector(
      '[data-picker-quota-summary="not_installed"]',
    );
    expect(claudeLine).toHaveTextContent("CLI not detected");
    expect(claudeLine).toHaveAttribute("title", "CLI not detected");
    const claudeDot = claudeFooter.querySelector(
      '[data-picker-quota-dot="muted"]',
    );
    expect(claudeDot).not.toBeNull();
    expect(claudeDot).toHaveClass("bg-muted-foreground/40");
    expect(
      within(claudeFooter).queryByRole("button", {
        name: "More quota details",
      }),
    ).toBeNull();
    const codexFooter = await selectQuotaAgent(user, "Codex");
    const codexLine = codexFooter.querySelector(
      '[data-picker-quota-summary="error"]',
    );
    expect(codexLine).toHaveTextContent("Read failed");
    expect(codexLine).toHaveAttribute("title", "codex timed out");
    const codexDot = codexFooter.querySelector(
      '[data-picker-quota-dot="danger"]',
    );
    expect(codexDot).not.toBeNull();
    expect(codexDot).toHaveClass("bg-danger");
    expect(
      within(codexFooter).queryByRole("button", {
        name: "More quota details",
      }),
    ).toBeNull();
  });

  it("filters the inline Antigravity summary to the Gemini group", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "antigravity"
        ? {
            ...snapshot,
            groups: [
              {
                id: "claude",
                name: "Claude",
                windows: [
                  windowFixture({
                    id: "claude-5h",
                    window_minutes: 300,
                    remaining_percent: 64,
                    used_percent: 36,
                  }),
                ],
              },
              {
                id: "gemini",
                name: "Gemini",
                windows: [
                  windowFixture({
                    id: "gemini-5h",
                    window_minutes: 300,
                    remaining_percent: 20,
                    used_percent: 80,
                  }),
                ],
              },
            ],
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const footer = await selectQuotaAgent(user, "Antigravity");
    const agWindows = footer.querySelectorAll("[data-picker-quota-window]");
    expect(agWindows).toHaveLength(1);
    expect(agWindows[0]).toHaveTextContent("5h");
    expect(agWindows[0]).toHaveTextContent("20%");
    expect(footer).not.toHaveTextContent("Claude");
    expect(footer).not.toHaveTextContent("64%");
  });

  it("merges non-Antigravity multi-group windows without group prefixes", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            groups: [
              {
                id: "codex",
                name: "Codex",
                windows: [
                  windowFixture({
                    id: "5h",
                    window_minutes: 300,
                    remaining_percent: 84,
                    used_percent: 16,
                  }),
                  windowFixture({
                    id: "weekly",
                    window_minutes: 10_080,
                    remaining_percent: 78,
                    used_percent: 22,
                  }),
                ],
              },
              {
                id: "other",
                name: "Other",
                windows: [
                  windowFixture({
                    id: "other-5h",
                    window_minutes: 300,
                    remaining_percent: 95,
                    used_percent: 5,
                  }),
                ],
              },
            ],
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const footer = await selectQuotaAgent(user, "Codex");
    const windows = footer.querySelectorAll("[data-picker-quota-window]");
    expect(windows).toHaveLength(2);
    expect(windows[0]).toHaveTextContent("5h");
    expect(windows[0]).toHaveTextContent("84%");
    expect(windows[1]).toHaveTextContent("Weekly");
    expect(windows[1]).toHaveTextContent("78%");
    expect(windows[0]).toHaveAttribute("data-quota-tone", "ok");
  });

  it("does not fall back to Claude when Antigravity has an unreadable Gemini group", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "antigravity"
        ? {
            ...snapshot,
            groups: [
              {
                id: "claude",
                name: "Claude",
                windows: [
                  windowFixture({
                    id: "ag-5h",
                    window_minutes: 300,
                    remaining_percent: 64,
                    used_percent: 36,
                  }),
                ],
              },
              {
                id: "gemini",
                name: "Gemini",
                windows: [
                  windowFixture({
                    id: "ag-weekly",
                    window_minutes: 10_080,
                    remaining_percent: Number.NaN,
                    used_percent: 50,
                  }),
                ],
              },
            ],
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const footer = await selectQuotaAgent(user, "Antigravity");
    const line = footer.querySelector('[data-picker-quota-summary="ready"]');
    expect(line).toHaveTextContent("Ready");
    expect(line).toHaveAttribute("data-picker-quota-status");
    expect(footer).not.toHaveTextContent("Claude");
    expect(footer).not.toHaveTextContent("64%");
    expect(footer).not.toHaveTextContent("5h");
    expect(footer.querySelector("[data-picker-quota-window]")).toBeNull();
    expect(
      within(footer).queryByRole("button", { name: "More quota details" }),
    ).toBeNull();
  });

  it("marks 15 percent warning and 30 percent ok in the picker", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            groups: [
              {
                id: "codex",
                name: "Codex",
                windows: [
                  windowFixture({
                    id: "5h",
                    window_minutes: 300,
                    remaining_percent: 15,
                    used_percent: 85,
                  }),
                ],
              },
            ],
          }
        : snapshot.provider_id === "antigravity"
          ? {
              ...snapshot,
              groups: [
                {
                  id: "gemini",
                  name: "Gemini",
                  windows: [
                    windowFixture({
                      id: "ag-weekly",
                      window_minutes: 10_080,
                      remaining_percent: 30,
                      used_percent: 70,
                    }),
                  ],
                },
              ],
            }
          : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const codexFooter = await selectQuotaAgent(user, "Codex");
    const codexLine = codexFooter.querySelector(
      '[data-picker-quota-summary="ready"]',
    );
    expect(codexLine).not.toBeNull();
    const codexMeter = codexFooter.querySelector<HTMLElement>(
      "[data-picker-quota-window]",
    );
    expect(codexMeter).not.toBeNull();
    if (!codexMeter) {
      return;
    }
    expect(codexMeter).toHaveTextContent("15%");
    expect(codexMeter).toHaveAttribute("data-quota-tone", "warning");
    expect(codexMeter).toHaveAttribute("data-quota-warning", "true");
    expect(codexMeter).not.toHaveAttribute("data-quota-low");
    expect(within(codexMeter).getByText("15%")).toHaveClass("text-warning");
    const antigravityFooter = await selectQuotaAgent(user, "Antigravity");
    const antigravityLine = antigravityFooter.querySelector(
      '[data-picker-quota-summary="ready"]',
    );
    expect(antigravityLine).not.toBeNull();
    const agMeter = antigravityFooter.querySelector<HTMLElement>(
      "[data-picker-quota-window]",
    );
    expect(agMeter).not.toBeNull();
    if (!agMeter) {
      return;
    }
    expect(agMeter).toHaveTextContent("Weekly");
    expect(agMeter).toHaveTextContent("30%");
    expect(agMeter).toHaveAttribute("data-quota-tone", "ok");
    expect(agMeter).not.toHaveAttribute("data-quota-warning");
    expect(agMeter).not.toHaveAttribute("data-quota-low");
    expect(within(agMeter).getByText("30%")).toHaveClass("text-foreground/85");
    expect(agMeter.querySelector('[data-picker-quota-fill=""]')).toHaveClass(
      "bg-success",
    );
  });

  it("shows every group, reset and last updated in the hover and focus tooltip", async () => {
    const user = userEvent.setup();
    mountApp({ response: quotaResponse(Date.now()) });
    const agents = await openModels(user);
    const antigravity = within(agents).getByRole("option", {
      name: "Antigravity",
    });
    const footer = await selectQuotaAgent(user, "Antigravity");
    const trigger = within(footer).getByRole("button", {
      name: "More quota details",
    });
    expect(trigger).toHaveAttribute("data-picker-quota-info");
    const selectedBefore = antigravity.getAttribute("aria-selected");
    await user.hover(trigger);
    await waitFor(() =>
      expect(
        document.querySelector("[data-picker-quota-tooltip]"),
      ).not.toBeNull(),
    );
    const tooltip = document.querySelector<HTMLElement>(
      "[data-picker-quota-tooltip]",
    );
    expect(tooltip).not.toBeNull();
    if (!tooltip) {
      return;
    }
    expect(tooltip).toHaveAttribute("role", "tooltip");
    expect(within(tooltip).getByText("Antigravity")).toBeInTheDocument();
    expect(
      within(tooltip).getByText("Pro · Official plan · this host"),
    ).toBeInTheDocument();
    expect(
      within(tooltip).queryByText("Remaining quota and reset times"),
    ).toBeNull();
    const claudeHeading = within(tooltip).getByText("Claude");
    const geminiHeading = within(tooltip).getByText("Gemini");
    expect(claudeHeading).toBeInTheDocument();
    expect(geminiHeading).toBeInTheDocument();
    expect(claudeHeading).not.toHaveClass("uppercase");
    expect(geminiHeading).not.toHaveClass("uppercase");
    expect(within(tooltip).getByText("5-hour window")).toBeInTheDocument();
    expect(within(tooltip).getByText("Remaining 64%")).toBeInTheDocument();
    expect(within(tooltip).getByText("Weekly window")).toBeInTheDocument();
    expect(within(tooltip).getByText("Remaining 86%")).toBeInTheDocument();
    expect(
      within(tooltip).getByText("Used 14% · next week"),
    ).toBeInTheDocument();
    expect(
      within(tooltip).getByText(/^Used 36% · Resets in/),
    ).toBeInTheDocument();
    expect(
      within(tooltip).getByText(
        "Inline shows Gemini Models; all groups and windows for this account are listed here.",
      ),
    ).toBeInTheDocument();
    expect(
      tooltip.querySelector("[data-picker-quota-stale-warning]"),
    ).toBeNull();
    expect(
      within(tooltip).getByText("Last updated just now"),
    ).toBeInTheDocument();

    fireEvent.pointerDown(within(tooltip).getByText("Gemini"));
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    await user.click(within(tooltip).getByText("Gemini"));
    expect(antigravity).toHaveAttribute(
      "aria-selected",
      selectedBefore ?? "false",
    );
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();

    await user.click(trigger);
    expect(antigravity).toHaveAttribute(
      "aria-selected",
      selectedBefore ?? "false",
    );
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();

    await user.unhover(trigger);
    act(() => {
      trigger.blur();
    });
    await waitFor(() =>
      expect(document.querySelector("[data-picker-quota-tooltip]")).toBeNull(),
    );
    act(() => {
      trigger.focus();
    });
    await waitFor(() =>
      expect(
        document.querySelector("[data-picker-quota-tooltip]"),
      ).not.toBeNull(),
    );
    const focusedTooltip = document.querySelector<HTMLElement>(
      "[data-picker-quota-tooltip]",
    );
    expect(focusedTooltip).not.toBeNull();
    if (focusedTooltip) {
      expect(
        within(focusedTooltip).queryByText("Remaining quota and reset times"),
      ).toBeNull();
      expect(within(focusedTooltip).getByText("Claude")).toBeInTheDocument();
      expect(within(focusedTooltip).getByText("Gemini")).toBeInTheDocument();
    }
  });

  it("shows single-group tooltip content on keyboard focus", async () => {
    const user = userEvent.setup();
    mountApp({ response: quotaResponse(Date.now()) });
    await openModels(user);
    const footer = await selectQuotaAgent(user, "Codex");
    const trigger = within(footer).getByRole("button", {
      name: "More quota details",
    });
    act(() => {
      trigger.focus();
    });
    await waitFor(() =>
      expect(
        document.querySelector("[data-picker-quota-tooltip]"),
      ).not.toBeNull(),
    );
    const tooltip = document.querySelector<HTMLElement>(
      "[data-picker-quota-tooltip]",
    );
    expect(tooltip).not.toBeNull();
    if (!tooltip) {
      return;
    }
    expect(
      within(tooltip).getByText("Remaining quota and reset times"),
    ).toBeInTheDocument();
    expect(within(tooltip).getAllByText("Codex")).toHaveLength(1);
    expect(
      within(tooltip).getByText("Plus · Official plan · this host"),
    ).toBeInTheDocument();
    expect(
      tooltip.querySelectorAll("[data-picker-quota-detail-window]"),
    ).toHaveLength(2);
    expect(
      [...tooltip.querySelectorAll("span")].some(
        (element) =>
          element.classList.contains("h-[5px]") &&
          element.classList.contains("bg-border"),
      ),
    ).toBe(true);
    expect(within(tooltip).getByText("5-hour window")).toBeInTheDocument();
    expect(within(tooltip).getByText("Remaining 84%")).toBeInTheDocument();
    expect(within(tooltip).getByText("Weekly window")).toBeInTheDocument();
    expect(within(tooltip).getByText("Remaining 78%")).toBeInTheDocument();
    expect(
      within(tooltip).getByText("Used 22% · Mon 9:00"),
    ).toBeInTheDocument();
    expect(
      within(tooltip).getByText(/^Used 16% · Resets in/),
    ).toBeInTheDocument();
    expect(
      within(tooltip).queryByText(
        "Inline shows Gemini Models; all groups and windows for this account are listed here.",
      ),
    ).toBeNull();
    expect(
      within(tooltip).getByText("Last updated 2 min ago"),
    ).toBeInTheDocument();
  });

  it("shows mixed per-window tones independently", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            groups: [
              {
                id: "codex",
                name: "Codex",
                windows: [
                  windowFixture({
                    id: "5h",
                    window_minutes: 300,
                    remaining_percent: 14,
                    used_percent: 86,
                  }),
                  windowFixture({
                    id: "weekly",
                    window_minutes: 10_080,
                    remaining_percent: 45,
                    used_percent: 55,
                  }),
                ],
              },
            ],
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const footer = await selectQuotaAgent(user, "Codex");
    const meters = footer.querySelectorAll<HTMLElement>(
      "[data-picker-quota-window]",
    );
    expect(meters).toHaveLength(2);
    expect(meters[0]).toHaveAttribute("data-quota-tone", "danger");
    expect(meters[0]).toHaveAttribute("data-quota-low", "true");
    expect(within(meters[0]).getByText("14%")).toHaveClass("text-danger");
    expect(meters[0].querySelector('[data-picker-quota-fill=""]')).toHaveClass(
      "bg-danger",
    );
    expect(meters[1]).toHaveAttribute("data-quota-tone", "ok");
    expect(meters[1]).not.toHaveAttribute("data-quota-low");
    expect(within(meters[1]).getByText("45%")).toHaveClass(
      "text-foreground/85",
    );
    expect(meters[1].querySelector('[data-picker-quota-fill=""]')).toHaveClass(
      "bg-success",
    );
  });

  it("shows stale cached meters, a stale note and a tooltip warning", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? {
            ...snapshot,
            status: "error" as const,
            stale: true,
            message: "codex timed out",
            updated_at: now - 120_000,
          }
        : snapshot,
    );
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const footer = await selectQuotaAgent(user, "Codex");
    const stale = footer.querySelector<HTMLElement>(
      '[data-picker-quota-summary="stale"]',
    );
    expect(stale).not.toBeNull();
    if (!stale) {
      return;
    }
    expect(stale.querySelector(".opacity-60")).not.toBeNull();
    const staleNote = stale.querySelector<HTMLElement>(
      "[data-picker-quota-stale-note]",
    );
    expect(staleNote).not.toBeNull();
    expect(staleNote).toHaveClass("text-danger/80");
    expect(
      staleNote?.parentElement?.querySelector(".bg-danger"),
    ).not.toBeNull();
    const meters = stale.querySelectorAll("[data-picker-quota-window]");
    expect(meters).toHaveLength(2);
    expect(meters[0]).toHaveTextContent("5h");
    expect(meters[0]).toHaveTextContent("84%");
    expect(
      within(stale).getByText("Read failed · cached 2 min ago"),
    ).toBeInTheDocument();
    const trigger = within(footer).getByRole("button", {
      name: "More quota details",
    });
    await user.hover(trigger);
    await waitFor(() =>
      expect(
        document.querySelector("[data-picker-quota-tooltip]"),
      ).not.toBeNull(),
    );
    const tooltip = document.querySelector<HTMLElement>(
      "[data-picker-quota-tooltip]",
    );
    expect(tooltip).not.toBeNull();
    if (!tooltip) {
      return;
    }
    const warning = tooltip.querySelector<HTMLElement>(
      "[data-picker-quota-stale-warning]",
    );
    expect(warning).not.toBeNull();
    expect(warning).toHaveClass("text-danger");
    expect(warning).toHaveTextContent(
      "Read failed; using the successful result from 2 min ago. Close and click Refresh quota in the footer to retry.",
    );
    expect(within(tooltip).getByText("Remaining 84%")).toBeInTheDocument();
    expect(within(tooltip).getByText("Remaining 78%")).toBeInTheDocument();
  });

  it("falls back to the error status line when stale has no readable windows", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) => {
      if (snapshot.provider_id === "claude") {
        return {
          ...snapshot,
          status: "auth_required" as const,
          message: null,
        };
      }
      if (snapshot.provider_id === "codex") {
        return {
          ...snapshot,
          status: "error" as const,
          stale: true,
          message: null,
          groups: [],
        };
      }
      return snapshot;
    });
    mountApp({ response: quotaResponse(now, snapshots) });
    await openModels(user);
    const claudeFooter = await selectQuotaAgent(user, "Claude Code");
    const claudeLine = claudeFooter.querySelector(
      '[data-picker-quota-summary="auth_required"]',
    );
    expect(claudeLine).toHaveTextContent("Not signed in");
    expect(
      claudeFooter.querySelector('[data-picker-quota-dot="warning"]'),
    ).not.toBeNull();
    expect(
      within(claudeFooter).queryByRole("button", {
        name: "More quota details",
      }),
    ).toBeNull();
    const codexFooter = await selectQuotaAgent(user, "Codex");
    const codexLine = codexFooter.querySelector(
      '[data-picker-quota-summary="error"]',
    );
    expect(codexLine).toHaveTextContent("Read failed");
    expect(codexLine).toHaveAttribute("title", "Read failed");
    expect(
      codexFooter.querySelector('[data-picker-quota-dot="danger"]'),
    ).not.toBeNull();
    expect(codexFooter.querySelector("[data-picker-quota-window]")).toBeNull();
    expect(
      within(codexFooter).queryByRole("button", {
        name: "More quota details",
      }),
    ).toBeNull();
  });

  it("keeps the option unselected when Enter or Space activates the info trigger", async () => {
    const user = userEvent.setup();
    mountApp({ response: quotaResponse(Date.now()) });
    const agents = await openModels(user);
    const antigravity = within(agents).getByRole("option", {
      name: "Antigravity",
    });
    const footer = await selectQuotaAgent(user, "Antigravity");
    const selectedBefore = antigravity.getAttribute("aria-selected") ?? "false";
    const trigger = within(footer).getByRole("button", {
      name: "More quota details",
    });
    expect(trigger).toHaveAttribute("data-picker-quota-info");
    act(() => {
      trigger.focus();
    });
    await waitFor(() =>
      expect(
        document.querySelector("[data-picker-quota-tooltip]"),
      ).not.toBeNull(),
    );
    await user.keyboard("{Enter}");
    expect(antigravity).toHaveAttribute("aria-selected", selectedBefore);
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
    await user.keyboard(" ");
    expect(antigravity).toHaveAttribute("aria-selected", selectedBefore);
    expect(screen.getByRole("listbox", { name: "Agents" })).toBeInTheDocument();
  });

  it("shows two loading skeleton cells with no fake percentages while pending", async () => {
    const user = userEvent.setup();
    mountApp({ response: () => new Promise(() => undefined) });
    const agents = await openModels(user);
    const loading = document.querySelectorAll<HTMLElement>(
      '[data-picker-quota-summary="loading"]',
    );
    expect(loading.length).toBeGreaterThan(0);
    const first = loading[0];
    expect(
      first.querySelectorAll("[data-picker-quota-loading-cell]"),
    ).toHaveLength(2);
    expect(first.querySelector("[data-picker-quota-window]")).toBeNull();
    expect(first).not.toHaveTextContent("%");
    expect(first.querySelector("[data-picker-quota-dot]")).toBeNull();
    expect(document.querySelector('[data-picker-quota-info=""]')).toBeNull();
    const footer = document.querySelector<HTMLElement>(
      "[data-picker-quota-footer]",
    );
    expect(footer).not.toBeNull();
    if (footer) {
      expect(within(footer).getByText("Loading quotas…")).toBeInTheDocument();
    }
    expect(agents).toBeInTheDocument();
  });

  it("shows Refreshing… while a manual picker refresh is pending", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const response = quotaResponse(now);
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, quotaDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    let calls = 0;
    let resolveRefresh: ((value: ProviderQuotasResponse) => void) | null = null;
    const fakes = attachQuota(
      client,
      async () => response,
      () => {
        calls += 1;
        if (calls === 1) {
          return Promise.resolve(response);
        }
        return new Promise<ProviderQuotasResponse>((resolve) => {
          resolveRefresh = resolve;
        });
      },
    );
    renderApp(client);
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    const agents = await openModels(user);
    const footer = document.querySelector<HTMLElement>(
      "[data-picker-quota-footer]",
    );
    expect(footer).not.toBeNull();
    if (!footer) {
      return;
    }
    expect(agents).toBeInTheDocument();
    await user.click(
      within(footer).getByRole("button", { name: "Refresh quota" }),
    );
    const refreshing = await within(footer).findByRole("button", {
      name: "Refreshing…",
    });
    expect(refreshing).toBeDisabled();
    await act(async () => {
      resolveRefresh?.(response);
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(
        within(footer).queryByRole("button", { name: "Refreshing…" }),
      ).toBeNull(),
    );
    expect(
      within(footer).getByRole("button", { name: "Refresh quota" }),
    ).toBeEnabled();
  });

  it("shows quota unavailable and retries after a query error", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, quotaDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    const fakes = attachQuota(client, async () => {
      throw new Error("quota request failed");
    });
    renderApp(client);
    await openModels(user);
    const footer = document.querySelector<HTMLElement>(
      "[data-picker-quota-footer]",
    );
    expect(footer).not.toBeNull();
    if (!footer) {
      return;
    }
    expect(
      await within(footer).findByText("Quota unavailable"),
    ).toBeInTheDocument();
    expect(
      document.querySelector('[data-picker-quota-dot="error"]'),
    ).not.toBeNull();
    await user.click(within(footer).getByRole("button", { name: "Retry" }));
    await waitFor(() =>
      expect(fakes.getProviderQuotas.mock.calls.length).toBeGreaterThanOrEqual(
        2,
      ),
    );
  });

  it("hides quota lines and footer on a remote host", async () => {
    const user = userEvent.setup();
    const { fakes } = mountApp({
      descriptor: quotaDescriptor("remote_headless"),
      response: quotaResponse(Date.now()),
    });
    const agents = await openModels(user);
    expect(agents).toHaveClass("w-[54px]");
    const panel = agents.parentElement?.parentElement;
    expect(panel).toHaveClass("w-[640px]");
    expect(panel).not.toHaveClass("h-96");
    expect(
      within(agents).getByRole("option", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(document.querySelector("[data-picker-quota-summary]")).toBeNull();
    expect(document.querySelector("[data-picker-plan-label]")).toBeNull();
    expect(document.querySelector("[data-picker-quota-info]")).toBeNull();
    expect(document.querySelector("[data-picker-quota-footer]")).toBeNull();
    expect(screen.queryByRole("button", { name: "Full usage →" })).toBeNull();
    expect(fakes.getProviderQuotas).not.toHaveBeenCalled();
    expect(fakes.refreshProviderQuotas).not.toHaveBeenCalled();
  });
});

describe("quota formatting thresholds and last-updated copy", () => {
  it("uses danger below 15, warning from 15 to 29 and ok from 30", () => {
    expect(quotaTone(14)).toBe("danger");
    expect(quotaTone(15)).toBe("warning");
    expect(quotaTone(29)).toBe("warning");
    expect(quotaTone(30)).toBe("ok");
    const t: Translate = (source, vars) => translate("en", source, vars);
    const snapshot = (remaining: number) =>
      snapshotFixture({
        provider_id: "codex",
        display_name: "Codex",
        status: "ready",
        groups: [
          {
            id: "codex",
            name: "Codex",
            windows: [
              windowFixture({
                id: "5h",
                window_minutes: 300,
                remaining_percent: remaining,
                used_percent: 100 - remaining,
              }),
            ],
          },
        ],
      });
    expect(compactQuotaSummary(snapshot(14), t)).toEqual({
      summary: "5h 14%",
      tone: "danger",
      low: true,
    });
    expect(compactQuotaSummary(snapshot(15), t)).toEqual({
      summary: "5h 15%",
      tone: "warning",
      low: false,
    });
    expect(compactQuotaSummary(snapshot(30), t)).toEqual({
      summary: "5h 30%",
      tone: "ok",
      low: false,
    });
  });

  it("returns null when Antigravity's Gemini group has no readable windows", () => {
    const t: Translate = (source, vars) => translate("en", source, vars);
    const snapshot = snapshotFixture({
      provider_id: "antigravity",
      display_name: "Antigravity",
      status: "ready",
      groups: [
        {
          id: "claude",
          name: "Claude",
          windows: [
            windowFixture({
              id: "claude-5h",
              window_minutes: 300,
              remaining_percent: 64,
              used_percent: 36,
            }),
          ],
        },
        {
          id: "gemini",
          name: "Gemini",
          windows: [
            windowFixture({
              id: "gemini-weekly",
              window_minutes: 10_080,
              remaining_percent: Number.NaN,
              used_percent: 50,
            }),
          ],
        },
      ],
    });
    expect(compactQuotaSummary(snapshot, t)).toBeNull();
  });

  it("localizes the last-updated tooltip age", () => {
    const now = 1_800_000_000_000;
    const en: Translate = (source, vars) => translate("en", source, vars);
    const zh: Translate = (source, vars) => translate("zh", source, vars);
    expect(quotaLastUpdatedAge(now - 20_000, now, en)).toBe(
      "Last updated just now",
    );
    expect(quotaLastUpdatedAge(now - 120_000, now, en)).toBe(
      "Last updated 2 min ago",
    );
    expect(quotaLastUpdatedAge(now - 20_000, now, zh)).toBe(
      "上次更新时间：刚刚",
    );
    expect(quotaLastUpdatedAge(now - 120_000, now, zh)).toBe(
      "上次更新时间：2 分钟前",
    );
    expect(quotaLastUpdatedAge(null, now, en)).toBeNull();
  });

  it("formats stale notes, plan labels, next refresh clock and zh mappings", () => {
    const now = 1_800_000_000_000;
    const en: Translate = (source, vars) => translate("en", source, vars);
    const zh: Translate = (source, vars) => translate("zh", source, vars);
    expect(quotaStaleNote(now - 120_000, now, en)).toBe(
      "Last successful read: 2 min ago, reusing cached result",
    );
    expect(quotaStaleNote(null, now, en)).toBe("Last successful read");
    expect(quotaStaleNote(now - 120_000, now, zh)).toBe(
      "上次成功读取：2 分钟前，沿用上次结果（继续使用缓存）",
    );
    expect(formatQuotaPlan(" plus ")).toBe("Plus");
    expect(formatQuotaPlan("Pro")).toBe("Pro");
    expect(formatNextRefreshClock(new Date(2026, 0, 1, 9, 5).getTime())).toBe(
      "09:05",
    );
    expect(zh("Refresh quota")).toBe("刷新额度");
    expect(zh("Refreshing…")).toBe("刷新中…");
    expect(zh("Refresh all")).toBe("刷新全部");
    expect(zh("View details")).toBe("查看详情");
    expect(zh("View note")).toBe("查看说明");
    expect(zh("No official plan")).toBe("无官方套餐");
    expect(zh("No official plan quota")).toBe("无官方套餐额度");
    expect(zh("CLI not detected")).toBe("未检测到本机 CLI");
    expect(zh("Full usage →")).toBe("查看完整额度 →");
    expect(zh("Normal")).toBe("正常");
    expect(zh(" · next auto refresh at {time}", { time: "13:52" })).toBe(
      " · 下次自动刷新 13:52",
    );
  });

  it("builds compact window labels and ordered per-window entries", () => {
    const en: Translate = (source, vars) => translate("en", source, vars);
    const zh: Translate = (source, vars) => translate("zh", source, vars);
    expect(compactQuotaWindowLabel(300, en)).toBe("5h");
    expect(compactQuotaWindowLabel(1440, en)).toBe("Daily");
    expect(compactQuotaWindowLabel(10_080, en)).toBe("Weekly");
    expect(compactQuotaWindowLabel(null, en)).toBe("Primary");
    expect(compactQuotaWindowLabel(120, en)).toBe("2h window");
    expect(compactQuotaWindowLabel(90, en)).toBe("90m window");
    expect(compactQuotaWindowLabel(300, zh)).toBe("5 小时");
    expect(compactQuotaWindowLabel(1440, zh)).toBe("每日");
    expect(compactQuotaWindowLabel(10_080, zh)).toBe("每周");
    expect(compactQuotaWindowLabel(null, zh)).toBe("主要");
    expect(compactQuotaWindowLabel(120, zh)).toBe("2 小时窗口");
    expect(compactQuotaWindowLabel(90, zh)).toBe("90 分钟窗口");
    const snapshot = snapshotFixture({
      provider_id: "codex",
      display_name: "Codex",
      status: "ready",
      groups: [
        {
          id: "codex",
          name: "Codex",
          windows: [
            windowFixture({
              id: "weekly",
              window_minutes: 10_080,
              remaining_percent: 78,
              used_percent: 22,
            }),
            windowFixture({
              id: "5h",
              window_minutes: 300,
              remaining_percent: 84,
              used_percent: 16,
            }),
          ],
        },
        {
          id: "other",
          name: "Other",
          windows: [
            windowFixture({
              id: "other-5h",
              window_minutes: 300,
              remaining_percent: 20,
              used_percent: 80,
            }),
          ],
        },
      ],
    });
    expect(compactQuotaWindows(snapshot)).toEqual([
      {
        minutes: 300,
        remaining: 20,
        displayPercent: 20,
        tone: "warning",
      },
      {
        minutes: 10_080,
        remaining: 78,
        displayPercent: 78,
        tone: "ok",
      },
    ]);
    expect(
      compactQuotaWindows(
        snapshotFixture({
          provider_id: "codex",
          display_name: "Codex",
          status: "ready",
          groups: [],
        }),
      ),
    ).toEqual([]);
  });

  it("filters plan labels and decides detail availability", () => {
    const t: Translate = (source, vars) => translate("en", source, vars);
    const ready = (remaining: number | null) =>
      snapshotFixture({
        provider_id: "codex",
        display_name: "Codex",
        status: "ready",
        plan: " plus ",
        groups:
          remaining === null
            ? []
            : [
                {
                  id: "codex",
                  name: "Codex",
                  windows: [
                    windowFixture({
                      id: "5h",
                      window_minutes: 300,
                      remaining_percent: remaining,
                      used_percent: 100 - remaining,
                    }),
                  ],
                },
              ],
      });
    expect(quotaPickerPlanLabel(null)).toBeNull();
    expect(quotaPickerPlanLabel(undefined)).toBeNull();
    expect(quotaPickerPlanLabel(ready(80))).toBe("Plus");
    expect(
      quotaPickerPlanLabel(
        snapshotFixture({
          provider_id: "opencode",
          display_name: "OpenCode",
          status: "unsupported",
          plan: "Ignored",
        }),
      ),
    ).toBeNull();
    expect(quotaPickerHasDetails(ready(80))).toBe(true);
    expect(quotaPickerHasDetails(ready(null))).toBe(false);
    const errorWithCached = { ...ready(80), status: "error" as const };
    expect(quotaPickerHasDetails(errorWithCached)).toBe(false);
    expect(quotaPickerHasDetails({ ...errorWithCached, stale: true })).toBe(
      true,
    );
    expect(
      quotaPickerHasDetails({
        ...ready(null),
        status: "error" as const,
        stale: true,
      }),
    ).toBe(false);
    expect(quotaPickerHasDetails(undefined)).toBe(false);
    expect(compactQuotaSummary(errorWithCached, t)).toEqual({
      summary: "5h 80%",
      tone: "ok",
      low: false,
    });
  });

  it("formats stale inline and warning copy with zh mappings", () => {
    const now = 1_800_000_000_000;
    const en: Translate = (source, vars) => translate("en", source, vars);
    const zh: Translate = (source, vars) => translate("zh", source, vars);
    expect(quotaPickerStaleInlineNote(now - 120_000, now, en)).toBe(
      "Read failed · cached 2 min ago",
    );
    expect(quotaPickerStaleInlineNote(null, now, en)).toBe("Read failed");
    expect(quotaPickerStaleInlineNote(now - 120_000, now, zh)).toBe(
      "读取失败 · 沿用 2 分钟前结果",
    );
    expect(quotaStaleWarningCopy(now - 120_000, now, en)).toBe(
      "Read failed; using the successful result from 2 min ago. Close and click Refresh quota in the footer to retry.",
    );
    expect(quotaStaleWarningCopy(null, now, en)).toBe("Read failed");
    expect(quotaStaleWarningCopy(now - 120_000, now, zh)).toBe(
      "读取失败，沿用 2 分钟前的成功结果；可关闭后点底栏「刷新额度」重试。",
    );
    expect(zh("5h")).toBe("5 小时");
    expect(zh("Daily")).toBe("每日");
    expect(zh("Weekly")).toBe("每周");
    expect(zh("Primary")).toBe("主要");
    expect(zh("{hours}h window", { hours: 2 })).toBe("2 小时窗口");
    expect(zh("{minutes}m window", { minutes: 45 })).toBe("45 分钟窗口");
    expect(zh("Plan · remaining")).toBe("官方套餐 · 剩余");
    expect(zh("Official plan · this host")).toBe("官方套餐 · 本机账号");
    expect(zh("Read failed · cached {age}", { age: "2 分钟前" })).toBe(
      "读取失败 · 沿用 2 分钟前结果",
    );
    expect(
      zh(
        "Read failed; using the successful result from {age}. Close and click Refresh quota in the footer to retry.",
        { age: "2 分钟前" },
      ),
    ).toBe(
      "读取失败，沿用 2 分钟前的成功结果；可关闭后点底栏「刷新额度」重试。",
    );
    expect(
      zh(
        "Inline shows Gemini Models; all groups and windows for this account are listed here.",
      ),
    ).toBe("行内仅显示 Gemini Models；此处列出该账号的全部分组与窗口。");
    expect(zh("{hours}h", { hours: 2 })).toBe("2小时");
    expect(zh("{minutes}m", { minutes: 5 })).toBe("5分钟");
  });
});

describe("startup official-plan quota refresh", () => {
  it("preloads the quota cache once on a local embedded host and reuses it", async () => {
    const user = userEvent.setup();
    const response = quotaResponse(Date.now());
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, quotaDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    const fakes = attachQuota(
      client,
      async () => response,
      async () => response,
    );
    renderApp(client);
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fakes.getProviderQuotas).not.toHaveBeenCalled();

    await openModels(user);
    const footer = await selectQuotaAgent(user, "Codex");
    const windows = footer.querySelectorAll("[data-picker-quota-window]");
    expect(windows).toHaveLength(2);
    expect(windows[0]).toHaveTextContent("5h");
    expect(windows[0]).toHaveTextContent("84%");
    expect(windows[1]).toHaveTextContent("Weekly");
    expect(windows[1]).toHaveTextContent("78%");
    expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1);
    expect(fakes.getProviderQuotas).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Full usage →" }));
    const usage = await screen.findByRole("region", { name: "Usage" });
    expect(
      within(usage).getByRole("region", { name: "Official plan quotas" }),
    ).toBeInTheDocument();
    expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1);
    expect(fakes.getProviderQuotas).not.toHaveBeenCalled();
  });

  it("waits until provider_refresh settles before refreshing quotas", async () => {
    const descriptor = quotaDescriptor();
    for (const provider of descriptor.available_providers) {
      provider.health = { status: "not_installed", detail: null };
    }
    const response = quotaResponse(Date.now());
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor);
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    const fakes = attachQuota(
      client,
      async () => response,
      async () => response,
    );
    const original = client.submit.getMockImplementation();
    let resolveProviderRefresh: ((value: unknown) => void) | null = null;
    client.submit.mockImplementation((command: unknown) => {
      if (commandMethod(command) === "provider_refresh") {
        return new Promise((resolve) => {
          resolveProviderRefresh = resolve;
        });
      }
      return original?.(command) ?? Promise.resolve({});
    });
    renderApp(client);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    await act(async () => {
      await Promise.resolve();
    });
    expect(fakes.refreshProviderQuotas).not.toHaveBeenCalled();

    const settled = quotaDescriptor();
    await act(async () => {
      resolveProviderRefresh?.({ providers: settled.available_providers });
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1);
  });

  it("waits for an in-flight provider refresh even when the descriptor becomes ready", async () => {
    const stale = quotaDescriptor();
    for (const provider of stale.available_providers) {
      provider.health = { status: "not_installed", detail: null };
    }
    const response = quotaResponse(Date.now());
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, stale);
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    const fakes = attachQuota(
      client,
      async () => response,
      async () => response,
    );
    const original = client.submit.getMockImplementation();
    let resolveProviderRefresh: ((value: unknown) => void) | null = null;
    client.submit.mockImplementation((command: unknown) => {
      if (commandMethod(command) === "provider_refresh") {
        return new Promise((resolve) => {
          resolveProviderRefresh = resolve;
        });
      }
      return original?.(command) ?? Promise.resolve({});
    });
    renderApp(client);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );

    act(() => {
      client.store.setHostDescriptor(HOST_ID, quotaDescriptor());
    });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fakes.refreshProviderQuotas).not.toHaveBeenCalled();

    const settled = quotaDescriptor();
    await act(async () => {
      resolveProviderRefresh?.({ providers: settled.available_providers });
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1);
  });

  it("never refreshes quotas on a remote host", async () => {
    const response = quotaResponse(Date.now());
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, quotaDescriptor("remote_headless"));
    client.http.listProjects.mockResolvedValue([project()]);
    seedThread(client);
    const fakes = attachQuota(
      client,
      async () => response,
      async () => response,
    );
    renderApp(client);
    await screen.findByRole("complementary", { name: /projects/i });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fakes.refreshProviderQuotas).not.toHaveBeenCalled();
    expect(fakes.getProviderQuotas).not.toHaveBeenCalled();
  });
});

describe("useProviderQuotas schedule and cache", () => {
  async function flush() {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
  }

  async function advance(ms: number) {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ms);
    });
    await flush();
  }

  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("auto-refreshes only while enabled and reuses the cache on quick reopen", async () => {
    const start = 1_800_000_000_000;
    vi.setSystemTime(start);
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const getProviderQuotas = vi.fn(async () => {
      const now = Date.now();
      const snapshots = baseSnapshots(now).map((snapshot) => ({
        ...snapshot,
        next_refresh_at: now + 300_000,
        refresh_allowed_at: now + 60_000,
      }));
      return quotaResponse(now, snapshots);
    });
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    );
    const { rerender, unmount } = renderHook(
      ({ enabled }: { enabled: boolean }) =>
        useProviderQuotas({
          hostId: HOST_ID,
          http: { getProviderQuotas },
          enabled,
        }),
      { wrapper, initialProps: { enabled: true } },
    );
    await flush();
    expect(getProviderQuotas).toHaveBeenCalledTimes(1);

    await advance(299_000);
    expect(getProviderQuotas).toHaveBeenCalledTimes(1);
    await advance(1_000);
    expect(getProviderQuotas).toHaveBeenCalledTimes(2);

    rerender({ enabled: false });
    await flush();
    await advance(30_000);
    rerender({ enabled: true });
    await flush();
    expect(getProviderQuotas).toHaveBeenCalledTimes(2);

    rerender({ enabled: false });
    await flush();
    await advance(600_000);
    expect(getProviderQuotas).toHaveBeenCalledTimes(2);
    unmount();
  });
});
