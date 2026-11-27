# Project memory

Braid is a local multi-agent workbench. One Rust host drives installed coding agents, streams their turns, persists everything in a single SQLite database and serves a React workbench over a loopback HTTP and WebSocket surface. Architecture, module responsibilities and invariants used by the native agents follow.

## Architecture

| Layer | Path | Owns |
| --- | --- | --- |
| L1 wire schema | `crates/braid-protocol` | `braid.v1` domain, RPC, HTTP, host and error types; TypeScript export source |
| L2 host core | `crates/braid-core` | SQLite schema and pools, host identity, credentials, blob store, host configuration, turn runtime |
| L3 adapters | `crates/braid-adapters` | Codex `app-server` and Claude Code `stream-json` drivers, staged watchdog and subprocess lifecycle, provider registry |
| L3b git workspace | `crates/braid-git` | isolated worktrees, temporary-index checkpoints, snapshot restore, working-tree diff and workspace file watching |
| L3c terminal | `crates/braid-pty` | bounded Quick Action terminal sessions, frame coalescing and post-exit replay |
| L4 server | `crates/braid-server` | `axum` router, `/ws/rpc`, `/ws/pty/{session_id}`, `/api` including paginated diff and attachments, static hosting, dual WebSocket authentication, CSWSH and pairing enforcement |
| L5 entry | `crates/braid-cli` | headless `serve`, `pair` and `auth` commands, rotating redacted logs |
| L5b desktop shell | `src-tauri` | Tauri 2 window, embedded host process, native IPC, OS keyring credentials, active-turn and live-terminal exit guard, rotating logs |
| F1 bindings | `packages/protocol-ts` | generated TypeScript declarations |
| F2 client runtime | `packages/client-runtime` | per-host state store, JSON-RPC client, HTTP client, PTY socket client, query keys |
| F3 platform | `src/platform` | environment boundary: same-origin web adapter, Tauri adapter, endpoint and window contracts |
| F4 workbench | `src/` | React app, feature views (`app`, `features/*`, `components/*`), virtualized timeline and review drawer |

## Dependency boundaries

- `braid-protocol` declares zero `braid-*` dependencies; every other crate may depend only on lower layers (`core` → protocol, `adapters` → protocol+core, `git` and `pty` → protocol+core, `server` → protocol+core+adapters+git+pty, `cli` → all of those, `src-tauri` → the same set).
- `braid-core` reaches Git and terminal implementations only through the port traits in `crates/braid-core/src/ports.rs`; `braid-git` and `braid-pty` never depend on `adapters`, `server`, `cli` or Tauri.
- `crates/*` must not declare `tauri`, `tauri-build` or `tauri-plugin-*`; the desktop shell is the only Tauri consumer and stays outside the headless crates.
- `packages/client-runtime` must not declare `react`, `react-dom` or `@tauri-apps/*`.
- `@tauri-apps/*` imports are allowed only in `src/platform/tauri-adapter.ts`.
- Under `src/features`, imports of another feature may target only `../<feature>` or `../<feature>/index`; `src/features/review` is consumed through its `index.ts` barrel.
- No `ai`, `@ai-sdk/*` or `@vercel/ai` dependency is allowed.
- `bash scripts/verify-arch-boundaries.sh [--strict-final]` enforces all of the above; `--strict-final` also requires every layer entry file and the built `dist/`.

## Protocol discipline

