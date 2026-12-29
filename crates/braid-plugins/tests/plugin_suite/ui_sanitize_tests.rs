use crate::common;

use std::path::Path;

use braid_plugins::sanitize::{
    MAX_UI_SUGGESTIONS, MAX_UI_TABLE_COLUMNS, MAX_UI_TABLE_ROWS, MAX_UI_TEXT_BYTES,
};
use braid_plugins::{
    sanitize_command_response, sanitize_panel_action_response, sanitize_ui_dialog,
    sanitize_ui_navigation, sanitize_ui_tree,
};
use braid_protocol::plugin::{
    PluginCommandInvokeRequest, PluginCommandInvokeResponse, PluginInstallRequest,
    PluginInstallSource, PluginInstallSourceKind, PluginManifest, PluginPanelActionResponse,
    PluginUiConfirmSpec, PluginUiDialog, PluginUiNavigation, PluginUiNavigationKind,
    PluginUiSelectOption, PluginUiTableColumn, PluginUiTableRow, PluginUiToast, PluginUiTreeNode,
};
use common::*;
use serde_json::{Value, json};

fn manifest_with_targets() -> PluginManifest {
    serde_json::from_value(json!({
        "schema": "braid-plugin",
        "id": "demo",
        "publisher": "acme",
        "name": "Demo",
        "version": "1.0.0",
        "execution": "sandboxed-ui",
        "engines": { "braid": ">=0.1.0" },
        "capabilities": [],
        "contributes": {
            "panels": [{
                "id": "board",
                "title": "Board",
                "ui": "components",
                "entry": "ui/panel.json"
            }],
            "settings_sections": [{
                "id": "demo-section",
                "title": "Demo",
                "mode": "form",
                "scopes": ["global"]
            }],
            "commands": []
        }
    }))
    .expect("manifest fixture")
}

fn node(kind: &str) -> PluginUiTreeNode {
    PluginUiTreeNode {
        kind: kind.into(),
        ..Default::default()
    }
}

fn nested_chain(depth: usize) -> PluginUiTreeNode {
    let mut current = node("text");
    for _ in 1..depth {
        let mut parent = node("stack");
        parent.children = vec![current];
        current = parent;
    }
    current
}

fn select_options(count: usize) -> Vec<PluginUiSelectOption> {
    (0..count)
        .map(|index| PluginUiSelectOption {
            value: format!("v{index}"),
            label: format!("Label {index}"),
            description: None,
        })
        .collect()
}

#[test]
fn sanitize_accepts_valid_tree_and_navigation() {
    let manifest = manifest_with_targets();
    let mut root = node("stack");
    root.text = Some("hello".into());
    root.action_id = Some("demo.action".into());
    root.on_change_action_id = Some("a1".into());
    root.options = Some(select_options(200));
    root.table_rows = Some(vec![PluginUiTableRow {
        cells: vec!["cell".into()],
        action_id: Some("demo.row:1".into()),
    }]);
    let mut child = node("button");
    child.action_id = Some("demo.button-1".into());
    root.children = vec![child];
    sanitize_ui_tree(&manifest, &[root]).expect("valid tree must pass");

    sanitize_ui_navigation(
        &manifest,
        &PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenSettingsSection,
            section_id: Some("demo-section".into()),
            panel_id: None,
            scope: Some("project".into()),
            tab: None,
        },
    )
    .expect("valid settings navigation must pass");
    sanitize_ui_navigation(
        &manifest,
        &PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: None,
            panel_id: Some("board".into()),
            scope: Some("thread".into()),
            tab: None,
        },
    )
    .expect("valid panel navigation must pass");
    sanitize_ui_navigation(
        &manifest,
        &PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: None,
            panel_id: Some("board".into()),
            scope: None,
            tab: None,
        },
    )
    .expect("navigation scope is optional");

    let dialog = PluginUiDialog {
        id: "dialog".into(),
        title: "Dialog".into(),
        description: None,
        size: None,
        nodes: vec![node("text")],
    };
    sanitize_ui_dialog(&manifest, &dialog).expect("valid dialog must pass");
}

#[test]
fn sanitize_rejects_tree_deeper_than_32_and_accepts_depth_32() {
    let manifest = manifest_with_targets();
    sanitize_ui_tree(&manifest, &[nested_chain(32)]).expect("depth 32 must be accepted");
    let error = sanitize_ui_tree(&manifest, &[nested_chain(33)]).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("depth"), "{error}");
}

