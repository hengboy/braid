//! Isolated browser space lifecycle (profile directory and managed Chromium process).
//!
//! Spaces are isolated by Project by default: all threads of one project share a space and its
//! login profile, while different projects never share profile directories. Explicit spaces can
//! also be created and deleted through this manager.

use std::path::PathBuf;
use std::sync::Arc;

use braid_core::storage::Storage;
use braid_protocol::browser::{
    BrowserDisplayMode, BrowserIdentityRequest, BrowserPolicy, BrowserSessionStatus, BrowserSpace,
    BrowserSpaceStatus, CreateBrowserSpaceRequest, UpdateBrowserPolicyRequest,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::engine::{BrowserEngine, BrowserLaunchConfig, BrowserSpaceRuntime};
use crate::error::{BrowserError, BrowserResult};
use crate::extensions::load_extension_arg;
use crate::identity::{SpaceIdentityMetadata, read_identity_metadata, write_identity_metadata};
use crate::sandbox::ensure_private_dir_sync;

/// Limits and filesystem root for browser spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserSpaceConfig {
    pub profiles_root: PathBuf,
    pub max_sessions_per_space: usize,
    pub max_sessions_total: usize,
}

impl Default for BrowserSpaceConfig {
    fn default() -> Self {
        Self {
            profiles_root: braid_core::storage::default_data_dir().join("browser-profiles"),
            max_sessions_per_space: 16,
            max_sessions_total: 64,
        }
    }
}

/// Creates, looks up and stops isolated browser spaces.
pub struct BrowserSpaceManager {
    storage: Storage,
    engine: Arc<dyn BrowserEngine>,
    config: BrowserSpaceConfig,
    create_lock: tokio::sync::Mutex<()>,
}

