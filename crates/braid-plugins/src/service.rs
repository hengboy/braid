//! Serialized hot-pluggable plugin service: lifecycle, storage, sidecars, panels and settings.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use braid_protocol::plugin::{
    PluginActionResponse, PluginAuditEntry, PluginAuditResponse, PluginCapability, PluginCatalog,
    PluginCatalogEntry, PluginCatalogRelease, PluginCatalogSourceKind, PluginCatalogStatus,
    PluginCommandInvokeRequest, PluginCommandInvokeResponse, PluginContributions,
    PluginExecutionProfile, PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind,
    PluginListResponse, PluginManifest, PluginPanelActionRequest, PluginPanelActionResponse,
    PluginPanelRenderRequest, PluginPanelRenderResponse, PluginReleaseNote, PluginSettingsResponse,
    PluginStatus, PluginSummary, PluginUiNavigation, PluginUiTreeNode, PluginValidationReport,
};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::audit::{PluginAuditLog, make_audit_entry, now_millis};
use crate::bridge::{
    CAPABILITY_DENIED_CODE, CAPABILITY_DENIED_MESSAGE, HostBridge, HostBridgeError,
    MAX_KV_TOTAL_BYTES, required_capability,
};
use crate::catalog::{
    CATALOG_REFRESH_TIMEOUT, CATALOG_STALE_AGE_MS, CatalogSnapshot, PluginCatalogSourceConfig,
    checkout_pinned_commit, fetch_catalog_snapshot, load_catalog_snapshot, save_catalog_snapshot,
};
use crate::error::{PluginError, PluginResult};
use crate::hash::{compute_consent_fingerprint, hash_plugin_tree};
use crate::manifest::parse_capability;
use crate::sanitize::{
    sanitize_command_response, sanitize_panel_action_response, sanitize_ui_navigation,
    sanitize_ui_tree,
};
use crate::sidecar::{
    RpcError, SidecarClient, SidecarHealth, SidecarHostHandler, SidecarTermination,
};
use crate::store::{
    InstallProvenance, LockedPlugin, PluginLockfile, ensure_plugin_data_dir, kv_delete, kv_get,
    kv_list, kv_set, kv_used_bytes, load_lockfile, plugin_data_dir, read_provenance,
    read_settings_overrides, remove_plugin_data, remove_plugin_store, retain_versions,
    save_lockfile, stage_version_tree, version_dir, write_current_pointer, write_provenance,
    write_settings_overrides,
};
use crate::validate::{
    execution_privilege_rank, extract_archive_to, host_version, load_validated_manifest,
    parse_version, read_package_readme, resolve_extracted_root, validate_plugin_directory,
    validate_plugin_path,
};

/// Callback invoked after a successful reconcile.
pub type ChangeListener = Arc<dyn Fn(u64, &str) + Send + Sync>;

/// Configuration for one authoritative [`PluginService`].
#[derive(Clone)]
pub struct PluginServiceConfig {
    pub data_dir: PathBuf,
    pub catalog_source: Option<PluginCatalogSourceConfig>,
    pub bootstrap_official: bool,
    pub official_seed_plugins: Vec<String>,
    pub host_bridge: Option<Arc<dyn HostBridge>>,
}

impl fmt::Debug for PluginServiceConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginServiceConfig")
            .field("data_dir", &self.data_dir)
            .field("catalog_source", &self.catalog_source)
            .field("bootstrap_official", &self.bootstrap_official)
            .field("official_seed_plugins", &self.official_seed_plugins)
            .field("host_bridge", &self.host_bridge.is_some())
            .finish()
    }
}

impl PluginServiceConfig {
    /// Create a configuration pointing at `<data_dir>` with the official Git catalog source.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            catalog_source: Some(PluginCatalogSourceConfig::official()),
            bootstrap_official: true,
            official_seed_plugins: vec!["braid.agent-team".into()],
            host_bridge: None,
        }
    }

    /// Replace the configured remote catalog source.
    pub fn with_catalog_source(
        mut self,
        url: impl Into<String>,
        git_ref: impl Into<String>,
    ) -> Self {
        self.catalog_source = Some(PluginCatalogSourceConfig {
            url: url.into(),
            git_ref: git_ref.into(),
        });
        self
    }

    /// Disable the remote catalog source entirely.
    pub fn without_catalog_source(mut self) -> Self {
        self.catalog_source = None;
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

    /// Install the controlled host bridge exposed to plugin sidecars.
    pub fn with_host_bridge(mut self, bridge: Arc<dyn HostBridge>) -> Self {
        self.host_bridge = Some(bridge);
        self
    }
}

/// Default bridge used when the host has not installed one: every call fails closed.
struct UnavailableHostBridge;

impl HostBridge for UnavailableHostBridge {}

struct ActiveSidecar {
    content_hash: String,
    settings: RwLock<Value>,
    capabilities: Vec<String>,
    client: Arc<SidecarClient>,
    runtime_id: u64,
}

struct ServiceState {
    lockfile: PluginLockfile,
    runtimes: HashMap<String, Arc<ActiveSidecar>>,
    errors: HashMap<String, String>,
    restart_history: HashMap<String, VecDeque<Instant>>,
    notification_history: HashMap<String, VecDeque<Instant>>,
}

struct PreparedSource {
    root: PathBuf,
    _temp: Option<tempfile::TempDir>,
    source_record: PluginInstallSource,
    catalog_entry: Option<PluginCatalogEntry>,
    catalog_release: Option<PluginCatalogRelease>,
    catalog_commit: Option<String>,
    catalog_source_url: Option<String>,
    git_commit: Option<String>,
}

/// Binding enforced when an installed plugin updates from the catalog.
struct CatalogBinding<'a> {
    key: &'a str,
    source_url: Option<&'a str>,
}

/// In-memory runtime state for the configured remote catalog snapshot.
struct CatalogRuntimeState {
    snapshot: Option<CatalogSnapshot>,
    error: Option<String>,
}

fn load_catalog_runtime_state(config: &PluginServiceConfig) -> CatalogRuntimeState {
    let Some(source) = &config.catalog_source else {
        return CatalogRuntimeState {
            snapshot: None,
            error: None,
        };
    };
    match load_catalog_snapshot(&config.data_dir, &source.url, &source.git_ref) {
        Ok(snapshot) => CatalogRuntimeState {
            snapshot,
            error: None,
        },
        Err(error) => CatalogRuntimeState {
            snapshot: None,
            error: Some(error),
        },
    }
}

/// Per-runtime sidecar callback handler enforcing granted capabilities and the host bridge.
struct ServiceHostHandler {
    service: Weak<PluginService>,
    plugin_key: String,
    manifest: PluginManifest,
    granted: Arc<RwLock<HashSet<PluginCapability>>>,
}

#[async_trait::async_trait]
impl SidecarHostHandler for ServiceHostHandler {
    async fn handle_request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let Some(service) = self.service.upgrade() else {
            return Err(RpcError {
                code: -32000,
                message: "plugin service unavailable".into(),
                data: None,
            });
        };
        service
            .handle_bridge_request(
                &self.plugin_key,
                &self.manifest,
                &self.granted,
                method,
                params,
            )
            .await
    }

    async fn handle_notification(&self, _method: &str, _params: Value) {}
}

enum BridgeAfter {
    SettingsUpdated {
        revision: u64,
        client: Option<Arc<SidecarClient>>,
        values: Value,
    },
    Invalidate {
        revision: u64,
    },
}

struct BridgeOutcome {
    result: Result<Value, RpcError>,
    outcome: &'static str,
    detail: String,
    after: Option<BridgeAfter>,
}

impl BridgeOutcome {
    fn ok(value: Value, detail: String) -> Self {
        Self {
            result: Ok(value),
            outcome: "ok",
            detail,
            after: None,
        }
    }

    fn error(outcome: &'static str, error: RpcError, detail: String) -> Self {
        Self {
            result: Err(error),
            outcome,
            detail,
            after: None,
        }
    }
}

/// Single authoritative hot-plug plugin host service.
pub struct PluginService {
    config: PluginServiceConfig,
    revision: AtomicU64,
    state: Mutex<ServiceState>,
    catalog: Mutex<CatalogRuntimeState>,
    catalog_refresh: Mutex<()>,
    lifecycle: Mutex<()>,
    active_keys: RwLock<HashSet<String>>,
    change_listener: RwLock<Option<ChangeListener>>,
    audit: PluginAuditLog,
    host_bridge: Arc<dyn HostBridge>,
    self_weak: OnceLock<Weak<PluginService>>,
    next_runtime_id: AtomicU64,
    lockfile_existed: bool,
}

