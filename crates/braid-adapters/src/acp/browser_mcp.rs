//! Controlled Braid Browser MCP injection shared by every agent harness.
//!
//! The host mints a short-lived scoped browser token for each running agent session and injects
//! only that token plus the loopback host URL, actor and project id into the provider's MCP
//! configuration. Tokens never travel in command-line arguments: stdio configurations carry them
//! in the child environment (or in a `0600` config file whose server entry declares an `env`
//! map), and remote configurations carry them in an `Authorization: Bearer` header.
//! Because it is shared source of truth, every harness builder lives here once.

use braid_core::sync::RwLockRecovery;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use agent_client_protocol::v1::schema::{
    EnvVariable, HttpHeader, McpServer, McpServerHttp, McpServerStdio,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// Canonical MCP server name registered with every harness.
pub const MCP_SERVER_NAME: &str = "braid-browser";
/// Environment variable naming the loopback Braid host HTTP base URL.
pub const ENV_HOST_URL: &str = "BRAID_HOST_URL";
/// Environment variable carrying the short-lived scoped browser token.
pub const ENV_BROWSER_TOKEN: &str = "BRAID_BROWSER_TOKEN";
/// Environment variable naming the actor bound into the scoped token.
pub const ENV_BROWSER_ACTOR: &str = "BRAID_BROWSER_ACTOR";
/// Environment variable naming the project bound into the scoped token.
pub const ENV_PROJECT_ID: &str = "BRAID_PROJECT_ID";
/// Environment variable naming the restricted browser subagent run.
pub const ENV_BROWSER_SUBAGENT_ID: &str = "BRAID_BROWSER_SUBAGENT_ID";
/// Environment variable marking a restricted browser-only agent session (`"1"`).
pub const ENV_BROWSER_RESTRICTED: &str = "BRAID_BROWSER_RESTRICTED";
/// Environment variable carrying the comma-separated browser session ids boundary.
pub const ENV_BROWSER_SESSION_IDS: &str = "BRAID_BROWSER_SESSION_IDS";
/// Environment variable marking a leaf agent-team child session (`"1"`).
pub const ENV_AGENT_TEAM_LEAF: &str = "BRAID_AGENT_TEAM_LEAF";

/// Identity facts a host binds into one agent session's browser access token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserMcpBinding {
    pub provider: String,
    pub actor: String,
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    pub project_id: Option<String>,
    pub subagent_id: Option<String>,
    pub restricted_browser_only: bool,
    pub session_ids: Vec<String>,
    pub agent_team_leaf: bool,
    pub agent_team_run_id: Option<String>,
    pub agent_team_depth: u32,
    pub agent_team_can_delegate: bool,
    pub agent_team_max_child_depth: u32,
}

/// Scoped browser access resolved for one running agent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserMcpAccess {
    pub base_url: String,
    pub token: String,
    pub actor: String,
    pub project_id: Option<String>,
    pub thread_id: Option<String>,
    pub subagent_id: Option<String>,
    pub restricted_browser_only: bool,
    pub session_ids: Vec<String>,
    /// Epoch milliseconds after which the host stops accepting `token`, when known.
    pub expires_at_ms: Option<i64>,
}

/// Host service that mints scoped browser access for an agent session.
pub trait BrowserMcpProvider: Send + Sync {
    /// Mint or look up browser access for `binding`; `None` disables browser injection.
    fn issue_access<'a>(
        &'a self,
        binding: &'a BrowserMcpBinding,
    ) -> Pin<Box<dyn Future<Output = Option<BrowserMcpAccess>> + Send + 'a>>;
}

static PROVIDER: RwLock<Option<Arc<dyn BrowserMcpProvider>>> = RwLock::new(None);

/// Install the process-wide provider the running host uses to mint browser access tokens.
pub fn install_provider(provider: Arc<dyn BrowserMcpProvider>) {
    *PROVIDER.write_or_recover() = Some(provider);
}

/// Remove the installed provider, used when a host shuts down or in tests.
pub fn clear_provider() {
    *PROVIDER.write_or_recover() = None;
}

