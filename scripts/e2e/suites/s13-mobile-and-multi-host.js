// S13 covers the two surfaces that sit outside the plain browser workbench:
// the 390x844 narrow shell (drawer navigation, composer cascade and a measured
// approval round trip) and the desktop federation surface (one local embedded
// host plus two remote headless peers behind the injected Electron bridge).
//
// Ported from `scripts/verify-browser-e2e.js`:
//   * the mobile 390x844 flow of the pure-browser profile, including
//     `measuredApprovalRoundTrip` and its raw `global_subscribe` pending count;
//   * the desktop-bridge profile: the `window.braidDesktop` preload bridge and
//     its invoke/event recording, the switcher status waits, the tray
//     badge/menu readers, the cross-host approval aggregation, peer disconnect
//     and restart, and the Reveal in Finder bridge call.
//
// Adapted for the sandbox API:
//   * the desktop local host is started here from `sandbox.createHome` and
//     `sandbox.startHost` with `--local-embedded`. The shared
//     `sandbox.primaryHost` is a plain headless listener: it refuses
//     `/api/hosts` and it advertises `remote_headless`, which hides both the
//     peer registry and Reveal in Finder.
//   * peers are started on `sandbox.nextBindPort()` and their config.toml
//     carries the local origin in `allowed_origins`, which the old profile also
//     wrote; without it the browser's cross-origin socket and HTTP reads to the
//     peer are refused.
//   * project registration uses a local dialog helper. The shared
//     `createProjectThroughUi` opens the modal by hovering a `PROJECTS` header
//     button that the current sidebar renders as a plain heading next to an
//     `Add project` control, and its `Local folder` row would take the desktop
//     shell's native directory picker.
//   * the mobile page is created with `ctx.newPage({viewport,
//     authenticated: false})` and navigated directly, because the shared
//     `openWorkbench` helper installs a token cookie and offers no way to opt
//     out; the pairing dialog then mints its own code through the UI.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import {
  chooseProject,
  ensureBaseline,
  newThreadButton,
  openSettingsCategory,
  openWorkbench,
  pairThroughUi,
  projectByName,
  projectFolder,
  selectCodexModel,
  submitViaForm,
  waitForThreadIdle,
  waitForWorkbench,
} from "../helpers.js";
import {
  DEFAULT_TIMEOUT,
  defineCase,
  defineSuite,
  LONG_TIMEOUT,
} from "../suite-context.js";

const MOBILE_VIEWPORT = { width: 390, height: 844 };
const DESKTOP_VIEWPORT = { width: 1440, height: 900 };
/** Upper bound on one `approval_respond` round trip, as the old profile set. */
const APPROVAL_LIMIT_MS = 200;

/** Writes the identity and origin allowlist a federation host starts with. */
function writeHostSettings(home, { displayName, allowedOrigins = [] }) {
  const configPath = path.join(home, ".braid", "config.toml");
  const body = readFileSync(configPath, "utf8").trimEnd();
  const lines = [`display_name = ${JSON.stringify(displayName)}`];
  if (allowedOrigins.length > 0) {
    lines.push(
      `allowed_origins = [${allowedOrigins
        .map((origin) => JSON.stringify(origin))
        .join(", ")}]`,
    );
  }
  writeFileSync(configPath, `${lines.join("\n")}\n${body}\n`);
}

/** Starts one local embedded host that may administer federated peers. */
async function startLocalHost(ctx, name, displayName) {
  const home = ctx.sandbox.createHome(name);
  writeHostSettings(home, { displayName });
  const host = await ctx.sandbox.startHost({
    name,
    hostHome: home,
    args: [
      "serve",
      "--bind",
      ctx.sandbox.nextBindPort(),
      "--local-embedded",
      "--pair",
    ],
  });
  await host.ready();
  return { host, home };
}

/** Starts one remote headless peer the local host may connect to. */
async function startPeerHost(ctx, name, { displayName, localOrigin }) {
  const home = ctx.sandbox.createHome(name);
  writeHostSettings(home, { displayName, allowedOrigins: [localOrigin] });
  const host = await ctx.sandbox.startHost({
    name,
    hostHome: home,
    args: ["serve", "--bind", ctx.sandbox.nextBindPort(), "--pair"],
  });
  await host.ready();
  return { host, home };
}

/** Starts a local embedded host, its device token and two remote peers. */
async function startFederation(ctx, prefix) {
  const local = await startLocalHost(ctx, `${prefix}-local`, "Local Workbench");
  const paired = await ctx.sandbox.pairDevice(local.host, `${prefix}-browser`);
  const peers = [];
  for (const [slug, displayName] of [
    ["remote-one", "Remote One"],
    ["remote-two", "Remote Two"],
  ]) {
    peers.push(
      await startPeerHost(ctx, `${prefix}-${slug}`, {
        displayName,
        localOrigin: local.host.baseUrl,
      }),
    );
  }
  return {
    local: { ...local, token: paired.token },
    token: paired.token,
    peers,
  };
}

/** WebSocket origin of one host, matching what the workbench composes. */
function wsUrlOf(host) {
  return `${host.baseUrl.replace(/^http/, "ws")}/ws/rpc`;
}

