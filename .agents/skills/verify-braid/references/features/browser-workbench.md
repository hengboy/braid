# Built-in browser workbench

The in-app browser surface: project-isolated Spaces, real managed Chromium navigation and screencast, multi-tab controls, human takeover with fencing, URL policy/redaction, MCP tools, browser subagents and output links.

## Sub-features

- browser-tab-entry-spaces: BrowserTab entry points and project-isolated Spaces.
- navigation-screencast-tabs: real navigation, screencast pixels and multi-tab controls.
- human-takeover: take over and resume control with fencing-token race protection.
- url-policy-redaction: permissive URL navigation, redacted audit/network drawers and Escape layering.
- mcp-surface: MCP Streamable HTTP and stdio browser tool surface.
- browser-subagent: isolated subagent delegation, backend isolation and dynamic Agent tab takeover/resume.
- output-links: session output links open in the single built-in browser tab.
- test-attach: the E2E runner attaches Playwright to the host-managed Chromium over loopback CDP.

## How to get to it (user POV)

Open the Browser tab from the right session context shortcuts or New Thread/ app pane controls. The browser toolbar has Back/Forward/Reload, address bar, site isolation popover, Downloads, annotation, Screenshot, Open external and overflow actions. Agent-controlled pages show the compact Take over/Agent control.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo` and the managed browser usable. Keep fixtures on loopback; never hit external sites.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S14`.
- Ad-hoc observation:
  - `control-braid start --project e2e-repo`
  - open Browser from the session context, `control-braid snapshot`, `control-braid screenshot`
  - inspect via `control-braid eval` after navigating to a local fixture.
- `S14` starts in-process loopback HTTP fixtures, allows only their ports through the Space policy and owns navigation, takeover, MCP and subagent assertions.

## Gotchas

- Keep browser pages local: suite `S14` explicitly allows its fixture port through the project Space policy. External network pages make verification non-deterministic.
- Human handoff and takeover are state machines with fencing tokens; clicking the wrong toolbar control can pause the agent or complete a handoff unexpectedly.
- External auth popups are system-browser/manual; native context menus and OS file drops stay manual.
- The browser panel can remain mounted hidden across conversation/tool-page switches; a screenshot of the main panel may omit a backgrounded Browser tab.
- Audit/network drawers are redacted by design; missing URLs/tokens may be intentional.
