---
name: verify-braid
description: "Drive the Braid workbench or Electron desktop app in an isolated sandbox to verify behavior and capture evidence. Use after UI, host, CLI, or integration changes, or when asked to reproduce a bug or run a behavior regression."
disable-model-invocation: true
---

# Verify Braid

Drive a real Braid build in an isolated sandbox: launch the host or Electron shell, exercise a feature as a user would, assert observable end state, and keep evidence that survives cleanup.

`node scripts/verify-braid/control-braid.mjs --help` lists the command surface and examples. `pnpm verify` remains the repository's mandatory deterministic gate; the fixed E2E suites under `scripts/e2e/` remain the authoritative regression harness.

## Pick a surface

- **Browser workbench (default):** `braid serve` in an isolated sandbox plus a managed Chromium page driven through Playwright. Use for `src/` UI, host HTTP/RPC projections, composer/timeline/review/browser and most feature work.
- **Electron desktop:** the real Electron shell and `braid-desktop-host` sidecar. Use for `app://braid`, `window.braidDesktop`, tray, native menus, updater, proxy and sidecar behavior. Pass `--surface desktop`.
- **Host or CLI:** use the existing Rust and browser E2E commands. `control-braid suite` forwards to the fixed runners; `control-braid api` reads same-origin host projections.

Every session starts in a throwaway sandbox with its own `HOME`, temporary Git projects, deterministic provider shims and its own logs. It never modifies the operator's real `~/.braid`, `~/.claude` or `~/.codex` data. `--live` is browser-only and should be used only when the feature file explicitly calls for real provider CLIs.

## Quick start

```bash
# 1. confirm the build and environment are fresh
node scripts/verify-braid/control-braid.mjs doctor

# 2. start an isolated session (pairs the page and keeps the supervisor alive)
node scripts/verify-braid/control-braid.mjs start --project e2e-repo

# 3. drive and observe the real UI
node scripts/verify-braid/control-braid.mjs snapshot
node scripts/verify-braid/control-braid.mjs click --role button --name "New Thread"
node scripts/verify-braid/control-braid.mjs send "hello"
node scripts/verify-braid/control-braid.mjs wait-text "hello from fake"
node scripts/verify-braid/control-braid.mjs assert "document.body.innerText.includes('hello from fake')"
node scripts/verify-braid/control-braid.mjs wait-settle
node scripts/verify-braid/control-braid.mjs screenshot

# 4. always clean up; evidence, video and the HTML report stay under
#    target/verify-braid/<run-id>/
node scripts/verify-braid/control-braid.mjs cleanup
```

The session pointer is `target/verify-braid/session.json` (permissions `0600`, ignored by Git). Every command appends to `<evidence-dir>/evidence.jsonl`; each action automatically captures a page screenshot under `<evidence-dir>/screenshots/` (`auto-NNN-<command>.png`, and `auto-NNN-FAIL-<command>.png` on failure), and an explicit `screenshot [name]` adds a named capture under the same directory. Host logs go under `<evidence-dir>/logs/`. Cleanup records the page as `video.webm` and embeds the video direct in the original Braid E2E HTML report at `index.html` (with `report.json` beside it). There is no separate video HTML page and no GIF output. Pass `--no-video` to `start` when recording is not wanted.

## Command surface

`--help` is canonical. Categories:

- **Session:** `doctor`, `start`, `status`, `cleanup`
- **Observe:** `open`, `reload`, `snapshot`, `screenshot`, `eval`, `api`, `console`, `network-log`
- **Interact:** `click`, `type`, `press`, `send`, `wait-settle`, `wait-thread-idle`, `wait-text`
- **App helpers:** `new-thread`, `select-project`, `register-project`, `open-settings`
- **Fixed regression:** `suite [--surface browser|desktop] -- <runner args>`

Examples:

