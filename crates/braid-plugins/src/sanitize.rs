//! Server-side sanitizer for declarative plugin UI trees, dialogs and navigation intents.
//!
//! Every panel render, panel action and command response passes through these checks before it is
//! returned to the frontend, so a sidecar or static tree can never exceed host limits or navigate
//! outside the contributions of the owning plugin manifest.

use braid_protocol::plugin::{
    PluginCommandInvokeResponse, PluginManifest, PluginPanelActionResponse, PluginPanelUiKind,
    PluginUiDialog, PluginUiNavigation, PluginUiNavigationKind, PluginUiTreeNode,
};

use crate::error::{PluginError, PluginResult};
use crate::manifest::parse_settings_scope;

/// Maximum supported UI tree depth, counting the root nodes as depth 1.
pub const MAX_UI_DEPTH: usize = 32;
/// Maximum total nodes accepted in one render, action or dialog tree.
pub const MAX_UI_NODES: usize = 500;
/// Maximum byte length of one node `text` or `value` string.
pub const MAX_UI_TEXT_BYTES: usize = 64 * 1024;
/// Maximum number of options accepted on one selector node.
pub const MAX_UI_OPTIONS: usize = 200;

/// Validate one UI tree against host limits and the owning plugin manifest.
pub fn sanitize_ui_tree(manifest: &PluginManifest, nodes: &[PluginUiTreeNode]) -> PluginResult<()> {
    let mut total = 0usize;
    for node in nodes {
        sanitize_node(node, 1, &mut total).map_err(|error| match error {
            PluginError::Validation(message) => {
                PluginError::Validation(format!("plugin `{}`: {message}", manifest.id))
            }
            other => other,
        })?;
    }
    Ok(())
}

/// Validate a dialog shell and every node inside its UI tree.
pub fn sanitize_ui_dialog(manifest: &PluginManifest, dialog: &PluginUiDialog) -> PluginResult<()> {
    sanitize_ui_tree(manifest, &dialog.nodes)
}

/// Validate one navigation intent against the owning plugin manifest.
pub fn sanitize_ui_navigation(
    manifest: &PluginManifest,
    navigation: &PluginUiNavigation,
) -> PluginResult<()> {
    match navigation.kind {
        PluginUiNavigationKind::OpenSettingsSection => {
            if navigation.panel_id.is_some() {
                return Err(PluginError::Validation(
                    "navigation `open_settings_section` must not declare panel_id".into(),
                ));
            }
            let Some(section_id) = navigation.section_id.as_deref() else {
                return Err(PluginError::Validation(
                    "navigation `open_settings_section` requires section_id".into(),
                ));
            };
            validate_local_reference("section_id", section_id)?;
            if !manifest
                .contributes
                .settings_sections
                .iter()
                .any(|section| section.id == section_id)
            {
                return Err(PluginError::Validation(format!(
                    "navigation `open_settings_section` targets undeclared settings section `{section_id}` for plugin `{}`",
                    manifest.id
                )));
            }
            validate_navigation_scope(navigation.scope.as_deref())?;
        }
        PluginUiNavigationKind::OpenPanel => {
            if navigation.section_id.is_some() {
                return Err(PluginError::Validation(
                    "navigation `open_panel` must not declare section_id".into(),
                ));
            }
            let Some(panel_id) = navigation.panel_id.as_deref() else {
                return Err(PluginError::Validation(
                    "navigation `open_panel` requires panel_id".into(),
                ));
            };
            validate_local_reference("panel_id", panel_id)?;
            if !manifest
                .contributes
                .panels
                .iter()
                .any(|panel| panel.id == panel_id && panel.ui == PluginPanelUiKind::Components)
            {
                return Err(PluginError::Validation(format!(
                    "navigation `open_panel` targets undeclared panel `{panel_id}` for plugin `{}`",
                    manifest.id
                )));
            }
            validate_navigation_scope(navigation.scope.as_deref())?;
        }
        PluginUiNavigationKind::Unknown => {
            return Err(PluginError::Validation(
                "navigation kind is not recognized".into(),
            ));
        }
    }
    Ok(())
}

/// Validate the returned nodes, dialog and navigation of one panel action response.
pub fn sanitize_panel_action_response(
    manifest: &PluginManifest,
    response: &PluginPanelActionResponse,
) -> PluginResult<()> {
    if let Some(nodes) = &response.nodes {
        sanitize_ui_tree(manifest, nodes)?;
    }
    if let Some(dialog) = &response.dialog {
        sanitize_ui_dialog(manifest, dialog)?;
    }
    if let Some(navigation) = &response.navigation {
        sanitize_ui_navigation(manifest, navigation)?;
    }
    Ok(())
}

