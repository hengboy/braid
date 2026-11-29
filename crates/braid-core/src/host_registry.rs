//! Registry of the peer hosts this host federates with.
//!
//! Only public connection metadata of a peer is persisted in `remote_hosts`. Its device token is
//! written to the injected [`SecretStore`] under one stable key per host, so a database copy never
//! reveals a usable credential and a rotated secret never rewrites the row. Reading credentials
//! re-checks the enabled flag, which makes disabling a peer effective immediately.

use std::sync::Arc;

use braid_protocol::http::{RemoteHostCredentialsResponse, RemoteHostSummary};
use sqlx::Row;
use uuid::Uuid;

use crate::error::CoreError;
use crate::ports::{SecretError, SecretStore};
use crate::storage::Storage;

/// Prefix of the secret-store key holding one host's device token.
const SECRET_KEY_PREFIX: &str = "remote_host:";
/// RPC path a peer serves its WebSocket protocol on.
const WS_PATH: &str = "/ws/rpc";

/// Metadata supplied when registering a remote host.
///
/// `token_id` names the peer-side device token; when omitted a fresh identifier is generated so the
/// summary always names the credential in use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRemoteHost {
    /// Human-readable label shown to the operator.
    pub display_name: String,
    /// Peer HTTP origin, optionally carrying a path prefix.
    pub base_url: String,
    /// Device token the peer issued for this host.
    pub token: String,
    /// Identifier of that device token, generated when absent.
    pub token_id: Option<String>,
}

/// Fields of a registered remote host to replace; `None` leaves a field unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteHostUpdate {
    /// New display label.
    pub display_name: Option<String>,
    /// New peer HTTP origin; the WebSocket URL is derived again from it.
    pub base_url: Option<String>,
    /// Whether the peer may be used for credentials and connections.
    pub enabled: Option<bool>,
}

/// Metadata and a replacement credential applied to one host in a single write.
///
/// A rotation exists because moving a peer to another origin must not carry the previous origin's
/// token along: the row, its `token_id` and the secret backend change together, or nothing does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteHostRotation {
    /// New display label.
    pub display_name: Option<String>,
    /// New peer HTTP origin; the WebSocket URL is derived again from it.
    pub base_url: Option<String>,
    /// Whether the peer may be used for credentials and connections.
    pub enabled: Option<bool>,
    /// Device token that replaces the stored one.
    pub token: String,
    /// Identifier of `token`; a fresh UUIDv7 is generated when absent.
    pub token_id: Option<String>,
}

/// The `scheme://host:port` identity of a peer address.
///
/// Two addresses with the same origin may keep their credential, while a different origin is a new
/// peer that needs one of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostOrigin {
    /// Lowercase `http` or `https`.
    pub scheme: String,
    /// Lowercase host without a port.
    pub host: String,
    /// Explicit port, or the scheme default.
    pub port: u16,
}

impl HostOrigin {
    /// Read the origin of an address that passed [`validate_base_url`].
    pub fn of(base_url: &str) -> Result<HostOrigin, CoreError> {
        let (scheme, host, port) = split_base_url(base_url).map_err(|()| invalid_base_url())?;
        let default_port = if scheme == "https" { 443 } else { 80 };
        Ok(HostOrigin {
            scheme: scheme.to_owned(),
            host: host.to_ascii_lowercase(),
            port: port.unwrap_or(default_port),
        })
    }
}

