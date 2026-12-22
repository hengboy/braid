# Project memory

Braid is a local orchestration tool for cross-harness collaboration. One Rust host drives installed coding-agent harnesses, carries work across them with portable handoffs, persists everything in a single SQLite database, federates peer hosts and serves a React workbench over a loopback HTTP and WebSocket surface; the headless binary can carry that workbench inside itself.


Read this file first: it is the map. Layer ownership, boundaries, commands, conventions and the one check that enforces each recurring rule live here. Detail behind the map lives in on-demand documents and is not repeated.

| Detail | Read when |
| --- | --- |
| `docs/runtime-invariants.md` | changing turn execution, persistence, providers, subagents, session hooks or the wire projection |
| `docs/host-entry-points.md` | changing `braid serve`, the Tauri shell, desktop IPC, logging, the tray or quit handling |
| `docs/workbench-contracts.md` | changing the composer, timeline, sidebar, command palette, review panel, hosts or settings |
| `checks/README.md` | adding, editing or debugging a verification check |
| `.ai-workflow/notes/implemented/` | needing the rationale or the rejected alternatives behind a decision |

## Architecture

| Layer | Path | Owns |
| --- | --- | --- |
| L1 wire schema | `crates/braid-protocol` | `braid.v1` domain, RPC, HTTP, host and error types; provider-neutral tool categories, parent-stream subagent projections and session-boundary payloads; TypeScript export source |
| L2 host core | `crates/braid-core` | SQLite schema and pools, host identity, credentials, peer-host registry, blob store, read-only directory browsing, redacted diagnostics, host configuration, provider-neutral tool classification, the parent-stream subagent projection, turn runtime, guarded thread fork, the hidden fixed-id No Project scratch space |
| L3 adapters | `crates/braid-adapters` | Codex `app-server`, Claude Code `stream-json`, OpenCode v2 HTTP/SSE and generic ACP v1 drivers, optional `claude_sdk` bridge, staged watchdog and subprocess lifecycle, provider registry, provider-declared permission modes, native subagent event projection with explicit capability bits, compiled provider maintenance service, digest-verified tool installer |
| L3b git workspace | `crates/braid-git` | thread-id-identified isolated worktrees, temporary-index checkpoints and index-clean restores, working-tree diff, local branch listing with last-use recency, read-only pull-request stack discovery, bounded per-project pull-request and issue reads and workspace file watching |
| L3c terminal | `crates/braid-pty` | bounded interactive and Quick Action terminal sessions, frame coalescing, post-exit replay and Unix process-group cleanup |
| L3d browser | `crates/braid-browser` | isolated browser spaces and sessions, managed Chromium engine over CDP, structured snapshots and refs, fencing-token leases, three-layer policy, upload/download sandbox, sensitive-page masking, action audit and the shared browser service facade |
| L4 server | `crates/braid-server` | shared host assembly (`assembly.rs`) used by both entry points, `axum` router, `/ws/rpc`, `/ws/pty/{session_id}`, the `/api` read and write surface (diff, workspace files, search, threads, usage, pull requests and issues, hosts, projects, diagnostics, static hosting), strict Origin/CORS and dual WebSocket authentication, cookie CSRF and pairing enforcement |
| L5 entry | `crates/braid-cli` | headless `serve`, `pair`, `auth` and `tools` commands, compiled-in web client, daily rotating redacted logs |
| L5b desktop shell | `src-tauri` | Tauri 2 window with a macOS overlay title bar, embedded host process, native IPC, OS keyring credentials, peer-host administration, aggregated pending-approval count on the tray badge and Dock tile, tray status menu and approval popover, native desktop notifications with persisted banner, sound and quiet-while-focused preferences, confirm-once active-turn and live-terminal quit guard with Cmd+Q confirmation, signed updater and process-relaunch plugins, daily rotating redacted logs, login-shell `PATH` resolution, strict production content policy, allowlisted shell-free editor launch and file-manager reveal |
| S1 optional sidecar | `sidecars/sdk-bridge` | Bun/TypeScript bridge over the Claude Agent SDK; built and installed only when the operator enables `claude_sdk` |
| F1 bindings | `packages/protocol-ts` | generated TypeScript declarations |
| F2 client runtime | `packages/client-runtime` | per-host state store with live thread, workspace, attachment, checkpoint and subagent projections, multi-host connection pool retaining disabled and credential-failed peers and tracking cross-host blockers, JSON-RPC, HTTP and PTY clients whose prototype methods are bound at construction so a stored reference stays callable, query keys |
| F3 platform | `src/platform` | environment boundary: same-origin web adapter, Tauri adapter, endpoint and window contracts |
| F4 workbench | `src/` | React app and feature views: composer, timeline, subagent pane, sidebar, review panel, command palette, hosts and settings, tool pages, tray menu and approval reminder models, and on-demand Shiki diff highlighting; contracts in `docs/workbench-contracts.md` |
## Dependency boundaries

