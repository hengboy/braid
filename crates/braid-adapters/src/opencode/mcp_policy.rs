//! MCP fan-out policy for the managed OpenCode server.
//!
//! OpenCode starts every configured local MCP server as its own child process, once per directory
//! a server opens. A host that only needs remote connectors therefore injects a generated
//! `OPENCODE_CONFIG_CONTENT` document that disables the local commands, instead of editing the
//! user's own config file: the file on disk always stays exactly as the user wrote it.

use std::collections::BTreeMap;
use std::path::Path;

use braid_core::config::OpenCodeMcpPolicy;
use serde_json::{Value, json};

use crate::acp::browser_mcp::{self, BrowserMcpAccess};

/// Environment variable carrying an inline OpenCode config document.
pub(crate) const CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// User-scoped config file inside OpenCode's home, relative to the home directory.
pub(crate) const USER_CONFIG_RELATIVE_PATH: &str = ".config/opencode/opencode.json";

/// Builds the inline config document that applies `policy` to `user_config`.
///
/// `existing` is the document the host already carries in `OPENCODE_CONFIG_CONTENT`, if any; its
/// servers take precedence over the file exactly like OpenCode's own document order, and its other
/// keys are preserved. Only the servers this policy disables are written back, each repeating the
/// `type` and `command`/`url` the provider schema requires while gaining `"disabled": true`.
///
/// `None` means "inject nothing": the policy is `Inherit`, the user file is absent or unreadable, or
/// no server has to be disabled.
pub(crate) fn config_content(
    policy: OpenCodeMcpPolicy,
    user_config: &Path,
    existing: Option<&str>,
) -> Option<String> {
    if policy == OpenCodeMcpPolicy::Inherit {
        return None;
    }
    let file: Value = serde_json::from_str(&std::fs::read_to_string(user_config).ok()?).ok()?;
    let mut document = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));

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
    if overrides.is_empty() {
        return None;
    }

    let mcp = document
        .as_object_mut()?
        .entry("mcp")
        .or_insert_with(|| json!({}))
        .as_object_mut()?;
    let servers = mcp
        .entry("servers")
        .or_insert_with(|| json!({}))
        .as_object_mut()?;
    for (name, server) in overrides {
        servers.insert(name, server);
    }
    Some(document.to_string())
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
    let base = config_content(policy, user_config, existing)
        .or_else(|| existing.map(str::to_owned))
        .unwrap_or_else(|| "{}".to_owned());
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

/// Serializes one server map back into a JSON object, used by tests.
#[cfg(test)]
fn servers_in(content: &str) -> serde_json::Map<String, Value> {
    serde_json::from_str::<Value>(content)
        .expect("generated config should be JSON")
        .pointer("/mcp/servers")
        .and_then(Value::as_object)
        .cloned()
        .expect("generated config should carry mcp.servers")
}

#[cfg(test)]
mod tests {
    use braid_core::config::OpenCodeMcpPolicy;

    use super::{config_content, servers_in};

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

    #[test]
    fn remote_only_disables_local_servers_and_keeps_remote_ones() {
        let (_dir, path) = user_config(USER_CONFIG);
        let content = config_content(OpenCodeMcpPolicy::RemoteOnly, &path, None)
            .expect("remote-only must inject a document");
        let servers = servers_in(&content);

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
        let content = config_content(OpenCodeMcpPolicy::Off, &path, None)
            .expect("off must inject a document");
        let servers = servers_in(&content);

        assert_eq!(servers["local-tool"]["disabled"], serde_json::json!(true));
        assert_eq!(servers["remote-tool"]["disabled"], serde_json::json!(true));
    }

    #[test]
    fn inherit_injects_nothing() {
        let (_dir, path) = user_config(USER_CONFIG);
        assert_eq!(
            config_content(OpenCodeMcpPolicy::Inherit, &path, None),
            None
        );
    }

    #[test]
    fn a_missing_user_config_injects_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("absent.json");
        assert_eq!(
            config_content(OpenCodeMcpPolicy::RemoteOnly, &path, None),
            None,
            "without a user config there is nothing to override"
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
        let content = config_content(OpenCodeMcpPolicy::RemoteOnly, &path, Some(existing))
            .expect("a merged document must be injected");
        let servers = servers_in(&content);
        let document: serde_json::Value = serde_json::from_str(&content).expect("json");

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
    }

    #[test]
    fn a_config_without_local_servers_injects_nothing() {
        let (_dir, path) = user_config(
            r#"{ "mcp": { "servers": { "remote": { "type": "remote", "url": "https://x.test/mcp" } } } }"#,
        );
        assert_eq!(
            config_content(OpenCodeMcpPolicy::RemoteOnly, &path, None),
            None,
            "remote-only has nothing to change on a remote-only config"
        );
    }
}
