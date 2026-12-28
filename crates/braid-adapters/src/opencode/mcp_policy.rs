//! Inline config policy for the managed OpenCode server.
//!
//! Every managed `opencode serve` receives one generated `OPENCODE_CONFIG_CONTENT` document: it
//! always enables the experimental `todowrite` tool (`experimental.todo = true`) so the model can
//! maintain a Steps list, and it applies the host's MCP fan-out policy without editing the user's
//! own config file: the file on disk always stays exactly as the user wrote it.
//!
//! Provider-native OpenCode hooks are interception callbacks that stay in the provider layer and
//! never map into the host's observation-only `hooks.toml`; the adapter's normalized HTTP/SSE
//! server events are the observation surface. This policy injects no hook configuration; an
//! existing `experimental.hook` key in the merged document is provider-owned and preserved
//! untouched rather than enabled or rewritten.

use std::collections::BTreeMap;
use std::path::Path;

use braid_core::config::OpenCodeMcpPolicy;
use serde_json::{Value, json};

use crate::acp::browser_mcp::{self, BrowserMcpAccess};

/// Environment variable carrying an inline OpenCode config document.
pub(crate) const CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// User-scoped config file inside OpenCode's home, relative to the home directory.
pub(crate) const USER_CONFIG_RELATIVE_PATH: &str = ".config/opencode/opencode.json";

/// Builds the inline config document for a managed OpenCode server.
///
/// The document always sets `experimental.todo = true`. When `policy` is not `Inherit`, the local
/// (or, for `Off`, every) server declared by `user_config` and by `existing` is written back with
/// `"disabled": true`, each repeating the `type` and `command`/`url` the provider schema requires.
/// `existing` is the document the host already carries in `OPENCODE_CONFIG_CONTENT`, if any; its
/// servers take precedence over the file exactly like OpenCode's own document order, and its other
/// keys (including other `experimental` keys) are preserved. A missing or unreadable user config
/// still yields the document with `experimental.todo`. The only experimental key this policy ever
/// adds is `todo`; it never injects or enables provider hook configuration.
pub(crate) fn managed_config_content(
    policy: OpenCodeMcpPolicy,
    user_config: Option<&Path>,
    existing: Option<&str>,
) -> String {
    let file: Value = user_config
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let mut document = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));

    if policy != OpenCodeMcpPolicy::Inherit {
        let mut servers = servers_of(&file);
        servers.extend(servers_of(&document));
        // Only the server objects this policy disables are written back: the file and any project
        // config still describe the rest, so unrelated overrides keep their own precedence.
        let mut overrides = serde_json::Map::new();
        for (name, mut server) in servers {
            let local = server
                .get("command")
                .is_some_and(|command| !command.is_null());
            if policy == OpenCodeMcpPolicy::Off || local {
                server["disabled"] = json!(true);
                overrides.insert(name, server);
            }
        }
        if !overrides.is_empty() {
            let mcp = object_at(document.as_object_mut().expect("object"), "mcp");
            let servers = object_at(mcp, "servers");
            for (name, server) in overrides {
                servers.insert(name, server);
            }
        }
    }

    let experimental = object_at(document.as_object_mut().expect("object"), "experimental");
    experimental.insert("todo".to_owned(), json!(true));
    let permission = object_at(document.as_object_mut().expect("object"), "permission");
    permission.insert("browser".to_owned(), json!("deny"));
    document.to_string()
}

/// Returns the object under `key`, replacing a missing or non-object value with an empty object.
fn object_at<'a>(
    parent: &'a mut serde_json::Map<String, Value>,
    key: &str,
) -> &'a mut serde_json::Map<String, Value> {
    let entry = parent.entry(key.to_owned()).or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    entry
        .as_object_mut()
        .expect("value ensured to be an object")
}

/// Merge the loopback Streamable HTTP `braid-browser` server over the policy-adjusted config.
///
/// OpenCode's default `remote_only` policy strips local command MCP servers, so the browser
/// gateway is injected as a remote server pointing at the host loopback `/mcp` endpoint with its
/// scoped Bearer authorization header. The function always returns a document because the browser
/// entry must survive even when the user file is absent or the policy injects no local overrides.
pub(crate) fn browser_config_content(
    policy: OpenCodeMcpPolicy,
    user_config: &Path,
    existing: Option<&str>,
    access: &BrowserMcpAccess,
) -> String {
    let base = managed_config_content(policy, Some(user_config), existing);
    browser_mcp::merge_opencode_config(Some(&base), access)
}