impl PluginService {
    /// Prepare the service directories, lockfile, audit log, host bridge and catalogs without
    /// seeding first-run plugins or starting sidecars. Call [`PluginService::start`] once the
    /// host bridge slots are ready so sidecar `activate` callbacks can reach the host.
    pub async fn prepare(config: PluginServiceConfig) -> PluginResult<Arc<Self>> {
        let data_dir = config.data_dir.clone();
        fs::create_dir_all(crate::store::plugins_root(&data_dir))?;
        fs::create_dir_all(crate::store::plugins_data_root(&data_dir))?;
        let (lockfile, existed) = load_lockfile(&data_dir)?;
        let revision = lockfile.revision;
        let audit = PluginAuditLog::new(&data_dir);
        let host_bridge = config
            .host_bridge
            .clone()
            .unwrap_or_else(|| Arc::new(UnavailableHostBridge));
        let catalog = load_catalog_runtime_state(&config);
        let service = Arc::new(Self {
            config,
            revision: AtomicU64::new(revision),
            state: Mutex::new(ServiceState {
                lockfile,
                runtimes: HashMap::new(),
                errors: HashMap::new(),
                restart_history: HashMap::new(),
                notification_history: HashMap::new(),
            }),
            catalog: Mutex::new(catalog),
            catalog_refresh: Mutex::new(()),
            lifecycle: Mutex::new(()),
            active_keys: RwLock::new(HashSet::new()),
            change_listener: RwLock::new(None),
            audit,
            host_bridge,
            self_weak: OnceLock::new(),
            next_runtime_id: AtomicU64::new(1),
            lockfile_existed: existed,
        });
        let _ = service.self_weak.set(Arc::downgrade(&service));
        Ok(service)
    }

    /// Create the service, seed official plugins on first run and start enabled sidecars.
    pub async fn new(config: PluginServiceConfig) -> PluginResult<Arc<Self>> {
        let service = Self::prepare(config).await?;
        service.start().await?;
        Ok(service)
    }

    /// Seed official plugins on first run or reconcile and start enabled sidecars on later runs.
    pub async fn start(&self) -> PluginResult<()> {
        self.migrate_legacy_official_plugins().await?;
        if !self.lockfile_existed {
            if self.config.bootstrap_official {
                self.bootstrap_official_seed().await?;
            }
        } else {
            let _lifecycle = self.lifecycle.lock().await;
            self.reconcile_core("startup", "host").await?;
        }
        Ok(())
    }

    /// Migrate renamed official plugins left in an existing lockfile.
    ///
    /// The Collaboration plugin was renamed to Agent Team, changing its qualified key. Older
    /// lockfiles still hold the legacy key and its old sidecar, which calls retired host bridge
    /// methods. Move its isolated data to the new key, drop the stale package, and install the
    /// renamed official plugin from the current catalog when the legacy plugin was installed.
    async fn migrate_legacy_official_plugins(&self) -> PluginResult<()> {
        const LEGACY_PLUGIN_RENAMES: [(&str, &str); 1] =
            [("braid.collaboration", "braid.agent-team")];
        for (legacy_key, target_key) in LEGACY_PLUGIN_RENAMES {
            let Some(legacy) = self.take_legacy_lock_entry(legacy_key).await? else {
                continue;
            };
            remove_plugin_store(&self.config.data_dir, legacy_key)?;
            let legacy_data = plugin_data_dir(&self.config.data_dir, legacy_key);
            let target_data = plugin_data_dir(&self.config.data_dir, target_key);
            if legacy_data.exists() {
                if target_data.exists() {
                    remove_plugin_data(&self.config.data_dir, legacy_key)?;
                } else {
                    if let Some(parent) = target_data.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::rename(&legacy_data, &target_data)?;
                }
            }
            if legacy.dismissed || legacy.uninstalled {
                continue;
            }
            let snapshot = self.catalog_snapshot().await;
            let Some(snapshot) = snapshot else {
                continue;
            };
            if find_catalog_entry(&snapshot.catalog, target_key).is_none() {
                continue;
            }
            let request = PluginInstallRequest {
                source: PluginInstallSource {
                    kind: PluginInstallSourceKind::Catalog,
                    location: target_key.to_owned(),
                },
                approve_access_growth: true,
                expected_catalog_commit: Some(snapshot.commit.clone()),
            };
            self.install_with_actor(request, "migration", "host")
                .await?;
            if !legacy.enabled {
                self.disable(target_key).await?;
            }
        }
        Ok(())
    }

    async fn take_legacy_lock_entry(&self, key: &str) -> PluginResult<Option<LockedPlugin>> {
        let mut state = self.state.lock().await;
        let Some(entry) = state.lockfile.plugins.remove(key) else {
            return Ok(None);
        };
        state.lockfile.revision = state.lockfile.revision.saturating_add(1);
        save_lockfile(&self.config.data_dir, &state.lockfile)?;
        Ok(Some(entry))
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

    /// Refresh the configured Git catalog snapshot manually.
    pub async fn refresh_catalog(&self) -> PluginResult<()> {
        let Some(source) = self.config.catalog_source.clone() else {
            return Err(PluginError::InvalidState(
                "no plugin catalog source is configured".into(),
            ));
        };
        let _guard = self.catalog_refresh.lock().await;
        match fetch_catalog_snapshot(&source.url, &source.git_ref).await {
            Ok(snapshot) => {
                if let Err(error) = save_catalog_snapshot(&self.config.data_dir, &snapshot) {
                    let mut runtime = self.catalog.lock().await;
                    runtime.error = Some(error.to_string());
                    return Err(error);
                }
                let mut runtime = self.catalog.lock().await;
                runtime.snapshot = Some(snapshot);
                runtime.error = None;
                Ok(())
            }
            Err(error) => {
                let mut runtime = self.catalog.lock().await;
                runtime.error = Some(error.to_string());
                Err(error)
            }
        }
    }

    async fn catalog_snapshot(&self) -> Option<CatalogSnapshot> {
        self.catalog.lock().await.snapshot.clone()
    }

    async fn catalog_view(&self) -> (Option<CatalogSnapshot>, Option<PluginCatalogStatus>) {
        let Some(source) = &self.config.catalog_source else {
            return (None, None);
        };
        let runtime = self.catalog.lock().await;
        let snapshot = runtime.snapshot.clone();
        let status = PluginCatalogStatus {
            url: source.url.clone(),
            git_ref: source.git_ref.clone(),
            commit: snapshot.as_ref().map(|snapshot| snapshot.commit.clone()),
            fetched_at: snapshot.as_ref().map(|snapshot| snapshot.fetched_at),
            cached: snapshot.is_some(),
            error: runtime.error.clone(),
        };
        (snapshot, Some(status))
    }

    async fn maybe_refresh_stale_catalog(&self) {
        let Some(source) = &self.config.catalog_source else {
            return;
        };
        let needs_refresh = {
            let runtime = self.catalog.lock().await;
            match &runtime.snapshot {
                Some(snapshot) => {
                    snapshot.url != source.url
                        || snapshot.git_ref != source.git_ref
                        || now_millis().saturating_sub(snapshot.fetched_at) > CATALOG_STALE_AGE_MS
                }
                None => true,
            }
        };
        if !needs_refresh {
            return;
        }
        match tokio::time::timeout(CATALOG_REFRESH_TIMEOUT, self.refresh_catalog()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(target: "braid_plugins", "catalog refresh failed: {error}");
            }
            Err(_) => {
                let mut runtime = self.catalog.lock().await;
                runtime.error = Some("catalog refresh timed out".into());
                tracing::warn!(target: "braid_plugins", "catalog refresh timed out");
            }
        }
    }

