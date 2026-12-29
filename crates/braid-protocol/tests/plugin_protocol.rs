use serde_json::{Value, json};

use braid_protocol::agent_team::{
    AgentTeamAgentProfile, AgentTeamPlaybookStageState, AgentTeamPolicy, AgentTeamWorkerDecision,
    AgentTeamWorkerDecisionStatus, AgentTeamWorkerEvent, AgentTeamWorkerEventKind,
    AgentTeamWorkerSummary,
};
use braid_protocol::domain::{DirectedWakeSource, ServerEvent, ThreadTeamMode};
use braid_protocol::host::HostCapabilities;
use braid_protocol::plugin::{
    PluginCapability, PluginCatalog, PluginCatalogEntry, PluginCatalogRelease, PluginContributions,
    PluginExecutionProfile, PluginInstallSource, PluginInstallSourceKind, PluginManifest,
    PluginPanelActionRequest, PluginPanelRenderRequest, PluginPanelRenderResponse,
    PluginPanelUiKind, PluginSettingContribution, PluginSettingControl, PluginSettingDependency,
    PluginSettingType, PluginSettingsScope, PluginSettingsSectionContribution,
    PluginSettingsSectionMode, PluginStatus, PluginSummary, PluginUiTreeNode,
};
use braid_protocol::rpc::{AgentTeamPolicyUpdateParams, AgentTeamWorkerSpawnTarget};

#[test]
fn plugin_manifest_round_trips() {
    let manifest = PluginManifest {
        schema: "braid-plugin".into(),
        id: "review-helper".into(),
        publisher: "acme".into(),
        name: "Review Helper".into(),
        version: "1.2.3".into(),
        description: Some("Helps review".into()),
        execution: PluginExecutionProfile::SandboxedUi,
        engines: braid_protocol::plugin::PluginEngines {
            braid: ">=1.0.0".into(),
        },
        main: Some("dist/panel.js".into()),
        capabilities: vec![
            PluginCapability::ThreadRead,
            PluginCapability::NotificationsShow,
        ],
        contributes: PluginContributions {
            panels: vec![braid_protocol::plugin::PluginPanelContribution {
                id: "main".into(),
                title: "Review".into(),
                ui: PluginPanelUiKind::Components,
                entry: "main".into(),
                icon: Some("sparkles".into()),
            }],
            settings: vec![PluginSettingContribution {
                key: "depth".into(),
                title: "Depth".into(),
                description: None,
                setting_type: PluginSettingType::Integer,
                default_value: Some(json!({"min": 0})),
                enum_values: vec!["a".into(), "b".into()],
                control: Some(PluginSettingControl::Number),
                placeholder: Some("0".into()),
                min: Some(0.0),
                max: Some(10.0),
                step: Some(1.0),
                group: Some("General".into()),
                depends_on: Some(PluginSettingDependency {
                    key: "enabled".into(),
                    equals: json!(true),
                }),
                secret: false,
            }],
            settings_sections: vec![PluginSettingsSectionContribution {
                id: "review".into(),
                title: "Review".into(),
                description: Some("Review settings".into()),
                icon: Some("sparkles".into()),
                order: 100,
                parent_id: None,
                mode: PluginSettingsSectionMode::Form,
                panel_id: None,
                setting_keys: vec!["depth".into()],
                scopes: vec![PluginSettingsScope::Global, PluginSettingsScope::Project],
                keywords: vec!["depth".into()],
            }],
            composer_mentions: vec!["@reviewer".into()],
            commands: vec![braid_protocol::plugin::PluginCommandContribution {
                id: "review.run".into(),
                title: "Run review".into(),
                description: Some("Open review settings".into()),
                icon: Some("search".into()),
                surfaces: vec![
                    braid_protocol::plugin::PluginCommandSurface::Palette,
                    braid_protocol::plugin::PluginCommandSurface::ThreadActions,
                ],
                action: Some(braid_protocol::plugin::PluginCommandAction {
                    kind: braid_protocol::plugin::PluginUiNavigationKind::OpenSettingsSection,
                    section_id: Some("review".into()),
                    panel_id: None,
                    scope: Some("thread".into()),
                }),
            }],
            mcp_servers: vec![braid_protocol::plugin::PluginMcpServerContribution {
                name: "review".into(),
                transport: "stdio".into(),
                command: Some("node".into()),
                args: vec!["server.js".into()],
            }],
            agents: vec![braid_protocol::plugin::PluginAgentContribution {
                agent_id: "reviewer".into(),
                display_name: "Reviewer".into(),
                can_delegate: true,
                max_child_depth: 2,
                system_prompt: Some("Review carefully".into()),
            }],
            skills: vec![braid_protocol::plugin::PluginSkillContribution {
                name: "/review-changes".into(),
                description: "Review the current changes before completion.".into(),
            }],
        },
        license: Some("MIT".into()),
        repository: Some("https://github.com/acme/review-helper".into()),
        homepage: Some("https://example.com/review-helper".into()),
    };

    let value = serde_json::to_value(&manifest).expect("manifest must serialize");
    let back: PluginManifest = serde_json::from_value(value.clone()).expect("manifest must decode");
    assert_eq!(back, manifest);
    assert_eq!(value["schema"], json!("braid-plugin"));
    assert_eq!(value["execution"], json!("sandboxed-ui"));
}

