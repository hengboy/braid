//! Server-side sanitizer for declarative plugin UI trees, dialogs and navigation intents.
//!
//! Every panel render, panel action and command response passes through these checks before it is
//! returned to the frontend, so a sidecar or static tree can never exceed host limits or navigate
//! outside the contributions of the owning plugin manifest.

use braid_protocol::plugin::{
    PluginCommandInvokeResponse, PluginManifest, PluginPanelActionResponse, PluginPanelUiKind,
    PluginUiDialog, PluginUiNavigation, PluginUiNavigationKind, PluginUiToast, PluginUiTreeNode,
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
/// Maximum number of columns accepted on one table node.
pub const MAX_UI_TABLE_COLUMNS: usize = 32;
/// Maximum number of rows accepted on one table node.
pub const MAX_UI_TABLE_ROWS: usize = 200;
/// Maximum number of suggestions accepted on one input or autocomplete node.
pub const MAX_UI_SUGGESTIONS: usize = 100;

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
    validate_text_field("dialog `title`", Some(&dialog.title))?;
    validate_text_field("dialog `description`", dialog.description.as_deref())?;
    sanitize_ui_tree(manifest, &dialog.nodes)
}

/// Validate one navigation intent against the owning plugin manifest.
pub fn sanitize_ui_navigation(
    manifest: &PluginManifest,
    navigation: &PluginUiNavigation,
) -> PluginResult<()> {
    validate_text_field("navigation `tab`", navigation.tab.as_deref())?;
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
    if let Some(toast) = &response.toast {
        sanitize_ui_toast(toast)?;
    }
    if let Some(navigation) = &response.navigation {
        sanitize_ui_navigation(manifest, navigation)?;
    }
    Ok(())
}

/// Validate the dialog, toast and navigation of one command response.
pub fn sanitize_command_response(
    manifest: &PluginManifest,
    response: &PluginCommandInvokeResponse,
) -> PluginResult<()> {
    if let Some(dialog) = &response.dialog {
        sanitize_ui_dialog(manifest, dialog)?;
    }
    if let Some(toast) = &response.toast {
        sanitize_ui_toast(toast)?;
    }
    if let Some(navigation) = &response.navigation {
        sanitize_ui_navigation(manifest, navigation)?;
    }
    Ok(())
}

fn sanitize_ui_toast(toast: &PluginUiToast) -> PluginResult<()> {
    validate_text_field("toast `message`", Some(&toast.message))?;
    validate_text_field("toast `tone`", Some(&toast.tone))?;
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
    validate_text_field("node `text`", node.text.as_deref())?;
    validate_text_field("node `value`", node.value.as_deref())?;
    validate_text_field("node `label`", node.label.as_deref())?;
    validate_text_field("node `description`", node.description.as_deref())?;
    validate_text_field("node `error`", node.error.as_deref())?;
    validate_text_field("node `placeholder`", node.placeholder.as_deref())?;
    validate_text_field(
        "node `custom_placeholder`",
        node.custom_placeholder.as_deref(),
    )?;
    validate_text_field("node `icon`", node.icon.as_deref())?;
    validate_text_field("node `tone`", node.tone.as_deref())?;
    if let Some(options) = &node.options {
        if options.len() > MAX_UI_OPTIONS {
            return Err(PluginError::Validation(format!(
                "plugin ui selector exceeds the maximum of {MAX_UI_OPTIONS} options"
            )));
        }
        for option in options {
            validate_text_field("option `value`", Some(&option.value))?;
            validate_text_field("option `label`", Some(&option.label))?;
            validate_text_field("option `description`", option.description.as_deref())?;
        }
    }
    if let Some(columns) = &node.table_columns {
        if columns.len() > MAX_UI_TABLE_COLUMNS {
            return Err(PluginError::Validation(format!(
                "plugin ui table_columns exceeds the maximum of {MAX_UI_TABLE_COLUMNS} columns"
            )));
        }
        for column in columns {
            validate_text_field("table column `key`", Some(&column.key))?;
            validate_text_field("table column `label`", Some(&column.label))?;
        }
    }
    if let Some(suggestions) = &node.suggestions {
        if suggestions.len() > MAX_UI_SUGGESTIONS {
            return Err(PluginError::Validation(format!(
                "plugin ui suggestions exceeds the maximum of {MAX_UI_SUGGESTIONS} suggestions"
            )));
        }
        for suggestion in suggestions {
            validate_text_field("suggestion", Some(suggestion))?;
        }
    }
    if let Some(confirm) = &node.confirm {
        validate_text_field("confirm `title`", confirm.title.as_deref())?;
        validate_text_field("confirm `message`", confirm.message.as_deref())?;
        validate_text_field("confirm `confirm_label`", confirm.confirm_label.as_deref())?;
        validate_text_field("confirm `cancel_label`", confirm.cancel_label.as_deref())?;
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
        if rows.len() > MAX_UI_TABLE_ROWS {
            return Err(PluginError::Validation(format!(
                "plugin ui table_rows exceeds the maximum of {MAX_UI_TABLE_ROWS} rows"
            )));
        }
        for row in rows {
            for cell in &row.cells {
                validate_text_field("table row cell", Some(cell))?;
            }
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

fn validate_text_field(field: &str, value: Option<&str>) -> PluginResult<()> {
    if let Some(value) = value
        && value.len() > MAX_UI_TEXT_BYTES
    {
        return Err(PluginError::Validation(format!(
            "plugin ui {field} exceeds the maximum of {MAX_UI_TEXT_BYTES} bytes"
        )));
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