- `crates/braid-protocol` is the only authority for the wire schema. Never hand-write or edit generated TypeScript under `packages/protocol-ts`; regenerate with `cargo run -p braid-protocol --bin export-ts`.
- `bash scripts/verify-protocol-ts.sh` regenerates in check mode and fails on any drift, then typechecks the generated package.
- Wire changes stay additive. Network structs tolerate missing and unknown fields, and enum strings outside the known set deserialize to `Unknown` rather than failing.
- `PROTOCOL_VERSION` and `MIN_COMPATIBLE_PROTOCOL` are both `1`; `WS_SUBPROTOCOL` is `braid.v1`. Renaming or removing a field requires a protocol version step.
- `/ws/rpc` authenticates two ways while echoing only `braid.v1`: a device token sent as the RFC 6455 subprotocol `auth.<token>` beside `braid.v1`, or a same-origin `HttpOnly; SameSite=Strict` `braid_session` cookie for paired browsers. Every upgrade needs a matching `Origin` from the allowlist or the request authority; a cross-origin cookie upgrade is refused with `403` and any query string with `401`.
- `/api` accepts the same credentials as an `Authorization: Bearer` token or the session cookie; an empty `allowed_origins` list never produces `Access-Control-Allow-Origin: *`.

## Runtime invariants

