//! Provider hook boundary: host observation hooks never expose or map provider interception
//! callbacks. Provider-native hooks (`PreToolUse`, `PermissionRequest`, OpenCode plugin hooks)
//! stay in the provider adapter layer, while `hooks.toml` only accepts the host lifecycle catalog.

use std::path::Path;

use braid_core::runtime::hooks::{HookEventKind, parse_hooks};

/// Normalizes a callback/event name to a lowercase alphanumeric form so punctuation variants of
/// the same provider callback cannot slip past the comparison.
fn normalized(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[test]
fn host_hook_catalog_excludes_provider_interception_callbacks() {
    let provider_callbacks = [
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "PermissionRequest",
        "UserPromptSubmit",
        "SubagentStop",
        "PreCompact",
        "SessionStart",
        "SessionEnd",
        "tool.execute.before",
        "tool.execute.after",
        "permission.ask",
        "chat.message",
        "chat.params",
        "command.execute.before",
        "shell.env",
    ];
    let forbidden: Vec<String> = provider_callbacks
        .iter()
        .map(|name| normalized(name))
        .collect();
    for event in HookEventKind::ALL {
        let name = event.as_str();
        assert!(
            !forbidden.contains(&normalized(name)),
            "host hook catalog must not expose provider interception callback `{name}`"
        );
    }
}

#[test]
fn hooks_config_rejects_every_provider_interception_callback_name() {
    for name in [
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "UserPromptSubmit",
        "tool.execute.before",
        "tool.execute.after",
        "permission.ask",
    ] {
        let document = format!(
            "[[hooks]]\nid = \"provider-callback\"\nevent = {name:?}\ncommand = \"/usr/bin/true\"\n"
        );
        assert!(
            parse_hooks(&document, Path::new("hooks.toml")).is_err(),
            "hooks.toml must reject provider interception callback `{name}`"
        );
    }
}
