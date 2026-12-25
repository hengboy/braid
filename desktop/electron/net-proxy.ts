import type { Session } from "electron";

/** Proxy bypass list for the host relay: loopback stays direct. */
export const PROXY_BYPASS_RULES = "<local>;localhost;127.0.0.1;[::1];::1";

export type ProxyConfig = {
  proxyRules: string;
  proxyBypassRules: string;
};

/** Validate the relay URL and build a Chromium proxy config. */
export function proxyConfigFor(proxyUrl: string): ProxyConfig {
  let parsed: URL;
  try {
    parsed = new URL(proxyUrl);
  } catch {
    throw new Error(`invalid relay proxy URL: ${proxyUrl}`);
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error(`unsupported relay proxy scheme: ${parsed.protocol}`);
  }
  return {
    proxyRules: proxyUrl,
    proxyBypassRules: PROXY_BYPASS_RULES,
  };
}

/** Chromium switches that close non-proxy network bypasses (QUIC/WebRTC/preconnect). */
export function bypassSwitches(): Array<[string, string | null]> {
  return [
    ["disable-quic", null],
    ["force-webrtc-ip-handling-policy", "disable_non_proxied_udp"],
    ["disable-features", "PreconnectToSearch,PreloadPages,Prerender2"],
  ];
}

export type CommandLineLike = {
  appendSwitch: (name: string, value?: string) => void;
};

export function applyBypassSwitches(commandLine: CommandLineLike): void {
  for (const [name, value] of bypassSwitches()) {
    if (value === null) {
      commandLine.appendSwitch(name);
    } else {
      commandLine.appendSwitch(name, value);
    }
  }
}

/** Route one session (workbench or updater partition) through the host relay. */
export async function configureSessionProxy(
  session: Session,
  proxyUrl: string,
): Promise<void> {
  const config = proxyConfigFor(proxyUrl);
  await session.setProxy(config);
  // Drop any connections opened before the proxy took effect.
  await session.closeAllConnections();
}
