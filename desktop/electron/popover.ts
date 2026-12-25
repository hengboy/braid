import type { BrowserWindow, Rectangle } from "electron";
import { rendererEntryUrl } from "./env";
import type { ApprovalOpenTarget, PopoverEntry } from "./types";

export const MAX_POPOVER_ENTRIES = 8;
export const MAX_POPOVER_LABEL_CHARS = 80;
export const POPOVER_WIDTH = 360;
export const POPOVER_HEIGHT = 420;
export const POPOVER_MIN_HEIGHT = 72;
export const POPOVER_GAP = 6;
export const POPOVER_SCREEN_MARGIN = 6;
export const POPOVER_AUTO_HIDE_MS = 12_000;

export type ScreenRect = {
  x: number;
  y: number;
  width: number;
  height: number;
};

function clampLabel(label: string): string {
  const points = Array.from(label);
  if (points.length <= MAX_POPOVER_LABEL_CHARS) {
    return label;
  }
  return `${points.slice(0, MAX_POPOVER_LABEL_CHARS - 1).join("")}…`;
}

function usableId(id: string): boolean {
  return id.trim().length > 0;
}

/** Drop unusable entries, cap the list and clamp only labels. */
export function boundedEntries(
  entries: readonly PopoverEntry[],
): PopoverEntry[] {
  return entries
    .filter((entry) => usableId(entry.hostId) && usableId(entry.threadId))
    .slice(0, MAX_POPOVER_ENTRIES)
    .map((entry) => ({
      hostId: entry.hostId,
      threadId: entry.threadId,
      projectId: typeof entry.projectId === "string" ? entry.projectId : null,
      hostName: clampLabel(
        typeof entry.hostName === "string" ? entry.hostName : "",
      ),
      title: clampLabel(typeof entry.title === "string" ? entry.title : ""),
      detail: clampLabel(typeof entry.detail === "string" ? entry.detail : ""),
    }));
}

function clampBetween(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(Math.max(max, min), value));
}

/** Center the popover under the tray icon and keep it inside the work area. */
export function popoverOrigin(
  icon: ScreenRect,
  screen: ScreenRect,
  width: number,
  height: number,
  gap: number,
): { x: number; y: number } {
  const centered = icon.x + Math.trunc((icon.width - width) / 2);
  const x = clampBetween(centered, screen.x, screen.x + screen.width - width);
  const preferredTop = icon.y + icon.height + gap;
  const y = clampBetween(
    preferredTop,
    screen.y,
    screen.y + screen.height - height,
  );
  return { x, y };
}

/** Top-right fallback anchor used when the tray bounds are unavailable. */
export function fallbackOrigin(
  screen: ScreenRect,
  width: number,
  height: number,
  margin: number,
): { x: number; y: number } {
  const x = clampBetween(
    screen.x + screen.width - width - margin,
    screen.x,
    screen.x + screen.width - width,
  );
  const y = clampBetween(
    screen.y + margin,
    screen.y,
    screen.y + screen.height - height,
  );
  return { x, y };
}

/** Constrain a reported card height to the popover range. */
export function clampHeight(height: number): number {
  if (typeof height !== "number" || !Number.isFinite(height)) {
    return POPOVER_HEIGHT;
  }
  return Math.min(POPOVER_HEIGHT, Math.max(POPOVER_MIN_HEIGHT, height));
}

/** Monotonic token that retires superseded auto-hide timers. */
export class PopoverGeneration {
  private value = 0;

  begin(): number {
    this.value += 1;
    return this.value;
  }

  isCurrent(token: number): boolean {
    return this.value === token;
  }
}

export type PopoverStateEntry = PopoverEntry;

/** Parse a wire list defensively, ignoring malformed rows. */
export function parsePopoverEntries(raw: unknown): PopoverEntry[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  const rows: PopoverEntry[] = [];
  for (const item of raw) {
    if (item === null || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }
    const record = item as Record<string, unknown>;
    rows.push({
      hostId: typeof record.hostId === "string" ? record.hostId : "",
      threadId: typeof record.threadId === "string" ? record.threadId : "",
      projectId: typeof record.projectId === "string" ? record.projectId : null,
      hostName: typeof record.hostName === "string" ? record.hostName : "",
      title: typeof record.title === "string" ? record.title : "",
      detail: typeof record.detail === "string" ? record.detail : "",
    });
  }
  return rows;
}

export type PopoverControllerOptions = {
  preloadPath: string;
  getTrayBounds: () => Rectangle | null;
  showMainWindow: () => void;
  onForwardOpen: (target: ApprovalOpenTarget) => void;
};

/**
 * Non-activating approval popover window anchored under the tray icon.
 * The window is destroyed and recreated for every show and never calls
 * `show()` or `focus()`, so it orders front without stealing typing focus.
 */
export class PopoverController {
  private entries: PopoverEntry[] = [];
  private window: BrowserWindow | null = null;
  private origin: { x: number; y: number } | null = null;
  private readonly generation = new PopoverGeneration();
  private hideTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly options: PopoverControllerOptions;

  constructor(options: PopoverControllerOptions) {
    this.options = options;
  }

  get currentWindow(): BrowserWindow | null {
    return this.window;
  }