    /// List installed plugins plus catalog-available entries.
    pub async fn list_plugins(&self) -> PluginResult<PluginListResponse> {
        self.maybe_refresh_stale_catalog().await;
        let (snapshot, catalog_status) = self.catalog_view().await;
        let state = self.state.lock().await;
        let plugins = self.build_summaries(&state, snapshot.as_ref());
        let revision = self.revision.load(Ordering::SeqCst);
        Ok(PluginListResponse {
            revision,
            plugins,
            catalog_sources: self
                .config
                .catalog_source
                .iter()
                .map(|source| source.url.clone())
                .collect(),
            catalog_status,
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
        let lifecycle = self.lifecycle.lock().await;
        let entry = {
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
            state.restart_history.remove(key);
            entry
        };
        let revision = self.reconcile_core("enable", "operator").await?;
        self.audit(make_audit_entry(
            "operator",
            key,
            "enable",
            "ok",
            format!("enabled {}@{}", entry.qualified_key, entry.version),
        ));
        let snapshot = self.catalog_snapshot().await;
        let summary = {
            let state = self.state.lock().await;
            self.build_summaries(&state, snapshot.as_ref())
                .into_iter()
                .find(|plugin| plugin.qualified_key == key)
        };
        drop(lifecycle);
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
        let lifecycle = self.lifecycle.lock().await;
        let entry = {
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
            state.restart_history.remove(key);
            entry
        };
        let revision = self.reconcile_core("disable", "operator").await?;
        self.audit(make_audit_entry(
            "operator",
            key,
            "disable",
            "ok",
            format!("disabled {}@{}", entry.qualified_key, entry.version),
        ));
        let snapshot = self.catalog_snapshot().await;
        let summary = {
            let state = self.state.lock().await;
            self.build_summaries(&state, snapshot.as_ref())
                .into_iter()
                .find(|plugin| plugin.qualified_key == key)
        };
        drop(lifecycle);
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
        expected_catalog_commit: Option<&str>,
    ) -> PluginResult<PluginActionResponse> {
        self.verify_expected_catalog_commit(expected_catalog_commit)
            .await?;
        let lifecycle = self.lifecycle.lock().await;
        let entry = {
            let state = self.state.lock().await;
            state
                .lockfile
                .plugins
                .get(key)
                .cloned()
                .filter(LockedPlugin::is_installed)
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?
        };
        let old_manifest = self.manifest_for_lock(&entry);
        let prepared = self
            .prepare_source(
                &entry.source,
                Some(CatalogBinding {
                    key,
                    source_url: entry.catalog_source_url.as_deref(),
                }),
            )
            .await?;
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
                let release = prepared
                    .catalog_release
                    .as_ref()
                    .or_else(|| catalog_release_for_version(catalog_entry, &manifest.version));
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
            catalog_commit: prepared.catalog_commit.clone(),
            catalog_source_url: prepared.catalog_source_url.clone(),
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

        {
            let mut state = self.state.lock().await;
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
                target.catalog_commit = prepared.catalog_commit.clone();
                target.catalog_source_url = prepared.catalog_source_url.clone();
                target.updated_at = now;
            }
            state.errors.remove(key);
            state.restart_history.remove(key);
        }
        let revision = self.reconcile_core("update", "operator").await?;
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
        let snapshot = self.catalog_snapshot().await;
        let summary = {
            let state = self.state.lock().await;
            self.build_summaries(&state, snapshot.as_ref())
                .into_iter()
                .find(|plugin| plugin.qualified_key == key)
        };
        drop(lifecycle);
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
        let lifecycle = self.lifecycle.lock().await;
        let entry = {
            let state = self.state.lock().await;
            state
                .lockfile
                .plugins
                .get(key)
                .cloned()
                .filter(LockedPlugin::is_installed)
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?
        };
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
        let expected_consent = compute_consent_fingerprint(&provenance.manifest, &previous_hash);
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

        {
            let mut state = self.state.lock().await;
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
                target.catalog_commit = provenance.catalog_commit.clone();
                target.catalog_source_url = provenance.catalog_source_url.clone();
                target.updated_at = now_millis();
            }
            state.errors.remove(key);
            state.restart_history.remove(key);
        }
        let revision = self.reconcile_core("rollback", "operator").await?;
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
        let snapshot = self.catalog_snapshot().await;
        let summary = {
            let state = self.state.lock().await;
            self.build_summaries(&state, snapshot.as_ref())
                .into_iter()
                .find(|plugin| plugin.qualified_key == key)
        };
        drop(lifecycle);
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
        let lifecycle = self.lifecycle.lock().await;
        let entry = {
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
            state.restart_history.remove(key);
            state.notification_history.remove(key);
            entry
        };
        let revision = self.reconcile_core("uninstall", "operator").await?;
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
        let snapshot = self.catalog_snapshot().await;
        let summary = {
            let state = self.state.lock().await;
            self.build_summaries(&state, snapshot.as_ref())
                .into_iter()
                .find(|plugin| plugin.qualified_key == key)
        };
        drop(lifecycle);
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
        let (entry, manifest) = {
            let state = self.state.lock().await;
            let entry = self
                .installed_entry(&state, key)
                .cloned()
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            let manifest = self.manifest_for_lock(&entry).ok_or_else(|| {
                PluginError::InvalidState(format!("manifest for `{key}` is unavailable"))
            })?;
            (entry, manifest)
        };
        let _ = &entry;
        let overrides = read_settings_overrides(&self.config.data_dir, key, &manifest)?;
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
        let lifecycle = self.lifecycle.lock().await;
        let manifest = {
            let state = self.state.lock().await;
            let entry = self
                .installed_entry(&state, key)
                .cloned()
                .ok_or_else(|| PluginError::NotFound(format!("plugin `{key}` is not installed")))?;
            self.manifest_for_lock(&entry).ok_or_else(|| {
                PluginError::InvalidState(format!("manifest for `{key}` is unavailable"))
            })?
        };
        let Value::Object(updates) = values else {
            return Err(PluginError::Validation(
                "settings values must be a JSON object".into(),
            ));
        };
        validate_settings_update(&manifest, &updates)?;
        let mut overrides = read_settings_overrides(&self.config.data_dir, key, &manifest)?;
        for (name, value) in &updates {
            overrides.insert(name.clone(), value.clone());
        }
        write_settings_overrides(&self.config.data_dir, key, &manifest, &overrides)?;
        let revision = self.reconcile_core("settings", "operator").await?;
        let detail = masked_settings_update_detail(&manifest, &updates);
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
        drop(lifecycle);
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
        let (entry, manifest, panel, runtime) = {
            let state = self.state.lock().await;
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
                    PluginError::NotFound(format!(
                        "panel `{panel_id}` is not contributed by `{key}`"
                    ))
                })?;
            let runtime = if manifest.execution == PluginExecutionProfile::Sidecar {
                match state.runtimes.get(key) {
                    Some(runtime) => Some((Arc::clone(runtime), runtime.runtime_id)),
                    None => {
                        return Err(PluginError::InvalidState(
                            self.sidecar_state_message(&state, key),
                        ));
                    }
                }
            } else {
                None
            };
            (entry, manifest, panel, runtime)
        };
        let capabilities = runtime
            .as_ref()
            .map(|(runtime, _)| runtime.capabilities.clone())
            .unwrap_or_default();
        let context = json!({
            "thread_id": request.thread_id,
            "project_id": request.project_id,
            "surface": request.surface,
            "scope": request.scope,
            "locale": request.locale,
            "tab": request.tab,
            "capabilities": capabilities,
        });
        if manifest.execution == PluginExecutionProfile::Sidecar {
            let (runtime, runtime_id) = runtime.expect("sidecar runtime");
            match runtime.client.render_panel(panel_id, &context).await {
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
                    self.handle_request_failure(key, runtime_id, &error).await;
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
        let (entry, manifest, panel, runtime) = {
            let state = self.state.lock().await;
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
                    PluginError::NotFound(format!(
                        "panel `{panel_id}` is not contributed by `{key}`"
                    ))
                })?;
            let runtime = if manifest.execution == PluginExecutionProfile::Sidecar {
                match state.runtimes.get(key) {
                    Some(runtime) => Some((Arc::clone(runtime), runtime.runtime_id)),
                    None => {
                        return Err(PluginError::InvalidState(
                            self.sidecar_state_message(&state, key),
                        ));
                    }
                }
            } else {
                None
            };
            (entry, manifest, panel, runtime)
        };
        let capabilities = runtime
            .as_ref()
            .map(|(runtime, _)| runtime.capabilities.clone())
            .unwrap_or_default();
        let context = json!({
            "thread_id": request.thread_id,
            "project_id": request.project_id,
            "surface": request.surface,
            "scope": request.scope,
            "locale": request.locale,
            "tab": request.tab,
            "capabilities": capabilities,
        });
        let response = if manifest.execution == PluginExecutionProfile::Sidecar {
            let (runtime, runtime_id) = runtime.expect("sidecar runtime");
            match runtime
                .client
                .panel_action(
                    panel_id,
                    &request.action_id,
                    request.payload.as_ref(),
                    &context,
                )
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    self.handle_request_failure(key, runtime_id, &error).await;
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
        let (entry, manifest, command, runtime) = {
            let state = self.state.lock().await;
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
            let runtime = if manifest.execution == PluginExecutionProfile::Sidecar
                && command.action.is_none()
            {
                match state.runtimes.get(key) {
                    Some(runtime) => Some((Arc::clone(runtime), runtime.runtime_id)),
                    None => {
                        return Err(PluginError::InvalidState(
                            self.sidecar_state_message(&state, key),
                        ));
                    }
                }
            } else {
                None
            };
            (entry, manifest, command, runtime)
        };
        let _ = &entry;

        if let Some(action) = &command.action {
            let navigation = PluginUiNavigation {
                kind: action.kind,
                section_id: action.section_id.clone(),
                panel_id: action.panel_id.clone(),
                scope: action.scope.clone(),
                tab: None,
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

        let (runtime, runtime_id) = runtime.expect("sidecar runtime");
        let result = runtime.client.invoke_command(command_id, &request).await;
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.handle_request_failure(key, runtime_id, &error).await;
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
        let lifecycle = self.lifecycle.lock().await;
        let revision = self.reconcile_core(reason, "host").await?;
        drop(lifecycle);
        self.notify_change(revision, reason);
        Ok(revision)
    }

    async fn verify_expected_catalog_commit(
        &self,
        expected_catalog_commit: Option<&str>,
    ) -> PluginResult<()> {
        let Some(expected) = expected_catalog_commit else {
            return Ok(());
        };
        let current = self
            .catalog
            .lock()
            .await
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.commit.clone());
        if current.as_deref() != Some(expected) {
            return Err(PluginError::InvalidState(
                "catalog changed after review; refresh and review again".into(),
            ));
        }
        Ok(())
    }

    async fn install_with_actor(
        &self,
        request: PluginInstallRequest,
        actor: &str,
        reason: &str,
    ) -> PluginResult<PluginActionResponse> {
        self.verify_expected_catalog_commit(request.expected_catalog_commit.as_deref())
            .await?;
        let prepared = self.prepare_source(&request.source, None).await?;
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

        let lifecycle = self.lifecycle.lock().await;
        let existing = {
            let state = self.state.lock().await;
            state
                .lockfile
                .plugins
                .get(&key)
                .cloned()
                .filter(LockedPlugin::is_installed)
        };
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
                let release = prepared
                    .catalog_release
                    .as_ref()
                    .or_else(|| catalog_release_for_version(catalog_entry, &manifest.version));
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
            catalog_commit: prepared.catalog_commit.clone(),
            catalog_source_url: prepared.catalog_source_url.clone(),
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

        {
            let mut state = self.state.lock().await;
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
                catalog_commit: prepared.catalog_commit.clone(),
                catalog_source_url: prepared.catalog_source_url.clone(),
                installed_at,
                updated_at: now,
            };
            state.lockfile.plugins.insert(key.clone(), locked);
            state.errors.remove(&key);
            state.restart_history.remove(&key);
        }
        let revision = self.reconcile_core(reason, actor).await?;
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
        let snapshot = self.catalog_snapshot().await;
        let summary = {
            let state = self.state.lock().await;
            self.build_summaries(&state, snapshot.as_ref())
                .into_iter()
                .find(|plugin| plugin.qualified_key == key)
        };
        drop(lifecycle);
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
        if self.config.catalog_source.is_some() {
            match tokio::time::timeout(CATALOG_REFRESH_TIMEOUT, self.refresh_catalog()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(
                        target: "braid_plugins",
                        "bootstrap catalog refresh failed: {error}"
                    );
                }
                Err(_) => {
                    let mut runtime = self.catalog.lock().await;
                    runtime.error = Some("catalog refresh timed out".into());
                    tracing::warn!(target: "braid_plugins", "bootstrap catalog refresh timed out");
                }
            }
        }
        let snapshot = self.catalog_snapshot().await;
        let Some(snapshot) = snapshot else {
            return Ok(());
        };
        let seeds = self.config.official_seed_plugins.clone();
        for seed in seeds {
            let Some(entry) = find_catalog_entry(&snapshot.catalog, &seed) else {
                continue;
            };
            let request = PluginInstallRequest {
                source: PluginInstallSource {
                    kind: PluginInstallSourceKind::Catalog,
                    location: entry.id.clone(),
                },
                approve_access_growth: true,
                expected_catalog_commit: Some(snapshot.commit.clone()),
            };
            self.install_with_actor(request, "bootstrap", "bootstrap")
                .await?;
        }
        Ok(())
    }

    async fn prepare_source(
        &self,
        source: &PluginInstallSource,
        binding: Option<CatalogBinding<'_>>,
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
                        catalog_release: None,
                        catalog_commit: None,
                        catalog_source_url: None,
                        git_commit: None,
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
                let snapshot = self.catalog_snapshot().await.ok_or_else(|| {
                    PluginError::NotFound(format!(
                        "catalog entry `{}` is not present in the configured catalog",
                        source.location
                    ))
                })?;
                let entry = find_catalog_entry(&snapshot.catalog, &source.location)
                    .or_else(|| {
                        binding
                            .as_ref()
                            .and_then(|binding| find_catalog_entry(&snapshot.catalog, binding.key))
                    })
                    .cloned()
                    .ok_or_else(|| {
                        PluginError::NotFound(format!(
                            "catalog entry `{}` is not present in the configured catalog",
                            source.location
                        ))
                    })?;
                if let Some(binding) = &binding {
                    if entry.id != binding.key {
                        return Err(PluginError::Validation(format!(
                            "catalog entry `{}` does not match installed key `{}`",
                            entry.id, binding.key
                        )));
                    }
                    if let Some(stored) = binding.source_url
                        && entry.source.url != stored
                    {
                        return Err(PluginError::Validation(format!(
                            "catalog source for `{}` changed from `{stored}` to `{}`; uninstall and reinstall before updating",
                            entry.id, entry.source.url
                        )));
                    }
                }
                self.prepare_catalog_entry(&snapshot, entry).await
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
            catalog_release: None,
            catalog_commit: None,
            catalog_source_url: None,
            git_commit: None,
        })
    }

    async fn prepare_catalog_entry(
        &self,
        snapshot: &CatalogSnapshot,
        entry: PluginCatalogEntry,
    ) -> PluginResult<PreparedSource> {
        if entry.source.kind != PluginCatalogSourceKind::Git {
            return Err(PluginError::Validation(
                "catalog entries must use a git source".into(),
            ));
        }
        let Some(release) = select_catalog_release(&entry) else {
            return Err(PluginError::Validation(format!(
                "catalog entry `{}` has no release compatible with braid {}",
                entry.id,
                host_version()
            )));
        };
        let source_url = entry.source.url.clone();
        let (temp, root, git_commit) =
            checkout_pinned_commit(&entry.source.url, &release.commit, &entry.source.path).await?;
        Ok(PreparedSource {
            root,
            _temp: Some(temp),
            source_record: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: entry.id.clone(),
            },
            catalog_entry: Some(entry),
            catalog_release: Some(release),
            catalog_commit: Some(snapshot.commit.clone()),
            catalog_source_url: Some(source_url),
            git_commit: Some(git_commit),
        })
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
        let Some(release) = prepared.catalog_release.as_ref() else {
            let detail = format!("catalog entry {} has no selected release", entry.id);
            self.audit(make_audit_entry(
                "operator",
                &entry.id,
                "install",
                "blocked",
                detail.clone(),
            ));
            return Err(PluginError::Validation(detail));
        };
        if manifest.version != release.version {
            let detail = format!(
                "catalog release version {} for {} does not match manifest version {}",
                release.version, entry.id, manifest.version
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
        if release.commit.is_empty() {
            let detail = format!(
                "catalog release {}@{} has no pinned commit",
                entry.id, release.version
            );
            return Err(PluginError::Validation(detail));
        }
        if let Some(git_commit) = &prepared.git_commit {
            if !git_commit.eq_ignore_ascii_case(&release.commit) {
                let detail = format!(
                    "catalog release {}@{} commit {} does not match checked out commit {}",
                    entry.id, release.version, release.commit, git_commit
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
        } else {
            let detail = format!(
                "catalog git release {}@{} was not checked out at a pinned commit",
                entry.id, release.version
            );
            return Err(PluginError::Validation(detail));
        }
        if release.content_hash != content_hash {
            let detail = format!(
                "catalog contentHash for {}@{} is {}, but package hash is {content_hash}",
                entry.id, release.version, release.content_hash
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
        let catalog_capabilities: BTreeSet<&str> = release
            .capabilities
            .iter()
            .map(|capability| capability.as_str())
            .collect();
        let manifest_capabilities: BTreeSet<&str> = manifest
            .capabilities
            .iter()
            .map(|capability| capability.as_str())
            .collect();
        if catalog_capabilities != manifest_capabilities {
            let catalog_only: Vec<&str> = catalog_capabilities
                .difference(&manifest_capabilities)
                .copied()
                .collect();
            let manifest_only: Vec<&str> = manifest_capabilities
                .difference(&catalog_capabilities)
                .copied()
                .collect();
            let detail = format!(
                "catalog capabilities for {}@{} do not match manifest (catalog-only: [{}], manifest-only: [{}])",
                entry.id,
                manifest.version,
                catalog_only.join(", "),
                manifest_only.join(", ")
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
        Ok(())
    }

    async fn reconcile_core(&self, reason: &str, actor: &str) -> PluginResult<u64> {
        let mut to_stop: Vec<Arc<ActiveSidecar>> = Vec::new();
        let mut start_list: Vec<(String, LockedPlugin, PluginManifest, Value)> = Vec::new();
        let mut static_active: HashSet<String> = HashSet::new();
        {
            let mut state = self.state.lock().await;
            let mut desired: HashMap<String, (LockedPlugin, PluginManifest, Value)> =
                HashMap::new();
            let snapshot: Vec<(String, LockedPlugin)> = state
                .lockfile
                .plugins
                .iter()
                .map(|(key, entry)| (key.clone(), entry.clone()))
                .collect();

            for (key, entry) in snapshot {
                if !entry.is_installed() || !entry.enabled {
                    continue;
                }
                let Some(manifest) = self.manifest_for_lock(&entry) else {
                    state.errors.insert(
                        key.clone(),
                        "installed manifest is missing or invalid".into(),
                    );
                    continue;
                };
                if manifest.execution == PluginExecutionProfile::Sidecar {
                    let overrides =
                        match read_settings_overrides(&self.config.data_dir, &key, &manifest) {
                            Ok(overrides) => overrides,
                            Err(error) => {
                                state.errors.insert(key.clone(), error.to_string());
                                continue;
                            }
                        };
                    let settings = effective_settings(&manifest, &overrides);
                    desired.insert(key, (entry, manifest, settings));
                } else {
                    if state.errors.remove(&key).is_some() {
                        tracing::debug!(target: "braid_plugins", "cleared error for {key} on reconcile");
                    }
                    static_active.insert(key);
                }
            }

            // Stop runtimes that are no longer desired or whose content/settings changed.
            let runtime_keys: Vec<String> = state.runtimes.keys().cloned().collect();
            for key in runtime_keys {
                let should_stop = match desired.get(&key) {
                    None => true,
                    Some((entry, _, settings)) => match state.runtimes.get(&key) {
                        Some(runtime) => {
                            let runtime_settings = runtime
                                .settings
                                .read()
                                .unwrap_or_else(|error| error.into_inner())
                                .clone();
                            runtime.content_hash != entry.content_hash
                                || runtime_settings != *settings
                        }
                        None => true,
                    },
                };
                if should_stop && let Some(runtime) = state.runtimes.remove(&key) {
                    to_stop.push(runtime);
                }
            }

            // Start missing runtimes; drop dead processes before replacing them.
            let desired_list: Vec<(String, LockedPlugin, PluginManifest, Value)> = desired
                .into_iter()
                .map(|(key, (entry, manifest, settings))| (key, entry, manifest, settings))
                .collect();
            for (key, entry, manifest, settings) in desired_list {
                if state.errors.contains_key(&key) {
                    continue;
                }
                if let Some(runtime) = state.runtimes.get(&key).cloned() {
                    match runtime.client.health() {
                        SidecarHealth::Running => continue,
                        SidecarHealth::Exited(_) | SidecarHealth::Error(_) => {
                            if let Some(removed) = state.runtimes.remove(&key) {
                                to_stop.push(removed);
                            }
                        }
                    }
                }
                start_list.push((key, entry, manifest, settings));
            }
        }

        // Declarative plugins are visible to active-plugin gates before sidecar activation starts;
        // each sidecar's own key becomes visible right before its activate callback.
        {
            let mut active = self
                .active_keys
                .write()
                .unwrap_or_else(|error| error.into_inner());
            for key in &static_active {
                active.insert(key.clone());
            }
        }
        for runtime in to_stop {
            runtime.client.deactivate().await;
        }
        for (key, entry, manifest, settings) in start_list {
            self.start_sidecar_runtime(&key, &entry, &manifest, settings, actor)
                .await;
        }

        let revision = {
            let mut state = self.state.lock().await;
            let mut active_set = static_active;
            for (key, entry) in &state.lockfile.plugins {
                if entry.is_installed()
                    && entry.enabled
                    && state.runtimes.contains_key(key)
                    && !state.errors.contains_key(key)
                {
                    active_set.insert(key.clone());
                }
            }
            {
                let mut active = self
                    .active_keys
                    .write()
                    .unwrap_or_else(|error| error.into_inner());
                *active = active_set;
            }
            let revision = state.lockfile.revision.saturating_add(1);
            state.lockfile.revision = revision;
            self.revision.store(revision, Ordering::SeqCst);
            save_lockfile(&self.config.data_dir, &state.lockfile)?;
            revision
        };
        tracing::debug!(target: "braid_plugins", "reconciled plugins reason={reason} revision={revision}");
        Ok(revision)
    }

    async fn start_sidecar_runtime(
        &self,
        key: &str,
        entry: &LockedPlugin,
        manifest: &PluginManifest,
        settings: Value,
        actor: &str,
    ) {
        // The plugin key is active while its sidecar activates so `activate` callbacks can call
        // host methods gated by the active plugin set; error paths clear it again.
        self.active_keys
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key.to_owned());
        let Some(main) = manifest.main.as_deref() else {
            let mut state = self.state.lock().await;
            self.set_runtime_error(
                &mut state,
                key,
                "sidecar manifest has no main entrypoint".into(),
            );
            return;
        };
        let data_dir = match ensure_plugin_data_dir(&self.config.data_dir, key) {
            Ok(dir) => dir,
            Err(error) => {
                let mut state = self.state.lock().await;
                self.set_runtime_error(&mut state, key, error.to_string());
                return;
            }
        };
        let root = version_dir(&self.config.data_dir, key, &entry.content_hash);
        // During `activate` the sidecar may call host methods declared by its manifest before the
        // acknowledged capability set is known; the ack replaces this provisional grant.
        let granted: Arc<RwLock<HashSet<PluginCapability>>> =
            Arc::new(RwLock::new(manifest.capabilities.iter().copied().collect()));
        let handler: Arc<dyn SidecarHostHandler> = Arc::new(ServiceHostHandler {
            service: self.self_weak.get().cloned().unwrap_or_else(Weak::new),
            plugin_key: key.to_owned(),
            manifest: manifest.clone(),
            granted: Arc::clone(&granted),
        });
        let client = match SidecarClient::spawn(key, &root, main, &data_dir, Some(handler)).await {
            Ok(client) => client,
            Err(error) => {
                let mut state = self.state.lock().await;
                self.set_runtime_error(&mut state, key, error.to_string());
                return;
            }
        };
        let acks = match client.activate(&entry.version, &settings).await {
            Ok(acks) => acks,
            Err(error) => {
                client.deactivate().await;
                let mut state = self.state.lock().await;
                self.set_runtime_error(&mut state, key, error.to_string());
                return;
            }
        };
        let resolved = match resolve_granted_capabilities(manifest, &acks) {
            Ok(resolved) => resolved,
            Err(error) => {
                client.deactivate().await;
                let mut state = self.state.lock().await;
                self.set_runtime_error(&mut state, key, error.to_string());
                return;
            }
        };
        let capabilities: Vec<String> = resolved
            .iter()
            .map(|capability| capability.as_str().to_owned())
            .collect();
        *granted.write().unwrap_or_else(|error| error.into_inner()) = resolved;
        let runtime_id = self.next_runtime_id.fetch_add(1, Ordering::SeqCst);
        let client = Arc::new(client);
        let runtime = Arc::new(ActiveSidecar {
            content_hash: entry.content_hash.clone(),
            settings: RwLock::new(settings),
            capabilities,
            client: Arc::clone(&client),
            runtime_id,
        });
        {
            let mut state = self.state.lock().await;
            state.runtimes.insert(key.to_owned(), Arc::clone(&runtime));
            state.errors.remove(key);
        }
        self.audit(make_audit_entry(
            actor,
            key,
            "activate",
            "ok",
            format!("sidecar activated {}@{}", key, entry.version),
        ));
        self.spawn_termination_monitor(key.to_owned(), runtime_id, client);
    }

    fn spawn_termination_monitor(&self, key: String, runtime_id: u64, client: Arc<SidecarClient>) {
        let weak = self.self_weak.get().cloned().unwrap_or_else(Weak::new);
        tokio::spawn(async move {
            let termination = client.wait_termination().await;
            let Some(service) = weak.upgrade() else {
                return;
            };
            service
                .handle_runtime_termination(&key, runtime_id, termination)
                .await;
        });
    }

    async fn handle_runtime_termination(
        &self,
        key: &str,
        runtime_id: u64,
        termination: SidecarTermination,
    ) {
        {
            let mut state = self.state.lock().await;
            let is_current = state
                .runtimes
                .get(key)
                .map(|runtime| runtime.runtime_id == runtime_id)
                .unwrap_or(false);
            if !is_current {
                return;
            }
            state.runtimes.remove(key);
            self.active_keys
                .write()
                .unwrap_or_else(|error| error.into_inner())
                .remove(key);
        }
        if !termination.restartable {
            let revision = {
                let mut state = self.state.lock().await;
                self.set_runtime_error(&mut state, key, termination.message.clone());
                state.lockfile.revision = state.lockfile.revision.saturating_add(1);
                let revision = state.lockfile.revision;
                self.revision.store(revision, Ordering::SeqCst);
                if let Err(error) = save_lockfile(&self.config.data_dir, &state.lockfile) {
                    tracing::warn!(target: "braid_plugins", "cannot save plugin lockfile: {error}");
                }
                revision
            };
            self.notify_change(revision, "sidecar_error");
            return;
        }

        enum RestartDecision {
            Allowed(usize),
            Limited(u64),
        }
        let decision = {
            let mut state = self.state.lock().await;
            let now = Instant::now();
            let history = state.restart_history.entry(key.to_owned()).or_default();
            while let Some(oldest) = history.front() {
                if now.duration_since(*oldest) > Duration::from_secs(60) {
                    history.pop_front();
                } else {
                    break;
                }
            }
            if history.len() >= 3 {
                let message = format!("{}; automatic restart limit reached", termination.message);
                self.set_runtime_error(&mut state, key, message);
                state.lockfile.revision = state.lockfile.revision.saturating_add(1);
                let revision = state.lockfile.revision;
                self.revision.store(revision, Ordering::SeqCst);
                if let Err(error) = save_lockfile(&self.config.data_dir, &state.lockfile) {
                    tracing::warn!(target: "braid_plugins", "cannot save plugin lockfile: {error}");
                }
                RestartDecision::Limited(revision)
            } else {
                let index = history.len();
                history.push_back(now);
                RestartDecision::Allowed(index)
            }
        };
        let attempt_index = match decision {
            RestartDecision::Limited(revision) => {
                self.notify_change(revision, "sidecar_error");
                return;
            }
            RestartDecision::Allowed(index) => index,
        };
        let delay = match attempt_index {
            0 => Duration::from_millis(500),
            1 => Duration::from_secs(2),
            _ => Duration::from_secs(5),
        };
        tokio::time::sleep(delay).await;

        let lifecycle = self.lifecycle.lock().await;
        {
            let state = self.state.lock().await;
            let still_desired = state
                .lockfile
                .plugins
                .get(key)
                .map(|entry| entry.is_installed() && entry.enabled)
                .unwrap_or(false);
            if !still_desired || state.runtimes.contains_key(key) {
                return;
            }
        }
        match self.reconcile_core("sidecar_restart", "host").await {
            Ok(revision) => {
                let failed = {
                    let state = self.state.lock().await;
                    state.errors.get(key).cloned()
                };
                if failed.is_some() {
                    self.notify_change(revision, "sidecar_error");
                } else {
                    self.audit(make_audit_entry(
                        "host",
                        key,
                        "restart",
                        "ok",
                        format!("sidecar restarted for {key}"),
                    ));
                    self.notify_change(revision, "sidecar_restart");
                }
            }
            Err(error) => {
                let revision = {
                    let mut state = self.state.lock().await;
                    self.set_runtime_error(&mut state, key, error.to_string());
                    state.lockfile.revision = state.lockfile.revision.saturating_add(1);
                    let revision = state.lockfile.revision;
                    self.revision.store(revision, Ordering::SeqCst);
                    if let Err(error) = save_lockfile(&self.config.data_dir, &state.lockfile) {
                        tracing::warn!(target: "braid_plugins", "cannot save plugin lockfile: {error}");
                    }
                    revision
                };
                self.notify_change(revision, "sidecar_error");
            }
        }
        drop(lifecycle);
    }

    async fn handle_request_failure(&self, key: &str, runtime_id: u64, error: &PluginError) {
        let runtime = {
            let state = self.state.lock().await;
            match state.runtimes.get(key) {
                Some(runtime) if runtime.runtime_id == runtime_id => Arc::clone(runtime),
                _ => return,
            }
        };
        if !runtime.client.is_running() {
            // The process is already gone; the termination monitor owns recovery.
            return;
        }
        let removed = {
            let mut state = self.state.lock().await;
            match state.runtimes.get(key) {
                Some(runtime) if runtime.runtime_id == runtime_id => state.runtimes.remove(key),
                _ => None,
            }
        };
        let Some(removed) = removed else {
            return;
        };
        removed.client.deactivate().await;
        let mut state = self.state.lock().await;
        if !state.runtimes.contains_key(key) {
            self.set_runtime_error(&mut state, key, error.to_string());
        }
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
        snapshot: Option<&CatalogSnapshot>,
    ) -> Vec<PluginSummary> {
        let mut summaries = Vec::new();
        let mut seen = HashSet::new();
        let active = self
            .active_keys
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let catalog = snapshot.map(|snapshot| &snapshot.catalog);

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
            } else if active.contains(key)
                && (manifest
                    .as_ref()
                    .is_none_or(|manifest| manifest.execution != PluginExecutionProfile::Sidecar)
                    || state.runtimes.contains_key(key))
            {
                PluginStatus::Active
            } else {
                PluginStatus::Installed
            };
            let catalog_match = catalog.and_then(|catalog| find_catalog_entry(catalog, key));
            let latest_release =
                catalog_match.and_then(|catalog_entry| latest_catalog_release(catalog_entry));
            let has_update = latest_release.is_some_and(|release| {
                release.version != entry.version || release.content_hash != entry.content_hash
            });
            let latest_version = latest_release
                .filter(|_| has_update)
                .map(|release| release.version.clone());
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
            let changelog = match catalog_match {
                Some(catalog_entry) => catalog_release_for_version(catalog_entry, &entry.version)
                    .and_then(|release| release.changelog.clone())
                    .or_else(|| latest_release.and_then(|release| release.changelog.clone()))
                    .or_else(|| entry.changelog.clone()),
                None => entry.changelog.clone(),
            };
            let readme = read_package_readme(&version_dir(
                &self.config.data_dir,
                &entry.qualified_key,
                &entry.content_hash,
            ));
            let release_notes = installed_release_notes(entry, catalog_match);
            let latest_execution = if has_update {
                latest_release.map(|release| release.execution)
            } else {
                None
            };
            let latest_capabilities = if has_update {
                latest_release
                    .map(|release| release.capabilities.clone())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let catalog_commit = catalog_match
                .and_then(|_| snapshot.map(|snapshot| snapshot.commit.clone()))
                .or_else(|| entry.catalog_commit.clone());
            let catalog_source_url = catalog_match
                .map(|catalog_entry| catalog_entry.source.url.clone())
                .or_else(|| entry.catalog_source_url.clone());
            let license = catalog_match
                .and_then(|catalog_entry| catalog_entry.license.clone())
                .or_else(|| manifest.license.clone());
            let repository = catalog_match
                .and_then(|catalog_entry| catalog_entry.repository.clone())
                .or_else(|| manifest.repository.clone());
            let homepage = catalog_match
                .and_then(|catalog_entry| catalog_entry.homepage.clone())
                .or_else(|| manifest.homepage.clone());
            summaries.push(PluginSummary {
                qualified_key: entry.qualified_key.clone(),
                id: entry.id.clone(),
                publisher: entry.publisher.clone(),
                name: manifest.name.clone(),
                description: manifest.description.clone().unwrap_or_default(),
                version: entry.version.clone(),
                latest_version,
                latest_content_hash: latest_release.map(|release| release.content_hash.clone()),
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
                readme,
                release_notes,
                latest_execution,
                latest_capabilities,
                catalog_commit,
                catalog_source_url,
                license,
                repository,
                homepage,
            });
        }

        if let Some(snapshot) = snapshot {
            for catalog_entry in &snapshot.catalog.plugins {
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
                        Some(release.content_hash.clone()),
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
                let mut contributes = PluginContributions::default();
                let mut readme = None;
                if catalog_entry.source.url == snapshot.url
                    && let Some(details) = snapshot.entries.get(&catalog_entry.id)
                    && latest.is_some_and(|release| release.version == details.manifest_version)
                {
                    contributes = details.contributes.clone();
                    readme = details.readme.clone();
                }
                let release_notes = sorted_catalog_release_notes(catalog_entry);
                let latest_execution = latest.map(|release| release.execution);
                let latest_capabilities = latest
                    .map(|release| release.capabilities.clone())
                    .unwrap_or_default();
                summaries.push(PluginSummary {
                    qualified_key: catalog_entry.id.clone(),
                    id,
                    publisher,
                    name: catalog_entry.name.clone(),
                    description: catalog_entry.description.clone(),
                    version: version.clone(),
                    latest_version: Some(version),
                    latest_content_hash: content_hash.clone(),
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
                    contributes,
                    source: Some(PluginInstallSource {
                        kind: PluginInstallSourceKind::Catalog,
                        location: catalog_entry.id.clone(),
                    }),
                    changelog,
                    error_message: None,
                    manifest: None,
                    installed_at: None,
                    updated_at: None,
                    readme,
                    release_notes,
                    latest_execution,
                    latest_capabilities,
                    catalog_commit: Some(snapshot.commit.clone()),
                    catalog_source_url: Some(catalog_entry.source.url.clone()),
                    license: catalog_entry.license.clone(),
                    repository: catalog_entry.repository.clone(),
                    homepage: catalog_entry.homepage.clone(),
                });
            }
        }
        summaries.sort_by(|left, right| left.qualified_key.cmp(&right.qualified_key));
        summaries
    }

    async fn handle_bridge_request(
        &self,
        plugin_key: &str,
        manifest: &PluginManifest,
        granted: &Arc<RwLock<HashSet<PluginCapability>>>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let required = match required_capability(method) {
            Some(required) => required,
            None => {
                self.audit_host_bridge(plugin_key, "error", format!("method {method} not found"));
                return Err(RpcError {
                    code: -32601,
                    message: "method_not_found".into(),
                    data: Some(json!({ "method": method })),
                });
            }
        };
        if let Some(capability) = required {
            let granted_capability = granted
                .read()
                .unwrap_or_else(|error| error.into_inner())
                .contains(&capability);
            if !granted_capability {
                self.audit_host_bridge(
                    plugin_key,
                    "denied",
                    format!(
                        "method {method} denied: capability `{}` was not granted",
                        capability.as_str()
                    ),
                );
                return Err(RpcError {
                    code: CAPABILITY_DENIED_CODE,
                    message: CAPABILITY_DENIED_MESSAGE.into(),
                    data: Some(json!({
                        "method": method,
                        "capability": capability.as_str(),
                    })),
                });
            }
        }
        let outcome = self
            .dispatch_bridge_request(plugin_key, manifest, method, params)
            .await;
        self.audit_host_bridge(plugin_key, outcome.outcome, outcome.detail);
        match outcome.after {
            Some(BridgeAfter::SettingsUpdated {
                revision,
                client,
                values,
            }) => {
                self.notify_change(revision, "settings.updated");
                if let Some(client) = client {
                    let _ = client
                        .send_notification("settings.updated", json!({ "values": values }))
                        .await;
                }
            }
            Some(BridgeAfter::Invalidate { revision }) => {
                self.notify_change(revision, "plugin_invalidate");
            }
            None => {}
        }
        outcome.result
    }

    async fn dispatch_bridge_request(
        &self,
        plugin_key: &str,
        manifest: &PluginManifest,
        method: &str,
        params: Value,
    ) -> BridgeOutcome {
        match method {
            "host.settings.get" => {
                let overrides =
                    match read_settings_overrides(&self.config.data_dir, plugin_key, manifest) {
                        Ok(overrides) => overrides,
                        Err(error) => return bridge_plugin_error(method, error),
                    };
                let values = effective_settings(manifest, &overrides);
                BridgeOutcome::ok(
                    json!({ "plugin_key": plugin_key, "values": values }),
                    format!("method {method}"),
                )
            }
            "host.settings.set" => {
                let Some(updates) = params.get("values").and_then(Value::as_object) else {
                    return bridge_invalid_params(method, "values object is required");
                };
                if let Err(error) = validate_settings_update(manifest, updates) {
                    return bridge_plugin_error(method, error);
                }
                let mut overrides =
                    match read_settings_overrides(&self.config.data_dir, plugin_key, manifest) {
                        Ok(overrides) => overrides,
                        Err(error) => return bridge_plugin_error(method, error),
                    };
                for (name, value) in updates {
                    overrides.insert(name.clone(), value.clone());
                }
                if let Err(error) = write_settings_overrides(
                    &self.config.data_dir,
                    plugin_key,
                    manifest,
                    &overrides,
                ) {
                    return bridge_plugin_error(method, error);
                }
                let effective = effective_settings(manifest, &overrides);
                let (revision, client) = {
                    let mut state = self.state.lock().await;
                    let mut client = None;
                    if let Some(runtime) = state.runtimes.get(plugin_key) {
                        *runtime
                            .settings
                            .write()
                            .unwrap_or_else(|error| error.into_inner()) = effective.clone();
                        client = Some(Arc::clone(&runtime.client));
                    }
                    state.lockfile.revision = state.lockfile.revision.saturating_add(1);
                    let revision = state.lockfile.revision;
                    self.revision.store(revision, Ordering::SeqCst);
                    if let Err(error) = save_lockfile(&self.config.data_dir, &state.lockfile) {
                        tracing::warn!(target: "braid_plugins", "cannot save plugin lockfile: {error}");
                    }
                    (revision, client)
                };
                let detail = masked_settings_update_detail(manifest, updates);
                BridgeOutcome {
                    result: Ok(json!({
                        "plugin_key": plugin_key,
                        "values": effective.clone(),
                    })),
                    outcome: "ok",
                    detail: format!("method {method}; {detail}"),
                    after: Some(BridgeAfter::SettingsUpdated {
                        revision,
                        client,
                        values: effective.clone(),
                    }),
                }
            }
            "host.storage.get" => {
                let Some(key) = params.get("key").and_then(Value::as_str) else {
                    return bridge_invalid_params(method, "key string is required");
                };
                match kv_get(&self.config.data_dir, plugin_key, key) {
                    Ok(value) => {
                        let found = value.is_some();
                        BridgeOutcome::ok(
                            json!({
                                "key": key,
                                "found": found,
                                "value": value.unwrap_or(Value::Null),
                            }),
                            format!("method {method} key={key} found={found}"),
                        )
                    }
                    Err(error) => bridge_plugin_error(method, error),
                }
            }
            "host.storage.set" => {
                let Some(key) = params.get("key").and_then(Value::as_str) else {
                    return bridge_invalid_params(method, "key string is required");
                };
                let Some(value) = params.get("value") else {
                    return bridge_invalid_params(method, "value is required");
                };
                match kv_set(&self.config.data_dir, plugin_key, key, value) {
                    Ok(bytes) => BridgeOutcome::ok(
                        json!({ "key": key, "stored": true, "bytes": bytes }),
                        format!("method {method} key={key} bytes={bytes}"),
                    ),
                    Err(error) => bridge_plugin_error(method, error),
                }
            }
            "host.storage.delete" => {
                let Some(key) = params.get("key").and_then(Value::as_str) else {
                    return bridge_invalid_params(method, "key string is required");
                };
                match kv_delete(&self.config.data_dir, plugin_key, key) {
                    Ok(deleted) => BridgeOutcome::ok(
                        json!({ "key": key, "deleted": deleted }),
                        format!("method {method} key={key} deleted={deleted}"),
                    ),
                    Err(error) => bridge_plugin_error(method, error),
                }
            }
            "host.storage.list" => {
                let keys = match kv_list(&self.config.data_dir, plugin_key) {
                    Ok(keys) => keys,
                    Err(error) => return bridge_plugin_error(method, error),
                };
                let used_bytes = match kv_used_bytes(&self.config.data_dir, plugin_key) {
                    Ok(used) => used,
                    Err(error) => return bridge_plugin_error(method, error),
                };
                BridgeOutcome::ok(
                    json!({
                        "keys": keys,
                        "used_bytes": used_bytes,
                        "quota_bytes": MAX_KV_TOTAL_BYTES,
                    }),
                    format!(
                        "method {method} keys={} used_bytes={used_bytes}",
                        keys.len()
                    ),
                )
            }
            "host.notifications.show" => {
                let Some(title) = params.get("title").and_then(Value::as_str) else {
                    return bridge_invalid_params(method, "title string is required");
                };
                let Some(body) = params.get("body").and_then(Value::as_str) else {
                    return bridge_invalid_params(method, "body string is required");
                };
                let allowed = {
                    let mut state = self.state.lock().await;
                    let now = Instant::now();
                    let history = state
                        .notification_history
                        .entry(plugin_key.to_owned())
                        .or_default();
                    while let Some(oldest) = history.front() {
                        if now.duration_since(*oldest) > Duration::from_secs(60) {
                            history.pop_front();
                        } else {
                            break;
                        }
                    }
                    if history.len() >= 10 {
                        false
                    } else {
                        history.push_back(now);
                        true
                    }
                };
                if !allowed {
                    return BridgeOutcome::error(
                        "rate_limited",
                        RpcError {
                            code: -32000,
                            message: "rate_limited".into(),
                            data: None,
                        },
                        format!("method {method} rate_limited"),
                    );
                }
                match self
                    .host_bridge
                    .notifications_show(plugin_key, title, body)
                    .await
                {
                    Ok(value) => {
                        let delivered = value
                            .get("delivered")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let outcome = if delivered { "ok" } else { "degraded" };
                        BridgeOutcome {
                            result: Ok(value),
                            outcome,
                            detail: format!("method {method} delivered={delivered}"),
                            after: None,
                        }
                    }
                    Err(error) => BridgeOutcome::error(
                        "error",
                        rpc_from_host_error(error.clone()),
                        format!("method {method} failed: {}", error.message),
                    ),
                }
            }
            "host.providers.list" => match self.host_bridge.providers_list().await {
                Ok(value) => BridgeOutcome::ok(value, format!("method {method}")),
                Err(error) => BridgeOutcome::error(
                    "error",
                    rpc_from_host_error(error.clone()),
                    format!("method {method} failed: {}", error.message),
                ),
            },
            "host.workspace.read_info" => {
                let project_id = match params.get("project_id") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(value)) => Some(value.clone()),
                    Some(_) => {
                        return bridge_invalid_params(method, "project_id must be a string");
                    }
                };
                let thread_id = match params.get("thread_id") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(value)) => Some(value.clone()),
                    Some(_) => {
                        return bridge_invalid_params(method, "thread_id must be a string");
                    }
                };
                if project_id.is_none() && thread_id.is_none() {
                    return bridge_invalid_params(method, "project_id or thread_id is required");
                }
                match self
                    .host_bridge
                    .workspace_read_info(project_id.as_deref(), thread_id.as_deref())
                    .await
                {
                    Ok(value) => BridgeOutcome::ok(value, format!("method {method}")),
                    Err(error) => BridgeOutcome::error(
                        "error",
                        rpc_from_host_error(error.clone()),
                        format!("method {method} failed: {}", error.message),
                    ),
                }
            }
            "host.agent_team.agents.list" => {
                self.bridge_host_call(method, self.host_bridge.agent_team_agents_list(params))
                    .await
            }
            "host.agent_team.agents.upsert" => {
                self.bridge_host_call(method, self.host_bridge.agent_team_agents_upsert(params))
                    .await
            }
            "host.agent_team.agents.reset" => {
                self.bridge_host_call(method, self.host_bridge.agent_team_agents_reset(params))
                    .await
            }
            "host.agent_team.agents.delete" => {
                self.bridge_host_call(method, self.host_bridge.agent_team_agents_delete(params))
                    .await
            }
            "host.agent_team.agents.preview_prompt" => {
                self.bridge_host_call(
                    method,
                    self.host_bridge.agent_team_agents_preview_prompt(params),
                )
                .await
            }
            "host.agent_team.playbooks.list" => {
                self.bridge_host_call(method, self.host_bridge.agent_team_playbooks_list(params))
                    .await
            }
            "host.agent_team.policy.get" => {
                self.bridge_host_call(method, self.host_bridge.agent_team_policy_get())
                    .await
            }
            "host.agent_team.policy.update" => {
                self.bridge_host_call(method, self.host_bridge.agent_team_policy_update(params))
                    .await
            }
            "host.ui.invalidate" => {
                let revision = {
                    let mut state = self.state.lock().await;
                    state.lockfile.revision = state.lockfile.revision.saturating_add(1);
                    let revision = state.lockfile.revision;
                    self.revision.store(revision, Ordering::SeqCst);
                    if let Err(error) = save_lockfile(&self.config.data_dir, &state.lockfile) {
                        tracing::warn!(target: "braid_plugins", "cannot save plugin lockfile: {error}");
                    }
                    revision
                };
                BridgeOutcome {
                    result: Ok(json!({ "invalidated": true })),
                    outcome: "ok",
                    detail: format!("method {method}"),
                    after: Some(BridgeAfter::Invalidate { revision }),
                }
            }
            _ => BridgeOutcome::error(
                "error",
                RpcError {
                    code: -32601,
                    message: "method_not_found".into(),
                    data: Some(json!({ "method": method })),
                },
                format!("method {method} not found"),
            ),
        }
    }

    async fn bridge_host_call(
        &self,
        method: &str,
        future: impl std::future::Future<Output = Result<Value, HostBridgeError>>,
    ) -> BridgeOutcome {
        match future.await {
            Ok(value) => BridgeOutcome::ok(value, format!("method {method}")),
            Err(error) => BridgeOutcome::error(
                "error",
                rpc_from_host_error(error.clone()),
                format!("method {method} failed: {}", error.message),
            ),
        }
    }

    fn audit_host_bridge(&self, plugin_key: &str, outcome: &str, detail: String) {
        self.audit(make_audit_entry(
            "sidecar",
            plugin_key,
            "host_bridge",
            outcome,
            detail,
        ));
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

fn resolve_granted_capabilities(
    manifest: &PluginManifest,
    acks: &[String],
) -> PluginResult<HashSet<PluginCapability>> {
    let mut granted = HashSet::new();
    for raw in acks {
        let capability = parse_capability(raw).map_err(|error| {
            PluginError::Sidecar(format!(
                "sidecar acknowledged unknown capability `{raw}`: {error}"
            ))
        })?;
        if !manifest.capabilities.contains(&capability) {
            return Err(PluginError::Sidecar(format!(
                "sidecar acknowledged undeclared capability `{raw}`"
            )));
        }
        granted.insert(capability);
    }
    Ok(granted)
}

fn rpc_from_host_error(error: HostBridgeError) -> RpcError {
    RpcError {
        code: error.code,
        message: error.message,
        data: error.data,
    }
}

fn plugin_error_to_rpc(error: &PluginError) -> RpcError {
    match error {
        PluginError::Validation(message) => RpcError {
            code: -32602,
            message: message.clone(),
            data: None,
        },
        PluginError::NotFound(message) => RpcError {
            code: -32004,
            message: message.clone(),
            data: None,
        },
        other => RpcError {
            code: -32000,
            message: other.to_string(),
            data: None,
        },
    }
}

fn bridge_invalid_params(method: &str, message: impl Into<String>) -> BridgeOutcome {
    let message = message.into();
    BridgeOutcome::error(
        "error",
        RpcError {
            code: -32602,
            message: message.clone(),
            data: None,
        },
        format!("method {method} invalid params: {message}"),
    )
}

fn bridge_plugin_error(method: &str, error: PluginError) -> BridgeOutcome {
    let rpc = plugin_error_to_rpc(&error);
    let detail = format!("method {method} failed: {}", rpc.message);
    BridgeOutcome::error("error", rpc, detail)
}

fn masked_settings_update_detail(
    manifest: &PluginManifest,
    updates: &Map<String, Value>,
) -> String {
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
    if secret_count == 0 {
        format!("updated settings keys: {}", public_keys.join(", "))
    } else if public_keys.is_empty() {
        format!("updated {secret_count} secret setting(s)")
    } else {
        format!(
            "updated settings keys: {}; updated {secret_count} secret setting(s)",
            public_keys.join(", ")
        )
    }
}

fn canonical_to_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string()
}

fn find_catalog_entry<'a>(
    catalog: &'a PluginCatalog,
    id_or_key: &str,
) -> Option<&'a PluginCatalogEntry> {
    catalog.plugins.iter().find(|entry| entry.id == id_or_key)
}