/// Reads the `mcp.servers` object of one config document, empty when it declares none.
fn servers_of(document: &Value) -> BTreeMap<String, Value> {
    document
        .pointer("/mcp/servers")
        .and_then(Value::as_object)
        .map(|servers| {
            servers
                .iter()
                .map(|(name, server)| (name.clone(), server.clone()))
                .collect::<BTreeMap<String, Value>>()
        })
        .unwrap_or_default()
}

/// Serializes one document into JSON, used by tests.
#[cfg(test)]
fn document_in(content: &str) -> Value {
    serde_json::from_str(content).expect("generated config should be JSON")
}

/// Returns the `mcp.servers` object of a generated document, empty when it declares none.
#[cfg(test)]
fn servers_in(content: &str) -> serde_json::Map<String, Value> {
    document_in(content)
        .pointer("/mcp/servers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use braid_core::config::OpenCodeMcpPolicy;

    use super::{document_in, managed_config_content, servers_in};

    const USER_CONFIG: &str = r#"{
        "model": "gateway/deepseek-v4.1-flash",
        "mcp": {
            "servers": {
                "local-tool": {
                    "type": "local",
                    "command": ["npx", "-y", "some-mcp"]
                },
                "remote-tool": {
                    "type": "remote",
                    "url": "https://mcp.example.test/mcp"
                }
            }
        }
    }"#;

    /// Writes `contents` as the user's OpenCode config and returns its path.
    fn user_config(contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("opencode.json");
        std::fs::write(&path, contents).expect("write user config");
        (dir, path)
    }

    fn todo_enabled(content: &str) -> bool {
        document_in(content).pointer("/experimental/todo") == Some(&serde_json::json!(true))
    }

    #[test]
    fn remote_only_disables_local_servers_and_keeps_remote_ones() {
        let (_dir, path) = user_config(USER_CONFIG);
        let content = managed_config_content(OpenCodeMcpPolicy::RemoteOnly, Some(&path), None);
        let servers = servers_in(&content);

        assert!(
            todo_enabled(&content),
            "todo flag must be injected: {content}"
        );
        assert_eq!(
            servers["local-tool"]["disabled"],
            serde_json::json!(true),
            "a local command server must be disabled: {content}"
        );
        assert_eq!(
            servers["local-tool"]["command"],
            serde_json::json!(["npx", "-y", "some-mcp"]),
            "a disabled server keeps the command the schema requires: {content}"
        );
        assert!(
            !servers.contains_key("remote-tool"),
            "a remote server is left to the user's own file: {content}"
        );
    }

    #[test]
    fn off_disables_every_server() {
        let (_dir, path) = user_config(USER_CONFIG);
        let content = managed_config_content(OpenCodeMcpPolicy::Off, Some(&path), None);
        let servers = servers_in(&content);

        assert!(
            todo_enabled(&content),
            "todo flag must be injected: {content}"
        );
        assert_eq!(servers["local-tool"]["disabled"], serde_json::json!(true));
        assert_eq!(servers["remote-tool"]["disabled"], serde_json::json!(true));
    }

    #[test]
    fn inherit_injects_todo_and_no_mcp_overrides() {
        let (_dir, path) = user_config(USER_CONFIG);
        let content = managed_config_content(OpenCodeMcpPolicy::Inherit, Some(&path), None);
        let document = document_in(&content);
        assert_eq!(
            document.pointer("/experimental/todo"),
            Some(&serde_json::json!(true)),
            "inherit still enables todo: {content}"
        );
        assert!(
            document.get("mcp").is_none(),
            "inherit must not add or disable any MCP server: {content}"
        );
    }

    #[test]
    fn a_missing_user_config_still_injects_todo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("absent.json");
        let content = managed_config_content(OpenCodeMcpPolicy::RemoteOnly, Some(&path), None);
        assert!(
            todo_enabled(&content),
            "todo flag must be injected: {content}"
        );
        assert!(
            servers_in(&content).is_empty(),
            "without a user config there is nothing to override: {content}"
        );
    }

    #[test]
    fn an_existing_document_is_merged_and_keeps_its_other_keys() {
        let (_dir, path) = user_config(USER_CONFIG);
        let existing = r#"{
            "agents": { "title": { "model": "gateway/glm-5.3-flash" } },
            "mcp": {
                "servers": {
                    "existing-remote": {
                        "type": "remote",
                        "url": "https://other.example.test/mcp"
                    }
                }
            }
        }"#;
        let content =
            managed_config_content(OpenCodeMcpPolicy::RemoteOnly, Some(&path), Some(existing));
        let servers = servers_in(&content);
        let document = document_in(&content);

        assert!(
            todo_enabled(&content),
            "todo flag must be injected: {content}"
        );
        assert_eq!(
            servers["local-tool"]["disabled"],
            serde_json::json!(true),
            "the user file's local server is still disabled: {content}"
        );
        assert!(
            servers["existing-remote"].get("disabled").is_none(),
            "a remote server from the existing document survives untouched: {content}"
        );
        assert_eq!(
            document["agents"]["title"]["model"],
            serde_json::json!("gateway/glm-5.3-flash"),
            "keys outside `mcp` must be preserved: {content}"
        );
        assert_eq!(
            document["permission"]["browser"],
            serde_json::json!("deny"),
            "provider-native browser tools must stay denied: {content}"
        );
    }

    #[test]
    fn native_browser_permission_is_denied_while_other_permissions_survive() {
        let existing = r#"{ "permission": { "custom": "allow", "browser": "allow" } }"#;
        let content = managed_config_content(OpenCodeMcpPolicy::Inherit, None, Some(existing));
        let document = document_in(&content);
        assert_eq!(document["permission"]["custom"], serde_json::json!("allow"));
        assert_eq!(
            document["permission"]["browser"],
            serde_json::json!("deny"),
            "provider-native browser access must be denied: {content}"
        );
    }

    #[test]
    fn existing_experimental_keys_are_preserved_while_todo_is_set() {
        let (_dir, path) = user_config(USER_CONFIG);
        let existing = r#"{ "experimental": { "hook": { "enabled": true } } }"#;
        let content =
            managed_config_content(OpenCodeMcpPolicy::Inherit, Some(&path), Some(existing));
        let document = document_in(&content);
        assert_eq!(
            document.pointer("/experimental/hook/enabled"),
            Some(&serde_json::json!(true)),
            "existing experimental keys must be preserved: {content}"
        );
        assert_eq!(
            document.pointer("/experimental/todo"),
            Some(&serde_json::json!(true)),
            "todo must be set alongside existing experimental keys: {content}"
        );
    }

    #[test]
    fn managed_config_never_injects_or_rewrites_provider_hook_configuration() {
        let (_dir, path) = user_config(USER_CONFIG);
        let content = managed_config_content(OpenCodeMcpPolicy::RemoteOnly, Some(&path), None);
        let document = document_in(&content);
        assert!(
            document.pointer("/experimental/hook").is_none(),
            "no provider hook configuration may be injected: {content}"
        );
        assert!(
            document.get("hook").is_none() && document.get("hooks").is_none(),
            "no provider hook configuration may be injected at any level: {content}"
        );
        let experimental = document
            .pointer("/experimental")
            .and_then(serde_json::Value::as_object)
            .expect("experimental object");
        assert_eq!(
            experimental.keys().collect::<Vec<_>>(),
            vec!["todo"],
            "the policy only adds the todo flag under experimental: {content}"
        );

        let existing = r#"{ "experimental": { "hook": { "enabled": false } } }"#;
        let preserved =
            managed_config_content(OpenCodeMcpPolicy::Inherit, Some(&path), Some(existing));
        let preserved_document = document_in(&preserved);
        assert_eq!(
            preserved_document.pointer("/experimental/hook"),
            Some(&serde_json::json!({ "enabled": false })),
            "an existing provider hook key stays exactly as configured: {preserved}"
        );
        assert_eq!(
            preserved_document.pointer("/experimental/todo"),
            Some(&serde_json::json!(true)),
            "todo is set beside an existing provider hook key: {preserved}"
        );
    }

    #[test]
    fn empty_or_invalid_existing_document_still_yields_todo() {
        for existing in [Some(""), Some("not json")] {
            let content = managed_config_content(OpenCodeMcpPolicy::RemoteOnly, None, existing);
            assert!(
                todo_enabled(&content),
                "todo flag must be injected: {content}"
            );
        }
    }

    #[test]
    fn a_remote_only_config_still_gets_todo() {
        let (_dir, path) = user_config(
            r#"{ "mcp": { "servers": { "remote": { "type": "remote", "url": "https://x.test/mcp" } } } }"#,
        );
        let content = managed_config_content(OpenCodeMcpPolicy::RemoteOnly, Some(&path), None);
        assert!(
            todo_enabled(&content),
            "todo flag must be injected: {content}"
        );
        assert!(
            servers_in(&content).is_empty(),
            "remote-only has nothing to change on a remote-only config: {content}"
        );
    }
}
