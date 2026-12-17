import {
  type BraidStoreApi,
  createBraidStore,
  normalizeLanguagePreference,
} from "@braid/client-runtime";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  type ReactElement,
  useCallback,
  useEffect,
  useSyncExternalStore,
} from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import {
  I18nProvider,
  type Language,
  normalizeLanguage,
  readStoredLanguage,
  type Translate,
  translate,
  useI18n,
  useT,
} from "../lib/i18n";
import { ZH_MESSAGES } from "../lib/i18n/messages/zh";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  hostDescriptor,
  project,
  renderApp,
  thread,
} from "./support/app-flow-harness";

const PREFERENCES_KEY = "braid.preferences";

function TranslatorProbe() {
  const t = useT();
  const { language, setLanguage } = useI18n();
  return (
    <div>
      <span data-testid="heading">{t("Language")}</span>
      <span data-testid="description">
        {t("Display language for Braid's interface.")}
      </span>
      <span data-testid="interpolated">
        {t("Hello {name}", { name: "Ada" })}
      </span>
      <span data-testid="language">{language}</span>
      <button type="button" onClick={() => setLanguage("zh")}>
        Switch
      </button>
    </div>
  );
}

function SettingsHarness({ store }: { store: BraidStoreApi }): ReactElement {
  const language = useSyncExternalStore(
    store.subscribe,
    () => normalizeLanguage(store.getState().preferences.language),
    () => normalizeLanguage(store.getState().preferences.language),
  );
  const handleLanguageChange = useCallback(
    (next: Language) => {
      store.setPreferences({ language: normalizeLanguage(next) });
    },
    [store],
  );
  return (
    <I18nProvider language={language} onLanguageChange={handleLanguageChange}>
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        descriptor={makeHostDescriptor()}
        languagePreference={language}
        onLanguagePreferenceChange={handleLanguageChange}
      />
    </I18nProvider>
  );
}