`bash scripts/verify-arch-boundaries.sh --strict-final` is the authority. It holds that `braid-protocol` declares no `braid-*` dependency and every other crate depends only on lower layers; that `braid-core` reaches Git, terminal and pull-request code only through the port traits in `crates/braid-core/src/ports.rs`; that `crates/*` never pulls Tauri; that `packages/client-runtime` stays React- and Tauri-free and never persists a host token in browser storage; that `@tauri-apps/*` is imported only by `src/platform/tauri-adapter.ts`; that feature imports cross only through `../<feature>` or `../<feature>/index`; and that no `ai`, `@ai-sdk/*` or `@vercel/ai` dependency exists. It also holds the runtime split: no headless host needs Node, Bun or `dist/` at runtime, because `braid-cli/build.rs` compiles the workbench into the binary and only the optional `sidecars/sdk-bridge` child runs on a JavaScript runtime.

## Protocol discipline

- `crates/braid-protocol` is the only authority for the wire schema. Never hand-write the generated TypeScript under `packages/protocol-ts`; regenerate it with `cargo run -p braid-protocol --bin export-ts`. `bash scripts/verify-protocol-ts.sh` fails on any drift.
- Wire changes stay additive: network structs tolerate missing and unknown fields, and an unknown enum string deserializes to `Unknown` rather than failing. Renaming or removing a field needs a protocol version step; `PROTOCOL_VERSION`, `MIN_COMPATIBLE_PROTOCOL` and `WS_SUBPROTOCOL` in `crates/braid-protocol` are the authority. The type inventory is the crate itself, not a list here.
- `/ws/rpc` authenticates with a device token in the RFC 6455 subprotocol `auth.<token>` beside `braid.v1`, or with the same-origin `HttpOnly; SameSite=Strict` `braid_session` cookie, and echoes only `braid.v1`. Every upgrade needs an accepted `Origin`. `/api` accepts the same credentials as an `Authorization: Bearer` token or that cookie, and a cookie-authenticated `POST`, `PUT`, `PATCH` or `DELETE` additionally needs an accepted `Origin` or `Sec-Fetch-Site: same-origin`. Both surfaces share one strict `scheme://authority` origin policy; `crates/braid-server` and its auth tests are the authority for the exact refusals and their status codes.

## Runtime invariants

