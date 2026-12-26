//! Serialized hot-pluggable plugin service: lifecycle, storage, sidecars, panels and settings.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use braid_protocol::plugin::{
    PluginActionResponse, PluginAuditEntry, PluginAuditResponse, PluginCatalog, PluginCatalogEntry,
    PluginCatalogRelease, PluginCommandInvokeRequest, PluginCommandInvokeResponse,
    PluginContributions, PluginExecutionProfile, PluginInstallRequest, PluginInstallSource,
    PluginInstallSourceKind, PluginListResponse, PluginManifest, PluginPanelActionRequest,
    PluginPanelActionResponse, PluginPanelRenderRequest, PluginPanelRenderResponse,
    PluginSettingsResponse, PluginStatus, PluginSummary, PluginUiNavigation, PluginUiTreeNode,
    PluginValidationReport,
};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::audit::{PluginAuditLog, make_audit_entry, now_millis};
use crate::error::{PluginError, PluginResult};
use crate::hash::{compute_consent_fingerprint, hash_plugin_tree};
use crate::manifest::load_catalog_file;
use crate::sanitize::{
    sanitize_command_response, sanitize_panel_action_response, sanitize_ui_navigation,
    sanitize_ui_tree,
};
use crate::sidecar::{SidecarClient, SidecarHealth};
use crate::store::{
    InstallProvenance, LockedPlugin, PluginLockfile, ensure_plugin_data_dir, load_lockfile,
    read_provenance, read_settings_overrides, remove_plugin_data, remove_plugin_store,
    retain_versions, save_lockfile, stage_version_tree, version_dir, write_current_pointer,
    write_provenance, write_settings_overrides,
};
use crate::validate::{
    execution_privilege_rank, extract_archive_to, load_validated_manifest, resolve_extracted_root,
    validate_plugin_directory, validate_plugin_path,
};

/// Callback invoked after a successful reconcile.
pub type ChangeListener = Arc<dyn Fn(u64, &str) + Send + Sync>;

/// Configuration for one authoritative [`PluginService`].
#[derive(Debug, Clone)]
pub struct PluginServiceConfig {
    pub data_dir: PathBuf,
    pub catalog_paths: Vec<PathBuf>,
    pub bootstrap_official: bool,
    pub official_seed_plugins: Vec<String>,
}

impl PluginServiceConfig {
    /// Create a configuration pointing at `<data_dir>` with the workspace catalog when present.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let mut catalog_paths = Vec::new();
        if let Some(path) = default_catalog_path() {
            catalog_paths.push(path);
        }
        Self {
            data_dir: data_dir.into(),
            catalog_paths,
            bootstrap_official: true,
            official_seed_plugins: vec!["braid.collaboration".into()],
        }
    }

    /// Replace the configured catalog paths.
    pub fn with_catalog_paths(mut self, paths: Vec<PathBuf>) -> Self {
        self.catalog_paths = paths;
        self
    }

    /// Enable or disable first-run official plugin seeding.
    pub fn with_bootstrap_official(mut self, enabled: bool) -> Self {
        self.bootstrap_official = enabled;
        self
    }

    /// Override the catalog entry ids seeded on first run.
    pub fn with_official_seed_plugins(mut self, seeds: Vec<String>) -> Self {
        self.official_seed_plugins = seeds;
        self
    }
}

/// Locate the workspace official catalog using an environment override, the crate source tree,
/// or the current working directory.
pub fn default_catalog_path() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("BRAID_PLUGIN_CATALOG") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut candidates = Vec::new();
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    candidates.push(
        manifest_dir
            .join("..")
            .join("..")
            .join("plugins")
            .join("catalog")
            .join("braid-catalog.json"),
    );
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(
            cwd.join("plugins")
                .join("catalog")
                .join("braid-catalog.json"),
        );
    }
    for candidate in candidates {
        if candidate.is_file() {
            return Some(fs::canonicalize(&candidate).unwrap_or(candidate));
        }
    }
    None
}

struct ActiveSidecar {
    content_hash: String,
    settings: Value,
    client: SidecarClient,
}

struct ServiceState {
    lockfile: PluginLockfile,
    runtimes: HashMap<String, ActiveSidecar>,
    errors: HashMap<String, String>,
}

struct PreparedSource {
    root: PathBuf,
    _temp: Option<tempfile::TempDir>,
    source_record: PluginInstallSource,
    catalog_entry: Option<PluginCatalogEntry>,
}

/// Single authoritative hot-plug plugin host service.
pub struct PluginService {
    config: PluginServiceConfig,
    revision: AtomicU64,
    state: Mutex<ServiceState>,
    active_keys: RwLock<HashSet<String>>,
    change_listener: RwLock<Option<ChangeListener>>,
    audit: PluginAuditLog,
}

impl PluginService {
    /// Create the service, seed official plugins on first run and start enabled sidecars.
    pub async fn new(config: PluginServiceConfig) -> PluginResult<Arc<Self>> {
        let data_dir = config.data_dir.clone();
        fs::create_dir_all(crate::store::plugins_root(&data_dir))?;
        fs::create_dir_all(crate::store::plugins_data_root(&data_dir))?;
        let (lockfile, existed) = load_lockfile(&data_dir)?;
        let revision = lockfile.revision;
        let audit = PluginAuditLog::new(&data_dir);
        let service = Arc::new(Self {
            config,
            revision: AtomicU64::new(revision),
            state: Mutex::new(ServiceState {
                lockfile,
                runtimes: HashMap::new(),
                errors: HashMap::new(),
            }),
            active_keys: RwLock::new(HashSet::new()),
            change_listener: RwLock::new(None),
            audit,
        });
        service.load_catalogs()?;
        if !existed {
            if service.config.bootstrap_official {
                service.bootstrap_official_seed().await?;
            }
        } else {
            let mut state = service.state.lock().await;
            service
                .reconcile_locked(&mut state, "startup", "host")
                .await?;
        }
        Ok(service)
    }

    /// Current monotonic plugin revision.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Fast read-lock query used by host gates to check whether a plugin is active.
    pub fn is_plugin_active(&self, key: &str) -> bool {
        self.active_keys
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .contains(key)
    }

    /// Register or replace the reconcile change listener.
    pub fn set_change_listener<F>(&self, callback: F)
    where
        F: Fn(u64, &str) + Send + Sync + 'static,
    {
        *self
            .change_listener
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(Arc::new(callback));
    }

    /// Validate a local directory or archive and return itemized checks.
    pub async fn validate_path(&self, path: &Path) -> PluginValidationReport {
        let path = path.to_path_buf();
        validate_plugin_path(&path)
    }

    /// List installed plugins plus catalog-available entries.
    pub async fn list_plugins(&self) -> PluginResult<PluginListResponse> {
        let catalogs = self.load_catalogs()?;
        let mut state = self.state.lock().await;
        self.refresh_health_locked(&mut state);
        let plugins = self.build_summaries(&state, &catalogs);
        let revision = self.revision.load(Ordering::SeqCst);
        Ok(PluginListResponse {
            revision,
            plugins,
            catalog_sources: self
                .config
                .catalog_paths
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect(),
        })
    }

    /// Install or upgrade a plugin from a catalog, local directory or archive.
    pub async fn install(
        &self,
        request: PluginInstallRequest,
    ) -> PluginResult<PluginActionResponse> {
        self.install_with_actor(request, "operator", "install")
            .await
    }

    /// Hot-enable an installed plugin.
    pub async fn enable(&self, key: &str) -> PluginResult<PluginActionResponse> {
        let (revision, summary) = {
            let mut state = self.state.lock().await;
            let entry = state
                .lockfile
                .plugins
                .get(key)
                .cloned()
                .filter(LockedPlugin::is_installed)
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            if !entry.enabled
                && let Some(target) = state.lockfile.plugins.get_mut(key)
            {
                target.enabled = true;
                target.updated_at = now_millis();
            }
            state.errors.remove(key);
            let revision = self
                .reconcile_locked(&mut state, "enable", "operator")
                .await?;
            self.audit(make_audit_entry(
                "operator",
                key,
                "enable",
                "ok",
                format!("enabled {}@{}", entry.qualified_key, entry.version),
            ));
            let catalogs = self.load_catalogs().unwrap_or_default();
            let summary = self
                .build_summaries(&state, &catalogs)
                .into_iter()
                .find(|plugin| plugin.qualified_key == key);
            (revision, summary)
        };
        self.notify_change(revision, "enable");
        Ok(PluginActionResponse {
            revision,
            message: format!(
                "Enabled {}",
                summary
                    .as_ref()
                    .map(|item| item.name.as_str())
                    .unwrap_or(key)
            ),
            plugin: summary,
        })
    }

