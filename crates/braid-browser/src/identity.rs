//! Browser space identity: profile scope metadata and user-agent normalization.

use std::path::Path;

use braid_protocol::browser::{
    BrowserIdentityRequest, BrowserProfileScope, BrowserSpace, BrowserUserAgentMode,
};
use serde::{Deserialize, Serialize};

use crate::error::{BrowserError, BrowserResult};

/// Standard desktop Chrome user agent used when no native UA is available.
pub const DEFAULT_CHROME_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) \
     AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// File name of the per-profile identity metadata JSON stored in the profile directory.
pub const IDENTITY_METADATA_FILE: &str = "identity.json";

/// Persisted identity metadata of one browser profile directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceIdentityMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_scope: Option<BrowserProfileScope>,
    #[serde(default)]
    pub user_agent_mode: BrowserUserAgentMode,
}

impl Default for SpaceIdentityMetadata {
    fn default() -> Self {
        Self {
            profile_scope: None,
            user_agent_mode: BrowserUserAgentMode::Native,
        }
    }
}

impl SpaceIdentityMetadata {
    /// Build metadata for an existing space, defaulting the UA mode to `native`.
    pub fn from_space(space: &BrowserSpace) -> Self {
        Self {
            profile_scope: space.profile_scope,
            user_agent_mode: space
                .user_agent_mode
                .unwrap_or(BrowserUserAgentMode::Native),
        }
    }

    /// Apply one wire identity update, preserving the existing scope when omitted.
    pub fn apply_request(&mut self, request: &BrowserIdentityRequest) -> BrowserResult<()> {
        if request.user_agent_mode == BrowserUserAgentMode::Unknown {
            return Err(BrowserError::InvalidRequest(
                "unknown user agent mode".to_owned(),
            ));
        }
        if request.profile_scope == Some(BrowserProfileScope::Unknown) {
            return Err(BrowserError::InvalidRequest(
                "unknown profile scope".to_owned(),
            ));
        }
        self.user_agent_mode = request.user_agent_mode;
        if request.profile_scope.is_some() {
            self.profile_scope = request.profile_scope;
        }
        Ok(())
    }
}

/// Present a browser user agent for the requested identity mode.
///
/// `Native` preserves the supplied UA verbatim. `Clean` strips automation markers
/// (`HeadlessChrome`, `Braid/...`) and normalizes the result into a standard
/// desktop Chrome user agent.
pub fn build_user_agent(mode: BrowserUserAgentMode, base_ua: &str) -> String {
    match mode {
        BrowserUserAgentMode::Clean => clean_user_agent(base_ua),
        BrowserUserAgentMode::Native | BrowserUserAgentMode::Unknown => base_ua.to_owned(),
    }
}

fn clean_user_agent(base_ua: &str) -> String {
    let mut tokens = Vec::new();
    for token in base_ua.split_whitespace() {
        if is_automation_marker(token) {
            continue;
        }
        if let Some(version) = strip_ascii_prefix_ignore_case(token, "headlesschrome/") {
            tokens.push(format!("Chrome/{version}"));
            continue;
        }
        tokens.push(token.to_owned());
    }
    let cleaned = tokens.join(" ").replace("Headless", "");
    if cleaned.is_empty() || !cleaned.starts_with("Mozilla/5.0") {
        return DEFAULT_CHROME_USER_AGENT.to_owned();
    }
    if !cleaned.contains("Chrome/") {
        return DEFAULT_CHROME_USER_AGENT.to_owned();
    }
    if !cleaned.contains("Safari/") {
        return format!("{cleaned} Safari/537.36");
    }
    cleaned
}

fn is_automation_marker(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower == "braid"
        || lower.starts_with("braid/")
        || lower.starts_with("braid-")
        || lower.starts_with("braid_")
        || lower.contains("braid/")
}

fn strip_ascii_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
}

