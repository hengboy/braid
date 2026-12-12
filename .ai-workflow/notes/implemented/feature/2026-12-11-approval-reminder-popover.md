# Agent Note: Approval reminder popover and Dock badge

Status: implemented

English | [中文](2026-12-11-approval-reminder-popover.zh.md)

## Problem

A pending approval was announced by a macOS banner, and that banner was posted by the native shell from the local host's runtime bus. Two gaps followed. The banner named the action but a click only revealed the main window, so the operator still had to find the waiting conversation, and a peer host's approvals were never announced at all even though the tray and the host switcher already counted them. The tray icon carried the aggregate count but only spoke when clicked, which is the wrong moment for a surface that exists to interrupt.

The reminder also had to arrive without taking the desktop hostage. An approval can wait for minutes, so a reminder that steals typing focus, covers another application's full-screen window or leaves an invisible rectangle swallowing clicks costs more than it saves. The earlier banner was cheap to show precisely because it never touched focus; a custom surface had to keep that property while adding a way into the session.

## Decision

- A second, borderless window renders the workbench's own `index.html?surface=approval-popover` bundle. That page mounts the reminder card alone: it builds no host pool, opens no socket, and reads its rows once through `approval_popover_state`, so the popover can never drift into a second client of the host.
- The window is destroyed and recreated for every show. `show()` resolves to tao's `makeKeyAndOrderFront`, which makes the window key and activates the app; a create with `visible(true)` and `focused(false)` only orders it front. Recreating also lets the window be born at its final position, and a generation-tagged label keeps a new window from colliding with one whose destroy is still queued.
- It is positioned under `TrayIcon::rect()` on that icon's display, clamped into the display work area, and falls back to the primary display's top-right corner when no icon rect resolves. It never joins all Spaces, so another application's full-screen window is never covered, and `always_on_top` keeps it above ordinary windows on its own Space.
- Rows come from the pool's cross-host pending approvals joined with host display names and the active host's threads, so the card names every waiting host, not just the local one. A thread outside the active host contributes no title or project and still names its host and action.
- The card is shown once per new batch, after a 1.5-second debounce, and an approval id already shown never pops again, so approvals arriving together share one card and resolving one never pops. The rows are bounded to 8 entries and labels to 80 Unicode scalars on the native edge.
- The window is created at its tallest size and shrunk to the card's measured height through `resize_approval_popover`, with the recorded anchor re-applied so the card keeps hanging from the menu bar. A taller window would leave a transparent strip above other applications that still swallows their clicks.
- The shell auto-dismisses the card after 12 seconds; `hold_approval_popover(true)` pauses that countdown while the pointer rests on it and `hold_approval_popover(false)` restarts it. Choosing a row runs `open_approval_entry`, which hides the card, reveals and focuses the main window and emits `braid://approval-open` with the host, thread and optional project; the workbench reuses its tray thread-entry path, so a cross-host or not-yet-hydrated target holds the same pending jump.
- Waiting approvals and structured questions no longer post OS banners, because the popover covers them for every host and one event must not alert twice. Authentication failures and terminal turn outcomes keep their banners.
- `update_tray_badge` writes the same pending-approval count onto the Dock tile as well as the tray title, and a zero or absent count clears both.

## Alternatives considered

- Keeping the OS banner as the only reminder and only adding a click-through to the session: declined because banners are local-host only and carry one approval each, so a peer's approvals and a burst of requests stay invisible, and macOS owns the banner's lifetime and appearance.
- Pre-creating the window hidden and calling `show()` on each arrival: declined because that path makes the window key and steals typing focus from the active application, which is the property the reminder must not have.
- Reusing one fixed window label instead of a generation-tagged one: declined because a destroy is queued to the event loop while the label registry is still populated, so the next create fails with an already-existing label.
- Auto-popping once per approval: declined because approvals often arrive in a burst, and repeated cards interrupt the desktop more than the work they report.
- Joining all Spaces so the card follows the operator into another application's full-screen space: declined because covering a full-screen window is exactly the interruption the popover must avoid.
- Reading approvals from SQLite and the peer registry inside the shell: declined because the workbench and the client pool already own that state, and a native reader would duplicate cross-host aggregation and miss live connection status.

## Consequences

- A waiting approval is announced across every host, in one card, without activating Braid or taking focus, and one click lands on the conversation that owns it.
- The tray badge and the Dock tile always show the same aggregate, so the Dock matches the menu bar while the window is hidden.
- An approval that arrives while the workbench is still hydrating a peer shows the host and action without the thread's title or project; the opening path still resolves it through the pending jump.
- The card is destroyed on dismissal, so the next arrival pays a webview start instead of reusing a warm window. That cost is bounded and hidden behind the debounce.
- A popover that cannot be created or positioned leaves the badge counts intact; the reminder is best effort, and the workbench's in-thread approval cards remain the authoritative surface.
