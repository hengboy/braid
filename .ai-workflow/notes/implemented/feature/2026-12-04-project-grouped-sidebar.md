# Agent Note: Project-grouped sidebar and fixed Archived footer

Status: implemented

English | [中文](2026-12-04-project-grouped-sidebar.zh.md)

## Problem

The sidebar offered two arrangements — a flat cross-project inbox and a project-folder view — plus a Working shelf toggle, so the same conversation appeared as a status group or under a project depending on a stored display preference. Rows repeated the project name and an Archived label, Pinned and Working sections competed with project structure, and the Archived disclosure scrolled with the list and sat below it, so its header moved and pushed content. The operator asked for one predictable project map: group conversations by project, keep the No Project space, let the project name itself expand or collapse the group, simplify rows to title and status, and pin Archived to the bottom just above the footer action row with its chevron at the trailing edge.

## Decision

The sidebar now has one project-grouped navigation surface; `src/features/thread/thread-sections.ts` exports `buildProjectGroups` and returns `ProjectGroups` (`groups`, `snoozed`, `archived`), one `ProjectGroup` per visible project in the host's display order. Archived wins over a future snooze, snoozed threads leave their project for one global Snoozed section inside the scrollable area, No Project sorts last and appears only while it owns a listed thread, and every group plus both global lists order rows newest first by `updated_at`. A project with no listed conversation keeps its header and one empty-state line; a host with no projects and no threads renders one empty-state line.

Each project header is a button with a compact `text-xs` project name, a decorative height-matched `Folder` icon before it and the highest-priority status dot, carries no trailing thread count, and exposes `aria-expanded`. The Archived chevron stays trailing, and the section header above the project list has its own collapse toggle with a disclosure chevron and a hover- and focus-revealed `FolderPlus` add control whose collapse hides only the project list, so search results and the fixed Archived footer stay usable. Clicking a collapsed header makes that project the New Thread and composer target before expanding; clicking an expanded header only collapses it, and no header click opens a conversation, while a hover- and focus-revealed `New Thread` icon on each project row and on the visible No Project group creates a thread in that exact project without changing the group's expansion. The dedicated sidebar-top `New Thread` menu, the initial-page button and the collapsed-rail button are gone; the project-row icon, the command palette `New thread` entry and the Branch menu options carry that action. That removal of the three entry points is carried forward in [Window drag regions, composer host control, fresh-draft defaults and agent brand marks](2026-12-08-window-drag-composer-host-defaults-and-logos.md), which keeps the surviving project-row, palette and Branch paths.

Rows show the title, status dot, relative activity and a Snoozed marker only, with the title as the accessible name; the project chip, the Archived badge and the archived-row fallback label are gone. Pin, snooze, wake, archive/unarchive, rename, copy, delete, selection, context menus and drag remain available through row actions and menus.

Archived is a fixed section outside the scrollable list, immediately above the footer action row: its header keeps the count on the left and the trailing chevron, starts expanded, and opens rows above itself inside a bounded scroll; `ARCHIVED_INITIAL_COUNT` 10 rows appear first and `ARCHIVED_PAGE_SIZE` 25 more per Show more through `nextArchivedCount`, a collapse/expand cycle preserves the revealed count, an empty archive keeps the header usable, and the section still accepts archive drops. An active search or project filter replaces the scrollable groups while the Archived header stays fixed and the filter still narrows the live Archived projection; search results keep their project, match-kind and archived labels.

`SidebarViewMenu`, `sidebar.mode`, `sidebar.workingShelf` and the exported `SidebarPreferences` are removed. A stored `sidebar` group is treated as unknown, ignored and dropped on the next preference write, while `layout`, `drawer`, `diff`, `favoriteModels`, `followUpBehavior` and `composerDefaults` survive unchanged.

## Alternatives considered

- Keep an optional inbox beside the project grouping: declined because a stored Inbox preference would still show the old flat list and rows would keep contradicting the simplified-row decision.
- Render the expanded Archived list as an overlay or popover: declined because it would cover project content and complicate keyboard, selection and drag behavior; the chosen section grows upward inside a bounded scroll.
- Sort projects alphabetically: declined because the host's project display order is an existing stable behavior, and the request asked for grouping by project name, not reordering by it.
- Keep `SidebarPreferences` in storage but ignore it in the UI: declined because it would leave misleading persisted state and dead preference plumbing.

## Consequences

- Cross-project retrieval moves to search: archived rows keep their project, match-kind and archived labels there, and the flat always-visible cross-project row list is gone.
- Pinning stays a durable row action, and pinned threads simply remain in their project group; there is no Pinned section or drag-to-Pinned target, while drag to Archived and composer references still work.
- Arrangement data in SQLite is untouched: `pinned_at`, `snoozed_until` and `archived_at` keep their meaning, and the wire and server contracts do not change.
- The sidebar drops the `sidebar` preference group; a user who stored it is not prompted to choose anything, and every other preference group keeps its value.
- Rollback restores the previous two-arrangement interface and store API, but a preference dropped while this change was active is gone, so a reverted user chooses a view again; no conversations, projects or arrangement values are lost.
- The fixed Archived footer keeps its own viewport-relative bounded scroll, so a long archive cannot squeeze the project list to nothing or push the header below the footer.