    /// Hot-disable an installed plugin without removing its files or data.
    pub async fn disable(&self, key: &str) -> PluginResult<PluginActionResponse> {
        let (revision, summary) = {
            let mut state = self.state.lock().await;
            let entry = state
                .lockfile
                .plugins
                .get(key)
                .cloned()
                .filter(LockedPlugin::is_installed)
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            if entry.enabled
                && let Some(target) = state.lockfile.plugins.get_mut(key)
            {
                target.enabled = false;
                target.updated_at = now_millis();
            }
            state.errors.remove(key);
            let revision = self
                .reconcile_locked(&mut state, "disable", "operator")
                .await?;
            self.audit(make_audit_entry(
                "operator",
                key,
                "disable",
                "ok",
                format!("disabled {}@{}", entry.qualified_key, entry.version),
            ));
            let catalogs = self.load_catalogs().unwrap_or_default();
            let summary = self
                .build_summaries(&state, &catalogs)
                .into_iter()
                .find(|plugin| plugin.qualified_key == key);
            (revision, summary)
        };
        self.notify_change(revision, "disable");
        Ok(PluginActionResponse {
            revision,
            message: format!(
                "Disabled {}",
                summary
                    .as_ref()
                    .map(|item| item.name.as_str())
                    .unwrap_or(key)
            ),
            plugin: summary,
        })
    }

    /// Hot-upgrade an installed plugin, enforcing explicit approval on access growth.
    pub async fn update(
        &self,
        key: &str,
        approve_access_growth: bool,
    ) -> PluginResult<PluginActionResponse> {
        let (revision, summary) = {
            let mut state = self.state.lock().await;
            let entry = state
                .lockfile
                .plugins
                .get(key)
                .cloned()
                .filter(LockedPlugin::is_installed)
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            let old_manifest = self.manifest_for_lock(&entry);
            let prepared = self.prepare_source(&entry.source, Some(key))?;
            let report = validate_plugin_directory(&prepared.root);
            if !report.valid {
                let detail = format_validation_failure(&report);
                self.audit(make_audit_entry(
                    "operator",
                    key,
                    "update",
                    "blocked",
                    detail.clone(),
                ));
                return Err(PluginError::Validation(detail));
            }
            if report.qualified_key.as_deref() != Some(key) {
                let detail = format!(
                    "update source key `{}` does not match installed key `{key}`",
                    report.qualified_key.as_deref().unwrap_or("unknown")
                );
                self.audit(make_audit_entry(
                    "operator",
                    key,
                    "update",
                    "blocked",
                    detail.clone(),
                ));
                return Err(PluginError::Validation(detail));
            }
            let manifest = load_validated_manifest(&prepared.root)?;
            let content_hash = report
                .content_hash
                .clone()
                .ok_or_else(|| PluginError::Hash("validated tree has no content hash".into()))?;
            self.verify_catalog_release(&prepared, &manifest, &content_hash)?;
            let consent = compute_consent_fingerprint(&manifest, &content_hash);

            if let Some(description) = old_manifest
                .as_ref()
                .and_then(|old| access_growth_description(old, &manifest))
                && !approve_access_growth
            {
                self.audit(make_audit_entry(
                    "operator",
                    key,
                    "update",
                    "blocked",
                    format!("access_growth requires approval: {description}"),
                ));
                return Err(PluginError::AccessGrowth(description));
            }

            let now = now_millis();
            let (official, categories, changelog) = match &prepared.catalog_entry {
                Some(catalog_entry) => {
                    let release = catalog_release_for_version(catalog_entry, &manifest.version);
                    (
                        catalog_entry.official,
                        catalog_entry.categories.clone(),
                        release.and_then(|release| release.changelog.clone()),
                    )
                }
                None => (
                    entry.official,
                    entry.categories.clone(),
                    entry.changelog.clone(),
                ),
            };
            stage_version_tree(&self.config.data_dir, key, &prepared.root, &content_hash)?;
            ensure_plugin_data_dir(&self.config.data_dir, key)?;
            let provenance = InstallProvenance {
                qualified_key: key.to_owned(),
                content_hash: content_hash.clone(),
                consent_fingerprint: consent.clone(),
                version: manifest.version.clone(),
                execution: manifest.execution,
                capabilities: manifest.capabilities.clone(),
                main_present: manifest.main.is_some(),
                manifest: manifest.clone(),
                source: prepared.source_record.clone(),
                official,
                categories: categories.clone(),
                changelog: changelog.clone(),
                installed_at: entry.installed_at,
            };
            write_provenance(&self.config.data_dir, &provenance)?;
            write_current_pointer(&self.config.data_dir, key, &content_hash)?;

            let changed_hash = entry.content_hash != content_hash;
            let (previous_hash, previous_version) = if changed_hash {
                (
                    Some(entry.content_hash.clone()),
                    Some(entry.version.clone()),
                )
            } else {
                (
                    entry.previous_content_hash.clone(),
                    entry.previous_version.clone(),
                )
            };
            let mut keep = vec![content_hash.clone()];
            if let Some(previous) = &previous_hash {
                keep.push(previous.clone());
            }
            retain_versions(&self.config.data_dir, key, &keep)?;

            if let Some(target) = state.lockfile.plugins.get_mut(key) {
                target.version = manifest.version.clone();
                target.content_hash = content_hash.clone();
                target.consent_fingerprint = consent.clone();
                target.previous_content_hash = previous_hash;
                target.previous_version = previous_version;
                target.official = official;
                target.categories = categories;
                target.changelog = changelog;
                target.source = prepared.source_record.clone();
                target.updated_at = now;
            }
            state.errors.remove(key);
            let revision = self
                .reconcile_locked(&mut state, "update", "operator")
                .await?;
            self.audit(make_audit_entry(
                "operator",
                key,
                "update",
                "ok",
                format!(
                    "updated {} {} -> {} ({}{})",
                    key,
                    entry.version,
                    manifest.version,
                    content_hash,
                    if changed_hash {
                        ", previous retained"
                    } else {
                        ""
                    }
                ),
            ));
            let catalogs = self.load_catalogs().unwrap_or_default();
            let summary = self
                .build_summaries(&state, &catalogs)
                .into_iter()
                .find(|plugin| plugin.qualified_key == key);
            (revision, summary)
        };
        self.notify_change(revision, "update");
        Ok(PluginActionResponse {
            revision,
            message: format!(
                "Updated {}",
                summary
                    .as_ref()
                    .map(|item| item.name.as_str())
                    .unwrap_or(key)
            ),
            plugin: summary,
        })
    }

