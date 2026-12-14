# Agent Note: No Project loose folders and per-thread workspaces

Status: implemented

English | [中文](2026-12-14-no-project-loose-workspaces.zh.md)

## Problem

The hidden No Project space used the canonical home directory as its project root and as one shared main workspace, so every new No Project thread ran directly in the operator's home. An agent that searched from its working directory could traverse Desktop, Documents, Downloads and other protected folders, which made macOS show folder-authorization dialogs attributed to Braid. Sharing one workspace also meant unrelated No Project threads saw the same files. This partially supersedes the workspace layout recorded by [Thread lifecycle, hidden No Project space and workbench interaction decisions](../architecture/2026-12-01-thread-lifecycle-and-no-project-space.md).

## Decision

- `ensure_no_project_space` uses `<data dir>/loose` as the hidden project root. It creates that directory with owner-only permissions and re-points an existing hidden project there without moving or rewriting any workspace.
- Every new No Project thread receives `<data dir>/loose/<thread_id>` as its own `main` workspace. Threads created before the change keep the shared workspace they already record, so old conversations continue in their original checkout.
- A thread delete still removes only Braid rows and leaves the loose folder on disk. No files are copied or migrated, and the hidden project still uses the existing project, workspace and listing model.
- A visible project already registered at the loose root refuses the hidden root with `invalid_state`, and the root conflict is re-checked inside the write transaction so concurrent ensures cannot insert two hidden projects.
- This changes the default working directory only. It is not a filesystem sandbox: an agent that writes an absolute path into the home directory can still trigger macOS folder authorization.

## Alternatives considered

- Keep the hidden project root on the home directory and give only new threads loose folders: declined because the project metadata would still name the home directory while its threads ran elsewhere.
- Use a `worktree` workspace for each scratch folder: declined because the folder has no Git repository, and worktree controls and managed-checkout cleanup assume one.
- Move existing No Project threads and their files into loose folders: declined because it would break the old/new split and could strand or duplicate operator files.
- Delete the loose folder with its thread: declined because scratch files are not in Git and a mistaken delete would be unrecoverable.

## Consequences

- A new No Project conversation starts in its own empty folder instead of the operator's home; an existing one stays where it was created until it is deleted.
- Loose folders and their workspace rows accumulate even after a thread is deleted, so file cleanup remains an explicit operator action rather than a side effect of deleting a conversation.
- The hidden project's root no longer names the home directory, while the hidden project remains outside every visible project listing and cannot be deleted through `project_delete`.
- Old and new No Project threads can coexist with different checkouts; code that needs a project's main workspace still finds the oldest row, so per-thread scratch work must not rely on that lookup.
