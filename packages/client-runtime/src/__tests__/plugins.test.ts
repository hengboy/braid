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
    qualified_key: "braid.collaboration",
    id: "collaboration",
    publisher: "braid",
    name: "Collaboration",
    description: "Multi-agent collaboration.",
    version: "1.0.0",
    execution: "sidecar",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["collaboration"],
    access_growth: false,
    capabilities: ["thread:read"],
    contributes: {
      panels: [],
      settings: [],
      settings_sections: [],
      composer_mentions: [],
      commands: [],
      mcp_servers: [],
      roles: [],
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

  it("serializes plugin marketplace, settings and panel requests", async () => {
    const list: PluginListResponse = {
      revision: 2,
      plugins: [pluginSummary()],
      catalog_sources: ["bundled"],
    };
    const validation = {
      valid: true,
      qualified_key: "braid.collaboration",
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
      qualified_key: "braid.collaboration",
      values: { on: true },
    };
    const panel = {
      title: "Collaboration",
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
      result: { section: "collaboration" },
      close_dialog: false,
    };
    const audit = {
      entries: [
        {
          ts: 1,
          actor: "operator",
          plugin_key: "braid.collaboration",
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
    await expect(client.enablePlugin("braid.collab")).resolves.toEqual(action);
    await expect(client.disablePlugin("braid.collab")).resolves.toEqual(action);
    await expect(
      client.updatePlugin("braid.collab", { approve_access_growth: true }),
    ).resolves.toEqual(action);
    await expect(client.rollbackPlugin("braid.collab")).resolves.toEqual(
      action,
    );
    await expect(
      client.uninstallPlugin("braid.collab", { purgeData: true }),
    ).resolves.toEqual(action);
    await expect(client.getPluginSettings("braid.collab")).resolves.toEqual(
      settings,
    );
    await expect(
      client.updatePluginSettings("braid.collab", { values: { on: true } }),
    ).resolves.toEqual(settings);
    await expect(
      client.renderPluginPanel("braid.collab", "overview", {
        thread_id: "thread-1",
        surface: "settings_section",
        scope: "project",
      }),
    ).resolves.toEqual(panel);
    await expect(
      client.invokePluginPanelAction("braid.collab", "overview", {
        action_id: "refresh",
        payload: { tab: "all" },
        surface: "settings_section",
        scope: "thread",
      }),
    ).resolves.toEqual(panelAction);
    await expect(
      client.invokePluginCommand("braid.collab", "collaboration.open_roles", {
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
      "http://127.0.0.1:9000/api/plugins/braid.collab/enable",
    );
    expect(calls[4]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/braid.collab/disable",
    );
    expect(calls[5]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.collab/update",
      method: "POST",
      body: { approve_access_growth: true },
    });
    expect(calls[6]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/braid.collab/rollback",
    );
    expect(calls[7]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.collab?purge_data=true",
      method: "DELETE",
      body: undefined,
    });
    expect(calls[8]?.url).toBe(
      "http://127.0.0.1:9000/api/plugins/braid.collab/settings",
    );
    expect(calls[9]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.collab/settings",
      method: "PUT",
      body: { values: { on: true } },
    });
    expect(calls[10]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.collab/panels/overview/render",
      method: "POST",
      body: {
        thread_id: "thread-1",
        surface: "settings_section",
        scope: "project",
      },
    });
    expect(calls[11]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.collab/panels/overview/action",
      method: "POST",
      body: {
        action_id: "refresh",
        payload: { tab: "all" },
        surface: "settings_section",
        scope: "thread",
      },
    });
    expect(calls[12]).toEqual({
      url: "http://127.0.0.1:9000/api/plugins/braid.collab/commands/collaboration.open_roles",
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
    });

    const list: PluginListResponse = {
      revision: 3,
      plugins: [pluginSummary()],
      catalog_sources: ["bundled", "/plugins/catalog"],
    };
    store.setPlugins(hostId, list);
    let plugins = store.getState().hosts[hostId]?.plugins;
    expect(plugins).toEqual({
      revision: 3,
      loaded: true,
      items: list.plugins,
      catalogSources: list.catalog_sources,
    });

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
