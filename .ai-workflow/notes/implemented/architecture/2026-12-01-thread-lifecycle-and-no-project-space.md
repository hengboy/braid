# Agent Note: Thread lifecycle, hidden No Project space and workbench interaction decisions

Status: implemented

English | [中文](2026-12-01-thread-lifecycle-and-no-project-space.zh.md)

## Problem

The workbench could not express two everyday states of a conversation. A thread that was finished but worth keeping stayed among a project's active threads, and work that belonged to no repository had to be parked inside a real project, where it polluted that project's listings, checkpoints and pull-request reads. Deleting a thread or a project had no durable, guarded path at all, so an operator could neither retire old work nor remove a mistaken registration without reaching into SQLite. At the same time the sidebar offered no way to register a project from the place where a conversation starts, its rows had no secondary actions, and assistant answers rendered as flat text that lost tables, lists and links. Those gaps had to close without giving the host authority over the operator's files and without letting provider output inject markup into the workbench.

## Decision

Thread and project lifecycle are explicit, additive and guarded, and "no project" is a hidden project rather than a nullable owner.

- Migration `0005_hidden_projects_and_thread_archives.sql` adds the defaulted `proj_projects.hidden` flag and the nullable `proj_threads.archived_at` marker. Both are additive, so an older build keeps reading its own rows.
- The hidden No Project space has the fixed id `no-project` (`NO_PROJECT_ID`). `POST /api/no-project` ensures it and `GET /api/no-project` reads it. Its single main workspace is the canonical home directory when no registered project owns that root; otherwise a `Braid Scratch` directory beside the home directory is created and used. A host that reports no resolvable home, a home that is not a directory, or a pair of candidate roots that are both already registered fails closed with `invalid_state`, and the root conflict is re-checked inside the write transaction so two concurrent ensures cannot both insert one.
- Visible project listings exclude the hidden row. A thread in the hidden space always binds the main workspace, attaches no workspace watcher, captures no checkpoint and schedules no pull-request sync, because its root is shared scratch rather than a repository checkout.
- `thread_archive` stamps `proj_threads.archived_at` and publishes `thread_updated`; `thread_unarchive` clears it; `thread_delete` removes only the thread's Braid rows — turns, approvals, checkpoints and pull-request rows — and publishes `thread_deleted`. Each command rejects a thread with a queued, preparing, running or approval-waiting turn. Archived rows leave the project and recent-thread listings, while `GET /api/archived-threads` lists them newest first across projects and a direct thread read still returns one.
- `project_delete` rejects the hidden space, any queued, preparing, running or approval-waiting turn and any workspace with a running terminal session. On success it cancels the project's pending Quick Action approvals in the same transaction, publishing `action_approval_resolved` summary events, closes provider sessions best-effort, removes only Braid rows and publishes `project_deleted`. It never deletes files on disk.
- The desktop shell adds `reveal_in_file_manager`, a shell-free reveal of a canonical path behind the same allowed-root, data-directory and control-character checks as the editor launch.
- The model cascade keeps one fixed panel height with three independently scrolling columns; agent rows carry larger real inline Codex, Claude and OpenCode brand marks with brand-aware title-case names, model rows keep two-line labels with the full text in `title`, each agent's model list and the `Favorites` list sort models case-insensitively with numeric awareness and collapse repeated model ids, a qualified OpenCode model row shows its upstream route as its second line, and switching the active agent resets the `Models` column scroll to the top. Assistant output renders GitHub-flavored Markdown through `react-markdown` and `remark-gfm`, backslash-escapes line-leading raw-HTML block openers outside fenced code so CommonMark cannot swallow the following Markdown, leaves raw markup unrendered as inert text because no raw-HTML plugin is configured, and keeps only `http`, `https`, `mailto`, relative/anchor and `braid-ctx` links navigable. The composer project control registers a project from a directory, using the native picker on a local desktop host and the host directory browser or manual entry otherwise, and offers a separated `No Project` choice. Thread and project rows reveal sibling hover/focus controls with grouped Base UI menus for archive, rename, delete, copy, project settings and reveal. One collapsible global `Archived` group sits below projects and `No Project` and above the Settings footer, `Project Settings` focuses the chosen project card, and agents show inline SVG brand marks in the picker and a labeled mark plus model name, without provider display-name text, in the selected-model trigger.

## Alternatives considered

- Making a thread's project ownership nullable instead of adding a hidden project row: declined because every listing, checkpoint, watcher, permission and registration path would then need a second ownership shape, while a hidden project reuses the existing project and workspace model unchanged.
- A visible built-in "No Project" entry in the ordinary project list: declined because it would mix scratch work with registered repositories and could be renamed or deleted like a real project.
- Deleting a project's or thread's files automatically when its rows are removed: declined because Braid does not own those directories and a mistaken delete would be unrecoverable; deleting rows only keeps the operator's work intact.
- A hand-written Markdown renderer or rendering raw provider HTML: declined because a partial parser drifts from GitHub semantics and raw HTML in provider output is an injection path.
- Remote logo assets or provider display names in the model trigger: declined because remote images contradict the offline content policy and provider text crowds the trigger; inline SVG marks keep branding local and compact.

## Consequences

- Lifecycle is additive and reversible: an older build ignores the new columns and routes, and removing the feature needs no data migration beyond the unused columns staying harmless.
- Deleting a thread or project removes only Braid rows; the operator's files remain on disk, so cleanup of the working tree stays a separate, explicit action.
- Archiving is a marker, not a deletion: an archived thread keeps its turns and checkpoints and is still readable directly, while it leaves the listings that drive active work.
- Hidden-space work is isolated but persistent: it survives restarts, stays out of every visible listing, cannot be deleted through `project_delete`, and never produces checkpoints or pull-request reads against the shared scratch root.
- Guarded transitions fail closed: a busy thread or project is rejected with `invalid_state` instead of silently losing queued or running work, and a project delete also cancels its pending Quick Action approvals so no approval points at a removed project.
- Assistant Markdown is inert: raw HTML never renders and an unsupported link scheme stays as plain text, so provider output cannot navigate or execute in the workbench origin.
- The sidebar trades permanent chrome for hover and focus affordances, so the controls must stay reachable by keyboard and a destructive action always confirms.
- No Project is a context, not a repository: it needs no registration, cannot be a Git checkout, and the model cascade, composer and All archived group treat it like any other selectable context.
- The sidebar navigation and read surfaces layered over these lifecycle decisions are recorded by the [thread inbox feature note](../feature/2026-12-02-thread-inbox-sidebar-and-update-surfaces.md); the lifecycle, hidden No Project and workbench decisions in this record remain current.
