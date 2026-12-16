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
| L2 host core | `crates/braid-core` | SQLite schema and pools, host identity, credentials, peer-host registry, blob store, sandboxed directory listings, redacted diagnostics, host configuration, provider-neutral tool classification, the parent-stream subagent projection, turn runtime, guarded thread fork, the hidden fixed-id No Project scratch space |
| L3 adapters | `crates/braid-adapters` | Codex `app-server`, Claude Code `stream-json`, OpenCode v2 HTTP/SSE and generic ACP v1 drivers, optional `claude_sdk` bridge, staged watchdog and subprocess lifecycle, provider registry, provider-declared permission modes, native subagent event projection with explicit capability bits, compiled provider maintenance service, digest-verified tool installer |
| L3b git workspace | `crates/braid-git` | thread-id-identified isolated worktrees, temporary-index checkpoints and index-clean restores, working-tree diff, local branch listing with last-use recency (`branches.rs`, covered by `branches_tests.rs`), read-only pull-request stack discovery, bounded per-project pull-request and issue reads (`forge_read.rs`, covered by `forge_read_tests.rs`) and workspace file watching |
| L3c terminal | `crates/braid-pty` | bounded interactive and Quick Action terminal sessions, frame coalescing, post-exit replay and Unix process-group cleanup |
| L4 server | `crates/braid-server` | shared host assembly (`assembly.rs`: host state, `HostLimits`, provider registry, runtime config and ports, workspace bridge) used by both entry points, `axum` router, `/ws/rpc`, `/ws/pty/{session_id}`, `/api` including paginated diff, workspace PTY listing, cross-project recent-thread and archived-thread listings, bounded thread search, usage summary, per-project pull request and issue reads, hidden No Project ensure/read, confined workspace- and project-file previews, hardened attachment and blob downloads, peer-host administration with a Bearer-only credential exchange, sandboxed project registration, project defaults probes and local repository initialization, per-project local branch listing with last-use recency, bounded workspace- and project-file search, directory listing, diagnostics, pull requests and commit messages, static hosting, strict Origin/CORS and dual WebSocket authentication, Cookie CSRF and pairing enforcement |
| L5 entry | `crates/braid-cli` | headless `serve`, `pair`, `auth` and `tools` commands, compiled-in web client, daily rotating redacted logs |
| L5b desktop shell | `src-tauri` | Tauri 2 window with a macOS overlay title bar that hides instead of closing and grants dragging to the workbench's deep drag regions, embedded host process, native IPC, OS keyring credentials, peer-host administration, one pending-approval count shown on both the tray badge and the Dock tile, tray-resident status menu, a borderless non-activating approval popover that hangs under the tray icon, lists waiting approvals across hosts and opens their sessions, native desktop notifications for local-host auth failures and terminal turns, confirm-once active-turn and live-terminal quit guard, signed updater and process-relaunch plugins with an environment probe, seven-file daily rotating redacted logs, login-shell `PATH` resolution before the embedded host starts so a Finder-launched bundle finds the operator's CLIs, strict production content policy, allowlisted shell-free editor launch and file-manager reveal |
| S1 optional sidecar | `sidecars/sdk-bridge` | Bun/TypeScript bridge over the Claude Agent SDK; built and installed only when the operator enables `claude_sdk` |
| F1 bindings | `packages/protocol-ts` | generated TypeScript declarations |
| F2 client runtime | `packages/client-runtime` | per-host state store with live thread, workspace, attachment, checkpoint and subagent run/item projections, multi-host connection pool that retains disabled and credential-failed peers and tracks cross-host blockers, bare-DTO JSON-RPC client, HTTP client with the recent-thread, archived-thread, No Project, thread-search, usage, per-project pull-request and issue reads, project defaults probe, project initialization, per-project local-branch read, bounded file search and confined workspace- and project-file reads, PTY socket client whose client classes bind their prototype methods at construction so a stored reference stays callable, query keys |
| F3 platform | `src/platform` | environment boundary: same-origin web adapter, Tauri adapter, endpoint and window contracts |
| F4 workbench | `src/` | React app and feature views: composer, timeline, subagent pane, sidebar, review panel, command palette, hosts and settings, tool pages, tray menu and approval reminder models, and on-demand Shiki diff highlighting; contracts in `docs/workbench-contracts.md` |
## Dependency boundaries