function StableTProbe({
  onT,
  onEffect,
}: {
  onT: (t: Translate) => void;
  onEffect: () => void;
}) {
  const t = useT();
  onT(t);
  useEffect(() => {
    onEffect();
  }, [t]);
  return <span data-testid="stable-heading">{t("Language")}</span>;
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("translate", () => {
  it("translates Chinese keys with interpolation", () => {
    expect(
      translate(
        "zh",
        "Hello {name}",
        { name: "Ada" },
        { "Hello {name}": "你好 {name}" },
      ),
    ).toBe("你好 Ada");
    expect(translate("zh", "Language")).toBe("语言");
  });

  it("passes English source text through unchanged", () => {
    expect(translate("en", "Language")).toBe("Language");
    expect(
      translate(
        "en",
        "Hello {name}",
        { name: "Ada" },
        { "Hello {name}": "你好" },
      ),
    ).toBe("Hello Ada");
  });

  it("falls back to the English source when a Chinese key is missing", () => {
    expect(translate("zh", "Not in the catalog")).toBe("Not in the catalog");
    expect(translate("zh", "Not in the catalog", undefined, {})).toBe(
      "Not in the catalog",
    );
  });

  it("leaves unknown placeholders intact", () => {
    expect(
      translate(
        "zh",
        "Hi {name} {missing}",
        { name: "Ada" },
        { "Hi {name} {missing}": "嗨 {name} {missing}" },
      ),
    ).toBe("嗨 Ada {missing}");
  });
});

describe("I18nProvider", () => {
  it("defaults to English without a provider", () => {
    render(<TranslatorProbe />);
    expect(screen.getByTestId("heading")).toHaveTextContent("Language");
    expect(screen.getByTestId("description")).toHaveTextContent(
      "Display language for Braid's interface.",
    );
    expect(screen.getByTestId("language")).toHaveTextContent("en");
  });

  it("updates rendered text immediately when the provider language changes", () => {
    const onLanguageChange = vi.fn();
    const view = render(
      <I18nProvider language="en" onLanguageChange={onLanguageChange}>
        <TranslatorProbe />
      </I18nProvider>,
    );
    expect(screen.getByTestId("heading")).toHaveTextContent("Language");
    expect(screen.getByTestId("description")).toHaveTextContent(
      "Display language for Braid's interface.",
    );

    view.rerender(
      <I18nProvider language="zh" onLanguageChange={onLanguageChange}>
        <TranslatorProbe />
      </I18nProvider>,
    );
    expect(screen.getByTestId("heading")).toHaveTextContent("语言");
    expect(screen.getByTestId("description")).toHaveTextContent(
      "Braid 界面的显示语言。",
    );
    expect(screen.getByTestId("language")).toHaveTextContent("zh");

    fireEvent.click(screen.getByRole("button", { name: "Switch" }));
    expect(onLanguageChange).toHaveBeenCalledWith("zh");
  });

  it("keeps the t function identity stable across a language change", () => {
    const seen: Translate[] = [];
    const view = render(
      <I18nProvider language="en">
        <StableTProbe onT={(t) => seen.push(t)} onEffect={() => {}} />
      </I18nProvider>,
    );
    expect(screen.getByTestId("stable-heading")).toHaveTextContent("Language");
    const initial = seen[0];
    expect(initial).toBeTypeOf("function");

    view.rerender(
      <I18nProvider language="zh">
        <StableTProbe onT={(t) => seen.push(t)} onEffect={() => {}} />
      </I18nProvider>,
    );

    expect(screen.getByTestId("stable-heading")).toHaveTextContent("语言");
    expect(seen.length).toBeGreaterThan(1);
    expect(seen.every((t) => t === initial)).toBe(true);
    expect(seen[seen.length - 1]?.("Language")).toBe("语言");
  });

  it("does not re-run an effect that depends on t when the language changes", () => {
    let effectRuns = 0;
    const runEffect = () => {
      effectRuns += 1;
    };
    const view = render(
      <I18nProvider language="en">
        <StableTProbe onT={() => {}} onEffect={runEffect} />
      </I18nProvider>,
    );
    expect(effectRuns).toBe(1);

    view.rerender(
      <I18nProvider language="zh">
        <StableTProbe onT={() => {}} onEffect={runEffect} />
      </I18nProvider>,
    );

    expect(screen.getByTestId("stable-heading")).toHaveTextContent("语言");
    expect(effectRuns).toBe(1);
  });
});

describe("language preference integration", () => {
  it("switches the Settings Language section, persists zh and survives a fresh store", () => {
    const store = createBraidStore();
    render(<SettingsHarness store={store} />);

    const heading = screen.getByRole("heading", { level: 3, name: "Language" });
    expect(heading).toHaveTextContent("Language");
    const group = screen.getByRole("group", { name: "Language" });
    const english = within(group).getByRole("button", {
      name: /English/,
    });
    const chinese = within(group).getByRole("button", {
      name: /简体中文/,
    });
    expect(english).toHaveAttribute("aria-pressed", "true");
    expect(chinese).toHaveAttribute("aria-pressed", "false");
    expect(
      screen.getByText("Applies immediately and is saved on this device."),
    ).toBeInTheDocument();

    fireEvent.click(chinese);

    expect(store.getState().preferences.language).toBe("zh");
    expect(
      JSON.parse(window.localStorage.getItem(PREFERENCES_KEY) ?? "{}"),
    ).toMatchObject({ language: "zh" });
    expect(heading).toHaveTextContent("语言");
    expect(screen.getByText("Braid 界面的显示语言。")).toBeInTheDocument();
    expect(
      screen.getByText("立即生效，并保存在此设备上。"),
    ).toBeInTheDocument();
    const zhGroup = screen.getByRole("group", { name: "语言" });
    expect(
      within(zhGroup).getByRole("button", {
        name: /简体中文.*中文（简体）/,
      }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(zhGroup).getByRole("button", { name: /English.*默认/ }),
    ).toHaveAttribute("aria-pressed", "false");

    expect(readStoredLanguage()).toBe("zh");
    expect(createBraidStore().getState().preferences.language).toBe("zh");
  });

  it("switches the whole workbench immediately and restores it on a fresh mount", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    const view = renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    const dialog = await screen.findByRole("dialog");
    const languageGroup = within(dialog).getByRole("group", {
      name: "Language",
    });
    await user.click(
      within(languageGroup).getByRole("button", { name: /简体中文/ }),
    );

    expect(
      await within(dialog).findByRole("heading", { level: 2, name: "外观" }),
    ).toBeInTheDocument();
    expect(
      JSON.parse(localStorage.getItem(PREFERENCES_KEY) ?? "{}"),
    ).toMatchObject({ language: "zh" });
    await user.click(within(dialog).getByRole("button", { name: "完成" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    expect(
      within(sidebar).getByRole("button", { name: "设置" }),
    ).toBeInTheDocument();

    await user.click(within(sidebar).getByRole("button", { name: "设置" }));
    const reopened = await screen.findByRole("dialog");
    const zhGroup = within(reopened).getByRole("group", { name: "语言" });
    await user.click(within(zhGroup).getByRole("button", { name: /^English/ }));
    await user.click(
      await within(reopened).findByRole("button", { name: "Done" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    expect(
      within(sidebar).getByRole("button", { name: "Settings" }),
    ).toBeInTheDocument();

    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    const thirdDialog = await screen.findByRole("dialog");
    await user.click(
      within(
        within(thirdDialog).getByRole("group", { name: "Language" }),
      ).getByRole("button", { name: /简体中文/ }),
    );
    await user.click(
      await within(thirdDialog).findByRole("button", { name: "完成" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    view.unmount();

    const client2 = createFakeClient();
    client2.store.setHostDescriptor(client2.hostId, hostDescriptor());
    client2.http.listProjects.mockResolvedValue([project()]);
    client2.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client2);
    const sidebar2 = await screen.findByRole("complementary", {
      name: "项目",
    });
    expect(
      within(sidebar2).getByRole("button", { name: "设置" }),
    ).toBeInTheDocument();
  });

  it("falls back to English for missing or invalid stored values", () => {
    expect(readStoredLanguage()).toBe("en");
    expect(
      normalizeLanguage(createBraidStore().getState().preferences.language),
    ).toBe("en");

    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ language: "fr" }),
    );
    expect(readStoredLanguage()).toBe("en");
    expect(createBraidStore().getState().preferences.language).toBeUndefined();
    expect(normalizeLanguagePreference("fr")).toBe("en");

    window.localStorage.setItem(PREFERENCES_KEY, "{not json");
    expect(readStoredLanguage()).toBe("en");

    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ language: "zh" }),
    );
    expect(readStoredLanguage()).toBe("zh");
    expect(ZH_MESSAGES.Language).toBe("语言");
    expect(translate("zh", "Language")).toBe("语言");
  });
});