/// Read the identity metadata JSON from one profile directory, when present.
pub fn read_identity_metadata(profile_dir: &Path) -> BrowserResult<Option<SpaceIdentityMetadata>> {
    let path = profile_dir.join(IDENTITY_METADATA_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(BrowserError::Io(error)),
    };
    let metadata: SpaceIdentityMetadata = serde_json::from_slice(&bytes).map_err(|error| {
        BrowserError::Internal(format!("profile identity metadata is invalid: {error}"))
    })?;
    Ok(Some(metadata))
}

/// Persist identity metadata JSON inside the profile directory with private permissions.
pub fn write_identity_metadata(
    profile_dir: &Path,
    metadata: &SpaceIdentityMetadata,
) -> BrowserResult<()> {
    std::fs::create_dir_all(profile_dir)?;
    let path = profile_dir.join(IDENTITY_METADATA_FILE);
    let tmp = profile_dir.join(format!(".{IDENTITY_METADATA_FILE}.tmp"));
    let bytes = serde_json::to_vec_pretty(metadata)?;
    std::fs::write(&tmp, &bytes)?;
    set_private_file_permissions(&tmp)?;
    std::fs::rename(&tmp, &path)?;
    set_private_file_permissions(&path)?;
    Ok(())
}

pub(crate) fn set_private_file_permissions(path: &Path) -> BrowserResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_mode_preserves_the_base_user_agent() {
        let base = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                    (KHTML, like Gecko) HeadlessChrome/131.0.0.0 Safari/537.36 Braid/1.2.3";
        assert_eq!(build_user_agent(BrowserUserAgentMode::Native, base), base);
    }

    #[test]
    fn clean_mode_strips_headless_and_braid_markers() {
        let base = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                    (KHTML, like Gecko) HeadlessChrome/131.0.0.0 Safari/537.36 Braid/0.9";
        let cleaned = build_user_agent(BrowserUserAgentMode::Clean, base);
        assert_eq!(
            cleaned,
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
        );
        assert!(!cleaned.contains("Headless"));
        assert!(!cleaned.contains("Braid"));
        assert!(cleaned.contains("Chrome/"));
    }

    #[test]
    fn clean_mode_falls_back_to_standard_chrome_ua_when_input_is_unusable() {
        assert_eq!(
            build_user_agent(BrowserUserAgentMode::Clean, ""),
            DEFAULT_CHROME_USER_AGENT
        );
        assert_eq!(
            build_user_agent(BrowserUserAgentMode::Clean, "Braid/1.0"),
            DEFAULT_CHROME_USER_AGENT
        );
    }

    #[test]
    fn identity_metadata_round_trips_and_preserves_scope_when_omitted() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut metadata = SpaceIdentityMetadata {
            profile_scope: Some(BrowserProfileScope::PerProject),
            user_agent_mode: BrowserUserAgentMode::Native,
        };
        metadata
            .apply_request(&BrowserIdentityRequest {
                user_agent_mode: BrowserUserAgentMode::Clean,
                profile_scope: None,
            })
            .expect("update applies");
        assert_eq!(metadata.user_agent_mode, BrowserUserAgentMode::Clean);
        assert_eq!(
            metadata.profile_scope,
            Some(BrowserProfileScope::PerProject)
        );
        write_identity_metadata(dir.path(), &metadata).expect("write metadata");
        let loaded = read_identity_metadata(dir.path())
            .expect("read metadata")
            .expect("metadata exists");
        assert_eq!(loaded, metadata);
    }

    #[test]
    fn identity_metadata_rejects_unknown_modes() {
        let mut metadata = SpaceIdentityMetadata::default();
        let error = metadata
            .apply_request(&BrowserIdentityRequest {
                user_agent_mode: BrowserUserAgentMode::Unknown,
                profile_scope: None,
            })
            .expect_err("unknown UA mode must fail");
        assert!(matches!(error, BrowserError::InvalidRequest(_)));
    }
}