- A single serial actor owns every persisted state change: one bounded command channel, one SQLite transaction per command covering receipt, events and projections, and publication only after that commit.
- `ActiveRunSupervisor` is at-most-once: startup reconciliation turns unfinished turns into `interrupted`, cancels pending approvals, holds the thread queue and preserves queued turns before the listener binds, and a released worker slot lets the actor drain an idle unheld queue (with startup normalization for legacy rows); thread snapshots keep the full approval history, resolved and cancelled included. The host then resumes the newest interrupted turn of every unarchived thread whose workspace is still active: a turn that had started is dispatched once more with a host-restart continuation prompt on its persisted provider session, while a turn the provider never started is replayed with its original message; older superseded turns, rolled-back turns, archived threads and inactive workspaces stay interrupted for the operator to decide.
- A worktree directory that disappears during a turn is terminal: the turn is persisted `workspace_removed`, the workspace `cleaned`, queued and staged turns cancelled and the thread `idle` with an unheld queue, and host startup runs the same reconciliation before interrupted turns resume. The exception is OpenCode's `execution_shutdown` interruption caused by removing the session location: the turn completes with its tool evidence even without answer text, and a completed turn whose worktree was removed returns its threads to the project's main workspace. Startup leaves a workspace untouched when its checkout leaf is missing because the parent directory is unavailable, while a missing leaf under an existing parent still cleans. A cleaned workspace is not a dead end: the next message, or an explicit `workspace_reopen`, restores the recorded checkout on its branch, while only committed content returns and an uncommitted loss stays visible.
- A provider completion that streamed no answer text is a failure, not a finished turn: it is persisted `failed` with `error_code = "empty_response"` and its reasoning and tool evidence, and every terminal turn transition is at-most-once in the database, so an upstream stop that returns nothing can never read as a silent Done. Each `ToolCall` timeline item carries the same terminal `finished_at` as the tool progress it describes.
- `EventBus` subscriptions are thread-scoped; a receiver that falls behind gets `ThreadResyncRequired`, and the host-wide summary stream travels on its own broadcast channel, so streaming deltas can never evict a summary frame.
- Provider subprocesses run under the four-stage watchdog (`WaitingApproval` never times out), and SQLite runs in WAL with one writer and four readers over the versioned migrations.
- Braid runs no host-side filesystem or process sandbox and keeps no project-root allowlist: filesystem and process isolation is delegated to each provider agent's own native permissions and sandbox mechanisms, while ordinary worktree isolation (`thread_isolate`, `workspace_*` and Git worktree cleanup) remains separate and unchanged.
- The turn buffer caps, permission-mode mapping, provider catalog rules, subagent projection, session hooks, tool classification and the hidden No Project space are detailed in `docs/runtime-invariants.md`.

## Host entry points

`crates/braid-cli` and `src-tauri` both assemble host state through `braid_server::assembly`, so neither reimplements persistence, scheduling or the wire protocol; the desktop shell adds the OS keyring, native IPC, tray, quit guard and its own content policy, and both write redacted rotating logs under `~/.braid/logs/`. Detail: `docs/host-entry-points.md`.

## Workbench

