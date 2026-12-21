import type {
  HostDescriptor,
  ProviderQuotaSnapshot,
  ProviderQuotasResponse,
  ProviderQuotaWindow,
} from "@braid/protocol-ts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useProviderQuotas } from "../features/provider-quota";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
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
      expect(fakes.getProviderQuotas).toHaveBeenCalledTimes(1),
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
    expect(
      within(claude).getByText(
        "Backend message: Claude CLI is configured with an API key",
      ),
    ).toBeInTheDocument();
    expect(
      within(claude).queryByRole("button", { name: /Refresh|Retry/i }),
    ).toBeNull();
    expect(
      within(claude).queryByRole("button", { name: /Sign in|Install|Copy/i }),
    ).toBeNull();
    expect(claude.querySelector('[data-agent-logo="claude"]')).not.toBeNull();

    const codex = within(section).getByRole("article", { name: "Codex" });
    expect(within(codex).getByText("5-hour window")).toBeInTheDocument();
    expect(within(codex).getByText("Weekly window")).toBeInTheDocument();
    expect(within(codex).getByText("Remaining 84%")).toBeInTheDocument();
    expect(within(codex).getByText("Remaining 78%")).toBeInTheDocument();
    expect(within(codex).getByText(/Used 16% · Resets in/)).toBeInTheDocument();
    expect(within(codex).getByText(/Used 22% · Mon 9:00/)).toBeInTheDocument();
    expect(within(codex).getByText("Plus")).toBeInTheDocument();
    expect(
      within(codex).getByRole("button", { name: "Refresh" }),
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
      within(antigravity).queryByRole("button", { name: /Refresh|Retry/i }),
    ).toBeNull();
    expect(
      within(antigravity).queryByRole("button", {
        name: /Sign in|Login|Install|Copy/i,
      }),
    ).toBeNull();
  });

  it("disables refresh all and per-card refresh during the server cooldown", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const snapshots = baseSnapshots(now).map((snapshot) =>
      snapshot.provider_id === "codex"
        ? { ...snapshot, refresh_allowed_at: now + 42_000 }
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
    const cardRefresh = within(codex).getByRole("button", {
      name: /^Refresh in \d+s$/,
    });
    expect(cardRefresh).toBeDisabled();
    const refreshAll = within(section).getByRole("button", {
      name: /^Refresh in \d+s$/,
    });
    expect(refreshAll).toBeDisabled();
  });

  it("refreshes all providers and applies the returned response and cooldown", async () => {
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
    const fakes = attachQuota(
      client,
      async () => initial,
      async () => refreshed,
    );
    renderApp(client);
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
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
    );
    expect(fakes.refreshProviderQuotas).toHaveBeenCalledWith(undefined);
    expect(await within(codex).findByText("Remaining 50%")).toBeInTheDocument();
    const cooldownButton = within(codex).getByRole("button", {
      name: /^Refresh in \d+s$/,
    });
    expect(cooldownButton).toBeDisabled();
  });

  it("toggles inline details with source, timing and raw output", async () => {
    const user = userEvent.setup();
    mountApp({ response: quotaResponse(Date.now()) });
    const usage = await openUsage(user);
    const section = await within(usage).findByRole("region", {
      name: "Official plan quotas",
    });
    const codex = await within(section).findByRole("article", {
      name: "Codex",
    });
    expect(within(codex).queryByText("raw-codex-quota-output")).toBeNull();
    const details = within(codex).getByRole("button", { name: "Details" });
    expect(details).toHaveAttribute("aria-expanded", "false");
    await user.click(details);
    expect(details).toHaveAttribute("aria-expanded", "true");
    expect(
      await within(codex).findByText("raw-codex-quota-output"),
    ).toBeInTheDocument();
    expect(
      within(codex).getByText("codex app-server account/rateLimits/read"),
    ).toBeInTheDocument();
    expect(within(codex).getByText("Source")).toBeInTheDocument();
    expect(within(codex).getByText("123 ms")).toBeInTheDocument();
    expect(within(codex).getByText("Exit code")).toBeInTheDocument();
    expect(
      within(codex).getByRole("button", { name: "Hide details" }),
    ).toBeInTheDocument();
  });

  it("marks remaining below 15 percent as danger but leaves 15 percent normal", async () => {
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
    expect(within(codex).getByText("Remaining 15%")).not.toHaveClass(
      "text-danger",
    );
    expect(within(codex).getByText("Remaining 14%")).toHaveClass("text-danger");
    const normalBar = within(codex).getByRole("progressbar", {
      name: "Remaining quota for 5-hour window",
    });
    const dangerBar = within(codex).getByRole("progressbar", {
      name: "Remaining quota for Weekly window",
    });
    expect(normalBar.querySelector("span")).not.toHaveClass("bg-danger");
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
    expect(within(codex).getByText("Last successful read")).toBeInTheDocument();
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
  });
});

describe("provider quota in the composer model picker", () => {
  it("shows compact quota lines, refreshes, and opens full usage", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const { fakes } = mountApp({ response: quotaResponse(now) });
    const agents = await openModels(user);

    const claude = within(agents).getByRole("option", {
      name: "Claude Code",
    });
    expect(claude).toHaveTextContent("API key only");
    const codex = within(agents).getByRole("option", { name: "Codex" });
    expect(codex).toHaveTextContent("Remaining 5h 84% · Weekly 78%");
    const antigravity = within(agents).getByRole("option", {
      name: "Antigravity",
    });
    expect(antigravity).toHaveTextContent("Remaining 5h 64% · Weekly 86%");
    const opencode = within(agents).getByRole("option", {
      name: "OpenCode",
    });
    expect(opencode).toHaveTextContent("No plan quota");

    const footer = document.querySelector<HTMLElement>(
      "[data-picker-quota-footer]",
    );
    expect(footer).not.toBeNull();
    if (!footer) {
      return;
    }
    expect(
      within(footer).getByText(/Auto refresh 5 min · cache 60s/),
    ).toBeInTheDocument();
    await user.click(within(footer).getByRole("button", { name: "Refresh" }));
    await waitFor(() =>
      expect(fakes.refreshProviderQuotas).toHaveBeenCalledTimes(1),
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
    const agents = await openModels(user);
    const codex = within(agents).getByRole("option", { name: "Codex" });
    const line = codex.querySelector('[data-picker-quota-summary="ready"]');
    expect(line).not.toBeNull();
    expect(line).toHaveTextContent("Remaining 5h 14%");
    expect(line).toHaveAttribute("data-quota-low", "true");
    expect(line).toHaveClass("text-danger");
  });

  it("shows a loading skeleton while the quota read is pending", async () => {
    const user = userEvent.setup();
    mountApp({ response: () => new Promise(() => undefined) });
    const agents = await openModels(user);
    expect(
      document.querySelectorAll('[data-picker-quota-summary="loading"]').length,
    ).toBeGreaterThan(0);
    const footer = document.querySelector<HTMLElement>(
      "[data-picker-quota-footer]",
    );
    expect(footer).not.toBeNull();
    if (footer) {
      expect(within(footer).getByText("Loading quotas…")).toBeInTheDocument();
    }
    expect(agents).toBeInTheDocument();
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
    expect(
      within(agents).getByRole("option", { name: "Codex" }),
    ).toBeInTheDocument();
    expect(document.querySelector("[data-picker-quota-summary]")).toBeNull();
    expect(document.querySelector("[data-picker-quota-footer]")).toBeNull();
    expect(screen.queryByRole("button", { name: "Full usage →" })).toBeNull();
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
