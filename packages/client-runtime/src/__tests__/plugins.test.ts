/** @vitest-environment jsdom */

import type {
  PluginListResponse,
  PluginSummary,
  ServerEvent,
} from "@braid/protocol-ts";
import { describe, expect, it, vi } from "vitest";
import { HttpClient } from "../http-client";
import { createBraidStore } from "../store";

function jsonResponse(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
  } as unknown as Response;
}

function pluginSummary(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    qualified_key: "braid.agent-team",
    id: "agent-team",
    publisher: "braid",
    name: "Agent Team",
    description: "Multi-agent Agent Team.",
    version: "1.0.0",
    execution: "sidecar",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["agent-team"],
    access_growth: false,
    capabilities: ["thread:read"],
    contributes: {
      panels: [],
      settings: [],
      settings_sections: [],
      composer_mentions: [],
      commands: [],
      mcp_servers: [],
      agents: [],
      skills: [],
    },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

describe("HttpClient plugin surface", () => {
  it("binds every prototype method so detached references stay callable", async () => {
    const fetchImpl = vi.fn(async () => jsonResponse({}));
    const client = new HttpClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });
    const prototypeMethods = Object.getOwnPropertyNames(
      HttpClient.prototype,
    ).filter((name) => name !== "constructor");
    expect(prototypeMethods.length).toBeGreaterThan(50);
    for (const name of prototypeMethods) {
      expect(
        Object.hasOwn(client, name),
        `HttpClient.${name} must be bound as an own property`,
      ).toBe(true);
    }

    const detachedList = client.listPlugins;
    await detachedList();
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [
      string,
      RequestInit,
    ];
    expect(url).toBe("http://127.0.0.1:9000/api/plugins");
    expect(init.method).toBe("GET");
  });

  it("refreshes the marketplace catalog over POST and returns catalog_status", async () => {
    const catalogStatus = {
      url: "https://github.com/hengboy/braid-plugins.git",
      git_ref: "main",
      commit: "abc123",
      fetched_at: 10,
      cached: true,
      error: null,
    };
    const refreshed: PluginListResponse = {
      revision: 4,
      plugins: [pluginSummary({ catalog_commit: "abc123" })],
      catalog_sources: ["https://github.com/hengboy/braid-plugins.git"],
      catalog_status: catalogStatus,
    };
    const fetchImpl = vi.fn(async () => jsonResponse(refreshed));
    const client = new HttpClient({
      baseUrl: "http://127.0.0.1:9000",
      fetchImpl,
    });

    await expect(client.refreshPlugins()).resolves.toEqual(refreshed);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [
      string,
      RequestInit,
    ];
    expect(url).toBe("http://127.0.0.1:9000/api/plugins/refresh");
    expect(init.method).toBe("POST");
    expect(init.body).toBeUndefined();
  });

  it("serializes plugin marketplace, settings and panel requests", async () => {
    const list: PluginListResponse = {
      revision: 2,
      plugins: [pluginSummary()],
      catalog_sources: ["bundled"],
    };
    const validation = {
      valid: true,
      qualified_key: "braid.agent-team",
      version: "1.0.0",
      content_hash: "abc",
      execution: "sidecar" as const,
      checks: [{ code: "manifest", passed: true, message: "ok" }],
    };
    const action = {
      revision: 3,
      plugin: pluginSummary(),
      message: "installed",
    };
    const settings = {
      qualified_key: "braid.agent-team",
      values: { on: true },
    };
    const panel = {
      title: "Agent Team",
      nodes: [],
      updated_at: 10,
    };
    const panelAction = {
      ok: true,
      message: "done",
      nodes: [],
      close_dialog: false,
    };
    const commandResponse = {
      ok: true,
      message: "role settings opened",
      result: { section: "agent-team" },
      close_dialog: false,
    };
    const audit = {
      entries: [
        {
          ts: 1,
          actor: "operator",
          plugin_key: "braid.agent-team",
          action: "install",
          outcome: "ok",
          detail: "",
        },
      ],
    };

    const fetchImpl = vi.fn(
      async (url: string, init?: RequestInit): Promise<Response> => {
        if (url.endsWith("/api/plugins/validate"))
          return jsonResponse(validation);
        if (url.endsWith("/api/plugins/install")) return jsonResponse(action);
        if (url.includes("/update")) return jsonResponse(action);
        if (url.includes("/rollback")) return jsonResponse(action);
        if (url.includes("/enable")) return jsonResponse(action);
        if (url.includes("/disable")) return jsonResponse(action);
        if (url.includes("/settings")) {
          return jsonResponse(settings);
        }
        if (url.includes("/panels/") && url.endsWith("/render")) {
          return jsonResponse(panel);
        }
        if (url.includes("/panels/") && url.endsWith("/action")) {
          return jsonResponse(panelAction);
        }
        if (url.includes("/commands/")) {
          return jsonResponse(commandResponse);
        }
        if (url.includes("/api/plugins/audit")) return jsonResponse(audit);
        if (init?.method === "DELETE") return jsonResponse(action);
        return jsonResponse(list);
      },
    );
    const client = new HttpClient({
      baseUrl: "http://127.0.0.1:9000",
      token: "tok",
      fetchImpl,
    });

    await expect(client.listPlugins()).resolves.toEqual(list);
    await expect(
      client.validatePlugin({ path: "/plugins/example" }),
    ).resolves.toEqual(validation);
    await expect(
      client.installPlugin({
        source: { kind: "local-path", location: "/plugins/example" },
        approve_access_growth: false,
      }),
    ).resolves.toEqual(action);
    await expect(client.enablePlugin("braid.agent_team")).resolves.toEqual(
      action,
    );
    await expect(client.disablePlugin("braid.agent_team")).resolves.toEqual(
      action,
    );
    await expect(
      client.updatePlugin("braid.agent_team", { approve_access_growth: true }),
    ).resolves.toEqual(action);
    await expect(client.rollbackPlugin("braid.agent_team")).resolves.toEqual(
      action,
    );
    await expect(
      client.uninstallPlugin("braid.agent_team", { purgeData: true }),
    ).resolves.toEqual(action);
    await expect(client.getPluginSettings("braid.agent_team")).resolves.toEqual(
      settings,
    );
    await expect(
      client.updatePluginSettings("braid.agent_team", { values: { on: true } }),
    ).resolves.toEqual(settings);
    await expect(
      client.renderPluginPanel("braid.agent_team", "overview", {
        thread_id: "thread-1",
        surface: "settings_section",
        scope: "project",
      }),
    ).resolves.toEqual(panel);
    await expect(
      client.invokePluginPanelAction("braid.agent_team", "overview", {
        action_id: "refresh",
        payload: { tab: "all" },
        surface: "settings_section",
        scope: "thread",
      }),
    ).resolves.toEqual(panelAction);
    await expect(
      client.invokePluginCommand("braid.agent_team", "agent-team.open_roles", {
        payload: { source: "palette" },
        project_id: "proj-1",
        thread_id: "thread-1",
        scope: "thread",
      }),
    ).resolves.toEqual(commandResponse);
    await expect(client.listPluginAudit(5)).resolves.toEqual(audit);

    const calls = fetchImpl.mock.calls.map(([url, init]) => ({
      url,
      method: init?.method,
      body: init?.body ? JSON.parse(String(init.body)) : undefined,
    }));
    expect(calls[0]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins",
      method: "GET",
      body: undefined,
    });
    expect(calls[1]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/validate",
      method: "POST",
      body: { path: "/plugins/example" },
    });
    expect(calls[2]?.body).toEqual({
      source: { kind: "local-path", location: "/plugins/example" },
      approve_access_growth: false,
    });
    expect(calls[3]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/braid.agent_team/enable",
    );
    expect(calls[4]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/braid.agent_team/disable",
    );
    expect(calls[5]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.agent_team/update",
      method: "POST",
      body: { approve_access_growth: true },
    });
    expect(calls[6]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/braid.agent_team/rollback",
    );
    expect(calls[7]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.agent_team?purge_data=true",
      method: "DELETE",
      body: undefined,
    });
    expect(calls[8]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/braid.agent_team/settings",
    );
    expect(calls[9]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.agent_team/settings",
      method: "PUT",
      body: { values: { on: true } },
    });
    expect(calls[10]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.agent_team/panels/overview/render",
      method: "POST",
      body: {
        thread_id: "thread-1",
        surface: "settings_section",
        scope: "project",
      },
    });
    expect(calls[11]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.agent_team/panels/overview/action",
      method: "POST",
      body: {
        action_id: "refresh",
        payload: { tab: "all" },
        surface: "settings_section",
        scope: "thread",
      },
    });
    expect(calls[12]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.agent_team/commands/agent-team.open_roles",
      method: "POST",
      body: {
        payload: { source: "palette" },
        project_id: "proj-1",
        thread_id: "thread-1",
        scope: "thread",
      },
    });
    expect(calls[13]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/audit?limit=5",
    );
  });
});