    /// Atomically roll back to the retained previous version after provenance verification.
    pub async fn rollback(&self, key: &str) -> PluginResult<PluginActionResponse> {
        let (revision, summary) = {
            let mut state = self.state.lock().await;
            let entry = state
                .lockfile
                .plugins
                .get(key)
                .cloned()
                .filter(LockedPlugin::is_installed)
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            let previous_hash = entry.previous_content_hash.clone().ok_or_else(|| {
                PluginError::InvalidState(format!(
                    "plugin `{key}` has no previous version for rollback"
                ))
            })?;
            let version_path = version_dir(&self.config.data_dir, key, &previous_hash);
            if !version_path.is_dir() {
                return Err(PluginError::InvalidState(format!(
                    "retained previous version directory for `{key}` is missing"
                )));
            }
            let provenance = read_provenance(&self.config.data_dir, key, &previous_hash)?;
            if provenance.content_hash != previous_hash {
                return Err(PluginError::InvalidState(format!(
                    "previous provenance hash mismatch for `{key}`"
                )));
            }
            let actual_hash = hash_plugin_tree(&version_path)?;
            if actual_hash != previous_hash {
                return Err(PluginError::InvalidState(format!(
                    "retained previous tree hash mismatch for `{key}`"
                )));
            }
            let expected_consent =
                compute_consent_fingerprint(&provenance.manifest, &previous_hash);
            if expected_consent != provenance.consent_fingerprint {
                return Err(PluginError::InvalidState(format!(
                    "previous provenance consent fingerprint mismatch for `{key}`"
                )));
            }
            let old_hash = entry.content_hash.clone();
            let old_version = entry.version.clone();
            write_current_pointer(&self.config.data_dir, key, &previous_hash)?;
            retain_versions(
                &self.config.data_dir,
                key,
                &[previous_hash.clone(), old_hash.clone()],
            )?;

            if let Some(target) = state.lockfile.plugins.get_mut(key) {
                target.version = provenance.version.clone();
                target.content_hash = previous_hash.clone();
                target.consent_fingerprint = provenance.consent_fingerprint.clone();
                target.previous_content_hash = Some(old_hash.clone());
                target.previous_version = Some(old_version.clone());
                target.official = provenance.official;
                target.categories = provenance.categories.clone();
                target.changelog = provenance.changelog.clone();
                target.source = provenance.source.clone();
                target.updated_at = now_millis();
            }
            state.errors.remove(key);
            let revision = self
                .reconcile_locked(&mut state, "rollback", "operator")
                .await?;
            self.audit(make_audit_entry(
                "operator",
                key,
                "rollback",
                "ok",
                format!(
                    "rolled back {} {} -> {} ({})",
                    key, old_version, provenance.version, previous_hash
                ),
            ));
            let catalogs = self.load_catalogs().unwrap_or_default();
            let summary = self
                .build_summaries(&state, &catalogs)
                .into_iter()
                .find(|plugin| plugin.qualified_key == key);
            (revision, summary)
        };
        self.notify_change(revision, "rollback");
        Ok(PluginActionResponse {
            revision,
            message: format!(
                "Rolled back {}",
                summary
                    .as_ref()
                    .map(|item| item.name.as_str())
                    .unwrap_or(key)
            ),
            plugin: summary,
        })
    }

    /// Hot-uninstall a plugin, preserving isolated data unless `purge_data` is true.
    pub async fn uninstall(
        &self,
        key: &str,
        purge_data: bool,
    ) -> PluginResult<PluginActionResponse> {
        let (revision, summary) = {
            let mut state = self.state.lock().await;
            let entry = state
                .lockfile
                .plugins
                .get(key)
                .cloned()
                .filter(LockedPlugin::is_installed)
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            if let Some(target) = state.lockfile.plugins.get_mut(key) {
                target.enabled = false;
                target.installed = false;
                target.uninstalled = true;
                target.dismissed = true;
                target.previous_content_hash = None;
                target.previous_version = None;
                target.updated_at = now_millis();
            }
            state.errors.remove(key);
            let revision = self
                .reconcile_locked(&mut state, "uninstall", "operator")
                .await?;
            remove_plugin_store(&self.config.data_dir, key)?;
            if purge_data {
                remove_plugin_data(&self.config.data_dir, key)?;
            }
            self.audit(make_audit_entry(
                "operator",
                key,
                "uninstall",
                "ok",
                format!(
                    "uninstalled {}@{}; data {}",
                    entry.qualified_key,
                    entry.version,
                    if purge_data { "purged" } else { "preserved" }
                ),
            ));
            let catalogs = self.load_catalogs().unwrap_or_default();
            let summary = self
                .build_summaries(&state, &catalogs)
                .into_iter()
                .find(|plugin| plugin.qualified_key == key);
            (revision, summary)
        };
        self.notify_change(revision, "uninstall");
        Ok(PluginActionResponse {
            revision,
            message: format!(
                "Uninstalled {}",
                summary
                    .as_ref()
                    .map(|item| item.name.as_str())
                    .unwrap_or(key)
            ),
            plugin: summary,
        })
    }

    /// Read effective settings for one installed plugin.
    pub async fn get_settings(&self, key: &str) -> PluginResult<PluginSettingsResponse> {
        let state = self.state.lock().await;
        let entry = self
            .installed_entry(&state, key)
            .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
        let manifest = self.manifest_for_lock(entry).ok_or_else(|| {
            PluginError::InvalidState(format!("manifest for `{key}` is unavailable"))
        })?;
        let overrides = read_settings_overrides(&self.config.data_dir, key)?;
        Ok(PluginSettingsResponse {
            qualified_key: key.to_owned(),
            values: effective_settings(&manifest, &overrides),
        })
    }

    /// Validate and persist declarative settings updates, then hot-reconcile sidecars.
    pub async fn update_settings(
        &self,
        key: &str,
        values: Value,
    ) -> PluginResult<PluginSettingsResponse> {
        let (revision, response) = {
            let mut state = self.state.lock().await;
            let entry = self
                .installed_entry(&state, key)
                .cloned()
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            let manifest = self.manifest_for_lock(&entry).ok_or_else(|| {
                PluginError::InvalidState(format!("manifest for `{key}` is unavailable"))
            })?;
            let Value::Object(updates) = values else {
                return Err(PluginError::Validation(
                    "settings values must be a JSON object".into(),
                ));
            };
            validate_settings_update(&manifest, &updates)?;
            let mut overrides = read_settings_overrides(&self.config.data_dir, key)?;
            for (name, value) in &updates {
                overrides.insert(name.clone(), value.clone());
            }
            write_settings_overrides(&self.config.data_dir, key, &overrides)?;
            let revision = self
                .reconcile_locked(&mut state, "settings", "operator")
                .await?;
            let mut public_keys = Vec::new();
            let mut secret_count = 0usize;
            for key in updates.keys() {
                let is_secret = manifest
                    .contributes
                    .settings
                    .iter()
                    .any(|setting| setting.key == *key && setting.secret);
                if is_secret {
                    secret_count += 1;
                } else {
                    public_keys.push(key.clone());
                }
            }
            let detail = if secret_count == 0 {
                format!("updated settings keys: {}", public_keys.join(", "))
            } else if public_keys.is_empty() {
                format!("updated {secret_count} secret setting(s)")
            } else {
                format!(
                    "updated settings keys: {}; updated {secret_count} secret setting(s)",
                    public_keys.join(", ")
                )
            };
            self.audit(make_audit_entry(
                "operator",
                key,
                "settings_update",
                "ok",
                detail,
            ));
            let response = PluginSettingsResponse {
                qualified_key: key.to_owned(),
                values: effective_settings(&manifest, &overrides),
            };
            (revision, response)
        };
        self.notify_change(revision, "settings");
        Ok(response)
    }

    /// Render one panel contribution, either a static JSON tree or a sidecar dynamic tree.
    pub async fn render_panel(
        &self,
        key: &str,
        panel_id: &str,
        request: PluginPanelRenderRequest,
    ) -> PluginResult<PluginPanelRenderResponse> {
        let mut state = self.state.lock().await;
        self.refresh_health_locked(&mut state);
        let entry = self
            .installed_entry(&state, key)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
        if !entry.enabled {
            return Err(PluginError::InvalidState(format!(
                "plugin `{key}` is disabled"
            )));
        }
        let manifest = self.manifest_for_lock(&entry).ok_or_else(|| {
            PluginError::InvalidState(format!("manifest for `{key}` is unavailable"))
        })?;
        let panel = manifest
            .contributes
            .panels
            .iter()
            .find(|panel| panel.id == panel_id)
            .cloned()
            .ok_or_else(|| {
                PluginError::NotFound(format!("panel `{panel_id}` is not contributed by `{key}`"))
            })?;
        let context = json!({
            "thread_id": request.thread_id,
            "project_id": request.project_id,
            "surface": request.surface,
            "scope": request.scope,
        });
        if manifest.execution == PluginExecutionProfile::Sidecar {
            let response = {
                let Some(runtime) = state.runtimes.get_mut(key) else {
                    return Err(PluginError::InvalidState(
                        self.sidecar_state_message(&state, key),
                    ));
                };
                runtime.client.render_panel(panel_id, &context).await
            };
            match response {
                Ok((title, nodes)) => {
                    sanitize_ui_tree(&manifest, &nodes)?;
                    Ok(PluginPanelRenderResponse {
                        title: if title.trim().is_empty() {
                            panel.title
                        } else {
                            title
                        },
                        nodes,
                        updated_at: now_millis(),
                    })
                }
                Err(error) => {
                    self.fail_runtime(&mut state, key, error.to_string()).await;
                    Err(error)
                }
            }
        } else {
            let (title, nodes) = render_static_panel(
                &self.config.data_dir,
                &entry,
                panel_id,
                &panel.title,
                &panel.entry,
            )?;
            sanitize_ui_tree(&manifest, &nodes)?;
            Ok(PluginPanelRenderResponse {
                title,
                nodes,
                updated_at: now_millis(),
            })
        }
    }

