# Approvals, questions and errors

Human-in-the-loop blocks that pause a turn, plus failed-turn surfaces across the conversation, sidebar and review pane.

## Sub-features

- tool-approval: a tool approval card blocks the turn until approved or rejected.
- structured-question: a two-step question panel is answered one step at a time.
- permissions-and-elicitation: `item/permissions/requestApproval` and MCP elicitation cards are both answerable.
- failed-turn-surfaces: an `auth_error` or failed turn shows on the message card, the sidebar row and the review surface.

## How to get to it (user POV)

Send a prompt that triggers a gated tool or question. The pending card appears inline in the timeline; approve, reject or answer it through its buttons. Failed turns surface on the same card and as a sidebar/review indicator.

## Driving it with verify-braid

Preconditions: signed-in sandbox with `e2e-repo`; deterministic fake provider scripts drive each HITL case.

- Exact deterministic coverage: `node scripts/verify-braid/control-braid.mjs suite --suite S06`.
- Ad-hoc inspection while a turn is waiting:
  - `control-braid snapshot` shows the inline approval/question card.
  - `control-braid click --role button --name "<visible action>"` answers it.
  - `control-braid screenshot` captures the card before and after the action.
  - `control-braid wait-settle` does not settle while an approval blocks the turn; use `snapshot` to see the waiting state.
- The scripted prompts, card labels and error fixtures are in `scripts/e2e/suites/s06-hitl-approvals-errors.js`.

## Gotchas

- A turn waiting for approval is not idle. `wait-thread-idle` will time out until the card is answered; use `snapshot`/`wait-text` to detect the block.
- Approving a destructive tool is a real side effect in some fixtures. Read the card before clicking; cancel or reject in read-only sweeps.
- Approval cards are driven by deterministic provider events; a plain message prompt cannot reproduce every card. Use the suite's prompt fixture.
- Failed-turn indicators are intentionally duplicated (card, sidebar, review); verifying only the card misses the other surfaces.
- Question panels can require two sequential answers before the turn resumes.