#[test]
fn sanitize_rejects_more_than_500_nodes_and_accepts_500() {
    let manifest = manifest_with_targets();
    let accepted: Vec<PluginUiTreeNode> = (0..500).map(|_| node("text")).collect();
    sanitize_ui_tree(&manifest, &accepted).expect("500 nodes must be accepted");
    let rejected: Vec<PluginUiTreeNode> = (0..501).map(|_| node("text")).collect();
    let error = sanitize_ui_tree(&manifest, &rejected).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("500"), "{error}");

    // Nested nodes count toward the same total.
    let mut root = node("stack");
    root.children = (0..500).map(|_| node("text")).collect();
    let error = sanitize_ui_tree(&manifest, &[root]).unwrap_err();
    assert!(error.to_string().contains("500"), "{error}");
}

#[test]
fn sanitize_rejects_text_and_value_over_64_kib() {
    let manifest = manifest_with_targets();
    let exact = "x".repeat(64 * 1024);
    let mut accepted = node("text");
    accepted.text = Some(exact.clone());
    accepted.value = Some(exact.clone());
    sanitize_ui_tree(&manifest, &[accepted]).expect("64 KiB text and value must pass");

    let over = "x".repeat(64 * 1024 + 1);
    let mut long_text = node("text");
    long_text.text = Some(over.clone());
    let error = sanitize_ui_tree(&manifest, &[long_text]).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("text"), "{error}");

    let mut long_value = node("kv");
    long_value.value = Some(over);
    let error = sanitize_ui_tree(&manifest, &[long_value]).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("value"), "{error}");
}

#[test]
fn sanitize_bounds_all_rendered_node_strings_by_64_kib() {
    let manifest = manifest_with_targets();
    let exact = "x".repeat(MAX_UI_TEXT_BYTES);
    let over = "x".repeat(MAX_UI_TEXT_BYTES + 1);
    type NodeSetter = fn(&mut PluginUiTreeNode, String);
    let cases: Vec<(&str, NodeSetter)> = vec![
        ("label", |node, value| node.label = Some(value)),
        ("description", |node, value| node.description = Some(value)),
        ("error", |node, value| node.error = Some(value)),
        ("placeholder", |node, value| node.placeholder = Some(value)),
        ("custom_placeholder", |node, value| {
            node.custom_placeholder = Some(value)
        }),
        ("icon", |node, value| node.icon = Some(value)),
        ("tone", |node, value| node.tone = Some(value)),
        ("option `value`", |node, value| {
            node.options = Some(vec![PluginUiSelectOption {
                value,
                label: "Label".into(),
                description: None,
            }])
        }),
        ("option `label`", |node, value| {
            node.options = Some(vec![PluginUiSelectOption {
                value: "v".into(),
                label: value,
                description: None,
            }])
        }),
        ("option `description`", |node, value| {
            node.options = Some(vec![PluginUiSelectOption {
                value: "v".into(),
                label: "Label".into(),
                description: Some(value),
            }])
        }),
        ("table column `key`", |node, value| {
            node.table_columns = Some(vec![PluginUiTableColumn {
                key: value,
                label: "Label".into(),
            }])
        }),
        ("table column `label`", |node, value| {
            node.table_columns = Some(vec![PluginUiTableColumn {
                key: "key".into(),
                label: value,
            }])
        }),
        ("table row cell", |node, value| {
            node.table_rows = Some(vec![PluginUiTableRow {
                cells: vec![value],
                action_id: None,
            }])
        }),
        ("suggestion", |node, value| {
            node.suggestions = Some(vec![value]);
        }),
        ("confirm `title`", |node, value| {
            node.confirm = Some(PluginUiConfirmSpec {
                title: Some(value),
                ..Default::default()
            })
        }),
        ("confirm `message`", |node, value| {
            node.confirm = Some(PluginUiConfirmSpec {
                message: Some(value),
                ..Default::default()
            })
        }),
        ("confirm `confirm_label`", |node, value| {
            node.confirm = Some(PluginUiConfirmSpec {
                confirm_label: Some(value),
                ..Default::default()
            })
        }),
        ("confirm `cancel_label`", |node, value| {
            node.confirm = Some(PluginUiConfirmSpec {
                cancel_label: Some(value),
                ..Default::default()
            })
        }),
    ];

    for (field, apply) in cases {
        let mut accepted = node("text");
        apply(&mut accepted, exact.clone());
        sanitize_ui_tree(&manifest, &[accepted])
            .unwrap_or_else(|error| panic!("{field} at 64 KiB must pass: {error}"));

        let mut rejected = node("text");
        apply(&mut rejected, over.clone());
        let error = sanitize_ui_tree(&manifest, &[rejected]).unwrap_err();
        assert_eq!(error.category(), "validation", "{field}");
        assert!(error.to_string().contains(field), "{field}: {error}");
        assert!(
            error.to_string().contains(&MAX_UI_TEXT_BYTES.to_string()),
            "{field}: {error}"
        );
    }
}