    /// Invoke one action on a panel, forwarding to the sidecar when needed.
    pub async fn invoke_panel_action(
        &self,
        key: &str,
        panel_id: &str,
        request: PluginPanelActionRequest,
    ) -> PluginResult<PluginPanelActionResponse> {
        let mut state = self.state.lock().await;
        self.refresh_health_locked(&mut state);
        let entry = self
            .installed_entry(&state, key)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
        if !entry.enabled {
            return Err(PluginError::InvalidState(format!(
                "plugin `{key}` is disabled"
            )));
        }
        let manifest = self.manifest_for_lock(&entry).ok_or_else(|| {
            PluginError::InvalidState(format!("manifest for `{key}` is unavailable"))
        })?;
        let panel = manifest
            .contributes
            .panels
            .iter()
            .find(|panel| panel.id == panel_id)
            .cloned()
            .ok_or_else(|| {
                PluginError::NotFound(format!("panel `{panel_id}` is not contributed by `{key}`"))
            })?;
        let context = json!({
            "thread_id": request.thread_id,
            "project_id": request.project_id,
            "surface": request.surface,
            "scope": request.scope,
        });
        let response = if manifest.execution == PluginExecutionProfile::Sidecar {
            let result = {
                let Some(runtime) = state.runtimes.get_mut(key) else {
                    return Err(PluginError::InvalidState(
                        self.sidecar_state_message(&state, key),
                    ));
                };
                runtime
                    .client
                    .panel_action(
                        panel_id,
                        &request.action_id,
                        request.payload.as_ref(),
                        &context,
                    )
                    .await
            };
            match result {
                Ok(response) => response,
                Err(error) => {
                    self.fail_runtime(&mut state, key, error.to_string()).await;
                    return Err(error);
                }
            }
        } else {
            let (_, nodes) = render_static_panel(
                &self.config.data_dir,
                &entry,
                panel_id,
                &panel.title,
                &panel.entry,
            )?;
            PluginPanelActionResponse {
                ok: true,
                message: Some(format!(
                    "static panel action `{}` acknowledged for `{key}`",
                    request.action_id
                )),
                nodes: Some(nodes),
                close_dialog: false,
                ..PluginPanelActionResponse::default()
            }
        };
        sanitize_panel_action_response(&manifest, &response)?;
        self.audit(make_audit_entry(
            "operator",
            key,
            "panel_action",
            if response.ok { "ok" } else { "error" },
            format!(
                "panel `{panel_id}` action `{}`: {}",
                request.action_id,
                response.message.clone().unwrap_or_default()
            ),
        ));
        Ok(response)
    }

