# Composer and session

The prompt input surface: agent/model/effort selection, draft branch and isolated worktree choice, text input primitives, slash skills/commands, attachments, local permissions and prompt history.

## Sub-features

- agent-model-effort-cascade: one-panel agent/model/effort picker keeps stable height and applies the selection.
- branch-picker: draft branch selection and Isolated Worktree toggle.
- composer-input: newline continuation, draft recovery after reload, slash skill/command pills, attachments.
- local-permissions: Supervised permission popover survives a reload.
- prompt-history: Up arrow in the composer recalls prior user prompts.
- submit: Send control or the configured submit chord commits the turn.

## How to get to it (user POV)

Open a new thread or existing thread; the composer sits at the bottom of the session panel. Click the model pill (`#composer-model`) for the cascade, `Branch` for the branch picker, type `/` for skills/commands or `@` for mentions, attach files with the paperclip, and open `Local Permissions` for the permission popover.

## Driving it with verify-braid

Preconditions: signed-in sandbox, `e2e-repo` registered and selected.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S03`.
- Ad-hoc flow:
  - `control-braid start --project e2e-repo`
  - `control-braid new-thread --project e2e-repo`
  - `control-braid snapshot` to find live model/branch/attachment controls
  - `control-braid send "hello from verify-braid"`
  - `control-braid wait-settle`, then `control-braid screenshot`
  - `control-braid reload` and `control-braid snapshot` to check draft/permission persistence.
- For exact selectors, see `scripts/e2e/suites/s03-composer-session.js` and the shared helpers in `scripts/e2e/helpers.js`.

## Gotchas

- Mode cycling, prompt history and slash completion need focus inside the composer; a prior click on Settings or the sidebar can steal it.
- Mention and attachment menus are asynchronous; snapshot the live rows before selecting one.
- Model/agent options depend on provider catalog and account state; the deterministic suites use the Codex fixture explicitly.
- OS drag-and-drop of files is manual. Use the attach control or `upload-image`/`add-context` equivalents in suites and record native drag as a gap.
- A reload is the persistence proof for draft text and Local Permissions; an immediate snapshot alone does not prove persistence.