#[test]
fn plugin_summary_and_catalog_round_trip() {
    let summary = PluginSummary {
        qualified_key: "acme/review-helper".into(),
        id: "review-helper".into(),
        publisher: "acme".into(),
        name: "Review Helper".into(),
        description: "Helps review".into(),
        version: "1.2.3".into(),
        latest_version: Some("1.3.0".into()),
        latest_content_hash: Some("def456".into()),
        previous_version: Some("1.2.2".into()),
        execution: PluginExecutionProfile::SandboxedUi,
        status: PluginStatus::Installed,
        installed: true,
        enabled: true,
        official: false,
        categories: vec!["review".into()],
        content_hash: Some("abc123".into()),
        consent_fingerprint: Some("fp".into()),
        access_growth: false,
        capabilities: vec![PluginCapability::ThreadRead],
        contributes: PluginContributions::default(),
        source: Some(PluginInstallSource {
            kind: PluginInstallSourceKind::Catalog,
            location: "https://catalog.example/index.json".into(),
        }),
        changelog: Some("Fixes".into()),
        error_message: None,
        manifest: Some(PluginManifest::default()),
        installed_at: Some(100),
        updated_at: Some(200),
        readme: Some("# Review Helper".into()),
        release_notes: vec![braid_protocol::plugin::PluginReleaseNote {
            version: "1.3.0".into(),
            changelog: "Fixes".into(),
        }],
        latest_execution: Some(PluginExecutionProfile::Declarative),
        latest_capabilities: vec![PluginCapability::SettingsOwn],
        catalog_commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
        catalog_source_url: Some("https://github.com/hengboy/braid-plugins.git".into()),
        license: Some("MIT".into()),
        repository: Some("https://github.com/acme/review-helper".into()),
        homepage: None,
    };
    let value = serde_json::to_value(&summary).expect("summary must serialize");
    let back: PluginSummary = serde_json::from_value(value.clone()).expect("summary must decode");
    assert_eq!(back, summary);
    assert_eq!(value["source"]["kind"], json!("catalog"));

    let catalog = PluginCatalog {
        schema: "braid-catalog".into(),
        catalog_version: 1,
        name: "Official".into(),
        owner: "braid".into(),
        plugins: vec![PluginCatalogEntry {
            id: "review-helper".into(),
            name: "Review Helper".into(),
            description: "Helps review".into(),
            categories: vec!["review".into()],
            official: true,
            source: braid_protocol::plugin::PluginCatalogSource {
                kind: braid_protocol::plugin::PluginCatalogSourceKind::Git,
                url: "https://github.com/hengboy/braid-plugins.git".into(),
                git_ref: "main".into(),
                path: "plugins/review-helper".into(),
            },
            releases: vec![PluginCatalogRelease {
                version: "1.2.3".into(),
                content_hash: "a".repeat(64),
                commit: "0123456789abcdef0123456789abcdef01234567".into(),
                execution: PluginExecutionProfile::Declarative,
                minimum_braid: "1.0.0".into(),
                changelog: None,
                capabilities: vec![PluginCapability::McpRegister],
            }],
            license: Some("MIT".into()),
            repository: Some("https://github.com/acme/review-helper".into()),
            homepage: None,
        }],
    };
    let value = serde_json::to_value(&catalog).expect("catalog must serialize");
    let back: PluginCatalog = serde_json::from_value(value.clone()).expect("catalog must decode");
    assert_eq!(back, catalog);
    assert_eq!(value["schema"], json!("braid-catalog"));
    assert_eq!(value["catalogVersion"], json!(1));
    assert_eq!(value["plugins"][0]["source"]["kind"], json!("git"));
    assert_eq!(value["plugins"][0]["source"]["git_ref"], json!("main"));
    assert_eq!(
        value["plugins"][0]["releases"][0]["commit"],
        json!("0123456789abcdef0123456789abcdef01234567")
    );
}

#[test]
fn plugin_panel_tree_round_trips() {
    let response = PluginPanelRenderResponse {
        title: "Review".into(),
        nodes: vec![PluginUiTreeNode {
            kind: "stack".into(),
            id: Some("root".into()),
            label: None,
            text: Some("Hello".into()),
            tone: Some("info".into()),
            value: None,
            action_id: None,
            placeholder: Some("Type here".into()),
            description: Some("Panel root".into()),
            icon: Some("search".into()),
            collapsible: Some(true),
            collapsed: Some(false),
            columns: Some(2),
            rows: Some(3),
            table_columns: Some(vec![braid_protocol::plugin::PluginUiTableColumn {
                key: "name".into(),
                label: "Name".into(),
            }]),
            table_rows: Some(vec![braid_protocol::plugin::PluginUiTableRow {
                cells: vec!["Value".into()],
                action_id: Some("review.row".into()),
            }]),
            monospace: Some(true),
            input_type: Some("text".into()),
            min: Some(0.0),
            max: Some(10.0),
            step: Some(1.0),
            disabled: Some(false),
            required: Some(true),
            error: Some("Required".into()),
            checked: Some(false),
            options: Some(vec![braid_protocol::plugin::PluginUiSelectOption {
                value: "a".into(),
                label: "Alpha".into(),
                description: Some("First".into()),
            }]),
            allow_custom: Some(true),
            custom_placeholder: Some("Custom".into()),
            suggestions: Some(vec!["one".into(), "two".into()]),
            on_change_action_id: Some("review.changed".into()),
            confirm: Some(braid_protocol::plugin::PluginUiConfirmSpec {
                title: Some("Confirm".into()),
                message: Some("Proceed?".into()),
                confirm_label: Some("Yes".into()),
                cancel_label: Some("No".into()),
            }),
            children: vec![PluginUiTreeNode {
                kind: "button".into(),
                id: Some("go".into()),
                label: Some("Go".into()),
                text: None,
                tone: None,
                value: Some("go".into()),
                action_id: Some("review.go".into()),
                placeholder: None,
                children: vec![],
                ..Default::default()
            }],
        }],
        updated_at: 1234,
    };
    let value = serde_json::to_value(&response).expect("panel response must serialize");
    let back: PluginPanelRenderResponse =
        serde_json::from_value(value).expect("panel response must decode");
    assert_eq!(back, response);
}

#[test]
fn plugins_changed_event_round_trips_and_is_known() {
    let event = ServerEvent::PluginsChanged {
        revision: 7,
        reason: "install".into(),
    };
    let value = serde_json::to_value(&event).expect("plugins_changed must serialize");
    assert_eq!(value["type"], json!("plugins_changed"));
    assert_eq!(value["revision"], json!(7));
    assert_eq!(value["reason"], json!("install"));

    let back: ServerEvent = serde_json::from_value(value).expect("plugins_changed must decode");
    assert_eq!(back, event);

    let legacy: ServerEvent =
        serde_json::from_value(json!({ "type": "plugins_changed" })).expect("defaults must apply");
    assert_eq!(
        legacy,
        ServerEvent::PluginsChanged {
            revision: 0,
            reason: String::new(),
        }
    );
}

