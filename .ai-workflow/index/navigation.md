# Feature navigation

| Feature | Owner | Entry | Responsibility | Locate |
| --- | --- | --- | --- | --- |
| protocol | backend | crates/braid-protocol/src/lib.rs | Defines every wire type once, generates the TypeScript copy and fails the build on binding drift. | ai-workflow context locate --feature protocol --verify |
| core-runtime | backend | crates/braid-core/src/lib.rs | Owns every persisted state change through one serial actor, at-most-once turn supervision, durable terminal turn outputs | ai-workflow context locate --feature core-runtime --verify |
| adapters | backend | crates/braid-adapters/src/lib.rs | Drives Codex app-server, Claude Code stream-json, OpenCode v2 HTTP and server-sent events, generic Agent Client Protocol | ai-workflow context locate --feature adapters --verify |
| git-worktree | backend | crates/braid-git/src/lib.rs | Creates and removes digest-identified managed worktrees, captures temporary-index checkpoints, restores the working tree | ai-workflow context locate --feature git-worktree --verify |
| pty-terminal | backend | crates/braid-pty/src/lib.rs | Runs bounded interactive and Quick Action terminal sessions, coalesces their output, retains a replay buffer after exit  | ai-workflow context locate --feature pty-terminal --verify |
| server | backend | crates/braid-server/src/lib.rs | Serves the wire protocol without owning state, isolates RPC, terminal, diff, attachment, federation, filesystem, confine | ai-workflow context locate --feature server --verify |
| cli | backend | crates/braid-cli/src/main.rs | Serves the host without a window, embeds the built web client, administers registry tools, boots the loopback-only local | ai-workflow context locate --feature cli --verify |
| desktop-shell | backend | src-tauri/src/lib.rs | Runs the embedded host on a loopback port, holds its in-memory token, owns the registry that administers federated peers | ai-workflow context locate --feature desktop-shell --verify |
| client-runtime | frontend | packages/client-runtime/src/index.ts | Keeps per-host state isolated and live across thread, workspace, attachment, checkpoint and subagent events, reads recen | ai-workflow context locate --feature client-runtime --verify |
| workbench-ui | frontend | src/main.tsx | Renders projects, thread inbox and folder sidebar with durable arrangement, bounded navigation history, search and filte | ai-workflow context locate --feature workbench-ui --verify |
| verification | backend | scripts/verify.js | Runs every declared check through one registry-driven entry with fast and full tiers, required-check and wiring validati | ai-workflow context locate --feature verification --verify |
| sidebar-inbox | frontend | src/features/thread/thread-sections.ts | Classifies every thread into one Pinned/Active/Working/Snoozed/Settled section with the documented precedence, renders i | ai-workflow context locate --feature sidebar-inbox --verify |
| sidebar-tools | frontend | src/features/tools/index.ts | Renders the footer-opened Usage, Pull requests and Issues pages into the workspace pane, resolves Usage project labels a | ai-workflow context locate --feature sidebar-tools --verify |
| update-surfaces | frontend | src/features/host-status/useUpdateCenter.ts | Checks and starts the compiled provider commands behind exact-command digest confirmation, polls one bounded host-wide j | ai-workflow context locate --feature update-surfaces --verify |
| sidecar-sdk-bridge | backend | sidecars/sdk-bridge/package.json | Adapts the Claude Agent SDK to Braid's newline-delimited turn protocol, streams its native child subagent blocks, keeps  | ai-workflow context locate --feature sidecar-sdk-bridge --verify |