describe("plugin store projection", () => {
  it("stores plugin list snapshots and advances revision on plugins_changed", () => {
    const store = createBraidStore();
    const hostId = "host-plugins";
    const fallback = store.getState().hosts.unconnected;
    expect(fallback.plugins).toEqual({
      revision: 0,
      loaded: false,
      items: [],
      catalogSources: [],
      catalogStatus: null,
    });

    const catalogStatus = {
      url: "https://github.com/hengboy/braid-plugins.git",
      git_ref: "main",
      commit: "abc123",
      fetched_at: 10,
      cached: true,
      error: null,
    };
    const list: PluginListResponse = {
      revision: 3,
      plugins: [pluginSummary({ catalog_commit: "abc123" })],
      catalog_sources: ["https://github.com/hengboy/braid-plugins.git"],
      catalog_status: catalogStatus,
    };
    store.setPlugins(hostId, list);
    let plugins = store.getState().hosts[hostId]?.plugins;
    expect(plugins).toEqual({
      revision: 3,
      loaded: true,
      items: list.plugins,
      catalogSources: list.catalog_sources,
      catalogStatus,
    });

    // A response without catalog_status clears the remembered status.
    store.setPlugins("host-no-catalog-status", {
      revision: 1,
      plugins: [],
      catalog_sources: [],
    });
    expect(
      store.getState().hosts["host-no-catalog-status"]?.plugins.catalogStatus,
    ).toBeNull();

    const apply = (event: ServerEvent) => {
      store.applyEvent(hostId, { seq: 0, stream_id: "host", event });
    };
    apply({ type: "plugins_changed", revision: 5, reason: "enable" });
    plugins = store.getState().hosts[hostId]?.plugins;
    expect(plugins?.revision).toBe(5);
    expect(plugins?.loaded).toBe(true);
    expect(plugins?.items).toEqual(list.plugins);

    // A replayed older revision never regresses the newest revision.
    apply({ type: "plugins_changed", revision: 4, reason: "replay" });
    plugins = store.getState().hosts[hostId]?.plugins;
    expect(plugins?.revision).toBe(5);

    apply({ type: "plugins_changed", revision: 8, reason: "update" });
    plugins = store.getState().hosts[hostId]?.plugins;
    expect(plugins?.revision).toBe(8);
  });
});