#[test]
fn unknown_plugin_enum_values_degrade_to_unknown() {
    let profile: PluginExecutionProfile = serde_json::from_value(json!("wasm")).unwrap();
    assert_eq!(profile, PluginExecutionProfile::Unknown);
    assert_eq!(serde_json::to_value(profile).unwrap(), json!("unknown"));

    let capability: PluginCapability = serde_json::from_value(json!("clipboard:write")).unwrap();
    assert_eq!(capability, PluginCapability::Unknown);
    assert_eq!(serde_json::to_value(capability).unwrap(), json!("unknown"));

    let panel_ui: PluginPanelUiKind = serde_json::from_value(json!("iframe")).unwrap();
    assert_eq!(panel_ui, PluginPanelUiKind::Unknown);
    assert_eq!(serde_json::to_value(panel_ui).unwrap(), json!("unknown"));

    let setting_type: PluginSettingType = serde_json::from_value(json!("object")).unwrap();
    assert_eq!(setting_type, PluginSettingType::Unknown);
    assert_eq!(
        serde_json::to_value(setting_type).unwrap(),
        json!("unknown")
    );

    let status: PluginStatus = serde_json::from_value(json!("deprecated")).unwrap();
    assert_eq!(status, PluginStatus::Unknown);
    assert_eq!(serde_json::to_value(status).unwrap(), json!("unknown"));

    let source_kind: PluginInstallSourceKind = serde_json::from_value(json!("git")).unwrap();
    assert_eq!(source_kind, PluginInstallSourceKind::Unknown);
    assert_eq!(serde_json::to_value(source_kind).unwrap(), json!("unknown"));

    let catalog_source_kind: braid_protocol::plugin::PluginCatalogSourceKind =
        serde_json::from_value(json!("http")).unwrap();
    assert_eq!(
        catalog_source_kind,
        braid_protocol::plugin::PluginCatalogSourceKind::Unknown
    );
    assert_eq!(
        serde_json::to_value(catalog_source_kind).unwrap(),
        json!("unknown")
    );

    let section_mode: PluginSettingsSectionMode = serde_json::from_value(json!("dialog"))
        .expect("unknown settings section mode degrades to Unknown");
    assert_eq!(section_mode, PluginSettingsSectionMode::Unknown);
    assert_eq!(
        serde_json::to_value(section_mode).unwrap(),
        json!("unknown")
    );

    let scope: PluginSettingsScope =
        serde_json::from_value(json!("workspace")).expect("unknown scope degrades to Unknown");
    assert_eq!(scope, PluginSettingsScope::Unknown);
    assert_eq!(serde_json::to_value(scope).unwrap(), json!("unknown"));

    let control: PluginSettingControl =
        serde_json::from_value(json!("color")).expect("unknown control degrades to Unknown");
    assert_eq!(control, PluginSettingControl::Unknown);
    assert_eq!(serde_json::to_value(control).unwrap(), json!("unknown"));

    let surface: braid_protocol::plugin::PluginCommandSurface =
        serde_json::from_value(json!("toolbar")).expect("unknown surface degrades to Unknown");
    assert_eq!(
        surface,
        braid_protocol::plugin::PluginCommandSurface::Unknown
    );
    assert_eq!(serde_json::to_value(surface).unwrap(), json!("unknown"));

    let navigation: braid_protocol::plugin::PluginUiNavigationKind =
        serde_json::from_value(json!("open_external_url"))
            .expect("unknown navigation kind degrades to Unknown");
    assert_eq!(
        navigation,
        braid_protocol::plugin::PluginUiNavigationKind::Unknown
    );
    assert_eq!(serde_json::to_value(navigation).unwrap(), json!("unknown"));
}