- A single serial actor owns every persisted state change: one bounded command channel, one SQLite transaction per command covering receipt, events and projections, and publication only after commit. `outbox_effects` rows are enqueued inside that same transaction.
- `ActiveRunSupervisor` is at-most-once. Startup reconciliation converts unfinished turns to `interrupted`, cancels pending approvals, holds the thread queue and preserves queued turns before the listener binds; a turn is never replayed automatically. The `EventBus` pending-approval mirror is warmed from SQLite only after that reconciliation, so a cancelled approval never reappears in a fresh subscription.
- Terminal turns persist their outputs: `assistant_message`, `reasoning_summary`, `assistant_blob_sha256` and `tool_calls` are written to `proj_turns` and carried by the committed `turn_completed` (completed) or `turn_updated` (failed, cancelled) event in one transaction. Streaming deltas are never persisted per token.
- Only short idempotent side effects belong in `outbox_effects`, where `OutboxWorker` claims them under a renewable lease with bounded retries. `Runtime::spawn` starts the outbox worker and a periodic `Storage::maintenance()` loop (`wal_checkpoint(PASSIVE)` plus expired receipt purge); `RuntimeHandle::shutdown` closes tracked provider sessions and stops both loops.
- `ActiveTurnBuffer` caps a turn at 4 MiB, spills tool output above 256 KiB and assistant text past the cap to the blob store, and keeps a 64 KiB trailing window; a completed turn that overflowed stores an `assistant_blob_sha256` addressing the recomposed complete answer, while a failed, cancelled or auth_required turn keeps the overflow-prefix digest and only the trailing window in `assistant_message`. Subscribers attach their receiver before reading the watermark, hot snapshot and pending approvals.
- Provider subprocesses run under a four-stage watchdog: `WaitingApproval` never times out, `ToolRunning` gets the longest budget plus a process-liveness check, `Reasoning` gets an extended silence window and `Streaming` the shortest heartbeat. A `stderr` authentication message emits `AuthRequired` and terminates the child, an unexpected stdout close before completion emits `TurnFailed`, `close_session` terminates tracked active or idle sessions, and the idle reaper removes only completed idle subprocesses.
- `EventBus` subscriptions are thread-scoped: a `Subscription` drops envelopes for another `stream_id`, and registration, `committed_seq`, the hot snapshot and the pending-approval mirror share one in-memory lock with no async work while held. A receiver that falls behind gets `ThreadResyncRequired`.
- SQLite uses WAL, one writer connection and four readers over the twelve tables of `crates/braid-core/migrations/0001_initial_schema.sql` plus the additive `0002_turn_outputs.sql` and `0003_workspace_rollback_and_action_approvals.sql` migrations; the third adds `proj_projects.auto_worktree`, `proj_workspaces.base_branch`, `proj_turns.rolled_back_at`, `proj_turns.rolled_back_by_checkpoint_id`, `checkpoints.captured_max_turn_ordinal` and the standalone `proj_action_approvals` table. Every new column is nullable or defaulted, so an older build still reads its own rows. `crates/braid-core/build.rs` reruns the build when migrations change. Persisted times come from `braid_core::now_ms` in epoch milliseconds; identifiers are UUIDv7.
- A project opts into isolated worktrees with `auto_worktree` (default `0`). `braid-git` puts each checkout at `<worktrees_directory>/<repository name>/<prefix>-<hash16>`, defaulting to `~/.braid/worktrees`, and treats `previous_worktrees_directories` as still managed; the source branch is stored in `proj_workspaces.base_branch`. Git mutations for a project take a per-project mutex and retry a held `*.lock`; removal refuses a dirty tree unless forced, requires the canonical real path to be an exact second-level subdirectory of a managed root, and cleaning a workspace releases its watcher and purges exited terminal buffers in the same command. The watcher is an LRU capped by `max_watchers` (16).
- A checkpoint is captured through a temporary copy of the real index that is always deleted, so `git status` is never disturbed, and is stored under `refs/braid/checkpoints/<thread>/<checkpoint>` with kind `turn` or hidden `pre_rollback`. Circuit breakers skip `node_modules`, `target`, `dist`, `.venv`, files above `checkpoint_max_file_bytes` (10 MiB) and all untracked files when the count exceeds `checkpoint_max_untracked` (5000); skipped paths are recorded with the snapshot and a restore that would change one writes nothing until the caller confirms. A confirmed restore first captures `pre_rollback`, marks turns with `rolled_back_at`/`rolled_back_by_checkpoint_id` instead of deleting them, and anchors undo to `captured_max_turn_ordinal`; undo restores the latest `pre_rollback` only while the conversation has not advanced past it. Retention keeps `checkpoint_max_count` (50) turn checkpoints per thread, collects older ones after `checkpoint_max_age_days` (7) and keeps only the newest `pre_rollback`.
- `.braid/config.toml` is hostile input: `braid_core::trust` clamps any declared permission to `supervised`, yields zero actions and `parse_failed` on a malformed document or wrong type, and accepts an action `cwd` only when it is relative, free of `..` and NUL, and canonicalises inside the workspace root. A command is trusted only by `canonical_sha256(action_id, commands)` over command text, argument vector, relative `cwd` and order-insensitive environment keys; the `0600` `~/.braid/trusted_actions.json` holds one digest per `(canonical project root, action id)`, locked and atomically replaced, so an edited command reports `hash_changed`. Approvals are `allowed_once`, `trusted_always` or `denied`, persisted in `proj_action_approvals` with the immutable `canonical_commands_json` and `command_sha256`; execution re-checks the workspace is `active` and the `cwd` still validates, then spawns the terminal session before writing the approval or trust row.
- Terminal output never shares `/ws/rpc`: `/ws/pty/{session_id}` coalesces at 16 ms or 64 KiB per frame, keeps a 256-frame subscriber queue and a 64 KiB replay ring, and retains an exited session's replay until close, workspace purge or retention. Quick Actions run there; provider turns keep native stdio. Diff is paginated over `/api/projects/{project_id}/diff` at 20 files by default and at most 100; checkpoints are listed by `/api/threads/{thread_id}/checkpoints`, Quick Actions by `/api/projects/{project_id}/quick-actions`, and attachments use `/api/threads/{thread_id}/attachments`, `/api/attachments` and `/api/attachments/{attachment_id}` with a streamed ceiling that defaults to 10 MiB. Terminal sessions are created and listed under `/api/workspaces/{workspace_id}/pty` and closed by `/api/pty/{session_id}`; `max_pty_sessions` caps running terminals at 16.
- Device tokens are stored only as SHA-256 digests and resolved on the read pool, so an invalid token never reaches the writer; a valid lookup refreshes `last_used_at` at most once per 60 s, while revocation applies to the next verification. The ephemeral local token (`BRAID_AUTH_TOKEN`) is compared in constant time and never written. Pairing codes are one-time, valid for five minutes and burned under an advisory file lock plus atomic rename.
- `~/.braid/config.toml` optionally overrides `display_name`, `allowed_origins`, `outbox_poll_interval_ms`, `maintenance_interval_secs`, the three watchdog timeouts, `idle_process_reap_secs`, `worktrees_directory`, `previous_worktrees_directories`, the four checkpoint limits, `max_watchers`, `max_pty_sessions` and `max_attachment_bytes`. A missing file or key uses the documented default; malformed TOML, a wrong value type, a zero interval, a relative or filesystem-root worktree directory or a non-positive quota fails startup closed.
- Runtime state stays under `~/.braid` (`config.toml`, `logs/`, `blobs/`, `worktrees/`, `trusted_actions.json` and the database). A non-loopback bind needs `--pair`, a per-run `BRAID_AUTH_TOKEN`, a stored auth secret or an unrevoked device token, so a paired host restarts without re-pairing while a host with no credential and no unrevoked device token refuses to bind.

