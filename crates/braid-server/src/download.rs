//! Shared response construction for every byte download served from the host origin.
//!
//! An attachment, a blob and a confined file preview all serve bytes the browser must never render
//! as a document on the host's origin, and all name the file with an ASCII fallback plus an RFC
//! 5987 UTF-8 parameter. One module owns the disposition builder, the hardening pair and the
//! streaming file body, so a new download route cannot drift from the others.

use std::path::Path;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, header};
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use futures_util::{StreamExt, stream};
use tokio::io::AsyncReadExt;

/// Size of each chunk read from disk while streaming a download.
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Open a blob by digest and stream its bytes without loading the whole file into memory.
///
/// Digest validation and the missing-file `404` happen before the response starts; an invalid hash
/// stays [`CoreError::InvalidHash`] and an absent blob stays [`CoreError::NotFound`].
pub(crate) async fn blob_body(blobs: &BlobStore, sha256: &str) -> Result<Body, CoreError> {
    let path = blobs.path_for(sha256)?;
    file_body(&path).await
}

/// Open a file and wrap its bytes in a streaming response body.
pub(crate) async fn file_body(path: &Path) -> Result<Body, CoreError> {
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CoreError::NotFound);
        }
        Err(error) => return Err(error.into()),
    };
    let stream = stream::unfold(file, |mut file| async move {
        let mut chunk = vec![0u8; STREAM_CHUNK_BYTES];
        match file.read(&mut chunk).await {
            Ok(0) => None,
            Ok(read) => {
                chunk.truncate(read);
                Some((Ok::<_, std::io::Error>(chunk), file))
            }
            Err(error) => Some((Err(error), file)),
        }
    })
    // Compression middleware may poll a body once more after it reports EOF;
    // a fused stream keeps that trailing poll a no-op instead of panicking.
    .fuse();
    Ok(Body::from_stream(stream))
}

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