#[test]
fn plugin_enum_wire_values_round_trip() {
    for (wire, value) in [
        ("data", PluginExecutionProfile::Data),
        ("declarative", PluginExecutionProfile::Declarative),
        ("sandboxed-ui", PluginExecutionProfile::SandboxedUi),
        ("sidecar", PluginExecutionProfile::Sidecar),
    ] {
        let decoded: PluginExecutionProfile = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("thread:read", PluginCapability::ThreadRead),
        ("thread:wakeup", PluginCapability::ThreadWakeup),
        ("agent:spawn", PluginCapability::AgentSpawn),
        ("agent:orchestrate", PluginCapability::AgentOrchestrate),
        ("worktree:manage", PluginCapability::WorktreeManage),
        ("approval:request", PluginCapability::ApprovalRequest),
        ("workspace:read", PluginCapability::WorkspaceRead),
        ("storage:own", PluginCapability::StorageOwn),
        ("settings:own", PluginCapability::SettingsOwn),
        ("mcp:register", PluginCapability::McpRegister),
        ("notifications:show", PluginCapability::NotificationsShow),
        ("providers:read", PluginCapability::ProvidersRead),
    ] {
        let decoded: PluginCapability = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("components", PluginPanelUiKind::Components),
        ("html", PluginPanelUiKind::Html),
    ] {
        let decoded: PluginPanelUiKind = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("form", PluginSettingsSectionMode::Form),
        ("panel", PluginSettingsSectionMode::Panel),
        ("hybrid", PluginSettingsSectionMode::Hybrid),
    ] {
        let decoded: PluginSettingsSectionMode = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("global", PluginSettingsScope::Global),
        ("project", PluginSettingsScope::Project),
        ("thread", PluginSettingsScope::Thread),
    ] {
        let decoded: PluginSettingsScope = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("text", PluginSettingControl::Text),
        ("textarea", PluginSettingControl::Textarea),
        ("password", PluginSettingControl::Password),
        ("number", PluginSettingControl::Number),
        ("select", PluginSettingControl::Select),
        ("switch", PluginSettingControl::Switch),
        ("checkbox", PluginSettingControl::Checkbox),
    ] {
        let decoded: PluginSettingControl = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("string", PluginSettingType::String),
        ("number", PluginSettingType::Number),
        ("integer", PluginSettingType::Integer),
        ("boolean", PluginSettingType::Boolean),
    ] {
        let decoded: PluginSettingType = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("available", PluginStatus::Available),
        ("installed", PluginStatus::Installed),
        ("active", PluginStatus::Active),
        ("disabled", PluginStatus::Disabled),
        ("error", PluginStatus::Error),
    ] {
        let decoded: PluginStatus = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        ("catalog", PluginInstallSourceKind::Catalog),
        ("local-path", PluginInstallSourceKind::LocalPath),
        ("archive", PluginInstallSourceKind::Archive),
    ] {
        let decoded: PluginInstallSourceKind = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    let (wire, value) = ("git", braid_protocol::plugin::PluginCatalogSourceKind::Git);
    let decoded: braid_protocol::plugin::PluginCatalogSourceKind =
        serde_json::from_value(json!(wire)).unwrap();
    assert_eq!(decoded, value);
    assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    for (wire, value) in [
        (
            "palette",
            braid_protocol::plugin::PluginCommandSurface::Palette,
        ),
        (
            "thread_actions",
            braid_protocol::plugin::PluginCommandSurface::ThreadActions,
        ),
        (
            "session_context",
            braid_protocol::plugin::PluginCommandSurface::SessionContext,
        ),
    ] {
        let decoded: braid_protocol::plugin::PluginCommandSurface =
            serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
    for (wire, value) in [
        (
            "open_settings_section",
            braid_protocol::plugin::PluginUiNavigationKind::OpenSettingsSection,
        ),
        (
            "open_panel",
            braid_protocol::plugin::PluginUiNavigationKind::OpenPanel,
        ),
    ] {
        let decoded: braid_protocol::plugin::PluginUiNavigationKind =
            serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(serde_json::to_value(value).unwrap(), json!(wire));
    }
}

#[test]
fn plugin_command_and_ui_response_additive_fields_default() {
    let command: braid_protocol::plugin::PluginCommandContribution =
        serde_json::from_value(json!({
            "id": "review.run",
            "title": "Run review"
        }))
        .expect("legacy command must decode");
    assert_eq!(command.description, None);
    assert_eq!(command.icon, None);
    assert!(command.surfaces.is_empty());
    assert_eq!(command.action, None);

    let action: braid_protocol::plugin::PluginPanelActionResponse =
        serde_json::from_value(json!({ "ok": true })).expect("minimal action response must decode");
    assert_eq!(action.message, None);
    assert_eq!(action.nodes, None);
    assert_eq!(action.dialog, None);
    assert!(!action.close_dialog);
    assert_eq!(action.toast, None);
    assert_eq!(action.navigation, None);

    let invoke: braid_protocol::plugin::PluginCommandInvokeRequest =
        serde_json::from_value(json!({})).expect("empty command invoke request must decode");
    assert_eq!(invoke.payload, None);
    assert_eq!(invoke.project_id, None);
    assert_eq!(invoke.thread_id, None);
    assert_eq!(invoke.scope, None);

    let response: braid_protocol::plugin::PluginCommandInvokeResponse =
        serde_json::from_value(json!({ "ok": true }))
            .expect("minimal command invoke response must decode");
    assert!(!response.close_dialog);
    assert_eq!(response.result, None);
    assert_eq!(response.dialog, None);
    assert_eq!(response.toast, None);
    assert_eq!(response.navigation, None);
}

#[test]
fn plugin_manifest_missing_optional_and_collection_fields_default() {
    let manifest: PluginManifest = serde_json::from_value(json!({
        "schema": "braid-plugin",
        "id": "review-helper",
        "publisher": "acme",
        "name": "Review Helper",
        "version": "1.0.0"
    }))
    .expect("manifest with only required fields must decode");

    assert_eq!(manifest.description, None);
    assert_eq!(manifest.main, None);
    assert_eq!(manifest.execution, PluginExecutionProfile::Unknown);
    assert_eq!(manifest.engines.braid, "");
    assert!(manifest.capabilities.is_empty());
    assert_eq!(manifest.contributes, PluginContributions::default());
    assert!(manifest.contributes.skills.is_empty());
}

#[test]
fn plugin_summary_new_fields_default_when_missing_and_skills_round_trip() {
    let summary: PluginSummary = serde_json::from_value(json!({
        "qualified_key": "acme.review-helper",
        "id": "review-helper",
        "publisher": "acme",
        "name": "Review Helper",
        "description": "Helps review",
        "version": "1.0.0",
        "status": "installed",
        "installed": true,
        "enabled": true,
        "official": false,
        "access_growth": false
    }))
    .expect("minimal summary must decode with default additive fields");
    assert_eq!(summary.readme, None);
    assert!(summary.release_notes.is_empty());
    assert_eq!(summary.latest_execution, None);
    assert!(summary.latest_capabilities.is_empty());
    assert!(summary.contributes.skills.is_empty());

    let contributes: PluginContributions = serde_json::from_value(json!({
        "skills": [
            { "name": "/orchestrate-task", "description": "Delegate work." }
        ]
    }))
    .expect("skills contribution must decode");
    assert_eq!(
        contributes.skills,
        vec![braid_protocol::plugin::PluginSkillContribution {
            name: "/orchestrate-task".into(),
            description: "Delegate work.".into(),
        }]
    );
    let back = serde_json::to_value(&contributes).expect("skills must serialize");
    assert_eq!(back["skills"][0]["name"], json!("/orchestrate-task"));

    let notes = vec![braid_protocol::plugin::PluginReleaseNote {
        version: "1.1.0".into(),
        changelog: "Latest".into(),
    }];
    let back: Vec<braid_protocol::plugin::PluginReleaseNote> =
        serde_json::from_value(serde_json::to_value(&notes).unwrap()).unwrap();
    assert_eq!(back, notes);
}

#[test]
fn plugin_setting_and_section_additive_fields_default_when_missing() {
    let setting: PluginSettingContribution = serde_json::from_value(json!({
        "key": "depth",
        "title": "Depth",
        "type": "integer"
    }))
    .expect("minimal setting must decode");
    assert_eq!(setting.control, None);
    assert_eq!(setting.placeholder, None);
    assert_eq!(setting.min, None);
    assert_eq!(setting.max, None);
    assert_eq!(setting.step, None);
    assert_eq!(setting.group, None);
    assert_eq!(setting.depends_on, None);
    assert!(!setting.secret);

    let section: PluginSettingsSectionContribution = serde_json::from_value(json!({
        "id": "review",
        "title": "Review",
        "mode": "form"
    }))
    .expect("minimal settings section must decode");
    assert_eq!(section.order, 500);
    assert_eq!(section.description, None);
    assert_eq!(section.icon, None);
    assert_eq!(section.parent_id, None);
    assert_eq!(section.panel_id, None);
    assert!(section.setting_keys.is_empty());
    assert!(section.scopes.is_empty());
    assert!(section.keywords.is_empty());
    assert_eq!(PluginSettingsSectionContribution::default().order, 500);

    let render: PluginPanelRenderRequest =
        serde_json::from_value(json!({})).expect("empty render request must decode");
    assert_eq!(render.surface, None);
    assert_eq!(render.scope, None);
    assert_eq!(render.locale, None);
    assert_eq!(render.tab, None);
    let action: PluginPanelActionRequest = serde_json::from_value(json!({
        "action_id": "review.run"
    }))
    .expect("minimal action request must decode");
    assert_eq!(action.surface, None);
    assert_eq!(action.scope, None);
    assert_eq!(action.locale, None);
    assert_eq!(action.tab, None);
}

#[test]
fn plugin_panel_requests_carry_locale_and_tab() {
    use braid_protocol::plugin::{
        PluginCommandInvokeRequest, PluginUiNavigation, PluginUiNavigationKind,
    };

    let render: PluginPanelRenderRequest = serde_json::from_value(json!({
        "locale": "zh",
        "tab": "policy"
    }))
    .expect("render request with locale and tab must decode");
    assert_eq!(render.locale.as_deref(), Some("zh"));
    assert_eq!(render.tab.as_deref(), Some("policy"));

    let action: PluginPanelActionRequest = serde_json::from_value(json!({
        "action_id": "agent_team.tab.changed",
        "locale": "en",
        "tab": "agents"
    }))
    .expect("action request with locale and tab must decode");
    assert_eq!(action.locale.as_deref(), Some("en"));
    assert_eq!(action.tab.as_deref(), Some("agents"));

    let invoke: PluginCommandInvokeRequest =
        serde_json::from_value(json!({ "locale": "zh" })).expect("locale must decode");
    assert_eq!(invoke.locale.as_deref(), Some("zh"));

    let navigation: PluginUiNavigation = serde_json::from_value(json!({
        "kind": "open_settings_section",
        "section_id": "agent-team",
        "tab": "policy"
    }))
    .expect("navigation tab must decode");
    assert_eq!(navigation.kind, PluginUiNavigationKind::OpenSettingsSection);
    assert_eq!(navigation.section_id.as_deref(), Some("agent-team"));
    assert_eq!(navigation.tab.as_deref(), Some("policy"));
}

#[test]
fn plugin_setting_contribution_uses_renamed_wire_keys() {
    let value = json!({
        "key": "depth",
        "title": "Depth",
        "type": "integer",
        "default": 3,
        "enum": ["1", "3"],
        "future_field": true
    });
    let setting: PluginSettingContribution =
        serde_json::from_value(value).expect("setting contribution must decode");
    assert_eq!(setting.setting_type, PluginSettingType::Integer);
    assert_eq!(setting.default_value, Some(json!(3)));
    assert_eq!(setting.enum_values, vec!["1".to_string(), "3".to_string()]);

    let back = serde_json::to_value(&setting).expect("setting contribution must serialize");
    assert_eq!(back["type"], json!("integer"));
    assert_eq!(back["default"], json!(3));
    assert_eq!(back["enum"], json!(["1", "3"]));
    assert!(back.get("setting_type").is_none());
    assert!(back.get("default_value").is_none());
    assert!(back.get("enum_values").is_none());
    assert!(back.get("future_field").is_none());
}

#[test]
fn legacy_agent_team_agent_defaults_delegation_fields() {
    let agent: AgentTeamAgentProfile = serde_json::from_value(json!({
        "agent_id": "reviewer",
        "display_name": "Reviewer"
    }))
    .expect("agent must decode");
    assert_eq!(agent.agent_id, "reviewer");
    assert!(!agent.can_delegate);
    assert_eq!(agent.max_child_depth, 0);

    let agent: AgentTeamAgentProfile = serde_json::from_value(json!({
        "agent_id": "orchestrator",
        "display_name": "Orchestrator",
        "can_delegate": true,
        "max_child_depth": 2
    }))
    .expect("agent with delegation must decode");
    assert!(agent.can_delegate);
    assert_eq!(agent.max_child_depth, 2);
    let back = serde_json::to_value(&agent).unwrap();
    assert_eq!(back["agent_id"], json!("orchestrator"));
    assert!(back.get("role_id").is_none());
    assert_eq!(back["can_delegate"], json!(true));
    assert_eq!(back["max_child_depth"], json!(2));
}

#[test]
fn legacy_agent_team_worker_defaults_orchestrator_fields() {
    let worker: AgentTeamWorkerSummary = serde_json::from_value(json!({
        "worker_id": "worker-1",
        "parent_thread_id": "thread-1"
    }))
    .expect("worker must decode");
    assert_eq!(worker.worker_id, "worker-1");
    assert_eq!(worker.parent_worker_id, None);
    assert_eq!(worker.depth, 0);
    assert!(!worker.auto_feedback);
    assert!(worker.verification_results.is_empty());
    assert!(worker.tool_execution.failed_calls.is_empty());
    assert_eq!(worker.tool_execution.evidence_count, 0);
    assert_eq!(worker.routing_note, None);
    assert_eq!(worker.total_usage, None);
    assert!(!worker.consumed_by_wait);
    assert_eq!(worker.short_id, "");

    let worker: AgentTeamWorkerSummary = serde_json::from_value(json!({
        "worker_id": "worker-2",
        "parent_thread_id": "thread-1",
        "parent_worker_id": "worker-1",
        "depth": 2,
        "auto_feedback": true,
        "short_id": "impl-2",
        "routing_note": "Switched provider for heterogeneous review."
    }))
    .expect("worker with orchestrator fields must decode");
    assert_eq!(worker.parent_worker_id.as_deref(), Some("worker-1"));
    assert_eq!(worker.depth, 2);
    assert!(worker.auto_feedback);
    assert_eq!(worker.short_id, "impl-2");
    assert_eq!(
        worker.routing_note.as_deref(),
        Some("Switched provider for heterogeneous review.")
    );
    let back = serde_json::to_value(&worker).unwrap();
    assert_eq!(back["worker_id"], json!("worker-2"));
    assert_eq!(back["parent_worker_id"], json!("worker-1"));
    assert_eq!(back["depth"], json!(2));
    assert_eq!(back["auto_feedback"], json!(true));
    assert!(back.get("run_id").is_none());
    assert!(back.get("role_id").is_none());

    let worker: AgentTeamWorkerSummary = serde_json::from_value(json!({
        "worker_id": "worker-3",
        "parent_thread_id": "thread-1",
        "tool_execution": {
            "failed_calls": [
                { "tool_call_id": "call-1", "name": "mcp_search", "error": "timeout" }
            ],
            "evidence_count": 2
        }
    }))
    .expect("worker with tool execution summary must decode");
    assert_eq!(worker.tool_execution.failed_calls.len(), 1);
    assert_eq!(worker.tool_execution.failed_calls[0].name, "mcp_search");
    assert_eq!(worker.tool_execution.failed_calls[0].error, "timeout");
    assert_eq!(worker.tool_execution.evidence_count, 2);
}

#[test]
fn legacy_agent_team_policy_defaults_auto_feedback_to_lead_true() {
    let policy: AgentTeamPolicy = serde_json::from_value(json!({
        "max_concurrency": 2
    }))
    .expect("legacy policy must decode");
    assert!(policy.auto_feedback_to_lead);
    assert_eq!(policy.max_concurrency, 2);

    let back = serde_json::to_value(&policy).expect("policy must serialize");
    assert_eq!(back["auto_feedback_to_lead"], json!(true));

    assert!(AgentTeamPolicy::default().auto_feedback_to_lead);

    let policy: AgentTeamPolicy = serde_json::from_value(json!({
        "max_concurrency": 2,
        "auto_feedback_to_lead": false
    }))
    .expect("explicit false must decode");
    assert!(!policy.auto_feedback_to_lead);
    assert_eq!(
        serde_json::to_value(&policy).unwrap()["auto_feedback_to_lead"],
        json!(false)
    );
}

#[test]
fn agent_team_policy_defaults_and_ignores_removed_review_rounds_used() {
    assert_eq!(
        AgentTeamPolicy::default(),
        AgentTeamPolicy {
            max_concurrency: 4,
            auto_merge_if_clean: true,
            review_rounds_limit: 2,
            auto_feedback_to_lead: true,
        }
    );

    let policy: AgentTeamPolicy = serde_json::from_value(json!({
        "max_concurrency": 2,
        "review_rounds_used": 1
    }))
    .expect("legacy review_rounds_used must be ignored");
    assert_eq!(policy.max_concurrency, 2);
    assert!(
        serde_json::to_value(&policy)
            .unwrap()
            .get("review_rounds_used")
            .is_none()
    );
}

#[test]
fn agent_team_policy_updated_event_round_trips_without_thread_scope() {
    let event = ServerEvent::AgentTeamPolicyUpdated {
        policy: AgentTeamPolicy::default(),
    };
    let value = serde_json::to_value(&event).expect("policy update must serialize");
    assert_eq!(value["type"], json!("agent_team_policy_updated"));
    assert!(value.get("thread_id").is_none());

    let back: ServerEvent = serde_json::from_value(value).expect("policy update event must decode");
    assert_eq!(back, event);
}

#[test]
fn agent_team_agent_scope_fields_are_removed_and_ignored() {
    use braid_protocol::agent_team::AgentTeamAgentUpsertInput;
    use braid_protocol::rpc::{
        AgentTeamAgentDeleteParams, AgentTeamAgentListParams, AgentTeamAgentPreviewPromptParams,
        AgentTeamAgentPreviewPromptResult, AgentTeamAgentResetParams,
    };

    let upsert: AgentTeamAgentUpsertInput = serde_json::from_value(json!({
        "agent_id": "reviewer",
        "scope_kind": "project",
        "scope_id": "proj-1"
    }))
    .expect("legacy scope fields must be ignored");
    assert_eq!(upsert.agent_id, "reviewer");
    let back = serde_json::to_value(&upsert).expect("upsert must serialize");
    assert_eq!(back["agent_id"], json!("reviewer"));
    assert!(back.get("role_id").is_none());
    assert!(back.get("scope_kind").is_none());
    assert!(back.get("scope_id").is_none());

    let list: AgentTeamAgentListParams = serde_json::from_value(json!({
        "project_id": "proj-1",
        "thread_id": "thread-1"
    }))
    .expect("legacy list scope params must be ignored");
    assert_eq!(serde_json::to_value(&list).unwrap(), json!({}));

    let reset: AgentTeamAgentResetParams = serde_json::from_value(json!({
        "scope_kind": "global",
        "agent_id": "reviewer"
    }))
    .expect("legacy reset scope params must be ignored");
    assert_eq!(reset.agent_id.as_deref(), Some("reviewer"));
    assert_eq!(
        serde_json::to_value(&reset).unwrap(),
        json!({ "agent_id": "reviewer" })
    );

    let delete: AgentTeamAgentDeleteParams = serde_json::from_value(json!({
        "scope_kind": "thread",
        "scope_id": "thread-1",
        "agent_id": "custom"
    }))
    .expect("legacy delete scope params must be ignored");
    assert_eq!(
        serde_json::to_value(&delete).unwrap(),
        json!({ "agent_id": "custom" })
    );

    let preview: AgentTeamAgentPreviewPromptParams = serde_json::from_value(json!({
        "project_id": "proj-1",
        "thread_id": "thread-1",
        "agent_id": "reviewer"
    }))
    .expect("legacy preview scope params must be ignored");
    let back = serde_json::to_value(&preview).expect("preview params must serialize");
    assert!(back.get("project_id").is_none());
    assert!(back.get("thread_id").is_none());
    assert_eq!(back["agent_id"], json!("reviewer"));

    let result: AgentTeamAgentPreviewPromptResult =
        serde_json::from_value(json!({ "agent_id": "reviewer", "prompt_source": "global" }))
            .expect("legacy prompt_source must be ignored");
    assert!(
        serde_json::to_value(&result)
            .unwrap()
            .get("prompt_source")
            .is_none()
    );

    let agent: AgentTeamAgentProfile = serde_json::from_value(json!({
        "agent_id": "reviewer",
        "display_name": "Reviewer",
        "system_prompt": "custom",
        "prompt_source": "global",
        "inherited_from": "builtin"
    }))
    .expect("legacy scope provenance fields must be ignored");
    assert_eq!(agent.system_prompt, "custom");
    let back = serde_json::to_value(&agent).expect("agent must serialize");
    assert!(back.get("prompt_source").is_none());
    assert!(back.get("inherited_from").is_none());
}

#[test]
fn agent_team_policy_update_and_spawn_target_default_new_options_to_none() {
    let update: AgentTeamPolicyUpdateParams = serde_json::from_value(json!({})).unwrap();
    assert_eq!(update.max_concurrency, None);
    assert_eq!(update.auto_merge_if_clean, None);
    assert_eq!(update.review_rounds_limit, None);
    assert_eq!(update.auto_feedback_to_lead, None);
    let update: AgentTeamPolicyUpdateParams = serde_json::from_value(json!({
        "auto_feedback_to_lead": false
    }))
    .unwrap();
    assert_eq!(update.auto_feedback_to_lead, Some(false));

    let legacy: AgentTeamPolicyUpdateParams = serde_json::from_value(json!({
        "thread_id": "thread-1",
        "auto_feedback_to_lead": false
    }))
    .expect("legacy thread-scoped update must be ignored");
    assert_eq!(legacy.auto_feedback_to_lead, Some(false));
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("thread_id")
            .is_none()
    );

    let target: AgentTeamWorkerSpawnTarget = serde_json::from_value(json!({
        "task_packet": {}
    }))
    .unwrap();
    assert_eq!(target.auto_feedback, None);
    assert_eq!(target.isolation_mode, None);
    let target: AgentTeamWorkerSpawnTarget = serde_json::from_value(json!({
        "agent_id": "implementer",
        "auto_feedback": true,
        "isolation_mode": "isolated_worktree",
        "task_packet": {
            "goal": "implement cursor export",
            "upstream_worker_ids": ["w-1"],
            "parent_context_mode": "summary_and_pinned_artifacts",
            "handoff_digest": "sha256:abc",
            "artifact_refs": ["artifact-1"],
            "attachment_ids": ["att-1"],
            "workspace_from_worker_id": "w-1"
        }
    }))
    .unwrap();
    assert_eq!(target.agent_id.as_deref(), Some("implementer"));
    assert_eq!(target.auto_feedback, Some(true));
    assert_eq!(
        target.isolation_mode,
        Some(braid_protocol::AgentTeamIsolationMode::IsolatedWorktree)
    );
    assert_eq!(target.task_packet.upstream_worker_ids, vec!["w-1"]);
    assert_eq!(
        target.task_packet.parent_context_mode,
        braid_protocol::AgentTeamParentContextMode::SummaryAndPinnedArtifacts
    );
    assert_eq!(
        target.task_packet.workspace_from_worker_id.as_deref(),
        Some("w-1")
    );
    assert_eq!(target.task_packet.artifact_refs, vec!["artifact-1"]);
    assert_eq!(target.task_packet.attachment_ids, vec!["att-1"]);
    assert_eq!(
        serde_json::to_value(AgentTeamWorkerSpawnTarget::default()).unwrap()["auto_feedback"],
        Value::Null
    );
}

#[test]
fn host_capabilities_supports_plugins_defaults_false_and_round_trips() {
    let caps: HostCapabilities = serde_json::from_value(json!({})).unwrap();
    assert!(!caps.supports_plugins);

    let caps: HostCapabilities =
        serde_json::from_value(json!({ "supports_plugins": true })).unwrap();
    assert!(caps.supports_plugins);
    let back = serde_json::to_value(&caps).unwrap();
    assert_eq!(back["supports_plugins"], json!(true));
}

#[test]
fn generated_plugin_bindings_match_wire_names() {
    let bindings = include_str!("../../../packages/protocol-ts/src/plugin.d.ts");

    assert!(
        bindings.contains(
            "export type PluginSettingContribution = { key: string, title: string, description?: string | null, type: PluginSettingType, default?: Record<string, unknown> | null, enum: Array<string>, control?: PluginSettingControl | null, placeholder?: string | null, min?: number | null, max?: number | null, step?: number | null, group?: string | null, depends_on?: PluginSettingDependency | null, secret: boolean, };"
        ),
        "setting contribution TS type must use renamed wire keys and additive enhancement fields"
    );
    assert!(
        bindings.contains(
            "export type PluginSettingsSectionContribution = { id: string, title: string, description?: string | null, icon?: string | null, order: number, parent_id?: string | null, mode: PluginSettingsSectionMode, panel_id?: string | null, setting_keys: Array<string>, scopes: Array<PluginSettingsScope>, keywords: Array<string>, };"
        ),
        "settings section contribution TS type must be generated"
    );
    assert!(
        bindings
            .contains("export type PluginSettingDependency = { key: string, equals: unknown, };"),
        "setting dependency TS type must be generated with an unknown equals value"
    );
    assert!(
        bindings.contains(
            "export type PluginSettingsSectionMode = \"form\" | \"panel\" | \"hybrid\" | \"unknown\";"
        ),
        "settings section mode TS union must contain form, panel and hybrid"
    );
    assert!(
        bindings.contains(
            "export type PluginSettingsScope = \"global\" | \"project\" | \"thread\" | \"unknown\";"
        ),
        "settings scope TS union must contain global, project and thread"
    );
    assert!(
        bindings.contains(
            "export type PluginSettingControl = \"text\" | \"textarea\" | \"password\" | \"number\" | \"select\" | \"switch\" | \"checkbox\" | \"unknown\";"
        ),
        "setting control TS union must contain the closed control set"
    );
    assert!(
        bindings.contains(
            "export type PluginPanelRenderRequest = { thread_id?: string | null, project_id?: string | null, surface?: string | null, scope?: string | null, locale?: string | null, tab?: string | null, };"
        ),
        "panel render request TS type must include surface, scope, locale and tab"
    );
    assert!(
        bindings.contains(
            "export type PluginPanelActionRequest = { action_id: string, payload?: Record<string, unknown> | null, thread_id?: string | null, project_id?: string | null, surface?: string | null, scope?: string | null, locale?: string | null, tab?: string | null, };"
        ),
        "panel action request TS type must include surface, scope, locale and tab"
    );
    assert!(
        bindings.contains(
            "export type PluginExecutionProfile = \"data\" | \"declarative\" | \"sandboxed-ui\" | \"sidecar\" | \"unknown\";"
        ),
        "execution profile TS union must contain the `sandboxed-ui` literal"
    );
    assert!(
        bindings.contains(
            "export type PluginCapability = \"thread:read\" | \"thread:wakeup\" | \"agent:spawn\" | \"agent:orchestrate\" | \"worktree:manage\" | \"approval:request\" | \"workspace:read\" | \"storage:own\" | \"settings:own\" | \"mcp:register\" | \"notifications:show\" | \"providers:read\" | \"unknown\";"
        ),
        "capability TS union must match wire strings and end with unknown"
    );
    assert!(
        bindings.contains(
            "export type PluginInstallSourceKind = \"catalog\" | \"local-path\" | \"archive\" | \"unknown\";"
        ),
        "install source kind TS union must contain the `local-path` literal"
    );
    assert!(
        bindings.contains("export type PluginUiTreeNode = { kind: string,"),
        "UI tree node TS type must be generated"
    );
    assert!(
        bindings.contains(
            "export type PluginPanelActionResponse = { ok: boolean, message?: string | null, nodes?: Array<PluginUiTreeNode> | null, dialog?: PluginUiDialog | null, close_dialog: boolean, toast?: PluginUiToast | null, navigation?: PluginUiNavigation | null, };"
        ),
        "panel action response TS type must include dialog, close_dialog, toast and navigation"
    );
    assert!(
        bindings.contains(
            "export type PluginCommandSurface = \"palette\" | \"thread_actions\" | \"session_context\" | \"unknown\";"
        ),
        "command surface TS union must contain the closed surface set"
    );
    assert!(
        bindings.contains(
            "export type PluginUiNavigationKind = \"open_settings_section\" | \"open_panel\" | \"unknown\";"
        ),
        "navigation kind TS union must contain the closed navigation set"
    );
    assert!(
        bindings.contains(
            "export type PluginCommandInvokeResponse = { ok: boolean, message?: string | null, result?: Record<string, unknown> | null, dialog?: PluginUiDialog | null, close_dialog: boolean, toast?: PluginUiToast | null, navigation?: PluginUiNavigation | null, };"
        ),
        "command invoke response TS type must be generated"
    );
    assert!(
        bindings.contains("on_change_action_id?: string | null,"),
        "UI tree node TS type must include on_change_action_id"
    );
    assert!(
        bindings.contains(
            "export type PluginSkillContribution = { name: string, description: string, };"
        ),
        "skill contribution TS type must be generated"
    );
    assert!(
        bindings
            .contains("export type PluginReleaseNote = { version: string, changelog: string, };"),
        "release note TS type must be generated"
    );
    assert!(
        bindings.contains(
            "export type PluginContributions = { panels: Array<PluginPanelContribution>, settings: Array<PluginSettingContribution>, settings_sections: Array<PluginSettingsSectionContribution>, composer_mentions: Array<string>, commands: Array<PluginCommandContribution>, mcp_servers: Array<PluginMcpServerContribution>, agents: Array<PluginAgentContribution>, skills: Array<PluginSkillContribution>, };"
        ),
        "contributions TS type must include skills"
    );
    assert!(
        bindings.contains("readme?: string | null, release_notes: Array<PluginReleaseNote>, latest_execution?: PluginExecutionProfile | null, latest_capabilities: Array<PluginCapability>, catalog_commit?: string | null, catalog_source_url?: string | null, license?: string | null, repository?: string | null, homepage?: string | null, };"),
        "summary TS type must include readme, release_notes, latest_execution, latest_capabilities and catalog metadata"
    );
    assert!(
        bindings.contains(
            "export type PluginCatalogSource = { kind: PluginCatalogSourceKind, url: string, git_ref: string, path: string, };"
        ),
        "catalog source TS type must be generated"
    );
    assert!(
        bindings.contains(
            "export type PluginCatalogStatus = { url: string, git_ref: string, commit?: string | null, fetched_at?: number | null, cached: boolean, error?: string | null, };"
        ),
        "catalog status TS type must be generated"
    );
    assert!(
        bindings.contains("export type PluginCatalogSourceKind = \"git\" | \"unknown\";"),
        "catalog source kind TS union must contain git"
    );
}

#[test]
fn legacy_agent_team_worker_defaults_orchestrator_progress_and_decision_fields() {
    let worker: AgentTeamWorkerSummary = serde_json::from_value(json!({
        "worker_id": "worker-orchestrator-legacy",
        "parent_thread_id": "thread-1"
    }))
    .expect("legacy worker must decode");

    assert_eq!(worker.direction, None);
    assert_eq!(worker.stage_id, None);
    assert_eq!(worker.latest_progress, None);
    assert_eq!(worker.progress_updated_at, None);
    assert_eq!(worker.pending_decision, None);
}

#[test]
fn agent_team_worker_decision_round_trips_and_defaults() {
    let decision = AgentTeamWorkerDecision {
        decision_id: "decision-1".into(),
        worker_id: "worker-1".into(),
        parent_thread_id: "thread-1".into(),
        turn_ordinal: 2,
        question: "Use PostgreSQL or SQLite?".into(),
        options: vec!["postgres".into(), "sqlite".into()],
        recommended_option: Some("postgres".into()),
        impact: Some("Schema choices become fixed.".into()),
        status: AgentTeamWorkerDecisionStatus::Pending,
        answer_text: None,
        answered_by: None,
        created_at: 1000,
        resolved_at: None,
    };
    let value = serde_json::to_value(&decision).expect("decision must serialize");
    assert_eq!(value["status"], json!("pending"));
    assert_eq!(value["options"], json!(["postgres", "sqlite"]));
    assert_eq!(value["recommended_option"], json!("postgres"));
    let back: AgentTeamWorkerDecision =
        serde_json::from_value(value).expect("decision must decode");
    assert_eq!(back, decision);

    let answered: AgentTeamWorkerDecision = serde_json::from_value(json!({
        "decision_id": "decision-2",
        "status": "answered_by_user",
        "answer_text": "sqlite",
        "answered_by": "user",
        "resolved_at": 2000
    }))
    .expect("answered decision must decode");
    assert_eq!(
        answered.status,
        AgentTeamWorkerDecisionStatus::AnsweredByUser
    );
    assert_eq!(answered.answer_text.as_deref(), Some("sqlite"));
    assert_eq!(answered.answered_by.as_deref(), Some("user"));
    assert_eq!(answered.resolved_at, Some(2000));
    assert!(answered.options.is_empty());
    assert_eq!(answered.recommended_option, None);
    assert_eq!(answered.impact, None);

    for (wire, expected) in [
        ("pending", AgentTeamWorkerDecisionStatus::Pending),
        (
            "answered_by_leader",
            AgentTeamWorkerDecisionStatus::AnsweredByLeader,
        ),
        (
            "answered_by_user",
            AgentTeamWorkerDecisionStatus::AnsweredByUser,
        ),
        ("cancelled", AgentTeamWorkerDecisionStatus::Cancelled),
    ] {
        let decoded: AgentTeamWorkerDecisionStatus =
            serde_json::from_value(json!(wire)).expect("known decision status must decode");
        assert_eq!(decoded, expected);
        assert_eq!(serde_json::to_value(expected).unwrap(), json!(wire));
    }

    let unknown: AgentTeamWorkerDecisionStatus =
        serde_json::from_value(json!("escalated")).expect("unknown status degrades");
    assert_eq!(unknown, AgentTeamWorkerDecisionStatus::Unknown);
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn agent_team_worker_event_round_trips_and_defaults() {
    let event = AgentTeamWorkerEvent {
        event_id: "event-1".into(),
        worker_id: "worker-1".into(),
        parent_thread_id: "thread-1".into(),
        kind: AgentTeamWorkerEventKind::DecisionRequested,
        summary: "Worker asked a question".into(),
        percent: Some(40),
        payload: Some(json!({ "decision_id": "decision-1" })),
        created_at: 1500,
    };
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["kind"], json!("decision_requested"));
    assert_eq!(value["percent"], json!(40));
    assert_eq!(value["payload"]["decision_id"], json!("decision-1"));
    let back: AgentTeamWorkerEvent = serde_json::from_value(value).expect("event must decode");
    assert_eq!(back, event);

    let minimal: AgentTeamWorkerEvent = serde_json::from_value(json!({
        "event_id": "event-2",
        "summary": "Working"
    }))
    .expect("minimal event must decode");
    assert_eq!(minimal.kind, AgentTeamWorkerEventKind::Unknown);
    assert_eq!(minimal.percent, None);
    assert_eq!(minimal.payload, None);

    for (wire, expected) in [
        ("progress", AgentTeamWorkerEventKind::Progress),
        (
            "decision_requested",
            AgentTeamWorkerEventKind::DecisionRequested,
        ),
        (
            "decision_answered",
            AgentTeamWorkerEventKind::DecisionAnswered,
        ),
        ("leader_reply", AgentTeamWorkerEventKind::LeaderReply),
    ] {
        let decoded: AgentTeamWorkerEventKind =
            serde_json::from_value(json!(wire)).expect("known event kind must decode");
        assert_eq!(decoded, expected);
        assert_eq!(serde_json::to_value(expected).unwrap(), json!(wire));
    }

    let unknown: AgentTeamWorkerEventKind =
        serde_json::from_value(json!("heartbeat")).expect("unknown event kind degrades");
    assert_eq!(unknown, AgentTeamWorkerEventKind::Unknown);
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn agent_team_playbook_stage_state_defaults_orchestrator_fields() {
    let stage: AgentTeamPlaybookStageState = serde_json::from_value(json!({
        "stage_id": "scout",
        "status": "pending"
    }))
    .expect("legacy stage state must decode");
    assert_eq!(stage.worker_id, None);
    assert!(stage.worker_ids.is_empty());
    assert_eq!(stage.plan_artifact_id, None);
    assert_eq!(stage.rework_count, 0);

    let stage: AgentTeamPlaybookStageState = serde_json::from_value(json!({
        "stage_id": "implement",
        "status": "active",
        "worker_id": "worker-2",
        "worker_ids": ["worker-1", "worker-2"],
        "plan_artifact_id": "artifact-plan",
        "rework_count": 1
    }))
    .expect("stage state with orchestrator fields must decode");
    assert_eq!(stage.worker_ids, vec!["worker-1", "worker-2"]);
    assert_eq!(stage.plan_artifact_id.as_deref(), Some("artifact-plan"));
    assert_eq!(stage.rework_count, 1);
    let value = serde_json::to_value(&stage).expect("stage state must serialize");
    assert_eq!(value["worker_ids"], json!(["worker-1", "worker-2"]));
    assert_eq!(value["plan_artifact_id"], json!("artifact-plan"));
    assert_eq!(value["rework_count"], json!(1));
}

#[test]
fn thread_team_mode_round_trips_known_values_and_unknown_wire_string() {
    for (wire, expected) in [
        ("standard", ThreadTeamMode::Standard),
        ("orchestrator", ThreadTeamMode::Orchestrator),
    ] {
        let decoded: ThreadTeamMode =
            serde_json::from_value(json!(wire)).expect("known team mode must decode");
        assert_eq!(decoded, expected);
        assert_eq!(serde_json::to_value(expected).unwrap(), json!(wire));
    }
    let unknown: ThreadTeamMode =
        serde_json::from_value(json!("swarm")).expect("unknown team mode degrades");
    assert_eq!(unknown, ThreadTeamMode::Unknown);
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));

    let thread: braid_protocol::Thread = serde_json::from_value(json!({
        "thread_id": "thread-1",
        "team_mode": "orchestrator"
    }))
    .expect("thread with team mode must decode");
    assert_eq!(thread.team_mode, ThreadTeamMode::Orchestrator);
    let value = serde_json::to_value(&thread).expect("thread must serialize");
    assert_eq!(value["team_mode"], json!("orchestrator"));

    let legacy: braid_protocol::Thread = serde_json::from_value(json!({
        "thread_id": "thread-2"
    }))
    .expect("legacy thread without team mode must decode");
    assert_eq!(legacy.thread_id, "thread-2");
}

#[test]
fn directed_wake_source_includes_agent_team_decision() {
    let source: DirectedWakeSource =
        serde_json::from_value(json!("agent_team_decision")).expect("wake source must decode");
    assert_eq!(source, DirectedWakeSource::AgentTeamDecision);
    assert_eq!(
        serde_json::to_value(source).unwrap(),
        json!("agent_team_decision")
    );
}
