# Braid

<img src="public/braid-mark-black-1024.png" width="96" alt="Braid logo" />

[![ci](https://github.com/hengboy/braid/actions/workflows/ci.yml/badge.svg)](https://github.com/hengboy/braid/actions/workflows/ci.yml)

English | [中文](README.zh.md)

Braid is a local multi-agent workbench. One Rust host drives the coding agents already installed on
your machine, streams their turns, persists everything in a single SQLite database, and serves a
React workbench over a loopback HTTP and WebSocket surface.

- **One host, two entries.** The headless `braid` binary and the Tauri desktop shell assemble the
  same core runtime and the same HTTP/WebSocket router. Neither reimplements persistence,
  scheduling or the wire protocol.
- **Durable turns.** A turn is an at-most-once supervised actor. Text and tool output stream
  through a bounded hot buffer; committed events land in an append-only log so a reconnect replays
  exactly the gap.
- **Native provider protocols.** Codex is driven as `codex app-server` over JSON-RPC, Claude Code
  as `claude -p --output-format stream-json --input-format stream-json --verbose`. No vendor SDK
  and no PTY scraping.
- **Fail-closed network surface.** Credentials never appear in a query string: the socket must
  echo `braid.v1`, and a device token is accepted only as an `auth.<token>` subprotocol or a
  same-origin `HttpOnly` cookie. A non-loopback bind needs an explicit credential or an active
  pairing flow.

## Status

Phase one is a working minimum closed loop: register a project, create a thread, submit a message,
watch the turn stream, answer approvals, cancel or queue turns, reconnect and recover. Worktrees,
checkpoints, diff review, terminal panes and multi-host federation are not implemented yet; the
database already reserves their tables so they can be added without a schema rebuild.

## Repository layout

The workspace has one direction of dependency. A crate may depend only on lower layers, and the
frontend stacks the same way.

| Layer | Path | Owns |
| --- | --- | --- |
| L1 wire schema | `crates/braid-protocol` | `braid.v1` domain, RPC, HTTP, host and error types; the TypeScript export source |
| L2 host core | `crates/braid-core` | SQLite schema and pools, host identity, credentials, blob store, turn runtime |
| L3 adapters | `crates/braid-adapters` | Codex `app-server` and Claude Code `stream-json` drivers, provider registry |
| L4 server | `crates/braid-server` | `axum` router, `/ws/rpc`, `/api`, static hosting, Origin and pairing enforcement |
| L5 entry | `crates/braid-cli` | headless `serve`, `pair` and `auth` commands |
| L5b desktop shell | `src-tauri` | Tauri 2 window, embedded host process, native IPC, OS keyring credentials |
| F1 bindings | `packages/protocol-ts` | generated TypeScript declarations |
| F2 client runtime | `packages/client-runtime` | per-host state store, JSON-RPC client, HTTP client, query keys |
| F3 platform | `src/platform` | environment boundary: browser adapter, Tauri adapter, endpoint contracts |
| F4 workbench | `src/` | React app, feature views, shared components |

`braid-protocol` declares zero `braid-*` dependencies. `crates/*` must not declare `tauri`,
`tauri-build` or `tauri-plugin-*`; the desktop shell is the only Tauri consumer.
`packages/client-runtime` must not declare `react`, `react-dom` or `@tauri-apps/*`, and
`@tauri-apps/*` imports are allowed only in `src/platform/tauri-adapter.ts`.

## Requirements

| Tool | Version | Why |
| --- | --- | --- |
| Rust | 1.91 or newer | workspace `rust-version`; edition 2024 |
| Node.js | 26 | matches CI |
| pnpm | 10.15.0 | `packageManager` field; workspace catalog |
| `codex`, `claude` | any authenticated build | optional at runtime, required by the live suite |
| Tauri CLI | 2.x | only for building or bundling the desktop shell |

The Rust crates are the only thing you need to run the host. The frontend bundle is a static
directory that the host can serve.

## Quick start

```bash
# 1. Frontend workspace and bundle
pnpm install --frozen-lockfile
pnpm build

# 2. Run the headless host with the built workbench
cargo run -p braid-cli -- serve --web-dist dist
#   braid listening on http://127.0.0.1:7420

# 3. Mint a one-time pairing code (valid five minutes, burns on first use)
cargo run -p braid-cli -- pair
#   pairing code: <20 hex characters>

# 4. Open http://127.0.0.1:7420 and paste the code into the pairing dialog
```

Useful host options:

```bash
braid serve --bind 127.0.0.1:7421        # different port
braid serve --pair                       # mint a code at startup; permits a non-loopback bind
braid auth list                          # one JSON object per paired device
braid auth revoke <token_id>             # revoke a device
```

`pnpm dev` starts Vite on its own origin. The host accepts only same-origin or explicitly
allow-listed origins, so the UI served that way cannot open `/ws/rpc`; use `pnpm build` plus
`braid serve --web-dist dist` for a working end-to-end loop.

### Desktop shell

The desktop shell loads `../dist` through `src-tauri/tauri.conf.json`, so build the workbench first.
It starts the same embedded server on an ephemeral loopback port, generates a per-process token
that never touches disk, and registers an OS-keyring-backed secret store (`keyring-core`: Apple
Keychain, Windows Credential Manager, Linux keyutils). Automated tests use the in-memory mock store
so they never trigger a keychain prompt.

```bash
pnpm build
cargo run --manifest-path src-tauri/Cargo.toml   # dev run
cargo tauri build                                # bundle (needs the Tauri CLI)
```

## How a request flows

1. The workbench submits a JSON-RPC command over `/ws/rpc`; the frame carries a `command_id` so a
   retry is idempotent.
2. The server forwards it into one bounded channel owned by a single serial actor.
3. The actor applies the command in one SQLite transaction covering the receipt, the events and the
   projections, then publishes the committed events.
4. Subscribers resume from `last_seq` and receive the committed backlog, a hot snapshot and pending
   approvals in one ordered handshake.

Reads travel separately: projects, threads, turns, blobs, health and pairing live under `/api`.
Only `/api/health` and `/api/auth/pair` are unauthenticated.

## Data directory

Everything a host persists lives under `~/.braid` (created with owner-only permissions):

| Path | Contents |
| --- | --- |
| `braid.db` | SQLite database: receipts, event log, projections, device tokens, outbox |
| `host.json` | stable host identity (`host_id`, display name) |
| `pairing_codes.json` | hashed, expiring pairing codes plus the advisory lock file |
| `blobs/` | content-addressed attachments and spilled turn output, created on first write |
| `secret` | optional operator-supplied secret document, `0600`, read as a credential fallback |

Runtime state never enters Git. The headless host reads its credential from `BRAID_AUTH_TOKEN` for
a single run, falling back to the `secret` document; the desktop shell keeps its token in process
memory and provider credentials in the OS keyring.

## Development commands

| Purpose | Command |
| --- | --- |
| Rust build check | `cargo check` |
| Full Rust tests | `cargo test --locked` |
| One crate's tests | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` |
| Desktop shell tests | `cargo test --manifest-path src-tauri/Cargo.toml` |
| Frontend tests | `pnpm test` |
| Client runtime tests | `pnpm --filter @braid/client-runtime test` |
| Types | `pnpm typecheck` |
| Lint and format | `pnpm lint` (Biome) |
| Frontend bundle | `pnpm build` |
| Protocol drift | `bash scripts/verify-protocol-ts.sh` |
| Layering | `bash scripts/verify-arch-boundaries.sh` |
| Layering plus final target | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| Live CLI acceptance | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |

`--strict-final` additionally requires every layer entry file and a built `dist/`, so run
`pnpm build` first. The live suite requires authenticated `codex` and `claude` binaries; a missing
or unauthenticated CLI is a failure, never a skip. CI runs the frontend tests, the bundle, Biome,
`cargo test --locked`, the desktop shell tests, the protocol check and the strict layering check.

## Rules that keep the layers sound

**The protocol has one authority.** `crates/braid-protocol` defines every wire type. Never edit
`packages/protocol-ts` by hand; regenerate it:

```bash
cargo run -p braid-protocol --bin export-ts    # write
bash scripts/verify-protocol-ts.sh             # check for drift, then typecheck
```

Wire changes stay additive. Network structs tolerate missing and unknown fields, and an enum string
outside the known set deserializes to `Unknown` instead of failing. Renaming or removing a field is
a breaking change and needs a protocol version step; `PROTOCOL_VERSION` and
`MIN_COMPATIBLE_PROTOCOL` gate peers, and `WS_SUBPROTOCOL` is `braid.v1`.

**One writer owns persisted state.** A single serial actor applies every state change in one
transaction. Long-lived turns are supervised at most once: startup reconciliation converts
unfinished turns to `interrupted` before the listener binds, cancels pending approvals, holds the
thread queue and never replays a turn automatically. Only short idempotent side effects belong in
`outbox_effects`, claimed under a renewable lease with bounded retries.

**Memory stays bounded.** `ActiveTurnBuffer` caps a turn at 4 MiB, spills tool output above 256 KiB
and overflowing text to the blob store, and keeps a 64 KiB trailing window.

**The transport does not own state.** `braid-server` translates core APIs into the wire contract and
enforces Origin, subprotocol token, pairing and fail-closed binding. Business logic stays behind the
HTTP and WebSocket surfaces; the desktop IPC surface is limited to the endpoint, directory and
editor access, window control and the tray badge.

## Extension recipes

| Goal | Touch |
| --- | --- |
| Add a provider | implement `ProviderAdapter` in `crates/braid-adapters`, register it in `AdapterRegistry`; core, transports and wire types stay unchanged |
| Add a wire type or field | edit `crates/braid-protocol`, regenerate the TypeScript bindings, keep the change additive |
| Add a command | add it to `Command` in `crates/braid-protocol/src/rpc.rs`, handle it in `crates/braid-server/src/ws_rpc.rs`, apply it in the core runtime actor |
| Add a read endpoint | add the DTO to `crates/braid-protocol/src/http.rs` and the handler in `crates/braid-server/src/api_*.rs`, then wire it into the protected router |
| Add a UI feature | add a directory under `src/features/`; import another feature only through `../<feature>` or its `index` barrel, and keep environment behavior in `src/platform` |
| Change persistence | add a migration under `crates/braid-core/migrations/`; never edit an applied migration |

## Known phase-one boundaries

- `supports_pty`, `supports_paginated_diff`, `supports_attachments` and `supports_sdk_bridge` are
  reported `false`; the corresponding tables and DTOs exist ahead of the features.
- Provider probes have a startup budget of four seconds; a slow probe continues in the background
  and the descriptor refreshes later.
- Crash recovery is deliberately lossy for in-flight turns: they become `interrupted` and resume
  only by explicit user action.
- `src-tauri/gen/` is generated at build time and is not tracked.

## Documentation map

| File | Purpose |
| --- | --- |
| `MEMORY.md` | current architecture, invariants, commands and conventions — read this before changing behavior |
| `.ai-workflow/AGENTS.md` | workflow contract for agents working in this repository |
| `.ai-workflow/index/navigation.md` | feature catalog with entry points and responsibilities |
| `.ai-workflow/notes/implemented/` | decision records with rationale and rejected alternatives |

## License

MIT. The workspace `Cargo.toml` declares `license = "MIT"`; the repository does not yet ship a
`LICENSE` file.