`src/` is the React workbench over `packages/client-runtime`; `src/features/review`, `src/features/hosts` and `src/features/command-palette` are consumed through their `index.ts` barrels. Composer, timeline, subagent pane, review panel, sidebar, command palette, hosts and settings contracts are asserted under `src/__tests__/` and recorded in `docs/workbench-contracts.md`. Session `http(s)` links, tool-page Pull requests/Issue links, and HTML/SVG previews open in the single right-hand browser tab through a reusable human session bound to the current thread (never a subagent/agent session), with page-title sync and an in-panel retry/system-browser failure card. An agent-opened built-in browser session (MCP `browser_session_open` or Browser Subagent) auto-opens and focuses the current thread's or same-project Browser dynamic tab once, while human/REST/UI opens, links/previews, background threads and later `browser_session_updated` frames never auto-open. Authenticated `POST /api/previews` validates html/htm/xhtml/svg/xml entries through the workspace-file confinement rules, trusts a dedicated token-scoped loopback preview origin in the project Space, and returns its capability URL; `FileViewerPane` offers `Preview in Browser`, Cmd/Ctrl-clicked web files route there instead of the OS default browser, and tool pages leave their host page when a link opens the browser. Normal agent turns disable native provider web tools where supported and direct web access to the injected `braid-browser` MCP tools and browser subagent. The left sidebar has no browser entry: Files and Browser open from the session context panel's shortcuts, while the single Changes row is the only Review entry and opens the Review tab; an existing thread's top bar keeps only the thread actions `⋯` menu, while drafts keep their `Files` button and the right-workbench `+` menu. The panel can customize its visible sections (the merged `reviewChanges` item replaces the old separate `review` and `changes` items, migrating only when both legacy entries were hidden) and persists the hidden set under `braid.preferences.contextPanel`, and page tabs default to the current thread with a project-wide switch. The browser toolbar keeps navigation, address, control state and one takeover/return CTA primary while native window, delegate, downloads, audit, system-browser open, find-in-page and zoom presets live in the overflow; real back/forward availability, find match counts and zoom come from host endpoints, and browser approval/waiting notices are thread-scoped cards that focus the exact session. First-run agent setup (`src/features/agent-setup`) is a device-local, `local_embedded`-only guide keyed by `braid.preferences.agentSetup.completedAt`: it shows live provider health with copyable install/sign-in commands and Re-check through `provider_refresh` (no in-app install/login), persists the chosen default provider and first model to `composerDefaults`, and offers optional Claude Code (`~/.claude/projects`) / Codex (`~/.codex/sessions`) history import via `agent_sessions_scan` and `agent_sessions_import`; scan/import run off the serial runtime loop against the injected host home, are bounded, reuse or create projects with main workspaces transactionally, dedupe sessions by `(project, provider, provider_session_id)`, and reopen from Settings → Providers (remote hosts show disabled status; no About entry). In desktop multi-host mode when the manager exposes per-host clients, the left sidebar groups conversations by host (host → Pinned → projects → per-host collapsible Archived) with host headers carrying status and active count but no per-host new-thread button; selecting a thread under another host switches the active host and opens it, host/project filtering and search span connected hosts, top New Thread still opens the active host's project picker, and an offline pooled host opens cached conversations read-only without a composer; single-host and browser runtimes keep the legacy single-host sidebar.

## Commands

| Purpose | Command |
| --- | --- |
| Rust build check | `cargo check` |
| Full Rust tests | `cargo test --locked` |
| Fast Rust tests | `bash scripts/rust-fast-test.sh` (`cargo-nextest` in parallel with a separate no-dev-debug-info target dir; accepts the same `-p`/`-E` filters) |
| Single crate tests | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` (same pattern for `braid-protocol`, `braid-adapters`, `braid-git`, `braid-pty`, `braid-server`, `braid-cli`) |
| Workspace and checkpoint tests | `cargo test -p braid-git --test worktree_and_checkpoint_tests --test diff_and_watcher_tests --test pr_sync_tests` |
| Terminal session tests | `cargo test -p braid-pty --test pty_session_and_backpressure_tests` |
| Federation and handoff tests | `cargo test -p braid-core --test host_registry_and_handoff_tests` |
| Desktop shell tests | `cargo test --manifest-path src-tauri/Cargo.toml` |
| Protocol drift | `bash scripts/verify-protocol-ts.sh` |
| Layering | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| Frontend install | `pnpm install --frozen-lockfile` |
| Frontend scripts | `package.json` holds `test`, `build`, `typecheck`, `lint`, `test:e2e`, `verify`, `verify:fast`, `verify:diff` and `hooks:install`; `pnpm --filter @braid/client-runtime test` runs the client-runtime suite |
| Tool administration | `braid tools list`, `braid tools install <id> --manifest <url|path>`, `braid tools install <id> --file <path> --sha256 <hex>`, `braid tools remove <id>` |
| Session hooks | `braid hooks list`, `braid hooks test approval.waiting`, `braid hooks log --limit 20` |
| Optional SDK bridge | `pnpm --filter @braid/sdk-bridge typecheck`, `test` and `build` (Bun) |
| Verification gate | `pnpm verify` (full) and `pnpm verify:fast` (fast tier) |
| Runtime hot-path benchmark | `bash scripts/bench/hot-path.sh` |
| Soak / chaos harness | `bash scripts/soak/soak.sh`, `bash scripts/soak/chaos.sh` |
| Browser E2E | `pnpm build && BRAID_REQUIRE_EMBEDDED_WEB_DIST=1 cargo build -p braid-cli --locked && pnpm test:e2e` |
| Browser E2E unit and coverage gates | `pnpm test:e2e:unit` and `pnpm test:e2e:coverage` |
| Live CLI acceptance (adapters) | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |
| Live CLI acceptance (headless) | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-cli --test e2e_live_cli_smoke -- --ignored --nocapture` |