/** One authenticated or anonymous JSON call issued by the harness itself. */
async function harnessJson(baseUrl, token, method, urlPath, body) {
  const headers = { "content-type": "application/json" };
  if (token) headers.authorization = `Bearer ${token}`;
  const response = await fetch(`${baseUrl}${urlPath}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    throw new Error(
      `${method} ${urlPath} failed: HTTP ${response.status} ${await response.text()}`,
    );
  }
  return response.status === 204 ? null : response.json();
}

/** Reads one host's health document, which announces its identity. */
function healthOf(baseUrl) {
  return harnessJson(baseUrl, null, "GET", "/api/health");
}

/** Redeems a one-time pairing code for a device token held by the harness. */
async function redeemPairing(baseUrl, pairingCode, deviceName) {
  const response = await fetch(`${baseUrl}/api/auth/pair`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      pairing_code: pairingCode,
      device_name: deviceName,
    }),
  });
  if (!response.ok) {
    throw new Error(`pairing redemption failed: HTTP ${response.status}`);
  }
  return response.json();
}

/**
 * Sends one authenticated RPC over a fresh socket and resolves its result.
 * Used for actions no open page can perform: a turn on an inactive peer.
 */
function harnessRpc(wsUrl, token, method, params, timeout = 20_000) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(wsUrl, ["braid.v1", `auth.${token}`]);
    const timer = setTimeout(() => {
      socket.close();
      reject(new Error(`harness RPC ${method} timed out`));
    }, timeout);
    socket.onopen = () => {
      socket.send(
        JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method: "session.hello",
          params: {
            client_name: "e2e-harness",
            protocol_version: 3,
            min_compatible_protocol: 1,
          },
        }),
      );
    };
    socket.onmessage = (event) => {
      const frame = JSON.parse(String(event.data));
      if (frame.id === 1 && frame.result) {
        socket.send(JSON.stringify({ jsonrpc: "2.0", id: 2, method, params }));
      } else if (frame.id === 2) {
        clearTimeout(timer);
        socket.close();
        if (frame.error) reject(new Error(frame.error.message));
        else resolve(frame.result);
      }
    };
    socket.onerror = () => {
      clearTimeout(timer);
      reject(new Error(`harness RPC ${method} socket error`));
    };
  });
}

/**
 * Ported desktop shell bridge. The Electron preload exposes `window.braidDesktop`;
 * every native method the federation surface needs is answered and recorded on
 * `window`, so a step can assert what the shell was asked to do. Unknown
 * methods are absent from the bridge, so a renamed bridge call is visible
 * instead of silent.
 */
function installDesktopBridge({ endpoint }) {
  window.__trayCalls = [];
  window.__trayMenuCalls = [];
  window.__revealCalls = [];
  // Invented addition: the invoked command names, so the Reveal in Finder step
  // can assert the bridge command itself and not only its argument.
  window.__invokedCommands = [];
  window.__eventCallbacks = new Map();
  window.__eventListeners = new Map();
  let nextEventId = 1;
  const registerListener = (name, listener) => {
    const id = nextEventId;
    nextEventId += 1;
    window.__eventCallbacks.set(id, { callback: listener, once: false });
    window.__eventListeners.set(id, { event: name, handler: listener });
    return () => {
      window.__eventCallbacks.delete(id);
      window.__eventListeners.delete(id);
    };
  };
  window.braidDesktop = {
    getLocalHostEndpoint: async () => endpoint,
    pickDirectory: async () => null,
    pickExternalPath: async () => null,
    saveTextFile: async () => null,
    openInExternalEditor: async () => undefined,
    revealInFileManager: async (path) => {
      window.__invokedCommands.push("reveal_in_file_manager");
      window.__revealCalls.push(path ?? null);
    },
    openExternalUrl: async () => undefined,
    windowControl: async () => undefined,
    getMainWindowBounds: async () => ({
      x: 0,
      y: 0,
      width: 1440,
      height: 900,
    }),
    logWebview: async () => undefined,
    updateTrayBadge: async (count) => {
      window.__invokedCommands.push("update_tray_badge");
      window.__trayCalls.push(count ?? null);
    },
    updateTrayMenu: async (model) => {
      window.__invokedCommands.push("update_tray_menu");
      window.__trayMenuCalls.push(model);
    },
    onTrayAction: (listener) => registerListener("tray_action", listener),
    showApprovalPopover: async () => undefined,
    hideApprovalPopover: async () => undefined,
    holdApprovalPopover: async () => undefined,
    getApprovalPopoverState: async () => [],
    resizeApprovalPopover: async () => undefined,
    openApprovalPopoverEntry: async () => undefined,
    onApprovalOpen: (listener) => registerListener("approval_open", listener),
    getDesktopEnvironment: async () => ({
      os: "macos",
      arch: "arm64",
      appleSilicon: true,
    }),
    checkAppUpdate: async () => null,
    downloadAndInstallAppUpdate: async () => undefined,
    relaunchApp: async () => undefined,
    getNotificationPreferences: async () => ({
      banners: true,
      sound: true,
      quietFocused: false,
    }),
    setNotificationPreferences: async (preferences) => preferences,
    migrationBootstrap: () => ({ status: "none", entries: {} }),
    migrationComplete: () => true,
  };
}

/** Opens the workbench as the desktop shell: bridge first, then navigation. */
async function openDesktopWorkbench(ctx, local, pageErrors) {
  // The real desktop shell runs under the Electron app CSP (connect-src
  // permits ws:/wss:), while this emulated desktop page is served by the
  // headless web host whose strict CSP lists only peers registered at document
  // response time. Bypass CSP enforcement for this desktop-emulation context
  // only; the production web CSP stays untouched.
  const page = await ctx.newPage({
    viewport: DESKTOP_VIEWPORT,
    authenticated: false,
    bypassCSP: true,
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error?.message ?? error));
  });
  const health = await healthOf(local.host.baseUrl);
  const endpoint = {
    host_id: health.host_id,
    ws_url: wsUrlOf(local.host),
    http_url: local.host.baseUrl,
    session_token: local.token,
  };
  await page.addInitScript(installDesktopBridge, { endpoint });
  await page.goto(local.host.baseUrl, { waitUntil: "networkidle" });
  await waitForWorkbench(page);
  await page
    .locator('[aria-label^="Switch host:"]')
    .first()
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return page;
}

/**
 * Registers one existing directory through the Add project modal.
 *
 * `New project` opens the create view, whose Options group holds the
 * existing-folder entry; the `Local folder` source row would take the desktop
 * shell's native picker, which the injected bridge answers with `null`.
 */
async function registerExistingProject(page, rootPath) {
  const name = path.basename(rootPath);
  await page.getByRole("button", { name: "Add project", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Add project" });
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await dialog
    .getByRole("option", { name: "New project", exact: true })
    .click();
  await dialog
    .getByRole("button", { name: "Add existing project", exact: true })
    .click();
  await dialog.locator("#add-project-path").fill(rootPath);
  await dialog
    .getByRole("button", { name: "Create project", exact: true })
    .click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  // Empty projects stay hidden in the grouped sidebar until they have a
  // conversation; callers that need the folder header seed one first.
}

/**
 * Seeds `e2e-repo` through the dialog, then runs the shared baseline so the
 * required `ensureBaseline` path still verifies (and publishes) the project.
 */
async function ensureMobileBaseline(ctx) {
  const page = await openWorkbench(ctx);
  if ((await projectByName(page, "e2e-repo")) === null) {
    await registerExistingProject(page, ctx.sandbox.repoRoot);
  }
  await ensureBaseline(ctx);
}

/** Lands on the No Project draft when a thread detail hides the composer bar. */
async function returnToDraft(page) {
  const trigger = page.locator('[aria-label^="Switch host:"]');
  if ((await trigger.count()) > 0 && (await trigger.first().isVisible())) {
    return;
  }
  // Ported entry point with a new closing step: the thread detail renders no
  // composer context bar, and the sidebar New Thread control opens the project
  // picker, so its No Project row is what returns the draft.
  await newThreadButton(page).click();
  const picker = page.getByRole("dialog", { name: "Choose project" });
  await picker.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await picker.getByRole("option", { name: /^No Project/ }).click();
  await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  await trigger.first().waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
}

/** Opens the composer host popover, returning to the draft when needed. */
async function openHostSwitcher(page) {
  await returnToDraft(page);
  const switcher = page.locator('section[data-testid="host-switcher"]');
  if (!(await switcher.isVisible())) {
    await page.locator('[aria-label^="Switch host:"]').first().click();
  }
  await switcher.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return switcher;
}

/** Closes Settings through its Close settings control, if it is open. */
async function closeSettings(page) {
  const dialog = page.getByRole("dialog", { name: "Settings" });
  if (!(await dialog.isVisible().catch(() => false))) return;
  await dialog.getByRole("button", { name: "Close settings" }).click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
}

/**
 * Remote host management lives in Settings → Hosts; the composer switcher only
 * lists and switches hosts. Opens that pane and presses "Add remote host",
 * returning the Add remote host dialog.
 */
async function openAddRemoteHostDialog(page) {
  const settings = await openSettingsCategory(page, "Hosts");
  await settings
    .getByRole("button", { name: "Add remote host", exact: true })
    .click();
  const dialog = page.getByRole("dialog", { name: "Add remote host" });
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/** Rows the composer host popover currently renders. */
function hostRowCount(page) {
  return page.locator('section[data-testid="host-switcher"] li').count();
}

/** Waits for one host row of the switcher to report `status`. */
async function waitForHostStatus(
  page,
  name,
  status,
  timeout = DEFAULT_TIMEOUT,
) {
  await page.waitForFunction(
    ({ hostName, wanted }) =>
      Array.from(
        document.querySelectorAll('section[data-testid="host-switcher"] li'),
      ).some(
        (row) =>
          row.textContent?.includes(hostName) === true &&
          row.textContent?.includes(wanted) === true,
      ),
    { hostName: name, wanted: status },
    { timeout },
  );
}

/** Switches the desktop multi-host switcher to the row carrying `name`. */
async function selectHost(page, name) {
  const switcher = await openHostSwitcher(page);
  const row = switcher.locator("li").filter({ hasText: name }).first();
  await row.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await row.locator("button").first().click();
  await switcher
    .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT })
    .catch(() => undefined);
  // Host name/readiness may be shown in composer status (no longer header capsule).
  await page.waitForFunction(
    (wanted) =>
      Array.from(
        document.querySelectorAll(
          '[aria-label^="Switch host:"], [data-testid="host-readiness-dot"]',
        ),
      ).some((element) =>
        (
          element.getAttribute("aria-label") ??
          element.parentElement?.textContent ??
          ""
        ).includes(wanted),
      ) || document.body.textContent?.includes(wanted) === true,
    name,
    { timeout: DEFAULT_TIMEOUT },
  );
}

/** Reads the latest tray badge value the injected Electron bridge recorded. */
async function trayBadge(page) {
  return page.evaluate(() => {
    const calls = window.__trayCalls ?? [];
    return calls.length === 0 ? undefined : calls[calls.length - 1];
  });
}

async function waitForTrayBadge(page, predicate, description, timeout, check) {
  const deadline = Date.now() + timeout;
  let badge;
  while (Date.now() < deadline) {
    badge = await trayBadge(page);
    if (predicate(badge)) return badge;
    await delay(100);
  }
  check(
    false,
    `Timed out waiting for the tray badge (${description}); last value ${JSON.stringify(badge)}.`,
  );
  return badge;
}

/** Reads the last tray menu model the injected Electron bridge recorded. */
async function trayMenu(page) {
  return page.evaluate(() => {
    const calls = window.__trayMenuCalls ?? [];
    return calls.length === 0 ? undefined : calls[calls.length - 1];
  });
}

async function waitForTrayMenu(page, predicate, description, timeout, check) {
  const deadline = Date.now() + timeout;
  let model;
  while (Date.now() < deadline) {
    model = await trayMenu(page);
    if (predicate(model)) return model;
    await delay(100);
  }
  check(
    false,
    `Timed out waiting for the tray menu (${description}); last model ${JSON.stringify(model)}.`,
  );
  return model;
}

/** Sums the `N pending` badges the host switcher renders. */
function switcherPendingCount(page) {
  return page.evaluate(() => {
    let total = 0;
    for (const row of document.querySelectorAll(
      'section[data-testid="host-switcher"] li',
    )) {
      const match = /(\d+) pending/.exec(row.textContent ?? "");
      if (match) total += Number(match[1]);
    }
    return total;
  });
}

/**
 * Waits until the timeline renders a resolved approval card. The card keeps
 * its Approve control after resolution and disables it, so the disabled first
 * Approve button is the UI witness that `approval_resolved` arrived.
 */
async function waitForResolvedApprovalCard(page) {
  await page.waitForFunction(
    () =>
      Array.from(document.querySelectorAll("button")).some(
        (button) =>
          (button.textContent ?? "").trim() === "Approve" && button.disabled,
      ),
    undefined,
    { timeout: DEFAULT_TIMEOUT },
  );
}

/**
 * Measures one `approval_respond` round trip at the raw WebSocket frame
 * boundary of the page's own origin.
 */
async function measuredApprovalRoundTrip(page, timeout = 20_000) {
  return page.evaluate(
    (limit) =>
      new Promise((resolve, reject) => {
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("approval_respond round trip timed out"));
        }, limit);
        let startedAt = 0;
        let answered = false;
        const answer = (approval) => {
          if (answered) return;
          answered = true;
          startedAt = performance.now();
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 3,
              method: "approval_respond",
              params: {
                thread_id: approval.thread_id,
                approval_id: approval.approval_id,
                decision: {
                  outcome: "approved",
                  modified_input: null,
                  answer: null,
                },
              },
            }),
          );
        };
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e-mobile-timing",
                protocol_version: 3,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: "global_subscribe",
                params: {},
              }),
            );
          } else if (frame.id === 2 && frame.result) {
            const pending = (frame.result.pending_approvals ?? []).filter(
              (approval) => approval.status === "pending",
            );
            if (pending.length > 0) answer(pending[0]);
          } else if (
            frame.method === "braid.event" &&
            frame.event?.type === "approval_requested"
          ) {
            answer(frame.event.approval);
          } else if (frame.id === 3) {
            clearTimeout(timer);
            socket.close();
            if (frame.error) {
              reject(new Error(frame.error.message));
            } else {
              resolve({
                ms: performance.now() - startedAt,
                result: frame.result,
              });
            }
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("approval timing socket error"));
        };
      }),
    timeout,
  );
}

/**
 * Counts pending approvals from a fresh raw global snapshot on the page origin.
 */
async function rawPendingApprovalCount(page, timeout = 20_000) {
  return page.evaluate(
    (limit) =>
      new Promise((resolve, reject) => {
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("global snapshot timed out"));
        }, limit);
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e-snapshot",
                protocol_version: 3,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: "global_subscribe",
                params: {},
              }),
            );
          } else if (frame.id === 2) {
            clearTimeout(timer);
            socket.close();
            if (frame.error) reject(new Error(frame.error.message));
            else {
              resolve(
                (frame.result.pending_approvals ?? []).filter(
                  (approval) => approval.status === "pending",
                ).length,
              );
            }
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("global snapshot socket error"));
        };
      }),
    timeout,
  );
}

/** Registers one peer on the local host through the registry API. */
async function registerPeerThroughApi(local, peer, displayName) {
  return harnessJson(local.host.baseUrl, local.token, "POST", "/api/hosts", {
    display_name: displayName,
    base_url: peer.host.baseUrl,
    pairing_code: peer.host.pairingCode,
  });
}

export default defineSuite({
  id: "S13",
  title: "Mobile shell and federated hosts",
  description:
    "The 390x844 drawer shell with a measured approval round trip, and the desktop federation surface: three connected hosts, a validated remote host dialog, host-scoped projects, cross-host approval aggregation with the tray badge, peer recovery and Reveal in Finder.",
  feature: "src/features/hosts",
  cases: [
    defineCase({
      id: "S13-C01",
      title: "Mobile 390x844 drawer, cascade and approval round trip",
      tags: ["core", "mobile"],
      timeout: 240_000,
      async run(ctx) {
        const mobileErrors = [];
        await ensureMobileBaseline(ctx);
        const mobile = await ctx.newPage({
          viewport: MOBILE_VIEWPORT,
          authenticated: false,
        });
        mobile.on("pageerror", (error) => {
          mobileErrors.push(String(error?.message ?? error));
        });
        await mobile.goto(ctx.sandbox.primaryHost.baseUrl, {
          waitUntil: "networkidle",
        });

        await ctx.step(
          "S13-C01-S01",
          "Pair the 390x844 browser through the pairing dialog",
          async ({ check }) => {
            await pairThroughUi(mobile, ctx.sandbox.mintPairingCode());
            await waitForWorkbench(mobile);
            const viewport = mobile.viewportSize();
            check(
              viewport?.width === MOBILE_VIEWPORT.width &&
                viewport?.height === MOBILE_VIEWPORT.height,
              `The mobile page must render at 390x844, got ${JSON.stringify(viewport)}.`,
            );
            check(
              (await mobile.locator("#pairing-code").count()) === 0,
              "The pairing dialog stayed on screen after pairing.",
            );
            check(
              await mobile
                .getByRole("button", { name: "Hide sidebar", exact: true })
                .isVisible(),
              "The narrow shell must render its sidebar collapse control.",
            );
          },
          { page: mobile },
        );

        await ctx.step(
          "S13-C01-S02",
          "Close the narrow drawer with its control, the backdrop and Escape",
          async ({ check }) => {
            const hide = mobile.getByRole("button", {
              name: "Hide sidebar",
              exact: true,
            });
            const show = mobile.getByRole("button", {
              name: "Show sidebar",
              exact: true,
            });
            await hide.click();
            await show.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await show.isVisible(),
              "Hiding the drawer must expose the Show sidebar strip.",
            );
            await show.click();
            await hide.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            // Invented selector: the narrow overlay scrim carries no test id;
            // it is the only z-30 scrim in the shell, because the review drawer
            // uses z-20 behind it.
            const backdrop = mobile.locator(
              'div.z-30.bg-scrim[aria-hidden="true"]',
            );
            await backdrop.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            // The drawer pane is 320px wide against a 390px shell, so the press
            // lands on the exposed right edge of the scrim, not on the pane.
            await backdrop.click({ position: { x: 370, y: 400 } });
            await show.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await show.isVisible(),
              "Pressing the drawer backdrop must close the sidebar.",
            );
            await show.click();
            await hide.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await mobile.keyboard.press("Escape");
            await show.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await show.isVisible(),
              "Escape must close the narrow sidebar drawer.",
            );
          },
          { page: mobile },
        );

        await ctx.step(
          "S13-C01-S03",
          "Target e2e-repo and cascade to the deterministic Codex model",
          async ({ check }) => {
            const hide = mobile.getByRole("button", {
              name: "Hide sidebar",
              exact: true,
            });
            if (await hide.isVisible().catch(() => false)) {
              await hide.click();
              await hide.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            }
            await mobile.evaluate(() => {
              for (const node of document.querySelectorAll(
                ".composer-seasonal-dismiss",
              )) {
                node.remove();
              }
            });
            await chooseProject(mobile, "e2e-repo");
            await selectCodexModel(mobile);
            const trigger = mobile.locator("#composer-model");
            check(
              ((await trigger.textContent()) ?? "").includes("GPT-6-Luna"),
              "The composer trigger does not show the selected Codex model.",
            );
            await mobile
              .getByRole("textbox", { name: "Message" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
          },
          { page: mobile },
        );

        await ctx.step(
          "S13-C01-S04",
          "Resolve the provider approval in under 200 ms",
          async ({ check }) => {
            ctx.sandbox.providers.setCodexMode("approval");
            try {
              await submitViaForm(mobile, "mobile approval round trip");
              const measured = await measuredApprovalRoundTrip(mobile);
              check(
                typeof measured.ms === "number" &&
                  measured.ms < APPROVAL_LIMIT_MS,
                `approval_respond round trip took ${Math.round(measured.ms)} ms (limit ${APPROVAL_LIMIT_MS} ms).`,
              );
              const remaining = await rawPendingApprovalCount(mobile);
              check(
                remaining === 0,
                `The mobile approval was not resolved by approval_respond (${remaining} still pending).`,
              );
              await waitForResolvedApprovalCard(mobile);
            } finally {
              ctx.sandbox.providers.setCodexMode("fast");
            }
            check(
              mobileErrors.length === 0,
              `Mobile page errors: ${mobileErrors.join("\n")}`,
            );
          },
          { page: mobile },
        );
      },
    }),

    defineCase({
      id: "S13-C02",
      title: "Federated hosts: switcher, isolation and cross-host approvals",
      tags: ["core", "desktop"],
      timeout: 300_000,
      async run(ctx) {
        const pageErrors = [];
        const { local, peers } = await startFederation(ctx, "federation");
        const [remoteOne, remoteTwo] = peers;
        const page = await openDesktopWorkbench(ctx, local, pageErrors);

        await ctx.step(
          "S13-C02-S01",
          "Render the switcher for the local embedded host",
          async ({ check }) => {
            const switcher = await openHostSwitcher(page);
            check(
              (await switcher.locator("li").count()) === 1,
              "Only the local embedded host may be listed before any peer is registered.",
            );
            await waitForHostStatus(
              page,
              "Local Workbench",
              "Connected",
              DEFAULT_TIMEOUT,
            );
            const trigger = page
              .locator('[aria-label^="Switch host:"]')
              .first();
            check(
              ((await trigger.getAttribute("aria-label")) ?? "").includes(
                "Local Workbench",
              ),
              "The composer host trigger does not name the local host.",
            );
          },
          { page },
        );

        await ctx.step(
          "S13-C02-S02",
          "Validate the base URL and register both peers from the Settings Hosts pane",
          async ({ check }) => {
            const dialog = await openAddRemoteHostDialog(page);
            await dialog.locator("#remote-host-name").fill("Remote One");
            await dialog.locator("#remote-host-base-url").fill("not-a-url");
            await dialog
              .locator("#remote-host-pairing-code")
              .fill(remoteOne.host.pairingCode);
            await dialog
              .getByRole("button", { name: "Add host", exact: true })
              .click();
            const alert = dialog.getByRole("alert");
            await alert.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const alertText = (await alert.textContent()) ?? "";
            check(
              /base_url must be an absolute/.test(alertText),
              `The dialog did not validate the base URL field: ${alertText}`,
            );
            // The rejection happens before the pairing code is redeemed, so the
            // same code registers the peer on the corrected URL.
            await dialog
              .locator("#remote-host-base-url")
              .fill(remoteOne.host.baseUrl);
            await dialog
              .getByRole("button", { name: "Add host", exact: true })
              .click();
            await dialog.waitFor({ state: "hidden", timeout: LONG_TIMEOUT });
            await closeSettings(page);
            await waitForHostStatus(
              page,
              "Remote One",
              "Connected",
              LONG_TIMEOUT,
            );

            const second = await openAddRemoteHostDialog(page);
            await second.locator("#remote-host-name").fill("Remote Two");
            await second
              .locator("#remote-host-base-url")
              .fill(remoteTwo.host.baseUrl);
            await second
              .locator("#remote-host-pairing-code")
              .fill(remoteTwo.host.pairingCode);
            await second
              .getByRole("button", { name: "Add host", exact: true })
              .click();
            await second.waitFor({ state: "hidden", timeout: LONG_TIMEOUT });
            await closeSettings(page);

            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[data-testid="host-switcher"] li',
                ).length === 3,
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            for (const name of [
              "Local Workbench",
              "Remote One",
              "Remote Two",
            ]) {
              await waitForHostStatus(page, name, "Connected", LONG_TIMEOUT);
            }
            check(
              (await hostRowCount(page)) === 3,
              "The switcher does not list the local host and both peers.",
            );
            await page.keyboard.press("Escape");
          },
          { page },
        );

        await ctx.step(
          "S13-C02-S03",
          "Keep each host's project list scoped to its own registry",
          async ({ check }) => {
            const localRoot = path.join(
              local.home,
              "projects",
              "Local Project",
            );
            const remoteRoot = path.join(
              remoteOne.home,
              "projects",
              "Remote One Project",
            );
            mkdirSync(localRoot, { recursive: true });
            mkdirSync(remoteRoot, { recursive: true });

            await registerExistingProject(page, localRoot);
            await chooseProject(page, "Local Project");
            const localProjectsResponse = await harnessJson(
              local.host.baseUrl,
              local.token,
              "GET",
              "/api/projects",
            );
            const localProject = (localProjectsResponse.projects ?? []).find(
              (project) => project.name === "Local Project",
            );
            if (localProject) {
              await harnessRpc(
                wsUrlOf(local.host),
                local.token,
                "thread_create",
                {
                  project_id: localProject.project_id,
                  title: "Local scope seed",
                  provider: "codex",
                  model: "",
                  reasoning_effort: null,
                  permission_mode: "supervised",
                  interaction_mode: "normal",
                },
              );
            }
            check(
              (await projectFolder(page, "Remote One Project").count()) === 0,
              "A peer project leaked into the local project list.",
            );

            await selectHost(page, "Remote One");
            await registerExistingProject(page, remoteRoot);
            await chooseProject(page, "Remote One Project");
            check(
              (await projectFolder(page, "Local Project").count()) === 0,
              "A local project leaked into the peer project list.",
            );

            await page.reload({ waitUntil: "networkidle" });
            await selectHost(page, "Local Workbench");
            await projectFolder(page, "Local Project").waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await projectFolder(page, "Remote One Project").count()) === 0,
              "A peer project leaked into the local list after switching back.",
            );
          },
          { page },
        );

        await ctx.step(
          "S13-C02-S04",
          "Aggregate an inactive peer's approval in the switcher and tray",
          async ({ check }) => {
            const remoteRoot = path.join(
              remoteTwo.home,
              "projects",
              "Remote Two Project",
            );
            mkdirSync(remoteRoot, { recursive: true });
            await selectHost(page, "Remote Two");
            await registerExistingProject(page, remoteRoot);
            await chooseProject(page, "Remote Two Project");
            await selectCodexModel(page);
            await submitViaForm(page, "federation warmup");
            await page.waitForFunction(
              () =>
                (
                  document.querySelector(
                    'section[aria-label="Thread workspace"]',
                  )?.textContent ?? ""
                ).includes("hello from fake"),
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            await waitForThreadIdle(page);

            const harnessToken = (
              await redeemPairing(
                remoteTwo.host.baseUrl,
                ctx.sandbox.mintPairingCode(remoteTwo.home),
                "e2e-harness-two",
              )
            ).token;
            check(
              typeof harnessToken === "string" && harnessToken.length > 0,
              "The peer issued no harness device token.",
            );
            const peerProjects = await harnessJson(
              remoteTwo.host.baseUrl,
              harnessToken,
              "GET",
              "/api/projects",
            );
            const peerProject = (peerProjects.projects ?? []).find(
              (project) => project.name === "Remote Two Project",
            );
            check(
              peerProject !== undefined,
              "The peer persisted no Remote Two Project row.",
            );
            const peerThreads = await harnessJson(
              remoteTwo.host.baseUrl,
              harnessToken,
              "GET",
              `/api/projects/${peerProject.project_id}/threads`,
            );
            const peerThread = (peerThreads.threads ?? [])[0];
            check(
              peerThread !== undefined,
              "The peer persisted no thread for the warm-up turn.",
            );

            ctx.sandbox.providers.setCodexMode("approval");
            try {
              // Remote One is active while Remote Two raises the approval, so
              // the inbox and the tray aggregate an inactive host's turn.
              await selectHost(page, "Remote One");
              await harnessRpc(
                wsUrlOf(remoteTwo.host),
                harnessToken,
                "message_submit",
                {
                  thread_id: peerThread.thread_id,
                  message: {
                    text: "cross host approval",
                    attachments: [],
                  },
                  dispatch_mode: "start_immediately",
                  delivery_intent: "auto",
                  provider: "codex",
                  model: "",
                  reasoning_effort: null,
                  permission_mode: "supervised",
                  interaction_mode: "normal",
                },
              );
              await page.waitForFunction(
                () =>
                  Array.from(
                    document.querySelectorAll(
                      'section[data-testid="host-switcher"] li',
                    ),
                  ).some((row) => {
                    const text = row.textContent ?? "";
                    return (
                      text.includes("Remote Two") && /1 pending/.test(text)
                    );
                  }),
                undefined,
                { timeout: LONG_TIMEOUT },
              );
              const pendingCount = await switcherPendingCount(page);
              check(
                pendingCount === 1,
                `The switcher did not aggregate exactly one pending peer approval (counted ${pendingCount}).`,
              );
              const badge = await waitForTrayBadge(
                page,
                (value) => value === pendingCount,
                `equal to the ${pendingCount} pending approval`,
                LONG_TIMEOUT,
                check,
              );
              const menu = await waitForTrayMenu(
                page,
                (model) =>
                  model?.totalPendingApprovals === pendingCount &&
                  Array.isArray(model?.hosts) &&
                  model.hosts.length === 3,
                "matching the aggregated pending count",
                LONG_TIMEOUT,
                check,
              );
              check(
                menu.totalPendingApprovals === badge,
                `The tray menu counts ${menu.totalPendingApprovals} pending approvals while the badge shows ${badge}.`,
              );
              check(
                menu.hosts.filter(
                  (host) =>
                    host.active === true && host.displayName === "Remote One",
                ).length === 1,
                `The tray menu expected one active Remote One row, got ${JSON.stringify(menu.hosts)}.`,
              );
              check(
                Array.isArray(menu.recentThreads),
                "The tray menu recentThreads is not an array.",
              );
            } finally {
              ctx.sandbox.providers.setCodexMode("fast");
            }
          },
          { page },
        );

        await ctx.step(
          "S13-C02-S05",
          "Resolve the peer approval inline and clear the tray badge",
          async ({ check }) => {
            await selectHost(page, "Remote Two");
            await chooseProject(page, "Remote Two Project");
            const waitingCard = projectFolder(page, "Remote Two Project")
              .locator("xpath=ancestor::li[1]")
              .locator("[data-thread-card] > button")
              .first();
            await waitingCard.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await waitingCard.click();
            const approve = page
              .getByRole("button", { name: /^Approve/ })
              .first();
            await approve.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await approve.click();
            // The shell clears the badge by sending `null` once nothing waits.
            const cleared = await waitForTrayBadge(
              page,
              (value) => value === null,
              "cleared after the peer approval resolved",
              LONG_TIMEOUT,
              check,
            );
            check(
              cleared === null,
              `The tray badge did not clear after the approval: ${JSON.stringify(cleared)}.`,
            );
            const clearedMenu = await waitForTrayMenu(
              page,
              (model) => model?.totalPendingApprovals === 0,
              "counted zero pending approvals",
              LONG_TIMEOUT,
              check,
            );
            check(
              clearedMenu.totalPendingApprovals === 0,
              `The tray menu did not clear to zero: ${clearedMenu.totalPendingApprovals}.`,
            );
            check(
              pageErrors.length === 0,
              `Desktop page errors: ${pageErrors.join("\n")}`,
            );
          },
          { page },
        );
      },
    }),

    defineCase({
      id: "S13-C03",
      title: "Peer outage recovery and the Reveal in Finder bridge",
      tags: ["core", "desktop"],
      timeout: 300_000,
      async run(ctx) {
        const pageErrors = [];
        const { local, peers } = await startFederation(ctx, "resilience");
        const [remoteOne, remoteTwo] = peers;
        // The old profile registered its peers through this same registry
        // route; C02 already proves the dialog surface.
        for (const [peer, displayName] of [
          [remoteOne, "Remote One"],
          [remoteTwo, "Remote Two"],
        ]) {
          const summary = await registerPeerThroughApi(
            local,
            peer,
            displayName,
          );
          if (!summary?.host_id) {
            throw new Error(`The local host registered no ${displayName} row.`);
          }
        }
        const page = await openDesktopWorkbench(ctx, local, pageErrors);
        let remoteTwoAddress = null;
        let remoteTwoHostId = null;

        await ctx.step(
          "S13-C03-S01",
          "Connect the local host and both registered peers",
          async ({ check }) => {
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[data-testid="host-switcher"] li',
                ).length === 3,
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            for (const name of [
              "Local Workbench",
              "Remote One",
              "Remote Two",
            ]) {
              await waitForHostStatus(page, name, "Connected", LONG_TIMEOUT);
            }
            check(
              (await hostRowCount(page)) === 3,
              "The switcher does not list the local host and both peers.",
            );
          },
          { page },
        );

        await ctx.step(
          "S13-C03-S02",
          "Register the project the local checkout is revealed from",
          async ({ check }) => {
            const root = path.join(local.home, "projects", "Local Project");
            mkdirSync(root, { recursive: true });
            await registerExistingProject(page, root);
            const localProjectsResponse = await harnessJson(
              local.host.baseUrl,
              local.token,
              "GET",
              "/api/projects",
            );
            const localProject = (localProjectsResponse.projects ?? []).find(
              (project) => project.name === "Local Project",
            );
            check(
              localProject !== undefined,
              "The local host persisted no Local Project row.",
            );
            // Empty projects are hidden in the sidebar until they have a
            // conversation; seed one so the folder header is actionable.
            await harnessRpc(
              wsUrlOf(local.host),
              local.token,
              "thread_create",
              {
                project_id: localProject.project_id,
                title: "Local reveal seed",
                provider: "codex",
                model: "",
                reasoning_effort: null,
                permission_mode: "supervised",
                interaction_mode: "normal",
              },
            );
            await page.reload({ waitUntil: "networkidle" });
            await waitForWorkbench(page);
            await page
              .locator('[aria-label^="Switch host:"]')
              .first()
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await projectFolder(page, "Local Project").waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await projectFolder(page, "Local Project").count()) === 1,
              "The local host does not list its own project.",
            );
          },
          { page },
        );

        await ctx.step(
          "S13-C03-S03",
          "Report the stopped peer as reconnecting without disturbing the rest",
          async ({ check }) => {
            remoteTwoAddress = new URL(remoteTwo.host.baseUrl).host;
            remoteTwoHostId = (await healthOf(remoteTwo.host.baseUrl)).host_id;
            check(
              typeof remoteTwoHostId === "string" && remoteTwoHostId.length > 0,
              "The peer reported no host identity before the outage.",
            );
            // A crash-like termination proves the reconnect loop instead of
            // relying on the graceful shutdown path to close the listener.
            await remoteTwo.host.stop({ force: true });
            await waitForHostStatus(
              page,
              "Remote Two",
              "Reconnecting",
              DEFAULT_TIMEOUT,
            );
            await waitForHostStatus(
              page,
              "Local Workbench",
              "Connected",
              DEFAULT_TIMEOUT,
            );
            await waitForHostStatus(
              page,
              "Remote One",
              "Connected",
              DEFAULT_TIMEOUT,
            );
            check(
              (await hostRowCount(page)) === 3,
              "A stopped peer must stay listed while the others stay connected.",
            );
          },
          { page },
        );

        await ctx.step(
          "S13-C03-S04",
          "Restart the peer on its original address and recover the host",
          async ({ check }) => {
            check(
              typeof remoteTwoAddress === "string" &&
                remoteTwoAddress.length > 0,
              "The peer address was not captured before the outage.",
            );
            // `sandbox.nextBindPort()` returns an OS-assigned port, so the saved
            // authority is what keeps the registry target valid across the
            // restart; the same data directory keeps the stored device token.
            const restarted = await ctx.sandbox.startHost({
              name: "resilience-remote-two-restarted",
              hostHome: remoteTwo.home,
              args: ["serve", "--bind", remoteTwoAddress, "--pair"],
            });
            await restarted.ready();
            const after = await healthOf(`http://${remoteTwoAddress}`);
            check(
              after.host_id === remoteTwoHostId,
              `The restarted peer reports ${after.host_id} instead of ${remoteTwoHostId}.`,
            );
            await waitForHostStatus(
              page,
              "Remote Two",
              "Connected",
              LONG_TIMEOUT,
            );
            await waitForHostStatus(
              page,
              "Local Workbench",
              "Connected",
              DEFAULT_TIMEOUT,
            );
            await waitForHostStatus(
              page,
              "Remote One",
              "Connected",
              DEFAULT_TIMEOUT,
            );
            check(
              (await hostRowCount(page)) === 3,
              "The recovered peer must rejoin the same three-row switcher.",
            );
          },
          { page },
        );

        await ctx.step(
          "S13-C03-S05",
          "Reveal the local checkout through the native bridge",
          async ({ check }) => {
            await page.reload({ waitUntil: "networkidle" });
            await selectHost(page, "Local Workbench");
            await projectFolder(page, "Local Project").waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const localProjects = await harnessJson(
              local.host.baseUrl,
              local.token,
              "GET",
              "/api/projects",
            );
            const localProject = (localProjects.projects ?? []).find(
              (project) => project.name === "Local Project",
            );
            check(
              localProject !== undefined,
              "The local host persisted no Local Project row.",
            );
            const folderHeader = projectFolder(page, "Local Project");
            const row = folderHeader.locator("xpath=ancestor::li[1]");
            await folderHeader.hover();
            await page.waitForFunction(
              () => {
                const header = document.querySelector(
                  '[data-folder-header][aria-label="Local Project"]',
                );
                const controls = header?.parentElement?.querySelector(
                  '[aria-label="Project actions"]',
                )?.parentElement;
                return (
                  controls !== null &&
                  controls !== undefined &&
                  getComputedStyle(controls).opacity === "1"
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await row
              .getByRole("button", { name: "Project actions", exact: true })
              .click();
            const reveal = page.getByRole("menuitem", {
              name: "Reveal in Finder",
              exact: true,
            });
            await reveal.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await reveal.click();
            await page.waitForFunction(
              (rootPath) =>
                Array.isArray(window.__revealCalls) &&
                window.__revealCalls.includes(rootPath),
              localProject.root_path,
              { timeout: DEFAULT_TIMEOUT },
            );
            const calls = await page.evaluate(() => ({
              commands: window.__invokedCommands ?? [],
              reveal: window.__revealCalls ?? [],
            }));
            check(
              calls.commands.includes("reveal_in_file_manager"),
              `The bridge was never asked to reveal; invoked ${JSON.stringify(calls.commands)}.`,
            );
            check(
              calls.reveal.includes(localProject.root_path),
              `Reveal in Finder received ${JSON.stringify(calls.reveal)} instead of ${localProject.root_path}.`,
            );
            check(
              pageErrors.length === 0,
              `Desktop page errors: ${pageErrors.join("\n")}`,
            );
          },
          { page },
        );
      },
    }),
  ],
});
