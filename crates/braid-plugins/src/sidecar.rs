//! Language-agnostic NDJSON JSON-RPC sidecar subprocess manager.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use braid_protocol::plugin::{
    PluginCommandInvokeRequest, PluginCommandInvokeResponse, PluginPanelActionResponse,
    PluginUiDialog, PluginUiNavigation, PluginUiToast, PluginUiTreeNode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::time::timeout;

use crate::error::{PluginError, PluginResult};

/// Default request timeout for sidecar RPC methods other than deactivate.
pub const DEFAULT_SIDECAR_TIMEOUT: Duration = Duration::from_secs(10);
/// Grace window granted to a sidecar during `deactivate` before group termination.
pub const DEACTIVATE_GRACE: Duration = Duration::from_secs(2);

/// Live process health of one sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarHealth {
    Running,
    Exited(Option<i32>),
    Error(String),
}

impl SidecarHealth {
    /// Whether the process is still running.
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Standard output payload for a sidecar panel render.
#[derive(Debug, Clone, Deserialize)]
struct RenderResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    nodes: Vec<PluginUiTreeNode>,
}

/// Standard output payload for `command.invoke`.
#[derive(Debug, Clone, Deserialize)]
struct CommandResult {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    dialog: Option<PluginUiDialog>,
    #[serde(default)]
    close_dialog: bool,
    #[serde(default)]
    toast: Option<PluginUiToast>,
    #[serde(default)]
    navigation: Option<PluginUiNavigation>,
}

/// One running sidecar child process with JSON-RPC stdio transport.
pub struct SidecarClient {
    plugin_key: String,
    root: PathBuf,
    data_dir: PathBuf,
    child: Child,
    stdin: ChildStdin,
    stdout: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    next_id: u64,
}

