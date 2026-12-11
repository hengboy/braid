import {
  createContext,
  type ReactElement,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useState,
} from "react";

export type ThemePreference = "system" | "light" | "dark";

export type ResolvedTheme = "light" | "dark";

/** localStorage key holding the user's preference. */
export const THEME_STORAGE_KEY = "braid.theme";

const DARK_QUERY = "(prefers-color-scheme: dark)";

function isThemePreference(value: unknown): value is ThemePreference {
  return value === "system" || value === "light" || value === "dark";
}

/** Stored preference, defaulting to `system` when absent, invalid or blocked. */
export function readThemePreference(): ThemePreference {
  try {
    const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
    return isThemePreference(stored) ? stored : "system";
  } catch {
    return "system";
  }
}

export function resolveTheme(
  preference: ThemePreference,
  prefersDark: boolean,
): ResolvedTheme {
  if (preference === "system") {
    return prefersDark ? "dark" : "light";
  }
  return preference;
}

/** Without a media query the workbench keeps its dark default. */
export function systemPrefersDark(): boolean {
  if (
    typeof window === "undefined" ||
    typeof window.matchMedia !== "function"
  ) {
    return true;
  }
  return window.matchMedia(DARK_QUERY).matches;
}

/** Sets `data-theme` on `root` (the document element by default). */
export function applyTheme(resolved: ResolvedTheme, root?: HTMLElement): void {
  const target = root ?? document.documentElement;
  target.dataset.theme = resolved;
}

/** Applies the stored preference once, so the first paint already matches. */
export function initializeTheme(): void {
  applyTheme(resolveTheme(readThemePreference(), systemPrefersDark()));
}

export type ThemeContextValue = {
  preference: ThemePreference;
  resolved: ResolvedTheme;
  setPreference: (next: ThemePreference) => void;
};

/** Hook value outside a provider: the dark default with a no-op setter. */
const FALLBACK_THEME: ThemeContextValue = {
  preference: "system",
  resolved: "dark",
  setPreference: () => {
    // No provider is mounted, so there is nothing to persist or re-render.
  },
};

const ThemeContext = createContext<ThemeContextValue>(FALLBACK_THEME);

export function ThemeProvider({
  children,
}: {
  children: ReactNode;
}): ReactElement {
  const [preference, setPreferenceState] =
    useState<ThemePreference>(readThemePreference);
  const [prefersDark, setPrefersDark] = useState(systemPrefersDark);
  const resolved = resolveTheme(preference, prefersDark);

  // The system preference can change while the app runs, so `system` follows
  // it live instead of only at mount.
  useEffect(() => {
    if (typeof window.matchMedia !== "function") {
      return;
    }
    const query = window.matchMedia(DARK_QUERY);
    const onChange = (event: MediaQueryListEvent) => {
      setPrefersDark(event.matches);
    };
    query.addEventListener("change", onChange);
    setPrefersDark(query.matches);
    return () => query.removeEventListener("change", onChange);
  }, []);

  // Layout effect keeps the attribute in step with React before paint.
  useLayoutEffect(() => {
    applyTheme(resolved);
  }, [resolved]);

  const setPreference = useCallback((next: ThemePreference) => {
    setPreferenceState(next);
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, next);
    } catch {
      // Blocked storage makes the choice session-only, never a failure.
    }
  }, []);

  const value = useMemo(
    () => ({ preference, resolved, setPreference }),
    [preference, resolved, setPreference],
  );

  return (
    <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>
  );
}

export function useTheme(): ThemeContextValue {
  return useContext(ThemeContext);
}

export function useResolvedTheme(): ResolvedTheme {
  return useContext(ThemeContext).resolved;
}
