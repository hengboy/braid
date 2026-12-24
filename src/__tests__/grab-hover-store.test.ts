import type { BrowserGrabHoverResponse } from "@braid/protocol-ts";
import { describe, expect, it, vi } from "vitest";
import { createBrowserGrabHoverStore } from "@/features/browser/annotate/grab/grab-hover-store";

function hover(
  overrides: Partial<BrowserGrabHoverResponse> = {},
): BrowserGrabHoverResponse {
  return {
    found: true,
    rect: { x: 10, y: 20, width: 120, height: 32 },
    tag_name: "button",
    role: "button",
    ...overrides,
  };
}

describe("browser grab hover store", () => {
  it("notifies subscribers and skips structurally identical snapshots", () => {
    const store = createBrowserGrabHoverStore();
    const listener = vi.fn();
    const unsubscribe = store.subscribe(listener);

    expect(store.getSnapshot()).toBeNull();
    store.set(hover());
    expect(listener).toHaveBeenCalledTimes(1);
    expect(store.getSnapshot()).toEqual(hover());

    store.set(hover({ component_name: "Ignored" }));
    expect(listener).toHaveBeenCalledTimes(2);

    store.set({ ...hover(), component_name: "Ignored" });
    expect(listener).toHaveBeenCalledTimes(2);

    store.set(
      hover({
        rect: { x: 12, y: 20, width: 120, height: 32 },
      }),
    );
    expect(listener).toHaveBeenCalledTimes(3);

    store.clear();
    expect(store.getSnapshot()).toBeNull();
    expect(listener).toHaveBeenCalledTimes(4);
    store.clear();
    expect(listener).toHaveBeenCalledTimes(4);

    unsubscribe();
    store.set(hover());
    expect(listener).toHaveBeenCalledTimes(4);
  });
});
