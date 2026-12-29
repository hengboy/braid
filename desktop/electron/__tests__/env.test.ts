import { describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({
  app: {
    isPackaged: true,
    setName: vi.fn(),
    setAppUserModelId: vi.fn(),
    setPath: vi.fn(),
  },
}));

import { buildSidecarEnv } from "../env";

describe("desktop sidecar environment", () => {
  it("passes the host environment through without injecting a bundled plugins directory", () => {
    const env = buildSidecarEnv({ PATH: "/usr/bin" });
    expect(env.PATH).toBe("/usr/bin");
    expect(env.BRAID_PLUGINS_DIR).toBeUndefined();
  });

  it("preserves explicit catalog environment overrides", () => {
    const env = buildSidecarEnv({
      PATH: "/usr/bin",
      BRAID_PLUGIN_CATALOG_URL: "https://example.com/plugins.git",
      BRAID_PLUGIN_CATALOG_REF: "main",
    });
    expect(env.BRAID_PLUGIN_CATALOG_URL).toBe(
      "https://example.com/plugins.git",
    );
    expect(env.BRAID_PLUGIN_CATALOG_REF).toBe("main");
  });
});