    /// Invoke one contributed command, using declarative navigation or a sidecar round-trip.
    pub async fn invoke_command(
        &self,
        key: &str,
        command_id: &str,
        request: PluginCommandInvokeRequest,
    ) -> PluginResult<PluginCommandInvokeResponse> {
        let mut state = self.state.lock().await;
        self.refresh_health_locked(&mut state);
        let entry = self
            .installed_entry(&state, key)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
        if !entry.enabled {
            return Err(PluginError::InvalidState(format!(
                "plugin `{key}` is disabled"
            )));
        }
        let manifest = self.manifest_for_lock(&entry).ok_or_else(|| {
            PluginError::InvalidState(format!("manifest for `{key}` is unavailable"))
        })?;
        let command = manifest
            .contributes
            .commands
            .iter()
            .find(|command| command.id == command_id)
            .cloned()
            .ok_or_else(|| {
                PluginError::NotFound(format!(
                    "command `{command_id}` is not contributed by `{key}`"
                ))
            })?;

        if let Some(action) = &command.action {
            let navigation = PluginUiNavigation {
                kind: action.kind,
                section_id: action.section_id.clone(),
                panel_id: action.panel_id.clone(),
                scope: action.scope.clone(),
            };
            if let Err(error) = sanitize_ui_navigation(&manifest, &navigation) {
                self.audit(make_audit_entry(
                    "operator",
                    key,
                    "command_invoke",
                    "error",
                    format!("command `{command_id}`: {error}"),
                ));
                return Err(error);
            }
            self.audit(make_audit_entry(
                "operator",
                key,
                "command_invoke",
                "ok",
                format!("command `{command_id}` navigates declaratively"),
            ));
            return Ok(PluginCommandInvokeResponse {
                ok: true,
                navigation: Some(navigation),
                close_dialog: false,
                ..PluginCommandInvokeResponse::default()
            });
        }

        if manifest.execution != PluginExecutionProfile::Sidecar {
            let message = format!(
                "command `{command_id}` on plugin `{key}` has no declarative action and requires a sidecar runtime"
            );
            self.audit(make_audit_entry(
                "operator",
                key,
                "command_invoke",
                "error",
                format!("command `{command_id}`: {message}"),
            ));
            return Err(PluginError::InvalidState(message));
        }

        let result = {
            let Some(runtime) = state.runtimes.get_mut(key) else {
                return Err(PluginError::InvalidState(
                    self.sidecar_state_message(&state, key),
                ));
            };
            runtime.client.invoke_command(command_id, &request).await
        };
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.fail_runtime(&mut state, key, error.to_string()).await;
                self.audit(make_audit_entry(
                    "operator",
                    key,
                    "command_invoke",
                    "error",
                    format!("command `{command_id}`: {error}"),
                ));
                return Err(error);
            }
        };
        if let Err(error) = sanitize_command_response(&manifest, &response) {
            self.audit(make_audit_entry(
                "operator",
                key,
                "command_invoke",
                "error",
                format!("command `{command_id}`: {error}"),
            ));
            return Err(error);
        }
        let outcome = if response.ok { "ok" } else { "error" };
        let detail = response
            .message
            .as_deref()
            .filter(|message| !message.trim().is_empty())
            .map(|message| format!("command `{command_id}`: {message}"))
            .unwrap_or_else(|| format!("command `{command_id}`"));
        self.audit(make_audit_entry(
            "operator",
            key,
            "command_invoke",
            outcome,
            detail,
        ));
        Ok(response)
    }

    /// Read recent audit entries (chronological order of the most recent `limit` items).
    pub fn list_audit(&self, limit: usize) -> PluginAuditResponse {
        match self.audit.list_recent(limit) {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(target: "braid_plugins", "cannot read plugin audit log: {error}");
                PluginAuditResponse::default()
            }
        }
    }

    /// Trigger a full serialized reconcile for the given reason.
    pub async fn reconcile(&self, reason: &str) -> PluginResult<u64> {
        let revision = {
            let mut state = self.state.lock().await;
            self.reconcile_locked(&mut state, reason, "host").await?
        };
        self.notify_change(revision, reason);
        Ok(revision)
    }

    async fn install_with_actor(
        &self,
        request: PluginInstallRequest,
        actor: &str,
        reason: &str,
    ) -> PluginResult<PluginActionResponse> {
        let prepared = self.prepare_source(&request.source, None)?;
        let report = validate_plugin_directory(&prepared.root);
        if !report.valid {
            let detail = format_validation_failure(&report);
            let key = report
                .qualified_key
                .clone()
                .unwrap_or_else(|| request.source.location.clone());
            self.audit(make_audit_entry(
                actor,
                &key,
                "install",
                "blocked",
                detail.clone(),
            ));
            return Err(PluginError::Validation(detail));
        }
        let key = report.qualified_key.clone().ok_or_else(|| {
            PluginError::Validation("validated manifest has no qualified key".into())
        })?;
        let manifest = load_validated_manifest(&prepared.root)?;
        let content_hash = report
            .content_hash
            .clone()
            .ok_or_else(|| PluginError::Hash("validated tree has no content hash".into()))?;
        self.verify_catalog_release(&prepared, &manifest, &content_hash)?;
        let consent = compute_consent_fingerprint(&manifest, &content_hash);

        let (revision, summary) = {
            let mut state = self.state.lock().await;
            let existing = state
                .lockfile
                .plugins
                .get(&key)
                .cloned()
                .filter(LockedPlugin::is_installed);
            if let Some(description) = existing
                .as_ref()
                .and_then(|old| self.manifest_for_lock(old))
                .and_then(|old_manifest| access_growth_description(&old_manifest, &manifest))
                && !request.approve_access_growth
            {
                self.audit(make_audit_entry(
                    actor,
                    &key,
                    "install",
                    "blocked",
                    format!("access_growth requires approval: {description}"),
                ));
                return Err(PluginError::AccessGrowth(description));
            }

            let now = now_millis();
            let (official, categories, changelog) = match &prepared.catalog_entry {
                Some(catalog_entry) => {
                    let release = catalog_release_for_version(catalog_entry, &manifest.version);
                    (
                        catalog_entry.official,
                        catalog_entry.categories.clone(),
                        release.and_then(|release| release.changelog.clone()),
                    )
                }
                None => (
                    existing
                        .as_ref()
                        .map(|entry| entry.official)
                        .unwrap_or(false),
                    existing
                        .as_ref()
                        .map(|entry| entry.categories.clone())
                        .unwrap_or_default(),
                    None,
                ),
            };
            stage_version_tree(&self.config.data_dir, &key, &prepared.root, &content_hash)?;
            ensure_plugin_data_dir(&self.config.data_dir, &key)?;
            let installed_at = existing
                .as_ref()
                .map(|entry| entry.installed_at)
                .unwrap_or(now);
            let provenance = InstallProvenance {
                qualified_key: key.clone(),
                content_hash: content_hash.clone(),
                consent_fingerprint: consent.clone(),
                version: manifest.version.clone(),
                execution: manifest.execution,
                capabilities: manifest.capabilities.clone(),
                main_present: manifest.main.is_some(),
                manifest: manifest.clone(),
                source: prepared.source_record.clone(),
                official,
                categories: categories.clone(),
                changelog: changelog.clone(),
                installed_at,
            };
            write_provenance(&self.config.data_dir, &provenance)?;
            write_current_pointer(&self.config.data_dir, &key, &content_hash)?;

            let (previous_hash, previous_version) = match &existing {
                Some(old) if old.content_hash != content_hash => {
                    (Some(old.content_hash.clone()), Some(old.version.clone()))
                }
                Some(old) => (
                    old.previous_content_hash.clone(),
                    old.previous_version.clone(),
                ),
                None => (None, None),
            };
            let mut keep = vec![content_hash.clone()];
            if let Some(previous) = &previous_hash {
                keep.push(previous.clone());
            }
            retain_versions(&self.config.data_dir, &key, &keep)?;

            let locked = LockedPlugin {
                qualified_key: key.clone(),
                id: manifest.id.clone(),
                publisher: manifest.publisher.clone(),
                version: manifest.version.clone(),
                content_hash: content_hash.clone(),
                previous_content_hash: previous_hash,
                previous_version,
                consent_fingerprint: consent.clone(),
                enabled: true,
                installed: true,
                uninstalled: false,
                dismissed: false,
                official,
                categories,
                source: prepared.source_record.clone(),
                changelog,
                installed_at,
                updated_at: now,
            };
            state.lockfile.plugins.insert(key.clone(), locked);
            state.errors.remove(&key);
            let revision = self.reconcile_locked(&mut state, reason, actor).await?;
            self.audit(make_audit_entry(
                actor,
                &key,
                "install",
                "ok",
                format!(
                    "installed {}@{} ({}) from {:?}",
                    key, manifest.version, content_hash, prepared.source_record.kind
                ),
            ));
            let catalogs = self.load_catalogs().unwrap_or_default();
            let summary = self
                .build_summaries(&state, &catalogs)
                .into_iter()
                .find(|plugin| plugin.qualified_key == key);
            (revision, summary)
        };
        self.notify_change(revision, reason);
        let message = match &summary {
            Some(item) if item.status == PluginStatus::Error => format!(
                "Installed {} {} but activation failed: {}",
                item.name,
                item.version,
                item.error_message.clone().unwrap_or_default()
            ),
            Some(item) => format!("Installed {} {}", item.name, item.version),
            None => format!("Installed {key}"),
        };
        Ok(PluginActionResponse {
            revision,
            plugin: summary,
            message,
        })
    }

    async fn bootstrap_official_seed(&self) -> PluginResult<()> {
        let catalogs = self.load_catalogs()?;
        let seeds = self.config.official_seed_plugins.clone();
        for seed in seeds {
            let Some((_, entry)) = find_catalog_entry(&catalogs, &seed) else {
                continue;
            };
            let request = PluginInstallRequest {
                source: PluginInstallSource {
                    kind: PluginInstallSourceKind::Catalog,
                    location: entry.id.clone(),
                },
                approve_access_growth: true,
            };
            self.install_with_actor(request, "bootstrap", "bootstrap")
                .await?;
        }
        Ok(())
    }

    fn load_catalogs(&self) -> PluginResult<Vec<(PathBuf, PluginCatalog)>> {
        let mut catalogs = Vec::new();
        for path in &self.config.catalog_paths {
            let catalog = load_catalog_file(path)?;
            catalogs.push((path.clone(), catalog));
        }
        Ok(catalogs)
    }

    fn prepare_source(
        &self,
        source: &PluginInstallSource,
        key_hint: Option<&str>,
    ) -> PluginResult<PreparedSource> {
        match source.kind {
            PluginInstallSourceKind::LocalPath => {
                let path = PathBuf::from(&source.location);
                let meta = fs::symlink_metadata(&path).map_err(|error| {
                    PluginError::Validation(format!(
                        "local plugin path {} is unavailable: {error}",
                        path.display()
                    ))
                })?;
                if meta.file_type().is_symlink() {
                    return Err(PluginError::Validation(
                        "local plugin path must not be a symlink".into(),
                    ));
                }
                if meta.is_dir() {
                    Ok(PreparedSource {
                        root: path.clone(),
                        _temp: None,
                        source_record: PluginInstallSource {
                            kind: PluginInstallSourceKind::LocalPath,
                            location: canonical_to_string(&path),
                        },
                        catalog_entry: None,
                    })
                } else if meta.is_file() {
                    self.prepare_archive_source(&path, PluginInstallSourceKind::LocalPath)
                } else {
                    Err(PluginError::Validation(
                        "local plugin path must be a directory or archive".into(),
                    ))
                }
            }
            PluginInstallSourceKind::Archive => {
                let path = PathBuf::from(&source.location);
                self.prepare_archive_source(&path, PluginInstallSourceKind::Archive)
            }
            PluginInstallSourceKind::Catalog => {
                let catalogs = self.load_catalogs()?;
                let found = find_catalog_entry(&catalogs, &source.location)
                    .or_else(|| key_hint.and_then(|key| find_catalog_entry(&catalogs, key)));
                let Some((catalog_path, entry)) = found else {
                    return Err(PluginError::NotFound(format!(
                        "catalog entry `{}` is not present in configured catalogs",
                        source.location
                    )));
                };
                self.prepare_catalog_entry(&catalog_path, entry)
            }
            PluginInstallSourceKind::Unknown => Err(PluginError::Validation(
                "unknown install source kind".into(),
            )),
        }
    }

    fn prepare_archive_source(
        &self,
        path: &Path,
        kind: PluginInstallSourceKind,
    ) -> PluginResult<PreparedSource> {
        if !path.is_file() {
            return Err(PluginError::Validation(format!(
                "plugin archive {} does not exist",
                path.display()
            )));
        }
        let temp = tempfile::tempdir()?;
        extract_archive_to(path, temp.path())?;
        let root = resolve_extracted_root(temp.path());
        if !root.join("braid-plugin.json").is_file() {
            return Err(PluginError::Validation(
                "archive root does not contain braid-plugin.json".into(),
            ));
        }
        Ok(PreparedSource {
            root,
            _temp: Some(temp),
            source_record: PluginInstallSource {
                kind,
                location: canonical_to_string(path),
            },
            catalog_entry: None,
        })
    }

    fn prepare_catalog_entry(
        &self,
        catalog_path: &Path,
        entry: PluginCatalogEntry,
    ) -> PluginResult<PreparedSource> {
        match entry.source.kind {
            PluginInstallSourceKind::LocalPath => {
                let path = resolve_catalog_location(catalog_path, &entry.source.location);
                let meta = fs::symlink_metadata(&path).map_err(|error| {
                    PluginError::Validation(format!(
                        "catalog plugin path {} is unavailable: {error}",
                        path.display()
                    ))
                })?;
                if meta.file_type().is_symlink() {
                    return Err(PluginError::Validation(
                        "catalog plugin path must not be a symlink".into(),
                    ));
                }
                if meta.is_dir() {
                    Ok(PreparedSource {
                        root: path,
                        _temp: None,
                        source_record: PluginInstallSource {
                            kind: PluginInstallSourceKind::Catalog,
                            location: entry.id.clone(),
                        },
                        catalog_entry: Some(entry),
                    })
                } else if meta.is_file() {
                    let mut prepared =
                        self.prepare_archive_source(&path, PluginInstallSourceKind::Catalog)?;
                    prepared.catalog_entry = Some(entry);
                    Ok(prepared)
                } else {
                    Err(PluginError::Validation(format!(
                        "catalog plugin path {} is not a directory or archive",
                        path.display()
                    )))
                }
            }
            PluginInstallSourceKind::Archive => {
                let path = resolve_catalog_location(catalog_path, &entry.source.location);
                let mut prepared =
                    self.prepare_archive_source(&path, PluginInstallSourceKind::Catalog)?;
                prepared.catalog_entry = Some(entry);
                Ok(prepared)
            }
            PluginInstallSourceKind::Catalog => Err(PluginError::Validation(
                "catalog entries cannot reference another catalog".into(),
            )),
            PluginInstallSourceKind::Unknown => Err(PluginError::Validation(
                "unknown catalog source kind".into(),
            )),
        }
    }

    fn verify_catalog_release(
        &self,
        prepared: &PreparedSource,
        manifest: &PluginManifest,
        content_hash: &str,
    ) -> PluginResult<()> {
        let Some(entry) = &prepared.catalog_entry else {
            return Ok(());
        };
        if let Some(release) = entry
            .releases
            .iter()
            .find(|release| release.version == manifest.version)
        {
            if let Some(expected) = &release.content_hash
                && expected != content_hash
            {
                let detail = format!(
                    "catalog contentHash for {}@{} is {expected}, but package hash is {content_hash}",
                    entry.id, manifest.version
                );
                self.audit(make_audit_entry(
                    "operator",
                    &entry.id,
                    "install",
                    "blocked",
                    detail.clone(),
                ));
                return Err(PluginError::Validation(detail));
            }
            if release.execution != manifest.execution {
                return Err(PluginError::Validation(format!(
                    "catalog execution profile for {}@{} does not match manifest",
                    entry.id, manifest.version
                )));
            }
        }
        Ok(())
    }

    async fn reconcile_locked(
        &self,
        state: &mut ServiceState,
        reason: &str,
        actor: &str,
    ) -> PluginResult<u64> {
        let mut desired_sidecars: HashMap<String, (LockedPlugin, PluginManifest, Value)> =
            HashMap::new();
        let mut desired_active: HashSet<String> = HashSet::new();

        for (key, entry) in &state.lockfile.plugins {
            if !entry.is_installed() || !entry.enabled {
                continue;
            }
            let Some(manifest) = self.manifest_for_lock(entry) else {
                state.errors.insert(
                    key.clone(),
                    "installed manifest is missing or invalid".into(),
                );
                continue;
            };
            if manifest.execution == PluginExecutionProfile::Sidecar {
                let overrides = match read_settings_overrides(&self.config.data_dir, key) {
                    Ok(overrides) => overrides,
                    Err(error) => {
                        state.errors.insert(key.clone(), error.to_string());
                        continue;
                    }
                };
                let settings = effective_settings(&manifest, &overrides);
                desired_sidecars.insert(key.clone(), (entry.clone(), manifest, settings));
            } else {
                if state.errors.remove(key).is_some() {
                    tracing::debug!(target: "braid_plugins", "cleared error for {key} on reconcile");
                }
                desired_active.insert(key.clone());
            }
        }

        // Stop runtimes that are no longer desired or whose content/settings changed.
        let runtime_keys: Vec<String> = state.runtimes.keys().cloned().collect();
        for key in runtime_keys {
            let should_stop = match desired_sidecars.get(&key) {
                None => true,
                Some((entry, _, settings)) => match state.runtimes.get(&key) {
                    Some(runtime) => {
                        runtime.content_hash != entry.content_hash || runtime.settings != *settings
                    }
                    None => true,
                },
            };
            if should_stop && let Some(mut runtime) = state.runtimes.remove(&key) {
                runtime.client.deactivate().await;
            }
        }

        // Start or adopt desired sidecars.
        for (key, (entry, manifest, settings)) in desired_sidecars {
            if state.errors.contains_key(&key) {
                continue;
            }
            if let Some(runtime) = state.runtimes.get_mut(&key) {
                match runtime.client.health() {
                    SidecarHealth::Running => {
                        desired_active.insert(key.clone());
                        continue;
                    }
                    SidecarHealth::Exited(code) => {
                        let message = format!(
                            "sidecar exited unexpectedly with status {}",
                            code.map(|value| value.to_string())
                                .unwrap_or_else(|| "signal".into())
                        );
                        if state.runtimes.remove(&key).is_some() {
                            // The exited process is detached; its health was already observed.
                        }
                        self.set_runtime_error(state, &key, message);
                        continue;
                    }
                    SidecarHealth::Error(error) => {
                        if state.runtimes.remove(&key).is_some() {
                            // The exited process is detached; its health was already observed.
                        }
                        self.set_runtime_error(state, &key, error);
                        continue;
                    }
                }
            }
            let Some(main) = manifest.main.as_deref() else {
                self.set_runtime_error(
                    state,
                    &key,
                    "sidecar manifest has no main entrypoint".into(),
                );
                continue;
            };
            let data_dir = match ensure_plugin_data_dir(&self.config.data_dir, &key) {
                Ok(dir) => dir,
                Err(error) => {
                    self.set_runtime_error(state, &key, error.to_string());
                    continue;
                }
            };
            let root = version_dir(&self.config.data_dir, &key, &entry.content_hash);
            let mut client = match SidecarClient::spawn(&key, &root, main, &data_dir).await {
                Ok(client) => client,
                Err(error) => {
                    self.set_runtime_error(state, &key, error.to_string());
                    continue;
                }
            };
            match client.activate(&entry.version, &settings).await {
                Ok(_ack) => {
                    state.runtimes.insert(
                        key.clone(),
                        ActiveSidecar {
                            content_hash: entry.content_hash.clone(),
                            settings,
                            client,
                        },
                    );
                    desired_active.insert(key.clone());
                    self.audit(make_audit_entry(
                        actor,
                        &key,
                        "activate",
                        "ok",
                        format!("sidecar activated {}@{}", key, entry.version),
                    ));
                }
                Err(error) => {
                    client.deactivate().await;
                    self.set_runtime_error(state, &key, error.to_string());
                }
            }
        }

        // Remove active entries for keys that are no longer installed or enabled.
        for key in state.lockfile.plugins.keys() {
            let Some(entry) = state.lockfile.plugins.get(key) else {
                continue;
            };
            if !entry.is_installed() || !entry.enabled {
                desired_active.remove(key);
            }
        }

        {
            let mut active = self
                .active_keys
                .write()
                .unwrap_or_else(|error| error.into_inner());
            *active = desired_active;
        }
        state.lockfile.revision = state.lockfile.revision.saturating_add(1);
        let revision = state.lockfile.revision;
        self.revision.store(revision, Ordering::SeqCst);
        save_lockfile(&self.config.data_dir, &state.lockfile)?;
        tracing::debug!(target: "braid_plugins", "reconciled plugins reason={reason} revision={revision}");
        Ok(revision)
    }

    fn refresh_health_locked(&self, state: &mut ServiceState) {
        let mut dead = Vec::new();
        for (key, runtime) in state.runtimes.iter_mut() {
            match runtime.client.health() {
                SidecarHealth::Running => {}
                SidecarHealth::Exited(code) => dead.push((
                    key.clone(),
                    format!(
                        "sidecar exited unexpectedly with status {}",
                        code.map(|value| value.to_string())
                            .unwrap_or_else(|| "signal".into())
                    ),
                )),
                SidecarHealth::Error(error) => dead.push((key.clone(), error)),
            }
        }
        for (key, message) in dead {
            state.runtimes.remove(&key);
            self.set_runtime_error(state, &key, message);
        }
    }

    async fn fail_runtime(&self, state: &mut ServiceState, key: &str, message: String) {
        if let Some(mut runtime) = state.runtimes.remove(key) {
            runtime.client.deactivate().await;
        }
        self.set_runtime_error(state, key, message);
    }

    fn set_runtime_error(&self, state: &mut ServiceState, key: &str, message: String) {
        let is_new = state
            .errors
            .get(key)
            .map(|existing| existing != &message)
            .unwrap_or(true);
        state.errors.insert(key.to_owned(), message.clone());
        self.active_keys
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .remove(key);
        if is_new {
            self.audit(make_audit_entry(
                "host",
                key,
                "sidecar_error",
                "error",
                message,
            ));
        }
    }

    fn sidecar_state_message(&self, state: &ServiceState, key: &str) -> String {
        if let Some(error) = state.errors.get(key) {
            format!("plugin `{key}` sidecar is not running: {error}")
        } else {
            format!("plugin `{key}` has no active sidecar runtime")
        }
    }

    fn installed_entry<'a>(&self, state: &'a ServiceState, key: &str) -> Option<&'a LockedPlugin> {
        state
            .lockfile
            .plugins
            .get(key)
            .filter(|entry| entry.is_installed())
    }

    fn manifest_for_lock(&self, entry: &LockedPlugin) -> Option<PluginManifest> {
        if let Ok(provenance) = read_provenance(
            &self.config.data_dir,
            &entry.qualified_key,
            &entry.content_hash,
        ) && provenance.content_hash == entry.content_hash
            && provenance.qualified_key == entry.qualified_key
        {
            return Some(provenance.manifest);
        }
        let dir = version_dir(
            &self.config.data_dir,
            &entry.qualified_key,
            &entry.content_hash,
        );
        load_validated_manifest(&dir).ok()
    }

    fn build_summaries(
        &self,
        state: &ServiceState,
        catalogs: &[(PathBuf, PluginCatalog)],
    ) -> Vec<PluginSummary> {
        let mut summaries = Vec::new();
        let mut seen = HashSet::new();
        let active = self
            .active_keys
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();

        let mut keys: Vec<&String> = state.lockfile.plugins.keys().collect();
        keys.sort();
        for key in keys {
            let entry = &state.lockfile.plugins[key];
            if !entry.is_installed() {
                continue;
            }
            seen.insert(key.clone());
            let manifest = self.manifest_for_lock(entry);
            let error_message = state.errors.get(key).cloned().or_else(|| {
                manifest
                    .is_none()
                    .then(|| "installed manifest is missing or invalid".to_owned())
            });
            let status = if error_message.is_some() {
                PluginStatus::Error
            } else if !entry.enabled {
                PluginStatus::Disabled
            } else if active.contains(key) {
                PluginStatus::Active
            } else {
                PluginStatus::Installed
            };
            let catalog_match = find_catalog_entry(catalogs, key);
            let latest_release = catalog_match
                .as_ref()
                .and_then(|(_, catalog_entry)| latest_catalog_release(catalog_entry));
            let latest_version = latest_release
                .map(|release| release.version.clone())
                .filter(|version| *version != entry.version);
            let access_growth = match (manifest.as_ref(), latest_release) {
                (Some(current), Some(latest)) => access_growth_between(current, latest),
                _ => false,
            };
            let default_manifest = PluginManifest {
                schema: "braid-plugin".into(),
                id: entry.id.clone(),
                publisher: entry.publisher.clone(),
                name: entry.id.clone(),
                version: entry.version.clone(),
                execution: PluginExecutionProfile::Unknown,
                ..PluginManifest::default()
            };
            let manifest = manifest.unwrap_or(default_manifest);
            let changelog = match catalog_match.as_ref() {
                Some((_, catalog_entry)) => {
                    catalog_release_for_version(catalog_entry, &entry.version)
                        .and_then(|release| release.changelog.clone())
                        .or_else(|| latest_release.and_then(|release| release.changelog.clone()))
                        .or_else(|| entry.changelog.clone())
                }
                None => entry.changelog.clone(),
            };
            summaries.push(PluginSummary {
                qualified_key: entry.qualified_key.clone(),
                id: entry.id.clone(),
                publisher: entry.publisher.clone(),
                name: manifest.name.clone(),
                description: manifest.description.clone().unwrap_or_default(),
                version: entry.version.clone(),
                latest_version,
                previous_version: entry.previous_version.clone(),
                execution: manifest.execution,
                status,
                installed: true,
                enabled: entry.enabled,
                official: entry.official,
                categories: entry.categories.clone(),
                content_hash: Some(entry.content_hash.clone()),
                consent_fingerprint: Some(entry.consent_fingerprint.clone()),
                access_growth,
                capabilities: manifest.capabilities.clone(),
                contributes: manifest.contributes.clone(),
                source: Some(entry.source.clone()),
                changelog,
                error_message,
                manifest: Some(manifest),
                installed_at: Some(entry.installed_at),
                updated_at: Some(entry.updated_at),
            });
        }

        for (_, catalog) in catalogs {
            for catalog_entry in &catalog.plugins {
                if seen.contains(&catalog_entry.id) {
                    continue;
                }
                let latest = latest_catalog_release(catalog_entry);
                let (publisher, id) = catalog_entry
                    .id
                    .split_once('.')
                    .map(|(publisher, id)| (publisher.to_owned(), id.to_owned()))
                    .unwrap_or_else(|| (String::new(), catalog_entry.id.clone()));
                let (version, execution, capabilities, content_hash, changelog) = match latest {
                    Some(release) => (
                        release.version.clone(),
                        release.execution,
                        release.capabilities.clone(),
                        release.content_hash.clone(),
                        release.changelog.clone(),
                    ),
                    None => (
                        String::new(),
                        PluginExecutionProfile::Unknown,
                        Vec::new(),
                        None,
                        None,
                    ),
                };
                summaries.push(PluginSummary {
                    qualified_key: catalog_entry.id.clone(),
                    id,
                    publisher,
                    name: catalog_entry.name.clone(),
                    description: catalog_entry.description.clone(),
                    version: version.clone(),
                    latest_version: Some(version),
                    previous_version: None,
                    execution,
                    status: PluginStatus::Available,
                    installed: false,
                    enabled: false,
                    official: catalog_entry.official,
                    categories: catalog_entry.categories.clone(),
                    content_hash,
                    consent_fingerprint: None,
                    access_growth: false,
                    capabilities,
                    contributes: PluginContributions::default(),
                    source: Some(PluginInstallSource {
                        kind: PluginInstallSourceKind::Catalog,
                        location: catalog_entry.id.clone(),
                    }),
                    changelog,
                    error_message: None,
                    manifest: None,
                    installed_at: None,
                    updated_at: None,
                });
            }
        }
        summaries.sort_by(|left, right| left.qualified_key.cmp(&right.qualified_key));
        summaries
    }

    fn audit(&self, entry: PluginAuditEntry) {
        if let Err(error) = self.audit.append(&entry) {
            tracing::warn!(target: "braid_plugins", "cannot append plugin audit entry: {error}");
        }
    }

    fn notify_change(&self, revision: u64, reason: &str) {
        let listener = self
            .change_listener
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(listener) = listener {
            listener(revision, reason);
        }
    }
}

