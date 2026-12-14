//! Window coalescing for the text deltas of a delegated child session.
//!
//! A provider streams reasoning and message text as tiny deltas. Publishing each delta as its own
//! `subagent_delta` item would insert one row and one server event per token, so consecutive deltas
//! of the same `(subagent_id, kind)` pair are concatenated and published as one item once the batch
//! reaches its byte budget, its time window, or a boundary: another kind, a tool item, the child's
//! terminal, the turn's terminal or the end of the stream.

use std::time::{Duration, Instant};

use braid_protocol::domain::SubagentItemKind;

/// Longest a buffered batch waits for more deltas of the same run and kind.
pub const TEXT_WINDOW: Duration = Duration::from_millis(50);

/// Byte size that publishes a buffered batch immediately.
pub const TEXT_BATCH_BYTES: usize = 1024;

/// One buffered batch ready for publication.
#[derive(Debug, PartialEq, Eq)]
pub struct TextBatch {
    pub subagent_id: String,
    pub kind: SubagentItemKind,
    pub text: String,
}

/// Consecutive text deltas of one `(subagent_id, kind)` pair.
#[derive(Default)]
pub struct TextBuffer {
    key: Option<(String, SubagentItemKind)>,
    text: String,
    /// When the first delta of the buffered batch entered, so the window is bounded from it.
    opened: Option<Instant>,
}

impl TextBuffer {
    /// Appends one delta, returning the previous batch when the delta belongs to another run/kind.
    pub fn push(
        &mut self,
        subagent_id: &str,
        kind: SubagentItemKind,
        text: &str,
    ) -> Option<TextBatch> {
        let same = self
            .key
            .as_ref()
            .is_some_and(|(buffered_id, buffered_kind)| {
                buffered_id == subagent_id && *buffered_kind == kind
            });
        let previous = if same { None } else { self.take() };
        if !same {
            self.key = Some((subagent_id.to_owned(), kind));
            self.opened = Some(Instant::now());
        }
        self.text.push_str(text);
        previous
    }

    /// Takes the buffered batch once it reached [`TEXT_BATCH_BYTES`].
    pub fn take_full(&mut self) -> Option<TextBatch> {
        if self.text.len() < TEXT_BATCH_BYTES {
            return None;
        }
        self.take()
    }

    /// Takes the buffered batch, clearing the buffer.
    pub fn take(&mut self) -> Option<TextBatch> {
        let (subagent_id, kind) = self.key.take()?;
        self.opened = None;
        Some(TextBatch {
            subagent_id,
            kind,
            text: std::mem::take(&mut self.text),
        })
    }

    /// Deadline at which the buffered batch must be published, absent while it is empty.
    pub fn deadline(&self) -> Option<Instant> {
        self.opened.map(|opened| opened + TEXT_WINDOW)
    }
}

#[cfg(test)]
mod tests {
    use super::{TEXT_BATCH_BYTES, TextBuffer};
    use braid_protocol::domain::SubagentItemKind;

    #[test]
    fn twenty_short_fragments_coalesce_into_one_exact_batch() {
        let mut buffer = TextBuffer::default();
        let mut expected = String::new();
        for index in 0..20 {
            let fragment = format!("fragment-{index};");
            expected.push_str(&fragment);
            assert_eq!(
                buffer.push("session-child", SubagentItemKind::Reasoning, &fragment),
                None,
                "a fragment of the same run and kind must not flush the batch"
            );
            assert_eq!(
                buffer.take_full(),
                None,
                "20 short fragments stay below the byte budget"
            );
            assert!(buffer.deadline().is_some(), "a batch must be time-bounded");
        }

        let batch = buffer.take().expect("the batch is ready at a boundary");
        assert_eq!(batch.kind, SubagentItemKind::Reasoning);
        assert_eq!(batch.subagent_id, "session-child");
        assert_eq!(batch.text, expected, "no fragment may be lost or reordered");
        assert_eq!(buffer.take(), None, "taking the batch clears the buffer");
        assert_eq!(buffer.deadline(), None);
    }

    #[test]
    fn a_batch_at_the_byte_budget_is_taken_immediately() {
        let mut buffer = TextBuffer::default();
        let chunk = "x".repeat(TEXT_BATCH_BYTES);
        assert_eq!(
            buffer.push("session-child", SubagentItemKind::Message, &chunk),
            None
        );

        let batch = buffer.take_full().expect("the budget forces the batch out");
        assert_eq!(batch.text.len(), TEXT_BATCH_BYTES);
        assert_eq!(buffer.take_full(), None, "the buffer is empty again");
    }

    #[test]
    fn another_kind_returns_the_previous_batch() {
        let mut buffer = TextBuffer::default();
        assert_eq!(
            buffer.push("session-child", SubagentItemKind::Reasoning, "think"),
            None
        );

        let previous = buffer
            .push("session-child", SubagentItemKind::Message, "answer")
            .expect("a kind change must flush the previous batch");
        assert_eq!(previous.kind, SubagentItemKind::Reasoning);
        assert_eq!(previous.text, "think");

        let current = buffer.take().expect("the new batch is buffered");
        assert_eq!(current.kind, SubagentItemKind::Message);
        assert_eq!(current.text, "answer");
    }

    #[test]
    fn another_subagent_returns_the_previous_batch() {
        let mut buffer = TextBuffer::default();
        assert_eq!(
            buffer.push("session-a", SubagentItemKind::Message, "one"),
            None
        );

        let previous = buffer
            .push("session-b", SubagentItemKind::Message, "two")
            .expect("another run must flush the previous batch");
        assert_eq!(previous.subagent_id, "session-a");
        assert_eq!(previous.text, "one");
    }
}