`bash scripts/verify-arch-boundaries.sh --strict-final` is the authority. It holds that `braid-protocol` declares no `braid-*` dependency and every other crate depends only on lower layers; that `braid-core` reaches Git, terminal and pull-request code only through the port traits in `crates/braid-core/src/ports.rs`; that `crates/*` never pulls Tauri; that `packages/client-runtime` stays React- and Tauri-free and never persists a host token in browser storage; that `@tauri-apps/*` is imported only by `src/platform/tauri-adapter.ts`; that feature imports cross only through `../<feature>` or `../<feature>/index`; and that no `ai`, `@ai-sdk/*` or `@vercel/ai` dependency exists. It also holds the runtime split: no headless host needs Node, Bun or `dist/` at runtime, because `braid-cli/build.rs` compiles the workbench into the binary and only the optional `sidecars/sdk-bridge` child runs on a JavaScript runtime.

## Protocol discipline

- `crates/braid-protocol` is the only authority for the wire schema. Never hand-write the generated TypeScript under `packages/protocol-ts`; regenerate it with `cargo run -p braid-protocol --bin export-ts`. `bash scripts/verify-protocol-ts.sh` fails on any drift.
- Wire changes stay additive: network structs tolerate missing and unknown fields, and an unknown enum string deserializes to `Unknown` rather than failing. `PROTOCOL_VERSION` is `2` and `MIN_COMPATIBLE_PROTOCOL` is `1`, and `WS_SUBPROTOCOL` is `braid.v1`; renaming or removing a field needs a protocol version step. The type inventory is the crate itself, not a list here.
- `/ws/rpc` authenticates with a device token in the RFC 6455 subprotocol `auth.<token>` beside `braid.v1`, or with the same-origin `HttpOnly; SameSite=Strict` `braid_session` cookie, and echoes only `braid.v1`. Every upgrade needs an accepted `Origin`. `/api` accepts the same credentials as an `Authorization: Bearer` token or that cookie, and a cookie-authenticated `POST`, `PUT`, `PATCH` or `DELETE` additionally needs an accepted `Origin` or `Sec-Fetch-Site: same-origin`. Both surfaces share one strict `scheme://authority` origin policy; `crates/braid-server` and its auth tests are the authority for the exact refusals and their status codes.

## Runtime invariants

- A single serial actor owns every persisted state change: one bounded command channel, one SQLite transaction per command covering receipt, events and projections, and publication only after that commit.
- `ActiveRunSupervisor` is at-most-once: startup reconciliation turns unfinished turns into `interrupted`, cancels pending approvals, holds the thread queue and preserves queued turns before the listener binds. The host then resumes the newest interrupted turn of every unarchived thread whose workspace is still active: a turn that had started is dispatched once more with a host-restart continuation prompt on its persisted provider session, while a turn the provider never started is replayed with its original message; older superseded turns, rolled-back turns, archived threads and inactive workspaces stay interrupted for the operator to decide.
- A worktree directory that disappears during a turn is terminal: the turn is persisted `workspace_removed`, the workspace `cleaned`, queued and staged turns cancelled and the thread `idle` with an unheld queue, and host startup runs the same reconciliation before interrupted turns resume. A cleaned workspace is not a dead end: the next message, or an explicit `workspace_reopen`, restores the recorded checkout on its branch, while only committed content returns and an uncommitted loss stays visible.
- `EventBus` subscriptions are thread-scoped; a receiver that falls behind gets `ThreadResyncRequired`, and the host-wide summary stream travels on its own broadcast channel, so streaming deltas can never evict a summary frame.
- Provider subprocesses run under the four-stage watchdog (`WaitingApproval` never times out), and SQLite runs in WAL with one writer and four readers over the versioned migrations.
- The turn buffer caps, permission-mode mapping, provider catalog rules, subagent projection, session hooks, tool classification and the hidden No Project space are detailed in `docs/runtime-invariants.md`.

