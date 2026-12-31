# Braid feature map

Behavior-level inventory of Braid. Agents use this map to decide what to drive and what evidence counts. Humans can use it as a regression checklist. The repository's deterministic gate (`pnpm verify`) and fixed suite runner (`node scripts/e2e/runner.js`) remain authoritative; this map tells you which behavior area a change touches and how to prove it through the real app.

The driver is `node scripts/verify-braid/control-braid.mjs`. Its instructions live in [`SKILL.md`](../../SKILL.md). Each feature file answers the same four H2s: `Sub-features`, `How to get to it (user POV)`, `Driving it with verify-braid`, `Gotchas`.

## Baseline preconditions

- Build artifacts are fresh. Run `node scripts/verify-braid/control-braid.mjs doctor`; clear any `FAIL freshness` before driving. `start --build` rebuilds first if you need it.
- Start a fresh isolated session with `control-braid start` (default browser surface) or `control-braid start --surface desktop`. The sandbox owns its own `HOME`, temporary Git projects (`e2e-repo`, `e2e-plain`), deterministic provider shims and logs.
- The driver pairs the browser page during `start`; `--first-run` skips the seeded onboarding completion. The first-run agent setup guide is local-embedded-only: use the desktop surface with `--first-run`, or suite `S15` for the browser flow.
- From an isolated session, `control-braid` commands talk to the same supervisor over localhost. They do not create a new sandbox per command.
- Register the fixture project when a recipe needs it: `control-braid register-project e2e-repo` (or pass `--project e2e-repo` to `start`).
- Fixed suites default to deterministic fake providers. `--live` (browser surface only) uses real provider CLIs. Electron sessions are deterministic-only. On the browser surface the driver seeds the browser composer defaults to Codex `gpt-6-luna` in deterministic mode, so a plain `send` uses the fake provider; `--live` does not seed a provider.
- Keep developer tooling off and leave unrelated settings, feature flags and catalog state untouched.

## Proof and skip reporting

For a fix or feature, the relevant feature file defines the coverage set. When a change spans sessions, shortcuts, browser tabs or hosts, also read [`multi-surface-journeys.md`](multi-surface-journeys.md).

- Exercise every reachable entry point, mode, enabled gated variant, and the success, cancel, error, empty and persistence paths the change can affect.
- Record the action and the final observable state. Every `control-braid` action appends a line to `<evidence-dir>/evidence.jsonl` and automatically captures a screenshot under `<evidence-dir>/screenshots/` (`auto-NNN-<command>.png`; failures get `auto-NNN-FAIL-<command>.png`). An explicit `screenshot [name]` writes a named capture under `screenshots/` (a supplied filename is normalized there). Cleanup finalizes `video.webm` and embeds it in the original `braid-e2e-report.v1` viewer at `<evidence-dir>/index.html` with `report.json`; no separate video HTML file or GIF is produced.
- A session report passes only with at least one user-path interaction, at least one valid screenshot, and no failed action or assertion (`assert`/`wait-text` fail the step). An empty or screenshot-less session is reported `failed`, and `cleanup` exits non-zero; never conclude "验证通过" from an unrun session or without the fresh `index.html` and screenshots.
- Use `eval` and `api` to inspect state after the user path ran, not to invoke internal handlers as the primary proof.
- Deterministic fake providers are appropriate for UI, host state transitions and persistence, but they do not prove real provider integration. Use `--live` or `scripts/verify-agent-browser-live.mjs` for provider behavior and report it separately.
- Mocks count only behind the same production boundary an unavailable external dependency would use. They do not count when they skip the renderer, host RPC, persistence or the tool path under test.
- When a path is unreachable, name it and state whether account, OS, entitlement, provider or native driver blocks it. Cover the closest real path that remains.
- Cleanup stops only processes this session started and preserves evidence. Report skipped paths with their reason; "should work" is not a result.

## Full sweep

Run the deterministic browser suites in registry order, then the cross-surface journeys, then the Electron suites. Run live provider acceptance only when provider integration is in scope.

