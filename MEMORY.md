# Project memory

Braid is a local multi-agent workbench. One Rust host drives installed coding agents, streams their turns, persists everything in a single SQLite database and serves a React workbench over a loopback HTTP and WebSocket surface. Architecture, module responsibilities and invariants used by the native agents follow.

## Architecture

| Layer | Path | Owns |
| --- | --- | --- |
| L1 wire schema | `crates/braid-protocol` | `braid.v1` domain, RPC, HTTP, host and error types; TypeScript export source |
| L2 host core | `crates/braid-core` | SQLite schema and pools, host identity, credentials, blob store, turn runtime |
| L3 adapters | `crates/braid-adapters` | Codex `app-server` and Claude Code `stream-json` drivers, provider registry |
| L4 server | `crates/braid-server` | `axum` router, `/ws/rpc`, `/api`, static hosting, CSWSH and pairing enforcement |
| L5 entry | `crates/braid-cli` | headless `serve`, `pair` and `auth` commands |
| L5b desktop shell | `src-tauri` | Tauri 2 window, embedded host process, native IPC, OS keyring credentials |
| F1 bindings | `packages/protocol-ts` | generated TypeScript declarations |
| F2 client runtime | `packages/client-runtime` | per-host state store, JSON-RPC client, HTTP client, query keys |
| F3 platform | `src/platform` | environment boundary: same-origin web adapter, Tauri adapter, endpoint and window contracts |
| F4 workbench | `src/` | React app, feature views (`app`, `features/*`, `components/*`) |

## Dependency boundaries

- `braid-protocol` declares zero `braid-*` dependencies; every other crate may depend only on lower layers (`core` → protocol, `adapters` → protocol+core, `server` → protocol+core+adapters, `cli` → all four, `src-tauri` → the same four).
- `crates/*` must not declare `tauri`, `tauri-build` or `tauri-plugin-*`; the desktop shell is the only Tauri consumer and stays outside the headless crates.
- `packages/client-runtime` must not declare `react`, `react-dom` or `@tauri-apps/*`.
- `@tauri-apps/*` imports are allowed only in `src/platform/tauri-adapter.ts`.
- Under `src/features`, imports of another feature may target only `../<feature>` or `../<feature>/index`.
- No `ai`, `@ai-sdk/*` or `@vercel/ai` dependency is allowed.
- `bash scripts/verify-arch-boundaries.sh [--strict-final]` enforces all of the above; `--strict-final` also requires every layer entry file and the built `dist/`.

## Protocol discipline

- `crates/braid-protocol` is the only authority for the wire schema. Never hand-write or edit generated TypeScript under `packages/protocol-ts`; regenerate with `cargo run -p braid-protocol --bin export-ts`.
- `bash scripts/verify-protocol-ts.sh` regenerates in check mode and fails on any drift, then typechecks the generated package.
- Wire changes stay additive. Network structs tolerate missing and unknown fields, and enum strings outside the known set deserialize to `Unknown` rather than failing.
- `PROTOCOL_VERSION` and `MIN_COMPATIBLE_PROTOCOL` are both `1`; `WS_SUBPROTOCOL` is `braid.v1`. Renaming or removing a field requires a protocol version step.
- `/ws/rpc` echoes only `braid.v1` and carries a device token in `Sec-WebSocket-Protocol` (or a same-origin session cookie); query-string credentials are rejected.

## Runtime invariants

- A single serial actor owns every persisted state change: one bounded command channel, one SQLite transaction per command covering receipt, events and projections, and publication only after commit.
- `ActiveRunSupervisor` is at-most-once. Startup reconciliation converts unfinished turns to `interrupted`, cancels pending approvals, holds the thread queue and preserves queued turns before the listener binds; a turn is never replayed automatically.
- Only short idempotent side effects belong in `outbox_effects`, where `OutboxWorker` claims them under a renewable lease with bounded retries.
- `ActiveTurnBuffer` caps a turn at 4 MiB, spills tool output above 256 KiB and overflowing text to the blob store, and keeps a 64 KiB trailing window. Subscribers attach their receiver before reading the watermark, hot snapshot and pending approvals.
- SQLite uses WAL, one writer connection and four readers over the twelve tables of `crates/braid-core/migrations/0001_initial_schema.sql`. Persisted times come from `braid_core::now_ms` in epoch milliseconds; identifiers are UUIDv7.
- Device tokens are stored only as SHA-256 digests; the ephemeral local token (`BRAID_AUTH_TOKEN`) is compared in constant time and never written. Pairing codes are one-time, valid for five minutes and burned under an advisory file lock plus atomic rename.
- The default data directory is `~/.braid`; a non-loopback bind requires `--pair` or an explicit credential.

## Host entry points

- `crates/braid-cli` (`braid serve|pair|auth`) and `src-tauri` both assemble the same `braid-core` runtime and `braid-server` router; neither reimplements persistence, scheduling or the wire protocol.
- The desktop shell is `braid-desktop`: `start_local_host` opens the data directory, reconciles crashed turns, binds an ephemeral loopback listener, generates a per-process 256-bit lowercase-hex token and returns a `LocalHostEndpoint` (`host_id`, `ws_url`, `http_url`, `session_token`). The token never touches disk.
- Desktop IPC is limited to four groups: `get_local_host_endpoint`, `pick_directory`/`open_in_external_editor`, `window_control` and `update_tray_badge`; business logic stays behind the HTTP and WebSocket surfaces.
- Desktop credentials use `keyring-core` with the OS-native store (Apple Keychain, Windows Credential Manager, Linux keyutils); automated tests use the in-memory mock store to avoid keychain prompts.
- `src-tauri/tauri.conf.json` loads `../dist`; `braid serve --web-dist <dir>` hosts the same bundle. The desktop host allows only the `tauri://localhost` and `http://tauri.localhost` origins.

## Commands

| Purpose | Command |
| --- | --- |
| Rust build check | `cargo check` |
| Full Rust tests | `cargo test --locked` |
| Single crate tests | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` (same pattern for `braid-protocol`, `braid-adapters`, `braid-server`, `braid-cli`) |
| Desktop shell tests | `cargo test --manifest-path src-tauri/Cargo.toml` |
| Protocol drift | `bash scripts/verify-protocol-ts.sh` |
| Layering | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| Frontend install | `pnpm install --frozen-lockfile` |
| Frontend tests | `pnpm test` and `pnpm --filter @braid/client-runtime test` |
| Frontend bundle | `pnpm build` |
| Types and lint | `pnpm typecheck` and `pnpm lint` |
| Live CLI acceptance | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |

The live suite requires authenticated `codex` and `claude` binaries; a missing or unauthenticated CLI is a failure, never a skip. CI runs `pnpm test`, `pnpm build`, `biome check`, `cargo test --locked`, the protocol check and the strict layering check.

## Conventions

- Rust 2024 edition, MSRV 1.91, workspace dependencies declared once in the root `Cargo.toml`; a new third-party crate is added there and enabled with `workspace = true`.
- TypeScript is strict ESM managed by pnpm with a workspace catalog; formatting and linting go through Biome.
- Runtime state stays outside Git under `~/.braid`; only `.ai-workflow/plans/` is ignored workflow state.
- Documentation standards live in `.ai-workflow/AGENTS.md`; decision rationale lives in `.ai-workflow/notes/` and must stay consistent with this file.
- Every commit message is written in Chinese, including merge commits. The Conventional Commits `type(scope):` prefix stays English while the summary and any body are Chinese, and a merge commit uses a Chinese subject instead of Git's default `Merge branch ...` message. Code identifiers and proper nouns keep their original form.