## Host entry points

`crates/braid-cli` and `src-tauri` both assemble host state through `braid_server::assembly`, so neither reimplements persistence, scheduling or the wire protocol; the desktop shell adds the OS keyring, native IPC, tray, quit guard and its own content policy, and both write redacted rotating logs under `~/.braid/logs/`. Detail: `docs/host-entry-points.md`.

## Workbench

`src/` is the React workbench over `packages/client-runtime`; `src/features/review`, `src/features/hosts` and `src/features/command-palette` are consumed through their `index.ts` barrels, and `src/features/thread/VirtualTimeline.tsx` owns the only scroll container of the thread workspace, while the document itself never scrolls or rubber-bands: it lands on the newest row when a thread is selected or a send is accepted and otherwise sticks to the bottom while the reader has not moved up from it; content growth alone never pauses following, and returning to the bottom resumes it. Composer, timeline, subagent pane, review panel, sidebar, command palette, hosts and settings contracts are asserted under `src/__tests__/` and recorded in `docs/workbench-contracts.md`.

## Commands

| Purpose | Command |
| --- | --- |
| Rust build check | `cargo check` |
| Full Rust tests | `cargo test --locked` |
| Single crate tests | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` (same pattern for `braid-protocol`, `braid-adapters`, `braid-git`, `braid-pty`, `braid-server`, `braid-cli`) |
| Workspace and checkpoint tests | `cargo test -p braid-git --test worktree_and_checkpoint_tests --test diff_and_watcher_tests --test pr_sync_tests` |
| Terminal session tests | `cargo test -p braid-pty --test pty_session_and_backpressure_tests` |
| Federation and handoff tests | `cargo test -p braid-core --test host_registry_and_handoff_tests` |
| Desktop shell tests | `cargo test --manifest-path src-tauri/Cargo.toml` |
| Protocol drift | `bash scripts/verify-protocol-ts.sh` |
| Layering | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| Frontend install | `pnpm install --frozen-lockfile` |
| Frontend tests | `pnpm test` and `pnpm --filter @braid/client-runtime test` |
| Frontend bundle | `pnpm build` |
| Types and lint | `pnpm typecheck` and `pnpm lint` |
| Tool administration | `braid tools list`, `braid tools install <id> --manifest <url|path>`, `braid tools install <id> --file <path> --sha256 <hex>`, `braid tools remove <id>` |
| Session hooks | `braid hooks list`, `braid hooks test approval.waiting`, `braid hooks log --limit 20` |
| Optional SDK bridge | `pnpm --filter @braid/sdk-bridge typecheck`, `test` and `build` (Bun) |
| Verification gate | `pnpm verify` |
| Fast verification gate | `pnpm verify:fast` |
| Runtime hot-path benchmark | `bash scripts/bench/hot-path.sh` |
| Soak / chaos harness | `bash scripts/soak/soak.sh`, `bash scripts/soak/chaos.sh` |
| Diff-scoped verification | `pnpm verify:diff` |
| Git hook install (pre-commit) | `pnpm hooks:install` |
| Browser E2E | `pnpm build && BRAID_REQUIRE_EMBEDDED_WEB_DIST=1 cargo build -p braid-cli --locked && pnpm test:e2e -- --screenshot-dir <dir>` |
| Live CLI acceptance (adapters) | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |
| Live CLI acceptance (headless) | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-cli --test e2e_live_cli_smoke -- --ignored --nocapture` |