fn select_catalog_release(entry: &PluginCatalogEntry) -> Option<PluginCatalogRelease> {
    let host = parse_version(host_version()).ok()?;
    entry
        .releases
        .iter()
        .filter(|release| {
            parse_version(&release.minimum_braid).is_ok_and(|minimum| host >= minimum)
        })
        .max_by(|left, right| compare_versions(&left.version, &right.version))
        .cloned()
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    match (
        crate::validate::parse_version(left),
        crate::validate::parse_version(right),
    ) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        _ => left.cmp(right),
    }
}

fn latest_catalog_release(entry: &PluginCatalogEntry) -> Option<&PluginCatalogRelease> {
    entry
        .releases
        .iter()
        .max_by(|left, right| compare_versions(&left.version, &right.version))
}

fn sorted_catalog_release_notes(entry: &PluginCatalogEntry) -> Vec<PluginReleaseNote> {
    let mut notes: Vec<PluginReleaseNote> = entry
        .releases
        .iter()
        .filter(|release| {
            release
                .changelog
                .as_deref()
                .is_some_and(|changelog| !changelog.trim().is_empty())
        })
        .map(|release| PluginReleaseNote {
            version: release.version.clone(),
            changelog: release.changelog.clone().unwrap_or_default(),
        })
        .collect();
    notes.sort_by(|left, right| compare_versions(&right.version, &left.version));
    notes
}

fn installed_release_notes(
    entry: &LockedPlugin,
    catalog_entry: Option<&PluginCatalogEntry>,
) -> Vec<PluginReleaseNote> {
    let mut notes = catalog_entry
        .map(sorted_catalog_release_notes)
        .unwrap_or_default();
    if let Some(changelog) = &entry.changelog
        && !changelog.trim().is_empty()
    {
        notes.retain(|note| note.version != entry.version);
        notes.push(PluginReleaseNote {
            version: entry.version.clone(),
            changelog: changelog.clone(),
        });
        notes.sort_by(|left, right| compare_versions(&right.version, &left.version));
    }
    if notes.is_empty()
        && let Some(changelog) = &entry.changelog
    {
        notes.push(PluginReleaseNote {
            version: entry.version.clone(),
            changelog: changelog.clone(),
        });
    }
    notes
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