/// Whether two addresses name the same peer origin.
///
/// A different scheme, host or effective port is a different origin; an unresolvable address is
/// never treated as matching, so it always needs a fresh credential.
pub fn same_origin(left: &str, right: &str) -> bool {
    match (HostOrigin::of(left), HostOrigin::of(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Validate a peer HTTP address before it is stored or contacted.
///
/// Only an absolute `http`/`https` URL with a non-empty host and an optional numeric port is
/// accepted. Userinfo, a query, a fragment, whitespace and control characters are refused, so a
/// hostile address can never reach the secret store, the database or an outbound request.
pub fn validate_base_url(base_url: &str) -> Result<(), CoreError> {
    split_base_url(base_url)
        .map(|_| ())
        .map_err(|()| invalid_base_url())
}

/// Remote host metadata in SQLite plus credentials in the secret backend.
#[derive(Clone)]
pub struct HostRegistry {
    storage: Storage,
    secrets: Arc<dyn SecretStore>,
}

/// Persisted metadata of one host, including the secret-store key that is never exposed.
struct HostRow {
    summary: RemoteHostSummary,
    secret_key: String,
}

impl HostRegistry {
    /// Build a registry over `storage` that keeps tokens in `secrets`.
    pub fn new(storage: Storage, secrets: Arc<dyn SecretStore>) -> HostRegistry {
        HostRegistry { storage, secrets }
    }

    /// Register a host, writing its token to the secret backend before the metadata row.
    ///
    /// A rejected base URL fails before anything is written. A failed row insert removes the secret
    /// again, so a retried registration never leaves a token no host points at.
    pub async fn create(&self, host: NewRemoteHost) -> Result<RemoteHostSummary, CoreError> {
        let ws_url = derive_ws_url(&host.base_url)?;
        let host_id = Uuid::now_v7().to_string();
        let token_id = host.token_id.unwrap_or_else(|| Uuid::now_v7().to_string());
        let secret_key = secret_key(&host_id);
        let now = crate::now_ms();

        self.secrets
            .set(&secret_key, &host.token)
            .await
            .map_err(secret_error)?;

        let insert = sqlx::query(
            "INSERT INTO remote_hosts \
             (host_id, display_name, base_url, ws_url, token_id, secret_key, enabled, created_at, \
              updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&host_id)
        .bind(&host.display_name)
        .bind(&host.base_url)
        .bind(&ws_url)
        .bind(&token_id)
        .bind(&secret_key)
        .bind(now)
        .bind(now)
        .execute(self.storage.write_pool())
        .await;

        if let Err(error) = insert {
            let _ = self.secrets.delete(&secret_key).await;
            return Err(error.into());
        }

        Ok(RemoteHostSummary {
            host_id,
            display_name: host.display_name,
            base_url: host.base_url,
            ws_url,
            token_id,
            enabled: true,
            created_at: now,
            updated_at: now,
        })
    }

    /// List every registered host in creation order.
    pub async fn list(&self) -> Result<Vec<RemoteHostSummary>, CoreError> {
        let rows = sqlx::query(
            "SELECT host_id, display_name, base_url, ws_url, token_id, enabled, created_at, \
             updated_at FROM remote_hosts ORDER BY created_at, host_id",
        )
        .fetch_all(self.storage.read_pool())
        .await?;
        rows.iter().map(summary_from_row).collect()
    }

    /// Read one host's public metadata.
    pub async fn get(&self, host_id: &str) -> Result<RemoteHostSummary, CoreError> {
        Ok(self
            .host_row(host_id)
            .await?
            .ok_or(CoreError::NotFound)?
            .summary)
    }

    /// Replace the supplied metadata fields of one host and refresh its modification time.
    pub async fn update(
        &self,
        host_id: &str,
        update: RemoteHostUpdate,
    ) -> Result<RemoteHostSummary, CoreError> {
        let existing = self.host_row(host_id).await?.ok_or(CoreError::NotFound)?;
        let mut summary = existing.summary;
        apply_metadata(&mut summary, update)?;
        summary.updated_at = crate::now_ms();
        write_row(&self.storage, &summary, &summary.token_id).await?;
        Ok(summary)
    }

    /// Replace metadata and the device token of one host in a single write.
    ///
    /// The secret is written before the row, and a failed row write restores the previous secret,
    /// so a caller never observes new metadata pointing at a credential that was not stored and
    /// never loses a working credential to a half-applied rotation.
    pub async fn rotate(
        &self,
        host_id: &str,
        rotation: RemoteHostRotation,
    ) -> Result<RemoteHostSummary, CoreError> {
        let existing = self.host_row(host_id).await?.ok_or(CoreError::NotFound)?;
        let mut summary = existing.summary;
        apply_metadata(
            &mut summary,
            RemoteHostUpdate {
                display_name: rotation.display_name,
                base_url: rotation.base_url,
                enabled: rotation.enabled,
            },
        )?;
        summary.token_id = rotation
            .token_id
            .unwrap_or_else(|| Uuid::now_v7().to_string());
        summary.updated_at = crate::now_ms();

        let previous = self
            .secrets
            .get(&existing.secret_key)
            .await
            .map_err(secret_error)?;
        self.secrets
            .set(&existing.secret_key, &rotation.token)
            .await
            .map_err(secret_error)?;

        if let Err(error) = write_row(&self.storage, &summary, &summary.token_id).await {
            match previous {
                Some(value) => {
                    let _ = self.secrets.set(&existing.secret_key, &value).await;
                }
                None => {
                    let _ = self.secrets.delete(&existing.secret_key).await;
                }
            }
            return Err(error);
        }

        Ok(summary)
    }

    /// Resolve a host's endpoints and token for an outbound connection.
    ///
    /// A disabled host and a host whose secret is gone are both unusable, and neither is repaired
    /// here, so the caller sees the operator-visible state instead of a silently recreated row.
    pub async fn credentials(
        &self,
        host_id: &str,
    ) -> Result<RemoteHostCredentialsResponse, CoreError> {
        let row = self.host_row(host_id).await?.ok_or(CoreError::NotFound)?;
        if !row.summary.enabled {
            return Err(CoreError::InvalidState(format!(
                "remote host {host_id} is disabled"
            )));
        }
        let token = self
            .secrets
            .get(&row.secret_key)
            .await
            .map_err(secret_error)?
            .ok_or(CoreError::NotFound)?;
        Ok(RemoteHostCredentialsResponse {
            host_id: row.summary.host_id,
            base_url: row.summary.base_url,
            ws_url: row.summary.ws_url,
            token,
        })
    }

    /// Forget a host: remove its token from the secret backend and its metadata row.
    pub async fn delete(&self, host_id: &str) -> Result<(), CoreError> {
        let row = self.host_row(host_id).await?.ok_or(CoreError::NotFound)?;
        self.secrets
            .delete(&row.secret_key)
            .await
            .map_err(secret_error)?;
        let deleted = sqlx::query("DELETE FROM remote_hosts WHERE host_id = ?")
            .bind(host_id)
            .execute(self.storage.write_pool())
            .await?;
        if deleted.rows_affected() == 0 {
            return Err(CoreError::NotFound);
        }
        Ok(())
    }

    /// Load one host row together with the secret key its token is stored under.
    async fn host_row(&self, host_id: &str) -> Result<Option<HostRow>, CoreError> {
        let row = sqlx::query(
            "SELECT host_id, display_name, base_url, ws_url, token_id, secret_key, enabled, \
             created_at, updated_at FROM remote_hosts WHERE host_id = ?",
        )
        .bind(host_id)
        .fetch_optional(self.storage.read_pool())
        .await?;
        row.map(|row| {
            Ok(HostRow {
                secret_key: row.try_get("secret_key")?,
                summary: summary_from_row(&row)?,
            })
        })
        .transpose()
    }
}

/// Secret-store key holding the token of `host_id`.
fn secret_key(host_id: &str) -> String {
    format!("{SECRET_KEY_PREFIX}{host_id}")
}

/// Overlay the supplied metadata fields, refusing a peer address that is not safe to store.
fn apply_metadata(
    summary: &mut RemoteHostSummary,
    update: RemoteHostUpdate,
) -> Result<(), CoreError> {
    if let Some(display_name) = update.display_name {
        summary.display_name = display_name;
    }
    if let Some(base_url) = update.base_url {
        summary.ws_url = derive_ws_url(&base_url)?;
        summary.base_url = base_url;
    }
    if let Some(enabled) = update.enabled {
        summary.enabled = enabled;
    }
    Ok(())
}

/// Write one host row's mutable columns.
async fn write_row(
    storage: &Storage,
    summary: &RemoteHostSummary,
    token_id: &str,
) -> Result<(), CoreError> {
    sqlx::query(
        "UPDATE remote_hosts SET display_name = ?, base_url = ?, ws_url = ?, token_id = ?, \
         enabled = ?, updated_at = ? WHERE host_id = ?",
    )
    .bind(&summary.display_name)
    .bind(&summary.base_url)
    .bind(&summary.ws_url)
    .bind(token_id)
    .bind(summary.enabled as i64)
    .bind(summary.updated_at)
    .bind(&summary.host_id)
    .execute(storage.write_pool())
    .await?;
    Ok(())
}

/// Split a peer address into its scheme, host and explicit port, refusing anything unusable.
///
/// The accepted shape is deliberately narrow: `http://` or `https://`, an authority without
/// userinfo, an optional numeric port and an optional path prefix.
fn split_base_url(base_url: &str) -> Result<(&'static str, &str, Option<u16>), ()> {
    if base_url
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(());
    }
    if base_url.contains('?') || base_url.contains('#') {
        return Err(());
    }
    let (scheme, rest) = if let Some(rest) = base_url.strip_prefix("http://") {
        ("http", rest)
    } else if let Some(rest) = base_url.strip_prefix("https://") {
        ("https", rest)
    } else {
        return Err(());
    };
    let authority = rest.split('/').next().ok_or(())?;
    if authority.is_empty() || authority.contains('@') {
        return Err(());
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, tail) = bracketed.split_once(']').ok_or(())?;
        (host, parse_port(tail)?)
    } else {
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(parse_digits(port)?)),
            None => (authority, None),
        };
        if host.contains(':') {
            return Err(());
        }
        (host, port)
    };
    if host.is_empty() {
        return Err(());
    }
    Ok((scheme, host, port))
}

