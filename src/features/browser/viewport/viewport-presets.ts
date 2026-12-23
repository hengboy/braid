import type { BrowserViewportRequest } from "@braid/protocol-ts";

export type ViewportPresetId =
  | "responsive"
  | "mobile-s"
  | "mobile-m"
  | "mobile-l"
  | "tablet"
  | "laptop"
  | "desktop"
  | "desktop-hd";

export type ViewportPreset = {
  readonly id: ViewportPresetId;
  readonly label: string;
  readonly width: number;
  readonly height: number;
  readonly dpr_x100: number | null;
  readonly mobile: boolean;
  readonly touch: boolean;
  readonly reset: boolean;
};

export const VIEWPORT_PRESETS: readonly ViewportPreset[] = [
  {
    id: "responsive",
    label: "Responsive",
    width: 0,
    height: 0,
    dpr_x100: null,
    mobile: false,
    touch: false,
    reset: true,
  },
  {
    id: "mobile-s",
    label: "Mobile S",
    width: 320,
    height: 568,
    dpr_x100: 200,
    mobile: true,
    touch: true,
    reset: false,
  },
  {
    id: "mobile-m",
    label: "Mobile M",
    width: 375,
    height: 667,
    dpr_x100: 200,
    mobile: true,
    touch: true,
    reset: false,
  },
  {
    id: "mobile-l",
    label: "Mobile L",
    width: 425,
    height: 812,
    dpr_x100: 200,
    mobile: true,
    touch: true,
    reset: false,
  },
  {
    id: "tablet",
    label: "Tablet",
    width: 768,
    height: 1024,
    dpr_x100: 200,
    mobile: true,
    touch: true,
    reset: false,
  },
  {
    id: "laptop",
    label: "Laptop",
    width: 1024,
    height: 768,
    dpr_x100: 100,
    mobile: false,
    touch: false,
    reset: false,
  },
  {
    id: "desktop",
    label: "Desktop",
    width: 1440,
    height: 900,
    dpr_x100: 100,
    mobile: false,
    touch: false,
    reset: false,
  },
  {
    id: "desktop-hd",
    label: "Desktop HD",
    width: 1920,
    height: 1080,
    dpr_x100: 100,
    mobile: false,
    touch: false,
    reset: false,
  },
] as const;

export function getViewportPreset(id: ViewportPresetId): ViewportPreset {
  return (
    VIEWPORT_PRESETS.find((preset) => preset.id === id) ?? VIEWPORT_PRESETS[0]
  );
}

export function toViewportRequest(
  preset: ViewportPreset,
): BrowserViewportRequest {
  return {
    width: preset.width,
    height: preset.height,
    dpr_x100: preset.dpr_x100,
    mobile: preset.mobile,
    touch: preset.touch,
    reset: preset.reset,
  };
}

export function formatViewportDimensions(preset: ViewportPreset): string {
  if (preset.reset || preset.width <= 0 || preset.height <= 0) {
    return "";
  }
  return `${preset.width}×${preset.height}`;
}

export type SiteAppearanceMode = "system" | "light" | "dark";

export const APPEARANCE_MODES: readonly SiteAppearanceMode[] = [
  "system",
  "light",
  "dark",
] as const;

export const SITE_DISPLAY_STORAGE_KEY = "braid.browser.site-display.v1";

export type SiteDisplayPrefs = {
  zoomPercent?: number;
  appearance?: SiteAppearanceMode;
  fitWidth?: boolean;
};

type SiteDisplayStore = Record<string, SiteDisplayPrefs>;

function isValidAppearance(value: unknown): value is SiteAppearanceMode {
  return value === "system" || value === "light" || value === "dark";
}

function getStorage(): Storage | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) {
      return null;
    }
    return window.localStorage;
  } catch {
    return null;
  }
}

export function extractBrowserHostname(
  url: string | null | undefined,
): string | null {
  const trimmed = (url ?? "").trim();
  if (!/^https?:\/\//i.test(trimmed)) {
    return null;
  }
  try {
    const parsed = new URL(trimmed);
    const hostname = parsed.hostname.trim().toLowerCase();
    return hostname.length > 0 ? hostname : null;
  } catch {
    return null;
  }
}

export function readAllSiteDisplayPrefs(): SiteDisplayStore {
  const storage = getStorage();
  if (!storage) {
    return {};
  }
  try {
    const raw = storage.getItem(SITE_DISPLAY_STORAGE_KEY);
    if (!raw) {
      return {};
    }
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    const result: SiteDisplayStore = {};
    for (const [host, value] of Object.entries(parsed)) {
      if (!value || typeof value !== "object" || Array.isArray(value)) {
        continue;
      }
      const record = value as Record<string, unknown>;
      const entry: SiteDisplayPrefs = {};
      if (
        typeof record.zoomPercent === "number" &&
        Number.isFinite(record.zoomPercent) &&
        record.zoomPercent > 0
      ) {
        entry.zoomPercent = Math.round(record.zoomPercent);
      }
      if (isValidAppearance(record.appearance)) {
        entry.appearance = record.appearance;
      }
      if (typeof record.fitWidth === "boolean") {
        entry.fitWidth = record.fitWidth;
      }
      if (Object.keys(entry).length > 0) {
        result[host.toLowerCase()] = entry;
      }
    }
    return result;
  } catch {
    return {};
  }
}

export function getSiteDisplayPrefs(
  hostname: string | null,
): SiteDisplayPrefs | null {
  if (!hostname) {
    return null;
  }
  const all = readAllSiteDisplayPrefs();
  return all[hostname.toLowerCase()] ?? null;
}

export function updateSiteDisplayPrefs(
  hostname: string | null,
  patch: Partial<SiteDisplayPrefs>,
): SiteDisplayPrefs | null {
  if (!hostname) {
    return null;
  }
  const storage = getStorage();
  if (!storage) {
    return null;
  }
  const key = hostname.toLowerCase();
  const all = readAllSiteDisplayPrefs();
  const next: SiteDisplayPrefs = { ...(all[key] ?? {}) };

  if ("zoomPercent" in patch) {
    if (
      typeof patch.zoomPercent === "number" &&
      Number.isFinite(patch.zoomPercent) &&
      patch.zoomPercent !== 100
    ) {
      next.zoomPercent = Math.round(patch.zoomPercent);
    } else {
      delete next.zoomPercent;
    }
  }

  if ("appearance" in patch) {
    if (patch.appearance && patch.appearance !== "system") {
      next.appearance = patch.appearance;
    } else {
      delete next.appearance;
    }
  }

  if ("fitWidth" in patch) {
    if (patch.fitWidth) {
      next.fitWidth = true;
    } else {
      delete next.fitWidth;
    }
  }

  if (Object.keys(next).length === 0) {
    delete all[key];
  } else {
    all[key] = next;
  }

  try {
    if (Object.keys(all).length === 0) {
      storage.removeItem(SITE_DISPLAY_STORAGE_KEY);
    } else {
      storage.setItem(SITE_DISPLAY_STORAGE_KEY, JSON.stringify(all));
    }
  } catch {
    // Ignore storage quota or private-mode failures.
  }

  return Object.keys(next).length > 0 ? next : null;
}
