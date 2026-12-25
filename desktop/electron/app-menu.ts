export type AppMenuItemSpec =
  | { kind: "separator" }
  | { kind: "role"; role: string; label?: string }
  | {
      kind: "item";
      id: string;
      label: string;
      accelerator?: string;
      command: "quit";
    };

export type AppMenuSpec = {
  label: string;
  items: AppMenuItemSpec[];
};

/**
 * macOS application menu: App/Edit/Window roles only. Quit is routed through
 * the shell quit guard, and there is deliberately no View menu (no reload,
 * zoom or devtools accelerators). Windows/Linux install no menu bar.
 */
export function macAppMenuSpec(): AppMenuSpec[] {
  return [
    {
      label: "Braid",
      items: [
        { kind: "role", role: "about", label: "About Braid" },
        { kind: "separator" },
        { kind: "role", role: "services" },
        { kind: "separator" },
        { kind: "role", role: "hide", label: "Hide Braid" },
        { kind: "role", role: "hideOthers" },
        { kind: "role", role: "unhide" },
        { kind: "separator" },
        {
          kind: "item",
          id: "app-quit",
          label: "Quit Braid",
          accelerator: "CmdOrCtrl+Q",
          command: "quit",
        },
      ],
    },
    {
      label: "Edit",
      items: [
        { kind: "role", role: "undo" },
        { kind: "role", role: "redo" },
        { kind: "separator" },
        { kind: "role", role: "cut" },
        { kind: "role", role: "copy" },
        { kind: "role", role: "paste" },
        { kind: "role", role: "pasteAndMatchStyle" },
        { kind: "role", role: "delete" },
        { kind: "role", role: "selectAll" },
      ],
    },
    {
      label: "Window",
      items: [
        { kind: "role", role: "minimize" },
        { kind: "role", role: "zoom" },
        { kind: "separator" },
        { kind: "role", role: "front" },
      ],
    },
  ];
}

/** Convert the pure spec into Electron MenuItemConstructorOptions-shaped objects. */
export function buildAppMenuTemplate(
  spec: AppMenuSpec[],
  onQuit: () => void,
): Array<Record<string, unknown>> {
  return spec.map((menu) => ({
    label: menu.label,
    submenu: menu.items.map((item) => {
      if (item.kind === "separator") {
        return { type: "separator" };
      }
      if (item.kind === "role") {
        return {
          role: item.role,
          ...(item.label ? { label: item.label } : {}),
        };
      }
      return {
        label: item.label,
        ...(item.accelerator ? { accelerator: item.accelerator } : {}),
        click: onQuit,
      };
    }),
  }));
}
