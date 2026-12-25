import type { NotificationDraft, NotificationPreferences } from "./types";

export const DEFAULT_NOTIFICATION_PREFERENCES: NotificationPreferences = {
  banners: true,
  sound: true,
  quietFocused: false,
};

/** Parse persisted or wire preferences with defaults for missing/invalid fields. */
export function normalizeNotificationPreferences(
  raw: unknown,
): NotificationPreferences {
  const record =
    raw !== null && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const bool = (key: keyof NotificationPreferences): boolean =>
    typeof record[key] === "boolean"
      ? (record[key] as boolean)
      : DEFAULT_NOTIFICATION_PREFERENCES[key];
  return {
    banners: bool("banners"),
    sound: bool("sound"),
    quietFocused: bool("quietFocused"),
  };
}

/** Validate one sidecar notification event before showing it natively. */
export function parseNotificationDraft(raw: unknown): NotificationDraft | null {
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }
  const record = raw as Record<string, unknown>;
  if (typeof record.title !== "string" || record.title.trim().length === 0) {
    return null;
  }
  if (typeof record.body !== "string") {
    return null;
  }
  const sound =
    typeof record.sound === "string" && record.sound.trim().length > 0
      ? record.sound
      : null;
  return {
    title: record.title.slice(0, 200),
    body: record.body.slice(0, 1000),
    sound,
  };
}

export type NativeNotifier = {
  title: string;
  body: string;
  sound?: string;
  silent?: boolean;
};

export type NotificationHandle = {
  on: (event: "click" | "close", listener: () => void) => void;
  show: () => void;
};

export type NotificationFactory = (options: {
  title: string;
  body: string;
  sound?: string;
  silent?: boolean;
}) => NotificationHandle;

export type NotificationController = {
  show: (raw: unknown) => boolean;
  dispose: () => void;
};

/**
 * Display sidecar-filtered notification drafts. Clicking any banner restores
 * and focuses the main window; malformed or duplicate-event payloads are
 * dropped silently.
 */
export function createNotificationController(options: {
  factory: NotificationFactory;
  onActivate: () => void;
  onError?: (error: unknown) => void;
}): NotificationController {
  const active = new Set<NotificationHandle>();
  return {
    show(raw: unknown): boolean {
      const draft = parseNotificationDraft(raw);
      if (!draft) {
        return false;
      }
      try {
        const handle = options.factory({
          title: draft.title,
          body: draft.body,
          ...(draft.sound ? { sound: draft.sound } : { silent: true }),
        });
        active.add(handle);
        const release = () => {
          active.delete(handle);
        };
        handle.on("click", () => {
          release();
          options.onActivate();
        });
        handle.on("close", release);
        handle.show();
        return true;
      } catch (error) {
        options.onError?.(error);
        return false;
      }
    },
    dispose() {
      active.clear();
    },
  };
}
