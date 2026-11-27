# Feature navigation

| Feature | Owner | Entry | Responsibility | Locate |
| --- | --- | --- | --- | --- |
| protocol | backend | crates/braid-protocol/src/lib.rs | Defines every wire type once, generates the TypeScript copy and fails the build on binding drift. | ai-workflow context locate --feature protocol --verify |
| core-runtime | backend | crates/braid-core/src/lib.rs | Owns every persisted state change through one serial actor, at-most-once turn supervision, durable terminal turn outputs | ai-workflow context locate --feature core-runtime --verify |
| adapters | backend | crates/braid-adapters/src/lib.rs | Drives Codex app-server and Claude Code stream-json over stdio, supervises subprocesses with a staged watchdog and norma | ai-workflow context locate --feature adapters --verify |
| git-worktree | backend | crates/braid-git/src/lib.rs | Creates and removes managed worktrees, captures and restores temporary-index checkpoints, computes paginated diffs and w | ai-workflow context locate --feature git-worktree --verify |
| pty-terminal | backend | crates/braid-pty/src/lib.rs | Runs repository Quick Actions in bounded terminal sessions, coalesces their output and retains a replay buffer after exi | ai-workflow context locate --feature pty-terminal --verify |
| server | backend | crates/braid-server/src/lib.rs | Serves the wire protocol without owning state, isolates RPC, terminal, diff and attachment channels, and enforces Origin | ai-workflow context locate --feature server --verify |
| cli | backend | crates/braid-cli/src/main.rs | Serves the host without a window and mints or revokes device credentials from the same data directory. | ai-workflow context locate --feature cli --verify |
| desktop-shell | backend | src-tauri/src/lib.rs | Runs the embedded host on a loopback port, holds its in-memory token, guards exit while a turn or terminal is live, load | ai-workflow context locate --feature desktop-shell --verify |
| client-runtime | frontend | packages/client-runtime/src/index.ts | Keeps per-host state isolated, applies committed events in sequence, resynchronises gaps and exposes the PTY socket clie | ai-workflow context locate --feature client-runtime --verify |
| workbench-ui | frontend | src/main.tsx | Renders projects, threads, the virtualized timeline, the queue bar and the review drawer, and confines environment-speci | ai-workflow context locate --feature workbench-ui --verify |
| verification | backend | scripts/verify.js | Runs every declared check through one registry-driven entry with fast and full tiers, required-check and wiring validati | ai-workflow context locate --feature verification --verify |
