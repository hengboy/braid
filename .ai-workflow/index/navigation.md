# Feature navigation

| Feature | Owner | Entry | Responsibility | Locate |
| --- | --- | --- | --- | --- |
| protocol | backend | crates/braid-protocol/src/lib.rs | Defines every wire type once, generates the TypeScript copy and fails the build on binding drift. | ai-workflow context locate --feature protocol --verify |
| core-runtime | backend | crates/braid-core/src/lib.rs | Owns every persisted state change through one serial actor, at-most-once turn supervision, durable terminal turn outputs | ai-workflow context locate --feature core-runtime --verify |
| adapters | backend | crates/braid-adapters/src/lib.rs | Drives Codex app-server and Claude Code stream-json over stdio, supervises subprocesses with a staged watchdog and norma | ai-workflow context locate --feature adapters --verify |
| server | backend | crates/braid-server/src/lib.rs | Serves the wire protocol without owning state, and enforces Origin, dual token-or-cookie authentication, pairing and fai | ai-workflow context locate --feature server --verify |
| cli | backend | crates/braid-cli/src/main.rs | Serves the host without a window and mints or revokes device credentials from the same data directory. | ai-workflow context locate --feature cli --verify |
| desktop-shell | backend | src-tauri/src/lib.rs | Runs the embedded host on a loopback port, holds its in-memory token, loads the built workbench and exposes only native  | ai-workflow context locate --feature desktop-shell --verify |
| client-runtime | frontend | packages/client-runtime/src/index.ts | Keeps per-host state isolated, applies committed events in sequence and resynchronises gaps without importing React or T | ai-workflow context locate --feature client-runtime --verify |
| workbench-ui | frontend | src/main.tsx | Renders projects, threads, streaming turns and approval cards, and confines environment-specific behavior behind the pla | ai-workflow context locate --feature workbench-ui --verify |
| verification | backend | scripts/verify.js | Runs every declared check through one registry-driven entry with fast and full tiers, required-check and wiring validati | ai-workflow context locate --feature verification --verify |
