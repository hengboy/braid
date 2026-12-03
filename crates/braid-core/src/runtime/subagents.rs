//! Subagent projection helpers: bounded item text and a gap-safe item cursor.
//!
//! A provider-native child streams evidence through the same serial actor that owns its parent
//! turn, so the projection only has to bound one item and advance a per-run cursor; the durable
//! ordering itself lives in `proj_subagent_items`.

use braid_protocol::domain::{SubagentRun, SubagentStatus};
use sqlx::{Sqlite, Transaction};

use crate::error::CoreError;
use crate::storage::Storage;

/// Largest item text kept inline in a row, a snapshot or a delta.
pub const SUBAGENT_ITEM_INLINE_CAP: usize = 16 * 1024;

/// Bound `text` to [`SUBAGENT_ITEM_INLINE_CAP`], reporting whether anything was dropped.
///
/// The cut always lands on a UTF-8 boundary, so a multi-byte character is never split. The caller
/// stores the complete text in the blob store and keeps its digest beside the bounded preview.
pub fn bounded_item_text(text: &str) -> (String, bool) {
    if text.len() <= SUBAGENT_ITEM_INLINE_CAP {
        return (text.to_owned(), false);
    }
    let mut end = SUBAGENT_ITEM_INLINE_CAP;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

/// Per-run cursor that allocates the next ordinal and monotonic sequence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubagentCursor {
    next_ordinal: i64,
    last_sequence: i64,
}

impl SubagentCursor {
    /// Resume a cursor from the counts persisted on a row.
    pub fn resume(item_count: i64, last_sequence: i64) -> Self {
        Self {
            next_ordinal: item_count.max(0),
            last_sequence: last_sequence.max(0),
        }
    }

    /// Allocate the next `(ordinal, sequence)` and advance the cursor.
    pub fn advance(&mut self) -> (i64, i64) {
        let ordinal = self.next_ordinal;
        self.next_ordinal += 1;
        self.last_sequence += 1;
        (ordinal, self.last_sequence)
    }

    /// Number of items this cursor has allocated.
    pub fn item_count(&self) -> i64 {
        self.next_ordinal
    }

    /// Highest sequence this cursor has allocated.
    pub fn last_sequence(&self) -> i64 {
        self.last_sequence
    }
}

/// Whether a run has already reached a terminal state.
pub fn run_is_terminal(status: SubagentStatus) -> bool {
    matches!(
        status,
        SubagentStatus::Completed | SubagentStatus::Failed | SubagentStatus::Cancelled
    )
}

/// Closes every still-running child run of one turn inside the caller's transaction.
///
/// The run rows are updated to `status` with a finish time and a cleared progress cursor, and the
/// updated runs are returned so the caller can commit the matching `subagent_completed` event in the
/// same transaction. An already terminal run is left untouched, so a child outcome the provider
/// reported is never rewritten.
pub(crate) async fn close_turn_child_runs(
    transaction: &mut Transaction<'_, Sqlite>,
    turn_id: &str,
    status: SubagentStatus,
    now: i64,
) -> Result<Vec<SubagentRun>, CoreError> {
    let runs = Storage::list_nonterminal_subagents_for_turn_in_tx(transaction, turn_id).await?;
    let mut closed = Vec::with_capacity(runs.len());
    for mut run in runs {
        run.status = status;
        run.progress = None;
        run.finished_at = Some(now);
        Storage::update_subagent_run_in_tx(transaction, &run).await?;
        closed.push(run);
    }
    Ok(closed)
}

#[cfg(test)]
mod tests {
    use super::{SubagentCursor, bounded_item_text};

    #[test]
    fn bounded_text_cuts_on_a_character_boundary() {
        let (text, truncated) = bounded_item_text("ok");
        assert_eq!(text, "ok");
        assert!(!truncated);

        let long = "é".repeat(super::SUBAGENT_ITEM_INLINE_CAP);
        let (text, truncated) = bounded_item_text(&long);
        assert!(truncated);
        assert!(text.len() <= super::SUBAGENT_ITEM_INLINE_CAP);
        assert!(long.starts_with(&text));
    }

    #[test]
    fn cursor_allocates_strictly_increasing_sequences() {
        let mut cursor = SubagentCursor::resume(2, 5);
        assert_eq!(cursor.advance(), (2, 6));
        assert_eq!(cursor.advance(), (3, 7));
        assert_eq!(cursor.item_count(), 4);
        assert_eq!(cursor.last_sequence(), 7);
    }
}