impl SidecarClient {
    /// Spawn a sidecar from a validated plugin package.
    ///
    /// `.mjs` and `.js` entries run under `node`, `.sh` under `sh`, and every other entry is
    /// executed directly. The child receives only the allowlisted environment variables
    /// `BRAID_PLUGIN_KEY`, `BRAID_PLUGIN_DATA_DIR`, `BRAID_PLUGIN_ROOT` and `PATH`.
    pub async fn spawn(
        plugin_key: &str,
        root: &Path,
        main: &str,
        data_dir: &Path,
    ) -> PluginResult<Self> {
        let main_path = root.join(main);
        let metadata = std::fs::symlink_metadata(&main_path).map_err(|error| {
            PluginError::Sidecar(format!(
                "cannot inspect main {}: {error}",
                main_path.display()
            ))
        })?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(PluginError::Sidecar(format!(
                "sidecar main must be a regular file: {}",
                main_path.display()
            )));
        }
        let path_env = std::env::var("PATH").unwrap_or_default();
        let mut command = if main.ends_with(".mjs") || main.ends_with(".js") {
            let node = resolve_program("node", &path_env).unwrap_or_else(|| PathBuf::from("node"));
            let mut command = Command::new(node);
            command.arg(&main_path);
            command
        } else if main.ends_with(".sh") {
            let shell = resolve_program("sh", &path_env).unwrap_or_else(|| PathBuf::from("sh"));
            let mut command = Command::new(shell);
            command.arg(&main_path);
            command
        } else {
            Command::new(&main_path)
        };
        command
            .current_dir(root)
            .env_clear()
            .env("BRAID_PLUGIN_KEY", plugin_key)
            .env("BRAID_PLUGIN_DATA_DIR", data_dir)
            .env("BRAID_PLUGIN_ROOT", root)
            .env("PATH", &path_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|error| {
            PluginError::Sidecar(format!(
                "cannot spawn sidecar for {plugin_key} ({}): {error}",
                main_path.display()
            ))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PluginError::Sidecar("sidecar stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PluginError::Sidecar("sidecar stdout unavailable".into()))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(target: "braid_plugins::sidecar", "{line}");
                }
            });
        }
        Ok(Self {
            plugin_key: plugin_key.to_owned(),
            root: root.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
            child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            next_id: 1,
        })
    }

    /// Identifier of the plugin this process belongs to.
    pub fn plugin_key(&self) -> &str {
        &self.plugin_key
    }

    /// Package root used to launch the sidecar.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Isolated plugin data directory passed to the sidecar.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Operating system process id, when available.
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Poll process liveness without blocking.
    pub fn health(&mut self) -> SidecarHealth {
        match self.child.try_wait() {
            Ok(None) => SidecarHealth::Running,
            Ok(Some(status)) => SidecarHealth::Exited(status.code()),
            Err(error) => SidecarHealth::Error(error.to_string()),
        }
    }

    /// Whether the child process is still running.
    pub fn is_running(&mut self) -> bool {
        self.health().is_running()
    }

    /// Send the `activate` JSON-RPC request and return acknowledged capabilities.
    pub async fn activate(&mut self, version: &str, settings: &Value) -> PluginResult<Vec<String>> {
        let params = json!({
            "plugin_key": self.plugin_key,
            "version": version,
            "settings": settings,
            "data_dir": self.data_dir,
        });
        let result = self
            .request("activate", params, DEFAULT_SIDECAR_TIMEOUT)
            .await?;
        let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if !ok {
            let message = result
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("sidecar rejected activate");
            return Err(PluginError::Sidecar(message.to_owned()));
        }
        let capabilities = result
            .get("capabilities_ack")
            .cloned()
            .map(serde_json::from_value::<Vec<String>>)
            .transpose()
            .map_err(|error| PluginError::Sidecar(format!("invalid capabilities_ack: {error}")))?
            .unwrap_or_default();
        Ok(capabilities)
    }

    /// Gracefully deactivate the sidecar and terminate its process group after the grace window.
    pub async fn deactivate(&mut self) {
        let responded = self
            .request("deactivate", json!({}), DEACTIVATE_GRACE)
            .await
            .is_ok();
        if responded {
            if timeout(DEACTIVATE_GRACE, self.child.wait()).await.is_err() {
                self.terminate_process_group().await;
            }
        } else {
            match self.child.try_wait() {
                Ok(Some(_)) => {}
                _ => self.terminate_process_group().await,
            }
        }
    }

    /// Render one dynamic panel through the sidecar.
    pub async fn render_panel(
        &mut self,
        panel_id: &str,
        context: &Value,
    ) -> PluginResult<(String, Vec<PluginUiTreeNode>)> {
        let result = self
            .request(
                "panel.render",
                json!({ "panel_id": panel_id, "context": context }),
                DEFAULT_SIDECAR_TIMEOUT,
            )
            .await?;
        let parsed: RenderResult = serde_json::from_value(result).map_err(|error| {
            PluginError::Sidecar(format!("invalid panel.render response: {error}"))
        })?;
        Ok((parsed.title, parsed.nodes))
    }

    /// Invoke one panel action through the sidecar.
    pub async fn panel_action(
        &mut self,
        panel_id: &str,
        action_id: &str,
        payload: Option<&Value>,
        context: &Value,
    ) -> PluginResult<PluginPanelActionResponse> {
        let params = json!({
            "panel_id": panel_id,
            "action_id": action_id,
            "payload": payload.cloned().unwrap_or(Value::Null),
            "context": context,
        });
        let result = self
            .request("panel.action", params, DEFAULT_SIDECAR_TIMEOUT)
            .await?;
        serde_json::from_value(result).map_err(|error| {
            PluginError::Sidecar(format!("invalid panel.action response: {error}"))
        })
    }

    /// Invoke one contributed command through the sidecar.
    pub async fn invoke_command(
        &mut self,
        command_id: &str,
        request: &PluginCommandInvokeRequest,
    ) -> PluginResult<PluginCommandInvokeResponse> {
        let params = json!({
            "command_id": command_id,
            "payload": request.payload.clone().unwrap_or(Value::Null),
            "project_id": request.project_id.clone(),
            "thread_id": request.thread_id.clone(),
            "scope": request.scope.clone(),
        });
        let result = self
            .request("command.invoke", params, DEFAULT_SIDECAR_TIMEOUT)
            .await?;
        let parsed: CommandResult = serde_json::from_value(result).map_err(|error| {
            PluginError::Sidecar(format!("invalid command.invoke response: {error}"))
        })?;
        let ok = parsed.ok;
        let message = if !ok && parsed.message.is_none() {
            Some(format!("command `{command_id}` failed"))
        } else {
            parsed.message
        };
        Ok(PluginCommandInvokeResponse {
            ok,
            message,
            result: parsed.result.filter(|value| !value.is_null()),
            dialog: parsed.dialog,
            close_dialog: parsed.close_dialog,
            toast: parsed.toast,
            navigation: parsed.navigation,
        })
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        request_timeout: Duration,
    ) -> PluginResult<Value> {
        match self.child.try_wait() {
            Ok(Some(status)) => {
                return Err(PluginError::Sidecar(format!(
                    "sidecar for {} exited before {method} (status: {status})",
                    self.plugin_key
                )));
            }
            Ok(None) => {}
            Err(error) => {
                return Err(PluginError::Sidecar(format!(
                    "cannot inspect sidecar for {}: {error}",
                    self.plugin_key
                )));
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        let envelope = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut payload = serde_json::to_string(&envelope)?;
        payload.push('\n');
        self.stdin
            .write_all(payload.as_bytes())
            .await
            .map_err(|error| {
                PluginError::Sidecar(format!(
                    "cannot write {method} to sidecar {}: {error}",
                    self.plugin_key
                ))
            })?;
        self.stdin.flush().await.map_err(|error| {
            PluginError::Sidecar(format!(
                "cannot flush {method} to sidecar {}: {error}",
                self.plugin_key
            ))
        })?;

        let deadline = tokio::time::Instant::now() + request_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(PluginError::Sidecar(format!(
                    "sidecar {} timed out waiting for {method}",
                    self.plugin_key
                )));
            }
            let line = match timeout(remaining, self.stdout.next_line()).await {
                Err(_) => {
                    return Err(PluginError::Sidecar(format!(
                        "sidecar {} timed out waiting for {method}",
                        self.plugin_key
                    )));
                }
                Ok(Err(error)) => {
                    return Err(PluginError::Sidecar(format!(
                        "cannot read sidecar {} stdout: {error}",
                        self.plugin_key
                    )));
                }
                Ok(Ok(Some(line))) => line,
                Ok(Ok(None)) => {
                    return Err(PluginError::Sidecar(format!(
                        "sidecar {} closed stdout while handling {method}",
                        self.plugin_key
                    )));
                }
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
                tracing::debug!(
                    target: "braid_plugins::sidecar",
                    "ignoring non-JSON sidecar output line: {trimmed}"
                );
                continue;
            };
            let response_id = message.get("id").and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|raw| raw.parse().ok()))
            });
            if response_id != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| error.to_string());
                return Err(PluginError::Sidecar(format!(
                    "sidecar {} returned error for {method}: {text}",
                    self.plugin_key
                )));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    async fn terminate_process_group(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // The child was spawned into its own process group, so a negative pid reaches the
            // whole tree without touching the host process group.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
        let _ = timeout(Duration::from_secs(1), self.child.wait()).await;
    }
}

fn resolve_program(program: &str, path_env: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let candidate = PathBuf::from(program);
        return candidate.is_file().then_some(candidate);
    }
    for directory in std::env::split_paths(path_env) {
        let candidate = directory.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