`pnpm test:e2e` forwards to `scripts/e2e/runner.js` (with `scripts/verify-browser-e2e.js` as the thin compatibility entry). Each run creates an isolated sandbox under the OS temp directory with its own HOME, a real `e2e-repo` Git project with a local bare origin and GitHub-shaped remote, an `e2e-plain` non-Git control, a staged embedded binary without `dist/`, and deterministic fake codex/claude/gh shims driven by JSON provider state (`--live` or `BRAID_E2E_LIVE=1` switches to the operator's authenticated CLIs). The primary host starts with `BRAID_AUTH_TOKEN` and `BRAID_BROWSER_LOOPBACK_CDP=1`; the runner creates an `E2E Playwright` headless browser space/session through the host API and attaches Playwright over `chromium.connectOverCDP` to the host-managed Chromium's loopback `DevToolsActivePort`, never launching a separate browser process (an explicit `--chrome`/`BRAID_CHROME_PATH` feeds host browser discovery). Fourteen fixed suites `S01`-`S14` under `scripts/e2e/suites/` cover bootstrap/auth, projects, composer, timeline, queue, approvals, session detail, review/files (including built-in HTML/SVG previews), checkpoints/worktrees, thread lifecycle, palette/settings, tools (including built-in forge links), mobile/multi-host desktop bridge and the standalone browser workbench; flags include `--suite`, `--report-dir`, `--self-contained`, `--fail-fast`, `--keep-env`, `--keep-on-fail`, `--headed`, `--build`. Reports land in `target/e2e-report/<run-id>/` and `target/e2e-report/latest/` with `report.json` (`braid-e2e-report.v1`), an offline three-view App Shell `index.html`, `screenshots/` and `logs/` (under the gitignored and Biome-excluded `target/` directory; custom `--report-dir e2e-report/...` paths also stay gitignored). `scripts/check-e2e-coverage.js` enforces the feature mapping and suite/case/step floors. CI runs the single `pnpm verify` gate on push, pull request and merge queue; the browser E2E gate stays a local managed-Chromium check.

## Verification

- `pnpm verify` is the single verification entry and `pnpm verify:fast` the fast tier. `scripts/verify.js`, `checks/registry.json` and `checks/README.md` are the authority for tiers, flags, exit codes, diff scope, freeze semantics, blind spots and output; do not restate their fields here.
- `checks/required.json` locks every required check, and `scripts/check-registry.js` enforces that manifest, the entry schema, canonical scripts and the required hook and workflow shape.
- `scripts/check-suite.js` replays the fixtures under `checks/fixtures/` and the incidents under `checks/incidents/` in both directions, so every rule is proven against a real failure and a clean case.
- `pnpm hooks:install` sets `core.hooksPath` to `.githooks`; hooks are opt-in and `git push --no-verify` bypasses them, so CI stays authoritative and `.github/workflows/` is the authority for the job steps.
- `rust-toolchain.toml` pins Rust `1.94` with `clippy` and `rustfmt`; use it locally so results match CI.
- `checks/test-manifest.json` is the only place the current test floors live; a new test that raises a floor updates the manifest in the same change.

## Conventions

- Rust 2024 edition, MSRV 1.91, workspace dependencies declared once in the root `Cargo.toml`; a new third-party crate is added there and enabled with `workspace = true`.
- TypeScript is strict ESM managed by pnpm with `packageManager: pnpm@12.23.0` and one workspace catalog in `pnpm-workspace.yaml`; every frontend dependency references `catalog:`, and formatting and linting go through Biome.
- Runtime state stays outside Git under `~/.braid` (database, `blobs/`, `worktrees/`, `tools/`, `trusted_actions.json`, `provider_catalog.json`, optional `config.toml`, redacted `logs/`); only `.ai-workflow/plans/` is ignored workflow state.
- Documentation standards live in `.ai-workflow/AGENTS.md`; decision rationale lives in `.ai-workflow/notes/` and must stay consistent with this file.
- Every commit message is written in Chinese, including merge commits. The Conventional Commits `type(scope):` prefix stays English while the summary and any body are Chinese, and a merge commit uses a Chinese subject instead of Git's default `Merge branch ...` message. Code identifiers and proper nouns keep their original form.

## Enforcement

Each recurring rule has one machine check instead of a prose reminder. When a rule is added or corrected, add it here with the command that fails on a real violation, and record the escaped defect under `checks/incidents/` when the violation reached a branch.

A recurring mistake is closed in escalation order: make the invalid state unrepresentable in the module structure first, then in the type system, then with a lint whose finding names the fix, then with a test, and only last with prose. Every new rule ships with a fixture and an incident that reproduces the real past defect, so the check is proven against the mistake that motivated it.

| Rule | Enforced by |
| --- | --- |
| A commit subject is Chinese and keeps the English Conventional Commits prefix. | `.githooks/commit-msg` and the fast `commit-message` check, which validates the CI push, pull request or merge-group range. |
| A note is a complete English/Chinese/`.i18n.yaml` triplet whose recorded git blob hashes match both bodies after an edit. | The fast `notes-pairing` check; `ai-workflow notes pairing --write` re-records the pair. |
| The current test floors exist only in `checks/test-manifest.json`; prose does not repeat the counts. | `test-inventory` and `test-inventory-fast`; `check-test-inventory.js` compares live and static counts against the manifest. |
| Every native `invoke` name resolves to a `#[tauri::command]` and appears in `tauri::generate_handler!`. | The fast `tauri-command-registry` rule with `max_blind_spots: 0`. |
| Every lint suppression, ignored or skipped test and Biome exclusion has a non-expired budget. | The fast `suppressions` rule against `checks/suppressions.json`. |
| A client method keeps working when a caller stores it or passes it as a callback. | `bindInstanceMethods` in `packages/client-runtime/src/bind-methods.ts`, asserted by the client-runtime regression test that enumerates every prototype method of `HttpClient`, `RpcClient` and `PtyClient`. |
| A non-modal surface dismisses on Escape through one shared layer, never its own global listener. | The fast `escape-dismissal` rule; `src/__tests__/escape-layer.test.tsx` proves one Escape dismisses only the topmost layer. |
| One concept has one implementation; a second copy is drift, not a local variation. | The fast `duplicate-implementations` rule, with the download-header incident under `checks/incidents/`. |
| A protocol capability addition edits the test fixture factory once, not every test file. | The fast `inline-host-descriptor` rule plus the `satisfies` clause in `src/__tests__/host-fixtures.ts`. |
| Required checks cannot be deleted, demoted or swapped for no-ops. | `checks/required.json` through `scripts/check-registry.js`. |
| Durable documents keep naming the verification entry points and link only existing `docs/` detail files. | The fast `check-docs` command. |
| Generated TypeScript bindings match the Rust protocol crate. | The full `protocol-drift` check. |
| A provider catalog that is not authoritative (neutral placeholder, failed listing or empty provider list) never replaces a remembered composer posture or a remembered authoritative host catalog for an installed provider, and a repaired catalog reaches connected clients from both host entry points without reopening the picker. | `src/__tests__/composer-defaults.test.ts`, the placeholder-catalog and preservation tests in `crates/braid-adapters/src/registry.rs`, the desktop `providers_updated` broadcast test in `src-tauri/tests/ipc_and_embedded_host_tests.rs`, and the `providers_updated` client-runtime regression test. |
