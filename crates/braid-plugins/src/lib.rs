//! Braid plugin host runtime.
//!
//! This crate is the authoritative L3 implementation of plugin manifest validation, deterministic
//! content hashing, immutable version storage, provenance/consent tracking, NDJSON sidecar
//! supervision and the serialized hot-plug [`PluginService`]. It depends only on
//! `braid-protocol`.

pub mod audit;
pub mod bridge;
pub mod error;
pub mod hash;
pub mod manifest;
pub mod sanitize;
pub mod service;
pub mod sidecar;
pub mod store;
pub mod validate;

pub use audit::{PluginAuditLog, make_audit_entry, now_millis};
pub use bridge::{HostBridge, HostBridgeError, HostNotificationSink};
pub use error::{PluginError, PluginResult};
pub use hash::{compute_consent_fingerprint, hash_plugin_tree};
pub use manifest::{
    StrictPluginCatalog, StrictPluginManifest, load_catalog_file, parse_command_surface,
    parse_navigation_kind, parse_strict_catalog_str, parse_strict_manifest_file,
    parse_strict_manifest_str, strict_catalog_to_protocol, strict_manifest_to_protocol,
};
pub use sanitize::{
    MAX_UI_DEPTH, MAX_UI_NODES, MAX_UI_OPTIONS, MAX_UI_TEXT_BYTES, sanitize_command_response,
    sanitize_panel_action_response, sanitize_ui_dialog, sanitize_ui_navigation, sanitize_ui_tree,
};
pub use service::{ChangeListener, PluginService, PluginServiceConfig, default_catalog_path};
pub use sidecar::{RpcError, SidecarClient, SidecarHealth, SidecarHostHandler, SidecarTermination};
pub use store::{
    InstallProvenance, LockedPlugin, PluginLockfile, lockfile_path, plugins_data_root, plugins_root,
};
pub use validate::{
    execution_privilege_rank, extract_archive_to, host_version, is_privileged_capability,
    load_validated_manifest, parse_engine_range, parse_version, validate_plugin_directory,
    validate_plugin_path,
};