/// Resolve browser access for one turn through the installed provider or the ambient environment.
///
/// Restricted browser-only bindings never fall back to the host process environment: they must
/// be issued by the installed host provider with a valid single-session scope.
pub async fn resolve_access(binding: &BrowserMcpBinding) -> Option<BrowserMcpAccess> {
    let provider = PROVIDER.read_or_recover().clone();
    if binding.restricted_browser_only {
        let provider = provider?;
        return provider.issue_access(binding).await;
    }
    if let Some(provider) = provider
        && let Some(access) = provider.issue_access(binding).await
    {
        return Some(access);
    }
    env_access(binding)
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|value| value == "1")
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn parse_session_ids(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

fn env_access(binding: &BrowserMcpBinding) -> Option<BrowserMcpAccess> {
    let base_url = std::env::var(ENV_HOST_URL).ok()?;
    let token = std::env::var(ENV_BROWSER_TOKEN).ok()?;
    if base_url.trim().is_empty() || token.trim().is_empty() {
        return None;
    }
    let actor = std::env::var(ENV_BROWSER_ACTOR)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| binding.actor.clone());
    let project_id = std::env::var(ENV_PROJECT_ID)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| binding.project_id.clone());
    let restricted_browser_only =
        env_flag(ENV_BROWSER_RESTRICTED) || binding.restricted_browser_only;
    let subagent_id = env_nonempty(ENV_BROWSER_SUBAGENT_ID).or_else(|| binding.subagent_id.clone());
    let session_ids = std::env::var(ENV_BROWSER_SESSION_IDS)
        .ok()
        .map(|value| parse_session_ids(&value))
        .filter(|ids| !ids.is_empty())
        .unwrap_or_else(|| binding.session_ids.clone());
    Some(BrowserMcpAccess {
        base_url: base_url.trim_end_matches('/').to_owned(),
        token,
        actor,
        project_id,
        thread_id: binding.thread_id.clone(),
        subagent_id,
        restricted_browser_only,
        session_ids,
        expires_at_ms: None,
    })
}

/// Applies browser restriction variables from a turn environment overlay onto `binding`.
///
/// The host marks a restricted browser-only subagent by setting `BRAID_BROWSER_RESTRICTED=1`
/// together with the subagent id and allowed browser session ids in the turn environment. An
/// explicit `BRAID_BROWSER_ACTOR` wins over the synthetic `subagent:<id>` actor.
pub fn apply_env_restrictions(binding: &mut BrowserMcpBinding, env: &[(String, String)]) {
    let lookup = |name: &str| {
        env.iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    if lookup(ENV_BROWSER_RESTRICTED).is_some_and(|value| value == "1") {
        binding.restricted_browser_only = true;
    }
    if lookup(ENV_AGENT_TEAM_LEAF).is_some_and(|value| value == "1") {
        binding.agent_team_leaf = true;
    }
    if binding.agent_team_leaf {
        binding.agent_team_can_delegate = false;
    }
    if let Some(id) = lookup(ENV_BROWSER_SUBAGENT_ID)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        binding.subagent_id = Some(id);
    }
    if let Some(ids) = lookup(ENV_BROWSER_SESSION_IDS) {
        let parsed = parse_session_ids(&ids);
        if !parsed.is_empty() {
            binding.session_ids = parsed;
        }
    }
    if let Some(actor) = lookup(ENV_BROWSER_ACTOR)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        binding.actor = actor;
    } else if binding.restricted_browser_only
        && let Some(id) = binding.subagent_id.as_deref()
    {
        binding.actor = format!("subagent:{id}");
    }
}

/// Resolve the executable that serves the `braid mcp` stdio proxy.
pub fn resolve_braid_command() -> String {
    if let Ok(value) = std::env::var("BRAID_BIN")
        && !value.trim().is_empty()
    {
        return value;
    }
    if let Ok(executable) = std::env::current_exe()
        && executable
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "braid")
    {
        return executable.to_string_lossy().into_owned();
    }
    "braid".to_owned()
}

/// Environment variables passed to the `braid mcp` stdio proxy (token never in argv).
pub fn stdio_env(access: &BrowserMcpAccess) -> Vec<(String, String)> {
    let mut entries = vec![
        (ENV_HOST_URL.to_owned(), access.base_url.clone()),
        (ENV_BROWSER_TOKEN.to_owned(), access.token.clone()),
        (ENV_BROWSER_ACTOR.to_owned(), access.actor.clone()),
        (
            ENV_PROJECT_ID.to_owned(),
            access.project_id.clone().unwrap_or_default(),
        ),
    ];
    if let Some(id) = access
        .subagent_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        entries.push((ENV_BROWSER_SUBAGENT_ID.to_owned(), id.to_owned()));
    }
    if access.restricted_browser_only {
        entries.push((ENV_BROWSER_RESTRICTED.to_owned(), "1".to_owned()));
    }
    if !access.session_ids.is_empty() {
        entries.push((
            ENV_BROWSER_SESSION_IDS.to_owned(),
            access.session_ids.join(","),
        ));
    }
    entries
}

fn env_object(access: &BrowserMcpAccess) -> Map<String, Value> {
    stdio_env(access)
        .into_iter()
        .map(|(key, value)| (key, Value::String(value)))
        .collect()
}