#[test]
fn sanitize_bounds_dialog_strings_by_64_kib() {
    let manifest = manifest_with_targets();
    let exact = "x".repeat(MAX_UI_TEXT_BYTES);
    let over = "x".repeat(MAX_UI_TEXT_BYTES + 1);
    type DialogSetter = fn(&mut PluginUiDialog, String);
    let cases: Vec<(&str, DialogSetter)> = vec![
        ("dialog `title`", |dialog, value| dialog.title = value),
        ("dialog `description`", |dialog, value| {
            dialog.description = Some(value)
        }),
    ];

    for (field, apply) in cases {
        let mut accepted = PluginUiDialog {
            id: "dialog".into(),
            title: "Dialog".into(),
            nodes: vec![node("text")],
            ..Default::default()
        };
        apply(&mut accepted, exact.clone());
        sanitize_ui_dialog(&manifest, &accepted)
            .unwrap_or_else(|error| panic!("{field} at 64 KiB must pass: {error}"));

        let mut rejected = PluginUiDialog {
            id: "dialog".into(),
            title: "Dialog".into(),
            nodes: vec![node("text")],
            ..Default::default()
        };
        apply(&mut rejected, over.clone());
        let error = sanitize_ui_dialog(&manifest, &rejected).unwrap_err();
        assert_eq!(error.category(), "validation", "{field}");
        assert!(error.to_string().contains(field), "{field}: {error}");
        assert!(
            error.to_string().contains(&MAX_UI_TEXT_BYTES.to_string()),
            "{field}: {error}"
        );
    }
}

#[test]
fn sanitize_bounds_toast_strings_in_panel_and_command_responses() {
    let manifest = manifest_with_targets();
    let exact = "x".repeat(MAX_UI_TEXT_BYTES);
    let over = "x".repeat(MAX_UI_TEXT_BYTES + 1);
    type ToastSetter = fn(String) -> PluginUiToast;
    let cases: Vec<(&str, ToastSetter)> = vec![
        ("toast `message`", |value| PluginUiToast {
            tone: "info".into(),
            message: value,
        }),
        ("toast `tone`", |value| PluginUiToast {
            tone: value,
            message: "saved".into(),
        }),
    ];

    for (field, make_toast) in cases {
        let panel_accepted = PluginPanelActionResponse {
            ok: true,
            toast: Some(make_toast(exact.clone())),
            ..Default::default()
        };
        sanitize_panel_action_response(&manifest, &panel_accepted)
            .unwrap_or_else(|error| panic!("panel {field} at 64 KiB must pass: {error}"));
        let panel_rejected = PluginPanelActionResponse {
            ok: true,
            toast: Some(make_toast(over.clone())),
            ..Default::default()
        };
        let error = sanitize_panel_action_response(&manifest, &panel_rejected).unwrap_err();
        assert_eq!(error.category(), "validation", "panel {field}");
        assert!(error.to_string().contains(field), "panel {field}: {error}");
        assert!(
            error.to_string().contains(&MAX_UI_TEXT_BYTES.to_string()),
            "panel {field}: {error}"
        );

        let command_accepted = PluginCommandInvokeResponse {
            ok: true,
            toast: Some(make_toast(exact.clone())),
            ..Default::default()
        };
        sanitize_command_response(&manifest, &command_accepted)
            .unwrap_or_else(|error| panic!("command {field} at 64 KiB must pass: {error}"));
        let command_rejected = PluginCommandInvokeResponse {
            ok: true,
            toast: Some(make_toast(over.clone())),
            ..Default::default()
        };
        let error = sanitize_command_response(&manifest, &command_rejected).unwrap_err();
        assert_eq!(error.category(), "validation", "command {field}");
        assert!(
            error.to_string().contains(field),
            "command {field}: {error}"
        );
        assert!(
            error.to_string().contains(&MAX_UI_TEXT_BYTES.to_string()),
            "command {field}: {error}"
        );
    }
}

