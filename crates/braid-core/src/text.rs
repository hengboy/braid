//! Bounded text helpers shared by host forge readers and analysis services.

/// Strip control characters other than line breaks and tabs, then bound the text to `max_bytes`
/// on a UTF-8 boundary and mark a cut with a trailing ellipsis.
pub fn sanitize_and_bound(text: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let filtered: String = text
        .chars()
        .filter(|character| matches!(character, '\n' | '\r' | '\t') || !character.is_control())
        .collect();
    if filtered.len() <= max_bytes {
        return filtered;
    }
    let marker = '…';
    let marker_bytes = marker.len_utf8();
    let mut end = max_bytes.saturating_sub(marker_bytes);
    while end > 0 && !filtered.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = filtered[..end].to_owned();
    if end + marker_bytes <= max_bytes {
        out.push(marker);
    }
    out
}

/// Largest byte offset at or below `limit` that lands on a UTF-8 boundary of `text`.
pub(crate) fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}
