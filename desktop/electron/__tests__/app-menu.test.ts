import { describe, expect, it, vi } from "vitest";
import { buildAppMenuTemplate, macAppMenuSpec } from "../app-menu";

describe("macOS application menu", () => {
  it("keeps App/Edit/Window roles and a shell-routed quit entry", () => {
    const spec = macAppMenuSpec();
    expect(spec.map((menu) => menu.label)).toEqual(["Braid", "Edit", "Window"]);
    const app = spec[0];
    expect(
      app.items.some((item) => item.kind === "role" && item.role === "about"),
    ).toBe(true);
    expect(app.items.at(-1)).toEqual({
      kind: "item",
      id: "app-quit",
      label: "Quit Braid",
      accelerator: "CmdOrCtrl+Q",
      command: "quit",
    });
    const edit = spec[1];
    const editRoles = edit.items
      .filter((item) => item.kind === "role")
      .map((item) => (item.kind === "role" ? item.role : ""));
    expect(editRoles).toEqual([
      "undo",
      "redo",
      "cut",
      "copy",
      "paste",
      "pasteAndMatchStyle",
      "delete",
      "selectAll",
    ]);
    const window = spec[2];
    const windowRoles = window.items
      .filter((item) => item.kind === "role")
      .map((item) => (item.kind === "role" ? item.role : ""));
    expect(windowRoles).toEqual(["minimize", "zoom", "front"]);
  });

  it("does not expose a View menu or reload/zoom/devtools accelerators", () => {
    const spec = macAppMenuSpec();
    expect(spec.some((menu) => menu.label === "View")).toBe(false);
    const text = JSON.stringify(spec).toLowerCase();
    for (const forbidden of [
      "reload",
      "forces",
      "toggledevtools",
      "zoomIn".toLowerCase(),
    ]) {
      expect(text).not.toContain(forbidden);
    }
  });

  it("wires the custom quit item to the shell quit guard", () => {
    const quit = vi.fn();
    const template = buildAppMenuTemplate(macAppMenuSpec(), quit);
    const appMenu = template[0] as {
      submenu: Array<{ label?: string; click?: () => void }>;
    };
    const quitItem = appMenu.submenu.find(
      (item) => item.label === "Quit Braid",
    );
    expect(quitItem?.click).toBeTypeOf("function");
    quitItem?.click?.();
    expect(quit).toHaveBeenCalledTimes(1);
  });
});