#[test]
fn sanitize_bounds_table_columns_rows_and_suggestions() {
    let manifest = manifest_with_targets();
    assert_eq!(MAX_UI_TABLE_COLUMNS, 32);
    assert_eq!(MAX_UI_TABLE_ROWS, 200);
    assert_eq!(MAX_UI_SUGGESTIONS, 100);

    let columns = |count: usize| -> Vec<PluginUiTableColumn> {
        (0..count)
            .map(|index| PluginUiTableColumn {
                key: format!("k{index}"),
                label: format!("Label {index}"),
            })
            .collect()
    };
    let mut accepted = node("table");
    accepted.table_columns = Some(columns(MAX_UI_TABLE_COLUMNS));
    sanitize_ui_tree(&manifest, &[accepted]).expect("32 table columns must pass");
    let mut rejected = node("table");
    rejected.table_columns = Some(columns(MAX_UI_TABLE_COLUMNS + 1));
    let error = sanitize_ui_tree(&manifest, &[rejected]).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("table_columns"), "{error}");
    assert!(error.to_string().contains("32"), "{error}");

    let rows = |count: usize| -> Vec<PluginUiTableRow> {
        (0..count)
            .map(|index| PluginUiTableRow {
                cells: vec![format!("cell {index}")],
                action_id: None,
            })
            .collect()
    };
    let mut accepted = node("table");
    accepted.table_rows = Some(rows(MAX_UI_TABLE_ROWS));
    sanitize_ui_tree(&manifest, &[accepted]).expect("200 table rows must pass");
    let mut rejected = node("table");
    rejected.table_rows = Some(rows(MAX_UI_TABLE_ROWS + 1));
    let error = sanitize_ui_tree(&manifest, &[rejected]).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("table_rows"), "{error}");
    assert!(error.to_string().contains("200"), "{error}");

    let suggestions =
        |count: usize| -> Vec<String> { (0..count).map(|index| format!("item {index}")).collect() };
    let mut accepted = node("input");
    accepted.suggestions = Some(suggestions(MAX_UI_SUGGESTIONS));
    sanitize_ui_tree(&manifest, &[accepted]).expect("100 suggestions must pass");
    let mut rejected = node("input");
    rejected.suggestions = Some(suggestions(MAX_UI_SUGGESTIONS + 1));
    let error = sanitize_ui_tree(&manifest, &[rejected]).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("suggestions"), "{error}");
    assert!(error.to_string().contains("100"), "{error}");
}

#[test]
fn sanitize_rejects_more_than_200_options() {
    let manifest = manifest_with_targets();
    let mut accepted = node("select");
    accepted.options = Some(select_options(200));
    sanitize_ui_tree(&manifest, &[accepted]).expect("200 options must pass");

    let mut rejected = node("select");
    rejected.options = Some(select_options(201));
    let error = sanitize_ui_tree(&manifest, &[rejected]).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("200"), "{error}");
}

#[test]
fn sanitize_rejects_invalid_action_ids() {
    let manifest = manifest_with_targets();
    let long = "a".repeat(65);
    let invalid = [
        "x".to_string(),
        "A".to_string(),
        "-leading".to_string(),
        "has/slash".to_string(),
        "white space".to_string(),
        "caf\u{e9}".to_string(),
        long,
    ];
    for action_id in &invalid {
        let mut node_with_action = node("button");
        node_with_action.action_id = Some(action_id.clone());
        let error = sanitize_ui_tree(&manifest, &[node_with_action]).unwrap_err();
        assert_eq!(error.category(), "validation", "action_id {action_id}");
        assert!(
            error.to_string().contains("action_id"),
            "action_id {action_id}: {error}"
        );

        let mut node_with_change = node("input");
        node_with_change.on_change_action_id = Some(action_id.clone());
        let error = sanitize_ui_tree(&manifest, &[node_with_change]).unwrap_err();
        assert_eq!(error.category(), "validation", "on_change {action_id}");

        let mut row_node = node("table");
        row_node.table_rows = Some(vec![PluginUiTableRow {
            cells: vec!["cell".into()],
            action_id: Some(action_id.clone()),
        }]);
        let error = sanitize_ui_tree(&manifest, &[row_node]).unwrap_err();
        assert_eq!(error.category(), "validation", "table row {action_id}");
    }

    // Button nodes without action_id fall back to node.id in the renderer, which
    // must still satisfy the action identifier grammar.
    let mut invalid_button = node("button");
    invalid_button.id = Some("Bad/Id".into());
    let error = sanitize_ui_tree(&manifest, &[invalid_button]).unwrap_err();
    assert!(error.to_string().contains("fallback id"), "{error}");

    let max_valid = "a".repeat(64);
    for action_id in [
        "ab",
        "a1",
        "demo.action",
        "cmd:run-1_x.y",
        max_valid.as_str(),
    ] {
        let mut valid = node("button");
        valid.action_id = Some(action_id.to_string());
        valid.on_change_action_id = Some(action_id.to_string());
        sanitize_ui_tree(&manifest, &[valid])
            .unwrap_or_else(|error| panic!("action id `{action_id}` must be valid: {error}"));
    }
}

