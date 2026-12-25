import net from "node:net";
import {
  waitForWorkbench,
} from "../../scripts/e2e/helpers.js";
import {
  closeElectron,
  createSandbox,
  launchElectron,
} from "./harness.mjs";

function addCheck(checks, name, condition, detail = "") {
  checks.push({ name, ok: Boolean(condition), detail });
  if (!condition) {
    throw new Error(`${name}${detail ? `: ${detail}` : ""}`);
  }
}

function hostPortOf(url) {
  const parsed = new URL(url);
  return `${parsed.hostname}:${parsed.port}`;
}

function tcpReachable(host, port) {
  return new Promise((resolve) => {
    const socket = net.createConnection({ host, port: Number(port) });
    const done = (ok) => {
      socket.destroy();
      resolve(ok);
    };
    socket.setTimeout(2_000);
    socket.once("connect", () => done(true));
    socket.once("timeout", () => done(false));
    socket.once("error", () => done(false));
  });
}

export async function run({ appMain, sidecar, electronBinary, keepEnv }) {
  const checks = [];
  const sandbox = await createSandbox({ keepEnv });
  let app;
  let page;
  try {
    const launched = await launchElectron(sandbox, {
      appMain,
      sidecar,
      electronBinary,
    });
    app = launched.app;
    page = launched.page;
    await waitForWorkbench(page);

    const endpoint = await page.evaluate(() =>
      window.braidDesktop.getLocalHostEndpoint(),
    );
    const relay = hostPortOf(endpoint.proxy_url);
    addCheck(
      checks,
      "loopback relay listens on its own port",
      await tcpReachable(new URL(endpoint.proxy_url).hostname, new URL(endpoint.proxy_url).port),
      endpoint.proxy_url,
    );

    const proxyResolve = await app.evaluate(async ({ session }) => {
      const workbench = session.defaultSession;
      const updater = session.fromPartition("electron-updater", {
        cache: false,
      });
      return {
        external: await workbench.resolveProxy("https://github.com"),
        lan: await workbench.resolveProxy("http://192.168.1.20:8080"),
        loopbackV4: await workbench.resolveProxy("http://127.0.0.1:4567"),
        loopbackV6: await workbench.resolveProxy("http://[::1]:4567"),
        localhost: await workbench.resolveProxy("http://localhost:4567"),
        updaterExternal: await updater.resolveProxy("https://github.com"),
        updaterLocal: await updater.resolveProxy("http://127.0.0.1:4567"),
      };
    });
    for (const key of ["external", "lan", "updaterExternal"]) {
      addCheck(
        checks,
        `workbench traffic is proxied (${key})`,
        proxyResolve[key].includes(relay) && proxyResolve[key].startsWith("PROXY"),
        proxyResolve[key],
      );
    }
    for (const key of [
      "loopbackV4",
      "loopbackV6",
      "localhost",
      "updaterLocal",
    ]) {
      addCheck(
        checks,
        `loopback bypass stays direct (${key})`,
        proxyResolve[key].toUpperCase().includes("DIRECT"),
        proxyResolve[key],
      );
    }

    const switches = await app.evaluate(({ app: electronApp }) => ({
      quic: electronApp.commandLine.hasSwitch("disable-quic"),
      webrtc: electronApp.commandLine.getSwitchValue(
        "force-webrtc-ip-handling-policy",
      ),
      features: electronApp.commandLine.getSwitchValue("disable-features"),
    }));
    addCheck(checks, "QUIC is disabled", switches.quic === true, JSON.stringify(switches));
    addCheck(
      checks,
      "WebRTC non-proxied UDP is disabled",
      switches.webrtc === "disable_non_proxied_udp",
      switches.webrtc,
    );
    addCheck(
      checks,
      "preconnect/preload bypasses are disabled",
      switches.features.includes("PreconnectToSearch") &&
        switches.features.includes("PreloadPages"),
      switches.features,
    );

    const wsResult = await page.evaluate(async (ep) => {
      return new Promise((resolve, reject) => {
        const socket = new WebSocket(ep.ws_url, [
          "braid.v1",
          `auth.${ep.session_token}`,
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("websocket timeout"));
        }, 15_000);
        socket.onopen = () => {
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "electron-proxy-e2e",
                protocol_version: 3,
                min_compatible_protocol: 1,
              },
            }),
          );
        };
        socket.onmessage = (event) => {
          const frame = JSON.parse(String(event.data));
          if (frame.id === 1) {
            clearTimeout(timer);
            socket.close();
            resolve(frame.result ?? frame.error);
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("websocket error from app origin"));
        };
      });
    }, endpoint);
    addCheck(
      checks,
      "app://braid WebSocket handshake reaches local host",
      wsResult?.host?.host_id === endpoint.host_id &&
        wsResult?.host?.kind === "local_embedded",
      JSON.stringify(wsResult?.host?.kind ?? wsResult),
    );

    addCheck(
      checks,
      "no renderer page errors",
      launched.pageErrors.length === 0,
      launched.pageErrors.join(" | "),
    );
  } finally {
    await closeElectron(app);
    await sandbox.cleanup();
  }
  return checks;
}
