import {
  type LanguagePreference,
  normalizeLanguagePreference,
} from "@braid/client-runtime";
import {
  createContext,
  type ReactElement,
  type ReactNode,
  useCallback,
  useContext,
  useMemo,
} from "react";
import { ZH_MESSAGES } from "./messages/zh";

export type Language = LanguagePreference;

export const DEFAULT_LANGUAGE: Language = "en";

export type TranslationVars = Record<string, string | number>;

export type Translate = (source: string, vars?: TranslationVars) => string;

/** Normalizes any stored or supplied value into a supported language. */
export function normalizeLanguage(value: unknown): Language {
  return normalizeLanguagePreference(value);
}

/**
 * Reads the device-local language straight from `braid.preferences` for
 * standalone roots that render outside the workbench store, such as the
 * approval popover and the fatal recovery shell.
 */
export function readStoredLanguage(): Language {
  if (typeof window === "undefined") {
    return DEFAULT_LANGUAGE;
  }
  try {
    const raw = window.localStorage.getItem("braid.preferences");
    if (!raw) {
      return DEFAULT_LANGUAGE;
    }
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) {
      return DEFAULT_LANGUAGE;
    }
    return normalizeLanguage((parsed as { language?: unknown }).language);
  } catch {
    return DEFAULT_LANGUAGE;
  }
}

/**
 * Translates one English source string. Chinese looks the source up in the
 * catalog and falls back to the English source when missing; English always
 * returns the source unchanged. `{name}` placeholders interpolate from `vars`
 * and stay intact when no value is defined.
 */
export function translate(
  language: Language,
  source: string,
  vars?: TranslationVars,
  catalog: Record<string, string> = ZH_MESSAGES,
): string {
  const text =
    language === "zh" && Object.hasOwn(catalog, source)
      ? (catalog[source] ?? source)
      : source;
  if (!vars) {
    return text;
  }
  return text.replace(/\{([^{}]+)\}/g, (match, name: string) => {
    if (Object.hasOwn(vars, name)) {
      const value = vars[name];
      if (value !== undefined) {
        return String(value);
      }
    }
    return match;
  });
}

export type I18nContextValue = {
  language: Language;
  setLanguage: (next: Language) => void;
  t: Translate;
};

/** Hook value outside a provider: English with a no-op setter. */
const DEFAULT_CONTEXT: I18nContextValue = {
  language: DEFAULT_LANGUAGE,
  setLanguage: () => {
    // No provider is mounted, so there is nothing to persist or re-render.
  },
  t: (source, vars) => translate(DEFAULT_LANGUAGE, source, vars),
};

const I18nContext = createContext<I18nContextValue>(DEFAULT_CONTEXT);

export type I18nProviderProps = {
  language?: Language;
  onLanguageChange?: (next: Language) => void;
  children?: ReactNode;
};

export function I18nProvider({
  language = DEFAULT_LANGUAGE,
  onLanguageChange,
  children,
}: I18nProviderProps): ReactElement {
  const current = normalizeLanguage(language);
  const setLanguage = useCallback(
    (next: Language) => {
      onLanguageChange?.(normalizeLanguage(next));
    },
    [onLanguageChange],
  );
  // `t` is bound to the active language on purpose: React Compiler caches
  // rendered expressions by `t` identity, so a new identity on every language
  // switch forces all memoized copy to re-evaluate. Effects with external side
  // effects therefore keep translated source keys in state instead of listing
  // `t` in their dependency arrays.
  const t = useMemo<Translate>(
    () => (source, vars) => translate(current, source, vars),
    [current],
  );
  const value = useMemo<I18nContextValue>(
    () => ({ language: current, setLanguage, t }),
    [current, setLanguage, t],
  );
  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}

export function useT(): Translate {
  return useContext(I18nContext).t;
}