fn canonical_to_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string()
}

fn find_catalog_entry(
    catalogs: &[(PathBuf, PluginCatalog)],
    id_or_key: &str,
) -> Option<(PathBuf, PluginCatalogEntry)> {
    for (path, catalog) in catalogs {
        if let Some(entry) = catalog.plugins.iter().find(|entry| entry.id == id_or_key) {
            return Some((path.clone(), entry.clone()));
        }
    }
    None
}

fn latest_catalog_release(entry: &PluginCatalogEntry) -> Option<&PluginCatalogRelease> {
    entry.releases.iter().max_by(|left, right| {
        match (
            crate::validate::parse_version(&left.version),
            crate::validate::parse_version(&right.version),
        ) {
            (Ok(left_version), Ok(right_version)) => left_version.cmp(&right_version),
            _ => left.version.cmp(&right.version),
        }
    })
}

fn catalog_release_for_version<'a>(
    entry: &'a PluginCatalogEntry,
    version: &str,
) -> Option<&'a PluginCatalogRelease> {
    entry
        .releases
        .iter()
        .find(|release| release.version == version)
}

fn resolve_catalog_location(catalog_path: &Path, location: &str) -> PathBuf {
    let path = Path::new(location);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let mut candidates = Vec::new();
    if let Some(parent) = catalog_path.parent() {
        let mut cursor = Some(parent);
        for _ in 0..4 {
            let Some(directory) = cursor else {
                break;
            };
            candidates.push(directory.join(path));
            cursor = directory.parent();
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(path));
    }
    if let Some(catalog) = default_catalog_path()
        && let Some(catalog_dir) = catalog.parent()
        && let Some(plugins_dir) = catalog_dir.parent()
        && let Some(repo_root) = plugins_dir.parent()
    {
        candidates.push(repo_root.join(path));
    }
    for candidate in &candidates {
        if candidate.exists() {
            return candidate.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| path.to_path_buf())
}

fn format_validation_failure(report: &PluginValidationReport) -> String {
    let failures: Vec<String> = report
        .checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| format!("{}: {}", check.code, check.message))
        .collect();
    if failures.is_empty() {
        "plugin validation failed".into()
    } else {
        failures.join("; ")
    }
}