## Host entry points

- `crates/braid-cli` (`braid serve|pair|auth`) and `src-tauri` both assemble the same `braid-core` runtime and `braid-server` router; neither reimplements persistence, scheduling or the wire protocol.
- The desktop shell is `braid-desktop`: `start_local_host` opens the data directory, reconciles crashed turns, binds an ephemeral loopback listener, generates a per-process 256-bit lowercase-hex token and returns a `LocalHostEndpoint` (`host_id`, `ws_url`, `http_url`, `session_token`). The token never touches disk. It loads `~/.braid/config.toml`, injects `KeyringSecretStore` and reports `HostKind::LocalEmbedded`; the headless binary propagates the same configuration and reports `HostKind::RemoteHeadless`.
- Both entries write every complete log line through one redaction pass into rotating files under `~/.braid/logs/`; the headless host rotates daily and keeps seven files. Raw 64-hex tokens, Base64URL tokens of at least 32 characters, `Authorization`, `Cookie` and `auth.` subprotocol values are masked, while standard hyphenated `8-4-4-4-12` UUIDs and `braid.v1` stay readable.
- An active turn or a running terminal session blocks an unconfirmed desktop exit; an exited PTY keeps its replay buffer but no longer holds the guard, and an idle or confirmed exit calls the terminal manager's shutdown and `RuntimeHandle::shutdown()` before exiting, so background loops stop and tracked subprocess trees terminate. Debug builds also accept the Vite dev origins `http://localhost:5173` and `http://127.0.0.1:5173`.
- Desktop IPC is limited to four groups: `get_local_host_endpoint`, `pick_directory`/`open_in_external_editor`, `window_control` and `update_tray_badge`; business logic stays behind the HTTP and WebSocket surfaces.
- Desktop credentials use `keyring-core` with the OS-native store (Apple Keychain, Windows Credential Manager, Linux keyutils); automated tests use the in-memory mock store to avoid keychain prompts.
- `src-tauri/tauri.conf.json` loads `../dist`; `braid serve --web-dist <dir>` hosts the same bundle. The desktop host allows the `tauri://localhost` and `http://tauri.localhost` origins plus configured and debug-build origins.

## Workbench

- `src/components/ui/*` are `shadcn` Base UI primitives over `@base-ui/react` and `lucide-react`; the theme is Tailwind 4 `@theme` OKLCH tokens in `src/index.css` (`--color-success`, `--color-warning`, `--color-danger`, `--radius-card`). No `ai`, `@ai-sdk/*` or `@vercel/ai` dependency is allowed.
- `src/app/App.tsx` loads projects and the selected project's threads through TanStack Query (`projectKeys.list`, `threadKeys.list`), merges them with `setProjects`/`setThreads`, and invalidates only after a mutation, never on streaming deltas.
- The composer persists `followUpBehavior` (`steer` by default, `queue` as the alternative) under the `braid.preferences` `localStorage` key and never stores a token there. `Ctrl/Cmd+Enter` inverts the choice, and a running turn falls back to `queue_after_active` when the provider cannot steer.
- Thread history renders persisted assistant text, a collapsible reasoning summary, tool calls with blob expansion above 256 KiB, and expansions for both `hot.overflow_blob_sha256` and `turn.assistant_blob_sha256`.
- `src/features/thread/VirtualTimeline.tsx` owns the only scroll container of the thread workspace and declares `"use no memo"` so the React compiler never caches the `@tanstack/react-virtual` instance; nested panes must not stack a second scroller, and the sticky-bottom behaviour applies only when the reader is already at the bottom.
- `src/features/review` exposes `ReviewDrawer`, `DiffViewer`, `QuickActionsPanel` and `TerminalPane` through `index.ts`. The drawer shares one client and one workspace across its Diff, Terminal and Quick actions tabs, a Quick Action hands its PTY session to the Terminal tab, the terminal falls back from the WebGL renderer to the standard one, and diff/attachment/terminal surfaces gate on `HostCapabilities` and non-Git detection. Diff settings persist as `unified` or `split` under `braid.preferences`.
- The queue bar lists every queued turn with inline edit, cancel, reorder and promote-to-steer actions, offers "stop and hold queue" once a stop is in flight, and carries attachments by id as previewable chips.