/// Build the Claude Code `--mcp-config` JSON document for the `braid-browser` stdio server.
pub fn claude_mcp_config_json(command: &str, access: &BrowserMcpAccess) -> String {
    let document = json!({
        "mcpServers": {
            MCP_SERVER_NAME: {
                "type": "stdio",
                "command": command,
                "args": ["mcp"],
                "env": Value::Object(env_object(access)),
            }
        }
    });
    document.to_string()
}

/// Build the Claude Code arguments that restrict a browser-only subagent to `braid-browser`.
///
/// `--strict-mcp-config` ignores any user or project MCP configuration, so the private
/// `--mcp-config` file carrying only `braid-browser` is the sole MCP source.
pub fn claude_subagent_args() -> Vec<String> {
    vec![
        "--allowedTools".to_owned(),
        format!("mcp__{MCP_SERVER_NAME}__*"),
        "--disallowedTools".to_owned(),
        "Bash,Edit,Write,Read,Glob,Grep,NotebookEdit,WebFetch,WebSearch".to_owned(),
        "--strict-mcp-config".to_owned(),
    ]
}

/// Build the Claude Code arguments that disable the CLI's own native web tools.
///
/// Normal sessions receive these so all web access goes through the injected `braid-browser`
/// MCP tools; restricted browser-only subagents already carry their own disallowed list.
pub fn claude_native_web_tools_disabled_args() -> Vec<String> {
    vec![
        "--disallowedTools".to_owned(),
        "WebFetch,WebSearch".to_owned(),
    ]
}

/// Write a Claude Code MCP config document into a private `0600` temporary file.
pub fn write_private_config_file(contents: &str) -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("braid-mcp-{}.json", Uuid::now_v7()));
    write_private_file(&path, contents)?;
    Ok(path)
}

/// Write `contents` to `path` with owner-only permissions.
pub fn write_private_file(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// Build the Codex `--config` argument pairs injecting `mcp_servers.braid-browser`.
///
/// The token stays in the child environment (referenced by `env_vars`), so no secret can be
/// observed in the process argument list.
pub fn codex_config_args(command: &str, access: &BrowserMcpAccess) -> Vec<String> {
    let mut forwarded = vec![
        ENV_HOST_URL,
        ENV_BROWSER_TOKEN,
        ENV_BROWSER_ACTOR,
        ENV_PROJECT_ID,
    ];
    if access.restricted_browser_only {
        forwarded.push(ENV_BROWSER_RESTRICTED);
    }
    if access
        .subagent_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty())
    {
        forwarded.push(ENV_BROWSER_SUBAGENT_ID);
    }
    if !access.session_ids.is_empty() {
        forwarded.push(ENV_BROWSER_SESSION_IDS);
    }
    let env_vars = forwarded
        .iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(",");
    vec![
        "--config".to_owned(),
        format!(
            "mcp_servers.{MCP_SERVER_NAME}.command={}",
            toml_string(command)
        ),
        "--config".to_owned(),
        format!("mcp_servers.{MCP_SERVER_NAME}.args=[\"mcp\"]"),
        "--config".to_owned(),
        format!("mcp_servers.{MCP_SERVER_NAME}.env_vars=[{env_vars}]"),
    ]
}

/// Build the Codex arguments for a restricted browser-only subagent.
///
/// The browser server entry is unchanged, while every non-browser tool and tool feature is
/// disabled so the child can only call `braid-browser` MCP tools.
pub fn codex_subagent_config_args(command: &str, access: &BrowserMcpAccess) -> Vec<String> {
    let mut args = codex_config_args(command, access);
    for setting in [
        "tools.shell=false",
        "tools.exec=false",
        "tools.apply_patch=false",
        "tools.edit=false",
        "tools.write=false",
        "tools.read=false",
        "tools.glob=false",
        "tools.grep=false",
        "tools.web_search=false",
        "features.shell_tool=false",
        "features.unified_exec=false",
        "features.apply_patch_freeform=false",
        "features.web_search_request=false",
    ] {
        args.push("--config".to_owned());
        args.push(setting.to_owned());
    }
    args
}

/// Build the Codex `--config` arguments that disable the CLI's own native web search tools.
///
/// Normal sessions receive these so all web access goes through the injected `braid-browser`
/// MCP tools; restricted browser-only subagents already carry their own disabled tool list.
pub fn codex_native_web_tools_disabled_args() -> Vec<String> {
    let mut args = Vec::new();
    for setting in [
        "tools.web_search=false",
        "features.web_search_request=false",
    ] {
        args.push("--config".to_owned());
        args.push(setting.to_owned());
    }
    args
}

