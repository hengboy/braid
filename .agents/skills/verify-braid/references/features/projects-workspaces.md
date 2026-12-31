# Projects and workspaces

Registering local folders and Git repositories, choosing the active project, filtering grouped sidebar sections, project actions and auto-worktree policy.

## Sub-features

- remote-directory-browser: register `e2e-repo` through the Remote directories dialog.
- plain-folder-registration: register `e2e-plain` and verify the non-Git project path.
- project-filter: multi-select host/project filter, clearing filters and the hidden No Project draft space.
- composer-project-registration: add a project from the composer picker.
- project-actions: project row actions, rename/delete and auto-worktree preference.
- no-project-space: scratch draft behavior when no project is selected.

## How to get to it (user POV)

Sidebar `Add project` opens the Add project dialog; choose remote directory browsing or an existing local folder. The composer project badge opens the project picker. Hover a project row for its actions; project policies also appear in Settings → Projects.

## Driving it with verify-braid

Preconditions: signed-in sandbox and fresh artifacts.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S02`.
- Ad-hoc shortcut: `control-braid start --project e2e-repo` registers the fixture through the real Add project UI, or run `control-braid register-project e2e-repo` after `start`.
- Drive the UI yourself:
  - `control-braid new-thread --project e2e-repo`
  - `control-braid select-project e2e-repo`
  - `control-braid snapshot` and `control-braid screenshot`
  - `control-braid api /api/projects` corroborates the persisted project row.
- `register-project e2e-plain` uses the sandbox's non-Git folder.

## Gotchas

- The fixture helper requires the directory basename to equal the project name. Custom fixtures need `--project-path <dir>` whose basename matches the project name.
- The sandbox `e2e-repo` has a local bare origin with `pushInsteadOf`; pushes stay local. Never point a fixture at a shared remote.
- Auto-worktree is sticky per project in settings; restore it after a test that changes it.
- A project with no conversations is still selectable through the composer and may have no sidebar folder row yet.
- The source of truth for exact dialog steps and filter assertions is `scripts/e2e/suites/s02-projects-e2e-repo.js`.