```bash
# fixed browser suite in its own sandbox
node scripts/verify-braid/control-braid.mjs suite --suite S03 --headed

# fixed Electron suite
node scripts/verify-braid/control-braid.mjs suite --surface desktop --suite core

# close a project and dialog through the real accessibility tree
node scripts/verify-braid/control-braid.mjs snapshot
node scripts/verify-braid/control-braid.mjs click --role button --name "Settings"
node scripts/verify-braid/control-braid.mjs press "Escape"
```

## Proof bar

Do not submit "look, it opens" captures. A proof must exercise the production user path and show the observable result a skeptical reviewer would accept.

- Drive the running build through user-visible UI, registered keybindings, menus and normal backend plumbing. Use `eval` to inspect state after the user path ran, not to invoke internal handlers as the primary proof.
- Run `doctor` first. Evidence against a stale `dist/` or `braid` binary is invalid.
- Read the relevant file under [`references/features/`](references/features/README.md). Exercise every reachable entry point, mode, enabled gated variant, and the success / cancel / error / empty / persistence paths the change can affect.
- For broad regression sweeps, walk `references/features/README.md` top to bottom, then `multi-surface-journeys.md`.
- Show the trigger and the stable end state in the same run. Verify side effects, not just pixels: DOM/ARIA attributes, clipboard, network/RPC log, file contents, SQLite rows, or a reload / restart round trip.
- The run directory contains the original `braid-e2e-report.v1` HTML report (`index.html`), `report.json`, screenshots and `video.webm`; the report embeds the video in its overview. Link `index.html` in the final report.
- A session report passes only when it records at least one user-path interaction, at least one screenshot under `screenshots/`, and no failed action or assertion. `cleanup` exits non-zero and prints `Verification: FAILED` otherwise. Never claim "验证通过" without a fresh `index.html` report whose status is `passed` and at least one screenshot; if the driver was not run or no screenshot exists, the only valid conclusion is 未验证/失败 with the reason.
- Use `assert` (or `wait-text`) for the expected end state. `eval` alone is an observation, not a pass/fail assertion.
- Deterministic fake provider shims can prove UI and host state flow, but not real provider integration. Use `--live` or the live acceptance runners when provider behavior is under test; if that is unavailable, report it as unverified.
- Mocks count only behind the same production boundary an unavailable external dependency would use. They do not count when they skip the renderer, host RPC, persistence or the tool path under test.
- When a path is unreachable, name it, say whether account, OS, entitlement, provider or native driver blocks it, and cover the closest real path that remains.

## Driving conventions

- Prefer ARIA role/name, `data-testid` and visible text. Coordinates and nth-child selectors are fallbacks.
- Wait on observable end states with `wait-settle`, `wait-thread-idle` or `wait-text`, not fixed sleeps.
- Prefer `press` with the registered chord over coordinate clicks.
- Use feature toggles and project fixtures from the feature file; leave unrelated settings and feature flags untouched.
- In deterministic browser sessions the driver seeds `composerDefaults` to Codex `gpt-6-luna` so a plain `send` exercises the fake provider shim. Change the model picker deliberately when the provider cascade itself is under test; `--live` does not seed a provider.
- Destructive operations (PR merge, worktree clean, thread delete, plugin uninstall) need a disposable fixture and explicit confirmation; cancel out during read-only sweeps.
- Real OS file drops, native context menus, system-browser auth, tray interactions and update installation are manual unless the driver or an existing suite has first-class support.
- Console output captured during pairing can contain expected 401/WebSocket failures; check timestamps before treating them as regressions.
- Cleanup stops only the processes started by this session. Never kill processes by name. Evidence must remain on disk after cleanup.

## Feature map

The behavior inventory lives in [`references/features/`](references/features/README.md). Each feature file uses the same four H2s: `Sub-features`, `How to get to it (user POV)`, `Driving it with verify-braid`, `Gotchas`.

Workflow:

1. **Match** the change to one or more feature files.
2. **Doctor** the build and environment.
3. **Drive** every reachable entry point the file lists and the success / cancel / error / empty / persistence paths the change can affect.
4. **Prove** with concrete evidence saved in the run directory.
5. **Cleanup** the sandbox while preserving evidence.
6. **Report** actual results, evidence paths and any skipped path with its reason.