/// Validate the dialog and navigation of one command response.
pub fn sanitize_command_response(
    manifest: &PluginManifest,
    response: &PluginCommandInvokeResponse,
) -> PluginResult<()> {
    if let Some(dialog) = &response.dialog {
        sanitize_ui_dialog(manifest, dialog)?;
    }
    if let Some(navigation) = &response.navigation {
        sanitize_ui_navigation(manifest, navigation)?;
    }
    Ok(())
}

fn sanitize_node(node: &PluginUiTreeNode, depth: usize, total: &mut usize) -> PluginResult<()> {
    if depth > MAX_UI_DEPTH {
        return Err(PluginError::Validation(format!(
            "plugin ui tree exceeds the maximum depth of {MAX_UI_DEPTH}"
        )));
    }
    *total += 1;
    if *total > MAX_UI_NODES {
        return Err(PluginError::Validation(format!(
            "plugin ui tree exceeds the maximum of {MAX_UI_NODES} nodes"
        )));
    }
    if let Some(text) = &node.text
        && text.len() > MAX_UI_TEXT_BYTES
    {
        return Err(PluginError::Validation(format!(
            "plugin ui node `text` exceeds the maximum of {MAX_UI_TEXT_BYTES} bytes"
        )));
    }
    if let Some(value) = &node.value
        && value.len() > MAX_UI_TEXT_BYTES
    {
        return Err(PluginError::Validation(format!(
            "plugin ui node `value` exceeds the maximum of {MAX_UI_TEXT_BYTES} bytes"
        )));
    }
    if let Some(options) = &node.options
        && options.len() > MAX_UI_OPTIONS
    {
        return Err(PluginError::Validation(format!(
            "plugin ui selector exceeds the maximum of {MAX_UI_OPTIONS} options"
        )));
    }
    if let Some(action_id) = &node.action_id
        && !action_id_valid(action_id)
    {
        return Err(PluginError::Validation(format!(
            "plugin ui node action_id `{action_id}` must match ^[a-z0-9][a-z0-9._:-]{{1,63}}$"
        )));
    }
    if node.kind.eq_ignore_ascii_case("button")
        && node.action_id.is_none()
        && let Some(id) = &node.id
        && !action_id_valid(id)
    {
        return Err(PluginError::Validation(format!(
            "plugin ui button fallback id `{id}` must match ^[a-z0-9][a-z0-9._:-]{{1,63}}$"
        )));
    }
    if let Some(action_id) = &node.on_change_action_id
        && !action_id_valid(action_id)
    {
        return Err(PluginError::Validation(format!(
            "plugin ui node on_change_action_id `{action_id}` must match ^[a-z0-9][a-z0-9._:-]{{1,63}}$"
        )));
    }
    if let Some(rows) = &node.table_rows {
        for row in rows {
            if let Some(action_id) = &row.action_id
                && !action_id_valid(action_id)
            {
                return Err(PluginError::Validation(format!(
                    "plugin ui table row action_id `{action_id}` must match ^[a-z0-9][a-z0-9._:-]{{1,63}}$"
                )));
            }
        }
    }
    for child in &node.children {
        sanitize_node(child, depth + 1, total)?;
    }
    Ok(())
}

fn action_id_valid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if !(2..=64).contains(&bytes.len()) {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|byte| {
        byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || matches!(*byte, b'.' | b'_' | b':' | b'-')
    })
}

fn validate_local_reference(field: &str, value: &str) -> PluginResult<()> {
    let lower = value.to_ascii_lowercase();
    let unsafe_value = value.is_empty()
        || value.contains("://")
        || value.contains("..")
        || value.contains('\\')
        || value.starts_with('/')
        || value.chars().any(|character| {
            character.is_control() || character.is_whitespace() || character == '?'
        })
        || lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("file:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:");
    if unsafe_value {
        return Err(PluginError::Validation(format!(
            "navigation {field} `{value}` must be a declared plugin-local id, not a URL or path"
        )));
    }
    Ok(())
}

fn validate_navigation_scope(scope: Option<&str>) -> PluginResult<()> {
    if let Some(scope) = scope {
        parse_settings_scope(scope).map_err(|_| {
            PluginError::Validation(format!(
                "navigation scope `{scope}` must be one of global, project or thread"
            ))
        })?;
    }
    Ok(())
}
