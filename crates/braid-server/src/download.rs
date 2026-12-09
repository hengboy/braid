//! Headers shared by every byte download served from the host origin.
//!
//! An attachment and a confined file preview both stream bytes the browser must never render as a
//! document on the host's origin, and both name the file with an ASCII fallback plus an RFC 5987
//! UTF-8 parameter. One module owns the disposition builder and the hardening pair, so a new
//! download route cannot drift from the others.

use axum::http::{HeaderMap, HeaderValue, header};

/// Forbid content sniffing and sandbox the document before the bytes leave the host.
pub(crate) fn harden(headers: &mut HeaderMap) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
}

/// Build the download disposition with an ASCII fallback and an RFC 5987 UTF-8 file name.
pub(crate) fn attachment_disposition(filename: &str) -> HeaderValue {
    let filename = if filename.is_empty() {
        "attachment"
    } else {
        filename
    };
    let value = format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_fallback_filename(filename),
        rfc5987_encode(filename)
    );
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// Reduce a file name to the ASCII characters a quoted header parameter can carry.
fn ascii_fallback_filename(filename: &str) -> String {
    let fallback: String = filename
        .chars()
        .map(|character| {
            if character.is_ascii()
                && !character.is_ascii_control()
                && character != '"'
                && character != '\\'
            {
                character
            } else {
                '_'
            }
        })
        .collect();
    if fallback.is_empty() {
        "attachment".to_owned()
    } else {
        fallback
    }
}

/// Percent-encode a file name for the RFC 5987 `filename*` parameter.
fn rfc5987_encode(filename: &str) -> String {
    let mut encoded = String::with_capacity(filename.len());
    for byte in filename.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}