1. `control-braid suite --suite S01,S02,S03,S04,S05,S06,S07,S08`
2. `control-braid suite --suite S09,S10,S11,S12,S13,S14,S15,S16`
3. Walk [`multi-surface-journeys.md`](multi-surface-journeys.md)
4. `control-braid suite --surface desktop --suite core,proxy,native,upgrade`
5. Optional provider live checks: `--live` recipes in feature files or `pnpm test:e2e:live`

## Account & host

- [onboarding-auth](onboarding-auth.md): Embedded SPA bootstrap, pairing, HttpOnly session cookie, unauthenticated projections, deep links, logout and re-pairing. (`S01`)
- [projects-workspaces](projects-workspaces.md): Add/register projects through the remote directory browser or manual path, project filter and actions, auto worktree. (`S02`)

## Sessions & replies

- [composer](composer.md): Agent/model/effort cascade, draft branch picker and isolated worktree, composer input primitives, slash skills, attachments, Local Permissions, prompt recall. (`S03`)
- [timeline-streaming](timeline-streaming.md): Semantic GFM, code blocks, streaming follow/pause/stop, copy and save-as-Markdown. (`S04`)
- [queue-steering](queue-steering.md): Queued follow-ups while a turn runs, edit/reorder/promote/hold/resume/cancel, reload persistence. (`S05`)
- [approvals-errors](approvals-errors.md): Tool approvals, structured questions, permission requests, MCP elicitation, failed-turn surfaces. (`S06`)
- [session-context-subagents](session-context-subagents.md): Work log, reasoning rows, changed files, session context panel, child runs, background tasks, worktree setup. (`S07`)

## Changes & Git

- [review-files](review-files.md): Live diff watcher, edit-files rail, Files panel and dynamic tabs, HTML/SVG previews. (`S08`)
- [git-checkpoints-worktrees](git-checkpoints-worktrees.md): Checkpoint restore/undo, oversize file guards, dirty worktree clean confirmation, forks and capability hints. (`S09`)

## Thread management

- [thread-lifecycle-search](thread-lifecycle-search.md): Rename, copy details, delete, pin/archive with undo, archived pagination, thread search, history navigation, sidebar toggle. (`S10`)

## Tools, settings & browser

- [palette-settings](palette-settings.md): Command palette, appearance and shortcut recorder, provider settings/devices/diagnostics, language switching. (`S11`)
- [tools-usage-forge](tools-usage-forge.md): Usage periods and metrics, forge rows/search/sort/filter/refresh, unavailable state, forge links, plan quotas. (`S12`)
- [browser-workbench](browser-workbench.md): Browser tabs and Spaces, real navigation/screencast, takeover and fencing, URL policy, MCP surface, browser subagent, output links. (`S14`)

## Hosts & desktop

- [hosts-mobile](hosts-mobile.md): Mobile 390x844 shell, federated host switcher and isolation, cross-host approvals, peer outage recovery, Reveal in Finder. (`S13`)
- [desktop-shell](desktop-shell.md): Electron launch on `app://braid`, sidecar, proxy relay, tray and native IPC, updater state. (Electron `core`, `proxy`, `native`, `upgrade`)

## Agent & extensibility

- [agent-setup](agent-setup.md): First-run provider readiness, Claude Code/Codex history scan and import, completion persistence, Settings re-entry, empty history. (`S15`)
- [plugins](plugins.md): Market, installed list, detail view, install/update/uninstall, access-growth confirmation, by-content view, Agent Team plugin toggle. (`S16` partial)
- [agent-team](agent-team.md): Orchestrator settings, Composer mentions and Task Packet drawer, worker collaboration, artifacts, worker detail, usage split. (`S16`)

## Multi-surface journeys

- [multi-surface-journeys](multi-surface-journeys.md): Multi-thread isolation, queue + streaming + thread switch, review + checkpoint + undo, browser annotation to composer to timeline, settings persistence, multi-host and Agent Team journeys.

## Entry contract

Every feature file uses the same four H2s in order:

1. `Sub-features`
2. `How to get to it (user POV)`
3. `Driving it with verify-braid`
4. `Gotchas`

Keep entries behavior-level and short enough to run without reading source. Link the suite source for exact selectors when the prose would otherwise duplicate the test. Split a file when a section starts needing its own preconditions. When a UI change lands, update its feature file in the same change or during a maintain-verification pass.
