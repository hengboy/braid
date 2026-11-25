# Agent Note: Braid v2 core architecture

Status: implemented

English | [中文](2026-11-25-braid-v2-core-architecture.zh.md)

## Problem

Braid hosts several locally installed coding agents behind one workbench that is reachable from a browser tab and from a native window. The host owns long-running provider turns that stream unbounded text and tool output, persist conversation state, and expose a loopback network surface to any page the user visits.

That combination creates four conflicting demands. Memory must stay bounded while a turn streams. Persisted state and the live event stream must survive reconnects and process crashes without gaps or silent replays. Two separately compiled protocol implementations must not drift. And a browser-reachable control channel must not be usable by a hostile page.

## Decision

One Cargo workspace and one pnpm workspace hold five Rust layers and four frontend layers whose dependencies point in one direction only.

- `crates/braid-protocol` (L1) is the canonical `braid.v1` schema for domain, RPC, HTTP, host and error types. It has zero Braid dependencies, and `cargo run -p braid-protocol --bin export-ts` generates the TypeScript declarations under `packages/protocol-ts`.
- `crates/braid-core` (L2) owns SQLite persistence, host identity, device credentials, the content-addressed blob store and the turn runtime; it depends only on L1 and never names an adapter, transport or shell.
- `crates/braid-adapters` (L3) drives installed agent CLIs over their native stdio protocols and normalises them into `NormalizedAgentEvent`; it depends on L1 and L2.
- `crates/braid-server` (L4) is an `axum` transport over L1-L3: JSON-RPC on `/ws/rpc`, an authenticated HTTP data plane under `/api`, and optional static hosting of the built web client.
- `crates/braid-cli` (L5) is the headless host binary with `serve`, `pair` and `auth` subcommands; it assembles the same core and server without owning a window.
- `src-tauri` (L5b) is a thin Tauri 2 shell: it starts the same embedded server on a loopback port it chooses, holds a fresh 256-bit token in process memory, reconciles crashed turns before binding, stores credentials through `keyring-core`, exposes four native IPC groups for the endpoint, directory and editor access, window control and the tray badge, and loads the built `dist/` into its window.
- The frontend stacks generated `packages/protocol-ts` (F1) under `packages/client-runtime` (F2: per-host state, RPC and HTTP clients), under `src/platform` (F3: environment boundary), under `src/` (F4: workbench UI). `client-runtime` imports neither React nor Tauri, and every `@tauri-apps/*` import stays in `src/platform/tauri-adapter.ts`.
- `scripts/verify-arch-boundaries.sh` fails on any illegal Braid crate edge, any Tauri dependency below L5, any deep cross-feature UI import and any Vercel AI SDK dependency; `scripts/verify-protocol-ts.sh` fails when a generated binding differs from the Rust source.
- Commands and reads travel on separate channels: every state change goes through the WebSocket JSON-RPC command path into one bounded channel served by a single actor, while projection reads, blobs, health and pairing use `/api`.
- The WebSocket handshake checks the browser `Origin`, accepts a device token only through `Sec-WebSocket-Protocol` (or a same-origin session cookie), rejects any query string and echoes only `braid.v1`. Device tokens are persisted as SHA-256 digests, and a one-time pairing code with a five-minute TTL, an advisory file lock, an atomic rename and per-address backoff redeems into a hardened session cookie.
- SQLite runs in WAL mode with one writer and four reader connections over the twelve tables of `0001_initial_schema.sql`: command receipts, the event log, six projections, checkpoints, attachments, device tokens and the outbox.
- Long-lived turns are supervised at most once. `ActiveRunSupervisor` owns each live turn, and startup reconciliation turns every unfinished turn into `interrupted` in one transaction before the listener accepts a connection; only short idempotent effects enter `outbox_effects`, where `OutboxWorker` claims them under a renewable lease with a bounded retry budget.
- A running turn keeps at most 4 MiB in `ActiveTurnBuffer`, spills tool output above 256 KiB and overflowing text into the blob store, and retains a 64 KiB trailing window; a subscriber attaches its receiver before reading the watermark, hot snapshot and pending approvals, so a reconnect replays exactly the gap.
- L3 provider adapters speak each CLI's own protocol in Rust: Codex `app-server` JSON-RPC and Claude Code `stream-json`, sharing executable discovery, process-tree teardown and a streaming watchdog.
- The workbench is built once into `dist/`, which `src-tauri/tauri.conf.json` loads and `braid serve --web-dist` can host same-origin; the platform boundary resolves a loopback endpoint and native window operations for the desktop host, so no second frontend target exists.

## Alternatives considered

- One monolithic delivery that also covers worktrees, checkpoints, terminal panes, diff review and multi-host federation: declined because bundling later capabilities slows the first verified end-to-end delivery and makes write scopes unstable.
- A Node or Bun sidecar built on a vendor agent SDK for the Claude path: declined because it breaks the pure-Rust single-binary host and puts a large external runtime on the critical path; the native `stream-json` protocol covers the same behaviour.
- Running long-lived turns through the retrying outbox: declined because a crash mid-turn could silently repeat destructive tool calls; at-most-once supervision plus reconciliation to `interrupted` keeps the decision with the user.
- A desktop-only host with no headless binary: declined because a headless host enables same-origin browser pairing, real-process crash-recovery tests and CI verification without GUI automation.
- Passing the token in the WebSocket query string, or relying on the cookie alone without an `Origin` check: declined because query strings leak into logs and history, and cookie-only upgrades leave cross-site WebSocket hijacking open.
- Hand-written TypeScript wire types kept in step by review: declined because two hand-maintained definitions drift silently; the generated export with a diff check is the only reliable guarantee.
- Scraping an interactive terminal through a PTY instead of native stdio protocols: declined because rendered screen state cannot express structured approvals, token usage or provider session identity.

## Consequences

- A new provider is an L3 adapter plus capability bits; core, transports and wire types stay unchanged.
- Wire additions stay additive: unknown strings deserialize to `Unknown`, `PROTOCOL_VERSION` and `MIN_COMPATIBLE_PROTOCOL` gate peers, and a renamed or removed field is a breaking change that needs a version step.
- Persistence changes now require a migration; the twelve tables exist up front so later capabilities extend the schema instead of rebuilding it.
- The serial actor is the only writer of persisted state, so concurrency tests assert one ordered path; throughput is bounded by that actor, which is accepted for one local host.
- Crash recovery is deliberately lossy for in-flight turns: they become `interrupted` and resume only by user action, never automatically.
- The live smoke suite is opt-in through `BRAID_LIVE_CLI_SMOKE=1` and `--ignored`, and requires authenticated `codex` and `claude` binaries; a missing or unauthenticated CLI fails instead of skipping.
- Both host entries share L1-L4 and the same web bundle, so a change in persistence, scheduling or the wire schema reaches the desktop shell and the headless binary without a second implementation.
