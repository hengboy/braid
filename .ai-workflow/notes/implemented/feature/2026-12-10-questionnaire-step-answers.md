# Questionnaire: step-wise numbered answers and a user-bubble history

## Context

A pending `user_input_question` used to render every field at once as a form with the options in a
wrapping row of buttons, plus a separate answer component at the top carrying the resolved history.
The reader reported the styling as ugly, and a multi-question request made it hard to see which
question was current.

## Decision

- Questions are answered one step at a time: only the current question renders, with a
  `Question N of M` step label; `Next`/`Submit` stays disabled until the current required question
  is answered, and `Back` returns to the previous step with its answer intact. The answers are
  submitted together in question order once the last one is answered, keeping the existing
  `answer`/`answers`/`answers_grouped` wire shape unchanged.
- Each offered option owns one row with its `1, 2, 3…` ordinal on the left and its label plus the
  provider's description on the right. Exactly one option is Recommended: an explicit
  `recommended`/`isRecommended`/`preferred`/`default` mark wins, and the first option is the
  recommendation when the payload names none.
- The last row of every question is that question's custom-answer row, with the ordinal
  continuing the list. It is the question's "other" answer: typing clears the picked options and
  picking an option clears the input. A provider that sets `isOther: false` beside real options
  hides the row; a question with no options keeps the input row, which is the only way to answer it.
- A resolved question no longer appears in the separate answer component at the top. It renders in
  the timeline as the reader's own user bubble (`data-message-author="user"`,
  `data-question-reply`), with the question text as a muted line above the reply. The bubble ends its
  turn, below the turn's assistant output, and a running turn's reply follows that turn's live output
  in its own row, so the answer stays where the reader submitted it and never moves when the turn
  completes.

## Consequences

- The panel reads as a conversation rather than a form, and a multi-question request makes the
  progression explicit.
- The approval inbox reuses the same `QuestionnaireFields`, so both entry points behave alike.
- History is no longer collapsible; the answer stays visible and relies on the existing user-bubble
  layout instead of a dedicated disclosure control.