#[test]
fn sanitize_rejects_invalid_foreign_url_and_traversal_navigation() {
    let manifest = manifest_with_targets();
    let rejected = vec![
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenSettingsSection,
            section_id: None,
            panel_id: None,
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenSettingsSection,
            section_id: Some("foreign-section".into()),
            panel_id: None,
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenSettingsSection,
            section_id: Some("https://evil.example/section".into()),
            panel_id: None,
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenSettingsSection,
            section_id: Some("../demo-section".into()),
            panel_id: None,
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenSettingsSection,
            section_id: Some("demo-section".into()),
            panel_id: Some("board".into()),
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenSettingsSection,
            section_id: Some("demo-section".into()),
            panel_id: None,
            scope: Some("workspace".into()),
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: None,
            panel_id: None,
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: None,
            panel_id: Some("foreign-panel".into()),
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: None,
            panel_id: Some("https://evil.example/panel".into()),
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: None,
            panel_id: Some("/absolute/path".into()),
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: Some("demo-section".into()),
            panel_id: Some("board".into()),
            scope: None,
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::OpenPanel,
            section_id: None,
            panel_id: Some("board".into()),
            scope: Some("bogus".into()),
            tab: None,
        },
        PluginUiNavigation {
            kind: PluginUiNavigationKind::Unknown,
            section_id: None,
            panel_id: None,
            scope: None,
            tab: None,
        },
    ];
    for navigation in rejected {
        let error = sanitize_ui_navigation(&manifest, &navigation)
            .expect_err(&format!("navigation must be rejected: {navigation:?}"));
        assert_eq!(error.category(), "validation", "{navigation:?}");
    }
}

fn navigator_manifest() -> Value {
    json!({
        "schema": "braid-plugin",
        "id": "navigator",
        "publisher": "acme",
        "name": "Navigator",
        "version": "1.0.0",
        "execution": "declarative",
        "engines": { "braid": format!(">={}", braid_plugins::host_version()) },
        "capabilities": [],
        "contributes": {
            "panels": [],
            "settings": [],
            "settingsSections": [{
                "id": "nav-section",
                "title": "Navigation",
                "mode": "form"
            }],
            "composerMentions": [],
            "commands": [
                {
                    "id": "navigator.open",
                    "title": "Open navigation",
                    "description": "Jump to navigation settings",
                    "icon": "blocks",
                    "surfaces": ["palette", "thread_actions"],
                    "action": {
                        "kind": "open_settings_section",
                        "sectionId": "nav-section",
                        "scope": "project"
                    }
                },
                { "id": "navigator.noop", "title": "No action" }
            ],
            "mcpServers": []
        }
    })
}

fn local_request(path: &Path) -> PluginInstallRequest {
    PluginInstallRequest {
        source: PluginInstallSource {
            kind: PluginInstallSourceKind::LocalPath,
            location: path.to_string_lossy().to_string(),
        },
        approve_access_growth: true,
        expected_catalog_commit: None,
    }
}

#[tokio::test]
async fn declarative_command_invokes_direct_navigation_without_sidecar() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("navigator-source");
    write_plugin(
        &source,
        &navigator_manifest(),
        &[("README.md", "# Navigator\n")],
    );
    let service = test_service(&data_dir).await;
    let key = "acme.navigator";
    let installed = service.install(local_request(&source)).await.unwrap();
    assert_eq!(
        installed.plugin.unwrap().status,
        braid_protocol::plugin::PluginStatus::Active
    );

    let response = service
        .invoke_command(
            key,
            "navigator.open",
            PluginCommandInvokeRequest {
                project_id: Some("project-1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(response.ok);
    assert!(!response.close_dialog);
    assert!(response.dialog.is_none());
    assert!(response.result.is_none());
    let navigation = response.navigation.expect("declarative navigation");
    assert_eq!(navigation.kind, PluginUiNavigationKind::OpenSettingsSection);
    assert_eq!(navigation.section_id.as_deref(), Some("nav-section"));
    assert_eq!(navigation.panel_id, None);
    assert_eq!(navigation.scope.as_deref(), Some("project"));

    let missing = service
        .invoke_command(
            key,
            "navigator.missing",
            PluginCommandInvokeRequest::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(missing.category(), "not_found");

    let no_action = service
        .invoke_command(key, "navigator.noop", PluginCommandInvokeRequest::default())
        .await
        .unwrap_err();
    assert_eq!(no_action.category(), "invalid_state");

    assert!(
        service
            .list_audit(50)
            .entries
            .iter()
            .any(|entry| entry.plugin_key == key
                && entry.action == "command_invoke"
                && entry.outcome == "ok")
    );
}