fn access_growth_description(old: &PluginManifest, new: &PluginManifest) -> Option<String> {
    let mut reasons = Vec::new();
    if execution_privilege_rank(new.execution) > execution_privilege_rank(old.execution) {
        reasons.push(format!(
            "execution escalates from `{}` to `{}`",
            old.execution.as_str(),
            new.execution.as_str()
        ));
    }
    let old_capabilities: HashSet<&str> = old
        .capabilities
        .iter()
        .map(|capability| capability.as_str())
        .collect();
    let mut added: Vec<&str> = new
        .capabilities
        .iter()
        .map(|capability| capability.as_str())
        .filter(|capability| !old_capabilities.contains(capability))
        .collect();
    added.sort_unstable();
    if !added.is_empty() {
        reasons.push(format!("added capabilities: {}", added.join(", ")));
    }
    if reasons.is_empty() {
        None
    } else {
        Some(reasons.join("; "))
    }
}

fn access_growth_between(installed: &PluginManifest, latest: &PluginCatalogRelease) -> bool {
    if execution_privilege_rank(latest.execution) > execution_privilege_rank(installed.execution) {
        return true;
    }
    let installed_caps: HashSet<&str> = installed
        .capabilities
        .iter()
        .map(|capability| capability.as_str())
        .collect();
    latest
        .capabilities
        .iter()
        .any(|capability| !installed_caps.contains(capability.as_str()))
}

