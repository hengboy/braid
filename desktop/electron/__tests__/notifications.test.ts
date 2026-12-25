import { describe, expect, it, vi } from "vitest";
import {
  createNotificationController,
  DEFAULT_NOTIFICATION_PREFERENCES,
  type NotificationHandle,
  normalizeNotificationPreferences,
  parseNotificationDraft,
} from "../notifications";

describe("desktop notifications", () => {
  it("normalizes preferences with defaults for missing or invalid fields", () => {
    expect(normalizeNotificationPreferences(null)).toEqual(
      DEFAULT_NOTIFICATION_PREFERENCES,
    );
    expect(normalizeNotificationPreferences({ sound: false })).toEqual({
      banners: true,
      sound: false,
      quietFocused: false,
    });
    expect(
      normalizeNotificationPreferences({
        banners: false,
        sound: "nope",
        quietFocused: true,
      }),
    ).toEqual({ banners: false, sound: true, quietFocused: true });
  });

  it("validates notification drafts from the sidecar", () => {
    expect(parseNotificationDraft(null)).toBeNull();
    expect(
      parseNotificationDraft({ title: " ", body: "x", sound: null }),
    ).toBeNull();
    expect(
      parseNotificationDraft({ title: "Turn failed", body: 1 }),
    ).toBeNull();
    expect(
      parseNotificationDraft({
        title: "Turn failed",
        body: "provider_timeout",
        sound: "Glass",
      }),
    ).toEqual({
      title: "Turn failed",
      body: "provider_timeout",
      sound: "Glass",
    });
    expect(
      parseNotificationDraft({ title: "Turn failed", body: "x", sound: null }),
    ).toEqual({ title: "Turn failed", body: "x", sound: null });
  });

  it("shows banners, omits sound when silent and focuses on click", () => {
    const shown: Array<{
      title: string;
      body: string;
      sound?: string;
      silent?: boolean;
    }> = [];
    const clickListeners: Array<() => void> = [];
    const onActivate = vi.fn();
    const controller = createNotificationController({
      onActivate,
      factory: (options) => {
        const handle: NotificationHandle & { emitClick?: () => void } = {
          on: (event, listener) => {
            if (event === "click") {
              clickListeners.push(listener);
            }
          },
          show: () => {
            shown.push(options);
          },
        };
        return handle;
      },
    });
    expect(
      controller.show({
        title: "Turn failed",
        body: "provider_timeout",
        sound: "Glass",
      }),
    ).toBe(true);
    expect(
      controller.show({ title: "Turn completed", body: "Done", sound: null }),
    ).toBe(true);
    expect(shown).toEqual([
      { title: "Turn failed", body: "provider_timeout", sound: "Glass" },
      { title: "Turn completed", body: "Done", silent: true },
    ]);
    clickListeners[0]();
    expect(onActivate).toHaveBeenCalledTimes(1);
    expect(controller.show({ bad: true })).toBe(false);
    controller.dispose();
  });

  it("logs notification failures without throwing", () => {
    const onError = vi.fn();
    const controller = createNotificationController({
      onActivate: vi.fn(),
      onError,
      factory: () => ({
        on: () => undefined,
        show: () => {
          throw new Error("permission denied");
        },
      }),
    });
    expect(
      controller.show({ title: "Turn failed", body: "x", sound: null }),
    ).toBe(false);
    expect(onError).toHaveBeenCalledTimes(1);
  });
});