## Commands

| Purpose | Command |
| --- | --- |
| Rust build check | `cargo check` |
| Full Rust tests | `cargo test --locked` |
| Single crate tests | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` (same pattern for `braid-protocol`, `braid-adapters`, `braid-git`, `braid-pty`, `braid-server`, `braid-cli`) |
| Workspace and checkpoint tests | `cargo test -p braid-git --test worktree_and_checkpoint_tests --test diff_and_watcher_tests` |
| Terminal session tests | `cargo test -p braid-pty --test pty_session_and_backpressure_tests` |
| Desktop shell tests | `cargo test --manifest-path src-tauri/Cargo.toml` |
| Protocol drift | `bash scripts/verify-protocol-ts.sh` |
| Layering | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| Frontend install | `pnpm install --frozen-lockfile` |
| Frontend tests | `pnpm test` and `pnpm --filter @braid/client-runtime test` |
| Frontend bundle | `pnpm build` |
| Types and lint | `pnpm typecheck` and `pnpm lint` |
| Verification gate | `pnpm verify` |
| Fast verification gate | `pnpm verify:fast` |
| Diff-scoped verification | `pnpm verify:diff` |
| Pre-commit hook install | `pnpm hooks:install` |
| Browser E2E | `pnpm build && cargo build -p braid-cli --locked && pnpm test:e2e -- --screenshot-dir <dir>` |
| Live CLI acceptance (adapters) | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |
| Live CLI acceptance (headless) | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-cli --test e2e_live_cli_smoke -- --ignored --nocapture` |

`pnpm test:e2e` drives `playwright-core` against a local Google Chrome (`BRAID_CHROME_PATH` or an OS-standard path) and a live `braid serve --bind 127.0.0.1:0 --web-dist dist --pair`, so the built bundle and CLI must exist first; screenshots go to `--screenshot-dir` or `BRAID_E2E_SCREENSHOT_DIR`. It wires a deterministic fake `codex` wrapper onto the child host `PATH` by default, and `BRAID_E2E_LIVE=1` switches to the real CLIs. The live suites require authenticated `codex` and `claude` binaries; a missing or unauthenticated CLI is a failure, never a skip. CI runs the single `pnpm verify` gate on push, pull request and merge queue; the browser E2E gate stays a local real-Chrome check.

## Verification

