# Agent Note: Window drag regions, composer host control, fresh-draft defaults and agent brand marks

Status: implemented

English | [中文](2026-12-08-window-drag-composer-host-defaults-and-logos.zh.md)

## Problem

The macOS window could not be dragged from the workbench top bars, because the overlay title bar removed the native chrome while no region declared itself draggable. The sidebar header also mixed navigation with host administration: its host capsule opened a switcher panel that vanished while a thread detail was open, and the same bar could not be both a drag surface and a reliable set of buttons.

Fresh state was equally inconsistent. Startup restored whichever conversation was newest, so a session began inside old work instead of a prompt, and a first message typed into the home draft could not create its own thread. The composer also forgot the provider, model, reasoning effort and permission mode the operator picked last, and the agent brand marks either fell back to a monochrome glyph or failed to identify a provider whose sign-in had lapsed.

## Decision

- The desktop capability set grants `core:window:allow-start-dragging`, and the macOS sidebar header, the workspace draft and detail top bars and the collapsed-sidebar strip carry `data-tauri-drag-region="deep"`. Interactive controls never carry the attribute, a browser tab and a non-macOS desktop keep the native window chrome, and no region is marked wherever the macOS overlay title bar is absent.
- `HostHeader` keeps only the Braid home, Back, Forward and Collapse actions. The host trigger and the `HostSwitcher` panel moved to the composer's Host control: a `Switch host: <display name>` button with `aria-haspopup="dialog"`, a readiness dot and the aggregated pending-approval badge, which mounts the panel upward above the composer and closes it on Escape, an outside pointer press, a host selection, opening Approvals or hiding the context bar. Browser mode renders a static host name with the readiness dot and never mounts the switcher, while a standalone `<Composer hosts onSelectHost>` keeps the legacy listbox.
- Startup, the Braid home action and a host switch without an explicit thread jump land on the `No Project` draft with no auto-selected historical thread; an explicit thread row still opens that thread, including a thread in the hidden space. Submitting the draft's first message ensures the hidden space, creates the thread with the draft's provider, model, effort and permission mode and submits the text, and a failure keeps the draft text and reports a dismissible error.
- `New Thread` is gone from the sidebar top, the initial page and the collapsed rail; the project-row `New thread in <project>` action, the command palette `New thread` entry and the Branch menu options keep that path available. This is a partial supersession of [Project-grouped sidebar and fixed Archived footer](2026-12-04-project-grouped-sidebar.md), which introduced the project-row entry point it keeps.
- The context bar shows in the draft and in a thread with no turns, and hides once a thread has a recorded turn, a hot snapshot, a queued turn, a running state, an approval or an activity. Switching Project from a zero-turn empty thread targets a new draft without mutating that thread's project.
- `braid.preferences` persists a validated `composerDefaults` group, and a fresh draft resolves it through `src/features/thread/composerDefaults.ts`: the stored provider survives only while the host still lists it, the stored model survives against an empty, placeholder or non-authoritative catalog and otherwise only while that provider offers it, the stored effort survives while the resolved model is the stored one and either the catalog is non-authoritative or the model accepts the raw value, and the permission mode is clamped to the provider's declared modes. A fresh draft adopts a later resolved posture while the operator has not changed provider, model, effort or permission in it, and a remembered non-empty effort stays visible while the catalog is degraded (see [composer default posture](../bug-fix/2026-12-14-composer-default-posture.md)). An explicit pick and every submission update the stored group, while reopening a historical thread never overwrites it.
- `AgentLogo` draws Codex's cloud-with-`>_` path through a per-instance `useId` gradient from `#B1A7FF` at 0%, `#7A9DFF` at 50% and `#5B6BFF` at 100%, draws Claude's starburst in `#D97757`, masks Antigravity's official arch silhouette and lights it with six per-instance `useId` blurred colour blobs, and keeps OpenCode and the generic mark on `currentColor`. Agents rows mark `unauthenticated` and `error` providers with `data-agent-health="error"`, so a lapsed sign-in no longer looks selectable.

## Alternatives considered

- Calling `startDragging()` manually on a pointer press instead of declaring deep drag regions: declined because `@tauri-apps/*` stays confined to `src/platform/tauri-adapter.ts`, and Tauri's own deep regions already preserve interactive-control exclusion and double-click maximize without reimplementing them.
- Storing composer defaults in host SQLite instead of `braid.preferences`: declined because they are device-local UI preferences like `favoriteModels`, and keeping them in the preference record avoids a schema and wire change so the protocol stays additive.
- Keeping the sidebar `HostSwitcher` mounted while also triggering it from the composer: declined because the panel has to anchor directly above the composer Host trigger, and the outside-press and Escape dismissal belongs to that wrapper.

## Consequences

- Window dragging works without widening the native surface: the capability is one allowlisted permission, and a top-bar button still receives its click because no interactive control joins the drag region.
- Host management has one path: the switcher and its Approvals entry reach the operator from the composer wherever a draft or fresh thread is shown, and returning home costs one click from an in-progress thread.
- A session starts at a prompt: the landings no longer resurrect the newest conversation, and an explicit row is the only way to reopen history, including hidden-space history.
- Draft submission is the only writer of a new hidden-space thread: the thread row is created first, a failed submit keeps the draft text and reports the dismissible error while the created row remains, and a successful submit transitions into that thread's detail.
- Fresh-draft defaults are a bounded restoration, not a promise: a provider or model that disappears falls back through the documented ladder, and a permission mode the provider no longer declares degrades to supervised.
- Brand marks stay local and distinguishable: every instance owns its gradient id, no mark depends on a remote asset, and the danger dot keeps a failed sign-in visible in the picker.
- One equality baseline covers the frontend change: 489 root Vitest tests and 114 client-runtime tests pass with the new behavior.