fn default_setting_value(setting_type: braid_protocol::plugin::PluginSettingType) -> Value {
    use braid_protocol::plugin::PluginSettingType;
    match setting_type {
        PluginSettingType::String => Value::String(String::new()),
        PluginSettingType::Number => json!(0),
        PluginSettingType::Integer => json!(0),
        PluginSettingType::Boolean => json!(false),
        PluginSettingType::Unknown => Value::Null,
    }
}

fn effective_settings(manifest: &PluginManifest, overrides: &BTreeMap<String, Value>) -> Value {
    let mut map = Map::new();
    for setting in &manifest.contributes.settings {
        let value = overrides
            .get(&setting.key)
            .cloned()
            .or_else(|| setting.default_value.clone())
            .unwrap_or_else(|| default_setting_value(setting.setting_type));
        map.insert(setting.key.clone(), value);
    }
    Value::Object(map)
}

fn validate_settings_update(
    manifest: &PluginManifest,
    updates: &Map<String, Value>,
) -> PluginResult<()> {
    use braid_protocol::plugin::PluginSettingType;
    let declared: HashMap<&str, &braid_protocol::plugin::PluginSettingContribution> = manifest
        .contributes
        .settings
        .iter()
        .map(|setting| (setting.key.as_str(), setting))
        .collect();
    for (key, value) in updates {
        let Some(setting) = declared.get(key.as_str()) else {
            return Err(PluginError::Validation(format!(
                "setting `{key}` is not declared by plugin `{}`",
                manifest.id
            )));
        };
        let valid_type = match setting.setting_type {
            PluginSettingType::String => value.is_string(),
            PluginSettingType::Number => value.is_number(),
            PluginSettingType::Integer => {
                value.is_i64()
                    || value.is_u64()
                    || value.as_f64().is_some_and(|number| number.fract() == 0.0)
            }
            PluginSettingType::Boolean => value.is_boolean(),
            PluginSettingType::Unknown => false,
        };
        if !valid_type {
            return Err(PluginError::Validation(format!(
                "setting `{key}` expects type `{}`",
                setting.setting_type.as_str()
            )));
        }
        if let Some(number) = number_setting_value(value) {
            if let Some(min) = setting.min
                && number < min
            {
                return Err(PluginError::Validation(if setting.secret {
                    format!("setting `{key}` is below the minimum {min}")
                } else {
                    format!("setting `{key}` value {number} is below the minimum {min}")
                }));
            }
            if let Some(max) = setting.max
                && number > max
            {
                return Err(PluginError::Validation(if setting.secret {
                    format!("setting `{key}` is above the maximum {max}")
                } else {
                    format!("setting `{key}` value {number} is above the maximum {max}")
                }));
            }
        }
        if !setting.enum_values.is_empty() {
            let value_text = value.as_str().ok_or_else(|| {
                PluginError::Validation(format!("setting `{key}` has an enum constraint"))
            })?;
            if !setting
                .enum_values
                .iter()
                .any(|allowed| allowed == value_text)
            {
                return Err(PluginError::Validation(if setting.secret {
                    format!("setting `{key}` is not in the declared enum")
                } else {
                    format!("setting `{key}` value `{value_text}` is not in the declared enum")
                }));
            }
        }
    }
    Ok(())
}

fn number_setting_value(value: &Value) -> Option<f64> {
    if value.is_number() {
        value.as_f64().filter(|number| number.is_finite())
    } else {
        None
    }
}

fn render_static_panel(
    data_dir: &Path,
    entry: &LockedPlugin,
    panel_id: &str,
    default_title: &str,
    entry_path: &str,
) -> PluginResult<(String, Vec<PluginUiTreeNode>)> {
    let root = version_dir(data_dir, &entry.qualified_key, &entry.content_hash);
    let path = root.join(entry_path);
    let raw = fs::read_to_string(&path).map_err(|error| {
        PluginError::InvalidState(format!(
            "panel `{panel_id}` definition {} cannot be read: {error}",
            path.display()
        ))
    })?;
    let value: Value = serde_json::from_str(&raw)?;
    match value {
        Value::Array(_) => {
            let nodes: Vec<PluginUiTreeNode> = serde_json::from_value(value)?;
            Ok((default_title.to_owned(), nodes))
        }
        Value::Object(ref map) if map.contains_key("nodes") => {
            let title = map
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| default_title.to_owned());
            let nodes_value = map
                .get("nodes")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new()));
            let nodes: Vec<PluginUiTreeNode> = serde_json::from_value(nodes_value)?;
            Ok((title, nodes))
        }
        Value::Object(_) => {
            let node: PluginUiTreeNode = serde_json::from_value(value)?;
            Ok((default_title.to_owned(), vec![node]))
        }
        _ => Err(PluginError::InvalidState(format!(
            "panel `{panel_id}` definition must be a UI tree node, array or object with nodes"
        ))),
    }
}
