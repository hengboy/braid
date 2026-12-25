import path from "node:path";
import type { MenuItemConstructorOptions, NativeImage, Tray } from "electron";
import { app } from "electron";
import {
  aboutText,
  actionForMenuId,
  actionRevealsWindow,
  boundedTrayMenuModel,
  dockBadgeCount,
  type MenuEntry,
  menuSignature,
  menuSpec,
  parseTrayMenuModel,
  trayBadge,
} from "./tray-menu";
import type { TrayAction, TrayMenuModel } from "./types";

export type TrayControllerOptions = {
  showMainWindow: () => void;
  onQuit: () => Promise<void>;
  onForwardAction: (action: TrayAction) => void;
  getAboutText: () => string;
  onBadge?: (payload: { badge: string | null; tooltip: string }) => void;
  iconDir?: string;
};

/**
 * Native tray status menu. Presentation only: the workbench publishes the
 * bounded model and this controller suppresses unchanged rebuilds.
 */
export class TrayController {
  private tray: Tray | null = null;
  private signature: string | null = null;
  private menu: Electron.Menu | null = null;
  private readonly options: TrayControllerOptions;

  constructor(options: TrayControllerOptions) {
    this.options = options;
  }

  create(): void {
    if (this.tray) {
      return;
    }
    const electron = require("electron") as typeof import("electron");
    const dir =
      this.options.iconDir ?? path.join(__dirname, "..", "build", "icons");
    let image: NativeImage;
    if (process.platform === "darwin") {
      image = electron.nativeImage.createFromPath(
        path.join(dir, "tray-template.png"),
      );
      if (!image.isEmpty()) {
        image = image.resize({ width: 18, height: 18 });
        image.setTemplateImage(true);
      }
    } else if (process.platform === "win32") {
      image = electron.nativeImage.createFromPath(path.join(dir, "icon.ico"));
      if (image.isEmpty()) {
        image = electron.nativeImage.createFromPath(path.join(dir, "icon.png"));
      }
    } else {
      image = electron.nativeImage.createFromPath(path.join(dir, "icon.png"));
    }
    this.tray = new electron.Tray(image);
    this.tray.setToolTip(trayBadge(null).tooltip);
    const initial = boundedTrayMenuModel(parseTrayMenuModel({}));
    this.signature = menuSignature(initial);
    this.applyModel(initial);
    this.tray.on("click", () => {
      if (process.platform !== "darwin") {
        this.tray?.popUpContextMenu(this.menu ?? undefined);
      }
    });
    this.tray.on("right-click", () => {
      if (process.platform === "darwin") {
        this.tray?.popUpContextMenu(this.menu ?? undefined);
      }
    });
    this.tray.on("double-click", () => {
      this.options.showMainWindow();
    });
  }

  private entryToTemplate(entry: MenuEntry): MenuItemConstructorOptions {
    switch (entry.kind) {
      case "item":
        return {
          id: entry.id,
          label: entry.label,
          enabled: entry.enabled,
          click: () => this.handleMenuId(entry.id),
        };
      case "check":
        return {
          id: entry.id,
          label: entry.label,
          enabled: entry.enabled,
          type: "checkbox",
          checked: entry.checked,
          click: () => this.handleMenuId(entry.id),
        };
      case "submenu":
        return {
          label: entry.label,
          submenu: entry.entries.map((child) => this.entryToTemplate(child)),
        };
      case "separator":
        return { type: "separator" };
    }
  }

  private applyModel(model: TrayMenuModel): void {
    const electron = require("electron") as typeof import("electron");
    const spec = menuSpec(model);
    const template = spec.entries.map((entry) => this.entryToTemplate(entry));
    this.menu = electron.Menu.buildFromTemplate(template);
    this.tray?.setContextMenu(this.menu);
  }

  installMenu(rawModel: unknown): void {
    if (!this.tray) {
      return;
    }
    const model = boundedTrayMenuModel(parseTrayMenuModel(rawModel));
    const signature = menuSignature(model);
    if (signature === this.signature) {
      return;
    }
    this.applyModel(model);
    this.signature = signature;
  }

  get bounds(): Electron.Rectangle | null {
    if (!this.tray) {
      return null;
    }
    try {
      return this.tray.getBounds();
    } catch {
      return null;
    }
  }

  setBadge(rawCount: unknown): void {
    const count =
      typeof rawCount === "number" && Number.isFinite(rawCount)
        ? rawCount
        : null;
    const { badge, tooltip } = trayBadge(count);
    if (this.tray) {
      if (process.platform === "darwin") {
        this.tray.setTitle(badge ?? "");
      }
      this.tray.setToolTip(tooltip);
    }
    try {
      const dock = dockBadgeCount(count);
      if (typeof app.setBadgeCount === "function") {
        app.setBadgeCount(dock ?? 0);
      }
    } catch {
      // Dock badges are best-effort on platforms that ignore them.
    }
    this.options.onBadge?.({ badge, tooltip });
  }

  handleMenuId(id: string): void {
    switch (id) {
      case "open":
        this.options.showMainWindow();
        return;
      case "about":
        this.showAbout();
        return;
      case "quit":
      case "app-quit":
        void this.options.onQuit();
        return;
      default: {
        const action = actionForMenuId(id);
        if (!action) {
          return;
        }
        if (actionRevealsWindow(action)) {
          this.options.showMainWindow();
        }
        this.options.onForwardAction(action);
      }
    }
  }

  showAbout(): void {
    const electron = require("electron") as typeof import("electron");
    void electron.dialog.showMessageBox({
      type: "info",
      title: "About Braid",
      message: "About Braid",
      detail: this.options.getAboutText(),
      buttons: ["OK"],
    });
  }

  dispose(): void {
    this.tray?.destroy();
    this.tray = null;
    this.menu = null;
    this.signature = null;
  }
}

/** Build about copy from the sidecar descriptor. */
export function aboutFromDescriptor(
  version: string,
  descriptor: {
    protocol_version: number;
    display_name: string;
    host_id: string;
  },
): string {
  return aboutText(
    version,
    descriptor.protocol_version,
    descriptor.display_name,
    descriptor.host_id,
  );
}