fn toml_string(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Server entry merged into OpenCode's `OPENCODE_CONFIG_CONTENT` document.
pub fn opencode_server_entry(access: &BrowserMcpAccess) -> Value {
    json!({
        "type": "remote",
        "url": format!("{}/mcp", access.base_url.trim_end_matches('/')),
        "headers": {
            "Authorization": format!("Bearer {}", access.token),
        },
        "enabled": true,
    })
}

/// Merge the loopback Streamable HTTP `braid-browser` server into an OpenCode config document.
pub fn merge_opencode_config(existing: Option<&str>, access: &BrowserMcpAccess) -> String {
    let mut document = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Some(object) = document.as_object_mut() {
        let mcp = object.entry("mcp").or_insert_with(|| json!({}));
        if let Some(mcp) = mcp.as_object_mut() {
            let servers = mcp.entry("servers").or_insert_with(|| json!({}));
            if let Some(servers) = servers.as_object_mut() {
                servers.insert(MCP_SERVER_NAME.to_owned(), opencode_server_entry(access));
            }
        }
        let permission = object.entry("permission").or_insert_with(|| json!({}));
        if !permission.is_object() {
            *permission = json!({});
        }
        if let Some(permission) = permission.as_object_mut() {
            permission.insert("webfetch".to_owned(), json!("deny"));
            permission.insert("websearch".to_owned(), json!("deny"));
            permission.insert("browser".to_owned(), json!("deny"));
        }
    }
    document.to_string()
}

/// Build the restricted OpenCode config document for a browser-only subagent.
///
/// `mcp.servers` is forced to contain only `braid-browser`, dropping any other server entry so a
/// user-configured connector cannot widen the subagent's reach. The `browser` agent denies every
/// built-in tool and allows only `braid-browser` MCP tools. Unrelated top-level keys are preserved.
pub fn merge_opencode_subagent_config(existing: Option<&str>, access: &BrowserMcpAccess) -> String {
    let mut document = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let permission = json!({
        "bash": "deny",
        "edit": "deny",
        "write": "deny",
        "read": "deny",
        "glob": "deny",
        "grep": "deny",
        "webfetch": "deny",
        "websearch": "deny",
        "browser": "deny",
        "task": "deny",
        "braid-browser_*": "allow",
    });
    let tools = json!({
        "bash": false,
        "edit": false,
        "write": false,
        "read": false,
        "glob": false,
        "grep": false,
        "webfetch": false,
        "websearch": false,
        "browser": false,
        "task": false,
        "braid-browser_*": true,
    });
    let Some(object) = document.as_object_mut() else {
        return document.to_string();
    };
    let mcp = object.entry("mcp").or_insert_with(|| json!({}));
    if !mcp.is_object() {
        *mcp = json!({});
    }
    if let Some(mcp) = mcp.as_object_mut() {
        let mut servers = Map::new();
        servers.insert(MCP_SERVER_NAME.to_owned(), opencode_server_entry(access));
        mcp.insert("servers".to_owned(), Value::Object(servers));
    }
    let agent = object.entry("agent").or_insert_with(|| json!({}));
    if !agent.is_object() {
        *agent = json!({});
    }
    if let Some(agent) = agent.as_object_mut() {
        let browser = agent.entry("browser").or_insert_with(|| json!({}));
        if !browser.is_object() {
            *browser = json!({});
        }
        if let Some(browser) = browser.as_object_mut() {
            browser.insert("permission".to_owned(), permission.clone());
            browser.insert("tools".to_owned(), tools);
        }
    }
    let top_permission = object.entry("permission").or_insert_with(|| json!({}));
    if !top_permission.is_object() {
        *top_permission = json!({});
    }
    if let Some(top_permission) = top_permission.as_object_mut()
        && let Some(entries) = permission.as_object()
    {
        for (key, value) in entries {
            top_permission.insert(key.clone(), value.clone());
        }
    }
    document.to_string()
}

/// Build the Claude SDK Bridge `mcpServers` map for one turn's resolved browser access.
///
/// The sidecar mirrors this shape in `session-manager.ts`: it points the SDK at the host loopback
/// Streamable HTTP `/mcp` endpoint with the scoped Bearer header, keeping zero browser tools in
/// the TypeScript process.
pub fn sdk_bridge_mcp_servers(access: &BrowserMcpAccess) -> Value {
    json!({
        MCP_SERVER_NAME: {
            "type": "http",
            "url": format!("{}/mcp", access.base_url.trim_end_matches('/')),
            "headers": {
                "Authorization": format!("Bearer {}", access.token),
            },
        }
    })
}

/// Build the SDK Bridge `mcpServers` map for a restricted browser-only subagent.
///
/// Only `braid-browser` is ever registered; the sidecar enforces the matching tool allowlist
/// from the restricted environment flags carried in the turn envelope.
pub fn sdk_bridge_subagent_mcp_servers(access: &BrowserMcpAccess) -> Value {
    sdk_bridge_mcp_servers(access)
}

/// Build the ACP `mcpServers` list; stdio is the default and HTTP is used only when advertised.
pub fn acp_mcp_servers(
    command: &str,
    access: &BrowserMcpAccess,
    supports_http: bool,
) -> Vec<McpServer> {
    if supports_http {
        let url = format!("{}/mcp", access.base_url.trim_end_matches('/'));
        return vec![McpServer::Http(
            McpServerHttp::new(MCP_SERVER_NAME, url).headers(vec![HttpHeader::new(
                "Authorization",
                format!("Bearer {}", access.token),
            )]),
        )];
    }
    let env = stdio_env(access)
        .into_iter()
        .map(|(name, value)| EnvVariable::new(name, value))
        .collect();
    vec![McpServer::Stdio(
        McpServerStdio::new(MCP_SERVER_NAME, PathBuf::from(command))
            .args(vec!["mcp".to_owned()])
            .env(env),
    )]
}

/// Build the ACP `mcpServers` list for a restricted browser-only subagent.
///
/// The stdio transport carries the restriction flags in the child environment through
/// [`stdio_env`]; only the single `braid-browser` server is ever returned.
pub fn acp_subagent_mcp_servers(
    command: &str,
    access: &BrowserMcpAccess,
    supports_http: bool,
) -> Vec<McpServer> {
    acp_mcp_servers(command, access, supports_http)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access() -> BrowserMcpAccess {
        BrowserMcpAccess {
            base_url: "http://127.0.0.1:7420".to_owned(),
            token: "scoped-token".to_owned(),
            actor: "agent".to_owned(),
            project_id: Some("project-1".to_owned()),
            thread_id: Some("thread-1".to_owned()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            expires_at_ms: None,
        }
    }

    fn restricted_access() -> BrowserMcpAccess {
        BrowserMcpAccess {
            subagent_id: Some("run-1".to_owned()),
            restricted_browser_only: true,
            session_ids: vec!["session-1".to_owned()],
            ..access()
        }
    }

    fn env_map(entries: &[(String, String)]) -> Map<String, Value> {
        entries
            .iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect()
    }

    fn assert_token_absent(args: &[String]) {
        for arg in args {
            assert!(
                !arg.contains("scoped-token"),
                "scoped token leaked into argument vector: {args:?}"
            );
        }
    }

    #[test]
    fn apply_env_restrictions_reads_restricted_overlay_into_binding() {
        let mut binding = BrowserMcpBinding {
            provider: "claude".to_owned(),
            actor: "claude".to_owned(),
            thread_id: Some("thread-1".to_owned()),
            turn_id: Some("turn-1".to_owned()),
            project_id: None,
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: false,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        };
        apply_env_restrictions(
            &mut binding,
            &[
                (ENV_BROWSER_RESTRICTED.to_owned(), "1".to_owned()),
                (ENV_BROWSER_SUBAGENT_ID.to_owned(), "run-1".to_owned()),
                (
                    ENV_BROWSER_SESSION_IDS.to_owned(),
                    "session-1, session-2".to_owned(),
                ),
                (ENV_AGENT_TEAM_LEAF.to_owned(), "1".to_owned()),
            ],
        );
        assert!(binding.agent_team_leaf);
        assert!(!binding.agent_team_can_delegate);
        assert!(binding.restricted_browser_only);
        assert_eq!(binding.subagent_id.as_deref(), Some("run-1"));
        assert_eq!(binding.session_ids, vec!["session-1", "session-2"]);
        assert_eq!(binding.actor, "subagent:run-1");

        let mut explicit = binding.clone();
        apply_env_restrictions(
            &mut explicit,
            &[
                (ENV_BROWSER_RESTRICTED.to_owned(), "1".to_owned()),
                (ENV_BROWSER_SUBAGENT_ID.to_owned(), "run-2".to_owned()),
                (ENV_BROWSER_ACTOR.to_owned(), "claude".to_owned()),
            ],
        );
        assert_eq!(explicit.actor, "claude");
    }

    #[test]
    fn apply_env_restrictions_only_tightens_agent_team_delegation() {
        let mut binding = BrowserMcpBinding {
            provider: "codex".to_owned(),
            actor: "codex".to_owned(),
            agent_team_run_id: Some("run-parent".to_owned()),
            agent_team_depth: 0,
            agent_team_can_delegate: true,
            agent_team_max_child_depth: 1,
            ..Default::default()
        };
        apply_env_restrictions(
            &mut binding,
            &[
                (ENV_AGENT_TEAM_LEAF.to_owned(), "1".to_owned()),
                ("BRAID_AGENT_TEAM_CAN_DELEGATE".to_owned(), "1".to_owned()),
                ("BRAID_AGENT_TEAM_DEPTH".to_owned(), "0".to_owned()),
                (
                    "BRAID_AGENT_TEAM_MAX_CHILD_DEPTH".to_owned(),
                    "9".to_owned(),
                ),
            ],
        );
        assert!(binding.agent_team_leaf);
        assert!(!binding.agent_team_can_delegate);
        assert_eq!(binding.agent_team_depth, 0);
        assert_eq!(binding.agent_team_max_child_depth, 1);
        assert_eq!(binding.agent_team_run_id.as_deref(), Some("run-parent"));

        let mut leaf = BrowserMcpBinding {
            agent_team_can_delegate: false,
            agent_team_depth: 2,
            agent_team_max_child_depth: 3,
            ..Default::default()
        };
        apply_env_restrictions(
            &mut leaf,
            &[
                (
                    "BRAID_AGENT_TEAM_CAN_DELEGATE".to_owned(),
                    "true".to_owned(),
                ),
                ("BRAID_AGENT_TEAM_DEPTH".to_owned(), "0".to_owned()),
                (
                    "BRAID_AGENT_TEAM_MAX_CHILD_DEPTH".to_owned(),
                    "9".to_owned(),
                ),
            ],
        );
        assert!(!leaf.agent_team_can_delegate);
        assert_eq!(leaf.agent_team_depth, 2);
        assert_eq!(leaf.agent_team_max_child_depth, 3);
        assert!(!leaf.agent_team_leaf);

        // A binding that is already a leaf clears delegation even without the env marker.
        let mut existing_leaf = BrowserMcpBinding {
            agent_team_leaf: true,
            agent_team_can_delegate: true,
            agent_team_depth: 1,
            agent_team_max_child_depth: 2,
            ..Default::default()
        };
        apply_env_restrictions(&mut existing_leaf, &[]);
        assert!(existing_leaf.agent_team_leaf);
        assert!(!existing_leaf.agent_team_can_delegate);
        assert_eq!(existing_leaf.agent_team_depth, 1);
        assert_eq!(existing_leaf.agent_team_max_child_depth, 2);
    }

    #[test]
    fn stdio_env_carries_restricted_flags() {
        let env = env_map(&stdio_env(&restricted_access()));
        assert_eq!(env[ENV_BROWSER_TOKEN], json!("scoped-token"));
        assert_eq!(env[ENV_BROWSER_RESTRICTED], json!("1"));
        assert_eq!(env[ENV_BROWSER_SUBAGENT_ID], json!("run-1"));
        assert_eq!(env[ENV_BROWSER_SESSION_IDS], json!("session-1"));

        let plain = env_map(&stdio_env(&access()));
        assert!(!plain.contains_key(ENV_BROWSER_RESTRICTED));
        assert!(!plain.contains_key(ENV_BROWSER_SUBAGENT_ID));
        assert!(!plain.contains_key(ENV_BROWSER_SESSION_IDS));
    }

    #[test]
    fn every_harness_builder_keeps_the_token_out_of_argument_vectors() {
        let access = access();
        let claude: Value =
            serde_json::from_str(&claude_mcp_config_json("braid", &access)).expect("json");
        assert_eq!(
            claude["mcpServers"][MCP_SERVER_NAME]["env"][ENV_BROWSER_TOKEN],
            json!("scoped-token")
        );
        assert!(!claude_mcp_config_json("braid", &access).contains("\"args\":[\"scoped-token\"]"));

        let codex = codex_config_args("braid", &access);
        assert_token_absent(&codex);
        assert!(
            codex
                .join(" ")
                .contains("mcp_servers.braid-browser.command=\"braid\"")
        );

        let opencode: Value =
            serde_json::from_str(&merge_opencode_config(None, &access)).expect("json");
        assert_eq!(
            opencode["mcp"]["servers"][MCP_SERVER_NAME]["type"],
            json!("remote")
        );
        assert_eq!(
            opencode["mcp"]["servers"][MCP_SERVER_NAME]["url"],
            json!("http://127.0.0.1:7420/mcp")
        );

        let acp = acp_mcp_servers("braid", &access, false);
        let acp_json = serde_json::to_value(&acp[0]).expect("acp json");
        assert_eq!(acp_json["command"], json!("braid"));
        let acp_http = acp_mcp_servers("braid", &access, true);
        assert_eq!(
            serde_json::to_value(&acp_http[0]).expect("acp http")["url"],
            json!("http://127.0.0.1:7420/mcp")
        );

        let bridge = sdk_bridge_mcp_servers(&access);
        assert_eq!(bridge[MCP_SERVER_NAME]["type"], json!("http"));
        assert_eq!(
            bridge[MCP_SERVER_NAME]["headers"]["Authorization"],
            json!("Bearer scoped-token")
        );
    }

    #[test]
    fn native_web_tools_disabled_args_hide_provider_web_tools() {
        let claude = claude_native_web_tools_disabled_args();
        assert_eq!(claude, vec!["--disallowedTools", "WebFetch,WebSearch"]);
        assert_token_absent(&claude);

        let codex = codex_native_web_tools_disabled_args();
        assert_token_absent(&codex);
        assert_eq!(
            codex,
            vec![
                "--config",
                "tools.web_search=false",
                "--config",
                "features.web_search_request=false",
            ]
        );
    }

    #[test]
    fn opencode_normal_merge_denies_web_tools_and_preserves_permission() {
        let existing = r#"{
            "model": "gateway/deepseek-v4.1-flash",
            "permission": { "custom": "allow", "webfetch": "allow" }
        }"#;
        let content = merge_opencode_config(Some(existing), &access());
        let document: Value = serde_json::from_str(&content).expect("json");
        assert_eq!(document["model"], json!("gateway/deepseek-v4.1-flash"));
        assert_eq!(document["permission"]["custom"], json!("allow"));
        assert_eq!(document["permission"]["webfetch"], json!("deny"));
        assert_eq!(document["permission"]["websearch"], json!("deny"));
        assert_eq!(document["permission"]["browser"], json!("deny"));
        assert_eq!(
            document["mcp"]["servers"][MCP_SERVER_NAME]["type"],
            json!("remote")
        );

        let fresh: Value =
            serde_json::from_str(&merge_opencode_config(None, &access())).expect("json");
        assert_eq!(fresh["permission"]["webfetch"], json!("deny"));
        assert_eq!(fresh["permission"]["websearch"], json!("deny"));
        assert_eq!(fresh["permission"]["browser"], json!("deny"));
    }

    #[test]
    fn claude_subagent_builder_restricts_tools_and_keeps_only_browser_server() {
        let args = claude_subagent_args();
        assert_token_absent(&args);
        assert_eq!(args[0], "--allowedTools");
        assert_eq!(args[1], "mcp__braid-browser__*");
        assert_eq!(args[2], "--disallowedTools");
        let disallowed: Vec<&str> = args[3].split(',').collect();
        for tool in [
            "Bash",
            "Edit",
            "Write",
            "Read",
            "Glob",
            "Grep",
            "NotebookEdit",
            "WebFetch",
            "WebSearch",
        ] {
            assert!(disallowed.contains(&tool), "missing disallowed tool {tool}");
        }
        assert_eq!(args[4], "--strict-mcp-config");

        let restricted = restricted_access();
        let config: Value =
            serde_json::from_str(&claude_mcp_config_json("braid", &restricted)).expect("json");
        let servers = config["mcpServers"].as_object().expect("servers");
        assert_eq!(servers.len(), 1);
        assert!(servers.contains_key(MCP_SERVER_NAME));
        let server = &config["mcpServers"][MCP_SERVER_NAME];
        assert_eq!(server["args"], json!(["mcp"]));
        assert_eq!(server["env"][ENV_BROWSER_RESTRICTED], json!("1"));
        assert_eq!(server["env"][ENV_BROWSER_SUBAGENT_ID], json!("run-1"));
        assert_eq!(server["env"][ENV_BROWSER_SESSION_IDS], json!("session-1"));
        assert!(
            !server["args"].to_string().contains(&restricted.token),
            "token must stay in env only"
        );
    }

    #[test]
    fn codex_subagent_builder_disables_non_browser_tools() {
        let restricted = restricted_access();
        let args = codex_subagent_config_args("braid", &restricted);
        assert_token_absent(&args);
        let joined = args.join(" ");
        assert!(joined.contains("mcp_servers.braid-browser.command=\"braid\""));
        assert!(joined.contains("mcp_servers.braid-browser.args=[\"mcp\"]"));
        for server_key in [
            "mcp_servers.braid-browser.command",
            "mcp_servers.braid-browser.args",
            "mcp_servers.braid-browser.env_vars",
        ] {
            assert!(joined.contains(server_key), "missing {server_key}");
        }
        assert_eq!(
            joined.matches("mcp_servers.").count(),
            3,
            "only braid-browser may appear in generated args: {joined}"
        );
        for setting in [
            "tools.shell=false",
            "tools.exec=false",
            "tools.apply_patch=false",
            "tools.edit=false",
            "tools.write=false",
            "tools.read=false",
            "tools.glob=false",
            "tools.grep=false",
            "tools.web_search=false",
            "features.shell_tool=false",
            "features.unified_exec=false",
            "features.apply_patch_freeform=false",
            "features.web_search_request=false",
        ] {
            assert!(joined.contains(setting), "missing {setting}: {joined}");
        }
    }

    #[test]
    fn opencode_subagent_builder_drops_other_servers_and_denies_tools() {
        let restricted = restricted_access();
        let existing = r#"{
            "model": "gateway/deepseek-v4.1-flash",
            "mcp": {
                "servers": {
                    "local-tool": { "type": "local", "command": ["npx"] },
                    "remote-tool": { "type": "remote", "url": "https://mcp.example.test/mcp" }
                }
            },
            "permission": { "custom": "allow" }
        }"#;
        let content = merge_opencode_subagent_config(Some(existing), &restricted);
        let document: Value = serde_json::from_str(&content).expect("json");
        assert_eq!(document["model"], json!("gateway/deepseek-v4.1-flash"));
        assert_eq!(document["permission"]["custom"], json!("allow"));

        let servers = document["mcp"]["servers"].as_object().expect("servers");
        assert_eq!(servers.len(), 1);
        assert!(servers.contains_key(MCP_SERVER_NAME));
        assert_eq!(
            document["mcp"]["servers"][MCP_SERVER_NAME]["url"],
            json!("http://127.0.0.1:7420/mcp")
        );
        assert_eq!(
            document["mcp"]["servers"][MCP_SERVER_NAME]["headers"]["Authorization"],
            json!("Bearer scoped-token")
        );
        assert!(!content.contains("local-tool"));
        assert!(!content.contains("remote-tool"));

        let permission = document["agent"]["browser"]["permission"]
            .as_object()
            .expect("browser permission");
        for tool in [
            "bash",
            "edit",
            "write",
            "read",
            "glob",
            "grep",
            "webfetch",
            "websearch",
            "browser",
            "task",
        ] {
            assert_eq!(permission.get(tool), Some(&json!("deny")), "{tool}");
            assert_eq!(document["permission"][tool], json!("deny"), "{tool}");
            assert_eq!(
                document["agent"]["browser"]["tools"][tool],
                json!(false),
                "{tool}"
            );
        }
        assert_eq!(permission.get("braid-browser_*"), Some(&json!("allow")));
        assert_eq!(document["permission"]["braid-browser_*"], json!("allow"));
        assert_eq!(
            document["agent"]["browser"]["tools"]["braid-browser_*"],
            json!(true)
        );
        assert!(
            !document["mcp"]["servers"][MCP_SERVER_NAME]["url"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
        );
        assert!(
            !document["mcp"]["servers"][MCP_SERVER_NAME]["url"]
                .as_str()
                .unwrap_or_default()
                .contains(&restricted.token),
            "token must stay in headers only"
        );
    }

    #[test]
    fn acp_subagent_builder_passes_flags_in_stdio_env_and_token_not_in_args() {
        let restricted = restricted_access();
        let stdio = acp_subagent_mcp_servers("braid", &restricted, false);
        assert_eq!(stdio.len(), 1);
        let value = serde_json::to_value(&stdio[0]).expect("stdio json");
        assert_eq!(value["name"], json!(MCP_SERVER_NAME));
        assert_eq!(value["args"], json!(["mcp"]));
        for arg in value["args"].as_array().expect("args") {
            assert!(!arg.as_str().unwrap_or_default().contains("scoped-token"));
        }
        let env: Map<String, Value> = value["env"]
            .as_array()
            .expect("env array")
            .iter()
            .map(|entry| {
                (
                    entry["name"].as_str().expect("env name").to_owned(),
                    entry["value"].clone(),
                )
            })
            .collect();
        assert_eq!(env[ENV_BROWSER_RESTRICTED], json!("1"));
        assert_eq!(env[ENV_BROWSER_SUBAGENT_ID], json!("run-1"));
        assert_eq!(env[ENV_BROWSER_SESSION_IDS], json!("session-1"));
        assert_eq!(env[ENV_BROWSER_TOKEN], json!("scoped-token"));

        let http = acp_subagent_mcp_servers("braid", &restricted, true);
        assert_eq!(http.len(), 1);
        let http_value = serde_json::to_value(&http[0]).expect("http json");
        assert_eq!(http_value["name"], json!(MCP_SERVER_NAME));
        assert_eq!(http_value["url"], json!("http://127.0.0.1:7420/mcp"));
    }

    #[test]
    fn sdk_bridge_subagent_builder_only_registers_braid_browser() {
        let restricted = restricted_access();
        let bridge = sdk_bridge_subagent_mcp_servers(&restricted);
        let servers = bridge.as_object().expect("servers");
        assert_eq!(servers.len(), 1);
        assert!(servers.contains_key(MCP_SERVER_NAME));
        assert_eq!(bridge[MCP_SERVER_NAME]["type"], json!("http"));
        assert_eq!(
            bridge[MCP_SERVER_NAME]["url"],
            json!("http://127.0.0.1:7420/mcp")
        );
        assert_eq!(
            bridge[MCP_SERVER_NAME]["headers"]["Authorization"],
            json!("Bearer scoped-token")
        );
        assert!(bridge[MCP_SERVER_NAME].get("args").is_none());
    }
}