impl BrowserSpaceManager {
    /// Create a space manager.
    pub fn new(
        storage: Storage,
        engine: Arc<dyn BrowserEngine>,
        config: BrowserSpaceConfig,
    ) -> Self {
        Self {
            storage,
            engine,
            config,
            create_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Current space configuration.
    pub fn config(&self) -> &BrowserSpaceConfig {
        &self.config
    }

    /// Directory holding one space's isolated Chrome user-data-dir.
    pub fn profile_dir(&self, space: &BrowserSpace) -> PathBuf {
        self.config
            .profiles_root
            .join(profile_component(&space.profile_dir_name))
    }

    /// Create the isolated profile directory with owner-only permissions and return its path.
    pub fn ensure_private_profile_dir(&self, space: &BrowserSpace) -> BrowserResult<PathBuf> {
        let directory = self.profile_dir(space);
        ensure_private_dir_sync(&directory)?;
        Ok(directory)
    }

    /// Look up one space.
    pub async fn get_space(&self, space_id: &str) -> BrowserResult<BrowserSpace> {
        let space = self
            .storage
            .get_browser_space(space_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser space `{space_id}`")))?;
        Ok(self.hydrate_identity(space))
    }

    /// List all spaces, optionally filtered to one project.
    pub async fn list_spaces(&self, project_id: Option<&str>) -> BrowserResult<Vec<BrowserSpace>> {
        let spaces = match project_id {
            Some(project_id) => {
                self.storage
                    .list_browser_spaces_by_project(project_id)
                    .await?
            }
            None => self.storage.list_browser_spaces().await?,
        };
        Ok(spaces
            .into_iter()
            .map(|space| self.hydrate_identity(space))
            .collect())
    }

    fn hydrate_identity(&self, mut space: BrowserSpace) -> BrowserSpace {
        match read_identity_metadata(&self.profile_dir(&space)) {
            Ok(Some(metadata)) => {
                space.profile_scope = metadata.profile_scope;
                space.user_agent_mode = Some(metadata.user_agent_mode);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    %error,
                    space_id = %space.space_id,
                    "reading browser space identity metadata failed"
                );
            }
        }
        space
    }

    /// Update the profile scope and user-agent mode persisted in a space's profile metadata.
    pub async fn update_identity(
        &self,
        space_id: &str,
        request: &BrowserIdentityRequest,
    ) -> BrowserResult<BrowserSpace> {
        let mut space = self.get_space(space_id).await?;
        let mut metadata = read_identity_metadata(&self.profile_dir(&space))?
            .unwrap_or_else(|| SpaceIdentityMetadata::from_space(&space));
        metadata.apply_request(request)?;
        let profile_dir = self.ensure_private_profile_dir(&space)?;
        write_identity_metadata(&profile_dir, &metadata)?;
        space.profile_scope = metadata.profile_scope;
        space.user_agent_mode = Some(metadata.user_agent_mode);
        space.updated_at = braid_core::now_ms();
        let mut persisted = self.storage.upsert_browser_space(&space).await?;
        persisted.profile_scope = space.profile_scope;
        persisted.user_agent_mode = space.user_agent_mode;
        Ok(persisted)
    }

    /// Ensure the default project-scoped space exists and return it.
    pub async fn ensure_project_space(
        &self,
        project_id: &str,
        name: &str,
        display_mode: BrowserDisplayMode,
    ) -> BrowserResult<BrowserSpace> {
        let _guard = self.create_lock.lock().await;
        let existing = self
            .storage
            .list_browser_spaces_by_project(project_id)
            .await?;
        if let Some(space) = existing.into_iter().next() {
            let space = self.hydrate_identity(space);
            let _ = self.ensure_private_profile_dir(&space)?;
            if space.display_mode == display_mode {
                return Ok(space);
            }
            let _ = self.engine.stop_space(&space.space_id).await;
            let now = braid_core::now_ms();
            let mut updated = space;
            updated.display_mode = display_mode;
            updated.status = BrowserSpaceStatus::Closed;
            updated.pid = None;
            updated.updated_at = now;
            let profile_scope = updated.profile_scope;
            let user_agent_mode = updated.user_agent_mode;
            let mut updated = self.storage.upsert_browser_space(&updated).await?;
            updated.profile_scope = profile_scope;
            updated.user_agent_mode = user_agent_mode;
            for mut session in self
                .storage
                .list_browser_sessions(Some(&updated.space_id))
                .await?
            {
                if !matches!(
                    session.status,
                    BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
                ) {
                    session.status = BrowserSessionStatus::Closed;
                    session.updated_at = now;
                    let _ = self.storage.upsert_browser_session(&session).await;
                }
            }
            return Ok(updated);
        }
        let space_id = Uuid::now_v7().to_string();
        let now = braid_core::now_ms();
        let space = BrowserSpace {
            space_id,
            project_id: Some(project_id.to_owned()),
            name: name.to_owned(),
            profile_dir_name: project_profile_dir_name(project_id),
            display_mode,
            policy: BrowserPolicy::default(),
            status: BrowserSpaceStatus::Idle,
            profile_scope: None,
            user_agent_mode: None,
            browser_version: None,
            pid: None,
            created_at: now,
            updated_at: now,
        };
        let _ = self.ensure_private_profile_dir(&space)?;
        Ok(self.storage.upsert_browser_space(&space).await?)
    }

    /// Create an explicit browser space.
    pub async fn create_space(
        &self,
        request: &CreateBrowserSpaceRequest,
    ) -> BrowserResult<BrowserSpace> {
        let space_id = Uuid::now_v7().to_string();
        let now = braid_core::now_ms();
        let space = BrowserSpace {
            space_id,
            project_id: request.project_id.clone(),
            name: request.name.clone(),
            profile_dir_name: format!("space-{}", Uuid::now_v7()),
            display_mode: request.display_mode,
            policy: request.policy.clone().unwrap_or_default(),
            status: BrowserSpaceStatus::Idle,
            profile_scope: None,
            user_agent_mode: None,
            browser_version: None,
            pid: None,
            created_at: now,
            updated_at: now,
        };
        let _ = self.ensure_private_profile_dir(&space)?;
        Ok(self.storage.upsert_browser_space(&space).await?)
    }

    /// Replace the browser policy of one space.
    pub async fn update_policy(
        &self,
        space_id: &str,
        request: &UpdateBrowserPolicyRequest,
    ) -> BrowserResult<BrowserSpace> {
        let mut space = self.get_space(space_id).await?;
        let now = braid_core::now_ms();
        space.policy = request.policy.clone();
        space.policy.updated_at = now;
        space.updated_at = now;
        let profile_scope = space.profile_scope;
        let user_agent_mode = space.user_agent_mode;
        let mut persisted = self.storage.upsert_browser_space(&space).await?;
        persisted.profile_scope = profile_scope;
        persisted.user_agent_mode = user_agent_mode;
        self.engine
            .set_space_policy(&persisted.space_id, &persisted.policy)
            .await?;
        Ok(persisted)
    }

    /// Delete a space; its sessions and child rows cascade.
    pub async fn delete_space(&self, space_id: &str) -> BrowserResult<()> {
        let space = self.storage.get_browser_space(space_id).await?;
        if space.is_none() {
            return Err(BrowserError::NotFound(format!(
                "browser space `{space_id}`"
            )));
        }
        if let Err(error) = self.engine.stop_space(space_id).await {
            tracing::debug!(%error, %space_id, "stopping browser space before delete");
        }
        if self.storage.delete_browser_space(space_id).await? {
            if let Some(space) = space {
                let directory = self.profile_dir(&space);
                if directory.starts_with(&self.config.profiles_root) {
                    let _ = tokio::fs::remove_dir_all(&directory).await;
                }
            }
            Ok(())
        } else {
            Err(BrowserError::NotFound(format!(
                "browser space `{space_id}`"
            )))
        }
    }

    /// Launch the managed browser process for a space.
    pub async fn launch_space(&self, space: &BrowserSpace) -> BrowserResult<BrowserSpaceRuntime> {
        let profile_dir = self.ensure_private_profile_dir(space)?;
        let mut extra_args = Vec::new();
        if let Some(extension_arg) = load_extension_arg(&profile_dir)? {
            extra_args.push(extension_arg);
        }
        let config = BrowserLaunchConfig {
            profile_dir,
            display_mode: space.display_mode,
            executable_path: None,
            extra_args,
        };
        let runtime = self.engine.launch_space(space, &config).await?;
        let mut updated = self.hydrate_identity(space.clone());
        updated.status = BrowserSpaceStatus::Active;
        updated.pid = runtime.process_id;
        updated.browser_version = runtime.browser_version.clone();
        updated.updated_at = braid_core::now_ms();
        let profile_scope = updated.profile_scope;
        let user_agent_mode = updated.user_agent_mode;
        let mut persisted = self.storage.upsert_browser_space(&updated).await?;
        persisted.profile_scope = profile_scope;
        persisted.user_agent_mode = user_agent_mode;
        tracing::debug!(
            space_id = %persisted.space_id,
            engine = %runtime.engine,
            "launched managed browser space"
        );
        Ok(runtime)
    }

    /// Stop the managed browser process of a space.
    pub async fn stop_space(&self, space_id: &str) -> BrowserResult<()> {
        self.engine.stop_space(space_id).await?;
        if let Some(mut space) = self.storage.get_browser_space(space_id).await? {
            space.status = BrowserSpaceStatus::Closed;
            space.pid = None;
            space.updated_at = braid_core::now_ms();
            let _ = self.storage.upsert_browser_space(&space).await?;
        }
        Ok(())
    }
}

fn profile_component(name: &str) -> String {
    let mut sanitized: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .collect();
    while sanitized.contains("..") {
        sanitized = sanitized.replace("..", "__");
    }
    if sanitized.starts_with('.') {
        sanitized.replace_range(0..1, "_");
    }
    if sanitized.ends_with('.') {
        sanitized.pop();
        sanitized.push('_');
    }
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        "space".to_owned()
    } else {
        sanitized
    }
}

fn project_profile_dir_name(project_id: &str) -> String {
    let sanitized = profile_component(project_id);
    if sanitized == project_id {
        format!("project-{sanitized}")
    } else {
        let digest = Sha256::digest(project_id.as_bytes());
        let suffix = hex::encode(&digest[..3]);
        format!("project-{sanitized}-{suffix}")
    }
}