/// Read the `:port` tail of a bracketed authority, where an empty tail means no explicit port.
fn parse_port(tail: &str) -> Result<Option<u16>, ()> {
    if tail.is_empty() {
        return Ok(None);
    }
    let digits = tail.strip_prefix(':').ok_or(())?;
    parse_digits(digits).map(Some)
}

/// Parse a numeric port, refusing an empty or non-numeric value.
fn parse_digits(digits: &str) -> Result<u16, ()> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    digits.parse::<u16>().map_err(|_| ())
}

/// The one message every rejected peer address carries.
fn invalid_base_url() -> CoreError {
    CoreError::InvalidInput(
        "base URL must be an absolute http or https address without userinfo, query or fragment"
            .to_owned(),
    )
}

/// Derive the WebSocket endpoint of a peer from its HTTP origin.
///
/// A trailing slash and an already present RPC path are tolerated, so an operator may paste either
/// form of the address. The address must first pass [`validate_base_url`].
fn derive_ws_url(base_url: &str) -> Result<String, CoreError> {
    validate_base_url(base_url)?;
    let trimmed = base_url.trim_end_matches('/');
    let (scheme, rest) = if let Some(rest) = trimmed.strip_prefix("http://") {
        ("ws://", rest)
    } else if let Some(rest) = trimmed.strip_prefix("https://") {
        ("wss://", rest)
    } else {
        return Err(invalid_base_url());
    };
    let rest = rest.strip_suffix(WS_PATH).unwrap_or(rest);
    Ok(format!("{scheme}{rest}{WS_PATH}"))
}

/// Map a secret backend failure without leaking the stored value.
fn secret_error(error: SecretError) -> CoreError {
    CoreError::Internal(format!("remote host secret store failed: {error}"))
}

/// Decode one `remote_hosts` row into its wire summary.
fn summary_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<RemoteHostSummary, CoreError> {
    Ok(RemoteHostSummary {
        host_id: row.try_get("host_id")?,
        display_name: row.try_get("display_name")?,
        base_url: row.try_get("base_url")?,
        ws_url: row.try_get("ws_url")?,
        token_id: row.try_get("token_id")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
