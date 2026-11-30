# Agent Note: Tray-resident status menu and close-to-hide lifecycle

Status: implemented

English | [中文](2026-11-30-status-bar-menu.zh.md)

## Problem

The desktop shell exited when the operator closed its window, so a running turn or a terminal session could only survive by leaving the window open. The tray carried a pending-approval badge and nothing else, so the host, its approvals and its recent work were unreachable while the window was closed. An operator who stepped away had to choose between an idle window in front and shutting down work in progress, and reaching a thread that needed attention meant reopening the window and navigating from the project list.

Those gaps also had to close without moving business state into the native shell. Provider turns, approvals, peer connection state and thread ordering live in the workbench and the client pool; a native menu that read SQLite and the peer registry directly would duplicate that state, could not see live peer status, and would still need the same cross-host aggregation.

## Decision

Closing the main window hides it. The window is not destroyed, so the embedded host, running turns and terminals keep working; Open Braid in the status menu, the Dock icon and an app reopen show, unminimize and focus the same window, and a forwarded status-menu action — approvals, hosts, recent threads, settings or add host — reveals it the same way before the workbench applies it. Quit becomes the only deliberate process exit and reuses the busy confirmation and shutdown path: an active turn or a running terminal asks once, a cancel re-prompts, and a confirmed quit stops the terminal manager and runtime before the process exits. The `ExitRequested` guard remains for programmatic exits and Cmd+Q.

The menu-bar item now carries a status menu: a host header, Open Braid, Approvals with the cross-host total and a row per host plus Open Inbox, Hosts with the active check mark, disabled failed peers and Add Remote Host…, at most eight recent threads, Settings…, About Braid and Quit Braid. About is a native dialog naming the application version, protocol version and host identity; the shell handles Open, About and Quit itself, so those entries work while the webview is hidden or unresponsive.

Dynamic entries come from a bounded, credential-free model the workbench publishes: at most 12 hosts, at most 8 recent threads, labels clamped to 60 Unicode scalar values, and only a changed signature reaches the native menu. The shell clamps the same bounds at its edge, deduplicates rebuilds by the serialized model, and parses menu ids into a closed action set, ignoring unknown ids. Credentials and authorization stay in the native host; the webview receives labels, ids and counts only and sends a selection back through the tray IPC group (`update_tray_badge`, `update_tray_menu`) or the `braid://tray-action` event.

Recent work crosses every project of the active host through an additive route, `GET /api/recent-threads?limit=<n>` on the protected router. It defaults to 8, clamps a supplied limit to `1..=20`, rejects a non-integer, and answers the existing `ThreadsResponse` rather than a new wire type, so no protocol version step is needed. A peer without the route answers 404, and the menu shows an empty recent-thread section without an error banner.

The lifecycle, menu role and IPC content recorded here extend [Braid v2 core architecture](../architecture/2026-11-25-braid-v2-core-architecture.md) and [Multi-host federation, adapter ecosystem and standalone binary](../architecture/2026-11-28-multi-host-federation-adapters-and-single-binary.md).

## Alternatives considered

- Keep close-to-quit and expose the status menu only while a window exists: declined because it removes the resident entry this feature exists to provide.
- Hide the Dock icon and become a menu-bar-only application: declined because it changes activation, Cmd+Tab and existing desktop habits.
- Build a native-only menu that reads host storage and the peer registry directly: declined because it duplicates thread, approval and peer state, cannot see live peer connection status, and still needs the same aggregation.
- Show only the active project's threads in the menu: declined because a global status menu should reach recent work across projects, and the bounded route keeps that scope without a new wire type.
- Add a new protocol type for the recent-thread answer: declined because `ThreadsResponse` already carries the exact shape and the route is additive.
- Let the shell hold approval or host state instead of a published model: declined because it would move business logic into the shell and widen the native surface beyond presentation.

## Consequences

- Closing the window no longer stops work: a turn keeps streaming and terminals stay listed while the host serves, at the cost of keeping webview memory and the embedded host alive until Quit.
- Quit is the one deliberate exit, and a busy quit still asks once; a programmatic exit keeps the existing shutdown path.
- Dynamic sections depend on a live webview, so a hung webview can leave approvals, hosts or recent threads stale, while Open, About and Quit keep working natively.
- The bounds are enforced twice: the workbench publishes at most 12 hosts, 8 threads and 60-character labels, and the shell clamps and revalidates the same ids, so a stale or hostile model cannot grow the menu or reach an unknown action.
- No credential or endpoint enters the published model, so the menu never becomes a token path.
- An older peer degrades to an empty recent-thread section instead of an error, and browser mode publishes nothing.
- The four IPC groups keep their shape; the tray group now carries both the badge and the menu model.
