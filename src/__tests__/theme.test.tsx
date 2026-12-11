import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import {
  applyTheme,
  readThemePreference,
  resolveTheme,
  THEME_STORAGE_KEY,
  ThemeProvider,
  useTheme,
} from "../lib/theme";

const DARK_QUERY = "(prefers-color-scheme: dark)";

type ChangeListener = (event: MediaQueryListEvent) => void;

/** Replaces `matchMedia` with a fake query list that records its listeners. */
function stubMatchMedia(matches: boolean) {
  const listeners: ChangeListener[] = [];
  const removeEventListener = vi.fn(
    (_type: string, listener: ChangeListener) => {
      const index = listeners.indexOf(listener);
      if (index >= 0) {
        listeners.splice(index, 1);
      }
    },
  );
  const query = {
    matches,
    media: DARK_QUERY,
    onchange: null,
    addListener: vi.fn(),
    removeListener: vi.fn(),
    addEventListener: vi.fn((_type: string, listener: ChangeListener) => {
      listeners.push(listener);
    }),
    removeEventListener,
    dispatchEvent: vi.fn(() => false),
  } as unknown as MediaQueryList;
  const matchMedia = vi.spyOn(window, "matchMedia").mockReturnValue(query);
  return { matchMedia, listeners, removeEventListener };
}

/** Exposes the context so a test can read and change the preference. */
function ThemeProbe() {
  const { preference, resolved, setPreference } = useTheme();
  return (
    <div>
      <span data-testid="resolved">{resolved}</span>
      <span data-testid="preference">{preference}</span>
      <button type="button" onClick={() => setPreference("light")}>
        Use light
      </button>
    </div>
  );
}

beforeEach(() => {
  window.localStorage.clear();
  delete document.documentElement.dataset.theme;
});

afterEach(() => {
  window.localStorage.clear();
  delete document.documentElement.dataset.theme;
  vi.restoreAllMocks();
});

describe("theme preference", () => {
  it("read_theme_preference_defaults_to_system_with_empty_storage", () => {
    expect(readThemePreference()).toBe("system");
  });

  it("read_theme_preference_returns_a_stored_value", () => {
    window.localStorage.setItem(THEME_STORAGE_KEY, "light");
    expect(readThemePreference()).toBe("light");
    window.localStorage.setItem(THEME_STORAGE_KEY, "dark");
    expect(readThemePreference()).toBe("dark");
  });

  it("read_theme_preference_ignores_an_invalid_stored_value", () => {
    window.localStorage.setItem(THEME_STORAGE_KEY, "purple");
    expect(readThemePreference()).toBe("system");
  });

  it("read_theme_preference_survives_blocked_storage", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("storage blocked");
    });
    expect(readThemePreference()).toBe("system");
  });
});

describe("resolveTheme", () => {
  it("resolve_theme_follows_the_system_or_the_explicit_preference", () => {
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("light", false)).toBe("light");
    expect(resolveTheme("dark", true)).toBe("dark");
    expect(resolveTheme("dark", false)).toBe("dark");
  });
});

describe("applyTheme", () => {
  it("apply_theme_writes_the_attribute_on_the_document_element", () => {
    applyTheme("light");
    expect(document.documentElement.dataset.theme).toBe("light");
    applyTheme("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
  });
});

describe("ThemeProvider", () => {
  it("theme_provider_follows_dark_system_and_persists_an_explicit_pick", () => {
    const stub = stubMatchMedia(true);

    const view = render(
      <ThemeProvider>
        <ThemeProbe />
      </ThemeProvider>,
    );

    expect(stub.matchMedia).toHaveBeenCalledWith(DARK_QUERY);
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(screen.getByTestId("resolved").textContent).toBe("dark");

    fireEvent.click(screen.getByRole("button", { name: "Use light" }));

    expect(screen.getByTestId("preference").textContent).toBe("light");
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe("light");

    view.unmount();

    expect(stub.removeEventListener).toHaveBeenCalledWith(
      "change",
      expect.any(Function),
    );
    expect(stub.listeners).toHaveLength(0);
  });
});

describe("HostSettingsDialog appearance", () => {
  it("host_settings_appearance_control_reports_the_chosen_preference", () => {
    const onThemePreferenceChange = vi.fn();

    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        themePreference="dark"
        onThemePreferenceChange={onThemePreferenceChange}
      />,
    );

    const group = screen.getByRole("toolbar", { name: "Appearance" });
    expect(within(group).getByRole("button", { name: "Dark" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(
      within(group).getByRole("button", { name: "Light" }),
    ).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(within(group).getByRole("button", { name: "Light" }));

    expect(onThemePreferenceChange).toHaveBeenCalledWith("light");
  });
});
