import {
  apiJson,
  DEFAULT_TIMEOUT,
  ensureBaseline,
  LONG_TIMEOUT,
  openSettings,
  openSettingsCategory,
  readDownload,
} from "../helpers.js";
import { defineCase, defineSuite, delay } from "../suite-context.js";

/** Redeems a freshly minted pairing code as another device. */
async function pairSecondDevice(ctx, deviceName) {
  const host = ctx.sandbox.primaryHost;
  const code = ctx.sandbox.mintPairingCode(host.home);
  const response = await fetch(`${host.baseUrl}/api/auth/pair`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ pairing_code: code, device_name: deviceName }),
  });
  if (!response.ok) {
    throw new Error(`Second device pairing failed: HTTP ${response.status}`);
  }
  return response.json();
}

/** Reads the persisted preferences object from browser storage. */
async function storedPreferences(page) {
  return page.evaluate(() =>
    JSON.parse(window.localStorage.getItem("braid.preferences") ?? "{}"),
  );
}

export default defineSuite({
  id: "S11",
  title: "Palette shortcuts settings",
  description:
    "Command palette, appearance, shortcut recorder, provider settings, devices and diagnostics.",
  feature: "src/features/hosts",
  cases: [
    defineCase({
      id: "S11-C01",
      title: "Command palette search, keyboard run and focus restore",
      tags: ["core"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const opener = page.getByRole("button", {
          name: "Search threads",
          exact: true,
        });

        await ctx.step(
          "S11-C01-S01",
          "Open the command palette with Ctrl+K",
          async ({ check }) => {
            await opener.focus();
            await page.keyboard.press("Control+k");
            const dialog = page.getByRole("dialog", {
              name: "Command palette",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const input = dialog.getByRole("combobox", {
              name: "Search commands",
            });
            await input.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await page.waitForFunction(
              () =>
                document.activeElement?.getAttribute("aria-label") ===
                "Search commands",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              await input.evaluate(
                (element) => element === document.activeElement,
              ),
              "The palette did not focus its search field.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C01-S02",
          "Show the no-results state and restore focus on Escape",
          async ({ check }) => {
            const dialog = page.getByRole("dialog", {
              name: "Command palette",
            });
            const input = dialog.getByRole("combobox", {
              name: "Search commands",
            });
            await input.fill("zzzz-no-such-command");
            await dialog
              .getByText("No results", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await dialog.getByRole("option").count()) === 0,
              "An unmatched query still rendered command options.",
            );
            await input.press("Escape");
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await page.waitForFunction(
              () =>
                document.activeElement?.getAttribute("aria-label") ===
                "Search threads",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              await opener.evaluate(
                (element) => element === document.activeElement,
              ),
              "Escape did not return focus to the palette opener.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C01-S03",
          "Run the highlighted command with Enter",
          async ({ check }) => {
            await opener.focus();
            await page.keyboard.press("Control+k");
            const dialog = page.getByRole("dialog", {
              name: "Command palette",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const input = dialog.getByRole("combobox", {
              name: "Search commands",
            });
            await input.fill("usage");
            await dialog
              .getByRole("option", { name: "Usage", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await input.press("Enter");
            const usage = page.getByRole("region", { name: "Usage" });
            await usage.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              await usage.isVisible(),
              "Enter did not run the highlighted Usage command.",
            );
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S11-C02",
      title: "Appearance, seasonal effects and the shortcut recorder",
      tags: ["settings"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);

        await ctx.step(
          "S11-C02-S01",
          "Switch the appearance preference",
          async ({ check }) => {
            const dialog = await openSettings(page);
            const appearance = dialog.getByRole("toolbar", {
              name: "Appearance",
            });
            await appearance.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await appearance
              .getByRole("button", { name: "Dark", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document.documentElement.dataset.theme === "dark" &&
                document
                  .querySelector('[aria-label="Dark"]')
                  ?.getAttribute("aria-pressed") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await appearance
                .getByRole("button", { name: "Dark", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "The Dark preference was not marked as pressed.",
            );
            await appearance
              .getByRole("button", { name: "Light", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document.documentElement.dataset.theme === "light" &&
                document
                  .querySelector('[aria-label="Light"]')
                  ?.getAttribute("aria-pressed") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await appearance
                .getByRole("button", { name: "Light", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "The Light preference was not marked as pressed.",
            );
            await appearance
              .getByRole("button", { name: "System", exact: true })
              .click();
            await page.waitForFunction(
              () => {
                const theme = document.documentElement.dataset.theme;
                return (
                  document
                    .querySelector('[aria-label="System"]')
                    ?.getAttribute("aria-pressed") === "true" &&
                  (theme === "light" || theme === "dark")
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await appearance
                .getByRole("button", { name: "System", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "The System preference was not marked as pressed.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C02-S02",
          "Turn off Seasonal Effects and persist it across a reload",
          async ({ check }) => {
            let dialog = page.getByRole("dialog", { name: "Settings" });
            let toggle = dialog.getByRole("button", {
              name: "Seasonal Effects",
              exact: true,
            });
            await toggle.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await toggle.getAttribute("aria-pressed")) === "true",
              "Seasonal Effects should default on.",
            );
            await toggle.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[aria-label="Seasonal Effects"]')
                  ?.getAttribute("aria-pressed") === "false" &&
                JSON.parse(
                  window.localStorage.getItem("braid.preferences") ?? "{}",
                ).appearance?.seasonalEffects === false,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await toggle.getAttribute("aria-pressed")) === "false",
              "The Seasonal Effects switch did not turn off.",
            );
            await dialog
              .getByRole("button", { name: "Close settings" })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            dialog = await openSettings(page);
            toggle = dialog.getByRole("button", {
              name: "Seasonal Effects",
              exact: true,
            });
            await toggle.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await toggle.getAttribute("aria-pressed")) === "false",
              "Seasonal Effects did not persist across a reload.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C02-S03",
          "Record a new New-Thread shortcut",
          async ({ check }) => {
            const dialog = await openSettingsCategory(page, "Shortcuts");
            const record = dialog.getByRole("button", {
              name: "Record new thread shortcut",
              exact: true,
            });
            await record.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[aria-label="Record new thread shortcut"]')
                  ?.getAttribute("aria-pressed") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await record.getAttribute("aria-pressed")) === "true",
              "The shortcut recorder did not arm.",
            );
            await page.keyboard.press("Control+Shift+J");
            await page.waitForFunction(
              () => {
                const element = document.querySelector(
                  '[aria-label="Record new thread shortcut"]',
                );
                const stored = JSON.parse(
                  window.localStorage.getItem("braid.preferences") ?? "{}",
                ).shortcuts?.newThread;
                return (
                  stored === "Mod+Shift+J" &&
                  element?.getAttribute("aria-pressed") === "false" &&
                  (element?.textContent ?? "").includes("J")
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const prefs = await storedPreferences(page);
            check(
              prefs.shortcuts?.newThread === "Mod+Shift+J",
              "The recorded chord was not persisted.",
            );
            check(
              ((await record.textContent()) ?? "").includes("J"),
              "The recorder did not show the recorded chord.",
            );
            check(
              (await record.getAttribute("aria-pressed")) === "false",
              "The recorder stayed armed after a valid chord.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C02-S04",
          "Reject the reserved Ctrl+K chord",
          async ({ check }) => {
            const dialog = await openSettingsCategory(page, "Shortcuts");
            const record = dialog.getByRole("button", {
              name: "Record new thread shortcut",
              exact: true,
            });
            await record.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[aria-label="Record new thread shortcut"]')
                  ?.getAttribute("aria-pressed") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await page.keyboard.press("Control+k");
            const warning = dialog
              .getByRole("alert")
              .filter({ hasText: "Command palette" });
            await warning.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              /Command palette already uses that key combination/.test(
                (await warning.textContent()) ?? "",
              ),
              "Recording a reserved chord did not name the owning surface.",
            );
            check(
              (await page
                .getByRole("dialog", { name: "Command palette" })
                .count()) === 0,
              "Recording the reserved chord still opened the palette.",
            );
            await page.keyboard.press("Escape");
          },
          { page },
        );

        await ctx.step(
          "S11-C02-S05",
          "Reset the New-Thread shortcut to its default",
          async ({ check }) => {
            const dialog = await openSettingsCategory(page, "Shortcuts");
            const reset = dialog.getByRole("button", {
              name: "Reset new thread shortcut",
              exact: true,
            });
            await reset.click();
            await page.waitForFunction(
              () => {
                const element = document.querySelector(
                  '[aria-label="Reset new thread shortcut"]',
                );
                const stored = JSON.parse(
                  window.localStorage.getItem("braid.preferences") ?? "{}",
                ).shortcuts?.newThread;
                return stored === "Mod+N" &&
                  element instanceof HTMLButtonElement
                  ? element.disabled
                  : false;
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const prefs = await storedPreferences(page);
            check(
              prefs.shortcuts?.newThread === "Mod+N",
              "Reset did not persist the default chord.",
            );
            check(
              await reset.isDisabled(),
              "Reset stayed enabled after restoring the default.",
            );
            const record = dialog.getByRole("button", {
              name: "Record new thread shortcut",
              exact: true,
            });
            check(
              ((await record.textContent()) ?? "").includes("N"),
              "The recorder did not render the default chord.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S11-C03",
      title: "Provider list, device revocation and diagnostics redaction",
      tags: ["settings"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        let second = null;

        await ctx.step(
          "S11-C03-S01",
          "List the host providers in Settings",
          async ({ check }) => {
            const dialog = await openSettingsCategory(page, "Providers");
            // The category header and the provider group both read
            // "Providers", so the first heading is the active-pane header.
            await dialog
              .getByRole("heading", { name: "Providers", exact: true })
              .first()
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const rows = dialog.locator("li[data-provider-id]");
            await rows.first().waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await rows.count()) >= 1,
              "Settings listed no host providers.",
            );
            check(
              ((await rows.first().textContent()) ?? "").includes("Installed"),
              "A provider row did not render its installed state.",
            );
            check(
              await dialog
                .getByRole("button", {
                  name: "Check for provider updates",
                  exact: true,
                })
                .isVisible(),
              "The provider update check control is missing.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C03-S02",
          "Pair a second device and revoke it live",
          async ({ check }) => {
            const dialog = page.getByRole("dialog", { name: "Settings" });
            await dialog
              .getByRole("button", { name: "Close settings" })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            second = await pairSecondDevice(ctx, "second-device");
            check(
              typeof second.token === "string" &&
                second.token.length > 0 &&
                typeof second.token_id === "string",
              "The second device pairing returned no credential.",
            );
            const reopened = await openSettingsCategory(page, "Devices");
            const row = reopened
              .getByRole("listitem")
              .filter({ hasText: "second-device" });
            await row.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await row
              .getByRole("button", { name: "Revoke second-device" })
              .click();
            // Revoking is a two-step inline confirmation: the row swaps its
            // Revoke control for the confirming pair before the API call.
            await row
              .getByRole("button", { name: "Revoke device", exact: true })
              .click();
            const deadline = Date.now() + DEFAULT_TIMEOUT;
            let revoked = null;
            while (Date.now() < deadline) {
              const tokens = await apiJson(page, "/api/auth/tokens");
              const rows = Array.isArray(tokens) ? tokens : tokens.tokens;
              revoked = rows.find((row) => row.token_id === second.token_id);
              if (revoked?.revoked_at) break;
              await delay(200);
            }
            check(
              revoked?.revoked_at,
              "Settings revocation did not reach /api/auth/tokens.",
            );
            await reopened
              .getByRole("listitem")
              .filter({ hasText: "second-device" })
              .filter({ hasText: "Revoked" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S11-C03-S03",
          "Export diagnostics and verify credential redaction",
          async ({ check }) => {
            const dialog = await openSettingsCategory(
              page,
              "About & Diagnostics",
            );
            const [download] = await Promise.all([
              page.waitForEvent("download", { timeout: DEFAULT_TIMEOUT }),
              dialog
                .getByRole("button", { name: "Export diagnostics" })
                .click(),
            ]);
            check(
              download.suggestedFilename() === "braid-diagnostics.json",
              `Unexpected diagnostics filename: ${download.suggestedFilename()}`,
            );
            const text = await readDownload(download);
            const bundle = JSON.parse(text);
            check(
              typeof bundle.generated_at === "number" &&
                typeof bundle.config_toml === "string" &&
                typeof bundle.log_tail === "string" &&
                typeof bundle.runtime?.thread_count === "number",
              "Diagnostics bundle is missing its redacted sections.",
            );
            const cookies = await page.context().cookies();
            const session = cookies.find(
              (cookie) => cookie.name === "braid_session",
            );
            check(Boolean(session), "Expected a braid_session cookie.");
            const firstToken = ctx.state.tokens.get(
              ctx.sandbox.primaryHost.name,
            );
            const secrets = [firstToken, second?.token, session?.value].filter(
              (value) => typeof value === "string" && value.length > 0,
            );
            check(
              secrets.length === 3,
              "The redaction check is missing one of its three secrets.",
            );
            for (const secret of secrets) {
              check(
                !text.includes(secret),
                "Diagnostics leaked a live credential.",
              );
            }
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S11-C04",
      title: "Language defaults to English, switches instantly and persists",
      tags: ["settings"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);

        await ctx.step(
          "S11-C04-S01",
          "A fresh workbench defaults to English and exposes Language in Appearance",
          async ({ check }) => {
            const dialog = await openSettings(page);
            const group = dialog.getByRole("group", { name: "Language" });
            await group.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const english = group.getByRole("button", { name: /^English/ });
            const chinese = group.getByRole("button", { name: /简体中文/ });
            check(
              (await english.getAttribute("aria-pressed")) === "true",
              "English must be the default active language.",
            );
            check(
              (await chinese.getAttribute("aria-pressed")) === "false",
              "Simplified Chinese must not be active on a fresh install.",
            );
            const prefs = await storedPreferences(page);
            check(
              prefs.language === undefined || prefs.language === "en",
              "A fresh install should not store a non-English language preference.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C04-S02",
          "Switch to Simplified Chinese and apply it across the workbench immediately",
          async ({ check }) => {
            const dialog = page.getByRole("dialog");
            const group = dialog.getByRole("group", { name: "Language" });
            await group.getByRole("button", { name: /简体中文/ }).click();
            await dialog
              .getByRole("heading", { level: 2, name: "外观" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await storedPreferences(page)).language === "zh",
              "Choosing Simplified Chinese must persist braid.preferences.language = 'zh'.",
            );
            check(
              (await dialog
                .getByRole("button", { name: "关闭设置", exact: true })
                .count()) === 1,
              "The Settings action should switch to Chinese immediately.",
            );
            await dialog
              .getByRole("button", { name: "关闭设置", exact: true })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await page
              .getByRole("button", { name: "设置", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page
              .getByRole("button", { name: "搜索会话", exact: true })
              .first()
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByRole("button", { name: "搜索会话", exact: true })
                .count()) > 0,
              "The sidebar header should switch to Chinese without a reload.",
            );
          },
          { page },
        );

        await ctx.step(
          "S11-C04-S03",
          "Keep Chinese across a reload and switch back to English",
          async ({ check }) => {
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "设置", exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await storedPreferences(page)).language === "zh",
              "The language preference did not survive reload.",
            );
            await page
              .getByRole("button", { name: "设置", exact: true })
              .click();
            const dialog = page.getByRole("dialog");
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const group = dialog.getByRole("group", { name: "语言" });
            await group.getByRole("button", { name: /^English/ }).click();
            await dialog
              .getByRole("heading", { level: 2, name: "Appearance" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await storedPreferences(page)).language === "en",
              "Switching back to English must persist braid.preferences.language = 'en'.",
            );
            await dialog
              .getByRole("button", { name: "Close settings" })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await page
              .getByRole("button", { name: "Settings", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );
      },
    }),
  ],
});