  snapshot(): PopoverEntry[] {
    return this.entries.map((entry) => ({ ...entry }));
  }

  show(rawEntries: unknown): void {
    const entries = boundedEntries(parsePopoverEntries(rawEntries));
    this.entries = entries;
    if (entries.length === 0) {
      this.generation.begin();
      this.dismissCurrent();
      return;
    }
    const token = this.generation.begin();
    this.present(token);
    this.armAutoHide(token);
  }

  hide(): void {
    this.generation.begin();
    this.clearTimer();
    this.dismissCurrent();
  }

  hold(holding: boolean): void {
    this.clearTimer();
    if (holding) {
      this.generation.begin();
    } else {
      const token = this.generation.begin();
      this.armAutoHide(token);
    }
  }

  resize(rawHeight: number): void {
    const height = clampHeight(rawHeight);
    if (!this.window || this.window.isDestroyed()) {
      return;
    }
    const bounds = this.window.getBounds();
    const x = this.origin?.x ?? bounds.x;
    const y = this.origin?.y ?? bounds.y;
    this.window.setBounds({ x, y, width: POPOVER_WIDTH, height });
  }

  openEntry(raw: unknown): void {
    const target = parseTarget(raw);
    if (!target || target.hostId.trim().length === 0) {
      throw new Error("host id must not be empty");
    }
    if (target.threadId.trim().length === 0) {
      throw new Error("thread id must not be empty");
    }
    this.generation.begin();
    this.clearTimer();
    this.dismissCurrent();
    this.options.showMainWindow();
    this.options.onForwardOpen(target);
  }

  private clearTimer(): void {
    if (this.hideTimer) {
      clearTimeout(this.hideTimer);
      this.hideTimer = null;
    }
  }

  private armAutoHide(token: number): void {
    this.clearTimer();
    this.hideTimer = setTimeout(() => {
      this.hideTimer = null;
      if (this.generation.isCurrent(token)) {
        this.dismissCurrent();
      }
    }, POPOVER_AUTO_HIDE_MS);
    this.hideTimer.unref?.();
  }

  private placement(): { x: number; y: number } {
    const electron = require("electron") as typeof import("electron");
    const icon = this.options.getTrayBounds();
    const display =
      icon && icon.width > 0 && icon.height > 0
        ? electron.screen.getDisplayMatching(icon)
        : electron.screen.getPrimaryDisplay();
    const workArea = display.workArea;
    if (icon && icon.width > 0 && icon.height > 0) {
      return popoverOrigin(
        {
          x: icon.x,
          y: icon.y,
          width: icon.width,
          height: icon.height,
        },
        workArea,
        POPOVER_WIDTH,
        POPOVER_HEIGHT,
        POPOVER_GAP,
      );
    }
    return fallbackOrigin(
      workArea,
      POPOVER_WIDTH,
      POPOVER_HEIGHT,
      POPOVER_SCREEN_MARGIN,
    );
  }

  private present(token: number): void {
    const electron = require("electron") as typeof import("electron");
    this.dismissCurrent();
    const { x, y } = this.placement();
    this.origin = { x, y };
    const url = new URL(rendererEntryUrl());
    url.searchParams.set("surface", "approval-popover");
    const win = new electron.BrowserWindow({
      width: POPOVER_WIDTH,
      height: POPOVER_HEIGHT,
      x,
      y,
      title: "Approvals",
      frame: false,
      transparent: true,
      hasShadow: true,
      alwaysOnTop: true,
      skipTaskbar: true,
      resizable: false,
      movable: false,
      minimizable: false,
      maximizable: false,
      fullscreenable: false,
      focusable: false,
      show: false,
      ...(process.platform === "darwin" ? { type: "panel" as const } : {}),
      webPreferences: {
        preload: this.options.preloadPath,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        webSecurity: true,
        webviewTag: false,
        backgroundThrottling: false,
      },
    });
    this.window = win;
    let shown = false;
    const reveal = () => {
      if (shown || win.isDestroyed() || !this.generation.isCurrent(token)) {
        return;
      }
      shown = true;
      if (process.platform === "darwin") {
        win.setAlwaysOnTop(true, "pop-up-menu");
      }
      win.showInactive();
    };
    win.once("ready-to-show", reveal);
    win.webContents.once("did-finish-load", () => {
      // Some headless/focusable:false environments skip ready-to-show; the
      // finished load is an equivalent one-shot cue for the first paint.
      setTimeout(reveal, 50);
    });
    win.on("closed", () => {
      if (this.window === win) {
        this.window = null;
      }
    });
    void win.loadURL(url.toString());
  }

  private dismissCurrent(): void {
    this.clearTimer();
    this.origin = null;
    if (!this.window) {
      return;
    }
    const win = this.window;
    this.window = null;
    if (!win.isDestroyed()) {
      win.hide();
      win.destroy();
    }
  }
}

function parseTarget(raw: unknown): ApprovalOpenTarget | null {
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }
  const record = raw as Record<string, unknown>;
  if (
    typeof record.hostId !== "string" ||
    typeof record.threadId !== "string"
  ) {
    return null;
  }
  return {
    hostId: record.hostId,
    threadId: record.threadId,
    projectId: typeof record.projectId === "string" ? record.projectId : null,
  };
}