- `pnpm verify` is the single verification entry: `scripts/verify.js` executes the checks declared in `checks/registry.json` in order, stops at the first failure unless `--keep-going` is passed, and prints one result per executed check plus a summary. `pnpm verify:fast` runs only the fast tier (formatting, lint, type checks, `check-registry`, `check-suite`, `check-unit-tests`, `check-docs`, `tauri-command-registry`, `suppressions` and `test-inventory-fast`); the full tier adds Clippy, the Rust, desktop and frontend suites, the production build, protocol drift, strict layering and `test-inventory`.
- Every registry entry declares `id`, `kind`, `tier`, `covers`, `blind`, `owner`, `invariant` and `review_by`, plus optional `diff`, `max_blind_spots`, `frozen_until`, `freeze_reason` and `freeze_owner`. `checks/required.json` locks every required check's `id`, `kind`, `tier`, exact `command`/`module`, `required_unit_tests` and `allowed_owners`. `scripts/check-registry.js` enforces that manifest alongside `review_by` (≤ 365 days, not past), `frozen_until` (≤ 30 days, not past, with `freeze_reason` and `freeze_owner`), non-recursive commands, fixture ownership, canonical `package.json` scripts, executable `.githooks/pre-commit`, single-step `.github/workflows/ci.yml` (no bypass attributes, local actions or extra gate commands) and independent `.github/workflows/verify-canary.yml`.
- `scripts/check-suite.js` materializes `checks/fixtures/<check-id>/cases.json` in temporary directories, requires both failing and clean directions for every active rule, tests `protocol-drift` via `--check-dir` and replays rule and command incidents recorded under `checks/incidents/`.
- `tauri-command-registry` strips Rust comments/strings, tracks cross-file frontend-to-Rust unregistered commands in diff mode, and reports dynamic `invoke` arguments or alias bindings as `blindSpots`; `suppressions` audits Rust allows/ignores, TS/Biome suppressions, skipped JS tests and `biome.json` exclusions whole-repo against `checks/suppressions.json`; `scripts/check-test-inventory.js` guards unit test files, fixture/incident floors and live Cargo/Vitest totals and ignored/pending caps against `checks/test-manifest.json`.
- Rule `blindSpots` are surfaced as `WARN` lines in text mode and as `blindSpots` counts in `--json`; exceeding `max_blind_spots` fails the check (`tauri-command-registry` and `suppressions` both enforce `0`).
- `frozen_until` reports a check as frozen through that UTC date and never spawns or imports it; an expired freeze or one beyond 30 days fails the gate, so freezing is a bounded temporary valve, not a pass.
- `pnpm verify:diff` scopes diff-aware checks to the changed set from `HEAD` (with `core.quotepath=false`); `--diff-base <ref>` overrides the base, the set includes staged, unstaged and untracked files, and it arrives as `BRAID_VERIFY_CHANGED_FILES`. A whole-repository run passes no set, so an empty diff and no scope stay distinct.
- A failure prints the check id, the exact reproduced command and a bounded output tail; exit `0` means every executed check passed, `1` a failed check, `2` an invalid invocation, registry or diff input.
- `pnpm hooks:install` sets `core.hooksPath` to `.githooks`, whose `pre-commit` runs `pnpm verify:fast`; the hook is opt-in and CI stays authoritative.
- `rust-toolchain.toml` pins Rust `1.94` with `clippy` and `rustfmt`. `.github/workflows/ci.yml` runs the single `pnpm verify` step on push, pull request and `merge_group`; `.github/workflows/verify-canary.yml` runs core checks directly without `scripts/verify.js` on the same triggers; `.github/CODEOWNERS` protects gate, rule, hook, workflow and toolchain files.

## Conventions

- Rust 2024 edition, MSRV 1.91, workspace dependencies declared once in the root `Cargo.toml`; a new third-party crate is added there and enabled with `workspace = true`.
- TypeScript is strict ESM managed by pnpm with `packageManager: pnpm@12.23.0` and one workspace catalog in `pnpm-workspace.yaml`; every frontend dependency references `catalog:`, and formatting and linting go through Biome.
- Runtime state stays outside Git under `~/.braid` (database, `blobs/`, `worktrees/`, `trusted_actions.json`, optional `config.toml`, redacted `logs/`); only `.ai-workflow/plans/` is ignored workflow state.
- Documentation standards live in `.ai-workflow/AGENTS.md`; decision rationale lives in `.ai-workflow/notes/` and must stay consistent with this file.
- Every commit message is written in Chinese, including merge commits. The Conventional Commits `type(scope):` prefix stays English while the summary and any body are Chinese, and a merge commit uses a Chinese subject instead of Git's default `Merge branch ...` message. Code identifiers and proper nouns keep their original form.
