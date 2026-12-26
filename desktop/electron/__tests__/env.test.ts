import { describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({
  app: {
    isPackaged: true,
    setName: vi.fn(),
    setAppUserModelId: vi.fn(),
    setPath: vi.fn(),
  },
}));

import { buildSidecarEnv, pluginsDir } from "../env";

describe("desktop sidecar plugin environment", () => {
  it("resolves packaged plugins directory under process.resourcesPath", () => {
    const original = process.resourcesPath;
    Object.defineProperty(process, "resourcesPath", {
      value: "/Applications/Braid.app/Contents/Resources",
      configurable: true,
    });
    try {
      expect(pluginsDir()).toBe(
        "/Applications/Braid.app/Contents/Resources/plugins",
      );
    } finally {
      Object.defineProperty(process, "resourcesPath", {
        value: original,
        configurable: true,
      });
    }
  });

  it("sets BRAID_PLUGINS_DIR to bundled plugins when not explicitly overridden", () => {
    const env = buildSidecarEnv(
      { PATH: "/usr/bin" },
      "/Applications/Braid.app/Contents/Resources/plugins",
    );
    expect(env.BRAID_PLUGINS_DIR).toBe(
      "/Applications/Braid.app/Contents/Resources/plugins",
    );
    expect(env.PATH).toBe("/usr/bin");
  });

  it("preserves an explicit BRAID_PLUGINS_DIR override", () => {
    const env = buildSidecarEnv(
      { PATH: "/usr/bin", BRAID_PLUGINS_DIR: "/custom/plugins" },
      "/Applications/Braid.app/Contents/Resources/plugins",
    );
    expect(env.BRAID_PLUGINS_DIR).toBe("/custom/plugins");
  });
});
