# Agent Note: Host-wide network proxy relay

Status: implemented

English | [中文](2026-12-22-network-proxy-relay.zh.md)

## Problem

Braid runs several independent network stacks: Rust HTTP clients for providers, updates, tools and browser preflight; a managed Chromium process that loads user pages; provider CLIs, the SDK bridge, quota and update commands, `gh`, hooks, terminals and Quick Actions; the desktop WebView; and the Tauri updater. A proxy setting that only configured one of those stacks would let other traffic bypass it, and a setting that only applied at startup would leave an unusable proxy in place or keep a corrected proxy out of reach. Loopback traffic between the workbench, the host and CDP must stay direct, and an unreachable or malformed configured proxy must fail rather than silently connect directly.

## Decision

One host-wide loopback HTTP relay is the single egress choke point. Every external connection from Braid's Rust clients, managed Chromium, desktop WebView and child processes points at that relay, while literal loopback hosts (`localhost`, `*.localhost`, `127.0.0.0/8`, `::1`) are handled directly. The relay resolves one upstream per connection: HTTP CONNECT with optional Basic auth, or SOCKS5 with optional RFC 1929 auth and remote name resolution. A configured upstream that cannot be reached or parsed produces a 502 result instead of a direct fallback; no configured proxy means direct mode.

The setting lives in `<data dir>/network-proxy.json` with two modes. Auto prefers the macOS static system proxy (HTTP, then HTTPS, then SOCKS) and falls back to `HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY`; PAC or auto-discovery only is reported as unsupported and fails closed. Manual accepts `http://`, `socks5://` and `socks5h://` URLs with optional userinfo. `GET/PATCH /api/network-proxy` reports the effective URL, source and error and updates the setting through the relay's shared state; a live change closes active non-loopback relay connections so new requests use the new upstream without restarting Braid, while the relay address stays stable for running children.

Every child process receives the relay URL in `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and their lowercase forms, with `NO_PROXY=localhost,127.0.0.1,::1`. Provider adapters carry the environment in their base overlay, OpenCode's HTTP client and managed server use it, maintenance and quota commands receive it, `gh` and hook/PTY children get it, and Chromium starts with `--proxy-server` pointing at the relay plus loopback bypass and flags that keep QUIC, non-proxied WebRTC UDP, DNS prefetch and background networking from opening a second path. The desktop WebView uses the same relay through Tauri's proxy URL, and the updater passes it explicitly; the workbench's loopback connection keeps working through the relay's direct loopback handling.

## Alternatives considered

- Configuring each HTTP client, Chromium and process launcher with the upstream directly: declined because Chromium has no reliable CLI proxy authentication, Node-based CLIs do not uniformly support SOCKS5 environment variables, and every future client would need to remember the rule.
- A system-wide or transparent network filter: declined because it changes the operator's environment outside Braid and needs elevated privileges, while the requirement is scoped to Braid's own network.
- Only using OS/environment proxy inheritance: declined because a Finder-launched desktop app has no shell proxy variables, many child tools ignore proxy variables, and explicit loopback-only exceptions could not be enforced.
- Falling back to direct on proxy failure or applying changes only after a Braid restart: declined because both violate the no-bypass requirement or leave a broken setting active until restart.

## Consequences

- One relative URL rewrite and auth implementation in `braid_core::proxy` covers HTTP and SOCKS5 upstreams and is proved by loopback relay tests with fake authenticated proxies, fail-closed cases and live upstream switching.
- Fresh connections follow the latest effective upstream after a save or auto-detection change; already-open page loads and in-flight requests on the old upstream are interrupted and retried by the client rather than continuing on the replaced path.
- The browser policy still controls whether a browser space may reach loopback or private addresses; proxy configuration changes transport only and does not widen the browser policy.
- External programs launched outside Braid's process boundary (the system default browser opened from `open_external_url`, external editors) follow the OS proxy policy; the standalone `braid` CLI targeting a remote host is likewise outside the embedded host's relay.
- The relay binds only an ephemeral loopback port and is owned by the host lifetime; tests and fixtures that never start a host keep direct behavior through their existing collaborators.