`pnpm test:e2e` drives `playwright-core` against a local Google Chrome (`BRAID_CHROME_PATH` or an OS-standard path). It runs two isolated real-Chrome profiles: a pure-browser profile that copies the embedded binary into a directory without `dist/`, serves the compiled-in client, pairs same-origin and exercises remote directory browsing, device revocation, diagnostics download and a 390×844 mobile approval round-trip; the same run covers the narrow sidebar toggle, the 390×844 cascaded agent/model selection and the approval sheet's backdrop dismissal, and selects threads through `[data-thread-card]`; a desktop-bridge profile that starts one loopback `braid serve --local-embedded --pair` plus two headless peers, injects the Tauri bridge, switches between the local and both peer hosts through the composer `Switch host:` trigger (returning to the No Project draft first when a thread detail hides the context bar) and opens approvals through the host switcher panel, disconnects and reconnects one peer without disturbing the others, aggregates a peer's approval while another host is active, and syncs the tray badge. The built bundle and a binary built with `BRAID_REQUIRE_EMBEDDED_WEB_DIST=1` must exist first; screenshots go to `--screenshot-dir` or `BRAID_E2E_SCREENSHOT_DIR`. It wires a deterministic fake `codex` wrapper onto the child host `PATH` by default, and `BRAID_E2E_LIVE=1` switches to the real CLIs. The live suites require authenticated `codex` and `claude` binaries; a missing or unauthenticated CLI is a failure, never a skip. CI runs the single `pnpm verify` gate on push, pull request and merge queue; the browser E2E gate stays a local real-Chrome check.

## Verification

- `pnpm verify` is the single verification entry: `scripts/verify.js` executes the checks declared in `checks/registry.json` in order, stops at the first failure unless `--keep-going` is passed, and prints one result per executed check plus a summary. `pnpm verify:fast` runs only the fast tier; the full tier adds Clippy, the Rust, desktop and frontend suites, the production build, protocol drift, strict layering and `test-inventory`.
- `checks/required.json` locks every required check, and `scripts/check-registry.js` enforces that manifest plus the entry schema, `review_by`, bounded `frozen_until`, canonical scripts and the required hook and workflow shape. `checks/README.md` documents the schema; the checker and `checks/registry.json` are the authority, so do not restate their fields here.
- `scripts/check-suite.js` replays `checks/fixtures/<check-id>/cases.json` and the incidents under `checks/incidents/` in both directions, so every rule is proven against a real failure and a clean case.
- `blindSpots` surface as `WARN` lines and as `--json` counts, and exceeding `max_blind_spots` fails the check. `frozen_until` skips a check through a UTC date, at most 30 days ahead with a reason and owner, so freezing is a bounded valve, not a pass.
- `pnpm verify:diff` scopes diff-aware checks to the changed set from `HEAD` with `--diff-base <ref>` overriding the base; the set includes staged, unstaged and untracked files and arrives as `BRAID_VERIFY_CHANGED_FILES`. A whole-repository run passes no set, so an empty diff and no scope stay distinct.
- A failure prints the check id, the exact reproduced command and a bounded output tail; exit `0` means every executed check passed, `1` a failed check, `2` an invalid invocation, registry or diff input.
- `pnpm hooks:install` sets `core.hooksPath` to `.githooks`, whose `pre-commit` runs `pnpm verify:fast` and whose `commit-msg` rejects a non-Chinese subject. Hooks are opt-in and `git push --no-verify` bypasses them, so CI stays authoritative; it runs the single `pnpm verify` gate on push, pull request and merge queue, and `.github/workflows/` is the authority for the job steps.
- `rust-toolchain.toml` pins Rust `1.94` with `clippy` and `rustfmt`.
- `checks/test-manifest.json` is the only place the current test floors live. Read the numbers there instead of copying them into prose; a new test that raises a floor updates the manifest in the same change.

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
