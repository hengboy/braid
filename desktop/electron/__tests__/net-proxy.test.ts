import { describe, expect, it, vi } from "vitest";
import {
  applyBypassSwitches,
  bypassSwitches,
  PROXY_BYPASS_RULES,
  proxyConfigFor,
} from "../net-proxy";

describe("desktop network proxy", () => {
  it("builds relay proxy config with loopback bypass", () => {
    expect(proxyConfigFor("http://127.0.0.1:4567")).toEqual({
      proxyRules: "http://127.0.0.1:4567",
      proxyBypassRules: PROXY_BYPASS_RULES,
    });
    expect(PROXY_BYPASS_RULES).toContain("localhost");
    expect(PROXY_BYPASS_RULES).toContain("127.0.0.1");
    expect(PROXY_BYPASS_RULES).toContain("::1");
    expect(() => proxyConfigFor("socks5://127.0.0.1:1")).toThrow();
    expect(() => proxyConfigFor("not a url")).toThrow();
  });

  it("closes QUIC, WebRTC and preconnect bypasses", () => {
    const switches = new Map(bypassSwitches());
    expect(switches.has("disable-quic")).toBe(true);
    expect(switches.get("force-webrtc-ip-handling-policy")).toBe(
      "disable_non_proxied_udp",
    );
    expect(switches.get("disable-features")).toContain("PreconnectToSearch");
    expect(switches.get("disable-features")).toContain("PreloadPages");

    const appendSwitch = vi.fn();
    applyBypassSwitches({ appendSwitch });
    expect(appendSwitch).toHaveBeenCalledWith("disable-quic");
    expect(appendSwitch).toHaveBeenCalledWith(
      "force-webrtc-ip-handling-policy",
      "disable_non_proxied_udp",
    );
  });
});
