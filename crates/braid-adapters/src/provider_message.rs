//! Shared redaction and length bound for provider-supplied messages.

use braid_core::redaction::redact;

/// Maximum UTF-8 byte length of a provider-supplied message emitted by an adapter.
pub(crate) const MAX_PROVIDER_MESSAGE_BYTES: usize = 4 * 1024;

/// Masks credentials and bounds the length of a provider-supplied message before it is emitted.
pub(crate) fn sanitize_provider_message(message: &str) -> String {
    let redacted = redact(message);
    if redacted.len() <= MAX_PROVIDER_MESSAGE_BYTES {
        return redacted;
    }
    let mut end = MAX_PROVIDER_MESSAGE_BYTES;
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    redacted[..end].to_owned()
}
